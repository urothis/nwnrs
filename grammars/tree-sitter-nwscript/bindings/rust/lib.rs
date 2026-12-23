//! Rust bindings for the shared NWScript Tree-sitter grammar.
//!
//! For compilation and name resolution, use `nwscript`'s compiler or `nwlsp`'s
//! semantic model.

#![allow(unsafe_code)]

use tree_sitter::Language;
use tree_sitter_language::LanguageFn;

unsafe extern "C" {
    fn tree_sitter_nwscript() -> *const ();
}

/// The NWScript language function for Tree-sitter.
pub const LANGUAGE: LanguageFn = unsafe { LanguageFn::from_raw(tree_sitter_nwscript) };

/// Returns the NWScript language definition as a runtime [`Language`].
#[must_use]
pub fn language() -> Language {
    LANGUAGE.into()
}

/// Canonical language identifier used by editor integrations.
pub const LANGUAGE_ID: &str = "nwscript";

/// Node types generated from the grammar.
pub const NODE_TYPES: &str = include_str!("../../src/node-types.json");

#[cfg(test)]
mod tests {
    use tree_sitter::{InputEdit, Parser, Point, Query};

    use super::{LANGUAGE, NODE_TYPES};

    #[test]
    fn parses_vanilla_and_extension_constructs() {
        let mut parser = Parser::new();
        parser.set_language(&LANGUAGE.into()).expect("language ABI");
        let tree = parser
            .parse(
                "enum State { Idle, Active }\nvoid f(State value) { return; }",
                None,
            )
            .expect("tree");
        assert!(!tree.root_node().has_error());
        assert!(NODE_TYPES.contains("enum_definition"));
    }

    #[test]
    fn keeps_include_paths_structural() {
        let mut parser = Parser::new();
        parser.set_language(&LANGUAGE.into()).expect("language ABI");
        let tree = parser
            .parse("#include <nwscript>\n#include \"nwnrs\"\n", None)
            .expect("tree");
        assert!(!tree.root_node().has_error());
        let first = tree.root_node().named_child(0).expect("first include");
        assert_eq!(first.kind(), "include_directive");
        assert_eq!(
            first.child_by_field_name("path").map(|node| node.kind()),
            Some("include_path")
        );
        assert_eq!(
            first
                .child_by_field_name("path")
                .and_then(|path| path.named_child(0))
                .map(|node| node.kind()),
            Some("identifier")
        );
    }

    #[test]
    fn compiles_shared_queries() {
        let language = LANGUAGE.into();
        for query in [
            include_str!("../../queries/highlights.scm"),
            include_str!("../../queries/indents.scm"),
            include_str!("../../queries/folds.scm"),
            include_str!("../../queries/locals.scm"),
            include_str!("../../queries/textobjects.scm"),
        ] {
            Query::new(&language, query).expect("shared Tree-sitter query");
        }
    }

    #[test]
    fn token_boundaries_match_rowan_cst_for_valid_source() {
        let source = "void f(int value) { int result = value + 2; return result; }\n";
        let mut parser = Parser::new();
        parser.set_language(&LANGUAGE.into()).expect("language ABI");
        let tree = parser.parse(source, None).expect("tree-sitter tree");
        assert!(!tree.root_node().has_error());

        let rowan = nwlsp::syntax::parse_text(nwscript::compiler::SourceId::new(901), source);
        assert!(
            rowan.diagnostics().is_empty(),
            "Rowan diagnostics: {:?}",
            rowan.diagnostics()
        );

        let mut tree_sitter_tokens = Vec::new();
        collect_tree_sitter_leaves(tree.root_node(), source, &mut tree_sitter_tokens);
        let rowan_tokens = rowan
            .root()
            .descendants_with_tokens()
            .filter_map(|element| element.into_token())
            .filter(|token| {
                !matches!(
                    token.kind(),
                    nwlsp::syntax::SyntaxKind::Whitespace
                        | nwlsp::syntax::SyntaxKind::LineComment
                        | nwlsp::syntax::SyntaxKind::BlockComment
                        | nwlsp::syntax::SyntaxKind::Eof
                        | nwlsp::syntax::SyntaxKind::ErrorToken
                        | nwlsp::syntax::SyntaxKind::Unknown
                )
            })
            .map(|token| {
                let range = token.text_range();
                (
                    usize::from(range.start()),
                    usize::from(range.end()),
                    token.text().to_owned(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(tree_sitter_tokens, rowan_tokens);
    }

    #[test]
    fn accepts_checked_in_nwscript_sources() {
        let mut parser = Parser::new();
        let language = LANGUAGE.into();
        assert!(parser.set_language(&language).is_ok(), "language ABI");
        let mut failures = Vec::new();
        for (name, source) in [
            ("example", include_str!("../../test/fixtures/example.nss")),
            ("broken", include_str!("../../test/fixtures/broken.nss")),
            (
                "strict-control-flow",
                "#include \"x\"\nvoid main() { for (i = 0; i < 3; i += 1) { break; } }",
            ),
            (
                "strict-vector",
                "void main() { vector v = [1.0, 2.0, 3.0]; }",
            ),
            (
                "strict-parameter-defaults",
                "void main(int literal = 1, int negative = -1, int positive = +1) { return; }",
            ),
        ] {
            let Some(tree) = parser.parse(source, None) else {
                failures.push(name.to_string());
                continue;
            };
            if tree.root_node().has_error() {
                failures.push(name.to_string());
            }
        }
        assert!(
            failures.is_empty(),
            "Tree-sitter errors in valid fixtures: {failures:?}"
        );
    }

    #[test]
    fn incremental_same_width_edits_remain_bounded() {
        let mut parser = Parser::new();
        let language = LANGUAGE.into();
        assert!(parser.set_language(&language).is_ok(), "language ABI");
        let mut source = b"void f() { int value = 1; return; }".to_vec();
        let mut tree = parser.parse(&source, None).expect("initial tree");
        let byte = source
            .iter()
            .position(|value| *value == b'1')
            .expect("digit");
        for replacement in b"234567890" {
            *source
                .get_mut(byte)
                .expect("digit position remains in source") = *replacement;
            tree.edit(&InputEdit {
                start_byte:       byte,
                old_end_byte:     byte + 1,
                new_end_byte:     byte + 1,
                start_position:   Point {
                    row:    0,
                    column: byte,
                },
                old_end_position: Point {
                    row:    0,
                    column: byte + 1,
                },
                new_end_position: Point {
                    row:    0,
                    column: byte + 1,
                },
            });
            tree = parser
                .parse(&source, Some(&tree))
                .expect("incremental tree");
            assert!(!tree.root_node().has_error());
        }
    }

    fn collect_tree_sitter_leaves(
        node: tree_sitter::Node<'_>,
        source: &str,
        leaves: &mut Vec<(usize, usize, String)>,
    ) {
        if node.child_count() == 0 {
            let range = node.byte_range();
            leaves.push((range.start, range.end, source[range].to_owned()));
            return;
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            collect_tree_sitter_leaves(child, source, leaves);
        }
    }
}
