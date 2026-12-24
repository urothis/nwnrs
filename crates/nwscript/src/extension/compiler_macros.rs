use super::{
    BangMacro, MacroContext, MacroExpansionError, MacroInvocation, MacroOutput, MacroRegistry,
    NwTokenGroup, NwTokenStream, NwTokenTree, register_compiler_macros,
};
use crate::compiler::lex_text;

/// Builds the registry of compiler-provided extension macros.
pub fn default_macro_registry() -> Result<MacroRegistry, MacroExpansionError> {
    let mut registry = MacroRegistry::new();
    register_compiler_macros(&mut registry)?;
    registry.register_path("nwnrs::event", EventSchemaMacro)?;
    Ok(registry)
}

#[derive(Clone, Copy)]
struct EventSchemaMacro;

#[derive(Debug)]
struct SchemaPhase {
    phase:       String,
    event_type:  String,
    fields:      Vec<(String, String)>,
    cancellable: bool,
}

#[derive(Debug)]
struct EventSchema {
    phases: Vec<SchemaPhase>,
}

impl BangMacro for EventSchemaMacro {
    fn expand(
        &self,
        invocation: &MacroInvocation,
        _context: MacroContext<'_>,
    ) -> Result<MacroOutput, MacroExpansionError> {
        let schema = parse_event_schema(invocation)?;
        if schema.phases.is_empty() {
            return Err(MacroExpansionError::new(
                invocation.span,
                "event schema has no phases",
            ));
        }
        let mut source = String::new();
        for phase in schema.phases {
            render_event_phase(
                &mut source,
                &phase.event_type,
                phase
                    .fields
                    .iter()
                    .map(|(field_type, field_name)| (field_type.as_str(), field_name.as_str())),
                "GetCurrentEventData",
                invocation,
            )?;
            let _ = (&phase.phase, phase.cancellable);
        }
        let tokens = lex_text(invocation.span.source_id, &source)
            .map_err(|error| MacroExpansionError::new(error.span, error.to_string()))?;
        Ok(MacroOutput::expanded(NwTokenStream::from_tokens(&tokens)?))
    }
}

fn render_event_phase<'a>(
    source: &mut String,
    event_type: &str,
    fields: impl DoubleEndedIterator<Item = (&'a str, &'a str)> + Clone,
    operation: &str,
    invocation: &MacroInvocation,
) -> Result<(), MacroExpansionError> {
    let storage = format!("_{event_type}Storage");
    let decoder_suffix = event_type.strip_prefix("Nwnrs").unwrap_or(event_type);
    source.push_str(&format!("struct {storage} {{\n"));
    for (field_type, field_name) in fields.clone() {
        source.push_str(&format!("    {field_type} {field_name};\n"));
    }
    source.push_str(&format!("}};\ntype {event_type} = struct {storage};\n"));
    source.push_str(&format!(
        "{event_type} _NWNRS_Decode{decoder_suffix}(_NwnrsEventRoute route) {{\n    {event_type} \
         stEvent;\n    _NWNRS_Call(\"{operation}\");\n"
    ));
    for (field_type, field_name) in fields.rev() {
        let pop = match field_type {
            "int" => "NWNXPopInt()",
            "float" => "NWNXPopFloat()",
            "object" => "NWNXPopObject()",
            "string" => "NWNXPopString()",
            "vector" => "NWNXPopVector()",
            "location" => "NWNXPopLocation()",
            unsupported => {
                return Err(MacroExpansionError::new(
                    invocation.span,
                    format!("unsupported event field type {unsupported:?}"),
                ));
            }
        };
        source.push_str(&format!("    stEvent.{field_name} = {pop};\n"));
    }
    source.push_str("    return stEvent;\n}\n");
    Ok(())
}

fn parse_event_schema(invocation: &MacroInvocation) -> Result<EventSchema, MacroExpansionError> {
    let trees = invocation.input.trees();
    let body_index = trees
        .iter()
        .position(|tree| matches!(tree, NwTokenTree::Group(group) if group.delimiter == super::NwDelimiter::Brace))
        .ok_or_else(|| MacroExpansionError::new(invocation.span, "event schema expected a body"))?;
    if body_index == 0 || body_index + 1 != trees.len() {
        return Err(MacroExpansionError::new(
            invocation.span,
            "event schema expects one `family::event { ... }` declaration",
        ));
    }
    let path = trees.get(..body_index).unwrap_or_default();
    match path {
        [
            NwTokenTree::Token(family),
            NwTokenTree::Token(first_colon),
            NwTokenTree::Token(second_colon),
            NwTokenTree::Token(event),
        ] if family.kind == nwscript::TokenKind::Identifier
            && first_colon.kind == nwscript::TokenKind::Colon
            && second_colon.kind == nwscript::TokenKind::Colon
            && event.kind == nwscript::TokenKind::Identifier => {}
        _ => {
            return Err(MacroExpansionError::new(
                invocation.span,
                "event schema subject must be exactly `family::event`",
            ));
        }
    }
    let body = group(trees.get(body_index), invocation, "event body")?;
    let (_, _, phases) = parse_schema_body(body, invocation)?;
    Ok(EventSchema {
        phases,
    })
}

fn parse_schema_body(
    body: &NwTokenGroup,
    invocation: &MacroInvocation,
) -> Result<(bool, Option<String>, Vec<SchemaPhase>), MacroExpansionError> {
    let trees = body.stream.trees();
    let mut cursor = 0;
    let mut event_script = false;
    let mut event_script_constant = None;
    if token_text(trees.first(), invocation, "event phase")? == "source" {
        let source_kind = token_text(trees.get(1), invocation, "event source kind")?;
        if source_kind != "event_script" {
            return Err(MacroExpansionError::new(
                trees.get(1).map_or(invocation.span, NwTokenTree::span),
                "only `source event_script(EVENT_SCRIPT_...)` is supported",
            ));
        }
        let arguments = group(trees.get(2), invocation, "event source arguments")?;
        let constant = match arguments.stream.trees() {
            [] => None,
            [NwTokenTree::Token(constant)] => Some(constant),
            _ => {
                return Err(MacroExpansionError::new(
                    arguments.span(),
                    "event_script source expects zero or one langspec constant",
                ));
            }
        };
        if let Some(constant) = constant
            && !constant.text.starts_with("EVENT_SCRIPT_")
        {
            return Err(MacroExpansionError::new(
                constant.span,
                "event_script source must use an EVENT_SCRIPT_* constant",
            ));
        }
        if token_text(trees.get(3), invocation, "event source terminator")? != ";" {
            return Err(MacroExpansionError::new(
                trees.get(3).map_or(invocation.span, NwTokenTree::span),
                "event source metadata must end with a semicolon",
            ));
        }
        event_script = true;
        event_script_constant = constant.map(|constant| constant.text.clone());
        cursor = 4;
    }
    let mut phases = Vec::new();
    while cursor < trees.len() {
        let phase = token_text(trees.get(cursor), invocation, "event phase")?.to_owned();
        if phase != "before" && phase != "after" {
            return Err(MacroExpansionError::new(
                trees.get(cursor).map_or(invocation.span, NwTokenTree::span),
                "event phase must be `before` or `after`",
            ));
        }
        if phases
            .iter()
            .any(|existing: &SchemaPhase| existing.phase == phase)
        {
            return Err(MacroExpansionError::new(
                trees.get(cursor).map_or(invocation.span, NwTokenTree::span),
                format!("event schema declares the {phase} phase more than once"),
            ));
        }
        let mut phase_cursor = cursor + 1;
        let cancellable =
            token_text(trees.get(phase_cursor), invocation, "event type")? == "cancellable";
        if cancellable {
            if phase != "before" {
                return Err(MacroExpansionError::new(
                    trees
                        .get(phase_cursor)
                        .map_or(invocation.span, NwTokenTree::span),
                    "only a before phase may be cancellable",
                ));
            }
            phase_cursor += 1;
        }
        let event_type = token_text(trees.get(phase_cursor), invocation, "event type")?.to_owned();
        let fields_group = group(trees.get(phase_cursor + 1), invocation, "event fields")?;
        let fields = fields_group.stream.trees();
        let mut field_cursor = 0;
        let mut parsed_fields = Vec::new();
        while field_cursor < fields.len() {
            let field_type = token_text(fields.get(field_cursor), invocation, "field type")?;
            let field_name = token_text(fields.get(field_cursor + 1), invocation, "field name")?;
            let semicolon =
                token_text(fields.get(field_cursor + 2), invocation, "field terminator")?;
            if semicolon != ";" {
                return Err(MacroExpansionError::new(
                    fields_group.span(),
                    "event fields must end with a semicolon",
                ));
            }
            parsed_fields.push((field_type.to_owned(), field_name.to_owned()));
            field_cursor += 3;
        }
        phases.push(SchemaPhase {
            phase,
            event_type,
            fields: parsed_fields,
            cancellable,
        });
        cursor = phase_cursor + 2;
    }
    Ok((event_script, event_script_constant, phases))
}

fn token_text<'a>(
    tree: Option<&'a NwTokenTree>,
    invocation: &MacroInvocation,
    expected: &str,
) -> Result<&'a str, MacroExpansionError> {
    match tree {
        Some(NwTokenTree::Token(token)) => Ok(&token.text),
        _ => Err(MacroExpansionError::new(
            invocation.span,
            format!("event schema expected {expected}"),
        )),
    }
}

fn group<'a>(
    tree: Option<&'a NwTokenTree>,
    invocation: &MacroInvocation,
    expected: &str,
) -> Result<&'a NwTokenGroup, MacroExpansionError> {
    match tree {
        Some(NwTokenTree::Group(group)) => Ok(group),
        _ => Err(MacroExpansionError::new(
            invocation.span,
            format!("event schema expected {expected}"),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        super::{MacroExpansionOptions, NwTokenStream, expand_registered_macro},
        default_macro_registry,
    };
    use crate::compiler::{SourceId, Span};

    #[test]
    fn event_family_is_not_a_registered_language_macro() {
        let registry = default_macro_registry().expect("register built-in language macros");
        let error = expand_registered_macro(
            &registry,
            "nwnrs::event_family",
            NwTokenStream::new(),
            Span::new(SourceId::new(0), 0, 0),
            MacroExpansionOptions::default(),
        )
        .expect_err("event_family must not remain available");
        assert!(error.to_string().contains("unknown macro"));
    }
}
