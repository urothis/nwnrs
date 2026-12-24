# Palette textures

`read_plt` returns a value and a palette layer ID for each pixel. To preview a
color scheme, use `PltRenderSpec`. Keep the original pixel pairs for `write_plt`
so the game can apply other palettes.

## Binary layout

Header size: `24` bytes.

```text
0x00  file_type     [4]   typically "PLT "
0x04  file_version  [4]   typically "V1  "
0x08  unused1       [4]
0x0C  unused2       [4]
0x10  width         u32
0x14  height        u32
```

Pixels follow in rows from bottom to top. Each pixel stores two bytes,
the value followed by the layer ID. Optional trailing data starts after
`width * height * 2` bytes of pixels.
