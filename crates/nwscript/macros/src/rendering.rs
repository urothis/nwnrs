//! Canonical token-tree rendering and Windows-1252 validation.

use crate::{diagnostics::MacroError, parser::RenderMode, prelude::*};

#[derive(Debug, Clone)]
pub(crate) struct Atom {
    text:  String,
    kind:  AtomKind,
    joint: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AtomKind {
    Word,
    Literal,
    Punctuation,
    Open,
    Close,
    Hash,
}

impl Atom {
    pub(crate) fn punct(character: char) -> Self {
        Self {
            text:  character.to_string(),
            kind:  if character == '#' {
                AtomKind::Hash
            } else {
                AtomKind::Punctuation
            },
            joint: false,
        }
    }
}

pub(crate) fn flatten_atom_token(token: &TokenTree) -> Vec<Atom> {
    match token {
        TokenTree::Ident(identifier) => vec![Atom {
            text:  identifier.to_string(),
            kind:  AtomKind::Word,
            joint: false,
        }],
        TokenTree::Literal(literal) => vec![Atom {
            text:  literal.to_string(),
            kind:  AtomKind::Literal,
            joint: false,
        }],
        TokenTree::Punct(punct) => vec![Atom {
            text:  punct.as_char().to_string(),
            kind:  if punct.as_char() == '#' {
                AtomKind::Hash
            } else {
                AtomKind::Punctuation
            },
            joint: punct.spacing() == Spacing::Joint,
        }],
        TokenTree::Group(group) => {
            let mut atoms = vec![group_open_atom(group)];
            for child in group.stream() {
                atoms.extend(flatten_atom_token(&child));
            }
            atoms.push(group_close_atom(group));
            atoms
        }
    }
}

pub(crate) fn group_open_atom(group: &Group) -> Atom {
    let character = match group.delimiter() {
        Delimiter::Parenthesis => '(',
        Delimiter::Bracket => '[',
        Delimiter::Brace => '{',
        Delimiter::None => return Atom::punct(' '),
    };
    Atom {
        text:  character.to_string(),
        kind:  AtomKind::Open,
        joint: false,
    }
}

pub(crate) fn group_close_atom(group: &Group) -> Atom {
    let character = match group.delimiter() {
        Delimiter::Parenthesis => ')',
        Delimiter::Bracket => ']',
        Delimiter::Brace => '}',
        Delimiter::None => return Atom::punct(' '),
    };
    Atom {
        text:  character.to_string(),
        kind:  AtomKind::Close,
        joint: false,
    }
}

pub(crate) fn render_token_trees(
    tokens: &[TokenTree],
    mode: RenderMode,
) -> Result<Vec<u8>, MacroError> {
    let mut atoms = Vec::new();
    for token in tokens {
        atoms.extend(flatten_atom_token(token));
    }
    render_atoms(&atoms, mode)
}

pub(crate) fn render_atoms(atoms: &[Atom], _mode: RenderMode) -> Result<Vec<u8>, MacroError> {
    let mut rendered = String::new();
    let mut previous: Option<&Atom> = None;
    let mut include_path = false;
    for atom in atoms {
        if let Some(previous_atom) = previous
            && needs_space(previous_atom, atom)
        {
            rendered.push(' ');
        }
        rendered.push_str(&atom.text);
        if previous.is_some_and(|value| value.text == "#") && atom.text == "include" {
            include_path = true;
        } else if include_path && atom.kind == AtomKind::Literal {
            rendered.push('\n');
            include_path = false;
        }
        previous = Some(atom);
    }
    encode_static(&rendered)
}

fn needs_space(previous: &Atom, current: &Atom) -> bool {
    if previous.joint
        && previous.kind == AtomKind::Punctuation
        && current.kind == AtomKind::Punctuation
    {
        return false;
    }
    if previous.text == "#"
        || current.kind == AtomKind::Close
        || previous.kind == AtomKind::Open
        || current.text == ","
        || current.text == ";"
        || current.text == "."
        || current.text == ":"
        || previous.text == "."
        || previous.text == ":"
    {
        return false;
    }
    if current.kind == AtomKind::Open {
        return previous.kind != AtomKind::Hash;
    }
    if previous.kind == AtomKind::Hash {
        return false;
    }
    matches!(
        (previous.kind, current.kind),
        (
            AtomKind::Word | AtomKind::Literal | AtomKind::Close,
            AtomKind::Word | AtomKind::Literal
        ) | (AtomKind::Punctuation, AtomKind::Word | AtomKind::Literal)
            | (AtomKind::Word | AtomKind::Literal, AtomKind::Punctuation)
            | (AtomKind::Punctuation, AtomKind::Punctuation)
    )
}

pub(crate) fn encode_static(value: &str) -> Result<Vec<u8>, MacroError> {
    encode_legacy(LegacyEncoding::Windows1252, value).map_err(|error| {
        MacroError::without_span(format!(
            "nwscript! static source is not representable as Windows-1252: {error}"
        ))
    })
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use super::*;

    #[test]
    fn renders_hash_include_without_space_after_hash() {
        let input = TokenStream2::from_str("#include \"foo.nss\"").expect("tokens");
        let bytes = render_token_trees(&input.into_iter().collect::<Vec<_>>(), RenderMode::Source)
            .expect("render");
        assert_eq!(bytes, b"#include \"foo.nss\"\n");
    }
}
