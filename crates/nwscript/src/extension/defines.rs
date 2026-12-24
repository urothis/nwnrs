//! Extension-owned object-like `#define` expansion.
//!
//! Ordinary source defines are not part of vanilla NWScript. This pass runs
//! after native include traversal and removes them before the strict compiler
//! sees the lowered token stream.

use std::collections::HashMap;

use crate::{
    CancellationToken,
    compiler::{
        IncludeError, IncludedSource, Keyword, SourceBundle, SourceError, SourceFile, Token,
        TokenKind,
    },
};

#[derive(Clone)]
struct ObjectDefine {
    name:        String,
    replacement: Vec<Token>,
}

pub(super) fn expand_object_defines(
    bundle: &SourceBundle,
    included: IncludedSource,
    cancellation: Option<&CancellationToken>,
) -> Result<Vec<Token>, IncludeError> {
    let expander = DefineExpander {
        bundle,
        definitions: HashMap::new(),
        output: Vec::new(),
        cancellation,
    };
    expander.expand(included.tokens)
}

struct DefineExpander<'a> {
    bundle:       &'a SourceBundle,
    definitions:  HashMap<String, ObjectDefine>,
    output:       Vec<Token>,
    cancellation: Option<&'a CancellationToken>,
}

impl DefineExpander<'_> {
    fn expand(mut self, tokens: Vec<Token>) -> Result<Vec<Token>, IncludeError> {
        let mut cursor = 0;
        while cursor < tokens.len() {
            self.check_cancellation()?;
            let Some(token) = tokens.get(cursor) else {
                break;
            };
            if token.kind == TokenKind::Eof {
                self.output.push(token.clone());
                break;
            }

            let Some(source) = self.bundle.source_map.get(token.span.source_id) else {
                return Err(SourceError::file_not_found(token.span.source_id.to_string()).into());
            };
            let line = token_line(source, token).ok_or_else(|| {
                SourceError::resource_limit(&source.name, "could not resolve a define token line")
            })?;
            let line_end = next_line_index(source, &tokens, cursor, line);

            if token.kind == TokenKind::Keyword(Keyword::Define) {
                self.capture(tokens.get(cursor..line_end).unwrap_or_default());
            } else {
                for token in tokens.get(cursor..line_end).unwrap_or_default() {
                    self.expand_token(token, &mut Vec::new())?;
                }
            }
            cursor = line_end;
        }
        self.check_cancellation()?;
        Ok(self.output)
    }

    fn capture(&mut self, line: &[Token]) {
        let Some(name) = line
            .get(1)
            .filter(|token| token.kind == TokenKind::Identifier)
        else {
            return;
        };
        let definition = ObjectDefine {
            name:        name.text.clone(),
            replacement: line.iter().skip(2).cloned().collect(),
        };
        self.definitions.insert(definition.name.clone(), definition);
    }

    fn expand_token(
        &mut self,
        token: &Token,
        active: &mut Vec<String>,
    ) -> Result<(), IncludeError> {
        self.check_cancellation()?;
        if token.kind == TokenKind::Identifier
            && let Some(definition) = self.definitions.get(&token.text).cloned()
            && !active.contains(&definition.name)
        {
            active.push(definition.name);
            for replacement in definition.replacement {
                let rewritten = Token::new(replacement.kind, token.span, replacement.text);
                self.expand_token(&rewritten, active)?;
            }
            active.pop();
            return Ok(());
        }

        if self.output.len() >= self.bundle.resource_limits.max_tokens {
            let source_name = self
                .bundle
                .source_map
                .get(token.span.source_id)
                .map_or_else(
                    || token.span.source_id.to_string(),
                    |source| source.name.clone(),
                );
            return Err(SourceError::resource_limit(
                source_name,
                format!(
                    "extension token stream exceeded configured maximum of {} tokens",
                    self.bundle.resource_limits.max_tokens
                ),
            )
            .into());
        }
        self.output.push(token.clone());
        Ok(())
    }

    fn check_cancellation(&self) -> Result<(), IncludeError> {
        self.cancellation
            .map_or(Ok(()), CancellationToken::check)
            .map_err(IncludeError::from)
    }
}

fn token_line(source: &SourceFile, token: &Token) -> Option<usize> {
    (source.id == token.span.source_id)
        .then(|| {
            source
                .location(token.span.start)
                .map(|location| location.line)
        })
        .flatten()
}

fn next_line_index(source: &SourceFile, tokens: &[Token], start: usize, line: usize) -> usize {
    let mut cursor = start;
    while let Some(token) = tokens.get(cursor) {
        if token.kind == TokenKind::Eof || token_line(source, token) != Some(line) {
            break;
        }
        cursor += 1;
    }
    cursor
}

#[cfg(test)]
mod tests {
    use super::expand_object_defines;
    use crate::compiler::{
        InMemoryScriptResolver, SourceLoadOptions, TokenKind, include_source_bundle,
        load_source_bundle,
    };

    #[test]
    fn expands_defines_in_native_include_order() {
        let mut resolver = InMemoryScriptResolver::new();
        resolver.insert_source("root", "#define VALUE 7\n#include \"util\"\nint x = VALUE;");
        resolver.insert_source("util", "#define PLUS +\nint y = VALUE PLUS 1;");
        let bundle = load_source_bundle(&resolver, "root", SourceLoadOptions::default())
            .expect("load bundle");
        let included = include_source_bundle(&bundle).expect("native includes");
        let tokens = expand_object_defines(&bundle, included, None).expect("expand defines");
        let values = tokens
            .iter()
            .filter(|token| token.kind != TokenKind::Eof)
            .map(|token| token.text.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            values,
            [
                "int", "y", "=", "7", "+", "1", ";", "int", "x", "=", "7", ";"
            ]
        );
    }
}
