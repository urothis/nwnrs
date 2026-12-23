//! Simulates emitters, ribbons and dangly meshes without a graphics device.
//! [`NwnEffectsPlugin`] reuses batch entities and uploads only changed effects.
//! The simulation leaves [`Assets<Mesh>`] untouched.

use std::collections::{HashMap, HashSet};

use bevy::{
    asset::{Asset, AssetApp, AssetId, Assets, Handle, RenderAssetUsages, embedded_asset},
    camera::visibility::NoFrustumCulling,
    image::Image,
    material::AlphaMode,
    mesh::{Mesh, MeshTag, PrimitiveTopology},
    pbr::{Material, MaterialPlugin, MeshMaterial3d},
    prelude::*,
    reflect::TypePath,
    render::{
        render_resource::{AsBindGroup, ShaderType},
        storage::ShaderBuffer,
    },
    shader::ShaderRef,
    world_serialization::{WorldAsset, WorldAssetRoot},
};

/// Maximum number of vertices that one generated effect buffer may retain.
///
/// NWN emitters are authored with finite particle counts, but malformed or
/// user-authored data can otherwise grow a GPU buffer without bound. The limit
/// is generous for the fixed-size render path and is independent from the
/// explosion-chunk limit below.
pub const NWN_EFFECT_MAX_BUFFER_VERTICES: usize = 16_384;

/// Maximum number of packed triangle-list vertices emitted by one effect
/// batch. Indexed source geometry can expand to three times its unique vertex
/// count (for example, one quad contributes six draw vertices), so the draw
/// envelopes are sized for that expanded representation.
const NWN_EFFECT_MAX_RENDER_VERTICES: usize = NWN_EFFECT_MAX_BUFFER_VERTICES * 3;

/// Number of shared triangle-aligned draw envelopes. Capacities are
/// `3 * 2^bucket`, so a mostly empty effect does not submit the maximum
/// vertex range merely because its batch is alive.
const NWN_EFFECT_MESH_BUCKET_COUNT: usize = 15;

/// Embedded shader used by the native effect batch renderer.
pub const NWN_EFFECT_SHADER_PATH: &str = "embedded://nwbevy/shaders/nwn_effect.wesl";

/// One tightly packed effect vertex uploaded to a render-world storage buffer.
/// The position/UV/color payload is independent from a Bevy [`Mesh`], so
/// simulation can change without invalidating any mesh asset or triggering mesh
/// specialization.
#[derive(Clone, Copy, Debug, Default, PartialEq, ShaderType)]
pub struct NwnEffectGpuVertex {
    /// Local-space position; W carries billboard Y offset.
    pub position: Vec4,
    /// UV in XY; Z carries ribbon side and W carries billboard X offset.
    pub uv_side:  Vec4,
    /// Vertex color.
    pub color:    Vec4,
}

/// Per-instance header consumed by the shared effect storage buffers.
///
/// `params` stores the effect kind and its small kind-specific payload. The
/// range points into the shared vertex arena. A `MeshTag` on the draw entity
/// selects the corresponding header, so all effect entities can use the same
/// material bind group for a texture/blend bucket.
#[derive(Clone, Copy, Debug, Default, PartialEq, ShaderType)]
struct NwnEffectGpuHeader {
    params: Vec4,
    range:  UVec4,
}

/// Material used by native NWN effect draw entities.
///
/// The material contains only shared storage-buffer handles and the texture /
/// blend class. Per-effect geometry and parameters live in the shared arenas
/// and are selected by the entity's [`MeshTag`]. This is important for Bevy's
/// automatic batching: instances do not manufacture a material or a storage
/// buffer of their own.
#[derive(Asset, AsBindGroup, Clone, Debug, TypePath)]
pub struct NwnEffectMaterial {
    /// Shared per-instance header storage.
    #[storage(0, read_only)]
    #[dependency]
    pub header_buffer: Handle<ShaderBuffer>,
    /// Shared packed effect vertex storage.
    #[storage(1, read_only)]
    #[dependency]
    pub vertex_buffer: Handle<ShaderBuffer>,
    /// Optional authored emitter/flare image. Bevy supplies a white fallback
    /// when no texture is bound, which keeps ribbons and dangly buffers
    /// renderable without creating additional materials.
    #[texture(2)]
    #[sampler(3)]
    #[dependency]
    pub texture:       Option<Handle<Image>>,
    /// Native blend state selected from the authored emitter/flare mode.
    pub alpha_mode:    AlphaMode,
}

impl NwnEffectMaterial {
    fn new(
        header_buffer: Handle<ShaderBuffer>,
        vertex_buffer: Handle<ShaderBuffer>,
        texture: Option<Handle<Image>>,
        alpha_mode: AlphaMode,
    ) -> Self {
        Self {
            header_buffer,
            vertex_buffer,
            texture,
            alpha_mode,
        }
    }
}

impl Material for NwnEffectMaterial {
    fn vertex_shader() -> ShaderRef {
        NWN_EFFECT_SHADER_PATH.into()
    }

    fn fragment_shader() -> ShaderRef {
        NWN_EFFECT_SHADER_PATH.into()
    }

    fn alpha_mode(&self) -> AlphaMode {
        self.alpha_mode
    }

    fn enable_prepass() -> bool {
        false
    }

    fn enable_shadows() -> bool {
        false
    }

    fn specialize(
        _pipeline: &bevy::pbr::MaterialPipeline,
        descriptor: &mut bevy::render::render_resource::RenderPipelineDescriptor,
        _layout: &bevy::mesh::MeshVertexBufferLayoutRef,
        _key: bevy::pbr::MaterialPipelineKey<Self>,
    ) -> Result<(), bevy::render::render_resource::SpecializedMeshPipelineError> {
        // Billboard/ribbon data can be viewed from either side. Disabling
        // culling also keeps malformed authored winding from making an effect
        // disappear entirely while preserving one shared pipeline.
        descriptor.primitive.cull_mode = None;
        Ok(())
    }
}

/// Immutable triangle meshes for effect batches. Bevy requires positions, but
/// the shader reads geometry from storage. Power-of-two buckets keep the draw
/// size below twice the live vertex count without resizing a mesh as particles
/// come and go.
#[derive(Resource, Debug, Default)]
pub struct NwnEffectRenderAssets {
    /// Lazily created `(vertex_capacity, mesh)` envelopes in ascending order.
    pub meshes: Vec<(usize, Handle<Mesh>)>,
}

impl NwnEffectRenderAssets {
    fn mesh_for_vertex_count(&self, vertex_count: usize) -> Option<Handle<Mesh>> {
        let required = vertex_count.max(3);
        self.meshes
            .iter()
            .find(|(capacity, _)| *capacity >= required)
            .or_else(|| self.meshes.last())
            .map(|(_, handle)| handle.clone())
    }

    fn capacity_for_vertex_count(&self, vertex_count: usize) -> Option<usize> {
        let required = vertex_count.max(3);
        self.meshes
            .iter()
            .find(|(capacity, _)| *capacity >= required)
            .or_else(|| self.meshes.last())
            .map(|(capacity, _)| *capacity)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct NwnEffectGpuAllocation {
    slot:     u32,
    offset:   usize,
    capacity: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct NwnEffectFreeRange {
    start: usize,
    len:   usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct NwnEffectMaterialKey {
    texture:  Option<AssetId<Image>>,
    additive: bool,
}

/// Stages effect geometry and caches materials. Each draw entity holds an
/// allocation and a `MeshTag`. Despawning frees its slots and vertices. Uploads
/// combine dirty ranges before updating the two shared [`ShaderBuffer`] assets.
#[derive(Resource, Debug)]
struct NwnEffectGpuStorage {
    headers:             Vec<NwnEffectGpuHeader>,
    vertices:            Vec<NwnEffectGpuVertex>,
    allocations:         HashMap<Entity, NwnEffectGpuAllocation>,
    free_slots:          Vec<u32>,
    free_ranges:         Vec<NwnEffectFreeRange>,
    material_handles:    HashMap<NwnEffectMaterialKey, Handle<NwnEffectMaterial>>,
    header_buffer:       Option<Handle<ShaderBuffer>>,
    vertex_buffer:       Option<Handle<ShaderBuffer>>,
    dirty_header_slots:  Vec<u32>,
    dirty_vertex_ranges: Vec<NwnEffectFreeRange>,
}

impl Default for NwnEffectGpuStorage {
    fn default() -> Self {
        Self {
            // Keep a valid zero-length element in both storage buffers. wgpu
            // rejects zero-byte storage bindings, while a zero-count header
            // safely culls the corresponding draw if it is ever observed.
            headers:             vec![NwnEffectGpuHeader::default()],
            vertices:            vec![NwnEffectGpuVertex::default()],
            allocations:         HashMap::default(),
            free_slots:          Vec::new(),
            free_ranges:         Vec::new(),
            material_handles:    HashMap::default(),
            header_buffer:       None,
            vertex_buffer:       None,
            dirty_header_slots:  vec![0],
            dirty_vertex_ranges: vec![NwnEffectFreeRange {
                start: 0, len: 1
            }],
        }
    }
}

impl NwnEffectGpuStorage {
    fn allocate(&mut self, entity: Entity, capacity: usize) -> Option<NwnEffectGpuAllocation> {
        if let Some(allocation) = self.allocations.get(&entity).copied() {
            return Some(allocation);
        }
        let capacity = capacity.max(1);
        let slot = self.free_slots.pop().unwrap_or_else(|| {
            let slot = u32::try_from(self.headers.len()).unwrap_or(u32::MAX);
            self.headers.push(NwnEffectGpuHeader::default());
            self.mark_header_dirty(slot);
            slot
        });
        let offset = self.allocate_range(capacity);
        let allocation = NwnEffectGpuAllocation {
            slot,
            offset,
            capacity,
        };
        self.allocations.insert(entity, allocation);
        self.write_header(slot, NwnEffectGpuHeader::default());
        Some(allocation)
    }

    fn ensure_capacity(
        &mut self,
        entity: Entity,
        allocation: NwnEffectGpuAllocation,
        required_capacity: usize,
    ) -> NwnEffectGpuAllocation {
        let required_capacity = required_capacity.max(1);
        if required_capacity <= allocation.capacity {
            return allocation;
        }
        let offset = self.allocate_range(required_capacity);
        self.release_range(NwnEffectFreeRange {
            start: allocation.offset,
            len:   allocation.capacity,
        });
        let allocation = NwnEffectGpuAllocation {
            slot: allocation.slot,
            offset,
            capacity: required_capacity,
        };
        self.allocations.insert(entity, allocation);
        allocation
    }

    fn release_entity(&mut self, entity: Entity) {
        let Some(allocation) = self.allocations.remove(&entity) else {
            return;
        };
        self.write_header(allocation.slot, NwnEffectGpuHeader::default());
        self.free_slots.push(allocation.slot);
        self.release_range(NwnEffectFreeRange {
            start: allocation.offset,
            len:   allocation.capacity,
        });
    }

    fn allocate_range(&mut self, capacity: usize) -> usize {
        if let Some(index) = self
            .free_ranges
            .iter()
            .position(|range| range.len >= capacity)
        {
            let Some(range) = self.free_ranges.get(index).copied() else {
                return self.vertices.len();
            };
            if range.len == capacity {
                self.free_ranges.swap_remove(index);
            } else if let Some(remainder) = self.free_ranges.get_mut(index) {
                remainder.start += capacity;
                remainder.len -= capacity;
            }
            return range.start;
        }
        let offset = self.vertices.len();
        self.vertices.resize(
            offset.saturating_add(capacity),
            NwnEffectGpuVertex::default(),
        );
        self.mark_vertex_dirty(offset, capacity);
        offset
    }

    fn release_range(&mut self, range: NwnEffectFreeRange) {
        if range.len == 0 {
            return;
        }
        self.free_ranges.push(range);
        self.merge_free_ranges();
    }

    fn merge_free_ranges(&mut self) {
        self.free_ranges.sort_by_key(|range| range.start);
        let mut merged: Vec<NwnEffectFreeRange> = Vec::with_capacity(self.free_ranges.len());
        for range in self.free_ranges.drain(..) {
            if let Some(previous) = merged.last_mut()
                && previous.start.saturating_add(previous.len) >= range.start
            {
                let end = previous
                    .start
                    .saturating_add(previous.len)
                    .max(range.start.saturating_add(range.len));
                previous.len = end.saturating_sub(previous.start);
            } else {
                merged.push(range);
            }
        }
        self.free_ranges = merged;
    }

    fn write_allocation(
        &mut self,
        allocation: NwnEffectGpuAllocation,
        vertices: &[NwnEffectGpuVertex],
        params: Vec4,
    ) {
        let count = vertices.len().min(allocation.capacity);
        let end = allocation.offset.saturating_add(allocation.capacity);
        let Some(destination) = self.vertices.get_mut(allocation.offset..end) else {
            return;
        };
        destination.fill(NwnEffectGpuVertex::default());
        if let (Some(destination), Some(source)) =
            (destination.get_mut(..count), vertices.get(..count))
        {
            destination.copy_from_slice(source);
        }
        self.mark_vertex_dirty(allocation.offset, allocation.capacity);
        self.write_header(
            allocation.slot,
            NwnEffectGpuHeader {
                params,
                range: UVec4::new(
                    u32::try_from(allocation.offset).unwrap_or(u32::MAX),
                    u32::try_from(count).unwrap_or(u32::MAX),
                    0,
                    0,
                ),
            },
        );
    }

    fn write_header(&mut self, slot: u32, header: NwnEffectGpuHeader) {
        let Some(destination) = self.headers.get_mut(slot as usize) else {
            return;
        };
        *destination = header;
        self.mark_header_dirty(slot);
    }

    fn mark_header_dirty(&mut self, slot: u32) {
        if !self.dirty_header_slots.contains(&slot) {
            self.dirty_header_slots.push(slot);
        }
    }

    fn mark_vertex_dirty(&mut self, start: usize, len: usize) {
        if len == 0 {
            return;
        }
        self.dirty_vertex_ranges.push(NwnEffectFreeRange {
            start,
            len,
        });
        self.merge_dirty_vertex_ranges();
    }

    fn merge_dirty_vertex_ranges(&mut self) {
        self.dirty_vertex_ranges.sort_by_key(|range| range.start);
        let mut merged: Vec<NwnEffectFreeRange> =
            Vec::with_capacity(self.dirty_vertex_ranges.len());
        for range in self.dirty_vertex_ranges.drain(..) {
            if let Some(previous) = merged.last_mut()
                && previous.start.saturating_add(previous.len) >= range.start
            {
                let end = previous
                    .start
                    .saturating_add(previous.len)
                    .max(range.start.saturating_add(range.len));
                previous.len = end.saturating_sub(previous.start);
            } else {
                merged.push(range);
            }
        }
        self.dirty_vertex_ranges = merged;
    }
}

/// Render state owned by one reusable effect draw entity.
#[derive(Component, Clone, Debug)]
struct NwnEffectGpuState {
    allocation:        NwnEffectGpuAllocation,
    uploaded_revision: u64,
}

/// Immutable GPU-rendered flare element parented to its light anchor.
#[derive(Component, Clone, Copy, Debug)]
struct NwnFlareGpuElement {
    owner:   Entity,
    element: usize,
}

/// Simulated NWN billboard particle.
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
pub struct NwnParticle {
    /// Particle position in the emitter's local space.
    pub position: [f32; 3],
    /// Particle velocity in the emitter's local space.
    pub velocity: [f32; 3],
    /// Age in seconds.
    pub age:      f32,
    /// Lifetime in seconds.
    pub lifetime: f32,
    /// Current billboard size.
    pub size:     f32,
    /// Rotation in radians.
    pub rotation: f32,
    /// RGBA particle color.
    pub color:    [f32; 4],
    /// Current texture-atlas frame.
    pub frame:    u32,
}

/// Particle orientation policy used by an emitter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Reflect)]
pub enum NwnEmitterRenderMode {
    /// Face the active camera.
    #[default]
    Billboard,
    /// Rotate around the authored world-Z axis.
    WorldZ,
    /// Render particles as linked ribbon points.
    Linked,
    /// Render particles as model chunks.
    Explosion,
}

/// Deterministic fixed-step NWN emitter simulation.
///
/// `particles` is public so the GPU adapter can pack the complete emitter into
/// one storage-buffer upload. Bevy's [`FixedUpdate`] schedule is the only clock
/// used by the ECS integration; `step` advances exactly one caller-supplied
/// fixed tick for headless simulation and tests.
#[derive(Component, Clone, Debug, PartialEq, Reflect)]
#[reflect(Component, Clone)]
#[require(Transform, Visibility)]
pub struct NwnEmitter {
    /// Emitter width in local X units.
    pub x_size:            f32,
    /// Emitter height in local Y units.
    pub y_size:            f32,
    /// Particle births per second.
    pub birthrate:         f32,
    /// Mean particle lifetime in seconds.
    pub lifetime:          f32,
    /// Symmetric lifetime variation in seconds.
    pub lifetime_variance: f32,
    /// Initial velocity in local coordinates.
    pub velocity:          [f32; 3],
    /// Symmetric random velocity amount per axis.
    pub random_velocity:   [f32; 3],
    /// Random spread amount in radians.
    pub spread:            f32,
    /// Constant acceleration in local coordinates.
    pub gravity:           [f32; 3],
    /// Exponential velocity drag coefficient.
    pub drag:              f32,
    /// Initial particle size.
    pub size:              f32,
    /// Size at the end of the particle lifetime.
    pub end_size:          f32,
    /// Initial particle color.
    pub color:             [f32; 4],
    /// End-of-life particle color.
    pub end_color:         [f32; 4],
    /// Atlas frame count; one means a non-animated texture.
    pub frame_count:       u32,
    /// Horizontal atlas cell count.
    pub atlas_columns:     u32,
    /// Vertical atlas cell count.
    pub atlas_rows:        u32,
    /// Particle orientation policy.
    pub render_mode:       NwnEmitterRenderMode,
    /// Whether the authored `blend Lighten` mode uses native additive
    /// blending instead of ordinary alpha blending.
    pub additive:          bool,
    /// Canonically resolved emitter texture, when the authored `texture`
    /// property points at an image in the NWN resource namespace.
    ///
    /// Handles are immutable source data shared by all instances and are
    /// cloned as ordinary Bevy asset handles for each world instance.
    pub texture:           Option<Handle<Image>>,
    /// Maximum active particle count.
    pub max_particles:     usize,
    /// Explicit deterministic emitter seed.
    pub seed:              u64,
    /// Current simulated particles.
    pub particles:         Vec<NwnParticle>,
    /// Monotonically increasing simulation revision.
    ///
    /// Render adapters can use this value to avoid rebuilding their upload
    /// buffers when an emitter has not advanced. It is kept on the
    /// simulation component rather than on a renderer resource so that a
    /// cloned [`NwnEmitter`] carries its own dirty state.
    pub revision:          u64,
    spawn_remainder:       f32,
    rng_state:             u64,
}

impl Default for NwnEmitter {
    fn default() -> Self {
        Self::new(0)
    }
}

impl NwnEmitter {
    /// Creates a deterministic emitter with a caller-selected seed.
    #[must_use]
    pub fn new(seed: u64) -> Self {
        Self {
            x_size: 0.0,
            y_size: 0.0,
            birthrate: 0.0,
            lifetime: 1.0,
            lifetime_variance: 0.0,
            velocity: [0.0, 0.0, 1.0],
            random_velocity: [0.0; 3],
            spread: 0.0,
            gravity: [0.0; 3],
            drag: 0.0,
            size: 1.0,
            end_size: 1.0,
            color: [1.0; 4],
            end_color: [1.0; 4],
            frame_count: 1,
            atlas_columns: 1,
            atlas_rows: 1,
            render_mode: NwnEmitterRenderMode::Billboard,
            additive: false,
            texture: None,
            max_particles: 1024,
            seed,
            particles: Vec::new(),
            revision: 0,
            spawn_remainder: 0.0,
            rng_state: seed,
        }
    }

    /// Clears particles and restarts deterministic random streams.
    pub fn reset(&mut self, seed: u64) {
        self.seed = seed;
        self.rng_state = seed;
        self.spawn_remainder = 0.0;
        self.particles.clear();
        self.mark_changed();
    }

    /// Returns the simulation revision used by render adapters for dirty
    /// tracking.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Marks the emitter as changed after an external authored-data edit.
    ///
    /// Public fields are retained for ergonomic construction, so callers that
    /// mutate those fields in place can call this method when the change
    /// needs to invalidate a renderer-side buffer immediately.
    pub fn mark_changed(&mut self) {
        self.revision = self.revision.saturating_add(1);
    }

    /// Advances exactly one fixed simulation step for the ECS adapter.
    fn step(&mut self, delta_secs: f32) {
        let delta = sanitize_positive(delta_secs, 0.0);
        if delta <= 0.0 {
            return;
        }

        self.mark_changed();

        let drag_factor = if self.drag.is_finite() && self.drag > 0.0 {
            (-self.drag * delta).exp()
        } else {
            1.0
        };
        let gravity = self.gravity;
        let size = self.size;
        let end_size = self.end_size;
        let color = self.color;
        let end_color = self.end_color;
        let frame_count = self.frame_count;
        for particle in &mut self.particles {
            particle.age += delta;
            particle.velocity[0] += gravity[0] * delta;
            particle.velocity[1] += gravity[1] * delta;
            particle.velocity[2] += gravity[2] * delta;
            particle.velocity[0] *= drag_factor;
            particle.velocity[1] *= drag_factor;
            particle.velocity[2] *= drag_factor;
            particle.position[0] += particle.velocity[0] * delta;
            particle.position[1] += particle.velocity[1] * delta;
            particle.position[2] += particle.velocity[2] * delta;
            let lifetime = sanitize_positive(particle.lifetime, 0.0);
            let normalized_age = if lifetime > 0.0 {
                (particle.age / lifetime).clamp(0.0, 1.0)
            } else {
                1.0
            };
            particle.size = lerp(size, end_size, normalized_age);
            particle.color = lerp_color(color, end_color, normalized_age);
            particle.frame = frame_for_age(frame_count, normalized_age);
        }

        self.particles
            .retain(|particle| particle.age < sanitize_positive(particle.lifetime, 0.0));

        let birthrate = if self.birthrate.is_finite() {
            self.birthrate.max(0.0)
        } else {
            0.0
        };
        self.spawn_remainder += birthrate * delta;
        while self.spawn_remainder >= 1.0 && self.particles.len() < self.max_particles {
            self.spawn_remainder -= 1.0;
            let particle = self.spawn_particle();
            self.particles.push(particle);
        }
        if self.particles.len() >= self.max_particles {
            self.spawn_remainder = self.spawn_remainder.fract();
        }
    }

    /// Returns the number of active particles.
    #[must_use]
    pub fn particle_count(&self) -> usize {
        self.particles.len()
    }

    fn spawn_particle(&mut self) -> NwnParticle {
        let random_position = [
            centered_random(&mut self.rng_state) * self.x_size,
            centered_random(&mut self.rng_state) * self.y_size,
            0.0,
        ];
        let mut velocity = self.velocity;
        velocity[0] += centered_random(&mut self.rng_state) * self.random_velocity[0];
        velocity[1] += centered_random(&mut self.rng_state) * self.random_velocity[1];
        velocity[2] += centered_random(&mut self.rng_state) * self.random_velocity[2];
        if self.spread.is_finite() && self.spread != 0.0 {
            let angle = centered_random(&mut self.rng_state) * self.spread;
            let sine = angle.sin();
            let cosine = angle.cos();
            let old_x = velocity[0];
            velocity[0] = old_x * cosine - velocity[1] * sine;
            velocity[1] = old_x * sine + velocity[1] * cosine;
        }
        let lifetime_variance = sanitize_positive(self.lifetime_variance, 0.0);
        let lifetime = sanitize_positive(self.lifetime, 0.0)
            + centered_random(&mut self.rng_state) * lifetime_variance;
        let lifetime = lifetime.max(1.0e-4);
        NwnParticle {
            position: random_position,
            velocity,
            age: 0.0,
            lifetime,
            size: self.size,
            rotation: centered_random(&mut self.rng_state) * core::f32::consts::PI,
            color: self.color,
            frame: 0,
        }
    }

    fn atlas_uv(&self, frame: u32) -> [f32; 4] {
        let columns = self.atlas_columns.max(1);
        let rows = self.atlas_rows.max(1);
        let frame_count = self.frame_count.max(1);
        let frame = frame.min(frame_count.saturating_sub(1));
        let column = frame % columns;
        let row = (frame / columns).min(rows.saturating_sub(1));
        let column_f = u32_to_f32(columns);
        let row_f = u32_to_f32(rows);
        let u0 = u32_to_f32(column) / column_f;
        let v0 = u32_to_f32(row) / row_f;
        [u0, v0, u0 + 1.0 / column_f, v0 + 1.0 / row_f]
    }
}

/// Authored point in a ribbon trail.
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
pub struct NwnRibbonPoint {
    /// Point position in local coordinates.
    pub position: [f32; 3],
    /// Point age in seconds.
    pub age:      f32,
    /// Width at this point.
    pub width:    f32,
    /// RGBA color at this point.
    pub color:    [f32; 4],
}

/// Deterministic linked-ribbon effect state.
#[derive(Component, Clone, Debug, PartialEq, Reflect)]
#[reflect(Component, Clone)]
#[require(Transform, Visibility)]
pub struct NwnRibbon {
    /// Maximum retained trail points.
    pub max_points: usize,
    /// Point lifetime in seconds.
    pub lifetime:   f32,
    /// Default point width.
    pub width:      f32,
    /// Default point color.
    pub color:      [f32; 4],
    /// Trail points in oldest-to-newest order.
    pub points:     Vec<NwnRibbonPoint>,
    /// Monotonically increasing simulation revision.
    ///
    /// A renderer can use [`Self::revision`] to upload trail geometry only
    /// after the fixed simulation has changed it.
    pub revision:   u64,
}

impl Default for NwnRibbon {
    fn default() -> Self {
        Self {
            max_points: 64,
            lifetime:   1.0,
            width:      1.0,
            color:      [1.0; 4],
            points:     Vec::new(),
            revision:   0,
        }
    }
}

impl NwnRibbon {
    /// Adds a point at age zero and trims the oldest points by capacity.
    pub fn push_point(&mut self, position: [f32; 3]) {
        self.points.push(NwnRibbonPoint {
            position,
            age: 0.0,
            width: self.width,
            color: self.color,
        });
        if self.points.len() > self.max_points {
            let excess = self.points.len() - self.max_points;
            self.points.drain(0..excess);
        }
        self.mark_changed();
    }

    /// Returns the simulation revision used for dirty tracking.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Marks the ribbon as changed after an external authored-data edit.
    pub fn mark_changed(&mut self) {
        self.revision = self.revision.saturating_add(1);
    }

    /// Ages points and removes trails older than [`Self::lifetime`].
    fn step(&mut self, delta_secs: f32) {
        let delta = sanitize_positive(delta_secs, 0.0);
        if delta <= 0.0 {
            return;
        }
        self.mark_changed();
        for point in &mut self.points {
            point.age += delta;
        }
        let lifetime = sanitize_positive(self.lifetime, 0.0);
        self.points
            .retain(|point| lifetime <= 0.0 || point.age < lifetime);
    }
}

/// Lens-flare element authored on an NWN light node.
#[derive(Clone, Debug, PartialEq, Reflect)]
pub struct NwnFlareElement {
    /// Texture resource name.
    pub texture:     String,
    /// Pixel/world-space size selected by the renderer.
    pub size:        f32,
    /// Position along the light-to-camera flare axis, usually in `[-1, 1]`.
    pub position:    f32,
    /// Per-element RGB color shift.
    pub color_shift: [f32; 3],
}

/// Lens-flare metadata attached to an NWN light.
#[derive(Component, Clone, Debug, Default, PartialEq, Reflect)]
#[reflect(Component, Clone)]
#[require(Transform, Visibility)]
pub struct NwnLensFlare {
    /// Base flare radius.
    pub radius:   f32,
    /// Whether this flare is currently visible.
    pub enabled:  bool,
    /// Elements in authored order.
    pub elements: Vec<NwnFlareElement>,
}

impl NwnLensFlare {
    /// Creates an enabled flare with the radius and elements.
    #[must_use]
    pub fn new(radius: f32, elements: Vec<NwnFlareElement>) -> Self {
        Self {
            radius,
            enabled: true,
            elements,
        }
    }
}

/// Canonically resolved image handles for a light's authored flare elements.
///
/// This is kept as a separate component so existing code constructing
/// [`NwnFlareElement`] values remains source-compatible while the world asset
/// still carries strong Bevy dependencies for every resolved image.
#[derive(Component, Clone, Debug, Default, PartialEq, Reflect)]
#[reflect(Component, Clone)]
pub struct NwnLensFlareTextureHandles {
    /// Handles aligned with [`NwnLensFlare::elements`].
    pub handles: Vec<Option<Handle<Image>>>,
}

/// Deterministic explosion-chunk transform.
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
pub struct NwnExplosionChunk {
    /// Current position in emitter-local coordinates.
    pub position:            [f32; 3],
    /// Linear velocity.
    pub velocity:            [f32; 3],
    /// Axis-angle rotation `[axis_x, axis_y, axis_z, angle]`.
    pub rotation_axis_angle: [f32; 4],
    /// Angular velocity in radians per second.
    pub angular_velocity:    f32,
    /// Current age in seconds.
    pub age:                 f32,
    /// Lifetime in seconds.
    pub lifetime:            f32,
}

/// Maximum number of rendered explosion chunks owned by one emitter.
pub const NWN_EXPLOSION_MAX_CHUNKS: usize = 32;

/// Links a reusable chunk slot to its emitter. Attach this to up to
/// [`NWN_EXPLOSION_MAX_CHUNKS`] model roots.
/// [`sync_nwn_explosion_chunk_visuals`] updates their transforms and visibility
/// using the explicit owner ID.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq, Reflect)]
#[reflect(Component, Clone)]
#[require(Transform, Visibility)]
pub struct NwnExplosionChunkVisual {
    /// Entity carrying the [`NwnExplosion`] simulation.
    #[entities]
    pub explosion: Entity,
    /// Index into the simulation's active chunk vector.
    pub slot:      usize,
}

/// Kind of reusable child entity created for a simulated effect.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Reflect)]
pub enum NwnEffectVisualKind {
    /// Batched emitter particle/linked-strip output.
    #[default]
    Emitter,
    /// Linked-ribbon output.
    Ribbon,
    /// Simulated dangly output.
    Dangly,
}

/// Identifies a reusable render-data child for one simulation owner.
///
/// The child carries only the effect kind and owner. Its private GPU state is
/// created lazily by the native renderer; source meshes and images remain
/// immutable and shared across instances.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq, Reflect)]
#[reflect(Component, Clone)]
#[require(Transform, Visibility)]
pub struct NwnEffectBatchVisual {
    /// Simulation owner in the main world.
    #[entities]
    pub owner: Entity,
    /// Effect kind represented by this child.
    pub kind:  NwnEffectVisualKind,
}

impl NwnExplosionChunkVisual {
    /// Creates a visual slot, clamping it to the supported 32-slot range.
    #[must_use]
    pub fn new(explosion: Entity, slot: usize) -> Self {
        Self {
            explosion,
            slot: slot.min(NWN_EXPLOSION_MAX_CHUNKS.saturating_sub(1)),
        }
    }
}

/// Converts one simulation chunk to the local transform used by a chunk-model
/// root. Invalid/degenerate axes produce an identity rotation while retaining
/// the simulated position.
#[must_use]
pub fn nwn_explosion_chunk_transform(chunk: &NwnExplosionChunk) -> Transform {
    let axis = Vec3::from_array([
        chunk.rotation_axis_angle[0],
        chunk.rotation_axis_angle[1],
        chunk.rotation_axis_angle[2],
    ]);
    let rotation = axis.try_normalize().map_or(Quat::IDENTITY, |axis| {
        Quat::from_axis_angle(axis, chunk.rotation_axis_angle[3])
    });
    Transform {
        translation: Vec3::from_array(chunk.position),
        rotation,
        scale: Vec3::ONE,
    }
}

/// Updates up to 32 chunk slots in emitter-local coordinates. Bevy propagates
/// the transforms to children. Slots stay hidden if they are inactive, out of
/// range or missing their simulation owner.
pub fn sync_nwn_explosion_chunk_visuals(
    explosions: Query<&NwnExplosion>,
    mut visuals: Query<(&NwnExplosionChunkVisual, &mut Transform, &mut Visibility)>,
) {
    for (visual, mut transform, mut visibility) in &mut visuals {
        let Ok(explosion) = explosions.get(visual.explosion) else {
            *visibility = Visibility::Hidden;
            continue;
        };
        if visual.slot >= NWN_EXPLOSION_MAX_CHUNKS {
            *visibility = Visibility::Hidden;
            continue;
        }
        let Some(chunk) = explosion.chunks.get(visual.slot) else {
            *visibility = Visibility::Hidden;
            continue;
        };
        *transform = nwn_explosion_chunk_transform(chunk);
        *visibility = Visibility::Visible;
    }
}

/// Fixed-step explosion-chunk simulation.
#[derive(Component, Clone, Debug, PartialEq, Reflect)]
#[reflect(Component, Clone)]
#[require(Transform, Visibility)]
pub struct NwnExplosion {
    /// Constant acceleration applied to chunks.
    pub gravity:     [f32; 3],
    /// Reusable chunk-model world, when the emitter authored `chunkname`.
    ///
    /// The handle is immutable source data. Each triggered explosion uses
    /// the same world asset and instantiates at most 32 independent roots;
    /// neither the source world nor its meshes are modified at runtime.
    pub chunk_model: Option<Handle<WorldAsset>>,
    /// Chunks currently in flight.
    pub chunks:      Vec<NwnExplosionChunk>,
    /// Monotonically increasing simulation revision.
    ///
    /// Render adapters can use [`Self::revision`] to update reusable chunk
    /// buffers only when fixed-step simulation has produced new state.
    pub revision:    u64,
}

impl Default for NwnExplosion {
    fn default() -> Self {
        Self::new()
    }
}

impl NwnExplosion {
    /// Creates an empty explosion simulation.
    #[must_use]
    pub fn new() -> Self {
        Self {
            gravity:     [0.0, 0.0, -9.8],
            chunk_model: None,
            chunks:      Vec::new(),
            revision:    0,
        }
    }

    /// Replaces the current burst and resets its fractional simulation time.
    /// The same inputs and `seed` produce the same chunks.
    ///
    /// Chunks start `blast_radius` from the emitter and travel `blast_length`
    /// over `lifetime`. Invalid or nonpositive settings fall back to
    /// defaults. At most [`NWN_EXPLOSION_MAX_CHUNKS`] slots are needed.
    pub fn trigger(
        &mut self,
        seed: u64,
        count: usize,
        blast_radius: f32,
        blast_length: f32,
        lifetime: f32,
    ) -> usize {
        self.chunks.clear();
        self.mark_changed();

        let count = count.min(NWN_EXPLOSION_MAX_CHUNKS);
        if count == 0 {
            return 0;
        }
        let radius = if blast_radius.is_finite() && blast_radius > 0.0 {
            blast_radius.min(128.0)
        } else {
            1.0
        };
        let lifetime = if lifetime.is_finite() && lifetime > 0.0 {
            lifetime.min(32.0)
        } else {
            1.0
        };
        let length = if blast_length.is_finite() && blast_length > 0.0 {
            blast_length.min(256.0)
        } else {
            radius
        };
        let speed = length / lifetime;
        let mut rng = seed;
        self.chunks.reserve(count);
        for _ in 0..count {
            let vertical = centered_random(&mut rng).clamp(-1.0, 1.0);
            let azimuth = centered_random(&mut rng) * core::f32::consts::PI;
            let horizontal = (1.0 - vertical * vertical).max(0.0).sqrt();
            let direction = Vec3::new(
                horizontal * azimuth.cos(),
                horizontal * azimuth.sin(),
                vertical,
            )
            .normalize_or_zero();
            let direction = if direction.length_squared() <= f32::EPSILON {
                Vec3::Z
            } else {
                direction
            };
            let axis = Vec3::new(
                centered_random(&mut rng),
                centered_random(&mut rng),
                centered_random(&mut rng),
            )
            .normalize_or_zero();
            let axis = if axis.length_squared() <= f32::EPSILON {
                Vec3::Y
            } else {
                axis
            };
            let angle = centered_random(&mut rng) * core::f32::consts::PI;
            let angular_velocity = centered_random(&mut rng) * 8.0;
            self.chunks.push(NwnExplosionChunk {
                position: (direction * radius).to_array(),
                velocity: (direction * speed).to_array(),
                rotation_axis_angle: [axis.x, axis.y, axis.z, angle],
                angular_velocity,
                age: 0.0,
                lifetime,
            });
        }
        count
    }

    /// Returns the simulation revision used for dirty tracking.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Marks the explosion as changed after an external authored-data edit.
    pub fn mark_changed(&mut self) {
        self.revision = self.revision.saturating_add(1);
    }

    /// Advances one explosion step for the ECS adapter.
    fn step(&mut self, delta_secs: f32) {
        let delta = sanitize_positive(delta_secs, 0.0);
        if delta <= 0.0 {
            return;
        }
        self.mark_changed();
        let gravity = self.gravity;
        for chunk in &mut self.chunks {
            chunk.age += delta;
            for ((velocity, position), acceleration) in chunk
                .velocity
                .iter_mut()
                .zip(chunk.position.iter_mut())
                .zip(gravity)
            {
                *velocity += acceleration * delta;
                *position += *velocity * delta;
            }
            if let Some(angle) = chunk.rotation_axis_angle.last_mut() {
                *angle += chunk.angular_velocity * delta;
            }
        }
        self.chunks
            .retain(|chunk| chunk.age < sanitize_positive(chunk.lifetime, 0.0));
    }
}

/// Simulated dangly-mesh vertex.
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
pub struct NwnDanglyVertex {
    /// Original authored position.
    pub rest_position: [f32; 3],
    /// Current simulated position.
    pub position:      [f32; 3],
    /// Current velocity.
    pub velocity:      [f32; 3],
    /// Constraint amount, where zero is pinned and one is fully free.
    pub constraint:    f32,
}

/// Deterministic approximation of NWN dangly-mesh motion.
///
/// NWN stores displacement, tightness, and period but does not expose a
/// renderer-neutral integration scheme. The spring below honors those three
/// authored controls, keeps pinned vertices fixed, and is deterministic for
/// captures and tests.
#[derive(Component, Clone, Debug, PartialEq, Reflect)]
#[reflect(Component, Clone)]
#[require(Transform, Visibility)]
pub struct NwnDangly {
    /// Maximum displacement from the rest position.
    pub displacement: f32,
    /// Return-force/tightness value.
    pub tightness:    f32,
    /// Oscillation period in seconds.
    pub period:       f32,
    /// Constant wind direction/strength.
    pub wind:         [f32; 3],
    /// Simulation phase in radians.
    pub phase:        f32,
    /// Simulated vertices.
    pub vertices:     Vec<NwnDanglyVertex>,
    /// Monotonically increasing simulation revision.
    ///
    /// Render adapters can use [`Self::revision`] to update a dynamic vertex
    /// buffer only after a fixed-step simulation change.
    pub revision:     u64,
}

impl Default for NwnDangly {
    fn default() -> Self {
        Self {
            displacement: 0.0,
            tightness:    1.0,
            period:       1.0,
            wind:         [0.0, 0.0, 1.0],
            phase:        0.0,
            vertices:     Vec::new(),
            revision:     0,
        }
    }
}

impl NwnDangly {
    /// Adds a vertex in its rest pose.
    pub fn add_vertex(&mut self, rest_position: [f32; 3], constraint: f32) {
        self.vertices.push(NwnDanglyVertex {
            rest_position,
            position: rest_position,
            velocity: [0.0; 3],
            constraint: constraint.clamp(0.0, 1.0),
        });
        self.mark_changed();
    }

    /// Resets every vertex and phase to the authored pose.
    pub fn reset(&mut self) {
        self.phase = 0.0;
        for vertex in &mut self.vertices {
            vertex.position = vertex.rest_position;
            vertex.velocity = [0.0; 3];
        }
        self.mark_changed();
    }

    /// Returns the simulation revision used for dirty tracking.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Marks the dangly mesh as changed after an external authored-data edit.
    pub fn mark_changed(&mut self) {
        self.revision = self.revision.saturating_add(1);
    }

    /// Advances the deterministic spring simulation for the ECS adapter.
    fn step(&mut self, delta_secs: f32) {
        let delta = sanitize_positive(delta_secs, 0.0);
        if delta <= 0.0 {
            return;
        }
        self.mark_changed();
        let period = sanitize_positive(self.period, 1.0);
        self.phase = (self.phase + delta * core::f32::consts::TAU / period)
            .rem_euclid(core::f32::consts::TAU);
        let tightness = if self.tightness.is_finite() {
            self.tightness.max(0.0)
        } else {
            0.0
        };
        let displacement = if self.displacement.is_finite() {
            self.displacement
        } else {
            0.0
        };
        let wind = self.wind;
        let phase = self.phase;
        for vertex in &mut self.vertices {
            if vertex.constraint <= 0.0 {
                vertex.position = vertex.rest_position;
                vertex.velocity = [0.0; 3];
                continue;
            }
            let [rest_x, rest_y, rest_z] = vertex.rest_position;
            let [wind_x, wind_y, wind_z] = wind;
            let vertex_phase = phase + rest_x * 0.37 + rest_y * 0.19;
            let target = [
                rest_x + wind_x * vertex_phase.sin() * displacement * vertex.constraint,
                rest_y + wind_y * vertex_phase.sin() * displacement * vertex.constraint,
                rest_z + wind_z * vertex_phase.cos() * displacement * vertex.constraint,
            ];
            let stiffness = 2.0 + tightness * 12.0;
            let damping = (2.0 * stiffness.sqrt()).min(20.0);
            let maximum = displacement.abs() * vertex.constraint;
            for ((position, velocity), (target_value, rest_value)) in vertex
                .position
                .iter_mut()
                .zip(vertex.velocity.iter_mut())
                .zip(target.into_iter().zip(vertex.rest_position))
            {
                let force = (target_value - *position) * stiffness - *velocity * damping;
                *velocity += force * delta;
                *position += *velocity * delta;
                let offset = *position - rest_value;
                if maximum > 0.0 && offset.abs() > maximum {
                    *position = rest_value + offset.signum() * maximum;
                    *velocity = 0.0;
                }
            }
        }
    }
}

fn build_nwn_effect_mesh(vertex_count: usize) -> Mesh {
    // A triangle-list envelope is intentionally static. The custom effect
    // shader uses `vertex_index` to read the current packed vertices from the
    // storage buffer, so these placeholder positions never need to change.
    Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0.0; 3]; vertex_count])
}

fn ensure_nwn_effect_mesh_buckets(
    render_assets: &mut NwnEffectRenderAssets,
    meshes: &mut Assets<Mesh>,
) {
    if !render_assets.meshes.is_empty() {
        return;
    }
    let mut capacity = 3_usize;
    for _ in 0..NWN_EFFECT_MESH_BUCKET_COUNT {
        let capacity_for_bucket = capacity.min(NWN_EFFECT_MAX_RENDER_VERTICES);
        render_assets.meshes.push((
            capacity_for_bucket,
            meshes.add(build_nwn_effect_mesh(capacity_for_bucket)),
        ));
        if capacity_for_bucket == NWN_EFFECT_MAX_RENDER_VERTICES {
            break;
        }
        capacity = capacity.saturating_mul(2);
    }
}

/// Creates the two stable storage assets used by every effect material.
///
/// The assets are initialized lazily because the deterministic effect
/// simulation is also used by headless applications. Their handles never
/// change for the lifetime of the renderer; effect entities select an arena
/// slot with [`MeshTag`] instead of getting a new buffer of their own.
fn ensure_nwn_effect_gpu_storage(
    mut storage: ResMut<NwnEffectGpuStorage>,
    buffers: Option<ResMut<Assets<ShaderBuffer>>>,
) {
    let Some(mut buffers) = buffers else {
        return;
    };

    if storage.header_buffer.is_none() {
        storage.header_buffer =
            Some(buffers.add(crate::material::storage_buffer(&storage.headers)));
    }
    if storage.vertex_buffer.is_none() {
        storage.vertex_buffer =
            Some(buffers.add(crate::material::storage_buffer(&storage.vertices)));
    }
    // The freshly-created assets contain the complete current arena, so their
    // initialization does not need to be uploaded a second time by the
    // normal dirty-range flush.
    storage.dirty_header_slots.clear();
    storage.dirty_vertex_ranges.clear();
}

fn effect_material_for(
    storage: &mut NwnEffectGpuStorage,
    materials: &mut Assets<NwnEffectMaterial>,
    texture: Option<Handle<Image>>,
    alpha_mode: AlphaMode,
) -> Option<Handle<NwnEffectMaterial>> {
    let key = NwnEffectMaterialKey {
        texture:  texture.as_ref().map(Handle::id),
        additive: alpha_mode == AlphaMode::Add,
    };
    if let Some(material) = storage.material_handles.get(&key) {
        return Some(material.clone());
    }
    let (Some(header_buffer), Some(vertex_buffer)) =
        (storage.header_buffer.clone(), storage.vertex_buffer.clone())
    else {
        return None;
    };
    let material = materials.add(NwnEffectMaterial::new(
        header_buffer,
        vertex_buffer,
        texture,
        alpha_mode,
    ));
    storage.material_handles.insert(key, material.clone());
    Some(material)
}

/// Adds shared meshes and materials to effect batches. The simulation writes
/// directly into the storage arena. Headless callers can run
/// [`ensure_nwn_effect_visuals`] without allocating render assets.
fn ensure_nwn_effect_render_components(
    mut commands: Commands,
    batches: Query<(Entity, &NwnEffectBatchVisual), Without<NwnEffectGpuState>>,
    emitters: Query<&NwnEmitter>,
    mut render_assets: ResMut<NwnEffectRenderAssets>,
    mut storage: ResMut<NwnEffectGpuStorage>,
    meshes: Option<ResMut<Assets<Mesh>>>,
    materials: Option<ResMut<Assets<NwnEffectMaterial>>>,
) {
    let (Some(mut meshes), Some(mut materials)) = (meshes, materials) else {
        return;
    };

    ensure_nwn_effect_mesh_buckets(&mut render_assets, &mut meshes);
    let Some(mesh) = render_assets.mesh_for_vertex_count(0) else {
        return;
    };
    for (entity, batch) in &batches {
        let emitter = emitters.get(batch.owner).ok();
        let texture = emitter.and_then(|emitter| emitter.texture.clone());
        let alpha_mode = if emitter.is_some_and(|emitter| emitter.additive) {
            AlphaMode::Add
        } else {
            AlphaMode::Blend
        };
        let Some(material) = effect_material_for(&mut storage, &mut materials, texture, alpha_mode)
        else {
            continue;
        };
        let Some(allocation) = storage.allocate(entity, 3) else {
            continue;
        };
        commands.entity(entity).insert((
            NwnEffectGpuState {
                allocation,
                uploaded_revision: u64::MAX,
            },
            MeshTag::new(allocation.slot),
            Mesh3d(mesh.clone()),
            MeshMaterial3d::<NwnEffectMaterial>(material),
            // Placeholder positions are all at the origin, so they cannot
            // produce a useful CPU AABB. Effect geometry is camera-dependent
            // and therefore opts out of frustum culling in the same way as
            // native billboard renderers.
            NoFrustumCulling,
        ));
    }
}

/// Creates one immutable six-vertex draw for each authored lens-flare
/// element. The vertex shader derives placement and camera facing from the
/// current Bevy view, so the same entity is correct in split-screen and editor
/// cameras without mutating a main-world transform per camera.
fn ensure_nwn_flare_render_components(
    mut commands: Commands,
    anchors: Query<(Entity, &NwnLensFlare, Option<&NwnLensFlareTextureHandles>)>,
    existing: Query<&NwnFlareGpuElement>,
    mut render_assets: ResMut<NwnEffectRenderAssets>,
    mut storage: ResMut<NwnEffectGpuStorage>,
    meshes: Option<ResMut<Assets<Mesh>>>,
    materials: Option<ResMut<Assets<NwnEffectMaterial>>>,
) {
    let (Some(mut meshes), Some(mut materials)) = (meshes, materials) else {
        return;
    };
    ensure_nwn_effect_mesh_buckets(&mut render_assets, &mut meshes);
    let Some(mesh) = render_assets.mesh_for_vertex_count(6) else {
        return;
    };
    let occupied = existing
        .iter()
        .map(|element| (element.owner, element.element))
        .collect::<HashSet<_>>();
    for (owner, flare, texture_handles) in &anchors {
        for (element_index, element) in flare.elements.iter().enumerate() {
            if occupied.contains(&(owner, element_index)) {
                continue;
            }
            let [red, green, blue] = element.color_shift;
            let color = [
                finite_or(red, 1.0),
                finite_or(green, 1.0),
                finite_or(blue, 1.0),
                1.0,
            ];
            let corners = [
                ([-0.5, -0.5], [0.0, 1.0]),
                ([0.5, -0.5], [1.0, 1.0]),
                ([0.5, 0.5], [1.0, 0.0]),
                ([-0.5, -0.5], [0.0, 1.0]),
                ([0.5, 0.5], [1.0, 0.0]),
                ([-0.5, 0.5], [0.0, 0.0]),
            ];
            let vertices = corners
                .into_iter()
                .map(|(offset, uv)| gpu_vertex([0.0; 3], uv, 0.0, offset, color))
                .collect::<Vec<_>>();
            let texture = texture_handles
                .and_then(|handles| handles.handles.get(element_index))
                .cloned()
                .flatten();
            let size = sanitize_positive(flare.radius, 1.0) * sanitize_positive(element.size, 1.0);
            let size = size.clamp(1.0e-3, 64.0);
            let Some(material) =
                effect_material_for(&mut storage, &mut materials, texture, AlphaMode::Add)
            else {
                continue;
            };
            let child = commands
                .spawn((
                    NwnFlareGpuElement {
                        owner,
                        element: element_index,
                    },
                    Transform::IDENTITY,
                    if flare.enabled {
                        Visibility::Inherited
                    } else {
                        Visibility::Hidden
                    },
                    NoFrustumCulling,
                ))
                .id();
            let Some(allocation) = storage.allocate(child, vertices.len()) else {
                continue;
            };
            storage.write_allocation(
                allocation,
                &vertices,
                Vec4::new(4.0, size, finite_or(element.position, 0.0), 0.0),
            );
            commands.entity(child).insert((
                NwnEffectGpuState {
                    allocation,
                    // Flare vertices and parameters are authored once. The
                    // visibility system only toggles the ordinary Bevy
                    // component, so the batch synchronizer must not repack it.
                    uploaded_revision: u64::MAX,
                },
                MeshTag::new(allocation.slot),
                Mesh3d(mesh.clone()),
                MeshMaterial3d::<NwnEffectMaterial>(material),
            ));
            commands.entity(owner).add_child(child);
        }
    }
}

fn sync_nwn_flare_render_visibility(
    flares: Query<&NwnLensFlare>,
    mut elements: Query<(&NwnFlareGpuElement, &mut Visibility)>,
) {
    for (element, mut visibility) in &mut elements {
        *visibility = if flares.get(element.owner).is_ok_and(|flare| flare.enabled) {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
    }
}

/// Reclaims slots left by draw entities that disappeared between `PostUpdate`
/// runs. Running this sweep separately from uploads keeps slot reuse
/// predictable.
fn reclaim_nwn_effect_gpu_slots(
    live_entities: Query<Entity, With<NwnEffectGpuState>>,
    mut storage: ResMut<NwnEffectGpuStorage>,
) {
    if storage.allocations.is_empty() {
        return;
    }
    let live_entities = live_entities.iter().collect::<HashSet<_>>();
    let stale = storage
        .allocations
        .keys()
        .filter(|entity| !live_entities.contains(entity))
        .copied()
        .collect::<Vec<_>>();
    for entity in stale {
        storage.release_entity(entity);
    }
}

fn flush_nwn_effect_gpu_storage(
    storage: &mut NwnEffectGpuStorage,
    vertex_buffers: &mut Assets<ShaderBuffer>,
) {
    if !storage.dirty_header_slots.is_empty() {
        if let Some(handle) = storage.header_buffer.as_ref()
            && let Some(mut buffer) = vertex_buffers.get_mut(handle)
        {
            *buffer = crate::material::storage_buffer(&storage.headers);
        }
        storage.dirty_header_slots.clear();
    }
    if !storage.dirty_vertex_ranges.is_empty() {
        if let Some(handle) = storage.vertex_buffer.as_ref()
            && let Some(mut buffer) = vertex_buffers.get_mut(handle)
        {
            *buffer = crate::material::storage_buffer(&storage.vertices);
        }
        storage.dirty_vertex_ranges.clear();
    }
}

/// Uploads changed effect batches to stable GPU storage/material assets.
///
/// This is the only effect path that touches GPU-facing assets. It runs only
/// when a simulation revision changes; the static draw envelope remains
/// untouched for the lifetime of the application. All changed allocations are
/// coalesced into the shared storage arenas and flushed once after the query.
fn sync_nwn_effect_gpu_assets(
    emitters: Query<&NwnEmitter>,
    ribbons: Query<&NwnRibbon>,
    danglies: Query<&NwnDangly>,
    mut batches: NwnEffectGpuBatchQuery<'_, '_>,
    render_assets: Res<NwnEffectRenderAssets>,
    mut storage: ResMut<NwnEffectGpuStorage>,
    materials: Option<ResMut<Assets<NwnEffectMaterial>>>,
    vertex_buffers: Option<ResMut<Assets<ShaderBuffer>>>,
) {
    let (Some(mut vertex_buffers), Some(mut materials)) = (vertex_buffers, materials) else {
        return;
    };

    for (entity, batch, mut state, mut mesh, mut mesh_material, mut mesh_tag) in &mut batches {
        let (revision, kind, ribbon_half_width, texture, alpha_mode) = match batch.kind {
            NwnEffectVisualKind::Emitter => {
                let Ok(emitter) = emitters.get(batch.owner) else {
                    continue;
                };
                let texture = emitter.texture.clone();
                let kind = match emitter.render_mode {
                    NwnEmitterRenderMode::Billboard => 0.0,
                    NwnEmitterRenderMode::WorldZ => 3.0,
                    NwnEmitterRenderMode::Linked | NwnEmitterRenderMode::Explosion => 2.0,
                };
                let alpha_mode = if emitter.additive {
                    AlphaMode::Add
                } else {
                    AlphaMode::Blend
                };
                (emitter.revision, kind, 0.0, texture, alpha_mode)
            }
            NwnEffectVisualKind::Ribbon => {
                let Ok(ribbon) = ribbons.get(batch.owner) else {
                    continue;
                };
                let width = sanitize_nonnegative(ribbon.width, 1.0) * 0.5;
                (ribbon.revision, 1.0, width, None, AlphaMode::Blend)
            }
            NwnEffectVisualKind::Dangly => {
                let Ok(dangly) = danglies.get(batch.owner) else {
                    continue;
                };
                (dangly.revision, 2.0, 0.0, None, AlphaMode::Blend)
            }
        };

        let Some(material) = effect_material_for(&mut storage, &mut materials, texture, alpha_mode)
        else {
            continue;
        };
        if mesh_material.0 != material {
            mesh_material.0 = material;
        }
        if state.uploaded_revision == revision {
            continue;
        }

        // Packing is intentionally deferred until the revision check above.
        // A steady-state effect therefore performs no per-frame Vec
        // allocation or source-geometry walk.
        let gpu_vertices = match batch.kind {
            NwnEffectVisualKind::Emitter => {
                let Ok(emitter) = emitters.get(batch.owner) else {
                    continue;
                };
                gpu_vertices_from_emitter(emitter)
            }
            NwnEffectVisualKind::Ribbon => {
                let Ok(ribbon) = ribbons.get(batch.owner) else {
                    continue;
                };
                gpu_vertices_from_ribbon(ribbon)
            }
            NwnEffectVisualKind::Dangly => {
                let Ok(dangly) = danglies.get(batch.owner) else {
                    continue;
                };
                gpu_vertices_from_dangly(dangly)
            }
        };

        let vertex_count = gpu_vertices.len();
        let required_capacity = render_assets
            .capacity_for_vertex_count(vertex_count)
            .unwrap_or(vertex_count.max(1));
        let allocation = storage.ensure_capacity(entity, state.allocation, required_capacity);
        if allocation != state.allocation {
            state.allocation = allocation;
            mesh_tag.value = allocation.slot;
        }
        if let Some(envelope) = render_assets.mesh_for_vertex_count(vertex_count)
            && mesh.0 != envelope
        {
            mesh.0 = envelope;
        }
        storage.write_allocation(
            allocation,
            &gpu_vertices,
            Vec4::new(kind, ribbon_half_width, 0.0, 0.0),
        );
        state.uploaded_revision = revision;
    }
    flush_nwn_effect_gpu_storage(&mut storage, &mut vertex_buffers);
}

type NwnEffectGpuBatchQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static NwnEffectBatchVisual,
        &'static mut NwnEffectGpuState,
        &'static mut Mesh3d,
        &'static mut MeshMaterial3d<NwnEffectMaterial>,
        &'static mut MeshTag,
    ),
>;

fn gpu_vertices_from_emitter(emitter: &NwnEmitter) -> Vec<NwnEffectGpuVertex> {
    let mut result = Vec::with_capacity(
        emitter
            .particles
            .len()
            .saturating_mul(6)
            .min(NWN_EFFECT_MAX_RENDER_VERTICES),
    );
    if emitter.render_mode == NwnEmitterRenderMode::Linked {
        let mut previous = None;
        for particle in emitter
            .particles
            .iter()
            .take(NWN_EFFECT_MAX_BUFFER_VERTICES / 2)
        {
            let half_width = sanitize_nonnegative(particle.size, 0.0) * 0.5;
            let [x, y, z] = particle.position;
            let left = [x - half_width, y, z];
            let right = [x + half_width, y, z];
            if let Some((previous_left, previous_right, previous_color)) = previous {
                result.push(gpu_vertex(
                    previous_left,
                    [0.0, 0.0],
                    0.0,
                    [0.0; 2],
                    previous_color,
                ));
                result.push(gpu_vertex(left, [0.0, 0.0], 0.0, [0.0; 2], particle.color));
                result.push(gpu_vertex(
                    previous_right,
                    [1.0, 0.0],
                    0.0,
                    [0.0; 2],
                    previous_color,
                ));
                result.push(gpu_vertex(
                    previous_right,
                    [1.0, 0.0],
                    0.0,
                    [0.0; 2],
                    previous_color,
                ));
                result.push(gpu_vertex(left, [0.0, 0.0], 0.0, [0.0; 2], particle.color));
                result.push(gpu_vertex(right, [1.0, 0.0], 0.0, [0.0; 2], particle.color));
            }
            previous = Some((left, right, particle.color));
        }
        return ensure_gpu_vertex(result);
    }

    for particle in emitter
        .particles
        .iter()
        .take(NWN_EFFECT_MAX_BUFFER_VERTICES / 4)
    {
        let half_size = sanitize_nonnegative(particle.size, 0.0) * 0.5;
        let [u0, v0, u1, v1] = emitter.atlas_uv(particle.frame);
        let [x, y, z] = particle.position;
        let corners = [
            ([-half_size, -half_size], [u0, v1]),
            ([half_size, -half_size], [u1, v1]),
            ([half_size, half_size], [u1, v0]),
            ([-half_size, half_size], [u0, v0]),
        ];
        result.push(gpu_vertex(
            [x, y, z],
            corners[0].1,
            0.0,
            corners[0].0,
            particle.color,
        ));
        result.push(gpu_vertex(
            [x, y, z],
            corners[1].1,
            0.0,
            corners[1].0,
            particle.color,
        ));
        result.push(gpu_vertex(
            [x, y, z],
            corners[2].1,
            0.0,
            corners[2].0,
            particle.color,
        ));
        result.push(gpu_vertex(
            [x, y, z],
            corners[0].1,
            0.0,
            corners[0].0,
            particle.color,
        ));
        result.push(gpu_vertex(
            [x, y, z],
            corners[2].1,
            0.0,
            corners[2].0,
            particle.color,
        ));
        result.push(gpu_vertex(
            [x, y, z],
            corners[3].1,
            0.0,
            corners[3].0,
            particle.color,
        ));
    }
    ensure_gpu_vertex(result)
}

fn gpu_vertices_from_ribbon(ribbon: &NwnRibbon) -> Vec<NwnEffectGpuVertex> {
    let mut result = Vec::with_capacity(
        ribbon
            .points
            .len()
            .saturating_sub(1)
            .saturating_mul(6)
            .min(NWN_EFFECT_MAX_RENDER_VERTICES),
    );
    let denominator = ribbon.points.len().saturating_sub(1);
    for segment in 0..denominator {
        let Some(left_point) = ribbon.points.get(segment) else {
            break;
        };
        let Some(right_point) = ribbon.points.get(segment + 1) else {
            break;
        };
        let left_u = usize_to_f32(segment) / usize_to_f32(denominator);
        let right_u = usize_to_f32(segment + 1) / usize_to_f32(denominator);
        result.push(gpu_vertex(
            left_point.position,
            [left_u, 0.0],
            -1.0,
            [0.0; 2],
            left_point.color,
        ));
        result.push(gpu_vertex(
            right_point.position,
            [right_u, 0.0],
            -1.0,
            [0.0; 2],
            right_point.color,
        ));
        result.push(gpu_vertex(
            left_point.position,
            [left_u, 0.0],
            1.0,
            [0.0; 2],
            left_point.color,
        ));
        result.push(gpu_vertex(
            left_point.position,
            [left_u, 0.0],
            1.0,
            [0.0; 2],
            left_point.color,
        ));
        result.push(gpu_vertex(
            right_point.position,
            [right_u, 0.0],
            -1.0,
            [0.0; 2],
            right_point.color,
        ));
        result.push(gpu_vertex(
            right_point.position,
            [right_u, 0.0],
            1.0,
            [0.0; 2],
            right_point.color,
        ));
    }
    ensure_gpu_vertex(result)
}

fn gpu_vertices_from_dangly(dangly: &NwnDangly) -> Vec<NwnEffectGpuVertex> {
    let result = dangly
        .vertices
        .iter()
        .take(NWN_EFFECT_MAX_RENDER_VERTICES)
        .map(|vertex| gpu_vertex(vertex.position, [0.0, 0.0], 0.0, [0.0; 2], [1.0; 4]))
        .collect();
    ensure_gpu_vertex(result)
}

fn gpu_vertex(
    position: [f32; 3],
    uv: [f32; 2],
    side: f32,
    billboard_offset: [f32; 2],
    color: [f32; 4],
) -> NwnEffectGpuVertex {
    NwnEffectGpuVertex {
        position: Vec4::new(position[0], position[1], position[2], billboard_offset[1]),
        uv_side:  Vec4::new(uv[0], uv[1], side, billboard_offset[0]),
        color:    Vec4::from_array(color),
    }
}

fn ensure_gpu_vertex(mut vertices: Vec<NwnEffectGpuVertex>) -> Vec<NwnEffectGpuVertex> {
    if vertices.is_empty() {
        vertices.push(NwnEffectGpuVertex::default());
    }
    vertices
}

/// Spawns one reusable batch child per simulated effect owner.
///
/// Child entities carry only renderer-facing buffers and marker metadata.
/// They do not allocate or mutate a source mesh. Explosion owners additionally
/// receive up to 32 [`WorldAssetRoot`] children when a chunk model handle is
/// available; each root is reused for every trigger.
pub fn ensure_nwn_effect_visuals(
    mut commands: Commands,
    emitters: Query<(Entity, &NwnEmitter)>,
    ribbons: Query<Entity, With<NwnRibbon>>,
    danglies: Query<Entity, With<NwnDangly>>,
    explosions: Query<(Entity, &NwnExplosion)>,
    batches: Query<&NwnEffectBatchVisual>,
    chunks: Query<&NwnExplosionChunkVisual>,
) {
    let mut existing = HashSet::new();
    for batch in &batches {
        existing.insert((batch.owner, batch.kind));
    }
    for (entity, emitter) in &emitters {
        if emitter.render_mode != NwnEmitterRenderMode::Explosion
            && existing.insert((entity, NwnEffectVisualKind::Emitter))
        {
            let child = commands
                .spawn((
                    NwnEffectBatchVisual {
                        owner: entity,
                        kind:  NwnEffectVisualKind::Emitter,
                    },
                    Transform::IDENTITY,
                    Visibility::Inherited,
                ))
                .id();
            commands.entity(entity).add_child(child);
        }
    }
    for entity in &ribbons {
        if existing.insert((entity, NwnEffectVisualKind::Ribbon)) {
            let child = commands
                .spawn((
                    NwnEffectBatchVisual {
                        owner: entity,
                        kind:  NwnEffectVisualKind::Ribbon,
                    },
                    Transform::IDENTITY,
                    Visibility::Inherited,
                ))
                .id();
            commands.entity(entity).add_child(child);
        }
    }
    for entity in &danglies {
        if existing.insert((entity, NwnEffectVisualKind::Dangly)) {
            let child = commands
                .spawn((
                    NwnEffectBatchVisual {
                        owner: entity,
                        kind:  NwnEffectVisualKind::Dangly,
                    },
                    Transform::IDENTITY,
                    Visibility::Inherited,
                ))
                .id();
            commands.entity(entity).add_child(child);
        }
    }
    for (entity, explosion) in &explosions {
        let Some(chunk_model) = explosion.chunk_model.as_ref() else {
            continue;
        };
        let mut slots = HashSet::new();
        for visual in &chunks {
            if visual.explosion == entity {
                slots.insert(visual.slot);
            }
        }
        for slot in 0..NWN_EXPLOSION_MAX_CHUNKS {
            if slots.contains(&slot) {
                continue;
            }
            let child = commands
                .spawn((
                    WorldAssetRoot(chunk_model.clone()),
                    NwnExplosionChunkVisual::new(entity, slot),
                    Transform::IDENTITY,
                    Visibility::Hidden,
                ))
                .id();
            commands.entity(entity).add_child(child);
        }
    }
}

/// ECS system set containing emitter, ribbon, explosion, and dangly updates.
#[derive(SystemSet, Clone, Debug, Hash, PartialEq, Eq)]
pub struct NwnEffectsSet;

/// Advances every supported NWN effect by one Bevy fixed tick.
///
/// This system intentionally reads [`Time<Fixed>`] rather than the ordinary
/// frame clock. Bevy runs [`FixedUpdate`] zero or more times between rendered
/// frames, so effects remain deterministic when the render frame rate varies,
/// and pause/time scaling are inherited from Bevy's virtual clock.
pub fn advance_nwn_effects(
    time: Res<Time<Fixed>>,
    mut emitters: Query<&mut NwnEmitter>,
    mut ribbons: Query<&mut NwnRibbon>,
    mut danglies: Query<&mut NwnDangly>,
    mut explosions: Query<&mut NwnExplosion>,
) {
    let delta = time.delta_secs();
    for mut emitter in &mut emitters {
        emitter.step(delta);
    }
    for mut ribbon in &mut ribbons {
        ribbon.step(delta);
    }
    for mut dangly in &mut danglies {
        dangly.step(delta);
    }
    for mut explosion in &mut explosions {
        explosion.step(delta);
    }
}

/// Bevy plugin that advances NWN effects during [`FixedUpdate`].
#[derive(Debug, Default)]
pub struct NwnEffectsPlugin;

impl Plugin for NwnEffectsPlugin {
    fn build(&self, app: &mut App) {
        // AssetPlugin and RenderPlugin own the resources used by the native
        // material bridge. Keep deterministic FixedUpdate simulation usable
        // in a bare `App::new()` without manufacturing a partial asset stack.
        let rendering_available = app.world().contains_resource::<bevy::asset::AssetServer>()
            && app.world().contains_resource::<Assets<Mesh>>();
        if rendering_available {
            if app
                .world()
                .contains_resource::<bevy::asset::io::embedded::EmbeddedAssetRegistry>()
            {
                embedded_asset!(app, "shaders/nwn_effect.wesl");
            }
            if !app.world().contains_resource::<Assets<ShaderBuffer>>() {
                app.init_asset::<ShaderBuffer>();
            }
            app.add_plugins(MaterialPlugin::<NwnEffectMaterial>::default());
        }
        app.init_resource::<NwnEffectRenderAssets>()
            .init_resource::<NwnEffectGpuStorage>()
            .add_systems(FixedUpdate, advance_nwn_effects.in_set(NwnEffectsSet))
            .add_systems(
                PostUpdate,
                (
                    reclaim_nwn_effect_gpu_slots,
                    ensure_nwn_effect_visuals,
                    ensure_nwn_effect_gpu_storage,
                    ensure_nwn_effect_render_components,
                    ensure_nwn_flare_render_components,
                    sync_nwn_flare_render_visibility,
                    sync_nwn_effect_gpu_assets,
                    sync_nwn_explosion_chunk_visuals,
                )
                    .chain()
                    .before(bevy::transform::TransformSystems::Propagate),
            );
    }
}

fn sanitize_positive(value: f32, fallback: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        fallback
    }
}

fn sanitize_nonnegative(value: f32, fallback: f32) -> f32 {
    if value.is_finite() && value >= 0.0 {
        value
    } else {
        fallback
    }
}

fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() { value } else { fallback }
}

fn lerp(start: f32, end: f32, amount: f32) -> f32 {
    start + (end - start) * amount
}

fn lerp_color(start: [f32; 4], end: [f32; 4], amount: f32) -> [f32; 4] {
    let [start_r, start_g, start_b, start_a] = start;
    let [end_r, end_g, end_b, end_a] = end;
    [
        lerp(start_r, end_r, amount),
        lerp(start_g, end_g, amount),
        lerp(start_b, end_b, amount),
        lerp(start_a, end_a, amount),
    ]
}

fn frame_for_age(frame_count: u32, normalized_age: f32) -> u32 {
    if frame_count <= 1 {
        0
    } else {
        let fraction = normalized_age.clamp(0.0, 1.0);
        let last = frame_count.saturating_sub(1);
        let mut frame = 0_u32;
        let mut threshold = 1_u32;
        while threshold <= last {
            if fraction >= u32_to_f32(threshold) / u32_to_f32(last) {
                frame = threshold;
            }
            if threshold == last {
                break;
            }
            threshold += 1;
        }
        frame
    }
}

fn centered_random(state: &mut u64) -> f32 {
    *state = state
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    let high = u16::try_from(*state >> 48).unwrap_or(u16::MAX);
    (f32::from(high) / f32::from(u16::MAX)) * 2.0 - 1.0
}

fn usize_to_f32(value: usize) -> f32 {
    let value = u16::try_from(value).unwrap_or(u16::MAX);
    f32::from(value)
}

fn u32_to_f32(value: u32) -> f32 {
    let value = u16::try_from(value).unwrap_or(u16::MAX);
    f32::from(value)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn emitter_is_deterministic_across_fixed_tick_splits() {
        let mut first = NwnEmitter::new(7);
        first.birthrate = 30.0;
        first.lifetime = 2.0;
        first.random_velocity = [1.0, 2.0, 3.0];
        first.max_particles = 64;
        let mut second = first.clone();
        for _ in 0..30 {
            first.step(1.0 / 60.0);
        }
        for _ in 0..15 {
            second.step(1.0 / 60.0);
        }
        for _ in 0..15 {
            second.step(1.0 / 60.0);
        }
        assert_eq!(first.particles, second.particles);
        assert_eq!(first.particle_count(), 15);
    }

    #[test]
    fn effects_run_on_bevy_fixed_update_instead_of_render_update() {
        fn noop() {}

        let mut app = App::new();
        app.add_plugins(NwnEffectsPlugin)
            .add_systems(Update, noop)
            // 64 Hz is Bevy's default and has an exact 15.625 ms duration,
            // which keeps the test durations on fixed-clock boundaries.
            .insert_resource(Time::<Fixed>::from_hz(64.0));
        let mut emitter = NwnEmitter::new(19);
        emitter.birthrate = 64.0;
        emitter.max_particles = 8;
        let entity = app.world_mut().spawn(emitter).id();

        // Running the ordinary Update schedule does not advance effects. A
        // frame-based system would already have advanced the emitter here.
        app.world_mut().run_schedule(Update);
        assert_eq!(
            app.world()
                .get::<NwnEmitter>(entity)
                .unwrap()
                .particle_count(),
            0
        );

        // Supplying Bevy's fixed clock delta and running FixedUpdate executes
        // one complete deterministic tick.
        app.world_mut()
            .resource_mut::<Time<Fixed>>()
            .advance_by(Duration::from_secs_f32(1.0 / 64.0));
        app.world_mut().run_schedule(FixedUpdate);
        let emitter = app.world().get::<NwnEmitter>(entity).unwrap();
        assert_eq!(emitter.particle_count(), 1);
        assert_eq!(emitter.revision(), 1);
    }

    #[test]
    fn effects_are_deterministic_across_render_frame_splits() {
        fn app_with_emitter() -> (App, Entity) {
            let mut app = App::new();
            app.add_plugins(NwnEffectsPlugin)
                .insert_resource(Time::<Fixed>::from_hz(64.0));
            let mut emitter = NwnEmitter::new(31);
            emitter.birthrate = 30.0;
            emitter.lifetime = 2.0;
            emitter.random_velocity = [1.0, 2.0, 3.0];
            emitter.max_particles = 64;
            let entity = app.world_mut().spawn(emitter).id();
            (app, entity)
        }

        let (mut one_frame, one_entity) = app_with_emitter();
        for _ in 0..32 {
            one_frame
                .world_mut()
                .resource_mut::<Time<Fixed>>()
                .advance_by(Duration::from_secs_f32(1.0 / 64.0));
            one_frame.world_mut().run_schedule(FixedUpdate);
        }

        let (mut two_frames, two_entity) = app_with_emitter();
        for _ in 0..16 {
            two_frames
                .world_mut()
                .resource_mut::<Time<Fixed>>()
                .advance_by(Duration::from_secs_f32(1.0 / 64.0));
            two_frames.world_mut().run_schedule(FixedUpdate);
        }
        for _ in 0..16 {
            two_frames
                .world_mut()
                .resource_mut::<Time<Fixed>>()
                .advance_by(Duration::from_secs_f32(1.0 / 64.0));
            two_frames.world_mut().run_schedule(FixedUpdate);
        }

        assert_eq!(
            one_frame.world().get::<NwnEmitter>(one_entity).unwrap(),
            two_frames.world().get::<NwnEmitter>(two_entity).unwrap(),
        );
    }

    #[test]
    fn effect_revisions_track_fixed_simulation_and_authored_changes() {
        let mut emitter = NwnEmitter::new(1);
        assert_eq!(emitter.revision(), 0);
        emitter.step(1.0 / 60.0);
        assert_eq!(emitter.revision(), 1);
        emitter.mark_changed();
        assert_eq!(emitter.revision(), 2);

        let mut ribbon = NwnRibbon::default();
        ribbon.push_point([0.0, 0.0, 0.0]);
        assert_eq!(ribbon.revision(), 1);
        ribbon.step(1.0 / 60.0);
        assert_eq!(ribbon.revision(), 2);

        let mut explosion = NwnExplosion::new();
        explosion.trigger(1, 1, 1.0, 1.0, 1.0);
        assert_eq!(explosion.revision(), 1);
        explosion.step(1.0 / 60.0);
        assert_eq!(explosion.revision(), 2);

        let mut dangly = NwnDangly::default();
        dangly.add_vertex([0.0, 0.0, 0.0], 1.0);
        assert_eq!(dangly.revision(), 1);
        dangly.step(1.0 / 60.0);
        assert_eq!(dangly.revision(), 2);
    }

    #[test]
    fn emitter_updates_motion_and_expires_particles() {
        let mut emitter = NwnEmitter::new(3);
        emitter.birthrate = 60.0;
        emitter.lifetime = 0.05;
        emitter.gravity = [0.0, 0.0, -1.0];
        emitter.step(1.0 / 60.0);
        assert_eq!(emitter.particle_count(), 1);
        let Some(first_particle) = emitter.particles.first() else {
            return;
        };
        let [_, _, initial_z] = first_particle.position;
        emitter.birthrate = 0.0;
        emitter.step(1.0 / 60.0);
        assert_eq!(emitter.particle_count(), 1);
        if let Some(particle) = emitter.particles.first() {
            let [_, _, position_z] = particle.position;
            let [_, _, velocity_z] = particle.velocity;
            assert!(position_z > initial_z);
            assert!(velocity_z < 1.0);
        }
        for _ in 0..6 {
            emitter.step(1.0 / 60.0);
        }
        assert!(emitter.particles.is_empty());
    }

    #[test]
    fn ribbon_trims_and_ages_points() {
        let mut ribbon = NwnRibbon {
            max_points: 2,
            lifetime: 0.5,
            ..NwnRibbon::default()
        };
        ribbon.push_point([0.0, 0.0, 0.0]);
        ribbon.push_point([1.0, 0.0, 0.0]);
        ribbon.push_point([2.0, 0.0, 0.0]);
        assert_eq!(ribbon.points.len(), 2);
        let Some(first_point) = ribbon.points.first() else {
            return;
        };
        let [first_x, _, _] = first_point.position;
        assert_eq!(first_x, 1.0);
        assert_eq!(gpu_vertices_from_ribbon(&ribbon).len(), 6);
        ribbon.step(0.5);
        assert!(ribbon.points.is_empty());
    }

    #[test]
    fn dangly_pins_zero_constraint_and_moves_free_vertex() {
        let mut dangly = NwnDangly {
            displacement: 1.0,
            tightness: 0.5,
            period: 1.0,
            wind: [1.0, 0.0, 0.0],
            ..NwnDangly::default()
        };
        dangly.add_vertex([0.0, 0.0, 0.0], 0.0);
        dangly.add_vertex([0.0, 0.0, 0.0], 1.0);
        dangly.step(0.25);
        let Some(pinned) = dangly.vertices.first() else {
            return;
        };
        let Some(free) = dangly.vertices.get(1) else {
            return;
        };
        assert_eq!(pinned.position, [0.0, 0.0, 0.0]);
        assert_ne!(free.position, [0.0, 0.0, 0.0]);
    }

    #[test]
    fn frame_selection_is_monotonic() {
        assert_eq!(frame_for_age(1, 0.5), 0);
        assert_eq!(frame_for_age(4, 0.0), 0);
        assert_eq!(frame_for_age(4, 1.0), 3);
        assert!(frame_for_age(4, 0.75) >= frame_for_age(4, 0.25));
    }

    #[test]
    fn explosion_chunks_follow_gravity_and_expire() {
        let mut explosion = NwnExplosion::new();
        explosion.chunks.push(NwnExplosionChunk {
            position:            [0.0; 3],
            velocity:            [0.0, 0.0, 1.0],
            rotation_axis_angle: [0.0, 0.0, 1.0, 0.0],
            angular_velocity:    2.0,
            age:                 0.0,
            lifetime:            0.1,
        });
        explosion.step(1.0 / 60.0);
        assert_eq!(explosion.chunks.len(), 1);
        let Some(chunk) = explosion.chunks.first() else {
            return;
        };
        let [_, _, position_z] = chunk.position;
        let [_, _, _, angle] = chunk.rotation_axis_angle;
        assert!(position_z > 0.0);
        assert!(angle > 0.0);
        for _ in 0..6 {
            explosion.step(1.0 / 60.0);
        }
        assert!(explosion.chunks.is_empty());
    }

    #[test]
    fn explosion_trigger_is_deterministic_and_bounded() {
        let mut first = NwnExplosion::new();
        let mut second = NwnExplosion::new();
        assert_eq!(
            first.trigger(42, NWN_EXPLOSION_MAX_CHUNKS + 8, 2.0, 6.0, 1.5),
            NWN_EXPLOSION_MAX_CHUNKS
        );
        assert_eq!(
            second.trigger(42, NWN_EXPLOSION_MAX_CHUNKS + 8, 2.0, 6.0, 1.5),
            NWN_EXPLOSION_MAX_CHUNKS
        );
        assert_eq!(first.chunks, second.chunks);
        assert_eq!(first.chunks.len(), NWN_EXPLOSION_MAX_CHUNKS);
        assert!(
            first
                .chunks
                .iter()
                .all(|chunk| chunk.lifetime == 1.5 && chunk.age == 0.0)
        );
    }

    #[test]
    fn explosion_chunk_visual_transform_and_slot_bounds_are_stable() {
        let mut explosion = NwnExplosion::new();
        explosion.trigger(9, 1, 1.0, 2.0, 1.0);
        let visual = NwnExplosionChunkVisual::new(Entity::PLACEHOLDER, usize::MAX);
        assert_eq!(visual.slot, NWN_EXPLOSION_MAX_CHUNKS - 1);
        let Some(chunk) = explosion.chunks.first() else {
            return;
        };
        let transform = nwn_explosion_chunk_transform(chunk);
        assert!(transform.translation.is_finite());
        assert!(transform.rotation.is_finite());
        assert_eq!(transform.scale, Vec3::ONE);
    }

    #[test]
    fn emitter_gpu_upload_batches_particles_and_atlas_uvs() {
        let mut emitter = NwnEmitter::new(11);
        emitter.atlas_columns = 2;
        emitter.atlas_rows = 2;
        emitter.frame_count = 4;
        emitter.particles = vec![NwnParticle {
            position: [1.0, 2.0, 3.0],
            velocity: [0.0; 3],
            age:      0.5,
            lifetime: 1.0,
            size:     2.0,
            rotation: 0.0,
            color:    [0.5, 0.6, 0.7, 0.8],
            frame:    2,
        }];
        let buffer = gpu_vertices_from_emitter(&emitter);
        assert_eq!(buffer.len(), 6);
        assert!(
            buffer
                .iter()
                .all(|vertex| vertex.color == Vec4::new(0.5, 0.6, 0.7, 0.8))
        );
        assert_eq!(
            buffer.first().map(|vertex| vertex.uv_side),
            Some(Vec4::new(0.0, 1.0, 0.0, -1.0))
        );
        assert_eq!(
            buffer.get(2).map(|vertex| vertex.uv_side),
            Some(Vec4::new(0.5, 0.5, 0.0, 1.0))
        );
    }

    #[test]
    fn gpu_uploads_are_bounded_and_explosion_chunks_are_bounded() {
        let mut emitter = NwnEmitter::new(3);
        emitter.particles = vec![
            NwnParticle {
                position: [0.0; 3],
                velocity: [0.0; 3],
                age:      0.0,
                lifetime: 1.0,
                size:     1.0,
                rotation: 0.0,
                color:    [1.0; 4],
                frame:    0,
            };
            NWN_EFFECT_MAX_BUFFER_VERTICES + 8
        ];
        let buffer = gpu_vertices_from_emitter(&emitter);
        assert!(buffer.len() <= NWN_EFFECT_MAX_RENDER_VERTICES);

        let mut explosion = NwnExplosion::new();
        explosion.trigger(3, NWN_EXPLOSION_MAX_CHUNKS + 1, 1.0, 1.0, 1.0);
        assert_eq!(explosion.chunks.len(), NWN_EXPLOSION_MAX_CHUNKS);
    }
}
