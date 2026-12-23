//! Checks which diagnostic the reference compiler emits first. An error while
//! parsing a declaration can take precedence over errors in later declarations.

use nwscript::compiler::{
    BuiltinConstant, BuiltinFunction, BuiltinParameter, BuiltinType, BuiltinValue,
    CompilerErrorCode, LangSpec, ParseError, SemanticOptions, SourceId, analyze_script,
    analyze_script_with_options, parse_text,
};

const SOURCE_ID: SourceId = SourceId::new(900);

fn parse_error_code(error: ParseError) -> CompilerErrorCode {
    match error {
        ParseError::Lex(error) => error.code,
        ParseError::Parse(error) => error.code,
    }
}

fn frontend_error_code(source: &str, langspec: Option<&LangSpec>) -> CompilerErrorCode {
    let script = match parse_text(SOURCE_ID, source, langspec) {
        Ok(script) => script,
        Err(error) => return parse_error_code(error),
    };

    let result = analyze_script(&script, langspec);
    assert!(result.is_err(), "fixture should fail in the frontend");
    result
        .err()
        .map_or(CompilerErrorCode::UndefinedIdentifier, |error| error.code)
}

fn required_entrypoint_error_code(source: &str, langspec: &LangSpec) -> CompilerErrorCode {
    let parsed = parse_text(SOURCE_ID, source, Some(langspec));
    assert!(parsed.is_ok(), "entrypoint fixture should parse");
    let Some(script) = parsed.ok() else {
        return CompilerErrorCode::UndefinedIdentifier;
    };
    let result = analyze_script_with_options(
        &script,
        Some(langspec),
        SemanticOptions {
            require_entrypoint:       true,
            allow_conditional_script: false,
        },
    );
    assert!(result.is_err(), "fixture should fail in the frontend");
    result
        .err()
        .map_or(CompilerErrorCode::UndefinedIdentifier, |error| error.code)
}

fn langspec_with_functions(functions: Vec<BuiltinFunction>) -> LangSpec {
    LangSpec {
        engine_num_structures: 0,
        engine_structures: Vec::new(),
        constants: vec![
            BuiltinConstant {
                name:  "OBJECT_SELF".to_string(),
                ty:    BuiltinType::Object,
                value: BuiltinValue::ObjectSelf,
            },
            BuiltinConstant {
                name:  "OBJECT_INVALID".to_string(),
                ty:    BuiltinType::Object,
                value: BuiltinValue::ObjectInvalid,
            },
        ],
        functions,
    }
}

fn get_master_langspec() -> LangSpec {
    langspec_with_functions(vec![BuiltinFunction {
        name:        "GetMaster".to_string(),
        return_type: BuiltinType::Object,
        parameters:  vec![BuiltinParameter {
            name:    "oAssociate".to_string(),
            ty:      BuiltinType::Object,
            default: Some(BuiltinValue::ObjectSelf),
        }],
    }])
}

fn determine_combat_round_langspec() -> LangSpec {
    langspec_with_functions(vec![BuiltinFunction {
        name:        "DetermineCombatRound".to_string(),
        return_type: BuiltinType::Void,
        parameters:  vec![
            BuiltinParameter {
                name:    "oIntruder".to_string(),
                ty:      BuiltinType::Object,
                default: Some(BuiltinValue::ObjectInvalid),
            },
            BuiltinParameter {
                name:    "nAI_Difficulty".to_string(),
                ty:      BuiltinType::Int,
                default: Some(BuiltinValue::Int(10)),
            },
        ],
    }])
}

#[test]
fn unknown_bare_value_uses_native_variable_without_type_diagnostic() {
    assert_eq!(
        frontend_error_code("void main() { int value = MISSING_VALUE; }", None),
        CompilerErrorCode::VariableDefinedWithoutType,
    );
}

#[test]
fn unknown_call_in_an_expression_statement_uses_native_undefined_identifier() {
    assert_eq!(
        frontend_error_code("void main() { MissingFunction(); }", None),
        CompilerErrorCode::UndefinedIdentifier,
    );
}

#[test]
fn unknown_call_in_declaration_initializer_fails_while_parsing_the_variable_list() {
    let error = parse_text(
        SOURCE_ID,
        "void main() { int value = MissingFunction(); }",
        None,
    )
    .expect_err("native parser rejects an unknown initializer call");
    assert_eq!(
        parse_error_code(error),
        CompilerErrorCode::ParsingVariableList,
    );
}

#[test]
fn functions_must_be_declared_before_their_first_call() {
    let forward_call = "void main() { Later(); } void Later() {}";
    assert_eq!(
        frontend_error_code(forward_call, None),
        CompilerErrorCode::UndefinedIdentifier,
    );

    let declared_call = "void Later(); void main() { Later(); } void Later() {}";
    let script = parse_text(SOURCE_ID, declared_call, None)
        .expect("a prior function prototype should make the call valid");
    analyze_script(&script, None).expect("a prior function prototype should be sufficient");
}

#[test]
fn constants_must_be_declared_before_their_first_use() {
    let forward_constant =
        "void main() { int value = FutureConstant; } const int FutureConstant = 1;";
    assert_eq!(
        frontend_error_code(forward_constant, None),
        CompilerErrorCode::VariableDefinedWithoutType,
    );

    let declared_constant =
        "const int KnownConstant = 1; void main() { int value = KnownConstant; }";
    let script = parse_text(SOURCE_ID, declared_constant, None)
        .expect("a prior constant declaration should parse");
    analyze_script(&script, None).expect("a prior constant declaration should be visible");
}

#[test]
fn identical_builtin_prototype_is_accepted() {
    let langspec = get_master_langspec();
    let script = parse_text(
        SOURCE_ID,
        "object GetMaster(object oAssociate = OBJECT_SELF); void main() {}",
        Some(&langspec),
    )
    .expect("the identical builtin prototype should parse");
    analyze_script(&script, Some(&langspec))
        .expect("the identical builtin prototype should be accepted");
}

#[test]
fn builtin_implementation_is_rejected_as_a_duplicate() {
    let langspec = get_master_langspec();
    assert_eq!(
        frontend_error_code(
            "object GetMaster(object oAssociate = OBJECT_SELF) { return OBJECT_INVALID; } void \
             main() {}",
            Some(&langspec),
        ),
        CompilerErrorCode::DuplicateFunctionImplementation,
    );
}

#[test]
fn mismatched_builtin_signature_wins_over_later_syntax_error() {
    let langspec = get_master_langspec();
    assert_eq!(
        frontend_error_code("object GetMaster(); void main() {} }", Some(&langspec),),
        CompilerErrorCode::FunctionImplementationAndDefinitionDiffer,
    );
}

#[test]
fn earlier_invalid_constant_wins_over_a_later_user_signature_mismatch() {
    let langspec = langspec_with_functions(Vec::new());
    assert_eq!(
        frontend_error_code(
            "const int Broken = MISSING; void helper(int n); void helper(float n); void main() {}",
            Some(&langspec),
        ),
        CompilerErrorCode::InvalidValueAssignedToConstant,
    );
}

#[test]
fn missing_main_wins_over_body_argument_type_errors() {
    let langspec = determine_combat_round_langspec();
    assert_eq!(
        required_entrypoint_error_code("void helper() { DetermineCombatRound(42); }", &langspec,),
        CompilerErrorCode::NoFunctionMainInScript,
    );
}
