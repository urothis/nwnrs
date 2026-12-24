# nwpkg

`nwpkg.toml` describes a Neverwinter Nights project. An adjacent `nwpkg.lock`
records the manifest hash, pinned dependencies and any data needed to reuse
unchanged files when packing. Even projects without dependencies have a lock.

```toml
[project]
name = "example"
kind = "mod"
language = "polish"

[source]
path = "module"
```

Use `mod` for modules (`module` is accepted on input). The source must stay
inside the project and match the file or directory the project kind expects.
Traversal skips symlinks. Unknown fields and empty names are errors.

Both files use UTF-8. Native resources default to English. Polish uses
Windows-1250, while English, French, German, Italian and Spanish use Windows-1252.
NSS always uses Windows-1252. Changing the language changes the package fingerprint.

## Share includes

Declare dependencies on projects with `kind = "include"`.

```toml
[dependencies]
common = { path = "../shared/nwpkg" }
shared = { git = "https://example.invalid/shared.git", branch = "main" }
release = { git = "https://example.invalid/release.git", tag = "v1", subdir = "nwpkg" }
```

Paths resolve from the declaring manifest. Local edits take effect immediately.
For Git, choose at most one of `rev`, `branch` or `tag`. Omit all three to use
the default branch. Use `subdir` when the package lives below the repository root.

1. Run `nwnrs nwpkg fetch` to pin commits and cache them locally.
2. Run `nwnrs nwpkg update` to preview new pins.
3. Run `nwnrs nwpkg update --apply` to accept the changes atomically.

Builds read pinned commits from the cache. Only explicit fetches and updates
contact Git. Use an SSH agent or credential helper. Equivalent remote URLs
share a cache key. Cleanup checks all registered locks and keeps pins for
missing projects in case their disks are offline.

## Compile a project

Reuse a `ResolvedPackageSession` across requests. It holds source roots,
dependencies, text settings, unsaved files, a shared macro registry and a
cancellation token. Resolution rejects cycles, missing packages and duplicate
NSS filenames, ignoring case. Snapshots limit individual and total file sizes.

Unsaved files participate in source and macro discovery. The strict constructor
rejects files outside the dependency graph. Use `open_with_workspace_overlays`
to filter a workspace-wide map of absolute paths first.

Macros can live in any NSS file. When packing a module, `nwscript::extension`
orders event handlers and removes duplicate subscriptions. The packer compiles
`_nwnrs_init` and `_nwnrs_event` in memory. Only bytecode goes into the archive.

## Save changes

Manifest and lock writes sync a temporary file before replacing the target.
Replacing an existing file requires `force`. Lock snapshots stream SHA-256
hashes and check for cancellation during reads. `NwpkgError` distinguishes
I/O, parsing, validation, missing files and cancellation.

Use `nwtypes` to edit resource contents. `nwpkg` finds the owning files,
including ARE/GIT/GIC companions, checks fingerprints and can roll back a
transaction across loose files and archives.

For faction changes, call `plan_faction_migration` then `stage_faction_migration`.
Both require a single writable module owner. Only documented `Faction` fields
on supported blueprints and GIT instances change. Custom fields stay intact.
