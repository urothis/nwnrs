use std::{collections::HashSet, error::Error, fmt};

use crate::{
    CancellationToken, Cancelled, Keyword, LexerError, ScriptResolver, SourceError, SourceFile,
    SourceId, SourceLoadOptions, SourceMap, Token, TokenKind,
    lex_source_with_limits_and_cancellation,
};

/// Include relationship discovered while traversing source files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncludeEdge {
    /// Including file.
    pub from:         SourceId,
    /// Included file.
    pub to:           SourceId,
    /// Include string as it appeared in the source file.
    pub include_name: String,
}

/// Loaded root script plus all transitively discovered include files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceBundle {
    /// All loaded source files.
    pub source_map:      SourceMap,
    /// The root script file requested by the caller.
    pub root_id:         SourceId,
    /// Source ids in first-load order.
    pub source_order:    Vec<SourceId>,
    /// Include relationships observed during scanning.
    pub include_edges:   Vec<IncludeEdge>,
    /// Resource policy used while loading and processing this bundle.
    pub resource_limits: crate::CompilerResourceLimits,
}

/// Token stream after native `#include` traversal.
///
/// Unlike a C-style preprocessor, the vanilla NWScript compiler does not
/// expand ordinary source `#define` directives. Those directives remain in
/// this token stream and are rejected by the ordinary parser. The language
/// extension frontend owns any object-like macro expansion and must lower it
/// before invoking this backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncludedSource {
    /// Tokens after native include traversal, including a final EOF token.
    pub tokens: Vec<Token>,
}

/// Errors while scanning include directives across multiple files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IncludeError {
    /// The caller cancelled include processing.
    Cancelled(Cancelled),
    /// Source resolution or load failure.
    Source(SourceError),
    /// Lexing failure while scanning include directives.
    Lex(LexerError),
}

impl fmt::Display for IncludeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled(error) => error.fmt(f),
            Self::Source(error) => error.fmt(f),
            Self::Lex(error) => error.fmt(f),
        }
    }
}

impl Error for IncludeError {}

impl From<SourceError> for IncludeError {
    fn from(value: SourceError) -> Self {
        match value {
            SourceError::Cancelled => Self::Cancelled(Cancelled),
            other => Self::Source(other),
        }
    }
}

impl From<Cancelled> for IncludeError {
    fn from(value: Cancelled) -> Self {
        Self::Cancelled(value)
    }
}

impl From<LexerError> for IncludeError {
    fn from(value: LexerError) -> Self {
        Self::Lex(value)
    }
}

/// Loads a root script and recursively discovers its `#include` dependencies.
///
/// # Errors
///
/// Returns [`IncludeError`] if any script cannot be resolved or loaded.
pub fn load_source_bundle<R: ScriptResolver + ?Sized>(
    resolver: &R,
    root_name: &str,
    options: SourceLoadOptions,
) -> Result<SourceBundle, IncludeError> {
    options
        .resource_limits
        .validate()
        .map_err(|message| SourceError::resource_limit(root_name, message))?;
    let mut loader = SourceBundleLoader::new(resolver, options, None);
    let root_id = loader.load_script(root_name)?;
    Ok(SourceBundle {
        source_map: loader.source_map,
        root_id,
        source_order: loader.source_order,
        include_edges: loader.include_edges,
        resource_limits: options.resource_limits,
    })
}

/// Loads a root script and its include graph with cooperative cancellation.
///
/// # Errors
///
/// Returns [`IncludeError`] for source failures or after cancellation is
/// requested.
pub fn load_source_bundle_with_cancellation<R: ScriptResolver + ?Sized>(
    resolver: &R,
    root_name: &str,
    options: SourceLoadOptions,
    cancellation: &CancellationToken,
) -> Result<SourceBundle, IncludeError> {
    options
        .resource_limits
        .validate()
        .map_err(|message| SourceError::resource_limit(root_name, message))?;
    let mut loader = SourceBundleLoader::new(resolver, options, Some(cancellation));
    let root_id = loader.load_script(root_name)?;
    Ok(SourceBundle {
        source_map: loader.source_map,
        root_id,
        source_order: loader.source_order,
        include_edges: loader.include_edges,
        resource_limits: options.resource_limits,
    })
}

/// Applies native `#include` traversal to one already-loaded source bundle.
///
/// # Errors
///
/// Returns [`IncludeError`] if include resolution fails.
pub fn include_source_bundle(bundle: &SourceBundle) -> Result<IncludedSource, IncludeError> {
    let mut includes = BundleIncludes::new(bundle, None);
    includes.expand_source(bundle.root_id)?;
    includes.finish(bundle.root_id)
}

/// Applies native `#include` traversal with cooperative cancellation.
///
/// # Errors
///
/// Returns [`IncludeError`] for ordinary include failures or cancellation.
pub fn include_source_bundle_with_cancellation(
    bundle: &SourceBundle,
    cancellation: &CancellationToken,
) -> Result<IncludedSource, IncludeError> {
    cancellation.check()?;
    let mut includes = BundleIncludes::new(bundle, Some(cancellation));
    includes.expand_source(bundle.root_id)?;
    let included = includes.finish(bundle.root_id)?;
    cancellation.check()?;
    Ok(included)
}

struct SourceBundleLoader<'a, R: ScriptResolver + ?Sized> {
    resolver:      &'a R,
    options:       SourceLoadOptions,
    source_map:    SourceMap,
    source_order:  Vec<SourceId>,
    include_edges: Vec<IncludeEdge>,
    active_stack:  Vec<String>,
    cancellation:  Option<&'a CancellationToken>,
    total_bytes:   usize,
}

impl<'a, R: ScriptResolver + ?Sized> SourceBundleLoader<'a, R> {
    fn new(
        resolver: &'a R,
        options: SourceLoadOptions,
        cancellation: Option<&'a CancellationToken>,
    ) -> Self {
        Self {
            resolver,
            options,
            source_map: SourceMap::new(),
            source_order: Vec::new(),
            include_edges: Vec::new(),
            active_stack: Vec::new(),
            cancellation,
            total_bytes: 0,
        }
    }

    fn load_script(&mut self, script_name: &str) -> Result<SourceId, IncludeError> {
        if let Some(cancellation) = self.cancellation {
            cancellation.check()?;
        }
        let normalized = script_name.to_ascii_lowercase();
        if self.active_stack.contains(&normalized) {
            return Err(SourceError::include_recursive(script_name).into());
        }
        if let Some(source) = self.source_map.get_by_name(script_name) {
            return Ok(source.id);
        }
        if self.source_map.len() >= crate::MAX_SOURCE_FILES {
            return Err(SourceError::too_many_source_files(script_name).into());
        }
        if self.active_stack.len() >= self.options.max_include_depth {
            return Err(SourceError::include_too_many_levels(
                script_name,
                self.options.max_include_depth,
            )
            .into());
        }

        let uncancelled = CancellationToken::new();
        let cancellation = self.cancellation.unwrap_or(&uncancelled);
        let resolved = self.resolver.resolve_script_bytes_with_cancellation(
            script_name,
            self.options.res_type,
            self.options.resource_limits.max_source_file_bytes,
            cancellation,
        )?;
        let contents = resolved
            .filter(|bytes| !bytes.is_empty())
            .ok_or_else(|| SourceError::file_not_found(script_name))?;
        if contents.len() > self.options.resource_limits.max_source_file_bytes {
            return Err(SourceError::resource_limit(
                script_name,
                format!(
                    "source file contains {} bytes, exceeding configured maximum {}",
                    contents.len(),
                    self.options.resource_limits.max_source_file_bytes
                ),
            )
            .into());
        }
        self.total_bytes = self
            .total_bytes
            .checked_add(contents.len())
            .ok_or_else(|| {
                SourceError::resource_limit(script_name, "aggregate source byte count overflowed")
            })?;
        if self.total_bytes > self.options.resource_limits.max_total_source_bytes {
            return Err(SourceError::resource_limit(
                script_name,
                format!(
                    "source bundle contains {} bytes, exceeding configured maximum {}",
                    self.total_bytes, self.options.resource_limits.max_total_source_bytes
                ),
            )
            .into());
        }

        let source_id = self.source_map.next_id();
        let source_file = SourceFile::new(source_id, script_name, contents);
        let include_names = scan_include_names(
            &source_file,
            self.options.resource_limits,
            self.cancellation,
        )?;
        self.source_map.insert_file(source_file);
        self.source_order.push(source_id);
        self.active_stack.push(normalized);

        for include_name in include_names {
            if let Some(cancellation) = self.cancellation {
                cancellation.check()?;
            }
            let child_id = self.load_script(&include_name)?;
            self.include_edges.push(IncludeEdge {
                from: source_id,
                to: child_id,
                include_name,
            });
        }

        self.active_stack.pop();
        Ok(source_id)
    }
}

fn scan_include_names(
    source_file: &SourceFile,
    limits: crate::CompilerResourceLimits,
    cancellation: Option<&CancellationToken>,
) -> Result<Vec<String>, IncludeError> {
    let tokens = lex_source_with_limits_and_cancellation(source_file, limits, cancellation)
        .map_err(|error| map_lexer_error(error, cancellation))?;
    let mut includes = Vec::new();
    let mut index = 0;
    while index < tokens.len() {
        if tokens
            .get(index)
            .is_some_and(|token| token.kind == TokenKind::Keyword(Keyword::Include))
            && let Some(argument) = tokens.get(index + 1)
            && argument.kind == TokenKind::String
        {
            includes.push(argument.text.clone());
            index += 2;
            continue;
        }
        index += 1;
    }
    Ok(includes)
}

struct BundleIncludes<'a> {
    bundle:         &'a SourceBundle,
    expanded_files: HashSet<SourceId>,
    tokens:         Vec<Token>,
    cancellation:   Option<&'a CancellationToken>,
}

impl<'a> BundleIncludes<'a> {
    fn new(bundle: &'a SourceBundle, cancellation: Option<&'a CancellationToken>) -> Self {
        Self {
            bundle,
            expanded_files: HashSet::new(),
            tokens: Vec::new(),
            cancellation,
        }
    }

    fn finish(mut self, root_id: SourceId) -> Result<IncludedSource, IncludeError> {
        let root = self
            .bundle
            .source_map
            .get(root_id)
            .ok_or_else(|| SourceError::file_not_found("root"))?;
        self.tokens.push(Token::new(
            TokenKind::Eof,
            crate::Span::new(root_id, root.len(), root.len()),
            "",
        ));
        Ok(IncludedSource {
            tokens: self.tokens,
        })
    }

    fn expand_source(&mut self, source_id: SourceId) -> Result<(), IncludeError> {
        self.check_cancellation()?;
        if !self.expanded_files.insert(source_id) {
            return Ok(());
        }

        let source = self
            .bundle
            .source_map
            .get(source_id)
            .ok_or_else(|| SourceError::file_not_found(source_id.to_string()))?;
        let tokens = lex_source_with_limits_and_cancellation(
            source,
            self.bundle.resource_limits,
            self.cancellation,
        )
        .map_err(|error| map_lexer_error(error, self.cancellation))?;
        let mut index = 0;

        while index < tokens.len() {
            self.check_cancellation()?;
            let Some(token) = tokens.get(index) else {
                break;
            };
            if token.kind == TokenKind::Eof {
                break;
            }

            let line = token_line(source, token).ok_or_else(|| LexerError {
                code:    crate::CompilerErrorCode::UnknownStateInCompiler,
                span:    crate::Span::new(source.id, token.span.start, token.span.end),
                message: "failed to resolve token line during include processing".to_string(),
            })?;
            let line_end = next_line_index(source, &tokens, index, line);

            if token.kind == TokenKind::Keyword(Keyword::Include)
                && let Some(argument) = tokens.get(index + 1)
                && argument.kind == TokenKind::String
                && token_line(source, argument) == Some(line)
                && let Some(include) = self.bundle.source_map.get_by_name(&argument.text)
            {
                self.expand_source(include.id)?;
                index = line_end;
                continue;
            }

            for token in tokens.get(index..line_end).unwrap_or(&[]) {
                self.push_token(token)?;
            }
            index = line_end;
        }

        Ok(())
    }

    fn push_token(&mut self, token: &Token) -> Result<(), IncludeError> {
        self.check_cancellation()?;
        if self.tokens.len() >= self.bundle.resource_limits.max_tokens {
            return Err(SourceError::resource_limit(
                self.bundle
                    .source_map
                    .get(token.span.source_id)
                    .map_or_else(
                        || token.span.source_id.to_string(),
                        |source| source.name.clone(),
                    ),
                format!(
                    "included token stream exceeded configured maximum of {} tokens",
                    self.bundle.resource_limits.max_tokens
                ),
            )
            .into());
        }
        self.tokens.push(token.clone());
        Ok(())
    }

    fn check_cancellation(&self) -> Result<(), IncludeError> {
        self.cancellation
            .map_or(Ok(()), CancellationToken::check)
            .map_err(IncludeError::from)
    }
}

fn map_lexer_error(error: LexerError, cancellation: Option<&CancellationToken>) -> IncludeError {
    if cancellation.is_some_and(CancellationToken::is_cancelled) {
        IncludeError::Cancelled(Cancelled)
    } else {
        IncludeError::Lex(error)
    }
}

fn token_line(source: &SourceFile, token: &Token) -> Option<usize> {
    source
        .location(token.span.start)
        .map(|location| location.line)
}

fn next_line_index(source: &SourceFile, tokens: &[Token], start: usize, line: usize) -> usize {
    let mut index = start;
    while let Some(token) = tokens.get(index) {
        if token.kind == TokenKind::Eof {
            break;
        }
        if token_line(source, token) != Some(line) {
            break;
        }
        index += 1;
    }
    index
}

#[cfg(test)]
mod tests {
    use super::{include_source_bundle, load_source_bundle};
    use crate::{CompilerErrorCode, InMemoryScriptResolver, Keyword, SourceLoadOptions, TokenKind};

    #[test]
    fn ignores_duplicate_files_reached_through_transitive_includes()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut resolver = InMemoryScriptResolver::new();
        resolver.insert_source(
            "root",
            r#"#include "util"
#include "common"
#include "util"
void main() {}"#,
        );
        resolver.insert_source(
            "util",
            r#"#include "common"
int UTIL = 1;"#,
        );
        resolver.insert_source("common", "int COMMON = 2;");

        let bundle = load_source_bundle(&resolver, "root", SourceLoadOptions::default())?;
        let included = include_source_bundle(&bundle)?;

        assert_eq!(bundle.source_map.len(), 3);
        assert_eq!(bundle.include_edges.len(), 4);
        assert_eq!(
            included
                .tokens
                .iter()
                .filter(|token| token.text == "COMMON")
                .count(),
            1
        );
        Ok(())
    }

    #[test]
    fn treats_empty_source_as_file_not_found() {
        let mut resolver = InMemoryScriptResolver::new();
        resolver.insert_source("root", r#"#include "empty""#);
        resolver.insert_source("empty", "");

        let error = load_source_bundle(&resolver, "root", SourceLoadOptions::default()).err();
        let code = error.and_then(|error| match error {
            super::IncludeError::Source(source) => source.code(),
            super::IncludeError::Cancelled(_) | super::IncludeError::Lex(_) => None,
        });

        assert_eq!(code, Some(CompilerErrorCode::FileNotFound));
    }

    #[test]
    fn enforces_include_depth_limit() {
        let mut resolver = InMemoryScriptResolver::new();
        resolver.insert_source("root", r#"#include "a""#);
        resolver.insert_source("a", r#"#include "b""#);
        resolver.insert_source("b", r#"#include "c""#);
        resolver.insert_source("c", "void c() {}");

        let error = load_source_bundle(
            &resolver,
            "root",
            SourceLoadOptions {
                max_include_depth: 2,
                ..SourceLoadOptions::default()
            },
        )
        .err();
        let code = error.and_then(|error| match error {
            super::IncludeError::Source(source) => source.code(),
            super::IncludeError::Cancelled(_) | super::IncludeError::Lex(_) => None,
        });

        assert_eq!(code, Some(CompilerErrorCode::IncludeTooManyLevels));
    }

    #[test]
    fn resolver_matches_include_names_case_insensitively() {
        let mut resolver = InMemoryScriptResolver::new();
        resolver.insert_source("ROOT", r#"#include "Util""#);
        resolver.insert_source("util", "void util() {}");

        let bundle = load_source_bundle(&resolver, "root", SourceLoadOptions::default());
        let count = bundle.ok().map(|bundle| bundle.source_map.len());

        assert_eq!(count, Some(2));
    }

    #[test]
    fn rejects_recursive_includes_before_reusing_the_loaded_source() {
        let mut resolver = InMemoryScriptResolver::new();
        resolver.insert_source("root", r#"#include "root""#);

        let code = load_source_bundle(&resolver, "root", SourceLoadOptions::default())
            .err()
            .and_then(|error| match error {
                super::IncludeError::Source(source) => source.code(),
                super::IncludeError::Cancelled(_) | super::IncludeError::Lex(_) => None,
            });

        assert_eq!(code, Some(CompilerErrorCode::IncludeRecursive));
    }

    #[test]
    fn reuses_the_same_include_when_loaded_twice() -> Result<(), Box<dyn std::error::Error>> {
        let mut resolver = InMemoryScriptResolver::new();
        resolver.insert_source("root", "#include \"util\"\n#include \"UTIL\"");
        resolver.insert_source("util", "void helper() {}");

        let bundle = load_source_bundle(&resolver, "root", SourceLoadOptions::default())?;

        assert_eq!(bundle.source_map.len(), 2);
        assert_eq!(bundle.include_edges.len(), 2);
        assert_eq!(
            bundle.include_edges.first().map(|edge| edge.to),
            bundle.include_edges.last().map(|edge| edge.to)
        );
        Ok(())
    }

    #[test]
    fn ordinary_source_defines_are_retained_for_the_vanilla_parser()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut resolver = InMemoryScriptResolver::new();
        resolver.insert_source(
            "root",
            br#"#define VALUE 7
int value = VALUE;
"#,
        );

        let bundle = load_source_bundle(&resolver, "root", SourceLoadOptions::default())?;
        let included = include_source_bundle(&bundle)?;

        assert!(included.tokens.iter().any(|token| {
            token.kind == TokenKind::Keyword(Keyword::Define) && token.text == "#define"
        }));
        assert!(included.tokens.iter().any(|token| token.text == "VALUE"));
        Ok(())
    }
}
