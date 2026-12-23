#![cfg(feature = "inline")]
#![allow(missing_docs)]

use std::{error::Error, fs};

use nwscript::prelude::*;

type TestResult = Result<(), Box<dyn Error>>;

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

#[test]
fn source_is_a_composable_fragment_with_a_byte_first_api() -> TestResult {
    let source: NwScriptSource = nwscript! {
        void main() {}
    };

    let expected_bytes = source.as_bytes().to_vec();
    assert!(!expected_bytes.is_empty());
    assert!(contains_bytes(&expected_bytes, b"void"));
    assert!(contains_bytes(&expected_bytes, b"main"));
    assert!(source.tokens().flattened_len() > 0);

    let directory = tempfile::tempdir()?;
    let path = directory.path().join("generated.nss");
    source.write_to(&path)?;
    assert_eq!(fs::read(&path)?, expected_bytes);

    assert_eq!(source.into_bytes(), expected_bytes);
    Ok(())
}

#[test]
fn documentation_is_preserved_in_bytes_but_not_semantic_tokens() {
    let plain: NwScriptSource = nwscript! {
        void main() {}
    };
    let documented: NwScriptSource = nwscript! {
        /// This is source documentation.
        void main() {}
    };

    assert!(contains_bytes(
        documented.as_bytes(),
        b"/// This is source documentation."
    ));
    assert_eq!(
        documented.tokens().flattened_len(),
        plain.tokens().flattened_len(),
        "documentation and whitespace are source trivia"
    );
}

#[test]
fn fragments_can_be_composed_without_requiring_a_complete_script() {
    let comment: NwScriptSource = nwscript! {
        /// A standalone documentation fragment.
    };
    let declaration: NwScriptSource = nwscript! {
        void incomplete
    };

    assert!(contains_bytes(
        comment.as_bytes(),
        b"/// A standalone documentation fragment."
    ));
    assert_eq!(comment.tokens().len(), 0);
    assert!(contains_bytes(declaration.as_bytes(), b"void"));
    assert!(contains_bytes(declaration.as_bytes(), b"incomplete"));
}

#[test]
fn nwscript_does_not_consume_the_existing_language_quote_system() {
    let source: NwScriptSource = nwscript! {
        // `$` is the host-side interpolation marker and `$$` is a literal.
        int dollar = $$;
    };

    assert!(contains_bytes(source.as_bytes(), b"int"));
    assert!(contains_bytes(source.as_bytes(), b"$"));
}

#[test]
fn static_whitespace_is_canonical_and_tokens_match_the_emitted_bytes() -> TestResult {
    let compact: NwScriptSource = nwscript! { void main(){int value=1;} };
    let expanded: NwScriptSource = nwscript! {
        void main()
        {
            int value = 1;
        }
    };

    assert_eq!(compact.as_bytes(), expanded.as_bytes());
    let reparsed = NwScriptSource::from_bytes(expanded.as_bytes().to_vec())?;
    assert_eq!(expanded.tokens(), reparsed.tokens());
    Ok(())
}
