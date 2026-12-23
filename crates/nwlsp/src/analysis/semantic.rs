//! Tracks each flattened compilation root and its physical source locations in
//! Salsa. Valid roots use the strict `nwscript` compiler. For incomplete roots,
//! the recovering lexer supplies partial results.

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::Arc,
};

use nwpkg::extension::{DependencyMacroSnapshot, dependency_macro_registry_from_snapshot};
use nwscript::{
    CancellationToken,
    compiler::{
        HirBlock, HirCallTarget, HirExpr, HirExprKind, HirStmt, IncludeEdge as CompilerIncludeEdge,
        IncludeError, LexerError, NW_SCRIPT_SOURCE_RES_TYPE, Script, ScriptResolver,
        SemanticFunctionRole as CompilerFunctionRole, SemanticIndex as CompilerSemanticIndex,
        SemanticModel, SemanticSymbolDefinition as CompilerSemanticDefinition, SemanticSymbolId,
        SemanticSymbolKind, SemanticType, SourceBundle, SourceError, SourceId, SourceMap, Span,
        Token, TokenKind, analyze_script_with_cancellation, build_semantic_index_with_cancellation,
        include_source_bundle_with_cancellation, lex_bytes_lossless_with_cancellation,
        lower_to_hir_with_cancellation, parse_langspec_bytes,
        parse_langspec_bytes_with_cancellation, parse_tokens_with_cancellation,
        recover_visible_definitions_with_cancellation,
    },
    extension::{
        ExtendedFrontend, ExtendedSymbolKind as CompilerExtensionSymbolKind, MacroExpansionOptions,
        analyze_extensions_with_cancellation, default_macro_registry,
        expand_source_bundle_with_cancellation,
    },
};
use nwtypes::resman::prelude::ResType;

use crate::project::ProjectId;

thread_local! {
    /// Request cancellation scoped to the synchronous Salsa root query.
    /// Salsa query keys remain purely semantic inputs; the token is execution
    /// state installed only for the duration of a request call.
    static ROOT_QUERY_CANCELLATION: RefCell<Option<CancellationToken>> = const { RefCell::new(None) };
}

/// Stable identity for one project-owned flattened compilation root.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RootContextId {
    project_id: ProjectId,
    root_id:    u32,
}

impl RootContextId {
    /// Creates a root context identity.
    #[must_use]
    pub const fn new(project_id: ProjectId, root_id: u32) -> Self {
        Self {
            project_id,
            root_id,
        }
    }

    /// Project that owns this context.
    #[must_use]
    pub const fn project_id(self) -> ProjectId {
        self.project_id
    }

    /// Project-local compilation-root identity.
    #[must_use]
    pub const fn root_id(self) -> u32 {
        self.root_id
    }

    /// Stable numeric key used for Salsa input identity.
    #[must_use]
    pub fn raw(self) -> u32 {
        let mut hash = 0x811c9dc5_u32;
        for byte in self.project_id.raw().to_le_bytes() {
            hash ^= u32::from(byte);
            hash = hash.wrapping_mul(0x01000193);
        }
        for byte in self.root_id.to_le_bytes() {
            hash ^= u32::from(byte);
            hash = hash.wrapping_mul(0x01000193);
        }
        hash
    }
}

/// Physical source record participating in a root context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootSourceRecord {
    /// Stable VFS file identity.
    pub file_id:        u32,
    /// Canonical physical or cache path.
    pub path:           String,
    /// Include-resolver spelling for this source.
    pub logical_name:   String,
    /// Exact compiler bytes at the VFS revision.
    pub bytes:          Vec<u8>,
    /// Whether the editor text is representable in compiler encoding.
    pub encoding_valid: bool,
}

/// Include edge in a root's flattened source graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootIncludeEdge {
    /// Including VFS file identity.
    pub from:         u32,
    /// Included VFS file identity.
    pub to:           u32,
    /// Authored include spelling.
    pub include_name: String,
}

/// An authored include that was unresolved while constructing this root.
/// Keeping it in the Salsa input preserves the source fact for diagnostics
/// and include quick-fixes even though no physical child file exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootUnresolvedInclude {
    /// Including VFS file identity.
    pub from:         u32,
    /// Authored include spelling.
    pub include_name: String,
    /// Inclusive byte start of the include argument.
    pub start:        usize,
    /// Exclusive byte end of the include argument.
    pub end:          usize,
}

/// The Salsa input for one immutable flattened compilation-root context.
#[salsa::input(debug)]
pub struct RootInput {
    #[returns(copy)]
    pub(super) id:                  u32,
    #[returns(copy)]
    pub(super) compilation_root_id: u32,
    #[returns(copy)]
    pub(super) project_id:          u32,
    #[returns(copy)]
    pub(super) root_file:           u32,
    #[returns(deref)]
    pub(super) root_name:           String,
    #[returns(deref)]
    pub(super) source_records:      Vec<RootSourceRecord>,
    #[returns(deref)]
    pub(super) include_edges:       Vec<RootIncludeEdge>,
    #[returns(deref)]
    pub(super) unresolved_includes: Vec<RootUnresolvedInclude>,
    #[returns(deref)]
    pub(super) project_fingerprint: String,
    #[returns(deref)]
    pub(super) macro_identity:      String,
    /// Exact dependency macro bundles and preprocessed token streams selected
    /// by the authoritative nwpkg session. Keeping the immutable snapshot as
    /// a Salsa input prevents root queries from reopening files or duplicating
    /// package candidate selection.
    #[returns(clone)]
    pub(super) macro_snapshot:      DependencyMacroSnapshot,
    /// Package macro-registry validation failure, if any.
    #[returns(deref)]
    pub(super) macro_error:         String,
}

/// Which semantic authority produced a root context.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SemanticMode {
    /// The strict compiler parsed, analyzed, and lowered the root.
    Strict,
    /// The authored extension frontend was retained and the lowered root was
    /// also accepted by the strict compiler.
    Extended,
    /// Strict analysis failed; facts are conservative partial editor facts.
    Partial,
}

/// A source span expressed in nwlsp's physical-file coordinate space.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SemanticSpan {
    /// VFS file identity, or `None` for a builtin language-spec symbol.
    pub file_id: Option<u32>,
    /// Inclusive byte start.
    pub start:   usize,
    /// Exclusive byte end.
    pub end:     usize,
}

/// Compiler or extension diagnostic retained by a root context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticDiagnostic {
    /// Stable authority/code family.
    pub code:    String,
    /// Human-readable diagnostic message.
    pub message: String,
    /// Source location when the authority supplied one.
    pub span:    Option<SemanticSpan>,
}

/// Source-addressable semantic declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticDefinition {
    /// Stable context-local symbol identity.
    pub id:               String,
    /// Authored/display name.
    pub name:             String,
    /// Stable symbol category.
    pub kind:             String,
    /// Identifier span, if source-authored.
    pub span:             Option<SemanticSpan>,
    /// Full declaration span, if source-authored.
    pub declaration_span: Option<SemanticSpan>,
    /// Compiler-resolved type spelling.
    pub ty:               Option<String>,
    /// Owning function/structure identity.
    pub container:        Option<String>,
    /// Compiler-resolved callable signature, when this is a function.
    pub signature:        Option<SemanticSignature>,
    /// Documentation retained by the active compiler/package authority.
    pub documentation:    Option<String>,
    /// Lexical scope identity for local declarations.
    pub scope:            Option<u32>,
    /// Source range where this declaration is visible.
    pub visibility:       Option<SemanticSpan>,
    /// Function prototype/implementation role, when applicable.
    pub function_role:    Option<SemanticFunctionRole>,
    /// Exact function body range for an implementation.
    pub body_span:        Option<SemanticSpan>,
    /// Flattened top-level declaration order, when applicable.
    pub top_level_order:  Option<u32>,
}

/// Protocol-neutral function declaration role.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SemanticFunctionRole {
    /// Function prototype without a body.
    Declaration,
    /// Function implementation with a body.
    Implementation,
}

/// Compiler-owned lexical scope projected into a physical root context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticScopeFact {
    /// Stable scope identity within the immutable context.
    pub id:           u32,
    /// Physical span governed by this scope.
    pub span:         SemanticSpan,
    /// Enclosing scope identity.
    pub parent:       Option<u32>,
    /// Owning function identity, when this is a function/body scope.
    pub function:     Option<String>,
    /// Declaration identities introduced directly in this scope.
    pub declarations: Vec<String>,
}

/// Flattened top-level source item projected from the compiler index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticSourceOrderFact {
    /// Zero-based flattened item order.
    pub order: u32,
    /// Physical item span.
    pub span:  SemanticSpan,
}

/// Physical include site mapped to the first flattened declaration it
/// introduces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticIncludePointFact {
    /// Include directive span.
    pub span:         SemanticSpan,
    /// First flattened top-level order from the included source.
    pub target_order: u32,
}

/// Compiler-resolved callable parameter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticParameter {
    /// Parameter name.
    pub name:     String,
    /// Resolved parameter type spelling.
    pub ty:       String,
    /// Whether callers may omit this parameter.
    pub optional: bool,
    /// Folded default value when one is available.
    pub default:  Option<String>,
    /// Source declaration span for an authored parameter.
    pub span:     Option<SemanticSpan>,
}

/// Compiler-resolved callable signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticSignature {
    /// Parameters in declaration order.
    pub parameters:    Vec<SemanticParameter>,
    /// Return type spelling.
    pub return_type:   String,
    /// Documentation, when the authoritative source provides it.
    pub documentation: Option<String>,
}

/// Source-addressable semantic reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticReference {
    /// Resolved declaration identity.
    pub target: String,
    /// Occurrence span.
    pub span:   SemanticSpan,
    /// Compiler-resolved expression type.
    pub ty:     Option<String>,
    /// Whether the occurrence writes the target.
    pub write:  bool,
}

/// Resolved direct call edge retained from lowered HIR.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticCall {
    /// Target semantic symbol identity.
    pub target:         String,
    /// Call expression span.
    pub span:           SemanticSpan,
    /// Enclosing function identity, when source-authored.
    pub caller:         Option<String>,
    /// Number of arguments supplied at the call site.
    pub argument_count: usize,
}

/// Source index retained as a separate tracked result for IDE queries.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RootSymbolIndex {
    /// Declarations in source order.
    pub definitions: Vec<SemanticDefinition>,
    /// References in source order.
    pub references:  Vec<SemanticReference>,
    /// Resolved direct calls from lowered HIR.
    pub calls:       Vec<SemanticCall>,
}

/// Retained authored enum variant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionVariantFact {
    /// Variant name.
    pub name:       String,
    /// Authored variant span.
    pub span:       Option<SemanticSpan>,
    /// Optional source-level aliases.
    pub aliases:    Vec<String>,
    /// String form of the resolved discriminant.
    pub value:      String,
    /// Whether the discriminant was authored explicitly.
    pub explicit:   bool,
    /// Whether this is the selected default.
    pub is_default: bool,
}

/// Retained authored enum declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionEnumFact {
    /// Enum name.
    pub name:     String,
    /// Declaration span.
    pub span:     Option<SemanticSpan>,
    /// Backing type spelling.
    pub backing:  String,
    /// Variants in source order.
    pub variants: Vec<ExtensionVariantFact>,
}

/// Retained authored type alias.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionAliasFact {
    /// Alias name.
    pub name:   String,
    /// Alias declaration span.
    pub span:   Option<SemanticSpan>,
    /// Target token spelling.
    pub target: String,
}

/// Authored macro declaration retained by the extension frontend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionMacroFact {
    /// Callable macro name.
    pub name:             String,
    /// Optional `proc_macro!` namespace.
    pub namespace:        Option<String>,
    /// Exact macro name span.
    pub span:             Option<SemanticSpan>,
    /// Complete macro declaration span.
    pub declaration_span: Option<SemanticSpan>,
}

/// Compiler-owned authored extension declaration projected into physical-file
/// coordinates. The identity remains context-local and source anchored; the
/// projection never reconstructs extension semantics from source names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionSymbolFact {
    /// Stable compiler extension identity.
    pub id:               String,
    /// Authored display name.
    pub name:             String,
    /// Authority category.
    pub kind:             String,
    /// Exact identifier span.
    pub span:             Option<SemanticSpan>,
    /// Complete declaration span.
    pub declaration_span: Option<SemanticSpan>,
    /// Owning extension symbol identity.
    pub owner:            Option<String>,
    /// Target identity for aliases.
    pub target:           Option<String>,
    /// Whether lowering introduced this symbol.
    pub generated:        bool,
    /// Whether this is conservative recovery.
    pub conservative:     bool,
}

/// Compiler-owned authored extension reference projected into physical-file
/// coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionReferenceFact {
    /// Target extension declaration identity.
    pub target:       String,
    /// Exact occurrence span.
    pub span:         Option<SemanticSpan>,
    /// Authority category.
    pub kind:         String,
    /// Whether resolution came from conservative recovery.
    pub conservative: bool,
}

/// A generated/lowered symbol link with an optional authored origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionGeneratedFact {
    /// Generated symbol name.
    pub name:          String,
    /// Authored source origin retained by lowering.
    pub origin:        Option<SemanticSpan>,
    /// Stable generated identity when lowering exposed one.
    pub id:            Option<String>,
    /// Authored extension declaration that owns the generated symbol, when
    /// the lowering span falls inside a source declaration.
    pub origin_symbol: Option<String>,
}

/// Authored-language facts retained alongside strict compiler facts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExtensionFacts {
    /// Authored enums.
    pub enums:             Vec<ExtensionEnumFact>,
    /// Authored aliases.
    pub aliases:           Vec<ExtensionAliasFact>,
    /// Authored match-expression spans.
    pub matches:           Vec<SemanticSpan>,
    /// Authored static assertion spans.
    pub static_asserts:    Vec<SemanticSpan>,
    /// Names introduced by lowering/macros.
    pub generated_symbols: Vec<String>,
    /// Authored macro declarations.
    pub macros:            Vec<ExtensionMacroFact>,
    /// Compiler-owned extension declarations, including enum variants,
    /// compatibility aliases, type aliases, macros, and generated helpers.
    pub symbols:           Vec<ExtensionSymbolFact>,
    /// Compiler-owned extension references resolved to exact declarations.
    pub references:        Vec<ExtensionReferenceFact>,
    /// Generated/lowered source links.
    pub generated_links:   Vec<ExtensionGeneratedFact>,
}

/// Complete protocol-neutral semantic context for one root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootSemanticContext {
    /// Context identity.
    pub context: RootContextId,
    /// Authority used to produce facts.
    pub mode: SemanticMode,
    /// Whether strict semantic analysis completed successfully.
    pub valid: bool,
    /// Root-specific symbol index.
    pub index: RootSymbolIndex,
    /// Root-specific diagnostics.
    pub diagnostics: Vec<SemanticDiagnostic>,
    /// Authored extension facts.
    pub extensions: ExtensionFacts,
    /// Compiler-owned lexical scopes.
    pub scopes: Vec<SemanticScopeFact>,
    /// Flattened source item order used for cross-file visibility.
    pub source_order: Vec<SemanticSourceOrderFact>,
    /// Include insertion points used by the compiler visibility authority.
    pub include_points: Vec<SemanticIncludePointFact>,
    /// Compiler authority retained for visibility queries. This is not a
    /// second semantic model: the public DTOs above are a projection, while
    /// name visibility delegates back to this immutable compiler index.
    pub(crate) compiler_index: Option<Arc<CompilerSemanticIndex>>,
    /// Physical VFS file to compiler source identity mapping.
    pub(crate) compiler_source_ids: BTreeMap<u32, SourceId>,
    /// Lossless compiler source bundle retained for editor-only recovery.
    ///
    /// This is the same immutable bundle used to build the strict context;
    /// retaining it does not create a second language implementation. It is
    /// only consulted when the strict parser cannot produce a context (for
    /// example while a user is typing an incomplete declaration).
    pub(crate) recovery_bundle: Option<Arc<SourceBundle>>,
    /// Raw language-spec bytes used by compiler-owned recovering visibility.
    /// Parsed language specs are not stored here because their public type
    /// is only `PartialEq` while this context remains `Eq`.
    pub(crate) recovery_langspec: Option<Arc<[u8]>>,
    /// Reverse physical-file mapping needed to project recovered compiler
    /// spans back into the VFS identity space.
    pub(crate) recovery_source_ids: BTreeMap<u32, u32>,
}

impl RootSemanticContext {
    /// Returns source declarations visible at a physical byte position.
    ///
    /// This preserves the compiler's source-order and lexical-scope rules for
    /// completion consumers while keeping LSP types out of the analysis API.
    #[must_use]
    pub fn visible_definitions_at(&self, file_id: u32, offset: usize) -> Vec<&SemanticDefinition> {
        let Some(source_id) = self.compiler_source_ids.get(&file_id).copied() else {
            // Partial contexts have no strict compiler index. Their callers
            // must use the conservative facts collected by recovery rather
            // than pretending strict lexical visibility is available.
            return self
                .index
                .definitions
                .iter()
                .filter(|definition| {
                    definition.span.is_some_and(|span| {
                        span.file_id == Some(file_id) && offset >= span.start && offset <= span.end
                    })
                })
                .collect();
        };
        let Some(compiler_index) = self.compiler_index.as_ref() else {
            return self
                .index
                .definitions
                .iter()
                .filter(|definition| {
                    definition.span.is_some_and(|span| {
                        span.file_id == Some(file_id) && offset >= span.start && offset <= span.end
                    })
                })
                .collect();
        };
        compiler_index
            .visible_definition_indices_at(source_id, offset)
            .into_iter()
            .filter_map(|index| self.index.definitions.get(index))
            .collect()
    }

    /// Returns owned declarations visible at a completion cursor.
    ///
    /// Complete roots delegate to the strict compiler index. Partial roots use
    /// the compiler's cursor-local recovery projection, which preserves
    /// lexical scope and declaration-order semantics without making the IDE
    /// layer parse or match source names itself.
    pub fn completion_definitions_at_with_cancellation(
        &self,
        file_id: u32,
        offset: usize,
        cancellation: &nwscript::CancellationToken,
    ) -> Result<Vec<SemanticDefinition>, nwscript::Cancelled> {
        cancellation.check()?;
        if self.compiler_index.is_some() {
            return Ok(self
                .visible_definitions_at(file_id, offset)
                .into_iter()
                .cloned()
                .collect());
        }

        let Some(bundle) = self.recovery_bundle.as_deref() else {
            return Ok(self
                .visible_definitions_at(file_id, offset)
                .into_iter()
                .cloned()
                .collect());
        };
        let Some(source_id) =
            self.recovery_source_ids
                .iter()
                .find_map(|(source_id, physical_id)| {
                    (*physical_id == file_id).then_some(SourceId::new(*source_id))
                })
        else {
            return Ok(self
                .visible_definitions_at(file_id, offset)
                .into_iter()
                .cloned()
                .collect());
        };
        let langspec = self
            .recovery_langspec
            .as_deref()
            .and_then(|bytes| parse_langspec_bytes("nwscript", bytes).ok());
        let recovered = recover_visible_definitions_with_cancellation(
            bundle,
            source_id,
            offset,
            langspec.as_ref(),
            cancellation,
        )?;
        cancellation.check()?;
        Ok(recovered
            .definitions
            .iter()
            .map(|definition| recovered_definition(definition, &self.recovery_source_ids))
            .collect())
    }
}

/// Query execution counters for root semantic queries.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SemanticQueryStats {
    /// Complete semantic-context query bodies.
    pub contexts:    u64,
    /// Symbol-index query bodies.
    pub indexes:     u64,
    /// Diagnostic query bodies.
    pub diagnostics: u64,
}

/// Builds a root context from the exact physical records in a Salsa input.
#[salsa::tracked(returns(clone))]
pub(crate) fn root_semantic_context(
    db: &dyn salsa::Database,
    input: RootInput,
) -> RootSemanticContext {
    super::record_semantic_context_query();
    compute_root_context(db, input)
}

/// Runs a synchronous Salsa query with the request's canonical compiler token
/// visible to the query body. The token is not part of a Salsa key: installing
/// a different request token must not invalidate a memoized semantic result.
pub(crate) fn with_root_query_cancellation<R>(
    cancellation: &CancellationToken,
    operation: impl FnOnce() -> R,
) -> R {
    let previous = ROOT_QUERY_CANCELLATION.with(|slot| slot.replace(Some(cancellation.clone())));
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(operation));
    ROOT_QUERY_CANCELLATION.with(|slot| {
        slot.replace(previous);
    });
    match result {
        Ok(result) => result,
        Err(payload) => std::panic::resume_unwind(payload),
    }
}

fn current_root_query_cancellation() -> CancellationToken {
    ROOT_QUERY_CANCELLATION
        .with(|slot| slot.borrow().clone().unwrap_or_else(CancellationToken::new))
}

/// Returns the root-specific symbol index through a separately tracked query.
#[salsa::tracked(returns(clone))]
pub(crate) fn root_symbol_index(db: &dyn salsa::Database, input: RootInput) -> RootSymbolIndex {
    super::record_semantic_index_query();
    root_semantic_context(db, input).index.clone()
}

pub(crate) fn root_symbol_index_with_cancellation(
    db: &dyn salsa::Database,
    input: RootInput,
    cancellation: &CancellationToken,
) -> Result<RootSymbolIndex, nwscript::Cancelled> {
    cancellation.check()?;
    let result = salsa::Cancelled::catch(std::panic::AssertUnwindSafe(|| {
        with_root_query_cancellation(cancellation, || root_symbol_index(db, input))
    }));
    match result {
        Ok(index) => {
            cancellation.check()?;
            Ok(index)
        }
        Err(_error) => Err(nwscript::Cancelled),
    }
}

/// Returns root diagnostics through a separately tracked query.
#[salsa::tracked(returns(clone))]
pub(crate) fn root_diagnostics(
    db: &dyn salsa::Database,
    input: RootInput,
) -> Vec<SemanticDiagnostic> {
    super::record_semantic_diagnostics_query();
    root_semantic_context(db, input).diagnostics
}

pub(crate) fn root_diagnostics_with_cancellation(
    db: &dyn salsa::Database,
    input: RootInput,
    cancellation: &CancellationToken,
) -> Result<Vec<SemanticDiagnostic>, nwscript::Cancelled> {
    cancellation.check()?;
    let result = salsa::Cancelled::catch(std::panic::AssertUnwindSafe(|| {
        with_root_query_cancellation(cancellation, || root_diagnostics(db, input))
    }));
    match result {
        Ok(diagnostics) => {
            cancellation.check()?;
            Ok(diagnostics)
        }
        Err(_error) => Err(nwscript::Cancelled),
    }
}

fn compute_root_context(db: &dyn salsa::Database, input: RootInput) -> RootSemanticContext {
    // The tracked query retains the ordinary Salsa memoization path while a
    // request-scoped token, when installed, still reaches each compiler phase.
    let cancellation = current_root_query_cancellation();
    compute_root_context_with_cancellation(db, input, &cancellation).unwrap_or_else(|_| {
        // Cancellation must never be memoized as a semantic result. Bridge
        // the canonical compiler token to Salsa's synchronous query
        // cancellation so the query unwinds and its provisional memo is
        // discarded.
        db.cancellation_token().cancel();
        db.unwind_if_revision_cancelled();
        unreachable!("Salsa cancellation should unwind the root query")
    })
}

/// Computes one root context while observing the canonical compiler
/// cancellation token through every expensive compiler-owned phase.
pub(crate) fn root_semantic_context_with_cancellation(
    db: &dyn salsa::Database,
    input: RootInput,
    cancellation: &CancellationToken,
) -> Result<RootSemanticContext, nwscript::Cancelled> {
    cancellation.check()?;
    let result = salsa::Cancelled::catch(std::panic::AssertUnwindSafe(|| {
        with_root_query_cancellation(cancellation, || root_semantic_context(db, input))
    }));
    match result {
        Ok(context) => {
            cancellation.check()?;
            Ok(context)
        }
        Err(_error) => Err(nwscript::Cancelled),
    }
}

fn compute_root_context_with_cancellation(
    db: &dyn salsa::Database,
    input: RootInput,
    cancellation: &CancellationToken,
) -> Result<RootSemanticContext, nwscript::Cancelled> {
    cancellation.check()?;
    let context = RootContextId::new(
        ProjectId::from_raw(input.project_id(db)),
        input.compilation_root_id(db),
    );
    // These identity inputs are intentionally read even when the current
    // source bytes are unchanged. Package/dependency selection and compiler
    // macro configuration are authority inputs, so Salsa must invalidate this
    // root when either changes.
    let _project_fingerprint = input.project_fingerprint(db);
    let _macro_identity = input.macro_identity(db);
    let records = input.source_records(db);
    let mut partial = partial_context_with_cancellation(context, records, cancellation)?;
    partial
        .diagnostics
        .extend(unresolved_include_diagnostics(input, db, records));
    cancellation.check()?;
    if records.is_empty() {
        partial.diagnostics.push(SemanticDiagnostic {
            code:    "compiler.source".to_string(),
            message: "compilation root has no physical source records".to_string(),
            span:    None,
        });
        return Ok(finish_partial_context(partial));
    }
    if records.iter().any(|record| !record.encoding_valid) {
        partial.diagnostics.push(SemanticDiagnostic {
            code:    "encoding.unrepresentable-character".to_string(),
            message: "strict compiler analysis is unavailable until source text is representable \
                      as Windows-1252"
                .to_string(),
            span:    None,
        });
        return Ok(finish_partial_context(partial));
    }

    let resolver = RootResolver::new(records);
    let (bundle, source_ids, _root_source_id) = match make_bundle(db, input, records, cancellation)
    {
        Ok(bundle) => bundle,
        Err(error) => {
            cancellation.check()?;
            partial.diagnostics.push(SemanticDiagnostic {
                code:    "compiler.source".to_string(),
                message: error,
                span:    None,
            });
            return Ok(finish_partial_context(partial));
        }
    };
    partial.recovery_bundle = Some(Arc::new(bundle.clone()));
    partial.recovery_source_ids = source_ids
        .iter()
        .map(|(file_id, source_id)| (source_id.get(), *file_id))
        .collect();
    let (langspec_bytes, langspec) = match resolver.resolve_script_bytes_with_cancellation(
        "nwscript",
        NW_SCRIPT_SOURCE_RES_TYPE,
        usize::MAX,
        cancellation,
    ) {
        Ok(Some(bytes)) => {
            let raw = Some(Arc::<[u8]>::from(bytes.as_slice()));
            let parsed =
                match parse_langspec_bytes_with_cancellation("nwscript", &bytes, cancellation) {
                    Ok(langspec) => Some(langspec),
                    Err(error) => {
                        cancellation.check()?;
                        partial.diagnostics.push(langspec_diagnostic(
                            &error,
                            input.root_file(db),
                            records,
                        ));
                        None
                    }
                };
            (raw, parsed)
        }
        Ok(None) => {
            cancellation.check()?;
            partial.diagnostics.push(SemanticDiagnostic {
                code:    "environment.game-builtins-unavailable".to_string(),
                message: "nwscript.nss is unavailable; builtin declarations are not in scope"
                    .to_string(),
                span:    Some(root_span(input.root_file(db), records)),
            });
            (None, None)
        }
        Err(error) => {
            cancellation.check()?;
            partial
                .diagnostics
                .push(source_diagnostic(&error, input.root_file(db), records));
            (None, None)
        }
    };
    partial.recovery_langspec = langspec_bytes;

    let mut extensions = ExtensionFacts::default();
    let included = match include_source_bundle_with_cancellation(&bundle, cancellation) {
        Ok(included) => included,
        Err(error) => {
            cancellation.check()?;
            partial
                .diagnostics
                .push(include_diagnostic(&error, records, &source_ids));
            return Ok(finish_partial_context(partial));
        }
    };
    let authored_frontend =
        match analyze_extensions_with_cancellation(&included.tokens, cancellation) {
            Ok(frontend) => {
                extensions =
                    extension_facts_with_cancellation(&frontend, &source_ids, cancellation)?;
                Some(frontend)
            }
            Err(error) => {
                cancellation.check()?;
                partial.diagnostics.push(SemanticDiagnostic {
                    code:    format!("extension.{}", error.code.code()),
                    message: error.message,
                    span:    span_for_source(error.span, records, &source_ids),
                });
                None
            }
        };

    let mut registry = match dependency_macro_registry(
        &input.macro_snapshot(db),
        input.macro_error(db),
        cancellation,
    ) {
        Ok(registry) => registry,
        Err(error) => {
            cancellation.check()?;
            partial.diagnostics.push(SemanticDiagnostic {
                code:    "extension.macro-registry".to_string(),
                message: error,
                span:    Some(root_span(input.root_file(db), records)),
            });
            cancellation.check()?;
            match default_macro_registry() {
                Ok(registry) => registry,
                Err(error) => {
                    cancellation.check()?;
                    partial.diagnostics.push(SemanticDiagnostic {
                        code:    "extension.macro-registry".to_string(),
                        message: error.to_string(),
                        span:    Some(root_span(input.root_file(db), records)),
                    });
                    return Ok(finish_partial_context(partial));
                }
            }
        }
    };
    let lowered = match expand_source_bundle_with_cancellation(
        &bundle,
        &mut registry,
        MacroExpansionOptions::default(),
        cancellation,
    ) {
        Ok(lowered) => lowered,
        Err(error) => {
            cancellation.check()?;
            partial
                .diagnostics
                .push(expansion_diagnostic(&error, records, &source_ids));
            return Ok(finish_partial_context(partial));
        }
    };
    cancellation.check()?;
    extensions.generated_symbols = lowered.generated_symbols().iter().cloned().collect();
    extensions.generated_links = lowered
        .generated_symbol_origins()
        .iter()
        .map(|(name, origin)| {
            let origin_symbol = authored_frontend.as_ref().and_then(|frontend| {
                frontend
                    .semantic_index
                    .definitions
                    .iter()
                    .find(|definition| {
                        definition.span.source_id == origin.source_id
                            && origin.start >= definition.declaration_span.start
                            && origin.start < definition.declaration_span.end
                    })
                    .map(|definition| extension_symbol_id(&definition.id, &source_ids))
            });
            ExtensionGeneratedFact {
                name: name.clone(),
                origin: span_for_source_with_ids(*origin, &source_ids),
                id: Some(extension_symbol_id(
                    &nwscript::extension::ExtendedSymbolId {
                        kind: CompilerExtensionSymbolKind::Generated,
                        span: *origin,
                    },
                    &source_ids,
                )),
                origin_symbol,
            }
        })
        .collect();
    cancellation.check()?;
    extensions
        .symbols
        .extend(extensions.generated_links.iter().map(|generated| {
            ExtensionSymbolFact {
                id:               generated
                    .id
                    .clone()
                    .unwrap_or_else(|| format!("extension:generated:{}", generated.name)),
                name:             generated.name.clone(),
                kind:             "generated".to_string(),
                span:             generated.origin,
                declaration_span: generated.origin,
                owner:            generated.origin_symbol.clone(),
                target:           None,
                generated:        true,
                conservative:     false,
            }
        }));
    cancellation.check()?;
    let script = match parse_tokens_with_cancellation(
        lowered.vanilla_tokens().to_vec(),
        langspec.as_ref(),
        cancellation,
    ) {
        Ok(script) => script,
        Err(error) => {
            cancellation.check()?;
            partial
                .diagnostics
                .push(parser_diagnostic(&error, records, &source_ids));
            return Ok(finish_partial_context(partial));
        }
    };
    let semantic = match analyze_script_with_cancellation(
        &script,
        langspec.as_ref(),
        nwscript::compiler::SemanticOptions::default(),
        cancellation,
    ) {
        Ok(semantic) => semantic,
        Err(error) => {
            cancellation.check()?;
            partial.diagnostics.push(SemanticDiagnostic {
                code:    format!("compiler.{}", error.code.code()),
                message: error.message,
                span:    span_for_source(error.span, records, &source_ids),
            });
            return Ok(finish_partial_context(partial));
        }
    };
    let hir =
        match lower_to_hir_with_cancellation(&script, &semantic, langspec.as_ref(), cancellation) {
            Ok(hir) => hir,
            Err(error) => {
                cancellation.check()?;
                partial.diagnostics.push(SemanticDiagnostic {
                    code:    "compiler.hir".to_string(),
                    message: error.message,
                    span:    span_for_source(error.span, records, &source_ids),
                });
                return Ok(finish_partial_context(partial));
            }
        };
    let index = build_semantic_index_with_cancellation(
        &script,
        &semantic,
        &hir,
        langspec.as_ref(),
        &bundle.source_map,
        cancellation,
    )?;
    cancellation.check()?;
    let definitions = index
        .definitions
        .iter()
        .map(|definition| SemanticDefinition {
            id:               symbol_id(&definition.id),
            name:             definition.name.clone(),
            kind:             symbol_kind(definition.kind),
            span:             span_for_source(definition.span, records, &source_ids),
            declaration_span: span_for_source(definition.declaration_span, records, &source_ids),
            ty:               definition.ty.as_ref().map(semantic_type),
            container:        definition.container.as_ref().map(symbol_id),
            signature:        matches!(
                definition.kind,
                SemanticSymbolKind::Function | SemanticSymbolKind::BuiltinFunction
            )
            .then(|| semantic_signature(&definition.name, &semantic, &script, records, &source_ids))
            .flatten(),
            documentation:    None,
            scope:            definition.scope.map(|scope| scope.0),
            visibility:       definition
                .visibility
                .and_then(|span| span_for_source(span, records, &source_ids)),
            function_role:    definition.function_role.map(|role| match role {
                CompilerFunctionRole::Declaration => SemanticFunctionRole::Declaration,
                CompilerFunctionRole::Implementation => SemanticFunctionRole::Implementation,
            }),
            body_span:        definition
                .body_span
                .and_then(|span| span_for_source(span, records, &source_ids)),
            top_level_order:  definition.top_level_order,
        })
        .collect();
    cancellation.check()?;
    let references = index
        .references
        .iter()
        .filter_map(|reference| {
            Some(SemanticReference {
                target: symbol_id(&reference.target),
                span:   span_for_source(reference.span, records, &source_ids)?,
                ty:     reference.ty.as_ref().map(semantic_type),
                write:  reference.write,
            })
        })
        .collect();
    cancellation.check()?;
    let calls = semantic_calls_with_cancellation(&hir, records, &source_ids, cancellation)?;
    cancellation.check()?;
    let diagnostics = finish_diagnostics(partial.diagnostics);
    Ok(RootSemanticContext {
        context,
        mode: if authored_frontend.is_some()
            && (!extensions.enums.is_empty()
                || !extensions.aliases.is_empty()
                || !extensions.matches.is_empty()
                || !extensions.static_asserts.is_empty()
                || !extensions.generated_symbols.is_empty()
                || !extensions.symbols.is_empty())
        {
            SemanticMode::Extended
        } else {
            SemanticMode::Strict
        },
        valid: true,
        index: RootSymbolIndex {
            definitions,
            references,
            calls,
        },
        diagnostics,
        extensions,
        scopes: index
            .scopes
            .iter()
            .filter_map(|scope| {
                Some(SemanticScopeFact {
                    id:           scope.id.0,
                    span:         span_for_source(scope.span, records, &source_ids)?,
                    parent:       scope.parent.map(|parent| parent.0),
                    function:     scope.function.as_ref().map(symbol_id),
                    declarations: scope.declarations.iter().map(symbol_id).collect(),
                })
            })
            .collect(),
        source_order: index
            .source_order
            .iter()
            .filter_map(|item| {
                Some(SemanticSourceOrderFact {
                    order: item.order,
                    span:  span_for_source(item.span, records, &source_ids)?,
                })
            })
            .collect(),
        include_points: index
            .include_points
            .iter()
            .filter_map(|point| {
                Some(SemanticIncludePointFact {
                    span:         span_for_source(point.span, records, &source_ids)?,
                    target_order: point.target_order,
                })
            })
            .collect(),
        compiler_index: Some(Arc::new(index)),
        compiler_source_ids: source_ids
            .iter()
            .map(|(file_id, source_id)| (*file_id, *source_id))
            .collect(),
        recovery_bundle: Some(Arc::new(bundle)),
        recovery_langspec: partial.recovery_langspec,
        recovery_source_ids: source_ids
            .iter()
            .map(|(file_id, source_id)| (source_id.get(), *file_id))
            .collect(),
    })
}

fn unresolved_include_diagnostics(
    input: RootInput,
    db: &dyn salsa::Database,
    records: &[RootSourceRecord],
) -> Vec<SemanticDiagnostic> {
    input
        .unresolved_includes(db)
        .iter()
        .map(|include| SemanticDiagnostic {
            code:    "include.not-found".to_string(),
            message: format!("included source '{}' was not found", include.include_name),
            span:    Some(SemanticSpan {
                file_id: Some(include.from),
                start:   include.start,
                end:     include.end,
            }),
        })
        .filter(|diagnostic| {
            diagnostic.span.is_some_and(|span| {
                records
                    .iter()
                    .find(|record| Some(record.file_id) == span.file_id)
                    .is_some_and(|record| span.start <= span.end && span.end <= record.bytes.len())
            })
        })
        .collect()
}

fn finish_partial_context(mut context: RootSemanticContext) -> RootSemanticContext {
    context.diagnostics = finish_diagnostics(context.diagnostics);
    context
}

/// Stable diagnostic de-duplication shared by partial and successful root
/// contexts. Authorities can report the same include or macro failure while
/// traversing both the authored and lowered views; retaining one fact avoids
/// duplicate editor diagnostics without dropping distinct spans/messages.
fn finish_diagnostics(diagnostics: Vec<SemanticDiagnostic>) -> Vec<SemanticDiagnostic> {
    let mut seen = BTreeSet::new();
    diagnostics
        .into_iter()
        .filter(|diagnostic| {
            let span = diagnostic
                .span
                .map(|span| (span.file_id, span.start, span.end));
            seen.insert((diagnostic.code.clone(), diagnostic.message.clone(), span))
        })
        .collect()
}

fn make_bundle(
    db: &dyn salsa::Database,
    input: RootInput,
    records: &[RootSourceRecord],
    cancellation: &CancellationToken,
) -> Result<(SourceBundle, HashMap<u32, SourceId>, SourceId), String> {
    let mut source_map = SourceMap::new();
    let mut source_ids = HashMap::new();
    for record in records {
        if cancellation.is_cancelled() {
            return Err("operation cancelled".to_string());
        }
        let source_id = source_map.add_file(record.logical_name.clone(), record.bytes.clone());
        source_ids.insert(record.file_id, source_id);
    }
    let root_id = source_ids
        .get(&input.root_file(db))
        .copied()
        .ok_or_else(|| "compilation root source record is missing".to_string())?;
    let include_edges = input
        .include_edges(db)
        .iter()
        .filter_map(|edge| {
            if cancellation.is_cancelled() {
                return None;
            }
            Some(CompilerIncludeEdge {
                from:         *source_ids.get(&edge.from)?,
                to:           *source_ids.get(&edge.to)?,
                include_name: edge.include_name.clone(),
            })
        })
        .collect::<Vec<_>>();
    if cancellation.is_cancelled() {
        return Err("operation cancelled".to_string());
    }
    Ok((
        SourceBundle {
            source_map,
            root_id,
            source_order: records
                .iter()
                .filter_map(|record| source_ids.get(&record.file_id).copied())
                .collect(),
            include_edges,
            resource_limits: nwscript::compiler::CompilerResourceLimits::default(),
        },
        source_ids,
        root_id,
    ))
}

fn partial_context_with_cancellation(
    context: RootContextId,
    records: &[RootSourceRecord],
    cancellation: &CancellationToken,
) -> Result<RootSemanticContext, nwscript::Cancelled> {
    let mut index = RootSymbolIndex::default();
    let mut diagnostics = Vec::new();
    for (ordinal, record) in records.iter().enumerate() {
        cancellation.check()?;
        let source_id = SourceId::new(u32::try_from(ordinal).unwrap_or(u32::MAX));
        let lossless =
            match lex_bytes_lossless_with_cancellation(source_id, &record.bytes, cancellation) {
                Ok(lossless) => lossless,
                Err(error) => {
                    cancellation.check()?;
                    diagnostics.push(lexer_diagnostic(&error, record.file_id));
                    continue;
                }
            };
        diagnostics.extend(
            lossless
                .diagnostics
                .iter()
                .map(|error| lexer_diagnostic(error, record.file_id)),
        );
        let tokens = lossless.tokens;
        let mut cursor = 0;
        while cursor + 1 < tokens.len() {
            if cursor & 0x3ff == 0 {
                cancellation.check()?;
            }
            if tokens.get(cursor).is_some_and(|token| {
                token.kind == TokenKind::Keyword(nwscript::compiler::Keyword::Const)
            }) {
                cursor += 1;
            }
            if !is_partial_type(tokens.get(cursor)) {
                cursor += 1;
                continue;
            }
            let Some(name) = tokens.get(cursor + 1) else {
                break;
            };
            if name.kind != TokenKind::Identifier {
                cursor += 1;
                continue;
            }
            let kind = if tokens
                .get(cursor + 2)
                .is_some_and(|token| token.kind == TokenKind::LeftParen)
            {
                "function"
            } else {
                "global"
            };
            let Some(type_token) = tokens.get(cursor) else {
                break;
            };
            index.definitions.push(SemanticDefinition {
                id:               format!("partial:{kind}:{}", name.text),
                name:             name.text.clone(),
                kind:             kind.to_string(),
                span:             Some(SemanticSpan {
                    file_id: Some(record.file_id),
                    start:   name.span.start,
                    end:     name.span.end,
                }),
                declaration_span: Some(SemanticSpan {
                    file_id: Some(record.file_id),
                    start:   type_token.span.start,
                    end:     name.span.end,
                }),
                ty:               Some(type_token.text.clone()),
                container:        None,
                signature:        None,
                documentation:    None,
                scope:            None,
                visibility:       None,
                function_role:    None,
                body_span:        None,
                top_level_order:  None,
            });
            cursor += 2;
        }
    }
    Ok(RootSemanticContext {
        context,
        mode: SemanticMode::Partial,
        valid: false,
        index,
        diagnostics,
        extensions: ExtensionFacts::default(),
        scopes: Vec::new(),
        source_order: Vec::new(),
        include_points: Vec::new(),
        compiler_index: None,
        compiler_source_ids: BTreeMap::new(),
        recovery_bundle: None,
        recovery_langspec: None,
        recovery_source_ids: BTreeMap::new(),
    })
}

fn is_partial_type(token: Option<&Token>) -> bool {
    matches!(
        token.map(|token| &token.kind),
        Some(TokenKind::Keyword(
            nwscript::compiler::Keyword::Void
                | nwscript::compiler::Keyword::Int
                | nwscript::compiler::Keyword::Float
                | nwscript::compiler::Keyword::String
                | nwscript::compiler::Keyword::Object
                | nwscript::compiler::Keyword::Vector
                | nwscript::compiler::Keyword::Action
                | nwscript::compiler::Keyword::Struct
        )) | Some(TokenKind::Identifier)
    )
}

#[cfg(test)]
fn extension_facts(
    frontend: &ExtendedFrontend,
    source_ids: &HashMap<u32, SourceId>,
) -> ExtensionFacts {
    let cancellation = CancellationToken::new();
    extension_facts_with_cancellation(frontend, source_ids, &cancellation).unwrap_or_default()
}

fn extension_facts_with_cancellation(
    frontend: &ExtendedFrontend,
    source_ids: &HashMap<u32, SourceId>,
    cancellation: &CancellationToken,
) -> Result<ExtensionFacts, nwscript::Cancelled> {
    cancellation.check()?;
    let to_span = |span: Span| span_for_source_with_ids(span, source_ids);
    let symbol_id =
        |id: &nwscript::extension::ExtendedSymbolId| extension_symbol_id(id, source_ids);
    let symbols = frontend
        .semantic_index
        .definitions
        .iter()
        .map(|definition| ExtensionSymbolFact {
            id:               symbol_id(&definition.id),
            name:             definition.name.clone(),
            kind:             format!("{:?}", definition.id.kind).to_ascii_lowercase(),
            span:             to_span(definition.span),
            declaration_span: to_span(definition.declaration_span),
            owner:            definition.owner.as_ref().map(&symbol_id),
            target:           definition.target.as_ref().map(&symbol_id),
            generated:        definition.generated,
            conservative:     definition.conservative,
        })
        .collect::<Vec<_>>();
    let references = frontend
        .semantic_index
        .references
        .iter()
        .map(|reference| ExtensionReferenceFact {
            target:       symbol_id(&reference.target),
            span:         to_span(reference.span),
            kind:         format!("{:?}", reference.kind).to_ascii_lowercase(),
            conservative: reference.conservative,
        })
        .collect::<Vec<_>>();
    let macros = frontend
        .semantic_index
        .definitions
        .iter()
        .filter(|definition| definition.id.kind == CompilerExtensionSymbolKind::Macro)
        .map(|definition| {
            let namespace = definition.path.as_deref().and_then(|path| {
                path.rsplit_once("::")
                    .map(|(namespace, _)| namespace.to_string())
            });
            ExtensionMacroFact {
                name: definition.name.clone(),
                namespace,
                span: to_span(definition.span),
                declaration_span: to_span(definition.declaration_span),
            }
        })
        .collect();
    let facts = ExtensionFacts {
        enums: frontend
            .index
            .enums
            .values()
            .map(|enumeration| ExtensionEnumFact {
                name:     enumeration.name.clone(),
                span:     to_span(enumeration.span),
                backing:  format!("{:?}", enumeration.backing),
                variants: enumeration
                    .variants
                    .iter()
                    .map(|variant| ExtensionVariantFact {
                        name:       variant.name.clone(),
                        span:       to_span(variant.span),
                        aliases:    variant
                            .aliases
                            .iter()
                            .map(|(name, _)| name.clone())
                            .collect(),
                        value:      discriminant_text(&variant.discriminant),
                        explicit:   variant.explicit_value,
                        is_default: variant.is_default,
                    })
                    .collect(),
            })
            .collect(),
        aliases: frontend
            .index
            .aliases
            .values()
            .map(|alias| ExtensionAliasFact {
                name:   alias.name.clone(),
                span:   to_span(alias.span),
                target: alias
                    .target
                    .iter()
                    .map(|token| token.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" "),
            })
            .collect(),
        matches: frontend
            .index
            .matches
            .iter()
            .filter_map(|matched| to_span(matched.span))
            .collect(),
        static_asserts: frontend
            .index
            .static_asserts
            .iter()
            .filter_map(|span| to_span(*span))
            .collect(),
        generated_symbols: Vec::new(),
        macros,
        symbols,
        references,
        generated_links: Vec::new(),
    };
    cancellation.check()?;
    Ok(facts)
}

fn extension_symbol_id(
    id: &nwscript::extension::ExtendedSymbolId,
    source_ids: &HashMap<u32, SourceId>,
) -> String {
    let file_id = source_ids
        .iter()
        .find_map(|(file_id, source_id)| (*source_id == id.span.source_id).then_some(*file_id))
        .map_or_else(
            || format!("source:{}", id.span.source_id.get()),
            |file| file.to_string(),
        );
    format!(
        "extension:{}:{}:{}:{}:{}",
        format!("{:?}", id.kind).to_ascii_lowercase(),
        file_id,
        id.span.start,
        id.span.end,
        id.span.source_id.get()
    )
}

fn semantic_signature(
    name: &str,
    semantic: &SemanticModel,
    script: &Script,
    records: &[RootSourceRecord],
    source_ids: &HashMap<u32, SourceId>,
) -> Option<SemanticSignature> {
    let function = semantic.functions.get(name)?;
    let authored_parameters = script.items.iter().find_map(|item| {
        let nwscript::compiler::TopLevelItem::Function(function_decl) = item else {
            return None;
        };
        (function_decl.name == name).then_some(&function_decl.parameters)
    });
    let parameters = function
        .parameters
        .iter()
        .enumerate()
        .map(|(index, parameter)| SemanticParameter {
            name:     parameter.name.clone(),
            ty:       semantic_type(&parameter.ty),
            optional: parameter.is_optional,
            default:  parameter.default.as_ref().map(|value| format!("{value:?}")),
            span:     authored_parameters
                .and_then(|parameters| parameters.get(index))
                .and_then(|parameter| span_for_source(parameter.span, records, source_ids)),
        })
        .collect();
    Some(SemanticSignature {
        parameters,
        return_type: semantic_type(&function.return_type),
        documentation: None,
    })
}

fn semantic_calls_with_cancellation(
    hir: &nwscript::compiler::HirModule,
    records: &[RootSourceRecord],
    source_ids: &HashMap<u32, SourceId>,
    cancellation: &CancellationToken,
) -> Result<Vec<SemanticCall>, nwscript::Cancelled> {
    semantic_calls_with_token(hir, records, source_ids, cancellation)
}

fn semantic_calls_with_token(
    hir: &nwscript::compiler::HirModule,
    records: &[RootSourceRecord],
    source_ids: &HashMap<u32, SourceId>,
    cancellation: &CancellationToken,
) -> Result<Vec<SemanticCall>, nwscript::Cancelled> {
    let mut calls = Vec::new();
    for function in &hir.functions {
        cancellation.check()?;
        let caller = (!function.is_builtin).then(|| format!("function:{}", function.name));
        if let Some(body) = &function.body {
            collect_hir_block_with_token(
                body,
                caller.as_deref(),
                records,
                source_ids,
                &mut calls,
                cancellation,
            )?;
        }
    }
    calls.sort_by_key(|call| {
        (
            call.span.file_id,
            call.span.start,
            call.span.end,
            call.target.clone(),
        )
    });
    cancellation.check()?;
    Ok(calls)
}

fn collect_hir_block_with_token(
    block: &HirBlock,
    caller: Option<&str>,
    records: &[RootSourceRecord],
    source_ids: &HashMap<u32, SourceId>,
    calls: &mut Vec<SemanticCall>,
    cancellation: &CancellationToken,
) -> Result<(), nwscript::Cancelled> {
    for statement in &block.statements {
        cancellation.check()?;
        collect_hir_stmt_with_token(statement, caller, records, source_ids, calls, cancellation)?;
    }
    Ok(())
}

fn collect_hir_stmt_with_token(
    statement: &HirStmt,
    caller: Option<&str>,
    records: &[RootSourceRecord],
    source_ids: &HashMap<u32, SourceId>,
    calls: &mut Vec<SemanticCall>,
    cancellation: &CancellationToken,
) -> Result<(), nwscript::Cancelled> {
    match statement {
        HirStmt::Block(block) => {
            collect_hir_block_with_token(block, caller, records, source_ids, calls, cancellation)?;
        }
        HirStmt::Declare(declaration) => {
            for declarator in &declaration.declarators {
                if let Some(initializer) = &declarator.initializer {
                    collect_hir_expr_with_token(
                        initializer,
                        caller,
                        records,
                        source_ids,
                        calls,
                        cancellation,
                    )?;
                }
            }
        }
        HirStmt::Expr(expression) | HirStmt::Case(expression) => {
            collect_hir_expr_with_token(
                expression,
                caller,
                records,
                source_ids,
                calls,
                cancellation,
            )?;
        }
        HirStmt::If(statement) => {
            collect_hir_expr_with_token(
                &statement.condition,
                caller,
                records,
                source_ids,
                calls,
                cancellation,
            )?;
            collect_hir_stmt_with_token(
                &statement.then_branch,
                caller,
                records,
                source_ids,
                calls,
                cancellation,
            )?;
            if let Some(branch) = &statement.else_branch {
                collect_hir_stmt_with_token(
                    branch,
                    caller,
                    records,
                    source_ids,
                    calls,
                    cancellation,
                )?;
            }
        }
        HirStmt::Switch(statement) => {
            collect_hir_expr_with_token(
                &statement.condition,
                caller,
                records,
                source_ids,
                calls,
                cancellation,
            )?;
            collect_hir_stmt_with_token(
                &statement.body,
                caller,
                records,
                source_ids,
                calls,
                cancellation,
            )?;
        }
        HirStmt::Return(statement) => {
            if let Some(value) = &statement.value {
                collect_hir_expr_with_token(
                    value,
                    caller,
                    records,
                    source_ids,
                    calls,
                    cancellation,
                )?;
            }
        }
        HirStmt::While(statement) => {
            collect_hir_expr_with_token(
                &statement.condition,
                caller,
                records,
                source_ids,
                calls,
                cancellation,
            )?;
            collect_hir_stmt_with_token(
                &statement.body,
                caller,
                records,
                source_ids,
                calls,
                cancellation,
            )?;
        }
        HirStmt::DoWhile(statement) => {
            collect_hir_stmt_with_token(
                &statement.body,
                caller,
                records,
                source_ids,
                calls,
                cancellation,
            )?;
            collect_hir_expr_with_token(
                &statement.condition,
                caller,
                records,
                source_ids,
                calls,
                cancellation,
            )?;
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
                collect_hir_expr_with_token(
                    expression,
                    caller,
                    records,
                    source_ids,
                    calls,
                    cancellation,
                )?;
            }
            collect_hir_stmt_with_token(
                &statement.body,
                caller,
                records,
                source_ids,
                calls,
                cancellation,
            )?;
        }
        HirStmt::Default(_) | HirStmt::Break(_) | HirStmt::Continue(_) | HirStmt::Empty(_) => {}
    }
    Ok(())
}

fn collect_hir_expr_with_token(
    expression: &HirExpr,
    caller: Option<&str>,
    records: &[RootSourceRecord],
    source_ids: &HashMap<u32, SourceId>,
    calls: &mut Vec<SemanticCall>,
    cancellation: &CancellationToken,
) -> Result<(), nwscript::Cancelled> {
    cancellation.check()?;
    match &expression.kind {
        HirExprKind::Call {
            target,
            arguments,
        } => {
            let target = match target {
                HirCallTarget::Function(name) => format!("function:{name}"),
                HirCallTarget::Builtin(name) => format!("builtin-function:{name}"),
            };
            if let Some(span) = span_for_source(expression.span, records, source_ids) {
                calls.push(SemanticCall {
                    target,
                    span,
                    caller: caller.map(str::to_owned),
                    argument_count: arguments.len(),
                });
            }
            for argument in arguments {
                collect_hir_expr_with_token(
                    argument,
                    caller,
                    records,
                    source_ids,
                    calls,
                    cancellation,
                )?;
            }
        }
        HirExprKind::FieldAccess {
            base, ..
        }
        | HirExprKind::Unary {
            expr: base, ..
        } => collect_hir_expr_with_token(base, caller, records, source_ids, calls, cancellation)?,
        HirExprKind::Binary {
            left,
            right,
            ..
        }
        | HirExprKind::Assignment {
            left,
            right,
            ..
        } => {
            collect_hir_expr_with_token(left, caller, records, source_ids, calls, cancellation)?;
            collect_hir_expr_with_token(right, caller, records, source_ids, calls, cancellation)?;
        }
        HirExprKind::Conditional {
            condition,
            when_true,
            when_false,
        } => {
            collect_hir_expr_with_token(
                condition,
                caller,
                records,
                source_ids,
                calls,
                cancellation,
            )?;
            collect_hir_expr_with_token(
                when_true,
                caller,
                records,
                source_ids,
                calls,
                cancellation,
            )?;
            collect_hir_expr_with_token(
                when_false,
                caller,
                records,
                source_ids,
                calls,
                cancellation,
            )?;
        }
        HirExprKind::Literal(_) | HirExprKind::Value(_) => {}
    }
    Ok(())
}

fn root_span(root_file: u32, records: &[RootSourceRecord]) -> SemanticSpan {
    SemanticSpan {
        file_id: Some(root_file),
        start:   0,
        end:     records
            .iter()
            .find(|record| record.file_id == root_file)
            .map_or(0, |record| record.bytes.len()),
    }
}

fn dependency_macro_registry(
    macro_snapshot: &DependencyMacroSnapshot,
    macro_error: &str,
    cancellation: &CancellationToken,
) -> Result<nwscript::extension::MacroRegistry, String> {
    if cancellation.is_cancelled() {
        return Err("operation cancelled".to_string());
    }
    if !macro_error.is_empty() {
        return Err(macro_error.to_string());
    }
    dependency_macro_registry_from_snapshot(macro_snapshot, cancellation)
        .map_err(|error| error.to_string())
}

fn expansion_diagnostic(
    error: &nwscript::extension::ExpansionError,
    records: &[RootSourceRecord],
    source_ids: &HashMap<u32, SourceId>,
) -> SemanticDiagnostic {
    let (code, span, message) = match error {
        nwscript::extension::ExpansionError::Include(error) => {
            return include_diagnostic(error, records, source_ids);
        }
        nwscript::extension::ExpansionError::Macro(error) => {
            ("extension.macro".to_string(), error.span, error.to_string())
        }
        nwscript::extension::ExpansionError::Extension {
            span,
            code,
            message,
        } => (
            format!("extension.{}", code.code()),
            Some(*span),
            message.clone(),
        ),
    };
    SemanticDiagnostic {
        code,
        message,
        span: span.and_then(|span| span_for_source(span, records, source_ids)),
    }
}

fn symbol_id(id: &SemanticSymbolId) -> String {
    match id {
        SemanticSymbolId::Function(name) => format!("function:{name}"),
        SemanticSymbolId::Global(name) => format!("global:{name}"),
        SemanticSymbolId::Struct(name) => format!("struct:{name}"),
        SemanticSymbolId::Field {
            owner,
            name,
        } => format!("field:{owner}.{name}"),
        SemanticSymbolId::Local {
            function_source,
            function_start,
            local,
        } => format!(
            "local:{}:{}:{}",
            function_source.get(),
            function_start,
            local.0
        ),
        SemanticSymbolId::BuiltinFunction(name) => format!("builtin-function:{name}"),
        SemanticSymbolId::BuiltinConstant(name) => format!("builtin-constant:{name}"),
        SemanticSymbolId::EngineStructure(name) => format!("engine-structure:{name}"),
    }
}

fn recovered_definition(
    definition: &CompilerSemanticDefinition,
    source_ids: &BTreeMap<u32, u32>,
) -> SemanticDefinition {
    SemanticDefinition {
        id:               symbol_id(&definition.id),
        name:             definition.name.clone(),
        kind:             symbol_kind(definition.kind),
        span:             recovered_span(definition.span, source_ids),
        declaration_span: recovered_span(definition.declaration_span, source_ids),
        ty:               definition.ty.as_ref().map(semantic_type),
        container:        definition.container.as_ref().map(symbol_id),
        // The recovery authority intentionally returns only visibility facts;
        // signatures/docs remain available from the strict context once the
        // source becomes parseable.
        signature:        None,
        documentation:    None,
        scope:            definition.scope.map(|scope| scope.0),
        visibility:       definition
            .visibility
            .and_then(|span| recovered_span(span, source_ids)),
        function_role:    definition.function_role.map(|role| match role {
            CompilerFunctionRole::Declaration => SemanticFunctionRole::Declaration,
            CompilerFunctionRole::Implementation => SemanticFunctionRole::Implementation,
        }),
        body_span:        definition
            .body_span
            .and_then(|span| recovered_span(span, source_ids)),
        top_level_order:  definition.top_level_order,
    }
}

fn recovered_span(span: Span, source_ids: &BTreeMap<u32, u32>) -> Option<SemanticSpan> {
    source_ids
        .get(&span.source_id.get())
        .copied()
        .map(|file_id| SemanticSpan {
            file_id: Some(file_id),
            start:   span.start,
            end:     span.end,
        })
}

fn symbol_kind(kind: SemanticSymbolKind) -> String {
    format!("{kind:?}").to_ascii_lowercase()
}

fn semantic_type(ty: &SemanticType) -> String {
    match ty {
        SemanticType::Void => "void".to_string(),
        SemanticType::Int => "int".to_string(),
        SemanticType::Float => "float".to_string(),
        SemanticType::String => "string".to_string(),
        SemanticType::Object => "object".to_string(),
        SemanticType::Action => "action".to_string(),
        SemanticType::Vector => "vector".to_string(),
        SemanticType::Struct(name) => format!("struct {name}"),
        SemanticType::EngineStructure(name) => name.clone(),
    }
}

fn discriminant_text(discriminant: &nwscript::extension::ExtendedDiscriminant) -> String {
    match discriminant {
        nwscript::extension::ExtendedDiscriminant::Int(value) => value.to_string(),
        nwscript::extension::ExtendedDiscriminant::Float(value) => value.to_string(),
        nwscript::extension::ExtendedDiscriminant::String(value) => value.clone(),
    }
}

fn span_for_source(
    span: Span,
    records: &[RootSourceRecord],
    source_ids: &HashMap<u32, SourceId>,
) -> Option<SemanticSpan> {
    // The strict semantic index intentionally gives builtin declarations a
    // synthetic `SourceId::MAX`. Keep them physical when the project has a
    // materialized nwscript.nss record instead of dropping their origin.
    let file_id = if span.source_id.get() == u32::MAX {
        records
            .iter()
            .find_map(|record| is_builtin_record(record).then_some(record.file_id))
    } else {
        source_ids
            .iter()
            .find_map(|(file_id, source_id)| (*source_id == span.source_id).then_some(*file_id))
    };
    span_for_source_parts(span, file_id)
}

fn span_for_source_with_ids(
    span: Span,
    source_ids: &HashMap<u32, SourceId>,
) -> Option<SemanticSpan> {
    let file_id = source_ids
        .iter()
        .find_map(|(file_id, source_id)| (*source_id == span.source_id).then_some(*file_id));
    span_for_source_parts(span, file_id)
}

fn span_for_source_parts(span: Span, file_id: Option<u32>) -> Option<SemanticSpan> {
    file_id.map(|file_id| SemanticSpan {
        file_id: Some(file_id),
        start:   span.start,
        end:     span.end,
    })
}

fn lexer_diagnostic(error: &LexerError, file_id: u32) -> SemanticDiagnostic {
    SemanticDiagnostic {
        code:    format!("compiler.{}", error.code.code()),
        message: error.message.clone(),
        span:    Some(SemanticSpan {
            file_id: Some(file_id),
            start:   error.span.start,
            end:     error.span.end,
        }),
    }
}

fn parser_diagnostic(
    error: &nwscript::compiler::ParserError,
    records: &[RootSourceRecord],
    source_ids: &HashMap<u32, SourceId>,
) -> SemanticDiagnostic {
    SemanticDiagnostic {
        code:    format!("compiler.{}", error.code.code()),
        message: error.message.clone(),
        span:    span_for_source(error.span, records, source_ids),
    }
}

fn include_diagnostic(
    error: &IncludeError,
    records: &[RootSourceRecord],
    source_ids: &HashMap<u32, SourceId>,
) -> SemanticDiagnostic {
    match error {
        IncludeError::Lex(error) => SemanticDiagnostic {
            code:    format!("compiler.{}", error.code.code()),
            message: error.message.clone(),
            span:    span_for_source(error.span, records, source_ids),
        },
        IncludeError::Source(error) => SemanticDiagnostic {
            code:    error.code().map_or_else(
                || "compiler.source".to_string(),
                |code| format!("compiler.{}", code.code()),
            ),
            message: error.to_string(),
            span:    None,
        },
        IncludeError::Cancelled(error) => SemanticDiagnostic {
            code:    "compiler.cancelled".to_string(),
            message: error.to_string(),
            span:    None,
        },
    }
}

fn langspec_diagnostic(
    error: &nwscript::compiler::LangSpecError,
    root_file: u32,
    records: &[RootSourceRecord],
) -> SemanticDiagnostic {
    let code = match error {
        nwscript::compiler::LangSpecError::Source(source) => source.code().map_or_else(
            || "compiler.langspec".to_string(),
            |code| format!("compiler.{}", code.code()),
        ),
        nwscript::compiler::LangSpecError::Lex(error) => {
            format!("compiler.{}", error.code.code())
        }
        nwscript::compiler::LangSpecError::Parse {
            code, ..
        } => format!("compiler.{}", code.code()),
        nwscript::compiler::LangSpecError::Cancelled(_) => "compiler.cancelled".to_string(),
    };
    SemanticDiagnostic {
        code,
        message: error.to_string(),
        span: Some(root_span(root_file, records)),
    }
}

fn source_diagnostic(
    error: &nwscript::compiler::SourceError,
    root_file: u32,
    records: &[RootSourceRecord],
) -> SemanticDiagnostic {
    SemanticDiagnostic {
        code:    error.code().map_or_else(
            || "compiler.source".to_string(),
            |code| format!("compiler.{}", code.code()),
        ),
        message: error.to_string(),
        span:    Some(root_span(root_file, records)),
    }
}

struct RootResolver {
    sources: BTreeMap<String, (Vec<u8>, PathBuf)>,
}

impl RootResolver {
    fn new(records: &[RootSourceRecord]) -> Self {
        let mut resolver = Self {
            sources: BTreeMap::new(),
        };
        for record in records {
            resolver.insert(record.logical_name.clone(), record);
            resolver.insert(record.path.clone(), record);
            let path = Path::new(&record.path);
            if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
                resolver.insert(name.to_string(), record);
            }
            if is_builtin_record(record) {
                resolver.insert("nwscript".to_string(), record);
                resolver.insert("nwscript.nss".to_string(), record);
            }
        }
        resolver
    }

    fn insert(&mut self, name: String, record: &RootSourceRecord) {
        let normalized = normalize_script_name(&name);
        self.sources
            .entry(normalized.clone())
            .or_insert_with(|| (record.bytes.clone(), PathBuf::from(&record.path)));
        if Path::new(&normalized).extension().is_none() {
            self.sources
                .entry(format!("{normalized}.nss"))
                .or_insert_with(|| (record.bytes.clone(), PathBuf::from(&record.path)));
        }
    }

    fn lookup(&self, script_name: &str) -> Option<&(Vec<u8>, PathBuf)> {
        let normalized = normalize_script_name(script_name);
        self.sources.get(&normalized).or_else(|| {
            Path::new(&normalized)
                .extension()
                .is_none()
                .then(|| self.sources.get(&format!("{normalized}.nss")))
                .flatten()
        })
    }
}

fn is_builtin_record(record: &RootSourceRecord) -> bool {
    matches!(
        normalize_script_name(&record.logical_name).as_str(),
        "nwscript" | "nwscript.nss"
    )
}

impl ScriptResolver for RootResolver {
    fn resolve_script_bytes(
        &self,
        script_name: &str,
        _res_type: ResType,
    ) -> Result<Option<Vec<u8>>, SourceError> {
        Ok(self.lookup(script_name).map(|(bytes, _)| bytes.clone()))
    }

    fn resolve_script_bytes_with_cancellation(
        &self,
        script_name: &str,
        res_type: ResType,
        max_bytes: usize,
        cancellation: &CancellationToken,
    ) -> Result<Option<Vec<u8>>, SourceError> {
        cancellation
            .check()
            .map_err(|_error| SourceError::Cancelled)?;
        let Some(bytes) = self.resolve_script_bytes(script_name, res_type)? else {
            return Ok(None);
        };
        if bytes.len() > max_bytes {
            return Err(SourceError::resource_limit(
                script_name,
                format!("source exceeds configured limit {max_bytes}"),
            ));
        }
        Ok(Some(bytes))
    }

    fn resolve_script_origin(
        &self,
        script_name: &str,
        _res_type: ResType,
    ) -> Result<Option<nwscript::compiler::ScriptSourceOrigin>, SourceError> {
        Ok(self
            .lookup(script_name)
            .map(|(_, path)| nwscript::compiler::ScriptSourceOrigin::Physical(path.clone())))
    }
}

fn normalize_script_name(name: &str) -> String {
    name.replace('\\', "/").to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_compiler_extension_identities_without_name_lookup() {
        let source = r#"
            enum Left { #[alias(OLD_LEFT)] Shared, OnlyLeft }
            enum Right { Shared, OnlyRight }
            type LeftAlias = Left;
            macro_rules! make_value { () => { int generated_value; } }
            make_value!()
        "#;
        let source_id = SourceId::new(11);
        let tokens = nwscript::compiler::lex_text(source_id, source)
            .expect("extension projection fixture lexes");
        let frontend = nwscript::extension::analyze_extensions(&tokens)
            .expect("extension projection fixture validates");
        let mut source_ids = HashMap::new();
        source_ids.insert(101_u32, source_id);
        let facts = extension_facts(&frontend, &source_ids);
        let shared = facts
            .symbols
            .iter()
            .filter(|symbol| symbol.name == "Shared")
            .collect::<Vec<_>>();
        assert_eq!(shared.len(), 2, "same-spelled variants stay separate");
        assert!(shared.iter().all(|symbol| {
            symbol.span.is_some_and(|span| span.file_id == Some(101))
                && symbol.declaration_span.is_some()
        }));
        assert!(
            facts
                .symbols
                .iter()
                .any(|symbol| { symbol.name == "OLD_LEFT" && symbol.target.is_some() })
        );
        assert!(
            facts
                .symbols
                .iter()
                .any(|symbol| { symbol.name == "LeftAlias" && symbol.target.is_some() })
        );
        let macro_id = facts
            .symbols
            .iter()
            .find(|symbol| symbol.name == "make_value" && symbol.kind == "macro")
            .map(|symbol| symbol.id.clone())
            .expect("projected macro declaration");
        assert!(facts.references.iter().any(|reference| {
            reference.kind == "macroinvocation" && reference.target == macro_id
        }));
    }
}
