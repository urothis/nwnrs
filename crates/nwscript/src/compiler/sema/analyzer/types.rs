use super::*;

impl Analyzer<'_> {
    pub(super) fn binary_result_type(
        op: BinaryOp,
        left: &SemanticType,
        right: &SemanticType,
        span: crate::Span,
    ) -> Result<SemanticType, SemanticError> {
        match op {
            BinaryOp::LogicalAnd
            | BinaryOp::LogicalOr
            | BinaryOp::InclusiveOr
            | BinaryOp::ExclusiveOr
            | BinaryOp::BooleanAnd => {
                if left == &SemanticType::Int && right == &SemanticType::Int {
                    Ok(SemanticType::Int)
                } else {
                    Err(SemanticError::new(
                        CompilerErrorCode::LogicalOperationHasInvalidOperands,
                        span,
                        format!(
                            "logical operation requires int operands, got {left:?} and {right:?}"
                        ),
                    ))
                }
            }
            BinaryOp::EqualEqual | BinaryOp::NotEqual => {
                if left == right
                    && matches!(
                        left,
                        SemanticType::Int
                            | SemanticType::Float
                            | SemanticType::String
                            | SemanticType::Object
                            | SemanticType::Vector
                            | SemanticType::Struct(_)
                            | SemanticType::EngineStructure(_)
                    )
                {
                    Ok(SemanticType::Int)
                } else {
                    Err(SemanticError::new(
                        CompilerErrorCode::EqualityTestHasInvalidOperands,
                        span,
                        format!(
                            "equality test requires matching operand types, got {left:?} and \
                             {right:?}"
                        ),
                    ))
                }
            }
            BinaryOp::GreaterEqual
            | BinaryOp::GreaterThan
            | BinaryOp::LessThan
            | BinaryOp::LessEqual => match (left, right) {
                (SemanticType::Int, SemanticType::Int)
                | (SemanticType::Float, SemanticType::Float) => Ok(SemanticType::Int),
                _ => Err(SemanticError::new(
                    CompilerErrorCode::ComparisonTestHasInvalidOperands,
                    span,
                    format!(
                        "comparison requires int/int or float/float operands, got {left:?} and \
                         {right:?}"
                    ),
                )),
            },
            BinaryOp::ShiftLeft | BinaryOp::ShiftRight | BinaryOp::UnsignedShiftRight => {
                if left == &SemanticType::Int && right == &SemanticType::Int {
                    Ok(SemanticType::Int)
                } else {
                    Err(SemanticError::new(
                        CompilerErrorCode::ShiftOperationHasInvalidOperands,
                        span,
                        format!(
                            "shift operation requires int operands, got {left:?} and {right:?}"
                        ),
                    ))
                }
            }
            BinaryOp::Add | BinaryOp::Subtract | BinaryOp::Multiply | BinaryOp::Divide => {
                match (left, right) {
                    (SemanticType::Int, SemanticType::Int) => Ok(SemanticType::Int),
                    (SemanticType::Float, SemanticType::Int | SemanticType::Float)
                    | (SemanticType::Int, SemanticType::Float) => Ok(SemanticType::Float),
                    (SemanticType::String, SemanticType::String) if op == BinaryOp::Add => {
                        Ok(SemanticType::String)
                    }
                    (SemanticType::Vector, SemanticType::Vector)
                        if matches!(op, BinaryOp::Add | BinaryOp::Subtract) =>
                    {
                        Ok(SemanticType::Vector)
                    }
                    (SemanticType::Vector, SemanticType::Float)
                        if matches!(op, BinaryOp::Multiply | BinaryOp::Divide) =>
                    {
                        Ok(SemanticType::Vector)
                    }
                    (SemanticType::Float, SemanticType::Vector) if op == BinaryOp::Multiply => {
                        Ok(SemanticType::Vector)
                    }
                    _ => Err(SemanticError::new(
                        CompilerErrorCode::ArithmeticOperationHasInvalidOperands,
                        span,
                        format!(
                            "arithmetic operation {op:?} is invalid for {left:?} and {right:?}"
                        ),
                    )),
                }
            }
            BinaryOp::Modulus => {
                if left == &SemanticType::Int && right == &SemanticType::Int {
                    Ok(SemanticType::Int)
                } else {
                    Err(SemanticError::new(
                        CompilerErrorCode::ArithmeticOperationHasInvalidOperands,
                        span,
                        format!("modulus requires int operands, got {left:?} and {right:?}"),
                    ))
                }
            }
        }
    }

    pub(super) fn resolve_function_signature(
        &self,
        function: &FunctionDecl,
    ) -> Result<SemanticFunction, SemanticError> {
        self.resolve_function_signature_with_constants(function, &self.global_constants)
    }

    pub(super) fn resolve_function_signature_with_constants(
        &self,
        function: &FunctionDecl,
        visible_constants: &BTreeMap<String, ConstantValue>,
    ) -> Result<SemanticFunction, SemanticError> {
        if function.parameters.len() > MAX_FUNCTION_PARAMETERS {
            return Err(SemanticError::new(
                CompilerErrorCode::TooManyParametersOnFunction,
                function.span,
                format!(
                    "function {:?} has {} parameters; the maximum is {MAX_FUNCTION_PARAMETERS}",
                    function.name,
                    function.parameters.len()
                ),
            ));
        }
        // Function identifiers are installed from the declaration stream
        // before structure definitions are validated.  A nominal `struct T`
        // in a prototype (or in an otherwise unused implementation) is
        // therefore retained as a type even when `T` has not been defined.
        // Uses that require a concrete structure, such as globals/locals and
        // field access, still go through `resolve_type` and report -611.
        let return_type = self.resolve_function_type(&function.return_type)?;
        let mut parameters = Vec::new();
        let mut optional_started = false;
        for parameter in &function.parameters {
            let parameter_type = self.resolve_function_type(&parameter.ty)?;
            let default = if let Some(default) = &parameter.default {
                let value = self
                    .evaluate_function_default_expr_with_constants(default, visible_constants)
                    .ok_or_else(|| {
                        SemanticError::new(
                            CompilerErrorCode::NonConstantInFunctionDeclaration,
                            default.span,
                            format!(
                                "parameter {:?} default value must be a constant",
                                parameter.name
                            ),
                        )
                    })?;

                if !type_supports_optional_parameter(&parameter_type) {
                    return Err(SemanticError::new(
                        CompilerErrorCode::TypeDoesNotHaveAnOptionalParameter,
                        default.span,
                        format!("type {parameter_type:?} does not support optional parameters"),
                    ));
                }
                if !types_compatible(&parameter_type, &value.ty()) {
                    return Err(SemanticError::new(
                        CompilerErrorCode::NonConstantInFunctionDeclaration,
                        default.span,
                        format!(
                            "parameter {:?} default type {:?} does not match {:?}",
                            parameter.name,
                            value.ty(),
                            parameter_type
                        ),
                    ));
                }
                optional_started = true;
                Some(value)
            } else {
                if optional_started {
                    return Err(SemanticError::new(
                        CompilerErrorCode::NonOptionalParameterCannotFollowOptionalParameter,
                        parameter.span,
                        format!(
                            "parameter {:?} cannot follow an optional parameter",
                            parameter.name
                        ),
                    ));
                }
                None
            };

            parameters.push(SemanticParameter {
                name:        parameter.name.clone(),
                ty:          parameter_type,
                is_optional: default.is_some(),
                default:     default.as_ref().map(literal_from_constant_value),
            });
        }

        Ok(SemanticFunction {
            name: function.name.clone(),
            return_type,
            parameters,
            has_body: function.body.is_some(),
            is_builtin: false,
        })
    }

    fn resolve_function_type(&self, ty: &TypeSpec) -> Result<SemanticType, SemanticError> {
        match &ty.kind {
            TypeKind::Struct(name) if name != "vector" => Ok(SemanticType::Struct(name.clone())),
            _ => self.resolve_type(ty),
        }
    }

    pub(super) fn resolve_type(&self, ty: &TypeSpec) -> Result<SemanticType, SemanticError> {
        match &ty.kind {
            TypeKind::Void => Ok(SemanticType::Void),
            TypeKind::Int => Ok(SemanticType::Int),
            TypeKind::Float => Ok(SemanticType::Float),
            TypeKind::String => Ok(SemanticType::String),
            TypeKind::Object => Ok(SemanticType::Object),
            TypeKind::Vector => Ok(SemanticType::Vector),
            TypeKind::Struct(name) => {
                if !self.structs.contains_key(name) && name != "vector" {
                    return Err(SemanticError::new(
                        CompilerErrorCode::UndefinedStructure,
                        ty.span,
                        format!("undefined structure {name:?}"),
                    ));
                }
                if name == "vector" {
                    Ok(SemanticType::Vector)
                } else {
                    Ok(SemanticType::Struct(name.clone()))
                }
            }
            TypeKind::EngineStructure(name) => Ok(SemanticType::EngineStructure(name.clone())),
            TypeKind::Named(name) => Err(SemanticError::new(
                CompilerErrorCode::InvalidDeclarationType,
                ty.span,
                format!("undefined source type {name:?}"),
            )),
        }
    }

    pub(super) fn evaluate_constant_expr(&self, expr: &Expr) -> Option<ConstantValue> {
        self.evaluate_constant_expr_with_constants(expr, &self.global_constants)
    }

    pub(super) fn evaluate_constant_expr_with_constants(
        &self,
        expr: &Expr,
        constants: &BTreeMap<String, ConstantValue>,
    ) -> Option<ConstantValue> {
        match &expr.kind {
            ExprKind::Literal(literal) => constant_from_literal(literal),
            ExprKind::Identifier(name) => constants
                .get(name)
                .cloned()
                .or_else(|| self.builtin_constants.get(name).cloned()),
            ExprKind::Unary {
                op: UnaryOp::Negate,
                expr,
            } => {
                let value = self.evaluate_constant_expr_with_constants(expr, constants)?;
                match value {
                    ConstantValue::Int(value) => Some(ConstantValue::Int(value.wrapping_neg())),
                    ConstantValue::Float(value) => Some(ConstantValue::Float(-value)),
                    _ => None,
                }
            }
            ExprKind::Unary {
                op: UnaryOp::BooleanNot,
                expr,
            } => match self.evaluate_constant_expr_with_constants(expr, constants)? {
                ConstantValue::Int(value) => Some(ConstantValue::Int(i32::from(value == 0))),
                _ => None,
            },
            ExprKind::Unary {
                op: UnaryOp::OnesComplement,
                expr,
            } => match self.evaluate_constant_expr_with_constants(expr, constants)? {
                ConstantValue::Int(value) => Some(ConstantValue::Int(!value)),
                _ => None,
            },
            ExprKind::Binary {
                op,
                left,
                right,
            } => self.evaluate_constant_binary_with_constants(*op, left, right, constants),
            ExprKind::Conditional {
                condition,
                when_true,
                when_false,
            } => {
                let condition = self.evaluate_constant_expr_with_constants(condition, constants)?;
                let take_true = match condition {
                    ConstantValue::Int(value) => value != 0,
                    _ => return None,
                };
                if take_true {
                    self.evaluate_constant_expr_with_constants(when_true, constants)
                } else {
                    self.evaluate_constant_expr_with_constants(when_false, constants)
                }
            }
            _ => None,
        }
    }

    pub(super) fn evaluate_function_default_expr_with_constants(
        &self,
        expr: &Expr,
        constants: &BTreeMap<String, ConstantValue>,
    ) -> Option<ConstantValue> {
        self.evaluate_constant_expr_with_constants(expr, constants)
    }

    pub(super) fn evaluate_constant_binary_with_constants(
        &self,
        op: BinaryOp,
        left: &Expr,
        right: &Expr,
        constants: &BTreeMap<String, ConstantValue>,
    ) -> Option<ConstantValue> {
        if matches!(op, BinaryOp::LogicalOr | BinaryOp::LogicalAnd)
            && let Some(ConstantValue::Int(left_value)) =
                self.evaluate_constant_expr_with_constants(left, constants)
        {
            if op == BinaryOp::LogicalOr && left_value != 0 {
                return Some(ConstantValue::Int(1));
            }
            if op == BinaryOp::LogicalAnd && left_value == 0 {
                return Some(ConstantValue::Int(0));
            }
        }

        let left = self.evaluate_constant_expr_with_constants(left, constants)?;
        let right = self.evaluate_constant_expr_with_constants(right, constants)?;

        match (left, right) {
            (ConstantValue::Int(left), ConstantValue::Int(right)) => {
                evaluate_int_constant_binary(op, left, right).map(ConstantValue::Int)
            }
            (ConstantValue::Float(left), ConstantValue::Float(right)) => {
                evaluate_float_constant_binary(op, left, right)
            }
            (ConstantValue::String(left), ConstantValue::String(right)) => {
                evaluate_string_constant_binary(op, &left, &right)
            }
            _ => None,
        }
    }

    pub(super) fn evaluate_switch_case_value(&self, expr: &Expr) -> Option<i32> {
        match self.evaluate_constant_expr(expr)? {
            ConstantValue::Int(value) => Some(value),
            ConstantValue::String(value) => {
                Some(crate::nwscript_string_hash_bytes(value.as_bytes()))
            }
            _ => None,
        }
    }

    pub(super) fn lookup_constant(&self, name: &str) -> Option<ConstantValue> {
        self.global_constants
            .get(name)
            .cloned()
            .or_else(|| self.builtin_constants.get(name).cloned())
    }

    pub(super) fn lookup_constant_in_context(
        &self,
        name: &str,
        context: &AnalysisContext,
    ) -> Option<ConstantValue> {
        match context.visible_constants.as_ref() {
            Some(constants) => constants
                .get(name)
                .cloned()
                .or_else(|| self.builtin_constants.get(name).cloned()),
            None => self.lookup_constant(name),
        }
    }

    pub(super) fn lookup_value_in_context(
        &self,
        name: &str,
        scopes: &[BTreeMap<String, ScopeBinding>],
        context: &AnalysisContext,
    ) -> Option<ValueBinding> {
        for scope in scopes.iter().rev() {
            if let Some(binding) = scope.get(name) {
                return Some(ValueBinding::Variable {
                    ty:       binding.ty.clone(),
                    is_const: binding.is_const,
                });
            }
        }

        if let Some(global) = self.globals.get(name) {
            if global.is_const {
                if let Some(value) = context
                    .visible_constants
                    .as_ref()
                    .and_then(|constants| constants.get(name).cloned())
                    .or_else(|| {
                        context
                            .visible_constants
                            .is_none()
                            .then(|| self.global_constants.get(name).cloned())
                            .flatten()
                    })
                {
                    return Some(ValueBinding::Constant(value));
                }

                // A function body cannot see a constant that appears later
                // in the source.  Do not fall through and treat it as a
                // mutable global.
                if context.visible_constants.is_some() {
                    return None;
                }
            }

            return Some(ValueBinding::Variable {
                ty:       global.ty.clone(),
                is_const: global.is_const,
            });
        }

        self.lookup_constant_in_context(name, context)
            .map(ValueBinding::Constant)
    }

    pub(super) fn lookup_function_in_context(
        &self,
        name: &str,
        context: &AnalysisContext,
    ) -> Option<FunctionInfo> {
        match context.visible_functions.as_ref() {
            Some(functions) => functions.get(name).cloned(),
            None => self.functions.get(name).cloned(),
        }
    }

    pub(super) fn validate_entrypoint(&self) -> Result<(), SemanticError> {
        if !self.options.require_entrypoint {
            return Ok(());
        }

        if let Some(main) = self.functions.get("main") {
            if main.signature.return_type != SemanticType::Void {
                return Err(SemanticError::new(
                    CompilerErrorCode::FunctionMainMustHaveVoidReturnValue,
                    main.declaration_span,
                    "main must return void",
                ));
            }
            if !main.signature.parameters.is_empty() {
                return Err(SemanticError::new(
                    CompilerErrorCode::FunctionMainMustHaveNoParameters,
                    main.declaration_span,
                    "main must not take parameters",
                ));
            }
            return Ok(());
        }

        if self.options.allow_conditional_script
            && let Some(function) = self.functions.get("StartingConditional")
        {
            if function.signature.return_type != SemanticType::Int {
                return Err(SemanticError::new(
                    CompilerErrorCode::FunctionIntscMustHaveVoidReturnValue,
                    function.declaration_span,
                    "StartingConditional must return int",
                ));
            }
            if !function.signature.parameters.is_empty() {
                return Err(SemanticError::new(
                    CompilerErrorCode::FunctionIntscMustHaveNoParameters,
                    function.declaration_span,
                    "StartingConditional must not take parameters",
                ));
            }
            return Ok(());
        }

        Err(SemanticError::new(
            CompilerErrorCode::NoFunctionMainInScript,
            crate::Span::new(crate::SourceId::new(0), 0, 0),
            "script must define main",
        ))
    }
}
