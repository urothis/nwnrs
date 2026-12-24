//! Parsing of source tokens, interpolations, and `///` documentation.

use crate::{
    diagnostics::MacroError,
    prelude::*,
    rendering::{
        Atom, encode_static, flatten_atom_token, group_close_atom, group_open_atom, render_atoms,
        render_token_trees,
    },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RenderMode {
    Source,
    Documentation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Quantifier {
    ZeroOrMore,
    OneOrMore,
    Optional,
}

#[derive(Debug, Clone)]
pub(crate) enum Node {
    Static {
        bytes: Vec<u8>,
        mode:  RenderMode,
    },
    Binding {
        name: String,
        mode: RenderMode,
        span: Span,
    },
    Repeat {
        body:       Vec<Node>,
        separator:  Option<Vec<u8>>,
        quantifier: Quantifier,
        span:       Span,
    },
    Documentation {
        body: Vec<Node>,
        span: Span,
    },
}

pub(crate) fn parse_nodes(
    tokens: Vec<TokenTree>,
    mode: RenderMode,
) -> Result<Vec<Node>, MacroError> {
    let parser = NodeParser {
        tokens,
        mode,
        static_atoms: Vec::new(),
        nodes: Vec::new(),
    };
    parser.parse()
}

struct NodeParser {
    tokens:       Vec<TokenTree>,
    mode:         RenderMode,
    static_atoms: Vec<Atom>,
    nodes:        Vec<Node>,
}

impl NodeParser {
    fn parse(mut self) -> Result<Vec<Node>, MacroError> {
        let mut position = 0;
        while position < self.tokens.len() {
            if self.mode == RenderMode::Source
                && let Some((documentation, consumed)) =
                    parse_doc_attribute(&self.tokens, position)?
            {
                self.flush_static()?;
                self.nodes
                    .extend(parse_doc_text(&documentation.text, documentation.span)?);
                position += consumed;
                continue;
            }

            let Some(token) = self.tokens.get(position).cloned() else {
                break;
            };
            if is_dollar(&token) {
                self.flush_static()?;
                let Some(next) = self.tokens.get(position + 1).cloned() else {
                    return Err(MacroError::new(
                        token.span(),
                        "nwscript! `$` must be followed by a binding, repetition, or another `$`",
                    ));
                };
                if is_dollar(&next) {
                    self.static_atoms.push(Atom::punct('$'));
                    position += 2;
                    continue;
                }
                if let Some(identifier) = as_identifier(&next) {
                    self.push_dynamic(Node::Binding {
                        name: identifier.to_string(),
                        mode: self.mode,
                        span: next.span(),
                    });
                    position += 2;
                    continue;
                }
                let TokenTree::Group(group) = next else {
                    return Err(MacroError::new(
                        next.span(),
                        "nwscript! `$` must be followed by a binding name or parenthesized \
                         repetition",
                    ));
                };
                if group.delimiter() != Delimiter::Parenthesis {
                    return Err(MacroError::new(
                        group.span(),
                        "nwscript! repetition must use parentheses: `$(...) *`, `$(...) +`, or \
                         `$(...) ?`",
                    ));
                }
                let Some((separator, quantifier, consumed)) =
                    repetition_suffix(&self.tokens, position + 2)
                else {
                    return Err(MacroError::new(
                        group.span(),
                        "nwscript! repetition requires `*`, `+`, or `?` after its group",
                    ));
                };
                let body = parse_nodes(group.stream().into_iter().collect(), self.mode)?;
                let separator = separator
                    .map(|tree| render_token_trees(&[tree], self.mode))
                    .transpose()?;
                self.push_dynamic(Node::Repeat {
                    body,
                    separator,
                    quantifier,
                    span: group.span(),
                });
                position += 2 + consumed;
                continue;
            }

            if let TokenTree::Group(group) = token {
                let open = group_open_atom(&group);
                self.static_atoms.push(open);
                self.flush_static()?;
                let child_nodes = parse_nodes(group.stream().into_iter().collect(), self.mode)?;
                self.nodes.extend(child_nodes);
                self.static_atoms.push(group_close_atom(&group));
                position += 1;
                continue;
            }

            self.static_atoms.extend(flatten_atom_token(&token));
            position += 1;
        }
        self.flush_static()?;
        Ok(self.nodes)
    }

    fn push_dynamic(&mut self, node: Node) {
        self.nodes.push(node);
    }

    fn flush_static(&mut self) -> Result<(), MacroError> {
        if self.static_atoms.is_empty() {
            return Ok(());
        }
        let bytes = render_atoms(&self.static_atoms, self.mode)?;
        self.static_atoms.clear();
        if !bytes.is_empty() {
            self.nodes.push(Node::Static {
                bytes,
                mode: self.mode,
            });
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
struct Documentation {
    text: String,
    span: Span,
}

fn parse_doc_attribute(
    tokens: &[TokenTree],
    position: usize,
) -> Result<Option<(Documentation, usize)>, MacroError> {
    let Some(TokenTree::Punct(hash)) = tokens.get(position) else {
        return Ok(None);
    };
    if hash.as_char() != '#' || hash.spacing() != Spacing::Alone {
        return Ok(None);
    }
    let Some(TokenTree::Group(attribute)) = tokens.get(position + 1) else {
        return Ok(None);
    };
    if attribute.delimiter() != Delimiter::Bracket {
        return Ok(None);
    }
    let parts = attribute.stream().into_iter().collect::<Vec<_>>();
    if parts.len() != 3
        || !parts
            .first()
            .is_some_and(|token| as_identifier(token).is_some_and(|name| name == "doc"))
        || !parts
            .get(1)
            .is_some_and(|token| matches!(token, TokenTree::Punct(punct) if punct.as_char() == '='))
    {
        return Ok(None);
    }
    let Some(TokenTree::Literal(literal)) = parts.get(2) else {
        return Ok(None);
    };
    let parsed = syn::parse_str::<LitStr>(&literal.to_string()).map_err(|error| {
        MacroError::new(
            literal.span(),
            format!("invalid NWScript documentation literal: {error}"),
        )
    })?;
    Ok(Some((
        Documentation {
            text: parsed.value(),
            span: literal.span(),
        },
        2,
    )))
}

fn parse_doc_text(text: &str, span: Span) -> Result<Vec<Node>, MacroError> {
    // `/// foo` arrives at a procedural macro as `#[doc = " foo"]`.  The
    // source builder supplies the canonical `/// ` prefix, so discard the
    // one presentation space inserted by rustc for line documentation.
    let text = text.strip_prefix(' ').unwrap_or(text);
    Ok(vec![Node::Documentation {
        body: parse_doc_fragment(text, span)?,
        span,
    }])
}

/// Parses the prose inside one or more documentation lines. Documentation uses
/// the same `$name`/`$$` vocabulary as source templates, but it arrives as a
/// Rust string literal, so repetitions must be recognized character by
/// character instead of through Rust token groups.
fn parse_doc_fragment(text: &str, span: Span) -> Result<Vec<Node>, MacroError> {
    let mut body = Vec::new();
    let mut static_text = String::new();
    let mut position = 0;
    while position < text.len() {
        let Some(character) = text.get(position..).and_then(|value| value.chars().next()) else {
            break;
        };
        if character == '\n' {
            if !static_text.is_empty() {
                body.push(Node::Static {
                    bytes: encode_static(&static_text)?,
                    mode:  RenderMode::Documentation,
                });
                static_text.clear();
            }
            body.push(Node::Static {
                bytes: b"\n".to_vec(),
                mode:  RenderMode::Documentation,
            });
            position += character.len_utf8();
            continue;
        }
        if character != '$' {
            static_text.push(character);
            position += character.len_utf8();
            continue;
        }
        let next_position = position + character.len_utf8();
        let Some(next) = text
            .get(next_position..)
            .and_then(|value| value.chars().next())
        else {
            return Err(MacroError::new(
                span,
                "nwscript! documentation `$` must be followed by a binding name or another `$`",
            ));
        };
        if next == '$' {
            static_text.push('$');
            position = next_position + next.len_utf8();
            continue;
        }
        if next == '(' {
            if !static_text.is_empty() {
                body.push(Node::Static {
                    bytes: encode_static(&static_text)?,
                    mode:  RenderMode::Documentation,
                });
                static_text.clear();
            }
            let group_start = next_position + next.len_utf8();
            let (group_end, suffix_start) = find_doc_repetition_end(text, group_start, span)?;
            let group_text = text
                .get(group_start..group_end)
                .ok_or_else(|| MacroError::new(span, "invalid documentation repetition range"))?;
            let (separator, quantifier, consumed) =
                doc_repetition_suffix(text, suffix_start, span)?;
            let repeated_body = parse_doc_fragment(group_text, span)?;
            body.push(Node::Repeat {
                body: repeated_body,
                separator,
                quantifier,
                span,
            });
            position = consumed;
            continue;
        }
        if is_identifier_start(next) {
            if !static_text.is_empty() {
                body.push(Node::Static {
                    bytes: encode_static(&static_text)?,
                    mode:  RenderMode::Documentation,
                });
                static_text.clear();
            }
            let mut end = next_position + next.len_utf8();
            while let Some(value) = text
                .get(end..)
                .and_then(|remaining| remaining.chars().next())
            {
                if !is_identifier_continue(value) {
                    break;
                }
                end += value.len_utf8();
            }
            let name = text[next_position..end].to_owned();
            body.push(Node::Binding {
                name,
                mode: RenderMode::Documentation,
                span,
            });
            position = end;
            continue;
        }
        return Err(MacroError::new(
            span,
            "nwscript! documentation `$` must be followed by a binding name or another `$`",
        ));
    }
    if !static_text.is_empty() {
        body.push(Node::Static {
            bytes: encode_static(&static_text)?,
            mode:  RenderMode::Documentation,
        });
    }
    Ok(body)
}

fn find_doc_repetition_end(
    text: &str,
    start: usize,
    span: Span,
) -> Result<(usize, usize), MacroError> {
    let mut depth = 1_usize;
    let mut position = start;
    while position < text.len() {
        let Some(character) = text.get(position..).and_then(|value| value.chars().next()) else {
            break;
        };
        match character {
            '(' => depth = depth.saturating_add(1),
            ')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Ok((position, position + character.len_utf8()));
                }
            }
            _ => {}
        }
        position += character.len_utf8();
    }
    Err(MacroError::new(
        span,
        "nwscript! documentation repetition has an unclosed `(`",
    ))
}

fn doc_repetition_suffix(
    text: &str,
    suffix_start: usize,
    span: Span,
) -> Result<(Option<Vec<u8>>, Quantifier, usize), MacroError> {
    let Some(first) = text
        .get(suffix_start..)
        .and_then(|value| value.chars().next())
    else {
        return Err(MacroError::new(
            span,
            "nwscript! documentation repetition requires `*`, `+`, or `?`",
        ));
    };
    if let Some(quantifier) = char_quantifier(first) {
        // Documentation repetitions without an explicit separator are line
        // oriented: each item becomes another `///` line when the prose
        // builder renders its embedded newline.
        return Ok((
            Some(b"\n".to_vec()),
            quantifier,
            suffix_start + first.len_utf8(),
        ));
    }
    let separator = first.to_string();
    let quantifier_start = suffix_start + first.len_utf8();
    let Some(quantifier_character) = text
        .get(quantifier_start..)
        .and_then(|value| value.chars().next())
    else {
        return Err(MacroError::new(
            span,
            "nwscript! documentation repetition separator must be followed by `*`, `+`, or `?`",
        ));
    };
    let Some(quantifier) = char_quantifier(quantifier_character) else {
        return Err(MacroError::new(
            span,
            "nwscript! documentation repetition requires `*`, `+`, or `?` after its separator",
        ));
    };
    Ok((
        Some(encode_static(&separator)?),
        quantifier,
        quantifier_start + quantifier_character.len_utf8(),
    ))
}

fn char_quantifier(value: char) -> Option<Quantifier> {
    match value {
        '*' => Some(Quantifier::ZeroOrMore),
        '+' => Some(Quantifier::OneOrMore),
        '?' => Some(Quantifier::Optional),
        _ => None,
    }
}

fn repetition_suffix(
    tokens: &[TokenTree],
    position: usize,
) -> Option<(Option<TokenTree>, Quantifier, usize)> {
    let first = tokens.get(position)?;
    if let Some(quantifier) = as_quantifier(first) {
        return Some((None, quantifier, 1));
    }
    let quantifier = as_quantifier(tokens.get(position + 1)?)?;
    Some((Some(first.clone()), quantifier, 2))
}

fn as_quantifier(token: &TokenTree) -> Option<Quantifier> {
    let TokenTree::Punct(punct) = token else {
        return None;
    };
    match punct.as_char() {
        '*' => Some(Quantifier::ZeroOrMore),
        '+' => Some(Quantifier::OneOrMore),
        '?' => Some(Quantifier::Optional),
        _ => None,
    }
}

pub(crate) fn repeated_names(nodes: &[Node]) -> Vec<String> {
    let mut names = Vec::new();
    let mut seen = HashSet::new();
    collect_repeated_names(nodes, &mut names, &mut seen);
    names
}

fn collect_repeated_names(nodes: &[Node], names: &mut Vec<String>, seen: &mut HashSet<String>) {
    for node in nodes {
        match node {
            Node::Binding {
                name, ..
            } => {
                if seen.insert(name.clone()) {
                    names.push(name.clone());
                }
            }
            Node::Repeat {
                body, ..
            } => collect_repeated_names(body, names, seen),
            Node::Static {
                ..
            } => {}
            Node::Documentation {
                body, ..
            } => collect_repeated_names(body, names, seen),
        }
    }
}

fn is_dollar(token: &TokenTree) -> bool {
    matches!(token, TokenTree::Punct(punct) if punct.as_char() == '$')
}

fn as_identifier(token: &TokenTree) -> Option<&Ident> {
    match token {
        TokenTree::Ident(identifier) => Some(identifier),
        _ => None,
    }
}

fn is_identifier_start(value: char) -> bool {
    value.is_ascii_alphabetic() || value == '_'
}

fn is_identifier_continue(value: char) -> bool {
    value.is_ascii_alphanumeric() || value == '_'
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use super::*;

    #[test]
    fn parses_interpolations_and_repetitions() {
        let input = TokenStream2::from_str("void $name() { $($body),* }").expect("tokens");
        let nodes = parse_nodes(input.into_iter().collect(), RenderMode::Source).expect("parse");
        assert!(
            nodes
                .iter()
                .any(|node| matches!(node, Node::Binding { name, .. } if name == "name"))
        );
        assert!(nodes.iter().any(|node| matches!(
            node,
            Node::Repeat {
                quantifier: Quantifier::ZeroOrMore,
                ..
            }
        )));
    }

    #[test]
    fn parses_dynamic_documentation() {
        let input =
            TokenStream2::from_str("#[doc = \"Hello $name\"] void main() {}").expect("tokens");
        let nodes = parse_nodes(input.into_iter().collect(), RenderMode::Source).expect("parse");
        assert!(contains_binding(&nodes, "name", RenderMode::Documentation));
    }

    #[test]
    fn documentation_repetition_defaults_to_line_separator() {
        let nodes = parse_doc_text("$($details)*", Span::call_site()).expect("parse");
        let [
            Node::Documentation {
                body, ..
            },
        ] = nodes.as_slice()
        else {
            panic!("expected documentation node");
        };
        let [
            Node::Repeat {
                body: repeated,
                separator,
                quantifier: Quantifier::ZeroOrMore,
                ..
            },
        ] = body.as_slice()
        else {
            panic!("expected documentation repetition");
        };
        assert_eq!(separator.as_deref(), Some(b"\n".as_slice()));
        assert!(contains_binding(
            repeated,
            "details",
            RenderMode::Documentation
        ));
    }

    #[test]
    fn documentation_repetition_accepts_explicit_separator() {
        let nodes = parse_doc_text("$($details),*", Span::call_site()).expect("parse");
        let [
            Node::Documentation {
                body, ..
            },
        ] = nodes.as_slice()
        else {
            panic!("expected documentation node");
        };
        let [
            Node::Repeat {
                separator, ..
            },
        ] = body.as_slice()
        else {
            panic!("expected documentation repetition");
        };
        assert_eq!(separator.as_deref(), Some(b",".as_slice()));
    }

    #[test]
    fn documentation_repetition_preserves_scalar_and_literal_dollar() {
        let nodes =
            parse_doc_text("prefix $$ $summary $($details)*", Span::call_site()).expect("parse");
        let [
            Node::Documentation {
                body, ..
            },
        ] = nodes.as_slice()
        else {
            panic!("expected documentation node");
        };

        assert!(body.iter().any(|node| {
            matches!(node, Node::Static { bytes, mode: RenderMode::Documentation } if bytes == b"prefix $ ")
        }));
        assert!(contains_binding(body, "summary", RenderMode::Documentation));
        assert!(body.iter().any(|node| matches!(
            node,
            Node::Repeat {
                body,
                separator: Some(separator),
                quantifier: Quantifier::ZeroOrMore,
                ..
            } if separator == b"\n" && contains_binding(body, "details", RenderMode::Documentation)
        )));
    }

    #[test]
    fn nested_repetition_keeps_the_inner_binding_for_inner_iteration() {
        let input = TokenStream2::from_str("$($($items)*)*").expect("tokens");
        let nodes = parse_nodes(input.into_iter().collect(), RenderMode::Source).expect("parse");
        let [
            Node::Repeat {
                body: outer_body,
                quantifier: Quantifier::ZeroOrMore,
                ..
            },
        ] = nodes.as_slice()
        else {
            panic!("expected outer repetition");
        };
        let [
            Node::Repeat {
                body: inner_body,
                quantifier: Quantifier::ZeroOrMore,
                ..
            },
        ] = outer_body.as_slice()
        else {
            panic!("expected inner repetition");
        };
        assert!(contains_binding(inner_body, "items", RenderMode::Source));
    }

    #[test]
    fn rejects_unrepresentable_static_text() {
        let input = TokenStream2::from_str("void main() { \"😀\"; }").expect("tokens");
        let error = parse_nodes(input.into_iter().collect(), RenderMode::Source)
            .expect_err("encoding error");
        assert!(error.message.contains("Windows-1252"));
    }

    fn contains_binding(nodes: &[Node], expected: &str, mode: RenderMode) -> bool {
        nodes.iter().any(|node| match node {
            Node::Binding {
                name,
                mode: actual,
                ..
            } => name == expected && *actual == mode,
            Node::Repeat {
                body, ..
            }
            | Node::Documentation {
                body, ..
            } => contains_binding(body, expected, mode),
            Node::Static {
                ..
            } => false,
        })
    }
}
