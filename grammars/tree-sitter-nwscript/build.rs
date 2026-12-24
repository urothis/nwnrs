//! Build the generated C parser with the repository's pinned C compiler.

fn main() {
    println!("cargo:rerun-if-changed=src/parser.c");
    println!("cargo:rerun-if-changed=src/tree_sitter/parser.h");
    println!("cargo:rerun-if-changed=src/tree_sitter/alloc.h");
    println!("cargo:rerun-if-changed=src/tree_sitter/array.h");

    cc::Build::new()
        .include("src")
        .file("src/parser.c")
        .warnings(false)
        .compile("tree-sitter-nwscript");
}
