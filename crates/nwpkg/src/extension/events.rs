use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use nwscript::{
    CancellationToken,
    compiler::{CompilerDiagnostic, Lexer, SourceFile, SourceId, Token, TokenKind},
    extension::generation::{
        EventCompletionAnalysis, EventCompletionKind, EventProjectPlan, EventRegistration,
        EventSourceRange, GeneratedEventDispatcher,
    },
    physical_sources_equal,
};

use super::{
    LanguageOperationError, LanguageService, NwScriptSymbolDefinition, PackageConfiguration,
    event_catalog::PackageEventCatalog,
    generation::{
        analyze_event_completion_from_session_with_cancellation,
        generate_event_dispatcher_from_session_with_cancellation,
    },
};
use crate::ResolvedPackageSession;

/// Presentation-neutral compiler completion category for one event attribute.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EventLanguageCompletionKind {
    /// The `event` construct after `nwnrs::`.
    Construct,
    /// A catalog event subject.
    Subject,
    /// A supported phase for the selected subject.
    Phase,
    /// A relationship clause.
    Modifier,
    /// A valid same-lane handler.
    Target,
}

/// Structured event completion supplied by the compiler-owned index.
#[derive(Clone, Debug)]
pub struct EventLanguageCompletionItem {
    /// Inserted identifier.
    pub label:         String,
    /// Semantic item category.
    pub kind:          EventLanguageCompletionItemKind,
    /// Concise semantic detail.
    pub detail:        String,
    /// Source documentation, when available.
    pub documentation: Option<String>,
    /// Stable lane/catalog ordering.
    pub sort_order:    usize,
    /// Exact target definition for relationship candidates.
    pub definition:    Option<NwScriptSymbolDefinition>,
}

/// Semantic category of an event completion item.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EventLanguageCompletionItemKind {
    /// Attribute keyword.
    Keyword,
    /// Event subject.
    Event,
    /// Event phase.
    Phase,
    /// Handler function.
    Function,
}

/// Compiler-owned completions for one active event attribute.
#[derive(Clone, Debug)]
pub struct EventLanguageCompletions {
    /// Active grammar position.
    pub kind:              EventLanguageCompletionKind,
    /// Authored prefix.
    pub prefix:            String,
    /// Inclusive replacement byte offset.
    pub replacement_start: usize,
    /// Exclusive replacement byte offset.
    pub replacement_end:   usize,
    /// Selected subject, when present.
    pub subject:           Option<String>,
    /// Selected phase, when present.
    pub phase:             Option<String>,
    /// Selected relationship modifier, when present.
    pub modifier:          Option<String>,
    /// Valid compiler-owned choices.
    pub items:             Vec<EventLanguageCompletionItem>,
}

/// Completion item returned directly by the immutable event authority.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventLanguageAuthorityCompletionItem {
    /// Inserted identifier.
    pub label:         String,
    /// Semantic item category.
    pub kind:          EventLanguageCompletionItemKind,
    /// Concise semantic detail.
    pub detail:        String,
    /// Source documentation, when available from the event authority.
    pub documentation: Option<String>,
    /// Stable lane/catalog ordering.
    pub sort_order:    usize,
    /// Compiler-owned target definition, when this is a relationship item.
    pub definition:    Option<EventLanguageDefinition>,
}

/// Completion result returned by the package-owned event authority.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventLanguageAuthorityCompletions {
    /// Active grammar position.
    pub kind:              EventLanguageCompletionKind,
    /// Authored identifier prefix.
    pub prefix:            String,
    /// Inclusive replacement byte offset.
    pub replacement_start: usize,
    /// Exclusive replacement byte offset.
    pub replacement_end:   usize,
    /// Selected subject, when present.
    pub subject:           Option<String>,
    /// Selected phase, when present.
    pub phase:             Option<String>,
    /// Selected relationship modifier, when present.
    pub modifier:          Option<String>,
    /// Compiler-owned choices.
    pub items:             Vec<EventLanguageAuthorityCompletionItem>,
}

/// A source-addressable event handler definition emitted by the canonical
/// event project plan.
///
/// This is independent of `LanguageService` and of any editor protocol.
/// Consumers which need a richer ordinary NWScript definition may resolve the
/// range through their own semantic snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventLanguageDefinition {
    /// Exact handler identifier.
    pub name:              String,
    /// Canonical event subject, when this definition is registered.
    pub subject:           String,
    /// Canonical event phase, when this definition is registered.
    pub phase:             String,
    /// Handler identifier range.
    pub range:             EventSourceRange,
    /// Function declaration range.
    pub declaration_range: EventSourceRange,
}

/// Payload field in an authored event schema.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventLanguageSchemaField {
    /// Field type spelling as authored.
    pub ty:         String,
    /// Type token range.
    pub type_range: EventSourceRange,
    /// Field name.
    pub name:       String,
    /// Field-name token range.
    pub name_range: EventSourceRange,
}

/// Phase declaration in an authored event schema.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventLanguageSchemaPhase {
    /// Engine phase name.
    pub phase:             String,
    /// Phase identifier range.
    pub phase_range:       EventSourceRange,
    /// Whether this phase accepts a cancellation action.
    pub cancellable:       bool,
    /// Optional `cancellable` token range.
    pub cancellable_range: Option<EventSourceRange>,
    /// Generated event type name.
    pub event_type:        String,
    /// Event type token range.
    pub event_type_range:  EventSourceRange,
    /// Payload fields in source order.
    pub fields:            Vec<EventLanguageSchemaField>,
}

/// Compiler-owned authored `nwnrs::event!` schema.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventLanguageSchema {
    /// Canonical event subject.
    pub subject:      String,
    /// Catalog family spelling.
    pub family:       String,
    /// Catalog event spelling.
    pub event:        String,
    /// Complete macro invocation range.
    pub macro_range:  EventSourceRange,
    /// Family token range.
    pub family_range: EventSourceRange,
    /// Event token range.
    pub event_range:  EventSourceRange,
    /// Declared phases in source order.
    pub phases:       Vec<EventLanguageSchemaPhase>,
}

/// Immutable package-owned event language facts.
///
/// The event project macro remains the sole authority for registrations,
/// ordering relations, and generated source. This snapshot simply makes its
/// result reusable by analysis hosts and multiple editor clients without
/// retaining a `LanguageService` or mutable package cache.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventLanguageSnapshot {
    /// Canonical event generation plan, including incomplete recovery facts.
    pub plan:               EventProjectPlan,
    /// Generated dispatcher source bytes.
    pub generated_source:   Vec<u8>,
    /// Generated initializer source bytes.
    pub initializer_source: Vec<u8>,
    /// Logical dispatcher name without an extension.
    pub generated_name:     String,
    /// Logical initializer name without an extension.
    pub initializer_name:   String,
    /// All registered handler definitions, deduplicated by physical span.
    pub definitions:        Vec<EventLanguageDefinition>,
    /// Authored event schemas visible in the resolved package session.
    pub schemas:            Vec<EventLanguageSchema>,
}

impl EventLanguageSnapshot {
    /// Returns the event handler definition at an exact physical location.
    #[must_use]
    pub fn definition_at(&self, path: &Path, offset: usize) -> Option<&EventLanguageDefinition> {
        self.definitions.iter().find(|definition| {
            physical_sources_equal(&definition.range.path, path)
                && range_contains(&definition.range, offset)
        })
    }
}

/// Builds immutable event language facts from an already-resolved package
/// session.
///
/// This is the package/language authority boundary used by `nwlsp`. It does
/// not read editor state, construct protocol types, or invoke the legacy
/// worker/service stack.
pub fn event_language_snapshot_from_session_with_cancellation(
    session: &ResolvedPackageSession,
    cancellation: &CancellationToken,
) -> Result<Option<EventLanguageSnapshot>, Box<CompilerDiagnostic>> {
    let Some(dispatcher) =
        generate_event_dispatcher_from_session_with_cancellation(session, cancellation)?
    else {
        return Ok(None);
    };
    Ok(Some(event_language_snapshot(&dispatcher, session)))
}

fn event_language_snapshot(
    dispatcher: &GeneratedEventDispatcher,
    session: &ResolvedPackageSession,
) -> EventLanguageSnapshot {
    let mut seen = BTreeSet::new();
    let definitions = dispatcher
        .plan
        .registrations
        .iter()
        .filter_map(|registration| {
            let key = (
                registration.handler_range.path.clone(),
                registration.handler_range.start_offset,
                registration.handler_range.end_offset,
            );
            seen.insert(key).then(|| EventLanguageDefinition {
                name:              registration.handler.clone(),
                subject:           registration.subject.clone(),
                phase:             registration.phase.clone(),
                range:             registration.handler_range.clone(),
                declaration_range: registration.declaration_range.clone(),
            })
        })
        .collect();
    let mut schemas = Vec::new();
    for (source_index, (path, bytes)) in session.sources().iter().enumerate() {
        let source = SourceFile::new(
            SourceId::new(u32::try_from(source_index).unwrap_or(u32::MAX)),
            path.display().to_string(),
            bytes.to_vec(),
        );
        if let Ok(source_schemas) = event_schema_facts(&source) {
            schemas.extend(source_schemas);
        }
    }
    EventLanguageSnapshot {
        plan: dispatcher.plan.clone(),
        generated_source: dispatcher.source.as_bytes().to_vec(),
        initializer_source: dispatcher.initializer_source.as_bytes().to_vec(),
        generated_name: dispatcher.name.clone(),
        initializer_name: dispatcher.initializer_name.clone(),
        definitions,
        schemas,
    }
}

/// Computes event completions directly from an immutable package session.
///
/// The result contains compiler-owned source ranges for relationship targets;
/// no language-service index or protocol conversion is involved.
pub fn event_completions_from_session_with_cancellation(
    session: &ResolvedPackageSession,
    source_path: &Path,
    cursor_offset: usize,
    cancellation: &CancellationToken,
) -> Result<Option<EventLanguageAuthorityCompletions>, Box<CompilerDiagnostic>> {
    let catalog = PackageEventCatalog::from_session(session, cancellation)
        .map_err(super::event_catalog::catalog_diagnostic)?;
    let analysis = analyze_event_completion_from_session_with_cancellation(
        session,
        source_path,
        cursor_offset,
        cancellation,
    )?;
    Ok(analysis.map(|analysis| event_completions_from_analysis(analysis, &catalog)))
}

fn event_completions_from_analysis(
    analysis: EventCompletionAnalysis,
    catalog: &PackageEventCatalog,
) -> EventLanguageAuthorityCompletions {
    let mut items = Vec::new();
    match analysis.context.kind {
        EventCompletionKind::Construct => {
            items.push(EventLanguageAuthorityCompletionItem {
                label:         "event".to_string(),
                kind:          EventLanguageCompletionItemKind::Keyword,
                detail:        "Canonical nwnrs event registration".to_string(),
                documentation: None,
                sort_order:    0,
                definition:    None,
            });
        }
        EventCompletionKind::Subject => {
            let mut subjects = Vec::new();
            for event in catalog.routes() {
                if !subjects.contains(&event.subject) {
                    subjects.push(event.subject.clone());
                }
            }
            items.extend(
                subjects
                    .into_iter()
                    .enumerate()
                    .map(
                        |(sort_order, subject)| EventLanguageAuthorityCompletionItem {
                            label: subject.to_string(),
                            kind: EventLanguageCompletionItemKind::Event,
                            detail: "nwnrs event subject".to_string(),
                            documentation: None,
                            sort_order,
                            definition: None,
                        },
                    ),
            );
        }
        EventCompletionKind::Phase => {
            items.extend(
                catalog
                    .routes()
                    .iter()
                    .filter(|event| {
                        analysis.context.subject.as_deref() == Some(event.subject.as_str())
                    })
                    .enumerate()
                    .map(|(sort_order, event)| EventLanguageAuthorityCompletionItem {
                        label: event.phase.clone(),
                        kind: EventLanguageCompletionItemKind::Phase,
                        detail: event.name.clone(),
                        documentation: None,
                        sort_order,
                        definition: None,
                    }),
            );
        }
        EventCompletionKind::Modifier => {
            items.extend(["before", "after"].into_iter().enumerate().map(
                |(sort_order, modifier)| EventLanguageAuthorityCompletionItem {
                    label: modifier.to_string(),
                    kind: EventLanguageCompletionItemKind::Keyword,
                    detail: format!("Order this handler {modifier} same-lane handlers"),
                    documentation: None,
                    sort_order,
                    definition: None,
                },
            ));
        }
        EventCompletionKind::Target => {
            items.extend(analysis.candidates.into_iter().map(|candidate| {
                let declaration_range = analysis
                    .plan
                    .as_ref()
                    .and_then(|plan| {
                        plan.registrations.iter().find(|registration| {
                            registration.handler == candidate.handler
                                && registration.subject
                                    == analysis.context.subject.as_deref().unwrap_or_default()
                                && registration.phase
                                    == analysis.context.phase.as_deref().unwrap_or_default()
                                && registration.handler_range == candidate.definition
                        })
                    })
                    .map_or_else(
                        || candidate.definition.clone(),
                        |registration| registration.declaration_range.clone(),
                    );
                EventLanguageAuthorityCompletionItem {
                    label:         candidate.handler.clone(),
                    kind:          EventLanguageCompletionItemKind::Function,
                    detail:        format!(
                        "{}::{} handler",
                        analysis.context.subject.as_deref().unwrap_or_default(),
                        analysis.context.phase.as_deref().unwrap_or_default()
                    ),
                    documentation: None,
                    sort_order:    candidate.sort_order,
                    definition:    Some(EventLanguageDefinition {
                        name: candidate.handler,
                        subject: analysis.context.subject.clone().unwrap_or_default(),
                        phase: analysis.context.phase.clone().unwrap_or_default(),
                        range: candidate.definition.clone(),
                        declaration_range,
                    }),
                }
            }));
        }
    }
    EventLanguageAuthorityCompletions {
        kind: event_completion_kind(analysis.context.kind),
        prefix: analysis.context.prefix,
        replacement_start: analysis.context.replacement_start,
        replacement_end: analysis.context.replacement_end,
        subject: analysis.context.subject,
        phase: analysis.context.phase,
        modifier: analysis.context.modifier,
        items,
    }
}

/// Resolved event token category.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EventLanguageSymbolKind {
    /// Catalog subject or phase.
    Route,
    /// Relationship handler target.
    Handler,
    /// A token authored inside an `nwnrs::event!` schema.
    Schema,
}

/// Exact token within resolved event syntax.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EventLanguageSymbolToken {
    /// The built-in `nwnrs::event!` macro path.
    Macro,
    /// Family component in a schema route.
    Family,
    /// Event component in a schema route.
    Event,
    /// Subject identifier.
    Subject,
    /// Phase identifier.
    Phase,
    /// `source` schema keyword.
    Source,
    /// `event_script` source kind.
    SourceKind,
    /// Exact `EVENT_SCRIPT_*` source constant.
    SourceConstant,
    /// `cancellable` phase capability.
    Cancellable,
    /// Phase-specific generated event type.
    EventType,
    /// Type of one payload field.
    FieldType,
    /// Name of one payload field.
    Field,
    /// Relationship target identifier.
    Handler,
}

/// Compiler-owned event symbol resolution result.
#[derive(Clone, Debug)]
pub struct EventLanguageSymbol {
    /// Resolved semantic category.
    pub kind:       EventLanguageSymbolKind,
    /// Canonical event subject.
    pub subject:    String,
    /// Canonical event phase.
    pub phase:      Option<String>,
    /// Exact token under the cursor.
    pub token:      EventLanguageSymbolToken,
    /// Exact compiler source range.
    pub range:      EventSourceRange,
    /// Payload field associated with a field or field-type token.
    pub field:      Option<String>,
    /// Handler definition for relationship targets.
    pub definition: Option<NwScriptSymbolDefinition>,
}

/// Pure event-authority symbol result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventLanguageAuthoritySymbol {
    /// Resolved semantic category.
    pub kind:       EventLanguageSymbolKind,
    /// Canonical event subject.
    pub subject:    String,
    /// Canonical event phase.
    pub phase:      Option<String>,
    /// Exact token under the cursor.
    pub token:      EventLanguageSymbolToken,
    /// Exact compiler source range.
    pub range:      EventSourceRange,
    /// Payload field associated with a field or field-type token.
    pub field:      Option<String>,
    /// Compiler-owned handler definition, when this is a relationship target.
    pub definition: Option<EventLanguageDefinition>,
}

/// Resolves an event schema token from one exact source buffer.
///
/// The source buffer is supplied by the caller so this function remains
/// useful for overlays, generated inputs, and non-filesystem analysis.
pub fn resolve_event_schema_symbol_in_source(
    source: &SourceFile,
    cursor_offset: usize,
) -> Result<Option<EventLanguageAuthoritySymbol>, String> {
    resolve_event_schema_authority_source_symbol(source, cursor_offset)
}

/// Resolves a route or relationship target from a compiler-owned event plan.
///
/// This function never opens a file or consults `LanguageService`; all source
/// locations come directly from the canonical event plan.
#[must_use]
pub fn resolve_event_symbol_from_plan(
    plan: &EventProjectPlan,
    source_path: &Path,
    cursor_offset: usize,
) -> Option<EventLanguageAuthoritySymbol> {
    for registration in &plan.registrations {
        if !physical_sources_equal(&registration.handler_range.path, source_path) {
            continue;
        }
        if range_contains(&registration.subject_range, cursor_offset) {
            return Some(route_symbol(
                registration,
                EventLanguageSymbolToken::Subject,
                registration.subject_range.clone(),
            ));
        }
        if range_contains(&registration.phase_range, cursor_offset) {
            return Some(route_symbol(
                registration,
                EventLanguageSymbolToken::Phase,
                registration.phase_range.clone(),
            ));
        }
        for relation in registration.before.iter().chain(&registration.after) {
            if !range_contains(&relation.range, cursor_offset) {
                continue;
            }
            let definition_range = plan
                .registrations
                .iter()
                .find(|candidate| {
                    candidate.subject == registration.subject
                        && candidate.phase == registration.phase
                        && candidate.handler == relation.target
                })
                .map(|target| target.handler_range.clone());
            return Some(EventLanguageAuthoritySymbol {
                kind:       EventLanguageSymbolKind::Handler,
                subject:    registration.subject.clone(),
                phase:      Some(registration.phase.clone()),
                token:      EventLanguageSymbolToken::Handler,
                range:      relation.range.clone(),
                field:      None,
                definition: definition_range.map(|range| EventLanguageDefinition {
                    name:              relation.target.clone(),
                    subject:           registration.subject.clone(),
                    phase:             registration.phase.clone(),
                    range:             range.clone(),
                    declaration_range: range,
                }),
            });
        }
    }
    None
}

/// Resolves an event symbol from an immutable package session.
///
/// Strict project generation is preferred. If the active source is incomplete
/// but the event recovery authority can still construct a plan, that plan is
/// used for the editor result and never enters compiler code generation.
pub fn resolve_event_symbol_from_session_with_cancellation(
    session: &ResolvedPackageSession,
    source_path: &Path,
    cursor_offset: usize,
    cancellation: &CancellationToken,
) -> Result<Option<EventLanguageAuthoritySymbol>, Box<CompilerDiagnostic>> {
    cancellation
        .check()
        .map_err(|error| Box::new(event_plain_diagnostic(error.to_string())))?;
    let bytes = session
        .read_source_with_cancellation(source_path, cancellation)
        .map_err(|error| Box::new(event_plain_diagnostic(error.to_string())))?;
    let source = SourceFile::new(SourceId::new(0), source_path.display().to_string(), bytes);
    if let Some(symbol) = resolve_event_schema_authority_source_symbol(&source, cursor_offset)
        .map_err(|error| Box::new(event_plain_diagnostic(error)))?
    {
        return Ok(Some(symbol));
    }
    let plan = match generate_event_dispatcher_from_session_with_cancellation(session, cancellation)
    {
        Ok(Some(dispatcher)) => dispatcher.plan,
        Ok(None) => return Ok(None),
        Err(strict_error) => {
            let Some(recovery) = analyze_event_completion_from_session_with_cancellation(
                session,
                source_path,
                cursor_offset,
                cancellation,
            )?
            .and_then(|analysis| analysis.plan) else {
                return Err(strict_error);
            };
            recovery
        }
    };
    cancellation
        .check()
        .map_err(|error| Box::new(event_plain_diagnostic(error.to_string())))?;
    Ok(resolve_event_symbol_from_plan(
        &plan,
        source_path,
        cursor_offset,
    ))
}

impl LanguageService {
    /// Returns compiler-owned event completions for one synchronized document.
    pub fn event_completions_at(
        &self,
        configuration: &PackageConfiguration,
        cursor_offset: usize,
        cancellation: &CancellationToken,
    ) -> Result<Option<EventLanguageCompletions>, LanguageOperationError> {
        let Some(analysis) = self.event_recovery(configuration, cursor_offset, cancellation)?
        else {
            return Ok(None);
        };
        let catalog = self.event_catalog(configuration, cancellation)?;
        let authority = event_completions_from_analysis(analysis, &catalog);
        let items = authority
            .items
            .into_iter()
            .map(|item| {
                let definition = match item.definition.as_ref() {
                    Some(authority_definition) => self.exact_event_handler_definition(
                        configuration,
                        &authority_definition.name,
                        &authority_definition.range,
                        cancellation,
                    )?,
                    None => None,
                };
                Ok(EventLanguageCompletionItem {
                    label: item.label,
                    kind: item.kind,
                    detail: item.detail,
                    documentation: definition
                        .as_ref()
                        .and_then(|definition| definition.documentation.clone())
                        .or(item.documentation),
                    sort_order: item.sort_order,
                    definition,
                })
            })
            .collect::<Result<Vec<_>, LanguageOperationError>>()?;
        Ok(Some(EventLanguageCompletions {
            kind: authority.kind,
            prefix: authority.prefix,
            replacement_start: authority.replacement_start,
            replacement_end: authority.replacement_end,
            subject: authority.subject,
            phase: authority.phase,
            modifier: authority.modifier,
            items,
        }))
    }

    fn event_catalog(
        &self,
        configuration: &PackageConfiguration,
        cancellation: &CancellationToken,
    ) -> Result<PackageEventCatalog, LanguageOperationError> {
        self.resolved_event_catalog(configuration, cancellation)
    }

    /// Resolves an event schema token, catalog route, or exact same-lane
    /// relationship target.
    pub fn resolve_event_symbol_at(
        &self,
        configuration: &PackageConfiguration,
        cursor_offset: usize,
        cancellation: &CancellationToken,
    ) -> Result<Option<EventLanguageSymbol>, LanguageOperationError> {
        cancellation.check()?;
        if let Some(symbol) = self.resolve_event_schema_symbol(configuration, cursor_offset)? {
            return Ok(Some(symbol));
        }
        let plan = match self.strict_event_plan(configuration, cancellation) {
            Ok(Some(plan)) => plan,
            Ok(None) => return Ok(None),
            Err(strict_error) => self
                .event_recovery(configuration, cursor_offset, cancellation)?
                .and_then(|analysis| analysis.plan.map(std::sync::Arc::new))
                .ok_or(strict_error)?,
        };
        let authority =
            resolve_event_symbol_from_plan(&plan, &configuration.source_path, cursor_offset);
        let Some(authority) = authority else {
            return Ok(None);
        };
        let mut symbol = legacy_event_symbol(authority.clone());
        if authority.token == EventLanguageSymbolToken::Handler
            && let Some(definition) = authority.definition.as_ref()
        {
            symbol.definition = self.exact_event_handler_definition(
                configuration,
                &definition.name,
                &definition.range,
                cancellation,
            )?;
        }
        Ok(Some(symbol))
    }

    fn resolve_event_schema_symbol(
        &self,
        configuration: &PackageConfiguration,
        cursor_offset: usize,
    ) -> Result<Option<EventLanguageSymbol>, LanguageOperationError> {
        if !configuration.source_path.is_absolute() {
            return Ok(None);
        }
        let bytes = match self.document(&configuration.source_path)? {
            Some(document) => document.bytes.map_or_else(
                || {
                    Err(format!(
                        "open NWScript document {} is not representable as Windows-1252",
                        document.path.display()
                    ))
                },
                |bytes| Ok(bytes.to_vec()),
            )?,
            None => fs::read(&configuration.source_path).map_err(|error| {
                format!(
                    "failed to read event schema {}: {error}",
                    configuration.source_path.display()
                )
            })?,
        };
        let source = SourceFile::new(
            SourceId::new(0),
            configuration.source_path.to_string_lossy(),
            bytes,
        );
        resolve_event_schema_source_symbol(&source, cursor_offset)
            .map_err(LanguageOperationError::from)
    }

    fn exact_event_handler_definition(
        &self,
        configuration: &PackageConfiguration,
        handler: &str,
        range: &EventSourceRange,
        cancellation: &CancellationToken,
    ) -> Result<Option<NwScriptSymbolDefinition>, LanguageOperationError> {
        let mut query = configuration.clone();
        query.source_path = range.path.clone();
        Ok(self
            .definitions(&query, handler.to_string(), None, Some(cancellation))?
            .into_iter()
            .find(|definition| {
                definition.name == handler
                    && physical_sources_equal(&definition.path, &range.path)
                    && definition.start_line == range.start_line
            }))
    }
}

fn resolve_event_schema_source_symbol(
    source: &SourceFile,
    cursor_offset: usize,
) -> Result<Option<EventLanguageSymbol>, String> {
    resolve_event_schema_authority_source_symbol(source, cursor_offset)
        .map(|symbol| symbol.map(legacy_event_symbol))
}

fn resolve_event_schema_authority_source_symbol(
    source: &SourceFile,
    cursor_offset: usize,
) -> Result<Option<EventLanguageAuthoritySymbol>, String> {
    let tokens = Lexer::new(source.id, source.bytes())
        .lex_all()
        .map_err(|error| format!("failed to lex event schema: {error}"))?;
    let Some(target_index) = tokens.iter().position(|token| {
        token.kind != TokenKind::Eof
            && cursor_offset >= token.span.start
            && cursor_offset < token.span.end
    }) else {
        return Ok(None);
    };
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
            index += 1;
            continue;
        };
        if target_index < index || target_index > schema_end {
            index = schema_end.saturating_add(1);
            continue;
        }
        let family_index = index + 6;
        let event_index = index + 9;
        let body_index = index + 10;
        let (Some(family), Some(event), Some(body)) = (
            tokens.get(family_index),
            tokens.get(event_index),
            tokens.get(body_index),
        ) else {
            return Ok(None);
        };
        if family.kind != TokenKind::Identifier
            || tokens
                .get(family_index + 1)
                .is_none_or(|token| token.kind != TokenKind::Colon)
            || tokens
                .get(family_index + 2)
                .is_none_or(|token| token.kind != TokenKind::Colon)
            || event.kind != TokenKind::Identifier
            || body.kind != TokenKind::LeftBrace
        {
            return Ok(None);
        }
        let Some(body_end) = token_group_end(
            &tokens,
            body_index,
            TokenKind::LeftBrace,
            TokenKind::RightBrace,
        ) else {
            return Ok(None);
        };
        let subject = format!("{}_{}", family.text, event.text);
        if matches!(target_index, value if value == index || value == index + 3) {
            return schema_symbol(
                source,
                tokens.get(target_index),
                &subject,
                None,
                EventLanguageSymbolToken::Macro,
                None,
            );
        }
        if target_index == family_index {
            return schema_symbol(
                source,
                Some(family),
                &subject,
                None,
                EventLanguageSymbolToken::Family,
                None,
            );
        }
        if target_index == event_index {
            return schema_symbol(
                source,
                Some(event),
                &subject,
                None,
                EventLanguageSymbolToken::Event,
                None,
            );
        }
        return resolve_event_schema_body_symbol(
            source,
            &tokens,
            body_index + 1,
            body_end,
            target_index,
            &subject,
        );
    }
    Ok(None)
}

fn event_schema_facts(source: &SourceFile) -> Result<Vec<EventLanguageSchema>, String> {
    let tokens = Lexer::new(source.id, source.bytes())
        .lex_all()
        .map_err(|error| format!("failed to lex event schema: {error}"))?;
    let mut schemas = Vec::new();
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
            index += 1;
            continue;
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
            index = schema_end.saturating_add(1);
            continue;
        }
        let Some(body_end) = token_group_end(
            &tokens,
            body_index,
            TokenKind::LeftBrace,
            TokenKind::RightBrace,
        ) else {
            index = schema_end.saturating_add(1);
            continue;
        };
        let macro_start = tokens
            .get(index)
            .ok_or_else(|| "event schema macro is outside its source".to_string())?;
        let macro_end_index = index
            .checked_add(4)
            .ok_or_else(|| "event schema macro is outside its source".to_string())?;
        let macro_end = tokens
            .get(macro_end_index)
            .ok_or_else(|| "event schema macro is outside its source".to_string())?;
        let subject = format!("{}_{}", family.text, event.text);
        let mut phases = Vec::new();
        let mut cursor = body_index + 1;
        while cursor < body_end {
            let Some(phase_token) = tokens.get(cursor) else {
                break;
            };
            if phase_token.kind == TokenKind::Identifier && phase_token.text == "source" {
                cursor = cursor.saturating_add(1);
                continue;
            }
            if phase_token.kind != TokenKind::Identifier
                || !matches!(phase_token.text.as_str(), "before" | "after")
            {
                cursor += 1;
                continue;
            }
            let phase = phase_token.text.clone();
            cursor += 1;
            let cancellable = tokens.get(cursor).is_some_and(|token| {
                token.kind == TokenKind::Identifier && token.text == "cancellable"
            });
            let cancellable_range = cancellable
                .then(|| {
                    tokens
                        .get(cursor)
                        .and_then(|token| source_range(source, token))
                })
                .flatten();
            if cancellable {
                cursor += 1;
            }
            let (Some(event_type), Some(fields_open)) =
                (tokens.get(cursor), tokens.get(cursor + 1))
            else {
                break;
            };
            if event_type.kind != TokenKind::Identifier || fields_open.kind != TokenKind::LeftBrace
            {
                cursor += 1;
                continue;
            }
            let Some(fields_end) = token_group_end(
                &tokens,
                cursor + 1,
                TokenKind::LeftBrace,
                TokenKind::RightBrace,
            ) else {
                break;
            };
            let mut fields = Vec::new();
            let mut field_index = cursor + 2;
            while field_index + 1 < fields_end {
                let (Some(field_type), Some(field_name)) =
                    (tokens.get(field_index), tokens.get(field_index + 1))
                else {
                    break;
                };
                if field_name.kind == TokenKind::Identifier {
                    let (Some(type_range), Some(name_range)) = (
                        source_range(source, field_type),
                        source_range(source, field_name),
                    ) else {
                        field_index += 1;
                        continue;
                    };
                    fields.push(EventLanguageSchemaField {
                        ty: field_type.text.clone(),
                        type_range,
                        name: field_name.text.clone(),
                        name_range,
                    });
                    field_index += 2;
                    if tokens
                        .get(field_index)
                        .is_some_and(|token| token.kind == TokenKind::Semicolon)
                    {
                        field_index += 1;
                    }
                } else {
                    field_index += 1;
                }
            }
            phases.push(EventLanguageSchemaPhase {
                phase,
                phase_range: source_range(source, phase_token)
                    .ok_or_else(|| "event schema phase is outside its source".to_string())?,
                cancellable,
                cancellable_range,
                event_type: event_type.text.clone(),
                event_type_range: source_range(source, event_type)
                    .ok_or_else(|| "event schema type is outside its source".to_string())?,
                fields,
            });
            cursor = fields_end.saturating_add(1);
        }
        schemas.push(EventLanguageSchema {
            subject,
            family: family.text.clone(),
            event: event.text.clone(),
            macro_range: source_range_from_offsets(
                source,
                macro_start.span.start,
                macro_end.span.end,
            )?,
            family_range: source_range(source, family)
                .ok_or_else(|| "event schema family is outside its source".to_string())?,
            event_range: source_range(source, event)
                .ok_or_else(|| "event schema event is outside its source".to_string())?,
            phases,
        });
        index = schema_end.saturating_add(1);
    }
    Ok(schemas)
}

fn source_range(source: &SourceFile, token: &Token) -> Option<EventSourceRange> {
    source_range_from_offsets(source, token.span.start, token.span.end).ok()
}

fn source_range_from_offsets(
    source: &SourceFile,
    start_offset: usize,
    end_offset: usize,
) -> Result<EventSourceRange, String> {
    let start = source
        .location(start_offset)
        .ok_or_else(|| "event schema range starts outside its source".to_string())?;
    let end = source
        .location(end_offset.min(source.len()))
        .ok_or_else(|| "event schema range ends outside its source".to_string())?;
    Ok(EventSourceRange {
        path: PathBuf::from(&source.name),
        start_offset,
        end_offset,
        start_line: start.line,
        start_column: start.column,
        end_line: end.line,
        end_column: end.column,
    })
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

fn resolve_event_schema_body_symbol(
    source: &SourceFile,
    tokens: &[Token],
    start: usize,
    end: usize,
    target_index: usize,
    subject: &str,
) -> Result<Option<EventLanguageAuthoritySymbol>, String> {
    let mut cursor = start;
    while cursor < end {
        let Some(token) = tokens.get(cursor) else {
            break;
        };
        if token.kind == TokenKind::Identifier && token.text == "source" {
            if target_index == cursor {
                return schema_symbol(
                    source,
                    Some(token),
                    subject,
                    None,
                    EventLanguageSymbolToken::Source,
                    None,
                );
            }
            if let Some(source_kind) = tokens.get(cursor + 1)
                && source_kind.kind == TokenKind::Identifier
                && source_kind.text == "event_script"
            {
                if target_index == cursor + 1 {
                    return schema_symbol(
                        source,
                        Some(source_kind),
                        subject,
                        None,
                        EventLanguageSymbolToken::SourceKind,
                        None,
                    );
                }
                if let Some(opener) = tokens.get(cursor + 2)
                    && opener.kind == TokenKind::LeftParen
                    && let Some(arguments_end) = token_group_end(
                        tokens,
                        cursor + 2,
                        TokenKind::LeftParen,
                        TokenKind::RightParen,
                    )
                {
                    if target_index > cursor + 2 && target_index < arguments_end {
                        return schema_symbol(
                            source,
                            tokens.get(target_index),
                            subject,
                            None,
                            EventLanguageSymbolToken::SourceConstant,
                            None,
                        );
                    }
                    cursor = arguments_end.saturating_add(1);
                    continue;
                }
            }
        }
        if token.kind != TokenKind::Identifier || !matches!(token.text.as_str(), "before" | "after")
        {
            cursor += 1;
            continue;
        }
        let phase = token.text.as_str();
        if target_index == cursor {
            return schema_symbol(
                source,
                Some(token),
                subject,
                Some(phase),
                EventLanguageSymbolToken::Phase,
                None,
            );
        }
        let mut type_index = cursor + 1;
        if let Some(cancellable) = tokens.get(type_index)
            && cancellable.kind == TokenKind::Identifier
            && cancellable.text == "cancellable"
        {
            if target_index == type_index {
                return schema_symbol(
                    source,
                    Some(cancellable),
                    subject,
                    Some(phase),
                    EventLanguageSymbolToken::Cancellable,
                    None,
                );
            }
            type_index += 1;
        }
        let (Some(event_type), Some(fields_opener)) =
            (tokens.get(type_index), tokens.get(type_index + 1))
        else {
            return Ok(None);
        };
        if event_type.kind != TokenKind::Identifier || fields_opener.kind != TokenKind::LeftBrace {
            cursor += 1;
            continue;
        }
        if target_index == type_index {
            return schema_symbol(
                source,
                Some(event_type),
                subject,
                Some(phase),
                EventLanguageSymbolToken::EventType,
                None,
            );
        }
        let Some(fields_end) = token_group_end(
            tokens,
            type_index + 1,
            TokenKind::LeftBrace,
            TokenKind::RightBrace,
        ) else {
            return Ok(None);
        };
        let mut field_index = type_index + 2;
        while field_index + 1 < fields_end {
            let (Some(field_type), Some(field_name)) =
                (tokens.get(field_index), tokens.get(field_index + 1))
            else {
                break;
            };
            if field_name.kind == TokenKind::Identifier {
                if target_index == field_index {
                    return schema_symbol(
                        source,
                        Some(field_type),
                        subject,
                        Some(phase),
                        EventLanguageSymbolToken::FieldType,
                        Some(field_name.text.as_str()),
                    );
                }
                if target_index == field_index + 1 {
                    return schema_symbol(
                        source,
                        Some(field_name),
                        subject,
                        Some(phase),
                        EventLanguageSymbolToken::Field,
                        Some(field_name.text.as_str()),
                    );
                }
                field_index += 2;
                if tokens
                    .get(field_index)
                    .is_some_and(|terminator| terminator.kind == TokenKind::Semicolon)
                {
                    field_index += 1;
                }
            } else {
                field_index += 1;
            }
        }
        cursor = fields_end.saturating_add(1);
    }
    Ok(None)
}

fn schema_symbol(
    source: &SourceFile,
    token: Option<&Token>,
    subject: &str,
    phase: Option<&str>,
    token_kind: EventLanguageSymbolToken,
    field: Option<&str>,
) -> Result<Option<EventLanguageAuthoritySymbol>, String> {
    let Some(token) = token else {
        return Ok(None);
    };
    let start = source
        .location(token.span.start)
        .ok_or_else(|| "event schema symbol starts outside its source".to_string())?;
    let end = source
        .location(token.span.end.min(source.len()))
        .ok_or_else(|| "event schema symbol ends outside its source".to_string())?;
    Ok(Some(EventLanguageAuthoritySymbol {
        kind:       EventLanguageSymbolKind::Schema,
        subject:    subject.to_string(),
        phase:      phase.map(str::to_string),
        token:      token_kind,
        range:      EventSourceRange {
            path:         PathBuf::from(&source.name),
            start_offset: token.span.start,
            end_offset:   token.span.end,
            start_line:   start.line,
            start_column: start.column,
            end_line:     end.line,
            end_column:   end.column,
        },
        field:      field.map(str::to_string),
        definition: None,
    }))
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

fn route_symbol(
    registration: &EventRegistration,
    token: EventLanguageSymbolToken,
    range: EventSourceRange,
) -> EventLanguageAuthoritySymbol {
    EventLanguageAuthoritySymbol {
        kind: EventLanguageSymbolKind::Route,
        subject: registration.subject.clone(),
        phase: Some(registration.phase.clone()),
        token,
        range,
        field: None,
        definition: None,
    }
}

fn legacy_event_symbol(symbol: EventLanguageAuthoritySymbol) -> EventLanguageSymbol {
    EventLanguageSymbol {
        kind:       symbol.kind,
        subject:    symbol.subject,
        phase:      symbol.phase,
        token:      symbol.token,
        range:      symbol.range,
        field:      symbol.field,
        definition: None,
    }
}

const fn event_completion_kind(kind: EventCompletionKind) -> EventLanguageCompletionKind {
    match kind {
        EventCompletionKind::Construct => EventLanguageCompletionKind::Construct,
        EventCompletionKind::Subject => EventLanguageCompletionKind::Subject,
        EventCompletionKind::Phase => EventLanguageCompletionKind::Phase,
        EventCompletionKind::Modifier => EventLanguageCompletionKind::Modifier,
        EventCompletionKind::Target => EventLanguageCompletionKind::Target,
    }
}

fn range_contains(range: &EventSourceRange, offset: usize) -> bool {
    offset >= range.start_offset && offset < range.end_offset
}

fn event_plain_diagnostic(message: impl Into<String>) -> CompilerDiagnostic {
    CompilerDiagnostic {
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
    }
}

/// Returns a package configuration targeting a specific event handler source.
#[must_use]
pub fn event_handler_configuration(
    base: &PackageConfiguration,
    path: PathBuf,
) -> PackageConfiguration {
    let mut result = base.clone();
    result.source_path = path;
    result
}

#[cfg(test)]
mod tests {
    use nwscript::compiler::{SourceFile, SourceId};

    use super::{
        EventLanguageSymbolKind, EventLanguageSymbolToken, resolve_event_schema_source_symbol,
    };

    const SCHEMA: &str = r#"nwnrs::event! {
    ability::change {
        before NwnrsAbilityChangeBeforeEvent {
            object creature;
            int depth;
        }

        after NwnrsAbilityChangeAfterEvent {
            int modifier;
        }
    }
}
"#;

    #[test]
    fn resolves_every_authored_event_schema_token_without_generated_offsets() {
        let source = SourceFile::new(SourceId::new(0), "ability.nss", SCHEMA.as_bytes().to_vec());
        let cases = [
            ("event!", EventLanguageSymbolToken::Macro, None, None),
            ("ability::", EventLanguageSymbolToken::Family, None, None),
            ("change {", EventLanguageSymbolToken::Event, None, None),
            (
                "before ",
                EventLanguageSymbolToken::Phase,
                Some("before"),
                None,
            ),
            (
                "NwnrsAbilityChangeBeforeEvent",
                EventLanguageSymbolToken::EventType,
                Some("before"),
                None,
            ),
            (
                "creature;",
                EventLanguageSymbolToken::Field,
                Some("before"),
                Some("creature"),
            ),
            (
                "after ",
                EventLanguageSymbolToken::Phase,
                Some("after"),
                None,
            ),
            (
                "modifier;",
                EventLanguageSymbolToken::Field,
                Some("after"),
                Some("modifier"),
            ),
        ];
        for (needle, token, phase, field) in cases {
            let offset = SCHEMA.find(needle).expect("schema token offset");
            let symbol = resolve_event_schema_source_symbol(&source, offset)
                .expect("resolve schema symbol")
                .expect("schema token must resolve");
            assert_eq!(symbol.kind, EventLanguageSymbolKind::Schema);
            assert_eq!(symbol.subject, "ability_change");
            assert_eq!(symbol.token, token);
            assert_eq!(symbol.phase.as_deref(), phase);
            assert_eq!(symbol.field.as_deref(), field);
            assert_eq!(symbol.range.start_offset, offset);
        }
    }
}
