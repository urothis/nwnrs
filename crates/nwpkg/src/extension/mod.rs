//! Optional NWScript extension and package integration.
//!
//! `nwscript::extension` owns the language itself. This module owns the
//! package-facing adapters: resolved sessions, dependency macro loading,
//! package-aware checking/indexing, editor/workspace services, manifests, and
//! project event dispatchers.

use nwscript::extension::{
    ExpansionError, LanguageCheckReport, LanguageCheckSummary, LanguageDiagnostic,
    LanguageDiagnosticCode, LanguageDiagnosticSeverity, LanguageExtensionDiagnosticCode,
    LanguagePosition, LanguageRange, LanguageSource, MacroExpansionError, MacroExpansionOptions,
    MacroRegistry, NwDelimiter, NwTokenGroup, NwTokenStream, NwTokenTree,
    expand_registered_macro_with_cancellation, expand_source_bundle, is_nwnrs_event_attribute,
    normalize_nwnrs_event_attributes, nwscript_utf16_range, physical_diagnostic,
    render_nwscript_tokens_bytes, utf16_range,
};

mod checking;
mod code_actions;
mod compiler_macros;
mod completion;
mod dependencies;
mod event_catalog;
mod events;
pub mod generation;
mod manifests;
mod operation_error;
mod service;
mod symbols;
#[cfg(test)]
mod test_support;

pub use checking::{
    CompileCommandOptions, CompileScriptOptions, CompileScriptOutcome, DEFAULT_OPTIMIZATION,
    LanguageCompilerHost, NwScriptCheckOptions, SharedInstallResMan, VanillaNwscriptResource,
    autodetected_install_resman, autodetected_vanilla_nwscript_resource, build_install_resman,
    build_install_script_resolver, check_nwscript, check_nwscript_with_cancellation,
    compile_generated_script, compile_script_file, compile_script_file_allowing_include,
    deduplicate_nwscript_project_roots, nwscript_watch_roots, parse_optimizations, run_compile,
};
pub use code_actions::{NwScriptCodeAction, NwScriptCodeActionDiagnostic, NwScriptTextEdit};
pub use compiler_macros::{
    DependencyMacroCandidate, DependencyMacroSnapshot, DependencyMacroSource,
    dependency_macro_registry_from_snapshot, dependency_macro_snapshot_from_session,
    dependency_macro_sources_from_session, load_dependency_macro_registry,
    load_dependency_macro_registry_from_session,
};
pub use completion::{
    NwScriptCompletion, NwScriptCompletionKind, NwScriptSignature, NwScriptSignatureHelp,
    NwScriptSignatureParameter,
};
pub use dependencies::{
    PackageDependencyChange, PackageDependencyPlan, PackageDependencySource,
    PackageDependencySourceContents, PackageDependencyStatus,
};
pub use events::{
    EventLanguageAuthorityCompletionItem, EventLanguageAuthorityCompletions,
    EventLanguageAuthoritySymbol, EventLanguageCompletionItem, EventLanguageCompletionItemKind,
    EventLanguageCompletionKind, EventLanguageCompletions, EventLanguageDefinition,
    EventLanguageSchema, EventLanguageSchemaField, EventLanguageSchemaPhase, EventLanguageSnapshot,
    EventLanguageSymbol, EventLanguageSymbolKind, EventLanguageSymbolToken,
    event_completions_from_session_with_cancellation, event_handler_configuration,
    event_language_snapshot_from_session_with_cancellation, resolve_event_schema_symbol_in_source,
    resolve_event_symbol_from_plan, resolve_event_symbol_from_session_with_cancellation,
};
pub use generation::*;
pub use manifests::{
    ManifestCompletion, ManifestCompletionKind, ManifestDefinition, ManifestHover, ManifestSymbol,
    ManifestSymbolKind, analyze_manifest_dependency_diagnostics, analyze_manifest_diagnostics,
    manifest_completions, manifest_definition, manifest_hover, manifest_symbols,
};
pub use operation_error::{LanguageOperationError, LanguageResult};
pub use service::{
    LanguageService, OpenDocument, PackageConfiguration, PackageService,
    WorkspaceInvalidationScopes, WorkspacePackage, WorkspaceSymbol,
};
pub use symbols::{
    NwScriptDefinitionQuery, NwScriptDocumentSymbol, NwScriptDocumentSymbolKind,
    NwScriptIncludeCandidate, NwScriptInlayHint, NwScriptOutgoingCall, NwScriptProjectDocuments,
    NwScriptProjectIndex, NwScriptReference, NwScriptRenamePlan, NwScriptResolvedSource,
    NwScriptSemanticToken, NwScriptSemanticTokenKind, NwScriptSourceRange,
    NwScriptSymbolDefinition, NwScriptSymbolKind, NwScriptVirtualSource, analyze_nwscript_document,
    find_nwscript_definitions, find_nwscript_include_candidates, find_nwscript_outgoing_calls,
    find_nwscript_references, list_nwscript_document_symbols, list_nwscript_project_sources,
    load_nwscript_builtin_source, load_nwscript_virtual_source, resolve_nwscript_source,
};
