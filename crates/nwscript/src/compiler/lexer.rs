use std::{error::Error, fmt};

use crate::{
    CancellationToken, CompilerErrorCode, CompilerResourceLimits, Keyword, MAX_TOKEN_LENGTH, Token,
    TokenKind,
    compiler::source::{SourceFile, SourceId, Span},
    nwscript_string_hash_bytes,
};

/// A lexical error returned while scanning `NWScript` source text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LexerError {
    /// Stable upstream-aligned compiler error code.
    pub code:    CompilerErrorCode,
    /// Source span where lexing failed.
    pub span:    Span,
    /// Human-readable error message.
    pub message: String,
}

impl LexerError {
    fn new(
        code: CompilerErrorCode,
        source_id: SourceId,
        start: usize,
        end: usize,
        message: impl Into<String>,
    ) -> Self {
        Self {
            code,
            span: Span::new(source_id, start, end),
            message: message.into(),
        }
    }
}

impl fmt::Display for LexerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.message, self.code.code())
    }
}

impl Error for LexerError {}

/// Trivia category retained by recovering lexical analysis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LexicalTriviaKind {
    /// Spaces or line breaks.
    Whitespace,
    /// `//` comment.
    LineComment,
    /// `/* ... */` comment.
    BlockComment,
}

/// Trivia range excluded from the compiler token stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LexicalTrivia {
    /// Trivia category.
    pub kind: LexicalTriviaKind,
    /// Exact source range.
    pub span: Span,
}

/// Canonical recovering lexer output for editor analysis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveringLexedSource {
    /// Compiler tokens, always ending with `Eof`.
    pub tokens:      Vec<Token>,
    /// Recoverable lexical diagnostics in source order.
    pub diagnostics: Vec<LexerError>,
    /// Comment and whitespace ranges excluded from compilation.
    pub trivia:      Vec<LexicalTrivia>,
}

/// Ordered, lossless element emitted by editor-oriented lexical analysis.
///
/// The strict compiler intentionally ignores bytes which do not begin a native
/// token. The editor cannot discard those bytes: they must remain addressable
/// in the concrete syntax tree. Such bytes are represented by
/// [`LexicalElement::UnknownByte`] and are never fed to the strict parser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LexicalElement {
    /// A canonical compiler token.
    Token(Token),
    /// Whitespace or a comment range.
    Trivia(LexicalTrivia),
    /// A recoverable lexical diagnostic and its source range.
    Error(LexerError),
    /// A byte ignored by the native lexer but retained by the editor.
    UnknownByte {
        /// Exact source range (one byte).
        span: Span,
        /// Original byte value.
        byte: u8,
    },
}

impl LexicalElement {
    /// Returns the source span occupied by this element.
    #[must_use]
    pub const fn span(&self) -> Span {
        match self {
            Self::Token(token) => token.span,
            Self::Trivia(trivia) => trivia.span,
            Self::Error(error) => error.span,
            Self::UnknownByte {
                span, ..
            } => *span,
        }
    }

    /// Returns true for a zero-width end-of-file token or diagnostic.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.span().is_empty()
    }
}

/// Lossless lexical output suitable for constructing an editor CST.
///
/// `elements` is ordered by source offset and covers every input byte exactly
/// once (the EOF token is the sole zero-width exception). The parallel token,
/// trivia, and diagnostic vectors retain the convenient compiler-facing views
/// returned by [`RecoveringLexedSource`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LosslessLexedSource {
    /// Ordered source elements.
    pub elements:    Vec<LexicalElement>,
    /// Canonical tokens, ending with EOF.
    pub tokens:      Vec<Token>,
    /// Recoverable lexical diagnostics.
    pub diagnostics: Vec<LexerError>,
    /// Whitespace and comments.
    pub trivia:      Vec<LexicalTrivia>,
}

impl LosslessLexedSource {
    /// Returns the ordered elements.
    #[must_use]
    pub fn elements(&self) -> &[LexicalElement] {
        &self.elements
    }

    /// Checks that all bytes through `source_len` are covered by non-overlap
    /// elements. EOF and zero-width diagnostics are ignored for coverage.
    #[must_use]
    pub fn covers_source(&self, source_len: usize) -> bool {
        let mut cursor = 0;
        for element in &self.elements {
            let span = element.span();
            // Zero-width diagnostics are markers, not coverage elements.  A
            // fallback lexer may append one after all source bytes (or at an
            // already-covered offset), so their position must not invalidate
            // the byte-coverage proof.
            if span.is_empty() {
                if span.start <= source_len {
                    continue;
                }
                return false;
            }
            if span.start < cursor || span.end < span.start || span.end > source_len {
                return false;
            }
            if span.start != cursor {
                return false;
            }
            cursor = span.end;
        }
        cursor == source_len
    }
}

/// Lexes `NWScript` source using the upstream compiler's token vocabulary.
#[derive(Debug, Clone)]
pub struct Lexer<'a> {
    source_id:    SourceId,
    input:        &'a [u8],
    position:     usize,
    max_tokens:   usize,
    cancellation: Option<&'a CancellationToken>,
}

impl<'a> Lexer<'a> {
    /// Creates a lexer for one source file's contents.
    #[must_use]
    pub fn new(source_id: SourceId, input: &'a [u8]) -> Self {
        Self {
            source_id,
            input,
            position: 0,
            max_tokens: CompilerResourceLimits::default().max_tokens,
            cancellation: None,
        }
    }

    /// Creates a lexer governed by explicit resource limits and optional
    /// cooperative cancellation.
    #[must_use]
    pub fn with_limits(
        source_id: SourceId,
        input: &'a [u8],
        limits: CompilerResourceLimits,
        cancellation: Option<&'a CancellationToken>,
    ) -> Self {
        Self {
            source_id,
            input,
            position: 0,
            max_tokens: limits.max_tokens,
            cancellation,
        }
    }

    /// Lexes the entire input into a token vector ending with `Eof`.
    ///
    /// # Errors
    ///
    /// Returns [`LexerError`] if an unrecognized token is encountered.
    pub fn lex_all(&mut self) -> Result<Vec<Token>, LexerError> {
        let mut tokens = Vec::new();
        loop {
            self.check_cancelled()?;
            self.consume_trivia()?;
            if self
                .current_byte()
                .is_some_and(|byte| !is_token_start(byte))
            {
                // The native lexer silently discards bytes that do not begin
                // a recognized token. Installed scripts rely on this for
                // stray backticks and backslashes.
                self.position += 1;
                continue;
            }
            let token = self.next_token()?;
            let is_eof = token.kind == TokenKind::Eof;
            tokens.push(token);
            if tokens.len() > self.max_tokens {
                return Err(LexerError::new(
                    CompilerErrorCode::UnknownStateInCompiler,
                    self.source_id,
                    self.position,
                    self.position,
                    format!(
                        "token stream exceeded configured maximum of {} tokens",
                        self.max_tokens
                    ),
                ));
            }
            if is_eof {
                break;
            }
        }
        Ok(tokens)
    }

    /// Lexes an incomplete editor source with the canonical compiler lexer.
    ///
    /// Invalid tokens are reported and omitted so later valid tokens remain
    /// available. Cancellation and resource-limit failures remain fatal.
    ///
    /// # Errors
    ///
    /// Fails on cancellation or token-count exhaustion.
    pub fn lex_recovering(&mut self) -> Result<RecoveringLexedSource, LexerError> {
        let mut tokens = Vec::new();
        let mut diagnostics = Vec::new();
        let mut trivia = Vec::new();
        loop {
            self.check_cancelled()?;
            self.scan_trivia(Some(&mut trivia))?;
            if self
                .current_byte()
                .is_some_and(|byte| !is_token_start(byte))
            {
                self.position += 1;
                continue;
            }
            match self.next_token() {
                Ok(token) => {
                    let is_eof = token.kind == TokenKind::Eof;
                    tokens.push(token);
                    if tokens.len() > self.max_tokens {
                        return Err(LexerError::new(
                            CompilerErrorCode::UnknownStateInCompiler,
                            self.source_id,
                            self.position,
                            self.position,
                            format!(
                                "token stream exceeded configured maximum of {} tokens",
                                self.max_tokens
                            ),
                        ));
                    }
                    if is_eof {
                        break;
                    }
                }
                Err(error) => {
                    let recovery = error.span.end.max(error.span.start.saturating_add(1));
                    self.position = self.position.max(recovery).min(self.input.len());
                    diagnostics.push(error);
                }
            }
        }
        Ok(RecoveringLexedSource {
            tokens,
            diagnostics,
            trivia,
        })
    }

    fn next_token(&mut self) -> Result<Token, LexerError> {
        if self.position >= self.input.len() {
            return Ok(Token::new(
                TokenKind::Eof,
                Span::new(self.source_id, self.position, self.position),
                "",
            ));
        }

        if self.starts_with_raw_string() {
            return self.lex_raw_string();
        }
        if self.starts_with_hashed_string() {
            return self.lex_hashed_string();
        }

        let start = self.position;
        let current = self.current_byte();
        match current {
            Some(b'0'..=b'9') => self.lex_number(),
            Some(b'.') if self.peek_byte(1).is_some_and(|next| next.is_ascii_digit()) => {
                self.lex_number()
            }
            Some(b'a'..=b'z' | b'A'..=b'Z' | b'_') => self.lex_identifier(),
            Some(b'#') if self.peek_byte(1) == Some(b'[') => self.lex_punctuation(start),
            Some(b'#') => self.lex_hash_identifier_or_error(),
            Some(b'"') => self.lex_string(),
            Some(_) => self.lex_punctuation(start),
            None => Ok(Token::new(
                TokenKind::Eof,
                Span::new(self.source_id, self.position, self.position),
                "",
            )),
        }
    }

    fn consume_trivia(&mut self) -> Result<(), LexerError> {
        self.scan_trivia(None)
    }

    fn scan_trivia(
        &mut self,
        mut trivia: Option<&mut Vec<LexicalTrivia>>,
    ) -> Result<(), LexerError> {
        loop {
            if self.position & 0x0fff == 0 {
                self.check_cancelled()?;
            }
            if self.position >= self.input.len() {
                return Ok(());
            }

            match self.current_byte() {
                Some(b' ' | b'\t' | b'\n' | b'\r') => {
                    let start = self.position;
                    while self
                        .current_byte()
                        .is_some_and(|byte| matches!(byte, b' ' | b'\t' | b'\n' | b'\r'))
                    {
                        self.position += 1;
                    }
                    push_trivia(
                        &mut trivia,
                        LexicalTriviaKind::Whitespace,
                        self.source_id,
                        start,
                        self.position,
                    );
                }
                Some(b'/') if self.peek_byte(1) == Some(b'/') => {
                    let start = self.position;
                    self.position += 2;
                    while let Some(byte) = self.current_byte() {
                        if byte == b'\n' {
                            break;
                        }
                        self.position += 1;
                    }
                    push_trivia(
                        &mut trivia,
                        LexicalTriviaKind::LineComment,
                        self.source_id,
                        start,
                        self.position,
                    );
                }
                Some(b'/') if self.peek_byte(1) == Some(b'*') => {
                    let start = self.position;
                    self.position += 2;
                    while self.position < self.input.len() {
                        if self.current_byte() == Some(b'*') && self.peek_byte(1) == Some(b'/') {
                            self.position += 2;
                            break;
                        }
                        self.position += 1;
                    }
                    push_trivia(
                        &mut trivia,
                        LexicalTriviaKind::BlockComment,
                        self.source_id,
                        start,
                        self.position,
                    );
                }
                _ => return Ok(()),
            }
        }
    }

    fn check_cancelled(&self) -> Result<(), LexerError> {
        if self
            .cancellation
            .is_some_and(CancellationToken::is_cancelled)
        {
            return Err(LexerError::new(
                CompilerErrorCode::UnknownStateInCompiler,
                self.source_id,
                self.position,
                self.position,
                "operation cancelled",
            ));
        }
        Ok(())
    }

    fn lex_number(&mut self) -> Result<Token, LexerError> {
        let start = self.position;
        let mut text = String::new();
        let mut kind = TokenKind::Integer;

        if self.current_byte() == Some(b'.') {
            kind = TokenKind::Float;
            text.push('0');
            text.push('.');
            self.position += 1;
            self.consume_ascii_digits(&mut text);
            self.consume_float_suffix_if_present(&mut kind);
            return self.finish_token(kind, start, self.position, text);
        }

        self.consume_ascii_digits(&mut text);

        if text == "0" {
            match self.current_byte() {
                Some(b'x' | b'X') => {
                    kind = TokenKind::HexInteger;
                    if let Some(prefix) = self.bump_byte() {
                        text.push(char::from(prefix));
                    }
                    while let Some(byte) = self.current_byte() {
                        if byte.is_ascii_hexdigit() {
                            let lowered = if (b'A'..=b'F').contains(&byte) {
                                byte + 32
                            } else {
                                byte
                            };
                            text.push(char::from(lowered));
                            self.position += 1;
                        } else {
                            break;
                        }
                    }
                    return self.finish_token(kind, start, self.position, text);
                }
                Some(b'b' | b'B') => {
                    kind = TokenKind::BinaryInteger;
                    if let Some(prefix) = self.bump_byte() {
                        text.push(char::from(prefix));
                    }
                    while let Some(byte) = self.current_byte() {
                        if matches!(byte, b'0' | b'1') {
                            text.push(char::from(byte));
                            self.position += 1;
                        } else {
                            break;
                        }
                    }
                    return self.finish_token(kind, start, self.position, text);
                }
                Some(b'o' | b'O') => {
                    kind = TokenKind::OctalInteger;
                    if let Some(prefix) = self.bump_byte() {
                        text.push(char::from(prefix));
                    }
                    while let Some(byte) = self.current_byte() {
                        if (b'0'..=b'7').contains(&byte) {
                            text.push(char::from(byte));
                            self.position += 1;
                        } else {
                            break;
                        }
                    }
                    return self.finish_token(kind, start, self.position, text);
                }
                _ => {}
            }
        }

        if self.current_byte() == Some(b'.') {
            kind = TokenKind::Float;
            text.push('.');
            self.position += 1;
            self.consume_ascii_digits(&mut text);
        }

        self.consume_float_suffix_if_present(&mut kind);
        self.finish_token(kind, start, self.position, text)
    }

    fn lex_identifier(&mut self) -> Result<Token, LexerError> {
        let start = self.position;
        let mut text = String::new();
        while let Some(byte) = self.current_byte() {
            if is_identifier_continue(byte) {
                text.push(char::from(byte));
                self.position += 1;
            } else {
                break;
            }
        }
        self.finish_identifier_like_token(start, self.position, text)
    }

    fn lex_hash_identifier_or_error(&mut self) -> Result<Token, LexerError> {
        let start = self.position;
        self.position += 1;

        if !self.current_byte().is_some_and(is_identifier_start) {
            return Err(LexerError::new(
                CompilerErrorCode::EllipsisInIdentifier,
                self.source_id,
                start,
                self.position,
                "invalid preprocessor-like identifier",
            ));
        }

        let mut text = String::from("#");
        while let Some(byte) = self.current_byte() {
            if is_identifier_continue(byte) {
                text.push(char::from(byte));
                self.position += 1;
            } else {
                break;
            }
        }
        self.finish_identifier_like_token(start, self.position, text)
    }

    fn finish_identifier_like_token(
        &self,
        start: usize,
        end: usize,
        text: String,
    ) -> Result<Token, LexerError> {
        if let Some(keyword) = Keyword::from_lexeme(&text) {
            return self.finish_token(TokenKind::Keyword(keyword), start, end, text);
        }
        if text.starts_with('#') {
            return Err(LexerError::new(
                CompilerErrorCode::EllipsisInIdentifier,
                self.source_id,
                start,
                end,
                format!("unknown preprocessor-like identifier {text:?}"),
            ));
        }
        self.finish_token(TokenKind::Identifier, start, end, text)
    }

    fn lex_string(&mut self) -> Result<Token, LexerError> {
        let start = self.position;
        self.position += 1;
        let mut text = String::new();

        while let Some(byte) = self.current_byte() {
            match byte {
                b'\n' => {
                    return Err(LexerError::new(
                        CompilerErrorCode::UnterminatedStringConstant,
                        self.source_id,
                        start,
                        self.position,
                        "unterminated string constant",
                    ));
                }
                b'"' => {
                    self.position += 1;
                    return self.finish_token(TokenKind::String, start, self.position, text);
                }
                b'\\' => {
                    let next = self.peek_byte(1);
                    match next {
                        Some(b'n') => {
                            text.push('\n');
                            self.position += 2;
                        }
                        Some(b'\\') => {
                            text.push('\\');
                            self.position += 2;
                        }
                        Some(b'"') => {
                            text.push('"');
                            self.position += 2;
                        }
                        Some(b'x') => {
                            let first = self.peek_byte(2);
                            let second = self.peek_byte(3);
                            if first.is_none() || second.is_none() {
                                return Err(LexerError::new(
                                    CompilerErrorCode::UnterminatedStringConstant,
                                    self.source_id,
                                    start,
                                    self.input.len(),
                                    "unterminated hexadecimal string escape",
                                ));
                            }
                            let value = parse_upstream_hex_escape(
                                first.unwrap_or_default(),
                                second.unwrap_or_default(),
                            );
                            text.push(char::from(value));
                            self.position += 4;
                        }
                        Some(_) => {
                            self.position += 1;
                        }
                        None => {
                            return Err(LexerError::new(
                                CompilerErrorCode::UnterminatedStringConstant,
                                self.source_id,
                                start,
                                self.input.len(),
                                "unterminated string constant",
                            ));
                        }
                    }
                }
                _ => {
                    text.push(byte_to_text_char(byte));
                    self.position += 1;
                }
            }
        }

        Err(LexerError::new(
            CompilerErrorCode::UnterminatedStringConstant,
            self.source_id,
            start,
            self.input.len(),
            "unterminated string constant",
        ))
    }

    fn lex_raw_string(&mut self) -> Result<Token, LexerError> {
        let start = self.position;
        self.position += 2;
        let mut text = String::new();

        while let Some(byte) = self.current_byte() {
            if byte == b'"' {
                if self.peek_byte(1) == Some(b'"') {
                    text.push('"');
                    self.position += 2;
                    continue;
                }

                self.position += 1;
                return self.finish_token(TokenKind::String, start, self.position, text);
            }

            text.push(byte_to_text_char(byte));
            self.position += 1;
        }

        Err(LexerError::new(
            CompilerErrorCode::UnterminatedStringConstant,
            self.source_id,
            start,
            self.input.len(),
            "unterminated raw string constant",
        ))
    }

    fn lex_hashed_string(&mut self) -> Result<Token, LexerError> {
        let start = self.position;
        self.position += 2;
        let mut cooked_bytes = Vec::new();

        while let Some(byte) = self.current_byte() {
            match byte {
                b'\n' => {
                    return Err(LexerError::new(
                        CompilerErrorCode::UnterminatedStringConstant,
                        self.source_id,
                        start,
                        self.position,
                        "unterminated hashed string constant",
                    ));
                }
                b'"' => {
                    self.position += 1;
                    let lowered = format!(
                        "0x{:x}",
                        nwscript_string_hash_bytes(&cooked_bytes).cast_unsigned()
                    );
                    return self.finish_token(TokenKind::HexInteger, start, self.position, lowered);
                }
                b'\\' => {
                    let next = self.peek_byte(1);
                    match next {
                        Some(b'n') => {
                            cooked_bytes.push(b'\n');
                            self.position += 2;
                        }
                        Some(b'\\') => {
                            cooked_bytes.push(b'\\');
                            self.position += 2;
                        }
                        Some(b'"') => {
                            cooked_bytes.push(b'"');
                            self.position += 2;
                        }
                        Some(b'x') => {
                            let first = self.peek_byte(2);
                            let second = self.peek_byte(3);
                            if first.is_none() || second.is_none() {
                                return Err(LexerError::new(
                                    CompilerErrorCode::UnterminatedStringConstant,
                                    self.source_id,
                                    start,
                                    self.input.len(),
                                    "unterminated hexadecimal hashed-string escape",
                                ));
                            }
                            let value = parse_upstream_hex_escape(
                                first.unwrap_or_default(),
                                second.unwrap_or_default(),
                            );
                            cooked_bytes.push(value);
                            self.position += 4;
                        }
                        Some(_) => {
                            self.position += 1;
                        }
                        None => {
                            return Err(LexerError::new(
                                CompilerErrorCode::UnterminatedStringConstant,
                                self.source_id,
                                start,
                                self.input.len(),
                                "unterminated hashed string constant",
                            ));
                        }
                    }
                }
                _ => {
                    cooked_bytes.push(byte);
                    self.position += 1;
                }
            }
        }

        Err(LexerError::new(
            CompilerErrorCode::UnterminatedStringConstant,
            self.source_id,
            start,
            self.input.len(),
            "unterminated hashed string constant",
        ))
    }

    fn lex_punctuation(&mut self, start: usize) -> Result<Token, LexerError> {
        if self.slice_eq(start, start + 4, b">>>=") {
            self.position += 4;
            return self.finish_token(
                TokenKind::AssignUnsignedShiftRight,
                start,
                self.position,
                ">>>=".to_string(),
            );
        }

        if let Some((kind, text)) = [
            (TokenKind::UnsignedShiftRight, ">>>"),
            (TokenKind::AssignShiftRight, ">>="),
            (TokenKind::AssignShiftLeft, "<<="),
        ]
        .into_iter()
        .find(|(_, text)| self.slice_eq(start, start + text.len(), text.as_bytes()))
        {
            let width = text.len();
            self.position += width;
            return self.finish_token(kind, start, self.position, text.to_string());
        }

        if let Some((kind, text)) = [
            (TokenKind::LogicalAnd, "&&"),
            (TokenKind::LogicalOr, "||"),
            (TokenKind::GreaterEqual, ">="),
            (TokenKind::LessEqual, "<="),
            (TokenKind::NotEqual, "!="),
            (TokenKind::EqualEqual, "=="),
            (TokenKind::ShiftLeft, "<<"),
            (TokenKind::ShiftRight, ">>"),
            (TokenKind::Increment, "++"),
            (TokenKind::Decrement, "--"),
            (TokenKind::AssignMinus, "-="),
            (TokenKind::AssignPlus, "+="),
            (TokenKind::AssignMultiply, "*="),
            (TokenKind::AssignDivide, "/="),
            (TokenKind::AssignModulus, "%="),
            (TokenKind::AssignAnd, "&="),
            (TokenKind::AssignXor, "^="),
            (TokenKind::AssignOr, "|="),
        ]
        .into_iter()
        .find(|(_, text)| self.slice_eq(start, start + text.len(), text.as_bytes()))
        {
            let width = text.len();
            self.position += width;
            return self.finish_token(kind, start, self.position, text.to_string());
        }

        if let Some((kind, ch)) = self.current_byte().and_then(|byte| {
            let kind = match byte {
                b'/' => TokenKind::Divide,
                b'*' => TokenKind::Multiply,
                b'&' => TokenKind::BooleanAnd,
                b'|' => TokenKind::InclusiveOr,
                b'-' => TokenKind::Minus,
                b'{' => TokenKind::LeftBrace,
                b'}' => TokenKind::RightBrace,
                b'(' => TokenKind::LeftParen,
                b')' => TokenKind::RightParen,
                b'[' => TokenKind::LeftSquareBracket,
                b']' => TokenKind::RightSquareBracket,
                b'<' => TokenKind::LessThan,
                b'>' => TokenKind::GreaterThan,
                b'!' => TokenKind::BooleanNot,
                b'=' => TokenKind::Assign,
                b'+' => TokenKind::Plus,
                b'%' => TokenKind::Modulus,
                b';' => TokenKind::Semicolon,
                b',' => TokenKind::Comma,
                b'^' => TokenKind::ExclusiveOr,
                b'~' => TokenKind::Tilde,
                b'.' => TokenKind::StructurePartSpecify,
                b'?' => TokenKind::QuestionMark,
                b':' => TokenKind::Colon,
                b'$' => TokenKind::Dollar,
                b'#' => TokenKind::Hash,
                _ => return None,
            };
            Some((kind, char::from(byte)))
        }) {
            self.position += 1;
            return self.finish_token(kind, start, self.position, ch.to_string());
        }

        Err(LexerError::new(
            CompilerErrorCode::UnexpectedCharacter,
            self.source_id,
            start,
            start.saturating_add(1),
            format!(
                "unexpected character {:?}",
                self.current_byte().map_or('\0', char::from)
            ),
        ))
    }

    fn finish_token(
        &self,
        kind: TokenKind,
        start: usize,
        end: usize,
        text: String,
    ) -> Result<Token, LexerError> {
        if text.len() > MAX_TOKEN_LENGTH {
            return Err(LexerError::new(
                CompilerErrorCode::TokenTooLong,
                self.source_id,
                start,
                end,
                format!("token exceeds maximum length of {MAX_TOKEN_LENGTH} bytes"),
            ));
        }
        Ok(Token::new(
            kind,
            Span::new(self.source_id, start, end),
            text,
        ))
    }

    fn starts_with_raw_string(&self) -> bool {
        matches!(
            (self.current_byte(), self.peek_byte(1)),
            (Some(b'r' | b'R'), Some(b'"'))
        )
    }

    fn starts_with_hashed_string(&self) -> bool {
        matches!(
            (self.current_byte(), self.peek_byte(1)),
            (Some(b'h' | b'H'), Some(b'"'))
        )
    }

    fn consume_ascii_digits(&mut self, output: &mut String) {
        while let Some(byte) = self.current_byte() {
            if byte.is_ascii_digit() {
                output.push(char::from(byte));
                self.position += 1;
            } else {
                break;
            }
        }
    }

    fn consume_float_suffix_if_present(&mut self, kind: &mut TokenKind) {
        if self.current_byte() == Some(b'f') {
            *kind = TokenKind::Float;
            self.position += 1;
        }
    }

    fn current_byte(&self) -> Option<u8> {
        self.input.get(self.position).copied()
    }

    fn peek_byte(&self, ahead: usize) -> Option<u8> {
        self.input.get(self.position.saturating_add(ahead)).copied()
    }

    fn bump_byte(&mut self) -> Option<u8> {
        let byte = self.current_byte()?;
        self.position += 1;
        Some(byte)
    }

    fn slice_eq(&self, start: usize, end: usize, expected: &[u8]) -> bool {
        self.input.get(start..end) == Some(expected)
    }
}

/// Lexes the contents of one source file.
///
/// # Errors
///
/// Returns [`LexerError`] if a recognized token begins but is malformed.
pub fn lex_source(source: &SourceFile) -> Result<Vec<Token>, LexerError> {
    Lexer::new(source.id, source.bytes()).lex_all()
}

/// Lexes one source file with explicit resource limits and cancellation.
///
/// # Errors
///
/// Returns a lexical diagnostic for invalid input, exceeded bounds, or
/// cancellation.
pub fn lex_source_with_limits_and_cancellation(
    source: &SourceFile,
    limits: CompilerResourceLimits,
    cancellation: Option<&CancellationToken>,
) -> Result<Vec<Token>, LexerError> {
    if source.len() > limits.max_source_file_bytes {
        return Err(LexerError::new(
            CompilerErrorCode::UnknownStateInCompiler,
            source.id,
            0,
            source.len(),
            format!(
                "source file contains {} bytes, exceeding configured maximum {}",
                source.len(),
                limits.max_source_file_bytes
            ),
        ));
    }
    Lexer::with_limits(source.id, source.bytes(), limits, cancellation).lex_all()
}

/// Recoveringly lexes one source with compiler tokens, diagnostics, and
/// trivia ranges.
///
/// # Errors
///
/// Returns an error only for cancellation or resource-limit exhaustion.
pub fn lex_source_recovering_with_limits_and_cancellation(
    source: &SourceFile,
    limits: CompilerResourceLimits,
    cancellation: Option<&CancellationToken>,
) -> Result<RecoveringLexedSource, LexerError> {
    if source.len() > limits.max_source_file_bytes {
        return Err(LexerError::new(
            CompilerErrorCode::UnknownStateInCompiler,
            source.id,
            0,
            source.len(),
            format!(
                "source file contains {} bytes, exceeding configured maximum {}",
                source.len(),
                limits.max_source_file_bytes
            ),
        ));
    }
    Lexer::with_limits(source.id, source.bytes(), limits, cancellation).lex_recovering()
}

/// Losslessly lexes one source file for editor analysis.
///
/// This is additive to the native-compatible lexer. It retains trivia,
/// recoverable errors, and bytes the strict compiler intentionally ignores; it
/// does not change [`lex_source`] or any compiler token semantics.
pub fn lex_source_lossless(source: &SourceFile) -> Result<LosslessLexedSource, LexerError> {
    lex_source_lossless_with_limits_and_cancellation(
        source,
        CompilerResourceLimits::default(),
        None,
    )
}

/// Losslessly lexes one source with explicit limits and cancellation.
pub fn lex_source_lossless_with_limits_and_cancellation(
    source: &SourceFile,
    limits: CompilerResourceLimits,
    cancellation: Option<&CancellationToken>,
) -> Result<LosslessLexedSource, LexerError> {
    let recovered =
        lex_source_recovering_with_limits_and_cancellation(source, limits, cancellation)?;
    Ok(make_lossless_lexed_source(
        source.id,
        source.bytes(),
        recovered,
    ))
}

/// Losslessly lexes a byte buffer associated with `source_id`.
pub fn lex_bytes_lossless(
    source_id: SourceId,
    input: &[u8],
) -> Result<LosslessLexedSource, LexerError> {
    let source = SourceFile::new(source_id, "<memory>", input.to_vec());
    lex_source_lossless(&source)
}

/// Losslessly lexes a byte buffer while observing cooperative cancellation.
///
/// This is the cancellable additive counterpart to [`lex_bytes_lossless`]. It
/// shares the exact same lexer and output representation; the token stream,
/// diagnostics, and strict-compiler meaning are unchanged when the operation
/// is not cancelled.
pub fn lex_bytes_lossless_with_cancellation(
    source_id: SourceId,
    input: &[u8],
    cancellation: &CancellationToken,
) -> Result<LosslessLexedSource, LexerError> {
    let source = SourceFile::new(source_id, "<memory>", input.to_vec());
    lex_source_lossless_with_limits_and_cancellation(
        &source,
        CompilerResourceLimits::default(),
        Some(cancellation),
    )
}

fn make_lossless_lexed_source(
    source_id: SourceId,
    input: &[u8],
    recovered: RecoveringLexedSource,
) -> LosslessLexedSource {
    let mut items = Vec::with_capacity(
        recovered.tokens.len() + recovered.trivia.len() + recovered.diagnostics.len(),
    );
    items.extend(
        recovered
            .tokens
            .iter()
            .filter(|&token| token.kind != TokenKind::Eof && token.span.start < token.span.end)
            .cloned()
            .map(LexicalElement::Token),
    );
    items.extend(
        recovered
            .trivia
            .iter()
            .copied()
            .filter(|trivia| trivia.span.start < trivia.span.end)
            .map(LexicalElement::Trivia),
    );
    items.extend(
        recovered
            .diagnostics
            .iter()
            .cloned()
            .map(LexicalElement::Error),
    );
    items.sort_by(|left, right| {
        let left_span = left.span();
        let right_span = right.span();
        left_span
            .start
            .cmp(&right_span.start)
            .then_with(|| right_span.end.cmp(&left_span.end))
            .then_with(|| element_priority(left).cmp(&element_priority(right)))
    });

    let mut elements = Vec::with_capacity(items.len() + input.len());
    let mut cursor = 0usize;
    for item in items {
        let span = item.span();
        let start = span.start.min(input.len());
        let end = span.end.min(input.len());
        if start > cursor {
            append_unknown_bytes(&mut elements, source_id, input, cursor, start);
            cursor = start;
        }
        if end <= cursor {
            // A diagnostic may be zero-width or may overlap a larger
            // malformed-token diagnostic.  Keep zero-width diagnostics but
            // do not duplicate covered bytes.
            if start == end {
                elements.push(item);
            }
            continue;
        }
        elements.push(item);
        cursor = cursor.max(end);
    }
    if cursor < input.len() {
        append_unknown_bytes(&mut elements, source_id, input, cursor, input.len());
    }
    if let Some(eof) = recovered
        .tokens
        .iter()
        .find(|token| token.kind == TokenKind::Eof)
    {
        elements.push(LexicalElement::Token(eof.clone()));
    } else {
        elements.push(LexicalElement::Token(Token::new(
            TokenKind::Eof,
            Span::new(source_id, input.len(), input.len()),
            "",
        )));
    }

    LosslessLexedSource {
        elements,
        tokens: recovered.tokens,
        diagnostics: recovered.diagnostics,
        trivia: recovered.trivia,
    }
}

fn element_priority(element: &LexicalElement) -> u8 {
    match element {
        LexicalElement::Error(_) => 0,
        LexicalElement::Token(_) => 1,
        LexicalElement::Trivia(_) => 2,
        LexicalElement::UnknownByte {
            ..
        } => 3,
    }
}

fn append_unknown_bytes(
    elements: &mut Vec<LexicalElement>,
    source_id: SourceId,
    input: &[u8],
    start: usize,
    end: usize,
) {
    for offset in start..end {
        if let Some(&byte) = input.get(offset) {
            elements.push(LexicalElement::UnknownByte {
                span: Span::new(source_id, offset, offset + 1),
                byte,
            });
        }
    }
}

/// Lexes a byte buffer associated with `source_id`.
///
/// # Errors
///
/// Returns [`LexerError`] if a recognized token begins but is malformed.
pub fn lex_bytes(source_id: SourceId, input: &[u8]) -> Result<Vec<Token>, LexerError> {
    Lexer::new(source_id, input).lex_all()
}

/// Lexes a string slice associated with `source_id`.
///
/// # Errors
///
/// Returns [`LexerError`] if a recognized token begins but is malformed.
pub fn lex_text(source_id: SourceId, input: &str) -> Result<Vec<Token>, LexerError> {
    let bytes =
        nwtypes::encoding::encode_legacy(nwtypes::encoding::LegacyEncoding::Windows1252, input)
            .map_err(|error| {
                LexerError::new(
                    CompilerErrorCode::UnexpectedCharacter,
                    source_id,
                    0,
                    input.len(),
                    format!("NWScript source is not representable as Windows-1252: {error}"),
                )
            })?;
    lex_bytes(source_id, &bytes)
}

fn is_identifier_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

fn is_identifier_continue(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn push_trivia(
    trivia: &mut Option<&mut Vec<LexicalTrivia>>,
    kind: LexicalTriviaKind,
    source_id: SourceId,
    start: usize,
    end: usize,
) {
    if let Some(trivia) = trivia.as_deref_mut() {
        trivia.push(LexicalTrivia {
            kind,
            span: Span::new(source_id, start, end),
        });
    }
}

fn is_token_start(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'_' | b'#'
                | b'"'
                | b'.'
                | b'/'
                | b'*'
                | b'&'
                | b'|'
                | b'-'
                | b'{'
                | b'}'
                | b'('
                | b')'
                | b'['
                | b']'
                | b'<'
                | b'>'
                | b'!'
                | b'='
                | b'+'
                | b'%'
                | b';'
                | b','
                | b'^'
                | b'~'
                | b'?'
                | b':'
                | b'$'
        )
}

fn parse_upstream_hex_escape(first: u8, second: u8) -> u8 {
    let first = hex_nibble(first);
    let second = hex_nibble(second);
    match (first, second) {
        (Some(high), Some(low)) => (high << 4) | low,
        (Some(value), None) => value,
        (None, _) => 0,
    }
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some((byte - b'a') + 10),
        b'A'..=b'F' => Some((byte - b'A') + 10),
        _ => None,
    }
}

fn byte_to_text_char(byte: u8) -> char {
    char::from_u32(u32::from(byte)).unwrap_or('\0')
}

#[cfg(test)]
mod tests {
    use crate::{
        CompilerResourceLimits, Keyword, LexicalElement, LexicalTriviaKind, SourceFile, SourceId,
        TokenKind, lex_bytes, lex_source, lex_source_lossless,
        lex_source_recovering_with_limits_and_cancellation, lex_text, nwscript_string_hash_bytes,
    };

    #[test]
    fn lexes_upstream_keyword_table_entries() {
        let source = SourceFile::new(
            SourceId::new(1),
            "keywords.nss",
            "if #include #define OBJECT_SELF JSON_TRUE __FILE__ ENGINE_STRUCTURE_0",
        );

        let tokens = lex_source(&source);
        let kinds = tokens.ok().map(|items| {
            items
                .into_iter()
                .map(|token| token.kind)
                .collect::<Vec<_>>()
        });

        assert_eq!(
            kinds,
            Some(vec![
                TokenKind::Keyword(Keyword::If),
                TokenKind::Keyword(Keyword::Include),
                TokenKind::Keyword(Keyword::Define),
                TokenKind::Keyword(Keyword::ObjectSelf),
                TokenKind::Keyword(Keyword::JsonTrue),
                TokenKind::Keyword(Keyword::FileMacro),
                TokenKind::Keyword(Keyword::EngineStructureDefinition),
                TokenKind::Eof,
            ])
        );
    }

    #[test]
    fn recovering_lexer_preserves_tokens_after_errors_and_tracks_trivia() {
        let source = SourceFile::new(
            SourceId::new(7),
            "recovery.nss",
            b"// #[nwnrs::event::fake]\n\"unterminated\n#[nwnrs::event::module_load::before]\n"
                .to_vec(),
        );
        let recovered = lex_source_recovering_with_limits_and_cancellation(
            &source,
            CompilerResourceLimits::default(),
            None,
        )
        .expect("recover source");
        assert!(!recovered.diagnostics.is_empty());
        assert!(
            recovered
                .trivia
                .iter()
                .any(|trivia| trivia.kind == LexicalTriviaKind::LineComment)
        );
        assert!(
            recovered
                .tokens
                .iter()
                .any(|token| token.text == "module_load")
        );
    }

    #[test]
    fn recovering_lexer_does_not_treat_raw_string_contents_as_code() {
        let source = SourceFile::new(
            SourceId::new(8),
            "raw.nss",
            br##"
string sValue = r"#[nwnrs::event::fake]";
#[nwnrs::event::object_use::before]
"##
            .to_vec(),
        );
        let recovered = lex_source_recovering_with_limits_and_cancellation(
            &source,
            CompilerResourceLimits::default(),
            None,
        )
        .expect("recover source");
        assert_eq!(
            recovered
                .tokens
                .iter()
                .filter(|token| token.kind == TokenKind::Hash)
                .count(),
            1
        );
    }

    #[test]
    fn lossless_lexer_covers_unknown_bytes_and_preserves_order() {
        let source = SourceFile::new(
            SourceId::new(9),
            "lossless.nss",
            b"int `value\\ = 1;\xff // tail\n".to_vec(),
        );
        let lossless = lex_source_lossless(&source).expect("lossless source");
        assert!(lossless.covers_source(source.len()));
        assert!(lossless.elements.iter().any(|element| matches!(
            element,
            LexicalElement::UnknownByte {
                byte: b'`',
                ..
            }
        )));
        assert!(lossless.elements.iter().any(|element| matches!(
            element,
            LexicalElement::UnknownByte {
                byte: 0xff,
                ..
            }
        )));
        let mut previous = 0;
        for element in &lossless.elements {
            assert!(element.span().start >= previous || element.is_empty());
            previous = previous.max(element.span().end);
        }
    }

    #[test]
    fn lossless_lexer_retains_all_256_byte_values() {
        let bytes: Vec<u8> = (0..=u8::MAX).collect();
        let source = SourceFile::new(SourceId::new(10), "bytes.nss", bytes.clone());
        let lossless = lex_source_lossless(&source).expect("lossless source");
        assert!(lossless.covers_source(bytes.len()));
        let mut reconstructed = Vec::new();
        for element in &lossless.elements {
            let span = element.span();
            if span.start < span.end {
                reconstructed
                    .extend_from_slice(bytes.get(span.start..span.end).unwrap_or_default());
            }
        }
        assert_eq!(reconstructed, bytes);
    }

    #[test]
    fn lexes_comments_numbers_and_operators() {
        let tokens = lex_text(
            SourceId::new(2),
            "// header\n0xAB 0b10 0o77 .42 5.f 6f >>= >>>= && ||",
        );

        let pairs = tokens.ok().map(|items| {
            items
                .into_iter()
                .map(|token| (token.kind, token.text))
                .collect::<Vec<_>>()
        });

        assert_eq!(
            pairs,
            Some(vec![
                (TokenKind::HexInteger, "0xab".to_string()),
                (TokenKind::BinaryInteger, "0b10".to_string()),
                (TokenKind::OctalInteger, "0o77".to_string()),
                (TokenKind::Float, "0.42".to_string()),
                (TokenKind::Float, "5.".to_string()),
                (TokenKind::Float, "6".to_string()),
                (TokenKind::AssignShiftRight, ">>=".to_string()),
                (TokenKind::AssignUnsignedShiftRight, ">>>=".to_string()),
                (TokenKind::LogicalAnd, "&&".to_string()),
                (TokenKind::LogicalOr, "||".to_string()),
                (TokenKind::Eof, "".to_string()),
            ])
        );
    }

    #[test]
    fn ignores_unrecognized_bytes_like_the_native_lexer() {
        let tokens = lex_bytes(SourceId::new(20), b"int `value\\ = 1;\xff");
        let pairs = tokens.ok().map(|items| {
            items
                .into_iter()
                .map(|token| (token.kind, token.text))
                .collect::<Vec<_>>()
        });

        assert_eq!(
            pairs,
            Some(vec![
                (TokenKind::Keyword(Keyword::Int), "int".to_string()),
                (TokenKind::Identifier, "value".to_string()),
                (TokenKind::Assign, "=".to_string()),
                (TokenKind::Integer, "1".to_string()),
                (TokenKind::Semicolon, ";".to_string()),
                (TokenKind::Eof, "".to_string()),
            ])
        );
    }

    #[test]
    fn lexes_strings_raw_strings_and_hashed_strings() {
        let tokens = lex_text(
            SourceId::new(3),
            "\"a\\n\\\"\\\\\\x41\" r\"alpha\"\"beta\" h\"tag\\x3f\"",
        );

        let pairs = tokens.ok().map(|items| {
            items
                .into_iter()
                .map(|token| (token.kind, token.text))
                .collect::<Vec<_>>()
        });

        assert_eq!(
            pairs,
            Some(vec![
                (TokenKind::String, "a\n\"\\A".to_string()),
                (TokenKind::String, "alpha\"beta".to_string()),
                (
                    TokenKind::HexInteger,
                    format!("0x{:x}", nwscript_string_hash_bytes(b"tag?") as u32),
                ),
                (TokenKind::Eof, "".to_string()),
            ])
        );
    }

    #[test]
    fn lowers_hashed_strings_to_exact_upstream_hex_integers() {
        let tokens = lex_text(
            SourceId::new(5),
            "h\"hello\" H\"\" h\"\\\"\\n\\\\\\xFF\\x80\"",
        );
        let pairs = tokens.ok().map(|items| {
            items
                .into_iter()
                .map(|token| (token.kind, token.text))
                .collect::<Vec<_>>()
        });

        assert_eq!(
            pairs,
            Some(vec![
                (TokenKind::HexInteger, "0xf9cc2afc".to_string()),
                (TokenKind::HexInteger, "0x0".to_string()),
                (
                    TokenKind::HexInteger,
                    format!(
                        "0x{:x}",
                        nwscript_string_hash_bytes(&[b'"', b'\n', b'\\', 0xff, 0x80]) as u32
                    ),
                ),
                (TokenKind::Eof, "".to_string()),
            ])
        );
    }

    #[test]
    fn rejects_unknown_hash_prefixed_identifier_like_upstream() {
        let error = lex_text(SourceId::new(4), "#pragma").err();

        assert_eq!(
            error.map(|item| item.code),
            Some(crate::CompilerErrorCode::EllipsisInIdentifier)
        );
    }

    #[test]
    fn lexes_non_utf8_string_bytes_without_rejecting_source() {
        let tokens = lex_bytes(SourceId::new(6), b"\"a\x93\xff\"");
        let string_token = tokens.ok().and_then(|items| {
            items
                .into_iter()
                .find(|token| token.kind == TokenKind::String)
        });

        let codepoints =
            string_token.map(|token| token.text.chars().map(|ch| ch as u32).collect::<Vec<_>>());

        assert_eq!(codepoints, Some(vec![0x61, 0x93, 0xff]));
    }
}
