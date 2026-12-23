//! Opt-in compiler parity tests. See reference/README.md for prerequisites.

use std::{fs, path::Path, process::Command};

type Result = std::result::Result<(), Box<dyn std::error::Error>>;

// Cargo builds ignored tests too. Only start a native build from inside a
// selected test, so neither normal builds nor --all-features link the C++ API.
fn compare(probe: &str) -> Result {
    let source = std::env::var_os("NWNRS_REFERENCE_NWSCRIPT_DIR")
        .ok_or("set NWNRS_REFERENCE_NWSCRIPT_DIR to neverwinter.nim/neverwinter/nwscript")?;
    if !Path::new(&source).is_absolute() || !Path::new(&source).join("compilerapi.cpp").is_file() {
        return Err("expected an absolute reference directory containing compilerapi.cpp".into());
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()?;
    // Share the native build across all probes. Serialize access to the
    // generated manifest and lockfile as well as the game installation.
    static RUN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = RUN.lock()?;
    let dir = root.join("target/reference");
    fs::create_dir_all(&dir)?;
    let manifest = dir.join("Cargo.toml");
    let config = include_str!("reference/Cargo.toml.in");
    if fs::read_to_string(&manifest).ok().as_deref() != Some(config) {
        fs::write(&manifest, config)?;
    }
    fs::copy(root.join("Cargo.lock"), dir.join("Cargo.lock"))?;
    let mut command = Command::new(env!("CARGO"));
    command
        .args(["run", "--release", "--bin", probe, "--manifest-path"])
        .arg(manifest)
        .current_dir(&root)
        .env("CARGO_TARGET_DIR", &dir);
    if probe == "corpus" {
        command.arg("--").arg(
            std::env::var_os("NWNRS_AUDIT_OUTPUT")
                .unwrap_or_else(|| root.join("target/reference/reports").into()),
        );
    }
    if !command.status()?.success() {
        return Err(format!("reference comparison failed for {probe}").into());
    }
    Ok(())
}

#[test]
#[ignore = "requires NWN:EE and the C++ reference compiler"]
fn vanilla_bytecode_parity() -> Result {
    compare("corpus")
}

#[test]
#[ignore = "requires NWN:EE and the C++ reference compiler"]
fn native_error_parity() -> Result {
    compare("diagnostics")
}

#[test]
#[ignore = "requires NWN:EE and the C++ reference compiler"]
fn lowered_bytecode_parity() -> Result {
    compare("extensions")
}
