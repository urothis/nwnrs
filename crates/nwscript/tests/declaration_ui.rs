#![cfg(feature = "inline")]
#![allow(missing_docs)]

#[test]
fn declaration_attributes_reject_invalid_contracts() {
    let tests = trybuild::TestCases::new();
    tests.compile_fail("tests/ui/declarations/*.rs");
}
