//! Native UTD/UTP semantics.
//!
//! The implementation is shared in [`super::world`]; this module provides a
//! discoverable resource-family namespace for callers that prefer importing
//! the situated-object types by category.

pub use super::world::{
    SituatedEdit, SituatedProjection, UTD_FILE_TYPE, UTD_RESOURCE_TYPE, UTP_FILE_TYPE,
    UTP_RESOURCE_TYPE, UtdDocument, UtdEdit, UtdProjection, UtdSourceEncoding, UtpDocument,
    UtpEdit, UtpProjection, UtpSourceEncoding,
};
