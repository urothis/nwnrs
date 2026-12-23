#![forbid(unsafe_code)]
// Unit tests intentionally use direct indexing and checked fixture casts to
// keep assertions readable. These allowances apply only to the test build;
// the production library remains subject to the workspace's strict clippy
// policy.
#![cfg_attr(
    test,
    allow(
        clippy::cast_possible_truncation,
        clippy::cloned_ref_to_slice_refs,
        clippy::indexing_slicing,
        clippy::needless_return,
        clippy::semicolon_if_nothing_returned,
    )
)]
//! Incremental, editor-neutral NWScript analysis and Language Server Protocol
//! support.

/// Incremental analysis database and immutable snapshots.
pub mod analysis;
/// Editor-facing, protocol-independent language features.
pub mod ide;
/// Package and detached-file project discovery.
pub mod project;
/// Language Server Protocol transport and conversion.
pub mod server;
/// Lossless, error-tolerant NWScript concrete syntax trees.
pub mod syntax;
/// Source encoding and position conversion.
pub mod text;
/// Overlay-first virtual file system.
pub mod vfs;

pub use analysis::{Analysis, AnalysisHost, Change};
pub use project::{ProjectId, ProjectKind};
pub use vfs::FileId;
