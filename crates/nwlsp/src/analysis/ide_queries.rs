//! Queries an immutable analysis snapshot. Navigation uses the symbol ID from
//! [`super::semantic`] so identical names in different scopes or include
//! contexts stay distinct.

use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range as ByteRange,
    path::Path,
};

use nwpkg::extension::EventLanguageSymbolKind;
use url::Url;

use super::{
    call_queries, event_queries,
    semantic::{ExtensionSymbolFact, SemanticFunctionRole},
};
use crate::{
    analysis::{
        Analysis, AnalysisError, RootContextId, RootSemanticContext, SemanticDefinition,
        SemanticDiagnostic, SemanticSpan,
    },
    ide::{
        CancellationToken, CodeAction, CommandResult, Completion, CompletionKind, Diagnostic,
        DocumentId, DocumentLink, FoldingRange, FormattingOptions, Hover, IdeCapabilities,
        IdeError, IdeSnapshot, InlayHint, InlayHintKind, Location, OpaqueId, Position, Range,
        RenamePreparation, SelectionRange, SemanticToken, Severity, Signature, Symbol, SymbolKind,
        TextEdit, WorkspaceSymbol,
    },
    project::CompilationRoot,
    syntax::{self, FormatOptions, Parse, SyntaxKind},
    text::{SourceText, TextPosition},
    vfs::{FileId, VfsFile},
};

// -------------------------------------------------------------------------
// Coordinate and identity helpers

fn ide_range(source: &SourceText, start: usize, end: usize) -> Range {
    let range = source.byte_range_to_position(start..end);
    Range::new(
        Position::new(range.start.line, range.start.utf16_col),
        Position::new(range.end.line, range.end.utf16_col),
    )
}

fn file_document(file: &VfsFile) -> DocumentId {
    Url::from_file_path(file.path())
        .map(|url| DocumentId::new(url.to_string()))
        .unwrap_or_else(|()| DocumentId::new(file.path().to_string_lossy().into_owned()))
}

fn source_file(analysis: &Analysis, file_id: u32) -> Option<&VfsFile> {
    analysis.file(FileId::from_raw(file_id))
}

fn span_range(analysis: &Analysis, span: SemanticSpan) -> Option<(DocumentId, Range)> {
    let file_id = span.file_id?;
    let file = source_file(analysis, file_id)?;
    let start = span.start.min(file.bytes().len());
    let end = span.end.min(file.bytes().len()).max(start);
    Some((
        file_document(file),
        ide_range(file.source_text(), start, end),
    ))
}

fn span_location(analysis: &Analysis, span: SemanticSpan) -> Option<Location> {
    let (document, range) = span_range(analysis, span)?;
    Some(Location {
        document,
        range,
    })
}

fn span_is_at(span: SemanticSpan, file_id: FileId, byte: usize) -> bool {
    span.file_id == Some(file_id.raw())
        && (span.start <= byte && byte < span.end || span.start < span.end && byte == span.end)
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

fn dedup_ranges(ranges: &mut Vec<Range>) {
    ranges.sort_by_key(|range| (range.start, range.end));
    ranges.dedup();
}

fn dedup_edits(edits: &mut Vec<TextEdit>) {
    edits.sort_by_key(|edit| (edit.range.start, edit.range.end, edit.new_text.clone()));
    edits.dedup();
}

fn dedup_diagnostics(diagnostics: &mut Vec<Diagnostic>) {
    diagnostics.sort_by(|left, right| {
        (
            left.range.start,
            left.range.end,
            left.severity,
            left.code.clone(),
            left.message.clone(),
            left.source.clone(),
        )
            .cmp(&(
                right.range.start,
                right.range.end,
                right.severity,
                right.code.clone(),
                right.message.clone(),
                right.source.clone(),
            ))
    });
    diagnostics.dedup();
}

fn to_ide_error(error: AnalysisError) -> IdeError {
    IdeError(error.to_string())
}

fn check(cancellation: &CancellationToken) -> Result<(), IdeError> {
    if cancellation.is_canceled() {
        Err(IdeError("analysis query cancelled".to_string()))
    } else {
        Ok(())
    }
}

fn file_for_document<'a>(
    analysis: &'a Analysis,
    document: &DocumentId,
) -> Result<Option<&'a VfsFile>, IdeError> {
    let path = Analysis::document_path(document).map_err(to_ide_error)?;
    Ok(analysis.vfs().file_for_path(&path))
}

fn byte_at_position(file: &VfsFile, position: Position) -> usize {
    file.source_text()
        .position_to_byte(TextPosition::new(position.line, position.character))
}

fn ide_range_from_bytes(file: &VfsFile, range: ByteRange<usize>) -> Range {
    ide_range(file.source_text(), range.start, range.end)
}

fn requested_byte_range(file: &VfsFile, range: Option<Range>) -> Option<ByteRange<usize>> {
    range.map(|range| {
        let start = byte_at_position(file, range.start);
        let end = byte_at_position(file, range.end).max(start);
        start..end
    })
}

fn token_byte_range(file: &VfsFile, token: &syntax::SyntaxToken) -> ByteRange<usize> {
    let text_range = token.text_range();
    file.source_text()
        .utf8_range_to_bytes(usize::from(text_range.start())..usize::from(text_range.end()))
}

fn single_line_byte_ranges(file: &VfsFile, range: ByteRange<usize>) -> Vec<ByteRange<usize>> {
    let source = file.source_text();
    let utf8 = source.byte_range_to_utf8(range);
    let Some(text) = source.text().get(utf8.clone()) else {
        return Vec::new();
    };
    let mut ranges = Vec::new();
    let mut segment_start = utf8.start;
    for (offset, character) in text.char_indices() {
        if !matches!(character, '\r' | '\n') {
            continue;
        }
        let line_end = utf8.start.saturating_add(offset);
        if segment_start < line_end {
            let bytes = source.utf8_range_to_bytes(segment_start..line_end);
            if bytes.start < bytes.end {
                ranges.push(bytes);
            }
        }
        segment_start = line_end.saturating_add(character.len_utf8());
    }
    if segment_start < utf8.end {
        let bytes = source.utf8_range_to_bytes(segment_start..utf8.end);
        if bytes.start < bytes.end {
            ranges.push(bytes);
        }
    }
    ranges
}

fn lexical_semantic_token_type(kind: SyntaxKind) -> Option<&'static str> {
    Some(match kind {
        SyntaxKind::LineComment | SyntaxKind::BlockComment => "comment",
        SyntaxKind::String => "string",
        SyntaxKind::Integer | SyntaxKind::Float => "number",
        SyntaxKind::Keyword => "keyword",
        SyntaxKind::Punctuation => "operator",
        SyntaxKind::Identifier => "variable",
        SyntaxKind::Unknown | SyntaxKind::ErrorToken | SyntaxKind::Eof => return None,
        _ => return None,
    })
}

fn semantic_token_type(kind: &str) -> &'static str {
    match kind.to_ascii_lowercase().as_str() {
        "function" | "builtinfunction" => "function",
        "method" => "method",
        "parameter" => "parameter",
        "field" => "property",
        "struct" | "enginestructure" | "engine_structure" => "struct",
        "enum" => "enum",
        "enummember" | "enum_member" | "enumvariant" | "enumvariantalias" => "enumMember",
        "typealias" | "type_alias" => "type",
        "event" => "event",
        "macro" => "macro",
        "constant" | "builtinconstant" => "variable",
        _ => "variable",
    }
}

fn semantic_token_type_at(
    contexts: &[RootSemanticContext],
    file_id: FileId,
    byte: usize,
) -> Option<&'static str> {
    let targets = target_ids_at(contexts, file_id, byte);
    for context in contexts {
        for definition in &context.index.definitions {
            if has_target(&targets, context.context, &definition.id) {
                return Some(semantic_token_type(&definition.kind));
            }
        }
        for symbol in &context.extensions.symbols {
            if has_target(&targets, context.context, &symbol.id) {
                return Some(semantic_token_type(&symbol.kind));
            }
        }
        for reference in &context.extensions.references {
            if has_target(&targets, context.context, &reference.target) {
                return Some(semantic_token_type(&reference.kind));
            }
        }
    }
    None
}

fn contexts_for_file(
    analysis: &Analysis,
    file_id: FileId,
    cancellation: &CancellationToken,
) -> Result<Vec<RootSemanticContext>, IdeError> {
    check(cancellation)?;
    analysis
        .semantic_contexts_for_file(file_id)
        .map_err(to_ide_error)
}

fn target_ids_at(
    contexts: &[RootSemanticContext],
    file_id: FileId,
    byte: usize,
) -> BTreeSet<SymbolKey> {
    let mut targets = BTreeSet::new();
    for context in contexts {
        for definition in &context.index.definitions {
            if definition
                .span
                .is_some_and(|span| span_is_at(span, file_id, byte))
            {
                targets.insert(SymbolKey {
                    context: context.context,
                    id:      definition.id.clone(),
                });
            }
        }
        for reference in &context.index.references {
            if span_is_at(reference.span, file_id, byte) {
                targets.insert(SymbolKey {
                    context: context.context,
                    id:      reference.target.clone(),
                });
            }
        }
        // Authored extension references and declarations are already resolved
        // by `ExtendedFrontend`.  Carry their compiler-owned IDs through all
        // IDE queries; never reconstruct an extension target by comparing its
        // display name.  A physical include can contribute the same span to
        // several roots, so the context remains part of the key.
        for symbol in &context.extensions.symbols {
            if symbol
                .span
                .is_some_and(|span| span_is_at(span, file_id, byte))
            {
                targets.insert(SymbolKey {
                    context: context.context,
                    id:      symbol.id.clone(),
                });
            }
        }
        for reference in &context.extensions.references {
            if reference
                .span
                .is_some_and(|span| span_is_at(span, file_id, byte))
            {
                targets.insert(SymbolKey {
                    context: context.context,
                    id:      reference.target.clone(),
                });
            }
        }
    }
    targets
}

#[derive(Debug, Clone, Eq, Ord, PartialEq, PartialOrd)]
struct SymbolKey {
    context: RootContextId,
    id:      String,
}

fn scoped_opaque(prefix: &str, context: RootContextId, identity: &str) -> OpaqueId {
    OpaqueId::new(format!(
        "nwlsp:{prefix}:{}:{}:{identity}",
        context.project_id().raw(),
        context.root_id()
    ))
}

fn decode_scoped_opaque(data: &OpaqueId) -> Option<(&str, RootContextId, &str)> {
    let mut fields = data.as_str().splitn(5, ':');
    if fields.next()? != "nwlsp" {
        return None;
    }
    let prefix = fields.next()?;
    let project = fields.next()?.parse().ok()?;
    let root = fields.next()?.parse().ok()?;
    let identity = fields.next()?;
    Some((
        prefix,
        RootContextId::new(crate::project::ProjectId::from_raw(project), root),
        identity,
    ))
}

#[derive(Debug, Clone)]
struct CompletionSite {
    /// Text before the cursor from the current CST identifier, if any.
    prefix:          String,
    /// Exact physical byte range replaced by the completion edit.
    replacement:     ByteRange<usize>,
    /// Qualified member/enum namespace before the current identifier.
    qualifier:       Option<String>,
    /// Physical range of the final qualifier expression, when present.
    qualifier_range: Option<ByteRange<usize>>,
    /// Whether the cursor is in an include directive/string.
    in_include:      bool,
    /// Whether language keywords are syntactically applicable here.
    keywords:        bool,
}

#[derive(Debug, Clone)]
struct CompletionCandidate {
    context:       Option<RootContextId>,
    identity:      Option<String>,
    label:         String,
    kind:          CompletionKind,
    detail:        Option<String>,
    documentation: Option<String>,
}

fn utf8_cursor(file: &VfsFile, position: Position) -> (usize, usize) {
    let byte = byte_at_position(file, position);
    (byte, file.source_text().byte_to_utf8(byte))
}

fn token_contains_cursor(token: &syntax::SyntaxToken, cursor: usize) -> bool {
    let range = token.text_range();
    let start = usize::from(range.start());
    let end = usize::from(range.end());
    start <= cursor && (cursor < end || (start < end && cursor == end))
}

fn identifier_token_at(parse: &Parse, cursor: usize) -> Option<syntax::SyntaxToken> {
    parse
        .root()
        .descendants_with_tokens()
        .filter_map(|element| element.into_token())
        .filter(|token| token.kind() == SyntaxKind::Identifier)
        .filter(|token| token_contains_cursor(token, cursor))
        .min_by_key(|token| usize::from(token.text_range().len()))
}

fn significant_tokens(node: &syntax::SyntaxNode) -> Vec<syntax::SyntaxToken> {
    node.descendants_with_tokens()
        .filter_map(|element| element.into_token())
        .filter(|token| {
            !matches!(
                token.kind(),
                SyntaxKind::Whitespace
                    | SyntaxKind::LineComment
                    | SyntaxKind::BlockComment
                    | SyntaxKind::Eof
            )
        })
        .collect()
}

fn member_separator(tokens: &[syntax::SyntaxToken], index: usize) -> Option<(usize, String)> {
    let token = tokens.get(index)?;
    if token.text() == "." {
        return Some((1, ".".to_string()));
    }
    if token.text() == ":" && tokens.get(index + 1).is_some_and(|next| next.text() == ":") {
        return Some((2, "::".to_string()));
    }
    None
}

fn member_qualifier_info(parse: &Parse, cursor: usize) -> Option<(String, ByteRange<usize>)> {
    let member = parse
        .root()
        .descendants()
        .filter(|node| {
            if node.kind() != SyntaxKind::MemberExpression {
                return false;
            }
            let range = node.text_range();
            let start = usize::from(range.start());
            let end = usize::from(range.end());
            start <= cursor && (cursor <= end || start == end)
        })
        .min_by_key(|node| usize::from(node.text_range().len()))?;
    let tokens = significant_tokens(&member);
    let mut separators = Vec::new();
    let mut index = 0;
    while index < tokens.len() {
        let Some((length, text)) = member_separator(&tokens, index) else {
            index += 1;
            continue;
        };
        let Some(end_token) = tokens.get(index + length - 1) else {
            break;
        };
        let end = usize::from(end_token.text_range().end());
        if end <= cursor {
            separators.push((index, length, text));
        }
        index += length;
    }
    let (separator_index, separator_length) = separators
        .last()
        .map(|(index, length, _)| (*index, *length))?;
    let mut qualifier = String::new();
    let mut expect_identifier = true;
    let mut index = 0;
    while index < separator_index {
        if expect_identifier {
            let token = tokens.get(index)?;
            if token.kind() != SyntaxKind::Identifier {
                return None;
            }
            qualifier.push_str(token.text());
            expect_identifier = false;
            index += 1;
        } else {
            let (length, text) = member_separator(&tokens, index)?;
            qualifier.push_str(&text);
            expect_identifier = true;
            index += length;
        }
    }
    if expect_identifier || separator_index + separator_length > tokens.len() {
        return None;
    }
    let qualifier_token = tokens.get(separator_index.checked_sub(1)?)?;
    if qualifier_token.kind() != SyntaxKind::Identifier {
        return None;
    }
    let qualifier_range = parse.source().utf8_range_to_bytes(
        usize::from(qualifier_token.text_range().start())
            ..usize::from(qualifier_token.text_range().end()),
    );
    Some((qualifier, qualifier_range))
}

fn containing_kinds(parse: &Parse, cursor: usize) -> BTreeSet<SyntaxKind> {
    let mut kinds = parse
        .root()
        .descendants()
        .filter_map(|node| {
            let range = node.text_range();
            let start = usize::from(range.start());
            let end = usize::from(range.end());
            (start <= cursor && (cursor <= end || start == end)).then_some(node.kind())
        })
        .collect::<BTreeSet<_>>();
    // `descendants` deliberately omits the receiver.  Retaining the root in
    // this set lets keyword completion distinguish an empty/top-level source
    // from an expression even when the parser has no enclosing recovery node.
    kinds.insert(SyntaxKind::Root);
    kinds
}

fn previous_significant_token(parse: &Parse, cursor: usize) -> Option<syntax::SyntaxToken> {
    parse
        .root()
        .descendants_with_tokens()
        .filter_map(|element| element.into_token())
        .filter(|token| {
            if matches!(
                token.kind(),
                SyntaxKind::Whitespace
                    | SyntaxKind::LineComment
                    | SyntaxKind::BlockComment
                    | SyntaxKind::Eof
            ) {
                return false;
            }
            let range = token.text_range();
            let start = usize::from(range.start());
            let end = usize::from(range.end());
            end <= cursor && !(token.kind() == SyntaxKind::Identifier && start <= cursor)
        })
        .max_by_key(|token| usize::from(token.text_range().end()))
}

fn keyword_completion_context(parse: &Parse, cursor: usize) -> bool {
    let kinds = containing_kinds(parse, cursor);
    if kinds.contains(&SyntaxKind::IncludeDirective)
        || kinds.contains(&SyntaxKind::DefineDirective)
        || kinds.contains(&SyntaxKind::String)
        || kinds.contains(&SyntaxKind::CallExpression)
        || kinds.contains(&SyntaxKind::MemberExpression)
        || kinds.contains(&SyntaxKind::IndexExpression)
    {
        return false;
    }
    if kinds.contains(&SyntaxKind::Type)
        || kinds.contains(&SyntaxKind::Parameter)
        || kinds.contains(&SyntaxKind::ParameterList)
    {
        return true;
    }
    let previous = previous_significant_token(parse, cursor);
    let statement_start = previous
        .as_ref()
        .is_none_or(|token| matches!(token.text(), "{" | "}" | ";" | ","));
    (kinds.contains(&SyntaxKind::Block) && statement_start)
        || (kinds.contains(&SyntaxKind::Root) && statement_start)
}

fn completion_site(file: &VfsFile, parse: &Parse, position: Position) -> CompletionSite {
    let (byte, cursor) = utf8_cursor(file, position);
    let token = identifier_token_at(parse, cursor);
    let (prefix, replacement) = token.map_or_else(
        || (String::new(), byte..byte),
        |token| {
            let text_range = token.text_range();
            let start = usize::from(text_range.start());
            let end = usize::from(text_range.end());
            let prefix_end = cursor.clamp(start, end);
            let prefix = parse.text().get(start..prefix_end).unwrap_or_default();
            let replacement = parse.source().utf8_range_to_bytes(start..end);
            (prefix.to_owned(), replacement)
        },
    );
    let in_include = parse.root().descendants().any(|node| {
        if node.kind() != SyntaxKind::IncludeDirective {
            return false;
        }
        let range = node.text_range();
        let start = usize::from(range.start());
        let end = usize::from(range.end());
        start <= cursor && cursor <= end
    });
    let (qualifier, qualifier_range) = member_qualifier_info(parse, cursor)
        .map_or((None, None), |(qualifier, range)| {
            (Some(qualifier), Some(range))
        });
    CompletionSite {
        prefix,
        replacement,
        qualifier,
        qualifier_range,
        in_include,
        keywords: keyword_completion_context(parse, cursor),
    }
}

/// Computes the exact replacement span for a cursor inside an `#include`
/// literal. The directive node comes from the lossless CST; scanning is limited
/// to that node's already-authored bytes so malformed/incomplete strings remain
/// editable without searching the filesystem or inventing a path.
fn include_completion_site(
    file: &VfsFile,
    parse: &Parse,
    position: Position,
) -> Option<CompletionSite> {
    let cursor = byte_at_position(file, position);
    let node = parse.root().descendants().find(|node| {
        if node.kind() != SyntaxKind::IncludeDirective {
            return false;
        }
        let range = parse.source().utf8_range_to_bytes(
            usize::from(node.text_range().start())..usize::from(node.text_range().end()),
        );
        range.start <= cursor && cursor <= range.end
    })?;
    let node_range = parse.source().utf8_range_to_bytes(
        usize::from(node.text_range().start())..usize::from(node.text_range().end()),
    );
    let bytes = file.bytes().get(node_range.clone())?;
    let opening = bytes.iter().position(|byte| *byte == b'"')?;
    let argument_start = node_range.start.saturating_add(opening).saturating_add(1);
    let closing = bytes
        .iter()
        .enumerate()
        .skip(opening + 1)
        .find_map(|(index, byte)| (*byte == b'"').then_some(index));
    let argument_end = closing
        .map(|index| node_range.start.saturating_add(index))
        .unwrap_or(node_range.end);
    if cursor < argument_start || cursor > argument_end {
        return None;
    }
    let prefix_end = cursor.min(argument_end);
    let prefix_range = argument_start..prefix_end;
    let utf8_range = parse.source().byte_range_to_utf8(prefix_range);
    let prefix = parse.source().text()[utf8_range].to_owned();
    Some(CompletionSite {
        prefix,
        replacement: argument_start..argument_end,
        qualifier: None,
        qualifier_range: None,
        in_include: true,
        keywords: false,
    })
}

fn completion_kind_for_definition(definition: &SemanticDefinition) -> CompletionKind {
    match definition.kind.to_ascii_lowercase().as_str() {
        "function" | "builtinfunction" => CompletionKind::Function,
        "field" => CompletionKind::Field,
        "struct" | "enginestructure" | "engine_structure" => CompletionKind::Struct,
        "constant" | "builtinconstant" => CompletionKind::Constant,
        "parameter" | "local" | "global" => CompletionKind::Variable,
        _ => CompletionKind::Text,
    }
}

fn candidate_matches_prefix(label: &str, prefix: &str) -> bool {
    // NWScript identifiers are case-sensitive.  Keeping filtering exact also
    // means that a completion cannot silently suggest a differently-cased
    // symbol which would compile to a different target.
    label.starts_with(prefix)
}

/// Returns the source-anchored compiler extension identity for a declaration
/// span. Completion payloads carry this identity so a resolve request cannot
/// accidentally bind to another same-spelled declaration in one context.
fn extension_identity_for_span(
    context: &RootSemanticContext,
    span: Option<SemanticSpan>,
    kind: &str,
) -> Option<String> {
    let span = span?;
    context
        .extensions
        .symbols
        .iter()
        .find(|symbol| {
            symbol.kind.eq_ignore_ascii_case(kind)
                && (symbol.span == Some(span) || symbol.declaration_span == Some(span))
        })
        .map(|symbol| symbol.id.clone())
}

fn extension_identity_for_name_owner(
    context: &RootSemanticContext,
    name: &str,
    owner: Option<&str>,
    kind: &str,
) -> Option<String> {
    context
        .extensions
        .symbols
        .iter()
        .find(|symbol| {
            symbol.kind.eq_ignore_ascii_case(kind)
                && symbol.name == name
                && symbol.owner.as_deref() == owner
        })
        .map(|symbol| symbol.id.clone())
}

fn qualified_owner_ids(
    context: &RootSemanticContext,
    file_id: FileId,
    qualifier_range: &ByteRange<usize>,
) -> BTreeSet<String> {
    let mut owners = BTreeSet::new();
    for reference in &context.index.references {
        if reference.span.file_id != Some(file_id.raw())
            || reference.span.start != qualifier_range.start
            || reference.span.end != qualifier_range.end
        {
            continue;
        }
        let Some(definition) = context
            .index
            .definitions
            .iter()
            .find(|definition| definition.id == reference.target)
        else {
            continue;
        };
        if definition.kind.eq_ignore_ascii_case("struct") {
            owners.insert(definition.id.clone());
        }
        owners.extend(type_symbol_ids(definition));
    }
    let mut pending = context
        .extensions
        .references
        .iter()
        .filter(|reference| {
            reference.span.is_some_and(|span| {
                span.file_id == Some(file_id.raw())
                    && span.start == qualifier_range.start
                    && span.end == qualifier_range.end
            }) && reference.kind.eq_ignore_ascii_case("typeuse")
        })
        .map(|reference| reference.target.clone())
        .collect::<Vec<_>>();
    let mut seen = BTreeSet::new();
    while let Some(id) = pending.pop() {
        if !seen.insert(id.clone()) {
            continue;
        }
        let Some(symbol) = extension_symbol_for_id(context, &id) else {
            continue;
        };
        if symbol.kind.eq_ignore_ascii_case("enum") {
            owners.insert(symbol.id.clone());
        }
        if let Some(owner) = symbol.owner.as_deref() {
            pending.push(owner.to_owned());
        }
        if let Some(target) = symbol.target.as_deref() {
            pending.push(target.to_owned());
        }
    }
    owners
}

fn strict_completion_candidates(
    context: &RootSemanticContext,
    file_id: FileId,
    byte: usize,
    site: &CompletionSite,
    cancellation: &CancellationToken,
) -> Result<Vec<CompletionCandidate>, IdeError> {
    let mut candidates = Vec::new();
    let owners = site
        .qualifier_range
        .as_ref()
        .map(|range| qualified_owner_ids(context, file_id, range))
        .unwrap_or_default();
    let compiler_cancellation = cancellation.compiler_token();
    let visible_definitions = context
        .completion_definitions_at_with_cancellation(file_id.raw(), byte, &compiler_cancellation)
        .map_err(|error| IdeError(format!("completion analysis cancelled: {error}")))?;
    for definition in visible_definitions {
        check(cancellation)?;
        // A qualified expression is resolved against the compiler-owned
        // container identity below.  Never offer every visible symbol merely
        // because its text happens to share a prefix with the member.
        if site.qualifier.is_some() {
            if !definition.kind.eq_ignore_ascii_case("field") {
                continue;
            }
            let Some(container) = definition.container.as_deref() else {
                continue;
            };
            if owners.is_empty() || !owners.contains(container) {
                continue;
            }
        }
        let detail = signature_detail(&definition)
            .or_else(|| definition.ty.clone())
            .or_else(|| Some(definition.kind.clone()));
        let documentation = definition.documentation.clone().or_else(|| {
            definition
                .signature
                .as_ref()
                .and_then(|signature| signature.documentation.clone())
        });
        if candidate_matches_prefix(&definition.name, &site.prefix) {
            candidates.push(CompletionCandidate {
                context: Some(context.context),
                identity: Some(format!("def:{}", definition.id)),
                label: definition.name.clone(),
                kind: completion_kind_for_definition(&definition),
                detail,
                documentation,
            });
        }
    }
    Ok(candidates)
}

fn extension_completion_candidates(
    context: &RootSemanticContext,
    owner_ids: &BTreeSet<String>,
    site: &CompletionSite,
    cancellation: &CancellationToken,
) -> Result<Vec<CompletionCandidate>, IdeError> {
    let mut candidates = Vec::new();
    if let Some(qualifier) = &site.qualifier {
        let qualifier = qualifier.trim_end_matches("::");
        for enumeration in &context.extensions.enums {
            let Some(enum_identity) =
                extension_identity_for_span(context, enumeration.span, "enum")
            else {
                continue;
            };
            if !owner_ids.contains(&enum_identity) {
                continue;
            }
            for variant in &enumeration.variants {
                check(cancellation)?;
                if candidate_matches_prefix(&variant.name, &site.prefix) {
                    let Some(identity) = extension_identity_for_name_owner(
                        context,
                        &variant.name,
                        Some(enum_identity.as_str()),
                        "enumvariant",
                    ) else {
                        continue;
                    };
                    candidates.push(CompletionCandidate {
                        context:       Some(context.context),
                        identity:      Some(format!("extension:{identity}")),
                        label:         variant.name.clone(),
                        kind:          CompletionKind::Value,
                        detail:        Some(format!(
                            "{}::{} = {}",
                            enumeration.name, variant.name, variant.value
                        )),
                        documentation: None,
                    });
                }
                for alias in &variant.aliases {
                    check(cancellation)?;
                    if candidate_matches_prefix(alias, &site.prefix) {
                        let Some(identity) = extension_identity_for_name_owner(
                            context,
                            alias,
                            Some(enum_identity.as_str()),
                            "enumvariantalias",
                        ) else {
                            continue;
                        };
                        candidates.push(CompletionCandidate {
                            context:       Some(context.context),
                            identity:      Some(format!("extension:{identity}")),
                            label:         alias.clone(),
                            kind:          CompletionKind::Value,
                            detail:        Some(format!(
                                "{}::{} (alias) = {}",
                                enumeration.name, variant.name, variant.value
                            )),
                            documentation: None,
                        });
                    }
                }
            }
        }
        for macro_definition in &context.extensions.macros {
            check(cancellation)?;
            if macro_definition.namespace.as_deref() != Some(qualifier) {
                continue;
            }
            if candidate_matches_prefix(&macro_definition.name, &site.prefix) {
                let namespace = macro_definition.namespace.as_deref().unwrap_or_default();
                let Some(identity) =
                    extension_identity_for_span(context, macro_definition.span, "macro")
                else {
                    continue;
                };
                candidates.push(CompletionCandidate {
                    context:       Some(context.context),
                    identity:      Some(format!("extension:{identity}")),
                    label:         macro_definition.name.clone(),
                    kind:          CompletionKind::Macro,
                    detail:        Some(format!("macro {namespace}::{}", macro_definition.name)),
                    documentation: None,
                });
            }
        }
        return Ok(candidates);
    }

    for enumeration in &context.extensions.enums {
        check(cancellation)?;
        if candidate_matches_prefix(&enumeration.name, &site.prefix) {
            let Some(identity) = extension_identity_for_span(context, enumeration.span, "enum")
            else {
                continue;
            };
            candidates.push(CompletionCandidate {
                context:       Some(context.context),
                identity:      Some(format!("extension:{identity}")),
                label:         enumeration.name.clone(),
                kind:          CompletionKind::Enum,
                detail:        Some(format!(
                    "enum {} : {}",
                    enumeration.name, enumeration.backing
                )),
                documentation: None,
            });
        }
    }
    for alias in &context.extensions.aliases {
        check(cancellation)?;
        if candidate_matches_prefix(&alias.name, &site.prefix) {
            let Some(identity) = extension_identity_for_span(context, alias.span, "typealias")
            else {
                continue;
            };
            candidates.push(CompletionCandidate {
                context:       Some(context.context),
                identity:      Some(format!("extension:{identity}")),
                label:         alias.name.clone(),
                kind:          CompletionKind::Type,
                detail:        Some(format!("type {} = {}", alias.name, alias.target)),
                documentation: None,
            });
        }
    }
    for macro_definition in &context.extensions.macros {
        check(cancellation)?;
        let namespace = macro_definition.namespace.as_deref().unwrap_or_default();
        let label = if namespace.is_empty() {
            macro_definition.name.clone()
        } else {
            format!("{namespace}::{}", macro_definition.name)
        };
        if candidate_matches_prefix(&label, &site.prefix) {
            let Some(identity) =
                extension_identity_for_span(context, macro_definition.span, "macro")
            else {
                continue;
            };
            candidates.push(CompletionCandidate {
                context:       Some(context.context),
                identity:      Some(format!("extension:{identity}")),
                label:         label.clone(),
                kind:          CompletionKind::Macro,
                detail:        Some(format!("macro {label}")),
                documentation: None,
            });
        }
    }
    Ok(candidates)
}

fn keyword_completion_candidates(
    site: &CompletionSite,
    parse: &Parse,
    cursor: usize,
) -> Vec<CompletionCandidate> {
    if site.in_include || site.qualifier.is_some() || !site.keywords {
        return Vec::new();
    }
    use nwscript::compiler::Keyword;

    const TYPE_KEYWORDS: &[Keyword] = &[
        Keyword::Void,
        Keyword::Int,
        Keyword::Float,
        Keyword::String,
        Keyword::Object,
        Keyword::Action,
        Keyword::Vector,
        Keyword::Struct,
        Keyword::Const,
    ];
    const STATEMENT_KEYWORDS: &[Keyword] = &[
        Keyword::If,
        Keyword::Else,
        Keyword::Do,
        Keyword::While,
        Keyword::For,
        Keyword::Return,
        Keyword::Break,
        Keyword::Continue,
        Keyword::Switch,
        Keyword::Case,
        Keyword::Default,
    ];

    let kinds = containing_kinds(parse, cursor);
    let mut keywords = TYPE_KEYWORDS.to_vec();
    // `keyword_completion_context` has already proved that a statement is
    // legal here.  The syntax tree itself determines whether the cursor is in
    // a block; type keywords remain useful at root and in declarations.
    if kinds.contains(&SyntaxKind::Block) {
        keywords.extend_from_slice(STATEMENT_KEYWORDS);
    }
    keywords
        .iter()
        .map(|keyword| keyword.as_str())
        .filter(|label| candidate_matches_prefix(label, &site.prefix))
        .map(|label| CompletionCandidate {
            context:       None,
            identity:      None,
            label:         label.to_owned(),
            kind:          CompletionKind::Keyword,
            detail:        Some("NWScript keyword".to_string()),
            documentation: None,
        })
        .collect()
}

fn completion_context_suffix(context: RootContextId) -> String {
    format!(
        " [context {}:{}]",
        context.project_id().raw(),
        context.root_id()
    )
}

fn completion_candidates_for_file(
    analysis: &Analysis,
    file: &VfsFile,
    parse: &Parse,
    position: Position,
    cancellation: &CancellationToken,
) -> Result<Vec<Completion>, IdeError> {
    let site = completion_site(file, parse, position);
    if site.in_include {
        let Some(include_site) = include_completion_site(file, parse, position) else {
            return Ok(Vec::new());
        };
        let contexts = contexts_for_file(analysis, file.id(), cancellation)?;
        return include_completion_candidates(
            analysis,
            file,
            &contexts,
            &include_site,
            cancellation,
        );
    }
    let byte = byte_at_position(file, position);
    let contexts = contexts_for_file(analysis, file.id(), cancellation)?;
    let mut candidates = Vec::new();
    for context in &contexts {
        check(cancellation)?;
        candidates.extend(strict_completion_candidates(
            context,
            file.id(),
            byte,
            &site,
            cancellation,
        )?);
        check(cancellation)?;
        let owner_ids = site
            .qualifier_range
            .as_ref()
            .map(|range| qualified_owner_ids(context, file.id(), range))
            .unwrap_or_default();
        candidates.extend(extension_completion_candidates(
            context,
            &owner_ids,
            &site,
            cancellation,
        )?);
    }
    candidates.extend(keyword_completion_candidates(
        &site,
        parse,
        file.source_text().byte_to_utf8(byte),
    ));

    // Package event syntax is completed by nwpkg's pure event authority. It
    // contributes only when this physical file belongs to a package event
    // session; ordinary NWScript candidates remain available for malformed or
    // detached sources.
    let event_completions =
        event_queries::event_completions_for_file(analysis, file, position, cancellation)?;

    // A physical include can participate in several roots.  Retain every
    // context-scoped identity, while dropping only exact duplicates produced
    // by repeated authority projections inside one context.
    let mut seen = BTreeSet::new();
    candidates.retain(|candidate| {
        seen.insert((
            candidate.context,
            candidate.identity.clone(),
            candidate.label.clone(),
            candidate.kind,
        ))
    });
    let mut contexts_by_label =
        BTreeMap::<(String, CompletionKind), BTreeSet<RootContextId>>::new();
    for candidate in &candidates {
        if let Some(context) = candidate.context {
            contexts_by_label
                .entry((candidate.label.clone(), candidate.kind))
                .or_default()
                .insert(context);
        }
    }
    candidates.sort_by(|left, right| {
        (
            left.label.to_ascii_lowercase(),
            left.label.clone(),
            left.kind,
            left.context,
            left.identity.clone(),
        )
            .cmp(&(
                right.label.to_ascii_lowercase(),
                right.label.clone(),
                right.kind,
                right.context,
                right.identity.clone(),
            ))
    });

    let mut completions = candidates
        .into_iter()
        .map(|candidate| {
            let ambiguous = candidate.context.is_some_and(|_context| {
                contexts_by_label
                    .get(&(candidate.label.clone(), candidate.kind))
                    .is_some_and(|contexts| contexts.len() > 1)
            });
            let detail = candidate.detail.map(|detail| {
                if ambiguous && let Some(context) = candidate.context {
                    format!("{detail}{}", completion_context_suffix(context))
                } else {
                    detail
                }
            });
            let data = candidate
                .context
                .zip(candidate.identity.as_deref())
                .map(|(context, identity)| scoped_opaque("completion", context, identity));
            Completion {
                label: candidate.label.clone(),
                kind: candidate.kind,
                detail,
                documentation: candidate.documentation,
                insert_text: None,
                sort_text: None,
                filter_text: None,
                text_edit: Some(TextEdit {
                    range:    ide_range_from_bytes(file, site.replacement.clone()),
                    new_text: candidate.label,
                }),
                data,
            }
        })
        .collect::<Vec<_>>();
    completions.extend(event_completions);
    completions.sort_by(|left, right| {
        (
            left.label.to_ascii_lowercase(),
            left.label.clone(),
            left.kind,
            left.detail.clone(),
        )
            .cmp(&(
                right.label.to_ascii_lowercase(),
                right.label.clone(),
                right.kind,
                right.detail.clone(),
            ))
    });
    completions.dedup();
    Ok(completions)
}

/// Lists include names from `Project::files`. Packed resources use logical
/// aliases instead of cache paths. Events and builtins supply generated names.
/// Completion never scans the current directory.
fn include_completion_candidates(
    analysis: &Analysis,
    file: &VfsFile,
    contexts: &[RootSemanticContext],
    site: &CompletionSite,
    cancellation: &CancellationToken,
) -> Result<Vec<Completion>, IdeError> {
    let prefix = site.prefix.to_ascii_lowercase();
    let mut candidates = Vec::new();
    for context in contexts {
        check(cancellation)?;
        let Some(project) = analysis.projects().project(context.context.project_id()) else {
            continue;
        };
        let mut names = BTreeSet::<(String, FileId)>::new();
        for file_id in project.files() {
            check(cancellation)?;
            if *file_id == file.id() {
                continue;
            }
            let Some(candidate_file) = analysis.file(*file_id) else {
                continue;
            };
            for name in project_include_names(project, *file_id, candidate_file) {
                if name.to_ascii_lowercase().starts_with(&prefix) {
                    names.insert((name, *file_id));
                }
            }
        }
        for (name, file_id) in names {
            let detail = format!(
                "NWScript include · context {}:{} · {}",
                context.context.project_id().raw(),
                context.context.root_id(),
                file_id.raw(),
            );
            candidates.push(CompletionCandidate {
                context:       Some(context.context),
                identity:      None,
                label:         name,
                kind:          CompletionKind::Text,
                detail:        Some(detail),
                documentation: None,
            });
        }
    }

    let mut contexts_by_label = BTreeMap::<String, BTreeSet<RootContextId>>::new();
    for candidate in &candidates {
        if let Some(context) = candidate.context {
            contexts_by_label
                .entry(candidate.label.clone())
                .or_default()
                .insert(context);
        }
    }
    let mut completions = candidates
        .into_iter()
        .map(|candidate| {
            let ambiguous = candidate.context.is_some_and(|_context| {
                contexts_by_label
                    .get(&candidate.label)
                    .is_some_and(|contexts| contexts.len() > 1)
            });
            let detail = candidate.detail.map(|detail| {
                if ambiguous && let Some(context) = candidate.context {
                    format!("{detail}{}", completion_context_suffix(context))
                } else {
                    detail
                }
            });
            Completion {
                label: candidate.label.clone(),
                kind: candidate.kind,
                detail,
                documentation: candidate.documentation,
                insert_text: None,
                sort_text: None,
                filter_text: None,
                text_edit: Some(TextEdit {
                    range:    ide_range_from_bytes(file, site.replacement.clone()),
                    new_text: candidate.label,
                }),
                data: None,
            }
        })
        .collect::<Vec<_>>();
    completions.sort_by(|left, right| {
        (
            left.label.to_ascii_lowercase(),
            left.label.clone(),
            left.detail.clone(),
        )
            .cmp(&(
                right.label.to_ascii_lowercase(),
                right.label.clone(),
                right.detail.clone(),
            ))
    });
    completions.dedup();
    Ok(completions)
}

fn project_include_names(
    project: &crate::project::Project,
    file_id: FileId,
    file: &VfsFile,
) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let is_generated = project.generated_files().contains(&file_id);
    let is_builtin = project
        .builtin_status()
        .source()
        .is_some_and(|source| nwscript::physical_sources_equal(source, file.path()));

    if !is_generated
        && !is_builtin
        && let Some(relative) = relative_include_name(project, file.path())
    {
        names.insert(relative);
        if let Some(file_name) = file.path().file_name().and_then(|name| name.to_str()) {
            names.insert(file_name.to_owned());
        }
    }

    // Generated event sources have logical names even though their VFS path
    // is content-addressed. Their position in `generated_files` is stable
    // with respect to materialize_event_sources.
    if is_generated {
        let generated = project.event_snapshot().generated_name();
        let initializer = project.event_snapshot().initializer_name();
        let generated_ids = project.generated_files();
        if generated_ids.first().copied() == Some(file_id) {
            if let Some(name) = generated {
                names.insert(format!("{name}.nss"));
            }
        } else if generated_ids.get(1).copied() == Some(file_id)
            && let Some(name) = initializer
        {
            names.insert(format!("{name}.nss"));
        }
    }
    if is_builtin {
        names.insert("nwscript.nss".to_owned());
    }

    // Packed game sources are represented by ordinary cache-backed VFS files;
    // their authored include aliases are the canonical names available to
    // completion.  This also preserves package-specific aliases exactly.
    for root in project.compilation_roots() {
        for edge in root.edges().iter().filter(|edge| edge.to == file_id) {
            names.insert(edge.include_name.clone());
        }
    }
    names
}

fn resolved_completion_identity(
    context: &RootSemanticContext,
    identity: &str,
) -> Option<(Option<String>, Option<String>)> {
    if let Some(symbol_id) = identity.strip_prefix("extension:") {
        let symbol = context
            .extensions
            .symbols
            .iter()
            .find(|symbol| symbol.id == symbol_id)?;
        if symbol.kind.eq_ignore_ascii_case("enum") {
            let enumeration = context.extensions.enums.iter().find(|enumeration| {
                enumeration.span == symbol.span || enumeration.span == symbol.declaration_span
            })?;
            return Some((
                Some(format!(
                    "enum {} : {}",
                    enumeration.name, enumeration.backing
                )),
                None,
            ));
        }
        if symbol.kind.eq_ignore_ascii_case("enumvariant")
            || symbol.kind.eq_ignore_ascii_case("enumvariantalias")
        {
            let owner = symbol.owner.as_deref()?;
            let enumeration = context.extensions.enums.iter().find(|enumeration| {
                extension_identity_for_span(context, enumeration.span, "enum").as_deref()
                    == Some(owner)
            })?;
            let variant = enumeration.variants.iter().find(|variant| {
                variant.name == symbol.name
                    || variant.span == symbol.span
                    || variant.aliases.iter().any(|alias| {
                        extension_identity_for_name_owner(
                            context,
                            alias,
                            Some(owner),
                            "enumvariantalias",
                        )
                        .as_deref()
                            == Some(symbol_id)
                    })
            })?;
            let alias = symbol.kind.eq_ignore_ascii_case("enumvariantalias");
            return Some((
                Some(if alias {
                    format!(
                        "{}::{} (alias) = {}",
                        enumeration.name, variant.name, variant.value
                    )
                } else {
                    format!("{}::{} = {}", enumeration.name, variant.name, variant.value)
                }),
                None,
            ));
        }
        if symbol.kind.eq_ignore_ascii_case("typealias") {
            let alias =
                context.extensions.aliases.iter().find(|alias| {
                    alias.span == symbol.span || alias.span == symbol.declaration_span
                })?;
            return Some((
                Some(format!("type {} = {}", alias.name, alias.target)),
                None,
            ));
        }
        if symbol.kind.eq_ignore_ascii_case("macro") {
            let macro_definition = context.extensions.macros.iter().find(|macro_definition| {
                macro_definition.span == symbol.span
                    || macro_definition.declaration_span == symbol.span
            })?;
            let namespace = macro_definition.namespace.as_deref().unwrap_or_default();
            return Some((
                Some(format!("macro {namespace}::{}", macro_definition.name)),
                None,
            ));
        }
        return Some((Some(symbol.kind.clone()), None));
    }
    if let Some(id) = identity.strip_prefix("def:") {
        let definition = context
            .index
            .definitions
            .iter()
            .find(|definition| definition.id == id)?;
        return Some((
            signature_detail(definition)
                .or_else(|| definition.ty.clone())
                .or_else(|| Some(definition.kind.clone())),
            definition.documentation.clone().or_else(|| {
                definition
                    .signature
                    .as_ref()
                    .and_then(|signature| signature.documentation.clone())
            }),
        ));
    }
    None
}

fn signature_detail(definition: &SemanticDefinition) -> Option<String> {
    let signature = definition.signature.as_ref()?;
    let parameters = signature
        .parameters
        .iter()
        .map(|parameter| {
            let mut value = format!("{} {}", parameter.ty, parameter.name);
            if parameter.optional
                && let Some(default) = &parameter.default
            {
                value.push_str(" = ");
                value.push_str(default);
            }
            value
        })
        .collect::<Vec<_>>()
        .join(", ");
    Some(format!(
        "{} {}({parameters})",
        signature.return_type, definition.name
    ))
}

fn has_target(targets: &BTreeSet<SymbolKey>, context: RootContextId, id: &str) -> bool {
    targets.contains(&SymbolKey {
        context,
        id: id.to_owned(),
    })
}

fn all_contexts(
    analysis: &Analysis,
    cancellation: &CancellationToken,
) -> Result<Vec<RootSemanticContext>, IdeError> {
    let mut contexts = Vec::new();
    for context in analysis.root_contexts() {
        check(cancellation)?;
        if let Some(context) = analysis.semantic_context(context).map_err(to_ide_error)? {
            contexts.push(context);
        }
    }
    Ok(contexts)
}

fn matching_targets(
    analysis: &Analysis,
    document: &DocumentId,
    position: Position,
    cancellation: &CancellationToken,
) -> Result<(FileId, BTreeSet<SymbolKey>, Vec<RootSemanticContext>), IdeError> {
    let Some(file) = file_for_document(analysis, document)? else {
        return Err(IdeError(format!("unknown document {document}")));
    };
    let byte = byte_at_position(file, position);
    let contexts = contexts_for_file(analysis, file.id(), cancellation)?;
    let mut targets = target_ids_at(&contexts, file.id(), byte);
    // A client often sends the cursor at the right edge of an identifier.  The
    // span is still the authority; looking at its final byte is not a textual
    // fallback and makes navigation stable at that boundary.
    if targets.is_empty() && byte > 0 {
        targets = target_ids_at(&contexts, file.id(), byte - 1);
    }
    Ok((file.id(), targets, contexts))
}

fn all_target_definitions(
    analysis: &Analysis,
    contexts: &[RootSemanticContext],
    targets: &BTreeSet<SymbolKey>,
) -> Vec<Location> {
    let mut locations = Vec::new();
    for context in contexts {
        for definition in &context.index.definitions {
            if has_target(targets, context.context, &definition.id)
                && let Some(span) = definition.span
                && let Some(location) = span_location(analysis, span)
            {
                locations.push(location);
            }
        }
    }
    locations.extend(extension_target_definitions(analysis, contexts, targets));
    dedup_locations(&mut locations);
    locations
}

fn extension_symbol_for_id<'a>(
    context: &'a RootSemanticContext,
    id: &str,
) -> Option<&'a ExtensionSymbolFact> {
    context
        .extensions
        .symbols
        .iter()
        .find(|symbol| symbol.id == id)
}

fn extension_target_definitions(
    analysis: &Analysis,
    contexts: &[RootSemanticContext],
    targets: &BTreeSet<SymbolKey>,
) -> Vec<Location> {
    let mut locations = Vec::new();
    for context in contexts {
        for target in targets
            .iter()
            .filter(|target| target.context == context.context)
        {
            let Some(symbol) = extension_symbol_for_id(context, &target.id) else {
                continue;
            };
            // Generated symbols are source-addressable only through their
            // retained origin.  They remain navigable, but their synthetic
            // name is never treated as a source declaration.
            if let Some(span) = symbol.span.or(symbol.declaration_span)
                && let Some(location) = span_location(analysis, span)
            {
                locations.push(location);
            }
        }
    }
    dedup_locations(&mut locations);
    locations
}

fn extension_target_references(
    analysis: &Analysis,
    contexts: &[RootSemanticContext],
    targets: &BTreeSet<SymbolKey>,
) -> Vec<Location> {
    let mut locations = Vec::new();
    for context in contexts {
        for reference in &context.extensions.references {
            if !targets
                .iter()
                .any(|target| target.context == context.context && target.id == reference.target)
            {
                continue;
            }
            if let Some(span) = reference.span
                && let Some(location) = span_location(analysis, span)
            {
                locations.push(location);
            }
        }
    }
    dedup_locations(&mut locations);
    locations
}

fn extension_type_targets(
    analysis: &Analysis,
    context: &RootSemanticContext,
    target: &str,
) -> Vec<Location> {
    let mut locations = Vec::new();
    let Some(symbol) = extension_symbol_for_id(context, target) else {
        return locations;
    };
    let mut ids = BTreeSet::new();
    if symbol.kind.eq_ignore_ascii_case("typealias") {
        ids.insert(symbol.id.clone());
    }
    if let Some(owner) = symbol.owner.as_deref() {
        ids.insert(owner.to_owned());
    }
    if let Some(alias_target) = symbol.target.as_deref() {
        ids.insert(alias_target.to_owned());
    }
    // Type aliases can be reached through a type-use reference. Follow only
    // compiler-owned target IDs, with a visited set to keep malformed alias
    // cycles harmless and deterministic.
    let mut pending = vec![symbol.id.clone()];
    while let Some(id) = pending.pop() {
        let Some(current) = extension_symbol_for_id(context, &id) else {
            continue;
        };
        if let Some(next) = current.target.as_deref()
            && ids.insert(next.to_owned())
        {
            pending.push(next.to_owned());
        }
    }
    for id in ids {
        if let Some(candidate) = extension_symbol_for_id(context, &id)
            && let Some(span) = candidate.span.or(candidate.declaration_span)
            && let Some(location) = span_location(analysis, span)
        {
            locations.push(location);
        }
    }
    dedup_locations(&mut locations);
    locations
}

#[derive(Clone, Copy)]
enum DefinitionSelection {
    /// Prefer a source prototype, falling back to an implementation when no
    /// prototype exists in this context.
    Declaration,
    /// Prefer a source implementation, falling back to a prototype when no
    /// implementation exists in this context.
    Definition,
}

fn selected_target_definitions(
    analysis: &Analysis,
    contexts: &[RootSemanticContext],
    targets: &BTreeSet<SymbolKey>,
    selection: DefinitionSelection,
) -> Vec<Location> {
    let mut locations = Vec::new();
    for context in contexts {
        for target in targets
            .iter()
            .filter(|target| target.context == context.context)
        {
            let definitions = context
                .index
                .definitions
                .iter()
                .filter(|definition| definition.id == target.id)
                .collect::<Vec<_>>();
            if definitions.is_empty() {
                continue;
            }
            let is_function = definitions
                .iter()
                .any(|definition| definition.kind.eq_ignore_ascii_case("function"));
            let selected = if !is_function {
                definitions
            } else {
                let preferred_role = match selection {
                    DefinitionSelection::Declaration => Some(SemanticFunctionRole::Declaration),
                    DefinitionSelection::Definition => Some(SemanticFunctionRole::Implementation),
                };
                let preferred = definitions
                    .iter()
                    .copied()
                    .filter(|definition| definition.function_role == preferred_role)
                    .collect::<Vec<_>>();
                if preferred.is_empty() {
                    let fallback = definitions
                        .iter()
                        .copied()
                        .filter(|definition| {
                            definition.function_role
                                == preferred_role.map(|role| match role {
                                    SemanticFunctionRole::Declaration => {
                                        SemanticFunctionRole::Implementation
                                    }
                                    SemanticFunctionRole::Implementation => {
                                        SemanticFunctionRole::Declaration
                                    }
                                })
                        })
                        .collect::<Vec<_>>();
                    if fallback.is_empty() {
                        definitions
                    } else {
                        fallback
                    }
                } else {
                    preferred
                }
            };
            for definition in selected {
                if let Some(span) = definition.span
                    && let Some(location) = span_location(analysis, span)
                {
                    locations.push(location);
                }
            }
        }
    }
    // Extension declarations have no prototype/implementation role. Their
    // exact compiler-owned declaration is the answer for either LSP flavor.
    locations.extend(extension_target_definitions(analysis, contexts, targets));
    dedup_locations(&mut locations);
    locations
}

fn all_target_references(
    analysis: &Analysis,
    contexts: &[RootSemanticContext],
    targets: &BTreeSet<SymbolKey>,
) -> Vec<Location> {
    let mut locations = Vec::new();
    for context in contexts {
        for reference in &context.index.references {
            if has_target(targets, context.context, &reference.target)
                && let Some(location) = span_location(analysis, reference.span)
            {
                locations.push(location);
            }
        }
    }
    locations.extend(extension_target_references(analysis, contexts, targets));
    dedup_locations(&mut locations);
    locations
}

fn root_file_for_context(analysis: &Analysis, context: RootContextId) -> Option<FileId> {
    let project = analysis.projects().project(context.project_id())?;
    project
        .compilation_roots()
        .iter()
        .find(|root| root.id().raw() == context.root_id())
        .map(|root| root.root_file())
}

fn compilation_root_for_context(
    analysis: &Analysis,
    context: RootContextId,
) -> Option<&CompilationRoot> {
    analysis
        .projects()
        .project(context.project_id())?
        .compilation_roots()
        .iter()
        .find(|root| root.id().raw() == context.root_id())
}

fn normalized_include_name(name: &str) -> String {
    name.replace('\\', "/").to_ascii_lowercase()
}

fn include_literal_name(token: &syntax::SyntaxToken) -> Option<String> {
    let text = token.text();
    let bytes = text.as_bytes();
    (bytes.len() >= 2 && bytes.first() == Some(&b'"') && bytes.last() == Some(&b'"'))
        .then(|| text[1..text.len().saturating_sub(1)].to_owned())
}

fn include_token_ranges(parse: &Parse) -> Vec<(syntax::SyntaxToken, String, ByteRange<usize>)> {
    parse
        .root()
        .descendants()
        .filter(|node| node.kind() == SyntaxKind::IncludeDirective)
        .flat_map(|node| {
            node.descendants_with_tokens().filter_map(|element| {
                let token = element.into_token()?;
                if token.kind() != SyntaxKind::String {
                    return None;
                }
                let name = include_literal_name(&token)?;
                let range = parse.source().utf8_range_to_bytes(
                    usize::from(token.text_range().start())..usize::from(token.text_range().end()),
                );
                Some((token, name, range))
            })
        })
        .collect()
}

fn document_links_for_file(
    analysis: &Analysis,
    file: &VfsFile,
    contexts: &[RootSemanticContext],
) -> Vec<DocumentLink> {
    let mut links = Vec::new();
    let Ok(parse) = analysis.parse(file.id()) else {
        return links;
    };
    for (_, name, byte_range) in include_token_ranges(&parse) {
        let normalized = normalized_include_name(&name);
        let range = ide_range_from_bytes(file, byte_range.clone());
        let mut had_link = false;
        for context in contexts {
            let Some(root) = compilation_root_for_context(analysis, context.context) else {
                continue;
            };
            for edge in root.edges().iter().filter(|edge| {
                edge.from == file.id() && normalized_include_name(&edge.include_name) == normalized
            }) {
                let Some(target) = analysis.file(edge.to) else {
                    continue;
                };
                had_link = true;
                links.push(DocumentLink {
                    range,
                    target: Some(file_document(target)),
                    tooltip: None,
                });
            }
            if root.unresolved_includes().iter().any(|include| {
                include.from == file.id()
                    && include.start == byte_range.start
                    && include.end == byte_range.end
                    && normalized_include_name(&include.include_name) == normalized
            }) {
                had_link = true;
                links.push(DocumentLink {
                    range,
                    target: None,
                    tooltip: Some("unresolved include".to_string()),
                });
            }
        }
        if !had_link {
            // Keep a link for a syntactically valid include even when project
            // discovery has not produced a root yet.  Its absent target is a
            // visible, non-navigable placeholder rather than a guessed path.
            links.push(DocumentLink {
                range,
                target: None,
                tooltip: Some(format!("include `{name}` is not resolved")),
            });
        }
    }
    links.sort_by(|left, right| {
        (
            left.range.start,
            left.range.end,
            left.target.clone(),
            left.tooltip.clone(),
        )
            .cmp(&(
                right.range.start,
                right.range.end,
                right.target.clone(),
                right.tooltip.clone(),
            ))
    });
    links.dedup();
    links
}

fn relative_include_name(project: &crate::project::Project, path: &Path) -> Option<String> {
    let mut roots = vec![project.source_root().to_path_buf()];
    if let Some(package) = project.package() {
        roots.extend(package.dependency_source_roots().iter().cloned());
    }
    roots
        .iter()
        .filter_map(|root| path.strip_prefix(root).ok())
        .min_by_key(|relative| relative.components().count())
        .map(|relative| relative.to_string_lossy().replace('\\', "/"))
}

fn known_include_candidates(
    analysis: &Analysis,
    contexts: &[RootSemanticContext],
    current_file: FileId,
    include_name: &str,
) -> Vec<(FileId, String)> {
    let normalized = normalized_include_name(include_name);
    let normalized_without_extension = if Path::new(&normalized).extension().is_none() {
        format!("{normalized}.nss")
    } else {
        normalized.clone()
    };
    let mut candidates = Vec::new();
    for context in contexts {
        let Some(project) = analysis.projects().project(context.context.project_id()) else {
            continue;
        };
        let mut file_ids = project.files().to_vec();
        // Generated/game sources can be materialized into the read-only VFS
        // after a root was built.  They remain authoritative known sources,
        // but need not have been part of that root's original file list.
        let mut roots = vec![project.source_root().to_path_buf()];
        if let Some(package) = project.package() {
            roots.extend(package.dependency_source_roots().iter().cloned());
        }
        file_ids.extend(
            analysis
                .vfs()
                .files()
                .filter(|file| roots.iter().any(|root| file.path().starts_with(root)))
                .map(|file| file.id()),
        );
        file_ids.sort();
        file_ids.dedup();
        for file_id in file_ids {
            if file_id == current_file {
                continue;
            }
            let Some(file) = analysis.file(file_id) else {
                continue;
            };
            let Some(relative) = relative_include_name(project, file.path()) else {
                continue;
            };
            let normalized_relative = normalized_include_name(&relative);
            let basename = file
                .path()
                .file_name()
                .map(|name| name.to_string_lossy().to_ascii_lowercase());
            let matches = normalized_relative == normalized
                || normalized_relative == normalized_without_extension
                || basename.as_deref() == Some(normalized.as_str())
                || basename.as_deref() == Some(normalized_without_extension.as_str());
            if matches {
                candidates.push((file_id, relative));
            }
        }
    }
    candidates.sort();
    candidates.dedup();
    candidates
}

fn missing_include_actions(
    analysis: &Analysis,
    file: &VfsFile,
    contexts: &[RootSemanticContext],
    diagnostics: &[Diagnostic],
) -> Vec<CodeAction> {
    let Ok(parse) = analysis.parse(file.id()) else {
        return Vec::new();
    };
    let mut actions = Vec::new();
    for (_, include_name, byte_range) in include_token_ranges(&parse) {
        let unresolved = contexts.iter().any(|context| {
            compilation_root_for_context(analysis, context.context).is_some_and(|root| {
                root.unresolved_includes().iter().any(|include| {
                    include.from == file.id()
                        && include.start == byte_range.start
                        && include.end == byte_range.end
                        && normalized_include_name(&include.include_name)
                            == normalized_include_name(&include_name)
                })
            })
        });
        if !unresolved {
            continue;
        }
        let candidates = known_include_candidates(analysis, contexts, file.id(), &include_name);
        if candidates.len() != 1 {
            continue;
        }
        let Some((_, replacement)) = candidates.first() else {
            continue;
        };
        let replacement_text = format!("\"{replacement}\"");
        let range = ide_range_from_bytes(file, byte_range);
        let addressed = diagnostics
            .iter()
            .filter(|diagnostic| {
                diagnostic.code == "include.not-found" && diagnostic.range == range
            })
            .cloned()
            .collect::<Vec<_>>();
        let diagnostics = if addressed.is_empty() {
            vec![Diagnostic {
                range,
                severity: Severity::Error,
                code: "include.not-found".to_string(),
                message: format!("included source '{include_name}' was not found"),
                source: "nwlsp.semantic".to_string(),
            }]
        } else {
            addressed
        };
        actions.push(CodeAction {
            title: format!("Use include {replacement}"),
            kind: Some("quickfix".to_string()),
            diagnostics,
            edits: BTreeMap::from([(
                file_document(file),
                vec![TextEdit {
                    range,
                    new_text: replacement_text,
                }],
            )]),
            command: None,
        });
    }
    actions.sort_by_key(|action| action.title.clone());
    actions.dedup();
    actions
}

fn semantic_tokens_for_file(
    analysis: &Analysis,
    file: &VfsFile,
    contexts: &[RootSemanticContext],
    requested: Option<ByteRange<usize>>,
) -> Vec<SemanticToken> {
    let Ok(parse) = analysis.parse(file.id()) else {
        return Vec::new();
    };
    let mut raw = Vec::<(ByteRange<usize>, &'static str)>::new();
    for element in parse.root().descendants_with_tokens() {
        let Some(token) = element.into_token() else {
            continue;
        };
        let Some(lexical) = lexical_semantic_token_type(token.kind()) else {
            continue;
        };
        let token_range = token_byte_range(file, &token);
        for segment in single_line_byte_ranges(file, token_range) {
            if requested.as_ref().is_some_and(|requested| {
                segment.start < requested.start || segment.end > requested.end
            }) {
                continue;
            }
            let token_type = if token.kind() == SyntaxKind::Identifier {
                semantic_token_type_at(contexts, file.id(), segment.start).unwrap_or(lexical)
            } else {
                lexical
            };
            raw.push((segment, token_type));
        }
    }
    raw.sort_by_key(|(range, token_type)| (range.start, range.end, *token_type));
    let mut result = Vec::new();
    let mut previous_end = 0usize;
    for (range, token_type) in raw {
        if range.start < previous_end {
            continue;
        }
        let ide_range = ide_range_from_bytes(file, range.clone());
        if ide_range.start.line != ide_range.end.line || ide_range.start >= ide_range.end {
            continue;
        }
        previous_end = range.end;
        result.push(SemanticToken {
            range:      ide_range,
            token_type: token_type.to_string(),
            modifiers:  Vec::new(),
        });
    }
    result
}

fn call_argument_ranges(parse: &Parse, call: SemanticSpan) -> Vec<ByteRange<usize>> {
    let call_range = parse.source().byte_range_to_utf8(call.start..call.end);
    let Some(call_node) = parse
        .root()
        .descendants()
        .filter(|node| {
            node.kind() == SyntaxKind::CallExpression
                && usize::from(node.text_range().start()) <= call_range.start
                && usize::from(node.text_range().end()) >= call_range.end
        })
        .min_by_key(|node| usize::from(node.text_range().len()))
    else {
        return Vec::new();
    };
    let Some(arguments) = call_node
        .children()
        .find(|node| node.kind() == SyntaxKind::Parenthesized)
    else {
        return Vec::new();
    };
    arguments
        .children()
        .map(|argument| {
            parse.source().utf8_range_to_bytes(
                usize::from(argument.text_range().start())
                    ..usize::from(argument.text_range().end()),
            )
        })
        .collect()
}

fn argument_is_parameter_name(parse: &Parse, range: ByteRange<usize>, parameter: &str) -> bool {
    let utf8 = parse.source().byte_range_to_utf8(range);
    let identifiers = parse
        .root()
        .descendants_with_tokens()
        .filter_map(|element| element.into_token())
        .filter(|token| {
            token.kind() == SyntaxKind::Identifier
                && usize::from(token.text_range().start()) >= utf8.start
                && usize::from(token.text_range().end()) <= utf8.end
        })
        .collect::<Vec<_>>();
    identifiers.len() == 1
        && identifiers
            .first()
            .is_some_and(|identifier| identifier.text() == parameter)
}

fn argument_is_literal(parse: &Parse, range: ByteRange<usize>) -> bool {
    let utf8 = parse.source().byte_range_to_utf8(range);
    let mut saw_literal = false;
    for token in parse
        .root()
        .descendants_with_tokens()
        .filter_map(|element| element.into_token())
        .filter(|token| {
            usize::from(token.text_range().start()) >= utf8.start
                && usize::from(token.text_range().end()) <= utf8.end
        })
    {
        match token.kind() {
            SyntaxKind::Whitespace
            | SyntaxKind::LineComment
            | SyntaxKind::BlockComment
            | SyntaxKind::Punctuation => {}
            SyntaxKind::String | SyntaxKind::Integer | SyntaxKind::Float => {
                saw_literal = true;
            }
            // A name, call, or other expression means this is not a literal
            // argument even when it contains a nested literal.
            _ => return false,
        }
    }
    saw_literal
}

fn inlay_hints_for_file(
    analysis: &Analysis,
    file: &VfsFile,
    contexts: &[RootSemanticContext],
    requested: Option<Range>,
) -> Vec<InlayHint> {
    let Ok(parse) = analysis.parse(file.id()) else {
        return Vec::new();
    };
    let mut hints = Vec::new();
    for context in contexts {
        for call in &context.index.calls {
            if call.span.file_id != Some(file.id().raw()) {
                continue;
            }
            let Some(definition) = context
                .index
                .definitions
                .iter()
                .find(|definition| definition.id == call.target)
            else {
                continue;
            };
            let Some(signature) = definition.signature.as_ref() else {
                continue;
            };
            for (index, argument) in call_argument_ranges(&parse, call.span)
                .into_iter()
                .enumerate()
            {
                let Some(parameter) = signature.parameters.get(index) else {
                    continue;
                };
                if argument_is_parameter_name(&parse, argument.clone(), &parameter.name) {
                    continue;
                }
                let position = file.source_text().byte_to_position(argument.start);
                if requested.is_some_and(|range| {
                    !range.contains(Position::new(position.line, position.utf16_col))
                }) {
                    continue;
                }
                hints.push(InlayHint {
                    position:             Position::new(position.line, position.utf16_col),
                    label:                format!("{}:", parameter.name),
                    kind:                 Some(InlayHintKind::Parameter),
                    parameter_is_literal: argument_is_literal(&parse, argument),
                    padding_left:         false,
                    padding_right:        true,
                });
            }
        }
        for enumeration in &context.extensions.enums {
            if !enumeration.backing.eq_ignore_ascii_case("int") {
                continue;
            }
            for variant in &enumeration.variants {
                if variant.explicit {
                    continue;
                }
                let Some(span) = variant.span else {
                    continue;
                };
                if span.file_id != Some(file.id().raw()) {
                    continue;
                }
                let position = file.source_text().byte_to_position(span.end);
                let position = Position::new(position.line, position.utf16_col);
                if requested.is_some_and(|range| !range.contains(position)) {
                    continue;
                }
                hints.push(InlayHint {
                    position,
                    label: format!(" = {}", variant.value),
                    kind: Some(InlayHintKind::Type),
                    parameter_is_literal: false,
                    padding_left: true,
                    padding_right: false,
                });
            }
        }
    }
    hints.sort_by_key(|hint| (hint.position, hint.label.clone(), hint.kind));
    hints.dedup();
    hints
}

fn folding_ranges_for_file(analysis: &Analysis, file: &VfsFile) -> Vec<FoldingRange> {
    let Ok(parse) = analysis.parse(file.id()) else {
        return Vec::new();
    };
    let mut ranges = Vec::new();
    for node in parse.root().descendants() {
        let kind = match node.kind() {
            SyntaxKind::Block
            | SyntaxKind::FunctionDefinition
            | SyntaxKind::StructDefinition
            | SyntaxKind::EnumDefinition
            | SyntaxKind::MacroDefinition
            | SyntaxKind::TokenTree => Some("region"),
            _ => None,
        };
        let Some(kind) = kind else {
            continue;
        };
        let bytes = parse.source().utf8_range_to_bytes(
            usize::from(node.text_range().start())..usize::from(node.text_range().end()),
        );
        let range = ide_range_from_bytes(file, bytes);
        if range.start.line < range.end.line {
            ranges.push(FoldingRange {
                range,
                kind: Some(kind.to_string()),
                collapsed_text: None,
            });
        }
    }
    for element in parse.root().descendants_with_tokens() {
        let Some(token) = element.into_token() else {
            continue;
        };
        if !matches!(
            token.kind(),
            SyntaxKind::LineComment | SyntaxKind::BlockComment
        ) {
            continue;
        }
        let bytes = token_byte_range(file, &token);
        let range = ide_range_from_bytes(file, bytes);
        if range.start.line < range.end.line {
            ranges.push(FoldingRange {
                range,
                kind: Some("comment".to_string()),
                collapsed_text: None,
            });
        }
    }
    ranges.sort_by_key(|range| (range.range.start, range.range.end, range.kind.clone()));
    ranges.dedup();
    ranges
}

fn selection_range_for_position(
    file: &VfsFile,
    parse: &Parse,
    position: Position,
) -> SelectionRange {
    let byte = byte_at_position(file, position);
    let cursor = file.source_text().byte_to_utf8(byte);
    let contains = |start: usize, end: usize| {
        start <= cursor && (cursor < end || (start < end && cursor == end))
    };
    let mut ranges = parse
        .root()
        .descendants_with_tokens()
        .filter_map(|element| {
            let text_range = element.text_range();
            let start = usize::from(text_range.start());
            let end = usize::from(text_range.end());
            contains(start, end).then_some(start..end)
        })
        .chain(parse.root().descendants().filter_map(|node| {
            let text_range = node.text_range();
            let start = usize::from(text_range.start());
            let end = usize::from(text_range.end());
            contains(start, end).then_some(start..end)
        }))
        .filter(|range| range.start < range.end)
        .collect::<Vec<_>>();
    ranges.sort_by_key(|range| (range.end.saturating_sub(range.start), range.start));
    ranges.dedup();
    if ranges.is_empty() {
        let full = 0..parse.source().utf8_len();
        return SelectionRange {
            range:  ide_range_from_bytes(file, parse.source().utf8_range_to_bytes(full)),
            parent: None,
        };
    }
    let mut selection = None;
    for range in ranges.into_iter().rev() {
        let current = SelectionRange {
            range:  ide_range_from_bytes(file, parse.source().utf8_range_to_bytes(range)),
            parent: selection.map(Box::new),
        };
        selection = Some(current);
    }
    selection.unwrap_or_else(|| SelectionRange {
        range:  ide_range_from_bytes(file, 0..0),
        parent: None,
    })
}

fn convert_format_edits(file: &VfsFile, edits: Vec<syntax::TextEdit>) -> Vec<TextEdit> {
    edits
        .into_iter()
        .filter_map(|edit| {
            let bytes = file.source_text().utf8_range_to_bytes(edit.range.clone());
            (bytes.start <= bytes.end).then_some(TextEdit {
                range:    ide_range_from_bytes(file, bytes),
                new_text: edit.replacement,
            })
        })
        .collect()
}

fn formatting_for_file(
    analysis: &Analysis,
    file: &VfsFile,
    requested: Option<Range>,
    options: FormattingOptions,
) -> Result<Vec<TextEdit>, IdeError> {
    let parse = analysis.parse(file.id()).map_err(to_ide_error)?;
    let options = FormatOptions {
        indent_width: usize::try_from(options.tab_size.max(1)).unwrap_or(usize::MAX),
        use_tabs:     !options.insert_spaces,
    };
    let edits = requested.map_or_else(
        || syntax::format_document(&parse, options),
        |range| {
            let start = byte_at_position(file, range.start);
            let end = byte_at_position(file, range.end).max(start);
            let utf8 = file.source_text().byte_range_to_utf8(start..end);
            syntax::format_range(&parse, utf8, options)
        },
    );
    Ok(convert_format_edits(file, edits))
}

fn on_type_formatting_for_file(
    analysis: &Analysis,
    file: &VfsFile,
    position: Position,
    trigger: &str,
    options: FormattingOptions,
) -> Result<Vec<TextEdit>, IdeError> {
    let Some(trigger) = trigger.chars().next() else {
        return Ok(Vec::new());
    };
    let parse = analysis.parse(file.id()).map_err(to_ide_error)?;
    let byte = byte_at_position(file, position);
    let utf8 = file.source_text().byte_to_utf8(byte);
    let options = FormatOptions {
        indent_width: usize::try_from(options.tab_size.max(1)).unwrap_or(usize::MAX),
        use_tabs:     !options.insert_spaces,
    };
    Ok(convert_format_edits(
        file,
        syntax::format_on_type(&parse, utf8, trigger, options),
    ))
}

fn diagnostic_severity(code: &str) -> Severity {
    // The compiler currently reports hard errors only.  Keep this mapping
    // explicit so a future warning-producing authority does not accidentally
    // alter the stable diagnostic code or source field.
    if code.starts_with("warning.") {
        Severity::Warning
    } else {
        Severity::Error
    }
}

fn semantic_diagnostic(
    analysis: &Analysis,
    context: &RootSemanticContext,
    diagnostic: &SemanticDiagnostic,
    current_file: FileId,
) -> Option<Diagnostic> {
    let (range, source) = if let Some(span) = diagnostic.span {
        if span.file_id != Some(current_file.raw()) {
            return None;
        }
        let (_, range) = span_range(analysis, span)?;
        (range, "nwlsp.semantic".to_string())
    } else {
        // Diagnostics without a compiler span belong to the root.  They are
        // shown only on that physical root, never duplicated on every include.
        if root_file_for_context(analysis, context.context) != Some(current_file) {
            return None;
        }
        let file = analysis.file(current_file)?;
        (
            ide_range(file.source_text(), 0, file.bytes().len()),
            "nwlsp.semantic".to_string(),
        )
    };
    Some(Diagnostic {
        range,
        severity: diagnostic_severity(&diagnostic.code),
        code: diagnostic.code.clone(),
        message: diagnostic.message.clone(),
        source,
    })
}

// -------------------------------------------------------------------------
// Symbol conversion

fn symbol_kind(kind: &str) -> SymbolKind {
    let kind = kind.to_ascii_lowercase();
    match kind.as_str() {
        "function" | "builtinfunction" => SymbolKind::Function,
        "global" | "local" | "parameter" => SymbolKind::Variable,
        "constant" | "builtinconstant" => SymbolKind::Constant,
        "struct" | "engine_structure" | "enginestructure" => SymbolKind::Struct,
        "field" => SymbolKind::Field,
        "enum" => SymbolKind::Enum,
        "enum_member" | "enummember" | "enumvariant" | "enumvariantalias" => SymbolKind::EnumMember,
        "type_alias" | "typealias" => SymbolKind::TypeAlias,
        "macro" => SymbolKind::Macro,
        "event" => SymbolKind::Event,
        _ => SymbolKind::Variable,
    }
}

fn definition_symbol(
    analysis: &Analysis,
    definition: &SemanticDefinition,
    children: Vec<Symbol>,
) -> Option<Symbol> {
    let selection_span = definition.span?;
    let selection_range = span_range(analysis, selection_span)?.1;
    let declaration_range = definition
        .declaration_span
        .and_then(|span| span_range(analysis, span).map(|(_, range)| range))
        .unwrap_or(selection_range);
    let detail = definition
        .signature
        .as_ref()
        .map(|signature| {
            let parameters = signature
                .parameters
                .iter()
                .map(|parameter| format!("{} {}", parameter.ty, parameter.name))
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "{} {}({})",
                signature.return_type, definition.name, parameters
            )
        })
        .or_else(|| definition.ty.clone());
    Some(Symbol {
        name: definition.name.clone(),
        kind: symbol_kind(&definition.kind),
        location: Location {
            document: span_location(
                analysis,
                definition.declaration_span.unwrap_or(selection_span),
            )?
            .document,
            range:    declaration_range,
        },
        selection_range,
        detail,
        children,
    })
}

fn symbols_from_definitions(
    analysis: &Analysis,
    definitions: &[SemanticDefinition],
) -> Vec<Symbol> {
    let mut definitions = definitions.to_vec();
    definitions.sort_by_key(|definition| {
        (
            definition.name.clone(),
            definition.kind.clone(),
            definition
                .span
                .and_then(|span| span.file_id)
                .unwrap_or_default(),
            definition.span.map_or(0, |span| span.start),
            definition.id.clone(),
        )
    });
    definitions.dedup_by(|left, right| {
        left.id == right.id
            && left.span == right.span
            && left.declaration_span == right.declaration_span
    });

    fn build(
        analysis: &Analysis,
        definitions: &[SemanticDefinition],
        index: usize,
        visiting: &mut BTreeSet<String>,
    ) -> Option<Symbol> {
        let definition = definitions.get(index)?;
        if !visiting.insert(definition.id.clone()) {
            return definition_symbol(analysis, definition, Vec::new());
        }
        let children = definitions
            .iter()
            .enumerate()
            .filter(|(_, child)| child.container.as_deref() == Some(definition.id.as_str()))
            .filter_map(|(child_index, _)| build(analysis, definitions, child_index, visiting))
            .collect();
        visiting.remove(&definition.id);
        definition_symbol(analysis, definition, children)
    }

    let mut symbols = definitions
        .iter()
        .enumerate()
        .filter(|(_, definition)| {
            definition.container.is_none()
                || !definitions.iter().any(|candidate| {
                    candidate.id == definition.container.as_deref().unwrap_or_default()
                })
        })
        .filter_map(|(index, _)| build(analysis, &definitions, index, &mut BTreeSet::new()))
        .collect::<Vec<_>>();
    symbols.sort_by_key(|symbol| {
        (
            symbol.location.document.clone(),
            symbol.selection_range.start,
            symbol.name.clone(),
        )
    });
    symbols
}

fn active_parameter(parse: &Parse, call: SemanticSpan, cursor: usize) -> u32 {
    let call_range = parse.source().byte_range_to_utf8(call.start..call.end);
    let cursor_utf8 = parse.source().byte_to_utf8(cursor);
    let Some(call_node) = parse
        .root()
        .descendants()
        .filter(|node| {
            node.kind() == SyntaxKind::CallExpression
                && usize::from(node.text_range().start()) <= call_range.start
                && usize::from(node.text_range().end()) >= call_range.end
        })
        .min_by_key(|node| usize::from(node.text_range().len()))
    else {
        return 0;
    };
    let Some(arguments) = call_node
        .children()
        .find(|node| node.kind() == SyntaxKind::Parenthesized)
    else {
        return 0;
    };
    let count = arguments
        .children()
        .filter(|argument| usize::from(argument.text_range().end()) <= cursor_utf8)
        .count();
    u32::try_from(count).unwrap_or(u32::MAX)
}

fn signature_for_definition(definition: &SemanticDefinition) -> Option<Signature> {
    let signature = definition.signature.as_ref()?;
    let parameters = signature
        .parameters
        .iter()
        .map(|parameter| {
            let mut label = format!("{} {}", parameter.ty, parameter.name);
            if parameter.optional
                && let Some(default) = &parameter.default
            {
                label.push_str(" = ");
                label.push_str(default);
            }
            label
        })
        .collect::<Vec<_>>();
    Some(Signature {
        label: format!(
            "{} {}({})",
            signature.return_type,
            definition.name,
            parameters.join(", ")
        ),
        documentation: signature
            .documentation
            .clone()
            .or_else(|| definition.documentation.clone()),
        parameters,
        active_parameter: None,
    })
}

fn type_symbol_ids(definition: &SemanticDefinition) -> Vec<String> {
    if definition.kind.eq_ignore_ascii_case("struct") {
        return vec![definition.id.clone()];
    }
    let Some(ty) = definition.ty.as_deref() else {
        return Vec::new();
    };
    if let Some(name) = ty.strip_prefix("struct ") {
        return vec![format!("struct:{name}")];
    }
    if matches!(
        definition.kind.to_ascii_lowercase().as_str(),
        "field" | "global" | "local" | "parameter"
    ) && !matches!(
        ty,
        "void" | "int" | "float" | "string" | "object" | "action" | "vector"
    ) {
        return vec![format!("engine-structure:{ty}")];
    }
    Vec::new()
}

fn extension_authority_symbols(
    analysis: &Analysis,
    contexts: &[RootSemanticContext],
    file_id: FileId,
) -> Vec<Symbol> {
    let mut facts = Vec::<(&RootSemanticContext, &ExtensionSymbolFact)>::new();
    for context in contexts {
        facts.extend(
            context
                .extensions
                .symbols
                .iter()
                .filter(|symbol| {
                    symbol
                        .span
                        .or(symbol.declaration_span)
                        .is_some_and(|span| span.file_id == Some(file_id.raw()))
                })
                .map(|symbol| (context, symbol)),
        );
    }
    // The same physical include may be analyzed through multiple roots. Keep
    // each context's authority fact while dropping an exact duplicate
    // projection, which otherwise produces duplicate document symbols.
    facts.sort_by_key(|(context, symbol)| {
        (
            context.context,
            symbol.id.clone(),
            symbol.name.clone(),
            symbol.span.map(|span| (span.start, span.end)),
        )
    });
    facts.dedup_by(|left, right| left.0.context == right.0.context && left.1.id == right.1.id);

    fn build(
        analysis: &Analysis,
        facts: &[(&RootSemanticContext, &ExtensionSymbolFact)],
        index: usize,
        visiting: &mut BTreeSet<String>,
    ) -> Option<Symbol> {
        let (_, fact) = facts.get(index)?;
        if !visiting.insert(fact.id.clone()) {
            return None;
        }
        let selection_span = fact.span.or(fact.declaration_span)?;
        let selection_range = span_range(analysis, selection_span)?.1;
        let declaration_range = fact
            .declaration_span
            .and_then(|span| span_range(analysis, span).map(|(_, range)| range))
            .unwrap_or(selection_range);
        let location = span_location(analysis, fact.declaration_span.or(fact.span)?)?;
        let children = facts
            .iter()
            .enumerate()
            .filter(|(_, (_, child))| child.owner.as_deref() == Some(fact.id.as_str()))
            .filter_map(|(child_index, _)| build(analysis, facts, child_index, visiting))
            .collect::<Vec<_>>();
        visiting.remove(&fact.id);
        Some(Symbol {
            name: fact.name.clone(),
            kind: symbol_kind(&fact.kind),
            location: Location {
                document: location.document,
                range:    declaration_range,
            },
            selection_range,
            detail: Some(fact.kind.clone()),
            children,
        })
    }

    let mut symbols = Vec::new();
    for (index, (context, fact)) in facts.iter().enumerate() {
        let owned_by_visible_fact = fact.owner.as_deref().is_some_and(|owner| {
            facts.iter().any(|(candidate_context, candidate)| {
                candidate_context.context == context.context && candidate.id == owner
            })
        });
        if owned_by_visible_fact {
            continue;
        }
        if let Some(symbol) = build(analysis, &facts, index, &mut BTreeSet::new()) {
            symbols.push(symbol);
        }
    }
    symbols.sort_by_key(|symbol| (symbol.selection_range.start, symbol.name.clone()));
    symbols
}

fn extension_hover_for_targets(
    analysis: &Analysis,
    contexts: &[RootSemanticContext],
    targets: &BTreeSet<SymbolKey>,
    file_id: FileId,
    byte: usize,
) -> Option<Hover> {
    let mut contents = Vec::new();
    let mut range = None;
    for context in contexts {
        for target in targets
            .iter()
            .filter(|target| target.context == context.context)
        {
            let Some(symbol) = extension_symbol_for_id(context, &target.id) else {
                continue;
            };
            let Some(span) = symbol.span.or(symbol.declaration_span) else {
                continue;
            };
            if span_is_at(span, file_id, byte) {
                range = span_range(analysis, span)
                    .map(|(_, item_range)| item_range)
                    .or(range);
            }
            let kind = symbol.kind.to_ascii_lowercase();
            let detail = match kind.as_str() {
                "enum" => format!("enum {}", symbol.name),
                "enumvariant" => {
                    let owner = symbol
                        .owner
                        .as_deref()
                        .and_then(|id| extension_symbol_for_id(context, id))
                        .map(|owner| owner.name.as_str())
                        .unwrap_or("enum");
                    format!("{}::{}", owner, symbol.name)
                }
                "enumvariantalias" => format!("enum variant alias {}", symbol.name),
                "typealias" => format!("type {}", symbol.name),
                "macro" => format!("macro {}", symbol.name),
                "generated" => format!("generated {}", symbol.name),
                _ => format!("{} {}", symbol.kind, symbol.name),
            };
            contents.push(format!("```nwscript\n{detail}\n```"));
        }
    }
    contents.sort();
    contents.dedup();
    (!contents.is_empty()).then(|| Hover {
        contents: contents.join("\n\n"),
        range,
    })
}

fn document_symbols_for_file(
    analysis: &Analysis,
    file_id: FileId,
    contexts: &[RootSemanticContext],
) -> Vec<Symbol> {
    let definitions = contexts
        .iter()
        .flat_map(|context| context.index.definitions.iter())
        .filter(|definition| {
            definition
                .span
                .is_some_and(|span| span.file_id == Some(file_id.raw()))
        })
        .cloned()
        .collect::<Vec<_>>();
    let mut symbols = symbols_from_definitions(analysis, &definitions);
    symbols.extend(extension_authority_symbols(analysis, contexts, file_id));
    symbols.sort_by_key(|symbol| {
        (
            symbol.selection_range.start,
            symbol.selection_range.end,
            symbol.name.clone(),
        )
    });
    symbols.dedup();
    symbols
}

fn workspace_identity_for_symbol(
    analysis: &Analysis,
    context: &RootSemanticContext,
    symbol: &Symbol,
) -> Option<String> {
    if symbol.kind == SymbolKind::Event
        || symbol
            .detail
            .as_deref()
            .is_some_and(|detail| detail.contains("handler"))
    {
        let path = Analysis::document_path(&symbol.location.document).ok()?;
        let file = analysis.vfs().file_for_path(&path)?;
        let start = byte_at_position(file, symbol.selection_range.start);
        let end = byte_at_position(file, symbol.selection_range.end).max(start);
        return Some(format!("event-file:{}:{}:{}", file.id().raw(), start, end));
    }
    for extension in &context.extensions.symbols {
        let Some(span) = extension.span.or(extension.declaration_span) else {
            continue;
        };
        if span_range(analysis, span).is_some_and(|(document, range)| {
            document == symbol.location.document && range == symbol.selection_range
        }) {
            return Some(format!("extension-id:{}", extension.id));
        }
    }
    for definition in &context.index.definitions {
        let Some(span) = definition.span else {
            continue;
        };
        let Some((document, range)) = span_range(analysis, span) else {
            continue;
        };
        if definition.name == symbol.name
            && document == symbol.location.document
            && range == symbol.selection_range
        {
            return Some(format!("def:{}", definition.id));
        }
    }
    None
}

fn workspace_symbol_from_identity(
    analysis: &Analysis,
    context: &RootSemanticContext,
    identity: &str,
    cancellation: &CancellationToken,
) -> Option<Symbol> {
    if let Some(value) = identity.strip_prefix("event-file:") {
        let mut fields = value.split(':');
        let file_id = fields.next()?.parse::<u32>().ok()?;
        let start = fields.next()?.parse::<usize>().ok()?;
        let end = fields.next()?.parse::<usize>().ok()?;
        let file = analysis.file(FileId::from_raw(file_id))?;
        let event_symbols =
            event_queries::event_document_symbols(analysis, file, cancellation).ok()?;
        fn find_symbol(
            file: &VfsFile,
            symbols: &[Symbol],
            start: usize,
            end: usize,
        ) -> Option<Symbol> {
            for symbol in symbols {
                let symbol_start = byte_at_position(file, symbol.selection_range.start);
                let symbol_end =
                    byte_at_position(file, symbol.selection_range.end).max(symbol_start);
                if symbol_start == start && symbol_end == end {
                    return Some(symbol.clone());
                }
                if let Some(found) = find_symbol(file, &symbol.children, start, end) {
                    return Some(found);
                }
            }
            None
        }
        return find_symbol(file, &event_symbols, start, end);
    }
    if let Some(id) = identity.strip_prefix("extension-id:") {
        let fact = extension_symbol_for_id(context, id)?;
        let selection_span = fact.span.or(fact.declaration_span)?;
        let selection_range = span_range(analysis, selection_span)?.1;
        let location = span_location(analysis, fact.declaration_span.or(fact.span)?)?;
        let children = context
            .extensions
            .symbols
            .iter()
            .filter(|child| child.owner.as_deref() == Some(id))
            .filter_map(|child| {
                let child_span = child.span.or(child.declaration_span)?;
                let child_selection = span_range(analysis, child_span)?.1;
                let child_location =
                    span_location(analysis, child.declaration_span.or(child.span)?)?;
                Some(Symbol {
                    name:            child.name.clone(),
                    kind:            symbol_kind(&child.kind),
                    location:        child_location,
                    selection_range: child_selection,
                    detail:          Some(child.kind.clone()),
                    children:        Vec::new(),
                })
            })
            .collect();
        return Some(Symbol {
            name: fact.name.clone(),
            kind: symbol_kind(&fact.kind),
            location,
            selection_range,
            detail: Some(fact.kind.clone()),
            children,
        });
    }
    if let Some(id) = identity.strip_prefix("def:") {
        let definition = context
            .index
            .definitions
            .iter()
            .find(|definition| definition.id == id)?;
        let children = context
            .index
            .definitions
            .iter()
            .filter(|child| child.container.as_deref() == Some(id))
            .filter_map(|child| definition_symbol(analysis, child, Vec::new()))
            .collect();
        return definition_symbol(analysis, definition, children);
    }
    None
}

// -------------------------------------------------------------------------
// Rename validation

fn valid_identifier(name: &str) -> bool {
    let mut characters = name.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    if !(first == '_' || first.is_ascii_alphabetic())
        || !characters.all(|character| character == '_' || character.is_ascii_alphanumeric())
    {
        return false;
    }
    nwscript::compiler::Keyword::from_lexeme(name).is_none()
}

fn definition_is_addressable(definition: &SemanticDefinition) -> bool {
    let kind = definition.kind.to_ascii_lowercase();
    definition.span.is_some()
        && !kind.contains("builtin")
        && !kind.contains("engine")
        && !kind.contains("generated")
}

fn extension_is_addressable(symbol: &ExtensionSymbolFact) -> bool {
    symbol.span.is_some() && !symbol.generated && !symbol.conservative
}

fn validate_rename_targets(
    contexts: &[RootSemanticContext],
    targets: &BTreeSet<SymbolKey>,
    new_name: &str,
) -> Result<(), IdeError> {
    let mut by_context = BTreeMap::<RootContextId, BTreeSet<&str>>::new();
    for target in targets {
        by_context
            .entry(target.context)
            .or_default()
            .insert(target.id.as_str());
    }
    if by_context.values().any(|ids| ids.len() != 1) {
        return Err(IdeError(
            "rename is ambiguous in at least one compilation context".to_string(),
        ));
    }

    for (context_id, ids) in &by_context {
        let Some(context) = contexts
            .iter()
            .find(|context| context.context == *context_id)
        else {
            return Err(IdeError(
                "rename target context is no longer available".to_string(),
            ));
        };
        let Some(target_id) = ids.first().copied() else {
            return Err(IdeError(
                "rename context did not resolve a semantic target".to_string(),
            ));
        };
        let semantic_definition = context
            .index
            .definitions
            .iter()
            .find(|definition| definition.id == target_id);
        let extension_symbol = extension_symbol_for_id(context, target_id);
        if semantic_definition.is_none() && extension_symbol.is_none() {
            return Err(IdeError(
                "rename target has no source declaration".to_string(),
            ));
        }
        if semantic_definition.is_some_and(|definition| !definition_is_addressable(definition))
            || extension_symbol.is_some_and(|symbol| !extension_is_addressable(symbol))
        {
            return Err(IdeError(
                "builtin, generated, or non-addressable symbols cannot be renamed".to_string(),
            ));
        }
        let semantic_collision = context
            .index
            .definitions
            .iter()
            .any(|candidate| candidate.id != target_id && candidate.name == new_name);
        let extension_collision = context.extensions.symbols.iter().any(|candidate| {
            candidate.id != target_id
                && extension_is_addressable(candidate)
                && candidate.name == new_name
        });
        if semantic_collision || extension_collision {
            return Err(IdeError(format!(
                "rename would collide with existing symbol '{new_name}'"
            )));
        }
    }
    Ok(())
}

fn validate_prepare_targets(
    contexts: &[RootSemanticContext],
    targets: &BTreeSet<SymbolKey>,
) -> Result<(), IdeError> {
    let mut by_context = BTreeMap::<RootContextId, BTreeSet<&str>>::new();
    for target in targets {
        by_context
            .entry(target.context)
            .or_default()
            .insert(target.id.as_str());
    }
    if by_context.values().any(|ids| ids.len() != 1) {
        return Err(IdeError(
            "rename is ambiguous in at least one compilation context".to_string(),
        ));
    }
    for (context_id, ids) in by_context {
        let Some(target_id) = ids.first().copied() else {
            return Err(IdeError("rename target is empty".to_string()));
        };
        let Some(context) = contexts
            .iter()
            .find(|context| context.context == context_id)
        else {
            return Err(IdeError(
                "rename target context is no longer available".to_string(),
            ));
        };
        let semantic_definition = context
            .index
            .definitions
            .iter()
            .find(|definition| definition.id == target_id);
        let extension_symbol = extension_symbol_for_id(context, target_id);
        if semantic_definition.is_none() && extension_symbol.is_none() {
            return Err(IdeError("rename target has no declaration".to_string()));
        }
        if semantic_definition.is_some_and(|definition| !definition_is_addressable(definition))
            || extension_symbol.is_some_and(|symbol| !extension_is_addressable(symbol))
        {
            return Err(IdeError(
                "builtin, generated, or non-addressable symbols cannot be renamed".to_string(),
            ));
        }
    }
    Ok(())
}

fn validate_non_overlapping_edits(
    edits: &BTreeMap<DocumentId, Vec<TextEdit>>,
) -> Result<(), IdeError> {
    for document_edits in edits.values() {
        let mut ordered = document_edits.clone();
        ordered.sort_by_key(|edit| (edit.range.start, edit.range.end));
        for pair in ordered.windows(2) {
            let [left, right] = pair else { continue };
            if left.range.end > right.range.start {
                return Err(IdeError(
                    "rename produced overlapping source edits".to_string(),
                ));
            }
        }
    }
    Ok(())
}

// -------------------------------------------------------------------------
// IdeSnapshot implementation

impl IdeSnapshot for Analysis {
    fn capabilities(&self) -> IdeCapabilities {
        IdeCapabilities {
            completion:               true,
            completion_resolve:       true,
            signature_help:           true,
            hover:                    true,
            declaration:              true,
            definition:               true,
            implementation:           true,
            type_definition:          true,
            references:               true,
            document_highlight:       true,
            rename:                   true,
            prepare_rename:           true,
            document_symbols:         true,
            workspace_symbols:        true,
            workspace_symbol_resolve: true,
            document_links:           true,
            code_lens:                true,
            code_actions:             true,
            semantic_tokens:          true,
            inlay_hints:              true,
            folding_ranges:           true,
            selection_ranges:         true,
            formatting:               true,
            on_type_formatting:       true,
            call_hierarchy:           true,
            workspace_folders:        true,
        }
    }

    fn generation(&self) -> u64 {
        Analysis::generation(self)
    }

    fn manifest_diagnostics(
        &self,
        document: &DocumentId,
        cancellation: &CancellationToken,
    ) -> Result<Vec<Diagnostic>, IdeError> {
        super::manifest::diagnostics(self, document, cancellation)
    }

    fn manifest_completion(
        &self,
        document: &DocumentId,
        position: Position,
        cancellation: &CancellationToken,
    ) -> Result<Vec<Completion>, IdeError> {
        super::manifest::completions(self, document, position, cancellation)
    }

    fn manifest_hover(
        &self,
        document: &DocumentId,
        position: Position,
        cancellation: &CancellationToken,
    ) -> Result<Option<Hover>, IdeError> {
        super::manifest::hover(self, document, position, cancellation)
    }

    fn manifest_definitions(
        &self,
        document: &DocumentId,
        position: Position,
        cancellation: &CancellationToken,
    ) -> Result<Vec<Location>, IdeError> {
        super::manifest::definitions(self, document, position, cancellation)
    }

    fn manifest_document_symbols(
        &self,
        document: &DocumentId,
        cancellation: &CancellationToken,
    ) -> Result<Vec<Symbol>, IdeError> {
        super::manifest::document_symbols(self, document, cancellation)
    }

    fn manifest_code_actions(
        &self,
        document: &DocumentId,
        diagnostics: &[Diagnostic],
        cancellation: &CancellationToken,
    ) -> Result<Vec<CodeAction>, IdeError> {
        super::manifest::code_actions(self, document, diagnostics, cancellation)
    }

    fn completion(
        &self,
        document: &DocumentId,
        position: Position,
        cancellation: &CancellationToken,
    ) -> Result<Vec<Completion>, IdeError> {
        check(cancellation)?;
        if super::manifest::is_manifest_document(document) {
            return self.manifest_completion(document, position, cancellation);
        }
        let Some(file) = file_for_document(self, document)? else {
            return Ok(Vec::new());
        };
        let parse = self.parse(file.id()).map_err(to_ide_error)?;
        completion_candidates_for_file(self, file, &parse, position, cancellation)
    }

    fn resolve_completion(
        &self,
        completion: &Completion,
        cancellation: &CancellationToken,
    ) -> Result<Option<Completion>, IdeError> {
        check(cancellation)?;
        // Event-authority completions carry a physical definition identity,
        // rather than the scoped `nwlsp:` identity used by compiler symbols.
        // Resolve this exact authority-backed form before attempting the
        // ordinary scoped decoder; never fall back to a name lookup.
        if completion
            .data
            .as_ref()
            .is_some_and(|data| data.as_str().starts_with("event-definition\0"))
        {
            return event_queries::resolve_event_completion(self, completion, cancellation);
        }
        let Some(data) = completion.data.as_ref() else {
            return Ok(None);
        };
        let Some((prefix, context_id, identity)) = decode_scoped_opaque(data) else {
            return Ok(None);
        };
        if prefix != "completion" {
            return Ok(None);
        }
        let Some(context) = self.semantic_context(context_id).map_err(to_ide_error)? else {
            return Ok(None);
        };
        check(cancellation)?;
        let Some((detail, documentation)) = resolved_completion_identity(&context, identity) else {
            return Ok(None);
        };
        let mut resolved = completion.clone();
        if detail.is_some() {
            resolved.detail = detail;
        }
        if documentation.is_some() {
            resolved.documentation = documentation;
        }
        Ok(Some(resolved))
    }

    fn document_links(
        &self,
        document: &DocumentId,
        cancellation: &CancellationToken,
    ) -> Result<Vec<DocumentLink>, IdeError> {
        check(cancellation)?;
        if super::manifest::is_manifest_document(document) {
            return Ok(Vec::new());
        }
        let Some(file) = file_for_document(self, document)? else {
            return Ok(Vec::new());
        };
        let contexts = contexts_for_file(self, file.id(), cancellation)?;
        Ok(document_links_for_file(self, file, &contexts))
    }

    fn code_lens(
        &self,
        document: &DocumentId,
        cancellation: &CancellationToken,
    ) -> Result<Vec<crate::ide::CodeLens>, IdeError> {
        check(cancellation)?;
        if super::manifest::is_manifest_document(document) {
            return Ok(Vec::new());
        }
        let Some(file) = file_for_document(self, document)? else {
            return Ok(Vec::new());
        };
        call_queries::code_lenses_for_file(self, file, cancellation)
    }

    fn execute_command(
        &self,
        command: &str,
        arguments: &[String],
        cancellation: &CancellationToken,
    ) -> Result<Option<CommandResult>, IdeError> {
        call_queries::execute_command(self, command, arguments, cancellation)
    }

    fn call_hierarchy_prepare(
        &self,
        document: &DocumentId,
        position: Position,
        cancellation: &CancellationToken,
    ) -> Result<Vec<crate::ide::CallHierarchyItem>, IdeError> {
        check(cancellation)?;
        if super::manifest::is_manifest_document(document) {
            return Ok(Vec::new());
        }
        let Some(file) = file_for_document(self, document)? else {
            return Ok(Vec::new());
        };
        call_queries::call_hierarchy_prepare(self, file, position, cancellation)
    }

    fn call_hierarchy_incoming(
        &self,
        item: &crate::ide::CallHierarchyItem,
        cancellation: &CancellationToken,
    ) -> Result<Vec<crate::ide::CallHierarchyCall>, IdeError> {
        call_queries::call_hierarchy_incoming(self, item, cancellation)
    }

    fn call_hierarchy_outgoing(
        &self,
        item: &crate::ide::CallHierarchyItem,
        cancellation: &CancellationToken,
    ) -> Result<Vec<crate::ide::CallHierarchyCall>, IdeError> {
        call_queries::call_hierarchy_outgoing(self, item, cancellation)
    }

    fn code_actions(
        &self,
        document: &DocumentId,
        diagnostics: &[Diagnostic],
        cancellation: &CancellationToken,
    ) -> Result<Vec<CodeAction>, IdeError> {
        check(cancellation)?;
        if super::manifest::is_manifest_document(document) {
            return self.manifest_code_actions(document, diagnostics, cancellation);
        }
        let Some(file) = file_for_document(self, document)? else {
            return Ok(Vec::new());
        };
        let contexts = contexts_for_file(self, file.id(), cancellation)?;
        Ok(missing_include_actions(self, file, &contexts, diagnostics))
    }

    fn semantic_tokens(
        &self,
        document: &DocumentId,
        range: Option<Range>,
        cancellation: &CancellationToken,
    ) -> Result<Vec<SemanticToken>, IdeError> {
        check(cancellation)?;
        if super::manifest::is_manifest_document(document) {
            return Ok(Vec::new());
        }
        let Some(file) = file_for_document(self, document)? else {
            return Ok(Vec::new());
        };
        let contexts = contexts_for_file(self, file.id(), cancellation)?;
        let requested = requested_byte_range(file, range);
        let mut tokens = semantic_tokens_for_file(self, file, &contexts, requested.clone());
        // Overlay exact event-authority spans after lexical/compiler token
        // classification.  A handler or route can also be an ordinary
        // compiler identifier; the authored event fact is the more specific
        // classification for that exact token, while all unrelated lexical
        // tokens remain untouched.
        let event_tokens = event_queries::event_semantic_token_spans(
            self,
            file,
            requested.as_ref(),
            cancellation,
        )?
        .into_iter()
        .filter_map(|(range, token_type)| {
            let ide_range = ide_range_from_bytes(file, range);
            (ide_range.start.line == ide_range.end.line && ide_range.start < ide_range.end)
                .then_some(SemanticToken {
                    range:      ide_range,
                    token_type: token_type.to_string(),
                    modifiers:  Vec::new(),
                })
        })
        .collect::<Vec<_>>();
        tokens.retain(|token| {
            !event_tokens
                .iter()
                .any(|event_token| event_token.range == token.range)
        });
        tokens.extend(event_tokens);
        tokens.sort_by_key(|token| (token.range.start, token.range.end, token.token_type.clone()));
        tokens.dedup();
        Ok(tokens)
    }

    fn inlay_hints(
        &self,
        document: &DocumentId,
        range: Option<Range>,
        cancellation: &CancellationToken,
    ) -> Result<Vec<InlayHint>, IdeError> {
        check(cancellation)?;
        if super::manifest::is_manifest_document(document) {
            return Ok(Vec::new());
        }
        let Some(file) = file_for_document(self, document)? else {
            return Ok(Vec::new());
        };
        let contexts = contexts_for_file(self, file.id(), cancellation)?;
        Ok(inlay_hints_for_file(self, file, &contexts, range))
    }

    fn folding_ranges(
        &self,
        document: &DocumentId,
        cancellation: &CancellationToken,
    ) -> Result<Vec<FoldingRange>, IdeError> {
        check(cancellation)?;
        if super::manifest::is_manifest_document(document) {
            return Ok(Vec::new());
        }
        let Some(file) = file_for_document(self, document)? else {
            return Ok(Vec::new());
        };
        Ok(folding_ranges_for_file(self, file))
    }

    fn selection_ranges(
        &self,
        document: &DocumentId,
        positions: &[Position],
        cancellation: &CancellationToken,
    ) -> Result<Vec<SelectionRange>, IdeError> {
        check(cancellation)?;
        if super::manifest::is_manifest_document(document) {
            return Ok(Vec::new());
        }
        let Some(file) = file_for_document(self, document)? else {
            return Ok(Vec::new());
        };
        let parse = self.parse(file.id()).map_err(to_ide_error)?;
        positions
            .iter()
            .map(|position| {
                check(cancellation)?;
                Ok(selection_range_for_position(file, &parse, *position))
            })
            .collect()
    }

    fn formatting(
        &self,
        document: &DocumentId,
        range: Option<Range>,
        options: FormattingOptions,
        cancellation: &CancellationToken,
    ) -> Result<Vec<TextEdit>, IdeError> {
        check(cancellation)?;
        if super::manifest::is_manifest_document(document) {
            return Ok(Vec::new());
        }
        let Some(file) = file_for_document(self, document)? else {
            return Ok(Vec::new());
        };
        formatting_for_file(self, file, range, options)
    }

    fn on_type_formatting(
        &self,
        document: &DocumentId,
        position: Position,
        trigger_character: &str,
        options: FormattingOptions,
        cancellation: &CancellationToken,
    ) -> Result<Vec<TextEdit>, IdeError> {
        check(cancellation)?;
        if super::manifest::is_manifest_document(document) {
            return Ok(Vec::new());
        }
        let Some(file) = file_for_document(self, document)? else {
            return Ok(Vec::new());
        };
        on_type_formatting_for_file(self, file, position, trigger_character, options)
    }

    fn signature_help(
        &self,
        document: &DocumentId,
        position: Position,
        cancellation: &CancellationToken,
    ) -> Result<Option<Signature>, IdeError> {
        check(cancellation)?;
        if super::manifest::is_manifest_document(document) {
            return Ok(None);
        }
        let Some(file) = file_for_document(self, document)? else {
            return Ok(None);
        };
        let byte = byte_at_position(file, position);
        let parse = self.parse(file.id()).map_err(to_ide_error)?;
        let contexts = contexts_for_file(self, file.id(), cancellation)?;
        let mut candidates = Vec::new();
        for context in &contexts {
            check(cancellation)?;
            for call in &context.index.calls {
                if !span_is_at(call.span, file.id(), byte) {
                    continue;
                }
                let Some(definition) = context
                    .index
                    .definitions
                    .iter()
                    .find(|definition| definition.id == call.target)
                else {
                    continue;
                };
                let Some(mut signature) = signature_for_definition(definition) else {
                    continue;
                };
                let parameter = active_parameter(&parse, call.span, byte);
                signature.active_parameter = if signature.parameters.is_empty() {
                    None
                } else {
                    let last = u32::try_from(signature.parameters.len().saturating_sub(1))
                        .unwrap_or(u32::MAX);
                    Some(parameter.min(last))
                };
                candidates.push(signature);
            }
        }
        candidates.sort_by_key(|signature| signature.label.clone());
        candidates.dedup_by(|left, right| left.label == right.label);
        let Some(first) = candidates.first().cloned() else {
            return Ok(None);
        };
        if candidates.len() == 1 {
            return Ok(Some(first));
        }
        let documentation = candidates
            .iter()
            .filter_map(|signature| signature.documentation.as_deref())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let labels = candidates
            .iter()
            .map(|signature| signature.label.clone())
            .collect::<Vec<_>>();
        Ok(Some(Signature {
            label:            labels.join("\n\n"),
            documentation:    (!documentation.is_empty()).then(|| documentation.join("\n\n")),
            parameters:       first.parameters,
            active_parameter: first.active_parameter,
        }))
    }

    fn hover(
        &self,
        document: &DocumentId,
        position: Position,
        cancellation: &CancellationToken,
    ) -> Result<Option<Hover>, IdeError> {
        check(cancellation)?;
        if super::manifest::is_manifest_document(document) {
            return self.manifest_hover(document, position, cancellation);
        }
        let Some(file) = file_for_document(self, document)? else {
            return Ok(None);
        };
        let event_hover = event_queries::event_hover(self, file, position, cancellation)?;
        let event_handler = event_queries::event_symbol_at(self, file, position, cancellation)?
            .is_some_and(|symbol| symbol.kind == EventLanguageSymbolKind::Handler);
        if event_hover.is_some() && !event_handler {
            return Ok(event_hover);
        }
        let byte = byte_at_position(file, position);
        let contexts = contexts_for_file(self, file.id(), cancellation)?;
        let targets = target_ids_at(&contexts, file.id(), byte);
        let mut contents = Vec::new();
        let mut range = None;
        for context in &contexts {
            check(cancellation)?;
            for definition in &context.index.definitions {
                if !has_target(&targets, context.context, &definition.id) {
                    continue;
                }
                if let Some(span) = definition.span
                    && span_is_at(span, file.id(), byte)
                {
                    range = span_range(self, span).map(|(_, range)| range).or(range);
                }
                let detail = signature_detail(definition)
                    .or_else(|| definition.ty.clone())
                    .unwrap_or_else(|| definition.kind.clone());
                let mut content = format!("```nwscript\n{detail}\n```");
                if let Some(documentation) = &definition.documentation {
                    content.push_str("\n\n");
                    content.push_str(documentation);
                }
                contents.push(content);
            }
        }
        if let Some(extension_hover) =
            extension_hover_for_targets(self, &contexts, &targets, file.id(), byte)
        {
            contents.push(extension_hover.contents);
            range = range.or(extension_hover.range);
        }
        if let Some(event_hover) = event_hover
            && event_handler
        {
            contents.push(event_hover.contents);
            range = range.or(event_hover.range);
        }
        contents.sort();
        contents.dedup();
        if contents.is_empty() {
            return Ok(None);
        }
        Ok(Some(Hover {
            contents: contents.join("\n\n"),
            range,
        }))
    }

    fn diagnostics(
        &self,
        document: &DocumentId,
        cancellation: &CancellationToken,
    ) -> Result<Vec<Diagnostic>, IdeError> {
        check(cancellation)?;
        if super::manifest::is_manifest_document(document) {
            return self.manifest_diagnostics(document, cancellation);
        }
        let Some(file) = file_for_document(self, document)? else {
            return Ok(Vec::new());
        };
        let mut diagnostics = self.diagnostics_for_file(file.id()).map_err(to_ide_error)?;
        let contexts = contexts_for_file(self, file.id(), cancellation)?;
        for context in &contexts {
            check(cancellation)?;
            for diagnostic in &context.diagnostics {
                if let Some(diagnostic) = semantic_diagnostic(self, context, diagnostic, file.id())
                {
                    diagnostics.push(diagnostic);
                }
            }
        }
        diagnostics.extend(event_queries::event_diagnostics_for_file(
            self,
            file,
            cancellation,
        )?);
        dedup_diagnostics(&mut diagnostics);
        Ok(diagnostics)
    }

    fn declarations(
        &self,
        document: &DocumentId,
        position: Position,
        cancellation: &CancellationToken,
    ) -> Result<Vec<Location>, IdeError> {
        if super::manifest::is_manifest_document(document) {
            return Ok(Vec::new());
        }
        let Some(file) = file_for_document(self, document)? else {
            return Ok(Vec::new());
        };
        let event_locations =
            event_queries::event_definition_locations(self, file, position, cancellation)?;
        let event_handler = event_queries::event_symbol_at(self, file, position, cancellation)?
            .is_some_and(|symbol| symbol.kind == EventLanguageSymbolKind::Handler);
        let (_, targets, local_contexts) =
            matching_targets(self, document, position, cancellation)?;
        if targets.is_empty() {
            return Ok(event_locations);
        }
        let contexts = all_contexts(self, cancellation)?;
        let contexts = if contexts.is_empty() {
            local_contexts
        } else {
            contexts
        };
        let mut locations = selected_target_definitions(
            self,
            &contexts,
            &targets,
            DefinitionSelection::Declaration,
        );
        if event_handler {
            locations.extend(event_locations);
            dedup_locations(&mut locations);
        }
        Ok(locations)
    }

    fn implementations(
        &self,
        document: &DocumentId,
        position: Position,
        cancellation: &CancellationToken,
    ) -> Result<Vec<Location>, IdeError> {
        if super::manifest::is_manifest_document(document) {
            return Ok(Vec::new());
        }
        let (_, targets, local_contexts) =
            matching_targets(self, document, position, cancellation)?;
        if targets.is_empty() {
            return Ok(Vec::new());
        }
        let contexts = all_contexts(self, cancellation)?;
        let contexts = if contexts.is_empty() {
            local_contexts
        } else {
            contexts
        };
        let mut locations = Vec::new();
        for context in &contexts {
            for definition in &context.index.definitions {
                if has_target(&targets, context.context, &definition.id)
                    && definition.kind.eq_ignore_ascii_case("function")
                    && definition.function_role == Some(SemanticFunctionRole::Implementation)
                    && definition.body_span.is_some()
                    && let Some(span) = definition.span
                    && let Some(location) = span_location(self, span)
                {
                    locations.push(location);
                }
            }
        }
        dedup_locations(&mut locations);
        Ok(locations)
    }

    fn type_definitions(
        &self,
        document: &DocumentId,
        position: Position,
        cancellation: &CancellationToken,
    ) -> Result<Vec<Location>, IdeError> {
        if super::manifest::is_manifest_document(document) {
            return Ok(Vec::new());
        }
        let Some(file) = file_for_document(self, document)? else {
            return Ok(Vec::new());
        };
        let event_locations =
            event_queries::event_definition_locations(self, file, position, cancellation)?;
        let event_non_handler = event_queries::event_symbol_at(self, file, position, cancellation)?
            .is_some_and(|symbol| symbol.kind != EventLanguageSymbolKind::Handler);
        if !event_locations.is_empty() && event_non_handler {
            return Ok(event_locations);
        }
        let (_, targets, local_contexts) =
            matching_targets(self, document, position, cancellation)?;
        if targets.is_empty() {
            return Ok(Vec::new());
        }
        let contexts = all_contexts(self, cancellation)?;
        let contexts = if contexts.is_empty() {
            local_contexts
        } else {
            contexts
        };
        let mut locations = Vec::new();
        for context in &contexts {
            let selected = context
                .index
                .definitions
                .iter()
                .filter(|definition| has_target(&targets, context.context, &definition.id))
                .collect::<Vec<_>>();
            for definition in selected {
                let ids = type_symbol_ids(definition);
                for type_id in ids {
                    if let Some(type_definition) = context
                        .index
                        .definitions
                        .iter()
                        .find(|candidate| candidate.id == type_id)
                        && let Some(span) = type_definition.span
                        && let Some(location) = span_location(self, span)
                    {
                        locations.push(location);
                    }
                }
            }
            // A direct reference to a struct/engine type already carries its
            // semantic type target in the compiler index.
            for target in targets
                .iter()
                .filter(|target| target.context == context.context)
            {
                if target.id.starts_with("extension:") {
                    locations.extend(extension_type_targets(self, context, &target.id));
                }
                if (target.id.starts_with("struct:") || target.id.starts_with("engine-structure:"))
                    && let Some(type_definition) = context
                        .index
                        .definitions
                        .iter()
                        .find(|definition| definition.id == target.id)
                    && let Some(span) = type_definition.span
                    && let Some(location) = span_location(self, span)
                {
                    locations.push(location);
                }
            }
        }
        dedup_locations(&mut locations);
        Ok(locations)
    }

    fn definitions(
        &self,
        document: &DocumentId,
        position: Position,
        cancellation: &CancellationToken,
    ) -> Result<Vec<Location>, IdeError> {
        if super::manifest::is_manifest_document(document) {
            return self.manifest_definitions(document, position, cancellation);
        }
        let Some(file) = file_for_document(self, document)? else {
            return Ok(Vec::new());
        };
        let event_locations =
            event_queries::event_definition_locations(self, file, position, cancellation)?;
        let event_handler = event_queries::event_symbol_at(self, file, position, cancellation)?
            .is_some_and(|symbol| symbol.kind == EventLanguageSymbolKind::Handler);
        if !event_locations.is_empty() && !event_handler {
            return Ok(event_locations);
        }
        let (_, targets, local_contexts) =
            matching_targets(self, document, position, cancellation)?;
        if targets.is_empty() {
            return Ok(event_locations);
        }
        let contexts = all_contexts(self, cancellation)?;
        let contexts = if contexts.is_empty() {
            local_contexts
        } else {
            contexts
        };
        let mut locations =
            selected_target_definitions(self, &contexts, &targets, DefinitionSelection::Definition);
        if event_handler {
            locations.extend(event_locations);
            dedup_locations(&mut locations);
        }
        Ok(locations)
    }

    fn references(
        &self,
        document: &DocumentId,
        position: Position,
        include_declaration: bool,
        cancellation: &CancellationToken,
    ) -> Result<Vec<Location>, IdeError> {
        if super::manifest::is_manifest_document(document) {
            return Ok(Vec::new());
        }
        let Some(file) = file_for_document(self, document)? else {
            return Ok(Vec::new());
        };
        let event_locations = event_queries::event_reference_locations(
            self,
            file,
            position,
            include_declaration,
            cancellation,
        )?;
        let event_handler = event_queries::event_symbol_at(self, file, position, cancellation)?
            .is_some_and(|symbol| symbol.kind == EventLanguageSymbolKind::Handler);
        if !event_locations.is_empty() && !event_handler {
            return Ok(event_locations);
        }
        let (_, targets, local_contexts) =
            matching_targets(self, document, position, cancellation)?;
        if targets.is_empty() {
            return Ok(event_locations);
        }
        let contexts = all_contexts(self, cancellation)?;
        let contexts = if contexts.is_empty() {
            local_contexts
        } else {
            contexts
        };
        let mut locations = all_target_references(self, &contexts, &targets);
        if include_declaration {
            locations.extend(all_target_definitions(self, &contexts, &targets));
        }
        if event_handler {
            locations.extend(event_locations);
        }
        dedup_locations(&mut locations);
        Ok(locations)
    }

    fn document_highlights(
        &self,
        document: &DocumentId,
        position: Position,
        cancellation: &CancellationToken,
    ) -> Result<Vec<Range>, IdeError> {
        if super::manifest::is_manifest_document(document) {
            return Ok(Vec::new());
        }
        let Some(file) = file_for_document(self, document)? else {
            return Ok(Vec::new());
        };
        let event_locations =
            event_queries::event_reference_locations(self, file, position, true, cancellation)?;
        let event_handler = event_queries::event_symbol_at(self, file, position, cancellation)?
            .is_some_and(|symbol| symbol.kind == EventLanguageSymbolKind::Handler);
        if !event_locations.is_empty() && !event_handler {
            let requested_document = file_document(file);
            let mut ranges = event_locations
                .into_iter()
                .filter(|location| location.document == requested_document)
                .map(|location| location.range)
                .collect::<Vec<_>>();
            dedup_ranges(&mut ranges);
            return Ok(ranges);
        }
        let (file_id, targets, local_contexts) =
            matching_targets(self, document, position, cancellation)?;
        if targets.is_empty() {
            let requested_document = file_document(file);
            let mut ranges = event_locations
                .into_iter()
                .filter(|location| location.document == requested_document)
                .map(|location| location.range)
                .collect::<Vec<_>>();
            dedup_ranges(&mut ranges);
            return Ok(ranges);
        }
        let contexts = all_contexts(self, cancellation)?;
        let contexts = if contexts.is_empty() {
            local_contexts
        } else {
            contexts
        };
        let mut locations = all_target_references(self, &contexts, &targets);
        locations.extend(all_target_definitions(self, &contexts, &targets));
        if event_handler {
            locations.extend(event_locations);
        }
        let requested_document = file_document(
            self.file(file_id)
                .ok_or_else(|| IdeError(format!("unknown document file id {file_id}")))?,
        );
        let mut ranges = locations
            .into_iter()
            .filter(|location| location.document == requested_document)
            .map(|location| location.range)
            .collect::<Vec<_>>();
        dedup_ranges(&mut ranges);
        Ok(ranges)
    }

    fn rename(
        &self,
        document: &DocumentId,
        position: Position,
        new_name: &str,
        cancellation: &CancellationToken,
    ) -> Result<BTreeMap<DocumentId, Vec<TextEdit>>, IdeError> {
        if super::manifest::is_manifest_document(document) {
            return Ok(BTreeMap::new());
        }
        check(cancellation)?;
        if !valid_identifier(new_name) {
            return Err(IdeError(format!(
                "invalid NWScript identifier '{new_name}'"
            )));
        }
        let Some(file) = file_for_document(self, document)? else {
            return Err(IdeError(format!("unknown document {document}")));
        };
        let event_rename_locations =
            event_queries::event_rename_locations(self, file, position, new_name, cancellation)?;
        let (_, targets, local_contexts) =
            matching_targets(self, document, position, cancellation)?;
        if targets.is_empty() {
            let Some(locations) = event_rename_locations else {
                return Err(IdeError(
                    "no semantic symbol at the requested position".to_string(),
                ));
            };
            let mut edits = BTreeMap::<DocumentId, Vec<TextEdit>>::new();
            for location in locations {
                edits.entry(location.document).or_default().push(TextEdit {
                    range:    location.range,
                    new_text: new_name.to_owned(),
                });
            }
            for edits in edits.values_mut() {
                dedup_edits(edits);
            }
            validate_non_overlapping_edits(&edits)?;
            return Ok(edits);
        }
        let contexts = all_contexts(self, cancellation)?;
        let contexts = if contexts.is_empty() {
            local_contexts
        } else {
            contexts
        };
        validate_rename_targets(&contexts, &targets, new_name)?;
        let mut edits = BTreeMap::<DocumentId, Vec<TextEdit>>::new();
        for context in &contexts {
            check(cancellation)?;
            for definition in &context.index.definitions {
                if has_target(&targets, context.context, &definition.id)
                    && let Some(span) = definition.span
                    && let Some((document, range)) = span_range(self, span)
                {
                    edits.entry(document).or_default().push(TextEdit {
                        range,
                        new_text: new_name.to_owned(),
                    });
                }
            }
            for reference in &context.index.references {
                if has_target(&targets, context.context, &reference.target)
                    && let Some((document, range)) = span_range(self, reference.span)
                {
                    edits.entry(document).or_default().push(TextEdit {
                        range,
                        new_text: new_name.to_owned(),
                    });
                }
            }
            for symbol in &context.extensions.symbols {
                if !has_target(&targets, context.context, &symbol.id)
                    || !extension_is_addressable(symbol)
                {
                    continue;
                }
                if let Some(span) = symbol.span
                    && let Some((document, range)) = span_range(self, span)
                {
                    edits.entry(document).or_default().push(TextEdit {
                        range,
                        new_text: new_name.to_owned(),
                    });
                }
            }
            for reference in &context.extensions.references {
                if has_target(&targets, context.context, &reference.target)
                    && !reference.conservative
                    && let Some(span) = reference.span
                    && let Some((document, range)) = span_range(self, span)
                {
                    edits.entry(document).or_default().push(TextEdit {
                        range,
                        new_text: new_name.to_owned(),
                    });
                }
            }
        }
        if let Some(locations) = event_rename_locations {
            for location in locations {
                edits.entry(location.document).or_default().push(TextEdit {
                    range:    location.range,
                    new_text: new_name.to_owned(),
                });
            }
        }
        for edits in edits.values_mut() {
            dedup_edits(edits);
        }
        edits.retain(|_, edits| !edits.is_empty());
        validate_non_overlapping_edits(&edits)?;
        Ok(edits)
    }

    fn prepare_rename(
        &self,
        document: &DocumentId,
        position: Position,
        cancellation: &CancellationToken,
    ) -> Result<Option<RenamePreparation>, IdeError> {
        if super::manifest::is_manifest_document(document) {
            return Ok(None);
        }
        let Some(file) = file_for_document(self, document)? else {
            return Ok(None);
        };
        if let Some(event_symbol) =
            event_queries::event_symbol_at(self, file, position, cancellation)?
        {
            if event_symbol.kind != EventLanguageSymbolKind::Handler {
                return Err(IdeError(
                    "event schema and route tokens are not safely renameable".to_string(),
                ));
            }
            return Ok(Some(RenamePreparation {
                range:       event_symbol.location.range,
                placeholder: event_symbol.name,
            }));
        }
        let (file_id, targets, local_contexts) =
            matching_targets(self, document, position, cancellation)?;
        if targets.is_empty() {
            return Ok(None);
        }
        let file = self
            .file(file_id)
            .ok_or_else(|| IdeError(format!("unknown document file id {file_id}")))?;
        let byte = byte_at_position(file, position);
        let contexts = all_contexts(self, cancellation)?;
        let contexts = if contexts.is_empty() {
            local_contexts
        } else {
            contexts
        };
        validate_prepare_targets(&contexts, &targets)?;
        for context in &contexts {
            for definition in &context.index.definitions {
                if has_target(&targets, context.context, &definition.id)
                    && definition
                        .span
                        .is_some_and(|span| span_is_at(span, file_id, byte))
                    && let Some(span) = definition.span
                {
                    return Ok(Some(RenamePreparation {
                        range:       span_range(self, span).map(|(_, range)| range).ok_or_else(
                            || IdeError("symbol span is not addressable".to_string()),
                        )?,
                        placeholder: Some(definition.name.clone()),
                    }));
                }
            }
            for reference in &context.index.references {
                if has_target(&targets, context.context, &reference.target)
                    && span_is_at(reference.span, file_id, byte)
                {
                    return Ok(Some(RenamePreparation {
                        range:       span_range(self, reference.span)
                            .map(|(_, range)| range)
                            .ok_or_else(|| {
                                IdeError("symbol span is not addressable".to_string())
                            })?,
                        placeholder: None,
                    }));
                }
            }
            for symbol in &context.extensions.symbols {
                if has_target(&targets, context.context, &symbol.id)
                    && extension_is_addressable(symbol)
                    && symbol
                        .span
                        .is_some_and(|span| span_is_at(span, file_id, byte))
                    && let Some(span) = symbol.span
                {
                    return Ok(Some(RenamePreparation {
                        range:       span_range(self, span).map(|(_, range)| range).ok_or_else(
                            || IdeError("symbol span is not addressable".to_string()),
                        )?,
                        placeholder: Some(symbol.name.clone()),
                    }));
                }
            }
            for reference in &context.extensions.references {
                if has_target(&targets, context.context, &reference.target)
                    && !reference.conservative
                    && reference
                        .span
                        .is_some_and(|span| span_is_at(span, file_id, byte))
                    && let Some(span) = reference.span
                {
                    return Ok(Some(RenamePreparation {
                        range:       span_range(self, span).map(|(_, range)| range).ok_or_else(
                            || IdeError("symbol span is not addressable".to_string()),
                        )?,
                        placeholder: None,
                    }));
                }
            }
        }
        Ok(None)
    }

    fn document_symbols(
        &self,
        document: &DocumentId,
        cancellation: &CancellationToken,
    ) -> Result<Vec<Symbol>, IdeError> {
        check(cancellation)?;
        if super::manifest::is_manifest_document(document) {
            return self.manifest_document_symbols(document, cancellation);
        }
        let Some(file) = file_for_document(self, document)? else {
            return Ok(Vec::new());
        };
        let contexts = contexts_for_file(self, file.id(), cancellation)?;
        let mut symbols = document_symbols_for_file(self, file.id(), &contexts);
        symbols.extend(event_queries::event_document_symbols(
            self,
            file,
            cancellation,
        )?);
        symbols.sort_by_key(|symbol| {
            (
                symbol.selection_range.start,
                symbol.selection_range.end,
                symbol.name.clone(),
            )
        });
        symbols.dedup();
        Ok(symbols)
    }

    fn workspace_symbols(
        &self,
        query: &str,
        cancellation: &CancellationToken,
    ) -> Result<Vec<WorkspaceSymbol>, IdeError> {
        let query = query.to_ascii_lowercase();
        let mut symbols = Vec::new();
        for file in self.vfs().files() {
            check(cancellation)?;
            // `nwpkg.toml` has a dedicated UTF-8 manifest adapter at the LSP
            // boundary and must never enter the NWScript CST/semantic path.
            if file
                .path()
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.eq_ignore_ascii_case(nwpkg::PROJECT_MANIFEST_FILENAME))
            {
                continue;
            }
            let contexts = contexts_for_file(self, file.id(), cancellation)?;
            for context in &contexts {
                let mut document_symbols =
                    document_symbols_for_file(self, file.id(), std::slice::from_ref(context));
                document_symbols.extend(event_queries::event_document_symbols(
                    self,
                    file,
                    cancellation,
                )?);
                for symbol in document_symbols {
                    if query.is_empty() || symbol.name.to_ascii_lowercase().contains(&query) {
                        let Some(identity) = workspace_identity_for_symbol(self, context, &symbol)
                        else {
                            continue;
                        };
                        symbols.push(WorkspaceSymbol {
                            data: Some(scoped_opaque("workspace", context.context, &identity)),
                            symbol,
                        });
                    }
                }
            }
        }
        symbols.sort_by_key(|symbol| {
            (
                symbol.symbol.name.clone(),
                symbol.symbol.location.document.clone(),
                symbol.symbol.selection_range.start,
            )
        });
        symbols.dedup();
        Ok(symbols)
    }

    fn resolve_workspace_symbol(
        &self,
        symbol: &WorkspaceSymbol,
        cancellation: &CancellationToken,
    ) -> Result<Option<WorkspaceSymbol>, IdeError> {
        check(cancellation)?;
        let Some(data) = symbol.data.as_ref() else {
            return Ok(None);
        };
        let Some((prefix, context_id, identity)) = decode_scoped_opaque(data) else {
            return Ok(None);
        };
        if prefix != "workspace" {
            return Ok(None);
        }
        let Some(context) = self.semantic_context(context_id).map_err(to_ide_error)? else {
            return Ok(None);
        };
        let Some(resolved_symbol) =
            workspace_symbol_from_identity(self, &context, identity, cancellation)
        else {
            return Ok(None);
        };
        Ok(Some(WorkspaceSymbol {
            symbol: resolved_symbol,
            data:   Some(data.clone()),
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;
    use crate::{
        analysis::{AnalysisHost, Change},
        ide::Position,
    };

    struct Fixture {
        _directory: tempfile::TempDir,
        path:       PathBuf,
        analysis:   Analysis,
    }

    fn fixture(source: &[u8]) -> Fixture {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("main.nss");
        let mut host = AnalysisHost::new();
        let mut change = Change::new();
        change.set_overlay(path.clone(), 1, source.to_vec());
        host.apply_change(change).expect("fixture change");
        Fixture {
            _directory: directory,
            path,
            analysis: host.analysis(),
        }
    }

    fn included_fixture() -> (tempfile::TempDir, PathBuf, PathBuf, Analysis) {
        let directory = tempfile::tempdir().expect("temporary directory");
        let root = directory.path().join("main.nss");
        let included = directory.path().join("common.nss");
        let mut host = AnalysisHost::new();
        let mut change = Change::new();
        change.set_overlay(
            root.clone(),
            1,
            b"#include \"common.nss\"\nvoid main() { helper(); }\n".to_vec(),
        );
        change.set_overlay(
            included.clone(),
            1,
            b"int helper() { return 1; }\n".to_vec(),
        );
        host.apply_change(change).expect("included fixture change");
        (directory, root, included, host.analysis())
    }

    fn document(path: &Path) -> DocumentId {
        DocumentId::new(path.to_string_lossy().into_owned())
    }

    #[test]
    fn missing_include_is_reported_by_root_context() {
        let fixture = fixture(b"#include \"missing.nss\"\nint value;\n");
        let diagnostics = fixture
            .analysis
            .diagnostics(&document(&fixture.path), &CancellationToken::default())
            .expect("diagnostics");
        assert!(diagnostics.iter().any(|diagnostic| {
            diagnostic.code == "include.not-found" && diagnostic.message.contains("missing.nss")
        }));
    }

    #[test]
    fn missing_include_quickfix_preserves_include_literal() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let root = directory.path().join("main.nss");
        let candidate = directory.path().join("known.nss");
        let mut host = AnalysisHost::new();
        let mut change = Change::new();
        change.set_overlay(
            root.clone(),
            1,
            b"#include \"known.nss\"\nvoid main() {}\n".to_vec(),
        );
        host.apply_change(change).expect("missing include fixture");
        let mut generated = Change::new();
        generated.set_generated_file(candidate.clone(), b"int helper() { return 1; }\n".to_vec());
        host.apply_change(generated)
            .expect("generated include fixture");
        let analysis = host.analysis();
        let document = document(&root);
        let cancellation = CancellationToken::default();
        let diagnostics = analysis
            .diagnostics(&document, &cancellation)
            .expect("missing include diagnostics");
        let actions = analysis
            .code_actions(&document, &diagnostics, &cancellation)
            .expect("missing include actions");
        assert_eq!(actions.len(), 1);
        let edits = actions[0].edits.values().next().expect("quickfix edits");
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].new_text, "\"known.nss\"");
    }

    #[test]
    fn include_completion_uses_package_authority_and_replaces_only_literal_body() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let manifest = directory.path().join("nwpkg.toml");
        let root = directory.path().join("main.nss");
        let known = directory.path().join("known.nss");
        let manifest_bytes =
            b"[project]\nname = \"includes\"\nkind = \"mod\"\n\n[source]\npath = \".\"\n";
        let mut host = AnalysisHost::new();
        let mut change = Change::new();
        change.set_disk_file(manifest, manifest_bytes.to_vec());
        change.set_overlay(
            root.clone(),
            1,
            b"#include \"kno\"\nvoid main() {}\n".to_vec(),
        );
        change.set_overlay(known, 1, b"int helper() { return 1; }\n".to_vec());
        host.apply_change(change).expect("package include fixture");
        let analysis = host.analysis();
        let items = analysis
            .completion(
                &document(&root),
                Position::new(0, 13),
                &CancellationToken::default(),
            )
            .expect("include completion");
        let known = items
            .iter()
            .find(|item| item.label == "known.nss")
            .expect("known package include");
        let edit = known.text_edit.as_ref().expect("include text edit");
        assert_eq!(
            edit.range,
            Range::new(Position::new(0, 10), Position::new(0, 13))
        );
        assert_eq!(edit.new_text, "known.nss");
        assert!(items.iter().all(|item| item.label != "main.nss"));
    }

    #[test]
    fn capabilities_advertise_implemented_analysis_features() {
        let fixture = fixture(b"void main() {}\n");
        let capabilities = fixture.analysis.capabilities();
        assert!(capabilities.workspace_folders);
        assert!(capabilities.document_links);
        assert!(capabilities.semantic_tokens);
        assert!(capabilities.inlay_hints);
        assert!(capabilities.folding_ranges);
        assert!(capabilities.selection_ranges);
        assert!(capabilities.formatting);
        assert!(capabilities.on_type_formatting);
        assert!(capabilities.completion);
        assert!(capabilities.completion_resolve);
        assert!(capabilities.code_lens);
        assert!(capabilities.call_hierarchy);
    }

    #[test]
    fn completion_uses_compiler_visibility_and_resolves_scoped_items() {
        let source =
            b"void declared();\nvoid main() { declared(); }\nvoid declared() {}\nvoid later() {}\n";
        let completed_fixture = fixture(source);
        let cancellation = CancellationToken::default();
        let items = completed_fixture
            .analysis
            .completion(
                &document(&completed_fixture.path),
                Position::new(1, 16),
                &cancellation,
            )
            .expect("completion");
        assert!(items.iter().any(|item| item.label == "declared"));
        assert!(!items.iter().any(|item| item.label == "later"));
        let declared = items
            .iter()
            .find(|item| item.label == "declared")
            .expect("declared completion");
        assert!(
            declared
                .text_edit
                .as_ref()
                .is_some_and(|edit| edit.range.start == Position::new(1, 14)
                    && edit.range.end == Position::new(1, 22))
        );
        let resolved = completed_fixture
            .analysis
            .resolve_completion(declared, &cancellation)
            .expect("resolve completion")
            .expect("resolved completion");
        assert!(
            resolved
                .detail
                .as_deref()
                .is_some_and(|detail| detail.contains("declared"))
        );

        // The same visibility query must remain useful while the current
        // expression is incomplete.  The compiler-owned recovery projection
        // keeps the prototype visible and excludes a later declaration.
        let malformed =
            fixture(b"void declared();\nvoid main() { de }\nvoid declared() {}\nvoid later() {}\n");
        let items = malformed
            .analysis
            .completion(
                &document(&malformed.path),
                Position::new(1, 16),
                &cancellation,
            )
            .expect("completion in incomplete expression");
        assert!(items.iter().any(|item| item.label == "declared"));
        assert!(!items.iter().any(|item| item.label == "later"));

        let no_prototype = fixture(b"void main() {\n    la\n}\nvoid later() {}\n");
        let items = no_prototype
            .analysis
            .completion(
                &document(&no_prototype.path),
                Position::new(1, 6),
                &cancellation,
            )
            .expect("completion without prototype");
        assert!(!items.iter().any(|item| item.label == "later"));
    }

    #[test]
    fn completion_keeps_local_shadowing_and_excludes_own_initializer() {
        let local_fixture = fixture(
            b"int value;\nvoid main() {\n    int value;\n    {\n        int nested = 1;\n        value = value;\n    }\n}\n",
        );
        let cancellation = CancellationToken::default();
        let value_items = local_fixture
            .analysis
            .completion(
                &document(&local_fixture.path),
                Position::new(5, 16),
                &cancellation,
            )
            .expect("local completion");
        let value = value_items
            .iter()
            .find(|item| item.label == "value")
            .expect("shadowing local");
        assert!(
            value
                .data
                .as_ref()
                .is_some_and(|data| data.as_str().contains(":local:"))
        );

        let initializer = fixture(b"void main() {\n    int nested = ne;\n}\n");
        let nested_items = initializer
            .analysis
            .completion(
                &document(&initializer.path),
                Position::new(1, 19),
                &cancellation,
            )
            .expect("initializer completion");
        assert!(!nested_items.iter().any(|item| item.label == "nested"));

        // A declaration and its use can both be incomplete.  Recovery must
        // retain the nearest lexical declaration, not fall back to a global
        // text-name scan or offer declarations that occur after the cursor.
        let malformed_local =
            fixture(b"int value;\nvoid main() {\n    int value;\n    va\n}\nvoid later() {}\n");
        let local_items = malformed_local
            .analysis
            .completion(
                &document(&malformed_local.path),
                Position::new(3, 6),
                &cancellation,
            )
            .expect("local completion in incomplete expression");
        let shadow = local_items
            .iter()
            .find(|item| item.label == "value")
            .expect("visible local shadow");
        assert!(
            shadow
                .data
                .as_ref()
                .is_some_and(|data| data.as_str().contains(":local:"))
        );
        assert!(!local_items.iter().any(|item| item.label == "later"));
    }

    #[test]
    fn completion_supports_utf16_replacement_and_cancellation() {
        let fixture = fixture(b"void declared();\nvoid main() { /* \x80 */ declared(); }\n");
        let cancellation = CancellationToken::default();
        let items = fixture
            .analysis
            .completion(
                &document(&fixture.path),
                Position::new(1, 25),
                &cancellation,
            )
            .expect("utf16 completion");
        let declared = items
            .iter()
            .find(|item| item.label == "declared")
            .expect("declared completion after multibyte comment");
        let edit = declared.text_edit.as_ref().expect("completion edit");
        assert_eq!(edit.range.start, Position::new(1, 22));
        assert_eq!(edit.range.end, Position::new(1, 30));
        cancellation.cancel();
        assert!(
            fixture
                .analysis
                .completion(&document(&fixture.path), Position::new(0, 0), &cancellation)
                .is_err()
        );
    }

    #[test]
    fn completion_includes_compiler_builtin_facts() {
        let builtin = nwscript::compiler::SemanticSymbolDefinition {
            id:               nwscript::compiler::SemanticSymbolId::BuiltinFunction(
                "PrintInteger".to_string(),
            ),
            name:             "PrintInteger".to_string(),
            kind:             nwscript::compiler::SemanticSymbolKind::BuiltinFunction,
            span:             nwscript::compiler::Span::new(
                nwscript::compiler::SourceId::new(u32::MAX),
                0,
                0,
            ),
            declaration_span: nwscript::compiler::Span::new(
                nwscript::compiler::SourceId::new(u32::MAX),
                0,
                0,
            ),
            ty:               None,
            container:        None,
            scope:            None,
            visibility:       None,
            function_role:    None,
            body_span:        None,
            top_level_order:  None,
        };
        let context = synthetic_context(
            RootContextId::new(crate::project::ProjectId::from_raw(11), 0),
            vec![synthetic_definition(
                "builtin-function:PrintInteger",
                "PrintInteger",
                "builtinfunction",
            )],
        );
        let context = RootSemanticContext {
            compiler_index: Some(std::sync::Arc::new(nwscript::compiler::SemanticIndex {
                definitions: vec![builtin],
                ..Default::default()
            })),
            compiler_source_ids: BTreeMap::from([(1, nwscript::compiler::SourceId::new(0))]),
            ..context
        };
        let site = CompletionSite {
            prefix:          "Print".to_string(),
            replacement:     0..5,
            qualifier:       None,
            qualifier_range: None,
            in_include:      false,
            keywords:        false,
        };
        let candidates = strict_completion_candidates(
            &context,
            FileId::from_raw(1),
            5,
            &site,
            &CancellationToken::default(),
        )
        .expect("builtin completion");
        assert!(candidates.iter().any(|candidate| {
            candidate.label == "PrintInteger"
                && candidate.identity.as_deref() == Some("def:builtin-function:PrintInteger")
        }));
    }

    #[test]
    fn declaration_and_definition_navigation_use_compiler_function_roles() {
        let fixture = fixture(b"void target();\nvoid caller() { target(); }\nvoid target() {}\n");
        let cancellation = CancellationToken::default();
        let document = document(&fixture.path);
        let declarations = fixture
            .analysis
            .declarations(&document, Position::new(1, 18), &cancellation)
            .expect("declaration navigation");
        assert_eq!(declarations.len(), 1);
        assert_eq!(declarations[0].range.start.line, 0);
        let definitions = fixture
            .analysis
            .definitions(&document, Position::new(1, 18), &cancellation)
            .expect("definition navigation");
        assert_eq!(definitions.len(), 1);
        assert_eq!(definitions[0].range.start.line, 2);
        let implementations = fixture
            .analysis
            .implementations(&document, Position::new(1, 18), &cancellation)
            .expect("implementation navigation");
        assert_eq!(implementations.len(), 1);
        assert_eq!(implementations[0].range.start.line, 2);
    }

    #[test]
    fn completion_supports_qualified_extension_facts() {
        let fixture = fixture(
            b"enum State : int { Idle, Active }\ntype Alias = State;\ntype Alias2 = Alias;\nvoid main() { Alias2::Active; }\n",
        );
        let cancellation = CancellationToken::default();
        let document = document(&fixture.path);
        let variants = fixture
            .analysis
            .completion(&document, Position::new(3, 25), &cancellation)
            .expect("qualified enum completion");
        let active = variants
            .iter()
            .find(|item| item.label == "Active")
            .expect("active variant completion");
        assert!(!variants.iter().any(|item| item.label == "Idle"));
        let resolved = fixture
            .analysis
            .resolve_completion(active, &cancellation)
            .expect("resolve active variant")
            .expect("resolved active variant");
        assert!(
            resolved
                .detail
                .as_deref()
                .is_some_and(|detail| { detail.contains("State::Active") })
        );

        let aliases = fixture
            .analysis
            .completion(&document, Position::new(1, 8), &cancellation)
            .expect("unqualified extension completion");
        assert!(aliases.iter().any(|item| item.label == "Alias"));
        assert!(aliases.iter().any(|item| item.label == "Alias2"));

        let types = fixture
            .analysis
            .completion(&document, Position::new(1, 14), &cancellation)
            .expect("enum type completion");
        assert!(types.iter().any(|item| item.label == "State"));
    }

    #[test]
    fn extension_ids_drive_navigation_tokens_symbols_and_rename() {
        let source = b"enum State : int { Active, Idle }\n\
enum Other : int { Active }\n\
type Alias = State;\n\
type Alias2 = Alias;\n\
void main() { Alias2::Active; Other::Active; }\n";
        let fixture = fixture(source);
        let cancellation = CancellationToken::default();
        let document = document(&fixture.path);
        let position_for = |needle: &str, occurrence: usize| {
            let mut offset = 0;
            for _ in 0..occurrence {
                offset = source[offset..]
                    .windows(needle.len())
                    .position(|window| window == needle.as_bytes())
                    .map(|relative| offset + relative + needle.len())
                    .expect("extension token")
            }
            let offset = source[offset..]
                .windows(needle.len())
                .position(|window| window == needle.as_bytes())
                .map(|relative| offset + relative)
                .expect("extension token");
            let point = fixture
                .analysis
                .vfs()
                .file_for_path(&fixture.path)
                .expect("fixture file")
                .source_text()
                .byte_to_position(offset);
            Position::new(point.line, point.utf16_col)
        };

        let use_active = position_for("Active", 2);
        let declaration = fixture
            .analysis
            .definitions(&document, use_active, &cancellation)
            .expect("extension definition");
        assert_eq!(declaration.len(), 1);
        assert!(declaration[0].range.start.line == 0);

        let references = fixture
            .analysis
            .references(&document, position_for("Active", 0), true, &cancellation)
            .expect("extension references");
        assert!(
            references
                .iter()
                .any(|location| location.range.start.line == 4)
        );
        let expected = file_document(
            fixture
                .analysis
                .vfs()
                .file_for_path(&fixture.path)
                .expect("fixture file"),
        );
        assert!(
            references
                .iter()
                .all(|location| location.document == expected)
        );

        let hover = fixture
            .analysis
            .hover(&document, use_active, &cancellation)
            .expect("extension hover")
            .expect("extension hover result");
        assert!(hover.contents.contains("State::Active"));

        let type_definitions = fixture
            .analysis
            .type_definitions(&document, use_active, &cancellation)
            .expect("extension type definition");
        assert!(
            type_definitions
                .iter()
                .any(|location| location.range.start.line == 0)
        );

        let tokens = fixture
            .analysis
            .semantic_tokens(&document, None, &cancellation)
            .expect("extension semantic tokens");
        assert!(tokens.iter().any(|token| token.token_type == "enumMember"));

        let symbols = fixture
            .analysis
            .document_symbols(&document, &cancellation)
            .expect("extension document symbols");
        let state = symbols
            .iter()
            .find(|symbol| symbol.name == "State")
            .expect("State symbol");
        assert!(state.children.iter().any(|child| child.name == "Active"));

        let workspace = fixture
            .analysis
            .workspace_symbols("State", &cancellation)
            .expect("extension workspace symbols");
        let state_workspace = workspace
            .iter()
            .find(|symbol| symbol.symbol.name == "State")
            .expect("State workspace symbol");
        let resolved = fixture
            .analysis
            .resolve_workspace_symbol(state_workspace, &cancellation)
            .expect("resolve State workspace symbol")
            .expect("resolved State workspace symbol");
        assert_eq!(resolved.symbol.name, "State");

        let edits = fixture
            .analysis
            .rename(&document, use_active, "Running", &cancellation)
            .expect("extension rename");
        let active_document = file_document(
            fixture
                .analysis
                .vfs()
                .file_for_path(&fixture.path)
                .expect("fixture file"),
        );
        let active_edits = edits
            .get(&active_document)
            .expect("extension rename document");
        assert_eq!(active_edits.len(), 2);
        assert!(active_edits.iter().all(|edit| edit.new_text == "Running"));
        // The same-spelled member of `Other` is a distinct compiler identity
        // and must not be included in the State::Active rename.
        assert!(active_edits.iter().any(|edit| edit.range.start.line == 0));
        assert!(active_edits.iter().any(|edit| edit.range.start.line == 4));

        let alias_position = position_for("Alias2", 0);
        let alias_edits = fixture
            .analysis
            .rename(&document, alias_position, "StateAlias", &cancellation)
            .expect("qualified alias rename");
        let alias_edits = alias_edits
            .get(&active_document)
            .expect("qualified alias edits");
        assert_eq!(alias_edits.len(), 2);
        assert!(alias_edits.iter().any(|edit| edit.range.start.line == 3));
        assert!(alias_edits.iter().any(|edit| edit.range.start.line == 4));
    }

    #[test]
    fn partial_semantic_facts_produce_document_symbols() {
        let fixture = fixture(b"int value;\nvoid main() {}\n");
        let symbols = fixture
            .analysis
            .document_symbols(&document(&fixture.path), &CancellationToken::default())
            .expect("document symbols");
        assert!(symbols.iter().any(|symbol| symbol.name == "value"));
        assert!(symbols.iter().any(|symbol| symbol.name == "main"));
    }

    #[test]
    fn cross_file_definition_and_references_keep_physical_identity() {
        let (_directory, root, included, analysis) = included_fixture();
        let cancellation = CancellationToken::default();
        let definitions = analysis
            .definitions(&document(&root), Position::new(1, 15), &cancellation)
            .expect("definitions");
        assert!(!definitions.is_empty(), "included helper must resolve");
        assert!(
            definitions
                .iter()
                .any(|location| location.document.as_str().contains("common.nss"))
        );
        let references = analysis
            .references(
                &document(&included),
                Position::new(0, 4),
                true,
                &cancellation,
            )
            .expect("references");
        assert!(references.len() >= 2);
    }

    #[cfg(unix)]
    #[test]
    fn shared_include_navigation_keeps_each_root_context() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().expect("temporary directory");
        let first = directory.path().join("first");
        let second = directory.path().join("second");
        let common = directory.path().join("common").join("shared.nss");
        std::fs::create_dir_all(&first).expect("first directory");
        std::fs::create_dir_all(&second).expect("second directory");
        std::fs::create_dir_all(common.parent().expect("common directory"))
            .expect("common directory");
        std::fs::write(&common, b"void shared() { helper(); }\n").expect("shared source");
        symlink(&common, first.join("shared.nss")).expect("first shared link");
        symlink(&common, second.join("shared.nss")).expect("second shared link");
        let first_root = first.join("main_one.nss");
        let second_root = second.join("main_two.nss");
        std::fs::write(
            &first_root,
            b"void helper() {}\n#include \"shared.nss\"\nvoid one() {}\n",
        )
        .expect("first root");
        std::fs::write(
            &second_root,
            b"void helper() {}\n#include \"shared.nss\"\nvoid two() {}\n",
        )
        .expect("second root");

        let mut host = AnalysisHost::new();
        let mut change = Change::new();
        change.set_disk_file(
            first_root.clone(),
            std::fs::read(&first_root).expect("first root bytes"),
        );
        change.set_disk_file(
            second_root.clone(),
            std::fs::read(&second_root).expect("second root bytes"),
        );
        host.apply_change(change).expect("shared roots change");
        let analysis = host.analysis();
        let common_id = analysis
            .vfs()
            .file_for_path(&common)
            .expect("canonical shared file")
            .id();
        let contexts = analysis
            .semantic_contexts_for_file(common_id)
            .expect("shared contexts");
        assert_eq!(contexts.len(), 2);
        assert_ne!(contexts[0].context, contexts[1].context);

        let cancellation = CancellationToken::default();
        let locations = analysis
            .definitions(&document(&common), Position::new(0, 16), &cancellation)
            .expect("contextual definitions");
        assert!(
            locations
                .iter()
                .any(|location| { location.document.as_str().contains("main_one.nss") })
        );
        assert!(
            locations
                .iter()
                .any(|location| { location.document.as_str().contains("main_two.nss") })
        );

        let completion = analysis
            .completion(&document(&common), Position::new(0, 18), &cancellation)
            .expect("contextual completion");
        let helpers = completion
            .iter()
            .filter(|item| item.label == "helper")
            .collect::<Vec<_>>();
        assert!(
            helpers.len() >= 2,
            "shared include keeps both roots visible"
        );
        assert!(helpers.iter().all(|item| item.data.is_some()));
        assert!(helpers.iter().any(|item| {
            item.detail
                .as_deref()
                .is_some_and(|detail| detail.contains("[context"))
        }));
        assert_ne!(helpers[0].data, helpers[1].data);
    }

    #[test]
    fn signature_hover_and_workspace_resolution_are_authoritative() {
        let fixture =
            fixture(b"int helper(int value) { return value; }\nvoid main() { helper(1); }\n");
        let document = document(&fixture.path);
        let cancellation = CancellationToken::default();
        let signature = fixture
            .analysis
            .signature_help(&document, Position::new(1, 15), &cancellation)
            .expect("signature help")
            .expect("helper signature");
        assert!(signature.label.contains("helper"));
        assert_eq!(signature.active_parameter, Some(0));
        let hover = fixture
            .analysis
            .hover(&document, Position::new(1, 15), &cancellation)
            .expect("hover")
            .expect("helper hover");
        assert!(hover.contents.contains("helper"));

        let workspace = fixture
            .analysis
            .workspace_symbols("helper", &cancellation)
            .expect("workspace symbols");
        let workspace_helper = workspace
            .iter()
            .find(|symbol| symbol.symbol.name == "helper")
            .expect("workspace helper");
        assert!(
            workspace_helper
                .data
                .as_ref()
                .is_some_and(|data| data.as_str().starts_with("nwlsp:workspace:"))
        );
        let resolved_workspace = fixture
            .analysis
            .resolve_workspace_symbol(workspace_helper, &cancellation)
            .expect("resolve workspace symbol")
            .expect("resolved workspace symbol");
        assert_eq!(resolved_workspace.symbol.name, "helper");
    }

    #[test]
    fn include_links_are_root_resolved_and_unresolved_links_are_safe() {
        let (_directory, root, included, analysis) = included_fixture();
        let cancellation = CancellationToken::default();
        let included_document = file_document(
            analysis
                .vfs()
                .file_for_path(&included)
                .expect("included VFS file"),
        );
        let links = analysis
            .document_links(&document(&root), &cancellation)
            .expect("include links");
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].target.as_ref(), Some(&included_document));

        let missing = fixture(b"#include \"missing.nss\"\r\nvoid main() {}\r\n");
        let links = missing
            .analysis
            .document_links(&document(&missing.path), &cancellation)
            .expect("unresolved include link");
        assert_eq!(links.len(), 1);
        assert!(links[0].target.is_none());
    }

    #[test]
    fn semantic_tokens_are_scoped_single_line_and_range_contained() {
        let fixture = fixture(
            "void helper(int value) {\r\n    return value;\r\n}\r\nvoid main() { helper(€); }\r\n"
                .as_bytes(),
        );
        let document = document(&fixture.path);
        let cancellation = CancellationToken::default();
        let all = fixture
            .analysis
            .semantic_tokens(&document, None, &cancellation)
            .expect("semantic tokens");
        assert!(all.iter().any(|token| token.token_type == "function"));
        assert!(all.iter().any(|token| token.token_type == "keyword"));
        assert!(all.iter().all(|token| {
            token.range.start.line == token.range.end.line && token.range.start < token.range.end
        }));
        for pair in all.windows(2) {
            assert!(pair[0].range.end <= pair[1].range.start);
        }
        let range = Range::new(Position::new(1, 0), Position::new(1, 20));
        let ranged = fixture
            .analysis
            .semantic_tokens(&document, Some(range), &cancellation)
            .expect("ranged semantic tokens");
        assert!(
            ranged
                .iter()
                .all(|token| range.start <= token.range.start && token.range.end <= range.end)
        );
    }

    #[test]
    fn parameter_inlay_hints_use_cst_arguments() {
        let fixture = fixture(
            b"int helper(int first, int second) { return first; }\nvoid main() { helper(1, 2); }\n",
        );
        let hints = fixture
            .analysis
            .inlay_hints(
                &document(&fixture.path),
                None,
                &CancellationToken::default(),
            )
            .expect("inlay hints");
        assert!(hints.iter().any(|hint| hint.label == "first:"));
        assert!(hints.iter().any(|hint| hint.label == "second:"));
        assert!(
            hints
                .iter()
                .all(|hint| hint.kind == Some(InlayHintKind::Parameter))
        );
    }

    #[test]
    fn inferred_enum_value_inlay_hints_use_extension_authority() {
        let fixture = fixture(
            b"enum State : int { First, Explicit = 7, Last }\nvoid main() { State::Last; }\n",
        );
        let hints = fixture
            .analysis
            .inlay_hints(
                &document(&fixture.path),
                None,
                &CancellationToken::default(),
            )
            .expect("enum inlay hints");
        assert!(hints.iter().any(|hint| hint.label == " = 0"));
        assert!(hints.iter().any(|hint| hint.label == " = 8"));
        assert!(!hints.iter().any(|hint| hint.label == " = 7"));
        assert!(
            hints
                .iter()
                .all(|hint| hint.kind == Some(InlayHintKind::Type))
        );
    }

    #[test]
    fn folding_selection_and_formatting_are_conservative() {
        let fixture = fixture(b"void main(){\r\nint value=1;\r\n}\r\n");
        let document = document(&fixture.path);
        let cancellation = CancellationToken::default();
        let folds = fixture
            .analysis
            .folding_ranges(&document, &cancellation)
            .expect("folding ranges");
        assert!(
            folds
                .iter()
                .any(|fold| fold.range.start.line < fold.range.end.line)
        );
        let selections = fixture
            .analysis
            .selection_ranges(&document, &[Position::new(1, 4)], &cancellation)
            .expect("selection ranges");
        assert_eq!(selections.len(), 1);
        assert!(selections[0].parent.is_some());
        let edits = fixture
            .analysis
            .formatting(&document, None, FormattingOptions::default(), &cancellation)
            .expect("formatting");
        assert!(!edits.is_empty());
        for edit in edits {
            assert!(edit.new_text.find('\r').is_none());
            assert!(edit.range.start <= edit.range.end);
        }
        let on_type = fixture
            .analysis
            .on_type_formatting(
                &document,
                Position::new(2, 1),
                "}",
                FormattingOptions::default(),
                &cancellation,
            )
            .expect("on-type formatting");
        assert!(on_type.iter().all(|edit| edit.range.start.line <= 2));
    }

    fn synthetic_context(
        context: RootContextId,
        definitions: Vec<SemanticDefinition>,
    ) -> RootSemanticContext {
        RootSemanticContext {
            context,
            mode: crate::analysis::SemanticMode::Strict,
            valid: true,
            index: crate::analysis::RootSymbolIndex {
                definitions,
                references: Vec::new(),
                calls: Vec::new(),
            },
            diagnostics: Vec::new(),
            extensions: crate::analysis::ExtensionFacts::default(),
            scopes: Vec::new(),
            source_order: Vec::new(),
            include_points: Vec::new(),
            compiler_index: None,
            compiler_source_ids: BTreeMap::new(),
            recovery_bundle: None,
            recovery_langspec: None,
            recovery_source_ids: BTreeMap::new(),
        }
    }

    fn synthetic_definition(id: &str, name: &str, kind: &str) -> SemanticDefinition {
        SemanticDefinition {
            id:               id.to_owned(),
            name:             name.to_owned(),
            kind:             kind.to_owned(),
            span:             Some(SemanticSpan {
                file_id: Some(1),
                start:   0,
                end:     name.len(),
            }),
            declaration_span: None,
            ty:               None,
            container:        None,
            signature:        None,
            documentation:    None,
            scope:            None,
            visibility:       None,
            function_role:    None,
            body_span:        None,
            top_level_order:  None,
        }
    }

    #[test]
    fn rename_rejects_collisions_non_addressable_and_same_context_ambiguity() {
        let context = RootContextId::new(crate::project::ProjectId::from_raw(7), 2);
        let definitions = vec![
            synthetic_definition("global:value", "value", "global"),
            synthetic_definition("global:other", "other", "global"),
        ];
        let context_facts = synthetic_context(context, definitions);
        let target = BTreeSet::from([SymbolKey {
            context,
            id: "global:value".to_string(),
        }]);
        assert!(validate_rename_targets(&[context_facts], &target, "other").is_err());

        let builtin = synthetic_context(
            context,
            vec![synthetic_definition(
                "builtin-function:PrintInteger",
                "PrintInteger",
                "builtinfunction",
            )],
        );
        let builtin_target = BTreeSet::from([SymbolKey {
            context,
            id: "builtin-function:PrintInteger".to_string(),
        }]);
        assert!(validate_prepare_targets(&[builtin], &builtin_target).is_err());

        let ambiguous = synthetic_context(
            context,
            vec![
                synthetic_definition("global:left", "left", "global"),
                synthetic_definition("global:right", "right", "global"),
            ],
        );
        let ambiguous_targets = BTreeSet::from([
            SymbolKey {
                context,
                id: "global:left".to_string(),
            },
            SymbolKey {
                context,
                id: "global:right".to_string(),
            },
        ]);
        assert!(validate_prepare_targets(&[ambiguous], &ambiguous_targets).is_err());
    }

    #[test]
    fn opaque_ids_preserve_context_identity() {
        let first = RootContextId::new(crate::project::ProjectId::from_raw(1), 3);
        let second = RootContextId::new(crate::project::ProjectId::from_raw(2), 3);
        let first_id = scoped_opaque("workspace", first, "def:function:shared");
        let second_id = scoped_opaque("workspace", second, "def:function:shared");
        assert_ne!(first_id, second_id);
        assert_eq!(
            decode_scoped_opaque(&first_id).map(|(_, context, id)| (context, id)),
            Some((first, "def:function:shared"))
        );
        assert_eq!(
            decode_scoped_opaque(&second_id).map(|(_, context, id)| (context, id)),
            Some((second, "def:function:shared"))
        );
    }

    #[test]
    fn rename_rejects_invalid_identifier_before_editing() {
        let fixture = fixture(b"int value;\n");
        let error = fixture
            .analysis
            .rename(
                &document(&fixture.path),
                Position::new(0, 4),
                "not-valid",
                &CancellationToken::default(),
            )
            .expect_err("invalid identifier");
        assert!(error.0.contains("invalid NWScript identifier"));
    }
}
