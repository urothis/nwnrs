# KEY indexes and BIF files

A KEY file maps resource names and types to locations in BIF files. Open the index
with `read_key_table_from_file` or `read_key_table`. A `BifResolver` opens the BIF
filenames stored in the index.

`KeyTable` works as a `ResContainer`. The high bits of each `ResId` select a BIF
and the low bits select a resource within it. Use `write_key_and_bif` to write the
pair.

## KEY layout

Header size: `64` bytes.

Known KEY versions:

- `V1`
- `E1`

Header shape:

```text
0x00  "KEY "
0x04  version
0x08  bif_count              u32
0x0C  key_count              u32
0x10  offset_to_file_table   u32
0x14  offset_to_key_table    u32
0x18  build_year             u32
0x1C  build_day              u32
0x20  remaining header / OID area
```

Body:

```text
+----------------------+
| KEY header           |
+----------------------+
| file table           | one row per BIF
+----------------------+
| filename strings     |
+----------------------+
| key table            | one row per resource
+----------------------+
```

## BIF layout

Known BIF magic:

- `"BIFF"`

Known BIF versions:

- `V1`
- `E1`

Example:

```text
+----------------------+
| BIF header           |
+----------------------+
| variable table       |
+----------------------+
| payload 0            |
+----------------------+
| payload 1            |
+----------------------+
| ...                  |
+----------------------+
```

Each variable-resource row records:

- packed resource id
- byte offset
- stored size
- resource type
- optional `E1` compression metadata
