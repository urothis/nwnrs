# nwnrs

Use `nwnrs` to inspect game files, compile NWScript and rebuild modules.
Install from a checkout with `cargo install --path crates/nwnrs` or run
`cargo run -p nwnrs -- <command>`. Each command accepts `--help`.

## Edit a module

```sh
nwnrs inspect adventure.mod
nwnrs unpack adventure.mod -d work/
# Edit the files in work/ before packing.
nwnrs pack work/ rebuilt.mod
```

Keep `nwpkg.lock` with the unpacked files. It records archive order and lets
the packer reuse unchanged content. The same workflow works for HAK files.
Unpacking NCS produces editable `.ncs.asm`. Packing KEY/BIF sets rebuilds
the index and data files.

`inspect` also reads individual resources. PTM, PTT and their JSON versions
use the GFF reader. SET files use the tileset parser. For NCS action names
and missing NDB source references, the command searches the game installation.

## Start a project

```sh
nwnrs new --kind utc my_creature
# Or initialize the current directory as a module
nwnrs init --kind mod
```

Both commands create starter files, `nwpkg.toml` and `nwpkg.lock`.
To share includes, add a dependency relative to the manifest.

```toml
[dependencies]
shared = { path = "../shared/nwpkg" }
```

For [Git dependencies](https://github.com/urothis/nwnrs/blob/main/crates/nwpkg/README.md), run `nwnrs nwpkg fetch` to pin
commits. Preview changes with `nwnrs nwpkg update` and add `--apply` to save them.

## Compile scripts

```sh
nwnrs compile -g -o out/script.ncs script.nss
nwnrs compile -R -d out --graphviz graphs scripts/
nwnrs compile -R --simulate --continue-on-error --diagnostic-format json scripts/
```

- `-o` uses the exact path you give it. `-g` writes a sibling `.ndb`.
  Recompiling without `-g` removes stale debug data.
- `-R` preserves subdirectories under both output roots. Graphs default to SVG.
  `--graphviz-format` also accepts PNG, PDF or DOT in lowercase. Rendering
  requires Graphviz `dot`. Use `--keep-graphviz-dot` to save the source too.
- The last command checks the tree without writing files. It prints one JSON
  record per diagnostic and a final summary. Lines and columns start at 1.
  Any failed input gives a failing exit status.

The compiler searches local files, repeated `--include-dir` paths and package
dependencies before installed resources. Set `--max-include-depth` to limit
nesting. Override game discovery with `--root`, `--user`, `--language` and `--load-ovr`.

Optimization defaults to O1. Choose `--optimization O0` through `O3` or repeat
`--optimization-flag` to replace the preset with a specific set of passes.
The choices are `remove-dead-code`, `remove-dead-branches` and `meld-instructions`.

## Inspect macro expansion

```sh
nwnrs expand --trace-macros script.nss
nwnrs expand -o expanded.nss script.nss
```

`expand` uses the same search paths as `compile`. It resolves includes,
object-like defines, `macro_rules!` and `proc_macro!`, then prints expanded
source to stdout. Traces go to stderr with the location, depth, input and
output of each call. Replacing an existing output requires `--force`.
The input file is always protected.

## Convert models and textures

```sh
nwnrs convert model.mdl model_ascii.mdl
nwnrs convert model_ascii.mdl rebuilt.mdl
nwnrs convert model.mdl model.obj
nwnrs convert --root /path/to/NWN --user /path/to/user creature.utc creature.obj
nwnrs convert image.png image.tga
```

Add `--preserve-compiled-source` to the first command to embed the original
binary in comments. This lets you restore an unchanged model byte for byte.
OBJ export flattens the geometry.

## Manage NWSync content

```sh
nwnrs nwsync write resources/ output.manifest
nwnrs nwsync fetch https://example.com/manifest/abc123 -o repo/
nwnrs nwsync print repo/ --manifest "$SHA1"
nwnrs nwsync prune repo/ --dry-run
```

Review the dry run before removing `--dry-run` to delete unused content.

Rust callers can run the CLI through `main_entry`
and use its process exit code.
