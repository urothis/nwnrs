#![allow(missing_docs)]
#![cfg(all(
    feature = "erf",
    feature = "gff",
    feature = "install",
    feature = "ssf",
    feature = "tlk",
    feature = "twoda"
))]

mod support;

use std::error::Error;

use support::test_shipped_archive;

#[test]
#[ignore = "requires an installed copy of NWN:EE"]
fn erf_roundtrip() -> Result<(), Box<dyn Error>> {
    test_shipped_archive("erf")
}

#[test]
#[ignore = "requires an installed copy of NWN:EE"]
fn mod_roundtrip() -> Result<(), Box<dyn Error>> {
    test_shipped_archive("mod")
}

#[test]
#[ignore = "requires an installed copy of NWN:EE"]
fn hak_roundtrip() -> Result<(), Box<dyn Error>> {
    test_shipped_archive("hak")
}
