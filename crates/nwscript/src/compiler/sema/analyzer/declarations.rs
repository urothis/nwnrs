use super::*;

fn substituted_global(value: ConstantValue) -> ConstantValue {
    match value {
        ConstantValue::Float(number) => ConstantValue::Float(
            crate::compiler::float_literal::substitute_float_constant(number),
        ),
        other => other,
    }
}

impl Analyzer<'_> {
    /// Registers constants and function headers in source order. A default
    /// argument cannot use a later constant. An invalid constant takes
    /// precedence over a later redeclaration error. Each function body sees
    /// only the headers registered so far.
    pub(super) fn collect_declarations_in_source_order(&mut self) -> Result<(), SemanticError> {
        self.global_constants.clear();
        self.constant_visibility.clear();
        self.function_visibility.clear();
        // Keep a source-order identifier view separate from the fully merged
        // semantic function model.  Native call sites retain the first
        // declaration's defaults even when a later redeclaration supplies a
        // default (p41); the merged model still records that later default
        // for the function itself and for subsequent code generation.
        let mut visible_functions = self
            .functions
            .iter()
            .filter(|(_, info)| info.signature.is_builtin)
            .map(|(name, info)| (name.clone(), info.clone()))
            .collect::<BTreeMap<_, _>>();

        for (item_index, item) in self.script.items.iter().enumerate() {
            match item {
                TopLevelItem::Global(declaration) if declaration.ty.is_const => {
                    self.collect_const_global_declaration(declaration)?;
                }
                TopLevelItem::Function(function) => {
                    let visible_constants = self.global_constants.clone();
                    self.constant_visibility
                        .insert(item_index, visible_constants.clone());
                    let signature = self
                        .resolve_function_signature_with_constants(function, &visible_constants)?;
                    self.register_function(function, signature.clone())?;
                    if let Some(existing) = visible_functions.get_mut(&function.name) {
                        // Keep the first declaration's return type,
                        // parameter defaults, and parameter metadata.  Only
                        // implementation presence changes in this view.
                        if function.body.is_some() {
                            existing.signature.has_body = true;
                        }
                    } else {
                        visible_functions.insert(
                            function.name.clone(),
                            FunctionInfo {
                                declaration_span: function.span,
                                signature,
                            },
                        );
                    }
                    self.function_visibility
                        .insert(item_index, visible_functions.clone());
                }
                _ => {}
            }
        }

        Ok(())
    }

    fn collect_const_global_declaration(
        &mut self,
        declaration: &crate::Declaration,
    ) -> Result<(), SemanticError> {
        let ty = self.resolve_type(&declaration.ty)?;
        for declarator in &declaration.declarators {
            let value = if let Some(initializer) = &declarator.initializer {
                self.evaluate_constant_expr_with_constants(initializer, &self.global_constants)
                    .ok_or_else(|| {
                        SemanticError::new(
                            CompilerErrorCode::InvalidValueAssignedToConstant,
                            initializer.span,
                            format!(
                                "constant {:?} must be initialized with a constant value",
                                declarator.name
                            ),
                        )
                    })?
            } else {
                default_constant_value(&ty).ok_or_else(|| {
                    SemanticError::new(
                        CompilerErrorCode::InvalidValueAssignedToConstant,
                        declarator.span,
                        format!(
                            "constant {:?} type {:?} does not support default constant \
                             initialization",
                            declarator.name, ty
                        ),
                    )
                })?
            };
            if !types_compatible(&ty, &value.ty()) {
                return Err(SemanticError::new(
                    CompilerErrorCode::InvalidValueAssignedToConstant,
                    declarator
                        .initializer
                        .as_ref()
                        .map_or(declarator.span, |initializer| initializer.span),
                    format!(
                        "constant {:?} initializer does not match type {:?}",
                        declarator.name, ty
                    ),
                ));
            }

            if self
                .global_constants
                .insert(declarator.name.clone(), substituted_global(value))
                .is_some()
            {
                return Err(SemanticError::new(
                    CompilerErrorCode::VariableAlreadyUsedWithinScope,
                    declarator.span,
                    format!("constant {:?} was declared more than once", declarator.name),
                ));
            }
        }

        Ok(())
    }

    pub(super) fn collect_structs(&mut self) -> Result<(), SemanticError> {
        for item in &self.script.items {
            let TopLevelItem::Struct(definition) = item else {
                continue;
            };

            if self.structs.contains_key(&definition.name) {
                self.deferred_structure_errors.push(SemanticError::new(
                    CompilerErrorCode::StructureRedefined,
                    definition.span,
                    format!("structure {:?} was defined more than once", definition.name),
                ));
                continue;
            }

            let mut fields = Vec::new();
            let mut seen_names = BTreeMap::<String, crate::Span>::new();
            for declaration in &definition.fields {
                let field_type = match self.resolve_type(&declaration.ty) {
                    Ok(field_type) => Some(field_type),
                    Err(error) => {
                        self.deferred_structure_errors.push(error);
                        None
                    }
                };
                for field in &declaration.names {
                    if seen_names.contains_key(&field.name) {
                        self.deferred_structure_errors.push(SemanticError::new(
                            CompilerErrorCode::VariableUsedTwiceInSameStructure,
                            field.span,
                            format!(
                                "field {:?} was used twice in structure {:?}",
                                field.name, definition.name
                            ),
                        ));
                        continue;
                    }
                    seen_names.insert(field.name.clone(), field.span);
                    if let Some(field_type) = &field_type {
                        fields.push(SemanticField {
                            name: field.name.clone(),
                            ty:   field_type.clone(),
                        });
                    }
                }
            }

            self.structs.insert(
                definition.name.clone(),
                SemanticStruct {
                    name: definition.name.clone(),
                    fields,
                },
            );
        }

        Ok(())
    }

    fn register_function(
        &mut self,
        function: &FunctionDecl,
        signature: SemanticFunction,
    ) -> Result<(), SemanticError> {
        if let Some(existing) = self.functions.get_mut(&function.name) {
            // The native compiler permits a prototype and implementation to
            // disagree only on return type. It continues to use the
            // prototype's return type at call sites.
            if !parameters_match(&existing.signature.parameters, &signature.parameters) {
                return Err(SemanticError::new(
                    CompilerErrorCode::FunctionImplementationAndDefinitionDiffer,
                    function.span,
                    format!(
                        "function {:?} declaration differs from previous declaration",
                        function.name
                    ),
                ));
            }

            // Builtin identifiers already represent engine-provided
            // implementations in the native identifier table. A matching
            // user prototype is harmless, but a matching user body is a
            // second implementation and reports -609.
            if existing.signature.is_builtin && function.body.is_some() {
                return Err(SemanticError::new(
                    CompilerErrorCode::DuplicateFunctionImplementation,
                    function.span,
                    format!(
                        "function {:?} was implemented more than once",
                        function.name
                    ),
                ));
            }

            for (existing_parameter, new_parameter) in existing
                .signature
                .parameters
                .iter_mut()
                .zip(&signature.parameters)
            {
                if existing_parameter.default.is_none() && new_parameter.default.is_some() {
                    existing_parameter
                        .default
                        .clone_from(&new_parameter.default);
                    existing_parameter.is_optional = true;
                }
            }

            if function.body.is_some() {
                if existing.signature.has_body {
                    return Err(SemanticError::new(
                        CompilerErrorCode::DuplicateFunctionImplementation,
                        function.span,
                        format!(
                            "function {:?} was implemented more than once",
                            function.name
                        ),
                    ));
                }
                existing.signature.has_body = true;
            }
            return Ok(());
        }

        self.functions.insert(
            function.name.clone(),
            FunctionInfo {
                declaration_span: function.span,
                signature,
            },
        );

        // Registration happens immediately after the function header in the
        // native parser. A body may recurse into itself, but it may not call a
        // later function unless a preceding prototype exists.
        Ok(())
    }

    pub(super) fn collect_globals(&mut self) -> Result<(), SemanticError> {
        for item in &self.script.items {
            let TopLevelItem::Global(declaration) = item else {
                continue;
            };

            let ty = self.resolve_type(&declaration.ty)?;
            for declarator in &declaration.declarators {
                if self.globals.contains_key(&declarator.name) {
                    return Err(SemanticError::new(
                        CompilerErrorCode::VariableAlreadyUsedWithinScope,
                        declarator.span,
                        format!("global {:?} was declared more than once", declarator.name),
                    ));
                }

                if declaration.ty.is_const {
                    let value = if let Some(initializer) = &declarator.initializer {
                        self.evaluate_constant_expr(initializer).ok_or_else(|| {
                            SemanticError::new(
                                CompilerErrorCode::InvalidValueAssignedToConstant,
                                initializer.span,
                                format!(
                                    "constant {:?} must be initialized with a constant value",
                                    declarator.name
                                ),
                            )
                        })?
                    } else {
                        default_constant_value(&ty).ok_or_else(|| {
                            SemanticError::new(
                                CompilerErrorCode::InvalidValueAssignedToConstant,
                                declarator.span,
                                format!(
                                    "constant {:?} type {:?} does not support default constant \
                                     initialization",
                                    declarator.name, ty
                                ),
                            )
                        })?
                    };
                    if !types_compatible(&ty, &value.ty()) {
                        return Err(SemanticError::new(
                            CompilerErrorCode::InvalidValueAssignedToConstant,
                            declarator
                                .initializer
                                .as_ref()
                                .map_or(declarator.span, |initializer| initializer.span),
                            format!(
                                "constant {:?} initializer does not match type {:?}",
                                declarator.name, ty
                            ),
                        ));
                    }

                    self.global_constants
                        .insert(declarator.name.clone(), substituted_global(value));
                } else if let Some(initializer) = &declarator.initializer {
                    let initializer_type = self
                        .analyze_expr(initializer, &mut Vec::new())
                        .map(|resolved| resolved.ty)?;
                    if !types_compatible(&ty, &initializer_type) {
                        return Err(SemanticError::new(
                            type_mismatch_code(&ty, &initializer_type),
                            initializer.span,
                            format!(
                                "initializer for global {:?} has type {:?}, expected {:?}",
                                declarator.name, initializer_type, ty
                            ),
                        ));
                    }
                }

                self.globals.insert(
                    declarator.name.clone(),
                    SemanticGlobal {
                        name:     declarator.name.clone(),
                        ty:       ty.clone(),
                        is_const: declaration.ty.is_const,
                    },
                );
            }
        }

        Ok(())
    }
}
