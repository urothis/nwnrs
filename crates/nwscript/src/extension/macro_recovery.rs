use nwscript::{Keyword, Lexer, SourceFile, Span, Token, TokenKind};

/// Language-owned macro declaration recovered from an incomplete source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveredMacroDefinition {
    /// Final callable macro name.
    pub name:             String,
    /// Optional `proc_macro!` namespace.
    pub namespace:        Option<String>,
    /// Exact name span.
    pub span:             Span,
    /// Complete declaration or define-line span.
    pub declaration_span: Span,
}

/// Recovers object-like defines and extended compiler-macro declarations.
///
/// This editor-oriented recovery deliberately lives in the `extension`
/// module:
/// `macro_rules!` and `proc_macro!` are erased before the strict vanilla
/// compiler is invoked.
#[must_use]
pub fn recover_macro_definitions(source: &SourceFile) -> Vec<RecoveredMacroDefinition> {
    let Ok(lexed) = Lexer::new(source.id, source.bytes()).lex_recovering() else {
        return Vec::new();
    };
    let mut definitions = recover_macro_definitions_from_tokens(&lexed.tokens);
    for definition in &mut definitions {
        // Object-like defines historically expose the complete source line;
        // restore that richer span in the source-backed API.  The token-only
        // authority API below cannot infer line endings without raw bytes.
        if source
            .bytes()
            .get(definition.declaration_span.start..)
            .is_some_and(|tail| tail.starts_with(b"#define") || tail.starts_with(b"# define"))
        {
            let end = source
                .bytes()
                .get(definition.declaration_span.start..)
                .and_then(|tail| tail.iter().position(|byte| *byte == b'\n'))
                .map_or(source.len(), |length| {
                    definition.declaration_span.start.saturating_add(length)
                });
            definition.declaration_span.end = end;
        }
    }
    definitions
}

/// Recovers macro declarations from the existing token stream.
///
/// Unlike [`recover_macro_definitions`], this does not lex a source a second
/// time. It is used by the extension semantic index after include expansion,
/// where token spans already identify the physical file that authored each
/// declaration.
#[must_use]
pub fn recover_macro_definitions_from_tokens(tokens: &[Token]) -> Vec<RecoveredMacroDefinition> {
    let mut output = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        let (name, namespace, declaration_end) =
            if matches!(token.kind, TokenKind::Keyword(Keyword::Define)) {
                let Some(name) = tokens.get(index.saturating_add(1)) else {
                    continue;
                };
                // A flattened token stream intentionally does not carry raw
                // line bytes.  The source-backed wrapper above retains the
                // historical full-line span; the authority API uses the
                // exact declaration-name boundary when no bytes are
                // available.
                (name, None, name.span.end)
            } else if token.kind == TokenKind::Identifier
                && token.text == "macro_rules"
                && tokens
                    .get(index.saturating_add(1))
                    .is_some_and(|next| next.kind == TokenKind::BooleanNot)
            {
                let Some(name) = tokens.get(index.saturating_add(2)) else {
                    continue;
                };
                (
                    name,
                    None,
                    declaration_group_end(tokens, index.saturating_add(3)).unwrap_or(name.span.end),
                )
            } else if token.kind == TokenKind::Identifier
                && token.text == "proc_macro"
                && tokens
                    .get(index.saturating_add(1))
                    .is_some_and(|next| next.kind == TokenKind::BooleanNot)
            {
                let mut segments = Vec::new();
                let mut cursor = index.saturating_add(2);
                while let Some(segment) = tokens
                    .get(cursor)
                    .filter(|segment| segment.kind == TokenKind::Identifier)
                {
                    segments.push(segment);
                    if matches!(
                        (tokens.get(cursor + 1), tokens.get(cursor + 2)),
                        (Some(first), Some(second))
                            if first.kind == TokenKind::Colon
                                && second.kind == TokenKind::Colon
                    ) {
                        cursor = cursor.saturating_add(3);
                    } else {
                        break;
                    }
                }
                let Some(name) = segments.last().copied() else {
                    continue;
                };
                let namespace = (segments.len() > 1).then(|| {
                    segments
                        .get(..segments.len().saturating_sub(1))
                        .unwrap_or_default()
                        .iter()
                        .map(|segment| segment.text.as_str())
                        .collect::<Vec<_>>()
                        .join("::")
                });
                (
                    name,
                    namespace,
                    declaration_group_end(tokens, cursor.saturating_add(1))
                        .unwrap_or(name.span.end),
                )
            } else {
                continue;
            };
        if name.kind != TokenKind::Identifier {
            continue;
        }
        output.push(RecoveredMacroDefinition {
            name: name.text.clone(),
            namespace,
            span: name.span,
            declaration_span: Span::new(token.span.source_id, token.span.start, declaration_end),
        });
    }
    output
}

fn declaration_group_end(tokens: &[Token], start: usize) -> Option<usize> {
    let left = tokens
        .iter()
        .enumerate()
        .skip(start)
        .find(|(_, token)| token.kind == TokenKind::LeftBrace)?
        .0;
    let mut depth = 0_usize;
    for token in tokens.iter().skip(left) {
        match token.kind {
            TokenKind::LeftBrace => depth = depth.saturating_add(1),
            TokenKind::RightBrace => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(token.span.end);
                }
            }
            TokenKind::Eof => break,
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compiler::SourceId;

    #[test]
    fn recovers_defines_and_extended_macros_in_language() {
        let source = SourceFile::new(
            SourceId::new(0),
            "macros.nss",
            b"#define VALUE 1\nmacro_rules! make { () => {} }\nproc_macro! tools::emit { }"
                .to_vec(),
        );
        let definitions = recover_macro_definitions(&source);
        assert_eq!(
            definitions
                .iter()
                .map(|definition| (definition.namespace.as_deref(), definition.name.as_str()))
                .collect::<Vec<_>>(),
            vec![(None, "VALUE"), (None, "make"), (Some("tools"), "emit")]
        );
    }
}
