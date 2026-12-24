use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::{
    CancellationToken, Cancelled, LangSpec, Lexer, Script, SemanticFunctionRole,
    SemanticIncludePoint, SemanticScope, SemanticScopeId, SemanticSourceOrder,
    SemanticSymbolDefinition, SemanticSymbolId, SemanticSymbolKind, SourceBundle, SourceFile,
    SourceId, Span, Token, TokenKind, TopLevelItem, parse_tokens,
};

/// Declaration recovered by the canonical compiler parser from an incomplete
/// source file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveredDefinition {
    /// Stable compiler symbol identity.
    pub id:                SemanticSymbolId,
    /// Declared source name.
    pub name:              String,
    /// Compiler symbol category.
    pub kind:              SemanticSymbolKind,
    /// Exact identifier span.
    pub span:              Span,
    /// Full declaration span.
    pub declaration_span:  Span,
    /// Owning function or structure.
    pub container:         Option<SemanticSymbolId>,
    /// Whether this is an implementation rather than a declaration.
    pub is_implementation: bool,
}

/// Engine-structure type declared by `ENGINE_STRUCTURE_N`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveredEngineStructureDefinition {
    /// Engine structure type name.
    pub name:             String,
    /// Exact type-name span.
    pub span:             Span,
    /// Complete definition-line span.
    pub declaration_span: Span,
}

/// Recovered function parameter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveredFunctionParameter {
    /// Parameter name.
    pub name: String,
    /// Canonical source type label.
    pub ty:   String,
}

/// Callable signature recovered by the ordinary compiler parser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveredFunctionSignature {
    /// Function name.
    pub name:        String,
    /// Canonical return type label.
    pub return_type: String,
    /// Parameters in declaration order.
    pub parameters:  Vec<RecoveredFunctionParameter>,
    /// Full declaration or implementation span.
    pub span:        Span,
}

/// Recovers declarations from every independently parseable top-level region.
///
/// The recovering lexer supplies the canonical token vocabulary. Complete
/// sources are parsed once normally. If the full parse fails, this function
/// partitions only at balanced top-level declaration boundaries and sends
/// every partition back through the ordinary parser. It never reimplements
/// declaration grammar.
#[must_use]
pub fn recover_source_definitions(
    source: &SourceFile,
    langspec: Option<&LangSpec>,
) -> Vec<RecoveredDefinition> {
    recover_source_definitions_impl(source, langspec)
}

fn recover_source_definitions_impl(
    source: &SourceFile,
    langspec: Option<&LangSpec>,
) -> Vec<RecoveredDefinition> {
    let mut output = Vec::new();
    for (script, tokens) in recover_parsed_scripts(source, langspec) {
        output.extend(definitions_from_script(&script, &tokens));
    }
    output.sort_by_key(|definition| {
        (
            definition.span.source_id,
            definition.span.start,
            definition.span.end,
        )
    });
    output.dedup_by(|left, right| left.id == right.id && left.span == right.span);
    output
}

/// Recovers callable signatures from every independently parseable source
/// region.
#[must_use]
pub fn recover_function_signatures(
    source: &SourceFile,
    langspec: Option<&LangSpec>,
) -> Vec<RecoveredFunctionSignature> {
    recover_function_signatures_impl(source, langspec)
}

fn recover_function_signatures_impl(
    source: &SourceFile,
    langspec: Option<&LangSpec>,
) -> Vec<RecoveredFunctionSignature> {
    let mut output = Vec::new();
    for (script, _) in recover_parsed_scripts(source, langspec) {
        output.extend(script.items.iter().filter_map(|item| {
            let TopLevelItem::Function(function) = item else {
                return None;
            };
            Some(RecoveredFunctionSignature {
                name:        function.name.clone(),
                return_type: recovered_type_label(&function.return_type),
                parameters:  function
                    .parameters
                    .iter()
                    .map(|parameter| RecoveredFunctionParameter {
                        name: parameter.name.clone(),
                        ty:   recovered_type_label(&parameter.ty),
                    })
                    .collect(),
                span:        function.span,
            })
        }));
    }
    output.sort_by_key(|function| {
        (
            function.span.source_id,
            function.span.start,
            function.span.end,
        )
    });
    output.dedup_by(|left, right| left.name == right.name && left.span == right.span);
    output
}

/// Recovers engine-structure type definitions from a language-spec source.
///
/// The compiler lexer owns recognition of `ENGINE_STRUCTURE_N`; consumers do
/// not need to parse preprocessor-shaped source text independently.
#[must_use]
pub fn recover_engine_structure_definitions(
    source: &SourceFile,
) -> Vec<RecoveredEngineStructureDefinition> {
    let Ok(lexed) = Lexer::new(source.id, source.bytes()).lex_recovering() else {
        return Vec::new();
    };
    lexed
        .tokens
        .iter()
        .enumerate()
        .filter_map(|(index, token)| {
            if token.kind != TokenKind::Keyword(crate::Keyword::EngineStructureDefinition) {
                return None;
            }
            let name = lexed
                .tokens
                .get(index.saturating_add(1))
                .filter(|name| name.kind == TokenKind::Identifier)?;
            let line_start = source
                .bytes()
                .get(..token.span.start)
                .and_then(|prefix| prefix.iter().rposition(|byte| *byte == b'\n'))
                .map_or(0, |offset| offset.saturating_add(1));
            let line_end = source
                .bytes()
                .get(name.span.end..)
                .and_then(|tail| tail.iter().position(|byte| *byte == b'\n'))
                .map_or(source.len(), |offset| name.span.end.saturating_add(offset));
            Some(RecoveredEngineStructureDefinition {
                name:             name.text.clone(),
                span:             name.span,
                declaration_span: Span::new(source.id, line_start, line_end),
            })
        })
        .collect()
}

fn recover_parsed_scripts(
    source: &SourceFile,
    langspec: Option<&LangSpec>,
) -> Vec<(Script, Vec<Token>)> {
    let Ok(lexed) = Lexer::new(source.id, source.bytes()).lex_recovering() else {
        return Vec::new();
    };
    if let Ok(script) = parse_recovery_tokens(lexed.tokens.clone(), langspec) {
        return vec![(script, lexed.tokens)];
    }

    let tokens = lexed
        .tokens
        .iter()
        .filter(|token| token.kind != TokenKind::Eof)
        .cloned()
        .collect::<Vec<_>>();
    top_level_partitions(&tokens)
        .into_iter()
        .filter_map(|(start, end)| {
            let partition = tokens.get(start..end)?;
            let eof_offset = partition.last().map_or(0, |token| token.span.end);
            let mut candidate = partition.to_vec();
            candidate.push(Token::new(
                TokenKind::Eof,
                Span::new(source.id, eof_offset, eof_offset),
                "",
            ));
            parse_recovery_tokens(candidate.clone(), langspec)
                .ok()
                .map(|script| (script, candidate))
        })
        .collect()
}

fn parse_recovery_tokens(
    tokens: Vec<Token>,
    langspec: Option<&LangSpec>,
) -> Result<Script, crate::ParserError> {
    parse_tokens(tokens, langspec)
}

fn recovered_type_label(ty: &crate::TypeSpec) -> String {
    let name = match &ty.kind {
        crate::TypeKind::Void => "void".to_string(),
        crate::TypeKind::Int => "int".to_string(),
        crate::TypeKind::Float => "float".to_string(),
        crate::TypeKind::String => "string".to_string(),
        crate::TypeKind::Object => "object".to_string(),
        crate::TypeKind::Vector => "vector".to_string(),
        crate::TypeKind::Struct(name) => format!("struct {name}"),
        crate::TypeKind::EngineStructure(name) | crate::TypeKind::Named(name) => name.clone(),
    };
    if ty.is_const {
        format!("const {name}")
    } else {
        name
    }
}

fn top_level_partitions(tokens: &[Token]) -> Vec<(usize, usize)> {
    let mut output = Vec::new();
    let mut start = 0_usize;
    let mut parens = 0_usize;
    let mut brackets = 0_usize;
    let mut braces = 0_usize;
    for (index, token) in tokens.iter().enumerate() {
        match token.kind {
            TokenKind::LeftParen => parens = parens.saturating_add(1),
            TokenKind::RightParen => parens = parens.saturating_sub(1),
            TokenKind::LeftSquareBracket => brackets = brackets.saturating_add(1),
            TokenKind::RightSquareBracket => brackets = brackets.saturating_sub(1),
            TokenKind::LeftBrace => braces = braces.saturating_add(1),
            TokenKind::RightBrace => braces = braces.saturating_sub(1),
            _ => {}
        }
        let balanced = parens == 0 && brackets == 0 && braces == 0;
        let boundary =
            balanced && matches!(token.kind, TokenKind::Semicolon | TokenKind::RightBrace);
        if boundary {
            let mut end = index.saturating_add(1);
            if token.kind == TokenKind::RightBrace
                && tokens
                    .get(end)
                    .is_some_and(|next| next.kind == TokenKind::Semicolon)
            {
                end = end.saturating_add(1);
            }
            output.push((start, end));
            start = end;
        }
    }
    if start < tokens.len() {
        output.push((start, tokens.len()));
    }
    output
}

fn definitions_from_script(script: &Script, tokens: &[Token]) -> Vec<RecoveredDefinition> {
    let mut output = Vec::new();
    for item in &script.items {
        match item {
            TopLevelItem::Function(function) => {
                let owner = SemanticSymbolId::Function(function.name.clone());
                let mut local_index = 0_u32;
                push_definition(
                    &mut output,
                    tokens,
                    owner.clone(),
                    &function.name,
                    SemanticSymbolKind::Function,
                    function.span,
                    None,
                    function.body.is_some(),
                );
                for parameter in &function.parameters {
                    let local = crate::HirLocalId(local_index);
                    local_index = local_index.saturating_add(1);
                    push_definition(
                        &mut output,
                        tokens,
                        SemanticSymbolId::Local {
                            function_source: function.span.source_id,
                            function_start: function.span.start,
                            local,
                        },
                        &parameter.name,
                        SemanticSymbolKind::Parameter,
                        parameter.span,
                        Some(owner.clone()),
                        true,
                    );
                }
                if let Some(body) = &function.body {
                    recover_local_definitions(
                        &mut output,
                        tokens,
                        body,
                        &owner,
                        function.span,
                        &mut local_index,
                    );
                }
            }
            TopLevelItem::Global(declaration) => {
                for declarator in &declaration.declarators {
                    push_definition(
                        &mut output,
                        tokens,
                        SemanticSymbolId::Global(declarator.name.clone()),
                        &declarator.name,
                        if declaration.ty.is_const {
                            SemanticSymbolKind::Constant
                        } else {
                            SemanticSymbolKind::Global
                        },
                        declaration.span,
                        None,
                        true,
                    );
                }
            }
            TopLevelItem::Struct(structure) => {
                let owner = SemanticSymbolId::Struct(structure.name.clone());
                push_definition(
                    &mut output,
                    tokens,
                    owner.clone(),
                    &structure.name,
                    SemanticSymbolKind::Struct,
                    structure.span,
                    None,
                    true,
                );
                for field in structure.fields.iter().flat_map(|field| &field.names) {
                    push_definition(
                        &mut output,
                        tokens,
                        SemanticSymbolId::Field {
                            owner: structure.name.clone(),
                            name:  field.name.clone(),
                        },
                        &field.name,
                        SemanticSymbolKind::Field,
                        field.span,
                        Some(owner.clone()),
                        true,
                    );
                }
            }
            TopLevelItem::Include(_) => {}
        }
    }
    output
}

fn recover_local_definitions(
    output: &mut Vec<RecoveredDefinition>,
    tokens: &[Token],
    block: &crate::BlockStmt,
    owner: &SemanticSymbolId,
    function_span: Span,
    local_index: &mut u32,
) {
    for statement in &block.statements {
        recover_local_statement(output, tokens, statement, owner, function_span, local_index);
    }
}

fn recover_local_statement(
    output: &mut Vec<RecoveredDefinition>,
    tokens: &[Token],
    statement: &crate::Stmt,
    owner: &SemanticSymbolId,
    function_span: Span,
    local_index: &mut u32,
) {
    match statement {
        crate::Stmt::Declaration(declaration) => {
            for declarator in &declaration.declarators {
                let local = crate::HirLocalId(*local_index);
                *local_index = local_index.saturating_add(1);
                push_definition(
                    output,
                    tokens,
                    SemanticSymbolId::Local {
                        function_source: function_span.source_id,
                        function_start: function_span.start,
                        local,
                    },
                    &declarator.name,
                    SemanticSymbolKind::Local,
                    declaration.span,
                    Some(owner.clone()),
                    true,
                );
            }
        }
        crate::Stmt::Block(block) => {
            recover_local_definitions(output, tokens, block, owner, function_span, local_index);
        }
        crate::Stmt::If(statement) => {
            recover_local_statement(
                output,
                tokens,
                &statement.then_branch,
                owner,
                function_span,
                local_index,
            );
            if let Some(branch) = &statement.else_branch {
                recover_local_statement(output, tokens, branch, owner, function_span, local_index);
            }
        }
        crate::Stmt::Switch(statement) => recover_local_statement(
            output,
            tokens,
            &statement.body,
            owner,
            function_span,
            local_index,
        ),
        crate::Stmt::While(statement) => recover_local_statement(
            output,
            tokens,
            &statement.body,
            owner,
            function_span,
            local_index,
        ),
        crate::Stmt::DoWhile(statement) => recover_local_statement(
            output,
            tokens,
            &statement.body,
            owner,
            function_span,
            local_index,
        ),
        crate::Stmt::For(statement) => recover_local_statement(
            output,
            tokens,
            &statement.body,
            owner,
            function_span,
            local_index,
        ),
        crate::Stmt::Expression(_)
        | crate::Stmt::Return(_)
        | crate::Stmt::Case(_)
        | crate::Stmt::Default(_)
        | crate::Stmt::Break(_)
        | crate::Stmt::Continue(_)
        | crate::Stmt::Empty(_) => {}
    }
}

fn push_definition(
    output: &mut Vec<RecoveredDefinition>,
    tokens: &[Token],
    id: SemanticSymbolId,
    name: &str,
    kind: SemanticSymbolKind,
    declaration_span: Span,
    container: Option<SemanticSymbolId>,
    is_implementation: bool,
) {
    let span = tokens
        .iter()
        .find(|token| {
            token.kind == TokenKind::Identifier
                && token.text == name
                && token.span.source_id == declaration_span.source_id
                && token.span.start >= declaration_span.start
                && token.span.end <= declaration_span.end
        })
        .map_or(declaration_span, |token| token.span);
    output.push(RecoveredDefinition {
        id,
        name: name.to_string(),
        kind,
        span,
        declaration_span,
        container,
        is_implementation,
    });
}

/// Cursor visibility results. `definitions` includes only visible declarations,
/// with scope and source order for caching. `partial` means the parser
/// truncated the token stream or inserted a closing token at the cursor.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveredVisibility {
    /// Declarations visible at the requested source position.
    pub definitions:    Vec<SemanticSymbolDefinition>,
    /// Compiler-owned lexical scopes discovered while recovering the source.
    pub scopes:         Vec<SemanticScope>,
    /// Flattened top-level item order used for source-order visibility.
    pub source_order:   Vec<SemanticSourceOrder>,
    /// Include insertion points used while computing flattened order.
    pub include_points: Vec<SemanticIncludePoint>,
    /// Whether any source required conservative recovery.
    pub partial:        bool,
}

impl RecoveredVisibility {
    /// Returns the visible declarations without exposing the internal result
    /// representation.
    #[must_use]
    pub fn visible_definitions(&self) -> &[SemanticSymbolDefinition] {
        &self.definitions
    }
}

/// Finds declarations visible at the cursor in incomplete source. Unlike
/// [`crate::compiler::build_semantic_index`], this editor query can close an
/// unfinished construct at the cursor. It skips call validation so an unknown
/// function cannot hide local names. It never lowers or generates code.
#[must_use]
pub fn recover_visible_definitions(
    bundle: &SourceBundle,
    source_id: SourceId,
    offset: usize,
    langspec: Option<&LangSpec>,
) -> RecoveredVisibility {
    recover_visible_definitions_impl(bundle, source_id, offset, langspec, None).unwrap_or_default()
}

/// Recovers compiler-owned declarations visible at a physical cursor while
/// observing cooperative cancellation.
///
/// # Errors
///
/// Returns [`Cancelled`] when the request is revoked. Recoverable lexical or
/// parser failures are represented by a partial, possibly empty result rather
/// than being promoted to strict compiler errors.
pub fn recover_visible_definitions_with_cancellation(
    bundle: &SourceBundle,
    source_id: SourceId,
    offset: usize,
    langspec: Option<&LangSpec>,
    cancellation: &CancellationToken,
) -> Result<RecoveredVisibility, Cancelled> {
    recover_visible_definitions_impl(bundle, source_id, offset, langspec, Some(cancellation))
}

/// Convenience projection for consumers that only need the visible symbols.
#[must_use]
pub fn recover_visible_symbols(
    bundle: &SourceBundle,
    source_id: SourceId,
    offset: usize,
    langspec: Option<&LangSpec>,
) -> Vec<SemanticSymbolDefinition> {
    recover_visible_definitions(bundle, source_id, offset, langspec).definitions
}

/// Cancellation-aware convenience projection for visible symbols.
pub fn recover_visible_symbols_with_cancellation(
    bundle: &SourceBundle,
    source_id: SourceId,
    offset: usize,
    langspec: Option<&LangSpec>,
    cancellation: &CancellationToken,
) -> Result<Vec<SemanticSymbolDefinition>, Cancelled> {
    Ok(recover_visible_definitions_with_cancellation(
        bundle,
        source_id,
        offset,
        langspec,
        cancellation,
    )?
    .definitions)
}

fn recover_visible_definitions_impl(
    bundle: &SourceBundle,
    source_id: SourceId,
    offset: usize,
    langspec: Option<&LangSpec>,
    cancellation: Option<&CancellationToken>,
) -> Result<RecoveredVisibility, Cancelled> {
    check_recovery_cancellation(cancellation)?;
    let Some(source) = bundle.source_map.get(source_id) else {
        return Ok(RecoveredVisibility::default());
    };
    let cursor = offset.min(source.len());
    let mut builder =
        RecoveryVisibilityBuilder::new(bundle, source_id, cursor, langspec, cancellation);
    builder.visit_root()?;
    check_recovery_cancellation(cancellation)?;
    builder.finish()
}

fn check_recovery_cancellation(cancellation: Option<&CancellationToken>) -> Result<(), Cancelled> {
    cancellation.map_or(Ok(()), CancellationToken::check)
}

#[derive(Debug, Clone)]
struct RecoveredSource {
    script:  Script,
    tokens:  Vec<Token>,
    partial: bool,
}

struct RecoveryVisibilityBuilder<'a> {
    bundle:           &'a SourceBundle,
    target_id:        SourceId,
    cursor:           usize,
    langspec:         Option<&'a LangSpec>,
    cancellation:     Option<&'a CancellationToken>,
    parsed:           HashMap<SourceId, RecoveredSource>,
    visited:          HashSet<SourceId>,
    synthetic_scopes: HashSet<SemanticScopeId>,
    definitions:      Vec<SemanticSymbolDefinition>,
    scopes:           Vec<SemanticScope>,
    source_order:     Vec<SemanticSourceOrder>,
    include_points:   Vec<SemanticIncludePoint>,
    next_order:       u32,
    cutoff_order:     Option<u32>,
    partial:          bool,
}

impl<'a> RecoveryVisibilityBuilder<'a> {
    fn new(
        bundle: &'a SourceBundle,
        target_id: SourceId,
        cursor: usize,
        langspec: Option<&'a LangSpec>,
        cancellation: Option<&'a CancellationToken>,
    ) -> Self {
        Self {
            bundle,
            target_id,
            cursor,
            langspec,
            cancellation,
            parsed: HashMap::new(),
            visited: HashSet::new(),
            synthetic_scopes: HashSet::new(),
            definitions: Vec::new(),
            scopes: Vec::new(),
            source_order: Vec::new(),
            include_points: Vec::new(),
            next_order: 0,
            cutoff_order: None,
            partial: false,
        }
    }

    fn visit_root(&mut self) -> Result<(), Cancelled> {
        let found_target = self.visit_source(self.bundle.root_id)?;
        if !found_target {
            // A detached editor source may be present in the bundle without
            // being reachable from the declared root. Analyze it as the
            // synthetic root rather than inventing cross-file visibility.
            self.visit_source(self.target_id)?;
            if self.cutoff_order.is_none() {
                self.cutoff_order = self.next_order.checked_sub(1);
            }
        }
        Ok(())
    }

    /// Visits one source in the same depth-first order as native include
    /// expansion. The boolean propagates whether this branch contains the
    /// physical cursor so ancestors stop immediately after that include.
    fn visit_source(&mut self, source_id: SourceId) -> Result<bool, Cancelled> {
        check_recovery_cancellation(self.cancellation)?;
        if !self.visited.insert(source_id) {
            return Ok(source_id == self.target_id && self.cutoff_order.is_some());
        }
        let Some(source) = self.bundle.source_map.get(source_id) else {
            return Ok(false);
        };
        let source_len = source.len();
        let parsed = self.ensure_parsed(source_id, source_len)?;
        let script = parsed.script.clone();

        self.push_root_scope(source_id, source_len);
        for item in &script.items {
            check_recovery_cancellation(self.cancellation)?;
            if source_id == self.target_id && item_start(item) > self.cursor {
                break;
            }
            match item {
                TopLevelItem::Include(include) => {
                    let include_order = self.next_order;
                    self.next_order = self.next_order.saturating_add(1);
                    self.source_order.push(SemanticSourceOrder {
                        order: include_order,
                        span:  include.span,
                    });
                    let child = self
                        .bundle
                        .source_map
                        .get_by_name(&include.path)
                        .map(|source| source.id);
                    let should_expand =
                        source_id != self.target_id || include.span.end <= self.cursor;
                    if !should_expand {
                        self.cutoff_order = include_order.checked_sub(1);
                        break;
                    }
                    if let Some(child) = child {
                        let first_child_order = self.next_order;
                        self.include_points.push(SemanticIncludePoint {
                            source_id,
                            span: include.span,
                            target_order: first_child_order,
                        });
                        if self.visit_source(child)? {
                            return Ok(true);
                        }
                    }
                }
                TopLevelItem::Global(_) | TopLevelItem::Function(_) | TopLevelItem::Struct(_) => {
                    let order = self.next_order;
                    self.next_order = self.next_order.saturating_add(1);
                    self.source_order.push(SemanticSourceOrder {
                        order,
                        span: item_span(item),
                    });
                    self.collect_item(item, order, source_id)?;
                }
            }
        }

        if source_id == self.target_id {
            self.cutoff_order = self.next_order.checked_sub(1);
            return Ok(true);
        }
        Ok(false)
    }

    fn ensure_parsed(
        &mut self,
        source_id: SourceId,
        source_len: usize,
    ) -> Result<RecoveredSource, Cancelled> {
        if let Some(parsed) = self.parsed.get(&source_id) {
            return Ok(parsed.clone());
        }
        let Some(source) = self.bundle.source_map.get(source_id) else {
            return Ok(RecoveredSource {
                script:  Script {
                    items: Vec::new()
                },
                tokens:  Vec::new(),
                partial: true,
            });
        };
        let prefix = if source_id == self.target_id {
            self.cursor.min(source_len)
        } else {
            source_len
        };
        let parsed = recover_source_prefix(
            source,
            prefix,
            self.bundle.resource_limits,
            self.langspec,
            self.cancellation,
        )?;
        self.partial |= parsed.partial;
        self.parsed.insert(source_id, parsed.clone());
        Ok(parsed)
    }

    fn push_root_scope(&mut self, source_id: SourceId, source_len: usize) {
        if self
            .scopes
            .iter()
            .any(|scope| scope.span == Span::new(source_id, 0, source_len))
        {
            return;
        }
        let id = SemanticScopeId(u32::try_from(self.scopes.len()).unwrap_or(u32::MAX));
        self.scopes.push(SemanticScope {
            id,
            span: Span::new(source_id, 0, source_len),
            parent: None,
            function: None,
            declarations: Vec::new(),
        });
    }

    fn source_root_scope(&self, source_id: SourceId) -> Option<SemanticScopeId> {
        self.scopes
            .iter()
            .find(|scope| scope.parent.is_none() && scope.span.source_id == source_id)
            .map(|scope| scope.id)
    }

    fn collect_item(
        &mut self,
        item: &TopLevelItem,
        order: u32,
        source_id: SourceId,
    ) -> Result<(), Cancelled> {
        check_recovery_cancellation(self.cancellation)?;
        match item {
            TopLevelItem::Global(declaration) => {
                let kind = if declaration.ty.is_const {
                    SemanticSymbolKind::Constant
                } else {
                    SemanticSymbolKind::Global
                };
                for declarator in &declaration.declarators {
                    let name_span = declarator_name_span(declarator, self.parsed_tokens(source_id));
                    self.definitions.push(SemanticSymbolDefinition {
                        id: SemanticSymbolId::Global(declarator.name.clone()),
                        name: declarator.name.clone(),
                        kind,
                        span: name_span,
                        declaration_span: declaration.span,
                        ty: None,
                        container: None,
                        scope: None,
                        visibility: Some(Span::new(
                            source_id,
                            declaration.span.start,
                            source_id_len(self, source_id),
                        )),
                        function_role: None,
                        body_span: None,
                        top_level_order: Some(order),
                    });
                }
            }
            TopLevelItem::Function(function) => {
                let id = SemanticSymbolId::Function(function.name.clone());
                let name_span = function_name_span(function, self.parsed_tokens(source_id));
                self.definitions.push(SemanticSymbolDefinition {
                    id:               id.clone(),
                    name:             function.name.clone(),
                    kind:             SemanticSymbolKind::Function,
                    span:             name_span,
                    declaration_span: function.span,
                    ty:               None,
                    container:        None,
                    scope:            None,
                    visibility:       Some(Span::new(
                        source_id,
                        function.span.start,
                        source_id_len(self, source_id),
                    )),
                    function_role:    Some(if function.body.is_some() {
                        SemanticFunctionRole::Implementation
                    } else {
                        SemanticFunctionRole::Declaration
                    }),
                    body_span:        function.body.as_ref().map(|body| body.span),
                    top_level_order:  Some(order),
                });
                if let Some(body) = &function.body {
                    let root_scope = self
                        .source_root_scope(source_id)
                        .unwrap_or(SemanticScopeId(0));
                    let body_scope = self.push_scope(body.span, Some(root_scope), Some(id.clone()));
                    let mut local_index = 0_u32;
                    for parameter in &function.parameters {
                        let local = SemanticSymbolId::Local {
                            function_source: source_id,
                            function_start:  function.span.start,
                            local:           crate::HirLocalId(local_index),
                        };
                        local_index = local_index.saturating_add(1);
                        self.definitions.push(SemanticSymbolDefinition {
                            id:               local,
                            name:             parameter.name.clone(),
                            kind:             SemanticSymbolKind::Parameter,
                            span:             parameter_name_span(
                                parameter,
                                self.parsed_tokens(source_id),
                            ),
                            declaration_span: parameter.span,
                            ty:               None,
                            container:        Some(id.clone()),
                            scope:            Some(body_scope),
                            visibility:       Some(body.span),
                            function_role:    None,
                            body_span:        None,
                            top_level_order:  None,
                        });
                    }
                    self.collect_block(
                        body,
                        body_scope,
                        id,
                        function.span,
                        &mut local_index,
                        source_id,
                    )?;
                }
            }
            TopLevelItem::Struct(structure) => {
                let owner = SemanticSymbolId::Struct(structure.name.clone());
                self.definitions.push(SemanticSymbolDefinition {
                    id:               owner.clone(),
                    name:             structure.name.clone(),
                    kind:             SemanticSymbolKind::Struct,
                    span:             structure_name_span(structure, self.parsed_tokens(source_id)),
                    declaration_span: structure.span,
                    ty:               None,
                    container:        None,
                    scope:            None,
                    visibility:       Some(Span::new(
                        source_id,
                        structure.span.start,
                        source_id_len(self, source_id),
                    )),
                    function_role:    None,
                    body_span:        None,
                    top_level_order:  Some(order),
                });
                for field in structure.fields.iter().flat_map(|field| &field.names) {
                    self.definitions.push(SemanticSymbolDefinition {
                        id:               SemanticSymbolId::Field {
                            owner: structure.name.clone(),
                            name:  field.name.clone(),
                        },
                        name:             field.name.clone(),
                        kind:             SemanticSymbolKind::Field,
                        span:             field.span,
                        declaration_span: structure.span,
                        ty:               None,
                        container:        Some(owner.clone()),
                        scope:            None,
                        visibility:       Some(Span::new(
                            source_id,
                            structure.span.start,
                            source_id_len(self, source_id),
                        )),
                        function_role:    None,
                        body_span:        None,
                        top_level_order:  Some(order),
                    });
                }
            }
            TopLevelItem::Include(_) => {}
        }
        Ok(())
    }

    fn parsed_tokens(&self, source_id: SourceId) -> &[Token] {
        self.parsed
            .get(&source_id)
            .map_or(&[], |source| source.tokens.as_slice())
    }

    fn push_scope(
        &mut self,
        span: Span,
        parent: Option<SemanticScopeId>,
        function: Option<SemanticSymbolId>,
    ) -> SemanticScopeId {
        let id = SemanticScopeId(u32::try_from(self.scopes.len()).unwrap_or(u32::MAX));
        self.scopes.push(SemanticScope {
            id,
            span,
            parent,
            function,
            declarations: Vec::new(),
        });
        if span.end == self.cursor
            && self
                .parsed
                .get(&span.source_id)
                .is_some_and(|source| source.partial)
        {
            self.synthetic_scopes.insert(id);
        }
        id
    }

    fn collect_block(
        &mut self,
        block: &crate::BlockStmt,
        scope: SemanticScopeId,
        function: SemanticSymbolId,
        function_span: Span,
        local_index: &mut u32,
        source_id: SourceId,
    ) -> Result<(), Cancelled> {
        for statement in &block.statements {
            check_recovery_cancellation(self.cancellation)?;
            self.collect_statement(
                statement,
                scope,
                function.clone(),
                function_span,
                local_index,
                source_id,
            )?;
        }
        Ok(())
    }

    fn collect_statement(
        &mut self,
        statement: &crate::Stmt,
        scope: SemanticScopeId,
        function: SemanticSymbolId,
        function_span: Span,
        local_index: &mut u32,
        source_id: SourceId,
    ) -> Result<(), Cancelled> {
        check_recovery_cancellation(self.cancellation)?;
        match statement {
            crate::Stmt::Block(block) => {
                let child = self.push_scope(block.span, Some(scope), Some(function.clone()));
                self.collect_block(
                    block,
                    child,
                    function,
                    function_span,
                    local_index,
                    source_id,
                )?;
            }
            crate::Stmt::Declaration(declaration) => {
                for declarator in &declaration.declarators {
                    let local = SemanticSymbolId::Local {
                        function_source: source_id,
                        function_start:  function_span.start,
                        local:           crate::HirLocalId(*local_index),
                    };
                    *local_index = local_index.saturating_add(1);
                    let mut visibility_start = declarator.initializer.as_ref().map_or(
                        declarator.span.end,
                        |initializer| {
                            declarator
                                .span
                                .end
                                .max(initializer.span.end.saturating_add(1))
                        },
                    );
                    if self
                        .parsed
                        .get(&source_id)
                        .is_some_and(|source| source.partial)
                        && visibility_start >= self.cursor
                    {
                        // A repaired semicolon lives at the cursor. Do not
                        // expose the declaration while the user is still in
                        // its unfinished initializer or terminator trivia.
                        visibility_start = self.cursor.saturating_add(1);
                    }
                    self.definitions.push(SemanticSymbolDefinition {
                        id:               local,
                        name:             declarator.name.clone(),
                        kind:             SemanticSymbolKind::Local,
                        span:             declarator_name_span(
                            declarator,
                            self.parsed_tokens(source_id),
                        ),
                        declaration_span: declaration.span,
                        ty:               None,
                        container:        Some(function.clone()),
                        scope:            Some(scope),
                        visibility:       Some(Span::new(
                            source_id,
                            visibility_start,
                            self.scope_end(scope),
                        )),
                        function_role:    None,
                        body_span:        None,
                        top_level_order:  None,
                    });
                }
            }
            crate::Stmt::If(statement) => {
                self.collect_statement(
                    &statement.then_branch,
                    scope,
                    function.clone(),
                    function_span,
                    local_index,
                    source_id,
                )?;
                if let Some(branch) = &statement.else_branch {
                    self.collect_statement(
                        branch,
                        scope,
                        function,
                        function_span,
                        local_index,
                        source_id,
                    )?;
                }
            }
            crate::Stmt::Switch(statement) => self.collect_statement(
                &statement.body,
                scope,
                function,
                function_span,
                local_index,
                source_id,
            )?,
            crate::Stmt::While(statement) => self.collect_statement(
                &statement.body,
                scope,
                function,
                function_span,
                local_index,
                source_id,
            )?,
            crate::Stmt::DoWhile(statement) => self.collect_statement(
                &statement.body,
                scope,
                function,
                function_span,
                local_index,
                source_id,
            )?,
            crate::Stmt::For(statement) => self.collect_statement(
                &statement.body,
                scope,
                function,
                function_span,
                local_index,
                source_id,
            )?,
            crate::Stmt::Expression(_)
            | crate::Stmt::Return(_)
            | crate::Stmt::Case(_)
            | crate::Stmt::Default(_)
            | crate::Stmt::Break(_)
            | crate::Stmt::Continue(_)
            | crate::Stmt::Empty(_) => {}
        }
        Ok(())
    }

    fn scope_end(&self, scope: SemanticScopeId) -> usize {
        self.scopes
            .get(scope.0 as usize)
            .map_or(self.cursor, |scope| scope.span.end)
    }

    fn finish(mut self) -> Result<RecoveredVisibility, Cancelled> {
        self.add_builtins()?;
        let cutoff = self.cutoff_order;
        let active_scopes = self.active_scopes();
        let mut selected: HashMap<String, (usize, usize)> = HashMap::new();
        for (index, definition) in self.definitions.iter().enumerate() {
            check_recovery_cancellation(self.cancellation)?;
            let Some(rank) = self.visibility_rank(definition, cutoff, &active_scopes) else {
                continue;
            };
            let replace = match selected.get(&definition.name) {
                None => true,
                Some((previous_index, previous_rank)) => {
                    rank > *previous_rank
                        || (rank == *previous_rank
                            && self.preferred_definition(index, *previous_index))
                }
            };
            if replace {
                selected.insert(definition.name.clone(), (index, rank));
            }
        }

        let mut indices = selected
            .into_values()
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        indices.sort_by_key(|index| {
            self.definitions.get(*index).map(|definition| {
                (
                    definition.top_level_order.unwrap_or(u32::MAX),
                    definition.span.source_id,
                    definition.span.start,
                    definition.name.clone(),
                )
            })
        });
        let definitions = indices
            .into_iter()
            .filter_map(|index| self.definitions.get(index).cloned())
            .collect();
        self.populate_scope_declarations();
        Ok(RecoveredVisibility {
            definitions,
            scopes: self.scopes,
            source_order: self.source_order,
            include_points: self.include_points,
            partial: self.partial,
        })
    }

    fn add_builtins(&mut self) -> Result<(), Cancelled> {
        let Some(langspec) = self.langspec else {
            return Ok(());
        };
        for function in &langspec.functions {
            check_recovery_cancellation(self.cancellation)?;
            self.definitions.push(SemanticSymbolDefinition {
                id:               SemanticSymbolId::BuiltinFunction(function.name.clone()),
                name:             function.name.clone(),
                kind:             SemanticSymbolKind::BuiltinFunction,
                span:             Span::new(SourceId::new(u32::MAX), 0, 0),
                declaration_span: Span::new(SourceId::new(u32::MAX), 0, 0),
                ty:               None,
                container:        None,
                scope:            None,
                visibility:       None,
                function_role:    None,
                body_span:        None,
                top_level_order:  None,
            });
        }
        for constant in &langspec.constants {
            check_recovery_cancellation(self.cancellation)?;
            self.definitions.push(SemanticSymbolDefinition {
                id:               SemanticSymbolId::BuiltinConstant(constant.name.clone()),
                name:             constant.name.clone(),
                kind:             SemanticSymbolKind::BuiltinConstant,
                span:             Span::new(SourceId::new(u32::MAX), 0, 0),
                declaration_span: Span::new(SourceId::new(u32::MAX), 0, 0),
                ty:               None,
                container:        None,
                scope:            None,
                visibility:       None,
                function_role:    None,
                body_span:        None,
                top_level_order:  None,
            });
        }
        for structure in &langspec.engine_structures {
            check_recovery_cancellation(self.cancellation)?;
            self.definitions.push(SemanticSymbolDefinition {
                id:               SemanticSymbolId::EngineStructure(structure.clone()),
                name:             structure.clone(),
                kind:             SemanticSymbolKind::EngineStructure,
                span:             Span::new(SourceId::new(u32::MAX), 0, 0),
                declaration_span: Span::new(SourceId::new(u32::MAX), 0, 0),
                ty:               None,
                container:        None,
                scope:            None,
                visibility:       None,
                function_role:    None,
                body_span:        None,
                top_level_order:  None,
            });
        }
        Ok(())
    }

    fn active_scopes(&self) -> Vec<SemanticScopeId> {
        let mut active = self
            .scopes
            .iter()
            .filter(|scope| {
                scope.span.source_id == self.target_id
                    && self.cursor >= scope.span.start
                    && (self.cursor < scope.span.end
                        || (self.synthetic_scopes.contains(&scope.id)
                            && self.cursor == scope.span.end))
            })
            .collect::<Vec<_>>();
        // The root scope is widest and comes first; deeper scopes therefore
        // receive a larger rank and shadow their parents.
        active.sort_by_key(|scope| std::cmp::Reverse(scope.span.len()));
        active.into_iter().map(|scope| scope.id).collect()
    }

    fn visibility_rank(
        &self,
        definition: &SemanticSymbolDefinition,
        cutoff: Option<u32>,
        active_scopes: &[SemanticScopeId],
    ) -> Option<usize> {
        if matches!(
            definition.kind,
            SemanticSymbolKind::BuiltinFunction
                | SemanticSymbolKind::BuiltinConstant
                | SemanticSymbolKind::EngineStructure
        ) {
            return Some(0);
        }
        if let Some(order) = definition.top_level_order {
            if cutoff.is_none_or(|cutoff| order <= cutoff) {
                return Some(1);
            }
            return None;
        }
        let visibility = definition.visibility?;
        if !span_contains_recovery(visibility, self.target_id, self.cursor) {
            return None;
        }
        let scope = definition.scope?;
        let depth = active_scopes.iter().position(|active| *active == scope)?;
        Some(depth.saturating_add(2))
    }

    fn preferred_definition(&self, current: usize, previous: usize) -> bool {
        let Some(current) = self.definitions.get(current) else {
            return false;
        };
        let Some(previous) = self.definitions.get(previous) else {
            return true;
        };
        let current_builtin = is_recovery_builtin(current.kind);
        let previous_builtin = is_recovery_builtin(previous.kind);
        if current_builtin != previous_builtin {
            return !current_builtin;
        }
        if current.id == previous.id {
            return recovery_definition_key(current) < recovery_definition_key(previous);
        }
        recovery_definition_key(current) < recovery_definition_key(previous)
    }

    fn populate_scope_declarations(&mut self) {
        for scope in &mut self.scopes {
            scope.declarations.clear();
        }
        let positions = self
            .definitions
            .iter()
            .map(|definition| (definition.id.clone(), definition.span.start))
            .collect::<HashMap<_, _>>();
        for definition in &self.definitions {
            if let Some(scope) = definition
                .scope
                .and_then(|id| self.scopes.get_mut(id.0 as usize))
            {
                scope.declarations.push(definition.id.clone());
            }
        }
        for scope in &mut self.scopes {
            scope
                .declarations
                .sort_by_key(|id| positions.get(id).copied().unwrap_or(usize::MAX));
        }
    }
}

fn is_recovery_builtin(kind: SemanticSymbolKind) -> bool {
    matches!(
        kind,
        SemanticSymbolKind::BuiltinFunction
            | SemanticSymbolKind::BuiltinConstant
            | SemanticSymbolKind::EngineStructure
    )
}

fn recovery_definition_key(definition: &SemanticSymbolDefinition) -> (u32, SourceId, usize, usize) {
    (
        definition.top_level_order.unwrap_or(u32::MAX),
        definition.span.source_id,
        definition.span.start,
        definition.span.end,
    )
}

fn source_id_len(builder: &RecoveryVisibilityBuilder<'_>, source_id: SourceId) -> usize {
    builder
        .bundle
        .source_map
        .get(source_id)
        .map_or(0, SourceFile::len)
}

fn item_start(item: &TopLevelItem) -> usize {
    item_span(item).start
}

fn item_span(item: &TopLevelItem) -> Span {
    match item {
        TopLevelItem::Include(include) => include.span,
        TopLevelItem::Global(declaration) => declaration.span,
        TopLevelItem::Function(function) => function.span,
        TopLevelItem::Struct(structure) => structure.span,
    }
}

fn span_contains_recovery(span: Span, source_id: SourceId, offset: usize) -> bool {
    span.source_id == source_id && offset >= span.start && offset <= span.end
}

fn declarator_name_span(declarator: &crate::VarDeclarator, tokens: &[Token]) -> Span {
    find_identifier_span(
        tokens,
        &declarator.name,
        declarator.span.start,
        declarator.span.end,
    )
    .unwrap_or(declarator.span)
}

fn function_name_span(function: &crate::FunctionDecl, tokens: &[Token]) -> Span {
    find_identifier_span(
        tokens,
        &function.name,
        function.return_type.span.end,
        function.span.end,
    )
    .unwrap_or(function.span)
}

fn parameter_name_span(parameter: &crate::Parameter, tokens: &[Token]) -> Span {
    find_identifier_span(
        tokens,
        &parameter.name,
        parameter.ty.span.end,
        parameter.span.end,
    )
    .unwrap_or(parameter.span)
}

fn structure_name_span(structure: &crate::StructDecl, tokens: &[Token]) -> Span {
    find_identifier_span(
        tokens,
        &structure.name,
        structure.span.start,
        structure.span.end,
    )
    .unwrap_or(structure.span)
}

fn find_identifier_span(tokens: &[Token], name: &str, start: usize, end: usize) -> Option<Span> {
    tokens
        .iter()
        .find(|token| {
            token.kind == TokenKind::Identifier
                && token.text == name
                && token.span.start >= start
                && token.span.end <= end
        })
        .map(|token| token.span)
}

fn recover_source_prefix(
    source: &SourceFile,
    prefix: usize,
    limits: crate::CompilerResourceLimits,
    _langspec: Option<&LangSpec>,
    cancellation: Option<&CancellationToken>,
) -> Result<RecoveredSource, Cancelled> {
    check_recovery_cancellation(cancellation)?;
    let prefix = prefix.min(source.len());
    let source_prefix = source.bytes().get(..prefix).unwrap_or_default();
    let mut lexer = Lexer::with_limits(source.id, source_prefix, limits, cancellation);
    let lexed = match lexer.lex_recovering() {
        Ok(lexed) => lexed,
        Err(_) => {
            check_recovery_cancellation(cancellation)?;
            return Ok(RecoveredSource {
                script:  Script {
                    items: Vec::new()
                },
                tokens:  vec![Token::new(
                    TokenKind::Eof,
                    Span::new(source.id, prefix, prefix),
                    "",
                )],
                partial: true,
            });
        }
    };
    let original = lexed
        .tokens
        .into_iter()
        .filter(|token| token.kind != TokenKind::Eof)
        .collect::<Vec<_>>();
    let (script, partial) =
        parse_recovery_candidates(&original, source.id, prefix, limits, cancellation)?;
    let mut tokens = original;
    tokens.push(Token::new(
        TokenKind::Eof,
        Span::new(source.id, prefix, prefix),
        "",
    ));
    Ok(RecoveredSource {
        script,
        tokens,
        partial,
    })
}

fn parse_recovery_candidates(
    original: &[Token],
    source_id: SourceId,
    eof_offset: usize,
    limits: crate::CompilerResourceLimits,
    cancellation: Option<&CancellationToken>,
) -> Result<(Script, bool), Cancelled> {
    let mut cuts = vec![original.len()];
    for end in (1..=original.len()).rev() {
        if let Some(last) = original.get(end - 1)
            && matches!(
                last.kind,
                TokenKind::Semicolon | TokenKind::LeftBrace | TokenKind::RightBrace
            )
        {
            cuts.push(end);
        }
    }
    cuts.push(0);
    cuts.dedup();

    for (cut_index, cut) in cuts.into_iter().enumerate() {
        check_recovery_cancellation(cancellation)?;
        let prefix = original.get(..cut).unwrap_or_default();
        let closures = unmatched_closures(prefix);
        let variants = synthetic_variants(prefix, &closures, source_id, eof_offset);
        for (variant_index, mut candidate) in variants.into_iter().enumerate() {
            check_recovery_cancellation(cancellation)?;
            candidate.push(Token::new(
                TokenKind::Eof,
                Span::new(source_id, eof_offset, eof_offset),
                "",
            ));
            let parsed = crate::compiler::parser::parse_tokens_with_context(
                candidate,
                None,
                limits,
                cancellation,
            );
            if let Ok(script) = parsed {
                return Ok((
                    script,
                    cut != original.len() || variant_index != 0 || !closures.is_empty(),
                ));
            }
            check_recovery_cancellation(cancellation)?;
        }
        // Avoid repeatedly trying every cut for a very large malformed tail;
        // the compiler resource bound still governs the token stream itself.
        if cut_index > limits.max_syntax_nesting.saturating_add(64) {
            break;
        }
    }
    Ok((
        Script {
            items: Vec::new()
        },
        true,
    ))
}

fn unmatched_closures(tokens: &[Token]) -> Vec<TokenKind> {
    let mut stack = Vec::new();
    for token in tokens {
        match token.kind {
            TokenKind::LeftParen => stack.push(TokenKind::RightParen),
            TokenKind::LeftSquareBracket => stack.push(TokenKind::RightSquareBracket),
            TokenKind::LeftBrace => stack.push(TokenKind::RightBrace),
            TokenKind::RightParen | TokenKind::RightSquareBracket | TokenKind::RightBrace => {
                if let Some(position) = stack.iter().rposition(|expected| *expected == token.kind) {
                    stack.remove(position);
                }
            }
            _ => {}
        }
    }
    stack.into_iter().rev().collect()
}

fn synthetic_variants(
    prefix: &[Token],
    closures: &[TokenKind],
    source_id: SourceId,
    offset: usize,
) -> Vec<Vec<Token>> {
    let mut variants = Vec::new();
    let mut append = |before_closures: bool, add_semicolon: bool| {
        let mut candidate = prefix.to_vec();
        let synthetic_span = Span::new(source_id, offset, offset);
        if before_closures && add_semicolon {
            candidate.push(Token::new(TokenKind::Semicolon, synthetic_span, ""));
        }
        for closure in closures {
            candidate.push(Token::new(closure.clone(), synthetic_span, ""));
        }
        if !before_closures && add_semicolon {
            candidate.push(Token::new(TokenKind::Semicolon, synthetic_span, ""));
        }
        variants.push(candidate);
    };

    append(true, false);
    append(true, true);
    append(false, true);
    if prefix
        .last()
        .is_some_and(|token| matches!(token.kind, TokenKind::RightBrace | TokenKind::Semicolon))
    {
        variants.truncate(1);
    }
    variants
}

#[cfg(test)]
mod tests {
    use super::{
        recover_engine_structure_definitions, recover_source_definitions,
        recover_visible_definitions, recover_visible_definitions_with_cancellation,
    };
    use crate::{
        BuiltinFunction, BuiltinType, CancellationToken, CompilerResourceLimits, IncludeEdge,
        LangSpec, SemanticFunctionRole, SemanticSymbolKind, SourceBundle, SourceFile, SourceId,
        SourceMap,
    };

    fn bundle(root: (&str, &[u8]), includes: &[(&str, &[u8], &str)]) -> SourceBundle {
        let mut source_map = SourceMap::new();
        let root_id = source_map.add_file(root.0, root.1.to_vec());
        let mut include_edges = Vec::new();
        for (name, bytes, include_name) in includes {
            let child_id = source_map.add_file(*name, (*bytes).to_vec());
            include_edges.push(IncludeEdge {
                from:         root_id,
                to:           child_id,
                include_name: (*include_name).to_string(),
            });
        }
        let source_order = source_map.iter().map(|source| source.id).collect();
        SourceBundle {
            source_map,
            root_id,
            source_order,
            include_edges,
            resource_limits: CompilerResourceLimits::default(),
        }
    }

    fn names(result: &super::RecoveredVisibility) -> Vec<&str> {
        result
            .definitions
            .iter()
            .map(|definition| definition.name.as_str())
            .collect()
    }

    fn test_langspec() -> LangSpec {
        LangSpec {
            engine_num_structures: 1,
            engine_structures:     vec!["effect".to_string()],
            constants:             Vec::new(),
            functions:             vec![BuiltinFunction {
                name:        "BuiltinDo".to_string(),
                return_type: BuiltinType::Int,
                parameters:  Vec::new(),
            }],
        }
    }

    #[test]
    fn recovers_complete_declarations_before_an_incomplete_tail() {
        let source = SourceFile::new(
            SourceId::new(0),
            "main.nss",
            b"void Complete() {}\nvoid Broken(\n".to_vec(),
        );
        let definitions = recover_source_definitions(&source, None);
        assert!(definitions.iter().any(|definition| {
            definition.name == "Complete" && definition.kind == SemanticSymbolKind::Function
        }));
        assert!(
            !definitions
                .iter()
                .any(|definition| definition.name == "Broken")
        );
    }

    #[test]
    fn recovers_engine_structure_types_from_compiler_tokens() {
        let source = SourceFile::new(
            SourceId::new(0),
            "nwscript.nss",
            b"#define ENGINE_STRUCTURE_0 effect\n#define ENGINE_STRUCTURE_1 json\n".to_vec(),
        );
        let definitions = recover_engine_structure_definitions(&source);
        assert_eq!(
            definitions
                .iter()
                .map(|definition| definition.name.as_str())
                .collect::<Vec<_>>(),
            ["effect", "json"]
        );
        assert_eq!(
            source
                .span_bytes(
                    definitions
                        .first()
                        .expect("first engine structure")
                        .declaration_span,
                )
                .expect("definition bytes"),
            b"#define ENGINE_STRUCTURE_0 effect"
        );
    }

    #[test]
    fn recovering_visibility_keeps_scope_for_unfinished_identifier_and_call() {
        let source = b"void main(int parameter) { int outer; { int inner; unknown(va";
        let bundle = bundle(("main.nss", source), &[]);
        let result = recover_visible_definitions(
            &bundle,
            bundle.root_id,
            source.len(),
            Some(&test_langspec()),
        );
        assert!(result.partial, "unfinished call should use recovery");
        assert!(names(&result).contains(&"main"));
        assert!(names(&result).contains(&"parameter"));
        assert!(names(&result).contains(&"outer"));
        assert!(names(&result).contains(&"inner"));
        assert!(names(&result).contains(&"BuiltinDo"));
    }

    #[test]
    fn recovering_visibility_excludes_local_from_own_initializer() {
        let source = b"void main() { int value = value";
        let result = recover_visible_definitions(
            &bundle(("main.nss", source), &[]),
            SourceId::new(0),
            source.len(),
            None,
        );
        assert!(!names(&result).contains(&"value"));
        assert!(names(&result).contains(&"main"));

        let complete = b"void main() { int value = value   ; value; }";
        let semicolon = complete
            .windows(b"   ;".len())
            .position(|window| window == b"   ;")
            .expect("initializer whitespace")
            + 1;
        let whitespace_result = recover_visible_definitions(
            &bundle(("main.nss", complete), &[]),
            SourceId::new(0),
            semicolon,
            None,
        );
        assert!(!names(&whitespace_result).contains(&"value"));
    }

    #[test]
    fn recovering_visibility_prefers_nearest_same_name_scope() {
        let source = b"void main() { int value; { int value; value; } value; }";
        let inner_reference = source
            .windows(b"{ int value; value;".len())
            .position(|window| window == b"{ int value; value;")
            .expect("inner block")
            + b"{ int value; ".len()
            + b"value".len();
        let inner = recover_visible_definitions(
            &bundle(("main.nss", source), &[]),
            SourceId::new(0),
            inner_reference,
            None,
        );
        let inner_value = inner
            .definitions
            .iter()
            .find(|definition| definition.name == "value")
            .expect("inner value");
        assert_eq!(
            source
                .get(inner_value.span.start..inner_value.span.end)
                .unwrap_or_default(),
            b"value"
        );
        let inner_decl_start = source
            .windows(b"{ int value; value;".len())
            .position(|window| window == b"{ int value; value;")
            .expect("inner declaration")
            + b"{ int ".len();
        assert_eq!(inner_value.span.start, inner_decl_start);

        let outer_reference = source
            .windows(b"} value;".len())
            .position(|window| window == b"} value;")
            .expect("outer reference")
            + 2
            + b"value".len();
        let outer = recover_visible_definitions(
            &bundle(("main.nss", source), &[]),
            SourceId::new(0),
            outer_reference,
            None,
        );
        let outer_value = outer
            .definitions
            .iter()
            .find(|definition| definition.name == "value")
            .expect("outer value");
        let outer_decl_start = source
            .windows(b"{ int value; {".len())
            .position(|window| window == b"{ int value; {")
            .expect("outer declaration")
            + b"{ int ".len();
        assert_eq!(outer_value.span.start, outer_decl_start);
    }

    #[test]
    fn recovering_visibility_honors_prototypes_and_flattened_include_order() {
        let root = b"#include \"inc.nss\"\nvoid after() {}\nvoid root() {}\n";
        let child = b"void included() {}\n";
        let root_bundle = bundle(("main.nss", root), &[("inc.nss", child, "inc.nss")]);
        let include_end = root
            .windows(b"inc.nss\"".len())
            .position(|window| window == b"inc.nss\"")
            .map_or(0, |start| start + b"inc.nss\"".len());
        let before_after =
            recover_visible_definitions(&root_bundle, root_bundle.root_id, include_end, None);
        assert!(names(&before_after).contains(&"included"));
        assert!(!names(&before_after).contains(&"after"));

        let prototype_source = b"void before();\nvoid later() {}\n";
        let prototype_bundle = bundle(("prototype.nss", prototype_source), &[]);
        let cursor = prototype_source
            .windows(b"void later".len())
            .position(|window| window == b"void later")
            .expect("later declaration");
        let prototypes =
            recover_visible_definitions(&prototype_bundle, prototype_bundle.root_id, cursor, None);
        assert!(names(&prototypes).contains(&"before"));
        assert!(!names(&prototypes).contains(&"later"));
        assert!(prototypes.definitions.iter().any(|definition| {
            definition.name == "before"
                && definition.function_role == Some(SemanticFunctionRole::Declaration)
        }));
    }

    #[test]
    fn recovering_visibility_preserves_exact_identifier_spans_and_missing_brace_scope() {
        let source = b"void main() { int value;";
        let result = recover_visible_definitions(
            &bundle(("main.nss", source), &[]),
            SourceId::new(0),
            source.len(),
            None,
        );
        let value = result
            .definitions
            .iter()
            .find(|definition| definition.name == "value")
            .expect("value declaration");
        assert_eq!(
            source
                .get(value.span.start..value.span.end)
                .unwrap_or_default(),
            b"value",
            "recovered symbol span must remain byte-exact"
        );
        assert!(result.partial);
    }

    #[test]
    fn recovering_visibility_honors_cancellation() {
        let source = b"void main() { int value; }";
        let bundle = bundle(("main.nss", source), &[]);
        let cancellation = CancellationToken::new();
        cancellation.cancel();
        assert!(
            recover_visible_definitions_with_cancellation(
                &bundle,
                bundle.root_id,
                source.len(),
                None,
                &cancellation,
            )
            .is_err()
        );
    }
}
