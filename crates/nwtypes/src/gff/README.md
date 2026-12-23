# GFF records

Start with `GffRoot` for a structured resource such as a creature, item or module.
Each `GffStruct` stores fields in order. Labels must be unique within a struct.
Keep the original field kind when changing a value.

For area instances use `GitFile`. To combine edits while preserving untouched data
and field order, use `merge_root_preserving_provenance`.

## Example

```rust
use std::io::Cursor;

use nwtypes::{
    encoding::NwnTextContext,
    gff::{GffRoot, GffValue, read_gff_root, write_gff_root},
};

let mut root = GffRoot::new("UTC ");
root.put_value("Tag", GffValue::CExoString("nw_chicken".to_string()))?;

let mut bytes = Cursor::new(Vec::new());
let context = NwnTextContext::english();
write_gff_root(&mut bytes, &root, context)?;
bytes.set_position(0);

let decoded = read_gff_root(&mut bytes, context)?;
assert_eq!(decoded.file_type, "UTC ");
assert_eq!(decoded.fields().len(), 1);
# Ok::<(), nwtypes::gff::GffError>(())
```

## Binary layout

The format is `GFF V3.2`.

```text
0x00  file_type[4]          e.g. "UTC ", "ARE ", "GIT "
0x04  file_version[4]       "V3.2"
0x08  struct_offset         u32
0x0C  struct_count          u32
0x10  field_offset          u32
0x14  field_count           u32
0x18  label_offset          u32
0x1C  label_count           u32
0x20  field_data_offset     u32
0x24  field_data_size       u32
0x28  field_indices_offset  u32
0x2C  field_indices_size    u32
0x30  list_indices_offset   u32
0x34  list_indices_size     u32

total header size: 56 bytes
```

After the header:

```text
+----------------------+
| struct table         | struct_count * 12
+----------------------+
| field table          | field_count * 12
+----------------------+
| label table          | label_count * 16
+----------------------+
| field data blob      | variable
+----------------------+
| field index array    | i32[]
+----------------------+
| list index array     | i32[]
+----------------------+
```

Struct table entry:

```text
i32 id
i32 data_or_offset
i32 field_count
```

Field table entry:

```text
u32 field_kind
i32 label_index
i32 data_or_offset
```

For a single field, the struct stores its field index directly. For multiple
fields, it stores a byte offset into the field-index array.

Small numeric values fit in the field entry itself. List fields point to the
list-index array, struct fields to the struct table, and larger values to the
field-data block.
