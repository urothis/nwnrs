//! Package-neutral models used by project event analysis and dispatcher
//! generation.
//!
//! Event declarations and route catalogs deliberately do not live here. The
//! active NWServer owns its typed declarations, while nwpkg discovers the
//! corresponding `nwnrs::event!` schemas from the resolved include package.

mod model;

pub use model::{
    EventCompletionAnalysis, EventCompletionContext, EventCompletionKind, EventLaneCandidate,
    EventLanePlan, EventProjectPlan, EventRegistration, EventRelation, EventSourceRange,
    GeneratedEventDispatcher,
};
