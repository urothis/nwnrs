use super::*;

mod declarations;
mod expressions;
mod statements;
mod types;

pub(super) struct Analyzer<'a> {
    script:                    &'a Script,
    options:                   SemanticOptions,
    builtin_constants:         BTreeMap<String, ConstantValue>,
    global_constants:          BTreeMap<String, ConstantValue>,
    functions:                 BTreeMap<String, FunctionInfo>,
    /// Function tables captured after each source-level function header is
    /// registered. Keys are `Script::items` indices so duplicate names keep
    /// their own source positions.
    function_visibility:       BTreeMap<usize, BTreeMap<String, FunctionInfo>>,
    /// User constants visible at each source-level function declaration.
    constant_visibility:       BTreeMap<usize, BTreeMap<String, ConstantValue>>,
    structs:                   BTreeMap<String, SemanticStruct>,
    /// Structure diagnostics are reported after the declaration/entrypoint
    /// phases. The native compiler records malformed structure declarations
    /// while installing them, then reports them only after it has finished
    /// processing function headers. Keeping the first error here preserves
    /// that ordering (for example, a function signature mismatch can beat a
    /// duplicate structure declaration).
    deferred_structure_errors: Vec<SemanticError>,
    globals:                   BTreeMap<String, SemanticGlobal>,
    cancellation:              Option<&'a CancellationToken>,
}

impl<'a> Analyzer<'a> {
    pub(super) fn new(
        script: &'a Script,
        langspec: Option<&LangSpec>,
        options: SemanticOptions,
    ) -> Self {
        Self::new_impl(script, langspec, options, None)
    }

    pub(super) fn new_with_cancellation(
        script: &'a Script,
        langspec: Option<&LangSpec>,
        options: SemanticOptions,
        cancellation: &'a CancellationToken,
    ) -> Self {
        Self::new_impl(script, langspec, options, Some(cancellation))
    }

    fn new_impl(
        script: &'a Script,
        langspec: Option<&LangSpec>,
        options: SemanticOptions,
        cancellation: Option<&'a CancellationToken>,
    ) -> Self {
        let mut builtin_constants = BTreeMap::new();
        let mut functions = BTreeMap::new();

        if let Some(langspec) = langspec {
            for constant in &langspec.constants {
                if let Some(value) = constant_from_builtin_value(&constant.value) {
                    builtin_constants.insert(constant.name.clone(), value);
                }
            }

            for function in &langspec.functions {
                let parameters = function
                    .parameters
                    .iter()
                    .map(|parameter| SemanticParameter {
                        name:        parameter.name.clone(),
                        ty:          semantic_type_from_builtin_type(&parameter.ty),
                        is_optional: parameter.default.is_some(),
                        default:     parameter
                            .default
                            .as_ref()
                            .and_then(literal_from_builtin_value),
                    })
                    .collect::<Vec<_>>();

                functions.insert(
                    function.name.clone(),
                    FunctionInfo {
                        signature:        SemanticFunction {
                            name: function.name.clone(),
                            return_type: semantic_type_from_builtin_type(&function.return_type),
                            parameters,
                            has_body: false,
                            is_builtin: true,
                        },
                        declaration_span: crate::Span::new(crate::SourceId::new(0), 0, 0),
                    },
                );
            }
        }

        Self {
            script,
            options,
            builtin_constants,
            global_constants: BTreeMap::new(),
            functions,
            function_visibility: BTreeMap::new(),
            constant_visibility: BTreeMap::new(),
            structs: BTreeMap::new(),
            deferred_structure_errors: Vec::new(),
            globals: BTreeMap::new(),
            cancellation,
        }
    }

    pub(super) fn analyze(mut self) -> Result<SemanticModel, SemanticError> {
        self.check_cancelled(crate::Span::new(crate::SourceId::new(0), 0, 0))?;
        self.collect_structs()?;
        self.check_cancelled(crate::Span::new(crate::SourceId::new(0), 0, 0))?;
        // Constants and function headers are installed in one source-order
        // pass by the native compiler.  This is observable when an invalid
        // constant and a later function redeclaration compete for the first
        // diagnostic, and when function defaults refer to constants.
        self.collect_declarations_in_source_order()?;
        self.check_cancelled(crate::Span::new(crate::SourceId::new(0), 0, 0))?;
        // The native compiler verifies the required entrypoint after all
        // declarations have been parsed but before walking any function body.
        // Preserve that phase boundary so a missing `main` wins over an
        // unrelated global initializer or body semantic error.
        self.validate_entrypoint()?;
        self.check_cancelled(crate::Span::new(crate::SourceId::new(0), 0, 0))?;
        if let Some(error) = self.deferred_structure_errors.first() {
            return Err(error.clone());
        }
        self.collect_globals()?;
        self.check_cancelled(crate::Span::new(crate::SourceId::new(0), 0, 0))?;
        self.analyze_function_bodies()?;
        self.check_cancelled(crate::Span::new(crate::SourceId::new(0), 0, 0))?;

        Ok(SemanticModel {
            structs:   self.structs,
            globals:   self.globals,
            functions: self
                .functions
                .into_iter()
                .map(|(name, info)| (name, info.signature))
                .collect(),
        })
    }

    fn check_cancelled(&self, span: crate::Span) -> Result<(), SemanticError> {
        if self
            .cancellation
            .is_some_and(CancellationToken::is_cancelled)
        {
            Err(SemanticError::new(
                CompilerErrorCode::FatalCompilerError,
                span,
                "operation cancelled",
            ))
        } else {
            Ok(())
        }
    }
}
