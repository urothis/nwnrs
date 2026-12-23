//! Diagnostics emitted while parsing and expanding `nwscript!` input.

use crate::prelude::*;

#[derive(Debug, Clone)]
pub(crate) struct MacroError {
    pub(crate) span:    Option<Span>,
    pub(crate) message: String,
}

impl MacroError {
    pub(crate) fn new(span: Span, message: impl Into<String>) -> Self {
        Self {
            span:    Some(span),
            message: message.into(),
        }
    }

    pub(crate) fn without_span(message: impl Into<String>) -> Self {
        Self {
            span:    None,
            message: message.into(),
        }
    }
}

pub(crate) fn compile_error(error: MacroError) -> TokenStream {
    let message = error.message;
    let tokens = if let Some(span) = error.span {
        quote_spanned! {span=> { compile_error!(#message); loop {} } }
    } else {
        quote! {
            { compile_error!(#message); loop {} }
        }
    };
    tokens.into()
}

/// Emits an item-context diagnostic for an attribute macro.
pub(crate) fn compile_error_item(error: MacroError) -> TokenStream {
    let message = error.message;
    let tokens = if let Some(span) = error.span {
        quote_spanned! {span=> compile_error!(#message); }
    } else {
        quote! { compile_error!(#message); }
    };
    tokens.into()
}
