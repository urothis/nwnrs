//! Queries callers, callees and reference counts through [`RootSymbolIndex`].
//! Each item stores a symbol ID and selection span. A shared include yields one
//! result per compilation root, while counts combine occurrences at the same
//! physical location.

use std::collections::{BTreeMap, BTreeSet};

use super::{
    Analysis, AnalysisError, RootContextId, RootSemanticContext, SemanticDefinition, SemanticSpan,
    event_queries, semantic::SemanticFunctionRole,
};
use crate::{
    ide::{
        CallHierarchyCall, CallHierarchyItem, CancellationToken, CodeLens, Command, CommandResult,
        IdeError, Location, Position, Range, SymbolKind,
    },
    vfs::{FileId, VfsFile},
};

/// Stable server-owned command used by reference-count lenses.
pub(crate) const SHOW_REFERENCES_COMMAND: &str = "nwlsp.showReferences";

/// Execute the analysis-owned reference-count command emitted by
/// [`code_lenses_for_file`].
///
/// The first argument is an opaque, context-preserving lens identity. The
/// displayed count and root count are treated as stale display metadata: the
/// current immutable snapshot recomputes the locations, so a lens clicked after
/// an edit never opens an obsolete set of references.
pub(crate) fn execute_command(
    analysis: &Analysis,
    command: &str,
    arguments: &[String],
    cancellation: &CancellationToken,
) -> Result<Option<CommandResult>, IdeError> {
    check(analysis, cancellation)?;
    if command != SHOW_REFERENCES_COMMAND {
        return Ok(None);
    }
    if arguments.len() != 3 {
        return Err(IdeError(
            "nwlsp.showReferences requires lens identity, count, and root count".to_string(),
        ));
    }
    // Parse the display metadata as part of the command contract.  We do not
    // trust it for the result, but accepting arbitrary values would make a
    // malformed command indistinguishable from a future command version.
    arguments
        .get(1)
        .ok_or_else(|| IdeError("nwlsp.showReferences is missing count".to_string()))?
        .parse::<usize>()
        .map_err(|error| {
            IdeError(format!(
                "nwlsp.showReferences has an invalid count: {error}"
            ))
        })?;
    arguments
        .get(2)
        .ok_or_else(|| IdeError("nwlsp.showReferences is missing root count".to_string()))?
        .parse::<usize>()
        .map_err(|error| {
            IdeError(format!(
                "nwlsp.showReferences has an invalid root count: {error}"
            ))
        })?;
    let identity = decode_lens_identity(
        arguments
            .first()
            .ok_or_else(|| IdeError("nwlsp.showReferences is missing identity".to_string()))?,
    )?;
    let mut locations = BTreeSet::<PhysicalLocation>::new();
    for (context_id, symbol_id) in &identity.entries {
        check(analysis, cancellation)?;
        let Some(context) = analysis
            .semantic_context(*context_id)
            .map_err(to_ide_error)?
        else {
            continue;
        };
        let Some(definition) = context.index.definitions.iter().find(|definition| {
            is_function(definition)
                && definition.id == *symbol_id
                && definition.span == Some(identity.selection)
        }) else {
            // A source edit or project refresh invalidated this contextual
            // entry.  Other entries can still be valid for a shared include.
            continue;
        };
        for reference in &context.index.references {
            check(analysis, cancellation)?;
            if reference.target == definition.id
                && let Some(location) = span_location(analysis, reference.span)
            {
                locations.insert(PhysicalLocation::from(location));
            }
        }
        // Event relationships are authored semantic references, not compiler
        // call edges.  Add them through the package authority when this
        // definition is an event handler, exactly as lens construction does.
        let Some(file_id) = identity.selection.file_id else {
            continue;
        };
        let Some(file) = analysis.file(FileId::from_raw(file_id)) else {
            continue;
        };
        let point = file
            .source_text()
            .byte_to_position(identity.selection.start.min(file.bytes().len()));
        for location in event_queries::event_reference_locations(
            analysis,
            file,
            Position::new(point.line, point.utf16_col),
            false,
            cancellation,
        )? {
            locations.insert(PhysicalLocation::from(location));
        }
    }
    let locations = locations
        .into_iter()
        .map(|location| Location {
            document: location.document,
            range:    Range::new(location.start, location.end),
        })
        .collect();
    Ok(Some(CommandResult::Locations(locations)))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CallIdentity {
    context:   RootContextId,
    id:        String,
    selection: SemanticSpan,
}

/// Prepare one call-hierarchy item per contextual root containing the
/// function under the cursor. If a shared include is used by multiple roots,
/// all context-specific items are retained and their detail identifies the
/// root context.
pub(crate) fn call_hierarchy_prepare(
    analysis: &Analysis,
    file: &VfsFile,
    position: Position,
    cancellation: &CancellationToken,
) -> Result<Vec<CallHierarchyItem>, IdeError> {
    check(analysis, cancellation)?;
    let cursor = byte_at_position(file, position);
    let contexts = contexts_for_file(analysis, file.id(), cancellation)?;
    let mut items = Vec::new();
    for context in &contexts {
        check(analysis, cancellation)?;
        let mut ids = BTreeSet::new();
        for definition in &context.index.definitions {
            if !is_function(definition) {
                continue;
            }
            if definition
                .span
                .is_some_and(|span| span_contains(span, file.id(), cursor))
            {
                ids.insert(definition.id.clone());
            }
        }
        // Preparing on a call expression is also meaningful. The call edge
        // is compiler-resolved, so this fallback does not inspect source text
        // or compare display names.
        if ids.is_empty() {
            for call in &context.index.calls {
                if span_contains(call.span, file.id(), cursor) {
                    ids.insert(call.target.clone());
                }
            }
        }
        for id in ids {
            check(analysis, cancellation)?;
            let Some(definition) = preferred_definition(context, &id) else {
                continue;
            };
            if let Some(item) = call_item(analysis, context.context, definition, None)? {
                items.push(item);
            }
        }
    }
    sort_call_items(&mut items);
    items.dedup();
    Ok(items)
}

/// Return incoming calls for an opaque context-scoped call-hierarchy item.
/// Invalid or missing opaque data is rejected rather than falling back to the
/// item's display name.
pub(crate) fn call_hierarchy_incoming(
    analysis: &Analysis,
    item: &CallHierarchyItem,
    cancellation: &CancellationToken,
) -> Result<Vec<CallHierarchyCall>, IdeError> {
    check(analysis, cancellation)?;
    let identity = decode_call_identity(item.data.as_ref())?;
    let context = context_for_identity(analysis, &identity, cancellation)?;
    let mut groups = BTreeMap::<String, Vec<SemanticSpan>>::new();
    for call in &context.index.calls {
        check(analysis, cancellation)?;
        if call.target == identity.id
            && let Some(caller) = call.caller.as_ref()
        {
            groups.entry(caller.clone()).or_default().push(call.span);
        }
    }
    calls_from_groups(analysis, &context, groups, cancellation)
}

/// Return outgoing calls for an opaque context-scoped call-hierarchy item.
/// Recursive edges are retained as a group from the item back to itself.
pub(crate) fn call_hierarchy_outgoing(
    analysis: &Analysis,
    item: &CallHierarchyItem,
    cancellation: &CancellationToken,
) -> Result<Vec<CallHierarchyCall>, IdeError> {
    check(analysis, cancellation)?;
    let identity = decode_call_identity(item.data.as_ref())?;
    let context = context_for_identity(analysis, &identity, cancellation)?;
    let mut groups = BTreeMap::<String, Vec<SemanticSpan>>::new();
    for call in &context.index.calls {
        check(analysis, cancellation)?;
        if call.caller.as_deref() == Some(identity.id.as_str()) {
            groups
                .entry(call.target.clone())
                .or_default()
                .push(call.span);
        }
    }
    calls_from_groups(analysis, &context, groups, cancellation)
}

/// Return reference-count lenses for authored function definitions in one
/// physical file. References are deduplicated by physical span across all
/// flattened contexts in which the file participates.
pub(crate) fn code_lenses_for_file(
    analysis: &Analysis,
    file: &VfsFile,
    cancellation: &CancellationToken,
) -> Result<Vec<CodeLens>, IdeError> {
    check(analysis, cancellation)?;
    let contexts = contexts_for_file(analysis, file.id(), cancellation)?;
    let mut groups = BTreeMap::<PhysicalSpan, LensGroup>::new();
    for context in &contexts {
        check(analysis, cancellation)?;
        let mut definitions = Vec::new();
        for definition in &context.index.definitions {
            if is_function(definition)
                && definition
                    .span
                    .is_some_and(|span| span.file_id == Some(file.id().raw()))
            {
                definitions.push(definition);
            }
        }
        definitions.sort_by_key(|definition| {
            definition
                .span
                .map(PhysicalSpan::from)
                .unwrap_or(PhysicalSpan {
                    file_id: None,
                    start:   0,
                    end:     0,
                })
        });
        for definition in definitions {
            check(analysis, cancellation)?;
            let Some(selection) = definition.span else {
                continue;
            };
            if selection.file_id != Some(file.id().raw()) {
                continue;
            }
            let key = PhysicalSpan::from(selection);
            let group = groups.entry(key).or_insert_with(|| LensGroup {
                selection,
                declaration: definition.declaration_span.unwrap_or(selection),
                entries: BTreeSet::new(),
                references: BTreeSet::new(),
            });
            group
                .entries
                .insert((context.context, definition.id.clone()));
            for reference in &context.index.references {
                check(analysis, cancellation)?;
                if reference.target == definition.id
                    && let Some(location) = span_location(analysis, reference.span)
                {
                    group.references.insert(PhysicalLocation::from(location));
                }
            }
            // Event handlers are ordinary compiler functions plus authored
            // package registrations. Relationship targets are semantic
            // references too, and must contribute to the same physical lens
            // without being guessed from the handler name.
            let point = file.source_text().byte_to_position(selection.start);
            for location in event_queries::event_reference_locations(
                analysis,
                file,
                Position::new(point.line, point.utf16_col),
                false,
                cancellation,
            )? {
                group.references.insert(PhysicalLocation::from(location));
            }
        }
    }

    let mut lenses = Vec::new();
    for group in groups.into_values() {
        check(analysis, cancellation)?;
        let Some(range) = span_range(analysis, group.selection) else {
            continue;
        };
        let count = group.references.len();
        let roots = group.entries.len();
        let title = format!(
            "{} reference{} ({} root{})",
            count,
            if count == 1 { "" } else { "s" },
            roots,
            if roots == 1 { "" } else { "s" },
        );
        let identity = encode_lens_identity(&group);
        lenses.push(CodeLens {
            range,
            title: title.clone(),
            command: Some(Command {
                title:     title.clone(),
                command:   SHOW_REFERENCES_COMMAND.to_string(),
                arguments: vec![identity, count.to_string(), roots.to_string()],
            }),
        });
    }
    lenses.sort_by_key(|lens| (lens.range.start, lens.range.end, lens.title.clone()));
    lenses.dedup();
    Ok(lenses)
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct PhysicalSpan {
    file_id: Option<u32>,
    start:   usize,
    end:     usize,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct PhysicalLocation {
    document: crate::ide::DocumentId,
    start:    Position,
    end:      Position,
}

impl From<Location> for PhysicalLocation {
    fn from(location: Location) -> Self {
        Self {
            document: location.document,
            start:    location.range.start,
            end:      location.range.end,
        }
    }
}

impl From<SemanticSpan> for PhysicalSpan {
    fn from(span: SemanticSpan) -> Self {
        Self {
            file_id: span.file_id,
            start:   span.start,
            end:     span.end,
        }
    }
}

struct LensGroup {
    selection:   SemanticSpan,
    declaration: SemanticSpan,
    entries:     BTreeSet<(RootContextId, String)>,
    references:  BTreeSet<PhysicalLocation>,
}

fn calls_from_groups(
    analysis: &Analysis,
    context: &RootSemanticContext,
    groups: BTreeMap<String, Vec<SemanticSpan>>,
    cancellation: &CancellationToken,
) -> Result<Vec<CallHierarchyCall>, IdeError> {
    let mut result = Vec::new();
    for (identity, mut spans) in groups {
        check(analysis, cancellation)?;
        let Some(definition) = preferred_definition(context, &identity) else {
            // Builtins and unresolved call targets have no source-authored
            // hierarchy item and therefore cannot be represented as a
            // navigable `CallHierarchyItem`.
            continue;
        };
        spans.sort_by_key(|span| PhysicalSpan::from(*span));
        spans.dedup_by_key(|span| PhysicalSpan::from(*span));
        let mut from_ranges = Vec::new();
        for span in spans {
            check(analysis, cancellation)?;
            if let Some(location) = span_location(analysis, span) {
                from_ranges.push(location.range);
            }
        }
        if from_ranges.is_empty() {
            continue;
        }
        from_ranges.sort_by_key(|range| (range.start, range.end));
        from_ranges.dedup();
        let Some(from) = call_item(analysis, context.context, definition, None)? else {
            continue;
        };
        result.push(CallHierarchyCall {
            from,
            from_ranges,
        });
    }
    result.sort_by_key(|call| {
        (
            call.from.name.clone(),
            call.from.location.document.clone(),
            call.from.selection_range.start,
            call.from.selection_range.end,
        )
    });
    Ok(result)
}

fn contexts_for_file(
    analysis: &Analysis,
    file_id: FileId,
    cancellation: &CancellationToken,
) -> Result<Vec<RootSemanticContext>, IdeError> {
    check(analysis, cancellation)?;
    analysis
        .semantic_contexts_for_file(file_id)
        .map_err(to_ide_error)
}

fn context_for_identity(
    analysis: &Analysis,
    identity: &CallIdentity,
    cancellation: &CancellationToken,
) -> Result<RootSemanticContext, IdeError> {
    check(analysis, cancellation)?;
    let context = analysis
        .semantic_context(identity.context)
        .map_err(to_ide_error)?
        .ok_or_else(|| IdeError("call hierarchy context is no longer available".to_string()))?;
    if preferred_definition(&context, &identity.id)
        .and_then(|definition| definition.span)
        .is_none_or(|span| span != identity.selection)
    {
        return Err(IdeError(
            "call hierarchy symbol identity is no longer available".to_string(),
        ));
    }
    check(analysis, cancellation)?;
    Ok(context)
}

fn call_item(
    analysis: &Analysis,
    context: RootContextId,
    definition: &SemanticDefinition,
    detail: Option<String>,
) -> Result<Option<CallHierarchyItem>, IdeError> {
    let Some(selection) = definition.span else {
        return Ok(None);
    };
    let declaration = definition.declaration_span.unwrap_or(selection);
    let Some(location) = span_location(analysis, declaration) else {
        return Ok(None);
    };
    let Some(selection_location) = span_location(analysis, selection) else {
        return Ok(None);
    };
    let root_detail = format!("root {}:{}", context.project_id().raw(), context.root_id());
    let detail = detail.or_else(|| {
        definition.signature.as_ref().map(|signature| {
            let parameters = signature
                .parameters
                .iter()
                .map(|parameter| format!("{} {}", parameter.ty, parameter.name))
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "{} {}({}) · {root_detail}",
                signature.return_type, definition.name, parameters
            )
        })
    });
    let detail = detail.or(Some(root_detail));
    Ok(Some(CallHierarchyItem {
        name: definition.name.clone(),
        kind: SymbolKind::Function,
        location,
        selection_range: selection_location.range,
        detail,
        data: Some(encode_call_identity(
            context,
            definition.id.as_str(),
            selection,
        )),
    }))
}

fn preferred_definition<'a>(
    context: &'a RootSemanticContext,
    identity: &str,
) -> Option<&'a SemanticDefinition> {
    context
        .index
        .definitions
        .iter()
        .filter(|definition| definition.id == identity && is_function(definition))
        .filter(|definition| definition.span.is_some())
        .max_by_key(|definition| {
            (
                matches!(
                    definition.function_role,
                    Some(SemanticFunctionRole::Implementation)
                ),
                definition
                    .declaration_span
                    .or(definition.span)
                    .map_or(usize::MAX, |span| span.start),
            )
        })
}

fn is_function(definition: &SemanticDefinition) -> bool {
    definition.kind.eq_ignore_ascii_case("function")
}

fn span_contains(span: SemanticSpan, file_id: FileId, offset: usize) -> bool {
    span.file_id == Some(file_id.raw()) && span.start <= offset && offset <= span.end
}

fn byte_at_position(file: &VfsFile, position: Position) -> usize {
    file.source_text()
        .position_to_byte(crate::text::TextPosition::new(
            position.line,
            position.character,
        ))
}

fn span_location(analysis: &Analysis, span: SemanticSpan) -> Option<Location> {
    let file_id = span.file_id?;
    let file = analysis.file(FileId::from_raw(file_id))?;
    let start = span.start.min(file.bytes().len());
    let end = span.end.min(file.bytes().len()).max(start);
    let position = file.source_text().byte_range_to_position(start..end);
    Some(Location {
        document: document_id(file),
        range:    Range::new(
            Position::new(position.start.line, position.start.utf16_col),
            Position::new(position.end.line, position.end.utf16_col),
        ),
    })
}

fn span_range(analysis: &Analysis, span: SemanticSpan) -> Option<Range> {
    span_location(analysis, span).map(|location| location.range)
}

fn document_id(file: &VfsFile) -> crate::ide::DocumentId {
    url::Url::from_file_path(file.path())
        .map(|url| crate::ide::DocumentId::new(url.to_string()))
        .unwrap_or_else(|()| crate::ide::DocumentId::new(file.path().to_string_lossy()))
}

fn sort_call_items(items: &mut [CallHierarchyItem]) {
    items.sort_by_key(|item| {
        (
            item.location.document.clone(),
            item.selection_range.start,
            item.selection_range.end,
            item.data.clone(),
        )
    });
}

fn encode_call_identity(
    context: RootContextId,
    id: &str,
    selection: SemanticSpan,
) -> crate::ide::OpaqueId {
    crate::ide::OpaqueId::new(format!(
        "call-v1|{}|{}|{}|{}|{}|{}",
        context.project_id().raw(),
        context.root_id(),
        selection.file_id.unwrap_or(u32::MAX),
        selection.start,
        selection.end,
        hex_encode(id.as_bytes()),
    ))
}

fn decode_call_identity(data: Option<&crate::ide::OpaqueId>) -> Result<CallIdentity, IdeError> {
    let Some(data) = data else {
        return Err(IdeError(
            "call hierarchy item has no compiler identity".to_string(),
        ));
    };
    let mut fields = data.as_str().split('|');
    if fields.next() != Some("call-v1") {
        return Err(IdeError(
            "call hierarchy item has an invalid compiler identity".to_string(),
        ));
    }
    let project = parse_identity_field(&mut fields, "project")?;
    let root = parse_identity_field(&mut fields, "root")?;
    let file = parse_identity_field(&mut fields, "file")?;
    let start = parse_identity_usize(&mut fields, "start")?;
    let end = parse_identity_usize(&mut fields, "end")?;
    let encoded_id = fields.next().ok_or_else(|| {
        IdeError("call hierarchy item has an incomplete compiler identity".to_string())
    })?;
    if fields.next().is_some() {
        return Err(IdeError(
            "call hierarchy item has an invalid compiler identity".to_string(),
        ));
    }
    let id = String::from_utf8(hex_decode(encoded_id).ok_or_else(|| {
        IdeError("call hierarchy item has an invalid symbol identity".to_string())
    })?)
    .map_err(|error| {
        IdeError(format!(
            "call hierarchy item has an invalid symbol identity: {error}"
        ))
    })?;
    Ok(CallIdentity {
        context: RootContextId::new(crate::project::ProjectId::from_raw(project), root),
        id,
        selection: SemanticSpan {
            file_id: (file != u32::MAX).then_some(file),
            start,
            end,
        },
    })
}

fn parse_identity_field<'a>(
    fields: &mut impl Iterator<Item = &'a str>,
    name: &str,
) -> Result<u32, IdeError> {
    fields
        .next()
        .ok_or_else(|| IdeError(format!("call hierarchy item is missing {name}")))?
        .parse()
        .map_err(|error| IdeError(format!("call hierarchy item has invalid {name}: {error}")))
}

fn parse_identity_usize<'a>(
    fields: &mut impl Iterator<Item = &'a str>,
    name: &str,
) -> Result<usize, IdeError> {
    fields
        .next()
        .ok_or_else(|| IdeError(format!("call hierarchy item is missing {name}")))?
        .parse()
        .map_err(|error| IdeError(format!("call hierarchy item has invalid {name}: {error}")))
}

fn encode_lens_identity(group: &LensGroup) -> String {
    let selection = group.selection;
    let declaration = group.declaration;
    let entries = group
        .entries
        .iter()
        .map(|(context, id)| {
            format!(
                "{}:{}:{}",
                context.project_id().raw(),
                context.root_id(),
                hex_encode(id.as_bytes())
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "lens-v1|{}|{}|{}|{}|{}|{}|{}",
        selection.file_id.unwrap_or(u32::MAX),
        selection.start,
        selection.end,
        declaration.file_id.unwrap_or(u32::MAX),
        declaration.start,
        declaration.end,
        entries,
    )
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct LensIdentity {
    selection:   SemanticSpan,
    declaration: SemanticSpan,
    entries:     Vec<(RootContextId, String)>,
}

fn decode_lens_identity(value: &str) -> Result<LensIdentity, IdeError> {
    let mut fields = value.split('|');
    if fields.next() != Some("lens-v1") {
        return Err(IdeError(
            "nwlsp.showReferences has an invalid lens identity".to_string(),
        ));
    }
    let selection_file = parse_identity_field(&mut fields, "selection file")?;
    let selection_start = parse_identity_usize(&mut fields, "selection start")?;
    let selection_end = parse_identity_usize(&mut fields, "selection end")?;
    let declaration_file = parse_identity_field(&mut fields, "declaration file")?;
    let declaration_start = parse_identity_usize(&mut fields, "declaration start")?;
    let declaration_end = parse_identity_usize(&mut fields, "declaration end")?;
    let entries = fields
        .next()
        .ok_or_else(|| IdeError("nwlsp.showReferences is missing entries".to_string()))?;
    if fields.next().is_some() {
        return Err(IdeError(
            "nwlsp.showReferences has an invalid lens identity".to_string(),
        ));
    }
    let mut decoded_entries = Vec::new();
    if !entries.is_empty() {
        for entry in entries.split(',') {
            let mut parts = entry.split(':');
            let project = parts
                .next()
                .ok_or_else(|| IdeError("nwlsp.showReferences is missing project".to_string()))?
                .parse()
                .map_err(|error| {
                    IdeError(format!("nwlsp.showReferences has invalid project: {error}"))
                })?;
            let root = parts
                .next()
                .ok_or_else(|| IdeError("nwlsp.showReferences is missing root".to_string()))?
                .parse()
                .map_err(|error| {
                    IdeError(format!("nwlsp.showReferences has invalid root: {error}"))
                })?;
            let encoded_id = parts
                .next()
                .ok_or_else(|| IdeError("nwlsp.showReferences is missing symbol".to_string()))?;
            if parts.next().is_some() {
                return Err(IdeError(
                    "nwlsp.showReferences has an invalid symbol entry".to_string(),
                ));
            }
            let id = String::from_utf8(hex_decode(encoded_id).ok_or_else(|| {
                IdeError("nwlsp.showReferences has invalid symbol identity".to_string())
            })?)
            .map_err(|error| {
                IdeError(format!(
                    "nwlsp.showReferences has invalid symbol identity: {error}"
                ))
            })?;
            decoded_entries.push((
                RootContextId::new(crate::project::ProjectId::from_raw(project), root),
                id,
            ));
        }
    }
    Ok(LensIdentity {
        selection:   SemanticSpan {
            file_id: (selection_file != u32::MAX).then_some(selection_file),
            start:   selection_start,
            end:     selection_end,
        },
        declaration: SemanticSpan {
            file_id: (declaration_file != u32::MAX).then_some(declaration_file),
            start:   declaration_start,
            end:     declaration_end,
        },
        entries:     decoded_entries,
    })
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut result = String::with_capacity(bytes.len().saturating_mul(2));
    for byte in bytes {
        result.push(char::from(
            HEX.get(usize::from(byte >> 4)).copied().unwrap_or(b'?'),
        ));
        result.push(char::from(
            HEX.get(usize::from(byte & 0x0f)).copied().unwrap_or(b'?'),
        ));
    }
    result
}

fn hex_decode(value: &str) -> Option<Vec<u8>> {
    if !value.len().is_multiple_of(2) {
        return None;
    }
    value
        .as_bytes()
        .chunks(2)
        .map(|pair| Some((hex_nibble(*pair.first()?)? << 4) | hex_nibble(*pair.get(1)?)?))
        .collect()
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn check(analysis: &Analysis, cancellation: &CancellationToken) -> Result<(), IdeError> {
    if cancellation.is_canceled() {
        return Err(IdeError("call hierarchy query cancelled".to_string()));
    }
    analysis.check_cancellation().map_err(to_ide_error)
}

fn to_ide_error(error: AnalysisError) -> IdeError {
    IdeError(error.to_string())
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, path::PathBuf};

    use super::*;
    use crate::analysis::{AnalysisHost, Change};

    struct Fixture {
        _directory: tempfile::TempDir,
        analysis:   Analysis,
        paths:      BTreeMap<String, PathBuf>,
    }

    impl Fixture {
        fn file(&self, name: &str) -> VfsFile {
            let path = self.paths.get(name).expect("fixture path");
            self.analysis
                .vfs()
                .file_for_path(path)
                .expect("fixture source")
                .clone()
        }
    }

    fn package_fixture(files: &[(&str, &str)]) -> Fixture {
        let directory = tempfile::tempdir().expect("fixture directory");
        let manifest = directory.path().join("nwpkg.toml");
        let manifest_bytes =
            b"[project]\nname = \"calls\"\nkind = \"mod\"\n\n[source]\npath = \".\"\n".to_vec();
        let mut change = Change::new();
        change.set_disk_file(manifest, manifest_bytes);
        let mut paths = BTreeMap::new();
        for (name, source) in files {
            let path = directory.path().join(name);
            change.set_disk_file(path.clone(), source.as_bytes().to_vec());
            paths.insert((*name).to_owned(), path);
        }
        let mut host = AnalysisHost::new();
        host.apply_change(change).expect("discover package");
        Fixture {
            _directory: directory,
            analysis: host.analysis(),
            paths,
        }
    }

    fn position_of(file: &VfsFile, needle: &str, occurrence: usize) -> Position {
        let bytes = file.bytes();
        let needle = needle.as_bytes();
        let mut seen = 0;
        for start in 0..=bytes.len().saturating_sub(needle.len()) {
            if &bytes[start..start + needle.len()] == needle {
                if seen == occurrence {
                    let position = file.source_text().byte_to_position(start);
                    return Position::new(position.line, position.utf16_col);
                }
                seen += 1;
            }
        }
        panic!("fixture does not contain occurrence {occurrence} of {needle:?}");
    }

    fn cancelled() -> CancellationToken {
        let cancellation = CancellationToken::default();
        cancellation.cancel();
        cancellation
    }

    #[test]
    fn hierarchy_groups_calls_preserves_ranges_and_recursion() {
        let fixture = package_fixture(&[(
            "main.nss",
            "void Leaf() {}\nvoid Middle() { Leaf(); Leaf(); }\nvoid Root() { Middle(); Root(); \
             }\n",
        )]);
        let file = fixture.file("main.nss");
        let cancellation = CancellationToken::default();

        let middle_items = call_hierarchy_prepare(
            &fixture.analysis,
            &file,
            position_of(&file, "Middle", 0),
            &cancellation,
        )
        .expect("prepare Middle");
        assert_eq!(middle_items.len(), 1);
        let middle = &middle_items[0];
        assert_eq!(middle.name, "Middle");
        assert!(middle.location.range.start <= middle.selection_range.start);
        assert!(middle.selection_range.start < middle.selection_range.end);

        let outgoing = call_hierarchy_outgoing(&fixture.analysis, middle, &cancellation)
            .expect("Middle outgoing");
        let leaf = outgoing
            .iter()
            .find(|call| call.from.name == "Leaf")
            .expect("Leaf outgoing group");
        assert_eq!(leaf.from_ranges.len(), 2);
        assert!(leaf.from_ranges[0].start < leaf.from_ranges[1].start);

        let incoming = call_hierarchy_incoming(&fixture.analysis, &leaf.from, &cancellation)
            .expect("Leaf incoming");
        let middle_incoming = incoming
            .iter()
            .find(|call| call.from.name == "Middle")
            .expect("Middle incoming group");
        assert_eq!(middle_incoming.from_ranges.len(), 2);

        let root = call_hierarchy_prepare(
            &fixture.analysis,
            &file,
            position_of(&file, "Root", 0),
            &cancellation,
        )
        .expect("prepare Root")
        .into_iter()
        .next()
        .expect("Root item");
        let root_outgoing = call_hierarchy_outgoing(&fixture.analysis, &root, &cancellation)
            .expect("Root outgoing");
        let recursive = root_outgoing
            .iter()
            .find(|call| call.from.name == "Root")
            .expect("recursive edge");
        assert_eq!(recursive.from_ranges.len(), 1);

        let cancellation = cancelled();
        assert!(
            call_hierarchy_outgoing(&fixture.analysis, &root, &cancellation)
                .expect_err("cancelled outgoing")
                .0
                .contains("cancelled")
        );
        assert!(
            call_hierarchy_incoming(&fixture.analysis, &root, &cancellation)
                .expect_err("cancelled incoming")
                .0
                .contains("cancelled")
        );
    }

    #[test]
    fn shared_include_keeps_context_items_and_aggregates_lens_references() {
        let fixture = package_fixture(&[
            ("shared.nss", "void Shared() {}\n"),
            (
                "first.nss",
                "#include \"shared.nss\"\nvoid First() { Shared(); }\n",
            ),
            (
                "second.nss",
                "#include \"shared.nss\"\nvoid Second() { Shared(); }\n",
            ),
        ]);
        let shared = fixture.file("shared.nss");
        let cancellation = CancellationToken::default();

        let items = call_hierarchy_prepare(
            &fixture.analysis,
            &shared,
            position_of(&shared, "Shared", 0),
            &cancellation,
        )
        .expect("prepare shared function");
        assert!(
            items.len() >= 2,
            "shared declaration should have root items"
        );
        assert!(items.iter().all(|item| {
            item.detail
                .as_deref()
                .is_some_and(|detail| detail.contains("root "))
        }));
        assert!(items.windows(2).all(|pair| pair[0].data != pair[1].data));

        let lenses = code_lenses_for_file(&fixture.analysis, &shared, &cancellation)
            .expect("shared code lenses");
        let shared_lens = lenses
            .iter()
            .find(|lens| lens.range.start == lens.range.end || lens.title.contains("2 reference"))
            .expect("Shared reference lens");
        assert!(shared_lens.title.contains("2 reference"));
        let command = shared_lens.command.as_ref().expect("reference command");
        assert_eq!(command.command, SHOW_REFERENCES_COMMAND);
        assert_eq!(command.title, shared_lens.title);
        assert_eq!(command.arguments.get(1).map(String::as_str), Some("2"));
        assert!(command.arguments[0].starts_with("lens-v1|"));

        let result = execute_command(
            &fixture.analysis,
            SHOW_REFERENCES_COMMAND,
            &command.arguments,
            &cancellation,
        )
        .expect("execute reference command")
        .expect("reference command result");
        let CommandResult::Locations(locations) = result;
        assert_eq!(locations.len(), 2);
        let first_document = document_id(&fixture.file("first.nss"));
        let second_document = document_id(&fixture.file("second.nss"));
        assert!(locations.iter().all(|location| {
            location.document == first_document || location.document == second_document
        }));
        assert!(
            execute_command(
                &fixture.analysis,
                SHOW_REFERENCES_COMMAND,
                &["lens-v1|bad".to_string(), "0".to_string(), "0".to_string()],
                &cancellation,
            )
            .is_err()
        );
    }

    #[test]
    fn code_lenses_cover_prototype_and_implementation_files() {
        let fixture = package_fixture(&[
            ("decl.nss", "void Shared();\n"),
            ("impl.nss", "#include \"decl.nss\"\nvoid Shared() {}\n"),
            (
                "caller.nss",
                "#include \"decl.nss\"\nvoid Caller() { Shared(); }\n",
            ),
        ]);
        let cancellation = CancellationToken::default();
        let decl = fixture.file("decl.nss");
        let implementation = fixture.file("impl.nss");
        let declaration_lenses = code_lenses_for_file(&fixture.analysis, &decl, &cancellation)
            .expect("declaration lenses");
        let implementation_lenses =
            code_lenses_for_file(&fixture.analysis, &implementation, &cancellation)
                .expect("implementation lenses");
        assert!(
            !declaration_lenses.is_empty(),
            "prototype must not be dropped"
        );
        assert!(
            implementation_lenses
                .iter()
                .any(|lens| lens.title.contains("reference"))
        );
    }

    #[test]
    fn detached_files_and_cancelled_queries_are_safe() {
        let directory = tempfile::tempdir().expect("detached directory");
        let path = directory.path().join("detached.nss");
        let mut host = AnalysisHost::new();
        let mut change = Change::new();
        change.set_overlay(path.clone(), 1, b"void Main() {}\n".to_vec());
        host.apply_change(change).expect("detached source");
        let analysis = host.analysis();
        let file = analysis.vfs().file_for_path(&path).expect("source").clone();
        let cancellation = cancelled();

        assert!(
            code_lenses_for_file(&analysis, &file, &CancellationToken::default())
                .expect("detached code lenses")
                .iter()
                .any(|lens| lens.title.contains("reference"))
        );
        assert!(
            call_hierarchy_prepare(&analysis, &file, Position::new(0, 5), &cancellation)
                .expect_err("cancelled prepare")
                .0
                .contains("cancelled")
        );
        assert!(
            code_lenses_for_file(&analysis, &file, &cancellation)
                .expect_err("cancelled lenses")
                .0
                .contains("cancelled")
        );
    }
}
