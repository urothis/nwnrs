//! Recursive-descent NWScript grammar and lossless Rowan event emission.
//!
//! The compiler lexer remains the source of token truth. This parser only
//! groups those tokens into editor nodes; it never normalizes, drops, or
//! rewrites source text. Recovery is token based: every error path consumes
//! input or reaches a synchronization token, so incomplete documents cannot
//! make the editor spin.

use std::ops::Range;

use nwscript::compiler::{Keyword, LexicalElement, LosslessLexedSource, Span, Token, TokenKind};
use rowan::{GreenNode, GreenNodeBuilder, Language};

use super::{
    NwScriptLanguage, SourceText, SyntaxDiagnostic, SyntaxDiagnosticKind, SyntaxKind,
    token_syntax_kind, token_text, trivia_syntax_kind,
};

/// Parses the token stream into a lossless green tree.
pub(super) fn parse_lossless(
    source: &SourceText,
    lexed: &LosslessLexedSource,
) -> (GreenNode, Vec<SyntaxDiagnostic>) {
    let mut parser = GrammarParser::new(source, lexed);
    let root = parser.parse_root();
    let mut builder = GreenNodeBuilder::new();
    emit_node(&root, &parser.tokens, &lexed.elements, source, &mut builder);
    (builder.finish(), parser.diagnostics)
}

#[derive(Debug, Clone)]
struct SignificantToken {
    element_index: usize,
    token:         Token,
}

#[derive(Debug, Clone)]
struct CstNode {
    kind:     SyntaxKind,
    start:    usize,
    end:      usize,
    children: Vec<CstNode>,
}

impl CstNode {
    fn new(kind: SyntaxKind, start: usize, end: usize, children: Vec<CstNode>) -> Self {
        Self {
            kind,
            start,
            end: end.max(start),
            children,
        }
    }

    fn leaf(kind: SyntaxKind, token: usize) -> Self {
        Self::new(kind, token, token + 1, Vec::new())
    }
}

struct GrammarParser<'a> {
    source:      &'a SourceText,
    tokens:      Vec<SignificantToken>,
    end:         usize,
    pos:         usize,
    diagnostics: Vec<SyntaxDiagnostic>,
}

impl<'a> GrammarParser<'a> {
    fn new(source: &'a SourceText, lexed: &LosslessLexedSource) -> Self {
        let tokens = lexed
            .elements
            .iter()
            .enumerate()
            .filter_map(|(element_index, element)| match element {
                LexicalElement::Token(token) => Some(SignificantToken {
                    element_index,
                    token: token.clone(),
                }),
                _ => None,
            })
            .collect::<Vec<_>>();
        let end = tokens
            .iter()
            .position(|entry| entry.token.kind == TokenKind::Eof)
            .unwrap_or(tokens.len());
        Self {
            source,
            tokens,
            end,
            pos: 0,
            diagnostics: Vec::new(),
        }
    }

    fn parse_root(&mut self) -> CstNode {
        let mut children = Vec::new();
        while !self.at_eof() {
            let before = self.pos;
            let node = if self.at_unexpected_closing() {
                self.parse_unmatched_delimiter()
            } else {
                self.parse_item()
            };
            if self.pos == before {
                self.recover_one("unable to parse source token");
            }
            if node.end > node.start {
                children.push(node);
            }
        }
        CstNode::new(SyntaxKind::Root, 0, self.tokens.len(), children)
    }

    fn parse_item(&mut self) -> CstNode {
        if self.at(TokenKind::Hash)
            || self.keyword_is(Keyword::Include)
            || self.keyword_is(Keyword::Define)
        {
            return self.parse_directive();
        }
        if self.keyword_is(Keyword::Struct) {
            return self.parse_struct();
        }
        if self.current_text_is("enum") {
            return self.parse_enum();
        }
        if self.current_text_is("typedef") || self.current_text_is("type") {
            return self.parse_type_alias();
        }
        if self.current_text_is("static_assert") {
            return self.parse_static_assert();
        }
        if self.current_text_is("macro_rules") || self.current_text_is("proc_macro") {
            return self.parse_macro_definition();
        }
        if self.looks_like_macro_invocation() {
            return self.parse_macro_invocation();
        }
        if self.looks_like_function() {
            return self.parse_function();
        }
        if self.looks_like_declaration() {
            return self.parse_declaration();
        }
        self.parse_statement()
    }

    fn parse_directive(&mut self) -> CstNode {
        let start = self.pos;
        let mut children = Vec::new();
        let kind = if self.keyword_is(Keyword::Include) {
            SyntaxKind::IncludeDirective
        } else if self.keyword_is(Keyword::Define) {
            SyntaxKind::DefineDirective
        } else {
            SyntaxKind::Attribute
        };
        if kind == SyntaxKind::Attribute && self.at(TokenKind::Hash) {
            let hash = self.bump();
            children.push(CstNode::leaf(SyntaxKind::Punctuation, hash));
            if self.at(TokenKind::LeftSquareBracket) {
                let bracket_start = self.pos;
                let open = self.bump();
                while !self.at_eof() && !self.at(TokenKind::RightSquareBracket) {
                    self.bump();
                }
                if self.at(TokenKind::RightSquareBracket) {
                    self.bump();
                } else {
                    self.unclosed(open, TokenKind::RightSquareBracket);
                }
                children.push(CstNode::new(
                    SyntaxKind::Bracketed,
                    bracket_start,
                    self.pos,
                    Vec::new(),
                ));
            } else {
                self.error_at(
                    hash,
                    SyntaxDiagnosticKind::UnmatchedDelimiter,
                    "expected `[` after `#`",
                );
            }
            return CstNode::new(kind, start, self.pos, children);
        }
        while !self.at_eof() {
            let current = self.pos;
            let token = self.bump();
            children.push(CstNode::leaf(
                token_syntax_kind(&token_kind(self, token)),
                current,
            ));
            if self.pos >= self.end || self.has_line_break_between(current, self.pos) {
                break;
            }
        }
        if kind == SyntaxKind::DefineDirective && children.len() > 1 {
            let first = children.remove(0);
            let body = CstNode::new(SyntaxKind::MacroDefinition, start + 1, self.pos, children);
            children = vec![first, body];
        }
        CstNode::new(kind, start, self.pos, children)
    }

    fn parse_struct(&mut self) -> CstNode {
        let start = self.pos;
        let mut children = Vec::new();
        children.push(CstNode::leaf(SyntaxKind::Keyword, self.bump()));
        if self.at(TokenKind::Identifier) {
            children.push(CstNode::leaf(SyntaxKind::NameReference, self.bump()));
        }
        if self.at(TokenKind::Colon) {
            self.bump();
            if self.looks_like_type_start() {
                children.push(self.parse_type());
            }
        }
        if self.at(TokenKind::LeftBrace) {
            let block_start = self.pos;
            let open = self.bump();
            let mut fields = Vec::new();
            while !self.at_eof() && !self.at(TokenKind::RightBrace) {
                let before = self.pos;
                let field = if self.looks_like_declaration() {
                    self.parse_declaration()
                } else {
                    self.parse_statement()
                };
                if self.pos == before {
                    self.recover_one("expected structure field");
                }
                if field.end > field.start {
                    fields.push(field);
                }
            }
            if self.at(TokenKind::RightBrace) {
                self.bump();
            } else {
                self.unclosed(open, TokenKind::RightBrace);
            }
            children.push(CstNode::new(
                SyntaxKind::Block,
                block_start,
                self.pos,
                fields,
            ));
        } else {
            self.error_expected(
                start,
                TokenKind::LeftBrace,
                "expected `{` to start structure",
            );
        }
        if self.at(TokenKind::Semicolon) {
            self.bump();
        }
        CstNode::new(SyntaxKind::StructDefinition, start, self.pos, children)
    }

    fn parse_enum(&mut self) -> CstNode {
        let start = self.pos;
        let mut children = Vec::new();
        children.push(CstNode::leaf(SyntaxKind::Identifier, self.bump()));
        if self.at(TokenKind::Identifier) {
            children.push(CstNode::leaf(SyntaxKind::NameReference, self.bump()));
        }
        if self.at(TokenKind::Colon) {
            self.bump();
            if self.looks_like_type_start() {
                children.push(self.parse_type());
            } else {
                self.error_at(
                    start,
                    SyntaxDiagnosticKind::Lexical,
                    "expected enum backing type after `:`",
                );
            }
        }
        if self.at(TokenKind::LeftBrace) {
            let body_start = self.pos;
            let open = self.bump();
            let mut entries = Vec::new();
            while !self.at_eof() && !self.at(TokenKind::RightBrace) {
                let entry_start = self.pos;
                let mut entry_children = Vec::new();
                while self.at(TokenKind::Hash) {
                    entry_children.push(self.parse_directive());
                }
                if self.at(TokenKind::Identifier) {
                    entry_children.push(CstNode::leaf(SyntaxKind::NameReference, self.bump()));
                    if self.at(TokenKind::Assign) {
                        self.bump();
                        if let Some(expression) = self.parse_expression(0) {
                            entry_children.push(expression);
                        }
                    }
                    if self.at(TokenKind::Comma) {
                        self.bump();
                    }
                } else {
                    self.recover_one("expected enum member");
                }
                if self.pos > entry_start {
                    entries.push(CstNode::new(
                        SyntaxKind::Declaration,
                        entry_start,
                        self.pos,
                        entry_children,
                    ));
                }
            }
            if self.at(TokenKind::RightBrace) {
                self.bump();
            } else {
                self.unclosed(open, TokenKind::RightBrace);
            }
            children.push(CstNode::new(
                SyntaxKind::Block,
                body_start,
                self.pos,
                entries,
            ));
        } else {
            self.error_expected(start, TokenKind::LeftBrace, "expected `{` to start enum");
        }
        if self.at(TokenKind::Semicolon) {
            self.bump();
        }
        CstNode::new(SyntaxKind::EnumDefinition, start, self.pos, children)
    }

    fn parse_type_alias(&mut self) -> CstNode {
        let start = self.pos;
        let is_type_alias = self.current_text_is("type");
        let mut children = vec![CstNode::leaf(SyntaxKind::Identifier, self.bump())];
        if is_type_alias {
            if self.at(TokenKind::Identifier) {
                children.push(CstNode::leaf(SyntaxKind::NameReference, self.bump()));
            }
            if self.at(TokenKind::Assign) {
                self.bump();
            }
            if self.looks_like_type_start() {
                children.push(self.parse_type());
            }
        } else if self.looks_like_type_start() {
            children.push(self.parse_type());
        }
        while !self.at_eof() && !self.at(TokenKind::Semicolon) {
            let before = self.pos;
            if self.at(TokenKind::Identifier) {
                children.push(CstNode::leaf(SyntaxKind::NameReference, self.bump()));
            } else if self.at(TokenKind::LeftSquareBracket) {
                children.push(self.parse_delimited(
                    SyntaxKind::Bracketed,
                    TokenKind::LeftSquareBracket,
                    TokenKind::RightSquareBracket,
                    true,
                ));
            } else {
                self.bump();
            }
            if self.pos == before {
                self.recover_one("expected type-alias token");
            }
        }
        if self.at(TokenKind::Semicolon) {
            self.bump();
        }
        CstNode::new(SyntaxKind::TypeAlias, start, self.pos, children)
    }

    fn parse_static_assert(&mut self) -> CstNode {
        let start = self.pos;
        let mut children = vec![CstNode::leaf(SyntaxKind::Identifier, self.bump())];
        if self.at(TokenKind::LeftParen) {
            children.push(self.parse_delimited_with(
                TokenKind::LeftParen,
                TokenKind::RightParen,
                SyntaxKind::Parenthesized,
                |parser, children| {
                    while !parser.at_eof() && !parser.at(TokenKind::RightParen) {
                        if let Some(expression) = parser.parse_expression(0) {
                            children.push(expression);
                        } else {
                            parser.recover_one("expected static assertion expression");
                        }
                        if parser.at(TokenKind::Comma) {
                            parser.bump();
                        } else if !parser.at(TokenKind::RightParen) {
                            break;
                        }
                    }
                },
            ));
        } else {
            self.error_expected(
                start,
                TokenKind::LeftParen,
                "expected `(` after `static_assert`",
            );
        }
        if self.at(TokenKind::Semicolon) {
            self.bump();
        }
        CstNode::new(SyntaxKind::StaticAssert, start, self.pos, children)
    }

    fn parse_macro_definition(&mut self) -> CstNode {
        let start = self.pos;
        let mut children = vec![CstNode::leaf(SyntaxKind::Identifier, self.bump())];
        if self.at(TokenKind::BooleanNot) {
            self.bump();
        }
        while self.at(TokenKind::Identifier)
            || self.at(TokenKind::StructurePartSpecify)
            || self.at(TokenKind::Colon)
        {
            self.bump();
        }
        if self.is_open_delimiter() {
            children.push(self.parse_token_tree());
        }
        CstNode::new(SyntaxKind::MacroDefinition, start, self.pos, children)
    }

    fn parse_macro_invocation(&mut self) -> CstNode {
        let start = self.pos;
        let mut children = Vec::new();
        while self.at(TokenKind::Identifier)
            || self.at(TokenKind::StructurePartSpecify)
            || self.at(TokenKind::Colon)
        {
            if self.at(TokenKind::Identifier) {
                children.push(CstNode::leaf(SyntaxKind::NameReference, self.bump()));
            } else {
                self.bump();
            }
        }
        if self.at(TokenKind::BooleanNot) {
            self.bump();
        }
        if self.is_open_delimiter() {
            children.push(self.parse_token_tree());
        } else {
            self.error_at(
                start,
                SyntaxDiagnosticKind::Lexical,
                "expected balanced delimiter after macro `!`",
            );
        }
        if self.at(TokenKind::Semicolon) {
            self.bump();
        }
        CstNode::new(SyntaxKind::MacroInvocation, start, self.pos, children)
    }

    fn parse_token_tree(&mut self) -> CstNode {
        let start = self.pos;
        let Some(close) = self.current_kind().and_then(open_close) else {
            self.recover_one("expected token-tree delimiter");
            return CstNode::new(SyntaxKind::TokenTree, start, self.pos, Vec::new());
        };
        let open = self.bump();
        let mut children = Vec::new();
        while !self.at_eof() && !self.at(close.clone()) {
            if self.is_open_delimiter() {
                children.push(self.parse_token_tree());
            } else {
                self.bump();
            }
        }
        if self.at(close.clone()) {
            self.bump();
        } else {
            self.unclosed(open, close);
        }
        CstNode::new(SyntaxKind::TokenTree, start, self.pos, children)
    }

    /// Parses the authored `match` expression without giving the arrow token
    /// (`=>`, represented by the canonical lexer as `=` followed by `>`) a
    /// chance to be mistaken for an ordinary assignment. Patterns are kept
    /// as lossless arm content, while identifiers and literals receive the
    /// same useful leaf nodes as ordinary expressions.
    fn parse_match_expression(&mut self) -> CstNode {
        let start = self.pos;
        let mut children = vec![CstNode::leaf(SyntaxKind::Identifier, self.bump())];
        if let Some(scrutinee) = self.parse_expression(0) {
            children.push(scrutinee);
        } else {
            self.error_at(
                start,
                SyntaxDiagnosticKind::Lexical,
                "expected match scrutinee",
            );
        }

        if !self.at(TokenKind::LeftBrace) {
            self.error_expected(
                start,
                TokenKind::LeftBrace,
                "expected `{` to start match arms",
            );
            return CstNode::new(SyntaxKind::MatchExpression, start, self.pos, children);
        }

        let block_start = self.pos;
        let open = self.bump();
        let mut arms = Vec::new();
        while !self.at_eof() && !self.at(TokenKind::RightBrace) {
            let arm_start = self.pos;
            let mut arm_children = Vec::new();

            // Keep the pattern deliberately shallow.  It is not safe to run
            // the ordinary Pratt parser here because `=>` is not an operator
            // in NWScript; doing so would consume the arrow as assignment.
            while !self.at_eof()
                && !self.at(TokenKind::RightBrace)
                && !self.at(TokenKind::Comma)
                && !self.at_match_arrow()
            {
                let token = self.bump();
                let kind = match token_kind(self, token) {
                    TokenKind::Identifier => Some(SyntaxKind::NameReference),
                    TokenKind::Integer
                    | TokenKind::HexInteger
                    | TokenKind::BinaryInteger
                    | TokenKind::OctalInteger
                    | TokenKind::Float
                    | TokenKind::String
                    | TokenKind::HashedString => Some(SyntaxKind::LiteralExpression),
                    _ => None,
                };
                if let Some(kind) = kind {
                    arm_children.push(CstNode::leaf(kind, token));
                }
            }

            if self.at_match_arrow() {
                self.bump();
                self.bump();
            } else {
                self.error_at(
                    arm_start,
                    SyntaxDiagnosticKind::Lexical,
                    "expected `=>` after match pattern",
                );
            }

            if self.at(TokenKind::LeftBrace) {
                arm_children.push(self.parse_block());
            } else if let Some(expression) = self.parse_expression(0) {
                arm_children.push(expression);
            } else if !self.at_eof() && !self.at(TokenKind::RightBrace) {
                self.recover_one("expected match arm expression");
            }
            if self.at(TokenKind::Comma) {
                self.bump();
            }
            if self.pos == arm_start {
                self.recover_one("unable to advance while parsing match arm");
            }
            arms.push(CstNode::new(
                SyntaxKind::MatchArm,
                arm_start,
                self.pos,
                arm_children,
            ));
        }
        if self.at(TokenKind::RightBrace) {
            self.bump();
        } else {
            self.unclosed(open, TokenKind::RightBrace);
        }
        children.push(CstNode::new(SyntaxKind::Block, block_start, self.pos, arms));
        CstNode::new(SyntaxKind::MatchExpression, start, self.pos, children)
    }

    fn at_match_arrow(&self) -> bool {
        self.at(TokenKind::Assign)
            && self.token_kind_at(self.pos + 1) == Some(&TokenKind::GreaterThan)
    }

    fn looks_like_macro_invocation(&self) -> bool {
        if self.token_kind_at(self.pos) != Some(&TokenKind::Identifier) {
            return false;
        }
        let mut index = self.pos + 1;
        while let Some(kind) = self.token_kind_at(index) {
            if matches!(
                kind,
                TokenKind::Identifier | TokenKind::StructurePartSpecify | TokenKind::Colon
            ) {
                index += 1;
                continue;
            }
            return *kind == TokenKind::BooleanNot
                && self
                    .token_kind_at(index + 1)
                    .is_some_and(is_open_delimiter_kind);
        }
        false
    }

    fn parse_function(&mut self) -> CstNode {
        let start = self.pos;
        let mut children = Vec::new();
        children.push(self.parse_type());
        if self.at(TokenKind::Identifier) {
            children.push(CstNode::leaf(SyntaxKind::NameReference, self.bump()));
        } else {
            self.error_at(
                start,
                SyntaxDiagnosticKind::Lexical,
                "expected function name",
            );
        }
        let parameters = if self.at(TokenKind::LeftParen) {
            self.parse_parameter_list()
        } else {
            self.error_expected(
                start,
                TokenKind::LeftParen,
                "expected `(` after function name",
            );
            CstNode::new(SyntaxKind::ParameterList, self.pos, self.pos, Vec::new())
        };
        children.push(parameters);
        let definition = if self.at(TokenKind::LeftBrace) {
            children.push(self.parse_block());
            true
        } else {
            if self.at(TokenKind::Semicolon) {
                self.bump();
            } else if !self.at_eof() {
                self.synchronize(&[TokenKind::Semicolon, TokenKind::RightBrace]);
                if self.at(TokenKind::Semicolon) {
                    self.bump();
                }
            }
            false
        };
        CstNode::new(
            if definition {
                SyntaxKind::FunctionDefinition
            } else {
                SyntaxKind::FunctionPrototype
            },
            start,
            self.pos,
            children,
        )
    }

    fn parse_parameter_list(&mut self) -> CstNode {
        let start = self.pos;
        let open = self.bump();
        let mut parameters = Vec::new();
        while !self.at_eof() && !self.at(TokenKind::RightParen) {
            if self.at(TokenKind::LeftBrace) {
                break;
            }
            let parameter_start = self.pos;
            let mut children = Vec::new();
            if self.looks_like_type_start() {
                children.push(self.parse_type());
            }
            if self.at(TokenKind::Identifier) {
                children.push(CstNode::leaf(SyntaxKind::NameReference, self.bump()));
            }
            while self.at(TokenKind::LeftSquareBracket) {
                children.push(self.parse_delimited(
                    SyntaxKind::Bracketed,
                    TokenKind::LeftSquareBracket,
                    TokenKind::RightSquareBracket,
                    true,
                ));
            }
            if self.at(TokenKind::Assign) {
                self.bump();
                if let Some(default) = self.parse_expression(0) {
                    children.push(default);
                }
            }
            if self.pos == parameter_start {
                self.recover_one("expected parameter");
            } else {
                parameters.push(CstNode::new(
                    SyntaxKind::Parameter,
                    parameter_start,
                    self.pos,
                    children,
                ));
            }
            if self.at(TokenKind::Comma) {
                self.bump();
            } else if !self.at(TokenKind::RightParen) {
                self.synchronize(&[
                    TokenKind::Comma,
                    TokenKind::RightParen,
                    TokenKind::LeftBrace,
                ]);
                if self.at(TokenKind::Comma) {
                    self.bump();
                }
            }
        }
        if self.at(TokenKind::RightParen) {
            self.bump();
        } else {
            self.unclosed(open, TokenKind::RightParen);
        }
        CstNode::new(SyntaxKind::ParameterList, start, self.pos, parameters)
    }

    fn parse_block(&mut self) -> CstNode {
        let start = self.pos;
        let open = self.bump();
        let mut statements = Vec::new();
        while !self.at_eof() && !self.at(TokenKind::RightBrace) {
            let before = self.pos;
            let statement = if self.at_unexpected_closing() {
                self.parse_unmatched_delimiter()
            } else {
                self.parse_statement()
            };
            if self.pos == before {
                self.recover_one("expected statement");
            }
            if statement.end > statement.start {
                statements.push(statement);
            }
        }
        if self.at(TokenKind::RightBrace) {
            self.bump();
        } else {
            self.unclosed(open, TokenKind::RightBrace);
        }
        CstNode::new(SyntaxKind::Block, start, self.pos, statements)
    }

    fn parse_statement(&mut self) -> CstNode {
        if self.at_unexpected_closing() {
            return self.parse_unmatched_delimiter();
        }
        if self.at(TokenKind::LeftBrace) {
            return self.parse_block();
        }
        if self.keyword_is(Keyword::If) {
            return self.parse_if();
        }
        if self.keyword_is(Keyword::While) {
            return self.parse_loop(SyntaxKind::WhileStatement);
        }
        if self.keyword_is(Keyword::For) {
            return self.parse_for();
        }
        if self.keyword_is(Keyword::Do) {
            return self.parse_do_while();
        }
        if self.keyword_is(Keyword::Switch) {
            return self.parse_switch();
        }
        if self.keyword_is(Keyword::Return)
            || self.keyword_is(Keyword::Break)
            || self.keyword_is(Keyword::Continue)
        {
            return self.parse_jump();
        }
        if self.keyword_is(Keyword::Case) || self.keyword_is(Keyword::Default) {
            return self.parse_case();
        }
        if self.at(TokenKind::Hash) {
            return self.parse_directive();
        }
        if self.current_text_is("static_assert") {
            return self.parse_static_assert();
        }
        if self.looks_like_macro_invocation() {
            return self.parse_macro_invocation();
        }
        if self.looks_like_declaration() {
            return self.parse_declaration();
        }
        if self.at(TokenKind::Semicolon) {
            let start = self.bump();
            return CstNode::new(SyntaxKind::ExpressionStatement, start, self.pos, Vec::new());
        }
        self.parse_expression_statement()
    }

    fn parse_if(&mut self) -> CstNode {
        let start = self.pos;
        let mut children = vec![CstNode::leaf(SyntaxKind::Keyword, self.bump())];
        if self.at(TokenKind::LeftParen) {
            children.push(self.parse_parenthesized());
        } else {
            self.error_expected(start, TokenKind::LeftParen, "expected `(` after `if`");
        }
        children.push(self.parse_statement());
        if self.keyword_is(Keyword::Else) {
            children.push(CstNode::leaf(SyntaxKind::Keyword, self.bump()));
            children.push(self.parse_statement());
        }
        CstNode::new(SyntaxKind::IfStatement, start, self.pos, children)
    }

    fn parse_loop(&mut self, kind: SyntaxKind) -> CstNode {
        let start = self.pos;
        let mut children = vec![CstNode::leaf(SyntaxKind::Keyword, self.bump())];
        if self.at(TokenKind::LeftParen) {
            children.push(self.parse_parenthesized());
        } else {
            self.error_expected(start, TokenKind::LeftParen, "expected loop condition");
        }
        children.push(self.parse_statement());
        CstNode::new(kind, start, self.pos, children)
    }

    fn parse_for(&mut self) -> CstNode {
        let start = self.pos;
        let mut children = vec![CstNode::leaf(SyntaxKind::Keyword, self.bump())];
        if self.at(TokenKind::LeftParen) {
            children.push(self.parse_for_header());
        } else {
            self.error_expected(start, TokenKind::LeftParen, "expected `(` after `for`");
        }
        children.push(self.parse_statement());
        CstNode::new(SyntaxKind::ForStatement, start, self.pos, children)
    }

    fn parse_for_header(&mut self) -> CstNode {
        let start = self.pos;
        let open = self.bump();
        let mut children = Vec::new();
        for section in 0..3 {
            if self.at(TokenKind::Semicolon) || self.at(TokenKind::RightParen) {
                if self.at(TokenKind::Semicolon) {
                    self.bump();
                }
            } else if section == 0 && self.looks_like_declaration() {
                children.push(self.parse_declaration_until(TokenKind::Semicolon));
            } else if let Some(expression) = self.parse_expression(0) {
                children.push(expression);
                if self.at(TokenKind::Semicolon) {
                    self.bump();
                }
            } else {
                self.recover_one("expected for-loop header");
            }
        }
        if self.at(TokenKind::RightParen) {
            self.bump();
        } else {
            self.unclosed(open, TokenKind::RightParen);
        }
        CstNode::new(SyntaxKind::Parenthesized, start, self.pos, children)
    }

    fn parse_do_while(&mut self) -> CstNode {
        let start = self.pos;
        let mut children = vec![CstNode::leaf(SyntaxKind::Keyword, self.bump())];
        children.push(self.parse_statement());
        if self.keyword_is(Keyword::While) {
            children.push(CstNode::leaf(SyntaxKind::Keyword, self.bump()));
            if self.at(TokenKind::LeftParen) {
                children.push(self.parse_parenthesized());
            }
            if self.at(TokenKind::Semicolon) {
                self.bump();
            }
        }
        CstNode::new(SyntaxKind::DoWhileStatement, start, self.pos, children)
    }

    fn parse_switch(&mut self) -> CstNode {
        let start = self.pos;
        let mut children = vec![CstNode::leaf(SyntaxKind::Keyword, self.bump())];
        if self.at(TokenKind::LeftParen) {
            children.push(self.parse_parenthesized());
        }
        if self.at(TokenKind::LeftBrace) {
            children.push(self.parse_block());
        } else {
            self.error_expected(start, TokenKind::LeftBrace, "expected switch body");
        }
        CstNode::new(SyntaxKind::SwitchStatement, start, self.pos, children)
    }

    fn parse_case(&mut self) -> CstNode {
        let start = self.pos;
        let keyword = self.bump();
        let kind = SyntaxKind::CaseClause;
        let mut children = vec![CstNode::leaf(SyntaxKind::Keyword, keyword)];
        if !self.at(TokenKind::Colon)
            && let Some(expression) = self.parse_expression(0)
        {
            children.push(expression);
        }
        if self.at(TokenKind::Colon) {
            self.bump();
        } else {
            self.error_expected(start, TokenKind::Colon, "expected `:` after case label");
        }
        CstNode::new(kind, start, self.pos, children)
    }

    fn parse_jump(&mut self) -> CstNode {
        let start = self.pos;
        let keyword = self.bump();
        let kind = match self.token_keyword(keyword) {
            Some(Keyword::Return) => SyntaxKind::ReturnStatement,
            Some(Keyword::Break) => SyntaxKind::BreakStatement,
            _ => SyntaxKind::ContinueStatement,
        };
        let mut children = vec![CstNode::leaf(SyntaxKind::Keyword, keyword)];
        if kind == SyntaxKind::ReturnStatement
            && !self.at(TokenKind::Semicolon)
            && !self.at_eof()
            && let Some(expression) = self.parse_expression(0)
        {
            children.push(expression);
        }
        if self.at(TokenKind::Semicolon) {
            self.bump();
        } else if !self.at_eof() && !self.at(TokenKind::RightBrace) {
            self.error_expected(start, TokenKind::Semicolon, "expected `;`");
            self.synchronize(&[TokenKind::Semicolon, TokenKind::RightBrace]);
            if self.at(TokenKind::Semicolon) {
                self.bump();
            }
        }
        CstNode::new(kind, start, self.pos, children)
    }

    fn parse_declaration(&mut self) -> CstNode {
        self.parse_declaration_until(TokenKind::Semicolon)
    }

    fn parse_declaration_until(&mut self, terminator: TokenKind) -> CstNode {
        let start = self.pos;
        let mut children = Vec::new();
        if self.looks_like_type_start() {
            children.push(self.parse_type());
        }
        loop {
            let declarator_start = self.pos;
            let mut declarator_children = Vec::new();
            if self.at(TokenKind::Identifier) {
                declarator_children.push(CstNode::leaf(SyntaxKind::NameReference, self.bump()));
            } else if self.pos == declarator_start {
                self.recover_one("expected declarator name");
            }
            while self.at(TokenKind::LeftSquareBracket) {
                declarator_children.push(self.parse_delimited(
                    SyntaxKind::Bracketed,
                    TokenKind::LeftSquareBracket,
                    TokenKind::RightSquareBracket,
                    true,
                ));
            }
            if self.at(TokenKind::Assign) {
                self.bump();
                if let Some(expression) = self.parse_expression(0) {
                    declarator_children.push(expression);
                }
            }
            if self.pos > declarator_start {
                children.push(CstNode::new(
                    SyntaxKind::VariableDeclarator,
                    declarator_start,
                    self.pos,
                    declarator_children,
                ));
            }
            if self.at(TokenKind::Comma) {
                self.bump();
                continue;
            }
            break;
        }
        if self.at(terminator.clone()) {
            self.bump();
        } else if !self.at_eof() && !self.at(TokenKind::RightBrace) {
            self.error_expected(start, terminator.clone(), "expected declaration terminator");
            self.synchronize(&[terminator.clone(), TokenKind::RightBrace]);
            if self.at(terminator) {
                self.bump();
            }
        }
        CstNode::new(SyntaxKind::Declaration, start, self.pos, children)
    }

    fn parse_expression_statement(&mut self) -> CstNode {
        let start = self.pos;
        let mut children = Vec::new();
        if let Some(expression) = self.parse_expression(0) {
            children.push(expression);
        } else if !self.at_eof() {
            self.recover_one("expected expression");
        }
        if self.at(TokenKind::Semicolon) {
            self.bump();
        } else if !self.at_eof() && !self.at(TokenKind::RightBrace) {
            self.error_expected(start, TokenKind::Semicolon, "expected `;` after expression");
            self.synchronize(&[TokenKind::Semicolon, TokenKind::RightBrace]);
            if self.at(TokenKind::Semicolon) {
                self.bump();
            }
        }
        CstNode::new(SyntaxKind::ExpressionStatement, start, self.pos, children)
    }

    fn parse_parenthesized(&mut self) -> CstNode {
        self.parse_delimited_with(
            TokenKind::LeftParen,
            TokenKind::RightParen,
            SyntaxKind::Parenthesized,
            |parser, children| {
                if let Some(expression) = parser.parse_expression(0) {
                    children.push(expression);
                }
            },
        )
    }

    fn parse_delimited(
        &mut self,
        kind: SyntaxKind,
        open_kind: TokenKind,
        close_kind: TokenKind,
        expression_body: bool,
    ) -> CstNode {
        self.parse_delimited_with(open_kind, close_kind.clone(), kind, |parser, children| {
            if expression_body {
                while !parser.at_eof() && !parser.at(close_kind.clone()) {
                    if let Some(expression) = parser.parse_expression(0) {
                        children.push(expression);
                    } else {
                        parser.recover_one("expected delimited expression");
                    }
                    if parser.at(TokenKind::Comma) {
                        parser.bump();
                    } else if !parser.at(close_kind.clone()) {
                        break;
                    }
                }
            }
        })
    }

    fn parse_delimited_with<F>(
        &mut self,
        open_kind: TokenKind,
        close_kind: TokenKind,
        kind: SyntaxKind,
        body: F,
    ) -> CstNode
    where
        F: FnOnce(&mut Self, &mut Vec<CstNode>),
    {
        let start = self.pos;
        let open = if self.at(open_kind.clone()) {
            self.bump()
        } else {
            self.error_expected(start, open_kind.clone(), "expected opening delimiter");
            return CstNode::new(kind, start, self.pos, Vec::new());
        };
        let mut children = Vec::new();
        body(self, &mut children);
        if self.at(close_kind.clone()) {
            self.bump();
        } else {
            self.unclosed(open, close_kind);
        }
        CstNode::new(kind, start, self.pos, children)
    }

    fn parse_expression(&mut self, minimum_precedence: u8) -> Option<CstNode> {
        if self.at_eof() || self.is_expression_terminator() {
            return None;
        }
        let mut left = self.parse_prefix()?;
        loop {
            if self.at(TokenKind::LeftParen) {
                let arguments = self.parse_delimited_with(
                    TokenKind::LeftParen,
                    TokenKind::RightParen,
                    SyntaxKind::Parenthesized,
                    |parser, children| {
                        while !parser.at_eof() && !parser.at(TokenKind::RightParen) {
                            if let Some(argument) = parser.parse_expression(0) {
                                children.push(argument);
                            } else {
                                parser.recover_one("expected call argument");
                            }
                            if parser.at(TokenKind::Comma) {
                                parser.bump();
                            } else if !parser.at(TokenKind::RightParen) {
                                break;
                            }
                        }
                    },
                );
                let end = arguments.end;
                left = CstNode::new(
                    SyntaxKind::CallExpression,
                    left.start,
                    end,
                    vec![left, arguments],
                );
                continue;
            }
            if self.at(TokenKind::LeftSquareBracket) {
                let index = self.parse_delimited_with(
                    TokenKind::LeftSquareBracket,
                    TokenKind::RightSquareBracket,
                    SyntaxKind::Bracketed,
                    |parser, children| {
                        if let Some(expression) = parser.parse_expression(0) {
                            children.push(expression);
                        }
                    },
                );
                left = CstNode::new(
                    SyntaxKind::IndexExpression,
                    left.start,
                    index.end,
                    vec![left, index],
                );
                continue;
            }
            if let Some(separator_len) = self.path_separator_len() {
                let member_start = left.start;
                for _ in 0..separator_len {
                    self.bump();
                }
                let mut children = vec![left];
                if self.at(TokenKind::Identifier) {
                    children.push(CstNode::leaf(SyntaxKind::NameReference, self.bump()));
                } else {
                    self.error_at(
                        member_start,
                        SyntaxDiagnosticKind::Lexical,
                        "expected name after member/path separator",
                    );
                }
                left = CstNode::new(
                    SyntaxKind::MemberExpression,
                    member_start,
                    self.pos,
                    children,
                );
                continue;
            }
            // Conditional expressions bind below logical-or and above
            // assignment, matching the strict compiler's grammar.  Both
            // branches recurse at conditional precedence so nested `?:`
            // expressions remain right associative.
            if self.at(TokenKind::QuestionMark) && minimum_precedence <= 2 {
                let condition_start = left.start;
                self.bump();
                let when_true = self.parse_expression(2);
                if self.at(TokenKind::Colon) {
                    self.bump();
                } else {
                    self.error_expected(
                        condition_start,
                        TokenKind::Colon,
                        "expected `:` in conditional expression",
                    );
                }
                let when_false = self.parse_expression(2);
                let end = when_false
                    .as_ref()
                    .map_or(self.pos, |expression| expression.end);
                let mut conditional_children = vec![left];
                if let Some(when_true) = when_true {
                    conditional_children.push(when_true);
                }
                if let Some(when_false) = when_false {
                    conditional_children.push(when_false);
                }
                left = CstNode::new(
                    SyntaxKind::ConditionalExpression,
                    condition_start,
                    end,
                    conditional_children,
                );
                continue;
            }
            if matches!(
                self.current_kind(),
                Some(TokenKind::Increment | TokenKind::Decrement)
            ) {
                let start = left.start;
                self.bump();
                left = CstNode::new(SyntaxKind::UnaryExpression, start, self.pos, vec![left]);
                continue;
            }
            let Some((precedence, assignment)) = self.binary_precedence() else {
                break;
            };
            if precedence < minimum_precedence {
                break;
            }
            self.bump();
            let next_minimum = if assignment {
                precedence
            } else {
                precedence + 1
            };
            let Some(right) = self.parse_expression(next_minimum) else {
                self.error_at(
                    left.end,
                    SyntaxDiagnosticKind::Lexical,
                    "expected right-hand expression",
                );
                break;
            };
            let kind = if assignment {
                SyntaxKind::AssignmentExpression
            } else {
                SyntaxKind::BinaryExpression
            };
            left = CstNode::new(kind, left.start, right.end, vec![left, right]);
        }
        Some(left)
    }

    fn parse_prefix(&mut self) -> Option<CstNode> {
        if self.at_eof() || self.is_expression_terminator() {
            return None;
        }
        let start = self.pos;
        if matches!(
            self.current_kind(),
            Some(
                TokenKind::Minus
                    | TokenKind::Plus
                    | TokenKind::BooleanNot
                    | TokenKind::Tilde
                    | TokenKind::Increment
                    | TokenKind::Decrement
            )
        ) {
            self.bump();
            let child = self.parse_prefix();
            let end = child.as_ref().map_or(self.pos, |node| node.end);
            return Some(CstNode::new(
                SyntaxKind::UnaryExpression,
                start,
                end,
                child.into_iter().collect(),
            ));
        }
        if self.at(TokenKind::LeftParen) {
            return Some(self.parse_parenthesized());
        }
        if self.at(TokenKind::LeftSquareBracket) {
            return Some(self.parse_vector_literal());
        }
        if self.current_text_is("match") {
            return Some(self.parse_match_expression());
        }
        let token = self.bump();
        let kind = match token_kind(self, token) {
            TokenKind::Identifier => SyntaxKind::NameReference,
            TokenKind::Integer
            | TokenKind::HexInteger
            | TokenKind::BinaryInteger
            | TokenKind::OctalInteger
            | TokenKind::Float
            | TokenKind::String
            | TokenKind::HashedString => SyntaxKind::LiteralExpression,
            TokenKind::Keyword(
                Keyword::ObjectSelf
                | Keyword::ObjectInvalid
                | Keyword::EngineNumStructuresDefinition
                | Keyword::EngineStructureDefinition
                | Keyword::JsonNull
                | Keyword::JsonFalse
                | Keyword::JsonTrue
                | Keyword::JsonObject
                | Keyword::JsonArray
                | Keyword::JsonString
                | Keyword::LocationInvalid,
            ) => SyntaxKind::LiteralExpression,
            _ => SyntaxKind::ErrorNode,
        };
        Some(CstNode::leaf(kind, start))
    }

    fn binary_precedence(&self) -> Option<(u8, bool)> {
        let kind = self.current_kind()?;
        let precedence = match kind {
            TokenKind::Assign
            | TokenKind::AssignMinus
            | TokenKind::AssignPlus
            | TokenKind::AssignMultiply
            | TokenKind::AssignDivide
            | TokenKind::AssignModulus
            | TokenKind::AssignAnd
            | TokenKind::AssignXor
            | TokenKind::AssignOr
            | TokenKind::AssignShiftLeft
            | TokenKind::AssignShiftRight
            | TokenKind::AssignUnsignedShiftRight => (1, true),
            TokenKind::LogicalOr => (2, false),
            TokenKind::LogicalAnd => (3, false),
            TokenKind::InclusiveOr => (4, false),
            TokenKind::ExclusiveOr => (5, false),
            TokenKind::BooleanAnd => (6, false),
            TokenKind::EqualEqual | TokenKind::NotEqual => (7, false),
            TokenKind::GreaterThan
            | TokenKind::GreaterEqual
            | TokenKind::LessThan
            | TokenKind::LessEqual => (8, false),
            TokenKind::ShiftLeft | TokenKind::ShiftRight | TokenKind::UnsignedShiftRight => {
                (9, false)
            }
            TokenKind::Plus | TokenKind::Minus => (10, false),
            TokenKind::Multiply | TokenKind::Divide | TokenKind::Modulus => (11, false),
            _ => return None,
        };
        Some(precedence)
    }

    fn path_separator_len(&self) -> Option<usize> {
        if self.at(TokenKind::StructurePartSpecify) {
            Some(1)
        } else if self.at(TokenKind::Colon)
            && self.token_kind_at(self.pos + 1) == Some(&TokenKind::Colon)
        {
            Some(2)
        } else {
            None
        }
    }

    fn parse_vector_literal(&mut self) -> CstNode {
        self.parse_delimited(
            SyntaxKind::VectorLiteral,
            TokenKind::LeftSquareBracket,
            TokenKind::RightSquareBracket,
            true,
        )
    }

    fn looks_like_function(&self) -> bool {
        let Some(type_end) = self.type_end(self.pos) else {
            return false;
        };
        self.token_kind_at(type_end) == Some(&TokenKind::Identifier)
            && self.token_kind_at(type_end + 1) == Some(&TokenKind::LeftParen)
    }

    fn looks_like_declaration(&self) -> bool {
        let Some(type_end) = self.type_end(self.pos) else {
            return false;
        };
        self.token_kind_at(type_end) == Some(&TokenKind::Identifier)
            && self.token_kind_at(type_end + 1) != Some(&TokenKind::LeftParen)
    }

    fn looks_like_type_start(&self) -> bool {
        self.type_end(self.pos).is_some()
    }

    fn type_end(&self, start: usize) -> Option<usize> {
        let mut index = start;
        if self.keyword_at(index) == Some(Keyword::Const) {
            index += 1;
        }
        if self.keyword_at(index) == Some(Keyword::Struct) {
            index += 1;
            if self.token_kind_at(index) == Some(&TokenKind::Identifier) {
                index += 1;
            } else {
                return None;
            }
            return Some(index);
        }
        if self.is_builtin_type(index) || self.token_kind_at(index) == Some(&TokenKind::Identifier)
        {
            Some(index + 1)
        } else {
            None
        }
    }

    fn parse_type(&mut self) -> CstNode {
        let start = self.pos;
        let end = self
            .type_end(start)
            .unwrap_or(start + usize::from(!self.at_eof()));
        while self.pos < end {
            self.bump();
        }
        CstNode::new(SyntaxKind::Type, start, self.pos, Vec::new())
    }

    fn is_builtin_type(&self, index: usize) -> bool {
        matches!(
            self.keyword_at(index),
            Some(
                Keyword::Int
                    | Keyword::Float
                    | Keyword::String
                    | Keyword::Object
                    | Keyword::Vector
                    | Keyword::Action
                    | Keyword::Void
            )
        )
    }

    fn is_expression_terminator(&self) -> bool {
        matches!(
            self.current_kind(),
            Some(
                TokenKind::Semicolon
                    | TokenKind::Comma
                    | TokenKind::Colon
                    | TokenKind::RightParen
                    | TokenKind::RightSquareBracket
                    | TokenKind::RightBrace
            )
        )
    }

    fn synchronize(&mut self, kinds: &[TokenKind]) {
        while !self.at_eof() && !kinds.iter().any(|kind| self.at(kind.clone())) {
            self.bump();
        }
    }

    fn recover_one(&mut self, message: &str) {
        if !self.at_eof() {
            let index = self.pos;
            self.bump();
            self.error_at(index, SyntaxDiagnosticKind::Lexical, message);
        }
    }

    fn parse_unmatched_delimiter(&mut self) -> CstNode {
        let start = self.pos;
        let kind = self.current_kind().cloned().unwrap_or(TokenKind::Eof);
        let token = self.bump();
        self.error_at(
            start,
            SyntaxDiagnosticKind::UnmatchedDelimiter,
            format!("unmatched closing delimiter {:?}", kind),
        );
        CstNode::new(
            SyntaxKind::ErrorNode,
            start,
            self.pos,
            vec![CstNode::leaf(SyntaxKind::Punctuation, token)],
        )
    }

    fn unclosed(&mut self, open: usize, close: TokenKind) {
        let span = self
            .tokens
            .get(open)
            .map(|entry| entry.token.span)
            .unwrap_or_else(|| {
                Span::new(
                    self.tokens.first().map_or_else(
                        || nwscript::compiler::SourceId::new(0),
                        |entry| entry.token.span.source_id,
                    ),
                    0,
                    0,
                )
            });
        let range = self
            .source
            .byte_range_to_utf8(span.start..self.source.byte_len());
        self.diagnostics.push(SyntaxDiagnostic {
            kind: SyntaxDiagnosticKind::UnclosedDelimiter,
            range,
            message: format!("unclosed delimiter; expected {:?}", close),
            compiler: None,
        });
    }

    fn error_expected(&mut self, index: usize, expected: TokenKind, message: &str) {
        self.error_at(
            index,
            SyntaxDiagnosticKind::Lexical,
            format!("{message}: {:?}", expected),
        );
    }

    fn error_at(&mut self, index: usize, kind: SyntaxDiagnosticKind, message: impl Into<String>) {
        let range = self
            .tokens
            .get(index.min(self.end.saturating_sub(1)))
            .map(|entry| {
                self.source
                    .byte_range_to_utf8(entry.token.span.start..entry.token.span.end)
            })
            .unwrap_or(self.source.utf8_len()..self.source.utf8_len());
        self.diagnostics.push(SyntaxDiagnostic {
            kind,
            range,
            message: message.into(),
            compiler: None,
        });
    }

    fn has_line_break_between(&self, left: usize, right: usize) -> bool {
        let Some(left) = self.tokens.get(left) else {
            return false
        };
        let Some(right) = self.tokens.get(right) else {
            return false
        };
        let range = self
            .source
            .byte_range_to_utf8(left.token.span.end..right.token.span.start);
        self.source
            .text()
            .get(range)
            .is_some_and(|text| text.contains(['\r', '\n']))
    }

    fn at_eof(&self) -> bool {
        self.pos >= self.end
    }

    fn at(&self, kind: TokenKind) -> bool {
        self.current_kind() == Some(&kind)
    }

    fn at_unexpected_closing(&self) -> bool {
        matches!(
            self.current_kind(),
            Some(TokenKind::RightParen | TokenKind::RightSquareBracket | TokenKind::RightBrace)
        )
    }

    fn current_kind(&self) -> Option<&TokenKind> {
        self.tokens.get(self.pos).map(|entry| &entry.token.kind)
    }

    fn is_open_delimiter(&self) -> bool {
        self.current_kind().is_some_and(is_open_delimiter_kind)
    }

    fn token_kind_at(&self, index: usize) -> Option<&TokenKind> {
        self.tokens.get(index).map(|entry| &entry.token.kind)
    }

    fn keyword_at(&self, index: usize) -> Option<Keyword> {
        match self.token_kind_at(index)? {
            TokenKind::Keyword(keyword) => Some(*keyword),
            _ => None,
        }
    }

    fn keyword_is(&self, keyword: Keyword) -> bool {
        self.keyword_at(self.pos) == Some(keyword)
    }

    fn current_text_is(&self, text: &str) -> bool {
        self.tokens
            .get(self.pos)
            .is_some_and(|entry| entry.token.text.eq_ignore_ascii_case(text))
    }

    fn token_keyword(&self, index: usize) -> Option<Keyword> {
        self.keyword_at(index)
    }

    fn bump(&mut self) -> usize {
        let index = self.pos;
        if self.pos < self.tokens.len() {
            self.pos += 1;
        }
        index
    }
}

fn token_kind(parser: &GrammarParser<'_>, index: usize) -> TokenKind {
    parser
        .tokens
        .get(index)
        .map_or(TokenKind::Eof, |entry| entry.token.kind.clone())
}

fn is_open_delimiter_kind(kind: &TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::LeftParen | TokenKind::LeftSquareBracket | TokenKind::LeftBrace
    )
}

fn open_close(kind: &TokenKind) -> Option<TokenKind> {
    match kind {
        TokenKind::LeftParen => Some(TokenKind::RightParen),
        TokenKind::LeftSquareBracket => Some(TokenKind::RightSquareBracket),
        TokenKind::LeftBrace => Some(TokenKind::RightBrace),
        _ => None,
    }
}

fn emit_node(
    node: &CstNode,
    tokens: &[SignificantToken],
    elements: &[LexicalElement],
    source: &SourceText,
    builder: &mut GreenNodeBuilder<'_>,
) {
    builder.start_node(NwScriptLanguage::kind_to_raw(node.kind));
    let start_element = if node.kind == SyntaxKind::Root {
        0
    } else {
        boundary(tokens, elements.len(), node.start)
    };
    let end_element = if node.kind == SyntaxKind::Root {
        elements.len()
    } else {
        boundary(tokens, elements.len(), node.end)
    };
    let mut cursor = start_element;
    for child in &node.children {
        let child_start = boundary(tokens, elements.len(), child.start);
        let child_end = boundary(tokens, elements.len(), child.end);
        if child_start < cursor || child_end > end_element {
            continue;
        }
        emit_elements(cursor..child_start, elements, source, builder);
        emit_node(child, tokens, elements, source, builder);
        cursor = child_end;
    }
    emit_elements(cursor..end_element, elements, source, builder);
    builder.finish_node();
}

fn boundary(tokens: &[SignificantToken], element_len: usize, index: usize) -> usize {
    tokens
        .get(index)
        .map_or(element_len, |entry| entry.element_index)
}

fn emit_elements(
    range: Range<usize>,
    elements: &[LexicalElement],
    source: &SourceText,
    builder: &mut GreenNodeBuilder<'_>,
) {
    for element in elements.get(range).into_iter().flatten() {
        match element {
            LexicalElement::Token(token) => builder.token(
                NwScriptLanguage::kind_to_raw(token_syntax_kind(&token.kind)),
                token_text(source, token.span),
            ),
            LexicalElement::Trivia(trivia) => builder.token(
                NwScriptLanguage::kind_to_raw(trivia_syntax_kind(trivia.kind)),
                token_text(source, trivia.span),
            ),
            LexicalElement::Error(error) => builder.token(
                NwScriptLanguage::kind_to_raw(SyntaxKind::ErrorToken),
                token_text(source, error.span),
            ),
            LexicalElement::UnknownByte {
                span, ..
            } => builder.token(
                NwScriptLanguage::kind_to_raw(SyntaxKind::Unknown),
                token_text(source, *span),
            ),
        }
    }
}
