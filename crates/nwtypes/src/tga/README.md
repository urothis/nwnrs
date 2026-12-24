# TGA images

Keep the parsed image when editing a TGA. It retains the image ID, color map,
storage mode, origin bits, trailing bytes and optional footer.

Decoding gives top-left RGBA8 pixels. Encoding a new image from RGBA8 produces an
uncompressed 32-bit TGA.

## Binary layout

Header size: `18` bytes.

```text
0x00  id_length                    u8
0x01  color_map_type               u8
0x02  image_type                   u8
0x03  color_map_first_entry_index  u16
0x05  color_map_length             u16
0x07  color_map_entry_size         u8
0x08  x_origin                     u16
0x0A  y_origin                     u16
0x0C  width                        u16
0x0E  height                       u16
0x10  pixel_depth                  u8
0x11  image_descriptor             u8
```

Payload structure:

```text
+----------------------+
| 18-byte header       |
+----------------------+
| image ID             | id_length bytes
+----------------------+
| color map            | optional
+----------------------+
| image data           | raw or RLE-packed
+----------------------+
| trailing data        | optional
+----------------------+
| footer               | optional 26-byte TGA 2.0 footer
+----------------------+
```

Footer semantics:

- extension area offset
- developer directory offset
- `TRUEVISION-XFILE.\0` signature
