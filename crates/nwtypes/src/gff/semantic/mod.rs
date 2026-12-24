//! Reads and edits GFF resources through typed views of
//! [`crate::gff::GffDocument`]. Implement [`crate::gff::GffResourceResolver`]
//! to supply resource labels and bytes.

#![forbid(unsafe_code)]

pub mod area;
pub mod dialog;
pub mod encounter;
pub mod faction;
pub mod gui;
pub mod ifo;
pub mod instance_update;
pub mod itp;
pub mod journal;
pub mod plot;
mod primitives;
pub mod situated;
pub mod store;
mod structured;
pub mod trigger;
pub mod world;
pub mod world_blueprint;

pub mod creature;
pub mod item;

pub use area::*;
pub use creature::*;
pub use dialog::*;
pub use faction::*;
pub use gui::*;
pub use ifo::*;
pub use instance_update::*;
pub use item::*;
pub use itp::*;
pub use journal::*;
pub use plot::*;
pub use primitives::*;
pub use structured::{
    StructuredConstructorRequest, StructuredDocument, StructuredEdit, StructuredKind,
    StructuredListView, StructuredProjection, StructuredRowView, common_identity, common_integer,
    empty_row, localized_name, row_identity,
};
pub use world::*;
