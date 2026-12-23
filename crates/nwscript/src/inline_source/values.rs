use std::fmt;

use nwtypes::encoding::{decode_legacy, encode_legacy};

use super::{
    NW_SCRIPT_ENCODING, NwDocBuilder, NwScriptBuilder, NwScriptSource, ToNwDoc, ToNwTokens,
    signed_numeric_stream,
};
use crate::{Keyword, NwTokenStream, NwTokenTree, SourceId, Span, Token, TokenKind};

/// A value-construction failure for validated inline-source values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NwValueError {
    kind:    &'static str,
    message: String,
}

impl NwValueError {
    pub(super) fn new(kind: &'static str, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    /// Returns the kind of value that failed validation.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        self.kind
    }

    /// Returns the validation message.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for NwValueError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.kind, self.message)
    }
}

impl std::error::Error for NwValueError {}

/// A validated NWScript identifier.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NwIdent(String);

impl NwIdent {
    /// Validates and constructs an NWScript identifier.
    ///
    /// Keywords are rejected because they are lexed as keyword tokens rather
    /// than identifiers in identifier positions.
    pub fn new(value: impl Into<String>) -> Result<Self, NwValueError> {
        let value = value.into();
        if !valid_identifier(&value) {
            return Err(NwValueError::new(
                "NWScript identifier",
                format!("{value:?} is not a valid non-keyword identifier"),
            ));
        }
        Ok(Self(value))
    }

    /// Returns the identifier text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consumes the identifier and returns its text.
    #[must_use]
    pub fn into_string(self) -> String {
        self.0
    }
}

impl AsRef<str> for NwIdent {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for NwIdent {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl ToNwTokens for NwIdent {
    fn to_nw_tokens(&self, output: &mut NwScriptBuilder) {
        output.append_token_stream(&single_token_stream(TokenKind::Identifier, self.as_str()));
    }
}

impl ToNwDoc for NwIdent {
    fn to_nw_doc(&self, output: &mut NwDocBuilder) {
        output.__push_bytes(self.as_str().as_bytes());
    }
}

/// A validated NWScript string literal.
///
/// The payload is retained as exact Windows-1252 bytes. Rendering escapes
/// non-ASCII and control bytes as `\\xNN`, matching the compiler token renderer
/// and avoiding an accidental UTF-8 conversion.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NwStringLiteral(Vec<u8>);

impl NwStringLiteral {
    /// Encodes text as a Windows-1252 string payload.
    pub fn new(value: impl AsRef<str>) -> Result<Self, NwValueError> {
        let bytes = encode_legacy(NW_SCRIPT_ENCODING, value.as_ref()).map_err(|error| {
            NwValueError::new(
                "NWScript string literal",
                format!("text is not representable as Windows-1252: {error}"),
            )
        })?;
        Ok(Self(bytes))
    }

    /// Validates and constructs a literal from exact payload bytes.
    pub fn from_bytes(value: impl Into<Vec<u8>>) -> Result<Self, NwValueError> {
        let bytes = value.into();
        if bytes
            .iter()
            .any(|byte| !NW_SCRIPT_ENCODING.is_defined_byte(*byte))
        {
            return Err(NwValueError::new(
                "NWScript string literal",
                "payload contains undefined Windows-1252 byte(s)",
            ));
        }
        Ok(Self(bytes))
    }

    /// Returns the exact unescaped payload bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// Returns a display string decoded as Windows-1252.
    #[must_use]
    pub fn display_text(&self) -> String {
        decode_legacy(NW_SCRIPT_ENCODING, &self.0).unwrap_or_default()
    }

    /// Consumes the literal and returns the exact payload bytes.
    #[must_use]
    pub fn into_bytes(self) -> Vec<u8> {
        self.0
    }

    /// Returns the canonical source-literal bytes.
    #[must_use]
    pub fn source_bytes(&self) -> Vec<u8> {
        render_string_payload(&self.0)
    }
}

impl fmt::Display for NwStringLiteral {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.source_bytes() {
            formatter.write_str(&char::from(byte).to_string())?;
        }
        Ok(())
    }
}

impl ToNwTokens for NwStringLiteral {
    fn to_nw_tokens(&self, output: &mut NwScriptBuilder) {
        let text = self
            .0
            .iter()
            .map(|byte| char::from(*byte))
            .collect::<String>();
        output.append_token_stream(&single_token_stream(TokenKind::String, text));
    }
}

impl ToNwDoc for NwStringLiteral {
    fn to_nw_doc(&self, output: &mut NwDocBuilder) {
        // Documentation is byte-first as well.  Encoding the decoded display
        // string as UTF-8 would turn (for example) `é` into two bytes and
        // violate the facade's Windows-1252 output contract.
        output.__push_bytes(self.as_bytes());
    }
}

/// A validated finite NWScript floating-point literal.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NwFloatLiteral(String);

impl NwFloatLiteral {
    /// Constructs a literal from a finite floating-point value.
    pub fn new(value: f64) -> Result<Self, NwValueError> {
        if !value.is_finite() {
            return Err(NwValueError::new(
                "NWScript float literal",
                "value must be finite",
            ));
        }
        ensure_f32_representable(value)?;
        let mut text = value.to_string();
        if !looks_like_float(&text) {
            text.push_str(".0");
        }
        Self::from_literal(text)
    }

    /// Validates a textual floating-point literal.
    pub fn from_literal(value: impl Into<String>) -> Result<Self, NwValueError> {
        let value = value.into();
        if value.is_empty() || !value.is_ascii() {
            return Err(NwValueError::new(
                "NWScript float literal",
                format!("{value:?} is not a finite ASCII floating-point literal"),
            ));
        }
        let Ok(parsed) = value.parse::<f64>() else {
            return Err(NwValueError::new(
                "NWScript float literal",
                format!("{value:?} is not a finite ASCII floating-point literal"),
            ));
        };
        if !parsed.is_finite() {
            return Err(NwValueError::new(
                "NWScript float literal",
                format!("{value:?} is not a finite ASCII floating-point literal"),
            ));
        }
        if !looks_like_float(&value) {
            return Err(NwValueError::new(
                "NWScript float literal",
                format!("{value:?} must contain a decimal point or exponent"),
            ));
        }
        ensure_f32_representable(parsed)?;
        Ok(Self(value))
    }

    /// Returns the canonical literal text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for NwFloatLiteral {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl ToNwTokens for NwFloatLiteral {
    fn to_nw_tokens(&self, output: &mut NwScriptBuilder) {
        output.append_token_stream(&signed_numeric_stream(TokenKind::Float, self.as_str()));
    }
}

impl ToNwDoc for NwFloatLiteral {
    fn to_nw_doc(&self, output: &mut NwDocBuilder) {
        output.__push_bytes(self.as_str().as_bytes());
    }
}

/// Validated Windows-1252 prose for generated documentation.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NwDocText {
    text:  String,
    bytes: Vec<u8>,
}

impl NwDocText {
    /// Encodes documentation text as Windows-1252.
    pub fn new(value: impl AsRef<str>) -> Result<Self, NwValueError> {
        let text = value.as_ref().to_owned();
        let bytes = encode_legacy(NW_SCRIPT_ENCODING, &text).map_err(|error| {
            NwValueError::new(
                "NWScript documentation text",
                format!("text is not representable as Windows-1252: {error}"),
            )
        })?;
        Ok(Self {
            text,
            bytes,
        })
    }

    /// Constructs documentation text from exact Windows-1252 bytes.
    pub fn from_bytes(value: impl Into<Vec<u8>>) -> Result<Self, NwValueError> {
        let bytes = value.into();
        let text = decode_legacy(NW_SCRIPT_ENCODING, &bytes).map_err(|error| {
            NwValueError::new(
                "NWScript documentation text",
                format!("bytes are not defined Windows-1252: {error}"),
            )
        })?;
        Ok(Self {
            text,
            bytes,
        })
    }

    /// Returns the validated prose as exact Windows-1252 bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Returns the decoded prose text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Consumes the value and returns its exact prose bytes.
    #[must_use]
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }

    /// Renders the prose as one or more `///` lines.
    #[must_use]
    pub fn to_source(&self) -> NwScriptSource {
        NwScriptSource::__from_parts(super::render_doc_lines(&self.bytes), NwTokenStream::new())
    }
}

impl fmt::Display for NwDocText {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl ToNwTokens for NwDocText {
    fn to_nw_tokens(&self, output: &mut NwScriptBuilder) {
        output.push_source(&self.to_source());
    }
}

impl ToNwDoc for NwDocText {
    fn to_nw_doc(&self, output: &mut NwDocBuilder) {
        output.push_text(self);
    }
}

/// A non-empty owned sequence used by `+` repetition.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NwNonEmpty<T> {
    values: Vec<T>,
}

impl<T> NwNonEmpty<T> {
    /// Constructs a non-empty sequence from one value.
    #[must_use]
    pub fn new(value: T) -> Self {
        Self {
            values: vec![value],
        }
    }

    /// Constructs a non-empty sequence from a vector.
    ///
    /// # Errors
    ///
    /// Returns the empty vector unchanged when no first value exists.
    pub fn try_from(values: Vec<T>) -> Result<Self, NwValueError> {
        if values.is_empty() {
            return Err(NwValueError::new(
                "NWScript non-empty repetition",
                "`+` repetition requires at least one value",
            ));
        }
        Ok(Self {
            values,
        })
    }

    /// Returns the number of values.
    #[must_use]
    pub fn len(&self) -> usize {
        self.values.len()
    }

    /// Checks whether the sequence is empty. This is always `false`.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        false
    }

    /// Returns the sequence as a slice.
    #[must_use]
    pub fn as_slice(&self) -> &[T] {
        &self.values
    }

    /// Returns an iterator over borrowed values.
    pub fn iter(&self) -> std::slice::Iter<'_, T> {
        self.values.iter()
    }

    /// Consumes the sequence and returns its values.
    #[must_use]
    pub fn into_vec(self) -> Vec<T> {
        self.values
    }
}

impl<'a, T> IntoIterator for &'a NwNonEmpty<T> {
    type IntoIter = std::slice::Iter<'a, T>;
    type Item = &'a T;

    fn into_iter(self) -> Self::IntoIter {
        self.values.iter()
    }
}

impl<T> TryFrom<Vec<T>> for NwNonEmpty<T> {
    type Error = NwValueError;

    fn try_from(values: Vec<T>) -> Result<Self, Self::Error> {
        Self::try_from(values)
    }
}

fn valid_identifier(value: &str) -> bool {
    let mut bytes = value.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return false;
    }
    if !bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_') {
        return false;
    }
    Keyword::from_lexeme(value).is_none()
}

fn looks_like_float(value: &str) -> bool {
    value.contains('.') || value.contains('e') || value.contains('E')
}

fn ensure_f32_representable(value: f64) -> Result<(), NwValueError> {
    #[allow(clippy::cast_possible_truncation)]
    let narrowed = value as f32;
    if !narrowed.is_finite() {
        return Err(NwValueError::new(
            "NWScript float literal",
            format!("{value:?} overflows NWScript's finite f32 range"),
        ));
    }
    if value != 0.0 && narrowed == 0.0 {
        return Err(NwValueError::new(
            "NWScript float literal",
            format!("{value:?} underflows NWScript's non-zero f32 range"),
        ));
    }
    Ok(())
}

fn single_token_stream(kind: TokenKind, text: impl Into<String>) -> NwTokenStream {
    let text = text.into();
    let span = Span::new(SourceId::new(0), 0, text.len());
    NwTokenStream::from_trees(vec![NwTokenTree::Token(Token::new(kind, span, text))])
}

fn render_string_payload(bytes: &[u8]) -> Vec<u8> {
    let mut output = Vec::with_capacity(bytes.len().saturating_add(2));
    output.push(b'"');
    for byte in bytes {
        match *byte {
            b'\n' => output.extend_from_slice(b"\\n"),
            b'\\' => output.extend_from_slice(b"\\\\"),
            b'"' => output.extend_from_slice(b"\\\""),
            byte if byte.is_ascii_control() || !byte.is_ascii() => {
                output.extend_from_slice(format!("\\x{byte:02x}").as_bytes());
            }
            byte => output.push(byte),
        }
    }
    output.push(b'"');
    output
}
