use crate::{Keyword, NwTokenStream, Token, TokenKind};

/// Renders a token stream as canonical generated NWScript source.
///
/// This renderer prioritizes lexical round trips over human formatting.
#[must_use]
pub fn render_nwscript_tokens(stream: &NwTokenStream) -> String {
    render_nwscript_tokens_bytes(stream)
        .into_iter()
        .map(char::from)
        .collect()
}

/// Renders a token stream to exact canonical NWScript source bytes.
///
/// Non-ASCII string payload bytes are emitted as `\xNN`, so generated source
/// remains byte-stable without re-encoding string payloads as UTF-8.
#[must_use]
pub fn render_nwscript_tokens_bytes(stream: &NwTokenStream) -> Vec<u8> {
    render_flat_token_bytes(&stream.clone().into_tokens())
}

#[cfg(feature = "extension")]
pub(crate) fn render_flat_tokens(tokens: &[Token]) -> String {
    render_flat_token_bytes(tokens)
        .into_iter()
        .map(char::from)
        .collect()
}

pub(crate) fn render_flat_token_bytes(tokens: &[Token]) -> Vec<u8> {
    let mut rendered = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        let follows_attribute_hash = tokens
            .get(index.saturating_sub(1))
            .is_some_and(|previous| previous.kind == TokenKind::Hash);
        if index > 0 && !rendered.ends_with(b"\n") && !follows_attribute_hash {
            rendered.push(b' ');
        }
        match token.kind {
            TokenKind::String => render_string_literal(&mut rendered, &token.text),
            _ => rendered.extend(token_text_bytes(&token.text)),
        }
        if matches!(token.kind, TokenKind::Keyword(Keyword::Include)) {
            // The path follows the include token; its newline is emitted below.
        } else if token.kind == TokenKind::String
            && index > 0
            && tokens.get(index - 1).is_some_and(|previous| {
                matches!(previous.kind, TokenKind::Keyword(Keyword::Include))
            })
        {
            rendered.push(b'\n');
        }
    }
    rendered
}

fn render_string_literal(output: &mut Vec<u8>, value: &str) {
    output.push(b'"');
    for byte in token_text_bytes(value) {
        match byte {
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
}

fn token_text_bytes(value: &str) -> impl Iterator<Item = u8> + '_ {
    value
        .chars()
        .map(|character| u8::try_from(u32::from(character)).unwrap_or(b'?'))
}
