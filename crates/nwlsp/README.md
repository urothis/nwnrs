# nwlsp

Run the NWScript language server over standard input and output.

```sh
cargo run -p nwlsp --bin lsp
```

The server finds `nwpkg.toml` and the game installation automatically.
For a loose `.nss` file it follows only local includes reachable from that file.

## Use the analysis library

Apply file and project changes through [`AnalysisHost`](src/analysis/mod.rs).
Query an immutable Salsa snapshot for each request. The parser keeps incomplete
text usable during edits. `nwpkg` resolves dependencies and `nwscript` handles
compilation. The [server](src/server/mod.rs) converts results to LSP messages.

## Test changes

```sh
cargo test -p nwlsp --all-targets
cargo bench -p nwlsp --bench large_workspace
```

The tests launch the server and send real JSON-RPC requests, including
cancellation and malformed messages. The benchmark checks that rapid edits
leave unrelated results cached and keep file and project counts bounded.
