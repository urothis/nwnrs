# tree-sitter-nwscript

Parse NWScript and nwnrs extensions, including incomplete code. Use `nwlsp`
for name resolution and `nwscript` for type checking and compilation.

Rust callers can use `LANGUAGE`, `NODE_TYPES` or `language()`. Build the
Node binding with `node-gyp rebuild`.

## Regenerate the parser

After `npm ci` at the workspace root, run these commands from this directory
using Tree-sitter CLI 0.27.3 and ABI 15.

```sh
npm exec -- tree-sitter generate grammar.js --abi 15
npm exec -- tree-sitter test --grammar-path .
```

Commit `src/parser.c`, `src/node-types.json` and `src/grammar.json` together.

The grammar, queries, generated parser and bindings are licensed under
[GPL-3.0-only](../../LICENSE).
