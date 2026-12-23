# Talk tables

Use `SingleTlk` for one file and `Tlk` for layered lookups. Male and female lookup
chains follow the order you supply. Use `write_tlk_chain` to save a chain.

A string reference is a numeric index. Reading entries lazily keeps those indices
stable. When editing text, leave the sound reference and duration intact to
preserve their original bytes.

## Example

```rust
use std::io::Cursor;

use nwtypes::resman::CachePolicy;
use nwtypes::tlk::{SingleTlk, TlkEntry, read_single_tlk, write_single_tlk};

let mut tlk = SingleTlk::new();
tlk.set_entry(0, TlkEntry::new("Hello there", "hello01", 1.25));

let mut bytes = Cursor::new(Vec::new());
write_single_tlk(&mut bytes, &mut tlk)?;
bytes.set_position(0);

let mut decoded = read_single_tlk(bytes, CachePolicy::Use)?;
let entry = decoded.get(0)?.expect("entry 0 should exist");
assert_eq!(entry.text, "Hello there");
# Ok::<(), Box<dyn std::error::Error>>(())
```

## Binary layout

The format is `TLK V3.0`.

Header:

```text
0x00  "TLK "
0x04  "V3.0"
0x08  language_id     u32
0x0C  entry_count     u32
0x10  string_offset   u32

total header size: 20 bytes
```

Entry descriptors follow immediately:

```text
+----------------------+
| TLK header           | 20 bytes
+----------------------+
| entry descriptor 0   | 40 bytes
+----------------------+
| entry descriptor 1   | 40 bytes
+----------------------+
| ...                  |
+----------------------+
| string blob          | variable
+----------------------+
```

Descriptor shape:

```text
flags                u32
sound_resref[16]     bytes
volume_variance      u32
pitch_variance       u32
string_offset        u32
string_length        u32
sound_length         f32
```

Conceptually, each entry descriptor names a slice inside the trailing string
blob.
