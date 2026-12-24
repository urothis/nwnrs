//! Imports shared by the private implementation modules.
//!
//! Keeping these imports in one place makes the parser, renderer, expansion,
//! and diagnostics layers easier to scan without exposing any implementation
//! detail as part of the proc-macro crate's public API.

pub(crate) use std::collections::HashSet;

pub(crate) use nwtypes::encoding::{LegacyEncoding, encode_legacy};
pub(crate) use proc_macro::TokenStream;
pub(crate) use proc_macro_crate::{FoundCrate, crate_name};
pub(crate) use proc_macro2::{
    Delimiter, Group, Ident, Literal, Spacing, Span, TokenStream as TokenStream2, TokenTree,
};
pub(crate) use quote::{format_ident, quote, quote_spanned};
pub(crate) use syn::LitStr;
