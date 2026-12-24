//! Source text and coordinate conversion for the NWScript editor.
//!
//! NWScript is a byte-oriented language. The compiler consumes Windows-1252
//! bytes, Rowan stores UTF-8, and LSP clients address text in UTF-16 code
//! units. These are kept as three separate coordinate spaces; converting
//! through `str::len` is incorrect as soon as a source contains a non-ASCII
//! character.

use std::{fmt, ops::Range};

use encoding_rs::WINDOWS_1252;

/// Private-use scalars used for the five undefined Windows-1252 byte slots.
///
/// Mapping undefined bytes to a private-use scalar makes a lossless source view
/// possible while still giving Rowan a valid UTF-8 string. The mapping is the
/// same reversible convention used by the native resource text APIs.
pub const OPAQUE_BYTE_BASE: u32 = 0xe000;

/// An editor position. Lines and UTF-16 columns are zero based, matching the
/// LSP representation, but the type is protocol independent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct TextPosition {
    /// Zero-based line number.
    pub line:      u32,
    /// Zero-based UTF-16 code-unit column.
    pub utf16_col: u32,
}

impl TextPosition {
    /// Creates a zero-based line/UTF-16-column position.
    #[must_use]
    pub const fn new(line: u32, utf16_col: u32) -> Self {
        Self {
            line,
            utf16_col,
        }
    }
}

/// A half-open editor range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct TextRange {
    /// Start position.
    pub start: TextPosition,
    /// End position.
    pub end:   TextPosition,
}

impl TextRange {
    /// Creates a range from two positions.
    #[must_use]
    pub const fn new(start: TextPosition, end: TextPosition) -> Self {
        Self {
            start,
            end,
        }
    }
}

/// The kind of encoding problem found while reading or writing source text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EncodingDiagnosticKind {
    /// A byte has no defined Windows-1252 character mapping.
    UndefinedByte,
    /// An edited Unicode scalar cannot be represented by Windows-1252.
    UnrepresentableCharacter,
}

/// A source-encoding diagnostic with both the relevant coordinate and scalar
/// where one exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodingDiagnostic {
    /// Diagnostic category.
    pub kind:    EncodingDiagnosticKind,
    /// Byte offset for an input byte, or UTF-8 offset for edited text.
    pub offset:  usize,
    /// The offending byte or Unicode scalar.
    pub value:   u32,
    /// Human-readable description.
    pub message: String,
}

impl fmt::Display for EncodingDiagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at offset {}", self.message, self.offset)
    }
}

impl std::error::Error for EncodingDiagnostic {}

/// Error when edited Unicode text cannot be encoded as source bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodingError {
    /// All offending characters, in source order.
    pub diagnostics: Vec<EncodingDiagnostic>,
}

impl EncodingError {
    fn new(diagnostics: Vec<EncodingDiagnostic>) -> Self {
        Self {
            diagnostics,
        }
    }
}

impl fmt::Display for EncodingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(first) = self.diagnostics.first() {
            first.fmt(f)
        } else {
            f.write_str("source text cannot be represented as Windows-1252")
        }
    }
}

impl std::error::Error for EncodingError {}

/// Reversible source text with byte, UTF-8, and UTF-16 coordinate maps.
///
/// `text()` is the Rowan/editor view. `bytes()` is always the exact compiler
/// input for a source loaded from bytes. Undefined code-page bytes are
/// represented by private-use scalars, so a read followed by `to_bytes()` is
/// byte-for-byte stable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceText {
    bytes:            Vec<u8>,
    text:             String,
    /// UTF-8 boundary for every compiler byte, plus the end boundary.
    byte_to_utf8:     Vec<usize>,
    /// Compiler byte at or immediately before each UTF-8 boundary.
    utf8_to_byte:     Vec<usize>,
    /// UTF-8 offsets of logical line starts.
    line_starts_utf8: Vec<usize>,
    /// Compiler byte offsets of logical line starts.
    line_starts_byte: Vec<usize>,
    /// Encoding observations made while decoding the original bytes.
    diagnostics:      Vec<EncodingDiagnostic>,
}

impl SourceText {
    /// Decodes Windows-1252 bytes while retaining every byte.
    #[must_use]
    pub fn from_bytes(bytes: impl AsRef<[u8]>) -> Self {
        let bytes = bytes.as_ref();
        let mut text = String::new();
        let mut byte_to_utf8 = Vec::with_capacity(bytes.len() + 1);
        let mut diagnostics = Vec::new();

        for (offset, byte) in bytes.iter().copied().enumerate() {
            byte_to_utf8.push(text.len());
            if !is_defined_windows_1252_byte(byte) {
                let scalar = OPAQUE_BYTE_BASE + u32::from(byte);
                if let Some(character) = char::from_u32(scalar) {
                    text.push(character);
                    diagnostics.push(EncodingDiagnostic {
                        kind: EncodingDiagnosticKind::UndefinedByte,
                        offset,
                        value: u32::from(byte),
                        message: format!(
                            "byte 0x{byte:02x} is undefined in Windows-1252 and was preserved as \
                             an opaque character"
                        ),
                    });
                }
                continue;
            }
            // Decoding one byte at a time keeps the map exact even though a
            // decoded character may occupy multiple UTF-8 bytes.
            let input = [byte];
            let (decoded, _, had_errors) = WINDOWS_1252.decode(&input);
            if had_errors {
                let character =
                    char::from_u32(OPAQUE_BYTE_BASE + u32::from(byte)).unwrap_or('\u{fffd}');
                text.push(character);
                diagnostics.push(EncodingDiagnostic {
                    kind: EncodingDiagnosticKind::UndefinedByte,
                    offset,
                    value: u32::from(byte),
                    message: format!("byte 0x{byte:02x} could not be decoded as Windows-1252"),
                });
            } else {
                text.push_str(&decoded);
            }
        }
        byte_to_utf8.push(text.len());

        let (utf8_to_byte, line_starts_utf8, line_starts_byte) =
            build_reverse_and_line_maps(bytes, &text, &byte_to_utf8);
        Self {
            bytes: bytes.to_vec(),
            text,
            byte_to_utf8,
            utf8_to_byte,
            line_starts_utf8,
            line_starts_byte,
            diagnostics,
        }
    }

    /// Creates source text from edited Unicode text.
    ///
    /// # Errors
    ///
    /// Returns all unrepresentable-character diagnostics. The source is not
    /// silently replaced or lossy-encoded.
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(value: impl Into<String>) -> Result<Self, EncodingError> {
        let text = value.into();
        let (bytes, diagnostics) = encode_text(&text);
        if !diagnostics.is_empty() {
            return Err(EncodingError::new(diagnostics));
        }
        Ok(Self::from_bytes(bytes))
    }

    /// Creates an editor view from Unicode text and retains encoding
    /// diagnostics instead of failing. This is useful while a user is
    /// typing an unrepresentable character; code generation must still
    /// reject it.
    #[must_use]
    pub fn from_str_lossy(value: impl Into<String>) -> Self {
        let text = value.into();
        let (bytes, mut diagnostics) = encode_text(&text);
        let mut source = Self::from_bytes(bytes);
        diagnostics.extend(source.diagnostics.clone());
        source.text = text;
        source.diagnostics = diagnostics;
        // A lossy editor buffer gives every Unicode scalar one corresponding
        // compiler byte (an unrepresentable scalar is encoded as `?`).  This
        // keeps navigation useful while `to_bytes` continues to reject the
        // original text instead of allowing the lossy bytes into compilation.
        source.byte_to_utf8 = source
            .text
            .char_indices()
            .map(|(offset, _)| offset)
            .chain(std::iter::once(source.text.len()))
            .collect();
        source.bytes = source
            .text
            .chars()
            .map(|character| {
                let character_text = character.to_string();
                let (encoded, _, had_errors) = WINDOWS_1252.encode(&character_text);
                if had_errors || encoded.is_empty() {
                    b'?'
                } else {
                    encoded.first().copied().unwrap_or(b'?')
                }
            })
            .collect();
        let (utf8_to_byte, line_starts_utf8, line_starts_byte) =
            build_reverse_and_line_maps(&source.bytes, &source.text, &source.byte_to_utf8);
        source.utf8_to_byte = utf8_to_byte;
        source.line_starts_utf8 = line_starts_utf8;
        source.line_starts_byte = line_starts_byte;
        source
    }

    /// Returns the original/reversible compiler bytes.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Returns the decoded UTF-8 editor text.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Returns source length in compiler bytes.
    #[must_use]
    pub fn byte_len(&self) -> usize {
        self.bytes.len()
    }

    /// Returns source length in UTF-8 bytes.
    #[must_use]
    pub fn utf8_len(&self) -> usize {
        self.text.len()
    }

    /// Returns encoding observations generated while decoding/creating text.
    #[must_use]
    pub fn diagnostics(&self) -> &[EncodingDiagnostic] {
        &self.diagnostics
    }

    /// Encodes the current editor text exactly, or reports every invalid
    /// character. A source loaded from bytes is returned unchanged.
    pub fn to_bytes(&self) -> Result<Vec<u8>, EncodingError> {
        let (bytes, diagnostics) = encode_text(&self.text);
        if diagnostics.is_empty() {
            Ok(bytes)
        } else {
            Err(EncodingError::new(diagnostics))
        }
    }

    /// Maps a compiler byte offset to a UTF-8 offset.
    #[must_use]
    pub fn byte_to_utf8(&self, offset: usize) -> usize {
        let index = offset.min(self.bytes.len());
        self.byte_to_utf8
            .get(index)
            .copied()
            .unwrap_or_else(|| self.byte_to_utf8.last().copied().unwrap_or(0))
    }

    /// Maps a UTF-8 offset to the compiler byte containing that position.
    #[must_use]
    pub fn utf8_to_byte(&self, offset: usize) -> usize {
        let index = offset.min(self.text.len());
        self.utf8_to_byte
            .get(index)
            .copied()
            .unwrap_or_else(|| self.utf8_to_byte.last().copied().unwrap_or(0))
    }

    /// Maps a compiler byte range to a UTF-8 range.
    #[must_use]
    pub fn byte_range_to_utf8(&self, range: Range<usize>) -> Range<usize> {
        self.byte_to_utf8(range.start)..self.byte_to_utf8(range.end)
    }

    /// Maps a UTF-8 range to a compiler byte range.
    #[must_use]
    pub fn utf8_range_to_bytes(&self, range: Range<usize>) -> Range<usize> {
        self.utf8_to_byte(range.start)..self.utf8_to_byte(range.end)
    }

    /// Converts a compiler-byte offset to an LSP-style position.
    #[must_use]
    pub fn byte_to_position(&self, offset: usize) -> TextPosition {
        let offset = offset.min(self.bytes.len());
        let line = line_for_offset(&self.line_starts_byte, offset);
        let line_start = self.line_starts_utf8.get(line).copied().unwrap_or(0);
        let utf8_offset = self.byte_to_utf8(offset);
        let line_end = utf8_offset.min(self.text.len());
        let column = utf16_len(&self.text[line_start..line_end]);
        TextPosition::new(
            u32::try_from(line).unwrap_or(u32::MAX),
            u32::try_from(column).unwrap_or(u32::MAX),
        )
    }

    /// Converts an LSP-style position to the nearest compiler byte offset.
    /// Positions beyond a line or beyond EOF are clamped.
    #[must_use]
    pub fn position_to_byte(&self, position: TextPosition) -> usize {
        let line = (position.line as usize).min(self.line_starts_utf8.len().saturating_sub(1));
        let start_utf8 = self.line_starts_utf8.get(line).copied().unwrap_or(0);
        let start_byte = self.line_starts_byte.get(line).copied().unwrap_or(0);
        let end_utf8 = self
            .line_starts_utf8
            .get(line + 1)
            .copied()
            .unwrap_or(self.text.len());
        let target = position.utf16_col as usize;
        let mut column = 0usize;
        let mut utf8 = start_utf8;
        for character in self.text[start_utf8..end_utf8].chars() {
            if is_line_break(character) {
                break;
            }
            let width = character.len_utf16();
            if column.saturating_add(width) > target {
                break;
            }
            column += width;
            utf8 += character.len_utf8();
        }
        start_byte + self.utf8_to_byte(utf8).saturating_sub(start_byte)
    }

    /// Converts a compiler-byte range to an editor range.
    #[must_use]
    pub fn byte_range_to_position(&self, range: Range<usize>) -> TextRange {
        TextRange::new(
            self.byte_to_position(range.start),
            self.byte_to_position(range.end),
        )
    }

    /// Returns the compiler byte range for an editor range.
    #[must_use]
    pub fn position_range_to_bytes(&self, range: TextRange) -> Range<usize> {
        self.position_to_byte(range.start)..self.position_to_byte(range.end)
    }

    /// Returns the UTF-8 offset of each logical line start.
    #[must_use]
    pub fn line_starts_utf8(&self) -> &[usize] {
        &self.line_starts_utf8
    }
}

impl std::str::FromStr for SourceText {
    type Err = EncodingError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        SourceText::from_str(value.to_owned())
    }
}

/// Checks whether a byte is a defined Windows-1252 code-page slot.
#[must_use]
pub const fn is_defined_windows_1252_byte(byte: u8) -> bool {
    !matches!(byte, 0x81 | 0x8d | 0x8f | 0x90 | 0x9d)
}

/// Encodes edited Unicode text and reports all unrepresentable scalars.
fn encode_text(value: &str) -> (Vec<u8>, Vec<EncodingDiagnostic>) {
    let mut bytes = Vec::with_capacity(value.len());
    let mut diagnostics = Vec::new();
    for (offset, character) in value.char_indices() {
        let scalar = u32::from(character);
        if (OPAQUE_BYTE_BASE..=OPAQUE_BYTE_BASE + 0xff).contains(&scalar) {
            bytes.push(u8::try_from(scalar - OPAQUE_BYTE_BASE).unwrap_or_default());
            continue;
        }
        let character_text = character.to_string();
        let (encoded, _, had_errors) = WINDOWS_1252.encode(&character_text);
        if had_errors
            || encoded
                .iter()
                .any(|byte| !is_defined_windows_1252_byte(*byte))
        {
            diagnostics.push(EncodingDiagnostic {
                kind: EncodingDiagnosticKind::UnrepresentableCharacter,
                offset,
                value: scalar,
                message: format!("character U+{scalar:04X} cannot be represented as Windows-1252"),
            });
        } else {
            bytes.extend_from_slice(&encoded);
        }
    }
    (bytes, diagnostics)
}

fn build_reverse_and_line_maps(
    bytes: &[u8],
    text: &str,
    byte_to_utf8: &[usize],
) -> (Vec<usize>, Vec<usize>, Vec<usize>) {
    let mut utf8_to_byte = vec![0; text.len() + 1];
    for (byte, utf8) in byte_to_utf8.iter().copied().enumerate() {
        if let Some(slot) = utf8_to_byte.get_mut(utf8) {
            *slot = byte;
        }
    }
    let mut last = 0;
    for value in &mut utf8_to_byte {
        if *value < last {
            *value = last;
        }
        last = *value;
    }

    let mut line_starts_utf8 = vec![0];
    let mut line_starts_byte = vec![0];
    let mut chars = text.char_indices().peekable();
    while let Some((utf8_offset, character)) = chars.next() {
        let character_utf8_end = utf8_offset + character.len_utf8();
        let byte_offset = utf8_to_byte
            .get(character_utf8_end)
            .copied()
            .unwrap_or(bytes.len());
        if character == '\r' {
            if chars.peek().is_some_and(|(_, next)| *next == '\n') {
                // The newline is consumed on the next iteration, but only
                // one line start is recorded for CRLF.
                continue;
            }
            line_starts_utf8.push(character_utf8_end);
            line_starts_byte.push(byte_offset);
        } else if character == '\n' {
            let previous_was_cr = text[..utf8_offset].ends_with('\r');
            if !previous_was_cr {
                line_starts_utf8.push(character_utf8_end);
                line_starts_byte.push(byte_offset);
            } else {
                // CRLF's logical line begins after LF, not between CR and LF.
                line_starts_utf8.push(character_utf8_end);
                line_starts_byte.push(byte_offset);
            }
        }
    }
    // Keep the line-start tables aligned and ensure an empty source has a
    // useful line zero.
    if line_starts_utf8.is_empty() {
        line_starts_utf8.push(0);
        line_starts_byte.push(0);
    }
    (utf8_to_byte, line_starts_utf8, line_starts_byte)
}

fn line_for_offset(starts: &[usize], offset: usize) -> usize {
    starts
        .partition_point(|start| *start <= offset)
        .saturating_sub(1)
}

fn utf16_len(value: &str) -> usize {
    value.encode_utf16().count()
}

fn is_line_break(character: char) -> bool {
    matches!(character, '\r' | '\n')
}

#[cfg(test)]
mod tests {
    use super::{
        EncodingDiagnosticKind, OPAQUE_BYTE_BASE, SourceText, TextPosition,
        is_defined_windows_1252_byte,
    };

    #[test]
    fn every_byte_round_trips_through_editor_view() {
        let bytes: Vec<u8> = (0..=u8::MAX).collect();
        let source = SourceText::from_bytes(&bytes);
        assert_eq!(source.to_bytes().expect("lossless source"), bytes);
        assert_eq!(source.bytes(), bytes.as_slice());
        assert_eq!(source.diagnostics().len(), 5);
        for byte in [0x81_u8, 0x8d, 0x8f, 0x90, 0x9d] {
            assert!(
                source.text().contains(
                    &char::from_u32(OPAQUE_BYTE_BASE + u32::from(byte))
                        .unwrap()
                        .to_string()
                )
            );
        }
    }

    #[test]
    fn byte_utf8_and_utf16_coordinates_are_distinct() {
        let source = SourceText::from_bytes([b'a', 0x80, b'b']);
        assert_eq!(source.byte_to_utf8(0), 0);
        assert_eq!(source.byte_to_utf8(1), 1);
        assert_eq!(source.byte_to_utf8(2), 4); // Euro sign is three UTF-8 bytes.
        assert_eq!(source.byte_to_position(1), TextPosition::new(0, 1));
        assert_eq!(source.byte_to_position(2), TextPosition::new(0, 2));
        assert_eq!(source.position_to_byte(TextPosition::new(0, 2)), 2);
    }

    #[test]
    fn edited_utf16_surrogates_and_crlf_are_mapped_without_compiler_bytes() {
        let source = SourceText::from_str_lossy("a€😀\r\nb");
        assert_eq!(source.byte_to_position(0), TextPosition::new(0, 0));
        assert_eq!(source.byte_to_position(1), TextPosition::new(0, 1));
        assert_eq!(source.byte_to_position(2), TextPosition::new(0, 2));
        assert_eq!(source.byte_to_position(3), TextPosition::new(0, 4));
        assert_eq!(source.byte_to_position(5), TextPosition::new(1, 0));
        assert_eq!(source.position_to_byte(TextPosition::new(0, 4)), 3);
        assert_eq!(source.position_to_byte(TextPosition::new(1, 0)), 5);
    }

    #[test]
    fn crlf_is_one_logical_line_break() {
        let source = SourceText::from_bytes(b"one\r\ntwo\nthree\rfour");
        assert_eq!(source.byte_to_position(5), TextPosition::new(1, 0));
        assert_eq!(source.byte_to_position(9), TextPosition::new(2, 0));
        assert_eq!(source.byte_to_position(15), TextPosition::new(3, 0));
    }

    #[test]
    fn edited_unrepresentable_characters_are_diagnosed() {
        let error = SourceText::from_str("int 😀 = 1;").expect_err("emoji is not CP1252");
        assert_eq!(error.diagnostics.len(), 1);
        assert_eq!(
            error.diagnostics.first().map(|diagnostic| diagnostic.kind),
            Some(EncodingDiagnosticKind::UnrepresentableCharacter)
        );
    }

    #[test]
    fn undefined_byte_table_is_explicit() {
        assert!(!is_defined_windows_1252_byte(0x81));
        assert!(is_defined_windows_1252_byte(0x80));
        assert!(is_defined_windows_1252_byte(0xff));
    }

    #[test]
    fn every_windows_1252_byte_boundary_has_a_reversible_coordinate_map() {
        let bytes: Vec<u8> = (0..=u8::MAX).collect();
        let source = SourceText::from_bytes(&bytes);
        let mut previous_utf8 = 0;
        for offset in 0..=bytes.len() {
            let utf8 = source.byte_to_utf8(offset);
            assert!(utf8 >= previous_utf8);
            assert!(utf8 <= source.utf8_len());
            assert_eq!(source.utf8_to_byte(utf8), offset);
            let position = source.byte_to_position(offset);
            assert!(position.line as usize <= source.line_starts_utf8().len());
            // CRLF has one logical position at the break, so the LF byte
            // maps back to the preceding CR boundary.
            let expected = if offset > 0
                && bytes.get(offset - 1) == Some(&b'\r')
                && bytes.get(offset) == Some(&b'\n')
            {
                offset - 1
            } else {
                offset
            };
            assert_eq!(source.position_to_byte(position), expected);
            previous_utf8 = utf8;
        }
    }

    #[test]
    fn utf8_utf16_and_line_boundary_ranges_round_trip() {
        let source = SourceText::from_str_lossy("Aé😀\r\nB€\nC\rD");
        let character_boundaries = source
            .text()
            .char_indices()
            .map(|(offset, _)| offset)
            .chain(std::iter::once(source.utf8_len()))
            .collect::<Vec<_>>();
        for window in character_boundaries.windows(2) {
            let range = window[0]..window[1];
            assert_eq!(
                source.byte_range_to_utf8(source.utf8_range_to_bytes(range.clone())),
                range
            );
        }

        // A UTF-16 position in the middle of a surrogate pair clamps to the
        // emoji's start, while the position after the pair maps to its end.
        assert_eq!(source.position_to_byte(TextPosition::new(0, 3)), 2);
        assert_eq!(source.position_to_byte(TextPosition::new(0, 4)), 3);
        assert_eq!(source.byte_to_position(4), TextPosition::new(0, 5));
        assert_eq!(source.byte_to_position(5), TextPosition::new(1, 0));
        assert_eq!(source.byte_to_position(7), TextPosition::new(1, 2));
        assert_eq!(source.byte_to_position(8), TextPosition::new(2, 0));
        assert_eq!(source.byte_to_position(10), TextPosition::new(3, 0));
        assert_eq!(source.position_to_byte(TextPosition::new(1, 0)), 5);
        assert_eq!(source.position_to_byte(TextPosition::new(2, 0)), 8);
        assert_eq!(source.position_to_byte(TextPosition::new(3, 0)), 10);
    }

    #[test]
    fn multiple_unrepresentable_editor_scalars_report_utf8_offsets_in_order() {
        let error = SourceText::from_str("é😀漢").expect_err("emoji and CJK are not CP1252");
        assert_eq!(error.diagnostics.len(), 2);
        assert_eq!(error.diagnostics[0].offset, 2);
        assert_eq!(error.diagnostics[1].offset, 6);
        assert!(error.diagnostics[0].offset < error.diagnostics[1].offset);

        let lossy = SourceText::from_str_lossy("é😀漢");
        assert_eq!(lossy.diagnostics().len(), 2);
        assert!(lossy.to_bytes().is_err());
    }
}
