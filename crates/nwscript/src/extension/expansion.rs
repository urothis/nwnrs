//! Language-owned expansion before the strict NWScript backend.

use std::{error::Error, fmt};

use super::{
    LanguageExtensionDiagnosticCode, MacroExpansionError, MacroExpansionOptions,
    MacroExpansionTrace, MacroRegistry,
    defines::expand_object_defines,
    expand_source_macros, expand_source_macros_traced, expand_source_macros_with_cancellation,
    extension_lowering::{LoweredSource, lower_extensions_source},
};
use crate::{
    CancellationToken,
    compiler::{
        IncludeError, LangSpec, Script, SourceBundle, Token, include_source_bundle,
        include_source_bundle_with_cancellation, parse_tokens_with_limits,
    },
};

/// Failure while expanding language extensions after native include handling.
#[derive(Debug)]
pub enum ExpansionError {
    /// Native include, source, or lexer failure.
    Include(IncludeError),
    /// Extended language macro failure.
    Macro(MacroExpansionError),
    /// Extended language syntax could not be lowered to vanilla NWScript.
    Extension {
        /// Authored source span introducing the extension construct.
        span:    nwscript::Span,
        /// Stable language-owned diagnostic code.
        code:    LanguageExtensionDiagnosticCode,
        /// Human-readable diagnostic text.
        message: String,
    },
}

impl fmt::Display for ExpansionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Include(error) => error.fmt(formatter),
            Self::Macro(error) => error.fmt(formatter),
            Self::Extension {
                message, ..
            } => formatter.write_str(message),
        }
    }
}

fn extension_error(error: super::extension_lowering::ExtensionLoweringError) -> ExpansionError {
    ExpansionError::Extension {
        span:    error.span,
        code:    error.code,
        message: error.message,
    }
}

impl LoweredSource {
    /// Returns the strict vanilla tokens, including the final EOF token.
    #[must_use]
    pub fn vanilla_tokens(&self) -> &[nwscript::Token] {
        &self.tokens
    }

    /// Returns the deterministic, readable vanilla NSS projection.
    #[must_use]
    pub fn formatted_nss(&self) -> &[u8] {
        &self.formatted_source
    }

    /// Returns exact debugger-visible names introduced by language lowering.
    #[must_use]
    pub fn generated_symbols(&self) -> &std::collections::BTreeSet<String> {
        &self.generated_symbols
    }

    /// Returns generated names whose emitted token retained an authored source
    /// origin. Names absent from this map are still available through
    /// [`Self::generated_symbols`], but have no safe source-addressable
    /// link.
    #[must_use]
    pub fn generated_symbol_origins(&self) -> &std::collections::BTreeMap<String, nwscript::Span> {
        &self.generated_symbol_origins
    }
}

impl Error for ExpansionError {}

impl From<IncludeError> for ExpansionError {
    fn from(error: IncludeError) -> Self {
        Self::Include(error)
    }
}

impl From<MacroExpansionError> for ExpansionError {
    fn from(error: MacroExpansionError) -> Self {
        Self::Macro(error)
    }
}

/// Applies native includes and extension-owned object-like defines without
/// collecting or executing language macros.
///
/// Package macro discovery uses this stage so define-expanded procedural and
/// declarative macro declarations can be collected before a registry exists.
pub fn expand_source_defines_with_cancellation(
    bundle: &SourceBundle,
    cancellation: &CancellationToken,
) -> Result<Vec<Token>, ExpansionError> {
    let included = include_source_bundle_with_cancellation(bundle, cancellation)?;
    expand_object_defines(bundle, included, Some(cancellation)).map_err(ExpansionError::from)
}

/// Expands every nwnrs language extension and lowers aliases to vanilla tokens.
///
/// # Errors
///
/// Returns source, macro, cancellation, or expansion-limit diagnostics.
pub fn expand_source_bundle(
    bundle: &SourceBundle,
    registry: &mut MacroRegistry,
    options: MacroExpansionOptions,
) -> Result<LoweredSource, ExpansionError> {
    let included = include_source_bundle(bundle)?;
    let tokens = expand_object_defines(bundle, included, None)?;
    let tokens = expand_source_macros(tokens, registry, options)?;
    lower_extensions_source(tokens).map_err(extension_error)
}

/// Expands a project source bundle with cooperative cancellation.
///
/// # Errors
///
/// Returns source, macro, cancellation, or expansion-limit diagnostics.
pub fn expand_source_bundle_with_cancellation(
    bundle: &SourceBundle,
    registry: &mut MacroRegistry,
    options: MacroExpansionOptions,
    cancellation: &CancellationToken,
) -> Result<LoweredSource, ExpansionError> {
    let tokens = expand_source_defines_with_cancellation(bundle, cancellation)?;
    let tokens = expand_source_macros_with_cancellation(tokens, registry, options, cancellation)?;
    cancellation.check().map_err(IncludeError::from)?;
    let lowered = lower_extensions_source(tokens).map_err(extension_error)?;
    cancellation.check().map_err(IncludeError::from)?;
    Ok(lowered)
}

/// Expands project source and records each extended macro invocation.
///
/// # Errors
///
/// Returns source, macro, or expansion-limit diagnostics.
pub fn expand_source_bundle_with_trace(
    bundle: &SourceBundle,
    registry: &mut MacroRegistry,
    options: MacroExpansionOptions,
) -> Result<(LoweredSource, Vec<MacroExpansionTrace>), ExpansionError> {
    let included = include_source_bundle(bundle)?;
    let tokens = expand_object_defines(bundle, included, None)?;
    let (tokens, trace) = expand_source_macros_traced(tokens, registry, options)?;
    let lowered = lower_extensions_source(tokens).map_err(extension_error)?;
    Ok((lowered, trace))
}

/// Expands and parses a project source through the strict vanilla parser.
///
/// # Errors
///
/// Returns an authored-source diagnostic as text.
pub fn parse_expanded_source_bundle(
    bundle: &SourceBundle,
    langspec: Option<&LangSpec>,
    registry: &mut MacroRegistry,
    options: MacroExpansionOptions,
) -> Result<Script, String> {
    let lowered =
        expand_source_bundle(bundle, registry, options).map_err(|error| error.to_string())?;
    parse_tokens_with_limits(lowered.tokens, langspec, bundle.resource_limits)
        .map_err(|error| error.to_string())
}

/// Expands and parses project source with cooperative cancellation.
///
/// # Errors
///
/// Returns an authored-source diagnostic as text.
pub fn parse_expanded_source_bundle_with_cancellation(
    bundle: &SourceBundle,
    langspec: Option<&LangSpec>,
    registry: &mut MacroRegistry,
    options: MacroExpansionOptions,
    cancellation: &CancellationToken,
) -> Result<Script, String> {
    let lowered = expand_source_bundle_with_cancellation(bundle, registry, options, cancellation)
        .map_err(|error| error.to_string())?;
    cancellation.check().map_err(|error| error.to_string())?;
    parse_tokens_with_limits(lowered.tokens, langspec, bundle.resource_limits)
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::{super::extension_lowering::lower_extensions, MacroRegistry};
    use crate::compiler::{
        InMemoryScriptResolver, SourceId, SourceLoadOptions, TokenKind, lex_text,
        load_source_bundle, parse_tokens,
    };

    #[test]
    fn lowers_alias_declarations_and_uses_to_vanilla_struct_syntax() {
        let mut tokens = lex_text(
            SourceId::new(0),
            "struct Storage { int value; }; type Public = struct Storage; void F(Public event) {}",
        )
        .expect("lex");
        tokens = lower_extensions(tokens).expect("lower");
        assert!(
            !tokens
                .iter()
                .any(|token| token.text == "type" || token.text == "Public")
        );
        assert!(tokens.windows(2).any(|tokens| {
            tokens
                .first()
                .is_some_and(|token| token.kind == TokenKind::Keyword(nwscript::Keyword::Struct))
                && tokens.last().is_some_and(|token| token.text == "Storage")
        }));
    }

    #[test]
    fn lowered_source_is_deterministic_and_strictly_reparsable() {
        let source = r#"
            enum State { Off, On }
            type Level = State;
            static_assert(1);
            int pick(Level value) {
                return match value { State::Off => 0, _ => 1 };
            }
            void main() { Level current = State::On; pick(current); }
        "#;
        let mut resolver = InMemoryScriptResolver::new();
        resolver.insert_source("lowered.nss", source.as_bytes().to_vec());
        let bundle = load_source_bundle(&resolver, "lowered.nss", SourceLoadOptions::default())
            .expect("load source bundle");

        let mut registry = MacroRegistry::new();
        let first = super::expand_source_bundle(
            &bundle,
            &mut registry,
            super::MacroExpansionOptions::default(),
        )
        .expect("lower source");
        let mut second_registry = MacroRegistry::new();
        let second = super::expand_source_bundle(
            &bundle,
            &mut second_registry,
            super::MacroExpansionOptions::default(),
        )
        .expect("lower source a second time");
        let mut legacy_registry = MacroRegistry::new();
        let legacy = super::expand_source_bundle(
            &bundle,
            &mut legacy_registry,
            super::MacroExpansionOptions::default(),
        )
        .expect("legacy expansion wrapper");

        assert_eq!(first.formatted_source, second.formatted_source);
        assert_eq!(first.tokens, legacy.tokens);
        assert!(
            first
                .tokens
                .iter()
                .filter(|token| token.kind != TokenKind::Eof)
                .all(|token| token.span.end >= token.span.start)
        );
        let formatted = std::str::from_utf8(&first.formatted_source).expect("ASCII NSS");
        assert!(!formatted.contains("enum "));
        assert!(!formatted.contains("static_assert"));
        assert!(!formatted.contains("match "));
        assert!(!formatted.contains("State::"));

        let reparsed_tokens = lex_text(SourceId::new(91), formatted).expect("re-lex lowered NSS");
        parse_tokens(reparsed_tokens, None).expect("strict backend reparses lowered NSS");
    }

    #[test]
    fn generated_symbol_metadata_preserves_macro_produced_reserved_names() {
        let source = r#"
            macro_rules! emit { () => { int __nwnrs_macro_api() { return 7; } }; }
            emit!()
            enum State { Off, On }
            void main() { State value = State::On; __nwnrs_macro_api(); }
        "#;
        let mut resolver = InMemoryScriptResolver::new();
        resolver.insert_source("macro-symbol.nss", source.as_bytes().to_vec());
        let bundle =
            load_source_bundle(&resolver, "macro-symbol.nss", SourceLoadOptions::default())
                .expect("load macro source");
        let lowered = super::expand_source_bundle(
            &bundle,
            &mut MacroRegistry::new(),
            super::MacroExpansionOptions::default(),
        )
        .expect("expand macro source");

        assert!(
            lowered
                .tokens
                .iter()
                .any(|token| token.text == "__nwnrs_macro_api")
        );
        assert!(!lowered.generated_symbols.contains("__nwnrs_macro_api"));
        assert!(
            lowered
                .generated_symbols
                .iter()
                .any(|name| name.starts_with("__nwnrs_valid_State"))
        );
    }
}
