//! Shared NWScript tooling primitives.
//!
//! Utilities are always available, including when the compiler and extension
//! features are disabled. They intentionally have no dependency on the
//! compiler or on package/workspace crates.

mod cancel;
mod path;

pub use cancel::*;
pub use path::*;
