//! UTF-8 manifest queries over an immutable analysis snapshot.
//!
//! The package extension owns manifest syntax, schema, and path semantics.
//! This module only supplies the exact VFS overlay bytes and converts the
//! resulting protocol-neutral language values into the IDE model.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use nwpkg::{
    DependencyResolverConfiguration, ManifestDocument, ManifestValueKind, ProjectKind,
    ProjectLanguage,
    extension::{
        ManifestCompletionKind, ManifestSymbolKind, analyze_manifest_dependency_diagnostics,
        analyze_manifest_diagnostics, manifest_completions, manifest_definition, manifest_hover,
        manifest_symbols,
    },
    manifest_schema,
};
use nwscript::extension::{
    LanguageDiagnostic, LanguageDiagnosticCode, LanguageDiagnosticSeverity, LanguageRange,
    LanguageSource,
};
use url::Url;

use super::Analysis;
use crate::ide::{
    CancellationToken, CodeAction, Completion, CompletionKind, Diagnostic, DocumentId, Hover,
    IdeError, Location, Position, Range, Severity, Symbol, SymbolKind, TextEdit,
};

/// Checks whether a physical path is an nwpkg manifest.
#[must_use]
pub fn is_manifest_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case(nwpkg::PROJECT_MANIFEST_FILENAME))
}

/// Checks whether an editor document is an nwpkg manifest.
#[must_use]
pub fn is_manifest_document(document: &DocumentId) -> bool {
    Analysis::document_path(document)
        .ok()
        .is_some_and(|path| is_manifest_path(&path))
}

fn source(
    analysis: &Analysis,
    document: &DocumentId,
) -> Result<Option<(PathBuf, String)>, IdeError> {
    let path = Analysis::document_path(document).map_err(|error| IdeError(error.to_string()))?;
    let Some(file) = analysis.vfs().file_for_path(&path) else {
        return Ok(None);
    };
    // Manifest overlays are stored as exact UTF-8 bytes by AnalysisHost. A
    // lossy view is used only for malformed UTF-8 recovery diagnostics; valid
    // editor text therefore reaches nwpkg byte-for-byte.
    Ok(Some((
        path,
        String::from_utf8_lossy(file.bytes()).into_owned(),
    )))
}

fn check(cancellation: &CancellationToken) -> Result<(), IdeError> {
    if cancellation.is_canceled() {
        Err(IdeError("manifest query cancelled".to_string()))
    } else {
        Ok(())
    }
}

fn range(range: LanguageRange) -> Range {
    Range::new(
        Position::new(range.start.line, range.start.character),
        Position::new(range.end.line, range.end.character),
    )
}

fn diagnostic_code(code: Option<&LanguageDiagnosticCode>) -> String {
    match code {
        Some(LanguageDiagnosticCode::Named(code)) => code.clone(),
        Some(LanguageDiagnosticCode::Numeric(code)) => code.to_string(),
        None => "nwpkg.manifest".to_string(),
    }
}

fn severity(severity: LanguageDiagnosticSeverity) -> Severity {
    match severity {
        LanguageDiagnosticSeverity::Error => Severity::Error,
        LanguageDiagnosticSeverity::Warning => Severity::Warning,
        LanguageDiagnosticSeverity::Information => Severity::Information,
        LanguageDiagnosticSeverity::Hint => Severity::Hint,
    }
}

fn ide_diagnostic(diagnostic: &LanguageDiagnostic) -> Diagnostic {
    Diagnostic {
        range:    range(diagnostic.range),
        severity: severity(diagnostic.severity),
        code:     diagnostic_code(diagnostic.code.as_ref()),
        message:  diagnostic.message.clone(),
        source:   match &diagnostic.source {
            LanguageSource::Physical(_) => "nwpkg.manifest".to_string(),
            LanguageSource::Virtual(_) => "nwpkg.manifest.virtual".to_string(),
        },
    }
}

fn zero_range() -> Range {
    Range::new(Position::new(0, 0), Position::new(0, 0))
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

fn has_manifest_error(diagnostics: &[Diagnostic]) -> bool {
    diagnostics.iter().any(|diagnostic| {
        diagnostic.severity == Severity::Error
            && matches!(
                diagnostic.code.as_str(),
                "nwpkg.syntax" | "nwpkg.schema" | "nwpkg.validation"
            )
    })
}

/// Returns diagnostics for the exact visible manifest overlay.
pub fn diagnostics(
    analysis: &Analysis,
    document: &DocumentId,
    cancellation: &CancellationToken,
) -> Result<Vec<Diagnostic>, IdeError> {
    check(cancellation)?;
    let Some((path, text)) = source(analysis, document)? else {
        return Ok(Vec::new());
    };
    let authority = analyze_manifest_diagnostics(&path, &text);
    let mut diagnostics = authority.iter().map(ide_diagnostic).collect::<Vec<_>>();
    if !has_manifest_error(&diagnostics) {
        let configuration = DependencyResolverConfiguration::from_environment();
        match analyze_manifest_dependency_diagnostics(&path, &text, &configuration) {
            Ok(dependency) => diagnostics.extend(dependency.iter().map(ide_diagnostic)),
            Err(error) => diagnostics.push(Diagnostic {
                range:    zero_range(),
                severity: Severity::Error,
                code:     "nwpkg.dependency.invalid".to_string(),
                message:  error,
                source:   "nwpkg.manifest".to_string(),
            }),
        }
    }
    // Project discovery is the authority for package/lock/cache failures
    // which affect the open package. Include those diagnostics for the
    // manifest itself as well as source files under its root.
    for diagnostic in analysis.projects().diagnostics_for_path(&path) {
        diagnostics.push(Diagnostic {
            range:    zero_range(),
            severity: Severity::Error,
            code:     diagnostic.code().to_string(),
            message:  diagnostic.message().to_string(),
            source:   "nwlsp.project".to_string(),
        });
    }
    check(cancellation)?;
    dedup_diagnostics(&mut diagnostics);
    Ok(diagnostics)
}

fn utf16_position_to_byte(source: &str, position: Position) -> usize {
    let mut line_start = 0usize;
    for _ in 0..position.line {
        let Some(relative) = source.get(line_start..).and_then(|rest| rest.find('\n')) else {
            return source.len();
        };
        line_start = line_start.saturating_add(relative + 1);
    }
    let line_end = source
        .get(line_start..)
        .and_then(|rest| rest.find('\n').map(|offset| line_start + offset))
        .unwrap_or(source.len());
    let line = &source[line_start..line_end];
    let mut units = 0u32;
    for (offset, character) in line.char_indices() {
        if units >= position.character {
            return line_start + offset;
        }
        units = units.saturating_add(u32::try_from(character.len_utf16()).unwrap_or(u32::MAX));
        if units > position.character {
            return line_start + offset;
        }
    }
    line_end
}

fn completion_kind(kind: ManifestCompletionKind) -> CompletionKind {
    match kind {
        ManifestCompletionKind::Section => CompletionKind::Module,
        ManifestCompletionKind::Field => CompletionKind::Property,
        ManifestCompletionKind::ProjectKind | ManifestCompletionKind::ProjectLanguage => {
            CompletionKind::Enum
        }
        // The protocol-neutral completion model has no folder variant; a
        // path candidate remains plain text while retaining its exact edit.
        ManifestCompletionKind::Folder => CompletionKind::Text,
    }
}

pub fn completions(
    analysis: &Analysis,
    document: &DocumentId,
    position: Position,
    cancellation: &CancellationToken,
) -> Result<Vec<Completion>, IdeError> {
    check(cancellation)?;
    let Some((path, text)) = source(analysis, document)? else {
        return Ok(Vec::new());
    };
    let offset = utf16_position_to_byte(&text, position);
    let output = manifest_completions(&path, &text, offset)
        .into_iter()
        .map(|completion| Completion {
            label:         completion.label,
            kind:          completion_kind(completion.kind),
            detail:        (!completion.detail.is_empty()).then_some(completion.detail),
            documentation: (!completion.documentation.is_empty())
                .then_some(completion.documentation),
            insert_text:   Some(completion.insert_text.clone()),
            sort_text:     None,
            filter_text:   None,
            text_edit:     Some(TextEdit {
                range:    range(completion.replacement),
                new_text: completion.insert_text,
            }),
            data:          None,
        })
        .collect();
    check(cancellation)?;
    Ok(output)
}

pub fn hover(
    analysis: &Analysis,
    document: &DocumentId,
    position: Position,
    cancellation: &CancellationToken,
) -> Result<Option<Hover>, IdeError> {
    check(cancellation)?;
    let Some((_path, text)) = source(analysis, document)? else {
        return Ok(None);
    };
    let offset = utf16_position_to_byte(&text, position);
    Ok(manifest_hover(&text, offset).map(|hover| Hover {
        contents: hover.documentation,
        range:    Some(range(hover.range)),
    }))
}

pub fn definitions(
    analysis: &Analysis,
    document: &DocumentId,
    position: Position,
    cancellation: &CancellationToken,
) -> Result<Vec<Location>, IdeError> {
    check(cancellation)?;
    let Some((path, text)) = source(analysis, document)? else {
        return Ok(Vec::new());
    };
    let offset = utf16_position_to_byte(&text, position);
    let Some(definition) = manifest_definition(&path, &text, offset) else {
        return Ok(Vec::new());
    };
    let target = Url::from_file_path(&definition.path)
        .map(|url| DocumentId::new(url.to_string()))
        .unwrap_or_else(|()| DocumentId::new(definition.path.to_string_lossy().into_owned()));
    Ok(vec![Location {
        document: target,
        range:    range(definition.range),
    }])
}

fn symbol_kind(kind: ManifestSymbolKind) -> SymbolKind {
    match kind {
        ManifestSymbolKind::Section => SymbolKind::Object,
        ManifestSymbolKind::Field => SymbolKind::Property,
    }
}

fn convert_symbol(document: &DocumentId, symbol: nwpkg::extension::ManifestSymbol) -> Symbol {
    Symbol {
        name:            symbol.name,
        kind:            symbol_kind(symbol.kind),
        location:        Location {
            document: document.clone(),
            range:    range(symbol.range),
        },
        selection_range: range(symbol.selection),
        detail:          (!symbol.detail.is_empty()).then_some(symbol.detail),
        children:        symbol
            .children
            .into_iter()
            .map(|child| convert_symbol(document, child))
            .collect(),
    }
}

pub fn document_symbols(
    analysis: &Analysis,
    document: &DocumentId,
    cancellation: &CancellationToken,
) -> Result<Vec<Symbol>, IdeError> {
    check(cancellation)?;
    let Some((_path, text)) = source(analysis, document)? else {
        return Ok(Vec::new());
    };
    Ok(manifest_symbols(&text)
        .into_iter()
        .map(|symbol| convert_symbol(document, symbol))
        .collect())
}

fn range_overlaps(left: Range, right: Range) -> bool {
    left.start <= right.end && right.start <= left.end
}

/// Offers conservative enum replacements for invalid manifest enum values.
/// The edits are sourced from the package schema and never write package
/// files; the client decides whether to apply them to its open overlay.
pub fn code_actions(
    analysis: &Analysis,
    document: &DocumentId,
    diagnostics: &[Diagnostic],
    cancellation: &CancellationToken,
) -> Result<Vec<CodeAction>, IdeError> {
    check(cancellation)?;
    let Some((_path, text)) = source(analysis, document)? else {
        return Ok(Vec::new());
    };
    let parsed = ManifestDocument::parse(&text);
    let mut actions = Vec::new();
    for entry in parsed.entries() {
        let Some(value_span) = entry.value_span else {
            continue;
        };
        let Some(section) = manifest_schema()
            .iter()
            .find(|section| section.path == entry.table)
        else {
            continue;
        };
        let Some(field) = section
            .fields
            .iter()
            .find(|field| entry.key.as_slice() == [field.name])
        else {
            continue;
        };
        let values: Vec<&'static str> = match field.value_kind {
            ManifestValueKind::ProjectKind => ProjectKind::all()
                .iter()
                .map(|value| value.as_str())
                .collect(),
            ManifestValueKind::ProjectLanguage => ProjectLanguage::all()
                .iter()
                .map(|value| value.as_str())
                .collect(),
            _ => continue,
        };
        let raw = text
            .get(value_span.start..value_span.end)
            .unwrap_or_default();
        let quoted = raw.starts_with('"') || raw.starts_with('\'');
        let value_start = value_span.start + usize::from(quoted);
        let value_end = value_span
            .end
            .saturating_sub(usize::from(quoted && raw.len() > 1));
        let current = text.get(value_start..value_end).unwrap_or_default();
        if values.contains(&current) {
            continue;
        }
        let edit_range = Range::new(
            position_from_byte(&text, value_start),
            position_from_byte(&text, value_end),
        );
        let diagnostic_range = Range::new(
            position_from_byte(&text, entry.key_span.start),
            position_from_byte(&text, value_span.end),
        );
        if !diagnostics.is_empty()
            && !diagnostics
                .iter()
                .any(|diagnostic| range_overlaps(diagnostic.range, diagnostic_range))
        {
            continue;
        }
        for value in values {
            let mut edits = BTreeMap::new();
            edits.insert(
                document.clone(),
                vec![TextEdit {
                    range:    edit_range,
                    new_text: if quoted {
                        value.to_string()
                    } else {
                        format!("\"{value}\"")
                    },
                }],
            );
            actions.push(CodeAction {
                title: format!("Use `{value}`"),
                kind: Some("quickfix".to_string()),
                diagnostics: diagnostics.to_vec(),
                edits,
                command: None,
            });
        }
    }
    check(cancellation)?;
    Ok(actions)
}

fn position_from_byte(source: &str, byte: usize) -> Position {
    let byte = byte.min(source.len());
    let prefix = &source[..byte];
    let line =
        u32::try_from(prefix.bytes().filter(|byte| *byte == b'\n').count()).unwrap_or(u32::MAX);
    let line_start = prefix.rfind('\n').map_or(0, |offset| offset + 1);
    let character = source[line_start..byte]
        .chars()
        .map(|character| u32::try_from(character.len_utf16()).unwrap_or(u32::MAX))
        .fold(0_u32, u32::saturating_add);
    Position::new(line, character)
}

/// A marker type used to keep manifest-specific imports out of NWScript query
/// code. It is unconstructable.
#[allow(dead_code)]
struct _ManifestOnly;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::{AnalysisHost, Change};

    fn actions_for(source: &str) -> Vec<CodeAction> {
        let directory = tempfile::tempdir().expect("manifest test directory");
        let path = directory.path().join(nwpkg::PROJECT_MANIFEST_FILENAME);
        let uri = Url::from_file_path(&path).expect("manifest URI");
        let mut host = AnalysisHost::new();
        host.apply_change(Change::new().with_overlay(path, 1, source.as_bytes().to_vec()))
            .expect("manifest overlay");
        let analysis = host.analysis();
        code_actions(
            &analysis,
            &DocumentId::new(uri.to_string()),
            &[],
            &CancellationToken::default(),
        )
        .expect("manifest code actions")
    }

    #[test]
    fn enum_quickfix_quotes_unquoted_toml_values() {
        let actions = actions_for("[project]\nname = \"demo\"\nkind = invalid\n");
        let edit = actions
            .iter()
            .find(|action| action.title == "Use `mod`")
            .and_then(|action| action.edits.values().next())
            .and_then(|edits| edits.first())
            .expect("project kind fix");
        assert_eq!(edit.new_text, "\"mod\"");
    }

    #[test]
    fn enum_quickfix_preserves_existing_string_quotes() {
        let actions = actions_for("[project]\nname = \"demo\"\nkind = \"invalid\"\n");
        let edit = actions
            .iter()
            .find(|action| action.title == "Use `mod`")
            .and_then(|action| action.edits.values().next())
            .and_then(|edits| edits.first())
            .expect("project kind fix");
        assert_eq!(edit.new_text, "mod");
        assert_eq!(edit.range.end.character - edit.range.start.character, 7);
    }
}
