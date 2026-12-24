use super::{SemanticType, analyze_script, analyze_script_with_options};
use crate::{LangSpec, Literal, SemanticOptions, SourceId, parse_text};

fn test_langspec() -> LangSpec {
    LangSpec {
        engine_num_structures: 3,
        engine_structures:     vec![
            "effect".to_string(),
            "location".to_string(),
            "json".to_string(),
        ],
        constants:             vec![
            crate::BuiltinConstant {
                name:  "TRUE".to_string(),
                ty:    crate::BuiltinType::Int,
                value: crate::BuiltinValue::Int(1),
            },
            crate::BuiltinConstant {
                name:  "FALSE".to_string(),
                ty:    crate::BuiltinType::Int,
                value: crate::BuiltinValue::Int(0),
            },
            crate::BuiltinConstant {
                name:  "OBJECT_INVALID".to_string(),
                ty:    crate::BuiltinType::Object,
                value: crate::BuiltinValue::ObjectInvalid,
            },
        ],
        functions:             vec![
            crate::BuiltinFunction {
                name:        "DelayCommand".to_string(),
                return_type: crate::BuiltinType::Void,
                parameters:  vec![
                    crate::BuiltinParameter {
                        name:    "fSeconds".to_string(),
                        ty:      crate::BuiltinType::Float,
                        default: None,
                    },
                    crate::BuiltinParameter {
                        name:    "aAction".to_string(),
                        ty:      crate::BuiltinType::Action,
                        default: None,
                    },
                ],
            },
            crate::BuiltinFunction {
                name:        "EffectDamage".to_string(),
                return_type: crate::BuiltinType::EngineStructure("effect".to_string()),
                parameters:  vec![crate::BuiltinParameter {
                    name:    "nAmount".to_string(),
                    ty:      crate::BuiltinType::Int,
                    default: None,
                }],
            },
        ],
    }
}

#[test]
fn resolves_functions_globals_and_structs() -> Result<(), Box<dyn std::error::Error>> {
    let script = parse_text(
        SourceId::new(40),
        "struct Foo { int value; }; effect gFx; void helper(int n = TRUE); void helper(int n = \
         TRUE) { int x = n; } void main() { struct Foo f; int x = f.value; }",
        Some(&test_langspec()),
    )?;

    let model = analyze_script(&script, Some(&test_langspec()))?;
    assert!(model.structs.contains_key("Foo"));
    assert!(model.functions.contains_key("helper"));
    assert!(model.functions.contains_key("EffectDamage"));
    assert_eq!(
        model
            .globals
            .get("gFx")
            .ok_or_else(|| std::io::Error::other("missing global gFx"))?
            .ty,
        SemanticType::EngineStructure("effect".to_string())
    );
    Ok(())
}

#[test]
fn rejects_optional_parameter_ordering() {
    let script = parse_text(
        SourceId::new(41),
        "void helper(int n = 1, int m); void main() { return; }",
        Some(&test_langspec()),
    )
    .expect("script should parse");

    let error = analyze_script(&script, Some(&test_langspec())).expect_err("analysis should fail");
    assert_eq!(
        error.code,
        crate::CompilerErrorCode::NonOptionalParameterCannotFollowOptionalParameter
    );
}

#[test]
fn folds_constant_globals_and_uses_default_constant_values()
-> Result<(), Box<dyn std::error::Error>> {
    let script = parse_text(
        SourceId::new(46),
        r#"
            const int MASK = (1 + 2) * 4;
            const int ZERO;
            const string LABEL = "ab" + "cd";
            const int PICK = TRUE ? 7 : 9;
            void main() {
                int x = MASK;
                int y = ZERO;
                string s = LABEL;
                int z = PICK;
            }
        "#,
        Some(&test_langspec()),
    )?;

    let model = analyze_script(&script, Some(&test_langspec()))?;
    assert_eq!(
        model.globals.get("MASK").map(|global| global.is_const),
        Some(true)
    );
    assert_eq!(
        model.globals.get("ZERO").map(|global| global.is_const),
        Some(true)
    );
    assert_eq!(
        model.globals.get("LABEL").map(|global| global.is_const),
        Some(true)
    );
    assert_eq!(
        model.globals.get("PICK").map(|global| global.is_const),
        Some(true)
    );
    Ok(())
}

#[test]
fn accepts_case_labels_backed_by_const_globals() {
    let script = parse_text(
        SourceId::new(47),
        r#"
            const int CASE_A = 1 + 2;
            const int CASE_B = FALSE ? 8 : 4;
            void main() {
                int n = 0;
                switch (n) {
                    case CASE_A:
                        break;
                    case CASE_B:
                        break;
                    default:
                        break;
                }
            }
        "#,
        Some(&test_langspec()),
    )
    .expect("script should parse");

    analyze_script(&script, Some(&test_langspec()))
        .expect("const global should be valid in case label");
}

#[test]
fn accepts_function_defaults_backed_by_const_globals_and_expressions() {
    let script = parse_text(
        SourceId::new(48),
        r#"
            const int EXECUTE_END = 1;
            const int POLICY_DEFAULT = EXECUTE_END + 2;
            void helper(int nValue = EXECUTE_END, int nPolicy = POLICY_DEFAULT) {
                return;
            }
            void main() {
                helper();
            }
        "#,
        Some(&test_langspec()),
    )
    .expect("script should parse");

    analyze_script(&script, Some(&test_langspec()))
        .expect("const global defaults should resolve in function signatures");
}

#[test]
fn accepts_string_case_labels_by_upstream_hash_rule() {
    let script = parse_text(
        SourceId::new(49),
        r#"
            const string LABEL = "abc";
            void main() {
                int n = 0;
                switch (n) {
                    case "abc":
                        break;
                    case LABEL:
                        break;
                }
            }
        "#,
        Some(&test_langspec()),
    )
    .expect("script should parse");

    let error = analyze_script(&script, Some(&test_langspec())).expect_err("analysis should fail");
    assert_eq!(
        error.code,
        crate::CompilerErrorCode::MultipleCaseConstantStatementsWithinSwitch
    );
}

#[test]
fn rejects_duplicate_default_labels_within_one_switch() {
    let script = parse_text(
        SourceId::new(50),
        r#"
            void main() {
                int n = 0;
                switch (n) {
                    default:
                        break;
                    default:
                        break;
                }
            }
        "#,
        Some(&test_langspec()),
    )
    .expect("script should parse");

    let error = analyze_script(&script, Some(&test_langspec())).expect_err("analysis should fail");
    assert_eq!(
        error.code,
        crate::CompilerErrorCode::MultipleDefaultStatementsWithinSwitch
    );
}

#[test]
fn rejects_case_and_default_labels_that_jump_over_live_declarations() {
    let case_script = parse_text(
        SourceId::new(51),
        r#"
            void main() {
                int n = 0;
                switch (n) {
                    int x = 1;
                    case 1:
                        break;
                }
            }
        "#,
        Some(&test_langspec()),
    )
    .expect("script should parse");

    let case_error =
        analyze_script(&case_script, Some(&test_langspec())).expect_err("analysis should fail");
    assert_eq!(
        case_error.code,
        crate::CompilerErrorCode::JumpingOverDeclarationStatementsCaseDisallowed
    );

    let default_script = parse_text(
        SourceId::new(52),
        r#"
            void main() {
                int n = 0;
                switch (n) {
                    int x = 1;
                    default:
                        break;
                }
            }
        "#,
        Some(&test_langspec()),
    )
    .expect("script should parse");

    let default_error =
        analyze_script(&default_script, Some(&test_langspec())).expect_err("analysis should fail");
    assert_eq!(
        default_error.code,
        crate::CompilerErrorCode::JumpingOverDeclarationStatementsDefaultDisallowed
    );
}

#[test]
fn duplicate_case_detection_is_scoped_to_the_innermost_switch() {
    let script = parse_text(
        SourceId::new(53),
        r#"
            void main() {
                int n = 0;
                switch (n) {
                    case 1:
                        switch (n) {
                            case 1:
                                break;
                            default:
                                break;
                        }
                        break;
                    default:
                        break;
                }
            }
        "#,
        Some(&test_langspec()),
    )
    .expect("script should parse");

    analyze_script(&script, Some(&test_langspec()))
        .expect("nested switch labels should be tracked independently");
}

#[test]
fn rejects_full_expression_function_defaults_like_upstream() {
    let error = parse_text(
        SourceId::new(48),
        "void helper(int n = 1 + 2); void main() {}",
        Some(&test_langspec()),
    )
    .expect_err("function parameter defaults are primary constants only");

    let crate::ParseError::Parse(error) = error else {
        panic!("expected parser diagnostic");
    };
    assert_eq!(error.code, crate::CompilerErrorCode::UnknownStateInCompiler);
}

#[test]
fn rejects_undefined_identifiers_and_bad_field_access() {
    let script = parse_text(
        SourceId::new(42),
        "struct Foo { int value; }; void main() { struct Foo f; int x = f.missing; }",
        Some(&test_langspec()),
    )
    .expect("script should parse");

    let error = analyze_script(&script, Some(&test_langspec())).expect_err("analysis should fail");
    assert!(matches!(
        error.code,
        crate::CompilerErrorCode::UndefinedFieldInStructure
            | crate::CompilerErrorCode::UndefinedIdentifier
    ));
}

#[test]
fn classifies_unknown_bare_values_as_variables_without_types() {
    let script = parse_text(
        SourceId::new(67),
        "void main() { int value = MissingValue; }",
        None,
    )
    .expect("syntax-only parsing should preserve the unresolved value");

    let error = analyze_script(&script, Some(&test_langspec())).expect_err("analysis should fail");
    assert_eq!(
        error.code,
        crate::CompilerErrorCode::VariableDefinedWithoutType
    );
}

#[test]
fn function_bodies_cannot_call_later_functions_without_a_prototype() {
    let script = parse_text(
        SourceId::new(68),
        "void main() { Later(); } void Later() {}",
        None,
    )
    .expect("syntax-only parsing should preserve the unresolved call");

    let error = analyze_script(&script, Some(&test_langspec())).expect_err("analysis should fail");
    assert_eq!(error.code, crate::CompilerErrorCode::UndefinedIdentifier);
}

#[test]
fn function_bodies_cannot_use_later_constants() {
    let script = parse_text(
        SourceId::new(69),
        "void main() { int value = LaterValue; } const int LaterValue = 1;",
        None,
    )
    .expect("syntax-only parsing should preserve the unresolved value");

    let error = analyze_script(&script, Some(&test_langspec())).expect_err("analysis should fail");
    assert_eq!(
        error.code,
        crate::CompilerErrorCode::VariableDefinedWithoutType
    );
}

#[test]
fn required_entrypoint_is_checked_before_function_body_semantics() {
    let script = parse_text(SourceId::new(70), "int helper() { return; }", None)
        .expect("syntax-only parsing should accept the body");

    let error = analyze_script_with_options(
        &script,
        Some(&test_langspec()),
        SemanticOptions {
            require_entrypoint:       true,
            allow_conditional_script: false,
        },
    )
    .expect_err("analysis should fail");
    assert_eq!(error.code, crate::CompilerErrorCode::NoFunctionMainInScript);
}

#[test]
fn required_entrypoint_is_checked_before_global_initializer_semantics() {
    let script = parse_text(
        SourceId::new(71),
        "int bad = MissingValue; int helper() { return 1; }",
        None,
    )
    .expect("syntax-only parsing should accept the global initializer");

    let error = analyze_script_with_options(
        &script,
        Some(&test_langspec()),
        SemanticOptions {
            require_entrypoint:       true,
            allow_conditional_script: false,
        },
    )
    .expect_err("analysis should fail");
    assert_eq!(error.code, crate::CompilerErrorCode::NoFunctionMainInScript);
}

#[test]
fn action_parameters_require_direct_void_calls() {
    let valid = parse_text(
        SourceId::new(54),
        "void helper() {} void main() { DelayCommand(1.0, helper()); }",
        Some(&test_langspec()),
    )
    .expect("script should parse");
    analyze_script(&valid, Some(&test_langspec()))
        .expect("void call should be valid for action parameter");

    let invalid = parse_text(
        SourceId::new(55),
        "void main() { DelayCommand(1.0, EffectDamage(1)); }",
        Some(&test_langspec()),
    )
    .expect("script should parse");
    let error = analyze_script(&invalid, Some(&test_langspec())).expect_err("analysis should fail");
    assert_eq!(
        error.code,
        crate::CompilerErrorCode::DeclarationDoesNotMatchParameters
    );
}

#[test]
fn function_name_reuse_requires_identical_parameters_but_not_return_types() {
    let mismatch = parse_text(
        SourceId::new(56),
        "void helper(int n); void helper(float n); void main() {}",
        None,
    )
    .expect("script should parse");
    let mismatch_error =
        analyze_script(&mismatch, Some(&test_langspec())).expect_err("analysis should fail");
    assert_eq!(
        mismatch_error.code,
        crate::CompilerErrorCode::FunctionImplementationAndDefinitionDiffer
    );

    let return_mismatch = parse_text(
        SourceId::new(65),
        "int helper(int n); void helper(int n) {} void main() {}",
        Some(&test_langspec()),
    )
    .expect("script should parse");
    let return_mismatch_model = analyze_script(&return_mismatch, Some(&test_langspec()))
        .expect("native compiler accepts mismatched return types");
    assert_eq!(
        return_mismatch_model
            .functions
            .get("helper")
            .map(|function| &function.return_type),
        Some(&SemanticType::Int)
    );

    let duplicate_impl = parse_text(
        SourceId::new(57),
        "void helper(int n) {} void helper(int n) {} void main() {}",
        None,
    )
    .expect("script should parse");
    let duplicate_impl_error =
        analyze_script(&duplicate_impl, Some(&test_langspec())).expect_err("analysis should fail");
    assert_eq!(
        duplicate_impl_error.code,
        crate::CompilerErrorCode::DuplicateFunctionImplementation
    );
}

#[test]
fn later_redeclaration_defaults_do_not_change_prior_function_visibility() {
    let script = parse_text(
        SourceId::new(74),
        "void helper(int n); void helper(int n = 1) {} void main() { helper(); }",
        Some(&test_langspec()),
    )
    .expect("script should parse");

    let error = analyze_script(&script, Some(&test_langspec()))
        .expect_err("the first declaration does not make helper optional");
    assert_eq!(
        error.code,
        crate::CompilerErrorCode::DeclarationDoesNotMatchParameters
    );
}

#[test]
fn declaration_phase_order_matches_native_structure_and_function_probes() {
    let cases = [
        (
            "struct Foo { int x; }; struct Foo { int y; };",
            true,
            Some(crate::CompilerErrorCode::NoFunctionMainInScript),
        ),
        (
            "struct Missing helper();",
            true,
            Some(crate::CompilerErrorCode::NoFunctionMainInScript),
        ),
        (
            "struct Missing main();",
            true,
            Some(crate::CompilerErrorCode::FunctionMainMustHaveVoidReturnValue),
        ),
        (
            "void helper(int n); void helper(float n); const int Broken = MISSING; void main() {}",
            false,
            Some(crate::CompilerErrorCode::FunctionImplementationAndDefinitionDiffer),
        ),
        (
            "const int Broken = MISSING; void helper(int n); void helper(float n); void main() {}",
            false,
            Some(crate::CompilerErrorCode::InvalidValueAssignedToConstant),
        ),
        (
            "struct Foo { int x; }; struct Foo { int y; }; void helper(int n); void helper(float \
             n); void main() {}",
            false,
            Some(crate::CompilerErrorCode::FunctionImplementationAndDefinitionDiffer),
        ),
        ("struct Missing helper(); void main() {}", true, None),
        (
            "struct Foo { int x; }; struct Foo { int y; }; void main() {}",
            true,
            Some(crate::CompilerErrorCode::StructureRedefined),
        ),
        (
            "void main(struct Missing value) {}",
            true,
            Some(crate::CompilerErrorCode::FunctionMainMustHaveNoParameters),
        ),
        (
            "struct Missing helper(); struct Foo { int x; }; struct Foo { int y; }; void main() {}",
            true,
            Some(crate::CompilerErrorCode::StructureRedefined),
        ),
        (
            "struct Missing helper() {} void main() {}",
            true,
            Some(crate::CompilerErrorCode::NotAllControlPathsReturnAValue),
        ),
        (
            "void helper(struct Missing value) {} void main() {}",
            true,
            None,
        ),
        (
            "void helper(struct Missing value); void main() {}",
            true,
            None,
        ),
        (
            "struct Missing helper(); void main() { struct Missing value; }",
            true,
            Some(crate::CompilerErrorCode::UndefinedStructure),
        ),
    ];

    let langspec = test_langspec();
    for (index, (source, parse_with_langspec, expected)) in cases.into_iter().enumerate() {
        let script = parse_text(
            SourceId::new(7_300 + u32::try_from(index).unwrap_or(u32::MAX)),
            source,
            parse_with_langspec.then_some(&langspec),
        )
        .expect("probe source should parse");
        let result = analyze_script_with_options(
            &script,
            Some(&test_langspec()),
            SemanticOptions {
                require_entrypoint:       true,
                allow_conditional_script: true,
            },
        );
        match expected {
            Some(code) => assert_eq!(
                result.expect_err("probe should fail").code,
                code,
                "{source}"
            ),
            None => {
                result.expect("probe should compile");
            }
        }
    }
}

#[test]
fn builtin_prototypes_are_allowed_but_builtin_implementations_are_duplicates() {
    let mut langspec = test_langspec();
    langspec.functions.push(crate::BuiltinFunction {
        name:        "BuiltinFunction".to_string(),
        return_type: crate::BuiltinType::Int,
        parameters:  Vec::new(),
    });

    let prototype = parse_text(
        SourceId::new(72),
        "int BuiltinFunction(); void main() {}",
        None,
    )
    .expect("matching builtin prototype should parse");
    analyze_script(&prototype, Some(&langspec)).expect("matching builtin prototype is valid");

    let implementation = parse_text(
        SourceId::new(73),
        "int BuiltinFunction() { return 1; } void main() {}",
        None,
    )
    .expect("matching builtin implementation should parse");
    let error = analyze_script(&implementation, Some(&langspec))
        .expect_err("builtin implementation should be rejected as a duplicate");
    assert_eq!(
        error.code,
        crate::CompilerErrorCode::DuplicateFunctionImplementation
    );
}

#[test]
fn function_redeclarations_may_add_or_remove_trailing_defaults_like_upstream() {
    let later_default = parse_text(
        SourceId::new(60),
        "void helper(int n); void helper(int n = 1) {} void main() {}",
        Some(&test_langspec()),
    )
    .expect("script should parse");
    analyze_script(&later_default, Some(&test_langspec()))
        .expect("later implementation default should be accepted");

    let earlier_default = parse_text(
        SourceId::new(61),
        "void helper(int n = 1); void helper(int n) {} void main() {}",
        Some(&test_langspec()),
    )
    .expect("script should parse");
    let earlier_default_semantic = analyze_script(&earlier_default, Some(&test_langspec()))
        .expect("later implementation without default should be accepted");
    let helper = earlier_default_semantic
        .functions
        .get("helper")
        .expect("helper should be present in the semantic model");
    let first_parameter = helper
        .parameters
        .first()
        .expect("helper should have one parameter");
    assert_eq!(
        first_parameter.default,
        Some(Literal::Integer(1)),
        "forward declaration defaults should survive into the merged signature"
    );

    let renamed_parameter = parse_text(
        SourceId::new(64),
        "int helper(int nDurationType); int helper(int nDurationCompare) { return \
         nDurationCompare; } void main() {}",
        Some(&test_langspec()),
    )
    .expect("script should parse");
    analyze_script(&renamed_parameter, Some(&test_langspec()))
        .expect("implementation parameter names should be visible inside the body");
}

#[test]
fn nested_scopes_may_shadow_outer_names_but_same_scope_duplicates_fail() {
    let shadowing = parse_text(
        SourceId::new(62),
        "int g = 1; void main() { int x = g; { int x = 2; int y = x; } int z = x; }",
        Some(&test_langspec()),
    )
    .expect("script should parse");
    analyze_script(&shadowing, Some(&test_langspec()))
        .expect("nested scopes should be allowed to shadow outer names");

    let duplicate = parse_text(
        SourceId::new(63),
        "void main() { int x = 1; int x = 2; }",
        Some(&test_langspec()),
    )
    .expect("script should parse");
    let duplicate_error =
        analyze_script(&duplicate, Some(&test_langspec())).expect_err("analysis should fail");
    assert_eq!(
        duplicate_error.code,
        crate::CompilerErrorCode::VariableAlreadyUsedWithinScope
    );
}

#[test]
fn local_is_visible_inside_its_own_initializer_like_upstream() {
    let script = parse_text(
        SourceId::new(66),
        "void main() { int value = value = 1; }",
        Some(&test_langspec()),
    )
    .expect("script should parse");

    analyze_script(&script, Some(&test_langspec()))
        .expect("self-referential initializer should analyze");
}

#[test]
fn function_body_scope_may_shadow_parameter_names() {
    let script = parse_text(
        SourceId::new(65),
        "int helper(object oSpellTarget) { object oSpellTarget = OBJECT_SELF; return TRUE; } void \
         main() {}",
        Some(&test_langspec()),
    )
    .expect("script should parse");
    analyze_script(&script, Some(&test_langspec()))
        .expect("function body locals should be allowed to shadow parameter names");
}

#[test]
fn rejects_local_const_declarations_like_upstream() {
    let script = parse_text(
        SourceId::new(43),
        "void main() { const int x = 1; }",
        Some(&test_langspec()),
    )
    .expect("script should parse");

    let error = analyze_script(&script, Some(&test_langspec())).expect_err("analysis should fail");
    assert_eq!(
        error.code,
        crate::CompilerErrorCode::ConstKeywordCannotBeUsedOnNonGlobalVariables
    );
}

#[test]
fn rejects_missing_return_paths() {
    let script = parse_text(
        SourceId::new(44),
        "int main() { if (TRUE) { return 1; } }",
        Some(&test_langspec()),
    )
    .expect("script should parse");

    let error = analyze_script(&script, Some(&test_langspec())).expect_err("analysis should fail");
    assert_eq!(
        error.code,
        crate::CompilerErrorCode::NotAllControlPathsReturnAValue
    );
}

#[test]
fn validates_required_entrypoints_when_requested() {
    let script = parse_text(
        SourceId::new(45),
        "int helper() { return 1; }",
        Some(&test_langspec()),
    )
    .expect("script should parse");

    let error = analyze_script_with_options(
        &script,
        Some(&test_langspec()),
        SemanticOptions {
            require_entrypoint:       true,
            allow_conditional_script: false,
        },
    )
    .expect_err("analysis should fail");
    assert_eq!(error.code, crate::CompilerErrorCode::NoFunctionMainInScript);
}

#[test]
fn missing_conditional_and_main_reports_legacy_main_error() {
    let script = parse_text(SourceId::new(46), "", Some(&test_langspec()))
        .expect("empty script should parse");

    let error = analyze_script_with_options(
        &script,
        Some(&test_langspec()),
        SemanticOptions {
            require_entrypoint:       true,
            allow_conditional_script: true,
        },
    )
    .expect_err("analysis should fail");
    assert_eq!(error.code, crate::CompilerErrorCode::NoFunctionMainInScript);
}

#[test]
fn enforces_the_legacy_32_parameter_limit() {
    let parameters = (0..33)
        .map(|index| format!("int value{index}"))
        .collect::<Vec<_>>()
        .join(", ");
    let source = format!("void oversized({parameters}) {{}} void main() {{}}");
    let script = parse_text(SourceId::new(57), &source, Some(&test_langspec()))
        .expect("33 parameters should be syntactically valid");

    let error = analyze_script(&script, Some(&test_langspec())).expect_err("analysis should fail");
    assert_eq!(
        error.code,
        crate::CompilerErrorCode::TooManyParametersOnFunction
    );
}

#[test]
fn rejects_break_and_continue_outside_control_flow() {
    for (source_id, source) in [
        (58, "void main() { break; }"),
        (59, "void main() { continue; }"),
    ] {
        let script = parse_text(SourceId::new(source_id), source, Some(&test_langspec()))
            .expect("statement should parse");
        let error = analyze_script(&script, Some(&test_langspec()))
            .expect_err("out-of-context control flow should fail");
        assert_eq!(
            error.code,
            crate::CompilerErrorCode::BreakOutsideOfLoopOrCaseStatement
        );
    }
}
