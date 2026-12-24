use std::{
    fs,
    path::{Path, PathBuf},
};

fn emit_rerun_inputs(path: &Path) {
    println!("cargo:rerun-if-changed={}", path.display());
    if !path.is_dir() {
        return;
    }

    let mut children = fs::read_dir(path)
        .unwrap_or_else(|error| {
            panic!("read reference source directory {}: {error}", path.display())
        })
        .map(|entry| entry.unwrap_or_else(|error| panic!("read reference source entry: {error}")))
        .map(|entry| entry.path())
        .collect::<Vec<_>>();
    children.sort();
    for child in children {
        emit_rerun_inputs(&child);
    }
}

fn main() {
    const SOURCE_ENV: &str = "NWNRS_REFERENCE_NWSCRIPT_DIR";
    println!("cargo:rerun-if-env-changed={SOURCE_ENV}");
    let source = std::env::var_os(SOURCE_ENV).map(PathBuf::from).unwrap_or_else(|| {
        panic!(
            "set {SOURCE_ENV} to the absolute path of a neverwinter.nim/neverwinter/nwscript checkout"
        )
    });
    assert!(
        source.is_absolute() && source.is_dir(),
        "{SOURCE_ENV} must name an existing absolute source directory: {}",
        source.display()
    );
    let native = source.join("native");

    // The translation units below match neverwinter.nim's compiler.nim. The
    // complete native tree is registered as an input because these units
    // include its headers; source changes must invalidate the reference
    // object rather than silently reusing stale C++ output.
    emit_rerun_inputs(&source.join("compilerapi.cpp"));
    emit_rerun_inputs(&source.join("compilerapi.h"));
    emit_rerun_inputs(&native);

    let files = [
        source.join("compilerapi.cpp"),
        native.join("exostring.cpp"),
        native.join("scriptcompcore.cpp"),
        native.join("scriptcompfinalcode.cpp"),
        native.join("scriptcompidentspec.cpp"),
        native.join("scriptcomplexical.cpp"),
        native.join("scriptcompparsetree.cpp"),
    ];
    let mut build = cc::Build::new();
    build
        .cpp(true)
        .std("c++14")
        .include(&source)
        .include(&native);
    for file in files {
        build.file(file);
    }
    build.compile("neverwinter_nwscript_reference");
}
