//! Procedural attributes for typed NWScript family declarations.

use quote::ToTokens;
use syn::{
    Attribute, Expr, ExprLit, ExprPath, Field, Fields, FieldsNamed, Item, ItemMod, ItemStruct, Lit,
    Path, Token, Type,
    parse::{Parse, ParseStream, Parser},
    punctuated::Punctuated,
    spanned::Spanned,
};

use crate::{diagnostics::MacroError, expansion::facade_path, prelude::*};

/// Expands `#[nwnrs_event(...)]` on an inline module.
pub(crate) fn expand_event(
    attributes: TokenStream2,
    item: TokenStream2,
) -> Result<TokenStream2, MacroError> {
    let options = EventOptions::parse_tokens(attributes)?;
    let mut module = syn::parse2::<ItemMod>(item).map_err(|error| {
        MacroError::without_span(format!(
            "nwnrs_event must be applied to an inline module: {error}"
        ))
    })?;
    let module_ident = module.ident.clone();
    let (brace, items) = module.content.as_mut().ok_or_else(|| {
        MacroError::new(
            module.ident.span(),
            "nwnrs_event requires an inline module with phase payload structs",
        )
    })?;

    let mut payloads = Vec::new();
    for phase in &options.phases {
        let phase_item = items.iter_mut().find_map(|item| match item {
            Item::Struct(struct_item) if struct_item.ident == *phase => Some(struct_item),
            _ => None,
        });
        let Some(payload) = phase_item else {
            return Err(MacroError::new(
                phase.span(),
                format!("nwnrs_event phase `{phase}` must name a struct in the annotated module"),
            ));
        };
        let descriptor = parse_payload(payload)?;
        strip_field_declaration_attributes(&mut payload.fields);
        payloads.push((phase.clone(), descriptor));
    }

    let facade = facade_path()?;
    validate_event_options(&options)?;
    // Field types are resolved where the payload was declared. The public
    // descriptor lives beside the module, so emitting `<FieldTy as ...>`
    // directly into it would incorrectly require the payload's private
    // imports to also exist in the parent scope. Keep the typed kind proof in
    // hidden module-local arrays and reference those arrays from the outer
    // descriptor.
    let phase_field_idents = payloads
        .iter()
        .map(|(phase, _)| format_ident!("__NWNRS_FIELDS_{phase}"))
        .collect::<Vec<_>>();
    for ((_, payload), fields_ident) in payloads.iter().zip(&phase_field_idents) {
        let fields = field_descriptors(&facade, &payload.fields).collect::<Vec<_>>();
        let field_count = fields.len();
        let field_item = syn::parse2::<Item>(quote! {
            #[doc(hidden)]
            pub(super) static #fields_ident: [#facade::NwFieldDescriptor; #field_count] = [
                #(#fields),*
            ];
        })
        .map_err(|error| {
            MacroError::without_span(format!(
                "could not emit typed event field descriptors: {error}"
            ))
        })?;
        items.push(field_item);
    }
    for (_, payload) in &payloads {
        let payload_ident = format_ident!("{}", payload.name);
        let field_idents = payload
            .fields
            .iter()
            .map(|field| format_ident!("{}", field.rust_name))
            .collect::<Vec<_>>();
        let field_types = payload
            .fields
            .iter()
            .map(|field| &field.rust_ty)
            .collect::<Vec<_>>();
        let encoder = syn::parse2::<Item>(quote! {
            impl<__NwnrsWriter> #facade::NwEventPayload<__NwnrsWriter> for #payload_ident
            where
                __NwnrsWriter: #facade::NwStackWriter,
                #(#field_types: #facade::NwToStack<__NwnrsWriter>,)*
            {
                fn encode_payload(
                    &self,
                    writer: &mut __NwnrsWriter,
                ) -> ::core::result::Result<(), __NwnrsWriter::Error> {
                    #(#facade::NwToStack::write_to(&self.#field_idents, writer)?;)*
                    ::core::result::Result::Ok(())
                }
            }
        })
        .map_err(|error| {
            MacroError::without_span(format!(
                "could not emit typed event payload encoder: {error}"
            ))
        })?;
        items.push(encoder);
    }
    let descriptor_ident = format_ident!("__NWNRS_EVENT_{module_ident}");
    let module_name = string_literal(&module_ident.to_string());
    let family = string_literal(&options.family);
    let domain = string_literal(&options.domain);
    let event = string_literal(&options.event);
    let module_docs = documentation(&module.attrs)?;
    validate_windows1252(&module_docs, "event documentation")?;
    let docs = string_literal(&module_docs);
    let source = source_expression(&facade, options.source.as_ref());
    for (_, payload) in &payloads {
        validate_windows1252(&payload.docs, "event phase documentation")?;
    }
    let event_ident = format_ident!("{}", pascal_case(&module_ident.to_string()));
    let before = payloads
        .iter()
        .find(|(phase, _)| phase == "Before")
        .ok_or_else(|| MacroError::without_span("nwnrs_event requires a Before phase payload"))?;
    let after = payloads
        .iter()
        .find(|(phase, _)| phase == "After")
        .ok_or_else(|| MacroError::without_span("nwnrs_event requires an After phase payload"))?;
    let before_ident = format_ident!("{}", before.1.name);
    let after_ident = format_ident!("{}", after.1.name);
    let before_outcome_kind = options
        .outcome_named("Before")
        .ok_or_else(|| MacroError::without_span("nwnrs_event requires a Before phase outcome"))?;
    let after_outcome_kind = options
        .outcome_named("After")
        .ok_or_else(|| MacroError::without_span("nwnrs_event requires an After phase outcome"))?;
    let before_outcome = outcome_type(&facade, before_outcome_kind);
    let after_outcome = outcome_type(&facade, after_outcome_kind);
    let phase_descriptors = payloads
        .iter()
        .zip(&phase_field_idents)
        .map(|((phase, payload), fields_ident)| {
            let phase_name = string_literal(&phase.to_string());
            let payload_name = string_literal(&payload.name);
            let payload_docs = string_literal(&payload.docs);
            let outcome = options.outcome_for(phase).ok_or_else(|| {
                MacroError::new(
                    phase.span(),
                    format!("event phase `{phase}` is missing an outcome"),
                )
            })?;
            let outcome = outcome_kind_expression(&facade, outcome);
            Ok(quote! {
                #facade::NwEventPhaseDescriptor {
                    name: #phase_name,
                    payload_name: #payload_name,
                    docs: #payload_docs,
                    outcome: #outcome,
                    fields: &#module_ident::#fields_ident,
                }
            })
        })
        .collect::<Result<Vec<_>, MacroError>>()?;

    // Keep the module's original visibility and contents intact, while making
    // the registry symbol public so a build-time sibling module can collect it
    // by name without relying on a proc-macro-specific inventory mechanism.
    let _ = brace;
    Ok(quote! {
        #module

        #[doc(hidden)]
        pub struct #event_ident;

        #[doc(hidden)]
        impl #facade::NwDeclarationSealed for #event_ident {}
        #[doc(hidden)]
        impl #facade::NwDeclarationSealed for #module_ident::#before_ident {}
        #[doc(hidden)]
        impl #facade::NwDeclarationSealed for #module_ident::#after_ident {}

        #[doc(hidden)]
        impl #facade::NwEventDefinition for #event_ident {
            type Before = #module_ident::#before_ident;
            type After = #module_ident::#after_ident;

            const DESCRIPTOR: &'static #facade::NwEventDescriptor = &#descriptor_ident;
        }

        #[doc(hidden)]
        impl #facade::NwEventPhase<#event_ident> for #module_ident::#before_ident {
            type Outcome = #before_outcome;
            const PHASE: #facade::NwPhase = #facade::NwPhase::Before;
        }

        #[doc(hidden)]
        impl #facade::NwEventPhase<#event_ident> for #module_ident::#after_ident {
            type Outcome = #after_outcome;
            const PHASE: #facade::NwPhase = #facade::NwPhase::After;
        }

        #[doc(hidden)]
        #[allow(non_upper_case_globals)]
        pub static #descriptor_ident: #facade::NwEventDescriptor = #facade::NwEventDescriptor {
            module: #module_name,
            family: #family,
            domain: #domain,
            event: #event,
            docs: #docs,
            source: #source,
            phases: &[#(#phase_descriptors),*],
        };
    })
}

fn pascal_case(value: &str) -> String {
    value
        .split('_')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut characters = part.chars();
            let mut output = String::new();
            if let Some(first) = characters.next() {
                output.push(first.to_ascii_uppercase());
            }
            output.extend(characters);
            output
        })
        .collect()
}

/// Expands `#[nwnrs_operation(...)]` on a named-field struct.
pub(crate) fn expand_operation(
    attributes: TokenStream2,
    item: TokenStream2,
) -> Result<TokenStream2, MacroError> {
    let options = OperationOptions::parse_tokens(attributes)?;
    let mut operation = syn::parse2::<ItemStruct>(item).map_err(|error| {
        MacroError::without_span(format!(
            "nwnrs_operation must be applied to a named-field struct: {error}"
        ))
    })?;
    let Fields::Named(fields) = &mut operation.fields else {
        return Err(MacroError::new(
            operation.ident.span(),
            "nwnrs_operation requires a named-field struct",
        ));
    };
    let parsed_fields = parse_fields(fields)?;
    validate_operation_fields(&parsed_fields)?;
    strip_field_declaration_attributes(&mut operation.fields);

    let facade = facade_path()?;
    validate_operation_options(&options)?;
    let operation_docs = documentation(&operation.attrs)?;
    validate_windows1252(&operation_docs, "operation documentation")?;
    let descriptor_ident = format_ident!("__NWNRS_OPERATION_{}", operation.ident);
    let rust_name = string_literal(&operation.ident.to_string());
    let family = string_literal(&options.family);
    let domain = string_literal(&options.domain);
    let name = string_literal(&options.name);
    let dispatch = string_literal(&options.dispatch);
    let return_type = string_literal(&options.return_type);
    let response_type = &options.response_type;
    let response_policy = match options.response_policy {
        ResponsePolicy::Direct => quote!(#facade::NwDirectResponse),
        ResponsePolicy::NoOutput => quote!(#facade::NwNoOutput),
        ResponsePolicy::MissingDefault => quote!(#facade::NwMissingDefault),
        ResponsePolicy::MissingMinusOne => quote!(#facade::NwMissingMinusOne),
    };
    let return_kind = value_kind_expression(&facade, &options.return_type).ok_or_else(|| {
        MacroError::without_span(format!(
            "unsupported NWScript operation return type `{}`",
            options.return_type
        ))
    })?;
    let docs = string_literal(&operation_docs);
    let source = source_expression(&facade, options.source.as_ref());
    let fields = field_descriptors(&facade, &parsed_fields);
    let operation_ident = operation.ident.clone();
    let field_idents = parsed_fields
        .iter()
        .map(|field| format_ident!("{}", field.rust_name))
        .collect::<Vec<_>>();
    let field_names = parsed_fields
        .iter()
        .map(|field| string_literal(&field.nwscript_name))
        .collect::<Vec<_>>();
    let field_types = parsed_fields
        .iter()
        .map(|field| &field.rust_ty)
        .collect::<Vec<_>>();

    Ok(quote! {
        #operation

        #[doc(hidden)]
        impl<__NwnrsReader> #facade::NwOperationRequest<__NwnrsReader> for #operation_ident
        where
            __NwnrsReader: #facade::NwStackReader,
            #(#field_types: #facade::NwFromStack<__NwnrsReader>,)*
        {
            fn decode_request(
                reader: &mut __NwnrsReader,
            ) -> ::core::result::Result<Self, __NwnrsReader::Error> {
                #(let #field_idents = #facade::NwFromStack::read_from(reader, #field_names)?;)*
                reader.finish(#rust_name)?;
                ::core::result::Result::Ok(Self { #(#field_idents),* })
            }
        }

        #[doc(hidden)]
        impl #facade::NwDeclarationSealed for #operation_ident {}

        #[doc(hidden)]
        impl #facade::NwOperationDefinition for #operation_ident {
            type Response = #response_type;
            type ResponsePolicy = #response_policy;

            const DESCRIPTOR: &'static #facade::NwOperationDescriptor = &#descriptor_ident;
        }

        #[doc(hidden)]
        #[allow(non_upper_case_globals)]
        pub static #descriptor_ident: #facade::NwOperationDescriptor = #facade::NwOperationDescriptor {
            rust_name: #rust_name,
            family: #family,
            domain: #domain,
            name: #name,
            dispatch: #dispatch,
            return_type: #return_type,
            return_kind: #return_kind,
            docs: #docs,
            source: #source,
            fields: &[#(#fields),*],
        };
    })
}

#[derive(Debug, Clone)]
struct EventOptions {
    family:   String,
    domain:   String,
    event:    String,
    phases:   Vec<Ident>,
    outcomes: Vec<PhaseOutcome>,
    source:   Option<SourceOption>,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum EventOutcome {
    Observe,
    ContinueOrCancel,
    AcceptOrReject,
}

#[derive(Debug, Clone)]
struct PhaseOutcome {
    phase:   Ident,
    outcome: EventOutcome,
}

#[derive(Clone)]
struct OperationOptions {
    family:          String,
    domain:          String,
    name:            String,
    dispatch:        String,
    return_type:     String,
    response_type:   Type,
    response_policy: ResponsePolicy,
    source:          Option<SourceOption>,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum ResponsePolicy {
    Direct,
    NoOutput,
    MissingDefault,
    MissingMinusOne,
}

#[derive(Debug, Clone)]
struct SourceOption {
    file:   String,
    line:   Option<u32>,
    column: Option<u32>,
}

#[derive(Clone)]
struct PayloadDescriptor {
    name:   String,
    docs:   String,
    fields: Vec<FieldDescriptor>,
}

#[derive(Clone)]
struct FieldDescriptor {
    rust_name:     String,
    nwscript_name: String,
    rust_type:     String,
    rust_ty:       syn::Type,
    docs:          String,
    default:       Option<String>,
}

impl EventOptions {
    fn parse_tokens(tokens: TokenStream2) -> Result<Self, MacroError> {
        let entries = parse_meta_entries(tokens)?;
        let mut family = None;
        let mut domain = None;
        let mut event = None;
        let mut phases = None;
        let mut outcomes = None;
        let mut source = None;
        for entry in entries {
            match entry {
                entry if entry.key == "family" && entry.value.is_some() => {
                    set_once(
                        &mut family,
                        path_or_string(entry.value.as_ref(), "family", entry.span)?,
                        "family",
                    )?;
                }
                entry if entry.key == "domain" && entry.value.is_some() => {
                    set_once(
                        &mut domain,
                        boundary_identifier(entry.value.as_ref(), "domain", entry.span)?,
                        "domain",
                    )?;
                }
                entry if entry.key == "event" && entry.value.is_some() => {
                    set_once(
                        &mut event,
                        boundary_identifier(entry.value.as_ref(), "event", entry.span)?,
                        "event",
                    )?;
                }
                entry if entry.key == "phases" && entry.list.is_some() => {
                    if phases.is_some() {
                        return Err(duplicate_option("phases"));
                    }
                    phases = Some(parse_ident_list(entry.list.as_ref(), "phases", entry.span)?);
                }
                entry if entry.key == "outcomes" && entry.list.is_some() => {
                    if outcomes.is_some() {
                        return Err(duplicate_option("outcomes"));
                    }
                    outcomes = Some(parse_outcome_list(entry.list.as_ref(), entry.span)?);
                }
                entry if entry.key == "cancellable" && entry.list.is_some() => {
                    return Err(MacroError::new(
                        entry.span,
                        "`cancellable(...)` was replaced by typed `outcomes(...)`; use \
                         `outcomes(Before = ContinueOrCancel, ...)`",
                    ));
                }
                entry if entry.key == "source" && entry.value.is_some() => {
                    if source.is_some() {
                        return Err(duplicate_option("source"));
                    }
                    source = Some(parse_source_value(entry.value.as_ref(), entry.span)?);
                }
                entry if entry.key == "source" && entry.list.is_some() => {
                    if source.is_some() {
                        return Err(duplicate_option("source"));
                    }
                    source = Some(parse_source_list(entry.list.as_ref(), entry.span)?);
                }
                other => return Err(unknown_option(&other, "nwnrs_event")),
            }
        }
        let family = family.ok_or_else(|| missing_option("family"))?;
        let domain = domain.ok_or_else(|| missing_option("domain"))?;
        let event = event.ok_or_else(|| missing_option("event"))?;
        let phases = phases.ok_or_else(|| missing_option("phases(...)"))?;
        let outcomes = outcomes.ok_or_else(|| missing_option("outcomes(...)"))?;
        if phases.is_empty() {
            return Err(MacroError::without_span(
                "nwnrs_event `phases(...)` must contain at least one phase",
            ));
        }
        for outcome in &outcomes {
            if !phases.iter().any(|candidate| candidate == &outcome.phase) {
                return Err(MacroError::new(
                    outcome.phase.span(),
                    format!(
                        "outcome phase `{}` is not listed in `phases(...)`",
                        outcome.phase
                    ),
                ));
            }
        }
        for (index, outcome) in outcomes.iter().enumerate() {
            if outcomes
                .iter()
                .take(index)
                .any(|candidate| candidate.phase == outcome.phase)
            {
                return Err(MacroError::new(
                    outcome.phase.span(),
                    format!(
                        "outcome for phase `{}` was specified more than once",
                        outcome.phase
                    ),
                ));
            }
        }
        for phase in &phases {
            if !outcomes.iter().any(|candidate| candidate.phase == *phase) {
                return Err(MacroError::new(
                    phase.span(),
                    format!("event phase `{phase}` is missing an outcome in `outcomes(...)`"),
                ));
            }
        }
        Ok(Self {
            family,
            domain,
            event,
            phases,
            outcomes,
            source,
        })
    }

    fn outcome_for(&self, phase: &Ident) -> Option<EventOutcome> {
        self.outcomes
            .iter()
            .find(|candidate| candidate.phase == *phase)
            .map(|candidate| candidate.outcome)
    }

    fn outcome_named(&self, phase: &str) -> Option<EventOutcome> {
        self.outcomes
            .iter()
            .find(|candidate| candidate.phase == phase)
            .map(|candidate| candidate.outcome)
    }
}

impl OperationOptions {
    fn parse_tokens(tokens: TokenStream2) -> Result<Self, MacroError> {
        let entries = parse_meta_entries(tokens)?;
        let mut family = None;
        let mut domain = None;
        let mut name = None;
        let mut dispatch = None;
        let mut return_type = None;
        let mut response_type = None;
        let mut missing = None;
        let mut invalid = None;
        let mut source = None;
        let mut operation = None;
        for entry in entries {
            match entry {
                entry if entry.key == "family" && entry.value.is_some() => {
                    set_once(
                        &mut family,
                        path_or_string(entry.value.as_ref(), "family", entry.span)?,
                        "family",
                    )?;
                }
                entry if entry.key == "domain" && entry.value.is_some() => {
                    set_once(
                        &mut domain,
                        boundary_identifier(entry.value.as_ref(), "domain", entry.span)?,
                        "domain",
                    )?;
                }
                entry
                    if (entry.key == "name" || entry.key == "nwscript")
                        && entry.value.is_some() =>
                {
                    set_once(
                        &mut name,
                        string_value(entry.value.as_ref(), "name", entry.span)?,
                        "name",
                    )?;
                }
                entry if entry.key == "operation" && entry.value.is_some() => {
                    set_once(
                        &mut operation,
                        rust_identifier(entry.value.as_ref(), "operation", entry.span)?,
                        "operation",
                    )?;
                }
                entry if entry.key == "dispatch" && entry.value.is_some() => {
                    set_once(
                        &mut dispatch,
                        string_value(entry.value.as_ref(), "dispatch", entry.span)?,
                        "dispatch",
                    )?;
                }
                entry if entry.key == "response" && entry.list.is_some() => {
                    if response_type.is_some() {
                        return Err(duplicate_option("response"));
                    }
                    let Some(response_tokens) = entry.list.as_ref() else {
                        return Err(unknown_option(&entry, "nwnrs_operation"));
                    };
                    response_type = Some(syn::parse2::<Type>(response_tokens.clone()).map_err(
                        |error| {
                            MacroError::new(
                                entry.span,
                                format!(
                                    "nwnrs_operation response(...) must contain one Rust type: \
                                     {error}"
                                ),
                            )
                        },
                    )?);
                }
                entry if entry.key == "missing" && entry.value.is_some() => {
                    set_once(
                        &mut missing,
                        rust_identifier(entry.value.as_ref(), "missing policy", entry.span)?,
                        "missing",
                    )?;
                }
                entry if entry.key == "invalid" && entry.value.is_some() => {
                    set_once(
                        &mut invalid,
                        rust_identifier(entry.value.as_ref(), "invalid-object policy", entry.span)?,
                        "invalid",
                    )?;
                }
                entry
                    if (entry.key == "return" || entry.key == "return_type")
                        && entry.value.is_some() =>
                {
                    set_once(
                        &mut return_type,
                        path_or_string(entry.value.as_ref(), "return type", entry.span)?,
                        "return",
                    )?;
                }
                entry if entry.key == "source" && entry.value.is_some() => {
                    if source.is_some() {
                        return Err(duplicate_option("source"));
                    }
                    source = Some(parse_source_value(entry.value.as_ref(), entry.span)?);
                }
                entry if entry.key == "source" && entry.list.is_some() => {
                    if source.is_some() {
                        return Err(duplicate_option("source"));
                    }
                    source = Some(parse_source_list(entry.list.as_ref(), entry.span)?);
                }
                other => return Err(unknown_option(&other, "nwnrs_operation")),
            }
        }
        let family = family.ok_or_else(|| missing_option("family"))?;
        let domain = domain.ok_or_else(|| missing_option("domain"))?;
        if operation.is_some() && (name.is_some() || dispatch.is_some()) {
            return Err(MacroError::without_span(
                "`operation` derives `name` and `dispatch` and cannot be combined with either",
            ));
        }
        let (name, dispatch) = if let Some(operation) = operation {
            let family_name = family.rsplit("::").next().unwrap_or(&family);
            (
                format!("NWNRS_{family_name}{operation}"),
                format!("{family_name}.{domain}.{operation}"),
            )
        } else {
            (
                name.ok_or_else(|| missing_option("name or operation"))?,
                dispatch.ok_or_else(|| missing_option("dispatch or operation"))?,
            )
        };
        let return_type = return_type.ok_or_else(|| missing_option("return"))?;
        let is_void = matches!(return_type.as_str(), "void" | "NwVoid");
        let response_type = match response_type {
            Some(response) => response,
            None if is_void => syn::parse_quote!(()),
            None => return Err(missing_option("response(...)")),
        };
        let response_is_option = match &response_type {
            Type::Path(path) => path
                .path
                .segments
                .last()
                .is_some_and(|segment| segment.ident == "Option"),
            _ => false,
        };
        if response_is_option && missing.is_none() {
            return Err(MacroError::without_span(
                "response(Option<T>) requires an explicit missing = Default or missing = MinusOne \
                 policy",
            ));
        }
        let response_policy = match (missing.as_deref(), invalid.as_deref(), is_void) {
            (Some("Default"), None, false) if response_is_option => ResponsePolicy::MissingDefault,
            (Some("MinusOne"), None, false) if response_is_option => {
                ResponsePolicy::MissingMinusOne
            }
            (None, Some("NoOp"), true) => ResponsePolicy::NoOutput,
            (None, None, true) => ResponsePolicy::NoOutput,
            (None, None, false) => ResponsePolicy::Direct,
            (Some(policy), _, _) if !matches!(policy, "Default" | "MinusOne") => {
                return Err(MacroError::without_span(format!(
                    "unsupported missing-value policy `{policy}`; expected Default or MinusOne"
                )))
            }
            (_, Some(policy), _) if policy != "NoOp" => {
                return Err(MacroError::without_span(format!(
                    "unsupported invalid-object policy `{policy}`; expected NoOp"
                )))
            }
            (Some(_), _, _) if !response_is_option => {
                return Err(MacroError::without_span(
                    "a missing-value policy requires response(Option<T>)",
                ))
            }
            (_, Some(_), false) => {
                return Err(MacroError::without_span(
                    "invalid = NoOp is valid only for void NWScript operations",
                ))
            }
            (Some(_), Some(_), _) => {
                return Err(MacroError::without_span(
                    "missing-value and invalid-object policies cannot be combined",
                ))
            }
            _ => {
                return Err(MacroError::without_span(
                    "operation response policy is incompatible with its return and response types",
                ))
            }
        };
        Ok(Self {
            family,
            domain,
            name,
            dispatch,
            return_type,
            response_type,
            response_policy,
            source,
        })
    }
}

#[derive(Clone)]
struct DeclarationEntry {
    key:   String,
    value: Option<Expr>,
    list:  Option<TokenStream2>,
    span:  Span,
}

impl Parse for DeclarationEntry {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let (key, span) = if input.peek(Token![return]) {
            let token = input.parse::<Token![return]>()?;
            ("return".to_string(), token.span)
        } else {
            let identifier = input.parse::<Ident>()?;
            (identifier.to_string(), identifier.span())
        };
        if input.peek(Token![=]) {
            input.parse::<Token![=]>()?;
            return Ok(Self {
                key,
                value: Some(input.parse()?),
                list: None,
                span,
            });
        }
        if input.peek(syn::token::Paren) {
            let content;
            syn::parenthesized!(content in input);
            return Ok(Self {
                key,
                value: None,
                list: Some(content.parse()?),
                span,
            });
        }
        Ok(Self {
            key,
            value: None,
            list: None,
            span,
        })
    }
}

fn parse_meta_entries(tokens: TokenStream2) -> Result<Vec<DeclarationEntry>, MacroError> {
    Punctuated::<DeclarationEntry, syn::Token![,]>::parse_terminated
        .parse2(tokens)
        .map(|entries| entries.into_iter().collect())
        .map_err(|error| {
            MacroError::without_span(format!("invalid declaration attributes: {error}"))
        })
}

fn parse_ident_list(
    tokens: Option<&TokenStream2>,
    name: &str,
    span: Span,
) -> Result<Vec<Ident>, MacroError> {
    let Some(tokens) = tokens else {
        return Err(MacroError::new(
            span,
            format!("`{name}(...)` requires entries"),
        ));
    };
    Punctuated::<Path, syn::Token![,]>::parse_terminated
        .parse2(tokens.clone())
        .map_err(|error| MacroError::new(span, format!("invalid `{name}(...)`: {error}")))
        .and_then(|paths| {
            let mut idents = Vec::new();
            for path in paths {
                let Some(ident) = path.get_ident() else {
                    return Err(MacroError::new(
                        path.span(),
                        format!("`{name}(...)` entries must be identifiers"),
                    ));
                };
                idents.push(ident.clone());
            }
            Ok(idents)
        })
}

#[derive(Clone)]
struct OutcomeAssignment {
    phase:   Ident,
    outcome: Ident,
}

impl Parse for OutcomeAssignment {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let phase = input.parse::<Ident>()?;
        input.parse::<Token![=]>()?;
        let outcome = input.parse::<Ident>()?;
        Ok(Self {
            phase,
            outcome,
        })
    }
}

fn parse_outcome_list(
    tokens: Option<&TokenStream2>,
    span: Span,
) -> Result<Vec<PhaseOutcome>, MacroError> {
    let Some(tokens) = tokens else {
        return Err(MacroError::new(span, "`outcomes(...)` requires entries"));
    };
    let assignments = Punctuated::<OutcomeAssignment, syn::Token![,]>::parse_terminated
        .parse2(tokens.clone())
        .map_err(|error| MacroError::new(span, format!("invalid `outcomes(...)`: {error}")))?;
    if assignments.is_empty() {
        return Err(MacroError::new(
            span,
            "`outcomes(...)` must contain at least one phase assignment",
        ));
    }
    assignments
        .into_iter()
        .map(|assignment| {
            let outcome = match assignment.outcome.to_string().as_str() {
                "Observe" => EventOutcome::Observe,
                "ContinueOrCancel" => EventOutcome::ContinueOrCancel,
                "AcceptOrReject" => EventOutcome::AcceptOrReject,
                _ => {
                    return Err(MacroError::new(
                        assignment.outcome.span(),
                        format!(
                            "unsupported event outcome `{}`; expected Observe, ContinueOrCancel, \
                             or AcceptOrReject",
                            assignment.outcome
                        ),
                    ));
                }
            };
            Ok(PhaseOutcome {
                phase: assignment.phase,
                outcome,
            })
        })
        .collect()
}

fn parse_source_value(value: Option<&Expr>, span: Span) -> Result<SourceOption, MacroError> {
    let value = value.map(ungroup_expression);
    let Some(Expr::Lit(ExprLit {
        lit: Lit::Str(literal),
        ..
    })) = value
    else {
        return Err(MacroError::new(
            span,
            "`source = ...` requires a string literal",
        ));
    };
    Ok(SourceOption {
        file:   literal.value(),
        line:   None,
        column: None,
    })
}

fn parse_source_list(
    tokens: Option<&TokenStream2>,
    span: Span,
) -> Result<SourceOption, MacroError> {
    let Some(tokens) = tokens else {
        return Err(MacroError::new(span, "`source(...)` requires options"));
    };
    let entries = parse_meta_entries(tokens.clone())?;
    let mut file = None;
    let mut line = None;
    let mut column = None;
    for entry in entries {
        if entry.key == "file" && entry.value.is_some() {
            set_once(
                &mut file,
                string_value(entry.value.as_ref(), "source file", entry.span)?,
                "file",
            )?;
        } else if entry.key == "line" && entry.value.is_some() {
            set_once(
                &mut line,
                u32_value(entry.value.as_ref(), "source line", entry.span)?,
                "line",
            )?;
        } else if entry.key == "column" && entry.value.is_some() {
            set_once(
                &mut column,
                u32_value(entry.value.as_ref(), "source column", entry.span)?,
                "column",
            )?;
        } else {
            return Err(unknown_option(&entry, "source"));
        }
    }
    Ok(SourceOption {
        file: file.ok_or_else(|| missing_option("source(file = ... )"))?,
        line,
        column,
    })
}

fn parse_payload(payload: &ItemStruct) -> Result<PayloadDescriptor, MacroError> {
    let Fields::Named(fields) = &payload.fields else {
        return Err(MacroError::new(
            payload.ident.span(),
            "event phase payloads must be named-field structs",
        ));
    };
    Ok(PayloadDescriptor {
        name:   payload.ident.to_string(),
        docs:   documentation(&payload.attrs)?,
        fields: parse_fields(fields)?,
    })
}

fn parse_fields(fields: &FieldsNamed) -> Result<Vec<FieldDescriptor>, MacroError> {
    fields
        .named
        .iter()
        .map(parse_field)
        .collect::<Result<Vec<_>, _>>()
}

fn parse_field(field: &Field) -> Result<FieldDescriptor, MacroError> {
    let Some(identifier) = &field.ident else {
        return Err(MacroError::new(
            field.ty.span(),
            "declaration fields must have identifiers",
        ));
    };
    let helper = parse_field_options(&field.attrs)?;
    let nwscript_name = helper.name.unwrap_or_else(|| identifier.to_string());
    validate_identifier(&nwscript_name, "field NWScript name")?;
    let rust_type = field.ty.to_token_stream().to_string();
    validate_windows1252(&rust_type, "field type")?;
    if let Some(default) = &helper.default {
        validate_windows1252(default, "field default")?;
    }
    let docs = documentation(&field.attrs)?;
    validate_windows1252(&docs, "field documentation")?;
    Ok(FieldDescriptor {
        rust_name: identifier.to_string(),
        nwscript_name,
        rust_type,
        rust_ty: field.ty.clone(),
        docs,
        default: helper.default,
    })
}

#[derive(Debug, Default)]
struct FieldOptions {
    name:    Option<String>,
    default: Option<String>,
}

fn parse_field_options(attributes: &[Attribute]) -> Result<FieldOptions, MacroError> {
    let mut options = FieldOptions::default();
    for attribute in attributes {
        if !(attribute.path().is_ident("nwnrs") || attribute.path().is_ident("nwnrs_field")) {
            continue;
        }
        let entries = match &attribute.meta {
            syn::Meta::List(list) => parse_meta_entries(list.tokens.clone())?,
            _ => {
                return Err(MacroError::new(
                    attribute.span(),
                    "field declaration attributes require `#[nwnrs(...)]`",
                ));
            }
        };
        for entry in entries {
            if (entry.key == "name" || entry.key == "nwscript") && entry.value.is_some() {
                set_once(
                    &mut options.name,
                    string_value(entry.value.as_ref(), "field name", entry.span)?,
                    "name",
                )?;
            } else if entry.key == "default" && entry.value.is_some() {
                set_once(
                    &mut options.default,
                    expression_value(entry.value.as_ref(), "field default", entry.span)?,
                    "default",
                )?;
            } else {
                return Err(unknown_option(&entry, "field declaration"));
            }
        }
    }
    Ok(options)
}

fn strip_field_declaration_attributes(fields: &mut Fields) {
    let Fields::Named(fields) = fields else {
        return;
    };
    for field in &mut fields.named {
        field.attrs.retain(|attribute| {
            !(attribute.path().is_ident("nwnrs") || attribute.path().is_ident("nwnrs_field"))
        });
    }
}

fn field_descriptors<'a>(
    facade: &'a TokenStream2,
    fields: &'a [FieldDescriptor],
) -> impl Iterator<Item = TokenStream2> + 'a {
    fields.iter().map(move |field| {
        let rust_name = string_literal(&field.rust_name);
        let nwscript_name = string_literal(&field.nwscript_name);
        let rust_type = string_literal(&field.rust_type);
        let rust_ty = &field.rust_ty;
        let docs = string_literal(&field.docs);
        let default = field.default.as_ref().map_or_else(
            || quote!(None),
            |value| {
                let value = string_literal(value);
                quote!(Some(#value))
            },
        );
        quote! {
            #facade::NwFieldDescriptor {
                rust_name: #rust_name,
                nwscript_name: #nwscript_name,
                rust_type: #rust_type,
                kind: <#rust_ty as #facade::NwValueType>::NW_VALUE_KIND,
                docs: #docs,
                default: #default,
            }
        }
    })
}

fn source_expression(facade: &TokenStream2, source: Option<&SourceOption>) -> TokenStream2 {
    let Some(source) = source else {
        return quote!(None);
    };
    let file = string_literal(&source.file);
    let line = source.line.unwrap_or(0);
    let column = source.column.unwrap_or(0);
    quote!(Some(#facade::NwSourceMetadata::with_location(#file, #line, #column)))
}

fn documentation(attributes: &[Attribute]) -> Result<String, MacroError> {
    let mut lines = Vec::new();
    for attribute in attributes {
        if !attribute.path().is_ident("doc") {
            continue;
        }
        let syn::Meta::NameValue(value) = &attribute.meta else {
            continue;
        };
        let Expr::Lit(ExprLit {
            lit: Lit::Str(literal),
            ..
        }) = &value.value
        else {
            return Err(MacroError::new(
                attribute.span(),
                "documentation attributes must contain string literals",
            ));
        };
        let value = literal.value();
        lines.push(value.strip_prefix(' ').unwrap_or(&value).to_owned());
    }
    Ok(lines.join("\n"))
}

fn path_or_string(value: Option<&Expr>, label: &str, span: Span) -> Result<String, MacroError> {
    let Some(value) = value.map(ungroup_expression) else {
        return Err(MacroError::new(
            span,
            format!("`{label} = ...` requires an identifier/path or string literal"),
        ));
    };
    match value {
        Expr::Path(ExprPath {
            path, ..
        }) => Ok(compact_token_text(&path.to_token_stream().to_string())),
        Expr::Lit(ExprLit {
            lit: Lit::Str(literal),
            ..
        }) => Ok(literal.value()),
        _ => Err(MacroError::new(
            span,
            format!("`{label} = ...` requires an identifier/path or string literal"),
        )),
    }
}

fn string_value(value: Option<&Expr>, label: &str, span: Span) -> Result<String, MacroError> {
    let value = value.map(ungroup_expression);
    let Some(Expr::Lit(ExprLit {
        lit: Lit::Str(literal),
        ..
    })) = value
    else {
        return Err(MacroError::new(
            span,
            format!("`{label} = ...` requires a string literal"),
        ));
    };
    Ok(literal.value())
}

fn rust_identifier(value: Option<&Expr>, label: &str, span: Span) -> Result<String, MacroError> {
    let value = value.map(ungroup_expression);
    let Some(Expr::Path(ExprPath {
        path, ..
    })) = value
    else {
        return Err(MacroError::new(
            span,
            format!("`{label} = ...` requires an identifier"),
        ));
    };
    let Some(identifier) = path.get_ident() else {
        return Err(MacroError::new(
            span,
            format!("`{label} = ...` requires an unqualified identifier"),
        ));
    };
    Ok(identifier.to_string())
}

fn boundary_identifier(
    value: Option<&Expr>,
    label: &str,
    span: Span,
) -> Result<String, MacroError> {
    let value = value.map(ungroup_expression);
    match value {
        // Preserve the original literal form for source compatibility. New
        // declarations use Rust identifiers and receive a deterministic
        // snake-case boundary spelling.
        Some(Expr::Lit(ExprLit {
            lit: Lit::Str(literal),
            ..
        })) => Ok(literal.value()),
        Some(Expr::Path(ExprPath {
            path, ..
        })) => {
            let Some(identifier) = path.get_ident() else {
                return Err(MacroError::new(
                    span,
                    format!("`{label} = ...` requires an unqualified identifier"),
                ));
            };
            Ok(identifier_to_snake_case(&identifier.to_string()))
        }
        _ => Err(MacroError::new(
            span,
            format!("`{label} = ...` requires an identifier or string literal"),
        )),
    }
}

fn identifier_to_snake_case(value: &str) -> String {
    let characters = value.chars().collect::<Vec<_>>();
    let mut result = String::with_capacity(value.len());
    for (index, character) in characters.iter().copied().enumerate() {
        if character.is_ascii_uppercase() {
            let previous = index.checked_sub(1).and_then(|index| characters.get(index));
            let previous_is_lower_or_digit = previous.is_some_and(|character| {
                character.is_ascii_lowercase() || character.is_ascii_digit()
            });
            let acronym_boundary = previous.is_some_and(char::is_ascii_uppercase)
                && characters
                    .get(index + 1)
                    .is_some_and(char::is_ascii_lowercase);
            if previous_is_lower_or_digit || acronym_boundary {
                result.push('_');
            }
            result.push(character.to_ascii_lowercase());
        } else {
            result.push(character);
        }
    }
    result
}

fn outcome_type(facade: &TokenStream2, outcome: EventOutcome) -> TokenStream2 {
    match outcome {
        EventOutcome::Observe => quote!(#facade::NwObserve),
        EventOutcome::ContinueOrCancel => quote!(#facade::NwContinueOrCancel),
        EventOutcome::AcceptOrReject => quote!(#facade::NwAcceptOrReject),
    }
}

fn outcome_kind_expression(facade: &TokenStream2, outcome: EventOutcome) -> TokenStream2 {
    let variant = match outcome {
        EventOutcome::Observe => quote!(Observe),
        EventOutcome::ContinueOrCancel => quote!(ContinueOrCancel),
        EventOutcome::AcceptOrReject => quote!(AcceptOrReject),
    };
    quote!(#facade::NwEventOutcomeKind::#variant)
}

fn value_kind_expression(facade: &TokenStream2, value: &str) -> Option<TokenStream2> {
    let value = value.rsplit("::").next().unwrap_or(value);
    let variant = match value {
        "void" | "NwVoid" => quote!(Void),
        "int" | "NwInt" => quote!(Int),
        "float" | "NwFloat" => quote!(Float),
        "string" | "NwString" => quote!(String),
        "object" | "NwObject" => quote!(Object),
        "vector" | "NwVector" => quote!(Vector),
        "location" | "NwLocation" => quote!(Location),
        _ => return None,
    };
    Some(quote!(#facade::NwValueKind::#variant))
}

fn expression_value(value: Option<&Expr>, label: &str, span: Span) -> Result<String, MacroError> {
    let Some(value) = value.map(ungroup_expression) else {
        return Err(MacroError::new(span, format!("`{label}` cannot be empty")));
    };
    let result = match value {
        Expr::Lit(ExprLit {
            lit: Lit::Str(literal),
            ..
        }) => Ok(literal.value()),
        expression => Ok(expression.to_token_stream().to_string()),
    }?;
    if result.is_empty() {
        return Err(MacroError::new(span, format!("`{label}` cannot be empty")));
    }
    Ok(result)
}

fn u32_value(value: Option<&Expr>, label: &str, span: Span) -> Result<u32, MacroError> {
    let value = value.map(ungroup_expression);
    let Some(Expr::Lit(ExprLit {
        lit: Lit::Int(literal),
        ..
    })) = value
    else {
        return Err(MacroError::new(
            span,
            format!("`{label} = ...` requires an integer literal"),
        ));
    };
    literal
        .base10_parse::<u32>()
        .map_err(|error| MacroError::new(span, format!("invalid `{label}`: {error}")))
}

// `macro_rules!` substitutions are wrapped in an invisible expression group.
// Accept the literal grammar identically whether a declaration attribute is
// written directly or emitted by a small declarative registry macro.
fn ungroup_expression(mut expression: &Expr) -> &Expr {
    loop {
        expression = match expression {
            Expr::Group(group) => &group.expr,
            Expr::Paren(paren) => &paren.expr,
            _ => return expression,
        };
    }
}

fn string_literal(value: &str) -> LitStr {
    LitStr::new(value, Span::call_site())
}

fn set_once<T>(slot: &mut Option<T>, value: T, name: &str) -> Result<(), MacroError> {
    if slot.is_some() {
        return Err(duplicate_option(name));
    }
    *slot = Some(value);
    Ok(())
}

fn duplicate_option(name: &str) -> MacroError {
    MacroError::without_span(format!(
        "declaration option `{name}` was specified more than once"
    ))
}

fn missing_option(name: &str) -> MacroError {
    MacroError::without_span(format!("declaration is missing required option `{name}`"))
}

fn unknown_option(meta: &DeclarationEntry, declaration: &str) -> MacroError {
    MacroError::new(
        meta.span,
        format!("unknown option `{}` in `{declaration}`", meta.key),
    )
}

fn validate_event_options(options: &EventOptions) -> Result<(), MacroError> {
    validate_path_identifiers(&options.family, "event family")?;
    validate_identifier(&options.domain, "event domain")?;
    validate_identifier(&options.event, "event name")?;
    for phase in &options.phases {
        validate_identifier(&phase.to_string(), "event phase")?;
    }
    for assignment in &options.outcomes {
        validate_identifier(&assignment.phase.to_string(), "event outcome phase")?;
    }
    if let Some(source) = &options.source {
        validate_source_file(source)?;
    }
    Ok(())
}

fn validate_operation_options(options: &OperationOptions) -> Result<(), MacroError> {
    validate_path_identifiers(&options.family, "operation family")?;
    validate_identifier(&options.domain, "operation domain")?;
    validate_identifier(&options.name, "operation name")?;
    validate_dispatch(&options.dispatch, "operation dispatch")?;
    validate_windows1252(&options.return_type, "operation return type")?;
    if value_kind_expression(&quote!(crate), &options.return_type).is_none() {
        return Err(MacroError::without_span(format!(
            "unsupported NWScript operation return type `{}`",
            options.return_type
        )));
    }
    if let Some(source) = &options.source {
        validate_source_file(source)?;
    }
    Ok(())
}

fn validate_operation_fields(fields: &[FieldDescriptor]) -> Result<(), MacroError> {
    let mut saw_default = false;
    for field in fields {
        if let Some(default) = &field.default {
            saw_default = true;
            validate_default_expression(default, &field.nwscript_name)?;
        } else if saw_default {
            return Err(MacroError::without_span(format!(
                "operation parameter `{}` follows a parameter with a default but has no default",
                field.nwscript_name
            )));
        }
    }
    Ok(())
}

fn validate_default_expression(value: &str, field: &str) -> Result<(), MacroError> {
    let compact = value
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect::<String>();
    let identifier = valid_identifier(&compact);
    let integer = compact.parse::<i64>().is_ok();
    let float = compact.parse::<f64>().is_ok_and(|number| {
        number.is_finite()
            && (compact.contains('.') || compact.contains('e') || compact.contains('E'))
    });
    let string = compact.len() >= 2 && compact.starts_with('"') && compact.ends_with('"');
    if identifier || integer || float || string {
        return Ok(());
    }
    Err(MacroError::without_span(format!(
        "operation parameter `{field}` has unsupported NWScript default `{value}`"
    )))
}

fn validate_source_file(source: &SourceOption) -> Result<(), MacroError> {
    if source.file.is_empty() {
        return Err(MacroError::without_span(
            "declaration source metadata requires a non-empty file",
        ));
    }
    validate_windows1252(&source.file, "declaration source metadata")
}

fn validate_dispatch(value: &str, label: &str) -> Result<(), MacroError> {
    if value.is_empty() {
        return Err(MacroError::without_span(format!("{label} cannot be empty")));
    }
    for segment in value.split('.') {
        validate_path_identifiers(segment, label)?;
    }
    Ok(())
}

fn validate_path_identifiers(value: &str, label: &str) -> Result<(), MacroError> {
    let value = compact_token_text(value);
    for segment in value.split("::") {
        if segment.is_empty() || !valid_identifier(segment) {
            return Err(MacroError::without_span(format!(
                "{label} `{value}` contains invalid identifier `{segment}`"
            )));
        }
    }
    Ok(())
}

fn validate_identifier(value: &str, label: &str) -> Result<(), MacroError> {
    if !valid_identifier(value) {
        return Err(MacroError::without_span(format!(
            "{label} `{value}` is not a valid NWScript identifier"
        )));
    }
    Ok(())
}

fn valid_identifier(value: &str) -> bool {
    let mut characters = value.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_')
        || !characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
    {
        return false;
    }
    !matches!(
        value,
        "if" | "do"
            | "else"
            | "int"
            | "float"
            | "string"
            | "object"
            | "return"
            | "while"
            | "for"
            | "void"
            | "case"
            | "break"
            | "struct"
            | "action"
            | "switch"
            | "default"
            | "continue"
            | "vector"
            | "const"
    )
}

fn compact_token_text(value: &str) -> String {
    value
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect()
}

fn validate_windows1252(value: &str, label: &str) -> Result<(), MacroError> {
    encode_legacy(LegacyEncoding::Windows1252, value)
        .map(|_| ())
        .map_err(|error| {
            MacroError::without_span(format!(
                "{label} is not representable as Windows-1252: {error}"
            ))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_event_options_and_field_metadata() {
        let options = EventOptions::parse_tokens(quote!(
            family = Creature,
            domain = "ability",
            event = "change",
            phases(Before, After),
            outcomes(Before = ContinueOrCancel, After = Observe),
            source(file = "events.rs", line = 4, column = 2)
        ))
        .expect("options");
        assert_eq!(options.family, "Creature");
        assert_eq!(options.phases.len(), 2);
        assert_eq!(options.outcomes.len(), 2);
        assert!(options.outcomes.first().is_some_and(|outcome| {
            outcome.phase == "Before" && outcome.outcome == EventOutcome::ContinueOrCancel
        }));
        assert_eq!(
            options.source.as_ref().and_then(|source| source.line),
            Some(4)
        );
    }

    #[test]
    fn parses_operation_field_defaults() {
        let source: ItemStruct = syn::parse2(quote! {
            /// operation docs
            struct Set {
                /// object docs
                #[nwnrs(name = "target")]
                target: NwObject,
                #[nwnrs(name = "oObject", default = "OBJECT_INVALID")]
                object: NwObject,
            }
        })
        .expect("struct");
        let Fields::Named(fields) = source.fields else {
            panic!("named fields")
        };
        let fields = parse_fields(&fields).expect("fields");
        assert!(
            fields
                .first()
                .is_some_and(|field| field.nwscript_name == "target")
        );
        assert!(
            fields
                .get(1)
                .is_some_and(|field| field.default.as_deref() == Some("OBJECT_INVALID"))
        );
    }

    #[test]
    fn accepts_keyword_return_as_an_operation_option() {
        let options = OperationOptions::parse_tokens(quote!(
            family = Creature,
            domain = Ability,
            name = "GetBaseAbility",
            dispatch = "Creature.GetBaseAbility",
            return = NwInt,
            response(i32)
        ))
        .expect("options");
        assert_eq!(options.return_type, "NwInt");
    }

    #[test]
    fn rejects_an_outcome_phase_outside_the_phase_list() {
        let error = EventOptions::parse_tokens(quote!(
            family = Creature,
            domain = "ability",
            event = "change",
            phases(Before),
            outcomes(Before = Observe, After = ContinueOrCancel)
        ))
        .expect_err("invalid outcome phase");
        assert!(error.message.contains("not listed"));
    }

    #[test]
    fn rejects_duplicate_outcome_assignments() {
        let error = EventOptions::parse_tokens(quote!(
            family = Creature,
            domain = "ability",
            event = "change",
            phases(Before, After),
            outcomes(Before = Observe, Before = ContinueOrCancel, After = Observe)
        ))
        .expect_err("duplicate outcome phase");
        assert!(error.message.contains("specified more than once"));
    }

    #[test]
    fn rejects_missing_phase_outcomes() {
        let error = EventOptions::parse_tokens(quote!(
            family = Creature,
            domain = "ability",
            event = "change",
            phases(Before, After),
            outcomes(Before = Observe)
        ))
        .expect_err("missing outcome");
        assert!(error.message.contains("missing an outcome"));
    }

    #[test]
    fn rejects_unsupported_event_outcomes() {
        let error = EventOptions::parse_tokens(quote!(
            family = Creature,
            domain = "ability",
            event = "change",
            phases(Before, After),
            outcomes(Before = Maybe, After = Observe)
        ))
        .expect_err("unsupported outcome");
        assert!(error.message.contains("unsupported event outcome"));
    }

    #[test]
    fn rejects_missing_event_phases() {
        let error = EventOptions::parse_tokens(quote!(
            family = Creature,
            domain = "ability",
            event = "change"
        ))
        .expect_err("missing phases");
        assert!(error.message.contains("phases"));
    }
}
