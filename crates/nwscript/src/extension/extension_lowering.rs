//! Rewrites enums, aliases, assertions, conversions and matches after include
//! expansion and before vanilla parsing. Generated tokens retain source spans
//! for diagnostics.

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
};

use nwscript::{Keyword, SourceId, Span, Token, TokenKind};

use super::diagnostics::LanguageExtensionDiagnosticCode;

/// Vanilla source and location data passed to the compiler.
/// `tokens` retain authored/generated spans for diagnostics and NDB mapping;
/// `formatted_source` is the deterministic human-readable NSS projection used
/// by `nwnrs expand` and editor previews.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoweredSource {
    /// Strict vanilla token stream, including EOF.
    pub tokens:                   Vec<Token>,
    /// Readable deterministic vanilla NSS bytes.
    pub formatted_source:         Vec<u8>,
    /// Exact helper and temporary names introduced by language lowering.
    pub generated_symbols:        BTreeSet<String>,
    /// Authored spans carried by generated identifier tokens. A generated
    /// helper may have no source-addressable declaration; in that case the
    /// name is absent from this map rather than being assigned a guessed
    /// source range.
    pub generated_symbol_origins: BTreeMap<String, Span>,
}

/// A diagnostic produced while lowering an extended source file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExtensionLoweringError {
    /// The source location that introduced the unsupported construct.
    pub span:    Span,
    /// Stable language diagnostic code.
    pub code:    LanguageExtensionDiagnosticCode,
    /// Human-readable diagnostic text.
    pub message: String,
}

impl std::fmt::Display for ExtensionLoweringError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}", self.message)
    }
}

impl std::error::Error for ExtensionLoweringError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Backing {
    Int,
    Float,
    String,
}

impl Backing {
    fn keyword(self) -> Keyword {
        match self {
            Self::Int => Keyword::Int,
            Self::Float => Keyword::Float,
            Self::String => Keyword::String,
        }
    }

    fn text(self) -> &'static str {
        match self {
            Self::Int => "int",
            Self::Float => "float",
            Self::String => "string",
        }
    }
}

#[derive(Debug, Clone)]
struct EnumDefinition {
    name:       String,
    backing:    Backing,
    variants:   Vec<VariantDefinition>,
    default:    usize,
    valid_name: String,
    tag_name:   Option<String>,
}

#[derive(Debug, Clone)]
struct VariantDefinition {
    name:    String,
    value:   Vec<Token>,
    aliases: Vec<String>,
    index:   usize,
}

#[derive(Debug, Clone)]
struct AliasDefinition {
    name:   String,
    target: Vec<Token>,
}

#[derive(Debug, Clone)]
struct StructField {
    /// Source spelling of the field's type. `struct_type` distinguishes the
    /// `struct Name` spelling from a named alias; aliases are resolved when
    /// default leaves are collected.
    type_name:   String,
    struct_type: bool,
    names:       Vec<StructFieldName>,
}

#[derive(Debug, Clone)]
struct StructFieldName {
    name: String,
    span: Span,
}

#[derive(Debug, Clone)]
struct StructDefinition {
    name:        String,
    fields:      Vec<StructField>,
    span:        Span,
    helper_name: Option<String>,
}

#[derive(Debug, Clone)]
struct StructDefaultLeaf {
    path:  Vec<String>,
    value: Vec<Token>,
    span:  Span,
}

#[derive(Debug, Default)]
struct Environment {
    enums:            BTreeMap<String, EnumDefinition>,
    aliases:          BTreeMap<String, AliasDefinition>,
    structs:          BTreeMap<String, StructDefinition>,
    struct_order:     Vec<String>,
    struct_defaults:  BTreeMap<String, Vec<StructDefaultLeaf>>,
    /// The fully validated language frontend that produced this lowering.
    /// Keeping it attached to the lowering environment prevents the source
    /// index/semantic model from becoming a validation-only side channel: the
    /// lowered defaults, local enum types, and match spans are all derived
    /// from the same authored model.
    frontend:         Option<super::extended_frontend::ExtendedFrontend>,
    match_spans:      Vec<Span>,
    /// Type of simple local/global variables. This is a small source-level
    /// index used only for enum switch tagging.
    variables:        BTreeMap<String, String>,
    /// Strong enum return types for authored functions used as switch
    /// scrutinees.
    function_returns: BTreeMap<String, String>,
    /// Authored scalar constants retained for compile-time enum conversions and
    /// switch labels. The strict backend can fold these too, but the
    /// language pass must resolve a one-argument checked conversion before
    /// it erases the strong enum identity.
    constants:        BTreeMap<String, Vec<Token>>,
    /// Names already present in the source. Generated helper and temporary
    /// names are checked against this set before they are emitted so
    /// lowering cannot silently capture an authored declaration.
    reserved_names:   BTreeSet<String>,
    /// Lowered action bodies waiting to be appended after authored code. The
    /// token pass is borrowed immutably, so registration uses interior
    /// mutability while preserving deterministic source traversal.
    action_helpers:   RefCell<Vec<Vec<Token>>>,
    /// Authored value declarations used to thread local/global captures into
    /// generated action-body functions.
    value_types:      BTreeMap<String, Vec<Token>>,
}

/// Lower all language extensions in `tokens` to strict vanilla NWScript.
#[cfg(test)]
pub(crate) fn lower_extensions(tokens: Vec<Token>) -> Result<Vec<Token>, ExtensionLoweringError> {
    Ok(lower_extensions_source(tokens)?.tokens)
}

/// Lower language syntax and produce both compiler tokens and formatted NSS.
pub(crate) fn lower_extensions_source(
    tokens: Vec<Token>,
) -> Result<LoweredSource, ExtensionLoweringError> {
    let preexisting_reserved_symbols = tokens
        .iter()
        .filter(|&token| token.kind == TokenKind::Identifier && token.text.starts_with("__nwnrs_"))
        .map(|token| token.text.clone())
        .collect::<BTreeSet<_>>();
    // Validate the authored extension model before scalarization.  Once enum
    // names and aliases have been erased below, the strict compiler cannot
    // recover strong identity or report language-owned diagnostics.
    let frontend = super::extended_frontend::analyze_extensions(&tokens).map_err(|error| {
        ExtensionLoweringError {
            span:    error.span,
            code:    error.code,
            message: error.message,
        }
    })?;
    let validated_static_asserts = frontend.index.static_asserts.clone();
    let (tokens, mut environment, mut generated) =
        collect_declarations(tokens, &frontend.index.enums, &validated_static_asserts)?;
    environment.match_spans = frontend
        .index
        .matches
        .iter()
        .map(|matched| matched.span)
        .collect();
    apply_frontend_semantics(&mut environment, frontend);
    let (structs, struct_order) = collect_struct_definitions(&tokens)?;
    environment.structs = structs;
    environment.struct_order = struct_order;
    prepare_struct_default_helpers(&mut environment)?;
    collect_variable_types(&tokens, &mut environment);
    collect_value_types(&tokens, &mut environment);
    collect_constant_values(&tokens, &mut environment);
    collect_function_return_types(&tokens, &mut environment);

    let mut lowered = lower_tokens(&tokens, &environment)?;
    lowered.retain(|token| token.kind != TokenKind::Eof);

    // Alias constants and every generated helper declaration must be visible
    // before authored globals/functions. NWScript resolves names strictly in
    // source order, even though helper implementations remain after authored
    // code to avoid perturbing initialization and emitted function order.
    let alias_declarations = lower_tokens(&generated, &environment)?;
    generated.clear();

    let mut helper_implementations = Vec::<Vec<Token>>::new();
    for definition in environment.enums.values() {
        if definition.backing != Backing::Int {
            helper_implementations.push(enum_tag_function(definition));
        }
        helper_implementations.push(enum_valid_function(definition));
    }
    let action_helpers = environment.action_helpers.take();

    let mut prelude = alias_declarations;
    for helper in &helper_implementations {
        prelude.extend(function_prototype(helper));
    }
    for helper in &action_helpers {
        prelude.extend(function_prototype(helper));
    }
    for name in &environment.struct_order {
        let Some(definition) = environment.structs.get(name) else {
            continue;
        };
        if definition.helper_name.is_some() {
            prelude.extend(struct_default_prototype(definition));
        }
    }
    insert_generated_prelude(&mut lowered, prelude);

    // Tag functions make string/float enum switches ordinary integer switches.
    // They are emitted after authored code so they cannot affect source-order
    // initialization or overload resolution.
    for helper in helper_implementations {
        lowered.extend(helper);
    }
    for helper in action_helpers {
        lowered.extend(helper);
    }

    // These helpers contain only strict vanilla syntax.  Keep them out of the
    // extension lowerer itself: their intentionally uninitialized local
    // aggregate is the value being populated, so running the normal declaration
    // pass over it would recursively initialize the helper with itself.
    for name in &environment.struct_order {
        let Some(definition) = environment.structs.get(name) else {
            continue;
        };
        let Some(leaves) = environment.struct_defaults.get(name) else {
            continue;
        };
        lowered.extend(struct_default_function(definition, leaves));
    }
    let eof_span = tokens
        .last()
        .map(|token| token.span)
        .unwrap_or_else(|| Span::new(nwscript::SourceId::new(0), 0, 0));
    lowered.push(Token::new(TokenKind::Eof, eof_span, ""));
    let generated_symbols: BTreeSet<String> = lowered
        .iter()
        .filter(|&token| {
            token.kind == TokenKind::Identifier
                && token.text.starts_with("__nwnrs_")
                && !preexisting_reserved_symbols.contains(&token.text)
        })
        .map(|token| token.text.clone())
        .collect();
    let generated_symbol_origins = generated_symbols
        .iter()
        .filter_map(|name| {
            lowered
                .iter()
                .find(|token| token.kind == TokenKind::Identifier && token.text == *name)
                .map(|token| (name.clone(), token.span))
        })
        .collect();
    let formatted_source = format_vanilla_tokens(&lowered);
    Ok(LoweredSource {
        tokens: lowered,
        formatted_source,
        generated_symbols,
        generated_symbol_origins,
    })
}

/// Apply the validated language model to the token lowerer's implementation
/// environment. The declaration scanner below still owns token emission, but
/// semantic identity/default selection comes from `extended_frontend`; this
/// keeps editor analysis and compilation on one source model.
fn apply_frontend_semantics(
    environment: &mut Environment,
    frontend: super::extended_frontend::ExtendedFrontend,
) {
    for (name, frontend_enum) in &frontend.index.enums {
        let Some(lowered_enum) = environment.enums.get_mut(name) else {
            continue;
        };
        lowered_enum.default = frontend_enum.default;
        // Preserve the frontend's authored default marker even though the
        // backend representation only needs the selected index.  This also
        // makes an explicit `#[default]` observable to generated helper code.
        if let Some(variant) = frontend_enum.variants.get(frontend_enum.default)
            && variant.is_default
        {
            lowered_enum.default = frontend_enum.default;
        }
    }
    // The semantic type map is the authoritative source for aliases and enum
    // identities when local variable declarations are collected later.
    environment.frontend = Some(frontend);
}

/// Collect and erase declarations that have no vanilla spelling.
fn collect_declarations(
    tokens: Vec<Token>,
    frontend_enums: &BTreeMap<String, super::extended_frontend::ExtendedEnum>,
    validated_static_asserts: &[Span],
) -> Result<(Vec<Token>, Environment, Vec<Token>), ExtensionLoweringError> {
    let mut environment = Environment::default();
    environment.reserved_names.extend(
        tokens
            .iter()
            .filter(|token| token.kind == TokenKind::Identifier)
            .map(|token| token.text.clone()),
    );
    let mut output: Vec<Token> = Vec::with_capacity(tokens.len());
    let mut generated = Vec::new();
    let mut cursor = 0;

    while cursor < tokens.len() {
        let Some(token) = tokens.get(cursor) else {
            break;
        };
        if token.kind == TokenKind::Eof {
            break;
        }

        if is_word(token, "enum") {
            let semantic_enum = tokens
                .get(cursor + 1)
                .and_then(|name| frontend_enums.get(&name.text));
            let (next, mut definition, aliases) = parse_enum(&tokens, cursor, semantic_enum)?;
            if environment.enums.contains_key(&definition.name) {
                return Err(lowering_error_with_code(
                    token,
                    LanguageExtensionDiagnosticCode::DuplicateEnumDefinition,
                    format!("enum {} is declared more than once", definition.name),
                ));
            }
            definition.valid_name = reserve_generated_name(
                &mut environment,
                &format!("__nwnrs_valid_{}", definition.name),
            );
            definition.tag_name = (definition.backing != Backing::Int).then(|| {
                reserve_generated_name(
                    &mut environment,
                    &format!("__nwnrs_tag_{}", definition.name),
                )
            });
            for alias in aliases {
                let value = definition
                    .variants
                    .iter()
                    .find(|variant| variant.aliases.iter().any(|name| name == &alias))
                    .map(|variant| variant.value.clone())
                    .unwrap_or_default();
                generated.extend(const_declaration(
                    &alias,
                    definition.backing,
                    value,
                    token.span,
                ));
            }
            environment
                .enums
                .insert(definition.name.clone(), definition);
            cursor = next;
            continue;
        }

        if is_word(token, "type")
            && tokens
                .get(cursor + 1)
                .is_some_and(|next| next.kind == TokenKind::Identifier)
            && tokens
                .get(cursor + 2)
                .is_some_and(|next| next.kind == TokenKind::Assign)
        {
            let alias_name = tokens
                .get(cursor + 1)
                .map(|token| token.text.clone())
                .ok_or_else(|| lowering_error(token, "type alias is missing its name"))?;
            let end = find_statement_end(&tokens, cursor + 3).ok_or_else(|| {
                lowering_error(token, "type alias is missing its terminating semicolon")
            })?;
            let target = tokens
                .get(cursor + 3..end)
                .ok_or_else(|| lowering_error(token, "type alias range is invalid"))?
                .to_vec();
            if target.is_empty() {
                return Err(lowering_error(token, "type alias target cannot be empty"));
            }
            environment.aliases.insert(
                alias_name.clone(),
                AliasDefinition {
                    name: alias_name,
                    target,
                },
            );
            cursor = end + 1;
            continue;
        }

        if is_word(token, "static_assert") {
            let open = cursor + 1;
            if tokens.get(open).map(|token| &token.kind) != Some(&TokenKind::LeftParen) {
                return Err(lowering_error(token, "expected ( after static_assert"));
            }
            let close =
                matching_delimiter(&tokens, open, TokenKind::LeftParen, TokenKind::RightParen)
                    .ok_or_else(|| {
                        lowering_error(token, "static_assert is missing its closing )")
                    })?;
            // `analyze_extensions` has already evaluated and validated this
            // assertion, including named constants and compound comparisons.
            // Erase only the exact validated span here; re-evaluating a
            // second, narrower expression in the lowerer would create two
            // subtly different constant languages.
            let assertion_span = Span::new(
                token.span.source_id,
                token.span.start,
                tokens
                    .get(close)
                    .ok_or_else(|| lowering_error(token, "static_assert range is invalid"))?
                    .span
                    .end,
            );
            if !validated_static_asserts.contains(&assertion_span) {
                return Err(lowering_error_with_code(
                    token,
                    LanguageExtensionDiagnosticCode::StaticAssertionFailed,
                    "static assertion was not validated by the language frontend",
                ));
            }
            cursor = if tokens
                .get(close + 1)
                .is_some_and(|token| token.kind == TokenKind::Semicolon)
            {
                close + 2
            } else {
                close + 1
            };
            continue;
        }

        // Attributes are consumed by the language frontend.  Compiler macros
        // have already been expanded at this point, so any remaining
        // attribute is source metadata and has no vanilla spelling.
        if token.kind == TokenKind::Hash
            && tokens
                .get(cursor + 1)
                .is_some_and(|token| token.kind == TokenKind::LeftSquareBracket)
        {
            cursor = matching_attribute_end(&tokens, cursor)
                .ok_or_else(|| lowering_error(token, "unterminated language attribute"))?;
            continue;
        }

        output.push(token.clone());
        cursor += 1;
    }

    // Preserve an EOF token for callers that feed the result back into the
    // strict lexer/parser.  The final pass replaces it with a fresh one after
    // generated functions have been appended.
    if let Some(eof) = tokens.last().filter(|token| token.kind == TokenKind::Eof) {
        output.push(eof.clone());
    }
    validate_aliases(&environment, tokens.first())?;
    Ok((output, environment, generated))
}

/// Collect vanilla structure declarations before their enum-typed fields are
/// scalarized. The strict parser owns the final structure validation; this
/// index only retains the type/name relationships needed to synthesize default
/// aggregate initializers.
fn collect_struct_definitions(
    tokens: &[Token],
) -> Result<(BTreeMap<String, StructDefinition>, Vec<String>), ExtensionLoweringError> {
    let mut definitions = BTreeMap::new();
    let mut order = Vec::new();
    let mut cursor = 0;
    while cursor < tokens.len() {
        let Some((next, definition)) = parse_struct_definition(tokens, cursor)? else {
            cursor += 1;
            continue;
        };
        if definitions
            .insert(definition.name.clone(), definition.clone())
            .is_some()
        {
            let Some(token) = tokens.get(cursor) else {
                return Err(ExtensionLoweringError {
                    span:    definition.span,
                    code:    LanguageExtensionDiagnosticCode::InvalidEnumDeclaration,
                    message: "struct declaration range is invalid".to_string(),
                });
            };
            return Err(lowering_error_with_code(
                token,
                LanguageExtensionDiagnosticCode::InvalidEnumDeclaration,
                format!("struct {} is declared more than once", definition.name),
            ));
        }
        order.push(definition.name);
        cursor = next;
    }
    Ok((definitions, order))
}

fn parse_struct_definition(
    tokens: &[Token],
    start: usize,
) -> Result<Option<(usize, StructDefinition)>, ExtensionLoweringError> {
    if !is_struct_keyword(tokens.get(start))
        || tokens
            .get(start + 1)
            .is_none_or(|token| token.kind != TokenKind::Identifier)
        || tokens
            .get(start + 2)
            .is_none_or(|token| token.kind != TokenKind::LeftBrace)
    {
        return Ok(None);
    }
    let Some(struct_token) = tokens.get(start) else {
        return Ok(None);
    };
    let Some(name) = tokens.get(start + 1).cloned() else {
        return Ok(None);
    };
    let open = start + 2;
    let close = matching_delimiter(tokens, open, TokenKind::LeftBrace, TokenKind::RightBrace)
        .ok_or_else(|| lowering_error(struct_token, "struct is missing its closing }"))?;
    let fields = parse_struct_fields(
        tokens
            .get(open + 1..close)
            .ok_or_else(|| lowering_error(struct_token, "struct field range is invalid"))?,
    )?;
    let mut next = close + 1;
    if tokens
        .get(next)
        .is_some_and(|token| token.kind == TokenKind::Semicolon)
    {
        next += 1;
    }
    let end = tokens
        .get(next.saturating_sub(1))
        .map_or(name.span.end, |token| token.span.end);
    Ok(Some((
        next,
        StructDefinition {
            name: name.text,
            fields,
            span: Span::new(struct_token.span.source_id, struct_token.span.start, end),
            helper_name: None,
        },
    )))
}

fn parse_struct_fields(body: &[Token]) -> Result<Vec<StructField>, ExtensionLoweringError> {
    let mut fields = Vec::new();
    for mut piece in split_struct_fields(body) {
        trim_eof(&mut piece);
        if piece.is_empty() {
            continue;
        }
        let Some(first_token) = piece.first() else {
            continue;
        };
        let (type_name, struct_type, name_start) = if is_struct_keyword(Some(first_token)) {
            let type_token = piece.get(1).ok_or_else(|| {
                lowering_error_with_code(
                    first_token,
                    LanguageExtensionDiagnosticCode::InvalidEnumDeclaration,
                    "struct field is missing its type name",
                )
            })?;
            if type_token.kind != TokenKind::Identifier {
                return Err(lowering_error_with_code(
                    type_token,
                    LanguageExtensionDiagnosticCode::InvalidEnumDeclaration,
                    "struct field type name must be an identifier",
                ));
            }
            (type_token.text.clone(), true, 2)
        } else {
            (first_token.text.clone(), false, 1)
        };
        if name_start >= piece.len() {
            return Err(lowering_error_with_code(
                piece.last().unwrap_or(first_token),
                LanguageExtensionDiagnosticCode::InvalidEnumDeclaration,
                "struct field is missing its name",
            ));
        }
        let declarators = split_top_level(
            piece
                .get(name_start..)
                .ok_or_else(|| lowering_error(first_token, "struct field range is invalid"))?,
            TokenKind::Comma,
        );
        let mut names = Vec::new();
        for declarator in declarators {
            let Some(name) = declarator
                .first()
                .filter(|token| token.kind == TokenKind::Identifier)
            else {
                return Err(lowering_error_with_code(
                    piece.get(name_start).unwrap_or(first_token),
                    LanguageExtensionDiagnosticCode::InvalidEnumDeclaration,
                    "struct field name must be an identifier",
                ));
            };
            names.push(StructFieldName {
                name: name.text.clone(),
                span: name.span,
            });
        }
        fields.push(StructField {
            type_name,
            struct_type,
            names,
        });
    }
    Ok(fields)
}

fn split_struct_fields(tokens: &[Token]) -> Vec<Vec<Token>> {
    let mut fields = Vec::new();
    let mut start = 0;
    let mut depth = 0usize;
    for (index, token) in tokens.iter().enumerate() {
        match token.kind {
            TokenKind::LeftParen | TokenKind::LeftSquareBracket | TokenKind::LeftBrace => {
                depth += 1;
            }
            TokenKind::RightParen | TokenKind::RightSquareBracket | TokenKind::RightBrace => {
                depth = depth.saturating_sub(1);
            }
            TokenKind::Semicolon if depth == 0 => {
                if let Some(field) = tokens.get(start..index) {
                    fields.push(field.to_vec());
                }
                start = index + 1;
            }
            _ => {}
        }
    }
    if start < tokens.len()
        && let Some(field) = tokens.get(start..)
    {
        fields.push(field.to_vec());
    }
    fields
}

fn prepare_struct_default_helpers(
    environment: &mut Environment,
) -> Result<(), ExtensionLoweringError> {
    let order = environment.struct_order.clone();
    for name in order {
        let leaves = collect_struct_default_leaves(environment, &name, &mut Vec::new())?;
        if leaves.is_empty() {
            continue;
        }
        let helper_name = reserve_generated_name(environment, &format!("__nwnrs_default_{name}"));
        if let Some(definition) = environment.structs.get_mut(&name) {
            definition.helper_name = Some(helper_name);
        }
        environment.struct_defaults.insert(name, leaves);
    }
    Ok(())
}

fn collect_struct_default_leaves(
    environment: &Environment,
    name: &str,
    stack: &mut Vec<String>,
) -> Result<Vec<StructDefaultLeaf>, ExtensionLoweringError> {
    if stack.iter().any(|entry| entry == name) {
        let span = environment.structs.get(name).map_or_else(
            || Span::new(nwscript::SourceId::new(0), 0, 0),
            |definition| definition.span,
        );
        return Err(lowering_error_with_code(
            &Token::new(TokenKind::Identifier, span, name),
            LanguageExtensionDiagnosticCode::InvalidEnumDeclaration,
            format!("recursive struct default path involving {name}"),
        ));
    }
    let Some(definition) = environment.structs.get(name) else {
        return Ok(Vec::new());
    };
    let fields = definition.fields.clone();
    stack.push(name.to_string());
    let mut leaves = Vec::new();
    for field in fields {
        for field_name in field.names.iter().cloned() {
            let mut path = vec![field_name.name.clone()];
            if let Some(enum_definition) = resolve_field_enum(environment, &field) {
                let Some(default_variant) = enum_definition.variants.get(enum_definition.default)
                else {
                    return Err(lowering_error_with_code(
                        &Token::new(TokenKind::Identifier, field_name.span, &field_name.name),
                        LanguageExtensionDiagnosticCode::InvalidEnumDeclaration,
                        format!(
                            "enum {} has an invalid default variant",
                            enum_definition.name
                        ),
                    ));
                };
                leaves.push(StructDefaultLeaf {
                    path,
                    value: default_variant.value.clone(),
                    span: field_name.span,
                });
            } else if let Some(struct_definition) = resolve_field_struct(environment, &field) {
                let nested =
                    collect_struct_default_leaves(environment, &struct_definition.name, stack)?;
                for mut leaf in nested {
                    path = vec![field_name.name.clone()];
                    path.append(&mut leaf.path);
                    leaves.push(StructDefaultLeaf {
                        path,
                        value: leaf.value,
                        span: field_name.span,
                    });
                }
            }
        }
    }
    stack.pop();
    Ok(leaves)
}

fn resolve_field_enum<'a>(
    environment: &'a Environment,
    field: &StructField,
) -> Option<&'a EnumDefinition> {
    if field.struct_type {
        return None;
    }
    enum_for_type_name(&field.type_name, environment)
}

fn resolve_field_struct<'a>(
    environment: &'a Environment,
    field: &StructField,
) -> Option<&'a StructDefinition> {
    struct_for_type_name(&field.type_name, environment, field.struct_type)
}

fn is_struct_keyword(token: Option<&Token>) -> bool {
    token.is_some_and(|token| {
        token.kind == TokenKind::Keyword(Keyword::Struct)
            || (token.kind == TokenKind::Identifier && token.text == "struct")
    })
}

fn struct_default_prototype(definition: &StructDefinition) -> Vec<Token> {
    let span = definition.span;
    vec![
        token(TokenKind::Keyword(Keyword::Struct), "struct", span),
        token(TokenKind::Identifier, &definition.name, span),
        token(
            TokenKind::Identifier,
            definition.helper_name.as_deref().unwrap_or_default(),
            span,
        ),
        token(TokenKind::LeftParen, "(", span),
        token(TokenKind::RightParen, ")", span),
        token(TokenKind::Semicolon, ";", span),
    ]
}

fn struct_default_function(
    definition: &StructDefinition,
    leaves: &[StructDefaultLeaf],
) -> Vec<Token> {
    let span = definition.span;
    let helper_name = definition.helper_name.as_deref().unwrap_or_default();
    let mut output = vec![
        token(TokenKind::Keyword(Keyword::Struct), "struct", span),
        token(TokenKind::Identifier, &definition.name, span),
        token(TokenKind::Identifier, helper_name, span),
        token(TokenKind::LeftParen, "(", span),
        token(TokenKind::RightParen, ")", span),
        token(TokenKind::LeftBrace, "{", span),
        token(TokenKind::Keyword(Keyword::Struct), "struct", span),
        token(TokenKind::Identifier, &definition.name, span),
        token(TokenKind::Identifier, "value", span),
        token(TokenKind::Semicolon, ";", span),
    ];
    for leaf in leaves {
        output.push(token(TokenKind::Identifier, "value", leaf.span));
        for part in &leaf.path {
            output.extend([
                token(TokenKind::StructurePartSpecify, ".", leaf.span),
                token(TokenKind::Identifier, part, leaf.span),
            ]);
        }
        output.push(token(TokenKind::Assign, "=", leaf.span));
        output.extend(leaf.value.iter().cloned());
        output.push(token(TokenKind::Semicolon, ";", leaf.span));
    }
    output.extend([
        token(TokenKind::Keyword(Keyword::Return), "return", span),
        token(TokenKind::Identifier, "value", span),
        token(TokenKind::Semicolon, ";", span),
        token(TokenKind::RightBrace, "}", span),
    ]);
    output
}

fn append_struct_initializer(output: &mut Vec<Token>, definition: &StructDefinition, span: Span) {
    let Some(helper_name) = definition.helper_name.as_deref() else {
        return;
    };
    output.extend([
        token(TokenKind::Assign, "=", span),
        token(TokenKind::Identifier, helper_name, span),
        token(TokenKind::LeftParen, "(", span),
        token(TokenKind::RightParen, ")", span),
    ]);
}

/// Adds aggregate defaults to uninitialized struct variables, including
/// comma-separated declarations. Explicit initializers stay intact. The caller
/// skips functions. Malformed or incomplete declarations return to the ordinary
/// token pass.
fn lower_struct_variable_declaration(
    tokens: &[Token],
    _cursor: usize,
    declarator_start: usize,
    type_prefix: Vec<Token>,
    definition: &StructDefinition,
    initialize: bool,
    environment: &Environment,
) -> Result<Option<(usize, Vec<Token>)>, ExtensionLoweringError> {
    let Some(end) = find_statement_end(tokens, declarator_start) else {
        return Ok(None);
    };
    // A struct-typed function parameter is followed by a top-level `)` and
    // may not be mistaken for a declaration whose semicolon happens to occur
    // in the function body.  Parenthesized calls inside a real initializer
    // remain nested and are therefore safe to consume here.
    let mut depth = 0usize;
    let Some(declarator_tokens) = tokens.get(declarator_start..end) else {
        return Ok(None);
    };
    for token in declarator_tokens {
        match token.kind {
            TokenKind::LeftParen | TokenKind::LeftSquareBracket | TokenKind::LeftBrace => {
                depth += 1;
            }
            TokenKind::RightParen => {
                if depth == 0 {
                    return Ok(None);
                }
                depth -= 1;
            }
            TokenKind::RightSquareBracket | TokenKind::RightBrace => {
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
    }
    let declarators = split_top_level(declarator_tokens, TokenKind::Comma);
    if declarators.is_empty() || declarators.iter().any(|declarator| declarator.is_empty()) {
        return Ok(None);
    }

    let mut output = type_prefix;
    for (index, declarator) in declarators.iter().enumerate() {
        let lowered = lower_tokens(declarator, environment)?;
        let bare_name = declarator.len() == 1
            && declarator
                .first()
                .is_some_and(|token| token.kind == TokenKind::Identifier);
        output.extend(lowered);
        if initialize && bare_name {
            append_struct_initializer(
                &mut output,
                definition,
                declarator
                    .first()
                    .map_or(definition.span, |token| token.span),
            );
        }
        if index + 1 < declarators.len() {
            output.push(token(
                TokenKind::Comma,
                ",",
                declarator
                    .last()
                    .map_or(definition.span, |token| token.span),
            ));
        }
    }
    let Some(end_token) = tokens.get(end).cloned() else {
        return Ok(None);
    };
    output.push(end_token);
    Ok(Some((end + 1, output)))
}

fn insert_generated_prelude(tokens: &mut Vec<Token>, prelude: Vec<Token>) {
    if prelude.is_empty() {
        return;
    }
    let insertion = first_non_struct_item(tokens);
    tokens.splice(insertion..insertion, prelude);
}

fn function_prototype(function: &[Token]) -> Vec<Token> {
    let Some(body) = function
        .iter()
        .position(|token| token.kind == TokenKind::LeftBrace)
    else {
        return Vec::new();
    };
    let Some(prefix) = function.get(..body) else {
        return Vec::new();
    };
    let mut prototype = prefix.to_vec();
    let span = prototype.last().map_or_else(
        || {
            function
                .get(body)
                .map_or(Span::new(SourceId::new(0), 0, 0), |token| token.span)
        },
        |token| token.span,
    );
    prototype.push(token(TokenKind::Semicolon, ";", span));
    prototype
}

fn first_non_struct_item(tokens: &[Token]) -> usize {
    let mut cursor = 0;
    while cursor < tokens.len() {
        let Ok(Some((next, _))) = parse_struct_definition(tokens, cursor) else {
            break;
        };
        cursor = next;
    }
    cursor
}

fn validate_aliases(
    environment: &Environment,
    first: Option<&Token>,
) -> Result<(), ExtensionLoweringError> {
    for alias in environment.aliases.values() {
        let mut current = alias.name.clone();
        let mut seen = BTreeSet::new();
        let cycle = loop {
            if !seen.insert(current.clone()) {
                break true;
            }
            let Some(next) = environment.aliases.get(&current) else {
                break false;
            };
            let Some(target) = next
                .target
                .first()
                .filter(|token| token.kind == TokenKind::Identifier)
                .map(|token| token.text.clone())
            else {
                break false;
            };
            current = target;
        };
        if cycle {
            let fallback = Token::new(
                TokenKind::Identifier,
                Span::new(SourceId::new(0), 0, 0),
                &alias.name,
            );
            let token = alias.target.first().or(first).unwrap_or(&fallback);
            return Err(lowering_error_with_code(
                token,
                LanguageExtensionDiagnosticCode::InvalidTypeAlias,
                format!("type alias cycle involving {}", alias.name),
            ));
        }
    }
    Ok(())
}

fn parse_enum(
    tokens: &[Token],
    start: usize,
    semantic_enum: Option<&super::extended_frontend::ExtendedEnum>,
) -> Result<(usize, EnumDefinition, Vec<String>), ExtensionLoweringError> {
    let Some(enum_token) = tokens.get(start) else {
        return Err(invalid_range_error(
            "enum declaration starts outside the token stream",
        ));
    };
    let name = tokens
        .get(start + 1)
        .filter(|token| token.kind == TokenKind::Identifier)
        .ok_or_else(|| lowering_error(enum_token, "expected enum name"))?;
    let mut cursor = start + 2;
    let backing = if tokens
        .get(cursor)
        .is_some_and(|token| token.kind == TokenKind::Colon)
    {
        let backing_token = tokens
            .get(cursor + 1)
            .ok_or_else(|| lowering_error(enum_token, "expected enum backing type"))?;
        cursor += 2;
        match backing_token.kind {
            TokenKind::Keyword(Keyword::Int) => Backing::Int,
            TokenKind::Keyword(Keyword::Float) => Backing::Float,
            TokenKind::Keyword(Keyword::String) => Backing::String,
            _ => {
                return Err(lowering_error_with_code(
                    backing_token,
                    LanguageExtensionDiagnosticCode::InvalidEnumBackingType,
                    "enum backing type must be int, float, or string",
                ))
            }
        }
    } else {
        Backing::Int
    };
    if tokens.get(cursor).map(|token| &token.kind) != Some(&TokenKind::LeftBrace) {
        return Err(lowering_error(enum_token, "expected { after enum name"));
    }
    let close = matching_delimiter(tokens, cursor, TokenKind::LeftBrace, TokenKind::RightBrace)
        .ok_or_else(|| lowering_error(enum_token, "enum is missing its closing }"))?;
    let pieces = split_top_level(
        tokens
            .get(cursor + 1..close)
            .ok_or_else(|| lowering_error(enum_token, "enum variant range is invalid"))?,
        TokenKind::Comma,
    );
    let mut variants = Vec::new();
    let mut aliases = Vec::new();
    let mut previous_int = -1i32;
    let mut default = 0usize;
    let mut explicit_default = false;
    let mut seen_values = BTreeSet::new();
    let mut seen_variants = BTreeSet::new();
    let mut variant_index = 0usize;

    for piece in pieces.into_iter() {
        let mut part = piece;
        trim_eof(&mut part);
        if part.is_empty() {
            continue;
        }
        let (attributes, rest) = consume_attributes(&part)?;
        part = rest;
        let variant = part
            .first()
            .filter(|token| token.kind == TokenKind::Identifier)
            .ok_or_else(|| lowering_error(enum_token, "expected enum variant name"))?;
        if !seen_variants.insert(variant.text.clone()) {
            return Err(lowering_error_with_code(
                variant,
                LanguageExtensionDiagnosticCode::DuplicateEnumDefinition,
                format!("enum variant {} is declared more than once", variant.text),
            ));
        }
        let assign = find_top_level(&part, TokenKind::Assign);
        let explicit = assign.and_then(|offset| part.get(offset + 1..).map(ToOwned::to_owned));
        let resolved_value = semantic_enum
            .and_then(|declaration| {
                declaration
                    .variants
                    .iter()
                    .find(|candidate| candidate.name == variant.text)
            })
            .map(|variant| frontend_discriminant_tokens(&variant.discriminant, variant.span));
        let value = match resolved_value {
            Some(value) => value,
            None => match (backing, explicit) {
                (Backing::Int, None) => {
                    previous_int = previous_int.saturating_add(1);
                    integer_tokens(previous_int, variant.span)
                }
                (Backing::Int, Some(value)) => {
                    let Some(number) = eval_integer(&value) else {
                        return Err(lowering_error_with_code(
                            variant,
                            LanguageExtensionDiagnosticCode::InvalidEnumDiscriminant,
                            "integer enum discriminants must be constant integer expressions",
                        ));
                    };
                    previous_int = number;
                    value
                }
                (Backing::Float | Backing::String, None) => {
                    return Err(lowering_error_with_code(
                        variant,
                        LanguageExtensionDiagnosticCode::InvalidEnumDiscriminant,
                        "float and string enum variants require explicit values",
                    ));
                }
                (Backing::Float, Some(value)) => {
                    let Some(number) = eval_float(&value) else {
                        return Err(lowering_error_with_code(
                            variant,
                            LanguageExtensionDiagnosticCode::InvalidEnumDiscriminant,
                            "float enum discriminants must be finite constant float values",
                        ));
                    };
                    if !number.is_finite() {
                        return Err(lowering_error_with_code(
                            variant,
                            LanguageExtensionDiagnosticCode::InvalidEnumDiscriminant,
                            "float enum discriminants must be finite",
                        ));
                    }
                    value
                }
                (Backing::String, Some(value)) => {
                    if value.len() != 1
                        || value
                            .first()
                            .is_none_or(|token| token.kind != TokenKind::String)
                    {
                        return Err(lowering_error_with_code(
                            variant,
                            LanguageExtensionDiagnosticCode::InvalidEnumDiscriminant,
                            "string enum discriminants must be constant strings",
                        ));
                    }
                    value
                }
            },
        };
        let value_key = discriminant_key(backing, &value).ok_or_else(|| {
            lowering_error_with_code(
                variant,
                LanguageExtensionDiagnosticCode::InvalidEnumDiscriminant,
                "enum discriminant is not a valid constant",
            )
        })?;
        if !seen_values.insert(value_key) {
            return Err(lowering_error_with_code(
                variant,
                LanguageExtensionDiagnosticCode::DuplicateEnumDefinition,
                "enum variants cannot have duplicate values",
            ));
        }
        let mut variant_aliases = Vec::new();
        let mut is_default = false;
        for attribute in attributes {
            match (attribute.0.as_str(), attribute.1.as_deref()) {
                ("default", None) => is_default = true,
                ("alias", Some(name)) => {
                    variant_aliases.push(name.to_string());
                    aliases.push(name.to_string());
                }
                (name, _) => {
                    return Err(lowering_error(
                        variant,
                        format!("unsupported enum attribute #[{name}]"),
                    ));
                }
            }
        }
        if is_default {
            if explicit_default {
                return Err(lowering_error_with_code(
                    variant,
                    LanguageExtensionDiagnosticCode::MultipleEnumDefaults,
                    "an enum can have at most one #[default] variant",
                ));
            }
            explicit_default = true;
            default = variant_index;
        }
        variants.push(VariantDefinition {
            name: variant.text.clone(),
            value,
            aliases: variant_aliases,
            index: variant_index,
        });
        variant_index += 1;
    }
    if variants.is_empty() {
        return Err(lowering_error(
            enum_token,
            "enum must contain at least one variant",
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
        EnumDefinition {
            name: name.text.clone(),
            backing,
            variants,
            default,
            valid_name: String::new(),
            tag_name: None,
        },
        aliases,
    ))
}

fn frontend_discriminant_tokens(
    discriminant: &super::extended_frontend::ExtendedDiscriminant,
    span: Span,
) -> Vec<Token> {
    match discriminant {
        super::extended_frontend::ExtendedDiscriminant::Int(value) => integer_tokens(*value, span),
        super::extended_frontend::ExtendedDiscriminant::Float(value) => {
            let mut text = value.to_string();
            if !text.contains('.') {
                text.push_str(".0");
            }
            text.push('f');
            vec![token(TokenKind::Float, &text, span)]
        }
        super::extended_frontend::ExtendedDiscriminant::String(value) => {
            vec![token(TokenKind::String, value, span)]
        }
    }
}

type EnumAttributes = Vec<(String, Option<String>)>;

fn consume_attributes(
    tokens: &[Token],
) -> Result<(EnumAttributes, Vec<Token>), ExtensionLoweringError> {
    let mut attributes = Vec::new();
    let mut cursor = 0;
    while tokens
        .get(cursor)
        .is_some_and(|token| token.kind == TokenKind::Hash)
    {
        let Some(attribute_token) = tokens.get(cursor) else {
            return Err(invalid_range_error(
                "enum attribute starts outside the token stream",
            ));
        };
        let end = matching_attribute_end(tokens, cursor)
            .ok_or_else(|| lowering_error(attribute_token, "unterminated enum attribute"))?;
        let body = tokens
            .get(cursor + 2..end.saturating_sub(1))
            .ok_or_else(|| lowering_error(attribute_token, "enum attribute range is invalid"))?;
        let name = body
            .first()
            .map(|token| token.text.clone())
            .unwrap_or_default();
        let argument = body
            .iter()
            .find(|token| token.kind == TokenKind::Identifier && token.text != name)
            .map(|token| token.text.clone());
        attributes.push((name, argument));
        cursor = end;
    }
    Ok((
        attributes,
        tokens
            .get(cursor..)
            .ok_or_else(|| invalid_range_error("enum attribute suffix range is invalid"))?
            .to_vec(),
    ))
}

fn const_declaration(name: &str, backing: Backing, value: Vec<Token>, span: Span) -> Vec<Token> {
    let mut output = vec![
        token(TokenKind::Keyword(Keyword::Const), "const", span),
        token(TokenKind::Keyword(backing.keyword()), backing.text(), span),
        token(TokenKind::Identifier, name, span),
        token(TokenKind::Assign, "=", span),
    ];
    output.extend(value);
    output.push(token(TokenKind::Semicolon, ";", span));
    output
}

fn enum_tag_function(definition: &EnumDefinition) -> Vec<Token> {
    let span = definition
        .variants
        .first()
        .and_then(|variant| variant.value.first())
        .map(|token| token.span)
        .unwrap_or_else(|| Span::new(nwscript::SourceId::new(0), 0, 0));
    let mut output = Vec::new();
    output.extend([
        token(TokenKind::Keyword(Keyword::Int), "int", span),
        token(
            TokenKind::Identifier,
            definition.tag_name.as_deref().unwrap_or_default(),
            span,
        ),
        token(TokenKind::LeftParen, "(", span),
        token(
            TokenKind::Keyword(definition.backing.keyword()),
            definition.backing.text(),
            span,
        ),
        token(TokenKind::Identifier, "value", span),
        token(TokenKind::RightParen, ")", span),
        token(TokenKind::LeftBrace, "{", span),
    ]);
    for variant in &definition.variants {
        output.extend([
            token(TokenKind::Keyword(Keyword::If), "if", span),
            token(TokenKind::LeftParen, "(", span),
            token(TokenKind::Identifier, "value", span),
            token(TokenKind::EqualEqual, "==", span),
        ]);
        output.extend(variant.value.clone());
        output.extend([
            token(TokenKind::RightParen, ")", span),
            token(TokenKind::Keyword(Keyword::Return), "return", span),
        ]);
        output.extend(integer_tokens(
            i32::try_from(variant.index).unwrap_or(i32::MAX),
            span,
        ));
        output.push(token(TokenKind::Semicolon, ";", span));
    }
    output.extend([
        token(TokenKind::Keyword(Keyword::Return), "return", span),
        token(TokenKind::Minus, "-", span),
        token(TokenKind::Integer, "1", span),
        token(TokenKind::Semicolon, ";", span),
        token(TokenKind::RightBrace, "}", span),
    ]);
    output
}

fn enum_valid_function(definition: &EnumDefinition) -> Vec<Token> {
    let span = definition
        .variants
        .first()
        .and_then(|variant| variant.value.first())
        .map(|token| token.span)
        .unwrap_or_else(|| Span::new(nwscript::SourceId::new(0), 0, 0));
    let mut output = vec![
        token(TokenKind::Keyword(Keyword::Int), "int", span),
        token(TokenKind::Identifier, &definition.valid_name, span),
        token(TokenKind::LeftParen, "(", span),
        token(
            TokenKind::Keyword(definition.backing.keyword()),
            definition.backing.text(),
            span,
        ),
        token(TokenKind::Identifier, "value", span),
        token(TokenKind::RightParen, ")", span),
        token(TokenKind::LeftBrace, "{", span),
    ];
    for variant in &definition.variants {
        output.extend([
            token(TokenKind::Keyword(Keyword::If), "if", span),
            token(TokenKind::LeftParen, "(", span),
            token(TokenKind::Identifier, "value", span),
            token(TokenKind::EqualEqual, "==", span),
        ]);
        output.extend(variant.value.clone());
        output.extend([
            token(TokenKind::RightParen, ")", span),
            token(TokenKind::Keyword(Keyword::Return), "return", span),
            token(TokenKind::Integer, "1", span),
            token(TokenKind::Semicolon, ";", span),
        ]);
    }
    output.extend([
        token(TokenKind::Keyword(Keyword::Return), "return", span),
        token(TokenKind::Integer, "0", span),
        token(TokenKind::Semicolon, ";", span),
        token(TokenKind::RightBrace, "}", span),
    ]);
    output
}

fn lower_tokens(
    tokens: &[Token],
    environment: &Environment,
) -> Result<Vec<Token>, ExtensionLoweringError> {
    let mut output: Vec<Token> = Vec::with_capacity(tokens.len());
    let mut cursor = 0;
    while cursor < tokens.len() {
        let Some(current) = tokens.get(cursor) else {
            break;
        };
        if current.kind == TokenKind::Eof {
            break;
        }
        let match_candidate = if is_word(current, "match") {
            Some(cursor)
        } else {
            find_match_in_statement(tokens, cursor)
        };
        if let Some(match_start) = match_candidate
            && let Some((next, replacement)) =
                lower_block_matches_in_statement(tokens, match_start, environment)?
        {
            output.extend(replacement);
            cursor = next;
            continue;
        }
        if is_word(current, "match") {
            let return_context = output
                .last()
                .is_some_and(|token: &Token| token.kind == TokenKind::Keyword(Keyword::Return));
            let (next, replacement, prefix, control_flow) =
                lower_match(tokens, cursor, environment, false)?;
            if control_flow && return_context {
                output.pop();
            }
            if let Some(prefix) = prefix {
                insert_statement_prefix(&mut output, prefix);
            }
            output.extend(replacement);
            cursor = next;
            continue;
        }
        if current.kind == TokenKind::Keyword(Keyword::While) || is_word(current, "while") {
            let (next, replacement) = lower_while(tokens, cursor, environment)?;
            if let Some(replacement) = replacement {
                output.extend(replacement);
                cursor = next;
                continue;
            }
        }
        if current.kind == TokenKind::Keyword(Keyword::For) || is_word(current, "for") {
            let (next, replacement) = lower_for(tokens, cursor, environment)?;
            if let Some(replacement) = replacement {
                output.extend(replacement);
                cursor = next;
                continue;
            }
        }
        if current.kind == TokenKind::Keyword(Keyword::Else)
            || is_word(current, "else")
                && tokens.get(cursor + 1).is_some_and(|token| {
                    token.kind == TokenKind::Keyword(Keyword::If) || is_word(token, "if")
                })
        {
            let if_start = cursor + 1;
            if tokens.get(if_start).is_some_and(|token| {
                token.kind == TokenKind::Keyword(Keyword::If) || is_word(token, "if")
            }) {
                let (next, replacement) = lower_if(tokens, if_start, environment)?;
                if let Some(replacement) = replacement {
                    let span = current.span;
                    output.extend([current.clone(), token(TokenKind::LeftBrace, "{", span)]);
                    output.extend(replacement);
                    output.push(token(TokenKind::RightBrace, "}", span));
                    cursor = next;
                    continue;
                }
            }
        }
        if current.kind == TokenKind::Keyword(Keyword::If) || is_word(current, "if") {
            let (next, replacement) = lower_if(tokens, cursor, environment)?;
            if let Some(replacement) = replacement {
                output.extend(replacement);
                cursor = next;
                continue;
            }
        }
        if current.kind == TokenKind::Keyword(Keyword::Switch) || is_word(current, "switch") {
            let (next, replacement) = lower_switch(tokens, cursor, environment)?;
            output.extend(replacement);
            cursor = next;
            continue;
        }
        if current.kind == TokenKind::Identifier
            && tokens
                .get(cursor + 1)
                .is_some_and(|token| token.kind == TokenKind::Colon)
            && tokens
                .get(cursor + 2)
                .is_some_and(|token| token.kind == TokenKind::Colon)
            && tokens
                .get(cursor + 3)
                .is_some_and(|token| token.kind == TokenKind::Identifier)
        {
            let Some(variant_name) = tokens.get(cursor + 3).map(|token| &token.text) else {
                cursor += 1;
                continue;
            };
            if let Some(definition) = enum_for_type(current, environment)
                && let Some(variant) = definition
                    .variants
                    .iter()
                    .find(|variant| variant.name == *variant_name)
            {
                output.extend(variant.value.clone());
                cursor += 4;
                continue;
            }
        }
        if current.kind == TokenKind::Identifier
            && enum_for_type(current, environment).is_some()
            && tokens
                .get(cursor + 1)
                .is_some_and(|token| token.kind == TokenKind::LeftParen)
        {
            let close = matching_delimiter(
                tokens,
                cursor + 1,
                TokenKind::LeftParen,
                TokenKind::RightParen,
            )
            .ok_or_else(|| lowering_error(current, "enum conversion is missing its closing )"))?;
            let args = tokens.get(cursor + 2..close).ok_or_else(|| {
                lowering_error(current, "enum conversion argument range is invalid")
            })?;
            let Some(definition) = enum_for_type(current, environment) else {
                return Err(lowering_error(
                    current,
                    "enum conversion type is not available",
                ));
            };
            let pieces = split_top_level(args, TokenKind::Comma);
            let Some(default_variant) = definition.variants.get(definition.default) else {
                return Err(lowering_error(
                    current,
                    "enum conversion type has an invalid default variant",
                ));
            };
            let fallback = pieces
                .get(1)
                .cloned()
                .unwrap_or_else(|| default_variant.value.clone());
            let Some(value) = pieces.first().filter(|value| !value.is_empty()) else {
                return Err(lowering_error_with_code(
                    current,
                    LanguageExtensionDiagnosticCode::InvalidEnumOperation,
                    "enum conversion requires a value",
                ));
            };
            if pieces.len() > 2 {
                return Err(lowering_error_with_code(
                    current,
                    LanguageExtensionDiagnosticCode::InvalidEnumOperation,
                    "enum conversion accepts at most a value and fallback",
                ));
            }
            if pieces.len() == 1 {
                let Some(variant) = resolve_static_enum_variant(definition, value, environment)
                else {
                    return Err(lowering_error_with_code(
                        current,
                        LanguageExtensionDiagnosticCode::InvalidEnumOperation,
                        "a dynamic enum conversion requires an explicit fallback",
                    ));
                };
                // A statically known value is already a checked enum value.
                // Emit its exact scalar discriminant instead of retaining a
                // runtime validity conditional (which would also leave named
                // and compound constants opaque to the lowerer).
                output.extend(variant.value.clone());
                cursor = close + 1;
                continue;
            }
            let lowered_value = lower_tokens(value, environment)?;
            let lowered_fallback = lower_tokens(&fallback, environment)?;
            let mut validation_value = lowered_value.clone();
            let mut result_value = lowered_value.clone();
            if expression_has_side_effects(value) && can_hoist_statement(tokens, cursor) {
                let span = value.first().map_or(current.span, |token| token.span);
                let name = unique_temporary_name(
                    environment,
                    &format!("__nwnrs_convert_{}_{}", span.source_id.get(), span.start),
                );
                let declaration = vec![
                    token(
                        TokenKind::Keyword(definition.backing.keyword()),
                        definition.backing.text(),
                        span,
                    ),
                    token(TokenKind::Identifier, &name, span),
                    token(TokenKind::Semicolon, ";", span),
                ];
                insert_statement_prefix(&mut output, declaration);
                result_value = vec![token(TokenKind::Identifier, &name, span)];
                validation_value = vec![
                    token(TokenKind::LeftParen, "(", span),
                    token(TokenKind::Identifier, &name, span),
                    token(TokenKind::Assign, "=", span),
                ];
                validation_value.extend(lowered_value.iter().cloned());
                validation_value.push(token(TokenKind::RightParen, ")", span));
            }
            // The conditional operator is the only vanilla expression form
            // with lazy branch evaluation.  Unlike the former two-argument
            // helper call, a fallback containing a function call therefore
            // cannot run unless the value is invalid.
            output.push(token(TokenKind::LeftParen, "(", current.span));
            output.push(token(
                TokenKind::Identifier,
                &definition.valid_name,
                current.span,
            ));
            output.push(token(TokenKind::LeftParen, "(", current.span));
            output.extend(validation_value);
            output.extend([
                token(TokenKind::RightParen, ")", current.span),
                token(TokenKind::QuestionMark, "?", current.span),
            ]);
            output.extend(result_value);
            output.push(token(TokenKind::Colon, ":", current.span));
            output.extend(lowered_fallback);
            output.push(token(TokenKind::RightParen, ")", current.span));
            cursor = close + 1;
            continue;
        }
        if let Some(definition) = enum_for_type(current, environment)
            && tokens
                .get(cursor + 1)
                .is_some_and(|token| token.kind == TokenKind::Identifier)
            && !tokens
                .get(cursor + 2)
                .is_some_and(|token| token.kind == TokenKind::LeftParen)
        {
            if let Some((next, declaration)) = lower_enum_variable_declaration(
                tokens,
                cursor,
                definition,
                !is_struct_field(tokens, cursor) && !is_function_parameter_position(tokens, cursor),
                environment,
            )? {
                output.extend(declaration);
                cursor = next;
                continue;
            }
            output.push(token(
                TokenKind::Keyword(definition.backing.keyword()),
                definition.backing.text(),
                current.span,
            ));
            let Some(declarator_name) = tokens.get(cursor + 1).cloned() else {
                cursor += 1;
                continue;
            };
            output.push(declarator_name);
            if !is_struct_field(tokens, cursor)
                && !is_function_parameter_position(tokens, cursor)
                && tokens.get(cursor + 2).is_some_and(|token| {
                    matches!(token.kind, TokenKind::Semicolon | TokenKind::Comma)
                })
            {
                output.push(token(TokenKind::Assign, "=", current.span));
                let Some(default_variant) = definition.variants.get(definition.default) else {
                    return Err(lowering_error(
                        current,
                        "enum declaration has an invalid default variant",
                    ));
                };
                output.extend(default_variant.value.clone());
            }
            cursor += 2;
            continue;
        }
        if is_struct_keyword(Some(current))
            && tokens
                .get(cursor + 1)
                .is_some_and(|token| token.kind == TokenKind::Identifier)
            && tokens
                .get(cursor + 2)
                .is_some_and(|token| token.kind == TokenKind::Identifier)
        {
            let Some(struct_name) = tokens.get(cursor + 1).map(|token| token.text.as_str()) else {
                cursor += 1;
                continue;
            };
            if let Some(definition) = environment.structs.get(struct_name)
                && !tokens
                    .get(cursor + 3)
                    .is_some_and(|token| token.kind == TokenKind::LeftParen)
                && let Some((next, declaration)) = lower_struct_variable_declaration(
                    tokens,
                    cursor,
                    cursor + 2,
                    vec![
                        current.clone(),
                        tokens.get(cursor + 1).cloned().ok_or_else(|| {
                            lowering_error(current, "struct type range is invalid")
                        })?,
                    ],
                    definition,
                    !is_struct_field(tokens, cursor),
                    environment,
                )?
            {
                output.extend(declaration);
                cursor = next;
                continue;
            }
        }
        if let Some(definition) = struct_for_type(current, environment)
            && tokens
                .get(cursor + 1)
                .is_some_and(|token| token.kind == TokenKind::Identifier)
            && !tokens
                .get(cursor + 2)
                .is_some_and(|token| token.kind == TokenKind::LeftParen)
            && let Some((next, declaration)) = lower_struct_variable_declaration(
                tokens,
                cursor,
                cursor + 1,
                vec![
                    token(TokenKind::Keyword(Keyword::Struct), "struct", current.span),
                    token(TokenKind::Identifier, &definition.name, current.span),
                ],
                definition,
                !is_struct_field(tokens, cursor),
                environment,
            )?
        {
            output.extend(declaration);
            cursor = next;
            continue;
        }
        if matches!(
            current.kind,
            TokenKind::Keyword(Keyword::Int | Keyword::Float | Keyword::String)
        ) && tokens
            .get(cursor + 1)
            .is_some_and(|token| token.kind == TokenKind::LeftParen)
        {
            let close = matching_delimiter(
                tokens,
                cursor + 1,
                TokenKind::LeftParen,
                TokenKind::RightParen,
            )
            .ok_or_else(|| lowering_error(current, "native conversion is missing its closing )"))?;
            let args = split_top_level(
                tokens.get(cursor + 2..close).ok_or_else(|| {
                    lowering_error(current, "conversion argument range is invalid")
                })?,
                TokenKind::Comma,
            );
            if let Some(value) = args.first() {
                let lowered_value = lower_tokens(value, environment)?;
                let (prefix, expression) = split_leading_generated_prefix(&lowered_value);
                if !prefix.is_empty() {
                    insert_statement_prefix(&mut output, prefix);
                }
                output.extend(expression);
            }
            cursor = close + 1;
            continue;
        }
        if let Some(replacement) = type_replacement(current, environment) {
            output.extend(replacement);
        } else {
            output.push(current.clone());
        }
        cursor += 1;
    }
    Ok(output)
}

fn lower_enum_variable_declaration(
    tokens: &[Token],
    cursor: usize,
    definition: &EnumDefinition,
    initialize: bool,
    environment: &Environment,
) -> Result<Option<(usize, Vec<Token>)>, ExtensionLoweringError> {
    let Some(end) = find_statement_end(tokens, cursor + 2) else {
        return Ok(None);
    };
    let mut depth = 0usize;
    let Some(declarator_tokens) = tokens.get(cursor + 1..end) else {
        return Ok(None);
    };
    for token in declarator_tokens {
        match token.kind {
            TokenKind::LeftParen | TokenKind::LeftSquareBracket | TokenKind::LeftBrace => {
                depth += 1;
            }
            TokenKind::RightParen => {
                if depth == 0 {
                    return Ok(None);
                }
                depth -= 1;
            }
            TokenKind::RightSquareBracket | TokenKind::RightBrace => {
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
    }
    let declarators = split_top_level(declarator_tokens, TokenKind::Comma);
    if declarators.is_empty()
        || declarators.iter().any(|declarator| {
            declarator.is_empty()
                || declarator
                    .first()
                    .is_none_or(|token| token.kind != TokenKind::Identifier)
        })
    {
        return Ok(None);
    }
    let declaration_span = tokens
        .get(cursor)
        .map(|token| token.span)
        .or_else(|| {
            definition
                .variants
                .first()
                .and_then(|variant| variant.value.first())
                .map(|token| token.span)
        })
        .unwrap_or_else(|| Span::new(SourceId::new(0), 0, 0));
    let mut output = vec![token(
        TokenKind::Keyword(definition.backing.keyword()),
        definition.backing.text(),
        declaration_span,
    )];
    for (index, declarator) in declarators.iter().enumerate() {
        let lowered = lower_tokens(declarator, environment)?;
        output.extend(lowered);
        let has_initializer = declarator
            .iter()
            .any(|token| token.kind == TokenKind::Assign);
        if initialize && !has_initializer && declarator.len() == 1 {
            output.push(token(TokenKind::Assign, "=", declaration_span));
            let Some(default_variant) = definition.variants.get(definition.default) else {
                return Err(invalid_range_error(
                    "enum declaration has an invalid default variant",
                ));
            };
            output.extend(default_variant.value.clone());
        }
        if index + 1 < declarators.len() {
            output.push(token(
                TokenKind::Comma,
                ",",
                declarator
                    .last()
                    .map_or(declaration_span, |token| token.span),
            ));
        }
    }
    let Some(end_token) = tokens.get(end).cloned() else {
        return Ok(None);
    };
    output.push(end_token);
    Ok(Some((end + 1, output)))
}

/// Lowers a match expression with statement blocks into an `if` chain and a
/// scalar temporary. Each arm runs its statements in order and stores its final
/// value once.
///
/// Control-flow headers use their own lowering rules. Standalone matches go
/// through `lower_match`.
#[derive(Debug)]
struct LoweredBlockMatch {
    next:   usize,
    name:   String,
    span:   Span,
    prefix: Vec<Token>,
}

/// Rewrite every non-overlapping block-arm match in one semicolon-terminated
/// expression statement. Direct call arguments are ordered from right to
/// left, matching the native VM's argument evaluation order; other operands
/// retain source order.
fn lower_block_matches_in_statement(
    tokens: &[Token],
    first_match: usize,
    environment: &Environment,
) -> Result<Option<(usize, Vec<Token>)>, ExtensionLoweringError> {
    let Some(open) = find_match_open(tokens, first_match + 1) else {
        return Ok(None);
    };
    let Some(close) = matching_delimiter(tokens, open, TokenKind::LeftBrace, TokenKind::RightBrace)
    else {
        return Ok(None);
    };
    if match_statement_context(tokens, first_match, close) {
        return Ok(None);
    }
    let Some((statement_start, statement_end)) = enclosing_statement(tokens, first_match, close)
    else {
        return Ok(None);
    };
    let Some(statement_head) = tokens.get(statement_start) else {
        return Ok(None);
    };
    if matches!(
        statement_head.kind,
        TokenKind::Keyword(
            Keyword::If
                | Keyword::Else
                | Keyword::For
                | Keyword::While
                | Keyword::Do
                | Keyword::Switch
                | Keyword::Case
        )
    ) || ["if", "else", "for", "while", "do", "switch", "case"]
        .iter()
        .any(|word| is_word(statement_head, word))
    {
        return Ok(None);
    }
    if statement_start == first_match || statement_end <= close {
        return Ok(None);
    }
    if inside_control_header(tokens, statement_start) {
        return Ok(None);
    }

    let Some(statement_tokens) = tokens.get(statement_start..statement_end) else {
        return Ok(None);
    };
    let matches = collect_block_matches(statement_tokens, environment)?
        .into_iter()
        .map(|(start, next, lowered)| (start + statement_start, next + statement_start, lowered))
        .collect::<Vec<_>>();
    if matches.is_empty() {
        return Ok(None);
    }

    // Normalize logical and conditional expression contexts before applying
    // the ordinary source-order prefix pass.  The generated match chain must
    // stay behind a short-circuit branch; otherwise a block-arm match in
    // `flag && match ...` would execute even when `flag` is false.  Return,
    // assignment, and call statements are all handled by replacing only their
    // expression slice, so authored statement/control-flow tokens remain in
    // place.
    if let Some((expression_start, expression_end)) =
        statement_expression_range(tokens, statement_start, statement_end)
    {
        if let Some(call) = root_call_arguments(tokens, expression_start, expression_end, &matches)
        {
            let (prefix, expression) = lower_call_with_block_matches_parts(
                tokens,
                expression_start,
                expression_end,
                &call,
                &matches,
                environment,
            )?;
            let mut output = prefix;
            output.extend(
                tokens
                    .get(statement_start..expression_start)
                    .ok_or_else(|| invalid_range_error("statement prefix range is invalid"))?
                    .iter()
                    .cloned(),
            );
            output.extend(expression);
            output.extend(
                tokens
                    .get(expression_end..statement_end)
                    .ok_or_else(|| invalid_range_error("statement suffix range is invalid"))?
                    .iter()
                    .cloned(),
            );
            return Ok(Some((statement_end, output)));
        }
        let expression = tokens
            .get(expression_start..expression_end)
            .ok_or_else(|| invalid_range_error("statement expression range is invalid"))?;
        if contains_block_match(expression, environment)? {
            let (lowered_expression, expression_prefix) =
                lower_condition_with_matches(expression, environment)?;
            let mut output = expression_prefix;
            output.extend(
                tokens
                    .get(statement_start..expression_start)
                    .ok_or_else(|| invalid_range_error("statement prefix range is invalid"))?
                    .iter()
                    .cloned(),
            );
            output.extend(lowered_expression);
            output.extend(
                tokens
                    .get(expression_end..statement_end)
                    .ok_or_else(|| invalid_range_error("statement suffix range is invalid"))?
                    .iter()
                    .cloned(),
            );
            return Ok(Some((statement_end, output)));
        }
    }

    let mut prefix = Vec::new();
    for (_, _, lowered) in &matches {
        prefix.extend(lowered.prefix.iter().cloned());
    }

    let mut rewritten = Vec::new();
    let mut replacement_cursor = statement_start;
    for (start, next, lowered) in &matches {
        rewritten.extend(
            tokens
                .get(replacement_cursor..*start)
                .ok_or_else(|| invalid_range_error("match replacement prefix range is invalid"))?
                .iter()
                .cloned(),
        );
        rewritten.push(token(TokenKind::Identifier, &lowered.name, lowered.span));
        replacement_cursor = *next;
    }
    rewritten.extend(
        tokens
            .get(replacement_cursor..statement_end)
            .ok_or_else(|| invalid_range_error("match replacement suffix range is invalid"))?
            .iter()
            .cloned(),
    );
    prefix.extend(lower_tokens(&rewritten, environment)?);
    Ok(Some((statement_end, prefix)))
}

#[derive(Debug)]
struct DirectCallArguments {
    open:   usize,
    close:  usize,
    ranges: Vec<(usize, usize)>,
}

fn collect_block_matches(
    tokens: &[Token],
    environment: &Environment,
) -> Result<Vec<(usize, usize, LoweredBlockMatch)>, ExtensionLoweringError> {
    let mut matches = Vec::new();
    let mut cursor = 0;
    while cursor < tokens.len() {
        let Some(token) = tokens.get(cursor) else {
            break;
        };
        if !is_word(token, "match") {
            cursor += 1;
            continue;
        }
        let Some(lowered) = lower_block_match_temp(tokens, cursor, environment)? else {
            cursor += 1;
            continue;
        };
        let next = lowered.next;
        matches.push((cursor, next, lowered));
        cursor = next;
    }
    Ok(matches)
}

/// Find a direct call only when the call is the root expression in the given
/// range. Nested calls are left to the branch-aware expression normalizer;
/// hoisting a nested call's argument prefix would otherwise move it in front of
/// a short-circuit or conditional guard.
fn root_call_arguments(
    tokens: &[Token],
    expression_start: usize,
    expression_end: usize,
    matches: &[(usize, usize, LoweredBlockMatch)],
) -> Option<DirectCallArguments> {
    let call = direct_call_arguments(tokens, expression_start, expression_end, matches)?;
    (call.open == expression_start + 1
        && tokens
            .get(expression_start)
            .is_some_and(|token| token.kind == TokenKind::Identifier))
    .then_some(call)
}

fn direct_call_arguments(
    tokens: &[Token],
    statement_start: usize,
    statement_end: usize,
    matches: &[(usize, usize, LoweredBlockMatch)],
) -> Option<DirectCallArguments> {
    let mut cursor = statement_start;
    while cursor < statement_end {
        let Some(token) = tokens.get(cursor) else {
            break;
        };
        let previous = cursor.checked_sub(1).and_then(|index| tokens.get(index));
        if token.kind != TokenKind::LeftParen
            || cursor == statement_start
            || previous.is_none_or(|token| token.kind != TokenKind::Identifier)
        {
            cursor += 1;
            continue;
        }
        let Some(close) =
            matching_delimiter(tokens, cursor, TokenKind::LeftParen, TokenKind::RightParen)
        else {
            break;
        };
        if close >= statement_end {
            cursor += 1;
            continue;
        }
        let Some(argument_tokens) = tokens.get(cursor + 1..close) else {
            cursor += 1;
            continue;
        };
        let args = split_top_level(argument_tokens, TokenKind::Comma);
        let mut argument_ranges = Vec::with_capacity(args.len());
        let mut argument_start = cursor + 1;
        for argument in args {
            let argument_end = argument_start + argument.len();
            if argument_end > close {
                argument_ranges.clear();
                break;
            }
            argument_ranges.push((argument_start, argument_end));
            argument_start = argument_end + 1;
        }
        let mut seen_arguments = BTreeSet::new();
        let all_direct = !matches.is_empty()
            && !argument_ranges.is_empty()
            && matches.iter().all(|(start, next, _)| {
                argument_ranges
                    .iter()
                    .position(|(argument_start, argument_end)| {
                        *start >= *argument_start && *next <= *argument_end
                    })
                    .is_some_and(|argument| seen_arguments.insert(argument))
            });
        if all_direct && seen_arguments.len() == matches.len() {
            return Some(DirectCallArguments {
                open: cursor,
                close,
                ranges: argument_ranges,
            });
        }
        cursor = close + 1;
    }
    None
}

fn lower_call_with_block_matches_parts(
    tokens: &[Token],
    statement_start: usize,
    statement_end: usize,
    call: &DirectCallArguments,
    matches: &[(usize, usize, LoweredBlockMatch)],
    environment: &Environment,
) -> Result<(Vec<Token>, Vec<Token>), ExtensionLoweringError> {
    let mut prefix = Vec::new();
    let mut argument_names = Vec::with_capacity(call.ranges.len());
    for (argument_index, (argument_start, argument_end)) in call.ranges.iter().enumerate().rev() {
        let Some(argument_tokens) = tokens.get(*argument_start..*argument_end) else {
            return Err(invalid_range_error("call argument range is invalid"));
        };
        if is_action_parameter(tokens, call, argument_index, environment)
            && contains_block_match(argument_tokens, environment)?
        {
            let (argument_prefix, expression) =
                lower_expression_with_block_matches(argument_tokens, environment)?;
            let span = expression
                .first()
                .map(|token| token.span)
                .or_else(|| tokens.get(*argument_start).map(|token| token.span))
                .unwrap_or_else(|| Span::new(nwscript::SourceId::new(0), 0, 0));
            let call = register_action_helper(argument_prefix, expression, span, environment)?;
            argument_names.push((argument_index, call));
            continue;
        }
        let argument_match = matches
            .iter()
            .find(|(start, next, _)| *start >= *argument_start && *next <= *argument_end);
        if let Some((match_start, match_end, lowered_match)) = argument_match
            && *argument_start == *match_start
            && *argument_end == *match_end
        {
            prefix.extend(lowered_match.prefix.iter().cloned());
            argument_names.push((
                argument_index,
                vec![token(
                    TokenKind::Identifier,
                    &lowered_match.name,
                    lowered_match.span,
                )],
            ));
            continue;
        }

        let (argument_prefix, expression) =
            lower_expression_with_block_matches(argument_tokens, environment)?;
        prefix.extend(argument_prefix);
        let span = expression
            .first()
            .map(|token| token.span)
            .or_else(|| tokens.get(*argument_start).map(|token| token.span))
            .unwrap_or_else(|| Span::new(nwscript::SourceId::new(0), 0, 0));
        let backing = expression_backing(&expression, environment);
        let name = unique_temporary_name(
            environment,
            &format!("__nwnrs_call_arg_{}_{}", span.source_id.get(), span.start),
        );
        prefix.extend([
            token(TokenKind::Keyword(backing.keyword()), backing.text(), span),
            token(TokenKind::Identifier, &name, span),
            token(TokenKind::Assign, "=", span),
        ]);
        prefix.extend(expression);
        prefix.push(token(TokenKind::Semicolon, ";", span));
        argument_names.push((
            argument_index,
            vec![token(TokenKind::Identifier, &name, span)],
        ));
    }
    argument_names.sort_by_key(|(index, _)| *index);

    let Some(call_prefix) = tokens.get(statement_start..call.open + 1) else {
        return Err(invalid_range_error("call prefix range is invalid"));
    };
    let mut rewritten = call_prefix.to_vec();
    for (index, (_, name)) in argument_names.iter().enumerate() {
        if index > 0 {
            let Some((_, comma)) = call.ranges.get(index - 1) else {
                return Err(invalid_range_error("call separator index is invalid"));
            };
            let Some(comma_token) = tokens.get(*comma) else {
                return Err(invalid_range_error("call separator range is invalid"));
            };
            rewritten.push(comma_token.clone());
        }
        rewritten.extend(name.iter().cloned());
    }
    rewritten.extend(
        tokens
            .get(call.close..statement_end)
            .ok_or_else(|| invalid_range_error("call suffix range is invalid"))?
            .iter()
            .cloned(),
    );
    Ok((prefix, lower_tokens(&rewritten, environment)?))
}

/// Identify an action-typed argument in the engine's standard action carriers.
/// NWScript does not permit `action` parameters in authored function
/// declarations, so every source-valid carrier comes from the engine LangSpec.
fn is_action_parameter(
    tokens: &[Token],
    call: &DirectCallArguments,
    argument_index: usize,
    _environment: &Environment,
) -> bool {
    let Some(name) = call
        .open
        .checked_sub(1)
        .and_then(|position| tokens.get(position))
        .map(|token| token.text.as_str())
    else {
        return false;
    };
    (match name {
        "DelayCommand" | "AssignCommand" => Some(1),
        "ActionDoCommand" | "NWNXPushAction" => Some(0),
        _ => None,
    }) == Some(argument_index)
}

fn register_action_helper(
    prefix: Vec<Token>,
    expression: Vec<Token>,
    span: Span,
    environment: &Environment,
) -> Result<Vec<Token>, ExtensionLoweringError> {
    if expression.is_empty() {
        return Err(lowering_error_with_code(
            &Token::new(TokenKind::Identifier, span, "action"),
            LanguageExtensionDiagnosticCode::InvalidMatch,
            "deferred action expression lowered to an empty body",
        ));
    }
    let captures = action_captures(&prefix, &expression, environment);
    let helper_index = environment.action_helpers.borrow().len();
    let helper_name = unique_temporary_name(
        environment,
        &format!(
            "__nwnrs_action_{}_{}_{}",
            span.source_id.get(),
            span.start,
            helper_index
        ),
    );
    let helper = action_helper_function(&helper_name, &captures, &prefix, &expression, span);
    environment.action_helpers.borrow_mut().push(helper);

    let mut call = vec![
        token(TokenKind::Identifier, &helper_name, span),
        token(TokenKind::LeftParen, "(", span),
    ];
    for (index, (name, _)) in captures.iter().enumerate() {
        if index > 0 {
            call.push(token(TokenKind::Comma, ",", span));
        }
        call.push(token(TokenKind::Identifier, name, span));
    }
    call.push(token(TokenKind::RightParen, ")", span));
    Ok(call)
}

fn action_helper_function(
    name: &str,
    captures: &[(String, Vec<Token>)],
    prefix: &[Token],
    expression: &[Token],
    span: Span,
) -> Vec<Token> {
    let mut output = vec![
        token(TokenKind::Keyword(Keyword::Void), "void", span),
        token(TokenKind::Identifier, name, span),
        token(TokenKind::LeftParen, "(", span),
    ];
    for (index, (capture, ty)) in captures.iter().enumerate() {
        if index > 0 {
            output.push(token(TokenKind::Comma, ",", span));
        }
        output.extend(ty.iter().cloned());
        output.push(token(TokenKind::Identifier, capture, span));
    }
    output.extend([
        token(TokenKind::RightParen, ")", span),
        token(TokenKind::LeftBrace, "{", span),
    ]);
    output.extend(prefix.iter().cloned());
    output.extend(expression.iter().cloned());
    output.push(token(TokenKind::Semicolon, ";", span));
    output.push(token(TokenKind::RightBrace, "}", span));
    output
}

fn action_captures(
    prefix: &[Token],
    expression: &[Token],
    environment: &Environment,
) -> Vec<(String, Vec<Token>)> {
    let mut body = prefix.to_vec();
    body.extend(expression.iter().cloned());
    let mut declared = BTreeSet::new();
    for position in 0..body.len() {
        if let Some((name_position, _)) = capture_declaration_type(&body, position, environment)
            && let Some(name) = body.get(name_position).filter(|token| {
                token.kind == TokenKind::Identifier
                    && !body
                        .get(name_position + 1)
                        .is_some_and(|next| next.kind == TokenKind::LeftParen)
            })
        {
            declared.insert(name.text.clone());
        }
    }

    let mut captures = BTreeMap::new();
    for (position, token) in body.iter().enumerate() {
        if token.kind != TokenKind::Identifier
            || token.text.starts_with("__nwnrs_")
            || declared.contains(&token.text)
            || environment.enums.contains_key(&token.text)
            || environment.structs.contains_key(&token.text)
            || environment.constants.contains_key(&token.text)
            || body
                .get(position.saturating_sub(1))
                .is_some_and(|previous| previous.kind == TokenKind::StructurePartSpecify)
            || body
                .get(position + 1)
                .is_some_and(|next| next.kind == TokenKind::LeftParen)
        {
            continue;
        }
        if let Some(ty) = environment.value_types.get(&token.text) {
            captures.insert(token.text.clone(), ty.clone());
        }
    }
    captures.into_iter().collect()
}

/// Normalize a call argument that contains one or more block-arm matches.
/// Logical/conditional nesting is delegated to the same branch-aware helper
/// used by control-flow headers; ordinary expression operands are then
/// lowered in source order inside the argument's own RTL evaluation slot.
fn lower_expression_with_block_matches(
    expression: &[Token],
    environment: &Environment,
) -> Result<(Vec<Token>, Vec<Token>), ExtensionLoweringError> {
    if !contains_block_match(expression, environment)? {
        return Ok((Vec::new(), lower_tokens(expression, environment)?));
    }

    let matches = collect_block_matches(expression, environment)?;
    if let Some(call) = root_call_arguments(expression, 0, expression.len(), &matches) {
        return lower_call_with_block_matches_parts(
            expression,
            0,
            expression.len(),
            &call,
            &matches,
            environment,
        );
    }
    let (lowered, prefix) = lower_condition_with_matches(expression, environment)?;
    Ok((prefix, lowered))
}

fn expression_backing(tokens: &[Token], environment: &Environment) -> Backing {
    if tokens.iter().any(|token| token.kind == TokenKind::String) {
        Backing::String
    } else if tokens.iter().any(|token| token.kind == TokenKind::Float) {
        Backing::Float
    } else {
        for window in tokens.windows(2) {
            let [function, open] = window else {
                continue;
            };
            if function.kind == TokenKind::Identifier
                && open.kind == TokenKind::LeftParen
                && let Some(enum_name) = environment.function_returns.get(&function.text)
                && let Some(definition) = environment.enums.get(enum_name)
            {
                return definition.backing;
            }
        }
        tokens
            .iter()
            .find_map(|token| {
                (token.kind == TokenKind::Identifier)
                    .then(|| environment.variables.get(&token.text))
                    .flatten()
                    .and_then(|enum_name| environment.enums.get(enum_name))
                    .map(|definition| definition.backing)
            })
            .unwrap_or(Backing::Int)
    }
}

/// Lower one block-arm match to a scalar temporary and an executable `if`
/// chain. Unlike the statement wrapper above, this helper does not assume a
/// semicolon-terminated enclosing statement; condition/header normalization
/// uses it to place the chain at the correct execution point.
fn lower_block_match_temp(
    tokens: &[Token],
    start: usize,
    environment: &Environment,
) -> Result<Option<LoweredBlockMatch>, ExtensionLoweringError> {
    let Some(open) = find_match_open(tokens, start + 1) else {
        return Ok(None);
    };
    let Some(close) = matching_delimiter(tokens, open, TokenKind::LeftBrace, TokenKind::RightBrace)
    else {
        return Ok(None);
    };
    let arms = parse_match_arms(
        tokens
            .get(open + 1..close)
            .ok_or_else(|| invalid_range_error("match arm range is invalid"))?,
        environment,
    )?;
    if !arms.iter().any(|arm| arm.block) {
        return Ok(None);
    }

    let value = lower_tokens(
        tokens
            .get(start + 1..open)
            .ok_or_else(|| invalid_range_error("match value range is invalid"))?,
        environment,
    )?;
    let backing = match_result_backing(&arms, environment);
    let span = tokens
        .get(start)
        .map(|token| token.span)
        .or_else(|| value.first().map(|token| token.span))
        .unwrap_or_else(|| Span::new(nwscript::SourceId::new(0), 0, 0));
    let name = unique_temporary_name(
        environment,
        &format!(
            "__nwnrs_match_result_{}_{}",
            span.source_id.get(),
            span.start
        ),
    );
    let declaration = vec![
        token(TokenKind::Keyword(backing.keyword()), backing.text(), span),
        token(TokenKind::Identifier, &name, span),
        token(TokenKind::Semicolon, ";", span),
    ];

    let mut match_value = value.clone();
    let mut first_scrutinee = None;
    let mut prefix = declaration;
    if expression_has_side_effects(&value) {
        let scrutinee_name = unique_temporary_name(
            environment,
            &format!("__nwnrs_scrutinee_{}_{}", span.source_id.get(), span.start),
        );
        let scrutinee_backing = match_value_backing(&value, environment);
        prefix.extend([
            token(
                TokenKind::Keyword(scrutinee_backing.keyword()),
                scrutinee_backing.text(),
                span,
            ),
            token(TokenKind::Identifier, &scrutinee_name, span),
            token(TokenKind::Semicolon, ";", span),
        ]);
        match_value = vec![token(TokenKind::Identifier, &scrutinee_name, span)];
        let mut assignment = vec![
            token(TokenKind::LeftParen, "(", span),
            token(TokenKind::Identifier, &scrutinee_name, span),
            token(TokenKind::Assign, "=", span),
        ];
        assignment.extend(value);
        assignment.push(token(TokenKind::RightParen, ")", span));
        first_scrutinee = Some(assignment);
    }

    for (index, arm) in arms.iter().enumerate() {
        let final_unconditional_arm = index + 1 == arms.len() && arm.guard.is_none();
        if final_unconditional_arm {
            prefix.extend([
                token(TokenKind::Keyword(Keyword::Else), "else", span),
                token(TokenKind::LeftBrace, "{", span),
            ]);
        } else {
            let condition = match_condition(
                &match_value,
                &arm.patterns,
                arm.guard.as_deref(),
                environment,
                if index == 0 {
                    first_scrutinee.as_deref()
                } else {
                    None
                },
            )?;
            if index == 0 {
                prefix.extend([
                    token(TokenKind::Keyword(Keyword::If), "if", span),
                    token(TokenKind::LeftParen, "(", span),
                ]);
            } else {
                prefix.extend([
                    token(TokenKind::Keyword(Keyword::Else), "else", span),
                    token(TokenKind::Keyword(Keyword::If), "if", span),
                    token(TokenKind::LeftParen, "(", span),
                ]);
            }
            prefix.extend(condition);
            prefix.extend([
                token(TokenKind::RightParen, ")", span),
                token(TokenKind::LeftBrace, "{", span),
            ]);
        }
        prefix.extend(lower_match_assignment_body(
            &arm.body,
            arm.block,
            &name,
            span,
            environment,
        )?);
        prefix.push(token(TokenKind::RightBrace, "}", span));
    }

    Ok(Some(LoweredBlockMatch {
        next: close + 1,
        name,
        span,
        prefix,
    }))
}

fn lower_match_assignment_body(
    body: &[Token],
    block: bool,
    result_name: &str,
    span: Span,
    environment: &Environment,
) -> Result<Vec<Token>, ExtensionLoweringError> {
    let lowered = lower_tokens(body, environment)?;
    let mut output = Vec::new();
    if block {
        let Some(tail_start) = trailing_expression_start(&lowered) else {
            return Ok(lowered);
        };
        let tail = lowered
            .get(tail_start..)
            .ok_or_else(|| invalid_range_error("match arm tail range is invalid"))?;
        if tail.first().is_some_and(|token| {
            token.kind == TokenKind::Keyword(Keyword::Return)
                || token.kind == TokenKind::Keyword(Keyword::Break)
                || token.kind == TokenKind::Keyword(Keyword::Continue)
        }) {
            return Ok(lowered);
        }
        output.extend(
            lowered
                .get(..tail_start)
                .ok_or_else(|| invalid_range_error("match arm prefix range is invalid"))?
                .iter()
                .cloned(),
        );
        output.extend([
            token(TokenKind::Identifier, result_name, span),
            token(TokenKind::Assign, "=", span),
        ]);
        output.extend(tail.iter().cloned());
        output.push(token(TokenKind::Semicolon, ";", span));
    } else {
        output.extend([
            token(TokenKind::Identifier, result_name, span),
            token(TokenKind::Assign, "=", span),
        ]);
        output.extend(lowered);
        output.push(token(TokenKind::Semicolon, ";", span));
    }
    Ok(output)
}

fn match_result_backing(arms: &[MatchArmTokens], environment: &Environment) -> Backing {
    for arm in arms.iter().rev() {
        let body = match lower_tokens(&arm.body, environment) {
            Ok(body) => body,
            Err(_) => continue,
        };
        if let Some(token) = body.iter().rev().find(|token| {
            matches!(
                token.kind,
                TokenKind::Integer | TokenKind::Float | TokenKind::String
            )
        }) {
            return match token.kind {
                TokenKind::Float => Backing::Float,
                TokenKind::String => Backing::String,
                _ => Backing::Int,
            };
        }
    }
    Backing::Int
}

fn enclosing_statement(tokens: &[Token], start: usize, close: usize) -> Option<(usize, usize)> {
    let mut parens = 0usize;
    let mut squares = 0usize;
    let mut statement_start = 0;
    for (index, token) in tokens.iter().enumerate().take(start).rev() {
        match token.kind {
            TokenKind::RightParen => parens += 1,
            TokenKind::LeftParen if parens > 0 => parens -= 1,
            TokenKind::RightSquareBracket => squares += 1,
            TokenKind::LeftSquareBracket if squares > 0 => squares -= 1,
            TokenKind::Semicolon if parens == 0 && squares == 0 => {
                statement_start = index + 1;
                break;
            }
            TokenKind::LeftBrace | TokenKind::RightBrace if parens == 0 && squares == 0 => {
                statement_start = index + 1;
                break;
            }
            _ => {}
        }
    }

    let mut parens = 0usize;
    let mut squares = 0usize;
    let mut braces = 0usize;
    for (index, token) in tokens.iter().enumerate().skip(close + 1) {
        match token.kind {
            TokenKind::LeftParen => parens += 1,
            TokenKind::RightParen if parens > 0 => parens -= 1,
            TokenKind::LeftSquareBracket => squares += 1,
            TokenKind::RightSquareBracket if squares > 0 => squares -= 1,
            TokenKind::LeftBrace => braces += 1,
            TokenKind::RightBrace if braces > 0 => braces -= 1,
            TokenKind::Semicolon if parens == 0 && squares == 0 && braces == 0 => {
                return Some((statement_start, index + 1));
            }
            _ => {}
        }
    }
    None
}

/// Return the expression portion of an ordinary semicolon-terminated
/// statement. Generated prefixes belong immediately before the authored
/// statement, while the expression itself is normalized in place so
/// return/assignment/call syntax remains valid vanilla NSS.
fn statement_expression_range(
    tokens: &[Token],
    statement_start: usize,
    statement_end: usize,
) -> Option<(usize, usize)> {
    let mut end = statement_end;
    if tokens
        .get(end.saturating_sub(1))
        .is_some_and(|token| token.kind == TokenKind::Semicolon)
    {
        end = end.saturating_sub(1);
    }
    if statement_start >= end {
        return None;
    }
    let first = tokens.get(statement_start)?;
    if first.kind == TokenKind::Keyword(Keyword::Return) || is_word(first, "return") {
        return (statement_start + 1 < end).then_some((statement_start + 1, end));
    }

    // A declaration or assignment has a top-level `=`. The left-hand side is
    // authored syntax and must not be fed to the expression normalizer.
    if let Some(assign) = find_top_level(tokens.get(statement_start..end)?, TokenKind::Assign) {
        let expression_start = statement_start + assign + 1;
        return (expression_start < end).then_some((expression_start, end));
    }
    (statement_start < end).then_some((statement_start, end))
}

fn find_match_in_statement(tokens: &[Token], start: usize) -> Option<usize> {
    let mut parens = 0usize;
    let mut squares = 0usize;
    for (index, token) in tokens.iter().enumerate().skip(start) {
        if is_word(token, "match") {
            return Some(index);
        }
        match token.kind {
            TokenKind::LeftParen => parens += 1,
            TokenKind::RightParen if parens > 0 => parens -= 1,
            TokenKind::LeftSquareBracket => squares += 1,
            TokenKind::RightSquareBracket if squares > 0 => squares -= 1,
            TokenKind::LeftBrace if parens == 0 && squares == 0 => return None,
            TokenKind::Semicolon if parens == 0 && squares == 0 => return None,
            _ => {}
        }
    }
    None
}

fn inside_control_header(tokens: &[Token], start: usize) -> bool {
    let mut parens = 0usize;
    for (_index, token) in tokens.iter().enumerate().take(start).rev() {
        match token.kind {
            TokenKind::RightParen => parens += 1,
            TokenKind::LeftParen if parens > 0 => parens -= 1,
            TokenKind::LeftBrace | TokenKind::RightBrace if parens == 0 => return false,
            TokenKind::Keyword(Keyword::For | Keyword::While | Keyword::If) if parens > 0 => {
                return true
            }
            _ if parens == 0 && is_word(token, "for") => return true,
            _ if parens == 0 && is_word(token, "while") => return true,
            _ if parens == 0 && is_word(token, "if") => return true,
            _ => {}
        }
    }
    false
}

type LoweredMatch = (usize, Vec<Token>, Option<Vec<Token>>, bool);

fn lower_match(
    tokens: &[Token],
    start: usize,
    environment: &Environment,
    force_hoist: bool,
) -> Result<LoweredMatch, ExtensionLoweringError> {
    let Some(match_token) = tokens.get(start) else {
        return Err(invalid_range_error("match starts outside the token stream"));
    };
    let match_span = environment
        .match_spans
        .iter()
        .find(|span| {
            span.source_id == match_token.span.source_id
                && span.start <= match_token.span.start
                && span.end >= match_token.span.end
        })
        .copied()
        .unwrap_or(match_token.span);
    let open = find_match_open(tokens, start + 1)
        .ok_or_else(|| lowering_error(match_token, "match expression is missing its arm body"))?;
    let close = matching_delimiter(tokens, open, TokenKind::LeftBrace, TokenKind::RightBrace)
        .ok_or_else(|| lowering_error(match_token, "match expression is missing its closing }"))?;
    let value = lower_tokens(
        tokens
            .get(start + 1..open)
            .ok_or_else(|| invalid_range_error("match value range is invalid"))?,
        environment,
    )?;
    let arms = parse_match_arms(
        tokens
            .get(open + 1..close)
            .ok_or_else(|| invalid_range_error("match arm range is invalid"))?,
        environment,
    )?;
    if arms.is_empty() {
        return Err(lowering_error_with_code(
            match_token,
            LanguageExtensionDiagnosticCode::InvalidMatch,
            "match expression must contain an arm",
        ));
    }
    let all_blocks = arms.iter().all(|arm| arm.block);
    let statement_context = match_statement_context(tokens, start, close);
    let return_context = tokens
        .get(start.saturating_sub(1))
        .is_some_and(|token: &Token| token.kind == TokenKind::Keyword(Keyword::Return));
    let mut prefix = None;
    let mut match_value = value.clone();
    if expression_has_side_effects(&value) && (force_hoist || can_hoist_statement(tokens, start)) {
        let span = value.first().map_or(match_token.span, |token| token.span);
        let name = unique_temporary_name(
            environment,
            &format!("__nwnrs_scrutinee_{}_{}", span.source_id.get(), span.start),
        );
        let backing = match_value_backing(&value, environment);
        // Keep the generated declaration side-effect free.  The scrutinee is
        // assigned at the first condition use below, rather than being
        // evaluated here.  This is important for matches nested in a
        // short-circuit branch, a conditional arm, a native call argument, or
        // a deferred action: a prefix declaration may be moved to the
        // containing statement boundary, but the assignment must remain at
        // the authored execution point.
        let declaration = vec![
            token(TokenKind::Keyword(backing.keyword()), backing.text(), span),
            token(TokenKind::Identifier, &name, span),
            token(TokenKind::Semicolon, ";", span),
        ];
        prefix = Some(declaration);
        match_value = vec![token(TokenKind::Identifier, &name, span)];
    }
    let first_scrutinee = if match_value != value {
        let span = value.first().map_or(match_token.span, |token| token.span);
        let Some(scrutinee) = match_value.first().cloned() else {
            return Err(lowering_error(
                match_token,
                "match scrutinee lowered to an empty expression",
            ));
        };
        let mut assignment = vec![
            token(TokenKind::LeftParen, "(", span),
            scrutinee,
            token(TokenKind::Assign, "=", span),
        ];
        assignment.extend(value.iter().cloned());
        assignment.push(token(TokenKind::RightParen, ")", span));
        Some(assignment)
    } else {
        None
    };
    if return_context && arms.iter().any(|arm| arm.block) {
        let mut statement = Vec::new();
        for (index, arm) in arms.iter().enumerate() {
            let condition = match_condition(
                &match_value,
                &arm.patterns,
                arm.guard.as_deref(),
                environment,
                if index == 0 {
                    first_scrutinee.as_deref()
                } else {
                    None
                },
            )?;
            if index == 0 {
                statement.extend([
                    token(TokenKind::Keyword(Keyword::If), "if", match_span),
                    token(TokenKind::LeftParen, "(", match_span),
                ]);
            } else {
                statement.extend([
                    token(TokenKind::Keyword(Keyword::Else), "else", match_span),
                    token(TokenKind::Keyword(Keyword::If), "if", match_span),
                    token(TokenKind::LeftParen, "(", match_span),
                ]);
            }
            statement.extend(condition);
            statement.extend([
                token(TokenKind::RightParen, ")", match_span),
                token(TokenKind::LeftBrace, "{", match_span),
            ]);
            if arm.block {
                statement.extend(lower_match_return_body(&arm.body, environment, match_span)?);
            } else {
                statement.extend([token(
                    TokenKind::Keyword(Keyword::Return),
                    "return",
                    match_span,
                )]);
                statement.extend(lower_tokens(&arm.body, environment)?);
                statement.push(token(TokenKind::Semicolon, ";", match_span));
            }
            statement.push(token(TokenKind::RightBrace, "}", match_span));
        }
        if arms.last().is_some_and(|arm| arm.guard.is_none()) {
            // The language frontend has already proven exhaustiveness.  A
            // final unconditional arm is emitted as `else` so vanilla flow
            // analysis preserves return-on-all-paths and the arm's block
            // scope.
            let Some(last) = arms.last() else {
                return Err(invalid_range_error("match arms unexpectedly empty"));
            };
            let last_body = lower_match_return_body(&last.body, environment, match_span)?;
            if arms.len() == 1 {
                statement.extend([
                    token(TokenKind::Keyword(Keyword::Else), "else", match_span),
                    token(TokenKind::LeftBrace, "{", match_span),
                ]);
                statement.extend(last_body);
                statement.push(token(TokenKind::RightBrace, "}", match_span));
                return Ok((close + 1, statement, prefix, true));
            }
            let last_condition_start = statement
                .iter()
                .rposition(|token| token.kind == TokenKind::Keyword(Keyword::Else));
            if let Some(last_condition_start) = last_condition_start {
                // Replace the final `else if (condition) { ... }` with an
                // unconditional `else { ... }` while retaining the authored
                // final arm body exactly once.
                statement.truncate(last_condition_start);
                statement.extend([
                    token(TokenKind::Keyword(Keyword::Else), "else", match_span),
                    token(TokenKind::LeftBrace, "{", match_span),
                ]);
                statement.extend(last_body);
                statement.push(token(TokenKind::RightBrace, "}", match_span));
            }
        }
        return Ok((close + 1, statement, prefix, true));
    }
    if all_blocks && statement_context {
        let mut statement = Vec::new();
        for (index, arm) in arms.iter().enumerate() {
            let final_unconditional_arm = index + 1 == arms.len() && arm.guard.is_none();
            if final_unconditional_arm {
                statement.extend([
                    token(TokenKind::Keyword(Keyword::Else), "else", match_span),
                    token(TokenKind::LeftBrace, "{", match_span),
                ]);
                statement.extend(lower_tokens(&arm.body, environment)?);
                statement.push(token(TokenKind::RightBrace, "}", match_span));
                continue;
            }
            let condition = match_condition(
                &match_value,
                &arm.patterns,
                arm.guard.as_deref(),
                environment,
                if index == 0 {
                    first_scrutinee.as_deref()
                } else {
                    None
                },
            )?;
            if index == 0 {
                statement.extend([
                    token(TokenKind::Keyword(Keyword::If), "if", match_span),
                    token(TokenKind::LeftParen, "(", match_span),
                ]);
                statement.extend(condition);
                statement.extend([
                    token(TokenKind::RightParen, ")", match_span),
                    token(TokenKind::LeftBrace, "{", match_span),
                ]);
            } else {
                statement.extend([
                    token(TokenKind::Keyword(Keyword::Else), "else", match_span),
                    token(TokenKind::Keyword(Keyword::If), "if", match_span),
                    token(TokenKind::LeftParen, "(", match_span),
                ]);
                statement.extend(condition);
                statement.extend([
                    token(TokenKind::RightParen, ")", match_span),
                    token(TokenKind::LeftBrace, "{", match_span),
                ]);
            }
            statement.extend(lower_tokens(&arm.body, environment)?);
            statement.push(token(TokenKind::RightBrace, "}", match_span));
        }
        return Ok((close + 1, statement, prefix, false));
    }

    let mut fallback = match_fallback_tokens(&arms, environment, match_span)?;
    for (index, arm) in arms.into_iter().enumerate().rev() {
        let condition = match_condition(
            &match_value,
            &arm.patterns,
            arm.guard.as_deref(),
            environment,
            if index == 0 {
                first_scrutinee.as_deref()
            } else {
                None
            },
        )?;
        let (body, body_prefix) = lower_match_body(&arm.body, environment)?;
        if let Some(body_prefix) = body_prefix {
            append_generated_prefix(&mut prefix, body_prefix);
        }
        let mut replacement = Vec::new();
        replacement.push(token(TokenKind::LeftParen, "(", match_span));
        replacement.extend(condition);
        replacement.push(token(TokenKind::QuestionMark, "?", match_span));
        replacement.extend(body);
        replacement.push(token(TokenKind::Colon, ":", match_span));
        replacement.extend(fallback);
        replacement.push(token(TokenKind::RightParen, ")", match_span));
        fallback = replacement;
    }
    Ok((close + 1, fallback, prefix, false))
}

fn lower_if(
    tokens: &[Token],
    start: usize,
    environment: &Environment,
) -> Result<(usize, Option<Vec<Token>>), ExtensionLoweringError> {
    let Some(open) = tokens
        .get(start + 1)
        .filter(|token| token.kind == TokenKind::LeftParen)
        .map(|_| start + 1)
    else {
        return Ok((start + 1, None));
    };
    let Some(close) = matching_delimiter(tokens, open, TokenKind::LeftParen, TokenKind::RightParen)
    else {
        return Ok((start + 1, None));
    };
    let body_open = close + 1;
    if tokens
        .get(body_open)
        .is_none_or(|token| token.kind != TokenKind::LeftBrace)
    {
        return Ok((start + 1, None));
    }
    let Some(body_close) = matching_delimiter(
        tokens,
        body_open,
        TokenKind::LeftBrace,
        TokenKind::RightBrace,
    ) else {
        return Ok((start + 1, None));
    };
    let Some(condition) = tokens.get(open + 1..close) else {
        return Ok((start + 1, None));
    };
    if !contains_block_match(condition, environment)? {
        return Ok((start + 1, None));
    }
    let (lowered_condition, prefix) = lower_condition_with_matches(condition, environment)?;
    let Some(start_token) = tokens.get(start) else {
        return Ok((start + 1, None));
    };
    let span = start_token.span;
    let mut output = prefix;
    output.extend([start_token.clone(), token(TokenKind::LeftParen, "(", span)]);
    output.extend(lowered_condition);
    output.extend([
        token(TokenKind::RightParen, ")", span),
        token(TokenKind::LeftBrace, "{", span),
    ]);
    output.extend(lower_tokens(
        tokens
            .get(body_open + 1..body_close)
            .ok_or_else(|| invalid_range_error("if body range is invalid"))?,
        environment,
    )?);
    output.push(token(TokenKind::RightBrace, "}", span));

    // A generated prefix for an `else if` condition must stay inside the
    // authored else branch. Emitting it after a bare `else` would produce
    // `else int tmp; if (...)`, which is not valid vanilla NSS and would also
    // run the branch normalization unconditionally.
    let mut next = body_close + 1;
    if tokens.get(next).is_some_and(|token| {
        token.kind == TokenKind::Keyword(Keyword::Else) || is_word(token, "else")
    }) && tokens
        .get(next + 1)
        .is_some_and(|token| token.kind == TokenKind::Keyword(Keyword::If) || is_word(token, "if"))
        && let (else_next, Some(else_replacement)) = lower_if(tokens, next + 1, environment)?
    {
        let Some(else_token) = tokens.get(next).cloned() else {
            return Ok((next, Some(output)));
        };
        output.extend([else_token, token(TokenKind::LeftBrace, "{", span)]);
        output.extend(else_replacement);
        output.push(token(TokenKind::RightBrace, "}", span));
        next = else_next;
    }
    Ok((next, Some(output)))
}

/// Rewrites a loop as `while (1) { ... if (!(condition)) break; ... }` so an
/// expression with side effects runs once per iteration. The original body
/// scope and behavior of `break` and `continue` stay intact.
fn lower_while(
    tokens: &[Token],
    start: usize,
    environment: &Environment,
) -> Result<(usize, Option<Vec<Token>>), ExtensionLoweringError> {
    let Some(open) = tokens
        .get(start + 1)
        .filter(|token| token.kind == TokenKind::LeftParen)
        .map(|_| start + 1)
    else {
        return Ok((start + 1, None));
    };
    let Some(close) = matching_delimiter(tokens, open, TokenKind::LeftParen, TokenKind::RightParen)
    else {
        return Ok((start + 1, None));
    };
    let body_open = close + 1;
    if tokens
        .get(body_open)
        .is_none_or(|token| token.kind != TokenKind::LeftBrace)
    {
        return Ok((start + 1, None));
    }
    let Some(body_close) = matching_delimiter(
        tokens,
        body_open,
        TokenKind::LeftBrace,
        TokenKind::RightBrace,
    ) else {
        return Ok((start + 1, None));
    };
    let Some(condition) = tokens.get(open + 1..close) else {
        return Ok((start + 1, None));
    };
    let has_match = condition.iter().any(|token| is_word(token, "match"));
    let has_dynamic_conversion = condition.windows(2).any(|window| {
        let [name, open] = window else {
            return false;
        };
        name.kind == TokenKind::Identifier
            && environment.enums.contains_key(&name.text)
            && open.kind == TokenKind::LeftParen
    });
    if !has_match && !has_dynamic_conversion {
        return Ok((start + 1, None));
    }

    let Some(start_token) = tokens.get(start) else {
        return Ok((start + 1, None));
    };
    let span = start_token.span;
    let mut prefix = Vec::new();
    let lowered_condition = if has_match {
        let (replacement, match_prefix) = lower_condition_with_matches(condition, environment)?;
        prefix.extend(match_prefix);
        replacement
    } else {
        let (rewritten, conversion_prefix) = hoist_loop_conversion(condition, environment)?;
        prefix.extend(conversion_prefix);
        lower_tokens(&rewritten, environment)?
    };

    let mut output = vec![
        start_token.clone(),
        token(TokenKind::LeftParen, "(", span),
        token(TokenKind::Integer, "1", span),
        token(TokenKind::RightParen, ")", span),
        token(TokenKind::LeftBrace, "{", span),
    ];
    output.extend(prefix);
    output.extend([
        token(TokenKind::Keyword(Keyword::If), "if", span),
        token(TokenKind::LeftParen, "(", span),
        token(TokenKind::BooleanNot, "!", span),
        token(TokenKind::LeftParen, "(", span),
    ]);
    output.extend(lowered_condition);
    output.extend([
        token(TokenKind::RightParen, ")", span),
        token(TokenKind::RightParen, ")", span),
        token(TokenKind::Keyword(Keyword::Break), "break", span),
        token(TokenKind::Semicolon, ";", span),
    ]);
    // Keep the authored body braces in the rewritten loop.  Besides preserving
    // the original scope, they provide the statement-boundary context needed
    // for a nested block-arm match to remain an `if` statement rather than
    // being interpreted as a conditional expression.
    output.extend(lower_tokens(
        tokens
            .get(body_open..=body_close)
            .ok_or_else(|| invalid_range_error("while body range is invalid"))?,
        environment,
    )?);
    output.push(token(TokenKind::RightBrace, "}", span));
    Ok((body_close + 1, Some(output)))
}

/// Normalize an extension expression in a braced `for` condition into a vanilla
/// loop condition whose effectful scrutinee/conversion is evaluated once per
/// iteration. The declaration prefix belongs inside the generated loop body;
/// putting it in the `for` initializer would make the header syntactically
/// invalid and would evaluate it only once.
fn lower_for(
    tokens: &[Token],
    start: usize,
    environment: &Environment,
) -> Result<(usize, Option<Vec<Token>>), ExtensionLoweringError> {
    let Some(open) = tokens
        .get(start + 1)
        .filter(|token| token.kind == TokenKind::LeftParen)
        .map(|_| start + 1)
    else {
        return Ok((start + 1, None));
    };
    let Some(close) = matching_delimiter(tokens, open, TokenKind::LeftParen, TokenKind::RightParen)
    else {
        return Ok((start + 1, None));
    };
    let Some(header_tokens) = tokens.get(open + 1..close) else {
        return Ok((start + 1, None));
    };
    let header = split_top_level(header_tokens, TokenKind::Semicolon);
    let [init, condition, update] = header.as_slice() else {
        return Ok((start + 1, None));
    };
    let has_match = condition.iter().any(|token| is_word(token, "match"));
    let has_dynamic_conversion = condition.windows(2).any(|window| {
        let [name, open] = window else {
            return false;
        };
        name.kind == TokenKind::Identifier
            && environment.enums.contains_key(&name.text)
            && open.kind == TokenKind::LeftParen
    });
    if !has_match && !has_dynamic_conversion {
        return Ok((start + 1, None));
    }
    let body_open = close + 1;
    if tokens
        .get(body_open)
        .is_none_or(|token| token.kind != TokenKind::LeftBrace)
    {
        return Ok((start + 1, None));
    }
    let Some(body_close) = matching_delimiter(
        tokens,
        body_open,
        TokenKind::LeftBrace,
        TokenKind::RightBrace,
    ) else {
        return Ok((start + 1, None));
    };

    let Some(start_token) = tokens.get(start) else {
        return Ok((start + 1, None));
    };
    let span = start_token.span;
    let mut prefix = Vec::new();
    let lowered_condition = if has_match {
        let (replacement, match_prefix) = lower_condition_with_matches(condition, environment)?;
        prefix.extend(match_prefix);
        replacement
    } else {
        let (rewritten, conversion_prefix) = hoist_loop_conversion(condition, environment)?;
        prefix.extend(conversion_prefix);
        lower_tokens(&rewritten, environment)?
    };

    let lowered_init = lower_tokens(init, environment)?;
    let lowered_update = lower_tokens(update, environment)?;
    let mut output = vec![start_token.clone(), token(TokenKind::LeftParen, "(", span)];
    output.extend(lowered_init);
    output.push(token(TokenKind::Semicolon, ";", span));
    output.extend([
        token(TokenKind::Integer, "1", span),
        token(TokenKind::Semicolon, ";", span),
    ]);
    output.extend(lowered_update);
    output.extend([
        token(TokenKind::RightParen, ")", span),
        token(TokenKind::LeftBrace, "{", span),
    ]);
    output.extend(prefix);
    output.extend([
        token(TokenKind::Keyword(Keyword::If), "if", span),
        token(TokenKind::LeftParen, "(", span),
        token(TokenKind::BooleanNot, "!", span),
        token(TokenKind::LeftParen, "(", span),
    ]);
    output.extend(lowered_condition);
    output.extend([
        token(TokenKind::RightParen, ")", span),
        token(TokenKind::RightParen, ")", span),
        token(TokenKind::Keyword(Keyword::Break), "break", span),
        token(TokenKind::Semicolon, ";", span),
    ]);
    // Keep the authored body braces so its local scope and continue target
    // remain those of the native `for` loop.
    output.extend(lower_tokens(
        tokens
            .get(body_open..=body_close)
            .ok_or_else(|| invalid_range_error("for body range is invalid"))?,
        environment,
    )?);
    output.push(token(TokenKind::RightBrace, "}", span));
    Ok((body_close + 1, Some(output)))
}

/// Lower every match nested in a loop condition while keeping declarations
/// separate from the expression. A side-effectful scrutinee is assigned at its
/// first condition use, so short-circuit and conditional branches still control
/// whether it runs.
fn lower_condition_with_matches(
    condition: &[Token],
    environment: &Environment,
) -> Result<(Vec<Token>, Vec<Token>), ExtensionLoweringError> {
    if condition
        .first()
        .is_some_and(|token| token.kind == TokenKind::LeftParen)
        && matching_delimiter(condition, 0, TokenKind::LeftParen, TokenKind::RightParen)
            == Some(condition.len().saturating_sub(1))
    {
        let inner_tokens = condition
            .get(1..condition.len() - 1)
            .ok_or_else(|| invalid_range_error("parenthesized condition range is invalid"))?;
        let (inner, prefix) = lower_condition_with_matches(inner_tokens, environment)?;
        let span = condition.first().map_or_else(
            || Span::new(nwscript::SourceId::new(0), 0, 0),
            |token| token.span,
        );
        let mut expression = vec![token(TokenKind::LeftParen, "(", span)];
        expression.extend(inner);
        expression.push(token(TokenKind::RightParen, ")", span));
        return Ok((expression, prefix));
    }

    if let Some(operator) = top_level_operator(condition, TokenKind::LogicalAnd) {
        let left = condition
            .get(..operator)
            .ok_or_else(|| invalid_range_error("logical-left condition range is invalid"))?;
        let right = condition
            .get(operator + 1..)
            .ok_or_else(|| invalid_range_error("logical-right condition range is invalid"))?;
        let right_has_block = contains_block_match(right, environment)?;
        let left_has_block = contains_block_match(left, environment)?;
        if right_has_block {
            let (left_expression, mut prefix) = lower_condition_with_matches(left, environment)?;
            let (right_expression, right_prefix) =
                lower_condition_with_matches(right, environment)?;
            let span = condition
                .first()
                .map(|token| token.span)
                .unwrap_or_else(|| Span::new(nwscript::SourceId::new(0), 0, 0));
            let name = unique_temporary_name(
                environment,
                &format!("__nwnrs_condition_{}_{}", span.source_id.get(), span.start),
            );
            prefix.extend([
                token(TokenKind::Keyword(Keyword::Int), "int", span),
                token(TokenKind::Identifier, &name, span),
                token(TokenKind::Assign, "=", span),
                token(TokenKind::Integer, "0", span),
                token(TokenKind::Semicolon, ";", span),
                token(TokenKind::Keyword(Keyword::If), "if", span),
                token(TokenKind::LeftParen, "(", span),
            ]);
            prefix.extend(left_expression);
            prefix.extend([
                token(TokenKind::RightParen, ")", span),
                token(TokenKind::LeftBrace, "{", span),
            ]);
            prefix.extend(right_prefix);
            prefix.extend([
                token(TokenKind::Identifier, &name, span),
                token(TokenKind::Assign, "=", span),
            ]);
            prefix.extend(right_expression);
            prefix.extend([
                token(TokenKind::Semicolon, ";", span),
                token(TokenKind::RightBrace, "}", span),
            ]);
            return Ok((vec![token(TokenKind::Identifier, &name, span)], prefix));
        }
        if left_has_block {
            let (left_expression, prefix) = lower_condition_with_matches(left, environment)?;
            let right_expression = lower_tokens(right, environment)?;
            let mut expression = left_expression;
            expression.push(
                condition
                    .get(operator)
                    .cloned()
                    .ok_or_else(|| invalid_range_error("logical operator is out of range"))?,
            );
            expression.extend(right_expression);
            return Ok((expression, prefix));
        }
    }
    if let Some(operator) = top_level_operator(condition, TokenKind::LogicalOr) {
        let left = condition
            .get(..operator)
            .ok_or_else(|| invalid_range_error("logical-left condition range is invalid"))?;
        let right = condition
            .get(operator + 1..)
            .ok_or_else(|| invalid_range_error("logical-right condition range is invalid"))?;
        let right_has_block = contains_block_match(right, environment)?;
        let left_has_block = contains_block_match(left, environment)?;
        if right_has_block {
            let (left_expression, mut prefix) = lower_condition_with_matches(left, environment)?;
            let (right_expression, right_prefix) =
                lower_condition_with_matches(right, environment)?;
            let span = condition
                .first()
                .map(|token| token.span)
                .unwrap_or_else(|| Span::new(nwscript::SourceId::new(0), 0, 0));
            let name = unique_temporary_name(
                environment,
                &format!("__nwnrs_condition_{}_{}", span.source_id.get(), span.start),
            );
            prefix.extend([
                token(TokenKind::Keyword(Keyword::Int), "int", span),
                token(TokenKind::Identifier, &name, span),
                token(TokenKind::Assign, "=", span),
                token(TokenKind::Integer, "1", span),
                token(TokenKind::Semicolon, ";", span),
                token(TokenKind::Keyword(Keyword::If), "if", span),
                token(TokenKind::LeftParen, "(", span),
                token(TokenKind::BooleanNot, "!", span),
                token(TokenKind::LeftParen, "(", span),
            ]);
            prefix.extend(left_expression);
            prefix.extend([
                token(TokenKind::RightParen, ")", span),
                token(TokenKind::RightParen, ")", span),
                token(TokenKind::LeftBrace, "{", span),
            ]);
            prefix.extend(right_prefix);
            prefix.extend([
                token(TokenKind::Identifier, &name, span),
                token(TokenKind::Assign, "=", span),
            ]);
            prefix.extend(right_expression);
            prefix.extend([
                token(TokenKind::Semicolon, ";", span),
                token(TokenKind::RightBrace, "}", span),
            ]);
            return Ok((vec![token(TokenKind::Identifier, &name, span)], prefix));
        }
        if left_has_block {
            let (left_expression, prefix) = lower_condition_with_matches(left, environment)?;
            let right_expression = lower_tokens(right, environment)?;
            let mut expression = left_expression;
            expression.push(
                condition
                    .get(operator)
                    .cloned()
                    .ok_or_else(|| invalid_range_error("logical operator is out of range"))?,
            );
            expression.extend(right_expression);
            return Ok((expression, prefix));
        }
    }
    if let Some(question) = find_top_level(condition, TokenKind::QuestionMark)
        && let Some(colon_relative) = find_top_level(
            condition
                .get(question + 1..)
                .ok_or_else(|| invalid_range_error("conditional range is invalid"))?,
            TokenKind::Colon,
        )
    {
        let colon = question + 1 + colon_relative;
        let condition_part = condition
            .get(..question)
            .ok_or_else(|| invalid_range_error("conditional condition range is invalid"))?;
        let then_part = condition
            .get(question + 1..colon)
            .ok_or_else(|| invalid_range_error("conditional then range is invalid"))?;
        let else_part = condition
            .get(colon + 1..)
            .ok_or_else(|| invalid_range_error("conditional else range is invalid"))?;
        if contains_block_match(then_part, environment)?
            || contains_block_match(else_part, environment)?
        {
            let (condition_expression, mut prefix) =
                lower_condition_with_matches(condition_part, environment)?;
            let (then_expression, then_prefix) =
                lower_condition_with_matches(then_part, environment)?;
            let (else_expression, else_prefix) =
                lower_condition_with_matches(else_part, environment)?;
            let span = condition
                .first()
                .map(|token| token.span)
                .unwrap_or_else(|| Span::new(nwscript::SourceId::new(0), 0, 0));
            let name = unique_temporary_name(
                environment,
                &format!("__nwnrs_condition_{}_{}", span.source_id.get(), span.start),
            );
            let backing = expression_backing(&then_expression, environment);
            prefix.extend([
                token(TokenKind::Keyword(backing.keyword()), backing.text(), span),
                token(TokenKind::Identifier, &name, span),
                token(TokenKind::Semicolon, ";", span),
                token(TokenKind::Keyword(Keyword::If), "if", span),
                token(TokenKind::LeftParen, "(", span),
            ]);
            prefix.extend(condition_expression);
            prefix.extend([
                token(TokenKind::RightParen, ")", span),
                token(TokenKind::LeftBrace, "{", span),
            ]);
            prefix.extend(then_prefix);
            prefix.extend([
                token(TokenKind::Identifier, &name, span),
                token(TokenKind::Assign, "=", span),
            ]);
            prefix.extend(then_expression);
            prefix.extend([
                token(TokenKind::Semicolon, ";", span),
                token(TokenKind::RightBrace, "}", span),
                token(TokenKind::Keyword(Keyword::Else), "else", span),
                token(TokenKind::LeftBrace, "{", span),
            ]);
            prefix.extend(else_prefix);
            prefix.extend([
                token(TokenKind::Identifier, &name, span),
                token(TokenKind::Assign, "=", span),
            ]);
            prefix.extend(else_expression);
            prefix.extend([
                token(TokenKind::Semicolon, ";", span),
                token(TokenKind::RightBrace, "}", span),
            ]);
            return Ok((vec![token(TokenKind::Identifier, &name, span)], prefix));
        }
    }

    if let Some(operator) = top_level_eager_binary_operator(condition) {
        let left = condition
            .get(..operator)
            .ok_or_else(|| invalid_range_error("binary-left condition range is invalid"))?;
        let right = condition
            .get(operator + 1..)
            .ok_or_else(|| invalid_range_error("binary-right condition range is invalid"))?;
        if contains_block_match(left, environment)? || contains_block_match(right, environment)? {
            let (left_expression, mut prefix) = lower_condition_with_matches(left, environment)?;
            let (right_expression, right_prefix) =
                lower_condition_with_matches(right, environment)?;
            // If the right operand contains a generated chain, evaluate an
            // effectful left operand first.  NWScript evaluates ordinary
            // binary operands left-to-right; leaving the call in the final
            // expression would otherwise let the right-side prefix run first.
            let span = condition
                .first()
                .map(|token| token.span)
                .unwrap_or_else(|| Span::new(nwscript::SourceId::new(0), 0, 0));
            let mut left_expression = left_expression;
            if !right_prefix.is_empty() && expression_has_side_effects(&left_expression) {
                let name = unique_temporary_name(
                    environment,
                    &format!("__nwnrs_operand_{}_{}", span.source_id.get(), span.start),
                );
                prefix.extend([
                    token(
                        TokenKind::Keyword(
                            expression_backing(&left_expression, environment).keyword(),
                        ),
                        expression_backing(&left_expression, environment).text(),
                        span,
                    ),
                    token(TokenKind::Identifier, &name, span),
                    token(TokenKind::Assign, "=", span),
                ]);
                prefix.extend(left_expression);
                prefix.push(token(TokenKind::Semicolon, ";", span));
                left_expression = vec![token(TokenKind::Identifier, &name, span)];
            }
            prefix.extend(right_prefix);
            let mut expression = vec![token(TokenKind::LeftParen, "(", span)];
            expression.extend(left_expression);
            expression.extend([
                token(TokenKind::RightParen, ")", span),
                condition
                    .get(operator)
                    .cloned()
                    .ok_or_else(|| invalid_range_error("binary operator is out of range"))?,
                token(TokenKind::LeftParen, "(", span),
            ]);
            expression.extend(right_expression);
            expression.push(token(TokenKind::RightParen, ")", span));
            return Ok((expression, prefix));
        }
    }

    let condition_matches = collect_block_matches(condition, environment)?;
    if let Some(call) = root_call_arguments(condition, 0, condition.len(), &condition_matches) {
        let (prefix, expression) = lower_call_with_block_matches_parts(
            condition,
            0,
            condition.len(),
            &call,
            &condition_matches,
            environment,
        )?;
        return Ok((expression, prefix));
    }

    let mut rewritten = Vec::with_capacity(condition.len());
    let mut prefix = Vec::new();
    let mut cursor = 0;
    while cursor < condition.len() {
        let Some(current) = condition.get(cursor) else {
            break;
        };
        if is_word(current, "match") {
            if let Some(lowered) = lower_block_match_temp(condition, cursor, environment)? {
                prefix.extend(lowered.prefix);
                rewritten.push(token(TokenKind::Identifier, &lowered.name, lowered.span));
                cursor = lowered.next;
                continue;
            }
            let (next, replacement, match_prefix, _) =
                lower_match(condition, cursor, environment, true)?;
            if next <= cursor {
                return Err(lowering_error(
                    current,
                    "match lowering did not advance the loop condition",
                ));
            }
            if let Some(match_prefix) = match_prefix {
                prefix.extend(match_prefix);
            }
            rewritten.extend(replacement);
            cursor = next;
        } else {
            rewritten.push(current.clone());
            cursor += 1;
        }
    }
    Ok((lower_tokens(&rewritten, environment)?, prefix))
}

/// Hoist the first effectful enum conversion in a loop condition. The rewritten
/// conversion remains in the condition so its fallback is still lazy; only its
/// input expression is moved into the loop body.
fn hoist_loop_conversion(
    condition: &[Token],
    environment: &Environment,
) -> Result<(Vec<Token>, Vec<Token>), ExtensionLoweringError> {
    let mut rewritten = condition.to_vec();
    for cursor in 0..condition.len() {
        let Some(enum_token) = condition.get(cursor) else {
            break;
        };
        let Some(open) = condition
            .get(cursor + 1)
            .filter(|token| token.kind == TokenKind::LeftParen)
            .map(|_| cursor + 1)
        else {
            continue;
        };
        let Some(definition) = environment.enums.get(&enum_token.text) else {
            continue;
        };
        let Some(close) =
            matching_delimiter(condition, open, TokenKind::LeftParen, TokenKind::RightParen)
        else {
            continue;
        };
        let Some(arguments) = condition.get(open + 1..close) else {
            continue;
        };
        let pieces = split_top_level(arguments, TokenKind::Comma);
        let Some(value) = pieces.first().filter(|value| !value.is_empty()) else {
            continue;
        };
        if !expression_has_side_effects(value) {
            continue;
        }
        let span = value.first().map_or(enum_token.span, |token| token.span);
        let name = unique_temporary_name(
            environment,
            &format!("__nwnrs_convert_{}_{}", span.source_id.get(), span.start),
        );
        let mut declaration = vec![
            token(
                TokenKind::Keyword(definition.backing.keyword()),
                definition.backing.text(),
                span,
            ),
            token(TokenKind::Identifier, &name, span),
            token(TokenKind::Assign, "=", span),
        ];
        declaration.extend(lower_tokens(value, environment)?);
        declaration.push(token(TokenKind::Semicolon, ";", span));
        let Some(open_token) = condition.get(open).cloned() else {
            continue;
        };
        let Some(close_token) = condition.get(close).cloned() else {
            continue;
        };
        let mut replacement = vec![enum_token.clone(), open_token];
        replacement.push(token(TokenKind::Identifier, &name, span));
        if let Some(remainder) = pieces.get(1) {
            replacement.push(token(TokenKind::Comma, ",", enum_token.span));
            replacement.extend(remainder.clone());
        }
        replacement.push(close_token);
        rewritten.splice(cursor..=close, replacement);
        return Ok((rewritten, declaration));
    }
    Ok((rewritten, Vec::new()))
}

/// Convert a braced match-arm body into an expression suitable for a
/// conditional-expression arm. The common statement forms used by extended
/// NWScript (`return value;` and a temporary declaration followed by its tail)
/// are normalized without losing their authored evaluation order.
fn lower_match_body(
    body: &[Token],
    environment: &Environment,
) -> Result<(Vec<Token>, Option<Vec<Token>>), ExtensionLoweringError> {
    let lowered = lower_tokens(body, environment)?;
    // `{ int temporary = expression; temporary + 1 }` is normalized into an
    // assignment-backed ANF expression.  The generated temporary is declared
    // at the containing statement boundary, while its initializer remains in
    // the selected conditional arm.  This preserves one evaluation even when
    // the tail refers to the local more than once (`x + x`).
    if let Some(assign) = lowered
        .iter()
        .position(|token| token.kind == TokenKind::Assign)
        && assign > 1
        && matches!(
            lowered.get(assign - 2).map(|token| &token.kind),
            Some(TokenKind::Keyword(
                Keyword::Int | Keyword::Float | Keyword::String
            ))
        )
        && lowered
            .get(assign + 1..)
            .and_then(|tail| find_top_level(tail, TokenKind::Semicolon))
            .is_some()
    {
        let Some(semicolon_offset) = lowered
            .get(assign + 1..)
            .and_then(|tail| find_top_level(tail, TokenKind::Semicolon))
        else {
            return Ok((lowered, None));
        };
        let semicolon = assign + 1 + semicolon_offset;
        let (Some(name_token), Some(type_token), Some(initializer), Some(tail)) = (
            assign.checked_sub(1).and_then(|index| lowered.get(index)),
            assign.checked_sub(2).and_then(|index| lowered.get(index)),
            lowered.get(assign + 1..semicolon),
            lowered.get(semicolon + 1..),
        ) else {
            return Ok((lowered, None));
        };
        let name = name_token.text.clone();
        let span = name_token.span;
        let generated_name = unique_temporary_name(
            environment,
            &format!("__nwnrs_match_arm_{}_{}", span.source_id.get(), span.start),
        );
        let mut prefix = vec![type_token.clone()];
        prefix.push(token(TokenKind::Identifier, &generated_name, span));
        prefix.push(token(TokenKind::Semicolon, ";", span));
        let mut substituted = Vec::with_capacity(tail.len());
        let mut first_use = true;
        for tail_token in tail.iter().cloned() {
            if tail_token.kind == TokenKind::Identifier && tail_token.text == name {
                if first_use {
                    substituted.extend([
                        token(TokenKind::LeftParen, "(", span),
                        token(TokenKind::Identifier, &generated_name, span),
                        token(TokenKind::Assign, "=", span),
                    ]);
                    substituted.extend(initializer.iter().cloned());
                    substituted.push(token(TokenKind::RightParen, ")", span));
                    first_use = false;
                } else {
                    substituted.push(token(TokenKind::Identifier, &generated_name, span));
                }
            } else {
                substituted.push(tail_token);
            }
        }
        if !first_use {
            return Ok((substituted, Some(prefix)));
        }
    }
    Ok((lowered, None))
}

fn lower_match_return_body(
    body: &[Token],
    environment: &Environment,
    span: Span,
) -> Result<Vec<Token>, ExtensionLoweringError> {
    let lowered = lower_tokens(body, environment)?;
    let Some(tail_start) = trailing_expression_start(&lowered) else {
        return Ok(lowered);
    };
    let Some(tail) = lowered.get(tail_start..) else {
        return Ok(lowered);
    };
    if tail.is_empty() {
        return Ok(lowered);
    }
    // A block that already ends in an authored `return` is a complete
    // control-flow arm, not an implicit tail expression.  In particular,
    // `{ return value; }` must not become `{ return return value; }` after
    // the match is rewritten into an `if` chain.
    if tail
        .first()
        .is_some_and(|token| token.kind == TokenKind::Keyword(Keyword::Return))
    {
        return Ok(lowered);
    }
    let Some(prefix) = lowered.get(..tail_start) else {
        return Ok(lowered);
    };
    let mut output = prefix.to_vec();
    output.push(token(TokenKind::Keyword(Keyword::Return), "return", span));
    output.extend(tail.iter().cloned());
    output.push(token(TokenKind::Semicolon, ";", span));
    Ok(output)
}

fn trailing_expression_start(tokens: &[Token]) -> Option<usize> {
    let mut end = tokens.len();
    while end > 0
        && tokens
            .get(end - 1)
            .is_some_and(|token| token.kind == TokenKind::Semicolon)
    {
        end -= 1;
    }
    if end == 0 {
        return None;
    }
    let mut brace_depth = 0usize;
    let mut paren_depth = 0usize;
    let mut tail_start = 0usize;
    for (index, token) in tokens.iter().take(end).enumerate() {
        match token.kind {
            TokenKind::LeftBrace => brace_depth += 1,
            TokenKind::RightBrace => {
                brace_depth = brace_depth.saturating_sub(1);
                if brace_depth == 0 && paren_depth == 0 {
                    tail_start = index + 1;
                }
            }
            TokenKind::LeftParen => paren_depth += 1,
            TokenKind::RightParen => paren_depth = paren_depth.saturating_sub(1),
            TokenKind::Semicolon if brace_depth == 0 && paren_depth == 0 => {
                tail_start = index + 1;
            }
            _ => {}
        }
    }
    (tail_start < end).then_some(tail_start)
}

/// Supply a typed, side-effect-free fallback for the conditional chain used
/// to represent an expression match. Extended matches are exhaustive, so
/// this value is unreachable for a well-typed enum; it still must have the
/// same scalar type as every authored arm for the strict vanilla semantic
/// pass to accept the generated conditional expression.
fn match_fallback_tokens(
    arms: &[MatchArmTokens],
    environment: &Environment,
    span: Span,
) -> Result<Vec<Token>, ExtensionLoweringError> {
    for arm in arms {
        let (body, _) = lower_match_body(&arm.body, environment)?;
        if let Some(last_scalar) = body.iter().rev().find(|token| {
            matches!(
                token.kind,
                TokenKind::Integer | TokenKind::Float | TokenKind::String
            )
        }) {
            return Ok(match last_scalar.kind {
                TokenKind::String => vec![token(TokenKind::String, "\"\"", span)],
                TokenKind::Float => vec![token(TokenKind::Float, "0.0f", span)],
                _ => integer_tokens(0, span),
            });
        }
    }
    Ok(integer_tokens(0, span))
}

fn expression_has_side_effects(tokens: &[Token]) -> bool {
    tokens.iter().enumerate().any(|(index, token)| {
        matches!(
            token.kind,
            TokenKind::Increment
                | TokenKind::Decrement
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
        ) || (token.kind == TokenKind::LeftParen
            && index > 0
            && tokens
                .get(index.saturating_sub(1))
                .is_some_and(|previous| previous.kind == TokenKind::Identifier))
    })
}

fn match_value_backing(value: &[Token], environment: &Environment) -> Backing {
    value
        .iter()
        .find_map(|token| {
            (token.kind == TokenKind::Identifier)
                .then(|| environment.variables.get(&token.text))
                .flatten()
                .and_then(|name| environment.enums.get(name))
                .map(|definition| definition.backing)
        })
        .unwrap_or_else(|| {
            value
                .first()
                .map_or(Backing::Int, |token| match token.kind {
                    TokenKind::Float => Backing::Float,
                    TokenKind::String => Backing::String,
                    _ => Backing::Int,
                })
        })
}

fn match_statement_context(tokens: &[Token], start: usize, close: usize) -> bool {
    let previous = start.checked_sub(1).and_then(|index| tokens.get(index));
    let next = tokens.get(close + 1);
    let expression_prefix = previous.is_some_and(|token| {
        matches!(
            token.kind,
            TokenKind::Keyword(Keyword::Return)
                | TokenKind::Assign
                | TokenKind::Comma
                | TokenKind::LeftParen
                | TokenKind::QuestionMark
                | TokenKind::Colon
                | TokenKind::Plus
                | TokenKind::Minus
                | TokenKind::LogicalAnd
                | TokenKind::LogicalOr
        )
    });
    // A match immediately following a statement boundary is a statement even
    // when the next authored statement starts with an identifier/keyword (the
    // common `match ... { ... } result = ...;` shape).  `return match ...;`,
    // `x = match ...;`, and matches nested in an expression remain expression
    // contexts because their preceding token is an operator/delimiter.
    let statement_boundary = previous.is_none_or(|token| {
        matches!(
            token.kind,
            TokenKind::Semicolon | TokenKind::LeftBrace | TokenKind::RightBrace
        )
    });
    let next_is_expression_continuation = next.is_some_and(|token| {
        matches!(
            token.kind,
            TokenKind::RightParen
                | TokenKind::RightSquareBracket
                | TokenKind::Comma
                | TokenKind::QuestionMark
                | TokenKind::Colon
                | TokenKind::Plus
                | TokenKind::Minus
                | TokenKind::Multiply
                | TokenKind::Divide
                | TokenKind::LogicalAnd
                | TokenKind::LogicalOr
        )
    });
    !expression_prefix && statement_boundary && !next_is_expression_continuation
}

fn is_function_parameter_position(tokens: &[Token], cursor: usize) -> bool {
    let Some(previous) = cursor.checked_sub(1).and_then(|index| tokens.get(index)) else {
        return false;
    };
    if !matches!(previous.kind, TokenKind::LeftParen | TokenKind::Comma) {
        return false;
    }
    let mut depth = 0usize;
    for (index, token) in tokens.iter().enumerate().take(cursor).rev() {
        match token.kind {
            TokenKind::RightParen => depth += 1,
            TokenKind::LeftParen => {
                if depth == 0 {
                    return !tokens.get(index.saturating_sub(1)).is_some_and(|token| {
                        token.kind == TokenKind::Keyword(Keyword::For) || is_word(token, "for")
                    });
                }
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
    }
    false
}

fn unique_temporary_name(environment: &Environment, base: &str) -> String {
    if !environment.reserved_names.contains(base) {
        return base.to_string();
    }
    let mut suffix = 0usize;
    loop {
        let candidate = format!("{base}_{suffix}");
        if !environment.reserved_names.contains(&candidate) {
            return candidate;
        }
        suffix = suffix.saturating_add(1);
    }
}

fn reserve_generated_name(environment: &mut Environment, base: &str) -> String {
    let name = unique_temporary_name(environment, base);
    environment.reserved_names.insert(name.clone());
    name
}

fn can_hoist_statement(tokens: &[Token], start: usize) -> bool {
    let mut boundary = 0;
    for (index, token) in tokens.iter().enumerate().take(start).rev() {
        if matches!(
            token.kind,
            TokenKind::Semicolon | TokenKind::LeftBrace | TokenKind::RightBrace
        ) {
            boundary = index + 1;
            break;
        }
    }
    tokens.get(boundary..start).is_none_or(|between| {
        !between.iter().any(|token| {
            matches!(
                token.kind,
                TokenKind::Keyword(Keyword::For)
                    | TokenKind::Keyword(Keyword::While)
                    | TokenKind::Keyword(Keyword::Do)
            )
        })
    })
}

fn insert_statement_prefix(output: &mut Vec<Token>, prefix: Vec<Token>) {
    let mut insertion = 0;
    for (index, token) in output.iter().enumerate() {
        if matches!(
            token.kind,
            TokenKind::Semicolon | TokenKind::LeftBrace | TokenKind::RightBrace
        ) {
            insertion = index + 1;
        }
    }
    output.splice(insertion..insertion, prefix);
}

fn append_generated_prefix(prefix: &mut Option<Vec<Token>>, additional: Vec<Token>) {
    if additional.is_empty() {
        return;
    }
    if let Some(prefix) = prefix {
        prefix.extend(additional);
    } else {
        *prefix = Some(additional);
    }
}

fn split_leading_generated_prefix(tokens: &[Token]) -> (Vec<Token>, Vec<Token>) {
    let Some(first) = tokens.first() else {
        return (Vec::new(), Vec::new());
    };
    if !matches!(
        first.kind,
        TokenKind::Keyword(Keyword::Int | Keyword::Float | Keyword::String)
    ) {
        return (Vec::new(), tokens.to_vec());
    }
    let Some(name) = tokens
        .get(1)
        .filter(|token| token.kind == TokenKind::Identifier)
    else {
        return (Vec::new(), tokens.to_vec());
    };
    if !name.text.starts_with("__nwnrs_") {
        return (Vec::new(), tokens.to_vec());
    }
    let Some(end) = tokens
        .iter()
        .position(|token| token.kind == TokenKind::Semicolon)
    else {
        return (Vec::new(), tokens.to_vec());
    };
    let Some(prefix) = tokens.get(..=end) else {
        return (Vec::new(), tokens.to_vec());
    };
    let Some(suffix) = tokens.get(end + 1..) else {
        return (Vec::new(), tokens.to_vec());
    };
    (prefix.to_vec(), suffix.to_vec())
}

#[derive(Debug)]
struct MatchArmTokens {
    patterns: Vec<Vec<Token>>,
    guard:    Option<Vec<Token>>,
    body:     Vec<Token>,
    block:    bool,
}

fn parse_match_arms(
    body: &[Token],
    environment: &Environment,
) -> Result<Vec<MatchArmTokens>, ExtensionLoweringError> {
    let mut arms = Vec::new();
    let mut cursor = 0;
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
        let Some(anchor) = body.get(cursor) else {
            return Err(invalid_range_error("match arm starts outside its body"));
        };
        let arrow = find_arrow(body, cursor)
            .ok_or_else(|| lowering_error(anchor, "match arm is missing =>"))?;
        let Some(head_tokens) = body.get(cursor..arrow) else {
            return Err(lowering_error(anchor, "match arm range is invalid"));
        };
        let mut head = head_tokens.to_vec();
        let guard_at = head.iter().position(|token| is_word(token, "if"));
        let guard = guard_at.map(|offset| head.split_off(offset + 1));
        if guard_at.is_some() {
            head.pop();
        }
        let patterns = split_top_level(&head, TokenKind::InclusiveOr);
        let body_start = arrow + 2;
        let (body_end, next, block) = if body
            .get(body_start)
            .is_some_and(|token| token.kind == TokenKind::LeftBrace)
        {
            let end = matching_delimiter(
                body,
                body_start,
                TokenKind::LeftBrace,
                TokenKind::RightBrace,
            )
            .ok_or_else(|| {
                body.get(body_start).map_or_else(
                    || invalid_range_error("match arm block starts outside its body"),
                    |token| lowering_error(token, "match arm block is unterminated"),
                )
            })?;
            let Some(arm_body) = body.get(body_start + 1..end) else {
                return Err(lowering_error(anchor, "match arm block range is invalid"));
            };
            (arm_body.to_vec(), end + 1, true)
        } else {
            let end = find_arm_end(body, body_start);
            let Some(arm_body) = body.get(body_start..end) else {
                return Err(lowering_error(anchor, "match arm range is invalid"));
            };
            (arm_body.to_vec(), end, false)
        };
        arms.push(MatchArmTokens {
            patterns,
            guard,
            body: body_end,
            block,
        });
        cursor = next;
        if body
            .get(cursor)
            .is_some_and(|token| token.kind == TokenKind::Comma)
        {
            cursor += 1;
        }
    }
    let _ = environment;
    Ok(arms)
}

fn match_condition(
    value: &[Token],
    patterns: &[Vec<Token>],
    guard: Option<&[Token]>,
    environment: &Environment,
    first_scrutinee: Option<&[Token]>,
) -> Result<Vec<Token>, ExtensionLoweringError> {
    let span = value
        .first()
        .map(|token| token.span)
        .unwrap_or_else(|| Span::new(nwscript::SourceId::new(0), 0, 0));
    let mut alternatives = Vec::new();
    for (index, pattern) in patterns.iter().enumerate() {
        if pattern.len() == 1 && pattern.first().is_some_and(|token| token.text == "_") {
            if index == 0 {
                if let Some(scrutinee) = first_scrutinee {
                    // A wildcard has no comparison into which the first
                    // scrutinee evaluation can be inserted.  Comparing the
                    // assigned value with itself preserves the wildcard's
                    // truth value while evaluating the assignment exactly
                    // once.  (Enum values are finite and assignment
                    // expressions yield their assigned value in vanilla
                    // NWScript.)
                    let mut wildcard = vec![token(TokenKind::LeftParen, "(", span)];
                    wildcard.extend(scrutinee.iter().cloned());
                    wildcard.push(token(TokenKind::EqualEqual, "==", span));
                    wildcard.extend(value.iter().cloned());
                    wildcard.push(token(TokenKind::RightParen, ")", span));
                    alternatives.push(wildcard);
                } else {
                    alternatives.push(integer_tokens(1, span));
                }
            } else {
                alternatives.push(integer_tokens(1, span));
            }
            continue;
        }
        let pattern = lower_tokens(pattern, environment)?;
        let mut condition = vec![token(TokenKind::LeftParen, "(", span)];
        if index == 0 {
            condition.extend(
                first_scrutinee.map_or_else(|| value.to_vec(), |scrutinee| scrutinee.to_vec()),
            );
        } else {
            condition.extend(value.iter().cloned());
        }
        condition.push(token(TokenKind::EqualEqual, "==", span));
        condition.extend(pattern);
        condition.push(token(TokenKind::RightParen, ")", span));
        alternatives.push(condition);
    }
    let mut condition = alternatives
        .into_iter()
        .reduce(|mut left, right| {
            left.push(token(TokenKind::LogicalOr, "||", span));
            left.extend(right);
            left
        })
        .unwrap_or_else(|| integer_tokens(0, span));
    if let Some(guard) = guard {
        condition.push(token(TokenKind::LogicalAnd, "&&", span));
        condition.extend(lower_tokens(guard, environment)?);
    }
    Ok(condition)
}

fn lower_switch(
    tokens: &[Token],
    start: usize,
    environment: &Environment,
) -> Result<(usize, Vec<Token>), ExtensionLoweringError> {
    let Some(start_token) = tokens.get(start) else {
        return Err(invalid_range_error(
            "switch starts outside its token stream",
        ));
    };
    let open = tokens
        .iter()
        .enumerate()
        .skip(start + 1)
        .find(|(_, token)| token.kind == TokenKind::LeftParen)
        .map(|(index, _)| index)
        .ok_or_else(|| lowering_error(start_token, "switch is missing its condition"))?;
    let close = matching_delimiter(tokens, open, TokenKind::LeftParen, TokenKind::RightParen)
        .ok_or_else(|| lowering_error(start_token, "switch condition is unterminated"))?;
    let body_open = close
        .checked_add(1)
        .ok_or_else(|| lowering_error(start_token, "switch body index overflowed"))?;
    if tokens.get(body_open).map(|token| &token.kind) != Some(&TokenKind::LeftBrace) {
        return Err(lowering_error(start_token, "switch is missing its body"));
    }
    let body_close = matching_delimiter(
        tokens,
        body_open,
        TokenKind::LeftBrace,
        TokenKind::RightBrace,
    )
    .ok_or_else(|| lowering_error(start_token, "switch body is unterminated"))?;
    let Some(original_condition) = tokens.get(open + 1..close) else {
        return Err(lowering_error(
            start_token,
            "switch condition range is invalid",
        ));
    };
    let condition = lower_tokens(original_condition, environment)?;
    let switch_definition = enum_for_switch_expression(original_condition, environment);
    let tagged = switch_definition
        .as_ref()
        .copied()
        .filter(|definition| definition.backing != Backing::Int);

    let Some(prefix) = tokens.get(start..open + 1) else {
        return Err(lowering_error(
            start_token,
            "switch prefix range is invalid",
        ));
    };
    let mut output = prefix.to_vec();
    if let Some(definition) = tagged {
        let span = start_token.span;
        let tag_name = definition
            .tag_name
            .as_deref()
            .ok_or_else(|| lowering_error(start_token, "non-int enum is missing its tag helper"))?;
        output.extend([
            token(TokenKind::Identifier, tag_name, span),
            token(TokenKind::LeftParen, "(", span),
        ]);
        output.extend(condition);
        output.extend([
            token(TokenKind::RightParen, ")", span),
            token(TokenKind::RightParen, ")", span),
            token(TokenKind::LeftBrace, "{", span),
        ]);
        let Some(body) = tokens.get(body_open + 1..body_close) else {
            return Err(lowering_error(start_token, "switch body range is invalid"));
        };
        output.extend(lower_switch_cases(body, definition, environment)?);
        output.push(token(TokenKind::RightBrace, "}", span));
        return Ok((body_close + 1, output));
    }
    output.extend(condition);
    let Some(close_token) = tokens.get(close).cloned() else {
        return Err(lowering_error(
            start_token,
            "switch closing delimiter is missing",
        ));
    };
    let Some(body_open_token) = tokens.get(body_open).cloned() else {
        return Err(lowering_error(
            start_token,
            "switch body opening delimiter is missing",
        ));
    };
    output.push(close_token);
    output.push(body_open_token);
    if let Some(definition) = switch_definition {
        let Some(body) = tokens.get(body_open + 1..body_close) else {
            return Err(lowering_error(start_token, "switch body range is invalid"));
        };
        output.extend(lower_switch_cases(body, definition, environment)?);
    } else {
        let Some(body) = tokens.get(body_open + 1..body_close) else {
            return Err(lowering_error(start_token, "switch body range is invalid"));
        };
        output.extend(lower_tokens(body, environment)?);
    }
    let Some(body_close_token) = tokens.get(body_close).cloned() else {
        return Err(lowering_error(
            start_token,
            "switch closing delimiter is missing",
        ));
    };
    output.push(body_close_token);
    Ok((body_close + 1, output))
}

fn enum_for_switch_expression<'a>(
    expression: &[Token],
    environment: &'a Environment,
) -> Option<&'a EnumDefinition> {
    let first = expression.first()?;
    if expression.len() == 4
        && first.kind == TokenKind::Identifier
        && expression
            .get(1)
            .is_some_and(|token| token.kind == TokenKind::Colon)
        && expression
            .get(2)
            .is_some_and(|token| token.kind == TokenKind::Colon)
        && expression
            .get(3)
            .is_some_and(|token| token.kind == TokenKind::Identifier)
    {
        return enum_for_type_name(&first.text, environment);
    }
    if expression.len() >= 3
        && first.kind == TokenKind::Identifier
        && expression
            .get(1)
            .is_some_and(|token| token.kind == TokenKind::LeftParen)
    {
        return environment
            .function_returns
            .get(&first.text)
            .and_then(|name| enum_for_type_name(name, environment));
    }
    if first.kind != TokenKind::Identifier {
        return None;
    }
    let variable_type = environment.variables.get(&first.text)?;
    if expression.len() == 1 {
        return enum_for_type_name(variable_type, environment);
    }
    let mut current_struct = struct_for_type_name(variable_type, environment, false)?;
    let mut cursor = 1;
    while cursor + 1 < expression.len() {
        let (Some(separator), Some(field_token)) =
            (expression.get(cursor), expression.get(cursor + 1))
        else {
            return None;
        };
        if separator.kind != TokenKind::StructurePartSpecify
            || field_token.kind != TokenKind::Identifier
        {
            return None;
        }
        let field_name = &field_token.text;
        let field = current_struct
            .fields
            .iter()
            .find(|field| field.names.iter().any(|name| name.name == *field_name))?;
        if let Some(definition) = enum_for_type_name(&field.type_name, environment) {
            if cursor + 2 == expression.len() {
                return Some(definition);
            }
            return None;
        }
        current_struct = struct_for_type_name(&field.type_name, environment, field.struct_type)?;
        cursor += 2;
    }
    None
}

fn lower_switch_cases(
    body: &[Token],
    definition: &EnumDefinition,
    environment: &Environment,
) -> Result<Vec<Token>, ExtensionLoweringError> {
    let mut output = Vec::new();
    let mut cursor = 0;
    while cursor < body.len() {
        let Some(current) = body.get(cursor) else {
            break;
        };
        if current.kind == TokenKind::Keyword(Keyword::Case) {
            output.push(current.clone());
            cursor += 1;
            let end = find_case_colon(body, cursor).unwrap_or(cursor);
            let Some(value) = body.get(cursor..end) else {
                return Err(lowering_error(current, "switch case range is invalid"));
            };
            let replacement =
                if let Some(variant) = switch_case_variant(value, definition, environment)? {
                    if definition.backing == Backing::Int {
                        variant.value.clone()
                    } else {
                        let index = i32::try_from(variant.index).map_err(|error| {
                            lowering_error_with_code(
                                value.first().unwrap_or(current),
                                LanguageExtensionDiagnosticCode::InvalidEnumOperation,
                                format!(
                                    "switch enum variant index does not fit in an integer: {error}"
                                ),
                            )
                        })?;
                        integer_tokens(
                            index,
                            value
                                .first()
                                .map_or(Span::new(nwscript::SourceId::new(0), 0, 0), |token| {
                                    token.span
                                }),
                        )
                    }
                } else {
                    lower_tokens(value, environment)?
                };
            output.extend(replacement);
            if end < body.len() {
                let Some(colon) = body.get(end).cloned() else {
                    return Err(lowering_error(current, "switch case delimiter is missing"));
                };
                output.push(colon);
                cursor = end + 1;
            } else {
                cursor = end;
            }
            continue;
        }
        output.push(current.clone());
        cursor += 1;
    }
    // Lower scoped enum values and any other language expressions in case
    // bodies after the labels have been handled.  Running the normal pass on
    // the assembled body keeps fallthrough/default/break ordering intact
    // while avoiding treating the label's colon as an expression delimiter.
    lower_tokens(&output, environment)
}

fn switch_case_variant<'a>(
    value: &[Token],
    definition: &'a EnumDefinition,
    environment: &'a Environment,
) -> Result<Option<&'a VariantDefinition>, ExtensionLoweringError> {
    let scoped_variant = value.len() == 4
        && value
            .first()
            .is_some_and(|token| token.kind == TokenKind::Identifier)
        && value
            .get(1)
            .is_some_and(|token| token.kind == TokenKind::Colon)
        && value
            .get(2)
            .is_some_and(|token| token.kind == TokenKind::Colon)
        && value
            .get(3)
            .is_some_and(|token| token.kind == TokenKind::Identifier);
    if scoped_variant {
        let (Some(owner_token), Some(variant_token)) = (value.first(), value.get(3)) else {
            return Ok(None);
        };
        let Some(owner) = enum_for_type_name(&owner_token.text, environment) else {
            return Ok(None);
        };
        if owner.name != definition.name {
            return Err(lowering_error_with_code(
                owner_token,
                LanguageExtensionDiagnosticCode::InvalidEnumOperation,
                format!(
                    "switch case belongs to enum {}, expected {}",
                    owner.name, definition.name
                ),
            ));
        }
        return Ok(Some(
            definition
                .variants
                .iter()
                .find(|variant| variant.name == variant_token.text)
                .ok_or_else(|| {
                    lowering_error_with_code(
                        variant_token,
                        LanguageExtensionDiagnosticCode::InvalidEnumOperation,
                        format!("unknown {} switch case", variant_token.text),
                    )
                })?,
        ));
    }
    Ok(resolve_static_enum_variant(definition, value, environment))
}

fn find_case_colon(tokens: &[Token], start: usize) -> Option<usize> {
    tokens
        .iter()
        .enumerate()
        .skip(start)
        .find(|(index, token)| {
            token.kind == TokenKind::Colon
                && tokens
                    .get(index.wrapping_sub(1))
                    .is_none_or(|token| token.kind != TokenKind::Colon)
                && tokens
                    .get(index + 1)
                    .is_none_or(|token| token.kind != TokenKind::Colon)
        })
        .map(|(index, _)| index)
}

fn type_replacement(source_token: &Token, environment: &Environment) -> Option<Vec<Token>> {
    if let Some(definition) = environment.enums.get(&source_token.text) {
        return Some(vec![token(
            TokenKind::Keyword(definition.backing.keyword()),
            definition.backing.text(),
            source_token.span,
        )]);
    }
    let mut seen = BTreeSet::new();
    let mut current = source_token.text.clone();
    while seen.insert(current.clone()) {
        let alias = environment.aliases.get(&current)?;
        if let Some(target_token) = alias
            .target
            .first()
            .filter(|token| alias.target.len() == 1 && token.kind == TokenKind::Identifier)
        {
            let target = &target_token.text;
            if let Some(definition) = environment.enums.get(target) {
                return Some(vec![token(
                    TokenKind::Keyword(definition.backing.keyword()),
                    definition.backing.text(),
                    source_token.span,
                )]);
            }
            current = target.clone();
            continue;
        }
        let mut replacement = alias.target.clone();
        for item in &mut replacement {
            item.span = source_token.span;
        }
        return Some(replacement);
    }
    None
}

fn enum_for_type<'a>(
    source_token: &Token,
    environment: &'a Environment,
) -> Option<&'a EnumDefinition> {
    enum_for_type_name(&source_token.text, environment)
}

fn enum_for_type_name<'a>(name: &str, environment: &'a Environment) -> Option<&'a EnumDefinition> {
    if let Some(definition) = environment.enums.get(name) {
        return Some(definition);
    }
    let mut current = name.to_string();
    let mut seen = BTreeSet::new();
    while seen.insert(current.clone()) {
        let alias = environment.aliases.get(&current)?;
        let target = alias
            .target
            .first()
            .filter(|token| token.kind == TokenKind::Identifier)?
            .text
            .clone();
        if let Some(definition) = environment.enums.get(&target) {
            return Some(definition);
        }
        current = target;
    }
    None
}

fn struct_for_type<'a>(
    source_token: &Token,
    environment: &'a Environment,
) -> Option<&'a StructDefinition> {
    struct_for_type_name(&source_token.text, environment, false)
}

fn struct_for_type_name<'a>(
    name: &str,
    environment: &'a Environment,
    explicit_struct: bool,
) -> Option<&'a StructDefinition> {
    if explicit_struct {
        return environment.structs.get(name);
    }
    if let Some(definition) = environment.structs.get(name) {
        return Some(definition);
    }
    let mut current = name.to_string();
    let mut seen = BTreeSet::new();
    while seen.insert(current.clone()) {
        let alias = environment.aliases.get(&current)?;
        if alias.target.len() >= 2 && is_struct_keyword(alias.target.first()) {
            let target = alias
                .target
                .get(1)
                .filter(|token| token.kind == TokenKind::Identifier)?;
            return environment.structs.get(&target.text);
        }
        let target = alias
            .target
            .first()
            .filter(|token| token.kind == TokenKind::Identifier)?
            .text
            .clone();
        if let Some(definition) = environment.structs.get(&target) {
            return Some(definition);
        }
        current = target;
    }
    None
}

fn is_struct_field(tokens: &[Token], cursor: usize) -> bool {
    let mut stack = Vec::new();
    let mut saw_struct = false;
    for token in tokens.iter().take(cursor) {
        match token.kind {
            TokenKind::Identifier if token.text == "struct" => saw_struct = true,
            TokenKind::Keyword(Keyword::Struct) => saw_struct = true,
            TokenKind::LeftBrace => {
                stack.push(saw_struct);
                saw_struct = false;
            }
            TokenKind::RightBrace => {
                stack.pop();
                saw_struct = false;
            }
            TokenKind::Semicolon if stack.is_empty() => saw_struct = false,
            _ => {}
        }
    }
    stack.last().copied().unwrap_or(false)
}

fn collect_variable_types(tokens: &[Token], environment: &mut Environment) {
    for window in tokens.windows(2) {
        let [type_token, name_token] = window else {
            continue
        };
        if type_token.kind != TokenKind::Identifier || name_token.kind != TokenKind::Identifier {
            continue;
        }
        if let Some(definition) = enum_for_type_name(&type_token.text, environment) {
            environment
                .variables
                .insert(name_token.text.clone(), definition.name.clone());
        } else if let Some(definition) = struct_for_type_name(&type_token.text, environment, false)
        {
            environment
                .variables
                .insert(name_token.text.clone(), definition.name.clone());
        }
    }
    for window in tokens.windows(3) {
        let [struct_token, name_token, variable_token] = window else {
            continue;
        };
        if !is_struct_keyword(Some(struct_token))
            || name_token.kind != TokenKind::Identifier
            || variable_token.kind != TokenKind::Identifier
            || !environment.structs.contains_key(&name_token.text)
        {
            continue;
        }
        environment
            .variables
            .insert(variable_token.text.clone(), name_token.text.clone());
    }
}

/// Index complete vanilla parameter/local/global types for the action carrier.
/// Enum aliases are already resolved to their scalar backing type; structures
/// retain the strict `struct Name` spelling required by generated parameters.
fn collect_value_types(tokens: &[Token], environment: &mut Environment) {
    for position in 0..tokens.len() {
        let Some((name_position, ty)) = capture_declaration_type(tokens, position, environment)
        else {
            continue;
        };
        let Some(name) = tokens.get(name_position).filter(|token| {
            token.kind == TokenKind::Identifier
                && !tokens
                    .get(name_position + 1)
                    .is_some_and(|next| next.kind == TokenKind::LeftParen)
                && !tokens
                    .get(name_position + 1)
                    .is_some_and(|next| next.kind == TokenKind::LeftSquareBracket)
        }) else {
            continue;
        };
        environment.value_types.insert(name.text.clone(), ty);
    }
}

fn capture_declaration_type(
    tokens: &[Token],
    position: usize,
    environment: &Environment,
) -> Option<(usize, Vec<Token>)> {
    let type_token = tokens.get(position)?;
    if is_struct_keyword(Some(type_token)) {
        let name_token = tokens.get(position + 1).filter(|token| {
            token.kind == TokenKind::Identifier && environment.structs.contains_key(&token.text)
        })?;
        return Some((
            position + 2,
            vec![
                token(
                    TokenKind::Keyword(Keyword::Struct),
                    "struct",
                    type_token.span,
                ),
                name_token.clone(),
            ],
        ));
    }
    if matches!(
        type_token.kind,
        TokenKind::Keyword(
            Keyword::Int
                | Keyword::Float
                | Keyword::String
                | Keyword::Object
                | Keyword::Vector
                | Keyword::Action
                | Keyword::Void
        )
    ) {
        return Some((position + 1, vec![type_token.clone()]));
    }
    if type_token.kind != TokenKind::Identifier {
        return None;
    }
    if let Some(definition) = enum_for_type(type_token, environment) {
        return Some((
            position + 1,
            vec![token(
                TokenKind::Keyword(definition.backing.keyword()),
                definition.backing.text(),
                type_token.span,
            )],
        ));
    }
    if let Some(definition) = environment.structs.get(&type_token.text) {
        return Some((
            position + 1,
            vec![
                token(
                    TokenKind::Keyword(Keyword::Struct),
                    "struct",
                    type_token.span,
                ),
                token(TokenKind::Identifier, &definition.name, type_token.span),
            ],
        ));
    }
    type_replacement(type_token, environment).map(|replacement| (position + 1, replacement))
}

fn collect_function_return_types(tokens: &[Token], environment: &mut Environment) {
    for position in 1..tokens.len().saturating_sub(1) {
        let Some(name) = tokens.get(position).filter(|token| {
            token.kind == TokenKind::Identifier
                && tokens
                    .get(position + 1)
                    .is_some_and(|candidate| candidate.kind == TokenKind::LeftParen)
        }) else {
            continue;
        };
        let Some(return_type) = tokens.get(position.saturating_sub(1)) else {
            continue;
        };
        let Some(definition) = enum_for_type(return_type, environment) else {
            continue;
        };
        environment
            .function_returns
            .insert(name.text.clone(), definition.name.clone());
    }
}

fn collect_constant_values(tokens: &[Token], environment: &mut Environment) {
    let mut cursor = 0;
    while cursor < tokens.len() {
        let is_const = tokens.get(cursor).is_some_and(|token| {
            token.kind == TokenKind::Keyword(Keyword::Const) || is_word(token, "const")
        });
        if !is_const
            || !tokens.get(cursor + 1).is_some_and(|token| {
                matches!(
                    token.kind,
                    TokenKind::Keyword(Keyword::Int | Keyword::Float | Keyword::String)
                )
            })
            || !tokens
                .get(cursor + 2)
                .is_some_and(|token| token.kind == TokenKind::Identifier)
            || tokens
                .get(cursor + 3)
                .is_none_or(|token| token.kind != TokenKind::Assign)
        {
            cursor += 1;
            continue;
        }
        let Some(end) = find_statement_end(tokens, cursor + 4) else {
            break;
        };
        let (Some(name), Some(value)) = (tokens.get(cursor + 2), tokens.get(cursor + 4..end))
        else {
            break;
        };
        environment
            .constants
            .insert(name.text.clone(), value.to_vec());
        cursor = end + 1;
    }
}

fn find_match_open(tokens: &[Token], start: usize) -> Option<usize> {
    let mut parens = 0usize;
    let mut brackets = 0usize;
    for (index, token) in tokens.iter().enumerate().skip(start) {
        match token.kind {
            TokenKind::LeftParen => parens += 1,
            TokenKind::RightParen => parens = parens.saturating_sub(1),
            TokenKind::LeftSquareBracket => brackets += 1,
            TokenKind::RightSquareBracket => brackets = brackets.saturating_sub(1),
            TokenKind::LeftBrace if parens == 0 && brackets == 0 => return Some(index),
            TokenKind::Semicolon if parens == 0 && brackets == 0 => return None,
            _ => {}
        }
    }
    None
}

fn find_arrow(tokens: &[Token], start: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (index, token) in tokens.iter().enumerate().skip(start) {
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
                        .is_some_and(|next| next.kind == TokenKind::GreaterThan) =>
            {
                return Some(index)
            }
            _ => {}
        }
    }
    None
}

fn find_arm_end(tokens: &[Token], start: usize) -> usize {
    let mut depth = 0usize;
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

fn find_statement_end(tokens: &[Token], start: usize) -> Option<usize> {
    let mut depth = 0usize;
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

fn matching_delimiter(
    tokens: &[Token],
    open: usize,
    left: TokenKind,
    right: TokenKind,
) -> Option<usize> {
    let mut depth = 0usize;
    for (index, token) in tokens.iter().enumerate().skip(open) {
        if token.kind == left {
            depth += 1;
        } else if token.kind == right {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(index);
            }
        }
    }
    None
}

fn matching_attribute_end(tokens: &[Token], start: usize) -> Option<usize> {
    matching_delimiter(
        tokens,
        start + 1,
        TokenKind::LeftSquareBracket,
        TokenKind::RightSquareBracket,
    )
    .map(|index| index + 1)
}

fn split_top_level(tokens: &[Token], separator: TokenKind) -> Vec<Vec<Token>> {
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut depth = 0usize;
    for (index, token) in tokens.iter().enumerate() {
        match token.kind {
            TokenKind::LeftParen | TokenKind::LeftSquareBracket | TokenKind::LeftBrace => {
                depth += 1;
            }
            TokenKind::RightParen | TokenKind::RightSquareBracket | TokenKind::RightBrace => {
                depth = depth.saturating_sub(1);
            }
            _ if depth == 0 && token.kind == separator => {
                if let Some(piece) = tokens.get(start..index) {
                    pieces.push(piece.to_vec());
                }
                start = index + 1;
            }
            _ => {}
        }
    }
    if let Some(piece) = tokens.get(start..) {
        pieces.push(piece.to_vec());
    }
    pieces
}

fn find_top_level(tokens: &[Token], kind: TokenKind) -> Option<usize> {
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

fn top_level_operator(tokens: &[Token], kind: TokenKind) -> Option<usize> {
    find_top_level(tokens, kind)
}

/// Select the lowest-precedence ordinary binary operator at the current
/// expression level. Splitting at the outermost operator preserves authored
/// grouping while allowing each operand's generated prefix to remain in
/// left-to-right execution order.
fn top_level_eager_binary_operator(tokens: &[Token]) -> Option<usize> {
    let mut depth = 0usize;
    let mut selected = None;
    let mut selected_precedence = u8::MAX;
    for (index, token) in tokens.iter().enumerate() {
        match token.kind {
            TokenKind::LeftParen | TokenKind::LeftSquareBracket | TokenKind::LeftBrace => {
                depth += 1;
            }
            TokenKind::RightParen | TokenKind::RightSquareBracket | TokenKind::RightBrace => {
                depth = depth.saturating_sub(1);
            }
            _ if depth == 0 => {
                let Some(precedence) = eager_binary_precedence(&token.kind) else {
                    continue;
                };
                if precedence <= selected_precedence {
                    selected = Some(index);
                    selected_precedence = precedence;
                }
            }
            _ => {}
        }
    }
    selected
}

fn eager_binary_precedence(kind: &TokenKind) -> Option<u8> {
    Some(match kind {
        TokenKind::LogicalOr => 1,
        TokenKind::LogicalAnd => 2,
        TokenKind::InclusiveOr => 3,
        TokenKind::ExclusiveOr => 4,
        TokenKind::BooleanAnd => 5,
        TokenKind::EqualEqual | TokenKind::NotEqual => 6,
        TokenKind::GreaterThan
        | TokenKind::GreaterEqual
        | TokenKind::LessThan
        | TokenKind::LessEqual => 7,
        TokenKind::ShiftLeft | TokenKind::ShiftRight | TokenKind::UnsignedShiftRight => 8,
        TokenKind::Plus | TokenKind::Minus => 9,
        TokenKind::Multiply | TokenKind::Divide | TokenKind::Modulus => 10,
        _ => return None,
    })
}

fn contains_block_match(
    tokens: &[Token],
    environment: &Environment,
) -> Result<bool, ExtensionLoweringError> {
    let mut cursor = 0;
    while cursor < tokens.len() {
        let Some(current) = tokens.get(cursor) else {
            break;
        };
        if is_word(current, "match")
            && let Some(lowered) = lower_block_match_temp(tokens, cursor, environment)?
        {
            return Ok(lowered.next > cursor);
        }
        cursor += 1;
    }
    Ok(false)
}

fn trim_eof(tokens: &mut Vec<Token>) {
    while tokens
        .last()
        .is_some_and(|token| token.kind == TokenKind::Eof)
    {
        tokens.pop();
    }
}

fn is_word(token: &Token, word: &str) -> bool {
    token.text == word
        && (token.kind == TokenKind::Identifier
            || matches!(token.kind, TokenKind::Keyword(keyword) if keyword.as_str() == word))
}

fn token(kind: TokenKind, text: &str, span: Span) -> Token {
    Token::new(kind, span, text)
}

fn invalid_range_error(message: impl Into<String>) -> ExtensionLoweringError {
    ExtensionLoweringError {
        span:    Span::new(SourceId::new(0), 0, 0),
        code:    LanguageExtensionDiagnosticCode::InvalidEnumDeclaration,
        message: message.into(),
    }
}

/// Deterministically format strict tokens with conservative NWScript spacing.
/// Formatting is token-driven so it cannot introduce syntax or alter string
/// bytes; every emitted token still has its original span in the companion
/// [`LoweredSource::tokens`] value.
fn format_vanilla_tokens(tokens: &[Token]) -> Vec<u8> {
    let mut output = Vec::new();
    let mut indent = 0usize;
    let mut line_start = true;
    let mut paren_depth = 0usize;
    let mut previous: Option<&Token> = None;
    for token in tokens.iter().filter(|token| token.kind != TokenKind::Eof) {
        if token.kind == TokenKind::RightBrace {
            if !line_start {
                output.push(b'\n');
            }
            indent = indent.saturating_sub(1);
            write_indent(&mut output, indent);
            line_start = false;
        } else if line_start {
            write_indent(&mut output, indent);
            line_start = false;
        } else if needs_token_space(previous, token) {
            output.push(b' ');
        }

        output.extend(render_single_token(token));
        match token.kind {
            TokenKind::LeftBrace => {
                indent += 1;
                output.push(b'\n');
                line_start = true;
            }
            TokenKind::RightBrace => {
                // The next `else`, semicolon, or comma is joined by the
                // spacing branch on the following iteration.
                line_start = false;
            }
            TokenKind::LeftParen => paren_depth += 1,
            TokenKind::RightParen => paren_depth = paren_depth.saturating_sub(1),
            TokenKind::Semicolon if paren_depth == 0 => {
                output.push(b'\n');
                line_start = true;
            }
            _ => {}
        }
        if token.kind == TokenKind::Comma {
            output.push(b' ');
        }
        previous = Some(token);
    }
    if !output.ends_with(b"\n") {
        output.push(b'\n');
    }
    output
}

fn write_indent(output: &mut Vec<u8>, indent: usize) {
    output.extend(std::iter::repeat_n(b' ', indent.saturating_mul(4)));
}

fn render_single_token(token: &Token) -> Vec<u8> {
    if token.kind == TokenKind::String {
        let tokens = [token.clone()];
        if let Ok(stream) = super::NwTokenStream::from_tokens(&tokens) {
            return super::render_nwscript_tokens_bytes(&stream);
        }
    }
    token.text.as_bytes().to_vec()
}

fn needs_token_space(previous: Option<&Token>, current: &Token) -> bool {
    let Some(previous) = previous else {
        return false
    };
    if matches!(
        current.kind,
        TokenKind::RightParen
            | TokenKind::RightSquareBracket
            | TokenKind::Semicolon
            | TokenKind::Comma
            | TokenKind::Colon
    ) || matches!(
        previous.kind,
        TokenKind::LeftParen
            | TokenKind::LeftSquareBracket
            | TokenKind::StructurePartSpecify
            | TokenKind::Colon
    ) {
        return false;
    }
    if current.kind == TokenKind::StructurePartSpecify {
        return false;
    }
    true
}

fn integer_tokens(value: i32, span: Span) -> Vec<Token> {
    vec![token(TokenKind::Integer, &value.to_string(), span)]
}

fn lowering_error(token: &Token, message: impl Into<String>) -> ExtensionLoweringError {
    lowering_error_with_code(
        token,
        LanguageExtensionDiagnosticCode::InvalidEnumDeclaration,
        message,
    )
}

fn lowering_error_with_code(
    token: &Token,
    code: LanguageExtensionDiagnosticCode,
    message: impl Into<String>,
) -> ExtensionLoweringError {
    ExtensionLoweringError {
        span: token.span,
        code,
        message: message.into(),
    }
}

fn eval_integer(tokens: &[Token]) -> Option<i32> {
    let mut parser = IntegerParser {
        tokens,
        cursor: 0,
    };
    let value = parser.parse_expression()?;
    (parser.cursor == tokens.len()).then_some(value)
}

fn eval_float(tokens: &[Token]) -> Option<f32> {
    if tokens.len() == 1 {
        let token = tokens.first()?;
        let text = token.text.strip_suffix('f').unwrap_or(&token.text);
        return text.parse::<f32>().ok();
    }
    if tokens.len() == 2
        && tokens
            .first()
            .is_some_and(|token| token.kind == TokenKind::Minus)
    {
        let token = tokens.get(1)?;
        let text = token.text.strip_suffix('f').unwrap_or(&token.text);
        return text.parse::<f32>().ok().map(|value| -value);
    }
    None
}

fn discriminant_key(backing: Backing, tokens: &[Token]) -> Option<String> {
    match backing {
        Backing::Int => eval_integer(tokens).map(|value| format!("i:{value}")),
        Backing::Float => eval_float(tokens).map(|value| {
            // IEEE-754 has two zero bit patterns, but NWScript's scalar
            // equality treats them as the same discriminant.  Normalize the
            // sign bit before duplicate checking so `0.0f` and `-0.0f` cannot
            // create two indistinguishable enum variants.
            let bits = if value == 0.0 { 0 } else { value.to_bits() };
            format!("f:{bits:08x}")
        }),
        Backing::String => tokens
            .first()
            .filter(|token| token.kind == TokenKind::String)
            .map(|token| format!("s:{}", token.text)),
    }
}

fn resolve_static_enum_variant<'a>(
    definition: &'a EnumDefinition,
    value: &[Token],
    environment: &'a Environment,
) -> Option<&'a VariantDefinition> {
    let key = constant_discriminant_key(definition.backing, value, environment)?;
    definition.variants.iter().find(|variant| {
        constant_discriminant_key(definition.backing, &variant.value, environment)
            .is_some_and(|candidate| candidate == key)
    })
}

fn constant_discriminant_key(
    backing: Backing,
    tokens: &[Token],
    environment: &Environment,
) -> Option<String> {
    let expanded = expand_constant_tokens(tokens, environment, &mut BTreeSet::new())?;
    match backing {
        Backing::Int => eval_integer(&expanded).map(|value| format!("i:{value}")),
        Backing::Float => eval_float(&expanded).map(|value| {
            let bits = if value == 0.0 { 0 } else { value.to_bits() };
            format!("f:{bits:08x}")
        }),
        Backing::String => {
            let mut value = String::new();
            let mut expect_value = true;
            for token in &expanded {
                if expect_value {
                    if token.kind != TokenKind::String {
                        return None;
                    }
                    value.push_str(&token.text);
                    expect_value = false;
                } else if token.kind == TokenKind::Plus {
                    expect_value = true;
                } else {
                    return None;
                }
            }
            (!expect_value).then(|| format!("s:{value}"))
        }
    }
}

fn expand_constant_tokens(
    tokens: &[Token],
    environment: &Environment,
    seen: &mut BTreeSet<String>,
) -> Option<Vec<Token>> {
    let mut expanded = Vec::new();
    let mut cursor = 0;
    while cursor < tokens.len() {
        if let Some(first) = tokens.get(cursor)
            && first.kind == TokenKind::Identifier
            && tokens
                .get(cursor + 1)
                .is_some_and(|token| token.kind == TokenKind::Colon)
            && tokens
                .get(cursor + 2)
                .is_some_and(|token| token.kind == TokenKind::Colon)
            && tokens
                .get(cursor + 3)
                .is_some_and(|token| token.kind == TokenKind::Identifier)
        {
            let enum_type = enum_for_type_name(&first.text, environment)?;
            let variant_name = tokens.get(cursor + 3)?;
            let variant = enum_type
                .variants
                .iter()
                .find(|variant| variant.name == variant_name.text)?;
            expanded.extend(variant.value.iter().cloned());
            cursor += 4;
            continue;
        }
        let Some(identifier) = tokens
            .get(cursor)
            .filter(|token| token.kind == TokenKind::Identifier)
        else {
            expanded.push(tokens.get(cursor)?.clone());
            cursor += 1;
            continue;
        };
        let replacement = environment
            .constants
            .get(&identifier.text)
            .cloned()
            .or_else(|| {
                environment.enums.values().find_map(|definition| {
                    definition
                        .variants
                        .iter()
                        .find(|variant| {
                            variant
                                .aliases
                                .iter()
                                .any(|alias| alias == &identifier.text)
                        })
                        .map(|variant| variant.value.clone())
                })
            });
        let Some(replacement) = replacement else {
            expanded.push(identifier.clone());
            cursor += 1;
            continue;
        };
        if !seen.insert(identifier.text.clone()) {
            return None;
        }
        expanded.extend(expand_constant_tokens(&replacement, environment, seen)?);
        seen.remove(&identifier.text);
        cursor += 1;
    }
    Some(expanded)
}

struct IntegerParser<'a> {
    tokens: &'a [Token],
    cursor: usize,
}

impl IntegerParser<'_> {
    fn parse_expression(&mut self) -> Option<i32> {
        let mut value = self.parse_term()?;
        while let Some(token) = self.tokens.get(self.cursor) {
            let operation = match token.kind {
                TokenKind::Plus => 1,
                TokenKind::Minus => -1,
                _ => break,
            };
            self.cursor += 1;
            let rhs = self.parse_term()?;
            value = if operation == 1 {
                value.checked_add(rhs)?
            } else {
                value.checked_sub(rhs)?
            };
        }
        Some(value)
    }

    fn parse_term(&mut self) -> Option<i32> {
        let mut value = self.parse_factor()?;
        while let Some(token) = self.tokens.get(self.cursor) {
            let multiply = match token.kind {
                TokenKind::Multiply => true,
                TokenKind::Divide => false,
                _ => break,
            };
            self.cursor += 1;
            let rhs = self.parse_factor()?;
            value = if multiply {
                value.checked_mul(rhs)?
            } else {
                value.checked_div(rhs)?
            };
        }
        Some(value)
    }

    fn parse_factor(&mut self) -> Option<i32> {
        let token = self.tokens.get(self.cursor)?;
        if token.kind == TokenKind::Minus {
            self.cursor += 1;
            return self.parse_factor()?.checked_neg();
        }
        if token.kind == TokenKind::LeftParen {
            self.cursor += 1;
            let value = self.parse_expression()?;
            (self.tokens.get(self.cursor)?.kind == TokenKind::RightParen).then(|| {
                self.cursor += 1;
                value
            })
        } else {
            self.cursor += 1;
            token.text.parse::<i32>().ok()
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use super::{super::diagnostics::LanguageExtensionDiagnosticCode, lower_extensions};
    use crate::compiler::{
        CompileOptions, SourceId, Vm, VmScript, analyze_script, compile_script, lex_bytes,
        lex_text, parse_langspec, parse_tokens,
    };

    fn lower(source: &str) -> String {
        let tokens = lex_text(SourceId::new(0), source).expect("lex");
        let lowered = lower_extensions(tokens).expect("lower");
        let stream = super::super::NwTokenStream::from_tokens(&lowered).expect("balanced");
        super::super::render_nwscript_tokens(&stream)
    }

    #[test]
    fn lowers_integer_float_and_string_enums() {
        let source = lower(
            "enum State { Off, On = 4 } enum Ratio : float { Small = 1.5f } enum Name : string { \
             A = \"a\" } int f(State s) { return State::On; }",
        );
        assert!(!source.contains("enum"));
        assert!(!source.contains("State::"));
        assert!(source.contains("int f"));
        let script = parse_tokens(lex_text(SourceId::new(0), &source).expect("relex"), None)
            .expect("strict parse");
        analyze_script(&script, None).expect("strict semantic analysis");
        compile_script(&script, None, CompileOptions::default()).expect("strict compilation");
    }

    #[test]
    fn lowers_resolved_const_and_prior_variant_discriminants() {
        let source = lower(
            "const int BASE = 4; const string PREFIX = \"event.\"; enum Number { A = BASE + 1, B \
             = A + 1 } enum Name : string { Before = PREFIX + \"before\" } int f(Number value) { \
             return Number::B; } void main() {}",
        );
        assert!(!source.contains("int A"));
        assert!(source.contains("return 6"));
        assert!(source.contains("\"event.before\""));
        let script = parse_tokens(lex_text(SourceId::new(0), &source).expect("relex"), None)
            .expect("strict parse");
        analyze_script(&script, None).expect("strict semantic analysis");
        compile_script(&script, None, CompileOptions::default()).expect("strict compilation");
    }

    #[test]
    fn one_argument_named_and_compound_constants_lower_to_exact_variants() {
        let source = lower(
            "const int NEGATIVE = -1; const int OFFSET = 2; const float NEGATIVE_FLOAT = -1.5f; \
             const string PREFIX = \"be\"; const string SUFFIX = \"fore\"; enum State { Off = -1, \
             On = 2 } enum Ratio : float { Low = -1.5f, High = 2.0f } enum Phase : string { \
             Before = \"before\" } type Level = State; State a() { return State(NEGATIVE); } \
             State b() { return Level(OFFSET); } Ratio c() { return Ratio(NEGATIVE_FLOAT); } \
             Phase d() { return Phase(PREFIX + SUFFIX); }",
        );
        // The valid-value helper is declared before authored globals and
        // defined after them so strict NWScript source-order rules are kept.
        assert_eq!(source.matches("__nwnrs_valid_State").count(), 2);
        assert!(!source.contains("State ( NEGATIVE"));
        assert!(!source.contains("Level ( OFFSET"));
        assert!(!source.contains("Ratio ( NEGATIVE_FLOAT"));
        assert!(!source.contains("Phase ( PREFIX"));
        assert!(source.contains("return - 1"));
        assert!(source.contains("return 2"));
        assert!(source.contains("return -1.5f"));
        assert!(source.contains("return \"before\""));
        let script = parse_tokens(lex_text(SourceId::new(0), &source).expect("relex"), None)
            .expect("strict parse");
        analyze_script(&script, None).expect("strict semantic analysis");
        compile_script(&script, None, CompileOptions::default()).expect("strict compilation");
    }

    #[test]
    fn lowers_aliases_assertions_and_match() {
        let source = lower(
            "enum State { Off, On } type Level = State; static_assert(1); int f(Level value) { \
             return match value { State::Off => 0, _ => 1 }; }",
        );
        assert!(!source.contains("type"));
        assert!(!source.contains("static_assert"));
        assert!(!source.contains("match"));
        let script = parse_tokens(lex_text(SourceId::new(0), &source).expect("relex"), None)
            .expect("strict parse");
        analyze_script(&script, None).expect("strict semantic analysis");
        compile_script(&script, None, CompileOptions::default()).expect("strict compilation");
    }

    #[test]
    fn erases_frontend_validated_named_and_compound_static_assertions() {
        let source = lower(
            "const int MAX_PLAYERS = 64; static_assert(MAX_PLAYERS > 0); static_assert(1 != 0); \
             void main() {}",
        );
        assert!(!source.contains("static_assert"));
        assert!(source.contains("MAX_PLAYERS"));
        let script = parse_tokens(lex_text(SourceId::new(0), &source).expect("relex"), None)
            .expect("strict parse");
        analyze_script(&script, None).expect("strict semantic analysis");
        compile_script(&script, None, CompileOptions::default()).expect("strict compilation");
    }

    #[test]
    fn aliases_resolve_transitively_and_leave_only_the_vanilla_backing_type() {
        let source = lower(
            "enum State { Off, On } type Level = State; type Current = Level; Current value; void \
             main() { Current local; local = State::On; }",
        );
        assert!(!source.contains("type"));
        assert!(source.contains("int value = 0"));
        assert!(source.contains("int local = 0"));
        let script = parse_tokens(lex_text(SourceId::new(0), &source).expect("relex"), None)
            .expect("strict parse");
        analyze_script(&script, None).expect("strict semantic analysis");
        compile_script(&script, None, CompileOptions::default()).expect("strict compilation");
    }

    #[test]
    fn rejects_failed_static_assertions() {
        let tokens = lex_text(SourceId::new(0), "static_assert(0); void f() {} ").expect("lex");
        assert!(lower_extensions(tokens).is_err());
    }

    #[test]
    fn checked_conversion_is_lazy_and_hoists_effectful_input_once() {
        let source = lower(
            "enum State { Off, On } int raw() { return 2; } int fallback() { return 3; } int f() \
             { int value = State(raw(), fallback()); return value; }",
        );
        assert_eq!(source.matches("= raw").count(), 1);
        assert_eq!(source.matches(": fallback").count(), 1);
        assert!(source.contains("?"));
        let script = parse_tokens(lex_text(SourceId::new(0), &source).expect("relex"), None)
            .expect("strict parse");
        analyze_script(&script, None).expect("strict semantic analysis");
        compile_script(&script, None, CompileOptions::default()).expect("strict compilation");
    }

    #[test]
    fn match_scrutinee_is_evaluated_once_and_block_arms_remain_statements() {
        let source = lower(
            "enum State { Off, On } State read() { return State::Off; } int f() { return match \
             read() { State::Off => 1, _ => 2 }; } void g(State state) { match state { State::Off \
             => { return; }, _ => { return; } } }",
        );
        assert_eq!(source.matches("= read").count(), 1);
        assert!(source.contains("if"));
        assert!(!source.contains("match"));
        assert!(parse_tokens(lex_text(SourceId::new(0), &source).expect("relex"), None).is_ok());
    }

    #[test]
    fn lowers_transitive_alias_conversions_and_scoped_variants() {
        let source = lower(
            "enum State { Off, On } type Level = State; int raw() { return 1; } int f() { return \
             int(Level(raw(), Level::Off)); }",
        );
        assert!(!source.contains("Level"));
        assert!(!source.contains("State::"));
        let script = parse_tokens(lex_text(SourceId::new(0), &source).expect("relex"), None)
            .expect("strict parse");
        analyze_script(&script, None).expect("strict semantic analysis");
        compile_script(&script, None, CompileOptions::default()).expect("strict compilation");
    }

    #[test]
    fn match_lowers_in_assignment_call_condition_and_loop_control_contexts() {
        let source = lower(
            "enum State { Off, On } void consume(int value) {} int f(State state) { int value = \
             match state { State::Off => 1, _ => 2 }; if (match state { State::Off => 1, _ => 0 \
             }) { value = 3; } return value; } void main() { State state; consume(match state { \
             State::Off => 1, _ => 2 }); while (match state { State::Off => 1, _ => 0 }) { match \
             state { State::Off => { continue; }, _ => { break; } } } }",
        );
        assert!(!source.contains("match"));
        assert!(source.matches("?").count() >= 3);
        assert!(source.contains("continue"));
        assert!(source.contains("break"));
        let reparsed = parse_tokens(lex_text(SourceId::new(0), &source).expect("relex"), None)
            .expect("strict parse");
        analyze_script(&reparsed, None).expect("strict semantic analysis");
    }

    #[test]
    fn match_scrutinees_are_once_per_execution_point_in_loops_and_deferred_actions() {
        let source = lower(
            "enum State { Off, On } State read() { Mark(9); return State::Off; } void main() { \
             int zero = 0; while (zero && match read() { State::Off => 1, State::On => 0 }) { \
             break; } for (; zero && match read() { State::Off => 1, State::On => 0 };) { break; \
             } int flag = 1; while (flag && match read() { State::Off => 1, State::On => 0 }) { \
             break; } for (; flag && match read() { State::Off => 1, State::On => 0 };) { break; \
             } }",
        );
        // One occurrence is the declaration; each loop condition should have
        // exactly one call-site occurrence after ANF normalization, including
        // matches nested behind a short-circuit operand.
        assert_eq!(source.matches("read (").count(), 5);
        let script = parse_tokens(lex_text(SourceId::new(0), &source).expect("relex"), None)
            .expect("strict parse");
        let langspec = parse_langspec("nwscript", "void Mark(int value);").expect("langspec");
        analyze_script(&script, Some(&langspec)).expect("strict semantic analysis");
        let artifacts = compile_script(&script, Some(&langspec), CompileOptions::default())
            .expect("strict compilation");
        let marks = Rc::new(RefCell::new(Vec::new()));
        let mut vm = Vm::new();
        {
            let marks = Rc::clone(&marks);
            vm.define_simple_command(0, move |script| {
                marks.borrow_mut().push(script.pop_int()?);
                Ok(())
            });
        }
        let mut runtime =
            VmScript::from_bytes(&artifacts.ncs, "nested-loop-match").expect("vm image");
        runtime.run(&vm).expect("vm run");
        assert_eq!(&*marks.borrow(), &[9, 9]);
    }

    #[test]
    fn match_scrutinees_are_once_in_for_conditions() {
        let source = lower(
            "enum State { Off, On } State read() { return State::Off; } void main() { for (; \
             match read() { State::Off => 1, State::On => 0 };) { break; } }",
        );
        assert_eq!(source.matches("read (").count(), 2);
        let script = parse_tokens(lex_text(SourceId::new(0), &source).expect("relex"), None)
            .expect("strict parse");
        analyze_script(&script, None).expect("strict semantic analysis");
        compile_script(&script, None, CompileOptions::default()).expect("strict compilation");
    }

    #[test]
    fn block_matches_in_condition_headers_preserve_short_circuit_and_loop_points() {
        let source = lower(
            r#"
                enum State { Off, On }
                State read_state() { Mark(1); return State::Off; }

                void main() {
                    int flag = 1;
                    if (match read_state() {
                        State::Off => { int value = 1; Mark(2); value },
                        State::On => 0,
                    }) {
                        Mark(3);
                    }
                    if (0) {
                    } else if (match read_state() {
                        State::Off => { Mark(6); 1 },
                        State::On => 0,
                    }) {
                        Mark(7);
                    }
                    while (flag && match read_state() {
                        State::Off => { Mark(4); 1 },
                        State::On => 0,
                    }) {
                        break;
                    }
                    for (; flag && match read_state() {
                        State::Off => { Mark(5); 1 },
                        State::On => 0,
                    };) {
                        break;
                    }
                }
            "#,
        );
        let script = parse_tokens(lex_text(SourceId::new(0), &source).expect("relex"), None)
            .expect("strict parse");
        let langspec = parse_langspec("nwscript", "void Mark(int value);").expect("langspec");
        analyze_script(&script, Some(&langspec)).expect("strict semantic analysis");
        let artifacts = compile_script(&script, Some(&langspec), CompileOptions::default())
            .expect("strict compilation");
        let observed = Rc::new(RefCell::new(Vec::new()));
        let mut vm = Vm::new();
        {
            let observed = Rc::clone(&observed);
            vm.define_simple_command(0, move |script| {
                observed.borrow_mut().push(script.pop_int()?);
                Ok(())
            });
        }
        let mut runtime =
            VmScript::from_bytes(&artifacts.ncs, "header-block-match").expect("vm image");
        runtime.run(&vm).expect("vm run");
        assert_eq!(&*observed.borrow(), &[1, 2, 3, 1, 6, 7, 1, 4, 1, 5]);
    }

    #[test]
    fn string_and_float_enum_switches_use_integer_tags() {
        let source = lower(
            "enum Name : string { A = \"a\", B = \"b\" } enum Ratio : float { Low = 0.5f, High = \
             1.5f } int f(Name name, Ratio ratio) { switch (name) { case Name::A: return 1; \
             default: return 0; } }",
        );
        assert!(source.contains("__nwnrs_tag_Name"));
        assert!(source.contains("__nwnrs_tag_Ratio"));
        assert!(!source.contains("Name::"));
        assert!(parse_tokens(lex_text(SourceId::new(0), &source).expect("relex"), None).is_ok());
    }

    #[test]
    fn enum_switches_resolve_fields_calls_and_qualified_case_owners() {
        let source = lower(
            "enum State { Off, On } enum Name : string { A = \"a\", B = \"b\" } struct Holder { \
             State state; Name name; }; State read_state() { return State::On; } Name read_name() \
             { return Name::B; } int by_field(struct Holder holder) { switch (holder.state) { \
             case State::On: return 1; default: return 0; } return 0; } int by_call() { switch \
             (read_state()) { case State::On: return 1; default: return 0; } return 0; } int \
             by_string_field(struct Holder holder) { switch (holder.name) { case Name::B: return \
             1; default: return 0; } return 0; } int by_string_call() { switch (read_name()) { \
             case Name::B: return 1; default: return 0; } return 0; }",
        );
        assert!(source.contains("switch ( holder . state )"));
        assert!(source.contains("switch ( read_state ( ) )"));
        assert!(source.contains("switch ( __nwnrs_tag_Name"));
        assert!(!source.contains("State ::"));
        assert!(!source.contains("Name ::"));
        let script = parse_tokens(lex_text(SourceId::new(0), &source).expect("relex"), None)
            .expect("strict parse");
        analyze_script(&script, None).expect("strict semantic analysis");
        compile_script(&script, None, CompileOptions::default()).expect("strict compilation");
    }

    #[test]
    fn generated_helper_names_are_collision_checked_and_deterministic() {
        let source = lower(
            "enum Name : string { A = \"a\", B = \"b\" } int __nwnrs_tag_Name(string value) { \
             return 99; } int __nwnrs_valid_Name(string value) { return 98; } int f(Name value) { \
             switch (value) { case Name::A: return 1; default: return 0; } }",
        );
        assert!(source.contains("int __nwnrs_tag_Name ("));
        assert!(source.contains("int __nwnrs_tag_Name_0 ("));
        assert!(source.contains("int __nwnrs_valid_Name ("));
        assert!(source.contains("int __nwnrs_valid_Name_0 ("));
        assert!(source.contains("switch ( __nwnrs_tag_Name_0 ("));
        assert!(parse_tokens(lex_text(SourceId::new(0), &source).expect("relex"), None).is_ok());
    }

    #[test]
    fn rejects_alias_cycles_duplicate_discriminants_and_non_finite_float_values() {
        let cycle =
            lex_text(SourceId::new(0), "type A = B; type B = A; void f() {} ").expect("lex");
        let error = lower_extensions(cycle).expect_err("alias cycle");
        assert_eq!(
            error.code,
            LanguageExtensionDiagnosticCode::InvalidTypeAlias
        );

        let duplicate =
            lex_text(SourceId::new(0), "enum E { A = 1, B = 1 } void f() {} ").expect("lex");
        let error = lower_extensions(duplicate).expect_err("duplicate enum value");
        assert_eq!(
            error.code,
            LanguageExtensionDiagnosticCode::DuplicateEnumDefinition
        );

        let infinite = lex_text(
            SourceId::new(0),
            "enum E : float { A = 1e999f } void f() {} ",
        )
        .expect("lex");
        let error = lower_extensions(infinite).expect_err("non-finite float value");
        assert_eq!(
            error.code,
            LanguageExtensionDiagnosticCode::InvalidEnumDiscriminant
        );
    }

    #[test]
    fn float_enums_require_explicit_finite_unique_values() {
        let missing =
            lex_text(SourceId::new(0), "enum E : float { A } void main() {} ").expect("lex");
        let error = lower_extensions(missing).expect_err("missing float discriminant");
        assert_eq!(
            error.code,
            LanguageExtensionDiagnosticCode::InvalidEnumDiscriminant
        );

        // Positive and negative zero compare equal as NWScript floats, even
        // though IEEE-754 gives them different bit patterns.
        let signed_zero = lex_text(
            SourceId::new(0),
            "enum E : float { A = 0.0f, B = -0.0f } void main() {} ",
        )
        .expect("lex");
        let error = lower_extensions(signed_zero).expect_err("duplicate float discriminant");
        assert_eq!(
            error.code,
            LanguageExtensionDiagnosticCode::DuplicateEnumDefinition
        );

        let finite = lower("enum E : float { A = -1.25f, B = 2.5f } void main() {} ");
        assert!(finite.contains("float"));
        assert!(parse_tokens(lex_text(SourceId::new(0), &finite).expect("relex"), None).is_ok());
    }

    #[test]
    fn checked_conversion_in_call_argument_evaluates_input_once() {
        let source = lower(
            "enum State { Off, On } int raw() { return 2; } int fallback() { return 3; } void \
             consume(State value) {} void main() { consume(State(raw(), fallback())); }",
        );
        assert_eq!(source.matches("= raw").count(), 1);
        assert_eq!(source.matches(": fallback").count(), 1);
        assert!(parse_tokens(lex_text(SourceId::new(0), &source).expect("relex"), None).is_ok());
    }

    #[test]
    fn checked_conversions_preserve_native_right_to_left_call_argument_order() {
        let source = lower(
            "enum State { Off, On } int readLeft() { Mark(1); return 0; } int readRight() { \
             Mark(2); return 0; } void consume(State left, State right) {} void main() { \
             consume(State(readLeft(), State::Off), State(readRight(), State::Off)); }",
        );
        let script = parse_tokens(lex_text(SourceId::new(0), &source).expect("relex"), None)
            .expect("strict parse");
        let langspec = parse_langspec("nwscript", "void Mark(int value);").expect("langspec");
        analyze_script(&script, Some(&langspec)).expect("strict semantic analysis");
        let artifacts = compile_script(&script, Some(&langspec), CompileOptions::default())
            .expect("strict compilation");
        let observed = Rc::new(RefCell::new(Vec::new()));
        let mut vm = Vm::new();
        {
            let observed = Rc::clone(&observed);
            vm.define_simple_command(0, move |script| {
                observed.borrow_mut().push(script.pop_int()?);
                Ok(())
            });
        }
        let mut runtime = VmScript::from_bytes(&artifacts.ncs, "call-order").expect("vm image");
        runtime.run(&vm).expect("vm run");
        assert_eq!(*observed.borrow(), vec![2, 1]);
    }

    #[test]
    fn match_scrutinees_remain_lazy_in_logical_and_conditional_branches() {
        let source = lower(
            "enum State { Off, On } State read() { Mark(9); return State::Off; } int andCase(int \
             flag) { return flag && match read() { State::Off => 1, State::On => 0 }; } int \
             orCase(int flag) { return flag || match read() { State::Off => 1, State::On => 0 }; \
             } int ternaryCase(int flag) { return flag ? match read() { State::Off => 1, \
             State::On => 0 } : 0; } void main() { andCase(0); orCase(1); ternaryCase(0); \
             ternaryCase(1); }",
        );
        let script = parse_tokens(lex_text(SourceId::new(0), &source).expect("relex"), None)
            .expect("strict parse");
        let langspec = parse_langspec("nwscript", "void Mark(int value);").expect("langspec");
        analyze_script(&script, Some(&langspec)).expect("strict semantic analysis");
        let artifacts = compile_script(&script, Some(&langspec), CompileOptions::default())
            .expect("strict compilation");
        let observed = Rc::new(RefCell::new(Vec::new()));
        let mut vm = Vm::new();
        {
            let observed = Rc::clone(&observed);
            vm.define_simple_command(0, move |script| {
                observed.borrow_mut().push(script.pop_int()?);
                Ok(())
            });
        }
        let mut runtime = VmScript::from_bytes(&artifacts.ncs, "lazy-branches").expect("vm image");
        runtime.run(&vm).expect("vm run");
        assert_eq!(&*observed.borrow(), &[9]);
    }

    #[test]
    fn block_matches_remain_lazy_in_expression_statements() {
        let source = lower(
            "enum State { Off, On } State read() { Mark(9); return State::Off; } int andCase(int \
             flag) { return flag && match read() { State::Off => { Mark(1); 1 }, State::On => 0 \
             }; } int parenthesizedAndCase(int flag) { return (flag && match read() { State::Off \
             => { Mark(4); 1 }, State::On => 0 }); } int orCase(int flag) { return flag || match \
             read() { State::Off => { Mark(2); 1 }, State::On => 0 }; } int ternaryCase(int flag) \
             { return flag ? match read() { State::Off => { Mark(3); 1 }, State::On => 0 } : 0; } \
             void main() { andCase(0); parenthesizedAndCase(0); orCase(1); ternaryCase(0); \
             ternaryCase(1); }",
        );
        let script = parse_tokens(lex_text(SourceId::new(0), &source).expect("relex"), None)
            .expect("strict parse");
        let langspec = parse_langspec("nwscript", "void Mark(int value);").expect("langspec");
        analyze_script(&script, Some(&langspec)).expect("strict semantic analysis");
        let artifacts = compile_script(&script, Some(&langspec), CompileOptions::default())
            .expect("strict compilation");
        let observed = Rc::new(RefCell::new(Vec::new()));
        let mut vm = Vm::new();
        {
            let observed = Rc::clone(&observed);
            vm.define_simple_command(0, move |script| {
                observed.borrow_mut().push(script.pop_int()?);
                Ok(())
            });
        }
        let mut runtime =
            VmScript::from_bytes(&artifacts.ncs, "lazy-block-matches").expect("vm image");
        runtime.run(&vm).expect("vm run");
        assert_eq!(&*observed.borrow(), &[9, 3]);
    }

    #[test]
    fn block_match_nested_in_call_argument_keeps_sibling_rtl_order() {
        let source = lower(
            "enum State { Off, On } int read_left() { Mark(1); return 2; } int read_right() { \
             Mark(2); return 3; } void consume(int left, int right) {} void main() { \
             consume(read_left() + match State::Off { State::Off => { Mark(3); 4 }, State::On => \
             0 }, read_right()); }",
        );
        let script = parse_tokens(lex_text(SourceId::new(0), &source).expect("relex"), None)
            .expect("strict parse");
        let langspec = parse_langspec("nwscript", "void Mark(int value);").expect("langspec");
        analyze_script(&script, Some(&langspec)).expect("strict semantic analysis");
        let artifacts = compile_script(&script, Some(&langspec), CompileOptions::default())
            .expect("strict compilation");
        let observed = Rc::new(RefCell::new(Vec::new()));
        let mut vm = Vm::new();
        {
            let observed = Rc::clone(&observed);
            vm.define_simple_command(0, move |script| {
                observed.borrow_mut().push(script.pop_int()?);
                Ok(())
            });
        }
        let mut runtime =
            VmScript::from_bytes(&artifacts.ncs, "nested-call-order").expect("vm image");
        runtime.run(&vm).expect("vm run");
        assert_eq!(&*observed.borrow(), &[2, 1, 3]);
    }

    #[test]
    fn block_match_call_in_short_circuit_branch_keeps_rtl_order() {
        let source = lower(
            "enum State { Off, On } int read_right() { Mark(2); return 1; } int combine(int left, \
             int right) { return left + right; } int check(int flag) { return flag && \
             combine(match State::Off { State::Off => { Mark(3); 1 }, State::On => 0 }, \
             read_right()); } void main() { check(0); check(1); }",
        );
        let script = parse_tokens(lex_text(SourceId::new(0), &source).expect("relex"), None)
            .expect("strict parse");
        let langspec = parse_langspec("nwscript", "void Mark(int value);").expect("langspec");
        analyze_script(&script, Some(&langspec)).expect("strict semantic analysis");
        let artifacts = compile_script(&script, Some(&langspec), CompileOptions::default())
            .expect("strict compilation");
        let observed = Rc::new(RefCell::new(Vec::new()));
        let mut vm = Vm::new();
        {
            let observed = Rc::clone(&observed);
            vm.define_simple_command(0, move |script| {
                observed.borrow_mut().push(script.pop_int()?);
                Ok(())
            });
        }
        let mut runtime =
            VmScript::from_bytes(&artifacts.ncs, "lazy-call-order").expect("vm image");
        runtime.run(&vm).expect("vm run");
        assert_eq!(&*observed.borrow(), &[2, 3]);
    }

    #[test]
    fn match_scrutinee_stays_inside_deferred_action_context() {
        let source = lower(
            "enum State { Off, On } State read() { Mark(9); return State::Off; } void main() { \
             DelayCommand(1.0, PrintInteger(match read() { State::Off => 7, State::On => 8 })); }",
        );
        let script = parse_tokens(lex_text(SourceId::new(0), &source).expect("relex"), None)
            .expect("strict parse");
        let langspec = parse_langspec(
            "nwscript",
            "void DelayCommand(float seconds, action aAction); void PrintInteger(int n); void \
             Mark(int value);",
        )
        .expect("langspec");
        analyze_script(&script, Some(&langspec)).expect("strict semantic analysis");
        let artifacts = compile_script(&script, Some(&langspec), CompileOptions::default())
            .expect("strict compilation");

        let delayed = Rc::new(RefCell::new(None));
        let marks = Rc::new(RefCell::new(Vec::new()));
        let printed = Rc::new(RefCell::new(Vec::new()));
        let mut vm = Vm::new();
        {
            let delayed = Rc::clone(&delayed);
            vm.define_command(0, move |script, _command, argc| {
                assert_eq!(argc, 2);
                assert_eq!(script.pop_float()?, 1.0);
                *delayed.borrow_mut() = script.saved_situation().cloned();
                Ok(())
            });
        }
        {
            let printed = Rc::clone(&printed);
            vm.define_command(1, move |script, _command, argc| {
                assert_eq!(argc, 1);
                printed.borrow_mut().push(script.pop_int()?);
                Ok(())
            });
        }
        {
            let marks = Rc::clone(&marks);
            vm.define_command(2, move |script, _command, argc| {
                assert_eq!(argc, 1);
                marks.borrow_mut().push(script.pop_int()?);
                Ok(())
            });
        }

        let mut runtime = VmScript::from_bytes(&artifacts.ncs, "deferred-match").expect("vm image");
        runtime.run(&vm).expect("initial vm run");
        assert!(marks.borrow().is_empty(), "scrutinee escaped DelayCommand");
        assert!(
            printed.borrow().is_empty(),
            "action ran before it was deferred"
        );

        let saved = delayed
            .borrow()
            .clone()
            .expect("missing saved action situation");
        vm.run_situation(&saved).expect("deferred vm run");
        assert_eq!(&*marks.borrow(), &[9]);
        assert_eq!(&*printed.borrow(), &[7]);
    }

    #[test]
    fn block_match_stays_inside_deferred_action_and_preserves_rtl_order() {
        let source = lower(
            "enum State { Off, On } State read_state(State state) { Mark(1); return state; } int \
             read_right() { Mark(2); return 3; } void consume(int left, int right) { Mark(left); \
             Mark(right); } void main() { State state; DelayCommand(1.0, consume(match \
             read_state(state) { State::Off => { Mark(4); 7 }, State::On => 8 }, read_right())); }",
        );
        assert!(!source.split_whitespace().any(|token| token == "match"));
        assert!(source.contains("__nwnrs_action_"));
        let script = parse_tokens(lex_text(SourceId::new(0), &source).expect("relex"), None)
            .expect("strict parse");
        let langspec = parse_langspec(
            "nwscript",
            "void DelayCommand(float seconds, action aAction); void Mark(int value);",
        )
        .expect("langspec");
        analyze_script(&script, Some(&langspec)).expect("strict semantic analysis");
        let artifacts = compile_script(&script, Some(&langspec), CompileOptions::default())
            .expect("strict compilation");

        let delayed = Rc::new(RefCell::new(None));
        let marks = Rc::new(RefCell::new(Vec::new()));
        let mut vm = Vm::new();
        {
            let delayed = Rc::clone(&delayed);
            vm.define_command(0, move |script, _command, argc| {
                assert_eq!(argc, 2);
                assert_eq!(script.pop_float()?, 1.0);
                *delayed.borrow_mut() = script.saved_situation().cloned();
                Ok(())
            });
        }
        {
            let marks = Rc::clone(&marks);
            vm.define_command(1, move |script, _command, argc| {
                assert_eq!(argc, 1);
                marks.borrow_mut().push(script.pop_int()?);
                Ok(())
            });
        }

        let mut runtime =
            VmScript::from_bytes(&artifacts.ncs, "deferred-block-match").expect("vm image");
        runtime.run(&vm).expect("initial vm run");
        assert!(
            marks.borrow().is_empty(),
            "block action ran before deferral"
        );

        let saved = delayed
            .borrow()
            .clone()
            .expect("missing saved action situation");
        vm.run_situation(&saved).expect("deferred vm run");
        // DelayCommand captures the action, so the body starts only here.
        // Its nested consume call still evaluates native arguments right to
        // left: read_right (2), then read_state (1), then the selected arm (4).
        assert_eq!(&*marks.borrow(), &[2, 1, 4, 7, 3]);
    }

    #[test]
    fn executes_nested_int_and_string_enum_matches_with_block_arms() {
        let source = lower(
            r#"
                enum Mode { Off, On, #[default] Unknown = 5 }
                enum Word : string { Hello = "hello", Goodbye = "goodbye" }
                struct Holder { Mode mode; };
                int should_use_first() { return 0; }

                int choose(Mode mode) {
                    return 10 + match mode {
                        Mode::Off => 1,
                        Mode::On if should_use_first() => 2,
                        Mode::On => { int adjustment = 3; adjustment + 1 },
                        Mode::Unknown => 5,
                    };
                }

                int early(Mode mode) {
                    return match mode {
                        Mode::Off => 0,
                        Mode::On => { return 9; }
                        Mode::Unknown => 5,
                    };
                }

                int string_switch(Word word) {
                    switch (word) {
                        case Word::Hello: return 1;
                        case Word::Goodbye: return 2;
                    }
                    return 0;
                }

                int statement_return(Mode mode) {
                    match mode {
                        Mode::Off => { return 3; }
                        Mode::On => { return 4; }
                        Mode::Unknown => { return 5; }
                    }
                }

                int break_from_match() {
                    int result = 0;
                    while (1) {
                        match Mode::On {
                            Mode::Off => {}
                            Mode::On => { result = 8; break; }
                            Mode::Unknown => {}
                        }
                        result = 1;
                    }
                    return result;
                }

                void main() {
                    struct Holder holder;
                    PrintInteger(choose(Mode::On));
                    PrintInteger(int(holder.mode));
                    PrintInteger(early(Mode::On));
                    PrintInteger(string_switch(Word::Goodbye));
                    PrintInteger(statement_return(Mode::On));
                    PrintInteger(break_from_match());
                    PrintString(match Word::Goodbye {
                        Word::Hello => "wrong",
                        Word::Goodbye => "right",
                    });
                }
            "#,
        );
        let script = parse_tokens(lex_text(SourceId::new(0), &source).expect("relex"), None)
            .expect("strict parse");
        let langspec = parse_langspec(
            "nwscript",
            "void PrintInteger(int n); void PrintString(string s);",
        )
        .expect("langspec");
        analyze_script(&script, Some(&langspec)).expect("strict semantic analysis");
        let artifacts = compile_script(&script, Some(&langspec), CompileOptions::default())
            .expect("strict compilation");

        let integers = Rc::new(RefCell::new(Vec::new()));
        let strings = Rc::new(RefCell::new(Vec::new()));
        let mut vm = Vm::new();
        {
            let integers = Rc::clone(&integers);
            vm.define_simple_command(0, move |script| {
                integers.borrow_mut().push(script.pop_int()?);
                Ok(())
            });
        }
        {
            let strings = Rc::clone(&strings);
            vm.define_simple_command(1, move |script| {
                strings.borrow_mut().push(script.pop_string()?.into_bytes());
                Ok(())
            });
        }

        let mut runtime =
            VmScript::from_bytes(&artifacts.ncs, "enum-match-main").expect("vm image");
        runtime.run(&vm).expect("vm run");

        assert_eq!(&*integers.borrow(), &[14, 5, 9, 2, 4, 8]);
        assert_eq!(&*strings.borrow(), &[b"right".to_vec()]);
    }

    #[test]
    fn match_block_arms_preserve_initializer_order_and_conditional_returns() {
        let source = lower(
            r#"
                enum State { Off, On }

                int read_value() {
                    Mark(1);
                    return 3;
                }

                int read_left() {
                    Mark(5);
                    return 2;
                }

                int read_right() {
                    Mark(6);
                    return 3;
                }

                void consume(int left, int right) {}

                int choose(State state) {
                    return match state {
                        State::Off => { int value = read_value(); Mark(2); value },
                        State::On => 0,
                    };
                }

                int choose_with_conditional_return(State state) {
                    return match state {
                        State::Off => { if (1) { return 7; } return 8; },
                        State::On => { return 9; },
                    };
                }

                int choose_with_outer_expression(State state) {
                    return 10 + match state {
                        State::Off => { return 9; },
                        State::On => 2,
                    };
                }

                void main() {
                    PrintInteger(choose(State::Off));
                    PrintInteger(choose_with_conditional_return(State::Off));
                    PrintInteger(choose_with_conditional_return(State::On));
                    PrintInteger(choose_with_outer_expression(State::Off));
                    PrintInteger(choose_with_outer_expression(State::On));
                    PrintInteger(match State::Off {
                        State::Off => { int value = read_value(); Mark(3); value },
                        State::On => 0,
                    });
                    PrintInteger(
                        match State::Off { State::Off => { int value = read_left(); value }, State::On => 0 }
                        + match State::On { State::On => { int value = read_right(); value }, State::Off => 0 }
                    );
                    consume(
                        match State::Off { State::Off => { int value = read_left(); value }, State::On => 0 },
                        read_right()
                    );
                }
            "#,
        );
        let script = parse_tokens(lex_text(SourceId::new(0), &source).expect("relex"), None)
            .expect("strict parse");
        let langspec = parse_langspec(
            "nwscript",
            "void Mark(int value); void PrintInteger(int value);",
        )
        .expect("langspec");
        analyze_script(&script, Some(&langspec)).expect("strict semantic analysis");
        let artifacts = compile_script(&script, Some(&langspec), CompileOptions::default())
            .expect("strict compilation");

        let marks = Rc::new(RefCell::new(Vec::new()));
        let integers = Rc::new(RefCell::new(Vec::new()));
        let mut vm = Vm::new();
        {
            let marks = Rc::clone(&marks);
            vm.define_simple_command(0, move |script| {
                marks.borrow_mut().push(script.pop_int()?);
                Ok(())
            });
        }
        {
            let integers = Rc::clone(&integers);
            vm.define_simple_command(1, move |script| {
                integers.borrow_mut().push(script.pop_int()?);
                Ok(())
            });
        }
        let mut runtime =
            VmScript::from_bytes(&artifacts.ncs, "match-block-order").expect("vm image");
        runtime.run(&vm).expect("vm run");

        assert_eq!(&*marks.borrow(), &[1, 2, 1, 3, 5, 6, 6, 5]);
        assert_eq!(&*integers.borrow(), &[3, 7, 9, 9, 12, 3, 5]);
    }

    #[test]
    fn checked_enum_conversions_accept_declared_values_and_apply_fallbacks() {
        let source = lower(
            r#"
                enum State { Off = 1, On = 2 }
                enum Phase : string { Before = "before", After = "after" }

                void main() {
                    int valid = 2;
                    int invalid = 99;
                    string valid_text = "after";
                    string invalid_text = "unknown";
                    PrintInteger(int(State(valid, State::Off)));
                    PrintInteger(int(State(invalid, State::Off)));
                    PrintString(string(Phase(valid_text, Phase::Before)));
                    PrintString(string(Phase(invalid_text, Phase::Before)));
                }
            "#,
        );
        let script = parse_tokens(lex_text(SourceId::new(0), &source).expect("relex"), None)
            .expect("strict parse");
        let langspec = parse_langspec(
            "nwscript",
            "void PrintInteger(int n); void PrintString(string s);",
        )
        .expect("langspec");
        analyze_script(&script, Some(&langspec)).expect("strict semantic analysis");
        let artifacts = compile_script(&script, Some(&langspec), CompileOptions::default())
            .expect("strict compilation");

        let integers = Rc::new(RefCell::new(Vec::new()));
        let strings = Rc::new(RefCell::new(Vec::new()));
        let mut vm = Vm::new();
        {
            let integers = Rc::clone(&integers);
            vm.define_simple_command(0, move |script| {
                integers.borrow_mut().push(script.pop_int()?);
                Ok(())
            });
        }
        {
            let strings = Rc::clone(&strings);
            vm.define_simple_command(1, move |script| {
                strings.borrow_mut().push(script.pop_string()?.into_bytes());
                Ok(())
            });
        }

        let mut runtime =
            VmScript::from_bytes(&artifacts.ncs, "checked-enum-conversion").expect("vm image");
        runtime.run(&vm).expect("vm run");

        assert_eq!(&*integers.borrow(), &[2, 1]);
        assert_eq!(&*strings.borrow(), &[b"after".to_vec(), b"before".to_vec()]);
    }

    #[test]
    fn checked_conversion_is_once_evaluated_in_loop_conditions() {
        let source = lower(
            "enum State { Off, On } State read() { return State::Off; } int fallback() { return \
             0; } void main() { while (State(read(), fallback()) == State::Off) { break; } }",
        );
        // One occurrence belongs to the declaration; the loop condition must
        // contain one call-site occurrence after normalization.
        assert_eq!(source.matches("read (").count(), 2);
        assert_eq!(source.matches(": fallback").count(), 1);
        assert!(parse_tokens(lex_text(SourceId::new(0), &source).expect("relex"), None).is_ok());
    }

    #[test]
    fn scalar_and_global_enum_defaults_become_explicit_initializers() {
        let source = lower(
            "enum State { Off, #[default] On } State globalState; void main() { State localState; \
             localState = State::Off; }",
        );
        assert!(source.contains("int globalState = 1"));
        assert!(source.contains("int localState = 1"));
        assert!(!source.contains("#[default]"));
        assert!(parse_tokens(lex_text(SourceId::new(0), &source).expect("relex"), None).is_ok());
    }

    #[test]
    fn nested_struct_enum_defaults_cover_every_leaf_and_preserve_global_order() {
        let source = lower(
            "enum State { Off, #[default] On } struct Inner { State state; }; struct Outer { \
             State direct; struct Inner inner; }; State first; struct Outer aggregate, second; \
             void consume(struct Outer left, struct Outer right) {} void main() { State local; \
             struct Outer nested, other; }",
        );
        assert!(source.contains("int first = 1"));
        assert!(source.contains("int local = 1"));
        assert_eq!(source.matches("= __nwnrs_default_Outer").count(), 4);
        assert!(source.contains("__nwnrs_default_"));
        assert!(source.contains(". direct = 1") || source.contains(".direct = 1"));
        assert!(source.contains(". inner . state = 1") || source.contains(".inner.state = 1"));
        let prototype = source
            .find("__nwnrs_default_Outer")
            .expect("outer helper prototype");
        let first_global = source.find("int first").expect("first global");
        assert!(
            prototype < first_global,
            "helper prototype must precede globals"
        );
        let main = source.find("void main").expect("main function");
        let implementation = source
            .rfind("__nwnrs_default_Outer")
            .expect("outer helper implementation");
        assert!(
            main < implementation,
            "helper implementations follow authored code"
        );
        let script = parse_tokens(lex_text(SourceId::new(0), &source).expect("relex"), None)
            .expect("strict parse");
        analyze_script(&script, None).expect("strict semantic analysis");
        compile_script(&script, None, CompileOptions::default()).expect("strict compilation");
    }

    #[test]
    fn enum_switch_preserves_case_order_fallthrough_default_and_break() {
        let source = lower(
            "enum Name : string { A = \"a\", B = \"b\", C = \"c\" } int f(Name value) { switch \
             (value) { case Name::A: value = Name::B; case Name::B: value = Name::C; break; \
             default: value = Name::A; break; } return 0; }",
        );
        let tag = source.find("__nwnrs_tag_Name").expect("tag helper");
        let case_a = source[tag..].find("case 0 :").expect("first case");
        let case_b = source[tag..].find("case 1 :").expect("second case");
        let default = source[tag..].find("default :").expect("default");
        assert!(case_a < case_b && case_b < default);
        assert!(source.matches("break ;").count() >= 2);
        let script = parse_tokens(lex_text(SourceId::new(0), &source).expect("relex"), None)
            .expect("strict parse");
        analyze_script(&script, None).expect("strict semantic analysis");
        compile_script(&script, None, CompileOptions::default()).expect("strict compilation");
    }

    #[test]
    fn formatted_lowered_source_relexes_and_strictly_parses() {
        let tokens = lex_text(
            SourceId::new(0),
            "enum State { Off, On } int f(State value) { return match value { State::Off => 0, _ \
             => 1 }; }",
        )
        .expect("lex");
        let lowered = super::lower_extensions_source(tokens).expect("lower");
        assert!(
            lowered
                .formatted_source
                .windows(4)
                .any(|pair| pair == b"    ")
        );
        let reparsed = lex_bytes(SourceId::new(0), &lowered.formatted_source).expect("relex");
        let script = parse_tokens(reparsed, None).expect("strict parse");
        analyze_script(&script, None).expect("strict semantic analysis");
        let artifacts =
            compile_script(&script, None, CompileOptions::default()).expect("strict compilation");
        assert!(!artifacts.ncs.is_empty());
    }
}
