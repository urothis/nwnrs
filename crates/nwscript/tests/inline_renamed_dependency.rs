#![cfg(feature = "inline")]
#![allow(missing_docs)]

use std::{fs, process::Command};

#[test]
fn proc_macro_resolves_a_renamed_facade_dependency() {
    let package = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let fixture = package.join("tests/fixtures/renamed-dependency");
    let sandbox = tempfile::tempdir().expect("temporary renamed-dependency fixture");
    // Seed offline resolution with the workspace versions, including any yanked
    // releases.
    fs::copy(
        package.join("../../Cargo.lock"),
        sandbox.path().join("Cargo.lock"),
    )
    .expect("copy workspace lockfile for renamed dependency");
    let manifest = fs::read_to_string(fixture.join("Cargo.toml"))
        .expect("read renamed-dependency manifest")
        .replace(
            "__NWSCRIPT_PATH__",
            &package.display().to_string().replace('\\', "\\\\"),
        );
    fs::write(sandbox.path().join("Cargo.toml"), manifest)
        .expect("write renamed-dependency manifest");
    fs::create_dir(sandbox.path().join("src")).expect("create fixture source directory");
    fs::copy(
        fixture.join("src/lib.rs"),
        sandbox.path().join("src/lib.rs"),
    )
    .expect("copy fixture source");

    let status = Command::new(env!("CARGO"))
        .args(["check", "--quiet", "--offline", "--manifest-path"])
        .arg(sandbox.path().join("Cargo.toml"))
        .env("CARGO_TARGET_DIR", sandbox.path().join("target"))
        .status()
        .expect("run Cargo for renamed-dependency fixture");

    assert!(status.success(), "renamed-dependency fixture failed");
}
