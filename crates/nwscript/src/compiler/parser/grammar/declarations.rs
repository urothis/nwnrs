use super::*;

impl Parser<'_> {
    pub(super) fn parse_include_directive(&mut self) -> Result<IncludeDirective, ParserError> {
        let include = self.consume_keyword(
            Keyword::Include,
            CompilerErrorCode::UnknownStateInCompiler,
            "expected #include",
        )?;
        let path = self.consume_string(
            CompilerErrorCode::UnknownStateInCompiler,
            "expected string literal after #include",
        )?;
        Ok(IncludeDirective {
            span: join_spans(include.span, path.span),
            path: path.text,
        })
    }

    pub(super) fn parse_top_level_item(&mut self) -> Result<TopLevelItem, ParserError> {
        let ty = self.parse_any_type_specifier()?;

        if matches!(ty.kind, TypeKind::Struct(_)) && self.matches_kind(&TokenKind::LeftBrace) {
            return self.parse_struct_definition(&ty).map(TopLevelItem::Struct);
        }

        let name = self.consume_identifier(
            CompilerErrorCode::FunctionDefinitionMissingName,
            "expected identifier after type specifier",
        )?;

        if self.matches_kind(&TokenKind::LeftParen) {
            return self
                .parse_function_declaration_or_definition(ty, name)
                .map(TopLevelItem::Function);
        }

        let declaration = self.parse_declaration_after_name(ty, name)?;
        Ok(TopLevelItem::Global(declaration))
    }

    pub(super) fn parse_struct_definition(
        &mut self,
        ty: &TypeSpec,
    ) -> Result<StructDecl, ParserError> {
        let name = match &ty.kind {
            TypeKind::Struct(name) => name.clone(),
            _ => {
                return Err(ParserError::new(
                    CompilerErrorCode::BadTypeSpecifier,
                    ty.span,
                    "struct definition requires a named struct type specifier",
                ));
            }
        };

        self.consume_kind(
            TokenKind::LeftBrace,
            CompilerErrorCode::BadTypeSpecifier,
            "expected { after struct name",
        )?;

        let mut fields = Vec::new();
        while !self.matches_kind(&TokenKind::RightBrace) && !self.at_eof() {
            let field_type = self.parse_non_void_type_specifier()?;
            let names = self.parse_struct_field_names()?;
            let semicolon = self.consume_kind(
                TokenKind::Semicolon,
                CompilerErrorCode::NoSemicolonAfterExpression,
                "expected ; after struct field declaration",
            )?;
            fields.push(StructFieldDecl {
                span: join_spans(field_type.span, semicolon.span),
                ty: field_type,
                names,
            });
        }

        self.consume_kind(
            TokenKind::RightBrace,
            CompilerErrorCode::BadTypeSpecifier,
            "expected } after struct body",
        )?;
        let semicolon = self.consume_kind(
            TokenKind::Semicolon,
            CompilerErrorCode::NoSemicolonAfterStructure,
            "expected ; after struct declaration",
        )?;

        Ok(StructDecl {
            span: join_spans(ty.span, semicolon.span),
            name,
            fields,
        })
    }

    pub(super) fn parse_struct_field_names(&mut self) -> Result<Vec<NamedItem>, ParserError> {
        let mut names = Vec::new();
        loop {
            let name = self.consume_identifier(
                CompilerErrorCode::ParsingVariableList,
                "expected field name",
            )?;
            names.push(NamedItem {
                span: name.span,
                name: name.text,
            });
            if !self.matches_kind(&TokenKind::Comma) {
                break;
            }
            self.advance();
        }
        Ok(names)
    }

    pub(super) fn parse_function_declaration_or_definition(
        &mut self,
        return_type: TypeSpec,
        name: Token,
    ) -> Result<FunctionDecl, ParserError> {
        self.consume_kind(
            TokenKind::LeftParen,
            CompilerErrorCode::FunctionDefinitionMissingParameterList,
            "expected ( after function name",
        )?;
        let parameters = self.parse_parameter_list()?;
        self.consume_kind(
            TokenKind::RightParen,
            CompilerErrorCode::MalformedParameterList,
            "expected ) after parameter list",
        )?;

        if self.matches_kind(&TokenKind::Semicolon) {
            self.register_function(&name.text, &parameters, false, name.span)?;
            let semicolon = self.advance_required(
                CompilerErrorCode::NoSemicolonAfterExpression,
                "expected ; after parameter list",
            )?;
            return Ok(FunctionDecl {
                span: join_spans(return_type.span, semicolon.span),
                return_type,
                name: name.text,
                parameters,
                body: None,
            });
        }

        if !self.matches_kind(&TokenKind::LeftBrace) {
            return Err(self.error_here(
                CompilerErrorCode::UnknownStateInCompiler,
                "expected ; or function body after parameter list",
            ));
        }

        // The native compiler installs a function identifier immediately
        // after its complete header, before parsing the body.  This makes
        // recursion work while still rejecting calls to declarations that
        // occur later in the source file.
        self.register_function(&name.text, &parameters, true, name.span)?;
        let body = self.parse_block_statement()?;
        Ok(FunctionDecl {
            span: join_spans(return_type.span, body.span),
            return_type,
            name: name.text,
            parameters,
            body: Some(body),
        })
    }

    pub(super) fn parse_parameter_list(&mut self) -> Result<Vec<Parameter>, ParserError> {
        let mut parameters = Vec::new();
        if self.matches_kind(&TokenKind::RightParen) {
            return Ok(parameters);
        }

        loop {
            let ty = self.parse_non_void_type_specifier()?;
            let name = self.consume_identifier(
                CompilerErrorCode::BadVariableName,
                "expected parameter name",
            )?;
            let default = if self.matches_kind(&TokenKind::Assign) {
                self.advance();
                Some(self.parse_parameter_default_value()?)
            } else {
                None
            };
            let end_span = default.as_ref().map_or(name.span, |expr| expr.span);
            parameters.push(Parameter {
                span: join_spans(ty.span, end_span),
                ty,
                name: name.text,
                default,
            });

            if self.matches_kind(&TokenKind::RightParen) {
                break;
            }
            if !self.matches_kind(&TokenKind::Comma) {
                return Err(self.error_here(
                    CompilerErrorCode::UnknownStateInCompiler,
                    "expected , or ) after function parameter",
                ));
            }
            self.advance();
        }

        Ok(parameters)
    }

    pub(super) fn parse_parameter_default_value(&mut self) -> Result<Expr, ParserError> {
        self.function_parameter_default_depth += 1;
        let result = self.parse_parameter_default_value_inner();
        self.function_parameter_default_depth -= 1;
        result
    }

    fn parse_parameter_default_value_inner(&mut self) -> Result<Expr, ParserError> {
        if self.matches_kind(&TokenKind::Minus) {
            let minus = self.advance_required(
                CompilerErrorCode::UnknownStateInCompiler,
                "expected - in function parameter default",
            )?;
            let expression = self.parse_primary_expression()?;
            return Ok(Expr {
                span: join_spans(minus.span, expression.span),
                kind: ExprKind::Unary {
                    op:   UnaryOp::Negate,
                    expr: Box::new(expression),
                },
            });
        }

        self.parse_primary_expression()
    }

    pub(super) fn parse_any_type_specifier(&mut self) -> Result<TypeSpec, ParserError> {
        if self.matches_keyword(Keyword::Void) {
            let token = self.advance_required(
                CompilerErrorCode::InvalidDeclarationType,
                "expected void token",
            )?;
            return Ok(TypeSpec {
                span:     token.span,
                is_const: false,
                kind:     TypeKind::Void,
            });
        }
        self.parse_non_void_type_specifier()
    }

    pub(super) fn parse_non_void_type_specifier(&mut self) -> Result<TypeSpec, ParserError> {
        let const_token = if self.matches_keyword(Keyword::Const) {
            self.advance()
        } else {
            None
        };
        let is_const = const_token.is_some();

        let token = self.peek().cloned().ok_or_else(|| {
            self.error_here(
                CompilerErrorCode::InvalidDeclarationType,
                "unexpected EOF in type specifier",
            )
        })?;

        let kind = match token.kind {
            TokenKind::Keyword(Keyword::Int) => {
                self.advance();
                TypeKind::Int
            }
            TokenKind::Keyword(Keyword::Float) => {
                self.advance();
                TypeKind::Float
            }
            TokenKind::Keyword(Keyword::String) => {
                self.advance();
                TypeKind::String
            }
            TokenKind::Keyword(Keyword::Object) => {
                if is_const {
                    return Err(ParserError::new(
                        CompilerErrorCode::InvalidTypeForConstKeyword,
                        token.span,
                        "const is only valid for int, float, and string declarations",
                    ));
                }
                self.advance();
                TypeKind::Object
            }
            TokenKind::Keyword(Keyword::Vector) => {
                if is_const {
                    return Err(ParserError::new(
                        CompilerErrorCode::InvalidTypeForConstKeyword,
                        token.span,
                        "const is only valid for int, float, and string declarations",
                    ));
                }
                self.advance();
                TypeKind::Vector
            }
            TokenKind::Keyword(Keyword::Struct) => {
                if is_const {
                    return Err(ParserError::new(
                        CompilerErrorCode::InvalidTypeForConstKeyword,
                        token.span,
                        "const is not valid on struct declarations",
                    ));
                }
                self.advance();
                let name = self.consume_identifier(
                    CompilerErrorCode::InvalidDeclarationType,
                    "expected struct name after struct",
                )?;
                return Ok(TypeSpec {
                    span: join_spans(
                        const_token.map_or(token.span, |token| token.span),
                        name.span,
                    ),
                    is_const,
                    kind: TypeKind::Struct(name.text),
                });
            }
            TokenKind::Identifier if self.is_engine_structure_name(&token) => {
                if is_const {
                    return Err(ParserError::new(
                        CompilerErrorCode::InvalidTypeForConstKeyword,
                        token.span,
                        "const is not valid on engine structure declarations",
                    ));
                }
                self.advance();
                TypeKind::EngineStructure(token.text)
            }
            TokenKind::Identifier => {
                self.advance();
                TypeKind::Named(token.text)
            }
            _ => {
                return Err(self.error_here(
                    if is_const {
                        CompilerErrorCode::InvalidTypeForConstKeyword
                    } else {
                        CompilerErrorCode::InvalidDeclarationType
                    },
                    "expected a non-void type specifier",
                ));
            }
        };

        let start_span = const_token.map_or(token.span, |token| token.span);
        Ok(TypeSpec {
            span: join_spans(start_span, token.span),
            is_const,
            kind,
        })
    }

    pub(super) fn parse_declaration_after_name(
        &mut self,
        ty: TypeSpec,
        first_name: Token,
    ) -> Result<Declaration, ParserError> {
        let mut declarators = vec![self.parse_declarator_after_name(first_name)?];
        while self.matches_kind(&TokenKind::Comma) {
            self.advance();
            let name = self.consume_identifier(
                CompilerErrorCode::ParsingVariableList,
                "expected variable name after comma",
            )?;
            declarators.push(self.parse_declarator_after_name(name)?);
        }
        let semicolon = self.consume_kind(
            TokenKind::Semicolon,
            CompilerErrorCode::NoSemicolonAfterExpression,
            "expected ; after declaration",
        )?;
        Ok(Declaration {
            span: join_spans(ty.span, semicolon.span),
            ty,
            declarators,
        })
    }

    pub(super) fn parse_declarator_after_name(
        &mut self,
        name: Token,
    ) -> Result<VarDeclarator, ParserError> {
        let initializer = if self.matches_kind(&TokenKind::Assign) {
            self.advance();
            Some(self.parse_declaration_initializer()?)
        } else {
            None
        };
        let end_span = initializer.as_ref().map_or(name.span, |expr| expr.span);
        Ok(VarDeclarator {
            span: join_spans(name.span, end_span),
            name: name.text,
            initializer,
        })
    }
}
