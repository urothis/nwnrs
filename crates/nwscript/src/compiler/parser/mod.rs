use std::collections::{BTreeMap, HashSet};

use crate::{
    AssignmentOp, BinaryOp, BlockStmt, BuiltinType, CaseStmt, CompilerErrorCode, Declaration,
    DefaultStmt, DoWhileStmt, Expr, ExprKind, ExpressionStmt, ForStmt, FunctionDecl, IfStmt,
    IncludeDirective, Keyword, LangSpec, Literal, MagicLiteral, NamedItem, Parameter, ReturnStmt,
    Script, SimpleStmt, Span, Stmt, StructDecl, StructFieldDecl, SwitchStmt, Token, TokenKind,
    TopLevelItem, TypeKind, TypeSpec, UnaryOp, VarDeclarator, WhileStmt,
    compiler::{
        includes::{IncludeError, include_source_bundle},
        int_literal::{parse_wrapping_decimal_i32, parse_wrapping_prefixed_i32},
        lexer::{LexerError, lex_source_with_limits_and_cancellation},
        source::{SourceFile, SourceId},
    },
};

mod api;
mod grammar;

pub use api::*;

struct Parser<'a> {
    tokens: Vec<Token>,
    position: usize,
    engine_structures: HashSet<&'a str>,
    /// Functions visible at this point in the source. The parser starts with
    /// builtins from the language spec, then adds user functions as it
    /// encounters their declarations.
    functions: BTreeMap<String, ParsedFunction>,
    /// Whether ordinary unknown calls should be rejected by parsing. The
    /// syntax-only API without a language spec defers those diagnostics to
    /// semantic analysis, but declaration initializers still use the native
    /// variable-list diagnostic at parse time.
    validate_unknown_calls: bool,
    /// Whether an expression is currently being parsed as a declaration
    /// initializer. An unknown call in this context is consumed by the
    /// native declaration-variable-list parser and reports -565 instead of
    /// the ordinary unknown-identifier diagnostic (-622).
    declaration_initializer_depth: usize,
    /// Number of call argument lists currently being parsed. A call nested
    /// inside a known call's arguments is parsed by the native argument
    /// expression grammar and therefore reports -622, even when the outer
    /// call appears in a declaration initializer.
    call_argument_depth: usize,
    /// Number of function parameter defaults currently being parsed. The
    /// native FUNCTION_PARAM_LIST grammar accepts only a primary constant
    /// (or a unary-negative primary constant), rather than a full
    /// expression. Keep this context separate from ordinary expression
    /// parsing so calls retain their native diagnostic precedence.
    function_parameter_default_depth: usize,
    /// Number of parenthesized expressions currently being parsed. The
    /// native parser reports its generic parser-state diagnostic (-566) for
    /// an unknown call directly inside initializer parentheses.
    parenthesized_expression_depth: usize,
    limits: crate::CompilerResourceLimits,
    cancellation: Option<&'a crate::CancellationToken>,
    syntax_depth: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedFunction {
    parameter_types: Vec<ParsedType>,
    implemented:     bool,
    is_builtin:      bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ParsedType {
    Void,
    Int,
    Float,
    String,
    Object,
    Vector,
    Action,
    Struct(String),
    EngineStructure(String),
    Named(String),
}

impl ParsedType {
    fn from_type_spec(type_spec: &TypeSpec) -> Self {
        match &type_spec.kind {
            TypeKind::Void => Self::Void,
            TypeKind::Int => Self::Int,
            TypeKind::Float => Self::Float,
            TypeKind::String => Self::String,
            TypeKind::Object => Self::Object,
            TypeKind::Vector => Self::Vector,
            TypeKind::Struct(name) => Self::Struct(name.clone()),
            TypeKind::EngineStructure(name) => Self::EngineStructure(name.clone()),
            TypeKind::Named(name) => Self::Named(name.clone()),
        }
    }

    fn from_builtin_type(type_spec: &BuiltinType) -> Self {
        match type_spec {
            BuiltinType::Void => Self::Void,
            BuiltinType::Int => Self::Int,
            BuiltinType::Float => Self::Float,
            BuiltinType::String => Self::String,
            BuiltinType::Object => Self::Object,
            BuiltinType::Vector => Self::Vector,
            BuiltinType::Action => Self::Action,
            BuiltinType::EngineStructure(name) => Self::EngineStructure(name.clone()),
        }
    }
}

impl Stmt {
    #[allow(clippy::match_same_arms)]
    fn span(&self) -> Span {
        match self {
            Self::Block(stmt) => stmt.span,
            Self::Declaration(stmt) => stmt.span,
            Self::Expression(stmt) => stmt.span,
            Self::If(stmt) => stmt.span,
            Self::Switch(stmt) => stmt.span,
            Self::Return(stmt) => stmt.span,
            Self::While(stmt) => stmt.span,
            Self::DoWhile(stmt) => stmt.span,
            Self::For(stmt) => stmt.span,
            Self::Case(stmt) => stmt.span,
            Self::Default(stmt) => stmt.span,
            Self::Break(stmt) => stmt.span,
            Self::Continue(stmt) => stmt.span,
            Self::Empty(stmt) => stmt.span,
        }
    }
}

fn join_spans(start: Span, end: Span) -> Span {
    debug_assert_eq!(start.source_id, end.source_id);
    Span::new(
        start.source_id,
        start.start.min(end.start),
        start.end.max(end.end),
    )
}

fn parse_decimal_integer(token: &Token) -> Result<i32, ParserError> {
    parse_wrapping_decimal_i32(&token.text).map_err(|_error| {
        ParserError::new(
            CompilerErrorCode::BadConstantType,
            token.span,
            format!("invalid integer literal {:?}", token.text),
        )
    })
}

fn parse_prefixed_integer(token: &Token, radix: u32) -> Result<i32, ParserError> {
    let value = parse_wrapping_prefixed_i32(&token.text, radix).map_err(|_error| {
        ParserError::new(
            CompilerErrorCode::BadConstantType,
            token.span,
            format!("invalid integer literal {:?}", token.text),
        )
    })?;
    Ok(value)
}

#[cfg(test)]
mod tests;
