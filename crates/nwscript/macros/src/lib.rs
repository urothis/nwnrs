#![forbid(unsafe_code)]
#![doc = include_str!("../README.md")]

//! Implementation crate for the host-side `nwscript!` macro.
//!
//! The public entry point is re-exported by `nwscript`. This crate is
//! independent of that facade to avoid a proc-macro dependency cycle. Expansion
//! targets the facade's hidden `__private` builder API.

mod declarations;
mod diagnostics;
mod expansion;
mod parser;
mod prelude;
mod rendering;

use proc_macro::TokenStream;

/// Expands a host-side NWScript source template.
///
/// This macro is re-exported as `nwscript::nwscript!`. Its input is a
/// Rust token tree with `$name` interpolation and quote-style repetitions.
/// The expansion constructs an `NwScriptSource` through the facade's hidden
/// builder API; it does not compile or semantically resolve the resulting
/// NWScript.
#[proc_macro]
pub fn nwscript(input: TokenStream) -> TokenStream {
    match expansion::expand(input.into()) {
        Ok(output) => output.into(),
        Err(error) => diagnostics::compile_error(error),
    }
}

/// Declares a typed NWScript event family and its phase payloads.
///
/// The attribute is re-exported by `nwscript`; use that facade rather
/// than depending on this implementation crate directly. The annotated item
/// must be an inline module containing a struct for every phase named by
/// `phases(...)` and an outcome assignment for every phase in
/// `outcomes(Before = Observe, After = Observe)`.
#[proc_macro_attribute]
pub fn nwnrs_event(attributes: TokenStream, item: TokenStream) -> TokenStream {
    match declarations::expand_event(attributes.into(), item.into()) {
        Ok(output) => output.into(),
        Err(error) => diagnostics::compile_error_item(error),
    }
}

/// Declares a typed NWScript operation and its parameters.
///
/// The attribute is re-exported by `nwscript`; use that facade rather
/// than depending on this implementation crate directly. The annotated item
/// must be a named-field struct.
#[proc_macro_attribute]
pub fn nwnrs_operation(attributes: TokenStream, item: TokenStream) -> TokenStream {
    match declarations::expand_operation(attributes.into(), item.into()) {
        Ok(output) => output.into(),
        Err(error) => diagnostics::compile_error_item(error),
    }
}
