# NWN DDS textures

NWN uses a compact 20-byte header. Use `read_dds` and `write_dds` to preserve the
packed mip chain. Decoding produces RGBA8 pixels with the origin at the top left
and leaves the compressed blocks intact.

## Binary layout

NWN header size: `20` bytes.

```text
0x00  width        u32
0x04  height       u32
0x08  channels     u32   (3 => DXT1, 4 => DXT5)
0x0C  linear_size  u32
0x10  alpha_mean   f32
```

Each mip level is stored as packed DXT blocks:

- `DXT1`: 8 bytes per 4x4 block
- `DXT5`: 16 bytes per 4x4 block
