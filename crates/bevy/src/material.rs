//! NWN material state and texture adaptation for Bevy's custom material path.
//!
//! Bevy's [`StandardMaterial`] owns the native PBR path. The small NWN
//! extension below carries only Aurora values that do not have a direct Bevy
//! equivalent yet.

use std::{collections::BTreeMap, marker::PhantomData};

use bevy::{
    app::App,
    asset::{Asset, AssetApp, AssetId, Assets, Handle, embedded_asset},
    color::Color,
    image::Image,
    material::AlphaMode,
    math::Vec4,
    pbr::{ExtendedMaterial, MaterialExtension, StandardMaterial},
    prelude::Resource,
    reflect::{Reflect, std_traits::ReflectDefault},
    render::{
        render_resource::{AsBindGroup, ShaderType},
        storage::ShaderBuffer,
    },
    shader::ShaderRef,
};
use nwtypes::mdl::{
    NwnMaterial, NwnMaterialTextureRole, ResolvedMaterialSlot, ResolvedSceneMaterial,
};

use crate::{
    NwnDiagnostic,
    runtime::{NWN_MAX_AMBIENT_LIGHTS, NWN_MAX_DYNAMIC_LIGHTS, NwnLight, NwnLightSelection},
};

/// Embedded shader path used by [`NwnRenderMaterial`].
pub const NWN_MATERIAL_SHADER_PATH: &str = "embedded://nwbevy/shaders/nwn_material.wesl";

/// Embedded vertex shader that activates the exceptional animmesh storage
/// path only for primitives whose graph-evaluated pose requires it.
pub const NWN_MATERIAL_VERTEX_SHADER_PATH: &str =
    "embedded://nwbevy/shaders/nwn_material_vertex.wesl";

/// One NWN point-light record in the material's fixed-size uniform payload.
///
/// `position_radius.w == 0` represents an unlimited-radius light. The
/// multiplier is signed so negative lights can subtract their contribution in
/// the shader without needing a separate render path.
#[derive(Debug, Clone, Copy, PartialEq, Reflect, ShaderType)]
pub struct NwnLightUniform {
    /// World-space point-light position and influence radius.
    pub position_radius:  Vec4,
    /// RGB light color and signed authored multiplier.
    pub color_multiplier: Vec4,
    /// Whether this light is ambient-only. Dynamic/recipient filtering and
    /// negative contribution have already been resolved before packing.
    pub ambient_only:     f32,
}

impl Default for NwnLightUniform {
    fn default() -> Self {
        Self {
            position_radius:  Vec4::ZERO,
            color_multiplier: Vec4::ZERO,
            ambient_only:     0.0,
        }
    }
}

impl NwnLightUniform {
    /// Packs one runtime light at an explicit world-space position.
    #[must_use]
    pub fn from_nwn_at(light: &NwnLight, position: [f32; 3]) -> Self {
        let multiplier = finite_light_value(light.multiplier);
        let multiplier = if light.negative {
            -multiplier.abs()
        } else {
            multiplier
        };
        let [x, y, z] = position;
        let [red, green, blue] = light.color;
        Self {
            position_radius:  Vec4::new(
                finite_light_value(x),
                finite_light_value(y),
                finite_light_value(z),
                if light.radius.is_finite() && light.radius > 0.0 {
                    light.radius
                } else {
                    0.0
                },
            ),
            color_multiplier: Vec4::new(
                finite_light_value(red),
                finite_light_value(green),
                finite_light_value(blue),
                multiplier,
            ),
            ambient_only:     f32::from(light.ambient_only),
        }
    }

    /// Packs one runtime light at the origin.
    ///
    /// This convenience exists for headless callers that do not have entity
    /// transforms. Render-world code should use [`Self::from_nwn_at`] with the
    /// corresponding entity's propagated [`bevy::prelude::GlobalTransform`]
    /// position.
    #[must_use]
    pub fn from_nwn(light: &NwnLight) -> Self {
        Self::from_nwn_at(light, [0.0; 3])
    }
}

/// Fixed-size ambient/static and dynamic light arrays uploaded for each NWN
/// primitive through the shared instance storage buffer.
///
/// The arrays deliberately use four entries each. Keeping the payload in The
/// counts make all unused slots shader-inert and keep the layout portable
/// across Bevy's supported rendering backends.
#[derive(Debug, Clone, Copy, PartialEq, Reflect, ShaderType)]
pub struct NwnLightUniforms {
    /// Ambient-only and non-dynamic lights.
    pub ambient: [NwnLightUniform; NWN_MAX_AMBIENT_LIGHTS],
    /// Dynamic lights eligible for dynamic geometry.
    pub dynamic: [NwnLightUniform; NWN_MAX_DYNAMIC_LIGHTS],
    /// Number of valid ambient and dynamic records in the arrays.
    pub counts:  Vec4,
}

impl Default for NwnLightUniforms {
    fn default() -> Self {
        Self {
            ambient: [NwnLightUniform::default(); NWN_MAX_AMBIENT_LIGHTS],
            dynamic: [NwnLightUniform::default(); NWN_MAX_DYNAMIC_LIGHTS],
            counts:  Vec4::ZERO,
        }
    }
}

impl NwnLightUniforms {
    /// Packs the selected indices returned by
    /// [`crate::runtime::select_nwn_lights`].
    ///
    /// Selection indices outside `lights` are ignored. This keeps stale or
    /// externally supplied selections safe and leaves the corresponding
    /// uniform slots zero-padded.
    #[must_use]
    pub fn from_selection(lights: &[NwnLight], selection: &NwnLightSelection) -> Self {
        let mut packed = Self::default();
        for (slot, (_, light)) in selection
            .ambient
            .iter()
            .copied()
            .filter_map(|index| lights.get(index).map(|light| (index, light)))
            .take(NWN_MAX_AMBIENT_LIGHTS)
            .enumerate()
        {
            if let Some(destination) = packed.ambient.get_mut(slot) {
                *destination = NwnLightUniform::from_nwn(light);
                packed.counts.x += 1.0;
            }
        }
        for (slot, (_, light)) in selection
            .dynamic
            .iter()
            .copied()
            .filter_map(|index| lights.get(index).map(|light| (index, light)))
            .take(NWN_MAX_DYNAMIC_LIGHTS)
            .enumerate()
        {
            if let Some(destination) = packed.dynamic.get_mut(slot) {
                *destination = NwnLightUniform::from_nwn(light);
                packed.counts.y += 1.0;
            }
        }
        packed
    }

    /// Packs selected indices while taking world positions from a parallel
    /// light-position slice. Missing positions fall back to the light's
    /// stored position.
    #[must_use]
    pub fn from_selection_at(
        lights: &[NwnLight],
        positions: &[[f32; 3]],
        selection: &NwnLightSelection,
    ) -> Self {
        let mut packed = Self::default();
        for (slot, (index, light)) in selection
            .ambient
            .iter()
            .copied()
            .filter_map(|index| lights.get(index).map(|light| (index, light)))
            .take(NWN_MAX_AMBIENT_LIGHTS)
            .enumerate()
        {
            if let Some(destination) = packed.ambient.get_mut(slot) {
                *destination = NwnLightUniform::from_nwn_at(
                    light,
                    positions.get(index).copied().unwrap_or([0.0; 3]),
                );
                packed.counts.x += 1.0;
            }
        }
        for (slot, (index, light)) in selection
            .dynamic
            .iter()
            .copied()
            .filter_map(|index| lights.get(index).map(|light| (index, light)))
            .take(NWN_MAX_DYNAMIC_LIGHTS)
            .enumerate()
        {
            if let Some(destination) = packed.dynamic.get_mut(slot) {
                *destination = NwnLightUniform::from_nwn_at(
                    light,
                    positions.get(index).copied().unwrap_or([0.0; 3]),
                );
                packed.counts.y += 1.0;
            }
        }
        packed
    }
}

fn finite_light_value(value: f32) -> f32 {
    if value.is_finite() { value } else { 0.0 }
}

/// Registers the built-in NWN material shader in Bevy's embedded asset source.
///
/// The application should call this before creating a material or adding
/// [`bevy::pbr::MaterialPlugin::<NwnRenderMaterial>`]. The function is kept
/// separate from the material type so callers that only use the headless
/// conversion helpers do not need to construct a Bevy app.
pub fn register_nwn_material_shader(app: &mut App) {
    embedded_asset!(app, "shaders/nwn_material.wesl");
    embedded_asset!(app, "shaders/nwn_material_vertex.wesl");
}

// ShaderBuffer now consumes raw bytes. Keep WGSL alignment and padding,
// especially the trailing padding in each NwnLightUniform.
#[allow(
    clippy::expect_used,
    reason = "a growable Vec can hold every encoded record"
)]
pub(crate) fn storage_buffer<T>(records: &[T]) -> ShaderBuffer
where
    [T]: ShaderType + bevy::render::render_resource::encase::internal::WriteInto,
{
    let mut bytes = bevy::render::render_resource::encase::StorageBuffer::new(Vec::<u8>::new());
    bytes
        .write(records)
        .expect("encode storage array into a growable buffer");
    ShaderBuffer::from(bytes.into_inner())
}

/// Expanded animmesh corner in the shared exceptional GPU pose buffer.
#[derive(Clone, Copy, Debug, Default, PartialEq, ShaderType)]
pub(crate) struct NwnAnimMeshGpuVertex {
    pub position: Vec4,
    pub normal:   Vec4,
    pub uv:       Vec4,
}

/// Private allocation/upload state for graph-evaluated animmesh poses that
/// cannot use Bevy's native morph targets.
#[derive(Resource, Debug)]
pub(crate) struct NwnAnimMeshBuffer {
    pub handle:   Handle<ShaderBuffer>,
    pub vertices: Vec<NwnAnimMeshGpuVertex>,
    pub dirty:    bool,
}

impl Default for NwnAnimMeshBuffer {
    fn default() -> Self {
        Self {
            handle:   nwn_animmesh_buffer_handle(),
            vertices: vec![NwnAnimMeshGpuVertex::default()],
            dirty:    false,
        }
    }
}

/// Instance-local NWN material payload in the shared GPU storage buffer.
///
/// The scalar fields are laid out as `vec4`s and the fixed-size light arrays
/// use `ShaderType`, so the CPU payload and WGSL storage-array stride are
/// identical on every backend. The owning
/// [`crate::runtime::NwnMaterialInstanceState`] remains the reflected
/// ECS representation; this type is only the packed GPU form.
#[derive(Clone, Copy, Debug, Default, PartialEq, ShaderType)]
pub struct NwnMaterialBufferEntry {
    /// RGB node color and effective alpha.
    pub color_alpha:       Vec4,
    /// RGB self-illumination color and a reserved lane.
    pub self_illumination: Vec4,
    /// Material light multiplier, node radius, and reserved lanes.
    pub light_radius:      Vec4,
    /// Exceptional animmesh `(offset, count, enabled, reserved)`.
    pub animmesh:          Vec4,
    /// Selected Aurora-only lights for this primitive. Ordinary positive
    /// point lights stay on Bevy's clustered native light path.
    pub lights:            NwnLightUniforms,
}

/// Allocates stable `MeshTag` slots when Bevy instantiates a
/// [`bevy::world_serialization::WorldAsset`]. Untagged materials use neutral
/// slot zero. Model slots start at one and remain reserved for the lifetime of
/// this resource.
#[derive(Resource, Debug)]
pub struct NwnMaterialBuffer {
    /// Shared `ShaderBuffer` referenced by every NWN material extension.
    pub handle:    Handle<ShaderBuffer>,
    /// CPU-side mirror used to rebuild the storage payload after changes.
    pub entries:   Vec<NwnMaterialBufferEntry>,
    /// Next never-before-used slot.
    pub next_slot: u32,
    /// Whether the CPU mirror needs to be uploaded.
    pub dirty:     bool,
}

impl Default for NwnMaterialBuffer {
    fn default() -> Self {
        Self {
            handle:    nwn_material_buffer_handle(),
            entries:   vec![NwnMaterialBufferEntry::default()],
            next_slot: 1,
            dirty:     false,
        }
    }
}

impl NwnMaterialBuffer {
    /// Allocates a stable slot and grows the CPU mirror when necessary.
    pub fn allocate_slot(&mut self) -> u32 {
        let slot = self.next_slot;
        self.next_slot = self.next_slot.saturating_add(1);
        self.ensure_slot(slot);
        slot
    }

    /// Ensures that `slot` can be addressed by the WGSL storage array.
    pub fn ensure_slot(&mut self, slot: u32) {
        let required = usize::try_from(slot)
            .ok()
            .and_then(|slot| slot.checked_add(1))
            .unwrap_or(usize::MAX);
        if required > self.entries.len() {
            self.entries
                .resize(required, NwnMaterialBufferEntry::default());
        }
        if slot >= self.next_slot {
            self.next_slot = slot.saturating_add(1);
        }
    }

    /// Updates one entry and marks the shared asset for upload.
    pub fn set_entry(&mut self, slot: u32, entry: NwnMaterialBufferEntry) {
        self.ensure_slot(slot);
        let Some(destination) = usize::try_from(slot)
            .ok()
            .and_then(|slot| self.entries.get_mut(slot))
        else {
            return;
        };
        if *destination != entry {
            *destination = entry;
            self.dirty = true;
        }
    }
}

/// Returns the stable handle used by all loader-created NWN material
/// extensions. The material plugin registers the matching UUID asset once.
#[must_use]
pub fn nwn_material_buffer_handle() -> Handle<ShaderBuffer> {
    Handle::default()
}

fn nwn_animmesh_buffer_handle() -> Handle<ShaderBuffer> {
    Handle::Uuid(
        bevy::asset::uuid::Uuid::from_u128(0x91c1_05de_63f3_4cee_91f9_83d5_f4e8_b732),
        PhantomData,
    )
}

/// Initializes the single shared material storage asset.
pub fn initialize_nwn_material_buffer(app: &mut App) {
    // RenderPlugin's StoragePlugin normally initializes this asset type. Do
    // not call `init_asset` a second time: Bevy intentionally replaces the
    // `Assets<T>` resource when doing so, which would detach the render-world
    // storage asset collection.
    if !app.world().contains_resource::<Assets<ShaderBuffer>>() {
        app.init_asset::<ShaderBuffer>();
    }
    app.init_resource::<NwnMaterialBuffer>();
    app.init_resource::<NwnAnimMeshBuffer>();
    let handle = app.world().resource::<NwnMaterialBuffer>().handle.clone();
    let mut buffers = app.world_mut().resource_mut::<Assets<ShaderBuffer>>();
    if buffers.get(&handle).is_none() {
        let _ = buffers.insert(
            AssetId::Uuid {
                uuid: AssetId::<ShaderBuffer>::DEFAULT_UUID,
            },
            storage_buffer(&[NwnMaterialBufferEntry::default()]),
        );
    }
    let animmesh = app.world().resource::<NwnAnimMeshBuffer>().handle.clone();
    let mut buffers = app.world_mut().resource_mut::<Assets<ShaderBuffer>>();
    if buffers.get(&animmesh).is_none() {
        let _ = buffers.insert(
            animmesh.id(),
            storage_buffer(&[NwnAnimMeshGpuVertex::default()]),
        );
    }
}

/// Aurora-specific material values uploaded alongside Bevy's
/// [`StandardMaterial`]. Diffuse, emissive, normal, alpha, and shadow data
/// intentionally live on the native material; this block carries only NWN
/// values that have no direct Bevy equivalent yet.
#[derive(Debug, Clone, Copy, PartialEq, Reflect, ShaderType)]
pub struct NwnMaterialUniform {
    /// Aurora ambient RGB and a reserved lane. Texture transforms belong to
    /// Bevy's [`StandardMaterial::uv_transform`] and are shared by every
    /// native texture role.
    pub ambient: Vec4,
}

impl Default for NwnMaterialUniform {
    fn default() -> Self {
        Self {
            ambient: Vec4::ONE
        }
    }
}

/// Image handles selected for the standard NWN material texture roles.
#[derive(Debug, Clone, Default)]
pub struct NwnMaterialTextureHandles {
    /// Diffuse/base-color image.
    pub diffuse:      Option<Handle<Image>>,
    /// Tangent-space normal image.
    pub normal:       Option<Handle<Image>>,
    /// Specular image.
    pub specular:     Option<Handle<Image>>,
    /// Roughness image, retained for future lighting implementations.
    pub roughness:    Option<Handle<Image>>,
    /// Height/parallax image, retained for future lighting implementations.
    pub height:       Option<Handle<Image>>,
    /// Emissive/self-illumination image.
    pub emissive:     Option<Handle<Image>>,
    /// Whether the diffuse TXI asks for additive source blending.
    diffuse_additive: bool,
}

/// Adds NWN properties to [`StandardMaterial`] starting at binding 100. The
/// extension keeps its own specular map because Bevy gates that field behind a
/// feature. Roughness and height use `metallic_roughness_texture` and
/// `depth_map`.
#[derive(Asset, AsBindGroup, Reflect, Debug, Clone)]
#[reflect(Default, Debug, Clone)]
pub struct NwnMaterialExtension {
    /// Aurora-specific uniform payload.
    #[uniform(100)]
    pub uniform:                NwnMaterialUniform,
    /// NWN specular map (the native specular-texture feature is optional).
    #[texture(101)]
    #[sampler(102)]
    #[dependency]
    pub specular_texture:       Option<Handle<Image>>,
    /// Shared per-primitive state storage buffer.
    #[storage(103, read_only)]
    #[dependency]
    pub instance_buffer:        Handle<ShaderBuffer>,
    /// Shared exceptional animmesh pose buffer.
    #[storage(104, read_only)]
    #[dependency]
    pub animmesh_buffer:        Handle<ShaderBuffer>,
    /// Resolved MTR resource, when present, retained for diagnostics and
    /// inspection because custom shader stages cannot be translated
    /// automatically.
    pub mtr_resource:           Option<String>,
    /// MTR-selected custom vertex shader resource, if authored.
    pub custom_vertex_shader:   Option<String>,
    /// MTR-selected custom geometry shader resource, if authored.
    pub custom_geometry_shader: Option<String>,
    /// MTR-selected custom fragment shader resource, if authored.
    pub custom_fragment_shader: Option<String>,
}

impl Default for NwnMaterialExtension {
    fn default() -> Self {
        Self {
            uniform:                NwnMaterialUniform::default(),
            specular_texture:       None,
            instance_buffer:        nwn_material_buffer_handle(),
            animmesh_buffer:        nwn_animmesh_buffer_handle(),
            mtr_resource:           None,
            custom_vertex_shader:   None,
            custom_geometry_shader: None,
            custom_fragment_shader: None,
        }
    }
}

/// Native Bevy material used by NWN model instances.
pub type NwnRenderMaterial = ExtendedMaterial<StandardMaterial, NwnMaterialExtension>;

impl MaterialExtension for NwnMaterialExtension {
    fn vertex_shader() -> ShaderRef {
        NWN_MATERIAL_VERTEX_SHADER_PATH.into()
    }

    fn fragment_shader() -> ShaderRef {
        NWN_MATERIAL_SHADER_PATH.into()
    }

    // Keep the base StandardMaterial prepass and shadow shaders. The
    // extension only changes the forward lighting result and therefore does
    // not require a second depth/normal/shadow implementation.
    fn enable_prepass() -> bool {
        true
    }

    fn enable_shadows() -> bool {
        true
    }
}

/// Builds an [`ExtendedMaterial`] from a [`StandardMaterial`] and the images in
/// `image_handles`, keyed by texture role. For each missing or stale optional
/// texture, Bevy uses its fallback image and the converter adds a warning to
/// `diagnostics`.
#[must_use]
pub fn material_from_nwn(
    material: &NwnMaterial,
    assets: Option<&ResolvedSceneMaterial>,
    image_handles: &BTreeMap<NwnMaterialTextureRole, Handle<Image>>,
    diagnostics: &mut Vec<NwnDiagnostic>,
) -> NwnRenderMaterial {
    let render_hint = effective_render_hint(material, assets);
    let texture_handles = texture_handles_from_assets(assets, image_handles, diagnostics);
    let alpha = finite_clamped(material.alpha, 1.0);
    let diffuse = finite_color(material.diffuse, [0.8, 0.8, 0.8]);
    let ambient = finite_color(material.ambient, [1.0, 1.0, 1.0]);
    let specular = finite_color(material.specular, [0.0, 0.0, 0.0]);
    let alpha_mode = if material.tilefade != 0 {
        AlphaMode::Blend
    } else if texture_handles.diffuse_additive {
        // The WebGL renderer applies the diffuse binding's TXI `blending
        // additive` directive at draw time.  AlphaMode::Add is Bevy's
        // equivalent and keeps the setting scoped to this material instance.
        AlphaMode::Add
    } else {
        nwn_alpha_mode(alpha, material.transparency_hint, render_hint.as_deref())
    };
    let uv_transform = texture_rotation(material.rotate_texture);
    let [diffuse_red, diffuse_green, diffuse_blue] = diffuse;
    let [ambient_red, ambient_green, ambient_blue] = ambient;
    let [specular_red, specular_green, specular_blue] = specular;
    let shininess = finite_nonnegative(material.shininess, 0.0);
    let base = StandardMaterial {
        base_color: Color::linear_rgba(diffuse_red, diffuse_green, diffuse_blue, alpha),
        base_color_texture: texture_handles.diffuse,
        // The source self-illumination value is carried by the reflected
        // per-primitive state. White here preserves emissive texture sampling
        // while allowing the state value to be changed independently per
        // WorldAsset instance.
        emissive: Color::linear_rgba(1.0, 1.0, 1.0, 1.0).into(),
        emissive_texture: texture_handles.emissive,
        metallic_roughness_texture: texture_handles.roughness,
        normal_map_texture: texture_handles.normal,
        depth_map: texture_handles.height,
        alpha_mode,
        // Aurora stores a Phong exponent; this monotonic mapping preserves
        // the authored gloss ordering while using Bevy's native BRDF.
        perceptual_roughness: (1.0 / (1.0 + shininess)).clamp(0.089, 1.0),
        reflectance: specular
            .iter()
            .copied()
            .fold(0.0_f32, f32::max)
            .clamp(0.0, 1.0),
        specular_tint: Color::linear_rgba(specular_red, specular_green, specular_blue, 1.0),
        uv_transform: affine_from_uv_transform(uv_transform),
        fog_enabled: true,
        ..Default::default()
    };
    let extension = NwnMaterialExtension {
        uniform:                NwnMaterialUniform {
            ambient: Vec4::new(ambient_red, ambient_green, ambient_blue, 0.0),
        },
        specular_texture:       texture_handles.specular,
        instance_buffer:        nwn_material_buffer_handle(),
        animmesh_buffer:        nwn_animmesh_buffer_handle(),
        mtr_resource:           assets
            .and_then(|assets| assets.mtr.as_ref().map(|mtr| mtr.resolved.to_string())),
        custom_vertex_shader:   assets.and_then(|assets| {
            assets
                .mtr
                .as_ref()
                .and_then(|mtr| mtr.material.custom_shader_vs.clone())
        }),
        custom_geometry_shader: assets.and_then(|assets| {
            assets
                .mtr
                .as_ref()
                .and_then(|mtr| mtr.material.custom_shader_gs.clone())
        }),
        custom_fragment_shader: assets.and_then(|assets| {
            assets
                .mtr
                .as_ref()
                .and_then(|mtr| mtr.material.custom_shader_fs.clone())
        }),
    };
    if extension.custom_vertex_shader.is_some()
        || extension.custom_geometry_shader.is_some()
        || extension.custom_fragment_shader.is_some()
    {
        let resource = extension
            .mtr_resource
            .clone()
            .or_else(|| material.material_name.clone());
        diagnostics.push(NwnDiagnostic::warning(
            "material.custom_shader.unsupported",
            "custom NWN shader stages are retained as metadata; the built-in WGSL extension is \
             used",
            resource,
        ));
    }
    ExtendedMaterial {
        base,
        extension,
    }
}

/// Checks whether an imported primitive should cast and receive native Bevy
/// shadows, respectively.
///
/// Aurora's explicit shadow flag controls both directions. Alpha-masked
/// geometry can use Bevy's native shadow pass, while sorted/additive surfaces
/// must not cast an opaque shadow. The latter may still receive shadows when
/// the authored material enables them.
#[cfg(any(feature = "install", test))]
pub(crate) fn nwn_shadow_policy(
    material: &NwnMaterial,
    assets: Option<&ResolvedSceneMaterial>,
) -> (bool, bool) {
    let receives = material.render_enabled && material.shadow_enabled;
    if !receives {
        return (false, false);
    }
    let render_hint = effective_render_hint(material, assets);
    let alpha_mode = if material.tilefade != 0 {
        AlphaMode::Blend
    } else if diffuse_uses_additive_blending(assets) {
        AlphaMode::Add
    } else {
        nwn_alpha_mode(
            finite_clamped(material.alpha, 1.0),
            material.transparency_hint,
            render_hint.as_deref(),
        )
    };
    let casts = matches!(
        alpha_mode,
        AlphaMode::Opaque | AlphaMode::Mask(_) | AlphaMode::AlphaToCoverage
    );
    (casts, true)
}

fn effective_render_hint(
    material: &NwnMaterial,
    assets: Option<&ResolvedSceneMaterial>,
) -> Option<String> {
    assets
        .and_then(|assets| assets.render_hint.clone())
        .or_else(|| {
            assets.and_then(|assets| {
                assets
                    .mtr
                    .as_ref()
                    .and_then(|mtr| mtr.material.render_hint.clone())
            })
        })
        .or_else(|| material.render_hint.clone())
}

#[cfg(any(feature = "install", test))]
fn diffuse_uses_additive_blending(assets: Option<&ResolvedSceneMaterial>) -> bool {
    assets.is_some_and(|assets| {
        assets.slots.iter().any(|slot| {
            slot.role == NwnMaterialTextureRole::Diffuse
                && texture_directive_is(slot, "blending", "additive")
        })
    })
}

fn affine_from_uv_transform(transform: Vec4) -> bevy::math::Affine2 {
    bevy::math::Affine2::from_cols_array(&[
        transform.x,
        transform.y,
        -transform.y,
        transform.x,
        transform.z,
        transform.w,
    ])
}

/// Chooses Bevy's render phase for NWN transparency and render hints.
#[must_use]
pub fn nwn_alpha_mode(alpha: f32, transparency_hint: i32, render_hint: Option<&str>) -> AlphaMode {
    let hint = render_hint.unwrap_or_default().to_ascii_lowercase();
    if hint.contains("mask") || hint.contains("cutout") || hint.contains("alphatest") {
        return AlphaMode::Mask(0.5);
    }
    if hint.contains("add") || hint.contains("lighten") || hint.contains("glow") {
        return AlphaMode::Add;
    }
    if transparency_hint != 0 || alpha < 0.999_999 {
        AlphaMode::Blend
    } else {
        AlphaMode::Opaque
    }
}

fn texture_handles_from_assets(
    assets: Option<&ResolvedSceneMaterial>,
    image_handles: &BTreeMap<NwnMaterialTextureRole, Handle<Image>>,
    diagnostics: &mut Vec<NwnDiagnostic>,
) -> NwnMaterialTextureHandles {
    let mut handles = NwnMaterialTextureHandles::default();
    let Some(assets) = assets else {
        return handles;
    };
    for slot in &assets.slots {
        let Some(resolved) = slot.resolved.as_ref() else {
            if slot.missing.is_some() {
                diagnostics.push(NwnDiagnostic::warning(
                    "material.texture.missing",
                    format!("material texture {} was not resolved", slot.texture.name),
                    Some(slot.texture.name.clone()),
                ));
            }
            continue;
        };
        let Some(handle) = image_handles.get(&slot.role).cloned() else {
            diagnostics.push(NwnDiagnostic::warning(
                "material.texture.handle_missing",
                format!(
                    "material texture {} has no image handle for resolved {}",
                    slot.texture.name, resolved.resolved
                ),
                Some(slot.texture.name.clone()),
            ));
            continue;
        };
        assign_texture_handle(&mut handles, slot, handle);
    }
    handles
}

fn assign_texture_handle(
    handles: &mut NwnMaterialTextureHandles,
    texture: &ResolvedMaterialSlot,
    handle: Handle<Image>,
) {
    match texture.role {
        NwnMaterialTextureRole::Diffuse => {
            if handles.diffuse.is_none() {
                handles.diffuse = Some(handle);
            }
            handles.diffuse_additive |= texture_directive_is(texture, "blending", "additive");
        }
        NwnMaterialTextureRole::Normal => {
            if handles.normal.is_none() {
                handles.normal = Some(handle);
            }
        }
        NwnMaterialTextureRole::Specular => {
            if handles.specular.is_none() {
                handles.specular = Some(handle);
            }
        }
        NwnMaterialTextureRole::Roughness => {
            if handles.roughness.is_none() {
                handles.roughness = Some(handle);
            }
        }
        NwnMaterialTextureRole::Height => {
            if handles.height.is_none() {
                handles.height = Some(handle);
            }
        }
        NwnMaterialTextureRole::Emissive if handles.emissive.is_none() => {
            handles.emissive = Some(handle);
        }
        _ => {}
    }
}

fn texture_directive_is(texture: &ResolvedMaterialSlot, name: &str, value: &str) -> bool {
    texture.txi.as_ref().is_some_and(|txi| {
        txi.directive(name).is_some_and(|directive| {
            directive
                .first_argument()
                .is_some_and(|argument| argument.eq_ignore_ascii_case(value))
        })
    })
}

fn texture_rotation(rotation: i32) -> Vec4 {
    match rotation.rem_euclid(4) {
        1 => Vec4::new(0.0, 1.0, 1.0, 0.0),
        2 => Vec4::new(-1.0, 0.0, 1.0, 1.0),
        3 => Vec4::new(0.0, -1.0, 0.0, 1.0),
        _ => Vec4::new(1.0, 0.0, 0.0, 0.0),
    }
}

fn finite_color(value: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    let [red, green, blue] = value;
    let [fallback_red, fallback_green, fallback_blue] = fallback;
    [
        finite_clamped(red, fallback_red),
        finite_clamped(green, fallback_green),
        finite_clamped(blue, fallback_blue),
    ]
}

fn finite_clamped(value: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        fallback
    }
}

fn finite_nonnegative(value: f32, fallback: f32) -> f32 {
    if value.is_finite() && value >= 0.0 {
        value
    } else {
        fallback
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use bevy::{asset::Handle, color::Alpha};
    use nwtypes::{
        mdl::{
            NwnMaterial, NwnMaterialTextureRole, NwnTextureRef, NwnTextureSlot,
            ResolvedMaterialSlot, ResolvedSceneMaterial, ResolvedTexture, TextureResourceKind,
        },
        resman::{ResolvedResRef, read_resmemfile},
        txi::{TxiDirective, TxiFile},
    };

    use super::*;

    #[test]
    fn storage_buffer_preserves_wgsl_light_padding_and_array_stride() {
        // Four vec4s, eight lights at 48 bytes each, and a final vec4.
        const STRIDE: usize = 4 * 16 + 8 * 48 + 16;
        let mut entries = [NwnMaterialBufferEntry::default(); 2];
        entries[0].lights.ambient[1].position_radius.x = 5.0;
        entries[1].color_alpha.x = 7.0;
        let buffer = storage_buffer(&entries);
        let bytes = buffer.cast_slice::<u8>().expect("initialized buffer");
        assert_eq!(bytes.len(), 2 * STRIDE);
        assert_eq!(bytes.get(112..116), Some(5.0_f32.to_ne_bytes().as_slice()));
        assert_eq!(
            bytes.get(STRIDE..STRIDE + 4),
            Some(7.0_f32.to_ne_bytes().as_slice())
        );
    }

    fn material() -> NwnMaterial {
        NwnMaterial {
            source_node:       0,
            render_enabled:    true,
            shadow_enabled:    true,
            beaming:           0,
            inherit_color:     0,
            tilefade:          0,
            rotate_texture:    0,
            light_mapped:      0,
            transparency_hint: 0,
            shininess:         8.0,
            alpha:             0.5,
            ambient:           [0.2, 0.3, 0.4],
            diffuse:           [0.8, 0.7, 0.6],
            specular:          [0.1, 0.2, 0.3],
            self_illum_color:  [0.0, 0.1, 0.2],
            material_name:     Some("stone".into()),
            render_hint:       None,
            helper_bitmap:     None,
            textures:          Vec::new(),
        }
    }

    fn resolved_slot(role: NwnMaterialTextureRole, name: &str) -> ResolvedMaterialSlot {
        let resolved_ref = ResolvedResRef::try_from_filename(&format!("{name}.dds"))
            .expect("valid texture resref");
        let texture = NwnTextureRef {
            slot: match role {
                NwnMaterialTextureRole::Diffuse => NwnTextureSlot::Bitmap,
                NwnMaterialTextureRole::Normal => NwnTextureSlot::Texture(1),
                NwnMaterialTextureRole::Specular => NwnTextureSlot::Texture(2),
                NwnMaterialTextureRole::Roughness => NwnTextureSlot::Texture(3),
                NwnMaterialTextureRole::Height => NwnTextureSlot::Texture(4),
                NwnMaterialTextureRole::Emissive => NwnTextureSlot::Texture(5),
                NwnMaterialTextureRole::Custom(index) => NwnTextureSlot::Texture(index),
            },
            name: name.to_string(),
        };
        let resource = read_resmemfile(format!("{name}.dds"), resolved_ref.base().clone(), [])
            .expect("in-memory texture")
            .res();
        let resolved = ResolvedTexture {
            texture: texture.clone(),
            kind: TextureResourceKind::Dds,
            resolved: resolved_ref,
            resource,
        };
        ResolvedMaterialSlot {
            role,
            source: nwtypes::mdl::NwnMaterialTextureSource::Mdl,
            texture,
            resolved: Some(resolved),
            missing: None,
            txi: None,
        }
    }

    fn resolved_assets(slots: Vec<ResolvedMaterialSlot>) -> ResolvedSceneMaterial {
        ResolvedSceneMaterial {
            material_index: 0,
            source_node: 0,
            material_name: Some("stone".into()),
            render_hint: Some("NormalAndSpecMapped".into()),
            mtr: None,
            missing_mtr: None,
            slots,
        }
    }

    #[test]
    fn material_mapping_selects_texture_roles_and_alpha_mode() {
        let assets = resolved_assets(vec![
            resolved_slot(NwnMaterialTextureRole::Diffuse, "stone"),
            resolved_slot(NwnMaterialTextureRole::Normal, "stone_n"),
        ]);
        let handles = BTreeMap::from([
            (NwnMaterialTextureRole::Diffuse, Handle::default()),
            (NwnMaterialTextureRole::Normal, Handle::default()),
        ]);
        let mut diagnostics = Vec::new();
        let mapped = material_from_nwn(&material(), Some(&assets), &handles, &mut diagnostics);
        assert_eq!(mapped.base.alpha_mode, AlphaMode::Blend);
        assert!(mapped.base.base_color_texture.is_some());
        assert!(mapped.base.normal_map_texture.is_some());
        assert!(diagnostics.is_empty());
        assert!((mapped.base.base_color.alpha() - 0.5).abs() < f32::EPSILON);
        assert!((mapped.base.reflectance - 0.3).abs() < f32::EPSILON);
    }

    #[test]
    fn native_shadow_policy_keeps_masks_and_rejects_sorted_casters() {
        let mut source = material();
        source.alpha = 1.0;
        source.render_hint = Some("AlphaTest".into());
        assert_eq!(nwn_shadow_policy(&source, None), (true, true));

        source.render_hint = Some("Additive".into());
        assert_eq!(nwn_shadow_policy(&source, None), (false, true));

        source.shadow_enabled = false;
        assert_eq!(nwn_shadow_policy(&source, None), (false, false));
    }

    #[test]
    fn render_hints_choose_additive_and_masked_modes() {
        assert_eq!(nwn_alpha_mode(1.0, 0, Some("Additive")), AlphaMode::Add);
        assert_eq!(
            nwn_alpha_mode(1.0, 0, Some("AlphaTest")),
            AlphaMode::Mask(0.5)
        );
        assert_eq!(nwn_alpha_mode(1.0, 0, Some("Simple")), AlphaMode::Opaque);
    }

    #[test]
    fn diffuse_txi_additive_blending_selects_additive_alpha_mode() {
        let mut slot = resolved_slot(NwnMaterialTextureRole::Diffuse, "glow");
        slot.txi = Some(TxiFile {
            directives: vec![TxiDirective {
                name:          "blending".into(),
                arguments:     vec!["additive".into()],
                continuations: Vec::new(),
            }],
            ..Default::default()
        });
        let assets = ResolvedSceneMaterial {
            render_hint: None,
            slots: vec![slot],
            ..resolved_assets(Vec::new())
        };
        let handles = BTreeMap::from([(NwnMaterialTextureRole::Diffuse, Handle::default())]);
        let mut diagnostics = Vec::new();
        let mapped = material_from_nwn(
            &NwnMaterial {
                alpha: 1.0,
                ..material()
            },
            Some(&assets),
            &handles,
            &mut diagnostics,
        );
        assert_eq!(mapped.base.alpha_mode, AlphaMode::Add);
        assert!(diagnostics.is_empty());
    }

    #[test]
    fn texture_rotation_is_center_preserving_for_quarter_turns() {
        assert_eq!(texture_rotation(0), Vec4::new(1.0, 0.0, 0.0, 0.0));
        assert_eq!(texture_rotation(1), Vec4::new(0.0, 1.0, 1.0, 0.0));
        assert_eq!(texture_rotation(-1), Vec4::new(0.0, -1.0, 0.0, 1.0));
    }

    #[test]
    fn missing_texture_produces_neutral_fallback_diagnostic() {
        let mut slot = resolved_slot(NwnMaterialTextureRole::Diffuse, "missing");
        slot.resolved = None;
        slot.missing = Some(nwtypes::mdl::UnresolvedTexture {
            texture:   slot.texture.clone(),
            attempted: Vec::new(),
        });
        let assets = ResolvedSceneMaterial {
            render_hint: None,
            slots: vec![slot],
            ..resolved_assets(Vec::new())
        };
        let handles = BTreeMap::new();
        let mut diagnostics = Vec::new();
        let mapped = material_from_nwn(&material(), Some(&assets), &handles, &mut diagnostics);
        assert!(mapped.base.base_color_texture.is_none());
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(
            diagnostics.first().map(|value| value.code.as_str()),
            Some("material.texture.missing")
        );
    }

    #[test]
    fn light_uniform_preserves_negative_and_unlimited_radius_semantics() {
        let light = NwnLight {
            color: [0.2, 0.4, 0.8],
            multiplier: 2.5,
            radius: -1.0,
            ambient_only: true,
            negative: true,
            ..NwnLight::default()
        };
        let packed = NwnLightUniform::from_nwn_at(&light, [1.0, 2.0, 3.0]);
        assert_eq!(packed.position_radius, Vec4::new(1.0, 2.0, 3.0, 0.0));
        assert_eq!(packed.color_multiplier, Vec4::new(0.2, 0.4, 0.8, -2.5));
        assert_eq!(packed.ambient_only, 1.0);
    }

    #[test]
    fn selected_light_uniforms_are_counted_and_zero_padded() {
        let lights = vec![
            NwnLight::default(),
            NwnLight {
                dynamic: false,
                ..NwnLight::default()
            },
        ];
        let selection = NwnLightSelection {
            ambient: vec![1],
            dynamic: vec![0],
        };
        let packed = NwnLightUniforms::from_selection_at(
            &lights,
            &[[10.0, 11.0, 12.0], [20.0, 21.0, 22.0]],
            &selection,
        );
        assert_eq!(packed.counts, Vec4::new(1.0, 1.0, 0.0, 0.0));
        assert_eq!(
            packed.ambient[0].position_radius,
            Vec4::new(20.0, 21.0, 22.0, 0.0)
        );
        assert_eq!(
            packed.dynamic[0].position_radius,
            Vec4::new(10.0, 11.0, 12.0, 0.0)
        );
        assert_eq!(packed.ambient[1], NwnLightUniform::default());
        assert_eq!(packed.dynamic[1], NwnLightUniform::default());
    }
}
