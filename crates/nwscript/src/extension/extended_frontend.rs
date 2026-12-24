//! Indexes enums, aliases and match expressions at their original source
//! locations before [`crate::extension_lowering`] rewrites them for the strict
//! compiler.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use nwscript::{CancellationToken, Keyword, Span, Token, TokenKind};
use serde::{Deserialize, Serialize};

use super::{
    diagnostics::LanguageExtensionDiagnosticCode,
    macro_recovery::recover_macro_definitions_from_tokens,
};

/// Native representation selected by an extended enum.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExtendedBacking {
    /// Integer storage, including automatic discriminants.
    Int,
    /// Explicit finite floating-point storage.
    Float,
    /// Explicit string storage.
    String,
}

/// A resolved enum discriminant retained by the language semantic model.
/// Keeping the backing kind here lets validation reject cross-enum operations
/// before lowering erases strong enum identity into a vanilla scalar.
#[derive(Clone, Debug, PartialEq)]
pub enum ExtendedDiscriminant {
    /// Integer discriminant.
    Int(i32),
    /// Explicit finite floating-point discriminant.
    Float(f32),
    /// Explicit string discriminant.
    String(String),
}

/// Authored enum variant retained by the language frontend.
#[derive(Clone, Debug)]
pub struct ExtendedVariant {
    /// Variant identifier.
    pub name:           String,
    /// Exact identifier span for the variant name. [`Self::span`] includes
    /// attributes and a discriminant for source navigation, while this span
    /// is the stable symbol identity anchor.
    pub name_span:      Span,
    /// Authored identifier span.
    pub span:           Span,
    /// Optional compatibility aliases.
    pub aliases:        Vec<(String, Span)>,
    /// Whether the discriminant was authored explicitly.
    pub explicit_value: bool,
    /// Resolved integer discriminant when this is a constant int enum value.
    pub value:          Option<i32>,
    /// Resolved discriminant for every enum backing kind.
    pub discriminant:   ExtendedDiscriminant,
    /// Whether this variant carries `#[default]`.
    pub is_default:     bool,
}

/// Authored extended enum declaration.
#[derive(Clone, Debug)]
pub struct ExtendedEnum {
    /// Enum name.
    pub name:      String,
    /// Exact identifier span for the enum name.
    pub name_span: Span,
    /// Complete declaration span.
    pub span:      Span,
    /// Native storage representation.
    pub backing:   ExtendedBacking,
    /// Variants in declaration order.
    pub variants:  Vec<ExtendedVariant>,
    /// Selected `#[default]` variant, defaulting to the first variant.
    pub default:   usize,
}

/// Transparent language type alias.
#[derive(Clone, Debug)]
pub struct ExtendedAlias {
    /// Alias name.
    pub name:      String,
    /// Exact identifier span for the alias name.
    pub name_span: Span,
    /// Complete declaration span.
    pub span:      Span,
    /// Target token spelling.
    pub target:    Vec<Token>,
}

/// Authored match expression range. The lowering pass owns control-flow
/// normalization; the range is enough for source navigation and diagnostics.
#[derive(Clone, Copy, Debug)]
pub struct ExtendedMatch {
    /// Complete match expression span.
    pub span: Span,
}

/// Source-level type retained by the extended semantic model. These types
/// are independent of the strict compiler's semantic representation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExtendedType {
    /// Vanilla integer storage.
    Int,
    /// Vanilla floating-point storage.
    Float,
    /// Vanilla string storage.
    String,
    /// Other vanilla value types such as object, vector, and action.
    Vanilla(String),
    /// A strong enum declaration.
    Enum(String),
    /// A transparent alias resolved by the language frontend.
    Alias(String),
    /// A vanilla structure name.
    Struct(String),
    /// Tolerant-editor unresolved type.
    Unknown(String),
}

/// Language-owned semantic declarations used by editor and lowering code.
#[derive(Clone, Debug, Default)]
pub struct ExtendedSemanticModel {
    /// Resolved declaration types by authored name.
    pub types:            BTreeMap<String, ExtendedType>,
    /// Qualified enum values retained for source navigation.
    pub enum_values:      BTreeMap<String, Vec<Token>>,
    /// Alias names resolved to their terminal semantic type.
    pub aliases_resolved: BTreeMap<String, ExtendedType>,
}

/// Complete language-owned frontend result.
#[derive(Clone, Debug)]
pub struct ExtendedFrontend {
    /// Authored source index.
    pub index:          ExtendedIndex,
    /// Resolved source semantic model.
    pub semantic:       ExtendedSemanticModel,
    /// Declarations and references resolved using the same macros as
    /// [`Self::index`].
    pub semantic_index: ExtendedSemanticIndex,
}

/// Stable category for an authored extension symbol.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
pub enum ExtendedSymbolKind {
    /// An `enum` declaration.
    Enum,
    /// A declared enum variant.
    EnumVariant,
    /// A compatibility alias attached to an enum variant.
    EnumVariantAlias,
    /// A transparent `type Name = Target` declaration.
    TypeAlias,
    /// A source-defined `macro_rules!`, `proc_macro!`, or object-like define.
    Macro,
    /// A helper or symbol introduced by lowering.
    Generated,
}

/// Stable source identity for one authored extension declaration.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct ExtendedSymbolId {
    /// Symbol category. Including the category prevents a declaration and a
    /// same-spelled reference from colliding in clients' symbol maps.
    pub kind: ExtendedSymbolKind,
    /// Exact physical source span used as the stable anchor.
    pub span: Span,
}

impl Ord for ExtendedSymbolId {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.kind
            .cmp(&other.kind)
            .then_with(|| self.span.source_id.get().cmp(&other.span.source_id.get()))
            .then_with(|| self.span.start.cmp(&other.span.start))
            .then_with(|| self.span.end.cmp(&other.span.end))
    }
}

impl PartialOrd for ExtendedSymbolId {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// A compiler-owned authored extension declaration.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ExtendedSymbolDefinition {
    /// Stable declaration identity.
    pub id:               ExtendedSymbolId,
    /// Authored display name (the final path segment for macros).
    pub name:             String,
    /// Fully qualified source path for macros, when applicable.
    pub path:             Option<String>,
    /// Identifier span used by navigation and rename.
    pub span:             Span,
    /// Complete declaration span.
    pub declaration_span: Span,
    /// Enum owner for variants and variant aliases.
    pub owner:            Option<ExtendedSymbolId>,
    /// Target declaration for compatibility/type aliases.
    pub target:           Option<ExtendedSymbolId>,
    /// Whether this declaration was introduced by lowering rather than authored
    /// directly. Generated declarations retain their origin span.
    pub generated:        bool,
    /// Whether this fact came from conservative recovery. Validated source
    /// facts are always `false`.
    pub conservative:     bool,
}

/// Language-owned reference category.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
pub enum ExtendedReferenceKind {
    /// A qualified or unqualified enum value use.
    EnumVariantUse,
    /// A transparent alias target or authored type use.
    TypeUse,
    /// A bang-macro invocation.
    MacroInvocation,
    /// A generated/lowered relationship retained at an authored span.
    LoweredTarget,
}

/// A compiler-resolved authored extension reference.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ExtendedSymbolReference {
    /// Exact occurrence span.
    pub span:         Span,
    /// Resolved declaration identity.
    pub target:       ExtendedSymbolId,
    /// Reference category.
    pub kind:         ExtendedReferenceKind,
    /// Whether the reference is conservative recovery rather than a fully
    /// validated resolution.
    pub conservative: bool,
}

/// A generated/lowered relationship visible to editor consumers.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ExtendedGeneratedSymbol {
    /// Generated helper/debugger-visible name.
    pub name:   String,
    /// Authored source origin, when the lowering pass can identify one.
    pub origin: Option<Span>,
    /// Stable generated symbol identity, when an emitted identifier span is
    /// available. It is optional: some helpers have no source-addressable
    /// token in the generated stream.
    pub id:     Option<ExtendedSymbolId>,
}

/// Complete compiler-owned extension declaration/reference index.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ExtendedSemanticIndex {
    /// Declarations in authored source order.
    pub definitions:       Vec<ExtendedSymbolDefinition>,
    /// Fully resolved references in authored source order.
    pub references:        Vec<ExtendedSymbolReference>,
    /// Match expressions retained as source constructs.
    pub matches:           Vec<Span>,
    /// Static assertions retained as source constructs.
    pub static_asserts:    Vec<Span>,
    /// Generated/lowered names and their authored origins.
    pub generated_symbols: Vec<ExtendedGeneratedSymbol>,
}

impl ExtendedSemanticIndex {
    /// Returns the declaration with `id`, if present.
    #[must_use]
    pub fn definition(&self, id: ExtendedSymbolId) -> Option<&ExtendedSymbolDefinition> {
        self.definitions
            .iter()
            .find(|definition| definition.id == id)
    }

    /// Returns all references resolved to `id`, in source order.
    #[must_use]
    pub fn references_to(&self, id: ExtendedSymbolId) -> Vec<&ExtendedSymbolReference> {
        self.references
            .iter()
            .filter(|reference| reference.target == id)
            .collect()
    }

    /// Finds a declaration whose identifier contains `position`.
    #[must_use]
    pub fn definition_at(&self, position: Span) -> Option<&ExtendedSymbolDefinition> {
        self.definitions.iter().find(|definition| {
            definition.span.source_id == position.source_id
                && position.start >= definition.span.start
                && position.start < definition.span.end
        })
    }

    /// Records a generated symbol. Helpers without a source location use
    /// `None`.
    pub fn record_generated_symbol(&mut self, name: impl Into<String>, origin: Option<Span>) {
        let name = name.into();
        let id = origin.map(|span| ExtendedSymbolId {
            kind: ExtendedSymbolKind::Generated,
            span,
        });
        self.generated_symbols.push(ExtendedGeneratedSymbol {
            name,
            origin,
            id,
        });
    }
}

/// Language-owned extended source index.
#[derive(Clone, Debug, Default)]
pub struct ExtendedIndex {
    /// Enum declarations by source name.
    pub enums:             BTreeMap<String, ExtendedEnum>,
    /// Type aliases by source name.
    pub aliases:           BTreeMap<String, ExtendedAlias>,
    /// Match expressions in authored order.
    pub matches:           Vec<ExtendedMatch>,
    /// Compile-time assertions removed by lowering.
    pub static_asserts:    Vec<Span>,
    /// Integer constants visible while validating extended expressions.
    ///
    /// The strict compiler still owns the complete constant model. This small
    /// language-owned table is limited to compile-time scalar values needed
    /// to preserve strong enum identity before enum declarations are
    /// erased.
    pub integer_constants: BTreeMap<String, i32>,
    /// Floating-point constants visible while validating extended
    /// expressions.
    pub float_constants:   BTreeMap<String, f32>,
    /// String constants visible while validating extended expressions.
    pub string_constants:  BTreeMap<String, String>,
}

/// Frontend diagnostic retaining the historical extension code range.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExtendedDiagnostic {
    /// Stable language-owned code.
    pub code:    LanguageExtensionDiagnosticCode,
    /// Authored source span.
    pub span:    Span,
    /// Diagnostic message.
    pub message: String,
}

impl std::fmt::Display for ExtendedDiagnostic {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{} ({})", self.message, self.code.code())
    }
}

/// Indexes extension declarations. The compiler indexes vanilla declarations
/// separately.
pub fn index_extensions(tokens: &[Token]) -> Result<ExtendedIndex, ExtendedDiagnostic> {
    index_extensions_impl(tokens, None)
}

/// Cancellable form of [`index_extensions`].
pub fn index_extensions_with_cancellation(
    tokens: &[Token],
    cancellation: &CancellationToken,
) -> Result<ExtendedIndex, ExtendedDiagnostic> {
    index_extensions_impl(tokens, Some(cancellation))
}

fn index_extensions_impl(
    tokens: &[Token],
    cancellation: Option<&CancellationToken>,
) -> Result<ExtendedIndex, ExtendedDiagnostic> {
    let mut index = ExtendedIndex::default();
    let mut integer_constants = BTreeMap::<String, i32>::new();
    let mut float_constants = BTreeMap::<String, f32>::new();
    let mut string_constants = BTreeMap::<String, String>::new();
    let mut cursor = 0;
    while cursor < tokens.len() {
        if is_cancelled(cancellation) {
            return Err(cancelled_diagnostic(tokens));
        }
        let Some(token) = tokens.get(cursor) else {
            break;
        };
        if token.kind == TokenKind::Eof {
            break;
        }
        if (is_word(token, "const") || token.kind == TokenKind::Keyword(Keyword::Const))
            && tokens
                .get(cursor + 1)
                .is_some_and(|token| token.kind == TokenKind::Keyword(Keyword::Int))
            && tokens
                .get(cursor + 2)
                .is_some_and(|token| token.kind == TokenKind::Identifier)
            && let Some(name_token) = tokens.get(cursor + 2)
            && let Some(end) = statement_end(tokens, cursor + 3)
        {
            let name = name_token.text.clone();
            if let Some(assign) = tokens.get(cursor + 3..end).and_then(|tokens| {
                tokens
                    .iter()
                    .position(|token| token.kind == TokenKind::Assign)
            }) && let Some(expression) = tokens.get(cursor + 4 + assign..end)
                && let Some(value) = eval_integer(expression, &integer_constants)
            {
                integer_constants.insert(name.clone(), value);
            }
            cursor = end + 1;
            continue;
        }
        if (is_word(token, "const") || token.kind == TokenKind::Keyword(Keyword::Const))
            && tokens
                .get(cursor + 1)
                .is_some_and(|token| token.kind == TokenKind::Keyword(Keyword::Float))
            && tokens
                .get(cursor + 2)
                .is_some_and(|token| token.kind == TokenKind::Identifier)
            && let Some(name_token) = tokens.get(cursor + 2)
            && let Some(end) = statement_end(tokens, cursor + 3)
        {
            let name = name_token.text.clone();
            if let Some(assign) = tokens.get(cursor + 3..end).and_then(|tokens| {
                tokens
                    .iter()
                    .position(|token| token.kind == TokenKind::Assign)
            }) && let Some(expression) = tokens.get(cursor + 4 + assign..end)
                && let Some(value) =
                    eval_float_with_constants(expression, &float_constants, &integer_constants)
                        .filter(|value| value.is_finite())
            {
                float_constants.insert(name.clone(), value);
            }
            cursor = end + 1;
            continue;
        }
        if (is_word(token, "const") || token.kind == TokenKind::Keyword(Keyword::Const))
            && tokens
                .get(cursor + 1)
                .is_some_and(|token| token.kind == TokenKind::Keyword(Keyword::String))
            && tokens
                .get(cursor + 2)
                .is_some_and(|token| token.kind == TokenKind::Identifier)
            && let Some(name_token) = tokens.get(cursor + 2)
            && let Some(end) = statement_end(tokens, cursor + 3)
        {
            let name = name_token.text.clone();
            if let Some(assign) = tokens.get(cursor + 3..end).and_then(|tokens| {
                tokens
                    .iter()
                    .position(|token| token.kind == TokenKind::Assign)
            }) && let Some(expression) = tokens.get(cursor + 4 + assign..end)
                && let Some(value) = eval_string(expression, &string_constants)
            {
                string_constants.insert(name.clone(), value);
            }
            cursor = end + 1;
            continue;
        }
        if is_word(token, "enum") {
            let (next, declaration) = parse_enum(
                tokens,
                cursor,
                &integer_constants,
                &float_constants,
                &string_constants,
            )?;
            if index.aliases.contains_key(&declaration.name) {
                return Err(ExtendedDiagnostic {
                    code:    LanguageExtensionDiagnosticCode::InvalidTypeAlias,
                    span:    token.span,
                    message: format!("enum {} conflicts with a type alias", declaration.name),
                });
            }
            if index
                .enums
                .insert(declaration.name.clone(), declaration.clone())
                .is_some()
            {
                return Err(ExtendedDiagnostic {
                    code:    LanguageExtensionDiagnosticCode::DuplicateEnumDefinition,
                    span:    token.span,
                    message: format!("enum {} is declared more than once", declaration.name),
                });
            }
            for variant in &declaration.variants {
                match &variant.discriminant {
                    ExtendedDiscriminant::Int(value) => {
                        integer_constants.insert(variant.name.clone(), *value);
                        integer_constants
                            .insert(format!("{}::{}", declaration.name, variant.name), *value);
                        for (alias, _) in &variant.aliases {
                            integer_constants.insert(alias.clone(), *value);
                        }
                    }
                    ExtendedDiscriminant::Float(value) => {
                        float_constants.insert(variant.name.clone(), *value);
                        float_constants
                            .insert(format!("{}::{}", declaration.name, variant.name), *value);
                        for (alias, _) in &variant.aliases {
                            float_constants.insert(alias.clone(), *value);
                        }
                    }
                    ExtendedDiscriminant::String(value) => {
                        string_constants.insert(variant.name.clone(), value.clone());
                        string_constants.insert(
                            format!("{}::{}", declaration.name, variant.name),
                            value.clone(),
                        );
                        for (alias, _) in &variant.aliases {
                            string_constants.insert(alias.clone(), value.clone());
                        }
                    }
                }
            }
            propagate_alias_constants(
                &index.aliases,
                &mut integer_constants,
                &mut float_constants,
                &mut string_constants,
            );
            cursor = next;
            continue;
        }
        if is_word(token, "type")
            && tokens
                .get(cursor + 1)
                .is_some_and(|token| token.kind == TokenKind::Identifier)
            && tokens
                .get(cursor + 2)
                .is_some_and(|token| token.kind == TokenKind::Assign)
        {
            let end = statement_end(tokens, cursor + 3).ok_or_else(|| ExtendedDiagnostic {
                code:    LanguageExtensionDiagnosticCode::InvalidTypeAlias,
                span:    token.span,
                message: "type alias is missing its semicolon".to_string(),
            })?;
            let Some(name_token) = tokens.get(cursor + 1) else {
                cursor += 1;
                continue;
            };
            let Some(end_token) = tokens.get(end) else {
                cursor = end.saturating_add(1);
                continue;
            };
            let name = name_token.text.clone();
            let alias = ExtendedAlias {
                name:      name.clone(),
                name_span: name_token.span,
                span:      Span::new(token.span.source_id, token.span.start, end_token.span.end),
                target:    tokens.get(cursor + 3..end).unwrap_or_default().to_vec(),
            };
            if index.enums.contains_key(&name) {
                return Err(ExtendedDiagnostic {
                    code:    LanguageExtensionDiagnosticCode::InvalidTypeAlias,
                    span:    token.span,
                    message: format!("type alias {name} conflicts with an enum"),
                });
            }
            if index.aliases.insert(name.clone(), alias).is_some() {
                return Err(ExtendedDiagnostic {
                    code:    LanguageExtensionDiagnosticCode::InvalidTypeAlias,
                    span:    token.span,
                    message: format!("type alias {name} is declared more than once"),
                });
            }
            propagate_alias_constants(
                &index.aliases,
                &mut integer_constants,
                &mut float_constants,
                &mut string_constants,
            );
            cursor = end + 1;
            continue;
        }
        if is_word(token, "match") {
            if let Some(open) = find_match_open(tokens, cursor + 1)
                && let Some(close) =
                    matching(tokens, open, TokenKind::LeftBrace, TokenKind::RightBrace)
            {
                let Some(close_token) = tokens.get(close) else {
                    return Err(ExtendedDiagnostic {
                        code:    LanguageExtensionDiagnosticCode::InvalidMatch,
                        span:    token.span,
                        message: "match expression is missing its body".to_string(),
                    });
                };
                index.matches.push(ExtendedMatch {
                    span: Span::new(token.span.source_id, token.span.start, close_token.span.end),
                });
                cursor = close + 1;
                continue;
            }
            return Err(ExtendedDiagnostic {
                code:    LanguageExtensionDiagnosticCode::InvalidMatch,
                span:    token.span,
                message: "match expression is missing its body".to_string(),
            });
        }
        if is_word(token, "static_assert") {
            let Some(open) = tokens
                .get(cursor + 1)
                .filter(|token| token.kind == TokenKind::LeftParen)
                .map(|_| cursor + 1)
            else {
                return Err(ExtendedDiagnostic {
                    code:    LanguageExtensionDiagnosticCode::StaticAssertionFailed,
                    span:    token.span,
                    message: "static_assert is missing its opening parenthesis".to_string(),
                });
            };
            let Some(close) = matching(tokens, open, TokenKind::LeftParen, TokenKind::RightParen)
            else {
                return Err(ExtendedDiagnostic {
                    code:    LanguageExtensionDiagnosticCode::StaticAssertionFailed,
                    span:    token.span,
                    message: "static_assert is missing its closing parenthesis".to_string(),
                });
            };
            let arguments = split_top_level(
                tokens.get(open + 1..close).unwrap_or_default(),
                TokenKind::Comma,
            );
            let condition = arguments.first().map_or(&[][..], Vec::as_slice);
            if eval_integer(condition, &integer_constants).is_none_or(|value| value == 0) {
                return Err(ExtendedDiagnostic {
                    code:    LanguageExtensionDiagnosticCode::StaticAssertionFailed,
                    span:    token.span,
                    message: static_assert_message(tokens.get(open + 1..close).unwrap_or_default()),
                });
            }
            let Some(close_token) = tokens.get(close) else {
                return Err(ExtendedDiagnostic {
                    code:    LanguageExtensionDiagnosticCode::StaticAssertionFailed,
                    span:    token.span,
                    message: "static_assert is missing its closing parenthesis".to_string(),
                });
            };
            index.static_asserts.push(Span::new(
                token.span.source_id,
                token.span.start,
                close_token.span.end,
            ));
            cursor = close + 1;
            if tokens
                .get(cursor)
                .is_some_and(|token| token.kind == TokenKind::Semicolon)
            {
                cursor += 1;
            }
            continue;
        }
        cursor += 1;
    }
    propagate_alias_constants(
        &index.aliases,
        &mut integer_constants,
        &mut float_constants,
        &mut string_constants,
    );
    index.integer_constants = integer_constants;
    index.float_constants = float_constants;
    index.string_constants = string_constants;
    validate_alias_cycles(&index)?;
    validate_alias_targets(tokens, &index)?;
    validate_enum_operations(tokens, &index)?;
    validate_enum_switches(tokens, &index)?;
    validate_match_expressions(tokens, &index)?;
    Ok(index)
}

/// Copy qualified enum constants through transparent aliases. Aliases are
/// source declarations, so this is a fixed-point pass: an alias may target
/// another alias declared before or after its enum.
fn propagate_alias_constants(
    aliases: &BTreeMap<String, ExtendedAlias>,
    integer_constants: &mut BTreeMap<String, i32>,
    float_constants: &mut BTreeMap<String, f32>,
    string_constants: &mut BTreeMap<String, String>,
) {
    loop {
        let mut changed = false;
        let mut integer_additions = Vec::new();
        let mut float_additions = Vec::new();
        let mut string_additions = Vec::new();
        for alias in aliases.values() {
            let Some(target_name) = source_type_name(&alias.target) else {
                continue;
            };
            let prefix = format!("{target_name}::");
            for (key, value) in integer_constants.iter() {
                if let Some(variant) = key.strip_prefix(&prefix) {
                    let alias_key = format!("{}::{variant}", alias.name);
                    if !integer_constants.contains_key(&alias_key) {
                        integer_additions.push((alias_key, *value));
                    }
                }
            }
            for (key, value) in float_constants.iter() {
                if let Some(variant) = key.strip_prefix(&prefix) {
                    let alias_key = format!("{}::{variant}", alias.name);
                    if !float_constants.contains_key(&alias_key) {
                        float_additions.push((alias_key, *value));
                    }
                }
            }
            for (key, value) in string_constants.iter() {
                if let Some(variant) = key.strip_prefix(&prefix) {
                    let alias_key = format!("{}::{variant}", alias.name);
                    if !string_constants.contains_key(&alias_key) {
                        string_additions.push((alias_key, value.clone()));
                    }
                }
            }
        }
        for (key, value) in integer_additions {
            changed |= integer_constants.insert(key, value).is_none();
        }
        for (key, value) in float_additions {
            changed |= float_constants.insert(key, value).is_none();
        }
        for (key, value) in string_additions {
            changed |= string_constants.insert(key, value).is_none();
        }
        if !changed {
            break;
        }
    }
}

/// Build the language-owned semantic model from authored source tokens.
pub fn analyze_extensions(tokens: &[Token]) -> Result<ExtendedFrontend, ExtendedDiagnostic> {
    analyze_extensions_impl(tokens, None)
}

/// Cancellable form of [`analyze_extensions`].
///
/// Cancellation stops analysis without changing the emitted source.
pub fn analyze_extensions_with_cancellation(
    tokens: &[Token],
    cancellation: &CancellationToken,
) -> Result<ExtendedFrontend, ExtendedDiagnostic> {
    analyze_extensions_impl(tokens, Some(cancellation))
}

fn analyze_extensions_impl(
    tokens: &[Token],
    cancellation: Option<&CancellationToken>,
) -> Result<ExtendedFrontend, ExtendedDiagnostic> {
    if cancellation.is_some_and(CancellationToken::is_cancelled) {
        return Err(cancelled_diagnostic(tokens));
    }
    let index = index_extensions_impl(tokens, cancellation)?;
    if cancellation.is_some_and(CancellationToken::is_cancelled) {
        return Err(cancelled_diagnostic(tokens));
    }
    let mut semantic = ExtendedSemanticModel::default();
    for enumeration in index.enums.values() {
        semantic.types.insert(
            enumeration.name.clone(),
            ExtendedType::Enum(enumeration.name.clone()),
        );
        for variant in &enumeration.variants {
            if let Some(token) = tokens.iter().find(|token| token.span == variant.name_span) {
                semantic.enum_values.insert(
                    format!("{}::{}", enumeration.name, variant.name),
                    vec![token.clone()],
                );
            }
        }
    }
    for alias in index.aliases.values() {
        let target_name = source_type_name(&alias.target);
        let target = resolve_alias_target(&alias.target, &index).unwrap_or_else(|| {
            target_name.as_deref().map_or_else(
                || ExtendedType::Unknown(String::new()),
                |name| resolve_extended_type(name, &index),
            )
        });
        semantic.types.insert(alias.name.clone(), target);
        let resolved = semantic
            .types
            .get(&alias.name)
            .cloned()
            .unwrap_or_else(|| ExtendedType::Unknown(alias.name.clone()));
        semantic
            .aliases_resolved
            .insert(alias.name.clone(), resolved);
    }
    let semantic_index = build_extended_semantic_index(&index, tokens, cancellation)
        .ok_or_else(|| cancelled_diagnostic(tokens))?;
    let frontend = ExtendedFrontend {
        index,
        semantic,
        semantic_index,
    };
    // Keep the model and index coupled by construction.  This invariant is
    // also what editor consumers rely on when they resolve an enum through a
    // language-owned semantic type rather than the strict backend.
    debug_assert!(frontend.index.enums.keys().all(|name| {
        matches!(
            frontend.semantic.types.get(name),
            Some(ExtendedType::Enum(_))
        )
    }));
    Ok(frontend)
}

fn cancelled_diagnostic(tokens: &[Token]) -> ExtendedDiagnostic {
    let span = tokens
        .iter()
        .find(|token| token.kind != TokenKind::Eof)
        .map_or_else(
            || Span::new(nwscript::SourceId::new(0), 0, 0),
            |token| token.span,
        );
    ExtendedDiagnostic {
        code: LanguageExtensionDiagnosticCode::InvalidEnumDeclaration,
        span,
        message: "operation cancelled".to_string(),
    }
}

/// Resolves references from the validated [`ExtendedIndex`] without reparsing.
fn build_extended_semantic_index(
    index: &ExtendedIndex,
    tokens: &[Token],
    cancellation: Option<&CancellationToken>,
) -> Option<ExtendedSemanticIndex> {
    let mut result = ExtendedSemanticIndex {
        matches: index.matches.iter().map(|matched| matched.span).collect(),
        static_asserts: index.static_asserts.clone(),
        ..ExtendedSemanticIndex::default()
    };
    let mut enum_ids = BTreeMap::<String, ExtendedSymbolId>::new();
    let mut alias_ids = BTreeMap::<String, ExtendedSymbolId>::new();
    let mut variants = BTreeMap::<(String, String), ExtendedSymbolId>::new();
    let mut variant_aliases = BTreeMap::<(String, String), ExtendedSymbolId>::new();
    let mut declaration_spans = HashSet::<Span>::new();

    for enumeration in index.enums.values() {
        if is_cancelled(cancellation) {
            return None;
        }
        let id = ExtendedSymbolId {
            kind: ExtendedSymbolKind::Enum,
            span: enumeration.name_span,
        };
        enum_ids.insert(enumeration.name.clone(), id);
        declaration_spans.insert(enumeration.name_span);
        result.definitions.push(ExtendedSymbolDefinition {
            id,
            name: enumeration.name.clone(),
            path: None,
            span: enumeration.name_span,
            declaration_span: enumeration.span,
            owner: None,
            target: None,
            generated: false,
            conservative: false,
        });
        for variant in &enumeration.variants {
            let variant_id = ExtendedSymbolId {
                kind: ExtendedSymbolKind::EnumVariant,
                span: variant.name_span,
            };
            variants.insert((enumeration.name.clone(), variant.name.clone()), variant_id);
            declaration_spans.insert(variant.name_span);
            result.definitions.push(ExtendedSymbolDefinition {
                id:               variant_id,
                name:             variant.name.clone(),
                path:             None,
                span:             variant.name_span,
                declaration_span: variant.span,
                owner:            Some(id),
                target:           None,
                generated:        false,
                conservative:     false,
            });
            for (name, span) in &variant.aliases {
                let alias_id = ExtendedSymbolId {
                    kind: ExtendedSymbolKind::EnumVariantAlias,
                    span: *span,
                };
                variant_aliases.insert((enumeration.name.clone(), name.clone()), alias_id);
                declaration_spans.insert(*span);
                result.definitions.push(ExtendedSymbolDefinition {
                    id:               alias_id,
                    name:             name.clone(),
                    path:             None,
                    span:             *span,
                    declaration_span: variant.span,
                    owner:            Some(id),
                    target:           Some(variant_id),
                    generated:        false,
                    conservative:     false,
                });
            }
        }
    }
    for alias in index.aliases.values() {
        if is_cancelled(cancellation) {
            return None;
        }
        let id = ExtendedSymbolId {
            kind: ExtendedSymbolKind::TypeAlias,
            span: alias.name_span,
        };
        alias_ids.insert(alias.name.clone(), id);
        declaration_spans.insert(alias.name_span);
        result.definitions.push(ExtendedSymbolDefinition {
            id,
            name: alias.name.clone(),
            path: None,
            span: alias.name_span,
            declaration_span: alias.span,
            owner: None,
            target: None,
            generated: false,
            conservative: false,
        });
    }

    // Resolve transparent alias declaration targets after all declarations
    // have identities.  The alias object retains the exact target token span,
    // so this is both source-order independent and safe across includes.
    for alias in index.aliases.values() {
        let Some(alias_id) = alias_ids.get(&alias.name).copied() else {
            continue;
        };
        let Some(target) = alias.target.first() else {
            continue;
        };
        let target_id = enum_ids
            .get(&target.text)
            .copied()
            .or_else(|| alias_ids.get(&target.text).copied());
        if let Some(definition) = result
            .definitions
            .iter_mut()
            .find(|item| item.id == alias_id)
        {
            definition.target = target_id;
        }
        if let Some(target_id) = target_id {
            result.references.push(ExtendedSymbolReference {
                span:         target.span,
                target:       target_id,
                kind:         ExtendedReferenceKind::TypeUse,
                conservative: false,
            });
        }
    }

    // Macro declarations are recovered by the language-owned macro authority
    // from the same flattened token stream.  No client-side source scan is
    // needed (or permitted) to identify declaration paths.
    let macro_declarations = recover_macro_definitions_from_tokens(tokens);
    let mut macro_ids = BTreeMap::<String, Vec<ExtendedSymbolId>>::new();
    for declaration in macro_declarations {
        if is_cancelled(cancellation) {
            return None;
        }
        let id = ExtendedSymbolId {
            kind: ExtendedSymbolKind::Macro,
            span: declaration.span,
        };
        let path = declaration.namespace.as_deref().map_or_else(
            || declaration.name.clone(),
            |namespace| format!("{namespace}::{}", declaration.name),
        );
        macro_ids.entry(path.clone()).or_default().push(id);
        declaration_spans.insert(declaration.span);
        result.definitions.push(ExtendedSymbolDefinition {
            id,
            name: declaration.name,
            path: Some(path),
            span: declaration.span,
            declaration_span: declaration.declaration_span,
            owner: None,
            target: None,
            generated: false,
            // Macro declarations are intentionally tolerant during the
            // recovery phase; successful expansion/strict compilation still
            // supplies the authoritative validity diagnostic separately.
            conservative: false,
        });
    }

    // Qualified enum values and compatibility aliases are unambiguous by
    // construction: the owner path selects one enum, then the variant name
    // selects one declaration under that owner.
    let mut variant_candidates = BTreeMap::<String, Vec<(String, ExtendedSymbolId)>>::new();
    for ((owner, name), id) in &variants {
        variant_candidates
            .entry(name.clone())
            .or_default()
            .push((owner.clone(), *id));
    }
    for ((owner, name), id) in &variant_aliases {
        variant_candidates
            .entry(name.clone())
            .or_default()
            .push((owner.clone(), *id));
    }
    let mut seen_references = HashSet::<(Span, ExtendedSymbolId, ExtendedReferenceKind)>::new();
    for position in 0..tokens.len() {
        if is_cancelled(cancellation) {
            return None;
        }
        let Some(token) = tokens.get(position) else {
            continue;
        };
        if token.kind != TokenKind::Identifier {
            continue;
        }

        // Qualified `Owner::Value` uses.  A type alias owner is normalized to
        // the actual enum declaration before resolving the variant.
        if let (Some(colon), Some(second_colon), Some(value)) = (
            tokens.get(position + 1),
            tokens.get(position + 2),
            tokens.get(position + 3),
        ) && colon.kind == TokenKind::Colon
            && second_colon.kind == TokenKind::Colon
            && value.kind == TokenKind::Identifier
            && let Some(owner) = enum_owner_name(&token.text, index)
            && let Some(target) = variants
                .get(&(owner.clone(), value.text.clone()))
                .copied()
                .or_else(|| variant_aliases.get(&(owner, value.text.clone())).copied())
        {
            // Retain the qualified owner as an exact type-use reference too.
            // The member target alone is sufficient for navigation, but the
            // owner identity is required to resolve completion through one or
            // more transparent aliases without reconstructing names.
            if let Some(owner_target) = alias_ids
                .get(&token.text)
                .copied()
                .or_else(|| enum_ids.get(&token.text).copied())
            {
                let owner_reference = ExtendedSymbolReference {
                    span:         token.span,
                    target:       owner_target,
                    kind:         ExtendedReferenceKind::TypeUse,
                    conservative: false,
                };
                if seen_references.insert((
                    owner_reference.span,
                    owner_target,
                    owner_reference.kind,
                )) {
                    result.references.push(owner_reference);
                }
            }
            let reference = ExtendedSymbolReference {
                span: value.span,
                target,
                kind: ExtendedReferenceKind::EnumVariantUse,
                conservative: false,
            };
            if seen_references.insert((reference.span, target, reference.kind)) {
                result.references.push(reference);
            }
            continue;
        }

        // Do not classify declaration identifiers as uses.  A qualified owner
        // is itself a compiler-owned type reference; retaining it lets IDE
        // consumers resolve `Alias::Variant` without reconstructing the
        // alias graph from source text. The final segment was dealt with
        // above.
        if tokens
            .get(position + 1)
            .is_some_and(|next| next.kind == TokenKind::Colon)
            && let Some(owner) = enum_owner_name(&token.text, index)
            && let Some(target) = alias_ids
                .get(&token.text)
                .copied()
                .or_else(|| enum_ids.get(&owner).copied())
        {
            let reference = ExtendedSymbolReference {
                span: token.span,
                target,
                kind: ExtendedReferenceKind::TypeUse,
                conservative: false,
            };
            if seen_references.insert((reference.span, target, reference.kind)) {
                result.references.push(reference);
            }
        }
        if declaration_spans.contains(&token.span)
            || tokens
                .get(position.checked_sub(1).unwrap_or(position))
                .is_some_and(|previous| previous.kind == TokenKind::Colon)
            || tokens
                .get(position + 1)
                .is_some_and(|next| next.kind == TokenKind::Colon)
        {
            continue;
        }

        // An authored type occurrence (function return/parameter, local,
        // field, or another alias target) resolves to the exact declaration
        // identity.  The target lookup is compiler-owned rather than a
        // nwlsp-side string match.
        if let Some(target) = enum_ids
            .get(&token.text)
            .copied()
            .or_else(|| alias_ids.get(&token.text).copied())
            && authored_type_position(tokens, position)
        {
            let reference = ExtendedSymbolReference {
                span: token.span,
                target,
                kind: ExtendedReferenceKind::TypeUse,
                conservative: false,
            };
            if seen_references.insert((reference.span, target, reference.kind)) {
                result.references.push(reference);
            }
        }

        let Some(candidates) = variant_candidates.get(&token.text) else {
            continue;
        };
        if candidates.len() == 1
            && let Some(target) = candidates.first().map(|(_, target)| *target)
        {
            let reference = ExtendedSymbolReference {
                span: token.span,
                target,
                kind: ExtendedReferenceKind::EnumVariantUse,
                conservative: false,
            };
            if seen_references.insert((reference.span, target, reference.kind)) {
                result.references.push(reference);
            }
        } else if let Some(owner) = expected_enum_owner(tokens, position, index)
            && let Some((_, target)) = candidates.iter().find(|(candidate, _)| candidate == &owner)
        {
            let reference = ExtendedSymbolReference {
                span:         token.span,
                target:       *target,
                kind:         ExtendedReferenceKind::EnumVariantUse,
                conservative: false,
            };
            if seen_references.insert((reference.span, *target, reference.kind)) {
                result.references.push(reference);
            }
        }
    }

    // Bang macro invocations are resolved against the exact declaration path
    // registered by the macro authority.  Unknown/ambiguous paths are left
    // unresolved instead of producing a guessed target.
    for (path, span) in macro_invocations(tokens) {
        if is_cancelled(cancellation) {
            return None;
        }
        let Some(ids) = macro_ids.get(&path) else {
            continue;
        };
        let Some(target) = ids.first().copied().filter(|_| ids.len() == 1) else {
            continue;
        };
        let reference = ExtendedSymbolReference {
            span,
            target,
            kind: ExtendedReferenceKind::MacroInvocation,
            conservative: false,
        };
        if seen_references.insert((span, target, reference.kind)) {
            result.references.push(reference);
        }
    }

    result.definitions.sort_by_key(|definition| {
        (
            definition.span.source_id,
            definition.span.start,
            definition.span.end,
            definition.id.kind,
        )
    });
    result.references.sort_by_key(|reference| {
        (
            reference.span.source_id,
            reference.span.start,
            reference.span.end,
            reference.target.kind,
            reference.target.span.source_id,
            reference.target.span.start,
            reference.target.span.end,
        )
    });
    Some(result)
}

fn is_cancelled(cancellation: Option<&CancellationToken>) -> bool {
    cancellation.is_some_and(CancellationToken::is_cancelled)
}

fn enum_owner_name(name: &str, index: &ExtendedIndex) -> Option<String> {
    if index.enums.contains_key(name) {
        return Some(name.to_string());
    }
    let mut current = name.to_string();
    let mut seen = BTreeSet::new();
    while seen.insert(current.clone()) {
        let alias = index.aliases.get(&current)?;
        let target = alias.target.first()?.text.clone();
        if index.enums.contains_key(&target) {
            return Some(target);
        }
        current = target;
    }
    None
}

fn authored_type_position(tokens: &[Token], position: usize) -> bool {
    let previous = position.checked_sub(1).and_then(|index| tokens.get(index));
    let next = tokens.get(position + 1);
    // `Type name`, including a function return type and a field/local
    // declaration.  A qualified enum owner (`Type::Value`) is handled as a
    // variant use, not as an authored type declaration.
    next.is_some_and(|next| next.kind == TokenKind::Identifier)
        && !previous.is_some_and(|token| token.kind == TokenKind::Colon)
        || previous.is_some_and(|token| {
            matches!(token.kind, TokenKind::Keyword(Keyword::Return)) || token.text == "return"
        })
}

fn expected_enum_owner(tokens: &[Token], position: usize, index: &ExtendedIndex) -> Option<String> {
    if let Some(owner) = match_pattern_owner(tokens, position, index) {
        return Some(owner);
    }
    if let Some(owner) = function_argument_owner(tokens, position, index) {
        return Some(owner);
    }
    let variables = enum_variables(tokens, index);
    let mut cursor = position;
    while cursor > 0 {
        cursor -= 1;
        let token = tokens.get(cursor)?;
        if token.kind == TokenKind::Assign
            && let Some(lhs) = cursor.checked_sub(1).and_then(|index| tokens.get(index))
            && let Some(owner) = variables.get(&lhs.text)
        {
            return Some(owner.clone());
        }
        if token.text == "return" {
            return function_return_owner_at(tokens, cursor, index);
        }
        if matches!(
            token.kind,
            TokenKind::Semicolon | TokenKind::LeftBrace | TokenKind::RightBrace
        ) {
            break;
        }
    }
    None
}

fn match_pattern_owner(tokens: &[Token], position: usize, index: &ExtendedIndex) -> Option<String> {
    let variables = enum_variables(tokens, index);
    for cursor in (0..position).rev() {
        let Some(token) = tokens.get(cursor) else {
            continue;
        };
        if !is_word(token, "match") {
            continue;
        }
        let open = find_match_open(tokens, cursor + 1)?;
        let close = matching(tokens, open, TokenKind::LeftBrace, TokenKind::RightBrace)?;
        if position <= open || position >= close {
            continue;
        }
        let scrutinee = tokens.get(cursor + 1..open)?;
        return scrutinee
            .iter()
            .find_map(|token| variables.get(&token.text).cloned())
            .or_else(|| qualified_enum_owner(scrutinee, index));
    }
    None
}

fn function_argument_owner(
    tokens: &[Token],
    position: usize,
    index: &ExtendedIndex,
) -> Option<String> {
    let functions = enum_function_parameters(tokens, index);
    let mut depth = 0_usize;
    let mut open = None;
    for cursor in (0..position).rev() {
        let Some(token) = tokens.get(cursor) else {
            continue;
        };
        match token.kind {
            TokenKind::RightParen => depth = depth.saturating_add(1),
            TokenKind::LeftParen if depth == 0 => {
                open = Some(cursor);
                break;
            }
            TokenKind::LeftParen => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    let open = open?;
    let function = tokens.get(open.checked_sub(1)?)?;
    if function.kind != TokenKind::Identifier {
        return None;
    }
    let parameters = functions.get(&function.text)?;
    let mut argument = 0_usize;
    let mut nested = 0_usize;
    for token in tokens.get(open + 1..position)? {
        match token.kind {
            TokenKind::LeftParen | TokenKind::LeftBrace => nested += 1,
            TokenKind::RightParen | TokenKind::RightBrace => nested = nested.saturating_sub(1),
            TokenKind::Comma if nested == 0 => argument += 1,
            _ => {}
        }
    }
    parameters.get(argument).cloned().flatten()
}

fn function_return_owner_at(
    tokens: &[Token],
    position: usize,
    index: &ExtendedIndex,
) -> Option<String> {
    for cursor in (0..position).rev() {
        let (Some(return_type), Some(name), Some(open)) = (
            tokens.get(cursor),
            tokens.get(cursor + 1),
            tokens.get(cursor + 2),
        ) else {
            continue;
        };
        if return_type.kind != TokenKind::Identifier
            || name.kind != TokenKind::Identifier
            || open.kind != TokenKind::LeftParen
        {
            continue;
        }
        let Some(owner) = enum_owner_name(&return_type.text, index) else {
            continue;
        };
        let Some(close) = matching(
            tokens,
            cursor + 2,
            TokenKind::LeftParen,
            TokenKind::RightParen,
        ) else {
            continue;
        };
        if tokens
            .get(close + 1)
            .is_some_and(|token| token.kind == TokenKind::LeftBrace)
        {
            let Some(body_end) = matching(
                tokens,
                close + 1,
                TokenKind::LeftBrace,
                TokenKind::RightBrace,
            ) else {
                continue;
            };
            if position > close && position < body_end {
                return Some(owner);
            }
        }
    }
    None
}

fn macro_invocations(tokens: &[Token]) -> Vec<(String, Span)> {
    let mut output = Vec::new();
    let mut position = 0;
    while position + 1 < tokens.len() {
        let Some(token) = tokens.get(position) else {
            break;
        };
        if token.kind != TokenKind::Identifier {
            position += 1;
            continue;
        }
        let start = position;
        let mut cursor = position + 1;
        while matches!(
            (tokens.get(cursor), tokens.get(cursor + 1)),
            (Some(first), Some(second))
                if first.kind == TokenKind::Colon && second.kind == TokenKind::Colon
        ) {
            if tokens
                .get(cursor + 2)
                .is_none_or(|token| token.kind != TokenKind::Identifier)
            {
                break;
            }
            cursor += 2;
            cursor += 1;
        }
        if tokens
            .get(cursor)
            .is_none_or(|token| token.kind != TokenKind::BooleanNot)
        {
            position += 1;
            continue;
        }
        let Some(open) = tokens.get(cursor + 1) else {
            break;
        };
        let (left, right) = match open.kind {
            TokenKind::LeftParen => (TokenKind::LeftParen, TokenKind::RightParen),
            TokenKind::LeftSquareBracket => {
                (TokenKind::LeftSquareBracket, TokenKind::RightSquareBracket)
            }
            TokenKind::LeftBrace => (TokenKind::LeftBrace, TokenKind::RightBrace),
            _ => {
                position += 1;
                continue;
            }
        };
        let Some(close) = matching(tokens, cursor + 1, left, right) else {
            position += 1;
            continue;
        };
        let path = tokens
            .get(start..cursor)
            .unwrap_or_default()
            .iter()
            .filter(|token| token.kind == TokenKind::Identifier)
            .map(|token| token.text.as_str())
            .collect::<Vec<_>>()
            .join("::");
        let Some(callable) = cursor.checked_sub(1).and_then(|index| tokens.get(index)) else {
            position = close + 1;
            continue;
        };
        output.push((
            path,
            // References anchor the callable identifier itself.  The full
            // invocation range remains recoverable from the token stream and
            // is not used as a rename edit span.
            callable.span,
        ));
        position = close + 1;
    }
    output
}

fn resolve_extended_type(name: &str, index: &ExtendedIndex) -> ExtendedType {
    if index.enums.contains_key(name) {
        return ExtendedType::Enum(name.to_string());
    }
    let mut current = name.to_string();
    let mut seen = BTreeSet::new();
    while seen.insert(current.clone()) {
        let Some(alias) = index.aliases.get(&current) else {
            return match current.as_str() {
                "int" => ExtendedType::Int,
                "float" => ExtendedType::Float,
                "string" => ExtendedType::String,
                name if is_vanilla_native_type_name(name) => ExtendedType::Vanilla(current.clone()),
                other => ExtendedType::Unknown(other.to_string()),
            };
        };
        if alias
            .target
            .first()
            .is_some_and(|token| token.kind == TokenKind::Keyword(Keyword::Struct))
            && let Some(struct_name) = alias
                .target
                .get(1)
                .filter(|token| token.kind == TokenKind::Identifier)
        {
            return ExtendedType::Struct(struct_name.text.clone());
        }
        if let Some(target) = alias.target.first() {
            let scalar = match target.kind {
                TokenKind::Keyword(Keyword::Int) => Some(ExtendedType::Int),
                TokenKind::Keyword(Keyword::Float) => Some(ExtendedType::Float),
                TokenKind::Keyword(Keyword::String) => Some(ExtendedType::String),
                TokenKind::Keyword(Keyword::Object) => {
                    Some(ExtendedType::Vanilla("object".to_string()))
                }
                TokenKind::Keyword(Keyword::Vector) => {
                    Some(ExtendedType::Vanilla("vector".to_string()))
                }
                TokenKind::Keyword(Keyword::Action) => {
                    Some(ExtendedType::Vanilla("action".to_string()))
                }
                TokenKind::Keyword(Keyword::Void) => {
                    Some(ExtendedType::Vanilla("void".to_string()))
                }
                _ => None,
            };
            if let Some(scalar) = scalar {
                return scalar;
            }
        }
        let Some(target) = alias
            .target
            .first()
            .filter(|token| token.kind == TokenKind::Identifier)
            .map(|token| token.text.clone())
        else {
            return ExtendedType::Unknown(current);
        };
        if index.enums.contains_key(&target) {
            return ExtendedType::Enum(target);
        }
        if is_vanilla_native_type_name(&target) {
            return ExtendedType::Vanilla(target);
        }
        // Preserve an unresolved alias in the language model.  It is useful
        // to editor clients (and keeps the alias boundary visible) even when
        // the strict backend will later report the unknown target.
        if !index.aliases.contains_key(&target) && !index.enums.contains_key(&target) {
            return ExtendedType::Alias(target);
        }
        current = target;
    }
    ExtendedType::Unknown(current)
}

fn resolve_alias_target(tokens: &[Token], index: &ExtendedIndex) -> Option<ExtendedType> {
    let first = tokens.first()?;
    match first.kind {
        TokenKind::Keyword(Keyword::Int) if tokens.len() == 1 => Some(ExtendedType::Int),
        TokenKind::Keyword(Keyword::Float) if tokens.len() == 1 => Some(ExtendedType::Float),
        TokenKind::Keyword(Keyword::String) if tokens.len() == 1 => Some(ExtendedType::String),
        TokenKind::Keyword(Keyword::Object) if tokens.len() == 1 => {
            Some(ExtendedType::Vanilla("object".to_string()))
        }
        TokenKind::Keyword(Keyword::Vector) if tokens.len() == 1 => {
            Some(ExtendedType::Vanilla("vector".to_string()))
        }
        TokenKind::Keyword(Keyword::Action) if tokens.len() == 1 => {
            Some(ExtendedType::Vanilla("action".to_string()))
        }
        TokenKind::Keyword(Keyword::Void) if tokens.len() == 1 => {
            Some(ExtendedType::Vanilla("void".to_string()))
        }
        TokenKind::Keyword(Keyword::Struct) if tokens.len() == 2 => tokens
            .get(1)
            .filter(|token| token.kind == TokenKind::Identifier)
            .map(|token| ExtendedType::Struct(token.text.clone())),
        TokenKind::Identifier if tokens.len() == 1 => {
            Some(resolve_extended_type(&first.text, index))
        }
        _ => None,
    }
}

fn parse_enum(
    tokens: &[Token],
    start: usize,
    constants: &BTreeMap<String, i32>,
    float_constants: &BTreeMap<String, f32>,
    string_constants: &BTreeMap<String, String>,
) -> Result<(usize, ExtendedEnum), ExtendedDiagnostic> {
    let Some(enum_token) = tokens.get(start) else {
        return Err(ExtendedDiagnostic {
            code:    LanguageExtensionDiagnosticCode::InvalidEnumDeclaration,
            span:    Span::new(nwscript::SourceId::new(0), 0, 0),
            message: "enum token is outside the source token stream".to_string(),
        });
    };
    let name = tokens
        .get(start + 1)
        .filter(|token| token.kind == TokenKind::Identifier)
        .ok_or_else(|| {
            diagnostic(
                enum_token,
                LanguageExtensionDiagnosticCode::InvalidEnumDeclaration,
                "expected enum name",
            )
        })?;
    let mut cursor = start + 2;
    let backing = if tokens
        .get(cursor)
        .is_some_and(|token| token.kind == TokenKind::Colon)
    {
        let token = tokens.get(cursor + 1).ok_or_else(|| {
            diagnostic(
                enum_token,
                LanguageExtensionDiagnosticCode::InvalidEnumBackingType,
                "expected enum backing type",
            )
        })?;
        cursor += 2;
        match token.kind {
            TokenKind::Keyword(Keyword::Int) => ExtendedBacking::Int,
            TokenKind::Keyword(Keyword::Float) => ExtendedBacking::Float,
            TokenKind::Keyword(Keyword::String) => ExtendedBacking::String,
            _ => {
                return Err(diagnostic(
                    token,
                    LanguageExtensionDiagnosticCode::InvalidEnumBackingType,
                    "enum backing type must be int, float, or string",
                ))
            }
        }
    } else {
        ExtendedBacking::Int
    };
    let open = cursor;
    let close =
        matching(tokens, open, TokenKind::LeftBrace, TokenKind::RightBrace).ok_or_else(|| {
            diagnostic(
                enum_token,
                LanguageExtensionDiagnosticCode::InvalidEnumDeclaration,
                "enum is missing its closing brace",
            )
        })?;
    let mut variants = Vec::new();
    let mut known_values = constants.clone();
    let mut next_int = 0_i32;
    let mut default = 0_usize;
    let mut default_seen = false;
    let mut seen_names = BTreeSet::new();
    let mut seen_values = BTreeSet::new();
    for piece in split_top_level(
        tokens.get(open + 1..close).unwrap_or_default(),
        TokenKind::Comma,
    ) {
        let mut cursor = 0;
        let mut aliases = Vec::new();
        while piece
            .get(cursor)
            .is_some_and(|token| token.kind == TokenKind::Hash)
        {
            let Some(attribute) = piece.get(cursor) else {
                break;
            };
            let Some(end) = attribute_end(&piece, cursor) else {
                return Err(diagnostic(
                    attribute,
                    LanguageExtensionDiagnosticCode::InvalidEnumDeclaration,
                    "unterminated enum attribute",
                ));
            };
            let body = piece
                .get(cursor + 2..end.saturating_sub(1))
                .unwrap_or_default();
            if body.first().is_some_and(|token| token.text == "alias")
                && let Some(name) = body
                    .iter()
                    .find(|token| token.kind == TokenKind::Identifier && token.text != "alias")
            {
                aliases.push((name.text.clone(), name.span));
            }
            cursor = end;
        }
        let Some(variant) = piece
            .get(cursor)
            .filter(|token| token.kind == TokenKind::Identifier)
        else {
            continue;
        };
        if !seen_names.insert(variant.text.clone()) {
            return Err(diagnostic(
                variant,
                LanguageExtensionDiagnosticCode::DuplicateEnumDefinition,
                format!("enum variant {} is declared more than once", variant.text),
            ));
        }
        let assignment = piece
            .iter()
            .position(|token| token.kind == TokenKind::Assign);
        let explicit_value = assignment.is_some();
        let explicit_tokens = assignment.and_then(|offset| piece.get(offset + 1..));
        let is_default = piece
            .get(..cursor)
            .unwrap_or_default()
            .iter()
            .any(|token| token.text == "default");
        if is_default {
            if default_seen {
                return Err(diagnostic(
                    variant,
                    LanguageExtensionDiagnosticCode::MultipleEnumDefaults,
                    "an enum can have at most one #[default] variant",
                ));
            }
            default_seen = true;
            default = variants.len();
        }
        let discriminant = match backing {
            ExtendedBacking::Int => {
                let value = explicit_tokens
                    .map(|tokens| eval_integer(tokens, &known_values))
                    .unwrap_or(Some(next_int))
                    .ok_or_else(|| {
                        diagnostic(
                            variant,
                            LanguageExtensionDiagnosticCode::InvalidEnumDiscriminant,
                            "integer enum discriminants must be constant integer expressions",
                        )
                    })?;
                next_int = value.checked_add(1).ok_or_else(|| {
                    diagnostic(
                        variant,
                        LanguageExtensionDiagnosticCode::InvalidEnumDiscriminant,
                        "integer enum discriminant overflows i32",
                    )
                })?;
                ExtendedDiscriminant::Int(value)
            }
            ExtendedBacking::Float => {
                let tokens = explicit_tokens.ok_or_else(|| {
                    diagnostic(
                        variant,
                        LanguageExtensionDiagnosticCode::InvalidEnumDiscriminant,
                        "float enum variants require explicit finite values",
                    )
                })?;
                let value = eval_float_with_constants(tokens, float_constants, constants)
                    .ok_or_else(|| {
                        diagnostic(
                            variant,
                            LanguageExtensionDiagnosticCode::InvalidEnumDiscriminant,
                            "float enum discriminants must be finite constant values",
                        )
                    })?;
                if !value.is_finite() {
                    return Err(diagnostic(
                        variant,
                        LanguageExtensionDiagnosticCode::InvalidEnumDiscriminant,
                        "float enum discriminants must be finite",
                    ));
                }
                ExtendedDiscriminant::Float(value)
            }
            ExtendedBacking::String => {
                let tokens = explicit_tokens.ok_or_else(|| {
                    diagnostic(
                        variant,
                        LanguageExtensionDiagnosticCode::InvalidEnumDiscriminant,
                        "string enum variants require explicit values",
                    )
                })?;
                let value = eval_string(tokens, string_constants).ok_or_else(|| {
                    diagnostic(
                        variant,
                        LanguageExtensionDiagnosticCode::InvalidEnumDiscriminant,
                        "string enum discriminants must be constant strings",
                    )
                })?;
                ExtendedDiscriminant::String(value)
            }
        };
        let value_key = match &discriminant {
            ExtendedDiscriminant::Int(value) => format!("i:{value}"),
            ExtendedDiscriminant::Float(value) => {
                let bits = if *value == 0.0 { 0 } else { value.to_bits() };
                format!("f:{bits:08x}")
            }
            ExtendedDiscriminant::String(value) => format!("s:{value}"),
        };
        if !seen_values.insert(value_key) {
            return Err(diagnostic(
                variant,
                LanguageExtensionDiagnosticCode::DuplicateEnumDefinition,
                "enum variants cannot have duplicate values",
            ));
        }
        if let ExtendedDiscriminant::Int(value) = &discriminant {
            known_values.insert(variant.text.clone(), *value);
        }
        let end = piece
            .last()
            .map_or(variant.span.end, |token| token.span.end);
        variants.push(ExtendedVariant {
            name: variant.text.clone(),
            name_span: variant.span,
            span: Span::new(
                variant.span.source_id,
                piece
                    .first()
                    .map_or(variant.span.start, |token| token.span.start),
                end,
            ),
            aliases,
            explicit_value,
            value: match discriminant {
                ExtendedDiscriminant::Int(value) => Some(value),
                _ => None,
            },
            discriminant,
            is_default,
        });
    }
    if variants.is_empty() {
        return Err(diagnostic(
            enum_token,
            LanguageExtensionDiagnosticCode::InvalidEnumDeclaration,
            "enum must contain a variant",
        ));
    }
    let mut next = close + 1;
    if tokens
        .get(next)
        .is_some_and(|token| token.kind == TokenKind::Semicolon)
    {
        next += 1;
    }
    Ok((
        next,
        ExtendedEnum {
            name: name.text.clone(),
            name_span: name.span,
            span: Span::new(
                enum_token.span.source_id,
                enum_token.span.start,
                tokens
                    .get(next.saturating_sub(1))
                    .map_or(enum_token.span.end, |token| token.span.end),
            ),
            backing,
            variants,
            default,
        },
    ))
}

fn source_type_name(tokens: &[Token]) -> Option<String> {
    let first = tokens.first()?;
    match first.kind {
        TokenKind::Identifier => (tokens.len() == 1).then(|| first.text.clone()),
        TokenKind::Keyword(Keyword::Int) => (tokens.len() == 1).then(|| "int".to_string()),
        TokenKind::Keyword(Keyword::Float) => (tokens.len() == 1).then(|| "float".to_string()),
        TokenKind::Keyword(Keyword::String) => (tokens.len() == 1).then(|| "string".to_string()),
        TokenKind::Keyword(Keyword::Void) => (tokens.len() == 1).then(|| "void".to_string()),
        TokenKind::Keyword(Keyword::Object) => (tokens.len() == 1).then(|| "object".to_string()),
        TokenKind::Keyword(Keyword::Vector) => (tokens.len() == 1).then(|| "vector".to_string()),
        TokenKind::Keyword(Keyword::Action) => (tokens.len() == 1).then(|| "action".to_string()),
        TokenKind::Keyword(Keyword::Struct) => tokens
            .get(1)
            .filter(|token| token.kind == TokenKind::Identifier)
            .filter(|_| tokens.len() == 2)
            .map(|token| format!("struct {}", token.text)),
        _ => None,
    }
}

/// Names recognized by the vanilla compiler as builtin scalar or engine
/// structure types. Engine structures are identifiers because their exact set
/// is supplied by the installed language specification, but these are the
/// canonical NWScript names shipped by the runtime and therefore valid
/// transparent alias targets.
fn is_vanilla_native_type_name(name: &str) -> bool {
    matches!(
        name,
        "int"
            | "float"
            | "string"
            | "object"
            | "void"
            | "action"
            | "vector"
            | "effect"
            | "event"
            | "location"
            | "talent"
            | "itemproperty"
            | "sqlquery"
            | "cassowary"
            | "json"
    )
}

fn validate_alias_targets(
    tokens: &[Token],
    index: &ExtendedIndex,
) -> Result<(), ExtendedDiagnostic> {
    let struct_names = tokens
        .windows(2)
        .filter_map(|window| {
            let [keyword, name] = window else { return None };
            (keyword.kind == TokenKind::Keyword(Keyword::Struct)
                && name.kind == TokenKind::Identifier)
                .then(|| name.text.clone())
        })
        .collect::<BTreeSet<_>>();
    for alias in index.aliases.values() {
        let Some(target) = source_type_name(&alias.target) else {
            return Err(ExtendedDiagnostic {
                code:    LanguageExtensionDiagnosticCode::InvalidTypeAlias,
                span:    alias.span,
                message: format!("type alias {} has a malformed target", alias.name),
            });
        };
        let valid = match target.as_str() {
            target if is_vanilla_native_type_name(target) => true,
            target if target.starts_with("struct ") => {
                struct_names.contains(target.trim_start_matches("struct "))
            }
            target => index.enums.contains_key(target) || index.aliases.contains_key(target),
        };
        if !valid {
            return Err(ExtendedDiagnostic {
                code:    LanguageExtensionDiagnosticCode::InvalidTypeAlias,
                span:    alias.span,
                message: format!(
                    "type alias {} refers to unknown type {}",
                    alias.name, target
                ),
            });
        }
    }
    Ok(())
}

fn validate_alias_cycles(index: &ExtendedIndex) -> Result<(), ExtendedDiagnostic> {
    for alias in index.aliases.values() {
        let mut current = alias.name.clone();
        let mut seen = BTreeSet::new();
        loop {
            if !seen.insert(current.clone()) {
                return Err(ExtendedDiagnostic {
                    code:    LanguageExtensionDiagnosticCode::InvalidTypeAlias,
                    span:    alias.span,
                    message: format!("type alias cycle involving {}", alias.name),
                });
            }
            let Some(next) = index.aliases.get(&current) else {
                break
            };
            let Some(target) = next
                .target
                .first()
                .filter(|token| token.kind == TokenKind::Identifier)
            else {
                break
            };
            current = target.text.clone();
        }
    }
    Ok(())
}

fn resolve_enum_type(name: &str, index: &ExtendedIndex) -> Option<String> {
    if index.enums.contains_key(name) {
        return Some(name.to_string());
    }
    let mut current = name.to_string();
    let mut seen = BTreeSet::new();
    while seen.insert(current.clone()) {
        let alias = index.aliases.get(&current)?;
        let target = alias
            .target
            .first()
            .filter(|token| token.kind == TokenKind::Identifier)?
            .text
            .clone();
        if index.enums.contains_key(&target) {
            return Some(target);
        }
        current = target;
    }
    None
}

fn enum_variables(tokens: &[Token], index: &ExtendedIndex) -> BTreeMap<String, String> {
    let mut variables = BTreeMap::new();
    let mut ambiguous = BTreeSet::new();
    for (position, window) in tokens.windows(2).enumerate() {
        let [type_token, name_token] = window else {
            continue;
        };
        if type_token.kind != TokenKind::Identifier || name_token.kind != TokenKind::Identifier {
            continue;
        }
        if tokens
            .get(position + 2)
            .is_some_and(|token| token.kind == TokenKind::LeftParen)
        {
            // `State make(...)` is a function declaration, not a variable
            // binding.  Return types are indexed separately below.
            continue;
        }
        if let Some(owner) = resolve_enum_type(&type_token.text, index) {
            if ambiguous.contains(&name_token.text) {
                continue;
            }
            match variables.get(&name_token.text) {
                Some(existing) if existing != &owner => {
                    // A bare field/local name is ambiguous when it is reused
                    // by different lexical declarations.  Field-aware
                    // validation below resolves qualified accesses instead
                    // of letting this global fallback misclassify them.
                    variables.remove(&name_token.text);
                    ambiguous.insert(name_token.text.clone());
                }
                Some(_) => {}
                None => {
                    variables.insert(name_token.text.clone(), owner);
                }
            }
        }
    }
    variables
}

/// Resolve enum-typed struct fields by `(struct type, field name)`. Keeping the
/// receiver type in the key prevents repeated field names from leaking through
/// the global local-variable fallback map.
fn enum_field_types(tokens: &[Token], index: &ExtendedIndex) -> BTreeMap<(String, String), String> {
    let mut fields = BTreeMap::new();
    let mut ambiguous = BTreeSet::new();
    let mut cursor = 0;
    while cursor + 2 < tokens.len() {
        if !is_struct_token(tokens.get(cursor))
            || tokens
                .get(cursor + 1)
                .is_none_or(|token| token.kind != TokenKind::Identifier)
            || tokens
                .get(cursor + 2)
                .is_none_or(|token| token.kind != TokenKind::LeftBrace)
        {
            cursor += 1;
            continue;
        }
        let Some(struct_name) = tokens.get(cursor + 1).map(|token| token.text.clone()) else {
            cursor += 1;
            continue;
        };
        let Some(close) = matching(
            tokens,
            cursor + 2,
            TokenKind::LeftBrace,
            TokenKind::RightBrace,
        ) else {
            break;
        };
        for field in split_top_level(
            tokens.get(cursor + 3..close).unwrap_or_default(),
            TokenKind::Semicolon,
        ) {
            let field = trim_tokens(&field);
            let Some(type_token) = field.first() else {
                continue;
            };
            let Some(owner) = (type_token.kind == TokenKind::Identifier)
                .then(|| resolve_enum_type(&type_token.text, index))
                .flatten()
            else {
                continue;
            };
            let mut saw_initializer = false;
            for name in field.iter().skip(1).filter(|token| {
                if token.kind == TokenKind::Assign {
                    saw_initializer = true;
                    return false;
                }
                token.kind == TokenKind::Identifier && !saw_initializer
            }) {
                let key = (struct_name.clone(), name.text.clone());
                if ambiguous.contains(&key) {
                    continue;
                }
                match fields.get(&key) {
                    Some(existing) if existing != &owner => {
                        fields.remove(&key);
                        ambiguous.insert(key);
                    }
                    Some(_) => {}
                    None => {
                        fields.insert(key, owner.clone());
                    }
                }
            }
        }
        cursor = close + 1;
    }
    fields
}

fn enum_struct_variables(tokens: &[Token]) -> BTreeMap<String, String> {
    let mut variables = BTreeMap::new();
    for window in tokens.windows(3) {
        let [keyword, structure, variable] = window else {
            continue;
        };
        if is_struct_token(Some(keyword))
            && structure.kind == TokenKind::Identifier
            && variable.kind == TokenKind::Identifier
        {
            variables.insert(variable.text.clone(), structure.text.clone());
        }
    }
    variables
}

fn is_struct_token(token: Option<&Token>) -> bool {
    token.is_some_and(|token| {
        token.kind == TokenKind::Keyword(Keyword::Struct) || token.text == "struct"
    })
}

fn enum_field_owner_at(
    tokens: &[Token],
    position: usize,
    fields: &BTreeMap<(String, String), String>,
    struct_variables: &BTreeMap<String, String>,
) -> Option<String> {
    let receiver = tokens.get(position.checked_sub(2)?)?;
    let access = tokens.get(position.checked_sub(1)?)?;
    let field = tokens.get(position)?;
    if receiver.kind != TokenKind::Identifier
        || access.kind != TokenKind::StructurePartSpecify
        || field.kind != TokenKind::Identifier
    {
        return None;
    }
    let structure = struct_variables.get(&receiver.text)?;
    fields
        .get(&(structure.clone(), field.text.clone()))
        .cloned()
}

fn enum_field_owner_in_slice(
    tokens: &[Token],
    fields: &BTreeMap<(String, String), String>,
    struct_variables: &BTreeMap<String, String>,
) -> Option<String> {
    let [receiver, access, field, ..] = tokens else {
        return None;
    };
    if receiver.kind != TokenKind::Identifier
        || access.kind != TokenKind::StructurePartSpecify
        || field.kind != TokenKind::Identifier
    {
        return None;
    }
    let structure = struct_variables.get(&receiver.text)?;
    fields
        .get(&(structure.clone(), field.text.clone()))
        .cloned()
}

fn validate_enum_operations(
    tokens: &[Token],
    index: &ExtendedIndex,
) -> Result<(), ExtendedDiagnostic> {
    let variables = enum_variables(tokens, index);
    let enum_aliases = enum_compatibility_aliases(index);
    let functions = enum_function_parameters(tokens, index);
    let returns = enum_function_returns(tokens, index);
    let field_types = enum_field_types(tokens, index);
    let struct_variables = enum_struct_variables(tokens);
    // A scalar literal/variable cannot implicitly satisfy a strong enum
    // parameter.  Explicit `Enum(value, fallback)` conversions and declared
    // variants/compatibility aliases remain valid.
    for (position, token) in tokens.iter().enumerate() {
        if token.kind != TokenKind::Identifier
            || !functions.contains_key(&token.text)
            || tokens
                .get(position + 1)
                .is_none_or(|candidate| candidate.kind != TokenKind::LeftParen)
        {
            continue;
        }
        let Some(close) = matching(
            tokens,
            position + 1,
            TokenKind::LeftParen,
            TokenKind::RightParen,
        ) else {
            continue;
        };
        let arguments = split_top_level(
            tokens.get(position + 2..close).unwrap_or_default(),
            TokenKind::Comma,
        );
        let Some(parameters) = functions.get(&token.text) else {
            continue;
        };
        if arguments.iter().any(|argument| {
            let Some([type_token, name_token, ..]) = argument.get(..) else {
                return false;
            };
            argument.len() >= 2
                && type_token.kind == TokenKind::Identifier
                && name_token.kind == TokenKind::Identifier
                && resolve_enum_type(&type_token.text, index).is_some()
        }) {
            // Function declaration, not a call site.
            continue;
        }
        for (argument, expected) in arguments.iter().zip(parameters) {
            let Some(expected) = expected else { continue };
            let field_owner = enum_field_owner_in_slice(argument, &field_types, &struct_variables);
            if field_owner.as_deref() != Some(expected)
                && !enum_argument_compatible(
                    argument,
                    expected,
                    &variables,
                    &enum_aliases,
                    &returns,
                    index,
                )
            {
                return Err(diagnostic(
                    argument.first().unwrap_or(token),
                    LanguageExtensionDiagnosticCode::InvalidEnumOperation,
                    format!("an explicit conversion is required for enum parameter {expected}"),
                ));
            }
        }
    }
    // Enum-typed declarations also require an explicit conversion or a value
    // from the same enum.  This catches `State value = 0` before scalarization.
    for (position, token) in tokens.iter().enumerate() {
        let Some(owner) = resolve_enum_type(token.text.as_str(), index)
            .filter(|_| token.kind == TokenKind::Identifier)
        else {
            continue;
        };
        let Some(name) = tokens
            .get(position + 1)
            .filter(|candidate| candidate.kind == TokenKind::Identifier)
        else {
            continue;
        };
        if tokens
            .get(position + 2)
            .is_none_or(|candidate| candidate.kind != TokenKind::Assign)
        {
            continue;
        }
        let expression_end = tokens
            .iter()
            .enumerate()
            .skip(position + 3)
            .find(|(_, candidate)| candidate.kind == TokenKind::Semicolon)
            .map_or(tokens.len(), |(index, _)| index);
        let expression = tokens.get(position + 3..expression_end).unwrap_or_default();
        if !enum_argument_compatible(
            expression,
            &owner,
            &variables,
            &enum_aliases,
            &returns,
            index,
        ) {
            return Err(diagnostic(
                name,
                LanguageExtensionDiagnosticCode::InvalidEnumOperation,
                format!("an explicit conversion is required for enum {owner}"),
            ));
        }
    }
    for (position, token) in tokens.iter().enumerate() {
        if token.kind != TokenKind::Identifier {
            continue;
        }
        if let Some(owner) = variables.get(&token.text) {
            let arithmetic = |candidate: Option<&Token>| {
                candidate.is_some_and(|candidate| {
                    matches!(
                        candidate.kind,
                        TokenKind::Plus
                            | TokenKind::Minus
                            | TokenKind::Multiply
                            | TokenKind::Divide
                            | TokenKind::Modulus
                            | TokenKind::LessThan
                            | TokenKind::LessEqual
                            | TokenKind::GreaterThan
                            | TokenKind::GreaterEqual
                    )
                })
            };
            if arithmetic(tokens.get(position + 1))
                || arithmetic(position.checked_sub(1).and_then(|i| tokens.get(i)))
            {
                return Err(diagnostic(
                    token,
                    LanguageExtensionDiagnosticCode::InvalidEnumOperation,
                    format!("enum value {owner} cannot participate in arithmetic or ordering"),
                ));
            }
            if tokens
                .get(position + 1)
                .is_some_and(|candidate| candidate.kind == TokenKind::Assign)
            {
                let expression_end = statement_end(tokens, position + 2).unwrap_or(tokens.len());
                let rhs = tokens.get(position + 2..expression_end).unwrap_or_default();
                if !enum_argument_compatible(rhs, owner, &variables, &enum_aliases, &returns, index)
                {
                    return Err(diagnostic(
                        token,
                        LanguageExtensionDiagnosticCode::InvalidEnumOperation,
                        format!("an explicit conversion is required for enum {owner}"),
                    ));
                }
            }
        }
    }
    validate_enum_comparisons(
        tokens,
        index,
        &variables,
        &enum_aliases,
        &returns,
        &field_types,
        &struct_variables,
    )?;
    validate_enum_field_operations(
        tokens,
        index,
        &variables,
        &enum_aliases,
        &returns,
        &field_types,
        &struct_variables,
    )?;
    for (position, token) in tokens.iter().enumerate() {
        if token.kind != TokenKind::Identifier
            || tokens
                .get(position + 1)
                .is_none_or(|candidate| candidate.kind != TokenKind::Colon)
            || tokens
                .get(position + 2)
                .is_none_or(|candidate| candidate.kind != TokenKind::Colon)
        {
            continue;
        }
        // Compiler/event attributes use the same `name::path` token shape as
        // scoped enum values.  They are language metadata, not enum
        // operations, and must remain available to the macro frontend.
        if in_attribute_path(tokens, position) {
            continue;
        }
        // A qualified bang-macro path has the same `name::segment` token
        // shape as a scoped enum value.  Macro expansion owns its resolution;
        // extension validation must leave it intact for that authority.
        if is_bang_macro_path(tokens, position) || is_proc_macro_definition_path(tokens, position) {
            continue;
        }
        // Qualified variants may use a transitive alias (`Level::Trace`),
        // just like declarations and conversions.  Resolve the owner before
        // looking up its variant so aliases retain strong enum identity.
        let Some(owner_name) = resolve_enum_type(&token.text, index) else {
            return Err(diagnostic(
                token,
                LanguageExtensionDiagnosticCode::InvalidEnumOperation,
                format!("unknown enum type {}", token.text),
            ));
        };
        let Some(enumeration) = index.enums.get(&owner_name) else {
            continue;
        };
        let Some(variant) = tokens.get(position + 3) else {
            continue;
        };
        if !enumeration
            .variants
            .iter()
            .any(|candidate| candidate.name == variant.text)
        {
            return Err(diagnostic(
                variant,
                LanguageExtensionDiagnosticCode::InvalidEnumOperation,
                format!("{} is not a variant of {}", variant.text, enumeration.name),
            ));
        }
    }
    validate_enum_returns(tokens, index, &variables, &enum_aliases, &returns)?;
    Ok(())
}

fn validate_enum_comparisons(
    tokens: &[Token],
    index: &ExtendedIndex,
    variables: &BTreeMap<String, String>,
    aliases: &BTreeMap<String, String>,
    returns: &BTreeMap<String, String>,
    fields: &BTreeMap<(String, String), String>,
    struct_variables: &BTreeMap<String, String>,
) -> Result<(), ExtendedDiagnostic> {
    for position in 0..tokens.len() {
        let Some(operator) = tokens.get(position) else {
            continue;
        };
        if !matches!(operator.kind, TokenKind::EqualEqual | TokenKind::NotEqual) {
            continue;
        }
        let lhs_start = expression_operand_start(tokens, position);
        let rhs_end = expression_operand_end(tokens, position + 1);
        let lhs = tokens.get(lhs_start..position).unwrap_or_default();
        let rhs = tokens.get(position + 1..rhs_end).unwrap_or_default();
        let lhs_owner = enum_expression_owner(
            lhs,
            index,
            variables,
            aliases,
            returns,
            fields,
            struct_variables,
        );
        let rhs_owner = enum_expression_owner(
            rhs,
            index,
            variables,
            aliases,
            returns,
            fields,
            struct_variables,
        );
        if lhs_owner.is_none() && rhs_owner.is_none() {
            continue;
        }
        if lhs_owner != rhs_owner {
            let owner = lhs_owner
                .or(rhs_owner)
                .unwrap_or_else(|| "unknown".to_string());
            return Err(diagnostic(
                operator,
                LanguageExtensionDiagnosticCode::InvalidEnumOperation,
                format!("enum value {owner} can only be compared with the same enum"),
            ));
        }
    }
    Ok(())
}

fn expression_operand_start(tokens: &[Token], operator: usize) -> usize {
    let mut depth = 0usize;
    for (index, token) in tokens.iter().enumerate().take(operator).rev() {
        let kind = token.kind.clone();
        match kind {
            TokenKind::RightParen | TokenKind::RightSquareBracket | TokenKind::RightBrace => {
                depth += 1;
            }
            TokenKind::LeftParen | TokenKind::LeftSquareBracket | TokenKind::LeftBrace => {
                if depth == 0 {
                    return index + 1;
                }
                depth = depth.saturating_sub(1);
            }
            kind if depth == 0 && is_expression_boundary(kind.clone()) => return index + 1,
            _ => {}
        }
    }
    0
}

fn expression_operand_end(tokens: &[Token], start: usize) -> usize {
    let mut depth = 0usize;
    for (index, token) in tokens.iter().enumerate().skip(start) {
        let kind = token.kind.clone();
        match kind {
            TokenKind::LeftParen | TokenKind::LeftSquareBracket | TokenKind::LeftBrace => {
                depth += 1;
            }
            TokenKind::RightParen | TokenKind::RightSquareBracket | TokenKind::RightBrace => {
                if depth == 0 {
                    return index;
                }
                depth = depth.saturating_sub(1);
            }
            kind if depth == 0 && is_expression_boundary(kind.clone()) => return index,
            _ => {}
        }
    }
    tokens.len()
}

fn is_expression_boundary(kind: TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Semicolon
            | TokenKind::Comma
            | TokenKind::Assign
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
            | TokenKind::AssignUnsignedShiftRight
            | TokenKind::QuestionMark
            | TokenKind::LogicalAnd
            | TokenKind::LogicalOr
            | TokenKind::Plus
            | TokenKind::Minus
            | TokenKind::Multiply
            | TokenKind::Divide
            | TokenKind::Modulus
            | TokenKind::LessThan
            | TokenKind::LessEqual
            | TokenKind::GreaterThan
            | TokenKind::GreaterEqual
            | TokenKind::EqualEqual
            | TokenKind::NotEqual
            | TokenKind::Keyword(Keyword::Return)
            | TokenKind::Keyword(Keyword::If)
            | TokenKind::Keyword(Keyword::While)
            | TokenKind::Keyword(Keyword::For)
            | TokenKind::Keyword(Keyword::Case)
    )
}

fn enum_operand_owner(
    tokens: &[Token],
    index: &ExtendedIndex,
    variables: &BTreeMap<String, String>,
    aliases: &BTreeMap<String, String>,
    returns: &BTreeMap<String, String>,
) -> Option<String> {
    let tokens = trim_tokens(tokens);
    if let Some(owner) = qualified_enum_owner(&tokens, index) {
        return Some(owner);
    }
    let first = tokens
        .first()
        .filter(|token| token.kind == TokenKind::Identifier)?;
    variables
        .get(&first.text)
        .cloned()
        .or_else(|| aliases.get(&first.text).cloned())
        .or_else(|| {
            tokens
                .get(1)
                .filter(|token| token.kind == TokenKind::LeftParen)
                .and_then(|_| returns.get(&first.text).cloned())
        })
}

fn validate_enum_field_operations(
    tokens: &[Token],
    index: &ExtendedIndex,
    variables: &BTreeMap<String, String>,
    aliases: &BTreeMap<String, String>,
    returns: &BTreeMap<String, String>,
    fields: &BTreeMap<(String, String), String>,
    struct_variables: &BTreeMap<String, String>,
) -> Result<(), ExtendedDiagnostic> {
    for position in 0..tokens.len() {
        let Some(owner) = enum_field_owner_at(tokens, position, fields, struct_variables) else {
            continue;
        };
        if tokens
            .get(position + 1)
            .is_some_and(|token| token.kind == TokenKind::Assign)
        {
            let end = statement_end(tokens, position + 2).unwrap_or(tokens.len());
            let rhs = tokens.get(position + 2..end).unwrap_or_default();
            let Some(field) = tokens.get(position) else {
                continue;
            };
            if !enum_argument_compatible(rhs, &owner, variables, aliases, returns, index)
                && enum_field_owner_in_slice(rhs, fields, struct_variables).as_deref()
                    != Some(owner.as_str())
            {
                return Err(diagnostic(
                    field,
                    LanguageExtensionDiagnosticCode::InvalidEnumOperation,
                    format!("an explicit conversion is required for enum field {owner}"),
                ));
            }
        }
        if !tokens
            .get(position + 1)
            .is_some_and(|token| matches!(token.kind, TokenKind::EqualEqual | TokenKind::NotEqual))
        {
            continue;
        }
        let rhs = tokens.get(position + 2..).unwrap_or_default();
        let rhs_owner = enum_field_owner_in_slice(rhs, fields, struct_variables)
            .or_else(|| enum_operand_owner(rhs, index, variables, aliases, returns));
        if rhs_owner.as_deref() != Some(owner.as_str()) {
            let Some(field) = tokens.get(position) else {
                continue;
            };
            return Err(diagnostic(
                field,
                LanguageExtensionDiagnosticCode::InvalidEnumOperation,
                format!("enum field {owner} can only be compared with the same enum"),
            ));
        }
    }
    Ok(())
}

fn enum_compatibility_aliases(index: &ExtendedIndex) -> BTreeMap<String, String> {
    index
        .enums
        .values()
        .flat_map(|enumeration| {
            enumeration.variants.iter().flat_map(|variant| {
                variant
                    .aliases
                    .iter()
                    .map(|(alias, _)| (alias.clone(), enumeration.name.clone()))
            })
        })
        .collect()
}

fn enum_function_parameters(
    tokens: &[Token],
    index: &ExtendedIndex,
) -> BTreeMap<String, Vec<Option<String>>> {
    let mut functions = BTreeMap::new();
    for position in 1..tokens.len().saturating_sub(1) {
        let (Some(function), Some(open)) = (tokens.get(position), tokens.get(position + 1)) else {
            continue;
        };
        if function.kind != TokenKind::Identifier
            || open.kind != TokenKind::LeftParen
            || function.text == "static_assert"
            || function.text == "match"
            || index.enums.contains_key(&function.text)
            || index.aliases.contains_key(&function.text)
        {
            continue;
        }
        let Some(close) = matching(
            tokens,
            position + 1,
            TokenKind::LeftParen,
            TokenKind::RightParen,
        ) else {
            continue;
        };
        let before = tokens.get(position - 1);
        if before.is_none_or(|token| {
            token.kind == TokenKind::Colon
                || token.kind == TokenKind::StructurePartSpecify
                || token.kind == TokenKind::LeftParen
        }) {
            continue;
        }
        let mut parameters = Vec::new();
        for argument in split_top_level(
            tokens.get(position + 2..close).unwrap_or_default(),
            TokenKind::Comma,
        ) {
            let ty = argument.first().and_then(|token| {
                (token.kind == TokenKind::Identifier)
                    .then(|| resolve_enum_type(&token.text, index))?
            });
            parameters.push(ty);
        }
        if parameters.iter().any(Option::is_some) {
            functions.insert(function.text.clone(), parameters);
        }
    }
    functions
}

/// Collect functions whose return type is a strong enum. The strict parser has
/// no enum identity after lowering, so this small declaration index lets calls
/// and `return` statements retain the language-level type boundary.
fn enum_function_returns(tokens: &[Token], index: &ExtendedIndex) -> BTreeMap<String, String> {
    let mut returns = BTreeMap::new();
    for position in 1..tokens.len().saturating_sub(1) {
        let Some(name) = tokens.get(position).filter(|token| {
            token.kind == TokenKind::Identifier
                && tokens
                    .get(position + 1)
                    .is_some_and(|candidate| candidate.kind == TokenKind::LeftParen)
        }) else {
            continue;
        };
        let Some(return_type) = tokens.get(position - 1) else {
            continue;
        };
        let Some(owner) = resolve_enum_type(&return_type.text, index) else {
            continue;
        };
        // A return-type/name pair starts a declaration.  This excludes calls
        // such as `return make_state()` and conversions `State(raw)` while
        // accepting both prototypes and definitions after a statement/brace.
        if position >= 2
            && !matches!(
                tokens
                    .get(position - 2)
                    .map_or(TokenKind::Eof, |token| token.kind.clone()),
                TokenKind::Semicolon | TokenKind::RightBrace
            )
        {
            continue;
        }
        returns.insert(name.text.clone(), owner);
    }
    returns
}

fn validate_enum_returns(
    tokens: &[Token],
    index: &ExtendedIndex,
    variables: &BTreeMap<String, String>,
    aliases: &BTreeMap<String, String>,
    returns: &BTreeMap<String, String>,
) -> Result<(), ExtendedDiagnostic> {
    for (position, token) in tokens.iter().enumerate() {
        let Some(expected) = returns.get(&token.text) else {
            continue;
        };
        if token.kind != TokenKind::Identifier
            || tokens
                .get(position + 1)
                .is_none_or(|candidate| candidate.kind != TokenKind::LeftParen)
        {
            continue;
        }
        let Some(close) = matching(
            tokens,
            position + 1,
            TokenKind::LeftParen,
            TokenKind::RightParen,
        ) else {
            continue;
        };
        let Some(body_open) = tokens
            .get(close + 1)
            .filter(|candidate| candidate.kind == TokenKind::LeftBrace)
            .map(|_| close + 1)
        else {
            continue;
        };
        let Some(body_close) = matching(
            tokens,
            body_open,
            TokenKind::LeftBrace,
            TokenKind::RightBrace,
        ) else {
            continue;
        };
        let body = tokens.get(body_open + 1..body_close).unwrap_or_default();
        let mut cursor = 0;
        while cursor < body.len() {
            let Some(body_token) = body.get(cursor) else {
                break;
            };
            if !is_word(body_token, "return") {
                cursor += 1;
                continue;
            }
            let end = statement_end(body, cursor + 1).unwrap_or(body.len());
            let expression = trim_tokens(body.get(cursor + 1..end).unwrap_or_default());
            if !enum_argument_compatible(&expression, expected, variables, aliases, returns, index)
            {
                return Err(diagnostic(
                    body_token,
                    LanguageExtensionDiagnosticCode::InvalidEnumOperation,
                    format!("return expression must produce enum {expected}"),
                ));
            }
            cursor = end.saturating_add(1);
        }
    }
    Ok(())
}

fn enum_argument_compatible(
    argument: &[Token],
    expected: &str,
    variables: &BTreeMap<String, String>,
    aliases: &BTreeMap<String, String>,
    returns: &BTreeMap<String, String>,
    index: &ExtendedIndex,
) -> bool {
    let argument = trim_tokens(argument);
    // A checked conversion is an expression in its own right.  Validate its
    // enum owner and fallback rather than accepting every `Enum(...)` spelling
    // as a cast; the latter would erase the strong-enum boundary before the
    // language frontend had a chance to diagnose unsafe conversions.
    if argument.first().is_some_and(|token| {
        token.kind == TokenKind::Identifier
            && argument
                .get(1)
                .is_some_and(|token| token.kind == TokenKind::LeftParen)
            && argument
                .last()
                .is_some_and(|token| token.kind == TokenKind::RightParen)
    }) {
        if let Some(owner) = argument.first().and_then(|token| returns.get(&token.text)) {
            return owner == expected;
        }
        return enum_conversion_compatible(&argument, expected, variables, aliases, returns, index);
    }
    if argument.len() == 4 {
        return qualified_enum_owner(&argument, index).as_deref() == Some(expected);
    }
    if let Some(first) = argument
        .first()
        .filter(|token| argument.len() == 1 && token.kind == TokenKind::Identifier)
    {
        return variables
            .get(&first.text)
            .is_some_and(|owner| owner == expected)
            || aliases
                .get(&first.text)
                .is_some_and(|owner| owner == expected);
    }
    false
}

/// Validate the language-level checked enum conversion `Enum(value[,
/// fallback])`.
///
/// A one-argument conversion is only a compile-time-safe conversion when its
/// literal names a declared discriminant. Dynamic backing values require a
/// same-enum fallback, which is kept as the second argument so lowering can
/// preserve its lazy evaluation.
fn enum_conversion_compatible(
    argument: &[Token],
    expected: &str,
    variables: &BTreeMap<String, String>,
    aliases: &BTreeMap<String, String>,
    returns: &BTreeMap<String, String>,
    index: &ExtendedIndex,
) -> bool {
    let Some(owner) = argument
        .first()
        .filter(|token| token.kind == TokenKind::Identifier)
        .and_then(|token| resolve_enum_type(&token.text, index))
    else {
        return false;
    };
    if owner != expected {
        return false;
    }
    let Some(close) = argument.len().checked_sub(1) else {
        return false;
    };
    let arguments = split_top_level(argument.get(2..close).unwrap_or_default(), TokenKind::Comma)
        .into_iter()
        .map(|part| trim_tokens(&part))
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>();
    match arguments.as_slice() {
        [value] => {
            // A declared value may be passed through the conversion without a
            // fallback.  Dynamic values and unknown constants must provide one.
            enum_value_compatible(value, expected, aliases, index)
                || enum_literal_matches(value, expected, index)
        }
        [value, fallback] => {
            enum_conversion_input_compatible(value, expected, variables, aliases, returns, index)
                && enum_fallback_compatible(fallback, expected, variables, aliases, returns, index)
        }
        _ => false,
    }
}

fn enum_conversion_input_compatible(
    value: &[Token],
    expected: &str,
    variables: &BTreeMap<String, String>,
    aliases: &BTreeMap<String, String>,
    returns: &BTreeMap<String, String>,
    index: &ExtendedIndex,
) -> bool {
    if let Some(owner) = qualified_enum_owner(value, index) {
        return owner == expected;
    }
    if let Some(first) = value
        .first()
        .filter(|token| value.len() == 1 && token.kind == TokenKind::Identifier)
    {
        if let Some(owner) = variables.get(&first.text) {
            return owner == expected;
        }
        if let Some(owner) = aliases.get(&first.text) {
            return owner == expected;
        }
        if let Some(owner) = returns.get(&first.text) {
            return owner == expected;
        }
    }
    if value
        .first()
        .filter(|token| token.kind == TokenKind::Identifier)
        .and_then(|token| {
            value
                .get(1)
                .filter(|candidate| candidate.kind == TokenKind::LeftParen)
                .map(|_| token)
        })
        .and_then(|token| returns.get(&token.text))
        .is_some_and(|owner| owner != expected)
    {
        return false;
    }
    // A scalar expression (including a function call) is a valid dynamic
    // backing input.  Known enum values from another enum were handled above
    // and are rejected; unclassified expressions remain intentionally opaque.
    true
}

fn enum_fallback_compatible(
    fallback: &[Token],
    expected: &str,
    variables: &BTreeMap<String, String>,
    aliases: &BTreeMap<String, String>,
    returns: &BTreeMap<String, String>,
    index: &ExtendedIndex,
) -> bool {
    if let Some(owner) = qualified_enum_owner(fallback, index) {
        return owner == expected;
    }
    if let Some(first) = fallback
        .first()
        .filter(|token| fallback.len() == 1 && token.kind == TokenKind::Identifier)
    {
        return variables
            .get(&first.text)
            .or_else(|| aliases.get(&first.text))
            .or_else(|| returns.get(&first.text))
            .is_none_or(|owner| owner == expected);
    }
    if let (Some(first), Some(second)) = (fallback.first(), fallback.get(1))
        && first.kind == TokenKind::Identifier
        && second.kind == TokenKind::LeftParen
        && returns
            .get(&first.text)
            .is_some_and(|owner| owner != expected)
    {
        return false;
    }
    // The fallback is a scalar backing expression.  It is intentionally not
    // evaluated during validation; lowering keeps it lazy in the conditional.
    true
}

fn enum_value_compatible(
    value: &[Token],
    expected: &str,
    aliases: &BTreeMap<String, String>,
    index: &ExtendedIndex,
) -> bool {
    if qualified_enum_owner(value, index).as_deref() == Some(expected) {
        return true;
    }
    value.first().is_some_and(|first| {
        value.len() == 1
            && first.kind == TokenKind::Identifier
            && aliases
                .get(&first.text)
                .is_some_and(|owner| owner == expected)
    })
}

fn enum_literal_matches(value: &[Token], expected: &str, index: &ExtendedIndex) -> bool {
    let Some(enumeration) = index.enums.get(expected) else {
        return false;
    };
    match enumeration.backing {
        ExtendedBacking::Int => {
            let Some(value) = eval_integer(value, &index.integer_constants) else {
                return false;
            };
            enumeration.variants.iter().any(|variant| {
                matches!(variant.discriminant, ExtendedDiscriminant::Int(discriminant) if discriminant == value)
            })
        }
        ExtendedBacking::Float => {
            let Some(value) =
                eval_float_with_constants(value, &index.float_constants, &index.integer_constants)
            else {
                return false;
            };
            enumeration.variants.iter().any(|variant| {
                matches!(variant.discriminant, ExtendedDiscriminant::Float(discriminant) if discriminant == value)
            })
        }
        ExtendedBacking::String => {
            let Some(value) = eval_string(value, &index.string_constants) else {
                return false;
            };
            enumeration.variants.iter().any(|variant| {
                matches!(&variant.discriminant, ExtendedDiscriminant::String(discriminant) if discriminant == &value)
            })
        }
    }
}

fn qualified_enum_owner(tokens: &[Token], index: &ExtendedIndex) -> Option<String> {
    let owner = tokens
        .first()
        .filter(|token| token.kind == TokenKind::Identifier)?;
    let colon = tokens
        .get(1)
        .filter(|token| token.kind == TokenKind::Colon)?;
    let second = tokens
        .get(2)
        .filter(|token| token.kind == TokenKind::Colon)?;
    let variant = tokens
        .get(3)
        .filter(|token| token.kind == TokenKind::Identifier)?;
    let _ = (colon, second);
    let owner_name = resolve_enum_type(&owner.text, index)?;
    index
        .enums
        .get(&owner_name)
        .filter(|enumeration| {
            enumeration
                .variants
                .iter()
                .any(|candidate| candidate.name == variant.text)
        })
        .map(|enumeration| enumeration.name.clone())
}

/// Resolve the strong enum identity of one complete expression operand.
/// Unlike the older token-local checks, this handles both sides of a
/// comparison and switch scrutinees uniformly: locals, qualified variants,
/// receiver-qualified fields, checked conversions, and enum-returning calls
/// all flow through the same resolver.
fn enum_expression_owner(
    expression: &[Token],
    index: &ExtendedIndex,
    variables: &BTreeMap<String, String>,
    compatibility_aliases: &BTreeMap<String, String>,
    returns: &BTreeMap<String, String>,
    fields: &BTreeMap<(String, String), String>,
    struct_variables: &BTreeMap<String, String>,
) -> Option<String> {
    let expression = trim_tokens(expression);
    let expression = strip_outer_parentheses(&expression);
    if expression.is_empty() {
        return None;
    }
    if let Some(owner) = enum_field_owner_in_slice(expression, fields, struct_variables) {
        return Some(owner);
    }
    if expression.len() == 4
        && let Some(owner) = qualified_enum_owner(expression, index)
    {
        return Some(owner);
    }
    if expression.len() == 1 {
        let token = expression.first()?;
        if token.kind == TokenKind::Identifier {
            return variables
                .get(&token.text)
                .cloned()
                .or_else(|| compatibility_aliases.get(&token.text).cloned());
        }
        return None;
    }
    if expression
        .first()
        .is_some_and(|token| token.kind == TokenKind::Identifier)
        && expression
            .get(1)
            .is_some_and(|token| token.kind == TokenKind::LeftParen)
        && expression
            .last()
            .is_some_and(|token| token.kind == TokenKind::RightParen)
        && matching(expression, 1, TokenKind::LeftParen, TokenKind::RightParen)
            == Some(expression.len() - 1)
    {
        let name = &expression.first()?.text;
        return resolve_enum_type(name, index).or_else(|| returns.get(name).cloned());
    }
    if let Some(question) = find_top_level_token(expression, TokenKind::QuestionMark)
        && let Some(colon) = find_top_level_token(expression, TokenKind::Colon)
        && colon > question
    {
        let left = enum_expression_owner(
            expression.get(question + 1..colon)?,
            index,
            variables,
            compatibility_aliases,
            returns,
            fields,
            struct_variables,
        );
        let right = enum_expression_owner(
            expression.get(colon + 1..).unwrap_or_default(),
            index,
            variables,
            compatibility_aliases,
            returns,
            fields,
            struct_variables,
        );
        if left.is_some() && left == right {
            return left;
        }
    }
    None
}

fn strip_outer_parentheses(mut tokens: &[Token]) -> &[Token] {
    loop {
        if tokens
            .first()
            .is_none_or(|token| token.kind != TokenKind::LeftParen)
            || matching(tokens, 0, TokenKind::LeftParen, TokenKind::RightParen)
                != Some(tokens.len().saturating_sub(1))
        {
            break;
        }
        tokens = tokens
            .get(1..tokens.len().saturating_sub(1))
            .unwrap_or_default();
    }
    tokens
}

fn find_top_level_token(tokens: &[Token], kind: TokenKind) -> Option<usize> {
    let mut depth = 0usize;
    for (index, token) in tokens.iter().enumerate() {
        match token.kind {
            TokenKind::LeftParen | TokenKind::LeftSquareBracket | TokenKind::LeftBrace => {
                depth += 1;
            }
            TokenKind::RightParen | TokenKind::RightSquareBracket | TokenKind::RightBrace => {
                depth = depth.saturating_sub(1);
            }
            _ if depth == 0 && token.kind == kind => return Some(index),
            _ => {}
        }
    }
    None
}

/// Validate enum-typed switch scrutinees and case labels before scalarization.
/// A vanilla integer switch remains unrestricted; once either side carries a
/// strong enum identity, every non-default case must carry the same identity.
fn validate_enum_switches(
    tokens: &[Token],
    index: &ExtendedIndex,
) -> Result<(), ExtendedDiagnostic> {
    let variables = enum_variables(tokens, index);
    let compatibility_aliases = enum_compatibility_aliases(index);
    let returns = enum_function_returns(tokens, index);
    let fields = enum_field_types(tokens, index);
    let struct_variables = enum_struct_variables(tokens);
    let mut cursor = 0;
    while cursor < tokens.len() {
        let Some(cursor_token) = tokens.get(cursor) else {
            break;
        };
        if !is_word(cursor_token, "switch") {
            cursor += 1;
            continue;
        }
        let Some(open) = tokens
            .get(cursor + 1)
            .filter(|token| token.kind == TokenKind::LeftParen)
            .map(|_| cursor + 1)
        else {
            cursor += 1;
            continue;
        };
        let Some(close) = matching(tokens, open, TokenKind::LeftParen, TokenKind::RightParen)
        else {
            return Err(diagnostic(
                cursor_token,
                LanguageExtensionDiagnosticCode::InvalidEnumOperation,
                "switch condition is missing its closing parenthesis",
            ));
        };
        let Some(body_open) = tokens
            .get(close + 1)
            .filter(|token| token.kind == TokenKind::LeftBrace)
            .map(|_| close + 1)
        else {
            cursor += 1;
            continue;
        };
        let Some(body_close) = matching(
            tokens,
            body_open,
            TokenKind::LeftBrace,
            TokenKind::RightBrace,
        ) else {
            return Err(diagnostic(
                cursor_token,
                LanguageExtensionDiagnosticCode::InvalidEnumOperation,
                "switch body is missing its closing brace",
            ));
        };
        let scrutinee = tokens.get(open + 1..close).unwrap_or_default();
        let scrutinee_owner = enum_expression_owner(
            scrutinee,
            index,
            &variables,
            &compatibility_aliases,
            &returns,
            &fields,
            &struct_variables,
        );
        for (case, span) in
            switch_case_expressions(tokens.get(body_open + 1..body_close).unwrap_or_default())
        {
            let case_owner = enum_expression_owner(
                &case,
                index,
                &variables,
                &compatibility_aliases,
                &returns,
                &fields,
                &struct_variables,
            );
            if scrutinee_owner.as_deref() != case_owner.as_deref()
                && (scrutinee_owner.is_some() || case_owner.is_some())
            {
                let expected = scrutinee_owner
                    .as_deref()
                    .map_or_else(|| "a vanilla scalar".to_string(), str::to_string);
                return Err(diagnostic(
                    &span,
                    LanguageExtensionDiagnosticCode::InvalidEnumOperation,
                    format!("switch case must use the same enum as its scrutinee ({expected})"),
                ));
            }
        }
        // Keep scanning rather than jumping over the body so nested switches
        // are validated independently as well.
        cursor += 1;
    }
    Ok(())
}

fn switch_case_expressions(body: &[Token]) -> Vec<(Vec<Token>, Token)> {
    let mut cases = Vec::new();
    let mut cursor = 0;
    let mut brace_depth = 0usize;
    while cursor < body.len() {
        let Some(token) = body.get(cursor) else {
            break;
        };
        if token.kind == TokenKind::LeftBrace {
            brace_depth += 1;
            cursor += 1;
            continue;
        }
        if token.kind == TokenKind::RightBrace {
            brace_depth = brace_depth.saturating_sub(1);
            cursor += 1;
            continue;
        }
        if brace_depth == 0 && token.kind == TokenKind::Keyword(Keyword::Case) {
            let start = cursor + 1;
            if let Some(colon) = find_switch_case_colon(body, start) {
                let case = trim_tokens(body.get(start..colon).unwrap_or_default());
                if let Some(first) = case.first().cloned() {
                    cases.push((case, first));
                }
                cursor = colon + 1;
                continue;
            }
        }
        cursor += 1;
    }
    cases
}

fn find_switch_case_colon(tokens: &[Token], start: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (index, token) in tokens.iter().enumerate().skip(start) {
        match token.kind {
            TokenKind::LeftParen | TokenKind::LeftSquareBracket => depth += 1,
            TokenKind::RightParen | TokenKind::RightSquareBracket => {
                depth = depth.saturating_sub(1);
            }
            TokenKind::Colon
                if depth == 0
                    && tokens
                        .get(index.wrapping_sub(1))
                        .is_none_or(|token| token.kind != TokenKind::Colon)
                    && tokens
                        .get(index + 1)
                        .is_none_or(|token| token.kind != TokenKind::Colon) =>
            {
                return Some(index);
            }
            _ => {}
        }
    }
    None
}

fn validate_match_expressions(
    tokens: &[Token],
    index: &ExtendedIndex,
) -> Result<(), ExtendedDiagnostic> {
    let variables = enum_variables(tokens, index);
    let returns = enum_function_returns(tokens, index);
    let mut cursor = 0;
    while cursor < tokens.len() {
        let Some(cursor_token) = tokens.get(cursor) else {
            break;
        };
        if !is_word(cursor_token, "match") {
            cursor += 1;
            continue;
        }
        let Some(open) = find_match_open(tokens, cursor + 1) else {
            return Err(diagnostic(
                cursor_token,
                LanguageExtensionDiagnosticCode::InvalidMatch,
                "match expression is missing its body",
            ));
        };
        let Some(close) = matching(tokens, open, TokenKind::LeftBrace, TokenKind::RightBrace)
        else {
            return Err(diagnostic(
                cursor_token,
                LanguageExtensionDiagnosticCode::InvalidMatch,
                "match expression is missing its closing brace",
            ));
        };
        let value = tokens.get(cursor + 1..open).unwrap_or_default();
        let owner = value
            .iter()
            .find_map(|token| variables.get(&token.text).cloned())
            .or_else(|| {
                value.windows(2).find_map(|window| {
                    let [name, open] = window else { return None };
                    (name.kind == TokenKind::Identifier && open.kind == TokenKind::LeftParen)
                        .then(|| returns.get(&name.text).cloned())
                        .flatten()
                })
            })
            .or_else(|| qualified_enum_owner(value, index));
        let Some(owner) = owner else {
            return Err(diagnostic(
                value.first().unwrap_or(cursor_token),
                LanguageExtensionDiagnosticCode::InvalidMatch,
                "match scrutinee must have a strong enum type",
            ));
        };
        validate_match_arms(
            tokens.get(open + 1..close).unwrap_or_default(),
            Some(&owner),
            index,
        )?;
        cursor += 1;
    }
    Ok(())
}

fn validate_match_arms(
    body: &[Token],
    owner: Option<&str>,
    index: &ExtendedIndex,
) -> Result<(), ExtendedDiagnostic> {
    let mut cursor = 0;
    let mut seen = BTreeSet::new();
    let mut wildcard = false;
    let mut wildcard_unconditional = false;
    let mut result_type: Option<TokenKind> = None;
    while cursor < body.len() {
        while body
            .get(cursor)
            .is_some_and(|token| token.kind == TokenKind::Comma)
        {
            cursor += 1;
        }
        if cursor >= body.len() {
            break;
        }
        let Some(arm_token) = body.get(cursor) else {
            break;
        };
        let Some(arrow) = find_match_arrow(body, cursor) else {
            return Err(diagnostic(
                arm_token,
                LanguageExtensionDiagnosticCode::InvalidMatch,
                "match arm is missing =>",
            ));
        };
        let head = body.get(cursor..arrow).unwrap_or_default();
        let guard_at = head.iter().position(|token| is_word(token, "if"));
        let patterns = split_top_level(
            guard_at.map_or(head, |position| head.get(..position).unwrap_or_default()),
            TokenKind::InclusiveOr,
        );
        let guarded = guard_at.is_some();
        let guard_is_false = guard_at.is_some_and(|position| {
            is_constant_false_guard(head.get(position + 1..).unwrap_or_default())
        });
        let guard_is_true = guard_at.is_some_and(|position| {
            is_constant_true_guard(head.get(position + 1..).unwrap_or_default())
        });
        // A statically true guard is equivalent to an unguarded arm for
        // coverage/reachability, while dynamic guards remain non-exhaustive.
        let effective_guarded = guarded && !guard_is_true;
        let body_start = arrow + 2;
        let (arm_body, next) = if body
            .get(body_start)
            .is_some_and(|token| token.kind == TokenKind::LeftBrace)
        {
            let close = matching(
                body,
                body_start,
                TokenKind::LeftBrace,
                TokenKind::RightBrace,
            )
            .ok_or_else(|| ExtendedDiagnostic {
                code:    LanguageExtensionDiagnosticCode::InvalidMatch,
                span:    body
                    .get(body_start)
                    .map_or(arm_token.span, |token| token.span),
                message: "match arm block is unterminated".to_string(),
            })?;
            (
                body.get(body_start + 1..close).unwrap_or_default(),
                close + 1,
            )
        } else {
            let end = find_match_arm_end(body, body_start);
            (body.get(body_start..end).unwrap_or_default(), end)
        };
        if let Some(kind) = match_body_type(arm_body) {
            if result_type.is_some_and(|previous| previous != kind) {
                return Err(diagnostic(
                    arm_token,
                    LanguageExtensionDiagnosticCode::InvalidMatch,
                    "match arms must produce one compatible type",
                ));
            }
            result_type = Some(kind);
        }
        for pattern in patterns {
            let pattern = trim_tokens(&pattern);
            if guard_is_false {
                return Err(diagnostic(
                    pattern.first().unwrap_or(arm_token),
                    LanguageExtensionDiagnosticCode::UnreachableMatchArm,
                    "match arm is unreachable because its guard is always false",
                ));
            }
            if pattern
                .first()
                .is_some_and(|token| pattern.len() == 1 && token.text == "_")
            {
                if wildcard_unconditional {
                    return Err(diagnostic(
                        pattern.first().unwrap_or(arm_token),
                        LanguageExtensionDiagnosticCode::UnreachableMatchArm,
                        "match arm is unreachable after an unconditional wildcard",
                    ));
                }
                if !effective_guarded {
                    wildcard = true;
                    wildcard_unconditional = true;
                }
                continue;
            }
            let Some(pattern_owner) = qualified_enum_owner(&pattern, index).or_else(|| {
                owner.and_then(|owner| {
                    (pattern.len() == 1
                        && pattern
                            .first()
                            .is_some_and(|token| token.kind == TokenKind::Identifier))
                    .then_some(owner.to_string())
                })
            }) else {
                return Err(diagnostic(
                    pattern.first().unwrap_or(arm_token),
                    LanguageExtensionDiagnosticCode::InvalidMatch,
                    "match pattern is not a known enum variant",
                ));
            };
            if owner.is_some_and(|expected| expected != pattern_owner) {
                return Err(diagnostic(
                    pattern.first().unwrap_or(arm_token),
                    LanguageExtensionDiagnosticCode::InvalidMatch,
                    "match pattern belongs to a different enum",
                ));
            }
            let variant_name = pattern
                .last()
                .map(|token| token.text.clone())
                .unwrap_or_default();
            let Some(enumeration) = index.enums.get(&pattern_owner) else {
                continue;
            };
            if !enumeration
                .variants
                .iter()
                .any(|variant| variant.name == variant_name)
            {
                return Err(diagnostic(
                    pattern.first().unwrap_or(arm_token),
                    LanguageExtensionDiagnosticCode::InvalidMatch,
                    format!("{variant_name} is not a variant of {pattern_owner}"),
                ));
            }
            if !effective_guarded && !seen.insert(variant_name) {
                return Err(diagnostic(
                    pattern.first().unwrap_or(arm_token),
                    LanguageExtensionDiagnosticCode::UnreachableMatchArm,
                    "match arm is unreachable because its variant was already covered",
                ));
            }
            if wildcard_unconditional {
                return Err(diagnostic(
                    pattern.first().unwrap_or(arm_token),
                    LanguageExtensionDiagnosticCode::UnreachableMatchArm,
                    "match arm is unreachable after an unconditional wildcard",
                ));
            }
        }
        cursor = next;
    }
    if let Some(owner) = owner
        && let Some(enumeration) = index.enums.get(owner)
        && !wildcard
        && enumeration
            .variants
            .iter()
            .any(|variant| !seen.contains(&variant.name))
    {
        let missing = enumeration
            .variants
            .iter()
            .filter(|variant| !seen.contains(&variant.name))
            .map(|variant| format!("{owner}::{}", variant.name))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(ExtendedDiagnostic {
            code:    LanguageExtensionDiagnosticCode::NonExhaustiveMatch,
            span:    enumeration.span,
            message: format!("match over {owner} is not exhaustive; missing {missing}"),
        });
    }
    Ok(())
}

fn find_match_arrow(tokens: &[Token], start: usize) -> Option<usize> {
    let mut depth: usize = 0;
    for (index, token) in tokens
        .iter()
        .enumerate()
        .skip(start)
        .take(tokens.len().saturating_sub(start + 1))
    {
        match token.kind {
            TokenKind::LeftParen | TokenKind::LeftSquareBracket | TokenKind::LeftBrace => {
                depth += 1;
            }
            TokenKind::RightParen | TokenKind::RightSquareBracket | TokenKind::RightBrace => {
                depth = depth.saturating_sub(1);
            }
            TokenKind::Assign
                if depth == 0
                    && tokens
                        .get(index + 1)
                        .is_some_and(|token| token.kind == TokenKind::GreaterThan) =>
            {
                return Some(index)
            }
            _ => {}
        }
    }
    None
}

fn find_match_arm_end(tokens: &[Token], start: usize) -> usize {
    let mut depth: usize = 0;
    for (index, token) in tokens.iter().enumerate().skip(start) {
        match token.kind {
            TokenKind::LeftParen | TokenKind::LeftSquareBracket => depth += 1,
            TokenKind::RightParen | TokenKind::RightSquareBracket => {
                depth = depth.saturating_sub(1);
            }
            TokenKind::Comma | TokenKind::RightBrace if depth == 0 => return index,
            _ => {}
        }
    }
    tokens.len()
}

fn trim_tokens(tokens: &[Token]) -> Vec<Token> {
    let first = tokens
        .iter()
        .position(|token| token.kind != TokenKind::Eof)
        .unwrap_or(tokens.len());
    let last = tokens
        .iter()
        .rposition(|token| token.kind != TokenKind::Eof && token.kind != TokenKind::Semicolon)
        .map_or(first, |index| index + 1);
    tokens.get(first..last).unwrap_or_default().to_vec()
}

fn is_constant_false_guard(tokens: &[Token]) -> bool {
    let tokens = trim_tokens(tokens);
    tokens.first().is_some_and(|token| {
        tokens.len() == 1 && (token.text == "0" || token.text.eq_ignore_ascii_case("false"))
    })
}

fn is_constant_true_guard(tokens: &[Token]) -> bool {
    let tokens = trim_tokens(tokens);
    tokens.first().is_some_and(|token| {
        tokens.len() == 1 && (token.text == "1" || token.text.eq_ignore_ascii_case("true"))
    })
}

fn is_bang_macro_path(tokens: &[Token], position: usize) -> bool {
    let mut cursor = position + 1;
    while matches!(
        (tokens.get(cursor), tokens.get(cursor + 1)),
        (Some(first), Some(second))
            if first.kind == TokenKind::Colon && second.kind == TokenKind::Colon
    ) {
        if tokens
            .get(cursor + 2)
            .is_none_or(|token| token.kind != TokenKind::Identifier)
        {
            return false;
        }
        cursor += 3;
    }
    tokens
        .get(cursor)
        .is_some_and(|token| token.kind == TokenKind::BooleanNot)
}

fn is_proc_macro_definition_path(tokens: &[Token], position: usize) -> bool {
    let (Some(name), Some(not)) = (
        position.checked_sub(2).and_then(|index| tokens.get(index)),
        position.checked_sub(1).and_then(|index| tokens.get(index)),
    ) else {
        return false;
    };
    name.kind == TokenKind::Identifier
        && name.text == "proc_macro"
        && not.kind == TokenKind::BooleanNot
}

fn in_attribute_path(tokens: &[Token], position: usize) -> bool {
    let mut closing = 0usize;
    for token in tokens.get(..position).unwrap_or_default().iter().rev() {
        match token.kind {
            TokenKind::RightSquareBracket => closing = closing.saturating_add(1),
            TokenKind::LeftSquareBracket if closing == 0 => return true,
            TokenKind::LeftSquareBracket => closing = closing.saturating_sub(1),
            TokenKind::Semicolon | TokenKind::LeftBrace | TokenKind::RightBrace if closing == 0 => {
                return false
            }
            _ => {}
        }
    }
    false
}

fn match_body_type(tokens: &[Token]) -> Option<TokenKind> {
    let tokens = trim_tokens(tokens);
    let token = tokens
        .iter()
        .rev()
        .find(|token| !matches!(token.kind, TokenKind::RightBrace | TokenKind::Semicolon))?;
    Some(match token.kind {
        TokenKind::Integer => TokenKind::Integer,
        TokenKind::Float => TokenKind::Float,
        TokenKind::String => TokenKind::String,
        _ => return None,
    })
}

fn diagnostic(
    token: &Token,
    code: LanguageExtensionDiagnosticCode,
    message: impl Into<String>,
) -> ExtendedDiagnostic {
    ExtendedDiagnostic {
        code,
        span: token.span,
        message: message.into(),
    }
}

fn is_word(token: &Token, word: &str) -> bool {
    token.text == word
        && (token.kind == TokenKind::Identifier
            || matches!(token.kind, TokenKind::Keyword(keyword) if keyword.as_str() == word))
}

fn statement_end(tokens: &[Token], start: usize) -> Option<usize> {
    let mut depth: usize = 0;
    for (index, token) in tokens.iter().enumerate().skip(start) {
        match token.kind {
            TokenKind::LeftParen | TokenKind::LeftSquareBracket | TokenKind::LeftBrace => {
                depth += 1;
            }
            TokenKind::RightParen | TokenKind::RightSquareBracket | TokenKind::RightBrace => {
                depth = depth.saturating_sub(1);
            }
            TokenKind::Semicolon if depth == 0 => return Some(index),
            _ => {}
        }
    }
    None
}

fn find_match_open(tokens: &[Token], start: usize) -> Option<usize> {
    let mut parens: usize = 0;
    for (index, token) in tokens.iter().enumerate().skip(start) {
        match token.kind {
            TokenKind::LeftParen => parens += 1,
            TokenKind::RightParen => parens = parens.saturating_sub(1),
            TokenKind::LeftBrace if parens == 0 => return Some(index),
            TokenKind::Semicolon if parens == 0 => return None,
            _ => {}
        }
    }
    None
}

fn matching(tokens: &[Token], open: usize, left: TokenKind, right: TokenKind) -> Option<usize> {
    let mut depth: usize = 0;
    for (index, token) in tokens.iter().enumerate().skip(open) {
        if token.kind == left {
            depth += 1;
        }
        if token.kind == right {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(index);
            }
        }
    }
    None
}

fn attribute_end(tokens: &[Token], start: usize) -> Option<usize> {
    matching(
        tokens,
        start + 1,
        TokenKind::LeftSquareBracket,
        TokenKind::RightSquareBracket,
    )
    .map(|end| end + 1)
}

fn split_top_level(tokens: &[Token], separator: TokenKind) -> Vec<Vec<Token>> {
    let mut result = Vec::new();
    let mut start = 0;
    let mut depth: usize = 0;
    for (index, token) in tokens.iter().enumerate() {
        match token.kind {
            TokenKind::LeftParen | TokenKind::LeftSquareBracket | TokenKind::LeftBrace => {
                depth += 1;
            }
            TokenKind::RightParen | TokenKind::RightSquareBracket | TokenKind::RightBrace => {
                depth = depth.saturating_sub(1);
            }
            _ if depth == 0 && token.kind == separator => {
                result.push(tokens.get(start..index).unwrap_or_default().to_vec());
                start = index + 1;
            }
            _ => {}
        }
    }
    result.push(tokens.get(start..).unwrap_or_default().to_vec());
    result
}

fn eval_integer(tokens: &[Token], constants: &BTreeMap<String, i32>) -> Option<i32> {
    let mut parser = IntegerExpressionParser {
        tokens,
        constants,
        cursor: 0,
    };
    let value = parser.parse_or()?;
    (parser.cursor == tokens.len()).then_some(value)
}

fn static_assert_message(tokens: &[Token]) -> String {
    let Some(comma) = tokens
        .iter()
        .position(|token| token.kind == TokenKind::Comma)
    else {
        return "static assertion failed".to_string();
    };
    tokens
        .get(comma + 1)
        .filter(|token| token.kind == TokenKind::String)
        .map_or_else(
            || "static assertion failed".to_string(),
            |token| token.text.clone(),
        )
}

fn eval_float_with_constants(
    tokens: &[Token],
    float_constants: &BTreeMap<String, f32>,
    integer_constants: &BTreeMap<String, i32>,
) -> Option<f32> {
    let mut parser = FloatExpressionParser {
        tokens,
        float_constants,
        integer_constants,
        cursor: 0,
    };
    let value = parser.parse_add()?;
    (parser.cursor == tokens.len() && value.is_finite()).then_some(value)
}

fn eval_string(tokens: &[Token], constants: &BTreeMap<String, String>) -> Option<String> {
    let mut value = String::new();
    let mut expect_value = true;
    for token in tokens {
        if expect_value {
            if token.kind == TokenKind::String {
                value.push_str(&token.text);
            } else if token.kind == TokenKind::Identifier {
                value.push_str(constants.get(&token.text)?);
            } else {
                return None;
            }
            expect_value = false;
        } else if token.kind == TokenKind::Plus {
            expect_value = true;
        } else {
            return None;
        }
    }
    (!expect_value).then_some(value)
}

struct FloatExpressionParser<'a> {
    tokens:            &'a [Token],
    float_constants:   &'a BTreeMap<String, f32>,
    integer_constants: &'a BTreeMap<String, i32>,
    cursor:            usize,
}

impl FloatExpressionParser<'_> {
    fn parse_add(&mut self) -> Option<f32> {
        let mut value = self.parse_mul()?;
        loop {
            let operation = if self.consume(TokenKind::Plus) {
                Some(true)
            } else if self.consume(TokenKind::Minus) {
                Some(false)
            } else {
                None
            };
            let Some(add) = operation else { break };
            let rhs = self.parse_mul()?;
            value = if add { value + rhs } else { value - rhs };
            if !value.is_finite() {
                return None;
            }
        }
        Some(value)
    }

    fn parse_mul(&mut self) -> Option<f32> {
        let mut value = self.parse_unary()?;
        loop {
            let operation = if self.consume(TokenKind::Multiply) {
                Some(true)
            } else if self.consume(TokenKind::Divide) {
                Some(false)
            } else {
                None
            };
            let Some(multiply) = operation else { break };
            let rhs = self.parse_unary()?;
            value = if multiply { value * rhs } else { value / rhs };
            if !value.is_finite() {
                return None;
            }
        }
        Some(value)
    }

    fn parse_unary(&mut self) -> Option<f32> {
        if self.consume(TokenKind::Minus) {
            let value = -self.parse_unary()?;
            return value.is_finite().then_some(value);
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> Option<f32> {
        if self.consume(TokenKind::LeftParen) {
            let value = self.parse_add()?;
            return self.consume(TokenKind::RightParen).then_some(value);
        }
        let token = self.tokens.get(self.cursor)?;
        self.cursor += 1;
        if token.kind == TokenKind::Identifier {
            return self.float_constants.get(&token.text).copied().or_else(|| {
                self.integer_constants
                    .get(&token.text)
                    .map(|value| *value as f32)
            });
        }
        token
            .text
            .strip_suffix('f')
            .unwrap_or(&token.text)
            .parse::<f32>()
            .ok()
    }

    fn consume(&mut self, kind: TokenKind) -> bool {
        if self
            .tokens
            .get(self.cursor)
            .is_some_and(|token| token.kind == kind)
        {
            self.cursor += 1;
            true
        } else {
            false
        }
    }
}

struct IntegerExpressionParser<'a> {
    tokens:    &'a [Token],
    constants: &'a BTreeMap<String, i32>,
    cursor:    usize,
}

impl IntegerExpressionParser<'_> {
    fn parse_or(&mut self) -> Option<i32> {
        let mut value = self.parse_and()?;
        while self.consume(TokenKind::LogicalOr) {
            let rhs = self.parse_and()?;
            value = i32::from(value != 0 || rhs != 0);
        }
        Some(value)
    }

    fn parse_and(&mut self) -> Option<i32> {
        let mut value = self.parse_equality()?;
        while self.consume(TokenKind::LogicalAnd) {
            let rhs = self.parse_equality()?;
            value = i32::from(value != 0 && rhs != 0);
        }
        Some(value)
    }

    fn parse_equality(&mut self) -> Option<i32> {
        let mut value = self.parse_relation()?;
        loop {
            let operation = if self.consume(TokenKind::EqualEqual) {
                Some(true)
            } else if self.consume(TokenKind::NotEqual) {
                Some(false)
            } else {
                None
            };
            let Some(equal) = operation else { break };
            let rhs = self.parse_relation()?;
            value = i32::from(if equal { value == rhs } else { value != rhs });
        }
        Some(value)
    }

    fn parse_relation(&mut self) -> Option<i32> {
        let mut value = self.parse_add()?;
        loop {
            let operation = if self.consume(TokenKind::LessThan) {
                0
            } else if self.consume(TokenKind::LessEqual) {
                1
            } else if self.consume(TokenKind::GreaterThan) {
                2
            } else if self.consume(TokenKind::GreaterEqual) {
                3
            } else {
                break;
            };
            let rhs = self.parse_add()?;
            value = i32::from(match operation {
                0 => value < rhs,
                1 => value <= rhs,
                2 => value > rhs,
                _ => value >= rhs,
            });
        }
        Some(value)
    }

    fn parse_add(&mut self) -> Option<i32> {
        let mut value = self.parse_mul()?;
        loop {
            let operation = if self.consume(TokenKind::Plus) {
                Some(true)
            } else if self.consume(TokenKind::Minus) {
                Some(false)
            } else {
                None
            };
            let Some(add) = operation else { break };
            let rhs = self.parse_mul()?;
            value = if add {
                value.checked_add(rhs)?
            } else {
                value.checked_sub(rhs)?
            };
        }
        Some(value)
    }

    fn parse_mul(&mut self) -> Option<i32> {
        let mut value = self.parse_unary()?;
        loop {
            let operation = if self.consume(TokenKind::Multiply) {
                0
            } else if self.consume(TokenKind::Divide) {
                1
            } else if self.consume(TokenKind::Modulus) {
                2
            } else {
                break;
            };
            let rhs = self.parse_unary()?;
            value = match operation {
                0 => value.checked_mul(rhs)?,
                1 => value.checked_div(rhs)?,
                _ => value.checked_rem(rhs)?,
            };
        }
        Some(value)
    }

    fn parse_unary(&mut self) -> Option<i32> {
        if self.consume(TokenKind::Minus) {
            return self.parse_unary()?.checked_neg();
        }
        if self.consume(TokenKind::BooleanNot) {
            return Some(i32::from(self.parse_unary()? == 0));
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> Option<i32> {
        if self.consume(TokenKind::LeftParen) {
            let value = self.parse_or()?;
            self.consume(TokenKind::RightParen).then_some(value)
        } else {
            let token = self.tokens.get(self.cursor)?;
            self.cursor += 1;
            if token.kind == TokenKind::Identifier
                && self
                    .tokens
                    .get(self.cursor)
                    .is_some_and(|token| token.kind == TokenKind::Colon)
                && self
                    .tokens
                    .get(self.cursor + 1)
                    .is_some_and(|token| token.kind == TokenKind::Colon)
                && self
                    .tokens
                    .get(self.cursor + 2)
                    .is_some_and(|token| token.kind == TokenKind::Identifier)
            {
                let variant = &self.tokens.get(self.cursor + 2)?.text;
                let key = format!("{}::{}", token.text, variant);
                self.cursor += 3;
                return self.constants.get(&key).copied();
            }
            token
                .text
                .parse()
                .ok()
                .or_else(|| self.constants.get(&token.text).copied())
        }
    }

    fn consume(&mut self, kind: TokenKind) -> bool {
        if self
            .tokens
            .get(self.cursor)
            .is_some_and(|token| token.kind == kind)
        {
            self.cursor += 1;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        super::diagnostics::LanguageExtensionDiagnosticCode, ExtendedDiscriminant, ExtendedType,
        analyze_extensions, index_extensions,
    };
    use crate::compiler::{SourceId, lex_text};

    fn analyze(source: &str) -> Result<super::ExtendedIndex, super::ExtendedDiagnostic> {
        let tokens = lex_text(SourceId::new(0), source).expect("extension fixture lexes");
        index_extensions(&tokens)
    }

    #[test]
    fn resolves_integer_and_string_discriminants_from_constants_and_prior_variants() {
        let index = analyze(
            "const int BASE = 4; const string PREFIX = \"event.\"; enum Number { A = BASE + 1, B \
             = A + 1 } enum Name : string { Before = PREFIX + \"before\" }",
        )
        .expect("semantic index");
        assert_eq!(
            index
                .enums
                .get("Number")
                .and_then(|enumeration| enumeration.variants.first())
                .map(|variant| &variant.discriminant),
            Some(&ExtendedDiscriminant::Int(5))
        );
        assert_eq!(
            index
                .enums
                .get("Number")
                .and_then(|enumeration| enumeration.variants.get(1))
                .map(|variant| &variant.discriminant),
            Some(&ExtendedDiscriminant::Int(6))
        );
        assert_eq!(
            index
                .enums
                .get("Name")
                .and_then(|enumeration| enumeration.variants.first())
                .map(|variant| &variant.discriminant),
            Some(&ExtendedDiscriminant::String("event.before".to_string()))
        );
    }

    #[test]
    fn validates_static_assertions_and_strong_enum_calls() {
        let error = analyze("static_assert(0, \"contract broke\");").expect_err("false assert");
        assert_eq!(
            error.code,
            LanguageExtensionDiagnosticCode::StaticAssertionFailed
        );
        assert!(error.message.contains("contract broke"));

        let error = analyze("enum State { Off } void take(State value); void main() { take(0); }")
            .expect_err("raw enum argument");
        assert_eq!(
            error.code,
            LanguageExtensionDiagnosticCode::InvalidEnumOperation
        );
    }

    #[test]
    fn validates_match_exhaustiveness_reachability_and_result_types() {
        let error = analyze(
            "enum State { Off, On } int f(State state) { return match state { State::Off => 0 }; }",
        )
        .expect_err("non exhaustive match");
        assert_eq!(
            error.code,
            LanguageExtensionDiagnosticCode::NonExhaustiveMatch
        );
        assert!(error.message.contains("State::On"));

        let error = analyze(
            "enum State { Off, On } int f(State state) { return match state { _ => 0, State::On \
             => 1 }; }",
        )
        .expect_err("unreachable match");
        assert_eq!(
            error.code,
            LanguageExtensionDiagnosticCode::UnreachableMatchArm
        );

        let error = analyze(
            "enum State { Off, On } int f(State state) { return match state { State::Off => 0, \
             State::On => \"wrong\" }; }",
        )
        .expect_err("mixed result types");
        assert_eq!(error.code, LanguageExtensionDiagnosticCode::InvalidMatch);
    }

    #[test]
    fn accepts_alias_variants_and_explicit_enum_conversions() {
        analyze(
            r#"
            enum LogLevel { Trace, #[default] Debug = Trace + 2, #[alias(LOG_INFO)] Info }
            enum EventPhase : string { Before = "before", #[alias(EVENT_AFTER)] After = "after" }
            type Level = LogLevel;
            static_assert(LogLevel::Trace != LogLevel::Debug, "levels must differ");
            static_assert(Level::Trace == LogLevel::Trace, "aliases qualify variants");
            void take_level(Level level);
            void take_phase(EventPhase phase);
            void main() {
                Level level = Level::Debug;
                EventPhase phase = EventPhase::Before;
                take_level(LOG_INFO);
                take_phase(EVENT_AFTER);
                static_assert(LogLevel::Info == LOG_INFO);
                int raw = 1;
                Level checked = Level(raw, Level::Trace);
            }
            "#,
        )
        .expect("valid strong enum program");
    }

    #[test]
    fn validates_checked_conversion_backing_and_fallback_identity() {
        analyze(
            r#"
            enum State { Off = 1, On = 2 }
            enum Phase : string { Before = "before", After = "after" }
            void main() {
                int raw_state = 2;
                string raw_phase = "after";
                State known = State(1);
                State state = State(raw_state, State::Off);
                Phase phase = Phase(raw_phase, Phase::Before);
            }
            "#,
        )
        .expect("safe backing conversions");

        let cases = [
            "enum State { Off, On } void main() { int raw = 1; State value = State(raw); }",
            "enum State { Off, On } void main() { State value = State(42); }",
            "enum State { Off, On } enum Other { None } void main() { int raw = 1; State value = \
             State(raw, Other::None); }",
            "enum Phase : string { Before = \"before\" } void main() { string raw = \"after\"; \
             Phase value = Phase(raw); }",
        ];
        for source in cases {
            let error = analyze(source).expect_err("unsafe conversion should fail");
            assert_eq!(
                error.code,
                LanguageExtensionDiagnosticCode::InvalidEnumOperation,
                "{}",
                error.message
            );
        }
    }

    #[test]
    fn false_match_guards_do_not_cover_variants_or_wildcards() {
        let error = analyze(
            "enum State { Off, On } int f(State state) { return match state { State::Off if 0 => \
             0, _ => 1, }; }",
        )
        .expect_err("constant-false guard should be unreachable");
        assert_eq!(
            error.code,
            LanguageExtensionDiagnosticCode::UnreachableMatchArm
        );

        let error = analyze(
            "enum State { Off, On } int guard(); int f(State state) { return match state { _ if \
             guard() => 0, State::On => 1, }; }",
        )
        .expect_err("guarded wildcard must not cover later arms");
        assert_eq!(
            error.code,
            LanguageExtensionDiagnosticCode::NonExhaustiveMatch
        );
        assert!(error.message.contains("State::Off"));

        let error = analyze(
            "enum State { Off, On } int f(State state) { return match state { _ if 1 => 0, \
             State::On => 1, }; }",
        )
        .expect_err("constant-true wildcard makes later arms unreachable");
        assert_eq!(
            error.code,
            LanguageExtensionDiagnosticCode::UnreachableMatchArm
        );
    }

    #[test]
    fn static_assert_preserves_authored_message() {
        let error = analyze("static_assert(0, \"contract broke\"); void main() {}")
            .expect_err("false assertion");
        assert_eq!(error.message, "contract broke");
    }

    #[test]
    fn preserves_strong_enum_identity_for_returns_and_equality() {
        analyze(
            "enum State { Off, On } State make() { return State::Off; } void take(State value); \
             void main() { take(make()); }",
        )
        .expect("same-enum return and call");

        let cases = [
            "enum State { Off, On } State make() { return 0; }",
            "enum State { Off, On } int f(State state) { return state == 0; }",
            "enum State { Off, On } enum Other { None } int f(State state, Other other) { return \
             state == other; }",
            "enum State { Off, On } enum Other { None } int f() { return State::Off == \
             Other::None; }",
        ];
        for source in cases {
            let error = analyze(source).expect_err("cross-type enum use should fail");
            assert_eq!(
                error.code,
                LanguageExtensionDiagnosticCode::InvalidEnumOperation,
                "{}",
                error.message
            );
        }
    }

    #[test]
    fn rejects_match_over_a_scalar_scrutinee() {
        let error = analyze(
            "int f(int value) { return match value { State::Off => 0, }; } enum State { Off }",
        )
        .expect_err("match must have a strong enum scrutinee");
        assert_eq!(error.code, LanguageExtensionDiagnosticCode::InvalidMatch);
    }

    #[test]
    fn resolves_enum_struct_fields_by_receiver_type() {
        analyze(
            "enum State { Off, On } enum Other { None } struct A { State state; }; struct B { \
             Other state; }; int f(struct A a, struct B b) { a.state = State::Off; b.state = \
             Other::None; return a.state == State::Off; }",
        )
        .expect("same receiver field types");
        let error = analyze(
            "enum State { Off, On } enum Other { None } struct A { State state; }; struct B { \
             Other state; }; int f(struct A a, struct B b) { a.state = 0; return 0; }",
        )
        .expect_err("raw scalar cannot initialize a strong enum field");
        assert_eq!(
            error.code,
            LanguageExtensionDiagnosticCode::InvalidEnumOperation
        );
    }

    #[test]
    fn resolves_native_and_struct_aliases_and_rejects_unknown_targets() {
        let frontend = analyze_extensions(
            &nwscript::lex_text(
                SourceId::new(0),
                "type Count = int; type Alias = Count; struct Entry { int value; }; type Row = \
                 struct Entry;",
            )
            .expect("aliases lex"),
        )
        .expect("native and struct aliases");
        assert_eq!(
            frontend.semantic.types.get("Count"),
            Some(&ExtendedType::Int)
        );
        assert_eq!(
            frontend.semantic.types.get("Alias"),
            Some(&ExtendedType::Int)
        );
        assert_eq!(
            frontend.semantic.types.get("Row"),
            Some(&ExtendedType::Struct("Entry".to_string()))
        );

        for source in ["type Missing = DoesNotExist;", "type Missing = ;"] {
            let error = analyze(source).expect_err("invalid alias target");
            assert_eq!(
                error.code,
                LanguageExtensionDiagnosticCode::InvalidTypeAlias
            );
        }
        let error =
            analyze("enum Entry { One } type Entry = int;").expect_err("alias/enum name collision");
        assert_eq!(
            error.code,
            LanguageExtensionDiagnosticCode::InvalidTypeAlias
        );
    }

    #[test]
    fn one_argument_conversions_accept_named_and_compound_variant_constants() {
        analyze(
            r#"
                const int NEGATIVE = -1;
                const int OFFSET = 2;
                const float NEGATIVE_FLOAT = -1.5f;
                const string PREFIX = "be";
                const string SUFFIX = "fore";
                enum State { Off = -1, On = 2 }
                enum Ratio : float { Low = -1.5f, High = 2.0f }
                enum Phase : string { Before = "before" }
                type Level = State;
                State a() { return State(NEGATIVE); }
                State b() { return Level(OFFSET); }
                Ratio c() { return Ratio(NEGATIVE_FLOAT); }
                Phase d() { return Phase(PREFIX + SUFFIX); }
            "#,
        )
        .expect("compile-time constants that name variants are safe conversions");
    }

    #[test]
    fn switch_validation_preserves_strong_enum_scrutinee_and_case_identity() {
        analyze(
            r#"
                enum State { Off, On }
                enum Other { None }
                struct Holder { State state; };
                State read_state();
                void valid(State state, struct Holder holder) {
                    switch (state) { case State::Off: break; default: break; }
                    switch (holder.state) { case State::On: break; default: break; }
                    switch (read_state()) { case State::Off: break; default: break; }
                    switch (State::Off) { case State::Off: break; default: break; }
                }
            "#,
        )
        .expect("matching enum switch forms");

        let cases = [
            r#"
                enum State { Off, On }
                void invalid(int raw) {
                    switch (raw) { case State::Off: break; default: break; }
                }
            "#,
            r#"
                enum State { Off, On }
                enum Other { None }
                void invalid(State state) {
                    switch (state) { case Other::None: break; default: break; }
                }
            "#,
            r#"
                enum State { Off, On }
                void invalid(State state) {
                    switch (state) { case 0: break; default: break; }
                }
            "#,
            r#"
                enum State { Off, On }
                enum Other { None }
                struct Holder { State state; };
                void invalid(struct Holder holder) {
                    switch (holder.state) { case Other::None: break; default: break; }
                }
            "#,
        ];
        for source in cases {
            let error = analyze(source).expect_err("mismatched enum switch should fail");
            assert_eq!(
                error.code,
                LanguageExtensionDiagnosticCode::InvalidEnumOperation,
                "{}",
                error.message
            );
        }
    }

    #[test]
    fn enum_comparisons_are_symmetric_for_returns_fields_and_raw_values() {
        analyze(
            r#"
                enum State { Off, On }
                State read_state();
                int same(State state) {
                    return read_state() == state;
                }
                int reversed(State state) {
                    return state != read_state();
                }
                int qualified() {
                    return State::Off == read_state();
                }
            "#,
        )
        .expect("same enum identity is valid on either comparison side");

        let cases = [
            "enum State { Off, On } State read_state(); int f() { return read_state() == 0; }",
            "enum State { Off, On } State read_state(); int f() { return 0 != read_state(); }",
            "enum State { Off, On } enum Other { None } Other read_other(); int f() { return \
             read_state() == read_other(); }",
        ];
        for source in cases {
            let error = analyze(source).expect_err("different enum comparison should fail");
            assert_eq!(
                error.code,
                LanguageExtensionDiagnosticCode::InvalidEnumOperation,
                "{}",
                error.message
            );
        }
    }

    #[test]
    fn aliases_accept_all_canonical_vanilla_native_types() {
        let frontend = analyze_extensions(
            &nwscript::lex_text(
                SourceId::new(0),
                "type VoidAlias = void; type EffectAlias = effect; type EventAlias = event; type \
                 LocationAlias = location; type TalentAlias = talent; type ItemAlias = \
                 itemproperty; type SqlAlias = sqlquery; type CassowaryAlias = cassowary; type \
                 JsonAlias = json;",
            )
            .expect("native aliases lex"),
        )
        .expect("all vanilla native aliases are accepted");
        for (name, expected) in [
            ("VoidAlias", "void"),
            ("EffectAlias", "effect"),
            ("EventAlias", "event"),
            ("LocationAlias", "location"),
            ("TalentAlias", "talent"),
            ("ItemAlias", "itemproperty"),
            ("SqlAlias", "sqlquery"),
            ("CassowaryAlias", "cassowary"),
            ("JsonAlias", "json"),
        ] {
            assert_eq!(
                frontend.semantic.types.get(name),
                Some(&ExtendedType::Vanilla(expected.to_string()))
            );
        }
    }

    #[test]
    fn extension_authority_resolves_owner_specific_variants_aliases_and_types() {
        let source = r#"
            enum Left { #[alias(OLD_LEFT)] Shared, OnlyLeft }
            enum Right { Shared, OnlyRight }
            type LeftAlias = Left;
            void take(Left value);
            void use_values(Left value) {
                value = Left::Shared;
                take(Left::OnlyLeft);
            }
            int match_value(Left state) {
                return match state { OnlyLeft => 1, _ => 0 };
            }
            int match_shared(Left state) {
                return match state { Shared => 1, _ => 0 };
            }
        "#;
        let tokens = lex_text(SourceId::new(7), source).expect("authority fixture lexes");
        let frontend = analyze_extensions(&tokens).expect("authority fixture validates");
        let authority = &frontend.semantic_index;
        let left = authority
            .definitions
            .iter()
            .find(|definition| {
                definition.name == "Left" && definition.id.kind == super::ExtendedSymbolKind::Enum
            })
            .expect("left enum declaration");
        let shared = authority
            .definitions
            .iter()
            .find(|definition| {
                definition.name == "Shared"
                    && definition.owner == Some(left.id)
                    && definition.id.kind == super::ExtendedSymbolKind::EnumVariant
            })
            .expect("left shared variant");
        let right = authority
            .definitions
            .iter()
            .find(|definition| definition.name == "Right")
            .expect("right enum declaration");
        let right_shared = authority
            .definitions
            .iter()
            .find(|definition| {
                definition.name == "Shared"
                    && definition.owner == Some(right.id)
                    && definition.id.kind == super::ExtendedSymbolKind::EnumVariant
            })
            .expect("right shared variant");
        assert_ne!(
            shared.id, right_shared.id,
            "same names need stable owner identities"
        );
        assert_eq!(authority.references_to(shared.id).len(), 2);
        assert_eq!(
            authority
                .definitions
                .iter()
                .find(|definition| definition.name == "OLD_LEFT")
                .and_then(|definition| definition.target),
            Some(shared.id)
        );
        assert!(authority.references.iter().any(|reference| {
            reference.target == shared.id
                && reference.kind == super::ExtendedReferenceKind::EnumVariantUse
                && reference.span.start > shared.span.end
        }));
        let alias = authority
            .definitions
            .iter()
            .find(|definition| definition.name == "LeftAlias")
            .expect("type alias declaration");
        assert_eq!(
            alias.target,
            Some(left.id),
            "transparent alias target is resolved by the frontend"
        );
        assert!(authority.references.iter().any(|reference| {
            reference.target == left.id && reference.kind == super::ExtendedReferenceKind::TypeUse
        }));
        assert!(left.span.source_id == SourceId::new(7));
        assert!(left.span.start < left.span.end);
    }

    #[test]
    fn extension_authority_recovers_qualified_macros_and_invocations() {
        let source = r#"
            macro_rules! make_value { () => { int generated_value; } }
            proc_macro! tools::emit { }
            make_value!()
            tools::emit!{}
        "#;
        let tokens = lex_text(SourceId::new(8), source).expect("macro fixture lexes");
        let frontend = analyze_extensions(&tokens).expect("macro authority validates");
        let authority = &frontend.semantic_index;
        let macro_definition = authority
            .definitions
            .iter()
            .find(|definition| definition.name == "emit")
            .expect("qualified procedural macro declaration");
        assert_eq!(macro_definition.path.as_deref(), Some("tools::emit"));
        assert!(authority.references.iter().any(|reference| {
            reference.target == macro_definition.id
                && reference.kind == super::ExtendedReferenceKind::MacroInvocation
        }));
        let declarative = authority
            .definitions
            .iter()
            .find(|definition| definition.name == "make_value")
            .expect("declarative macro declaration");
        assert!(authority.references.iter().any(|reference| {
            reference.target == declarative.id
                && reference.kind == super::ExtendedReferenceKind::MacroInvocation
        }));
    }

    #[test]
    fn extension_authority_honors_cancellation_before_building_facts() {
        let tokens = lex_text(SourceId::new(9), "enum State { Off, On }").expect("fixture lexes");
        let cancellation = crate::CancellationToken::new();
        cancellation.cancel();
        let result = super::analyze_extensions_with_cancellation(&tokens, &cancellation);
        assert!(result.is_err());
    }
}
