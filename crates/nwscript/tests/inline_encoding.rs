#![cfg(feature = "inline")]
#![allow(missing_docs)]

use std::error::Error;

use nwscript::prelude::*;

type TestResult = Result<(), Box<dyn Error>>;

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

#[test]
fn authored_source_is_emitted_as_exact_windows_1252_bytes() -> TestResult {
    let documentation = NwDocText::new("Café € — naïve")?;
    let source: NwScriptSource = nwscript! {
        /// Café € — naïve
        /// $documentation
        void main() {}
    };

    let bytes = source.as_bytes();
    assert!(contains_bytes(bytes, &[0xe9]));
    assert!(contains_bytes(bytes, &[0x80]));
    assert!(contains_bytes(bytes, &[0x97]));
    assert!(contains_bytes(bytes, b"/// Caf"));
    assert!(!bytes.starts_with(&[0xef, 0xbb, 0xbf]), "no UTF-8 BOM");
    assert!(!bytes.starts_with(&[0xff, 0xfe]), "no UTF-16 BOM");
    Ok(())
}

#[test]
fn string_literals_use_canonical_nwscript_escaping() -> TestResult {
    let value = NwStringLiteral::new("Café € \"quoted\"\n")?;
    let source: NwScriptSource = nwscript! {
        string text = $value;
    };

    let bytes = source.as_bytes();
    assert!(contains_bytes(bytes, b"\\xe9"));
    assert!(contains_bytes(bytes, b"\\x80"));
    assert!(contains_bytes(bytes, b"\\\"quoted\\\""));
    assert!(contains_bytes(bytes, b"\\n"));
    Ok(())
}
