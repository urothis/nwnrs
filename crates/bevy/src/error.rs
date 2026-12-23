use std::{error::Error, fmt};

use bevy::reflect::Reflect;

/// Severity of an NWN asset-adapter diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Reflect)]
pub enum NwnDiagnosticSeverity {
    /// Informational detail about a chosen fallback.
    Information,
    /// The resource remains renderable with reduced fidelity.
    Warning,
    /// A portion of the resource could not be represented.
    Error,
}

/// Non-fatal, resource-aware feedback produced while loading an asset.
#[derive(Debug, Clone, PartialEq, Eq, Reflect)]
pub struct NwnDiagnostic {
    /// Stable diagnostic code.
    pub code:     String,
    /// Human-readable explanation.
    pub message:  String,
    /// Related resource, model, node, or material identity.
    pub resource: Option<String>,
    /// Diagnostic severity.
    pub severity: NwnDiagnosticSeverity,
}

impl NwnDiagnostic {
    /// Constructs a warning diagnostic.
    #[must_use]
    pub fn warning(
        code: &'static str,
        message: impl Into<String>,
        resource: Option<String>,
    ) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
            resource,
            severity: NwnDiagnosticSeverity::Warning,
        }
    }
}

/// Fatal failure while loading or converting an NWN resource.
#[derive(Debug, Clone, PartialEq, Eq, Reflect)]
pub struct NwnBevyError {
    operation: String,
    message:   String,
    resource:  Option<String>,
}

impl NwnBevyError {
    /// Constructs an adapter error with optional resource context.
    #[must_use]
    pub fn new(
        operation: &'static str,
        message: impl Into<String>,
        resource: Option<String>,
    ) -> Self {
        Self {
            operation: operation.to_string(),
            message: message.into(),
            resource,
        }
    }

    /// Returns the operation that failed.
    #[must_use]
    pub fn operation(&self) -> &str {
        &self.operation
    }

    /// Returns the associated resource identity, if available.
    #[must_use]
    pub fn resource(&self) -> Option<&str> {
        self.resource.as_deref()
    }
}

impl fmt::Display for NwnBevyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.operation, self.message)?;
        if let Some(resource) = &self.resource {
            write!(formatter, " ({resource})")?;
        }
        Ok(())
    }
}

impl Error for NwnBevyError {}
