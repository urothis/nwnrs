//! Queries package event schemas and registrations through an immutable
//! [`crate::project::EventSnapshot`]. The event definitions come from `nwpkg`.

use std::{ops::Range as ByteRange, path::Path};

use nwpkg::extension::{
    EventLanguageAuthorityCompletionItem, EventLanguageAuthoritySymbol,
    EventLanguageCompletionItemKind, EventLanguageSchemaPhase, EventLanguageSymbolKind,
    EventLanguageSymbolToken, event_completions_from_session_with_cancellation,
    resolve_event_schema_symbol_in_source, resolve_event_symbol_from_plan,
    resolve_event_symbol_from_session_with_cancellation,
};
use nwscript::{
    compiler::{CompilerDiagnostic, SourceFile, SourceId},
    extension::generation::EventSourceRange,
    physical_sources_equal,
};
use url::Url;

use super::{Analysis, AnalysisError};
use crate::{
    ide::{
        CancellationToken, Completion, CompletionKind, Diagnostic, DocumentId, Hover, IdeError,
        Location, OpaqueId, Position, Range, Severity, Symbol, SymbolKind, TextEdit,
    },
    project::{EventSnapshot, Project, ProjectKind},
    vfs::VfsFile,
};

/// A resolved event-language token with all locations kept in IDE-neutral
/// coordinates. `definition` is present for relationship targets and registered
/// handlers; route/schema tokens may instead be resolved by the package-level
/// symbol queries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EventSymbol {
    /// Event authority category.
    pub kind:       EventLanguageSymbolKind,
    /// Exact event authority token category.
    pub token:      EventLanguageSymbolToken,
    /// Canonical event subject.
    pub subject:    String,
    /// Event phase, when the token belongs to a phase lane.
    pub phase:      Option<String>,
    /// Payload field associated with a schema field token.
    pub field:      Option<String>,
    /// Exact token location.
    pub location:   Location,
    /// Corresponding declaration location, when one exists.
    pub definition: Option<Location>,
    /// Display name of the resolved handler or schema token.
    pub name:       Option<String>,
}

/// Returns event completions for a package source. `nwpkg` supplies candidates
/// and the replacement range. The adapter converts byte offsets to UTF-16 and
/// maps completion categories. Detached files have no event session.
pub(crate) fn event_completions_for_file(
    analysis: &Analysis,
    file: &VfsFile,
    position: Position,
    cancellation: &CancellationToken,
) -> Result<Vec<Completion>, IdeError> {
    check(analysis, cancellation)?;
    let Some(project) = package_project(analysis, file) else {
        return Ok(Vec::new());
    };
    let Some(package) = project.package() else {
        return Ok(Vec::new());
    };
    let cursor = file
        .source_text()
        .position_to_byte(crate::text::TextPosition::new(
            position.line,
            position.character,
        ));
    let compiler_cancellation = cancellation.compiler_token();
    let authority = match event_completions_from_session_with_cancellation(
        package.session(),
        file.path(),
        cursor,
        &compiler_cancellation,
    ) {
        Ok(authority) => authority,
        Err(error) if cancellation.is_canceled() || analysis.is_cancelled() => {
            return Err(IdeError(error.message.clone()));
        }
        // A malformed event package must not suppress ordinary NWScript
        // completion candidates. Event diagnostics expose the authority
        // failure separately; this bridge simply contributes no candidates.
        Err(_error) => return Ok(Vec::new()),
    };
    let Some(authority) = authority else {
        return Ok(Vec::new());
    };
    check(analysis, cancellation)?;
    let replacement = authority.replacement_start.min(file.bytes().len())
        ..authority
            .replacement_end
            .min(file.bytes().len())
            .max(authority.replacement_start.min(file.bytes().len()));
    let replacement = event_range_for_file(file, replacement.start, replacement.end);
    let mut completions = Vec::with_capacity(authority.items.len());
    for item in authority.items {
        check(analysis, cancellation)?;
        completions.push(event_completion_item(item, replacement));
    }
    completions.sort_by(|left, right| {
        (
            left.sort_text.clone(),
            left.label.to_ascii_lowercase(),
            left.label.clone(),
            left.kind,
        )
            .cmp(&(
                right.sort_text.clone(),
                right.label.to_ascii_lowercase(),
                right.label.clone(),
                right.kind,
            ))
    });
    completions.dedup();
    Ok(completions)
}

fn event_completion_item(
    item: EventLanguageAuthorityCompletionItem,
    replacement: Range,
) -> Completion {
    let data = item.definition.as_ref().map(event_completion_identity);
    Completion {
        label: item.label.clone(),
        kind: event_completion_kind(item.kind),
        detail: Some(item.detail),
        documentation: item.documentation,
        insert_text: None,
        sort_text: Some(format!("{:08}", item.sort_order)),
        filter_text: None,
        text_edit: Some(TextEdit {
            range:    replacement,
            new_text: item.label,
        }),
        data,
    }
}

fn event_completion_kind(kind: EventLanguageCompletionItemKind) -> CompletionKind {
    match kind {
        EventLanguageCompletionItemKind::Keyword => CompletionKind::Keyword,
        EventLanguageCompletionItemKind::Event => CompletionKind::Event,
        // CompletionKind has no distinct phase category; phases are
        // language-owned keywords, not callable values.
        EventLanguageCompletionItemKind::Phase => CompletionKind::Keyword,
        EventLanguageCompletionItemKind::Function => CompletionKind::Function,
    }
}

fn event_completion_identity(definition: &nwpkg::extension::EventLanguageDefinition) -> OpaqueId {
    // The physical span is the identity. The handler name is presentation
    // metadata only and is never used as a lookup key by this bridge.
    OpaqueId::new(format!(
        "event-definition\0{}\0{}\0{}\0{}\0{}",
        definition.range.path.display(),
        definition.range.start_offset,
        definition.range.end_offset,
        definition.subject,
        definition.phase,
    ))
}

/// Resolve a deferred event completion item against the exact authority span
/// encoded in its data. The server may call this before the ordinary scoped
/// NWScript completion resolver; no display-name lookup is used.
pub(crate) fn resolve_event_completion(
    analysis: &Analysis,
    completion: &Completion,
    cancellation: &CancellationToken,
) -> Result<Option<Completion>, IdeError> {
    let Some(data) = completion.data.as_ref() else {
        return Ok(None);
    };
    let mut fields = data.as_str().split('\0');
    if fields.next() != Some("event-definition") {
        return Ok(None);
    }
    let Some(path) = fields.next() else {
        return Ok(None);
    };
    let Some(start) = fields.next().and_then(|value| value.parse::<usize>().ok()) else {
        return Ok(None);
    };
    let Some(end) = fields.next().and_then(|value| value.parse::<usize>().ok()) else {
        return Ok(None);
    };
    let Some(subject) = fields.next() else {
        return Ok(None);
    };
    let Some(phase) = fields.next() else {
        return Ok(None);
    };
    check(analysis, cancellation)?;
    let path = Path::new(path);
    let Some(file) = analysis.vfs().file_for_path(path) else {
        return Ok(None);
    };
    let Some((_, snapshot)) = package_event_snapshot(analysis, file)? else {
        return Ok(None);
    };
    let Some(definition) = snapshot.definitions().iter().find(|definition| {
        same_path(&definition.range.path, path)
            && definition.range.start_offset == start
            && definition.range.end_offset == end
            && definition.subject == subject
            && definition.phase == phase
            && definition.name == completion.label
    }) else {
        return Ok(None);
    };
    check(analysis, cancellation)?;
    let mut resolved = completion.clone();
    resolved.detail = Some(format!(
        "event handler {}::{}::{}",
        definition.subject, definition.phase, definition.name
    ));
    Ok(Some(resolved))
}

/// Return the event diagnostics which apply to one physical VFS file.
///
/// The event plan owns both strict and recovery diagnostics. They are converted
/// from compiler-byte offsets through the file's `SourceText`, so Windows-1252,
/// UTF-8, UTF-16, CRLF, and overlay coordinates remain exact. Results are
/// sorted and deduplicated by stable diagnostic identity.
pub(crate) fn event_diagnostics_for_file(
    analysis: &Analysis,
    file: &VfsFile,
    cancellation: &CancellationToken,
) -> Result<Vec<Diagnostic>, IdeError> {
    check(analysis, cancellation)?;
    let Some((project, snapshot)) = package_event_snapshot(analysis, file)? else {
        return Ok(Vec::new());
    };
    let mut diagnostics = Vec::new();
    if let Some(diagnostic) = snapshot.diagnostic() {
        // A package-wide authority failure has no source span. Display it on
        // the first root file only; otherwise every include would duplicate
        // the same package error.
        if project
            .compilation_roots()
            .first()
            .is_none_or(|root| root.root_file() == file.id())
        {
            diagnostics.push(compiler_diagnostic(file, diagnostic, "event.authority"));
        }
    }
    if let Some(plan) = snapshot.plan() {
        let root_file = project
            .compilation_roots()
            .first()
            .map(|root| root.root_file());
        for diagnostic in &plan.diagnostics {
            check(analysis, cancellation)?;
            let show_unspanned = root_file.is_none_or(|root| root == file.id());
            if let Some(converted) = plan_diagnostic(file, diagnostic, show_unspanned) {
                diagnostics.push(converted);
            }
        }
    }
    diagnostics.sort_by(|left, right| {
        (
            left.range.start,
            left.range.end,
            left.code.clone(),
            left.message.clone(),
        )
            .cmp(&(
                right.range.start,
                right.range.end,
                right.code.clone(),
                right.message.clone(),
            ))
    });
    diagnostics.dedup();
    Ok(diagnostics)
}

/// Resolve an event-language token at a UTF-16 editor position.
///
/// Schema resolution and registration/relationship resolution are delegated to
/// the pure nwpkg APIs. An incomplete package can use the authority's recovery
/// session API, but a detached source is never treated as an event project.
pub(crate) fn event_symbol_at(
    analysis: &Analysis,
    file: &VfsFile,
    position: Position,
    cancellation: &CancellationToken,
) -> Result<Option<EventSymbol>, IdeError> {
    check(analysis, cancellation)?;
    let Some((project, snapshot)) = package_event_snapshot(analysis, file)? else {
        return Ok(None);
    };
    let byte = file
        .source_text()
        .position_to_byte(crate::text::TextPosition::new(
            position.line,
            position.character,
        ));
    let compiler_cancellation = cancellation.compiler_token();

    // Handler identifiers are represented directly by the event project
    // plan, including the exact function declaration span.
    if let Some(definition) = snapshot.definition_at(file.path(), byte) {
        let Some(location) = event_location(analysis, &definition.range)? else {
            return Ok(None);
        };
        let Some(declaration) = event_location(analysis, &definition.declaration_range)? else {
            return Ok(None);
        };
        return Ok(Some(EventSymbol {
            kind: EventLanguageSymbolKind::Handler,
            token: EventLanguageSymbolToken::Handler,
            subject: definition.subject.clone(),
            phase: Some(definition.phase.clone()),
            field: None,
            location,
            definition: Some(declaration),
            name: Some(definition.name.clone()),
        }));
    }

    let source = SourceFile::new(
        SourceId::new(file.id().raw()),
        file.path().to_string_lossy().into_owned(),
        file.bytes().to_vec(),
    );
    check(analysis, cancellation)?;
    let authority = resolve_event_schema_symbol_in_source(&source, byte)
        .map_err(|error| IdeError(format!("event schema resolution failed: {error}")))?;
    if let Some(authority) = authority {
        return authority_to_symbol(analysis, &snapshot, &authority);
    }

    let authority = snapshot
        .plan()
        .and_then(|plan| resolve_event_symbol_from_plan(plan, file.path(), byte));
    if let Some(authority) = authority {
        return authority_to_symbol(analysis, &snapshot, &authority);
    }

    // The package snapshot is authoritative for normal projects.  This
    // fallback exists only for an incomplete overlay where generation could
    // not publish a plan but the nwpkg recovery authority can still resolve a
    // route or relationship. It remains immutable and cancellation-aware.
    if let Some(package) = project.package() {
        check(analysis, cancellation)?;
        let authority = resolve_event_symbol_from_session_with_cancellation(
            package.session(),
            file.path(),
            byte,
            &compiler_cancellation,
        )
        .map_err(|error| IdeError(error.message.clone()))?;
        if let Some(authority) = authority {
            return authority_to_symbol(analysis, &snapshot, &authority);
        }
    }
    check(analysis, cancellation)?;
    Ok(None)
}

/// Return event-aware definition locations for a cursor token.
pub(crate) fn event_definition_locations(
    analysis: &Analysis,
    file: &VfsFile,
    position: Position,
    cancellation: &CancellationToken,
) -> Result<Vec<Location>, IdeError> {
    let Some(symbol) = event_symbol_at(analysis, file, position, cancellation)? else {
        return Ok(Vec::new());
    };
    let mut locations = Vec::new();
    if let Some(definition) = symbol.definition {
        locations.push(definition);
    } else {
        let Some((_, snapshot)) = package_event_snapshot(analysis, file)? else {
            return Ok(locations);
        };
        // A route token resolves to the authored schema which declares that
        // route. This is useful even when the schema is in another package
        // source participating in the same event session.
        for schema in snapshot.schemas() {
            if schema.subject != symbol.subject {
                continue;
            }
            let range = if symbol.token == EventLanguageSymbolToken::Phase {
                schema
                    .phases
                    .iter()
                    .find(|phase| symbol.phase.as_deref() == Some(phase.phase.as_str()))
                    .map(|phase| phase.phase_range.clone())
            } else {
                Some(schema.macro_range.clone())
            };
            if let Some(range) = range
                && let Some(location) = event_location(analysis, &range)?
            {
                locations.push(location);
            }
        }
    }
    dedup_locations(&mut locations);
    Ok(locations)
}

/// Return event-language references for a cursor token.
pub(crate) fn event_reference_locations(
    analysis: &Analysis,
    file: &VfsFile,
    position: Position,
    include_declaration: bool,
    cancellation: &CancellationToken,
) -> Result<Vec<Location>, IdeError> {
    let Some(symbol) = event_symbol_at(analysis, file, position, cancellation)? else {
        return Ok(Vec::new());
    };
    let Some((_, snapshot)) = package_event_snapshot(analysis, file)? else {
        return Ok(Vec::new());
    };
    let Some(plan) = snapshot.plan() else {
        return Ok(Vec::new());
    };
    let mut locations = Vec::new();
    match symbol.kind {
        EventLanguageSymbolKind::Handler => {
            let Some(name) = symbol.name.as_deref() else {
                return Ok(Vec::new());
            };
            for registration in &plan.registrations {
                if registration.handler == name
                    && registration.subject == symbol.subject
                    && symbol.phase.as_deref() == Some(registration.phase.as_str())
                    && let Some(location) = event_location(analysis, &registration.handler_range)?
                {
                    locations.push(location);
                }
                for relation in registration.before.iter().chain(&registration.after) {
                    if relation.target == name
                        && registration.subject == symbol.subject
                        && symbol.phase.as_deref() == Some(registration.phase.as_str())
                        && let Some(location) = event_location(analysis, &relation.range)?
                    {
                        locations.push(location);
                    }
                }
            }
            if include_declaration && let Some(definition) = symbol.definition {
                locations.push(definition);
            }
        }
        EventLanguageSymbolKind::Route => {
            for registration in &plan.registrations {
                if registration.subject != symbol.subject {
                    continue;
                }
                let range = if symbol.token == EventLanguageSymbolToken::Phase {
                    (symbol.phase.as_deref() == Some(registration.phase.as_str()))
                        .then_some(registration.phase_range.clone())
                } else {
                    Some(registration.subject_range.clone())
                };
                if let Some(range) = range
                    && let Some(location) = event_location(analysis, &range)?
                {
                    locations.push(location);
                }
            }
        }
        EventLanguageSymbolKind::Schema => {
            // Schema fields/types are declarations with no generated source
            // references. Macro route tokens are referenced by registrations.
            if matches!(
                symbol.token,
                EventLanguageSymbolToken::Family | EventLanguageSymbolToken::Event
            ) {
                for registration in &plan.registrations {
                    if registration.subject == symbol.subject {
                        let range = registration.subject_range.clone();
                        if let Some(location) = event_location(analysis, &range)? {
                            locations.push(location);
                        }
                    }
                }
            }
        }
    }
    if !include_declaration {
        locations.retain(|location| location != &symbol.location);
    }
    dedup_locations(&mut locations);
    Ok(locations)
}

/// Validate and collect edits for an authored event handler rename.
///
/// Handler identity is the `(subject, phase, name)` tuple from the event
/// authority. Routes, schema fields, and generated symbols deliberately do
/// not opt into rename because replacing those tokens would mutate package
/// schema rather than authored source.
pub(crate) fn event_rename_locations(
    analysis: &Analysis,
    file: &VfsFile,
    position: Position,
    new_name: &str,
    cancellation: &CancellationToken,
) -> Result<Option<Vec<Location>>, IdeError> {
    let Some(symbol) = event_symbol_at(analysis, file, position, cancellation)? else {
        return Ok(None);
    };
    if symbol.kind != EventLanguageSymbolKind::Handler {
        return Err(IdeError(
            "event schema and route tokens are not safely renameable".to_string(),
        ));
    }
    let Some(old_name) = symbol.name.as_deref() else {
        return Err(IdeError("event handler has no source identity".to_string()));
    };
    let Some((_, snapshot)) = package_event_snapshot(analysis, file)? else {
        return Ok(None);
    };
    if let Some(plan) = snapshot.plan()
        && plan.registrations.iter().any(|registration| {
            registration.subject == symbol.subject
                && registration.phase == symbol.phase.as_deref().unwrap_or_default()
                && registration.handler == new_name
                && registration.handler != old_name
        })
    {
        return Err(IdeError(format!(
            "rename would collide with event handler '{new_name}'"
        )));
    }
    // Rename only the exact handler identifier and relationship targets.  The
    // navigation query's declaration location is the full function signature
    // and would overlap the identifier edit, which a validated workspace
    // rename must reject rather than emit ambiguous edits for.
    let mut locations = event_reference_locations(analysis, file, position, false, cancellation)?;
    locations.push(symbol.location);
    dedup_locations(&mut locations);
    Ok(Some(locations))
}

/// Return concise hover information for an event token.
pub(crate) fn event_hover(
    analysis: &Analysis,
    file: &VfsFile,
    position: Position,
    cancellation: &CancellationToken,
) -> Result<Option<Hover>, IdeError> {
    let Some(symbol) = event_symbol_at(analysis, file, position, cancellation)? else {
        return Ok(None);
    };
    let Some((_, snapshot)) = package_event_snapshot(analysis, file)? else {
        return Ok(None);
    };
    let contents = match symbol.kind {
        EventLanguageSymbolKind::Handler => {
            let name = symbol.name.as_deref().unwrap_or("handler");
            format!(
                "**event handler** `{name}`\n\nRegistered for `{}` phase `{}`.",
                symbol.subject,
                symbol.phase.as_deref().unwrap_or("unknown")
            )
        }
        EventLanguageSymbolKind::Route => {
            let phase = symbol.phase.as_deref().unwrap_or("all phases");
            let registrations = snapshot
                .plan()
                .map(|plan| {
                    plan.registrations
                        .iter()
                        .filter(|registration| {
                            registration.subject == symbol.subject
                                && (symbol.phase.is_none()
                                    || symbol.phase.as_deref() == Some(registration.phase.as_str()))
                        })
                        .count()
                })
                .unwrap_or(0);
            format!(
                "**event route** `{}`\n\nPhase: `{phase}`\nRegistered handlers: `{registrations}`.",
                symbol.subject
            )
        }
        EventLanguageSymbolKind::Schema => schema_hover(&snapshot, &symbol),
    };
    Ok(Some(Hover {
        contents,
        range: Some(symbol.location.range),
    }))
}

/// Returns byte spans for event routes, phases, handlers, schema fields and
/// types. The NWScript lexer handles other tokens. The IDE converts offsets and
/// filters by range.
pub(crate) fn event_semantic_token_spans(
    analysis: &Analysis,
    file: &VfsFile,
    requested: Option<&ByteRange<usize>>,
    cancellation: &CancellationToken,
) -> Result<Vec<(ByteRange<usize>, &'static str)>, IdeError> {
    check(analysis, cancellation)?;
    let Some((_, snapshot)) = package_event_snapshot(analysis, file)? else {
        return Ok(Vec::new());
    };
    let mut tokens = Vec::new();
    let mut add = |range: &EventSourceRange, token_type: &'static str| {
        if !same_path(file.path(), &range.path) {
            return;
        }
        let start = range.start_offset.min(file.bytes().len());
        let end = range.end_offset.min(file.bytes().len()).max(start);
        if start == end
            || requested.is_some_and(|requested| start < requested.start || end > requested.end)
        {
            return;
        }
        tokens.push((start..end, token_type));
    };

    // Handler declarations and registration routes are event symbols even
    // when ordinary compiler facts also classify the same identifier as a
    // function.  The exact event span wins when the IDE merges overlays.
    for definition in snapshot.definitions() {
        check(analysis, cancellation)?;
        add(&definition.range, "event");
    }
    if let Some(plan) = snapshot.plan() {
        for registration in &plan.registrations {
            check(analysis, cancellation)?;
            add(&registration.subject_range, "event");
            add(&registration.phase_range, "event");
            add(&registration.handler_range, "event");
            for relation in registration.before.iter().chain(&registration.after) {
                check(analysis, cancellation)?;
                add(&relation.range, "event");
            }
        }
    }

    // Schema routes and payload declarations are authored-language facts as
    // well.  Mark only their identifier/type spans; the surrounding macro
    // punctuation and comments remain ordinary lexical tokens.
    for schema in snapshot.schemas() {
        check(analysis, cancellation)?;
        add(&schema.family_range, "event");
        add(&schema.event_range, "event");
        for phase in &schema.phases {
            check(analysis, cancellation)?;
            add(&phase.phase_range, "event");
            add(&phase.event_type_range, "type");
            for field in &phase.fields {
                check(analysis, cancellation)?;
                add(&field.type_range, "type");
                add(&field.name_range, "property");
            }
        }
    }
    tokens.sort_by_key(|(range, token_type)| (range.start, range.end, *token_type));
    tokens.dedup();
    Ok(tokens)
}

/// Return event schemas and registered handlers as document symbols.
pub(crate) fn event_document_symbols(
    analysis: &Analysis,
    file: &VfsFile,
    cancellation: &CancellationToken,
) -> Result<Vec<Symbol>, IdeError> {
    check(analysis, cancellation)?;
    let Some((_, snapshot)) = package_event_snapshot(analysis, file)? else {
        return Ok(Vec::new());
    };
    let mut symbols = Vec::new();
    for schema in snapshot.schemas() {
        check(analysis, cancellation)?;
        if !same_path(&schema.macro_range.path, file.path()) {
            continue;
        }
        let Some(location) = event_location(analysis, &schema.macro_range)? else {
            continue;
        };
        let selection_range = event_range(analysis, &schema.family_range)
            .or_else(|| event_range(analysis, &schema.event_range))
            .unwrap_or(location.range);
        let children = schema
            .phases
            .iter()
            .filter_map(|phase| event_phase_symbol(analysis, phase))
            .collect::<Vec<_>>();
        symbols.push(Symbol {
            name: schema.subject.clone(),
            kind: SymbolKind::Event,
            location,
            selection_range,
            detail: Some(format!("{}::{} event schema", schema.family, schema.event)),
            children,
        });
    }
    for definition in snapshot.definitions() {
        check(analysis, cancellation)?;
        if !same_path(&definition.range.path, file.path()) {
            continue;
        }
        let Some(selection_range) = event_range(analysis, &definition.range) else {
            continue;
        };
        let location =
            event_location(analysis, &definition.declaration_range)?.unwrap_or(Location {
                document: selection_range_document(analysis, file),
                range:    selection_range,
            });
        symbols.push(Symbol {
            name: definition.name.clone(),
            kind: SymbolKind::Function,
            location,
            selection_range,
            detail: Some(format!(
                "{}::{} handler",
                definition.subject, definition.phase
            )),
            children: Vec::new(),
        });
    }
    symbols.sort_by_key(|symbol| {
        (
            symbol.location.range.start,
            symbol.location.range.end,
            symbol.name.clone(),
        )
    });
    symbols.dedup();
    Ok(symbols)
}

fn event_phase_symbol(analysis: &Analysis, phase: &EventLanguageSchemaPhase) -> Option<Symbol> {
    let location = event_location(analysis, &phase.phase_range)
        .ok()
        .flatten()?;
    let selection_range = location.range;
    let children = phase
        .fields
        .iter()
        .filter_map(|field| {
            let location = event_location(analysis, &field.name_range).ok().flatten()?;
            let selection_range = location.range;
            Some(Symbol {
                name: field.name.clone(),
                kind: SymbolKind::Field,
                location,
                selection_range,
                detail: Some(field.ty.clone()),
                children: Vec::new(),
            })
        })
        .collect();
    Some(Symbol {
        name: phase.phase.clone(),
        kind: SymbolKind::Method,
        location,
        selection_range,
        detail: Some(format!(
            "{}{}",
            phase.event_type,
            if phase.cancellable {
                " (cancellable)"
            } else {
                ""
            }
        )),
        children,
    })
}

fn schema_hover(snapshot: &EventSnapshot, symbol: &EventSymbol) -> String {
    let Some(schema) = snapshot
        .schemas()
        .iter()
        .find(|schema| schema.subject == symbol.subject)
    else {
        return format!("**event schema** `{}`", symbol.subject);
    };
    let Some(phase_name) = symbol.phase.as_deref() else {
        return format!(
            "**event schema** `{}`\n\nRoute: `{}::{}`\nPhases: {}.",
            schema.subject,
            schema.family,
            schema.event,
            schema
                .phases
                .iter()
                .map(|phase| phase.phase.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
    };
    let Some(phase) = schema.phases.iter().find(|phase| phase.phase == phase_name) else {
        return format!("**event schema** `{}` phase `{phase_name}`", schema.subject);
    };
    if let Some(field) = symbol.field.as_deref()
        && let Some(field_info) = phase
            .fields
            .iter()
            .find(|candidate| candidate.name == field)
    {
        return format!(
            "**event payload field** `{field}`\n\nType: `{}`\nEvent: `{}::{}` `{phase_name}`.",
            field_info.ty, schema.family, schema.event
        );
    }
    format!(
        "**event phase** `{phase_name}`\n\nType: `{}`\nCancellable: `{}`\nFields: {}.",
        phase.event_type,
        phase.cancellable,
        phase
            .fields
            .iter()
            .map(|field| format!("{} {}", field.ty, field.name))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

fn authority_to_symbol(
    analysis: &Analysis,
    snapshot: &EventSnapshot,
    authority: &EventLanguageAuthoritySymbol,
) -> Result<Option<EventSymbol>, IdeError> {
    let Some(location) = event_location(analysis, &authority.range)? else {
        return Ok(None);
    };
    let definition = authority.definition.as_ref().and_then(|definition| {
        snapshot
            .definitions()
            .iter()
            .find(|candidate| {
                candidate.name == definition.name
                    && candidate.subject == definition.subject
                    && candidate.phase == definition.phase
                    && physical_sources_equal(&candidate.range.path, &definition.range.path)
                    && candidate.range.start_offset == definition.range.start_offset
            })
            .or(Some(definition))
            .and_then(|candidate| event_location(analysis, &candidate.declaration_range).ok())
            .flatten()
    });
    let name = authority
        .definition
        .as_ref()
        .map(|definition| definition.name.clone())
        .or_else(|| authority.field.clone());
    Ok(Some(EventSymbol {
        kind: authority.kind,
        token: authority.token,
        subject: authority.subject.clone(),
        phase: authority.phase.clone(),
        field: authority.field.clone(),
        location,
        definition,
        name,
    }))
}

fn package_event_snapshot<'a>(
    analysis: &'a Analysis,
    file: &VfsFile,
) -> Result<Option<(&'a Project, EventSnapshot)>, IdeError> {
    let Some(project) = package_project(analysis, file) else {
        return Ok(None);
    };
    let snapshot = analysis
        .event_snapshot(project.id())
        .map_err(to_ide_error)?
        .unwrap_or_else(|| project.event_snapshot().clone());
    if snapshot.plan().is_none()
        && snapshot.schemas().is_empty()
        && snapshot.definitions().is_empty()
        && snapshot.diagnostic().is_none()
    {
        return Ok(None);
    }
    Ok(Some((project, snapshot)))
}

fn package_project<'a>(analysis: &'a Analysis, file: &VfsFile) -> Option<&'a Project> {
    let project = analysis.projects().project_for_path(file.path())?;
    (project.kind() == ProjectKind::Package && project.package().is_some()).then_some(project)
}

fn event_location(
    analysis: &Analysis,
    range: &EventSourceRange,
) -> Result<Option<Location>, IdeError> {
    let Some(file) = analysis.vfs().file_for_path(&range.path) else {
        return Ok(None);
    };
    if !same_path(file.path(), &range.path) {
        return Ok(None);
    }
    Ok(Some(Location {
        document: document_id(file),
        range:    event_range_for_file(file, range.start_offset, range.end_offset),
    }))
}

fn event_range(analysis: &Analysis, range: &EventSourceRange) -> Option<Range> {
    let file = analysis.vfs().file_for_path(&range.path)?;
    Some(event_range_for_file(
        file,
        range.start_offset,
        range.end_offset,
    ))
}

fn event_range_for_file(file: &VfsFile, start: usize, end: usize) -> Range {
    let text = file.source_text();
    let position = text.byte_range_to_position(
        start.min(file.bytes().len())
            ..end
                .min(file.bytes().len())
                .max(start.min(file.bytes().len())),
    );
    Range::new(
        Position::new(position.start.line, position.start.utf16_col),
        Position::new(position.end.line, position.end.utf16_col),
    )
}

fn selection_range_document(analysis: &Analysis, file: &VfsFile) -> DocumentId {
    let _ = analysis;
    document_id(file)
}

fn document_id(file: &VfsFile) -> DocumentId {
    Url::from_file_path(file.path())
        .map(|url| DocumentId::new(url.to_string()))
        .unwrap_or_else(|()| DocumentId::new(file.path().to_string_lossy().into_owned()))
}

fn same_path(left: &Path, right: &Path) -> bool {
    physical_sources_equal(left, right)
}

fn plan_diagnostic(
    file: &VfsFile,
    diagnostic: &CompilerDiagnostic,
    show_unspanned: bool,
) -> Option<Diagnostic> {
    let matches_file = diagnostic
        .file
        .as_deref()
        .is_some_and(|path| same_path(Path::new(path), file.path()));
    if diagnostic.file.is_some() && !matches_file {
        return None;
    }
    if diagnostic.file.is_none()
        && diagnostic.start_offset.is_none()
        && diagnostic.end_offset.is_none()
        && !show_unspanned
    {
        return None;
    }
    Some(compiler_diagnostic(file, diagnostic, "event.plan"))
}

fn compiler_diagnostic(
    file: &VfsFile,
    diagnostic: &CompilerDiagnostic,
    fallback_code: &str,
) -> Diagnostic {
    let start = diagnostic.start_offset.unwrap_or(0).min(file.bytes().len());
    let end = diagnostic
        .end_offset
        .unwrap_or_else(|| start.saturating_add(1))
        .min(file.bytes().len())
        .max(start);
    let range = event_range_for_file(file, start, end);
    let code = diagnostic.code.map_or_else(
        || fallback_code.to_string(),
        |code| format!("{fallback_code}.{code}"),
    );
    Diagnostic {
        range,
        severity: Severity::Error,
        code,
        message: diagnostic.message.clone(),
        source: "nwlsp.event".to_string(),
    }
}

fn dedup_locations(locations: &mut Vec<Location>) {
    locations.sort_by(|left, right| {
        (left.document.clone(), left.range.start, left.range.end).cmp(&(
            right.document.clone(),
            right.range.start,
            right.range.end,
        ))
    });
    locations.dedup();
}

fn check(analysis: &Analysis, cancellation: &CancellationToken) -> Result<(), IdeError> {
    if cancellation.is_canceled() {
        return Err(IdeError("event analysis query cancelled".to_string()));
    }
    analysis.check_cancellation().map_err(to_ide_error)
}

fn to_ide_error(error: AnalysisError) -> IdeError {
    IdeError(error.to_string())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::analysis::{AnalysisHost, Change};

    fn fixture(source: &str) -> (tempfile::TempDir, Analysis, VfsFile) {
        let directory = tempfile::tempdir().expect("fixture directory");
        let manifest = directory.path().join("nwpkg.toml");
        let path = directory.path().join("events.nss");
        fs::write(
            &manifest,
            "[project]\nname = \"events\"\nkind = \"mod\"\n\n[source]\npath = \".\"\n",
        )
        .expect("manifest");
        fs::write(&path, source).expect("source");
        let mut host = AnalysisHost::new();
        let mut change = Change::new();
        change.set_disk_file(
            manifest,
            fs::read(directory.path().join("nwpkg.toml")).expect("manifest bytes"),
        );
        change.set_disk_file(path.clone(), source.as_bytes().to_vec());
        host.apply_change(change).expect("discover package");
        let analysis = host.analysis();
        let file = analysis
            .vfs()
            .file_for_path(&path)
            .expect("event source")
            .clone();
        (directory, analysis, file)
    }

    fn overlay_fixture(base: &str, overlay: &str) -> (tempfile::TempDir, Analysis, VfsFile) {
        let directory = tempfile::tempdir().expect("fixture directory");
        let manifest = directory.path().join("nwpkg.toml");
        let path = directory.path().join("events.nss");
        fs::write(
            &manifest,
            "[project]\nname = \"events\"\nkind = \"mod\"\n\n[source]\npath = \".\"\n",
        )
        .expect("manifest");
        fs::write(&path, base).expect("source");
        let mut host = AnalysisHost::new();
        let mut initial = Change::new();
        initial.set_disk_file(
            manifest.clone(),
            fs::read(&manifest).expect("manifest bytes"),
        );
        initial.set_disk_file(path.clone(), base.as_bytes().to_vec());
        host.apply_change(initial).expect("discover package");
        let mut update = Change::new();
        update.set_overlay(path.clone(), 1, overlay.as_bytes().to_vec());
        host.apply_change(update).expect("apply overlay");
        let analysis = host.analysis();
        let file = analysis
            .vfs()
            .file_for_path(&path)
            .expect("event source")
            .clone();
        (directory, analysis, file)
    }

    fn completion_source_range(file: &VfsFile, completion: &Completion) -> std::ops::Range<usize> {
        let edit = completion.text_edit.as_ref().expect("completion text edit");
        let start = file
            .source_text()
            .position_to_byte(crate::text::TextPosition::new(
                edit.range.start.line,
                edit.range.start.character,
            ));
        let end = file
            .source_text()
            .position_to_byte(crate::text::TextPosition::new(
                edit.range.end.line,
                edit.range.end.character,
            ));
        start..end
    }

    #[test]
    fn detached_sources_have_no_event_facts() {
        let directory = tempfile::tempdir().expect("fixture directory");
        let path = directory.path().join("detached.nss");
        let mut host = AnalysisHost::new();
        let mut change = Change::new();
        change.set_disk_file(path.clone(), b"nwnrs::event! {}".to_vec());
        host.apply_change(change).expect("detached source");
        let analysis = host.analysis();
        let file = analysis.vfs().file_for_path(&path).expect("source");
        let result = event_document_symbols(&analysis, file, &CancellationToken::default())
            .expect("event symbols");
        assert!(result.is_empty());
    }

    #[test]
    fn cancellation_is_observed_before_event_authority_work() {
        let (_directory, analysis, file) = fixture("void Main() {}\n");
        let cancellation = CancellationToken::default();
        cancellation.cancel();
        let error =
            event_document_symbols(&analysis, &file, &cancellation).expect_err("cancelled query");
        assert!(error.0.contains("cancelled"));
    }

    #[test]
    fn schema_document_symbols_use_exact_source_ranges() {
        let source = "nwnrs::event! { ability::change { before NwnrsAbilityChangeBeforeEvent { \
                      object creature; } } }\n";
        let (_directory, analysis, file) = fixture(source);
        let symbols = event_document_symbols(&analysis, &file, &CancellationToken::default())
            .expect("event symbols");
        let schema = symbols
            .iter()
            .find(|symbol| symbol.kind == SymbolKind::Event)
            .expect("event schema symbol");
        let start = source.find("nwnrs::event!").expect("macro");
        assert_eq!(schema.location.range.start.character, start as u32);
        assert!(schema.children.iter().any(|child| child.name == "before"));
    }

    #[test]
    fn event_completion_construct_uses_exact_utf16_replacement() {
        let (_directory, analysis, file) = overlay_fixture("void Main() {}\n", "#[nwnrs::ev");
        let position = file.source_text().byte_to_position(file.bytes().len());
        let completions = event_completions_for_file(
            &analysis,
            &file,
            Position::new(position.line, position.utf16_col),
            &CancellationToken::default(),
        )
        .expect("construct completion");
        let event = completions
            .iter()
            .find(|completion| completion.label == "event")
            .expect("event construct");
        assert_eq!(&file.bytes()[completion_source_range(&file, event)], b"ev");
        assert_eq!(event.kind, CompletionKind::Keyword);
    }
}
