# EXO compressed buffers

Use `read_payload_bytes` for a slice or `read_payload_reader` for a stream. The
result holds the uncompressed data, header and compression settings.

When writing with `write_payload_bytes` or `write_payload_writer`, match the
algorithm header to `None`, `Zlib` or `Zstd`. The writer can reuse the original
bytes if they still decode to the same payload.

## Binary layout

Common prefix:

```text
0x00  magic             u32
0x04  header_version    u32
0x08  algorithm         u32
0x0C  uncompressed_len  u32
```

Then per algorithm:

```text
Algorithm::None
  payload bytes

Algorithm::Zlib
  zlib_header_version u32
  zlib-compressed bytes

Algorithm::Zstd
  zstd_header_version u32
  dictionary_marker   u32
  zstd-compressed bytes
```
