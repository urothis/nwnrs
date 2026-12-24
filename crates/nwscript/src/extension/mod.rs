//! Expands macros and lowers extended syntax to vanilla NWScript before calling
//! the [`crate::compiler`]. This module also defines extension diagnostics,
//! event catalogs and generated artifacts. Use `nwpkg::extension` to resolve
//! packages.

mod compiler_macros;
mod defines;
mod diagnostics;
mod expansion;
mod extended_frontend;
mod extension_lowering;
pub mod generation;
mod macro_expansion;
mod macro_recovery;

pub use compiler_macros::default_macro_registry;
pub use diagnostics::{
    LanguageCheckReport, LanguageCheckSummary, LanguageDiagnostic, LanguageDiagnosticCode,
    LanguageDiagnosticSeverity, LanguageExtensionDiagnosticCode, LanguagePosition, LanguageRange,
    LanguageSource, nwscript_utf16_position, nwscript_utf16_range, physical_diagnostic,
    utf16_position, utf16_range,
};
pub use expansion::{
    ExpansionError, expand_source_bundle, expand_source_bundle_with_cancellation,
    expand_source_bundle_with_trace, expand_source_defines_with_cancellation,
    parse_expanded_source_bundle, parse_expanded_source_bundle_with_cancellation,
};
pub use extended_frontend::{
    ExtendedAlias, ExtendedBacking, ExtendedDiagnostic, ExtendedDiscriminant, ExtendedEnum,
    ExtendedFrontend, ExtendedGeneratedSymbol, ExtendedIndex, ExtendedMatch, ExtendedReferenceKind,
    ExtendedSemanticIndex, ExtendedSemanticModel, ExtendedSymbolDefinition, ExtendedSymbolId,
    ExtendedSymbolKind, ExtendedSymbolReference, ExtendedType, ExtendedVariant, analyze_extensions,
    analyze_extensions_with_cancellation, index_extensions, index_extensions_with_cancellation,
};
pub use extension_lowering::LoweredSource;
pub use macro_expansion::*;
pub use macro_recovery::{
    RecoveredMacroDefinition, recover_macro_definitions, recover_macro_definitions_from_tokens,
};
