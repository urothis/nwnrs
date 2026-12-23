#![forbid(unsafe_code)]
#![doc = include_str!("../README.md")]

extern crate self as nwscript;

/// Compiler-neutral cancellation, path, and source-identity utilities.
pub mod utils;

pub use utils::*;

/// The NWScript compiler, bytecode tooling, and debugger implementation.
///
/// This module is available when the `compiler` feature is enabled.
#[cfg(feature = "compiler")]
pub mod compiler;

/// Balanced NWScript token trees shared by compiler extensions and host-side
/// source construction.
#[cfg(feature = "compiler")]
mod token_stream;
#[cfg(feature = "compiler")]
pub use token_stream::*;

/// Canonical byte rendering shared by compiler extensions and host-side source
/// construction.
#[cfg(feature = "compiler")]
mod token_render;
#[cfg(feature = "compiler")]
pub use token_render::{render_nwscript_tokens, render_nwscript_tokens_bytes};

/// Host-side construction of Windows-1252 NWScript source fragments.
// `NwScriptSource` is also the extension generator's byte-first output type,
// so the neutral source/token layer follows `compiler`. The procedural macro
// facade itself remains gated by the independent `inline` feature below.
#[cfg(feature = "compiler")]
mod inline_source;
#[cfg(feature = "compiler")]
pub use inline_source::*;
/// Embeds and composes NWScript source in Rust.
#[cfg(feature = "inline")]
pub use nwscript_macros::nwscript;
/// Declares typed NWScript family schemas.
#[cfg(feature = "declarations")]
pub use nwscript_macros::{nwnrs_event, nwnrs_operation};

/// Typed declarations consumed by the NWScript family generator.
#[cfg(feature = "declarations")]
mod declarations;
#[cfg(feature = "declarations")]
pub use declarations::*;

/// Common imports for host-side inline NWScript generation.
///
/// This module is available with the `inline` feature, which is enabled by
/// default.
#[cfg(feature = "inline")]
pub mod prelude;

/// Implementation details referenced by the published proc-macro expansion.
#[cfg(feature = "inline")]
#[doc(hidden)]
pub mod __private {
    pub use crate::inline_source::{
        CheckRepeatIterator, HasRepeatIterator, NwDocBuilder, NwScriptBuilder,
        NwScriptSourceBuilder, RepeatItem, RepeatScalar, repeat_ext, static_source,
    };
}

// Compiler implementation modules historically address shared compiler items
// through `crate::...`. Keep that path private to the crate without exposing
// the compiler's API at the package root.
#[cfg(feature = "compiler")]
pub(crate) use compiler::*;

/// Source-language extensions lowered into strict vanilla NWScript.
///
/// This module is available when the `extension` feature is enabled. Enabling
/// it also enables `compiler`; the compiler feature never enables or depends
/// on this module.
#[cfg(feature = "extension")]
pub mod extension;
