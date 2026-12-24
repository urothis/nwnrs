#![cfg(feature = "inline")]
#![allow(missing_docs)]

#[test]
fn inline_macro_ui_diagnostics() {
    let tests = trybuild::TestCases::new();
    tests.compile_fail("tests/ui/inline/*.rs");
}
