use std::{error::Error, fmt};

use crate::{CancellationToken, CompilerResourceLimits, Span, Token, TokenKind};

/// Balanced NWScript delimiter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NwDelimiter {
    /// `( ... )`
    Parenthesis,
    /// `[ ... ]`
    Bracket,
    /// `{ ... }`
    Brace,
}

impl NwDelimiter {
    const fn from_open(kind: &TokenKind) -> Option<Self> {
        match kind {
            TokenKind::LeftParen => Some(Self::Parenthesis),
            TokenKind::LeftSquareBracket => Some(Self::Bracket),
            TokenKind::LeftBrace => Some(Self::Brace),
            _ => None,
        }
    }

    const fn from_close(kind: &TokenKind) -> Option<Self> {
        match kind {
            TokenKind::RightParen => Some(Self::Parenthesis),
            TokenKind::RightSquareBracket => Some(Self::Bracket),
            TokenKind::RightBrace => Some(Self::Brace),
            _ => None,
        }
    }
}

/// Balanced delimiter group in an [`NwTokenStream`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NwTokenGroup {
    /// Delimiter kind.
    pub delimiter:  NwDelimiter,
    /// Span of the opening delimiter.
    pub open_span:  Span,
    /// Span of the closing delimiter.
    pub close_span: Span,
    /// Tokens contained by the delimiters.
    pub stream:     NwTokenStream,
}

impl NwTokenGroup {
    /// Returns the span covering both delimiters and their contents.
    #[must_use]
    pub const fn span(&self) -> Span {
        Span::new(
            self.open_span.source_id,
            self.open_span.start,
            self.close_span.end,
        )
    }
}

/// Leaf token or balanced group in NWScript syntax.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NwTokenTree {
    /// Ordinary lexer token.
    Token(Token),
    /// Balanced delimiter group.
    Group(NwTokenGroup),
}

impl NwTokenTree {
    /// Returns the source span represented by this tree.
    #[must_use]
    pub const fn span(&self) -> Span {
        match self {
            Self::Token(token) => token.span,
            Self::Group(group) => group.span(),
        }
    }
}

/// A balanced NWScript token stream.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NwTokenStream {
    pub(crate) trees: Vec<NwTokenTree>,
}

impl NwTokenStream {
    /// Creates an empty stream.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            trees: Vec::new()
        }
    }

    /// Creates a stream from already balanced trees.
    #[must_use]
    pub fn from_trees(trees: Vec<NwTokenTree>) -> Self {
        Self {
            trees,
        }
    }

    /// Parses lexer tokens into balanced token trees.
    ///
    /// The optional final EOF token is ignored.
    ///
    /// # Errors
    ///
    /// Fails on mismatched, unexpected, or unclosed delimiters.
    pub fn from_tokens(tokens: &[Token]) -> Result<Self, NwTokenStreamError> {
        Self::from_tokens_with_limits_and_cancellation(
            tokens,
            CompilerResourceLimits::default(),
            None,
        )
    }

    /// Parses lexer tokens with explicit resource bounds and cancellation.
    ///
    /// # Errors
    ///
    /// Fails on invalid limits, cancellation, excessive nesting or token count,
    /// and unbalanced delimiters.
    pub fn from_tokens_with_limits_and_cancellation(
        tokens: &[Token],
        limits: CompilerResourceLimits,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Self, NwTokenStreamError> {
        limits
            .validate()
            .map_err(|error| NwTokenStreamError::without_span(error.to_string()))?;
        if tokens.len() > limits.max_tokens {
            return Err(NwTokenStreamError::without_span(format!(
                "token tree input contains {} tokens, exceeding configured maximum {}",
                tokens.len(),
                limits.max_tokens
            )));
        }
        let mut position = 0;
        parse_tree_level(tokens, &mut position, None, 0, limits, cancellation)
    }

    /// Returns the trees in this stream.
    #[must_use]
    pub fn trees(&self) -> &[NwTokenTree] {
        &self.trees
    }

    /// Adds one tree to the end of this stream.
    pub fn push(&mut self, tree: NwTokenTree) {
        self.trees.push(tree);
    }

    /// Adds all trees from another stream.
    pub fn extend(&mut self, stream: Self) {
        self.trees.extend(stream.trees);
    }

    /// Checks whether this stream contains no trees.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.trees.is_empty()
    }

    /// Returns the number of top-level trees.
    #[must_use]
    pub fn len(&self) -> usize {
        self.trees.len()
    }

    /// Returns the flattened token count, including group delimiters.
    #[must_use]
    pub fn flattened_len(&self) -> usize {
        self.trees.iter().map(flattened_tree_len).sum()
    }

    /// Flattens the stream back into ordinary lexer tokens.
    #[must_use]
    pub fn into_tokens(self) -> Vec<Token> {
        let mut tokens = Vec::with_capacity(self.flattened_len());
        flatten_trees(self.trees, &mut tokens);
        tokens
    }
}

/// Failure to construct a balanced [`NwTokenStream`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NwTokenStreamError {
    span:    Option<Span>,
    message: String,
}

impl NwTokenStreamError {
    fn new(span: Span, message: impl Into<String>) -> Self {
        Self {
            span:    Some(span),
            message: message.into(),
        }
    }

    fn without_span(message: impl Into<String>) -> Self {
        Self {
            span:    None,
            message: message.into(),
        }
    }

    /// Returns the most relevant source span, when known.
    #[must_use]
    pub const fn span(&self) -> Option<Span> {
        self.span
    }

    /// Returns the human-readable diagnostic.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for NwTokenStreamError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl Error for NwTokenStreamError {}

fn parse_tree_level(
    tokens: &[Token],
    position: &mut usize,
    expected: Option<(NwDelimiter, Span)>,
    depth: usize,
    limits: CompilerResourceLimits,
    cancellation: Option<&CancellationToken>,
) -> Result<NwTokenStream, NwTokenStreamError> {
    if depth > limits.max_syntax_nesting {
        return Err(NwTokenStreamError::without_span(format!(
            "token-tree nesting exceeded configured maximum of {}",
            limits.max_syntax_nesting
        )));
    }
    let mut trees = Vec::new();
    while let Some(token) = tokens.get(*position) {
        if *position & 0x0fff == 0 && cancellation.is_some_and(CancellationToken::is_cancelled) {
            return Err(NwTokenStreamError::without_span("operation cancelled"));
        }
        if token.kind == TokenKind::Eof {
            break;
        }
        if let Some(delimiter) = NwDelimiter::from_close(&token.kind) {
            let Some((expected_delimiter, _)) = expected else {
                return Err(NwTokenStreamError::new(
                    token.span,
                    "unexpected closing delimiter",
                ));
            };
            if delimiter != expected_delimiter {
                return Err(NwTokenStreamError::new(
                    token.span,
                    "mismatched closing delimiter",
                ));
            }
            *position += 1;
            return Ok(NwTokenStream::from_trees(trees));
        }
        if let Some(delimiter) = NwDelimiter::from_open(&token.kind) {
            let open_span = token.span;
            *position += 1;
            let stream = parse_tree_level(
                tokens,
                position,
                Some((delimiter, open_span)),
                depth + 1,
                limits,
                cancellation,
            )?;
            let Some(close) = tokens.get(position.saturating_sub(1)) else {
                return Err(NwTokenStreamError::new(
                    open_span,
                    "unclosed token delimiter",
                ));
            };
            trees.push(NwTokenTree::Group(NwTokenGroup {
                delimiter,
                open_span,
                close_span: close.span,
                stream,
            }));
            continue;
        }
        trees.push(NwTokenTree::Token(token.clone()));
        *position += 1;
    }

    if let Some((_, open_span)) = expected {
        return Err(NwTokenStreamError::new(
            open_span,
            "unclosed token delimiter",
        ));
    }
    Ok(NwTokenStream::from_trees(trees))
}

fn flatten_trees(trees: Vec<NwTokenTree>, output: &mut Vec<Token>) {
    for tree in trees {
        match tree {
            NwTokenTree::Token(token) => output.push(token),
            NwTokenTree::Group(group) => {
                output.push(delimiter_token(group.delimiter, true, group.open_span));
                flatten_trees(group.stream.trees, output);
                output.push(delimiter_token(group.delimiter, false, group.close_span));
            }
        }
    }
}

fn flattened_tree_len(tree: &NwTokenTree) -> usize {
    match tree {
        NwTokenTree::Token(_) => 1,
        NwTokenTree::Group(group) => 2 + group.stream.flattened_len(),
    }
}

fn delimiter_token(delimiter: NwDelimiter, opening: bool, span: Span) -> Token {
    let (kind, text) = match (delimiter, opening) {
        (NwDelimiter::Parenthesis, true) => (TokenKind::LeftParen, "("),
        (NwDelimiter::Parenthesis, false) => (TokenKind::RightParen, ")"),
        (NwDelimiter::Bracket, true) => (TokenKind::LeftSquareBracket, "["),
        (NwDelimiter::Bracket, false) => (TokenKind::RightSquareBracket, "]"),
        (NwDelimiter::Brace, true) => (TokenKind::LeftBrace, "{"),
        (NwDelimiter::Brace, false) => (TokenKind::RightBrace, "}"),
    };
    Token::new(kind, span, text)
}
