# ERF, MOD, HAK and NWM archives

Open a file with `read_erf_from_file` or pass a stream to `read_erf`. Inspect the
entries directly or add the archive to `ResMan` for resource lookup.

`write_erf_archive` retains entry order and resource list padding. E1 archives record
compression separately for each entry.

## Binary layout

Header size: `160` bytes.

Known outer file types:

- `ERF `
- `MOD `
- `HAK `
- `NWM `

Known versions:

- `V1`
- `E1`

Header shape:

```text
file_type                [4]
file_version             [4]
loc_str_count            i32
loc_string_size          i32
entry_count              i32
offset_to_loc_str        i32
offset_to_key_list       i32
offset_to_resource_list  i32
build_year               i32
build_day                i32
str_ref                  i32
reserved or OID area     remaining header bytes
```

Archive body:

```text
+----------------------+
| 160-byte header      |
+----------------------+
| localized strings    |
+----------------------+
| key list             |
+----------------------+
| resource list        |
+----------------------+
| resource data area   |
+----------------------+
```

Entry-table sizes differ by version:

- key entry
  - `V1`: 24 bytes
  - `E1`: 44 bytes
- resource entry
  - `V1`: 8 bytes
  - `E1`: 16 bytes

`E1` adds optional compression metadata and archive OID support.
