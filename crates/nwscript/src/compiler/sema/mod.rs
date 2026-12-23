use std::collections::{BTreeMap, BTreeSet};

use crate::{
    AssignmentOp, BinaryOp, BlockStmt, BuiltinType, BuiltinValue, CancellationToken,
    CompilerErrorCode, Expr, ExprKind, FunctionDecl, LangSpec, Literal, MagicLiteral, Script, Stmt,
    TopLevelItem, TypeKind, TypeSpec, UnaryOp,
};

mod analyzer;
mod helpers;
mod model;

use analyzer::Analyzer;
use helpers::*;
pub use model::*;

/// Performs semantic analysis on one parsed script.
///
/// # Errors
///
/// Returns [`SemanticError`] if the script contains semantic violations.
pub fn analyze_script(
    script: &Script,
    langspec: Option<&LangSpec>,
) -> Result<SemanticModel, SemanticError> {
    analyze_script_with_options(script, langspec, SemanticOptions::default())
}

/// Performs semantic analysis on one parsed script with explicit options.
///
/// # Errors
///
/// Returns [`SemanticError`] if the script contains semantic violations.
pub fn analyze_script_with_options(
    script: &Script,
    langspec: Option<&LangSpec>,
    options: SemanticOptions,
) -> Result<SemanticModel, SemanticError> {
    Analyzer::new(script, langspec, options).analyze()
}

/// Performs semantic analysis with cooperative cancellation.
///
/// This additive API shares the strict analyzer and options with
/// [`analyze_script_with_options`]. Cancellation only stops traversal and
/// never changes accepted programs or compiler output.
pub fn analyze_script_with_cancellation(
    script: &Script,
    langspec: Option<&LangSpec>,
    options: SemanticOptions,
    cancellation: &CancellationToken,
) -> Result<SemanticModel, SemanticError> {
    Analyzer::new_with_cancellation(script, langspec, options, cancellation).analyze()
}

#[derive(Debug, Clone, PartialEq)]
enum ConstantValue {
    Int(i32),
    Float(f32),
    String(crate::ScriptString),
    ObjectId(i32),
    ObjectSelf,
    ObjectInvalid,
    LocationInvalid,
    Json(String),
    Vector([f32; 3]),
}

impl ConstantValue {
    fn ty(&self) -> SemanticType {
        match self {
            Self::Int(_) => SemanticType::Int,
            Self::Float(_) => SemanticType::Float,
            Self::String(_) => SemanticType::String,
            Self::ObjectId(_) | Self::ObjectSelf | Self::ObjectInvalid => SemanticType::Object,
            Self::LocationInvalid => SemanticType::EngineStructure("location".to_string()),
            Self::Json(_) => SemanticType::EngineStructure("json".to_string()),
            Self::Vector(_) => SemanticType::Vector,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum ValueBinding {
    Variable {
        ty:       SemanticType,
        is_const: bool,
    },
    Constant(ConstantValue),
}

impl ValueBinding {
    fn ty(&self) -> SemanticType {
        match self {
            Self::Variable {
                ty, ..
            } => ty.clone(),
            Self::Constant(value) => value.ty(),
        }
    }

    fn is_const(&self) -> bool {
        match self {
            Self::Variable {
                is_const, ..
            } => *is_const,
            Self::Constant(_) => true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ScopeBinding {
    ty:       SemanticType,
    is_const: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct FunctionInfo {
    signature:        SemanticFunction,
    declaration_span: crate::Span,
}

#[derive(Debug, Default)]
struct AnalysisContext {
    switch_stack:      Vec<SwitchContext>,
    loop_depth:        usize,
    /// Names visible inside a function. A function becomes visible at its
    /// header, so calling a later function requires an earlier prototype.
    /// Outside a function body, `None` selects the full tables.
    visible_functions: Option<BTreeMap<String, FunctionInfo>>,
    /// User constants visible at the point where the current function was
    /// declared. Builtin constants are always considered separately.
    visible_constants: Option<BTreeMap<String, ConstantValue>>,
}

#[derive(Debug)]
struct SwitchContext {
    case_values:       BTreeSet<i32>,
    has_default:       bool,
    scope_decl_counts: Vec<usize>,
}

impl AnalysisContext {
    fn enter_scope(&mut self) {
        for switch in &mut self.switch_stack {
            switch.scope_decl_counts.push(0);
        }
    }

    fn exit_scope(&mut self) {
        for switch in &mut self.switch_stack {
            switch.scope_decl_counts.pop();
            if switch.scope_decl_counts.is_empty() {
                switch.scope_decl_counts.push(0);
            }
        }
    }

    fn record_declaration(&mut self) {
        for switch in &mut self.switch_stack {
            if let Some(current) = switch.scope_decl_counts.last_mut() {
                *current += 1;
            }
        }
    }

    fn current_switch_mut(&mut self) -> Option<&mut SwitchContext> {
        self.switch_stack.last_mut()
    }
}

impl SwitchContext {
    fn has_live_declarations(&self) -> bool {
        self.scope_decl_counts.iter().any(|count| *count > 0)
    }
}

#[cfg(test)]
mod tests;
