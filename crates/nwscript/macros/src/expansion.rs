//! Expansion of parsed nodes into calls to the facade's hidden builders.

use crate::{
    diagnostics::MacroError,
    parser::{Node, Quantifier, RenderMode, parse_nodes, repeated_names},
    prelude::*,
};

const FACADE_CRATE: &str = "nwscript";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sink {
    Source,
    Documentation,
}

pub(crate) fn expand(input: TokenStream2) -> Result<TokenStream2, MacroError> {
    let facade = facade_path()?;
    let nodes = parse_nodes(input.into_iter().collect(), RenderMode::Source)?;
    let builder = format_ident!("__nwnrs_source_builder");
    let mut context = ExpansionContext {
        facade:      facade.clone(),
        builder:     builder.clone(),
        loop_number: 0,
        sink:        Sink::Source,
    };
    let body = context.expand_nodes(&nodes)?;
    Ok(quote! {
        {
            let mut #builder = #facade::__private::NwScriptBuilder::new();
            #body
            #builder.finish()
        }
    })
}

pub(crate) fn facade_path() -> Result<TokenStream2, MacroError> {
    match crate_name(FACADE_CRATE) {
        // `crate` refers to the caller's crate in an integration test, even
        // when that caller is the facade package itself. The facade exports
        // an `extern crate self as nwscript` alias, so use the absolute
        // package path here just as we do for a renamed dependency below.
        Ok(FoundCrate::Itself) => Ok(quote!(::nwscript)),
        Ok(FoundCrate::Name(name)) => {
            let identifier = Ident::new(&name, Span::call_site());
            Ok(quote!(::#identifier))
        }
        // `proc-macro-crate` intentionally ignores build-dependencies. The
        // standard facade spelling remains valid in a Cargo build script, so
        // retain that path as the fallback. Unsupported direct users of the
        // proc-macro package still receive Rust's ordinary unresolved-crate
        // diagnostic at the generated facade path.
        Err(_) => Ok(quote!(::nwscript)),
    }
}

struct ExpansionContext {
    facade:      TokenStream2,
    builder:     Ident,
    loop_number: usize,
    sink:        Sink,
}

impl ExpansionContext {
    fn expand_nodes(&mut self, nodes: &[Node]) -> Result<TokenStream2, MacroError> {
        let mut output = TokenStream2::new();
        for node in nodes {
            output.extend(self.expand_node(node)?);
        }
        Ok(output)
    }

    fn expand_node(&mut self, node: &Node) -> Result<TokenStream2, MacroError> {
        match node {
            Node::Static {
                bytes,
                mode,
            } => {
                let literal = Literal::byte_string(bytes);
                Ok(match mode {
                    RenderMode::Source => {
                        let builder = &self.builder;
                        let facade = &self.facade;
                        quote!(#builder.push_source(&(#facade::__private::static_source(#literal)));)
                    }
                    RenderMode::Documentation => {
                        let builder = &self.builder;
                        quote!(#builder.__push_bytes(#literal);)
                    }
                })
            }
            Node::Binding {
                name,
                mode,
                span,
            } => {
                let identifier = Ident::new(name, *span);
                let builder = &self.builder;
                Ok(match mode {
                    RenderMode::Source => quote!(#builder.push(&(#identifier));),
                    RenderMode::Documentation => quote!(#builder.push(&(#identifier));),
                })
            }
            Node::Repeat {
                body,
                separator,
                quantifier,
                span,
                ..
            } => self.expand_repeat(body, separator.as_deref(), *quantifier, *span),
            Node::Documentation {
                body,
                span,
            } => self.expand_documentation(body, *span),
        }
    }

    fn expand_documentation(
        &mut self,
        body: &[Node],
        span: Span,
    ) -> Result<TokenStream2, MacroError> {
        let _ = span;
        let doc_builder = format_ident!("__nwnrs_doc_builder_{}", self.loop_number);
        self.loop_number = self.loop_number.saturating_add(1);
        let outer_builder = self.builder.clone();
        let outer_sink = self.sink;
        self.builder = doc_builder.clone();
        self.sink = Sink::Documentation;
        let body_output = self.expand_nodes(body)?;
        self.builder = outer_builder.clone();
        self.sink = outer_sink;
        let facade = &self.facade;
        Ok(quote! {
            {
                let mut #doc_builder = #facade::__private::NwDocBuilder::new();
                #body_output
                #outer_builder.push_source(&(#doc_builder.finish()));
            }
        })
    }

    fn expand_repeat(
        &mut self,
        body: &[Node],
        separator: Option<&[u8]>,
        quantifier: Quantifier,
        span: Span,
    ) -> Result<TokenStream2, MacroError> {
        let names = repeated_names(body);
        if names.is_empty() {
            return Err(MacroError::new(
                span,
                "nwscript! repetition must contain at least one interpolation",
            ));
        }

        let loop_number = self.loop_number;
        self.loop_number = self.loop_number.saturating_add(1);
        let first = format_ident!("__nwnrs_first_{loop_number}");
        let mut iterator_names = Vec::with_capacity(names.len());
        for (index, name) in names.iter().enumerate() {
            iterator_names.push((
                name.clone(),
                format_ident!("__nwnrs_iter_{loop_number}_{index}"),
            ));
        }

        let mut bind_iterators = TokenStream2::new();
        let (repeat_method, iterator_trait) = match quantifier {
            Quantifier::ZeroOrMore => (
                Ident::new("nwscript_repeat_star", span),
                Ident::new("RepeatStarIteratorExt", span),
            ),
            Quantifier::OneOrMore => (
                Ident::new("nwscript_repeat_plus", span),
                Ident::new("RepeatPlusIteratorExt", span),
            ),
            Quantifier::Optional => (
                Ident::new("nwscript_repeat_optional", span),
                Ident::new("RepeatOptionalIteratorExt", span),
            ),
        };
        let has_iterator = format_ident!("__nwnrs_has_iterator_{loop_number}");
        let facade = &self.facade;
        let scalar_trait = match self.sink {
            Sink::Source => Ident::new("RepeatScalarExt", span),
            Sink::Documentation => Ident::new("RepeatDocScalarExt", span),
        };
        bind_iterators.extend(quote! {
            #[allow(unused_imports)]
            use #facade::__private::repeat_ext::{
                #iterator_trait as _, #scalar_trait as _,
            };
            let #has_iterator = #facade::__private::HasRepeatIterator::<false>;
        });
        for (name, iterator) in &iterator_names {
            let identifier = Ident::new(name, span);
            let iterator_marker =
                format_ident!("__nwnrs_iterator_marker_{loop_number}_{identifier}");
            bind_iterators.extend(quote! {
                let (mut #iterator, #iterator_marker) =
                    (#identifier).#repeat_method();
                let #has_iterator = #has_iterator | #iterator_marker;
            });
        }
        bind_iterators.extend(quote! {
            <_ as #facade::__private::CheckRepeatIterator<true>>::check(#has_iterator);
        });

        let mut next_bindings = TokenStream2::new();
        for (name, iterator) in &iterator_names {
            let identifier = Ident::new(name, span);
            let facade = &self.facade;
            next_bindings.extend(quote! {
                let #identifier = match #iterator.next() {
                    Some(__nwnrs_value) => #facade::__private::RepeatItem(__nwnrs_value),
                    None => break,
                };
            });
        }

        let body_output = self.expand_nodes(body)?;

        let builder = &self.builder;
        let facade = &self.facade;
        let separator_output = separator.map(|bytes| {
            let literal = Literal::byte_string(bytes);
            match self.sink {
                Sink::Source => quote!(
                    if !#first {
                        #builder.push_source(&(#facade::__private::static_source(#literal)));
                    }
                    #first = false;
                ),
                Sink::Documentation => quote!(
                    if !#first {
                        #builder.__push_bytes(#literal);
                    }
                    #first = false;
                ),
            }
        });
        let separator_output = separator_output.unwrap_or_else(|| {
            quote! {
                #first = false;
            }
        });

        let repeat_body = quote! {
            #next_bindings
            #separator_output
            #body_output
        };
        let loop_expression = match quantifier {
            Quantifier::ZeroOrMore | Quantifier::OneOrMore => quote! {
                #bind_iterators
                let mut #first = true;
                loop {
                    #repeat_body
                }
            },
            Quantifier::Optional => quote! {
                #bind_iterators
                let mut #first = true;
                loop {
                    #repeat_body
                    break;
                }
            },
        };
        Ok(loop_expression)
    }
}
