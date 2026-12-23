//! Host-side construction of Windows-1252 `NWScript` source fragments.
//!
//! This module is separate from the `NWScript`-language `quote_nwscript`
//! machinery. The latter is executed by the extended compiler; this module is
//! used by Rust code (and by the `nwscript!` procedural macro) to produce
//! source files and source fragments.

use std::{error::Error, fmt, io, ops::BitOr, path::Path};

use nwtypes::encoding::{LegacyEncoding, decode_legacy, encode_legacy};

use crate::{
    NwTokenStream, NwTokenTree, SourceId, Span, Token, TokenKind, lex_bytes,
    render_nwscript_tokens_bytes,
};

/// The encoding used by authored and generated `NWScript` source.
pub const NW_SCRIPT_ENCODING: LegacyEncoding = LegacyEncoding::Windows1252;

mod values;

pub use values::{NwDocText, NwFloatLiteral, NwIdent, NwNonEmpty, NwStringLiteral, NwValueError};

/// A source-construction failure.
///
/// The inline macro normally reports failures during Rust compilation. This
/// error is used by the runtime constructors exposed for dynamic generators,
/// where the input is not available to a procedural macro.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NwScriptSourceError {
    message: String,
}

impl NwScriptSourceError {
    /// Creates an error with a human-readable message.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    /// Returns the human-readable error message.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for NwScriptSourceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl Error for NwScriptSourceError {}

/// A byte-first, composable `NWScript` source fragment.
///
/// `bytes` is authoritative. It contains documentation and other source trivia
/// exactly as emitted by the source builder. `tokens` is the semantic compiler
/// view of the same fragment; comments and whitespace are therefore
/// intentionally absent from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NwScriptSource {
    bytes:  Vec<u8>,
    tokens: NwTokenStream,
}

impl NwScriptSource {
    /// Creates an empty source fragment.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a source fragment from semantic tokens using canonical
    /// rendering.
    #[must_use]
    pub fn from_tokens(tokens: NwTokenStream) -> Self {
        let bytes = render_nwscript_tokens_bytes(&tokens);
        Self {
            bytes,
            tokens,
        }
    }

    /// Parses exact source bytes into a source fragment.
    ///
    /// The bytes are retained exactly, including comments, whitespace, and line
    /// endings. The returned token stream is the strict compiler view and
    /// consequently excludes source trivia.
    ///
    /// # Errors
    ///
    /// Fails when the bytes contain a malformed lexical token or unbalanced
    /// delimiters.
    pub fn from_bytes(bytes: impl Into<Vec<u8>>) -> Result<Self, NwScriptSourceError> {
        let bytes = bytes.into();
        if bytes
            .iter()
            .any(|byte| !NW_SCRIPT_ENCODING.is_defined_byte(*byte))
        {
            return Err(NwScriptSourceError::new(
                "source bytes contain undefined Windows-1252 code-page slot",
            ));
        }
        let tokens = lex_bytes(SourceId::new(0), &bytes)
            .map_err(|error| NwScriptSourceError::new(error.to_string()))?;
        let tokens = NwTokenStream::from_tokens(&tokens)
            .map_err(|error| NwScriptSourceError::new(error.to_string()))?;
        Ok(Self {
            bytes,
            tokens,
        })
    }

    /// Encodes authored text as Windows-1252 and parses its semantic tokens.
    ///
    /// # Errors
    ///
    /// Fails when the text is not representable in Windows-1252, contains
    /// malformed lexical input, or has unbalanced delimiters.
    pub fn from_text(value: &str) -> Result<Self, NwScriptSourceError> {
        let bytes = encode_legacy(NW_SCRIPT_ENCODING, value)
            .map_err(|error| NwScriptSourceError::new(error.to_string()))?;
        Self::from_bytes(bytes)
    }

    /// Creates a source fragment from authoritative bytes and a semantic
    /// token stream.
    ///
    /// This is the constructor used by generated code. The procedural macro
    /// validates the correspondence between the two values before emitting
    /// this call. Dynamic callers that do not already have a token stream
    /// should use [`Self::from_bytes`] instead.
    #[doc(hidden)]
    #[must_use]
    pub fn __from_parts(bytes: impl Into<Vec<u8>>, tokens: NwTokenStream) -> Self {
        Self {
            bytes: bytes.into(),
            tokens,
        }
    }

    /// Returns the exact Windows-1252 source bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Consumes the source fragment and returns its exact source bytes.
    #[must_use]
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }

    /// Writes the exact source bytes to a file.
    ///
    /// The file is written without a BOM and without UTF-8 conversion.
    pub fn write_to(&self, path: impl AsRef<Path>) -> io::Result<()> {
        std::fs::write(path, &self.bytes)
    }

    /// Returns the semantic compiler token stream.
    ///
    /// Comments and whitespace are preserved only in [`Self::as_bytes`].
    #[must_use]
    pub fn tokens(&self) -> &NwTokenStream {
        &self.tokens
    }

    /// Checks whether this source fragment contains no bytes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// Returns the exact source byte length.
    #[must_use]
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// Appends another source fragment using canonical fragment boundaries.
    #[must_use]
    pub fn concatenated<'a>(fragments: impl IntoIterator<Item = &'a Self>) -> Self {
        let mut builder = NwScriptBuilder::new();
        for fragment in fragments {
            builder.push_source(fragment);
        }
        builder.finish()
    }
}

impl Default for NwScriptSource {
    fn default() -> Self {
        Self::from_tokens(NwTokenStream::new())
    }
}

impl From<NwTokenStream> for NwScriptSource {
    fn from(tokens: NwTokenStream) -> Self {
        Self::from_tokens(tokens)
    }
}

/// A builder used by `nwscript!` expansions and custom source generators.
///
/// The builder keeps authoritative source bytes and semantic tokens in
/// parallel. Custom [`ToNwTokens`] implementations append their validated
/// representation through this builder; `#[doc(hidden)]` methods remain
/// implementation details of the public `nwscript!` facade.
#[derive(Debug, Clone, Default)]
pub struct NwScriptBuilder {
    bytes:  Vec<u8>,
    tokens: NwTokenStream,
}

impl NwScriptBuilder {
    /// Creates an empty source builder.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a source fragment by reference.
    pub fn push_source(&mut self, source: &NwScriptSource) {
        self.append_bytes(&source.bytes, &source.tokens);
    }

    /// Appends semantic tokens using canonical rendering.
    pub fn push_tokens<T>(&mut self, value: &T)
    where
        T: ToNwTokens + ?Sized,
    {
        value.to_nw_tokens(self);
    }

    /// Appends a static source fragment supplied by `nwscript!`.
    #[doc(hidden)]
    pub fn push_static(&mut self, bytes: &[u8]) {
        let tokens = lex_bytes(SourceId::new(0), bytes)
            .ok()
            .and_then(|tokens| NwTokenStream::from_tokens(&tokens).ok());
        if let Some(tokens) = tokens {
            self.append_bytes(bytes, &tokens);
        } else {
            self.append_raw(bytes);
        }
    }

    /// Appends static documentation bytes supplied by `nwscript!`.
    #[doc(hidden)]
    pub fn push_doc_static(&mut self, bytes: &[u8]) {
        self.append_doc_bytes(bytes);
    }

    /// Appends one value implementing [`ToNwTokens`].
    pub fn push<T>(&mut self, value: &T)
    where
        T: ToNwTokens + ?Sized,
    {
        value.to_nw_tokens(self);
    }

    /// Appends one value implementing [`ToNwDoc`] as a source fragment.
    ///
    /// This method is useful for complete documentation fragments. Inline prose
    /// inside a `///` line is assembled through [`NwDocBuilder`].
    pub fn push_doc<T>(&mut self, value: &T)
    where
        T: ToNwDoc + ?Sized,
    {
        let mut docs = NwDocBuilder::new();
        value.to_nw_doc(&mut docs);
        self.append_doc_bytes(&render_doc_interpolation(&docs.into_bytes()));
    }

    /// Appends generated bytes and their already-constructed semantic tokens.
    #[doc(hidden)]
    pub fn __push_parts(&mut self, bytes: &[u8], tokens: &NwTokenStream) {
        self.append_bytes(bytes, tokens);
    }

    /// Appends a static source fragment.
    #[doc(hidden)]
    pub fn __push_static(&mut self, source: &NwScriptSource) {
        self.push_source(source);
    }

    /// Finishes the builder.
    #[must_use]
    pub fn finish(self) -> NwScriptSource {
        // Fragments may split a delimiter across static and interpolated
        // pieces.  Re-lexing the authoritative final byte buffer is therefore
        // the only reliable way to recover the complete semantic token tree.
        // Keep the incrementally accumulated stream as the fallback: source
        // fragments are intentionally allowed to be incomplete, while the
        // macro itself validates its static template grammar before expansion.
        let tokens = lex_bytes(SourceId::new(0), &self.bytes)
            .ok()
            .and_then(|tokens| NwTokenStream::from_tokens(&tokens).ok())
            .unwrap_or(self.tokens);
        NwScriptSource {
            bytes: self.bytes,
            tokens,
        }
    }

    fn append_bytes(&mut self, bytes: &[u8], tokens: &NwTokenStream) {
        if bytes.is_empty() {
            self.tokens.extend(tokens.clone());
            return;
        }
        if !self.bytes.is_empty() {
            append_boundary(&mut self.bytes, &self.tokens, bytes, tokens);
        }
        self.bytes.extend_from_slice(bytes);
        self.tokens.extend(tokens.clone());
    }

    fn append_token_stream(&mut self, tokens: &NwTokenStream) {
        let bytes = render_nwscript_tokens_bytes(tokens);
        self.append_bytes(&bytes, tokens);
    }

    fn append_raw(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        if !self.bytes.is_empty() {
            append_boundary(&mut self.bytes, &self.tokens, bytes, &NwTokenStream::new());
        }
        self.bytes.extend_from_slice(bytes);
    }

    fn append_doc_bytes(&mut self, bytes: &[u8]) {
        self.append_raw(bytes);
    }
}

/// Builder name used by the published proc-macro expansion.
#[doc(hidden)]
pub type NwScriptSourceBuilder = NwScriptBuilder;

/// Item yielded by a quote-style repetition.
///
/// The wrapper preserves the borrowed value while giving nested repetitions a
/// stable type that can be rebound by generated code.
#[doc(hidden)]
#[derive(Debug, Clone, Copy)]
pub struct RepeatItem<T>(pub T);

impl<T> ToNwTokens for RepeatItem<T>
where
    T: ToNwTokens,
{
    fn to_nw_tokens(&self, output: &mut NwScriptBuilder) {
        self.0.to_nw_tokens(output);
    }
}

impl<T> ToNwTokens for &T
where
    T: ToNwTokens + ?Sized,
{
    fn to_nw_tokens(&self, output: &mut NwScriptBuilder) {
        (*self).to_nw_tokens(output);
    }
}

impl<T> ToNwDoc for RepeatItem<T>
where
    T: ToNwDoc,
{
    fn to_nw_doc(&self, output: &mut NwDocBuilder) {
        self.0.to_nw_doc(output);
    }
}

impl<T> ToNwDoc for &T
where
    T: ToNwDoc + ?Sized,
{
    fn to_nw_doc(&self, output: &mut NwDocBuilder) {
        (*self).to_nw_doc(output);
    }
}

/// Type-level record of whether a repetition binding supplied an iterator.
#[doc(hidden)]
pub struct HasRepeatIterator<const VALUE: bool>;

impl BitOr<HasRepeatIterator<false>> for HasRepeatIterator<false> {
    type Output = HasRepeatIterator<false>;

    fn bitor(self, _right: HasRepeatIterator<false>) -> Self::Output {
        HasRepeatIterator
    }
}

impl BitOr<HasRepeatIterator<true>> for HasRepeatIterator<false> {
    type Output = HasRepeatIterator<true>;

    fn bitor(self, _right: HasRepeatIterator<true>) -> Self::Output {
        HasRepeatIterator
    }
}

impl BitOr<HasRepeatIterator<false>> for HasRepeatIterator<true> {
    type Output = HasRepeatIterator<true>;

    fn bitor(self, _right: HasRepeatIterator<false>) -> Self::Output {
        HasRepeatIterator
    }
}

impl BitOr<HasRepeatIterator<true>> for HasRepeatIterator<true> {
    type Output = HasRepeatIterator<true>;

    fn bitor(self, _right: HasRepeatIterator<true>) -> Self::Output {
        HasRepeatIterator
    }
}

/// Compile-time assertion that a repetition has at least one driving value.
#[doc(hidden)]
pub trait CheckRepeatIterator<const EXPECTED: bool>: Sized {
    /// Performs the type-level assertion.
    fn check(self) {}
}

impl CheckRepeatIterator<true> for HasRepeatIterator<true> {}

/// Infinite borrowed iterator used to reuse a scalar in a repetition.
#[doc(hidden)]
pub struct RepeatScalar<'a, T: ?Sized>(&'a T);

impl<'a, T: ?Sized> Iterator for RepeatScalar<'a, T> {
    type Item = &'a T;

    fn next(&mut self) -> Option<Self::Item> {
        Some(self.0)
    }
}

/// Autoref-specialized repetition adapters used by generated code.
#[doc(hidden)]
pub mod repeat_ext {
    use super::{HasRepeatIterator, NwNonEmpty, RepeatItem, RepeatScalar, ToNwDoc, ToNwTokens};

    /// Fallback adapter for values reused as scalars.
    pub trait RepeatScalarExt {
        /// Reuses this scalar in a `*` repetition.
        fn nwscript_repeat_star(&self) -> (RepeatScalar<'_, Self>, HasRepeatIterator<false>) {
            (RepeatScalar(self), HasRepeatIterator)
        }

        /// Reuses this scalar in a `+` repetition.
        fn nwscript_repeat_plus(&self) -> (RepeatScalar<'_, Self>, HasRepeatIterator<false>) {
            (RepeatScalar(self), HasRepeatIterator)
        }

        /// Reuses this scalar in a `?` repetition.
        fn nwscript_repeat_optional(&self) -> (RepeatScalar<'_, Self>, HasRepeatIterator<false>) {
            (RepeatScalar(self), HasRepeatIterator)
        }
    }

    // Collection containers intentionally do not implement `ToNwTokens`, so
    // method resolution selects the iterator adapters below for them and this
    // fallback for values that can actually be interpolated as scalars.
    impl<T: ToNwTokens + ?Sized> RepeatScalarExt for T {}

    /// Documentation fallback for values reused as scalars.
    pub trait RepeatDocScalarExt {
        /// Reuses this scalar in a `*` documentation repetition.
        fn nwscript_repeat_star(&self) -> (RepeatScalar<'_, Self>, HasRepeatIterator<false>) {
            (RepeatScalar(self), HasRepeatIterator)
        }

        /// Reuses this scalar in a `+` documentation repetition.
        fn nwscript_repeat_plus(&self) -> (RepeatScalar<'_, Self>, HasRepeatIterator<false>) {
            (RepeatScalar(self), HasRepeatIterator)
        }

        /// Reuses this scalar in a `?` documentation repetition.
        fn nwscript_repeat_optional(&self) -> (RepeatScalar<'_, Self>, HasRepeatIterator<false>) {
            (RepeatScalar(self), HasRepeatIterator)
        }
    }

    impl<T: ToNwDoc + ?Sized> RepeatDocScalarExt for T {}

    /// Borrowed collection adapter for `*` repetition.
    pub trait RepeatStarIteratorExt<'a> {
        /// Borrowed iterator type.
        type Iter: Iterator;

        /// Iterates this collection without consuming it.
        fn nwscript_repeat_star(&'a self) -> (Self::Iter, HasRepeatIterator<true>);
    }

    impl<'a, T: ?Sized + 'a> RepeatStarIteratorExt<'a> for T
    where
        &'a T: IntoIterator,
    {
        type Iter = <&'a T as IntoIterator>::IntoIter;

        fn nwscript_repeat_star(&'a self) -> (Self::Iter, HasRepeatIterator<true>) {
            (self.into_iter(), HasRepeatIterator)
        }
    }

    /// Typed collection adapter for `+` repetition.
    pub trait RepeatPlusIteratorExt<'a> {
        /// Borrowed iterator type.
        type Iter: Iterator;

        /// Iterates this statically non-empty collection.
        fn nwscript_repeat_plus(&'a self) -> (Self::Iter, HasRepeatIterator<true>);
    }

    impl<'a, T: 'a> RepeatPlusIteratorExt<'a> for NwNonEmpty<T> {
        type Iter = std::slice::Iter<'a, T>;

        fn nwscript_repeat_plus(&'a self) -> (Self::Iter, HasRepeatIterator<true>) {
            (self.iter(), HasRepeatIterator)
        }
    }

    impl<'a, 'value, T: 'value> RepeatPlusIteratorExt<'a> for RepeatItem<&'value NwNonEmpty<T>>
    where
        'value: 'a,
    {
        type Iter = std::slice::Iter<'value, T>;

        fn nwscript_repeat_plus(&'a self) -> (Self::Iter, HasRepeatIterator<true>) {
            (self.0.iter(), HasRepeatIterator)
        }
    }

    /// Typed collection adapter for `?` repetition.
    pub trait RepeatOptionalIteratorExt<'a> {
        /// Borrowed iterator type.
        type Iter: Iterator;

        /// Iterates this optional value zero or one time.
        fn nwscript_repeat_optional(&'a self) -> (Self::Iter, HasRepeatIterator<true>);
    }

    impl<'a, T: 'a> RepeatOptionalIteratorExt<'a> for Option<T> {
        type Iter = std::option::Iter<'a, T>;

        fn nwscript_repeat_optional(&'a self) -> (Self::Iter, HasRepeatIterator<true>) {
            (self.iter(), HasRepeatIterator)
        }
    }

    impl<'a, 'value, T: 'value> RepeatOptionalIteratorExt<'a> for RepeatItem<&'value Option<T>>
    where
        'value: 'a,
    {
        type Iter = std::option::Iter<'value, T>;

        fn nwscript_repeat_optional(&'a self) -> (Self::Iter, HasRepeatIterator<true>) {
            (self.0.iter(), HasRepeatIterator)
        }
    }
}

/// Constructs a static fragment already validated by `nwscript!`.
#[doc(hidden)]
#[must_use]
pub fn static_source(bytes: &[u8]) -> NwScriptSource {
    match NwScriptSource::from_bytes(bytes.to_vec()) {
        Ok(source) => source,
        Err(_) => NwScriptSource::__from_parts(bytes.to_vec(), NwTokenStream::new()),
    }
}

impl<T> IntoIterator for &RepeatItem<T>
where
    T: IntoIterator + Copy,
{
    type IntoIter = T::IntoIter;
    type Item = T::Item;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

/// A builder for prose interpolated into documentation comments.
///
/// It stores prose without adding `///`; the proc-macro uses [`Self::finish`]
/// when it is assembling a complete documentation fragment. This makes one
/// documentation value usable both inline and as a standalone fragment.
#[derive(Debug, Clone, Default)]
pub struct NwDocBuilder {
    bytes: Vec<u8>,
}

impl NwDocBuilder {
    /// Creates an empty documentation builder.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends validated prose text without a comment prefix.
    pub fn push_text(&mut self, value: &NwDocText) {
        self.bytes.extend_from_slice(value.as_bytes());
    }

    /// Appends a documentation-compatible value.
    pub fn push<T>(&mut self, value: &T)
    where
        T: ToNwDoc + ?Sized,
    {
        value.to_nw_doc(self);
    }

    /// Appends raw documentation bytes.
    #[doc(hidden)]
    pub fn __push_bytes(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
    }

    /// Returns the assembled prose bytes without a `///` prefix.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Consumes the builder and returns the prose bytes.
    #[must_use]
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }

    /// Finishes the prose as a documentation source fragment.
    #[must_use]
    pub fn finish(self) -> NwScriptSource {
        NwScriptSource::__from_parts(render_doc_lines(&self.bytes), NwTokenStream::new())
    }
}

/// Converts a Rust value into a composable `NWScript` source fragment.
///
/// Implementations append to the builder and must not consume the value. This
/// borrowed shape mirrors Rust's `quote::ToTokens` contract and makes repeated
/// interpolation safe for callers that still need their input collections
/// afterward.
pub trait ToNwTokens {
    /// Appends this value's source representation.
    fn to_nw_tokens(&self, output: &mut NwScriptBuilder);
}

/// Converts a Rust value into prose suitable for a `///` documentation line.
///
/// Implementations append prose without automatically adding a comment prefix.
/// Complete source fragments can implement this trait by appending their own
/// bytes through [`NwDocBuilder::__push_bytes`].
pub trait ToNwDoc {
    /// Appends this value's documentation representation.
    fn to_nw_doc(&self, output: &mut NwDocBuilder);
}

impl ToNwTokens for NwScriptSource {
    fn to_nw_tokens(&self, output: &mut NwScriptBuilder) {
        output.push_source(self);
    }
}

impl ToNwTokens for NwTokenStream {
    fn to_nw_tokens(&self, output: &mut NwScriptBuilder) {
        output.append_token_stream(self);
    }
}

impl ToNwDoc for NwScriptSource {
    fn to_nw_doc(&self, output: &mut NwDocBuilder) {
        output.__push_bytes(self.as_bytes());
    }
}

impl ToNwDoc for NwTokenStream {
    fn to_nw_doc(&self, output: &mut NwDocBuilder) {
        let source = NwScriptSource::from_tokens(self.clone());
        output.__push_bytes(source.as_bytes());
    }
}

macro_rules! impl_signed_integer_tokens {
    ($($type:ty),+ $(,)?) => {
        $(
            impl ToNwTokens for $type {
                fn to_nw_tokens(&self, output: &mut NwScriptBuilder) {
                    output.append_token_stream(&signed_numeric_stream(TokenKind::Integer, &self.to_string()));
                }
            }

            impl ToNwDoc for $type {
                fn to_nw_doc(&self, output: &mut NwDocBuilder) {
                    output.__push_bytes(self.to_string().as_bytes());
                }
            }
        )+
    };
}

macro_rules! impl_unsigned_integer_tokens {
    ($($type:ty),+ $(,)?) => {
        $(
            impl ToNwTokens for $type {
                fn to_nw_tokens(&self, output: &mut NwScriptBuilder) {
                    output.append_token_stream(&single_token_stream(TokenKind::Integer, self.to_string()));
                }
            }

            impl ToNwDoc for $type {
                fn to_nw_doc(&self, output: &mut NwDocBuilder) {
                    output.__push_bytes(self.to_string().as_bytes());
                }
            }
        )+
    };
}

impl_signed_integer_tokens!(i8, i16, i32, i64, i128, isize);
impl_unsigned_integer_tokens!(u8, u16, u32, u64, u128, usize);

impl ToNwTokens for bool {
    fn to_nw_tokens(&self, output: &mut NwScriptBuilder) {
        let text = if *self { "TRUE" } else { "FALSE" };
        output.append_token_stream(&single_token_stream(TokenKind::Identifier, text));
    }
}

impl ToNwDoc for bool {
    fn to_nw_doc(&self, output: &mut NwDocBuilder) {
        output.__push_bytes(if *self { b"TRUE" } else { b"FALSE" });
    }
}

impl fmt::Display for NwScriptSource {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match decode_legacy(NW_SCRIPT_ENCODING, &self.bytes) {
            Ok(text) => formatter.write_str(&text),
            Err(_) => Err(fmt::Error),
        }
    }
}

fn single_token_stream(kind: TokenKind, text: impl Into<String>) -> NwTokenStream {
    let text = text.into();
    let span = Span::new(SourceId::new(0), 0, text.len());
    NwTokenStream::from_trees(vec![NwTokenTree::Token(Token::new(kind, span, text))])
}

fn signed_numeric_stream(kind: TokenKind, text: &str) -> NwTokenStream {
    if let Some(unsigned) = text.strip_prefix('-') {
        let minus_span = Span::new(SourceId::new(0), 0, 1);
        let value_span = Span::new(SourceId::new(0), 1, text.len());
        return NwTokenStream::from_trees(vec![
            NwTokenTree::Token(Token::new(TokenKind::Minus, minus_span, "-")),
            NwTokenTree::Token(Token::new(kind, value_span, unsigned)),
        ]);
    }
    single_token_stream(kind, text)
}

fn append_boundary(
    output: &mut Vec<u8>,
    previous: &NwTokenStream,
    incoming_bytes: &[u8],
    incoming: &NwTokenStream,
) {
    if output.ends_with(b"\n") || incoming_bytes.starts_with(b"\n") {
        return;
    }
    if incoming_bytes.starts_with(b"///")
        || incoming_bytes.starts_with(b"//")
        || incoming_bytes.starts_with(b"#")
    {
        output.push(b'\n');
        return;
    }
    let previous_tokens = previous.clone().into_tokens();
    let incoming_tokens = incoming.clone().into_tokens();
    if previous_tokens
        .last()
        .is_some_and(|token| token.kind == TokenKind::Hash)
    {
        return;
    }
    // A preprocessor directive must begin on its own physical line when it
    // follows an interpolated source fragment. Conversely, an interpolated
    // include path belongs on the same line as `#include`.
    if incoming_tokens
        .first()
        .is_some_and(|token| token.kind == TokenKind::Hash)
    {
        output.push(b'\n');
        return;
    }
    output.push(b' ');
}

fn render_doc_lines(bytes: &[u8]) -> Vec<u8> {
    let mut output = Vec::with_capacity(bytes.len().saturating_add(8));
    let mut start = 0;
    while start <= bytes.len() {
        let Some(remaining) = bytes.get(start..) else {
            break;
        };
        let end = remaining
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(bytes.len(), |offset| start.saturating_add(offset));
        let mut line_end = end;
        if line_end > start && bytes.get(line_end - 1) == Some(&b'\r') {
            line_end = line_end.saturating_sub(1);
        }
        output.extend_from_slice(b"///");
        if line_end > start {
            output.push(b' ');
            if let Some(line) = bytes.get(start..line_end) {
                output.extend_from_slice(line);
            }
        }
        output.push(b'\n');
        if end == bytes.len() {
            break;
        }
        start = end.saturating_add(1);
        if start == bytes.len() {
            break;
        }
    }
    output
}

fn render_doc_interpolation(bytes: &[u8]) -> Vec<u8> {
    let mut output = Vec::with_capacity(bytes.len().saturating_add(8));
    for (index, line) in bytes.split(|byte| *byte == b'\n').enumerate() {
        if index > 0 {
            output.extend_from_slice(b"\n///");
            if !line.is_empty() {
                output.push(b' ');
            }
        }
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        output.extend_from_slice(line);
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NwDelimiter, NwTokenGroup};

    #[test]
    fn source_from_bytes_preserves_comments_but_not_semantic_tokens() {
        let plain = NwScriptSource::from_bytes(b"void main() {}".to_vec())
            .expect("plain source should parse");
        let documented = NwScriptSource::from_bytes(b"/// documented\nvoid main() {}".to_vec())
            .expect("documented source should parse");
        assert!(documented.as_bytes().starts_with(b"/// documented"));
        assert_eq!(
            plain.tokens().flattened_len(),
            documented.tokens().flattened_len()
        );
    }

    #[test]
    fn string_literal_payload_is_escaped_and_byte_stable() {
        let value = NwStringLiteral::new("Café €\n").expect("Windows-1252 text");
        let mut builder = NwScriptBuilder::new();
        builder.push(&value);
        let source = builder.finish();
        assert_eq!(source.as_bytes(), b"\"Caf\\xe9 \\x80\\n\"");
    }

    #[test]
    fn string_literal_documentation_keeps_legacy_bytes() {
        let value = NwStringLiteral::new("Café €").expect("Windows-1252 text");
        let mut builder = NwDocBuilder::new();
        value.to_nw_doc(&mut builder);
        assert_eq!(builder.as_bytes(), b"Caf\xe9 \x80");
    }

    #[test]
    fn float_literals_fit_the_runtime_f32_domain() {
        assert!(NwFloatLiteral::new(f64::from(f32::MAX)).is_ok());
        assert!(NwFloatLiteral::new(f64::MAX).is_err());
        assert!(NwFloatLiteral::new(f64::from_bits(1)).is_err());
    }

    #[test]
    fn documentation_text_renders_each_line_as_a_comment() {
        let text = NwDocText::new("one\ntwo").expect("Windows-1252 text");
        let source = text.to_source();
        assert_eq!(source.as_bytes(), b"/// one\n/// two\n");
        assert!(source.tokens().is_empty());
    }

    #[test]
    fn finish_relexes_delimiters_split_across_fragments() {
        let name = NwIdent::new("main").expect("valid identifier");
        let mut builder = NwScriptBuilder::new();

        // Each delimiter is intentionally supplied as an incomplete static
        // fragment.  The incremental stream cannot balance either one until
        // the final source bytes are assembled.
        builder.push_static(b"void");
        builder.push(&name);
        builder.push_static(b"(");
        builder.push_static(b")");
        builder.push_static(b"{");
        builder.push_static(b"}");

        let source = builder.finish();
        assert_eq!(source.as_bytes(), b"void main ( ) { }");
        assert_eq!(source.tokens().flattened_len(), 6);
        assert!(matches!(
            source.tokens().trees().get(2),
            Some(NwTokenTree::Group(NwTokenGroup {
                delimiter: NwDelimiter::Parenthesis,
                ..
            }))
        ));
        assert!(matches!(
            source.tokens().trees().get(3),
            Some(NwTokenTree::Group(NwTokenGroup {
                delimiter: NwDelimiter::Brace,
                ..
            }))
        ));
    }
}
