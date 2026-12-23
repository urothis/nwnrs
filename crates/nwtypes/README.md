# nwtypes

Read and write Neverwinter Nights resources in Rust. If you already have
a file, use its format module directly. To find a resource by name, use
`install` to locate the game and `resman` to search its archives and overrides.

## Create a creature record

The four-byte file type includes a trailing space.

```rust
# #[cfg(feature = "gff")]
# {
use nwtypes::gff::{GffRoot, GffValue};

let mut creature = GffRoot::new("UTC ");
creature.put_value("Tag", GffValue::CExoString("nw_chicken".into()))?;
assert_eq!(creature.file_type, "UTC ");
# }
# Ok::<(), Box<dyn std::error::Error>>(())
```

For edits to existing files, `gff::GffDocument` keeps the original bytes.
Saving an untouched document in the same encoding reproduces the input exactly.
Use `gff::semantic` for typed edits or `gff::GitFile` for area instances.

## Choose a module

| Task | Modules |
| --- | --- |
| Open archives or NWSync repositories | `erf`, `key`, `nwsync` |
| Edit tables, dialogue and soundsets | `twoda`, `tlk`, `ssf` |
| Edit tilesets or UI files | `set`, `jui` |
| Load models or assemble areas | `mdl`, `scene` |
| Read textures and materials | `dds`, `plt`, `tga`, `txi`, `mtr` |
| Query multiplayer servers | `masterlist` |
| Decode text and resolve languages | `encoding`, `localization` |
| Read binary data | `io`, `streamext`, `compressedbuf`, `exo` |
| Hash or cache resources | `checksums`, `lru` |
