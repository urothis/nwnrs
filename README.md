# nwnrs

![nwnrs logo](assets/logo/icon.svg)

[![License](https://img.shields.io/badge/license-GPL--3.0--only-blue.svg)](https://github.com/urothis/nwnrs#license)
[![CI](https://github.com/urothis/nwnrs/workflows/CI/badge.svg)](https://github.com/urothis/nwnrs/actions)
[![Discord](https://img.shields.io/discord/721439329079263232.svg?label=&logo=discord&logoColor=ffffff&color=7389D8&labelColor=6A7EC2)](https://discord.gg/GGneSqUYHU)

Rust tools and libraries for Neverwinter Nights: Enhanced Edition.

## Try the CLI

```sh
cargo install --git https://github.com/urothis/nwnrs --bin nwnrs
nwnrs inspect adventure.mod
nwnrs compile -g -o out/script.ncs script.nss
```

See the [CLI guide](crates/nwnrs/README.md) for project setup, module editing,
model conversion and NWSync.

## Libraries

| Task | Start here |
| --- | --- |
| Read and edit game files | [nwtypes](crates/nwtypes/README.md) |
| Find installed resources | [install](crates/nwtypes/src/install/README.md) and [resman](crates/nwtypes/src/resman/README.md) |
| Compile, generate or run scripts | [nwscript](crates/nwscript/README.md) and [Rust macros](crates/nwscript/macros/README.md) |
| Manage projects and dependencies | [nwpkg](crates/nwpkg/README.md) |
| Run the language server | [nwlsp](crates/nwlsp/README.md) |
| Parse incomplete scripts | [tree-sitter-nwscript](grammars/tree-sitter-nwscript/README.md) |
| Render models and blueprints | [nwbevy](crates/bevy/README.md) |

## Development

Install [rustup](https://rustup.rs/). Builds, tests and Clippy use the stable release pinned in
[rust-toolchain.toml](rust-toolchain.toml). Formatting uses nightly for the
unstable settings in `rustfmt.toml`. From the workspace root, run

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
rustup toolchain install nightly-2026-07-17 --profile minimal --component rustfmt
cargo +nightly-2026-07-17 fmt --all -- --check
```

Check the Tree-sitter grammar and Node bindings separately.

```bash
npm ci
npm test
npm run test:pack --workspace=@nwnrs/tree-sitter-nwscript
```

Install the language server with
```bash
cargo install --path crates/nwlsp --bin lsp
```

## Tests with installed game data

The normal test suite runs without NWN:EE. To check the shipped models,
archives, scripts and other game files, install NWN:EE and run this from
the workspace root. Set `NWN_ROOT` and `NWN_HOME` if discovery fails.

```bash
cargo test --locked --workspace --features nwbevy/install -- --ignored --skip bytecode_parity --skip native_error_parity
```

The two filters exclude the [C++ reference tests](crates/nwscript/tests/reference/README.md),
which also require a separate compiler checkout. Missing or unreadable game
resources fail the requested tests. Keep game data out of Git and CI artifacts.

## License

[GPL-3.0-only](LICENSE)
