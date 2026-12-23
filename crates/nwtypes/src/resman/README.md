# Resource lookup

A `ResRef` pairs a name with a resource type. `ResMan` searches the most recently
added container first. For example, add the game archives before an override
directory so local files win.

Use `contains` to check availability and `demand` to get a lazy `Res`. Inspect
`ResOrigin` to see which source won. `CachePolicy` controls the manager cache.
`Res::read_all` can also retain small decoded payloads.

Directories, files, in-memory data and archives can all supply resources. Use
`lookup_res_type` and `lookup_res_ext` to map extensions and type IDs. Register
additional pairs with `register_custom_res_type`.

## Example

```rust
use nwtypes::{encoding::NwnTextContext, resman::ResMan};

let resman = ResMan::new(64, NwnTextContext::english());
assert!(resman.contents().is_empty());
```
