# NWSync manifests and repositories

A manifest maps resource names to SHA-1 hashes. The repository stores the bytes
for each hash. To list resources you only need the manifest.

Use `read_manifest_file` and `write_manifest_file` for paths, or `read_manifest`
and `write_manifest` for streams. Primary entries store a hash and size. Mapping
entries point to a primary entry. The writer sorts and deduplicates entries.

## Binary layout

Magic: `"NSYM"`

Header:

```text
0x00  magic          [4] == "NSYM"
0x04  version        u32
0x08  entry_count    u32   primary entries
0x0C  mapping_count  u32   alias entries
```

Body:

```text
+----------------------+
| manifest header      |
+----------------------+
| primary entry table  |
+----------------------+
| mapping table        |
+----------------------+
```

Primary entry row:

```text
sha1[20]
size          u32
raw_resref[16]
res_type      u16
```

Mapping row:

```text
target_primary_index  u32
raw_resref[16]
res_type              u16
```

Repository path derivation for payload data uses the hash-tree depth:

```text
data/sha1/aa/bb/<full_sha1>
```

for depth `2`.
