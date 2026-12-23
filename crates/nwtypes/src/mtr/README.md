# Material definitions

Read a material with `read_mtr`. Texture slots have numeric bindings. Shader
parameters have names and types. Keep those separate when editing, then save with
`write_mtr`.

## Text layout

The format is directive-like, one statement per line:

```text
customshaderVS my_vertex_shader
customshaderFS my_fragment_shader
renderhint NormalAndSpecMapped
texture0 my_diffuse
texture1 my_normal
parameter float Roughness 0.5
parameter float Tint 1.0 0.8 0.7
```
