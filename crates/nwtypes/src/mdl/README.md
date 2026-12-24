# Models and animations

Start with `read_model` or `parse_model_bytes` for ASCII or compiled MDL. Choose
the representation that fits the job.

Keep the parsed source for syntax or binary inspection. Use `lower_ascii_model` or
`lower_binary_model` for edits. `validate_semantic_model` checks whether the
result can be compiled for Enhanced Edition.

For previews, use `mdl::scene` to sample animations and bake poses. `mdl::runtime`
resolves appearances and attachments. `write_scene_obj` and
`write_composed_scene_obj` export flattened geometry.

## Example

```rust
use nwtypes::mdl::{
    compile_ascii_model, lower_binary_model, parse_ascii_model,
};

let ascii = parse_ascii_model(
    "\
newmodel demo
setsupermodel demo null
classification character
setanimationscale 1
beginmodelgeom demo
node dummy demo
  parent null
endnode
endmodelgeom demo
donemodel demo
",
)?;
let binary = compile_ascii_model(&ascii)?;
let semantic = lower_binary_model(&binary)?;

assert_eq!(binary.name(), "demo");
assert_eq!(semantic.geometry_name, "demo");
# Ok::<(), nwtypes::mdl::ModelError>(())
```

## Compiling for Enhanced Edition

Each vertex keeps its four strongest weights, normalized. Each mesh can have
up to 64 skin bones, 65,535 generated GPU vertices and 21,845 faces.

`compile_semantic_model` preserves unknown binary controllers as opaque rows.
ASCII has no syntax for these IDs, so ASCII export fails if any remain.
Direct compilation rejects lossy parses. After repairs, validation and
compilation check the current `SemanticModel` fields.

For byte-exact restoration with `restore_compiled_model`, enable
`BinaryToAsciiOptions::embed_original_binary` when calling
`lower_binary_model_to_ascii_with_options`. The embedded copy can be large.

ASCII file and resource readers preserve arbitrary token and comment bytes.
Use the `&str` parser for text you generate in Rust.
