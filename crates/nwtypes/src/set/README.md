# Tileset definitions

`read_set` parses tiles, terrain, crossers, groups, grass and doors. Use section
IDs when editing references. Missing optional settings stay unset.

`build_set_text` returns the text and `write_set` writes a stream. Both rebuild
sections in ascending key order.

## Text layout

`SET` is INI-like and section-oriented.

```text
[GENERAL]
...

[GRASS]
...

[TERRAIN0]
...

[CROSSER0]
...

[PRIMARY RULE0]
...

[TILE0]
...

[TILE0DOOR0]
...

[GROUP0]
...
```
