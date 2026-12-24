use super::*;

/// Erases compiler-only nwnrs attribute syntax after NSS macros have expanded.
///
/// Event discovery and validation belong to the nwnrs project macro. This
/// frontend pass only prevents recognized compiler attributes from reaching
/// the ordinary NWScript parser.
pub(super) fn erase_nwnrs_macro_attributes(
    stream: &mut NwTokenStream,
) -> Result<(), MacroExpansionError> {
    let mut output = Vec::new();
    let mut position = 0;
    while position < stream.trees.len() {
        let Some(NwTokenTree::Token(hash)) = stream.trees.get(position) else {
            if let Some(tree) = stream.trees.get(position).cloned() {
                output.push(tree);
            }
            position += 1;
            continue;
        };
        if hash.kind != TokenKind::Hash {
            output.push(NwTokenTree::Token(hash.clone()));
            position += 1;
            continue;
        }
        let Some(NwTokenTree::Group(attribute)) = stream.trees.get(position + 1) else {
            return Err(MacroExpansionError::new(
                hash.span,
                "`#` must be followed by a compiler attribute in brackets",
            ));
        };
        if attribute.delimiter != NwDelimiter::Bracket {
            return Err(MacroExpansionError::new(
                attribute.span(),
                "compiler attributes must use `#[...]`",
            ));
        }
        validate_nwnrs_attribute_route(attribute)?;
        position += 2;
    }
    stream.trees = output;
    Ok(())
}

/// Rewrites authored `event::<family>::<event>::<phase>` attributes to the
/// normalized `event::<family_event>::<phase>` form consumed by the package
/// project macro. The normalized stream is compiler-internal; authored source
/// and source spans remain unchanged.
pub fn normalize_nwnrs_event_attributes(
    stream: &mut NwTokenStream,
) -> Result<(), MacroExpansionError> {
    let mut position = 0;
    while position + 1 < stream.trees.len() {
        let is_hash = matches!(
            stream.trees.get(position),
            Some(NwTokenTree::Token(token)) if token.kind == TokenKind::Hash
        );
        if !is_hash {
            position += 1;
            continue;
        }
        let Some(NwTokenTree::Group(attribute)) = stream.trees.get_mut(position + 1) else {
            position += 1;
            continue;
        };
        if attribute.delimiter != NwDelimiter::Bracket {
            position += 1;
            continue;
        }
        let mut normalized = Vec::new();
        let mut entry_start = 0;
        let trees = attribute.stream.trees.clone();
        for entry_end in (0..=trees.len()).filter(|index| {
            *index == trees.len()
                || matches!(
                    trees.get(*index),
                    Some(NwTokenTree::Token(token)) if token.kind == TokenKind::Comma
                )
        }) {
            let entry = trees.get(entry_start..entry_end).unwrap_or_default();
            if !entry.is_empty() {
                normalized.extend(normalize_event_attribute_entry(entry)?);
            }
            if entry_end < trees.len()
                && let Some(separator) = trees.get(entry_end)
            {
                normalized.push(separator.clone());
            }
            entry_start = entry_end.saturating_add(1);
        }
        attribute.stream = NwTokenStream::from_trees(normalized);
        position += 2;
    }
    Ok(())
}

fn normalize_event_attribute_entry(
    entry: &[NwTokenTree],
) -> Result<Vec<NwTokenTree>, MacroExpansionError> {
    if !is_nested_nwnrs_event_attribute_entry(entry) {
        return Ok(entry.to_vec());
    }
    let Some(origin) = entry.first() else {
        return Ok(Vec::new());
    };
    let (Some(NwTokenTree::Token(family)), Some(NwTokenTree::Token(event))) =
        (entry.get(6), entry.get(9))
    else {
        return Err(MacroExpansionError::new(
            origin.span(),
            "event family and event names must be identifiers",
        ));
    };
    let subject = Token::new(
        TokenKind::Identifier,
        Span::new(family.span.source_id, family.span.start, event.span.end),
        format!("{}_{}", family.text, event.text),
    );
    let mut output = entry.get(..6).unwrap_or_default().to_vec();
    output.push(NwTokenTree::Token(subject));
    output.extend(entry.get(10..).unwrap_or_default().iter().cloned());
    Ok(output)
}

fn validate_nwnrs_attribute_route(attribute: &NwTokenGroup) -> Result<(), MacroExpansionError> {
    if is_nwnrs_event_attribute(attribute) {
        Ok(())
    } else {
        Err(MacroExpansionError::new(
            attribute.span(),
            "compiler attribute lists must contain comma-separated \
             `nwnrs::event::<family>::<event>::<phase>` entries",
        ))
    }
}

/// Checks whether a balanced bracket group contains one or more canonical nwnrs
/// event attribute routes separated by commas.
///
/// A trailing comma is accepted. Full subject, phase, relationship, and
/// duplicate-registration validation belongs to the project macro.
#[must_use]
pub fn is_nwnrs_event_attribute(attribute: &NwTokenGroup) -> bool {
    if attribute.delimiter != NwDelimiter::Bracket {
        return false;
    }
    let trees = attribute.stream.trees();
    if trees.is_empty() {
        return false;
    }
    let mut entry_start = 0;
    for (index, tree) in trees.iter().enumerate() {
        if !matches!(tree, NwTokenTree::Token(token) if token.kind == TokenKind::Comma) {
            continue;
        }
        let Some(entry) = trees.get(entry_start..index) else {
            return false;
        };
        if entry.is_empty() || !is_nwnrs_event_attribute_entry(entry) {
            return false;
        }
        entry_start = index + 1;
    }
    entry_start == trees.len()
        || trees
            .get(entry_start..)
            .is_some_and(is_nwnrs_event_attribute_entry)
}

fn is_nwnrs_event_attribute_entry(trees: &[NwTokenTree]) -> bool {
    is_nested_nwnrs_event_attribute_entry(trees) || is_flat_nwnrs_event_attribute_entry(trees)
}

fn is_flat_nwnrs_event_attribute_entry(trees: &[NwTokenTree]) -> bool {
    if trees.len() != 10 && trees.len() != 11 {
        return false;
    }
    matches!(
        trees,
        [
            NwTokenTree::Token(namespace),
            NwTokenTree::Token(colon_1),
            NwTokenTree::Token(colon_2),
            NwTokenTree::Token(kind),
            NwTokenTree::Token(colon_3),
            NwTokenTree::Token(colon_4),
            NwTokenTree::Token(subject),
            NwTokenTree::Token(colon_5),
            NwTokenTree::Token(colon_6),
            NwTokenTree::Token(phase),
            ..
        ] if namespace.text == "nwnrs"
            && kind.text == "event"
            && subject.kind == TokenKind::Identifier
            && phase.kind == TokenKind::Identifier
            && [colon_1, colon_2, colon_3, colon_4, colon_5, colon_6]
                .iter()
                .all(|token| token.kind == TokenKind::Colon)
            && trees.get(10).is_none_or(|tree| matches!(
                tree,
                NwTokenTree::Group(group)
                    if group.delimiter == NwDelimiter::Parenthesis
            ))
    )
}

fn is_nested_nwnrs_event_attribute_entry(trees: &[NwTokenTree]) -> bool {
    if trees.len() != 13 && trees.len() != 14 {
        return false;
    }
    matches!(
        trees,
        [
            NwTokenTree::Token(namespace),
            NwTokenTree::Token(colon_1),
            NwTokenTree::Token(colon_2),
            NwTokenTree::Token(kind),
            NwTokenTree::Token(colon_3),
            NwTokenTree::Token(colon_4),
            NwTokenTree::Token(family),
            NwTokenTree::Token(colon_5),
            NwTokenTree::Token(colon_6),
            NwTokenTree::Token(event),
            NwTokenTree::Token(colon_7),
            NwTokenTree::Token(colon_8),
            NwTokenTree::Token(phase),
            ..
        ] if namespace.text == "nwnrs"
            && kind.text == "event"
            && family.kind == TokenKind::Identifier
            && event.kind == TokenKind::Identifier
            && phase.kind == TokenKind::Identifier
            && [colon_1, colon_2, colon_3, colon_4, colon_5, colon_6, colon_7, colon_8]
                .iter()
                .all(|token| token.kind == TokenKind::Colon)
            && trees.get(13).is_none_or(|tree| matches!(
                tree,
                NwTokenTree::Group(group)
                    if group.delimiter == NwDelimiter::Parenthesis
            ))
    )
}

#[cfg(test)]
mod event_attribute_tests {
    use super::{
        super::{
            MacroExpansionOptions, MacroRegistry, NwTokenStream, expand_source_macros,
            render_nwscript_tokens,
        },
        erase_nwnrs_macro_attributes,
    };
    use crate::compiler::{SourceId, lex_text};

    #[test]
    fn collects_and_erases_module_load_attributes() -> Result<(), Box<dyn std::error::Error>> {
        let tokens = lex_text(
            SourceId::new(0),
            "#[nwnrs::event::module_load::before]\nvoid ProjectStart(struct NwnrsModuleLoadEvent \
             stEvent) {}",
        )?;
        let mut stream = NwTokenStream::from_tokens(&tokens)?;
        erase_nwnrs_macro_attributes(&mut stream)?;
        let rendered = render_nwscript_tokens(&stream);
        assert!(!rendered.contains("#["));
        assert!(rendered.contains("ProjectStart"));
        Ok(())
    }

    #[test]
    fn collects_and_erases_grouped_event_attributes() -> Result<(), Box<dyn std::error::Error>> {
        let tokens = lex_text(
            SourceId::new(0),
            "#[\n    nwnrs::event::module_load::before,\n]\nvoid Trace(struct \
             NwnrsModuleLoadEvent stEvent) {}",
        )?;
        let mut stream = NwTokenStream::from_tokens(&tokens)?;
        erase_nwnrs_macro_attributes(&mut stream)?;
        let rendered = render_nwscript_tokens(&stream);
        assert!(!rendered.contains("#["));
        assert!(rendered.contains("Trace"));
        Ok(())
    }

    #[test]
    fn rejects_empty_grouped_event_attribute_entries() -> Result<(), Box<dyn std::error::Error>> {
        for source in [
            "#[]\nvoid Trace(struct NwnrsModuleLoadEvent stEvent) {}",
            "#[, nwnrs::event::module_load::before]\nvoid Trace(struct NwnrsModuleLoadEvent \
             stEvent) {}",
            "#[nwnrs::event::module_load::before,,]\nvoid Trace(struct NwnrsModuleLoadEvent \
             stEvent) {}",
        ] {
            let tokens = lex_text(SourceId::new(0), source)?;
            let mut stream = NwTokenStream::from_tokens(&tokens)?;
            let error = erase_nwnrs_macro_attributes(&mut stream)
                .expect_err("empty compiler attribute entry should be rejected");
            assert!(error.message.contains("comma-separated"));
        }
        Ok(())
    }

    #[test]
    fn rejects_unknown_compiler_attribute_routes() -> Result<(), Box<dyn std::error::Error>> {
        let tokens = lex_text(
            SourceId::new(0),
            "#[other::attribute(value)]\nvoid ProjectStart() {}",
        )?;
        let mut stream = NwTokenStream::from_tokens(&tokens)?;
        let error = erase_nwnrs_macro_attributes(&mut stream)
            .expect_err("unknown attribute route should be rejected");
        assert!(
            error
                .message
                .contains("comma-separated `nwnrs::event::<family>::<event>::<phase>`")
        );
        Ok(())
    }

    #[test]
    fn erases_event_attributes_emitted_by_bang_macros() -> Result<(), Box<dyn std::error::Error>> {
        let tokens = lex_text(
            SourceId::new(0),
            r#"
                macro_rules! handler {
                    () => {
                        #[nwnrs::event::module_load::before]
                        void Generated(struct NwnrsModuleLoadEvent stEvent) {}
                    };
                }
                handler!()
            "#,
        )?;
        let expanded = expand_source_macros(
            tokens,
            &mut MacroRegistry::new(),
            MacroExpansionOptions::default(),
        )?;
        let stream = NwTokenStream::from_tokens(&expanded)?;
        let rendered = render_nwscript_tokens(&stream);
        assert!(!rendered.contains("#["));
        assert!(rendered.contains("Generated"));
        Ok(())
    }
}
