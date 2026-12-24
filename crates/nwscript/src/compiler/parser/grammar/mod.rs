use super::*;

mod declarations;
mod expressions;
mod helpers;
mod statements;

impl<'a> Parser<'a> {
    pub(super) fn new(
        tokens: Vec<Token>,
        langspec: Option<&'a LangSpec>,
        limits: crate::CompilerResourceLimits,
        cancellation: Option<&'a crate::CancellationToken>,
    ) -> Self {
        let engine_structures = langspec
            .map(|spec| {
                spec.engine_structures
                    .iter()
                    .map(String::as_str)
                    .collect::<HashSet<_>>()
            })
            .unwrap_or_default();
        let functions = langspec
            .map(|spec| {
                spec.functions
                    .iter()
                    .map(|function| {
                        (
                            function.name.clone(),
                            ParsedFunction {
                                parameter_types: function
                                    .parameters
                                    .iter()
                                    .map(|parameter| ParsedType::from_builtin_type(&parameter.ty))
                                    .collect(),
                                // Builtins already have an implementation in
                                // the engine. Matching prototypes are still
                                // accepted, but a source body collides with
                                // that implementation (-609), just as it
                                // does in the native identifier table.
                                implemented:     true,
                                is_builtin:      true,
                            },
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self {
            tokens,
            position: 0,
            engine_structures,
            functions,
            validate_unknown_calls: langspec.is_some(),
            declaration_initializer_depth: 0,
            call_argument_depth: 0,
            function_parameter_default_depth: 0,
            parenthesized_expression_depth: 0,
            limits,
            cancellation,
            syntax_depth: 0,
        }
    }

    pub(super) fn parse_script(mut self) -> Result<Script, ParserError> {
        let mut items = Vec::new();
        while !self.at_eof() {
            self.check_operation()?;
            if self.matches_keyword(Keyword::Include) {
                items.push(TopLevelItem::Include(self.parse_include_directive()?));
                continue;
            }
            items.push(self.parse_top_level_item()?);
        }
        Ok(Script {
            items,
        })
    }
}
