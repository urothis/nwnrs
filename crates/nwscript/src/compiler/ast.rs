use serde::{Deserialize, Serialize};

use crate::{ScriptString, compiler::source::Span};

/// Parsed `NWScript` translation unit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Script {
    /// Top-level items in source order.
    pub items: Vec<TopLevelItem>,
}

/// Top-level `NWScript` item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum TopLevelItem {
    /// One `#include "..."` directive.
    Include(IncludeDirective),
    /// Global variable declaration statement.
    Global(Declaration),
    /// Function declaration or definition.
    Function(FunctionDecl),
    /// User-defined `struct`.
    Struct(StructDecl),
}

/// One `#include "..."` directive.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IncludeDirective {
    /// Span of the directive.
    pub span: Span,
    /// Included script path payload.
    pub path: String,
}

/// Parsed function declaration or definition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FunctionDecl {
    /// Span of the whole declaration or definition.
    pub span:        Span,
    /// Function return type.
    pub return_type: TypeSpec,
    /// Function name.
    pub name:        String,
    /// Function parameters in source order.
    pub parameters:  Vec<Parameter>,
    /// Optional function body. `None` means this was only a declaration.
    pub body:        Option<BlockStmt>,
}

/// User-defined structure declaration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StructDecl {
    /// Span of the whole declaration.
    pub span:   Span,
    /// Structure name.
    pub name:   String,
    /// Field declarations in source order.
    pub fields: Vec<StructFieldDecl>,
}

/// Structure field declaration statement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StructFieldDecl {
    /// Span of the declaration.
    pub span:  Span,
    /// Field type.
    pub ty:    TypeSpec,
    /// Field names declared by this statement.
    pub names: Vec<NamedItem>,
}

/// Variable or field name plus span.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NamedItem {
    /// Span of the identifier.
    pub span: Span,
    /// Identifier text.
    pub name: String,
}

/// Parsed parameter declaration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Parameter {
    /// Span of the declaration.
    pub span:    Span,
    /// Parameter type.
    pub ty:      TypeSpec,
    /// Parameter name.
    pub name:    String,
    /// Optional default value expression.
    pub default: Option<Expr>,
}

/// Parsed type specifier.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TypeSpec {
    /// Span of the type specifier.
    pub span:     Span,
    /// Whether `const` was present.
    pub is_const: bool,
    /// Underlying type shape.
    pub kind:     TypeKind,
}

/// `NWScript` type kind recognized syntactically by the parser.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum TypeKind {
    /// `void`
    Void,
    /// `int`
    Int,
    /// `float`
    Float,
    /// `string`
    String,
    /// `object`
    Object,
    /// `vector`
    Vector,
    /// `struct name`
    Struct(String),
    /// Builtin engine structure such as `effect` or `json`.
    EngineStructure(String),
    /// Unresolved named type spelling.
    Named(String),
}

/// Variable declaration statement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Declaration {
    /// Span of the whole declaration.
    pub span:        Span,
    /// Declared type.
    pub ty:          TypeSpec,
    /// Declared variables.
    pub declarators: Vec<VarDeclarator>,
}

/// Declared variable, optionally with an initializer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VarDeclarator {
    /// Span of the declarator.
    pub span:        Span,
    /// Variable name.
    pub name:        String,
    /// Optional initializer expression.
    pub initializer: Option<Expr>,
}

/// Compound block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlockStmt {
    /// Span of the block braces and contents.
    pub span:       Span,
    /// Statements inside the block.
    pub statements: Vec<Stmt>,
}

/// Statement in `NWScript` source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Stmt {
    /// `{ ... }`
    Block(BlockStmt),
    /// Declaration statement.
    Declaration(Declaration),
    /// Expression statement.
    Expression(ExpressionStmt),
    /// `if (...) ... [else ...]`
    If(IfStmt),
    /// `switch (...) ...`
    Switch(SwitchStmt),
    /// `return [expr];`
    Return(ReturnStmt),
    /// `while (...) ...`
    While(WhileStmt),
    /// `do ... while (...);`
    DoWhile(DoWhileStmt),
    /// `for (...; ...; ...) ...`
    For(ForStmt),
    /// `case expr:`
    Case(CaseStmt),
    /// `default:`
    Default(DefaultStmt),
    /// `break;`
    Break(SimpleStmt),
    /// `continue;`
    Continue(SimpleStmt),
    /// `;`
    Empty(SimpleStmt),
}

/// Statement carrying only a span.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimpleStmt {
    /// Span of the statement.
    pub span: Span,
}

/// Expression statement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExpressionStmt {
    /// Span of the statement.
    pub span: Span,
    /// Parsed expression.
    pub expr: Expr,
}

/// `if` statement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IfStmt {
    /// Location of the optional `else` keyword for debugger stepping.
    #[serde(default)]
    pub else_span:   Option<crate::Span>,
    /// Span of the whole statement.
    pub span:        Span,
    /// Condition expression.
    pub condition:   Expr,
    /// Statement executed when the condition is true.
    pub then_branch: Box<Stmt>,
    /// Optional `else` branch.
    pub else_branch: Option<Box<Stmt>>,
}

/// `switch` statement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SwitchStmt {
    /// Span of the whole statement.
    pub span:      Span,
    /// Condition expression.
    pub condition: Expr,
    /// Switch body.
    pub body:      Box<Stmt>,
}

/// `return` statement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReturnStmt {
    /// Span of the statement.
    pub span:  Span,
    /// Optional returned value.
    pub value: Option<Expr>,
}

/// `while` statement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WhileStmt {
    /// Span of the whole statement.
    pub span:      Span,
    /// Loop condition.
    pub condition: Expr,
    /// Loop body.
    pub body:      Box<Stmt>,
}

/// One `do ... while` statement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DoWhileStmt {
    /// Span of the whole statement.
    pub span:      Span,
    /// Loop body.
    pub body:      Box<Stmt>,
    /// Loop condition.
    pub condition: Expr,
}

/// `for` statement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ForStmt {
    /// Span of the whole statement.
    pub span:        Span,
    /// Optional initializer expression.
    pub initializer: Option<Expr>,
    /// Optional loop condition.
    pub condition:   Option<Expr>,
    /// Optional update expression.
    pub update:      Option<Expr>,
    /// Loop body.
    pub body:        Box<Stmt>,
}

/// `case` label.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CaseStmt {
    /// Span of the label.
    pub span:  Span,
    /// Case condition expression.
    pub value: Expr,
}

/// `default` label.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DefaultStmt {
    /// Span of the label.
    pub span: Span,
}

/// Expression in `NWScript` source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Expr {
    /// Span of the whole expression.
    pub span: Span,
    /// Expression shape.
    pub kind: ExprKind,
}

/// Expression shape.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ExprKind {
    /// Literal constant.
    Literal(Literal),
    /// Variable or named constant reference.
    Identifier(String),
    /// Function call or action invocation.
    Call {
        /// Called expression.
        callee:    Box<Expr>,
        /// Call arguments in source order.
        arguments: Vec<Expr>,
    },
    /// Structure field access.
    FieldAccess {
        /// Expression on the left-hand side of `.`.
        base:  Box<Expr>,
        /// Field name on the right-hand side of `.`.
        field: String,
    },
    /// Unary or postfix operator.
    Unary {
        /// Applied operator.
        op:   UnaryOp,
        /// Operand expression.
        expr: Box<Expr>,
    },
    /// Binary operator.
    Binary {
        /// Applied operator.
        op:    BinaryOp,
        /// Left-hand operand.
        left:  Box<Expr>,
        /// Right-hand operand.
        right: Box<Expr>,
    },
    /// Conditional expression.
    Conditional {
        /// Condition before `?`.
        condition:  Box<Expr>,
        /// Expression between `?` and `:`.
        when_true:  Box<Expr>,
        /// Expression after `:`.
        when_false: Box<Expr>,
    },
    /// Assignment expression.
    Assignment {
        /// Applied assignment operator.
        op:    AssignmentOp,
        /// Assigned lvalue expression.
        left:  Box<Expr>,
        /// Right-hand expression.
        right: Box<Expr>,
    },
}

/// Unary operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UnaryOp {
    /// Prefix `-`
    Negate,
    /// Prefix `~`
    OnesComplement,
    /// Prefix `!`
    BooleanNot,
    /// Prefix `++`
    PreIncrement,
    /// Prefix `--`
    PreDecrement,
    /// Postfix `++`
    PostIncrement,
    /// Postfix `--`
    PostDecrement,
}

/// Binary operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BinaryOp {
    /// `*`
    Multiply,
    /// `/`
    Divide,
    /// `%`
    Modulus,
    /// `+`
    Add,
    /// `-`
    Subtract,
    /// `<<`
    ShiftLeft,
    /// `>>`
    ShiftRight,
    /// `>>>`
    UnsignedShiftRight,
    /// `>=`
    GreaterEqual,
    /// `>`
    GreaterThan,
    /// `<`
    LessThan,
    /// `<=`
    LessEqual,
    /// `!=`
    NotEqual,
    /// `==`
    EqualEqual,
    /// `&`
    BooleanAnd,
    /// `^`
    ExclusiveOr,
    /// `|`
    InclusiveOr,
    /// `&&`
    LogicalAnd,
    /// `||`
    LogicalOr,
}

/// Assignment operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AssignmentOp {
    /// `=`
    Assign,
    /// `-=`
    AssignMinus,
    /// `+=`
    AssignPlus,
    /// `*=`
    AssignMultiply,
    /// `/=`
    AssignDivide,
    /// `%=`
    AssignModulus,
    /// `&=`
    AssignAnd,
    /// `^=`
    AssignXor,
    /// `|=`
    AssignOr,
    /// `<<=`
    AssignShiftLeft,
    /// `>>=`
    AssignShiftRight,
    /// `>>>=`
    AssignUnsignedShiftRight,
}

/// Literal expression.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Literal {
    /// Integer literal.
    Integer(i32),
    /// Floating-point literal.
    Float(f32),
    /// String literal.
    String(ScriptString),
    /// `OBJECT_SELF`
    ObjectSelf,
    /// `OBJECT_INVALID`
    ObjectInvalid,
    /// `LOCATION_INVALID`
    LocationInvalid,
    /// One JSON constructor keyword lowered to its textual payload.
    Json(String),
    /// Vector constant.
    Vector([f32; 3]),
    /// Magic macro token.
    Magic(MagicLiteral),
}

/// Magic macro literal preserved in syntax.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MagicLiteral {
    /// `__FUNCTION__`
    Function,
    /// `__FILE__`
    File,
    /// `__LINE__`
    Line,
    /// `__DATE__`
    Date,
    /// `__TIME__`
    Time,
}
