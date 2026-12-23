# nwbevy

Load Neverwinter Nights models and blueprints in Bevy 0.20. Start with the
[installed model example](examples/README.md) to see a cat from your game files.

## Register the game files

Register the read-only asset source before `DefaultPlugins` so Bevy knows
about `nwn://` when it starts its asset server.

```rust
let source = NwnAssetSourcePlugin::new(NwnInstallConfig::discover()?)?;

App::new()
    .add_plugins(source)
    .add_plugins(DefaultPlugins)
    .add_plugins(NwnBevyPlugins)
    .run();
```

With `install` enabled, discovery checks `NWN_ROOT` and `NWN_HOME`.
Use `from_install_root` or `from_roots` to supply paths. The default language
is English. User `override` takes precedence over installation `ovr` and
standard KEY/BIF archives. Each read uses its own uncached `ResMan`.

The global source excludes modules, HAKs, extra ERFs and NWSync. The crate
loads individual assets. Area and module assembly are still pending.

## Spawn a model

```rust
let world = asset_server.load(
    NwnModelAssetLabel::World.from_asset("nwn://global/c_cat.mdl"),
);
commands.spawn(WorldAssetRoot(world));
```

Use `nwn://global/nw_chicken.utc` for a creature blueprint. Wait for
`AssetEvent::LoadedWithDependencies` before accessing dependent assets.
Instances share meshes, images, materials, clips and graphs. Each gets its
own entities, player and transition state. For picking, inspect `NwnResourceRef`,
`NwnModelNode`, `NwnPrimitiveRef` and `NwnBlueprintRef` on the entity.

## Play an animation

`NwnAnimationCatalog` looks up names without regard to case. Use the returned
node to control playback through Bevy.

```rust
let node = catalog.play(&mut player, &mut transitions, "walk")?;
player.animation_mut(node).repeat().set_speed(1.25);
player.animation_mut(node).seek_to(0.5);
```

Partial tracks keep their authored starting values. Material, light and effect
properties follow the same animation clock.

## Rendering details

- `NwnAssetPlugin` loads assets. `NwnMaterialPlugin` extends `StandardMaterial`.
  Identical PLT palette selections share images. Custom `.shd` programs keep
  their metadata and produce a diagnostic. GLSL translation is unsupported.
- `NwnAnimationPlugin` builds graphs and curves. `SkinnedMesh` uses the four
  strongest normalized weights and dynamic bounds. Unsupported skins report
  a diagnostic and fall back to the CPU.
- `NwnRuntimePlugin` updates shared GPU buffers. Fixed-topology meshes use
  morph targets. Animated UVs and faces use per-instance ranges keyed by `MeshTag`.
- `NwnEffectsPlugin` runs emitters, ribbons, explosion chunks and dangly
  meshes in `FixedUpdate`.
