# Sound sets

`read_ssf` returns an ordered list of sound slots. The game uses position to
select a sound, so edit entries in place. Each slot pairs a sound resource name
with a talk table reference.

When only the string reference changes, `write_ssf` keeps the original name bytes
if they still match the resource name.

## Binary layout

File properties

- magic: `"SSF "`
- version: `"V1.0"`
- fixed table offset: `40`
- fixed entry size: `20` bytes

Layout:

```text
0x00  "SSF "
0x04  "V1.0"
0x08  entry_count      u32
0x0C  table_offset     u32 == 40
0x10  padding          24 bytes of zero
0x28  entry_offsets    entry_count * u32
0x..  entry data       entry_count * 20 bytes
```

Entry payload:

```text
resref[16]
strref u32
```
