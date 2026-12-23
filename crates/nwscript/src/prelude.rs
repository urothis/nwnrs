//! Convenient imports for host-side NWScript source generation.
//!
//! The prelude intentionally stays focused on the inline-generation workflow;
//! compiler and extension-language APIs remain explicit imports.

pub use nwscript_macros::nwscript;

pub use crate::{
    NwAcceptOrReject, NwContinueOrCancel, NwDocBuilder, NwDocText, NwEventDefinition,
    NwEventDescriptor, NwEventOutcome, NwEventOutcomeKind, NwEventPhase, NwEventPhaseDescriptor,
    NwFieldDescriptor, NwFloatLiteral, NwIdent, NwNonEmpty, NwObserve, NwOperationDefinition,
    NwOperationDescriptor, NwScriptBuilder, NwScriptSource, NwSourceMetadata, NwStringLiteral,
    NwTokenStream, NwValueKind, NwValueType, ToNwDoc, ToNwTokens, nwnrs_event, nwnrs_operation,
};
