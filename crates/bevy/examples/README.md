# Native Bevy examples

Run from the workspace root with NWN:EE installed. On Linux with X11, use

```sh
cargo run -p nwbevy --example installed_model --features native,install,bevy/x11
```

On macOS use `--features native,install`. Replace `installed_model` with a
name from the table. Pass the model name directly or use `--resource`.

```text
--root PATH       explicit NWN installation root
--user PATH       explicit NWN user root (requires --root)
--resource NAME   model or blueprint resref
--smoke           exit after a short startup run
```

The [asset source](../README.md) uses English by default. Examples that
search for a particular feature fail if no installed model has it.

| Example | Demonstrates |
| --- | --- |
| `static_geometry` | Independent NWN position/UV indices, authored normals, winding, colors, and coordinate basis |
| `installed_model` | A complete `c_cat` model loaded from the global asset source |
| `material_gallery` | Installed representatives for alpha, additive, self-illumination, normal/emissive, PLT, and TXI material data |
| `hierarchy_and_attachments` | Composed model hierarchy, parent transforms, and attachment namespaces |
| `animation_and_skinning` | Native Bevy graph playback and `SkinnedMesh` on `a_ba2` |
| `independent_instances` | Shared world/mesh/material/graph assets with independent players |
| `animated_materials` | Graph-driven alpha, color, and self-illumination channels |
| `animmesh_and_txi` | Installed animmesh data and cyclic TXI atlas metadata |
| `emitters` | Deterministic fixed-step emitter simulation and bounded particle state |
| `ribbons_flares_chunks` | Linked emitters, lens-flare metadata, and explosion chunk inputs |
| `danglymesh` | Deterministic constrained dangling-mesh simulation |
| `blueprint_viewer` | UTC/BIC/UTD/UTP/UTI/UTW blueprint asset loading and model references |
| `model_picking` | Bevy `MeshRayCast` against ordinary `Mesh3d` entities |
| `instancing_stress` | 1,000 `WorldAssetRoot` instances sharing prepared assets |
