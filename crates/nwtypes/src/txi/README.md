# Texture metadata

Use `read_txi` to inspect texture directives. Edit `TxiFile::directives` to keep
their order and continuation lines. `build_txi_text` and `write_txi` use the
convenience fields only when the directive list is empty.

A line that does not start a directive continues the previous one. The parser
skips blank lines and comments beginning with `#`, `//` or `;`.

```text
channelscale 4 1.0 1.0
0.5
0.25

proceduretype water
alphamean 0.75
```
