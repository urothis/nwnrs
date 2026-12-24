use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::{
    Expr, ExprKind, HirBlock, HirCallTarget, HirExpr, HirExprKind, HirFunction, HirLocalId,
    HirModule, HirStmt, HirValueRef, Keyword, LangSpec, Lexer, Script, SemanticModel, SemanticType,
    SourceId, SourceMap, Span, Stmt, Token, TokenKind, TopLevelItem, TypeKind, TypeSpec,
};

/// A stable semantic identity within one immutable compiler analysis snapshot.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SemanticSymbolId {
    /// A user function, including all compatible declarations and its
    /// implementation.
    Function(String),
    /// A global variable or constant.
    Global(String),
    /// A user structure.
    Struct(String),
    /// A field owned by a user structure.
    Field {
        /// Owning structure name.
        owner: String,
        /// Field name.
        name:  String,
    },
    /// A function-local slot. Local ids are stable within the containing
    /// function analysis.
    Local {
        /// Source containing the function declaration.
        function_source: SourceId,
        /// Byte offset where the containing function begins.
        function_start:  usize,
        /// Compiler-assigned local slot.
        local:           HirLocalId,
    },
    /// A function supplied by the active language specification.
    BuiltinFunction(String),
    /// A constant supplied by the active language specification.
    BuiltinConstant(String),
    /// An engine structure supplied by the active language specification.
    EngineStructure(String),
}

/// The compiler-owned category of a semantic symbol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SemanticSymbolKind {
    /// User function.
    Function,
    /// Mutable global.
    Global,
    /// Constant global.
    Constant,
    /// User structure.
    Struct,
    /// Structure field.
    Field,
    /// Function parameter.
    Parameter,
    /// Block-local variable.
    Local,
    /// Language-spec function.
    BuiltinFunction,
    /// Language-spec constant.
    BuiltinConstant,
    /// Language-spec engine structure.
    EngineStructure,
}

/// The source-level role of one function declaration.
///
/// A function name may have more than one source declaration: a prototype and
/// its implementation share one [`SemanticSymbolId`], but remain distinct
/// declarations for navigation and source-order visibility. Keeping this fact
/// in the compiler index means consumers never need to infer a body by scanning
/// source text for a brace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SemanticFunctionRole {
    /// A declaration without a body (a prototype).
    Declaration,
    /// A declaration with a function body.
    Implementation,
}

/// Stable identity for a lexical scope in one immutable semantic snapshot.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default,
)]
pub struct SemanticScopeId(pub u32);

/// Compiler-owned lexical scope.
///
/// Scope spans and parent links are derived from lowered HIR blocks. They are
/// therefore authoritative for the compiler's block structure and remain useful
/// even when a source contains comments, unusual encodings, or an extension
/// frontend has transformed the original token stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticScope {
    /// Stable snapshot-local scope identity.
    pub id:           SemanticScopeId,
    /// Exact source range governed by this scope.
    pub span:         Span,
    /// Lexically enclosing scope, if any.
    pub parent:       Option<SemanticScopeId>,
    /// Function owning this scope, when it is a function body or nested block.
    pub function:     Option<SemanticSymbolId>,
    /// Declarations introduced directly in this scope, in source order.
    pub declarations: Vec<SemanticSymbolId>,
}

/// Source-authored declaration resolved by the compiler.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticSymbolDefinition {
    /// Stable semantic identity.
    pub id:               SemanticSymbolId,
    /// Source name.
    pub name:             String,
    /// Symbol category.
    pub kind:             SemanticSymbolKind,
    /// Exact identifier span when the declaration is source-authored.
    pub span:             Span,
    /// Full declaration span when source syntax provides one.
    pub declaration_span: Span,
    /// Resolved declared type when applicable.
    pub ty:               Option<SemanticType>,
    /// Owning function, structure, or enum.
    pub container:        Option<SemanticSymbolId>,
    /// Lexical scope containing this declaration.
    ///
    /// Builtins have no source scope and are visible in every source context.
    #[serde(default)]
    pub scope:            Option<SemanticScopeId>,
    /// Range over which this declaration is visible at source positions.
    ///
    /// The start is declaration-order-sensitive. For locals the end is the
    /// exact enclosing HIR block; for top-level declarations it is the end
    /// of the physical source file. Builtins have no range and are always
    /// visible.
    #[serde(default)]
    pub visibility:       Option<Span>,
    /// Function declaration/implementation classification, when applicable.
    #[serde(default)]
    pub function_role:    Option<SemanticFunctionRole>,
    /// Exact HIR body span for an implementation, when applicable.
    #[serde(default)]
    pub body_span:        Option<Span>,
    /// Position in the flattened top-level declaration stream.
    ///
    /// This is separate from physical byte spans because an included source
    /// can be physically earlier or later than the root while its declarations
    /// are inserted at the include site.
    #[serde(default)]
    pub top_level_order:  Option<u32>,
}

/// Source occurrence whose target was resolved by the compiler.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticSymbolReference {
    /// Resolved declaration identity.
    pub target: SemanticSymbolId,
    /// Exact source occurrence.
    pub span:   Span,
    /// Resolved expression type when applicable.
    pub ty:     Option<SemanticType>,
    /// Whether this occurrence mutates its target.
    pub write:  bool,
}

/// Source-addressable semantic facts for one fully analyzed compilation unit.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticIndex {
    /// Source and builtin declarations.
    pub definitions:    Vec<SemanticSymbolDefinition>,
    /// Resolved source occurrences.
    pub references:     Vec<SemanticSymbolReference>,
    /// Lexical scopes derived from lowered HIR and physical source files.
    #[serde(default)]
    pub scopes:         Vec<SemanticScope>,
    /// Root scope for each physical source file.
    #[serde(default)]
    pub root_scopes:    BTreeMap<SourceId, SemanticScopeId>,
    /// Top-level source items in their flattened compiler order.
    #[serde(default)]
    pub source_order:   Vec<SemanticSourceOrder>,
    /// Physical include sites and the first flattened item inserted there.
    #[serde(default)]
    pub include_points: Vec<SemanticIncludePoint>,
}

/// Top-level source item in flattened compiler order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticSourceOrder {
    /// Zero-based position in [`crate::compiler::Script::items`].
    pub order: u32,
    /// Physical span of the item.
    pub span:  Span,
}

/// One physical include site mapped to the first flattened item from its target
/// source. This lets completion at whitespace immediately following an include
/// use compiler order even though that position has no AST item of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticIncludePoint {
    /// Physical source containing the include directive.
    pub source_id:    SourceId,
    /// Include directive token span.
    pub span:         Span,
    /// First flattened top-level item originating in the included source.
    pub target_order: u32,
}

impl SemanticIndex {
    /// Returns every declaration for `id` in source order.
    pub fn definitions_for(
        &self,
        id: &SemanticSymbolId,
    ) -> impl Iterator<Item = &SemanticSymbolDefinition> {
        self.definitions
            .iter()
            .filter(move |definition| &definition.id == id)
    }

    /// Returns every resolved use of `id` in source order.
    pub fn references_for(
        &self,
        id: &SemanticSymbolId,
    ) -> impl Iterator<Item = &SemanticSymbolReference> {
        self.references
            .iter()
            .filter(move |reference| &reference.target == id)
    }

    /// Finds the semantic target at a byte position, preferring a reference
    /// over its declaration when generated spans overlap.
    #[must_use]
    pub fn symbol_at(&self, source_id: SourceId, offset: usize) -> Option<&SemanticSymbolId> {
        self.references
            .iter()
            .filter(|reference| span_contains(reference.span, source_id, offset))
            .min_by_key(|reference| reference.span.end.saturating_sub(reference.span.start))
            .map(|reference| &reference.target)
            .or_else(|| {
                self.definitions
                    .iter()
                    .filter(|definition| span_contains(definition.span, source_id, offset))
                    .min_by_key(|definition| {
                        definition.span.end.saturating_sub(definition.span.start)
                    })
                    .map(|definition| &definition.id)
            })
    }

    /// Lists visible declarations at a source position, including builtins.
    /// Only declarations in scope and within their visibility range
    /// qualify. The nearest scope wins. For a prototype and its
    /// implementation, the first visible declaration in source
    /// order represents both.
    #[must_use]
    pub fn visible_definition_indices_at(&self, source_id: SourceId, offset: usize) -> Vec<usize> {
        let mut active_scopes = Vec::new();
        for scope in &self.scopes {
            if span_contains(scope.span, source_id, offset) {
                active_scopes.push(scope);
            }
        }
        active_scopes.sort_by_key(|scope| scope.span.len());
        let active_ids = active_scopes
            .iter()
            .map(|scope| scope.id)
            .collect::<Vec<_>>();

        let query_order = self
            .source_order
            .iter()
            .filter(|item| span_contains(item.span, source_id, offset))
            .min_by_key(|item| item.span.len())
            .map(|item| item.order)
            .or_else(|| {
                self.source_order
                    .iter()
                    .filter(|item| item.span.source_id == source_id && item.span.start <= offset)
                    .max_by_key(|item| item.span.start)
                    .map(|item| item.order)
            })
            .or_else(|| {
                self.include_points
                    .iter()
                    .filter(|point| point.source_id == source_id && point.span.start <= offset)
                    .max_by_key(|point| point.span.start)
                    .map(|point| point.target_order)
            });
        let mut selected =
            BTreeMap::<String, (&SemanticSymbolDefinition, usize, (u32, usize))>::new();
        for definition in &self.definitions {
            let builtin = is_builtin_definition(definition);
            if let Some(order) = definition.top_level_order {
                if query_order.is_none_or(|query| order > query) {
                    continue;
                }
            } else if !builtin
                && !definition
                    .visibility
                    .is_some_and(|visibility| span_contains(visibility, source_id, offset))
            {
                continue;
            }
            let depth = definition
                .scope
                .and_then(|scope| active_ids.iter().position(|active| *active == scope))
                .unwrap_or(usize::MAX);
            if definition.scope.is_some() && depth == usize::MAX {
                continue;
            }
            let order_key = (
                definition.top_level_order.unwrap_or(u32::MAX),
                definition.span.start,
            );
            match selected.get(&definition.name) {
                Some((_, previous_depth, _)) if *previous_depth < depth => continue,
                Some((previous, previous_depth, previous_key)) if *previous_depth == depth => {
                    let previous_builtin = is_builtin_definition(previous);
                    let current_builtin = builtin;
                    if previous.id == definition.id
                        || (previous_builtin && !current_builtin)
                        || (!previous_builtin && current_builtin)
                    {
                        if previous_builtin && !current_builtin
                            || (!current_builtin && !previous_builtin && order_key < *previous_key)
                        {
                            // Replace a builtin with a source declaration,
                            // or retain the earliest flattened declaration
                            // for a shared function identity.
                        } else {
                            continue;
                        }
                    } else {
                        continue;
                    }
                }
                _ => {}
            }
            selected.insert(definition.name.clone(), (definition, depth, order_key));
        }

        let mut visible = selected
            .into_values()
            .filter_map(|(definition, _, _)| {
                self.definitions
                    .iter()
                    .position(|candidate| std::ptr::eq(candidate, definition))
            })
            .collect::<Vec<_>>();
        visible.retain(|index| self.definitions.get(*index).is_some());
        visible.sort_by_key(|index| {
            self.definitions.get(*index).map(|definition| {
                (
                    definition.span.source_id,
                    definition.span.start,
                    definition.span.end,
                    definition.name.clone(),
                )
            })
        });
        visible
    }

    /// Returns the declarations visible at a source position.
    #[must_use]
    pub fn visible_symbols_at(
        &self,
        source_id: SourceId,
        offset: usize,
    ) -> Vec<&SemanticSymbolDefinition> {
        self.visible_definition_indices_at(source_id, offset)
            .into_iter()
            .filter_map(|index| self.definitions.get(index))
            .collect()
    }
}

/// Builds the editor/query index from the same typed HIR consumed by code
/// generation.
#[must_use]
pub fn build_semantic_index(
    script: &Script,
    semantic: &SemanticModel,
    hir: &HirModule,
    langspec: Option<&LangSpec>,
    sources: &SourceMap,
) -> SemanticIndex {
    SemanticIndexBuilder::new(script, semantic, hir, langspec, sources).build()
}

/// Builds the editor/query index while observing cooperative cancellation.
///
/// The same typed HIR and semantic model are used as
/// [`build_semantic_index`]; cancellation only controls traversal and never
/// changes the strict compiler's acceptance or code generation behavior.
pub fn build_semantic_index_with_cancellation(
    script: &Script,
    semantic: &SemanticModel,
    hir: &HirModule,
    langspec: Option<&LangSpec>,
    sources: &SourceMap,
    cancellation: &crate::CancellationToken,
) -> Result<SemanticIndex, crate::Cancelled> {
    cancellation.check()?;
    let index = SemanticIndexBuilder::new_with_cancellation(
        script,
        semantic,
        hir,
        langspec,
        sources,
        cancellation,
    )
    .build();
    cancellation.check()?;
    Ok(index)
}

struct SemanticIndexBuilder<'a> {
    script:          &'a Script,
    semantic:        &'a SemanticModel,
    hir:             &'a HirModule,
    langspec:        Option<&'a LangSpec>,
    tokens:          HashMap<SourceId, Vec<Token>>,
    source_spans:    Vec<Span>,
    source_names:    HashMap<String, SourceId>,
    index:           SemanticIndex,
    function_scopes: HashMap<FunctionKey, FunctionScopeFacts>,
    cancellation:    Option<&'a crate::CancellationToken>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct FunctionKey {
    source_id: SourceId,
    start:     usize,
}

#[derive(Debug, Default)]
struct FunctionScopeFacts {
    body:   Option<SemanticScopeId>,
    locals: BTreeMap<HirLocalId, SemanticScopeId>,
}

impl<'a> SemanticIndexBuilder<'a> {
    fn new(
        script: &'a Script,
        semantic: &'a SemanticModel,
        hir: &'a HirModule,
        langspec: Option<&'a LangSpec>,
        sources: &'a SourceMap,
    ) -> Self {
        Self::new_impl(script, semantic, hir, langspec, sources, None)
    }

    fn new_with_cancellation(
        script: &'a Script,
        semantic: &'a SemanticModel,
        hir: &'a HirModule,
        langspec: Option<&'a LangSpec>,
        sources: &'a SourceMap,
        cancellation: &'a crate::CancellationToken,
    ) -> Self {
        Self::new_impl(script, semantic, hir, langspec, sources, Some(cancellation))
    }

    fn new_impl(
        script: &'a Script,
        semantic: &'a SemanticModel,
        hir: &'a HirModule,
        langspec: Option<&'a LangSpec>,
        sources: &'a SourceMap,
        cancellation: Option<&'a crate::CancellationToken>,
    ) -> Self {
        let mut tokens = HashMap::new();
        let mut source_spans = Vec::new();
        let mut source_names = HashMap::new();
        for source in sources.iter() {
            if cancellation.is_some_and(crate::CancellationToken::is_cancelled) {
                break;
            }
            if let Ok(lexed) = Lexer::new(source.id, source.bytes()).lex_all() {
                tokens.insert(source.id, lexed);
            }
            source_spans.push(Span::new(source.id, 0, source.len()));
            source_names.insert(source.name.to_ascii_lowercase(), source.id);
        }
        Self {
            script,
            semantic,
            hir,
            langspec,
            tokens,
            source_spans,
            source_names,
            index: SemanticIndex::default(),
            function_scopes: HashMap::new(),
            cancellation,
        }
    }

    fn should_stop(&self) -> bool {
        self.cancellation
            .is_some_and(crate::CancellationToken::is_cancelled)
    }

    fn build(mut self) -> SemanticIndex {
        self.index.source_order = self
            .script
            .items
            .iter()
            .enumerate()
            .map(|(order, item)| SemanticSourceOrder {
                order: u32::try_from(order).unwrap_or(u32::MAX),
                span:  top_level_item_span(item),
            })
            .collect();
        self.index.include_points = self.record_include_points();
        self.record_scopes();
        if self.should_stop() {
            return self.index;
        }
        self.record_top_level_definitions();
        if self.should_stop() {
            return self.index;
        }
        self.record_builtin_definitions();
        if self.should_stop() {
            return self.index;
        }
        self.record_type_references();
        for function in &self.hir.functions {
            if self.should_stop() {
                return self.index;
            }
            self.record_function(function);
        }
        for global in &self.hir.globals {
            if self.should_stop() {
                return self.index;
            }
            if let Some(initializer) = &global.initializer {
                self.record_expr(initializer, None);
            }
        }
        self.index.definitions.sort_by_key(|definition| {
            (
                definition.span.source_id,
                definition.span.start,
                definition.span.end,
            )
        });
        self.index.references.sort_by_key(|reference| {
            (
                reference.span.source_id,
                reference.span.start,
                reference.span.end,
            )
        });
        for definition in &self.index.definitions {
            let Some(scope) = definition.scope else {
                continue;
            };
            if let Some(scope) = self.index.scopes.get_mut(scope.0 as usize) {
                scope.declarations.push(definition.id.clone());
            }
        }
        let definition_positions = self
            .index
            .definitions
            .iter()
            .map(|definition| {
                (
                    definition.id.clone(),
                    (definition.span.source_id, definition.span.start),
                )
            })
            .collect::<HashMap<_, _>>();
        for scope in &mut self.index.scopes {
            scope.declarations.sort_by_key(|id| {
                definition_positions
                    .get(id)
                    .copied()
                    .unwrap_or((SourceId::new(u32::MAX), usize::MAX))
            });
        }
        self.index
    }

    fn record_include_points(&self) -> Vec<SemanticIncludePoint> {
        let mut points = Vec::new();
        for (source_id, tokens) in &self.tokens {
            let mut cursor = 0;
            while cursor + 1 < tokens.len() {
                let Some(include) = tokens.get(cursor) else {
                    break;
                };
                let Some(argument) = tokens.get(cursor + 1) else {
                    break;
                };
                if include.kind == TokenKind::Keyword(Keyword::Include)
                    && argument.kind == TokenKind::String
                    && let Some(target_id) =
                        self.source_names.get(&argument.text.to_ascii_lowercase())
                    && let Some(target_order) = self.first_flattened_order(*target_id)
                {
                    points.push(SemanticIncludePoint {
                        source_id: *source_id,
                        span: include.span,
                        target_order,
                    });
                }
                cursor += 1;
            }
        }
        points.sort_by_key(|point| (point.source_id, point.span.start));
        points
    }

    fn first_flattened_order(&self, source_id: SourceId) -> Option<u32> {
        fn visit(
            builder: &SemanticIndexBuilder<'_>,
            source_id: SourceId,
            visited: &mut HashSet<SourceId>,
        ) -> Option<u32> {
            if !visited.insert(source_id) {
                return None;
            }
            let own = builder
                .index
                .source_order
                .iter()
                .filter(|item| item.span.source_id == source_id)
                .map(|item| item.order)
                .min();
            let included = builder
                .tokens
                .get(&source_id)
                .into_iter()
                .flat_map(|tokens| {
                    tokens.windows(2).filter_map(|pair| {
                        let [include, argument] = pair else {
                            return None;
                        };
                        (include.kind == TokenKind::Keyword(Keyword::Include)
                            && argument.kind == TokenKind::String)
                            .then(|| {
                                builder
                                    .source_names
                                    .get(&argument.text.to_ascii_lowercase())
                                    .copied()
                            })
                            .flatten()
                    })
                });
            included
                .filter_map(|child| visit(builder, child, visited))
                .chain(own)
                .min()
        }
        visit(self, source_id, &mut HashSet::new())
    }

    fn record_scopes(&mut self) {
        for span in self.source_spans.clone() {
            if self.should_stop() {
                return;
            }
            let id = self.push_scope(span, None, None);
            self.index.root_scopes.insert(span.source_id, id);
        }

        for function in &self.hir.functions {
            if self.should_stop() {
                return;
            }
            let Some(body) = &function.body else {
                continue;
            };
            let key = FunctionKey {
                source_id: function.span.source_id,
                start:     function.span.start,
            };
            let parent = self.index.root_scopes.get(&body.span.source_id).copied();
            let Some(parent) = parent else {
                continue;
            };
            let body_scope = self.push_scope(
                body.span,
                Some(parent),
                Some(SemanticSymbolId::Function(function.name.clone())),
            );
            let mut facts = FunctionScopeFacts {
                body:   Some(body_scope),
                locals: BTreeMap::new(),
            };
            self.record_block_scopes(body, body_scope, &mut facts);
            self.function_scopes.insert(key, facts);
        }
    }

    fn push_scope(
        &mut self,
        span: Span,
        parent: Option<SemanticScopeId>,
        function: Option<SemanticSymbolId>,
    ) -> SemanticScopeId {
        let id = SemanticScopeId(u32::try_from(self.index.scopes.len()).unwrap_or(u32::MAX));
        self.index.scopes.push(SemanticScope {
            id,
            span,
            parent,
            function,
            declarations: Vec::new(),
        });
        id
    }

    fn record_block_scopes(
        &mut self,
        block: &HirBlock,
        scope: SemanticScopeId,
        facts: &mut FunctionScopeFacts,
    ) {
        for statement in &block.statements {
            if self.should_stop() {
                return;
            }
            self.record_stmt_scopes(statement, scope, facts);
        }
    }

    fn record_stmt_scopes(
        &mut self,
        statement: &HirStmt,
        scope: SemanticScopeId,
        facts: &mut FunctionScopeFacts,
    ) {
        if self.should_stop() {
            return;
        }
        match statement {
            HirStmt::Block(block) => {
                let child = self.push_scope(
                    block.span,
                    Some(scope),
                    self.index
                        .scopes
                        .get(scope.0 as usize)
                        .and_then(|scope| scope.function.clone()),
                );
                self.record_block_scopes(block, child, facts);
            }
            HirStmt::Declare(declaration) => {
                for declarator in &declaration.declarators {
                    facts.locals.insert(declarator.local, scope);
                }
            }
            HirStmt::If(statement) => {
                self.record_stmt_scopes(&statement.then_branch, scope, facts);
                if let Some(branch) = &statement.else_branch {
                    self.record_stmt_scopes(branch, scope, facts);
                }
            }
            HirStmt::Switch(statement) => self.record_stmt_scopes(&statement.body, scope, facts),
            HirStmt::While(statement) => self.record_stmt_scopes(&statement.body, scope, facts),
            HirStmt::DoWhile(statement) => self.record_stmt_scopes(&statement.body, scope, facts),
            HirStmt::For(statement) => self.record_stmt_scopes(&statement.body, scope, facts),
            HirStmt::Expr(_)
            | HirStmt::Case(_)
            | HirStmt::Return(_)
            | HirStmt::Default(_)
            | HirStmt::Break(_)
            | HirStmt::Continue(_)
            | HirStmt::Empty(_) => {}
        }
    }

    fn record_top_level_definitions(&mut self) {
        for (item_order, item) in self.script.items.iter().enumerate() {
            let item_order = u32::try_from(item_order).unwrap_or(u32::MAX);
            match item {
                TopLevelItem::Function(function) => {
                    let id = SemanticSymbolId::Function(function.name.clone());
                    self.definition_with_metadata(
                        id,
                        &function.name,
                        SemanticSymbolKind::Function,
                        function.span,
                        self.semantic
                            .functions
                            .get(&function.name)
                            .map(|function| function.return_type.clone()),
                        None,
                        None,
                        self.root_visibility(function.span),
                        Some(if function.body.is_some() {
                            SemanticFunctionRole::Implementation
                        } else {
                            SemanticFunctionRole::Declaration
                        }),
                        function.body.as_ref().map(|body| body.span),
                        Some(item_order),
                    );
                }
                TopLevelItem::Global(declaration) => {
                    for declarator in &declaration.declarators {
                        let global = self.semantic.globals.get(&declarator.name);
                        self.definition_with_metadata(
                            SemanticSymbolId::Global(declarator.name.clone()),
                            &declarator.name,
                            if global.is_some_and(|global| global.is_const) {
                                SemanticSymbolKind::Constant
                            } else {
                                SemanticSymbolKind::Global
                            },
                            declarator.span,
                            global.map(|global| global.ty.clone()),
                            None,
                            None,
                            self.root_visibility(declarator.span),
                            None,
                            None,
                            Some(item_order),
                        );
                    }
                }
                TopLevelItem::Struct(structure) => {
                    let owner = SemanticSymbolId::Struct(structure.name.clone());
                    self.definition_with_metadata(
                        owner.clone(),
                        &structure.name,
                        SemanticSymbolKind::Struct,
                        structure.span,
                        Some(SemanticType::Struct(structure.name.clone())),
                        None,
                        None,
                        self.root_visibility(structure.span),
                        None,
                        None,
                        Some(item_order),
                    );
                    let resolved_fields = self
                        .semantic
                        .structs
                        .get(&structure.name)
                        .map(|resolved| {
                            resolved
                                .fields
                                .iter()
                                .map(|field| (field.name.clone(), field.ty.clone()))
                                .collect::<BTreeMap<_, _>>()
                        })
                        .unwrap_or_default();
                    for field in structure.fields.iter().flat_map(|field| &field.names) {
                        self.definition_with_metadata(
                            SemanticSymbolId::Field {
                                owner: structure.name.clone(),
                                name:  field.name.clone(),
                            },
                            &field.name,
                            SemanticSymbolKind::Field,
                            field.span,
                            resolved_fields.get(&field.name).cloned(),
                            Some(owner.clone()),
                            None,
                            self.root_visibility(field.span),
                            None,
                            None,
                            Some(item_order),
                        );
                    }
                }
                TopLevelItem::Include(_) => {}
            }
        }
    }

    fn record_builtin_definitions(&mut self) {
        let Some(langspec) = self.langspec else {
            return
        };
        for function in &langspec.functions {
            self.index.definitions.push(SemanticSymbolDefinition {
                id:               SemanticSymbolId::BuiltinFunction(function.name.clone()),
                name:             function.name.clone(),
                kind:             SemanticSymbolKind::BuiltinFunction,
                span:             Span::new(SourceId::new(u32::MAX), 0, 0),
                declaration_span: Span::new(SourceId::new(u32::MAX), 0, 0),
                ty:               self
                    .semantic
                    .functions
                    .get(&function.name)
                    .map(|function| function.return_type.clone()),
                container:        None,
                scope:            None,
                visibility:       None,
                function_role:    None,
                body_span:        None,
                top_level_order:  None,
            });
        }
        for constant in &langspec.constants {
            self.index.definitions.push(SemanticSymbolDefinition {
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
            self.index.definitions.push(SemanticSymbolDefinition {
                id:               SemanticSymbolId::EngineStructure(structure.clone()),
                name:             structure.clone(),
                kind:             SemanticSymbolKind::EngineStructure,
                span:             Span::new(SourceId::new(u32::MAX), 0, 0),
                declaration_span: Span::new(SourceId::new(u32::MAX), 0, 0),
                ty:               Some(SemanticType::EngineStructure(structure.clone())),
                container:        None,
                scope:            None,
                visibility:       None,
                function_role:    None,
                body_span:        None,
                top_level_order:  None,
            });
        }
    }

    fn record_function(&mut self, function: &HirFunction) {
        let function_id = SemanticSymbolId::Function(function.name.clone());
        let key = FunctionKey {
            source_id: function.span.source_id,
            start:     function.span.start,
        };
        let body_scope = self.function_scopes.get(&key).and_then(|facts| facts.body);
        for parameter in &function.parameters {
            let visibility = body_scope.and_then(|scope| {
                self.index
                    .scopes
                    .get(scope.0 as usize)
                    .map(|scope| Span::new(scope.span.source_id, scope.span.start, scope.span.end))
            });
            self.definition_with_metadata(
                SemanticSymbolId::Local {
                    function_source: function.span.source_id,
                    function_start:  function.span.start,
                    local:           parameter.local,
                },
                &parameter.name,
                SemanticSymbolKind::Parameter,
                parameter.span,
                Some(parameter.ty.clone()),
                Some(function_id.clone()),
                body_scope,
                visibility,
                None,
                None,
                None,
            );
            if let Some(default) = &parameter.default {
                self.record_expr(default, Some(function));
            }
        }
        for local in function
            .locals
            .iter()
            .filter(|local| matches!(local.kind, crate::HirLocalKind::Local))
        {
            let scope = self
                .function_scopes
                .get(&key)
                .and_then(|facts| facts.locals.get(&local.id).copied());
            let visibility = scope.and_then(|scope| {
                self.index.scopes.get(scope.0 as usize).map(|scope| {
                    Span::new(
                        scope.span.source_id,
                        local.declaration_span.start,
                        scope.span.end,
                    )
                })
            });
            self.definition_with_metadata(
                SemanticSymbolId::Local {
                    function_source: function.span.source_id,
                    function_start:  function.span.start,
                    local:           local.id,
                },
                &local.name,
                SemanticSymbolKind::Local,
                local.declaration_span,
                Some(local.ty.clone()),
                Some(function_id.clone()),
                scope,
                visibility,
                None,
                None,
                None,
            );
        }
        if let Some(body) = &function.body {
            self.record_block(body, function);
        }
    }

    fn record_block(&mut self, block: &HirBlock, function: &HirFunction) {
        for statement in &block.statements {
            self.record_stmt(statement, function);
        }
    }

    fn record_stmt(&mut self, statement: &HirStmt, function: &HirFunction) {
        if self.should_stop() {
            return;
        }
        match statement {
            HirStmt::Block(block) => self.record_block(block, function),
            HirStmt::Declare(declaration) => {
                for declarator in &declaration.declarators {
                    if let Some(initializer) = &declarator.initializer {
                        self.record_expr(initializer, Some(function));
                    }
                }
            }
            HirStmt::Expr(expression) | HirStmt::Case(expression) => {
                self.record_expr(expression, Some(function));
            }
            HirStmt::If(statement) => {
                self.record_expr(&statement.condition, Some(function));
                self.record_stmt(&statement.then_branch, function);
                if let Some(branch) = &statement.else_branch {
                    self.record_stmt(branch, function);
                }
            }
            HirStmt::Switch(statement) => {
                self.record_expr(&statement.condition, Some(function));
                self.record_stmt(&statement.body, function);
            }
            HirStmt::Return(statement) => {
                if let Some(value) = &statement.value {
                    self.record_expr(value, Some(function));
                }
            }
            HirStmt::While(statement) => {
                self.record_expr(&statement.condition, Some(function));
                self.record_stmt(&statement.body, function);
            }
            HirStmt::DoWhile(statement) => {
                self.record_stmt(&statement.body, function);
                self.record_expr(&statement.condition, Some(function));
            }
            HirStmt::For(statement) => {
                for expression in [
                    statement.initializer.as_ref(),
                    statement.condition.as_ref(),
                    statement.update.as_ref(),
                ]
                .into_iter()
                .flatten()
                {
                    self.record_expr(expression, Some(function));
                }
                self.record_stmt(&statement.body, function);
            }
            HirStmt::Default(_) | HirStmt::Break(_) | HirStmt::Continue(_) | HirStmt::Empty(_) => {}
        }
    }

    fn record_expr(&mut self, expression: &HirExpr, function: Option<&HirFunction>) {
        if self.should_stop() {
            return;
        }
        match &expression.kind {
            HirExprKind::Value(value) => {
                let target = match value {
                    HirValueRef::Local(local) => function.map(|function| SemanticSymbolId::Local {
                        function_source: function.span.source_id,
                        function_start:  function.span.start,
                        local:           *local,
                    }),
                    HirValueRef::Global(name) | HirValueRef::ConstGlobal(name) => {
                        Some(SemanticSymbolId::Global(name.clone()))
                    }
                    HirValueRef::BuiltinConstant(name) => {
                        Some(SemanticSymbolId::BuiltinConstant(name.clone()))
                    }
                };
                if let Some(target) = target {
                    self.reference(
                        target,
                        expression.span,
                        None,
                        Some(expression.ty.clone()),
                        false,
                    );
                }
            }
            HirExprKind::Call {
                target,
                arguments,
            } => {
                let (target, name) = match target {
                    HirCallTarget::Function(name) => {
                        (SemanticSymbolId::Function(name.clone()), name.as_str())
                    }
                    HirCallTarget::Builtin(name) => (
                        SemanticSymbolId::BuiltinFunction(name.clone()),
                        name.as_str(),
                    ),
                };
                self.reference(
                    target,
                    expression.span,
                    Some(name),
                    Some(expression.ty.clone()),
                    false,
                );
                for argument in arguments {
                    self.record_expr(argument, function);
                }
            }
            HirExprKind::FieldAccess {
                base,
                field,
            } => {
                self.record_expr(base, function);
                if let SemanticType::Struct(owner) = &base.ty {
                    self.reference(
                        SemanticSymbolId::Field {
                            owner: owner.clone(),
                            name:  field.clone(),
                        },
                        expression.span,
                        Some(field),
                        Some(expression.ty.clone()),
                        false,
                    );
                }
            }
            HirExprKind::Binary {
                left: value,
                right: fallback,
                ..
            }
            | HirExprKind::Assignment {
                left: value,
                right: fallback,
                ..
            } => {
                self.record_expr(value, function);
                self.record_expr(fallback, function);
            }
            HirExprKind::Unary {
                expr, ..
            } => self.record_expr(expr, function),
            HirExprKind::Conditional {
                condition,
                when_true,
                when_false,
            } => {
                self.record_expr(condition, function);
                self.record_expr(when_true, function);
                self.record_expr(when_false, function);
            }
            HirExprKind::Literal(_) => {}
        }
    }

    fn record_type_references(&mut self) {
        for item in &self.script.items {
            match item {
                TopLevelItem::Function(function) => {
                    self.type_reference(&function.return_type);
                    for parameter in &function.parameters {
                        self.type_reference(&parameter.ty);
                        if let Some(default) = &parameter.default {
                            self.record_scoped_identifiers(default);
                        }
                    }
                    if let Some(body) = &function.body {
                        for statement in &body.statements {
                            self.record_stmt_types(statement);
                        }
                    }
                }
                TopLevelItem::Global(declaration) => {
                    self.type_reference(&declaration.ty);
                    for declarator in &declaration.declarators {
                        if let Some(initializer) = &declarator.initializer {
                            self.record_scoped_identifiers(initializer);
                        }
                    }
                }
                TopLevelItem::Struct(structure) => {
                    for field in &structure.fields {
                        self.type_reference(&field.ty);
                    }
                }
                TopLevelItem::Include(_) => {}
            }
        }
    }

    fn record_stmt_types(&mut self, statement: &Stmt) {
        match statement {
            Stmt::Block(block) => {
                for statement in &block.statements {
                    self.record_stmt_types(statement);
                }
            }
            Stmt::Declaration(declaration) => {
                self.type_reference(&declaration.ty);
                for declarator in &declaration.declarators {
                    if let Some(initializer) = &declarator.initializer {
                        self.record_scoped_identifiers(initializer);
                    }
                }
            }
            Stmt::Expression(statement) => self.record_scoped_identifiers(&statement.expr),
            Stmt::If(statement) => {
                self.record_scoped_identifiers(&statement.condition);
                self.record_stmt_types(&statement.then_branch);
                if let Some(branch) = &statement.else_branch {
                    self.record_stmt_types(branch);
                }
            }
            Stmt::Switch(statement) => {
                self.record_scoped_identifiers(&statement.condition);
                self.record_stmt_types(&statement.body);
            }
            Stmt::Return(statement) => {
                if let Some(value) = &statement.value {
                    self.record_scoped_identifiers(value);
                }
            }
            Stmt::While(statement) => {
                self.record_scoped_identifiers(&statement.condition);
                self.record_stmt_types(&statement.body);
            }
            Stmt::DoWhile(statement) => {
                self.record_stmt_types(&statement.body);
                self.record_scoped_identifiers(&statement.condition);
            }
            Stmt::For(statement) => {
                for expression in [
                    statement.initializer.as_ref(),
                    statement.condition.as_ref(),
                    statement.update.as_ref(),
                ]
                .into_iter()
                .flatten()
                {
                    self.record_scoped_identifiers(expression);
                }
                self.record_stmt_types(&statement.body);
            }
            Stmt::Case(statement) => self.record_scoped_identifiers(&statement.value),
            Stmt::Default(_) | Stmt::Break(_) | Stmt::Continue(_) | Stmt::Empty(_) => {}
        }
    }

    fn record_scoped_identifiers(&mut self, expression: &Expr) {
        match &expression.kind {
            ExprKind::Call {
                callee,
                arguments,
            } => {
                self.record_scoped_identifiers(callee);
                for argument in arguments {
                    self.record_scoped_identifiers(argument);
                }
            }
            ExprKind::FieldAccess {
                base, ..
            }
            | ExprKind::Unary {
                expr: base, ..
            } => {
                self.record_scoped_identifiers(base);
            }
            ExprKind::Binary {
                left,
                right,
                ..
            }
            | ExprKind::Assignment {
                left,
                right,
                ..
            } => {
                self.record_scoped_identifiers(left);
                self.record_scoped_identifiers(right);
            }
            ExprKind::Conditional {
                condition,
                when_true,
                when_false,
            } => {
                self.record_scoped_identifiers(condition);
                self.record_scoped_identifiers(when_true);
                self.record_scoped_identifiers(when_false);
            }
            ExprKind::Literal(_) | ExprKind::Identifier(_) => {}
        }
    }

    fn type_reference(&mut self, ty: &TypeSpec) {
        let (target, name) = match &ty.kind {
            TypeKind::Struct(name) => (SemanticSymbolId::Struct(name.clone()), name.as_str()),
            TypeKind::EngineStructure(name) => (
                SemanticSymbolId::EngineStructure(name.clone()),
                name.as_str(),
            ),
            _ => return,
        };
        self.reference(target, ty.span, Some(name), None, false);
    }

    fn definition_with_metadata(
        &mut self,
        id: SemanticSymbolId,
        name: &str,
        kind: SemanticSymbolKind,
        approximate_span: Span,
        ty: Option<SemanticType>,
        container: Option<SemanticSymbolId>,
        scope: Option<SemanticScopeId>,
        visibility: Option<Span>,
        function_role: Option<SemanticFunctionRole>,
        body_span: Option<Span>,
        top_level_order: Option<u32>,
    ) {
        let span = self
            .identifier_span(approximate_span, name, false)
            .unwrap_or(approximate_span);
        self.index.definitions.push(SemanticSymbolDefinition {
            id,
            name: name.to_string(),
            kind,
            span,
            declaration_span: approximate_span,
            ty,
            container,
            scope,
            visibility,
            function_role,
            body_span,
            top_level_order,
        });
    }

    fn root_visibility(&self, span: Span) -> Option<Span> {
        let scope = self.index.root_scopes.get(&span.source_id)?;
        let root = self.index.scopes.get(scope.0 as usize)?.span;
        Some(Span::new(span.source_id, span.start, root.end))
    }

    fn reference(
        &mut self,
        target: SemanticSymbolId,
        approximate_span: Span,
        name: Option<&str>,
        ty: Option<SemanticType>,
        write: bool,
    ) {
        let span = name
            .and_then(|name| self.identifier_span(approximate_span, name, true))
            .unwrap_or(approximate_span);
        self.index.references.push(SemanticSymbolReference {
            target,
            span,
            ty,
            write,
        });
    }

    fn identifier_span(&self, span: Span, name: &str, from_end: bool) -> Option<Span> {
        let tokens = self.tokens.get(&span.source_id)?;
        let mut matching = tokens.iter().filter(|token| {
            token.kind == TokenKind::Identifier
                && token.text == name
                && token.span.start >= span.start
                && token.span.end <= span.end
        });
        if from_end {
            matching.next_back().map(|token| token.span)
        } else {
            matching.next().map(|token| token.span)
        }
    }
}

fn span_contains(span: Span, source_id: SourceId, offset: usize) -> bool {
    span.source_id == source_id && offset >= span.start && offset <= span.end
}

fn is_builtin_definition(definition: &SemanticSymbolDefinition) -> bool {
    matches!(
        definition.kind,
        SemanticSymbolKind::BuiltinFunction
            | SemanticSymbolKind::BuiltinConstant
            | SemanticSymbolKind::EngineStructure
    )
}

fn top_level_item_span(item: &TopLevelItem) -> Span {
    match item {
        TopLevelItem::Include(include) => include.span,
        TopLevelItem::Global(declaration) => declaration.span,
        TopLevelItem::Function(function) => function.span,
        TopLevelItem::Struct(structure) => structure.span,
    }
}

#[cfg(test)]
mod tests {
    use super::{SemanticFunctionRole, SemanticSymbolId, SemanticSymbolKind, build_semantic_index};
    use crate::{
        BuiltinFunction, BuiltinType, CompilerResourceLimits, IncludeEdge, LangSpec, SourceBundle,
        SourceFile, SourceId, SourceMap, analyze_script, include_source_bundle, lower_to_hir,
        parse_source, parse_tokens,
    };

    fn build_index(source: &[u8], langspec: Option<&LangSpec>) -> super::SemanticIndex {
        let source_id = SourceId::new(0);
        let file = SourceFile::new(source_id, "main", source.to_vec());
        let script = parse_source(&file, langspec).expect("parse test script");
        let semantic = analyze_script(&script, langspec).expect("analyze test script");
        let hir = lower_to_hir(&script, &semantic, langspec).expect("lower test script");
        let mut source_map = SourceMap::new();
        source_map.insert_file(file);
        build_semantic_index(&script, &semantic, &hir, langspec, &source_map)
    }

    #[test]
    fn typed_index_resolves_shadowed_locals_and_struct_fields()
    -> Result<(), Box<dyn std::error::Error>> {
        let source = br#"
struct Pair { int left; int right; };
struct Pair MakePair();
void main() {
    struct Pair pair = MakePair();
    int value = pair.left;
    { int value = pair.right; value = value + 1; }
    value = value + 1;
}
"#;
        let source_id = SourceId::new(0);
        let file = SourceFile::new(source_id, "main", source.to_vec());
        let script = parse_source(&file, None)?;
        let semantic = analyze_script(&script, None)?;
        let hir = lower_to_hir(&script, &semantic, None)?;
        let mut source_map = SourceMap::new();
        source_map.insert_file(file);
        let index = build_semantic_index(&script, &semantic, &hir, None, &source_map);

        let left = SemanticSymbolId::Field {
            owner: "Pair".to_string(),
            name:  "left".to_string(),
        };
        let right = SemanticSymbolId::Field {
            owner: "Pair".to_string(),
            name:  "right".to_string(),
        };
        assert_eq!(index.references_for(&left).count(), 1);
        assert_eq!(index.references_for(&right).count(), 1);

        let value_definitions = index
            .definitions
            .iter()
            .filter(|definition| definition.name == "value")
            .collect::<Vec<_>>();
        assert_eq!(value_definitions.len(), 2);
        let Some((outer, inner)) = value_definitions.first().zip(value_definitions.get(1)) else {
            return Err(std::io::Error::other("expected two value definitions").into());
        };
        assert_ne!(outer.id, inner.id);
        assert_eq!(index.references_for(&outer.id).count(), 2);
        assert_eq!(index.references_for(&inner.id).count(), 2);
        Ok(())
    }

    #[test]
    fn visibility_tracks_prototypes_source_order_and_function_roles() {
        let source = br#"void later(int hidden);
void main(int parameter) {
    int value = value;
    { int value = value; value = value + 1; }
    value = value + parameter;
}
void later(int hidden) {}
"#;
        let index = build_index(source, None);
        let source_id = SourceId::new(0);
        let text = String::from_utf8(source.to_vec()).expect("ascii test source");

        let later = index
            .definitions_for(&SemanticSymbolId::Function("later".to_string()))
            .collect::<Vec<_>>();
        assert_eq!(later.len(), 2);
        let Some((declaration, implementation)) = later.first().zip(later.get(1)) else {
            return;
        };
        assert_eq!(
            declaration.function_role,
            Some(SemanticFunctionRole::Declaration)
        );
        assert_eq!(
            implementation.function_role,
            Some(SemanticFunctionRole::Implementation)
        );
        assert!(implementation.body_span.is_some());
        assert!(declaration.body_span.is_none());

        let main_body = text.find("int value = value").expect("main body") + 12;
        let visible = index.visible_symbols_at(source_id, main_body);
        assert!(visible.iter().any(|definition| {
            definition.id == SemanticSymbolId::Function("later".to_string())
        }));
        assert!(
            visible
                .iter()
                .any(|definition| definition.name == "parameter")
        );
        assert!(!visible.iter().any(|definition| definition.name == "hidden"));
        assert!(visible.iter().any(|definition| definition.name == "value"));

        let inner = text.find("{ int value").expect("inner block") + 20;
        let inner_visible = index.visible_symbols_at(source_id, inner);
        let inner_value = inner_visible
            .iter()
            .find(|definition| definition.name == "value")
            .expect("inner value");
        assert_eq!(inner_value.kind, SemanticSymbolKind::Local);
        let outer_value = index
            .definitions
            .iter()
            .filter(|definition| definition.name == "value")
            .find(|definition| definition.visibility.is_some_and(|span| span.end > inner))
            .expect("outer value");
        assert_ne!(inner_value.id, outer_value.id);

        let after_inner = text.find("value = value + parameter").expect("after inner");
        let after_visible = index.visible_symbols_at(source_id, after_inner);
        let after_value = after_visible
            .iter()
            .find(|definition| definition.name == "value")
            .expect("outer value after inner block");
        assert_eq!(after_value.id, outer_value.id);
    }

    #[test]
    fn builtins_are_visible_at_every_source_position() {
        let langspec = LangSpec {
            engine_num_structures: 0,
            engine_structures:     Vec::new(),
            constants:             Vec::new(),
            functions:             vec![BuiltinFunction {
                name:        "EngineCall".to_string(),
                return_type: BuiltinType::Void,
                parameters:  Vec::new(),
            }],
        };
        let source = b"void main() { return; }";
        let index = build_index(source, Some(&langspec));
        for offset in [0, 5, source.len()] {
            assert!(
                index
                    .visible_symbols_at(SourceId::new(0), offset)
                    .iter()
                    .any(|definition| definition.name == "EngineCall")
            );
        }
    }

    #[test]
    fn top_level_globals_and_structs_follow_flattened_declaration_order() {
        let source =
            b"void main() { int local = 0; }\nint later_global;\nstruct Later { int field; };\n";
        let index = build_index(source, None);
        let source_id = SourceId::new(0);
        let main_body = 17;
        let before = index.visible_symbols_at(source_id, main_body);
        assert!(
            !before
                .iter()
                .any(|definition| definition.name == "later_global")
        );
        assert!(!before.iter().any(|definition| definition.name == "Later"));

        let after = source
            .iter()
            .position(|byte| *byte == b's')
            .expect("struct declaration");
        let after_visible = index.visible_symbols_at(source_id, after);
        assert!(
            after_visible
                .iter()
                .any(|definition| definition.name == "later_global")
        );
        assert!(
            after_visible
                .iter()
                .any(|definition| definition.name == "Later")
        );
    }

    #[test]
    fn local_identity_and_visibility_do_not_cross_function_boundaries() {
        let source = b"void first() { int value = 1; value = value + 1; }\nvoid second() { int value = 2; value = value + 1; }\n";
        let index = build_index(source, None);
        let text = String::from_utf8_lossy(source);
        let first_offset = text.find("int value = 1").expect("first local") + 12;
        let second_offset = text.find("int value = 2").expect("second local") + 12;
        let first = index
            .visible_symbols_at(SourceId::new(0), first_offset)
            .into_iter()
            .find(|definition| definition.name == "value")
            .expect("first value");
        let second = index
            .visible_symbols_at(SourceId::new(0), second_offset)
            .into_iter()
            .find(|definition| definition.name == "value")
            .expect("second value");
        assert_ne!(first.id, second.id);
        assert_eq!(first.kind, SemanticSymbolKind::Local);
        assert_eq!(second.kind, SemanticSymbolKind::Local);
    }

    #[test]
    fn visibility_uses_flattened_include_order_not_source_id_order() {
        let mut source_map = SourceMap::new();
        let root_id = source_map.add_file(
            "root.nss",
            b"#include \"included.nss\"\nvoid root_fn() {}\n".to_vec(),
        );
        let included_id = source_map.add_file("included.nss", b"void included();\n".to_vec());
        let bundle = SourceBundle {
            source_map,
            root_id,
            source_order: vec![root_id, included_id],
            include_edges: vec![IncludeEdge {
                from:         root_id,
                to:           included_id,
                include_name: "included.nss".to_string(),
            }],
            resource_limits: CompilerResourceLimits::default(),
        };
        let included = include_source_bundle(&bundle).expect("expand include");
        let script = parse_tokens(included.tokens, None).expect("parse flattened source");
        let semantic = analyze_script(&script, None).expect("analyze flattened source");
        let hir = lower_to_hir(&script, &semantic, None).expect("lower flattened source");
        let index = build_semantic_index(&script, &semantic, &hir, None, &bundle.source_map);

        let root_offset = bundle
            .source_map
            .get(root_id)
            .and_then(|source| source.text().find("root_fn()"))
            .expect("root function")
            + 10;
        let root_visible = index.visible_symbols_at(root_id, root_offset);
        assert!(
            root_visible
                .iter()
                .any(|definition| definition.name == "included")
        );
        let after_include = bundle
            .source_map
            .get(root_id)
            .and_then(|source| source.text().find("void root_fn"))
            .expect("root function")
            .saturating_sub(1);
        let after_include_visible = index.visible_symbols_at(root_id, after_include);
        assert!(
            after_include_visible
                .iter()
                .any(|definition| definition.name == "included")
        );

        let included_offset = 5;
        let included_visible = index.visible_symbols_at(included_id, included_offset);
        assert!(
            !included_visible
                .iter()
                .any(|definition| definition.name == "root_fn")
        );
    }

    #[test]
    fn additive_visibility_facts_deserialize_legacy_indexes() {
        let legacy = r#"{"definitions":[],"references":[]}"#;
        let index: super::SemanticIndex =
            serde_json::from_str(legacy).expect("legacy semantic index remains readable");
        assert!(index.scopes.is_empty());
        assert!(index.root_scopes.is_empty());
        assert!(index.source_order.is_empty());
        assert!(index.include_points.is_empty());
    }
}
