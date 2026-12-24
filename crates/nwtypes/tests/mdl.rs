#![allow(missing_docs)]
#![cfg(all(
    feature = "erf",
    feature = "gff",
    feature = "install",
    feature = "mdl",
    feature = "ssf",
    feature = "tlk",
    feature = "twoda"
))]

#[path = "support/mod.rs"]
mod support;

#[path = "mdl/ascii.rs"]
mod ascii;
#[path = "mdl/binary.rs"]
mod binary;
#[path = "mdl/game_corpus.rs"]
mod game_corpus;
#[path = "mdl/scene.rs"]
mod scene;
#[path = "mdl/semantic.rs"]
mod semantic;
