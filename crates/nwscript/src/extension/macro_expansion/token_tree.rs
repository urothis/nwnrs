use super::*;

/// A namespaced bang-macro path such as `nwnrs::event`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MacroPath {
    pub(super) segments: Vec<String>,
}

impl MacroPath {
    /// Creates a path from one or more identifier segments.
    ///
    /// # Errors
    ///
    /// Fails when the path is empty or contains an invalid NWScript identifier.
    pub fn new(
        segments: impl IntoIterator<Item = impl Into<String>>,
    ) -> Result<Self, MacroExpansionError> {
        let segments = segments.into_iter().map(Into::into).collect::<Vec<_>>();
        if segments.is_empty() {
            return Err(MacroExpansionError::without_span(
                "macro path requires at least one segment",
            ));
        }
        if let Some(segment) = segments.iter().find(|segment| !valid_identifier(segment)) {
            return Err(MacroExpansionError::without_span(format!(
                "invalid macro path segment {segment:?}"
            )));
        }
        Ok(Self {
            segments,
        })
    }

    /// Parses a `::`-separated macro path.
    ///
    /// # Errors
    ///
    /// Fails when any segment is absent or invalid.
    pub fn parse(path: &str) -> Result<Self, MacroExpansionError> {
        Self::new(path.split("::"))
    }

    /// Returns the path segments.
    #[must_use]
    pub fn segments(&self) -> &[String] {
        &self.segments
    }
}

impl fmt::Display for MacroPath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.segments.join("::"))
    }
}

/// Parsed `path!(...)`, `path![...]`, or `path!{...}` invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacroInvocation {
    /// Macro path.
    pub path:      MacroPath,
    /// Invocation delimiter.
    pub delimiter: NwDelimiter,
    /// Unexpanded input tokens inside the invocation delimiter.
    pub input:     NwTokenStream,
    /// Span covering the path, bang, and argument group.
    pub span:      Span,
}

/// Output from one bang-macro implementation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacroOutput {
    /// Replacement tokens.
    pub tokens:             NwTokenStream,
    /// Whether macro calls in the replacement should be recursively expanded.
    pub recursively_expand: bool,
}

impl MacroOutput {
    /// Creates recursively expanded replacement output.
    #[must_use]
    pub fn expanded(tokens: NwTokenStream) -> Self {
        Self {
            tokens,
            recursively_expand: true,
        }
    }

    /// Creates opaque replacement output whose nested macro invocations remain
    /// untouched.
    #[must_use]
    pub fn opaque(tokens: NwTokenStream) -> Self {
        Self {
            tokens,
            recursively_expand: false,
        }
    }
}

pub(super) fn valid_identifier(value: &str) -> bool {
    let mut bytes = value.bytes();
    bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}
