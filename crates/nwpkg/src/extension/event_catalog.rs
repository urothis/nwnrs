//! Reads `nwnrs::event!` declarations from the resolved include package so
//! analysis uses the project's version of each event route.

use std::path::Path;

use nwscript::{
    CancellationToken,
    compiler::{CompilerDiagnostic, Lexer, SourceFile, SourceId, Token, TokenKind},
};

use crate::ResolvedPackageSession;

/// Field declared by a generated event phase.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct PackageEventField {
    /// NWScript type spelling.
    pub(crate) field_type: String,
    /// Field name.
    pub(crate) name:       String,
    /// Native EventScript getter, when this is a captured context field.
    pub(crate) capture:    Option<String>,
}

/// Native source metadata attached to an event schema.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct PackageEventScript {
    /// Optional official EventScript constant. A missing constant is the
    /// generic wildcard source (`script.run`).
    pub(crate) constant: Option<String>,
}

/// Phase route discovered in a generated `nwnrs::event!` declaration.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct PackageEventRoute {
    /// Package-relative include containing this schema, without `.nss`.
    pub(crate) include:      String,
    /// Normalized event subject (`family_event`).
    pub(crate) subject:      String,
    /// Family component.
    pub(crate) family:       String,
    /// Event component.
    pub(crate) event:        String,
    /// Dotted event name (`family.event`).
    pub(crate) name:         String,
    /// Phase (`before` or `after`).
    pub(crate) phase:        String,
    /// Generated phase payload type.
    pub(crate) event_type:   String,
    /// Generated payload decoder name.
    pub(crate) decoder:      String,
    /// Complete phase field list, including captured EventScript context.
    pub(crate) fields:       Vec<PackageEventField>,
    /// EventScript source metadata, when present.
    pub(crate) event_script: Option<PackageEventScript>,
    /// Whether a before handler may skip the event.
    pub(crate) cancellable:  bool,
    /// Whether this is the generic wildcard event route.
    pub(crate) generic:      bool,
}

/// The event catalog belonging to one resolved NWScript package graph.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct PackageEventCatalog {
    routes: Vec<PackageEventRoute>,
}

impl PackageEventCatalog {
    /// Discovers event declarations from the resolved `nwnrs` include
    /// dependency in a session.
    pub(crate) fn from_session(
        session: &ResolvedPackageSession,
        cancellation: &CancellationToken,
    ) -> Result<Self, String> {
        cancellation.check().map_err(|error| error.to_string())?;

        let authority = event_authority_root(session)?;
        let Some(authority) = authority else {
            return Ok(Self::default());
        };

        let mut routes = Vec::new();
        for (source_index, (path, bytes)) in session.sources().iter().enumerate() {
            cancellation.check().map_err(|error| error.to_string())?;
            if !path.starts_with(authority) || !is_nss(path) || !is_event_source(path, authority) {
                continue;
            }
            let source = SourceFile::new(
                SourceId::new(u32::try_from(source_index).unwrap_or(u32::MAX)),
                path.display().to_string(),
                bytes.to_vec(),
            );
            let include = path
                .strip_prefix(authority)
                .map_err(|error| error.to_string())?
                .with_extension("")
                .to_string_lossy()
                .replace('\\', "/");
            routes.extend(parse_event_routes(&source, &include)?);
        }
        validate_catalog(&routes)?;
        Ok(Self {
            routes,
        })
    }

    /// Returns every route in deterministic source order.
    pub(crate) fn routes(&self) -> &[PackageEventRoute] {
        &self.routes
    }

    /// Finds one phase route by normalized subject and phase.
    pub(crate) fn find(&self, subject: &str, phase: &str) -> Option<&PackageEventRoute> {
        self.routes
            .iter()
            .find(|route| route.subject == subject && route.phase == phase)
    }

    /// Finds a route by family and event components.
    #[cfg(test)]
    pub(crate) fn find_family_event(
        &self,
        family: &str,
        event: &str,
    ) -> Option<&PackageEventRoute> {
        self.routes
            .iter()
            .find(|route| route.family == family && route.event == event)
    }
}

/// Converts a package-catalog failure to the diagnostic shape used by the
/// extension generation APIs.
pub(crate) fn catalog_diagnostic(message: impl Into<String>) -> Box<CompilerDiagnostic> {
    Box::new(CompilerDiagnostic {
        code:         None,
        message:      message.into(),
        file:         None,
        source:       None,
        start_line:   None,
        start_column: None,
        end_line:     None,
        end_column:   None,
        start_offset: None,
        end_offset:   None,
        source_bytes: None,
    })
}

fn event_authority_root(session: &ResolvedPackageSession) -> Result<Option<&Path>, String> {
    let mut candidates = session
        .dependencies()
        .iter()
        .filter(|dependency| {
            dependency.name.eq_ignore_ascii_case("nwnrs")
                || session
                    .sources()
                    .keys()
                    .any(|path| path == &dependency.source_root.join("nwnrs.nss"))
        })
        .map(|dependency| dependency.source_root.as_path());
    let first = candidates.next();
    if candidates.next().is_some() {
        return Err("resolved package graph contains multiple nwnrs event authorities".to_string());
    }
    Ok(first)
}

fn is_event_source(path: &Path, authority: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(authority) else {
        return false;
    };
    relative
        .components()
        .next()
        .is_some_and(|component| component.as_os_str() == "families")
}

fn is_nss(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("nss"))
}

fn parse_event_routes(
    source: &SourceFile,
    include: &str,
) -> Result<Vec<PackageEventRoute>, String> {
    let tokens = Lexer::new(source.id, source.bytes())
        .lex_all()
        .map_err(|error| format!("failed to lex event declaration {}: {error}", source.name))?;
    let mut routes = Vec::new();
    let mut index = 0_usize;
    while index + 10 < tokens.len() {
        if !is_event_schema_start(&tokens, index) {
            index += 1;
            continue;
        }
        let Some(schema_end) = token_group_end(
            &tokens,
            index + 5,
            TokenKind::LeftBrace,
            TokenKind::RightBrace,
        ) else {
            return Err(format!(
                "event declaration in {} has an unterminated body",
                source.name
            ));
        };
        let family_index = index + 6;
        let event_index = index + 9;
        let body_index = index + 10;
        let (Some(family), Some(event), Some(body)) = (
            tokens.get(family_index),
            tokens.get(event_index),
            tokens.get(body_index),
        ) else {
            break;
        };
        if family.kind != TokenKind::Identifier
            || event.kind != TokenKind::Identifier
            || body.kind != TokenKind::LeftBrace
            || tokens
                .get(family_index + 1)
                .is_none_or(|token| token.kind != TokenKind::Colon)
            || tokens
                .get(family_index + 2)
                .is_none_or(|token| token.kind != TokenKind::Colon)
        {
            return Err(format!(
                "event declaration in {} has an invalid family::event path",
                source.name
            ));
        }
        let Some(body_end) = token_group_end(
            &tokens,
            body_index,
            TokenKind::LeftBrace,
            TokenKind::RightBrace,
        ) else {
            return Err(format!(
                "event declaration {}::{} in {} has an unterminated body",
                family.text, event.text, source.name
            ));
        };

        let (event_script, phases) = parse_schema_body(&tokens, body_index + 1, body_end)?;
        if phases.is_empty() {
            return Err(format!(
                "event declaration {}::{} in {} has no phases",
                family.text, event.text, source.name
            ));
        }
        let subject = format!("{}_{}", family.text, event.text);
        let name = format!("{}.{}", family.text, event.text);
        let generic = event_script
            .as_ref()
            .is_some_and(|source| source.constant.is_none());
        for phase in phases {
            let decoder_suffix = phase
                .event_type
                .strip_prefix("Nwnrs")
                .unwrap_or(&phase.event_type)
                .to_string();
            routes.push(PackageEventRoute {
                include: include.to_owned(),
                subject: subject.clone(),
                family: family.text.clone(),
                event: event.text.clone(),
                name: name.clone(),
                phase: phase.phase,
                event_type: phase.event_type,
                decoder: format!("_NWNRS_Decode{decoder_suffix}"),
                fields: phase.fields,
                event_script: event_script.clone(),
                cancellable: phase.cancellable,
                generic,
            });
        }
        index = schema_end.saturating_add(1);
    }
    Ok(routes)
}

#[derive(Debug)]
struct ParsedPhase {
    phase:       String,
    event_type:  String,
    fields:      Vec<PackageEventField>,
    cancellable: bool,
}

fn parse_schema_body(
    tokens: &[Token],
    start: usize,
    end: usize,
) -> Result<(Option<PackageEventScript>, Vec<ParsedPhase>), String> {
    let mut cursor = start;
    let mut event_script = None;
    if tokens
        .get(cursor)
        .is_some_and(|token| token.kind == TokenKind::Identifier && token.text == "source")
    {
        let source_kind = tokens
            .get(cursor + 1)
            .ok_or_else(|| "event source metadata is missing its source kind".to_string())?;
        if source_kind.kind != TokenKind::Identifier || source_kind.text != "event_script" {
            return Err("event source kind must be `event_script`".to_string());
        }
        let arguments = tokens
            .get(cursor + 2)
            .ok_or_else(|| "event_script source is missing its argument group".to_string())?;
        if arguments.kind != TokenKind::LeftParen {
            return Err("event_script source is missing its argument group".to_string());
        }
        let arguments_end = token_group_end(
            tokens,
            cursor + 2,
            TokenKind::LeftParen,
            TokenKind::RightParen,
        )
        .ok_or_else(|| "event_script source has an unterminated argument group".to_string())?;
        let constant = match arguments_end.saturating_sub(cursor + 2) {
            1 => None,
            2 => {
                let constant = tokens
                    .get(cursor + 3)
                    .ok_or_else(|| "event_script source constant is missing".to_string())?;
                if constant.kind != TokenKind::Identifier
                    || !constant.text.starts_with("EVENT_SCRIPT_")
                {
                    return Err(
                        "event_script source must use an EVENT_SCRIPT_* constant".to_string()
                    );
                }
                Some(constant.text.clone())
            }
            _ => return Err("event_script source expects zero or one constant".to_string()),
        };
        let semicolon = tokens
            .get(arguments_end + 1)
            .ok_or_else(|| "event source metadata must end with a semicolon".to_string())?;
        if semicolon.kind != TokenKind::Semicolon {
            return Err("event source metadata must end with a semicolon".to_string());
        }
        event_script = Some(PackageEventScript {
            constant,
        });
        cursor = arguments_end + 2;
    }

    let mut phases = Vec::new();
    while cursor < end {
        let phase_token = tokens
            .get(cursor)
            .ok_or_else(|| "event phase is missing its name".to_string())?;
        if phase_token.kind != TokenKind::Identifier
            || !matches!(phase_token.text.as_str(), "before" | "after")
        {
            return Err(format!(
                "event phase must be `before` or `after`, found {:?}",
                phase_token.text
            ));
        }
        let phase = phase_token.text.clone();
        let mut phase_cursor = cursor + 1;
        let cancellable = tokens.get(phase_cursor).is_some_and(|token| {
            token.kind == TokenKind::Identifier && token.text == "cancellable"
        });
        if cancellable && phase != "before" {
            return Err("only a before event phase may be cancellable".to_string());
        }
        if cancellable {
            phase_cursor += 1;
        }
        let event_type = tokens
            .get(phase_cursor)
            .filter(|token| token.kind == TokenKind::Identifier)
            .ok_or_else(|| "event phase is missing its payload type".to_string())?;
        let _fields_open = tokens
            .get(phase_cursor + 1)
            .filter(|token| token.kind == TokenKind::LeftBrace)
            .ok_or_else(|| "event phase is missing its field group".to_string())?;
        let fields_end = token_group_end(
            tokens,
            phase_cursor + 1,
            TokenKind::LeftBrace,
            TokenKind::RightBrace,
        )
        .ok_or_else(|| "event phase has an unterminated field group".to_string())?;
        let mut fields = Vec::new();
        let mut field_cursor = phase_cursor + 2;
        while field_cursor < fields_end {
            let field_type = tokens
                .get(field_cursor)
                .filter(|token| {
                    matches!(
                        token.text.as_str(),
                        "int" | "float" | "object" | "string" | "vector" | "location"
                    )
                })
                .ok_or_else(|| "event field is missing its type".to_string())?;
            let field_name = tokens
                .get(field_cursor + 1)
                .filter(|token| token.kind == TokenKind::Identifier)
                .ok_or_else(|| "event field is missing its name".to_string())?;
            let semicolon = tokens
                .get(field_cursor + 2)
                .ok_or_else(|| "event field is missing its semicolon".to_string())?;
            if semicolon.kind != TokenKind::Semicolon {
                return Err("event fields must end with a semicolon".to_string());
            }
            fields.push(PackageEventField {
                field_type: field_type.text.clone(),
                name:       field_name.text.clone(),
                capture:    None,
            });
            field_cursor += 3;
        }
        add_inferred_context_captures(&mut fields, event_script.as_ref());
        phases.push(ParsedPhase {
            phase,
            event_type: event_type.text.clone(),
            fields,
            cancellable,
        });
        cursor = fields_end + 1;
    }
    Ok((event_script, phases))
}

fn add_inferred_context_captures(
    fields: &mut [PackageEventField],
    event_script: Option<&PackageEventScript>,
) {
    if event_script.is_none() {
        return;
    }
    let Some(script_index) = fields.iter().position(|field| field.name == "script") else {
        return;
    };
    for field in fields.iter_mut().skip(script_index + 1) {
        field.capture = Some(context_capture_expression(&field.name));
    }
}

fn context_capture_expression(name: &str) -> String {
    if let Some(damage_type) = name.strip_prefix("damage_dealt_by_type_") {
        return format!(
            "GetDamageDealtByType(DAMAGE_TYPE_{})",
            damage_type.to_ascii_uppercase()
        );
    }
    let mut getter = String::from("Get");
    let mut uppercase_next = true;
    for character in name.chars() {
        if character == '_' {
            uppercase_next = true;
            continue;
        }
        if uppercase_next {
            getter.extend(character.to_uppercase());
            uppercase_next = false;
        } else {
            getter.push(character);
        }
    }
    // The vanilla API spells this acronym in capitals.  Keep the transform
    // generic for future fields while preserving these established names.
    getter = getter.replace("Pc", "PC");
    format!("{getter}()")
}

fn validate_catalog(routes: &[PackageEventRoute]) -> Result<(), String> {
    let mut keys = std::collections::BTreeSet::new();
    for route in routes {
        if !keys.insert((route.subject.clone(), route.phase.clone())) {
            return Err(format!(
                "duplicate package event route {} {}",
                route.subject, route.phase
            ));
        }
        if route.phase != "before" && route.phase != "after" {
            return Err(format!("unsupported package event phase {:?}", route.phase));
        }
    }
    Ok(())
}

fn is_event_schema_start(tokens: &[Token], index: usize) -> bool {
    let Some(window) = tokens.get(index..index + 6) else {
        return false;
    };
    let [
        namespace,
        first_colon,
        second_colon,
        macro_name,
        bang,
        opener,
    ] = window
    else {
        return false;
    };
    namespace.kind == TokenKind::Identifier
        && namespace.text == "nwnrs"
        && first_colon.kind == TokenKind::Colon
        && second_colon.kind == TokenKind::Colon
        && macro_name.kind == TokenKind::Identifier
        && macro_name.text == "event"
        && bang.kind == TokenKind::BooleanNot
        && opener.kind == TokenKind::LeftBrace
}

fn token_group_end(
    tokens: &[Token],
    opener: usize,
    left: TokenKind,
    right: TokenKind,
) -> Option<usize> {
    let mut depth = 0_usize;
    for (index, token) in tokens.iter().enumerate().skip(opener) {
        if token.kind == left {
            depth = depth.saturating_add(1);
        } else if token.kind == right {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(index);
            }
        } else if token.kind == TokenKind::Eof {
            return None;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{PackageEventCatalog, PackageEventRoute, context_capture_expression};

    #[test]
    fn context_capture_names_follow_vanilla_nwscript_spellings() {
        assert_eq!(
            context_capture_expression("entering_object"),
            "GetEnteringObject()"
        );
        assert_eq!(
            context_capture_expression("pc_chat_message"),
            "GetPCChatMessage()"
        );
        assert_eq!(
            context_capture_expression("damage_dealt_by_type_fire"),
            "GetDamageDealtByType(DAMAGE_TYPE_FIRE)"
        );
    }

    #[test]
    fn empty_catalog_has_no_routes() {
        let catalog = PackageEventCatalog::default();
        assert!(catalog.routes().is_empty());
        assert!(catalog.find("missing", "before").is_none());
        let _: Option<&PackageEventRoute> = catalog.find_family_event("missing", "event");
    }
}
