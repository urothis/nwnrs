//! Builds a Rowan tree even for incomplete scripts. The tree preserves
//! malformed text, unknown bytes, comments and whitespace. The compiler
//! checks whether the script is valid.

use std::{fmt, ops::Range};

use nwscript::compiler::{
    LexerError, LexicalElement, SourceFile, SourceId, Span, Token, TokenKind, lex_bytes_lossless,
    lex_source_lossless,
};
use rowan::{
    GreenNode, GreenNodeData, GreenToken, GreenTokenData, Language, NodeOrToken,
    SyntaxNode as RowanSyntaxNode, SyntaxToken as RowanSyntaxToken,
};

use crate::text::{EncodingDiagnostic, EncodingDiagnosticKind, SourceText};

mod format;
mod parser;

pub use format::{FormatOptions, TextEdit, format_document, format_on_type, format_range};

/// Rowan language marker for NWScript syntax trees.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NwScriptLanguage {}

/// Syntax-tree node and token kinds.
///
/// Token kinds are broad where the compiler carries additional payload (for
/// example the particular keyword). The canonical
/// [`nwscript::compiler::TokenKind`] remains available from each parsed token's
/// source range and is never replaced by this presentation enum.
#[repr(u16)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SyntaxKind {
    /// Root node of a source file.
    Root = 0,
    /// A brace-delimited block.
    Block,
    /// A parenthesized expression or parameter list.
    Parenthesized,
    /// A square-bracket-delimited expression or attribute body.
    Bracketed,
    /// A `#[...]` extension attribute.
    Attribute,
    /// A `#include` directive.
    IncludeDirective,
    /// A `#define` directive.
    DefineDirective,
    /// A recovery node for an unmatched delimiter.
    ErrorNode,
    /// Whitespace token.
    Whitespace,
    /// Line-comment token.
    LineComment,
    /// Block-comment token.
    BlockComment,
    /// Identifier token.
    Identifier,
    /// Keyword or builtin token.
    Keyword,
    /// Integer literal token.
    Integer,
    /// Floating-point literal token.
    Float,
    /// String literal token.
    String,
    /// Punctuation or operator token.
    Punctuation,
    /// End-of-file token.
    Eof,
    /// An unknown byte retained for lossless editing.
    Unknown,
    /// A lexical error token.
    ErrorToken,
    /// A complete function definition.
    FunctionDefinition,
    /// A function declaration without a body.
    FunctionPrototype,
    /// A structure definition.
    StructDefinition,
    /// An enum definition or enum-like extension declaration.
    EnumDefinition,
    /// A type alias declaration.
    TypeAlias,
    /// A preprocessor macro definition.
    MacroDefinition,
    /// A function parameter list.
    ParameterList,
    /// Function parameter.
    Parameter,
    /// A type specifier.
    Type,
    /// A declaration statement or global declaration.
    Declaration,
    /// Variable declarator.
    VariableDeclarator,
    /// An `if` statement.
    IfStatement,
    /// A `while` statement.
    WhileStatement,
    /// A `do ... while` statement.
    DoWhileStatement,
    /// A `for` statement.
    ForStatement,
    /// A `switch` statement.
    SwitchStatement,
    /// A switch case clause.
    CaseClause,
    /// A return statement.
    ReturnStatement,
    /// A break statement.
    BreakStatement,
    /// A continue statement.
    ContinueStatement,
    /// An expression statement.
    ExpressionStatement,
    /// A function call expression.
    CallExpression,
    /// A member access expression.
    MemberExpression,
    /// An index expression.
    IndexExpression,
    /// A binary expression.
    BinaryExpression,
    /// A unary expression.
    UnaryExpression,
    /// An assignment expression.
    AssignmentExpression,
    /// A literal expression.
    LiteralExpression,
    /// A name/reference expression.
    NameReference,
    /// An exhaustive `match` expression from the authored extension syntax.
    MatchExpression,
    /// Arm of a `match` expression.
    MatchArm,
    /// A balanced bang-macro invocation.
    MacroInvocation,
    /// A compile-time `static_assert` invocation.
    StaticAssert,
    /// A balanced macro token tree.
    TokenTree,
    /// A conditional `condition ? when_true : when_false` expression.
    ConditionalExpression,
    /// A constant vector literal such as `[1.0, 2.0, 3.0]`.
    VectorLiteral,
}

impl Language for NwScriptLanguage {
    type Kind = SyntaxKind;

    fn kind_from_raw(raw: rowan::SyntaxKind) -> Self::Kind {
        // All trees in this crate are built from SyntaxKind, but treating an
        // invalid raw value as an error keeps inspection robust for persisted
        // or foreign trees.
        match raw.0 {
            0 => SyntaxKind::Root,
            1 => SyntaxKind::Block,
            2 => SyntaxKind::Parenthesized,
            3 => SyntaxKind::Bracketed,
            4 => SyntaxKind::Attribute,
            5 => SyntaxKind::IncludeDirective,
            6 => SyntaxKind::DefineDirective,
            7 => SyntaxKind::ErrorNode,
            8 => SyntaxKind::Whitespace,
            9 => SyntaxKind::LineComment,
            10 => SyntaxKind::BlockComment,
            11 => SyntaxKind::Identifier,
            12 => SyntaxKind::Keyword,
            13 => SyntaxKind::Integer,
            14 => SyntaxKind::Float,
            15 => SyntaxKind::String,
            16 => SyntaxKind::Punctuation,
            17 => SyntaxKind::Eof,
            18 => SyntaxKind::Unknown,
            19 => SyntaxKind::ErrorToken,
            20 => SyntaxKind::FunctionDefinition,
            21 => SyntaxKind::FunctionPrototype,
            22 => SyntaxKind::StructDefinition,
            23 => SyntaxKind::EnumDefinition,
            24 => SyntaxKind::TypeAlias,
            25 => SyntaxKind::MacroDefinition,
            26 => SyntaxKind::ParameterList,
            27 => SyntaxKind::Parameter,
            28 => SyntaxKind::Type,
            29 => SyntaxKind::Declaration,
            30 => SyntaxKind::VariableDeclarator,
            31 => SyntaxKind::IfStatement,
            32 => SyntaxKind::WhileStatement,
            33 => SyntaxKind::DoWhileStatement,
            34 => SyntaxKind::ForStatement,
            35 => SyntaxKind::SwitchStatement,
            36 => SyntaxKind::CaseClause,
            37 => SyntaxKind::ReturnStatement,
            38 => SyntaxKind::BreakStatement,
            39 => SyntaxKind::ContinueStatement,
            40 => SyntaxKind::ExpressionStatement,
            41 => SyntaxKind::CallExpression,
            42 => SyntaxKind::MemberExpression,
            43 => SyntaxKind::IndexExpression,
            44 => SyntaxKind::BinaryExpression,
            45 => SyntaxKind::UnaryExpression,
            46 => SyntaxKind::AssignmentExpression,
            47 => SyntaxKind::LiteralExpression,
            48 => SyntaxKind::NameReference,
            49 => SyntaxKind::MatchExpression,
            50 => SyntaxKind::MatchArm,
            51 => SyntaxKind::MacroInvocation,
            52 => SyntaxKind::StaticAssert,
            53 => SyntaxKind::TokenTree,
            54 => SyntaxKind::ConditionalExpression,
            55 => SyntaxKind::VectorLiteral,
            _ => SyntaxKind::ErrorNode,
        }
    }

    fn kind_to_raw(kind: Self::Kind) -> rowan::SyntaxKind {
        rowan::SyntaxKind(kind as u16)
    }
}

/// A Rowan syntax node.
pub type SyntaxNode = RowanSyntaxNode<NwScriptLanguage>;
/// A Rowan syntax token.
pub type SyntaxToken = RowanSyntaxToken<NwScriptLanguage>;
/// A Rowan node-or-token element.
pub type SyntaxNodeRef = SyntaxNode;
/// Backwards-compatible explicit token alias for analysis code.
pub type SyntaxTokenRef = SyntaxToken;
/// A Rowan node-or-token element.
pub type SyntaxElement = NodeOrToken<SyntaxNode, SyntaxToken>;

/// Classification of a recoverable syntax diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SyntaxDiagnosticKind {
    /// A lexer diagnostic from the canonical compiler vocabulary.
    Lexical,
    /// An unmatched closing delimiter.
    UnmatchedDelimiter,
    /// A delimiter left open at end of file.
    UnclosedDelimiter,
    /// A source character that cannot be represented by the compiler.
    Encoding,
}

/// An editor syntax diagnostic in UTF-8 offsets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxDiagnostic {
    /// Diagnostic category.
    pub kind:     SyntaxDiagnosticKind,
    /// UTF-8 byte range in the editor text.
    pub range:    Range<usize>,
    /// Human-readable message.
    pub message:  String,
    /// Canonical compiler error when this originated in the lexer.
    pub compiler: Option<LexerError>,
}

impl SyntaxDiagnostic {
    fn lexical(error: LexerError, source: &SourceText) -> Self {
        Self {
            kind:     SyntaxDiagnosticKind::Lexical,
            range:    source.byte_range_to_utf8(error.span.start..error.span.end),
            message:  error.message.clone(),
            compiler: Some(error),
        }
    }
}

impl fmt::Display for SyntaxDiagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SyntaxDiagnostic {}

/// A parsed source file and its immutable Rowan tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parse {
    green:       GreenNode,
    source:      SourceText,
    diagnostics: Vec<SyntaxDiagnostic>,
    source_id:   SourceId,
}

impl Parse {
    /// Returns the typed root node.
    #[must_use]
    pub fn syntax(&self) -> SyntaxNode {
        SyntaxNode::new_root(self.green.clone())
    }

    /// Alias for [`Parse::syntax`] used by analysis clients.
    #[must_use]
    pub fn root(&self) -> SyntaxNodeRef {
        self.syntax()
    }

    /// Returns the reversible source text used to build this tree.
    #[must_use]
    pub fn source(&self) -> &SourceText {
        &self.source
    }

    /// Returns the original source identifier.
    #[must_use]
    pub const fn source_id(&self) -> SourceId {
        self.source_id
    }

    /// Returns all lexical, encoding, and structural diagnostics.
    #[must_use]
    pub fn diagnostics(&self) -> &[SyntaxDiagnostic] {
        &self.diagnostics
    }

    /// Returns the full tree text. For a source loaded from bytes this is the
    /// decoded editor view; use [`Parse::source`] for exact compiler bytes.
    #[must_use]
    pub fn text(&self) -> &str {
        self.source.text()
    }

    /// Returns a new parse after applying a complete source replacement.
    ///
    /// The function is pure and performs a complete parse. Use
    /// [`Parse::reparse_range`] when an edit can be isolated to one root
    /// item and immutable green subtrees should be shared.
    #[must_use]
    pub fn reparse(&self, bytes: &[u8]) -> Self {
        parse_bytes(self.source_id, bytes)
    }

    /// Replaces a compiler-byte range and reparses its smallest safe root item.
    ///
    /// When the edit is wholly inside one top-level declaration, definition,
    /// or directive, only that item's fragment is lexed and parsed and its
    /// green subtree is spliced into the old root. Edits crossing an item
    /// boundary use a complete lossless fallback and still share provably
    /// unchanged green siblings.
    #[must_use]
    pub fn reparse_range(&self, range: Range<usize>, replacement: &[u8]) -> Self {
        let start = range.start.min(self.source.byte_len());
        let end = range.end.min(self.source.byte_len()).max(start);
        if let Some(reparsed) = self.reparse_subtree(start, end, replacement) {
            return reparsed;
        }
        self.reparse_full_range(start, end, replacement)
    }

    fn reparse_full_range(&self, start: usize, end: usize, replacement: &[u8]) -> Self {
        let bytes = apply_byte_edit(self.source.bytes(), start, end, replacement);
        let mut reparsed = parse_bytes(self.source_id, &bytes);
        let old_range = self.source.byte_range_to_utf8(start..end);
        let new_range = reparsed
            .source
            .byte_range_to_utf8(start..start.saturating_add(replacement.len()));
        if !replacement.is_empty() {
            let spliced =
                splice_unchanged_green(&self.green, &reparsed.green, old_range, new_range);
            // Green sharing is an optimization, never a source of semantic
            // loss.  If a recovery-shape change makes the conservative
            // candidate differ in text, retain the freshly parsed tree.
            if spliced == reparsed.green {
                reparsed.green = spliced;
            }
        }
        reparsed
    }

    /// Parses one direct root item and splices it into the old root.
    ///
    /// A range crossing root-item boundaries is rejected and uses
    /// [`Self::reparse_full_range`]. The fast path therefore never gives a
    /// fragment parser an incomplete surrounding declaration or body.
    fn reparse_subtree(&self, start: usize, end: usize, replacement: &[u8]) -> Option<Self> {
        let old_edit = self.source.byte_range_to_utf8(start..end);
        let root = self.syntax();
        let mut target = None;
        for (index, element) in root.children_with_tokens().enumerate() {
            let NodeOrToken::Node(node) = element else {
                continue;
            };
            let text_range = node.text_range();
            let node_start = usize::from(text_range.start());
            let node_end = usize::from(text_range.end());
            if old_edit.start >= node_start
                && old_edit.end <= node_end
                && old_edit.start < node_end
                && old_edit.end > node_start
                && !(old_edit.start == node_start && old_edit.end == node_end)
            {
                target = Some((index, node, node_start..node_end));
                break;
            }
        }
        let (child_index, old_node, old_utf8_range) = target?;
        let old_child = self.green.children().nth(child_index)?;
        let NodeOrToken::Node(old_child_data) = old_child else {
            return None;
        };
        let old_byte_range = self.source.utf8_range_to_bytes(old_utf8_range.clone());
        if start < old_byte_range.start || end > old_byte_range.end {
            return None;
        }
        let relative_start = start.saturating_sub(old_byte_range.start);
        let relative_end = end.saturating_sub(old_byte_range.start);
        let old_child_bytes = self.source.bytes().get(old_byte_range.clone())?;
        let fragment_bytes =
            apply_byte_edit(old_child_bytes, relative_start, relative_end, replacement);
        let fragment = parse_bytes(self.source_id, &fragment_bytes);
        // Recovery diagnostics can depend on delimiters outside a candidate
        // root item (for example an inserted `(` in a macro token tree).
        // Reusing that fragment would produce locally bounded spans instead
        // of the full parser's EOF-bounded diagnostics, so use the complete
        // parse whenever the fragment itself is recovering.
        if !fragment.diagnostics().is_empty() {
            return None;
        }
        // The fast path is valid only when the edited fragment still parses
        // as exactly one direct root item of the original kind.  Inserting a
        // delimiter into trailing trivia can move the insertion outside that
        // item; selecting the first matching node in that case would silently
        // drop the additional fragment nodes and their source bytes.
        let fragment_nodes = fragment.root().children().collect::<Vec<_>>();
        if fragment_nodes.len() != 1
            || fragment_nodes
                .first()
                .is_none_or(|fragment| fragment.kind() != old_node.kind())
        {
            return None;
        }
        let fragment_node = fragment_nodes.into_iter().next()?;
        let new_child = fragment_node.green().to_owned();
        let old_relative = self
            .source
            .byte_range_to_utf8(start..end)
            .start
            .saturating_sub(old_utf8_range.start)
            ..self
                .source
                .byte_range_to_utf8(start..end)
                .end
                .saturating_sub(old_utf8_range.start);
        let new_relative = fragment
            .source
            .byte_range_to_utf8(relative_start..relative_start.saturating_add(replacement.len()));
        // An empty replacement produces an empty range in the new tree.  A
        // zero-width green splice has no safe anchor for mapping old
        // children, so keep the freshly parsed fragment intact. Non-empty
        // edits retain the conservative subtree sharing path below.
        let spliced_child = if replacement.is_empty() {
            new_child
        } else {
            let spliced = splice_unchanged_green(
                &old_child_data.to_owned(),
                &new_child,
                old_relative,
                new_relative,
            );
            if spliced == new_child {
                spliced
            } else {
                new_child
            }
        };
        let bytes = apply_byte_edit(self.source.bytes(), start, end, replacement);
        let source = SourceText::from_bytes(&bytes);
        let green = self
            .green
            .replace_child(child_index, NodeOrToken::Node(spliced_child));
        let diagnostics = merge_subtree_diagnostics(
            &self.diagnostics,
            &self.source,
            &fragment,
            &source,
            old_utf8_range,
            old_byte_range,
            start,
            end,
            replacement.len(),
        );
        Some(Self {
            green,
            source,
            diagnostics,
            source_id: self.source_id,
        })
    }
}

fn apply_byte_edit(source: &[u8], start: usize, end: usize, replacement: &[u8]) -> Vec<u8> {
    let start = start.min(source.len());
    let end = end.min(source.len()).max(start);
    let mut bytes = Vec::with_capacity(
        start
            .saturating_add(replacement.len())
            .saturating_add(source.len().saturating_sub(end)),
    );
    if let Some(prefix) = source.get(..start) {
        bytes.extend_from_slice(prefix);
    }
    bytes.extend_from_slice(replacement);
    if let Some(suffix) = source.get(end..) {
        bytes.extend_from_slice(suffix);
    }
    bytes
}

#[allow(clippy::too_many_arguments)]
fn merge_subtree_diagnostics(
    old_diagnostics: &[SyntaxDiagnostic],
    old_source: &SourceText,
    fragment: &Parse,
    new_source: &SourceText,
    old_child_utf8: Range<usize>,
    old_child_bytes: Range<usize>,
    edit_start: usize,
    edit_end: usize,
    replacement_len: usize,
) -> Vec<SyntaxDiagnostic> {
    let mut diagnostics = Vec::new();
    for diagnostic in old_diagnostics {
        if diagnostic.range.start < old_child_utf8.end
            && diagnostic.range.end > old_child_utf8.start
        {
            continue;
        }
        let old_bytes = old_source.utf8_range_to_bytes(diagnostic.range.clone());
        let mapped_start = map_old_byte(old_bytes.start, edit_start, edit_end, replacement_len);
        let mapped_end = map_old_byte(old_bytes.end, edit_start, edit_end, replacement_len);
        let mut mapped = diagnostic.clone();
        mapped.range = new_source.byte_range_to_utf8(mapped_start..mapped_end);
        if let Some(compiler) = mapped.compiler.as_mut() {
            compiler.span.start =
                map_old_byte(compiler.span.start, edit_start, edit_end, replacement_len);
            compiler.span.end =
                map_old_byte(compiler.span.end, edit_start, edit_end, replacement_len);
        }
        diagnostics.push(mapped);
    }
    for diagnostic in fragment.diagnostics() {
        let relative_bytes = fragment
            .source()
            .utf8_range_to_bytes(diagnostic.range.clone());
        let global_start = old_child_bytes.start.saturating_add(relative_bytes.start);
        let global_end = old_child_bytes.start.saturating_add(relative_bytes.end);
        let mut mapped = diagnostic.clone();
        mapped.range = new_source.byte_range_to_utf8(global_start..global_end);
        if let Some(compiler) = mapped.compiler.as_mut() {
            compiler.span.start = old_child_bytes.start.saturating_add(compiler.span.start);
            compiler.span.end = old_child_bytes.start.saturating_add(compiler.span.end);
        }
        diagnostics.push(mapped);
    }
    diagnostics.sort_by_key(|diagnostic| (diagnostic.range.start, diagnostic.range.end));
    diagnostics
}

fn map_old_byte(
    offset: usize,
    edit_start: usize,
    edit_end: usize,
    replacement_len: usize,
) -> usize {
    if offset <= edit_start {
        offset
    } else if offset >= edit_end {
        edit_start
            .saturating_add(replacement_len)
            .saturating_add(offset.saturating_sub(edit_end))
    } else {
        edit_start.saturating_add(replacement_len)
    }
}

type GreenElement = NodeOrToken<GreenNode, GreenToken>;
type GreenElementRef<'a> = NodeOrToken<&'a GreenNodeData, &'a GreenTokenData>;

/// Reuses unchanged Rowan nodes outside an edit. Relative offsets let a suffix
/// move without rebuilding its nodes. Each candidate must match the kind,
/// length and full text at its mapped offset. For nodes that span the edit,
/// check their children and keep the new subtree if its shape changed.
fn splice_unchanged_green(
    old: &GreenNode,
    new: &GreenNode,
    old_range: Range<usize>,
    new_range: Range<usize>,
) -> GreenNode {
    let delta = new_range.end as isize
        - new_range.start as isize
        - (old_range.end as isize - old_range.start as isize);
    splice_green_node(old, new, 0, 0, &new_range, delta)
}

fn splice_green_node(
    old: &GreenNodeData,
    new: &GreenNodeData,
    old_base: usize,
    new_base: usize,
    new_range: &Range<usize>,
    delta: isize,
) -> GreenNode {
    let new_end = new_base.saturating_add(usize::from(new.text_len()));
    if new_end <= new_range.start || new_base >= new_range.end {
        return old.to_owned();
    }

    let mut children = Vec::new();
    let mut new_offset = 0usize;
    for new_child in new.children() {
        let child_len = green_element_text_len(&new_child);
        let child_start = new_base.saturating_add(new_offset);
        let child_end = child_start.saturating_add(child_len);
        let outside = child_end <= new_range.start || child_start >= new_range.end;
        let mapped_start = map_new_offset(child_start, new_range, delta);
        let old_offset = mapped_start.saturating_sub(old_base);
        let candidate = green_child_at(old, old_offset);
        let replacement = if let Some(candidate) = candidate {
            let same_kind = green_element_kind(&candidate) == green_element_kind(&new_child);
            let same_text = green_elements_match(&candidate, &new_child);
            match (candidate, new_child) {
                (NodeOrToken::Node(old_node), NodeOrToken::Node(new_node))
                    if same_kind && !outside =>
                {
                    NodeOrToken::Node(splice_green_node(
                        old_node,
                        new_node,
                        mapped_start,
                        child_start,
                        new_range,
                        delta,
                    ))
                }
                (NodeOrToken::Node(old_node), NodeOrToken::Node(_)) if same_kind && same_text => {
                    NodeOrToken::Node(old_node.to_owned())
                }
                (NodeOrToken::Token(old_token), NodeOrToken::Token(_))
                    if outside && same_kind && same_text =>
                {
                    NodeOrToken::Token(old_token.to_owned())
                }
                (_, new_child) => owned_green_element(new_child),
            }
        } else {
            owned_green_element(new_child)
        };
        children.push(replacement);
        new_offset = child_end.saturating_sub(new_base);
    }
    GreenNode::new(new.kind(), children)
}

fn map_new_offset(offset: usize, new_range: &Range<usize>, delta: isize) -> usize {
    if offset < new_range.end {
        offset
    } else if delta >= 0 {
        offset.saturating_sub(delta as usize)
    } else {
        offset.saturating_add(delta.unsigned_abs())
    }
}

fn green_child_at(node: &GreenNodeData, offset: usize) -> Option<GreenElementRef<'_>> {
    let mut cursor = 0usize;
    for child in node.children() {
        let length = green_element_text_len(&child);
        if cursor == offset {
            return Some(child);
        }
        cursor = cursor.saturating_add(length);
    }
    None
}

fn green_elements_match(left: &GreenElementRef<'_>, right: &GreenElementRef<'_>) -> bool {
    green_element_kind(left) == green_element_kind(right)
        && green_element_text_len(left) == green_element_text_len(right)
        && left.to_string() == right.to_string()
}

fn green_element_kind(element: &GreenElementRef<'_>) -> rowan::SyntaxKind {
    match element {
        NodeOrToken::Node(node) => node.kind(),
        NodeOrToken::Token(token) => token.kind(),
    }
}

fn green_element_text_len(element: &GreenElementRef<'_>) -> usize {
    match element {
        NodeOrToken::Node(node) => usize::from(node.text_len()),
        NodeOrToken::Token(token) => usize::from(token.text_len()),
    }
}

fn owned_green_element(element: GreenElementRef<'_>) -> GreenElement {
    match element {
        NodeOrToken::Node(node) => NodeOrToken::Node(node.to_owned()),
        NodeOrToken::Token(token) => NodeOrToken::Token(token.to_owned()),
    }
}

/// Parses losslessly from compiler bytes.
#[must_use]
pub fn parse_bytes(source_id: SourceId, bytes: &[u8]) -> Parse {
    let source = SourceText::from_bytes(bytes);
    let lexed = lex_bytes_lossless(source_id, bytes)
        .unwrap_or_else(|error| fallback_lossless(source_id, bytes, error));
    let mut parse = build_parse(source_id, source, lexed);
    append_encoding_diagnostics(&mut parse);
    parse
}

/// Parses an existing compiler source file without copying its identity.
#[must_use]
pub fn parse_source(source: &SourceFile) -> Parse {
    let editor_source = SourceText::from_bytes(source.bytes());
    let lexed = lex_source_lossless(source)
        .unwrap_or_else(|error| fallback_lossless(source.id, source.bytes(), error));
    let mut parse = build_parse(source.id, editor_source, lexed);
    append_encoding_diagnostics(&mut parse);
    parse
}

/// Parses edited Unicode text. Unrepresentable characters remain visible in the
/// editor tree and are reported through the parse diagnostics.
#[must_use]
pub fn parse_text(source_id: SourceId, text: impl Into<String>) -> Parse {
    let source = SourceText::from_str_lossy(text);
    let lexed = lex_bytes_lossless(source_id, source.bytes())
        .unwrap_or_else(|error| fallback_lossless(source_id, source.bytes(), error));
    let mut parse = build_parse(source_id, source, lexed);
    for diagnostic in parse.source.diagnostics() {
        parse.diagnostics.push(SyntaxDiagnostic {
            kind:     SyntaxDiagnosticKind::Encoding,
            range:    encoding_range(&parse.source, diagnostic),
            message:  diagnostic.message.clone(),
            compiler: None,
        });
    }
    parse
}

fn append_encoding_diagnostics(parse: &mut Parse) {
    for diagnostic in parse.source.diagnostics() {
        parse.diagnostics.push(SyntaxDiagnostic {
            kind:     SyntaxDiagnosticKind::Encoding,
            range:    encoding_range(&parse.source, diagnostic),
            message:  diagnostic.message.clone(),
            compiler: None,
        });
    }
}

fn encoding_range(source: &SourceText, diagnostic: &EncodingDiagnostic) -> Range<usize> {
    match diagnostic.kind {
        EncodingDiagnosticKind::UndefinedByte => {
            source.byte_range_to_utf8(diagnostic.offset..diagnostic.offset.saturating_add(1))
        }
        EncodingDiagnosticKind::UnrepresentableCharacter => {
            let start = diagnostic.offset.min(source.utf8_len());
            let width = source
                .text()
                .get(start..)
                .and_then(|text| text.chars().next())
                .map_or(0, char::len_utf8);
            start..start.saturating_add(width)
        }
    }
}

fn fallback_lossless(
    source_id: SourceId,
    bytes: &[u8],
    error: LexerError,
) -> nwscript::compiler::LosslessLexedSource {
    let mut elements = bytes
        .iter()
        .enumerate()
        .map(|(offset, byte)| LexicalElement::UnknownByte {
            span: Span::new(source_id, offset, offset + 1),
            byte: *byte,
        })
        .collect::<Vec<_>>();
    let marker_offset = error.span.start.min(bytes.len());
    elements.push(LexicalElement::Error(LexerError {
        code:    error.code,
        span:    Span::new(source_id, marker_offset, marker_offset),
        message: error.message.clone(),
    }));
    elements.push(LexicalElement::Token(Token::new(
        TokenKind::Eof,
        Span::new(source_id, bytes.len(), bytes.len()),
        "",
    )));
    nwscript::compiler::LosslessLexedSource {
        elements,
        tokens: vec![Token::new(
            TokenKind::Eof,
            Span::new(source_id, bytes.len(), bytes.len()),
            "",
        )],
        diagnostics: vec![error],
        trivia: Vec::new(),
    }
}

fn build_parse(
    source_id: SourceId,
    source: SourceText,
    lexed: nwscript::compiler::LosslessLexedSource,
) -> Parse {
    let (green, mut diagnostics) = parser::parse_lossless(&source, &lexed);
    diagnostics.extend(
        lexed
            .diagnostics
            .iter()
            .cloned()
            .map(|error| SyntaxDiagnostic::lexical(error, &source)),
    );
    Parse {
        green,
        source,
        diagnostics,
        source_id,
    }
}

fn token_syntax_kind(kind: &TokenKind) -> SyntaxKind {
    match kind {
        TokenKind::Eof => SyntaxKind::Eof,
        TokenKind::Identifier => SyntaxKind::Identifier,
        TokenKind::Integer
        | TokenKind::HexInteger
        | TokenKind::BinaryInteger
        | TokenKind::OctalInteger => SyntaxKind::Integer,
        TokenKind::Float => SyntaxKind::Float,
        TokenKind::String | TokenKind::HashedString => SyntaxKind::String,
        TokenKind::Keyword(_) => SyntaxKind::Keyword,
        _ => SyntaxKind::Punctuation,
    }
}

fn trivia_syntax_kind(kind: nwscript::compiler::LexicalTriviaKind) -> SyntaxKind {
    match kind {
        nwscript::compiler::LexicalTriviaKind::Whitespace => SyntaxKind::Whitespace,
        nwscript::compiler::LexicalTriviaKind::LineComment => SyntaxKind::LineComment,
        nwscript::compiler::LexicalTriviaKind::BlockComment => SyntaxKind::BlockComment,
    }
}

fn token_text(source: &SourceText, span: Span) -> &str {
    let range = source.byte_range_to_utf8(span.start..span.end);
    source.text().get(range).unwrap_or("")
}

/// Returns a text range in the source's UTF-8 coordinate space.
#[must_use]
pub fn span_to_utf8_range(source: &SourceText, span: Span) -> Range<usize> {
    source.byte_range_to_utf8(span.start..span.end)
}

/// Converts an encoding diagnostic to an editor syntax diagnostic.
#[must_use]
pub fn encoding_diagnostic(diagnostic: &EncodingDiagnostic) -> SyntaxDiagnostic {
    SyntaxDiagnostic {
        kind:     SyntaxDiagnosticKind::Encoding,
        range:    diagnostic.offset..diagnostic.offset,
        message:  diagnostic.message.clone(),
        compiler: None,
    }
}

#[cfg(test)]
mod tests {
    use nwscript::compiler::{Keyword, SourceId, TokenKind, lex_bytes};
    use rowan::WalkEvent;

    use super::{Parse, SyntaxKind, parse_bytes, parse_text};

    #[test]
    fn tree_is_lossless_for_valid_and_unknown_source_bytes() {
        let source = b"// c\nint main() { return 1; } `\xff";
        let parse = parse_bytes(SourceId::new(1), source);
        assert_eq!(parse.source().to_bytes().unwrap_or_default(), source);
        assert_eq!(parse.root().to_string(), parse.source().text());
        assert!(
            parse
                .root()
                .descendants()
                .any(|node| node.kind() == SyntaxKind::Block)
        );
        assert!(
            parse
                .root()
                .descendants_with_tokens()
                .filter_map(|element| element.into_token())
                .any(|token| token.kind() == SyntaxKind::Unknown)
        );
    }

    #[test]
    fn malformed_delimiters_are_represented_and_diagnosed() {
        let parse = parse_text(SourceId::new(2), "void f( { return 1;");
        assert!(parse.diagnostics().iter().any(|diagnostic| {
            diagnostic.kind == super::SyntaxDiagnosticKind::UnclosedDelimiter
        }));
        assert!(parse.root().descendants().any(|node| {
            node.kind() == SyntaxKind::Parenthesized || node.kind() == SyntaxKind::Block
        }));

        let unmatched = parse_text(SourceId::new(34), "void f() { return; ] }");
        assert!(unmatched.diagnostics().iter().any(|diagnostic| {
            diagnostic.kind == super::SyntaxDiagnosticKind::UnmatchedDelimiter
        }));
        assert!(
            unmatched
                .root()
                .descendants()
                .any(|node| node.kind() == SyntaxKind::ErrorNode)
        );
    }

    #[test]
    fn attributes_and_directives_have_structured_nodes() {
        let parse = parse_text(
            SourceId::new(3),
            "#include \"x.nss\"\n#[nwnrs::event::module_load::before]\n#define X 1",
        );
        let kinds: Vec<_> = parse.root().descendants().map(|node| node.kind()).collect();
        assert!(kinds.contains(&SyntaxKind::Attribute));
        assert!(kinds.contains(&SyntaxKind::IncludeDirective));
        assert!(kinds.contains(&SyntaxKind::DefineDirective));
        assert!(kinds.contains(&SyntaxKind::MacroDefinition));
    }

    #[test]
    fn recoverable_grammar_exposes_functions_declarations_and_expressions() {
        let parse = parse_text(
            SourceId::new(31),
            "int helper(int value);\nvoid main() { int x=helper(1); return; }",
        );
        let kinds: Vec<_> = parse.root().descendants().map(|node| node.kind()).collect();
        assert!(kinds.contains(&SyntaxKind::FunctionPrototype));
        assert!(kinds.contains(&SyntaxKind::FunctionDefinition));
        assert!(kinds.contains(&SyntaxKind::Declaration));
        assert!(kinds.contains(&SyntaxKind::CallExpression));
        assert!(kinds.contains(&SyntaxKind::ParameterList));
        assert!(parse.diagnostics().iter().all(|diagnostic| {
            diagnostic.kind != super::SyntaxDiagnosticKind::UnclosedDelimiter
        }));
    }

    #[test]
    fn recoverable_grammar_exposes_struct_enum_and_alias_nodes() {
        let parse = parse_text(
            SourceId::new(32),
            "struct Pair { int left; int right; }; enum Choice { First = 1 + 2 * 3, Second }; \
             typedef int Count;",
        );
        let kinds: Vec<_> = parse.root().descendants().map(|node| node.kind()).collect();
        assert!(kinds.contains(&SyntaxKind::StructDefinition));
        assert!(kinds.contains(&SyntaxKind::EnumDefinition));
        assert!(kinds.contains(&SyntaxKind::TypeAlias));
        let enum_entry = parse
            .root()
            .descendants()
            .find(|node| {
                node.kind() == SyntaxKind::Declaration && node.text().to_string().contains("First")
            })
            .expect("enum discriminant declaration");
        assert!(
            enum_entry
                .descendants()
                .any(|node| node.kind() == SyntaxKind::BinaryExpression)
        );
        let outer_binary = enum_entry
            .descendants()
            .find(|node| node.kind() == SyntaxKind::BinaryExpression)
            .expect("enum discriminant expression");
        assert!(
            outer_binary
                .descendants()
                .any(|node| node.kind() == SyntaxKind::BinaryExpression)
        );
    }

    #[test]
    fn authored_extension_surface_has_explicit_nodes() {
        let parse = parse_text(
            SourceId::new(33),
            r#"enum State : string { Idle = "idle", #[default] Active = "active" }
               type Alias = State;
               static_assert(1 ? 2 : 3, "assertion message");
               macro_rules! make_logger { ($name:ident) => { void Generated() {} } }
               void main() {
                   State value = State::Idle;
                   int x = value == State::Active ? 1 : 2;
                   vector v = [1.0, 2.0, 3.0];
                   int y = match x { 0 => 1, _ => { return; } };
                   tools::emit!(x);
               }"#,
        );
        let kinds: Vec<_> = parse.root().descendants().map(|node| node.kind()).collect();
        for expected in [
            SyntaxKind::EnumDefinition,
            SyntaxKind::Attribute,
            SyntaxKind::Type,
            SyntaxKind::TypeAlias,
            SyntaxKind::StaticAssert,
            SyntaxKind::ConditionalExpression,
            SyntaxKind::MacroDefinition,
            SyntaxKind::TokenTree,
            SyntaxKind::FunctionDefinition,
            SyntaxKind::MemberExpression,
            SyntaxKind::VectorLiteral,
            SyntaxKind::MatchExpression,
            SyntaxKind::MatchArm,
            SyntaxKind::MacroInvocation,
        ] {
            assert!(
                kinds.contains(&expected),
                "missing syntax node {expected:?}"
            );
        }
        assert_eq!(parse.root().to_string(), parse.text());
    }

    #[test]
    fn eof_is_present_and_tree_walk_is_balanced() {
        let parse = parse_text(SourceId::new(4), "int x;");
        assert!(
            parse
                .root()
                .descendants_with_tokens()
                .filter_map(|element| element.into_token())
                .any(|token| token.kind() == SyntaxKind::Eof)
        );
        let mut depth = 0usize;
        for event in parse.root().preorder_with_tokens() {
            match event {
                WalkEvent::Enter(_) => depth += 1,
                WalkEvent::Leave(_) => depth = depth.saturating_sub(1),
            }
        }
        assert_eq!(depth, 0);
    }

    #[test]
    fn canonical_keyword_kind_remains_available_in_source_lexer() {
        let parse = parse_text(SourceId::new(5), "if (x) return;");
        assert!(
            parse
                .root()
                .descendants_with_tokens()
                .filter_map(|element| element.into_token())
                .any(|token| token.kind() == SyntaxKind::Keyword)
        );
        let bytes = parse.source().to_bytes().unwrap_or_default();
        let tokens = nwscript::compiler::lex_bytes(SourceId::new(5), &bytes).unwrap_or_default();
        assert!(
            tokens
                .iter()
                .any(|token| token.kind == TokenKind::Keyword(Keyword::If))
        );
    }

    #[test]
    fn valid_cst_tokens_match_canonical_lexer_spans() {
        let source = b"void main(int value) { int result = value + 2; return result; }\n";
        let source_id = SourceId::new(35);
        let parse = parse_bytes(source_id, source);
        let canonical = lex_bytes(source_id, source).expect("strict lexer accepts source");
        let cst_tokens = parse
            .root()
            .descendants_with_tokens()
            .filter_map(|element| element.into_token())
            .filter(|token| {
                !matches!(
                    token.kind(),
                    SyntaxKind::Whitespace
                        | SyntaxKind::LineComment
                        | SyntaxKind::BlockComment
                        | SyntaxKind::ErrorToken
                        | SyntaxKind::Unknown
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(cst_tokens.len(), canonical.len());
        for (cst, compiler) in cst_tokens.iter().zip(canonical.iter()) {
            let utf8 = cst.text_range();
            let bytes = parse
                .source()
                .utf8_range_to_bytes(usize::from(utf8.start())..usize::from(utf8.end()));
            assert_eq!(bytes, compiler.span.start..compiler.span.end);
            assert_eq!(cst.text(), compiler.text);
        }
    }

    #[test]
    fn encoding_diagnostics_use_the_matching_editor_coordinate_space() {
        let decoded = parse_bytes(SourceId::new(8), &[b'a', 0x81, b'b']);
        let undefined = decoded
            .diagnostics()
            .iter()
            .find(|diagnostic| diagnostic.kind == super::SyntaxDiagnosticKind::Encoding)
            .expect("undefined byte diagnostic");
        assert_eq!(undefined.range, 1..4);

        let edited = parse_text(SourceId::new(9), "a😀b");
        let unrepresentable = edited
            .diagnostics()
            .iter()
            .find(|diagnostic| diagnostic.kind == super::SyntaxDiagnosticKind::Encoding)
            .expect("unrepresentable character diagnostic");
        assert_eq!(unrepresentable.range, 1..5);
    }

    #[test]
    fn range_reparse_splices_unchanged_green_siblings() {
        let source = "void first() { return 1; }\nvoid second() { return 2; }";
        let parse = parse_text(SourceId::new(6), source);
        let first = parse
            .root()
            .children()
            .find(|node| node.kind() == SyntaxKind::FunctionDefinition)
            .expect("first function node");
        let edit_start = source.find("return 2").expect("second body") + 7;
        let reparsed = parse.reparse_range(edit_start..edit_start + 1, b"3");
        assert_eq!(reparsed.text(), source.replace("return 2", "return 3"));
        let new_first = reparsed
            .root()
            .children()
            .find(|node| node.kind() == SyntaxKind::FunctionDefinition)
            .expect("reparsed first function node");
        assert!(std::ptr::eq(first.green(), new_first.green()));
    }

    #[test]
    fn boundary_edits_fall_back_without_losing_adjacent_items() {
        let source = "void first() {}\nvoid second() {}";
        let parse = parse_text(SourceId::new(7), source);
        let boundary = source.find("void second").expect("second item");
        let reparsed = parse.reparse_range(boundary..boundary, b"int value;\n");
        assert_eq!(
            reparsed.text(),
            "void first() {}\nint value;\nvoid second() {}"
        );
        assert!(
            reparsed
                .root()
                .descendants()
                .any(|node| node.kind() == SyntaxKind::Declaration)
        );
    }

    #[test]
    fn arbitrary_byte_documents_remain_lossless_and_terminating() {
        for byte in 0..=u8::MAX {
            let source = [byte, b' ', b'(', b'{', b'[', b')', b'}', b']'];
            let parse = parse_bytes(SourceId::new(u32::from(byte)), &source);
            assert_eq!(parse.root().to_string(), parse.source().text());
            assert!(usize::from(parse.root().text().len()) <= parse.source().utf8_len());
        }
    }

    #[test]
    fn deterministic_source_mutations_remain_lossless_and_terminating() {
        let seeds = [
            b"void main() { int value = 1 + 2; }".as_slice(),
            b"enum State { Idle = 1, Active } type Alias = State;".as_slice(),
            b"#include \"missing.nss\"\nvoid f(int x) { if (x) return; }".as_slice(),
        ];
        for seed in seeds {
            for position in 0..=seed.len() {
                let mut inserted = seed.to_vec();
                inserted.insert(position, b'@');
                let parse = parse_bytes(SourceId::new(36), &inserted);
                assert_eq!(parse.root().to_string(), parse.source().text());

                if position < inserted.len() {
                    let mut deleted = inserted.clone();
                    deleted.remove(position);
                    let parse = parse_bytes(SourceId::new(37), &deleted);
                    assert_eq!(parse.root().to_string(), parse.source().text());
                }
            }
            for length in 0..=seed.len() {
                let truncated = seed.get(..length).unwrap_or_default();
                let parse = parse_bytes(SourceId::new(38), truncated);
                assert_eq!(parse.root().to_string(), parse.source().text());
            }
        }
    }

    fn assert_lossless_balanced_and_valid(parse: &Parse) {
        assert_eq!(parse.root().to_string(), parse.source().text());
        let mut depth = 0usize;
        for event in parse.root().preorder_with_tokens() {
            match event {
                WalkEvent::Enter(_) => depth += 1,
                WalkEvent::Leave(_) => {
                    assert!(depth > 0, "Rowan traversal left more nodes than entered");
                    depth -= 1;
                }
            }
        }
        assert_eq!(depth, 0, "Rowan traversal did not close the root");

        let text = parse.text();
        for diagnostic in parse.diagnostics() {
            assert!(diagnostic.range.start <= diagnostic.range.end);
            assert!(diagnostic.range.end <= text.len());
            assert!(text.is_char_boundary(diagnostic.range.start));
            assert!(text.is_char_boundary(diagnostic.range.end));
            if let Some(compiler) = &diagnostic.compiler {
                assert!(compiler.span.start <= compiler.span.end);
                assert!(compiler.span.end <= parse.source().byte_len());
            }
        }
    }

    fn diagnostic_signatures(parse: &Parse) -> Vec<(usize, usize, String, String)> {
        let mut diagnostics = parse
            .diagnostics()
            .iter()
            .map(|diagnostic| {
                (
                    diagnostic.range.start,
                    diagnostic.range.end,
                    format!("{:?}", diagnostic.kind),
                    diagnostic.message.clone(),
                )
            })
            .collect::<Vec<_>>();
        diagnostics.sort();
        diagnostics
    }

    fn tree_signature(parse: &Parse) -> Vec<(SyntaxKind, String)> {
        parse
            .root()
            .descendants_with_tokens()
            .map(|element| (element.kind(), element.to_string()))
            .collect()
    }

    fn grammar_corpus() -> [&'static [u8]; 5] {
        [
            br#"#include "common.nss"
               #define SCALE 2
               #[nwnrs::event::module_load::before]
               int helper(int value);
               void main() {
                   int value = helper(1 + SCALE);
                   if (value) { value += 1; } else value--;
                   while (value < 4) value++;
                   do { value--; } while (value > 0);
                   for (int i = 0; i < 2; i++) { value += i; }
                   switch (value) { case 1: break; default: continue; }
                   return;
               }"#,
            br#"struct Pair { int left; int right; };
               enum Choice { First = 1 + 2 * 3, Second };
               typedef int Count;
               Count make_count(int input) { return input ? input : 0; }"#,
            br#"enum State : string { Idle = "idle", #[default] Active = "active" }
               type Alias = State;
               static_assert(1 ? 2 : 3, "assertion");
               vector make_vector() { return [1.0, 2.0, 3.0]; }"#,
            br#"macro_rules! make_logger { ($name:ident) => { void Generated() {} } }
               tools::emit!(x);
               void use_match(int x) {
                   int y = match x { 0 => 1, _ => { return; } };
                   y = (y + 1) * -2;
               }"#,
            br#"void expressions(vector v, int index) {
                   v[index].x = (v.x + 1) * 2;
                   foo(v, index); bar::baz!(v); return;
               }"#,
        ]
    }

    #[test]
    fn grammar_mutations_preserve_losslessness_and_reparse_equivalence() {
        for (seed_index, seed) in grammar_corpus().into_iter().enumerate() {
            let source_id = SourceId::new(100 + seed_index as u32);
            let original = parse_bytes(source_id, seed);
            assert_lossless_balanced_and_valid(&original);

            let mut positions = vec![0, seed.len() / 4, seed.len() / 2, seed.len()];
            positions.sort_unstable();
            positions.dedup();
            for (mutation_index, position) in positions.into_iter().enumerate() {
                let replacements: [&[u8]; 4] = [b"@", b"(", b"\xff", b"\r\n"];
                for (replacement_index, replacement) in replacements.into_iter().enumerate() {
                    let mut mutated = seed.to_vec();
                    mutated.splice(position..position, replacement.iter().copied());
                    let full = parse_bytes(source_id, &mutated);
                    assert_lossless_balanced_and_valid(&full);
                    let incremental = original.reparse_range(position..position, replacement);
                    assert_eq!(incremental.source(), full.source());
                    assert_eq!(incremental.root().to_string(), full.root().to_string());
                    assert_eq!(
                        diagnostic_signatures(&incremental),
                        diagnostic_signatures(&full)
                    );
                    assert_eq!(
                        tree_signature(&incremental),
                        tree_signature(&full),
                        "mutation {mutation_index}:{replacement_index} diverged"
                    );
                }
            }

            for (mutation_index, position) in [0, seed.len() / 3, seed.len() / 2]
                .into_iter()
                .filter(|position| *position < seed.len())
                .enumerate()
            {
                let mut mutated = seed.to_vec();
                mutated.remove(position);
                let full = parse_bytes(source_id, &mutated);
                assert_lossless_balanced_and_valid(&full);
                let incremental = original.reparse_range(position..position + 1, &[]);
                assert_eq!(incremental.source(), full.source());
                assert_eq!(incremental.root().to_string(), full.root().to_string());
                assert_eq!(
                    diagnostic_signatures(&incremental),
                    diagnostic_signatures(&full)
                );
                assert_eq!(
                    tree_signature(&incremental),
                    tree_signature(&full),
                    "deletion {mutation_index} diverged"
                );
            }
        }
    }

    #[test]
    fn arbitrary_byte_mutations_have_balanced_trees_and_valid_diagnostics() {
        for window in 0..=u8::MAX {
            let source = [
                window,
                window.wrapping_add(1),
                b'(',
                b'{',
                b'[',
                b'\n',
                b'\r',
            ];
            for edit in 0..source.len() {
                let mut mutated = source;
                mutated[edit] = window.wrapping_mul(37).wrapping_add(11);
                let parse = parse_bytes(SourceId::new(200 + u32::from(window)), &mutated);
                assert_lossless_balanced_and_valid(&parse);
            }
        }
    }

    #[test]
    fn incremental_reparse_shares_only_unchanged_green_subtrees() {
        let source =
            "void first() { int untouched = 1; return untouched; }\nvoid second() { return 2; }";
        let parse = parse_text(SourceId::new(300), source);
        let first = parse
            .root()
            .children()
            .find(|node| node.kind() == SyntaxKind::FunctionDefinition)
            .expect("first function node");
        let second = parse
            .root()
            .children()
            .filter(|node| node.kind() == SyntaxKind::FunctionDefinition)
            .nth(1)
            .expect("second function node");
        let edit = source.find("return 2").expect("second body") + 7;
        let reparsed = parse.reparse_range(edit..edit + 1, b"3");
        let new_first = reparsed
            .root()
            .children()
            .find(|node| node.kind() == SyntaxKind::FunctionDefinition)
            .expect("reparsed first function node");
        let new_second = reparsed
            .root()
            .children()
            .filter(|node| node.kind() == SyntaxKind::FunctionDefinition)
            .nth(1)
            .expect("reparsed second function node");
        assert!(std::ptr::eq(first.green(), new_first.green()));
        assert!(!std::ptr::eq(second.green(), new_second.green()));
        let edited = source.replace("return 2", "return 3");
        assert_eq!(
            reparsed.root().to_string(),
            parse.reparse(edited.as_bytes()).root().to_string()
        );
    }
}
