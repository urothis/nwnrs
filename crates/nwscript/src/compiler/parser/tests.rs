use super::{
    ExprKind, Literal, ParseError, Stmt, TopLevelItem, UnaryOp, parse_bytes, parse_resolved_script,
    parse_source, parse_source_bundle, parse_source_bundle_with_cancellation, parse_text,
    parse_tokens, parse_tokens_with_limits,
};
use crate::{
    BuiltinFunction, BuiltinParameter, BuiltinType, BuiltinValue, CancellationToken,
    CompilerResourceLimits, InMemoryScriptResolver, LangSpec, SourceFile, SourceId,
    SourceLoadOptions, TypeKind, lex_text, load_source_bundle,
};

fn test_langspec() -> LangSpec {
    LangSpec {
        engine_num_structures: 3,
        engine_structures:     vec![
            "effect".to_string(),
            "location".to_string(),
            "json".to_string(),
        ],
        constants:             Vec::new(),
        functions:             Vec::new(),
    }
}

fn test_langspec_with_builtin_get_master() -> LangSpec {
    let mut langspec = test_langspec();
    langspec.functions.push(BuiltinFunction {
        name:        "GetMaster".to_string(),
        return_type: BuiltinType::Object,
        parameters:  vec![BuiltinParameter {
            name:    "oAssociate".to_string(),
            ty:      BuiltinType::Object,
            default: Some(BuiltinValue::ObjectSelf),
        }],
    });
    langspec
}

fn test_langspec_with_known_call() -> LangSpec {
    let mut langspec = test_langspec();
    langspec.functions.push(BuiltinFunction {
        name:        "Known".to_string(),
        return_type: BuiltinType::Int,
        parameters:  vec![BuiltinParameter {
            name:    "value".to_string(),
            ty:      BuiltinType::Int,
            default: None,
        }],
    });
    langspec
}

fn test_langspec_with_print_integer() -> LangSpec {
    let mut langspec = test_langspec();
    langspec.functions.push(BuiltinFunction {
        name:        "PrintInteger".to_string(),
        return_type: BuiltinType::Void,
        parameters:  vec![BuiltinParameter {
            name:    "value".to_string(),
            ty:      BuiltinType::Int,
            default: None,
        }],
    });
    langspec
}

#[test]
fn parser_test_configuration_is_also_strict_vanilla() {
    // This test intentionally lives in the library test module. Public
    // integration tests compile the library without `cfg(test)`; this catches
    // a test-only dialect switch that would otherwise hide extension syntax
    // acceptance during unit testing.
    for source in [
        "enum Ratio : float { Low = 0.5f, High = 1.0f } void main() {}",
        "type Alias = int; void main() {}",
        "enum State { Off } void main() { int value = State::Off; }",
        "void main() { int value = match 1 { _ => 1 }; }",
        "static_assert(1); void main() {}",
        "#[nwnrs::event::module_load::before] void main() {}",
    ] {
        let source_id = SourceId::new(29);
        let langspec = test_langspec();
        let tokens = lex_text(source_id, source).expect("extension fixture should lex");
        assert!(
            parse_tokens(tokens.clone(), Some(&langspec)).is_err(),
            "test-mode parse_tokens accepted language-owned syntax: {source}"
        );
        assert!(
            parse_tokens_with_limits(tokens, Some(&langspec), CompilerResourceLimits::default(),)
                .is_err(),
            "test-mode parse_tokens_with_limits accepted language-owned syntax: {source}"
        );
        let source_file = SourceFile::new(source_id, "strict.nss", source.as_bytes().to_vec());
        assert!(
            parse_source(&source_file, Some(&langspec)).is_err(),
            "test-mode parse_source accepted language-owned syntax: {source}"
        );
        assert!(
            parse_bytes(source_id, source.as_bytes(), Some(&langspec)).is_err(),
            "test-mode parse_bytes accepted language-owned syntax: {source}"
        );

        let mut resolver = InMemoryScriptResolver::new();
        resolver.insert_source("strict.nss", source.as_bytes().to_vec());
        let bundle = load_source_bundle(&resolver, "strict.nss", SourceLoadOptions::default())
            .expect("load extension fixture");
        assert!(
            parse_source_bundle(&bundle, Some(&langspec)).is_err(),
            "test-mode parse_source_bundle accepted language-owned syntax: {source}"
        );
        assert!(
            parse_source_bundle_with_cancellation(
                &bundle,
                Some(&langspec),
                &CancellationToken::new()
            )
            .is_err(),
            "test-mode parse_source_bundle_with_cancellation accepted language-owned syntax: \
             {source}"
        );
        assert!(
            parse_resolved_script(
                &resolver,
                "strict.nss",
                SourceLoadOptions::default(),
                Some(&langspec),
            )
            .is_err(),
            "test-mode parse_resolved_script accepted language-owned syntax: {source}"
        );
    }
}

#[test]
fn parser_matches_native_source_order_for_function_calls() {
    let langspec = test_langspec();

    let error = parse_text(
        SourceId::new(40),
        "void main() { Later(); } void Later() {}",
        Some(&langspec),
    )
    .expect_err("calls to later functions must not be visible yet");
    let ParseError::Parse(error) = error else {
        panic!("expected parser diagnostic");
    };
    assert_eq!(error.code, crate::CompilerErrorCode::UndefinedIdentifier);

    parse_text(
        SourceId::new(41),
        "void Later(); void main() { Later(); }",
        Some(&langspec),
    )
    .expect("a prior prototype should make the function visible");

    parse_text(
        SourceId::new(42),
        "void main() { main(); }",
        Some(&langspec),
    )
    .expect("the function identifier is installed before its body is parsed");
}

#[test]
fn parser_matches_native_unknown_call_diagnostics_by_context() {
    let langspec = test_langspec();

    let error = parse_text(
        SourceId::new(43),
        "void main() { int value = Missing(); }",
        Some(&langspec),
    )
    .expect_err("unknown declaration initializer call should fail");
    let ParseError::Parse(error) = error else {
        panic!("expected parser diagnostic");
    };
    assert_eq!(error.code, crate::CompilerErrorCode::ParsingVariableList);

    let error = parse_text(
        SourceId::new(44),
        "void main() { Missing(); }",
        Some(&langspec),
    )
    .expect_err("unknown ordinary call should fail");
    let ParseError::Parse(error) = error else {
        panic!("expected parser diagnostic");
    };
    assert_eq!(error.code, crate::CompilerErrorCode::UndefinedIdentifier);
}

#[test]
fn parser_preserves_initializer_diagnostics_across_expression_contexts() {
    let langspec = test_langspec_with_known_call();
    let cases = [
        (
            "Known(Missing())",
            crate::CompilerErrorCode::UndefinedIdentifier,
        ),
        (
            "1 + Missing()",
            crate::CompilerErrorCode::ParsingVariableList,
        ),
        ("-Missing()", crate::CompilerErrorCode::ParsingVariableList),
        (
            "(Missing())",
            crate::CompilerErrorCode::UnknownStateInCompiler,
        ),
    ];

    for (initializer, expected_code) in cases {
        let source = format!("void main() {{ int value = {initializer}; }}");
        let error = parse_text(SourceId::new(48), &source, Some(&langspec))
            .expect_err("initializer fixture should fail");
        let ParseError::Parse(error) = error else {
            panic!("expected parser diagnostic for {initializer}");
        };
        assert_eq!(
            error.code, expected_code,
            "unexpected diagnostic for initializer {initializer}"
        );
    }
}

#[test]
fn parser_accepts_matching_builtin_prototypes_and_rejects_mismatches_early() {
    let langspec = test_langspec_with_builtin_get_master();

    parse_text(
        SourceId::new(45),
        "object GetMaster(object oAssociate = OBJECT_SELF); void main() {}",
        Some(&langspec),
    )
    .expect("an identical builtin prototype is valid");

    let error = parse_text(SourceId::new(46), "object GetMaster(); }", Some(&langspec))
        .expect_err("a builtin parameter mismatch should fail at the declaration");
    let ParseError::Parse(error) = error else {
        panic!("expected parser diagnostic");
    };
    assert_eq!(
        error.code,
        crate::CompilerErrorCode::FunctionImplementationAndDefinitionDiffer
    );
}

#[test]
fn parser_rejects_matching_builtin_implementations_as_duplicates() {
    let langspec = test_langspec_with_builtin_get_master();
    let error = parse_text(
        SourceId::new(49),
        "object GetMaster(object oAssociate = OBJECT_SELF) { return OBJECT_INVALID; } void main() \
         {}",
        Some(&langspec),
    )
    .expect_err("a source implementation must collide with the builtin implementation");
    let ParseError::Parse(error) = error else {
        panic!("expected parser diagnostic");
    };
    assert_eq!(
        error.code,
        crate::CompilerErrorCode::DuplicateFunctionImplementation
    );
}

#[test]
fn parser_rejects_duplicate_user_implementations_at_registration_time() {
    let error = parse_text(
        SourceId::new(47),
        "void helper() {} void helper() {}",
        Some(&test_langspec()),
    )
    .expect_err("duplicate implementations should fail while parsing the second header");
    let ParseError::Parse(error) = error else {
        panic!("expected parser diagnostic");
    };
    assert_eq!(
        error.code,
        crate::CompilerErrorCode::DuplicateFunctionImplementation
    );
}

#[test]
fn parses_top_level_items_using_upstream_shapes() -> Result<(), Box<dyn std::error::Error>> {
    let script = parse_text(
        SourceId::new(1),
        "#include \"x\"\nint VALUE = 1;\nvoid main(int n = -1) { return; }\neffect fx;",
        Some(&test_langspec()),
    )?;

    assert_eq!(script.items.len(), 4);
    assert!(matches!(
        script.items.first(),
        Some(TopLevelItem::Include(_))
    ));
    assert!(matches!(script.items.get(1), Some(TopLevelItem::Global(_))));
    assert!(matches!(
        script.items.get(2),
        Some(TopLevelItem::Function(_))
    ));
    match script.items.get(3) {
        Some(TopLevelItem::Global(decl)) => {
            assert_eq!(
                decl.ty.kind,
                TypeKind::EngineStructure("effect".to_string())
            );
            assert_eq!(
                decl.declarators
                    .first()
                    .map(|declarator| declarator.name.as_str()),
                Some("fx")
            );
        }
        other => {
            return Err(std::io::Error::other(format!(
                "expected global declaration, got {other:?}"
            ))
            .into());
        }
    }
    Ok(())
}

#[test]
fn parses_struct_definitions_and_fields() -> Result<(), Box<dyn std::error::Error>> {
    let script = parse_text(
        SourceId::new(2),
        "struct Foo { int a, b; vector dir; struct Bar child; };",
        Some(&test_langspec()),
    )?;

    match script.items.first() {
        Some(TopLevelItem::Global(decl)) => {
            return Err(std::io::Error::other(format!(
                "expected struct declaration, got global {decl:?}"
            ))
            .into());
        }
        Some(TopLevelItem::Struct(def)) => {
            assert_eq!(def.name, "Foo");
            assert_eq!(def.fields.len(), 3);
            assert_eq!(def.fields.first().map(|field| field.names.len()), Some(2));
            assert_eq!(
                def.fields.get(1).map(|field| field.ty.kind.clone()),
                Some(TypeKind::Vector)
            );
            assert_eq!(
                def.fields.get(2).map(|field| field.ty.kind.clone()),
                Some(TypeKind::Struct("Bar".to_string()))
            );
        }
        other => {
            return Err(std::io::Error::other(format!(
                "expected struct declaration, got {other:?}"
            ))
            .into());
        }
    }
    Ok(())
}

#[test]
fn parses_expression_precedence_and_postfix_forms() -> Result<(), Box<dyn std::error::Error>> {
    let script = parse_text(
        SourceId::new(3),
        "void main() { a >>= b + c * d.e++ ? f : g; }",
        Some(&test_langspec()),
    )?;

    let function = match script.items.first() {
        Some(TopLevelItem::Function(function)) => function,
        other => {
            return Err(std::io::Error::other(format!("expected function, got {other:?}")).into());
        }
    };
    let body = function
        .body
        .as_ref()
        .ok_or_else(|| std::io::Error::other("function body must exist"))?;
    let stmt = match body.statements.first() {
        Some(Stmt::Expression(stmt)) => stmt,
        other => {
            return Err(std::io::Error::other(format!(
                "expected expression statement, got {other:?}"
            ))
            .into());
        }
    };

    match &stmt.expr.kind {
        ExprKind::Assignment {
            ..
        } => {}
        other => {
            return Err(std::io::Error::other(format!(
                "expected assignment expression, got {other:?}"
            ))
            .into());
        }
    }
    Ok(())
}

#[test]
fn parses_chained_prefix_unary_operators() -> Result<(), Box<dyn std::error::Error>> {
    let script = parse_text(
        SourceId::new(30),
        "void main() { int a = 1; int b = !!~-+a; }",
        Some(&test_langspec()),
    )?;

    let function = match script.items.first() {
        Some(TopLevelItem::Function(function)) => function,
        other => {
            return Err(std::io::Error::other(format!("expected function, got {other:?}")).into());
        }
    };
    assert_eq!(
        function.body.as_ref().map(|body| body.statements.len()),
        Some(2)
    );
    Ok(())
}

#[test]
fn missing_expression_semicolon_points_to_the_expression_at_a_block_boundary()
-> Result<(), Box<dyn std::error::Error>> {
    let source_id = SourceId::new(31);
    let source = "void main() {\n    asd\n}\n";
    let error = parse_text(source_id, source, Some(&test_langspec()))
        .expect_err("missing expression semicolon should fail");
    let ParseError::Parse(error) = error else {
        return Err(std::io::Error::other("expected parser error").into());
    };
    assert_eq!(
        error.code,
        crate::CompilerErrorCode::NoSemicolonAfterExpression
    );
    let source_file = SourceFile::new(source_id, "missing-semicolon.nss", source);
    assert_eq!(source_file.span_text(error.span), Some("asd".to_string()));
    Ok(())
}

#[test]
fn eof_parser_errors_always_point_to_visible_source_text() -> Result<(), Box<dyn std::error::Error>>
{
    let malformed_sources = [
        ("function parameter list", "void main("),
        ("function block", "void main() {\n    int value = 1;\n"),
        (
            "declaration semicolon",
            "void main() {\n    int value = 1\n",
        ),
        ("return semicolon", "int main() {\n    return 1\n"),
        ("call argument list", "void main() {\n    Call(1"),
        ("if condition", "void main() {\n    if (1"),
        ("enum body", "enum State { Ready"),
        ("type alias", "type State = int"),
        ("static assertion", "static_assert(1"),
        (
            "match body",
            "void main() {\n    int value = match (1) { 1 => 2",
        ),
    ];

    for (name, source) in malformed_sources {
        let source_id = SourceId::new(32);
        let error = parse_text(source_id, source, Some(&test_langspec()))
            .expect_err("malformed source should fail");
        let ParseError::Parse(error) = error else {
            return Err(std::io::Error::other(format!("{name} produced a non-parser error")).into());
        };
        let source_file = SourceFile::new(source_id, format!("{name}.nss"), source);
        let selected = source_file
            .span_bytes(error.span)
            .ok_or_else(|| std::io::Error::other(format!("invalid span for {name}")))?;
        assert!(
            !selected.is_empty() && selected.iter().any(|byte| !byte.is_ascii_whitespace()),
            "{name} pointed at empty or whitespace source: {:?}",
            error.span
        );
    }
    Ok(())
}

#[test]
fn parses_control_flow_statements() -> Result<(), Box<dyn std::error::Error>> {
    let script = parse_text(
        SourceId::new(4),
        "void main() { if (a) { return; } else { while (b) { continue; } } for (i = 0; i < 3; i \
         += 1) { break; } switch (n) { case 1: break; default: return; } do { n -= 1; } while \
         (n); }",
        Some(&test_langspec()),
    )?;

    let function = match script.items.first() {
        Some(TopLevelItem::Function(function)) => function,
        other => {
            return Err(std::io::Error::other(format!("expected function, got {other:?}")).into());
        }
    };
    let body = function
        .body
        .as_ref()
        .ok_or_else(|| std::io::Error::other("function body must exist"))?;
    assert!(matches!(body.statements.first(), Some(Stmt::If(_))));
    assert!(matches!(body.statements.get(1), Some(Stmt::For(_))));
    assert!(matches!(body.statements.get(2), Some(Stmt::Switch(_))));
    assert!(matches!(body.statements.get(3), Some(Stmt::DoWhile(_))));
    Ok(())
}

#[test]
fn preserves_magic_and_vector_literals() -> Result<(), Box<dyn std::error::Error>> {
    let script = parse_text(
        SourceId::new(5),
        "void main() { string a = __FILE__; vector v = [1.0, 2.0]; json j = JSON_OBJECT; }",
        Some(&test_langspec()),
    )?;

    let function = match script.items.first() {
        Some(TopLevelItem::Function(function)) => function,
        other => {
            return Err(std::io::Error::other(format!("expected function, got {other:?}")).into());
        }
    };
    let body = function
        .body
        .as_ref()
        .ok_or_else(|| std::io::Error::other("function body must exist"))?;
    match body.statements.first() {
        Some(Stmt::Declaration(decl)) => match decl
            .declarators
            .first()
            .and_then(|declarator| declarator.initializer.as_ref())
        {
            Some(expr) => assert!(matches!(expr.kind, ExprKind::Literal(Literal::Magic(_)))),
            None => return Err(std::io::Error::other("expected initializer").into()),
        },
        other => {
            return Err(
                std::io::Error::other(format!("expected declaration, got {other:?}")).into(),
            );
        }
    }
    Ok(())
}

#[test]
fn rejects_null_statement_after_if_like_upstream() -> Result<(), Box<dyn std::error::Error>> {
    let error = parse_text(
        SourceId::new(6),
        "void main() { if (TRUE) ; }",
        Some(&test_langspec()),
    )
    .expect_err("parser should reject null if body");

    match error {
        ParseError::Parse(error) => {
            assert_eq!(
                error.code,
                crate::CompilerErrorCode::IfConditionCannotBeFollowedByANullStatement
            );
        }
        other => {
            return Err(
                std::io::Error::other(format!("expected parse error, got {other:?}")).into(),
            );
        }
    }
    Ok(())
}

#[test]
fn parses_resolved_script_through_native_includes() -> Result<(), Box<dyn std::error::Error>> {
    let mut resolver = InMemoryScriptResolver::new();
    resolver.insert_source(
        "root",
        br#"#include "util"
int main_value = 5;
"#,
    );
    resolver.insert_source(
        "util",
        br#"int helper = 5;
"#,
    );

    let script = parse_resolved_script(
        &resolver,
        "root",
        SourceLoadOptions::default(),
        Some(&test_langspec()),
    )?;

    assert_eq!(script.items.len(), 2);
    assert!(matches!(
        script.items.first(),
        Some(TopLevelItem::Global(_))
    ));
    assert!(matches!(script.items.get(1), Some(TopLevelItem::Global(_))));
    Ok(())
}

#[test]
fn parses_vanilla_function_parameter_default_constants() -> Result<(), Box<dyn std::error::Error>> {
    let script = parse_text(
        SourceId::new(7),
        "const int BASE = 1; void helper(int literal = 1, int negative = -1, int named = BASE); \
         void main() { return; }",
        Some(&test_langspec()),
    )?;

    let function = match script.items.get(1) {
        Some(TopLevelItem::Function(function)) => function,
        other => {
            return Err(std::io::Error::other(format!("expected function, got {other:?}")).into());
        }
    };
    assert_eq!(function.parameters.len(), 3);
    assert!(matches!(
        function
            .parameters
            .first()
            .and_then(|parameter| parameter.default.as_ref())
            .map(|default| &default.kind),
        Some(ExprKind::Literal(Literal::Integer(1)))
    ));
    assert!(matches!(
        function
            .parameters
            .get(1)
            .and_then(|parameter| parameter.default.as_ref())
            .map(|default| &default.kind),
        Some(ExprKind::Unary {
            op: UnaryOp::Negate,
            ..
        })
    ));
    assert!(matches!(
        function
            .parameters
            .get(2)
            .and_then(|parameter| parameter.default.as_ref())
            .map(|default| &default.kind),
        Some(ExprKind::Identifier(name)) if name == "BASE"
    ));
    Ok(())
}

#[test]
fn rejects_non_primary_function_parameter_defaults_like_native() {
    let cases = [
        (
            "void helper(int value = 1 + 2); void main() {}",
            Some(test_langspec()),
            crate::CompilerErrorCode::UnknownStateInCompiler,
        ),
        (
            "void helper(int value = Missing()); void main() {}",
            Some(test_langspec()),
            crate::CompilerErrorCode::UnknownStateInCompiler,
        ),
        (
            "void helper(int value = PrintInteger(Missing())); void main() {}",
            Some(test_langspec_with_print_integer()),
            crate::CompilerErrorCode::UndefinedIdentifier,
        ),
    ];

    for (source, langspec, expected) in cases {
        let error = parse_text(SourceId::new(8), source, langspec.as_ref())
            .expect_err("non-primary parameter default should fail");
        let ParseError::Parse(error) = error else {
            panic!("expected parser diagnostic for {source}");
        };
        assert_eq!(error.code, expected, "unexpected diagnostic for {source}");
    }
}
