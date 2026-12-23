//! Updates per-instance materials and selects NWN lights for both rendering and
//! headless tests. Bevy's `AnimationPlayer` and `AnimationTransitions` handle
//! playback.

use std::collections::BTreeMap;

use bevy::{
    app::AnimationSystems, camera::primitives::Aabb, light::PointLight, mesh::MeshTag,
    pbr::MeshMaterial3d, prelude::*, render::storage::ShaderBuffer,
    world_serialization::WorldInstance,
};

use crate::{
    animation::{
        NwnAnimMeshPose, NwnDanglyAnimationChannels, NwnEmitterAnimationChannels,
        NwnLightAnimationChannels, NwnMaterialAnimationChannels,
    },
    asset::{NwnBlueprintPart, NwnModelNode, NwnPrimitiveRef},
    material::{
        NwnAnimMeshBuffer, NwnAnimMeshGpuVertex, NwnMaterialBuffer, NwnMaterialBufferEntry,
        NwnRenderMaterial,
    },
};

/// Maximum number of ambient/static NWN lights uploaded to one material.
///
/// The fixed size bounds each entry in the shared per-primitive storage
/// buffer and matches Aurora's limited selected-light behavior.
pub const NWN_MAX_AMBIENT_LIGHTS: usize = 4;

/// Maximum number of dynamic NWN lights uploaded to one material.
pub const NWN_MAX_DYNAMIC_LIGHTS: usize = 4;

/// Runtime plugin for NWN texture/material/light runtime state.
#[derive(Debug, Default)]
pub struct NwnRuntimePlugin;

impl Plugin for NwnRuntimePlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            PostUpdate,
            (
                sync_nwn_animation_channels,
                reconcile_nwn_native_lights,
                assign_nwn_material_instance_slots,
                crate::animation::restore_idle_nwn_animmesh_poses,
                sync_nwn_animmesh_gpu_buffer,
                sync_nwn_material_animation_channels,
                apply_nwn_blueprint_overrides,
            )
                .chain()
                .after(AnimationSystems)
                .before(bevy::transform::TransformSystems::Propagate),
        )
        .add_systems(
            PostUpdate,
            (
                sync_nwn_material_lights,
                sync_nwn_material_buffer,
                flush_nwn_material_buffer,
                flush_nwn_animmesh_buffer,
            )
                .chain()
                .after(bevy::transform::TransformSystems::Propagate),
        )
        .init_resource::<NwnMaterialBuffer>();
    }
}

/// Applies blueprint overrides when the nested [`WorldInstance`] appears or its
/// appearance records change. [`NwnPrimitiveRef`] identifies the model parts to
/// update. Unchanged instances need no traversal.
type NwnBlueprintOverrideRoots<'w, 's> = Query<
    'w,
    's,
    (&'static NwnBlueprintPart, &'static Children),
    (
        With<WorldInstance>,
        Or<(
            Changed<WorldInstance>,
            Changed<NwnBlueprintPart>,
            Changed<Children>,
        )>,
    ),
>;

/// Applies blueprint-specific material and hidden-node overrides once the
/// referenced model world has been instantiated by Bevy.
pub fn apply_nwn_blueprint_overrides(
    roots: NwnBlueprintOverrideRoots<'_, '_>,
    children: Query<&Children>,
    nodes: Query<&NwnModelNode>,
    mut primitives: Query<(
        &NwnPrimitiveRef,
        &mut MeshMaterial3d<NwnRenderMaterial>,
        &mut Visibility,
    )>,
) {
    for (part, root_children) in &roots {
        let mut pending = root_children.iter().collect::<Vec<_>>();
        let mut descendants = Vec::new();
        let mut node_names = BTreeMap::new();
        while let Some(entity) = pending.pop() {
            if let Ok(descendants) = children.get(entity) {
                pending.extend(descendants.iter());
            }
            if let Ok(node) = nodes.get(entity) {
                node_names.insert((node.part_index, node.node_index), node.name.clone());
            }
            descendants.push(entity);
        }
        for entity in descendants {
            let Ok((primitive, mut material, mut visibility)) = primitives.get_mut(entity) else {
                continue;
            };
            let Some(override_record) = part
                .overrides
                .iter()
                .find(|record| record.part_index == primitive.part_index)
            else {
                continue;
            };

            if let Some(Some(replacement)) = override_record.materials.get(primitive.material_index)
            {
                material.0 = replacement.clone();
            }

            let hidden = node_names
                .get(&(primitive.part_index, primitive.source_node))
                .is_some_and(|node_name| {
                    override_record
                        .hidden_nodes
                        .iter()
                        .any(|name| name.eq_ignore_ascii_case(node_name))
                });
            if hidden {
                *visibility = Visibility::Hidden;
            }
        }
    }
}

/// Copies values written by Bevy's animation evaluator into the small NWN
/// runtime adapters. The graph and all playback state remain Bevy-owned; this
/// system only translates evaluated component fields into renderer-neutral
/// authored state. It is change-filtered so idle instances do not touch
/// material, light, emitter, or dangly data every frame.
fn sync_nwn_animation_channels(
    mut commands: Commands,
    mut lights: NwnLightChannelsQuery<'_, '_>,
    mut emitters: NwnEmitterChannelsQuery<'_, '_>,
    mut danglies: NwnDanglyChannelsQuery<'_, '_>,
) {
    for (entity, channels, mut light, point_light, mut transform, displacement) in &mut lights {
        let transform_changed = transform.is_changed();
        light.color = [
            finite_channel_value(channels.color.x, 1.0),
            finite_channel_value(channels.color.y, 1.0),
            finite_channel_value(channels.color.z, 1.0),
        ];
        light.radius = finite_channel_value(channels.radius, light.radius).max(0.0);
        light.multiplier = finite_channel_value(channels.multiplier, light.multiplier);
        light.shadow_radius = finite_channel_value(channels.shadow_radius, light.shadow_radius);
        let vertical_displacement = finite_channel_value(channels.vertical_displacement, 0.0);
        apply_nwn_light_vertical_displacement(
            &mut transform,
            vertical_displacement,
            transform_changed,
            displacement,
            &mut commands,
            entity,
        );
        if let Some(mut point_light) = point_light {
            point_light.color = Color::srgb(light.color[0], light.color[1], light.color[2]);
            // NWN multipliers are authored in game-space units rather than
            // lumens. Keep the native light contribution bounded while still
            // allowing animated multipliers to affect it.
            point_light.intensity =
                finite_channel_value(light.multiplier, 0.0).max(0.0) * NWN_NATIVE_LIGHT_SCALE;
            point_light.range = if light.radius > 0.0 {
                light.radius
            } else {
                point_light.range
            };
            point_light.radius = finite_channel_value(light.shadow_radius, 0.0).max(0.0);
            point_light.shadow_maps_enabled = light.shadow_radius > 0.0;
        }
    }

    for (channels, mut emitter) in &mut emitters {
        emitter.x_size = finite_channel_value(channels.x_size, emitter.x_size);
        emitter.y_size = finite_channel_value(channels.y_size, emitter.y_size);
        emitter.birthrate = finite_channel_value(channels.birthrate, emitter.birthrate).max(0.0);
        emitter.lifetime = finite_channel_value(channels.lifetime, emitter.lifetime).max(0.0);
        emitter.velocity = [
            0.0,
            0.0,
            finite_channel_value(channels.velocity, emitter.velocity[2]),
        ];
        let random_velocity =
            finite_channel_value(channels.random_velocity, emitter.random_velocity[2]);
        emitter.random_velocity = [random_velocity; 3];
        emitter.spread = finite_channel_value(channels.spread, emitter.spread);
        emitter.gravity = [
            0.0,
            0.0,
            finite_channel_value(channels.gravity, emitter.gravity[2]),
        ];
        emitter.drag = finite_channel_value(channels.drag, emitter.drag).max(0.0);
        emitter.size = finite_channel_value(channels.size_start, emitter.size);
        emitter.end_size = finite_channel_value(channels.size_end, emitter.end_size);
        emitter.color = [
            finite_channel_value(channels.color_start.x, emitter.color[0]),
            finite_channel_value(channels.color_start.y, emitter.color[1]),
            finite_channel_value(channels.color_start.z, emitter.color[2]),
            finite_channel_value(channels.alpha_start, emitter.color[3]).clamp(0.0, 1.0),
        ];
        emitter.end_color = [
            finite_channel_value(channels.color_end.x, emitter.end_color[0]),
            finite_channel_value(channels.color_end.y, emitter.end_color[1]),
            finite_channel_value(channels.color_end.z, emitter.end_color[2]),
            finite_channel_value(channels.alpha_end, emitter.end_color[3]).clamp(0.0, 1.0),
        ];
        emitter.mark_changed();
    }

    for (channels, mut dangly) in &mut danglies {
        dangly.displacement = finite_channel_value(channels.displacement, dangly.displacement);
        dangly.tightness = finite_channel_value(channels.tightness, dangly.tightness).max(0.0);
        dangly.period = finite_channel_value(channels.period, dangly.period).max(f32::EPSILON);
        dangly.mark_changed();
    }
}

/// Conversion factor from NWN's authored light multiplier to Bevy lumens. It is
/// conservative because StandardMaterial uses a physical light unit scale while
/// Aurora multipliers are not physical lumens.
pub const NWN_NATIVE_LIGHT_SCALE: f32 = 100.0;

fn finite_channel_value(value: f32, fallback: f32) -> f32 {
    if value.is_finite() { value } else { fallback }
}

type NwnLightChannelsQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static NwnLightAnimationChannels,
        &'static mut NwnLight,
        Option<&'static mut PointLight>,
        &'static mut Transform,
        Option<&'static mut NwnLightVerticalDisplacement>,
    ),
    Or<(Changed<NwnLightAnimationChannels>, Changed<Transform>)>,
>;

/// Runtime-only state that keeps the offset applied by the previous graph
/// evaluation separate from the authored/animated `Transform` translation.
/// The animation graph may rewrite the full transform every frame, so an
/// incremental `translation += offset` would otherwise accumulate the offset.
#[derive(Component, Debug, Clone, Copy)]
struct NwnLightVerticalDisplacement {
    applied_offset: Vec3,
}

fn apply_nwn_light_vertical_displacement(
    transform: &mut Transform,
    displacement: f32,
    transform_changed: bool,
    state: Option<Mut<'_, NwnLightVerticalDisplacement>>,
    commands: &mut Commands,
    entity: Entity,
) {
    let applied_offset = state
        .as_deref()
        .map_or(Vec3::ZERO, |state| state.applied_offset);
    // If Bevy's graph rewrote the transform, it has already restored the
    // authored/animated translation and the old offset must not be removed.
    // Otherwise this is the previous final value and subtracting the old
    // offset recovers the graph's base translation before applying the new
    // one. The change flag distinguishes a graph rewrite from an animation
    // channel update without relying on approximate float comparisons.
    let base_translation = if !transform_changed {
        transform.translation - applied_offset
    } else {
        transform.translation
    };
    if displacement.abs() <= f32::EPSILON {
        // Drop the state as soon as the channel returns to its authored base
        // value. This keeps ordinary lights free of a runtime-only marker and
        // makes later animation edits start from the graph's transform.
        transform.translation = base_translation;
        if state.is_some() {
            commands
                .entity(entity)
                .remove::<NwnLightVerticalDisplacement>();
        }
        return;
    }
    let offset = transform.rotation * Vec3::Z * displacement;
    transform.translation = base_translation + offset;
    let next = NwnLightVerticalDisplacement {
        applied_offset: offset,
    };
    if let Some(mut state) = state {
        *state = next;
    } else {
        commands.entity(entity).insert(next);
    }
}

/// Keeps the native Bevy point-light component exactly in step with the
/// semantic eligibility of its NWN companion. This handles animated radius
/// changes and application-side edits without ever leaving both the native
/// and Aurora light paths active for the same light.
type NwnNativeLightQuery<'w, 's> = Query<
    'w,
    's,
    (Entity, &'static NwnLight, Option<&'static PointLight>),
    Or<(Changed<NwnLight>, Added<PointLight>)>,
>;

/// Reconciles compatible NWN lights with Bevy's native point-light component.
pub fn reconcile_nwn_native_lights(mut commands: Commands, lights: NwnNativeLightQuery<'_, '_>) {
    for (entity, light, point_light) in &lights {
        let should_use_native = nwn_light_uses_native_path(light);
        match (should_use_native, point_light.is_some()) {
            // Reinsert on every observed NWN-light change as well as when a
            // native component is first added. This keeps direct application
            // edits to color, multiplier, radius, or shadow radius in sync
            // without introducing a second light state or update system.
            (true, _) => {
                commands
                    .entity(entity)
                    .insert(native_point_light_from_runtime(light));
            }
            (false, true) => {
                commands.entity(entity).remove::<PointLight>();
            }
            _ => {}
        }
    }
}

type NwnEmitterChannelsQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static NwnEmitterAnimationChannels,
        &'static mut crate::effects::NwnEmitter,
    ),
    Changed<NwnEmitterAnimationChannels>,
>;

type NwnDanglyChannelsQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static NwnDanglyAnimationChannels,
        &'static mut crate::effects::NwnDangly,
    ),
    Changed<NwnDanglyAnimationChannels>,
>;

type NwnMaterialSlotQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static mut NwnMaterialInstanceState,
        Option<&'static MeshTag>,
    ),
    Or<(Added<NwnMaterialInstanceState>, Without<MeshTag>)>,
>;

type NwnRuntimeLightQuery<'w, 's> = Query<
    'w,
    's,
    (
        Ref<'static, NwnLight>,
        Ref<'static, GlobalTransform>,
        Option<&'static PointLight>,
    ),
>;

type NwnLitMaterialQuery<'w, 's> = Query<
    'w,
    's,
    (
        Ref<'static, GlobalTransform>,
        &'static mut NwnMaterialInstanceState,
    ),
>;

/// Per-primitive NWN material state cloned with every `WorldAsset` instance.
///
/// The component is the reflected authoring/runtime view. Its `slot` is filled
/// by [`assign_nwn_material_instance_slots`] after a world is instantiated and
/// indexes the single [`NwnMaterialBuffer`] storage asset. The material handle
/// itself remains shared between all instances.
#[derive(Component, Clone, Copy, Debug, PartialEq, Reflect)]
#[reflect(Component, Clone)]
pub struct NwnMaterialInstanceState {
    /// Stable index into the shared material storage buffer.
    pub slot:              Option<u32>,
    /// RGB node/material color.
    pub color:             Vec3,
    /// Effective material opacity multiplier.
    pub alpha:             f32,
    /// RGB self-illumination color.
    pub self_illumination: Vec3,
    /// Material-side light multiplier.
    pub light_multiplier:  f32,
    /// Animated owning-node radius.
    pub radius:            f32,
    /// Whether Aurora's `affect_dynamic` filtering applies to this primitive.
    pub dynamic_recipient: bool,
    /// Per-primitive selection of lights whose semantics cannot be represented
    /// by Bevy's native clustered point-light path.
    pub lights:            crate::material::NwnLightUniforms,
}

impl Default for NwnMaterialInstanceState {
    fn default() -> Self {
        Self {
            slot:              None,
            color:             Vec3::ONE,
            alpha:             1.0,
            self_illumination: Vec3::ZERO,
            light_multiplier:  1.0,
            radius:            0.0,
            dynamic_recipient: false,
            lights:            crate::material::NwnLightUniforms::default(),
        }
    }
}

impl NwnMaterialInstanceState {
    /// Creates initial reflected state from a model node and source material.
    #[must_use]
    pub fn new(color: Vec3, alpha: f32, self_illumination: Vec3, radius: f32) -> Self {
        Self {
            color: sanitize_vec3(color, Vec3::ONE),
            alpha: finite_channel_value(alpha, 1.0).clamp(0.0, 1.0),
            self_illumination: sanitize_vec3(self_illumination, Vec3::ZERO),
            radius: finite_channel_value(radius, 0.0),
            ..Self::default()
        }
    }

    /// Classifies this primitive for Aurora's `affect_dynamic` light rule.
    #[must_use]
    pub const fn with_dynamic_recipient(mut self, dynamic: bool) -> Self {
        self.dynamic_recipient = dynamic;
        self
    }

    /// Packs the reflected state into the storage-buffer representation.
    #[must_use]
    pub fn buffer_entry(&self) -> NwnMaterialBufferEntry {
        NwnMaterialBufferEntry {
            color_alpha:       Vec4::new(self.color.x, self.color.y, self.color.z, self.alpha),
            self_illumination: Vec4::new(
                self.self_illumination.x,
                self.self_illumination.y,
                self.self_illumination.z,
                0.0,
            ),
            light_radius:      Vec4::new(self.light_multiplier, self.radius, 0.0, 0.0),
            animmesh:          Vec4::ZERO,
            lights:            self.lights,
        }
    }
}

fn sanitize_vec3(value: Vec3, fallback: Vec3) -> Vec3 {
    Vec3::new(
        finite_channel_value(value.x, fallback.x),
        finite_channel_value(value.y, fallback.y),
        finite_channel_value(value.z, fallback.z),
    )
}

/// Assigns a unique, stable [`MeshTag`] to every newly-instantiated material
/// primitive and mirrors its initial state into the shared storage payload.
pub fn assign_nwn_material_instance_slots(
    mut commands: Commands,
    mut material_buffer: ResMut<NwnMaterialBuffer>,
    mut materials: NwnMaterialSlotQuery<'_, '_>,
) {
    for (entity, mut state, tag) in &mut materials {
        let slot = state
            .slot
            .unwrap_or_else(|| material_buffer.allocate_slot());
        state.slot = Some(slot);
        if tag.is_none_or(|tag| tag.value != slot) {
            commands.entity(entity).insert(MeshTag::new(slot));
        }
        material_buffer.set_entry(slot, state.buffer_entry());
    }
}

/// Mirrors changed reflected material state into the CPU-side shared buffer.
///
/// No `Assets<NwnRenderMaterial>` value is touched here: all instance-local
/// animation updates are represented by storage-buffer bytes indexed through
/// `MeshTag` in the material shader.
pub fn sync_nwn_material_buffer(
    mut material_buffer: ResMut<NwnMaterialBuffer>,
    materials: Query<&NwnMaterialInstanceState, Changed<NwnMaterialInstanceState>>,
) {
    for state in &materials {
        if let Some(slot) = state.slot {
            let previous_animmesh = usize::try_from(slot)
                .ok()
                .and_then(|slot| material_buffer.entries.get(slot))
                .map_or(Vec4::ZERO, |entry| entry.animmesh);
            let mut entry = state.buffer_entry();
            entry.animmesh = previous_animmesh;
            material_buffer.set_entry(slot, entry);
        }
    }
}

const NWN_ANIMMESH_MAX_GPU_VERTICES: usize = 49_152;

/// Private allocation state for one exceptional animmesh instance.
#[derive(Component, Debug)]
struct NwnAnimMeshGpuAllocation {
    offset:   usize,
    capacity: usize,
}

/// Packs changed graph-evaluated UV/face animmesh poses into one shared GPU
/// buffer. The ordinary `Mesh` asset remains immutable; `MeshTag` selects the
/// instance's pose range in the custom vertex shader.
fn sync_nwn_animmesh_gpu_buffer(
    mut commands: Commands,
    mut pose_buffer: Option<ResMut<NwnAnimMeshBuffer>>,
    mut material_buffer: ResMut<NwnMaterialBuffer>,
    mut poses: Query<
        (
            Entity,
            &NwnAnimMeshPose,
            &NwnMaterialInstanceState,
            Option<&mut NwnAnimMeshGpuAllocation>,
        ),
        Changed<NwnAnimMeshPose>,
    >,
) {
    let Some(pose_buffer) = pose_buffer.as_deref_mut() else {
        return;
    };
    for (entity, pose, material_state, allocation) in &mut poses {
        let Some(slot) = material_state.slot else {
            continue;
        };
        material_buffer.ensure_slot(slot);
        let Some(material_entry) = usize::try_from(slot)
            .ok()
            .and_then(|slot| material_buffer.entries.get_mut(slot))
        else {
            continue;
        };
        if !pose.gpu_fallback {
            if material_entry.animmesh.z != 0.0 {
                material_entry.animmesh.z = 0.0;
                material_buffer.dirty = true;
            }
            continue;
        }

        let packed = pack_animmesh_pose(pose);
        let count = packed.len().min(NWN_ANIMMESH_MAX_GPU_VERTICES);
        if count == 0 {
            material_entry.animmesh = Vec4::ZERO;
            material_buffer.dirty = true;
            continue;
        }
        let (offset, capacity) = match allocation.as_deref() {
            Some(allocation) if allocation.capacity >= count => {
                (allocation.offset, allocation.capacity)
            }
            _ => {
                let offset = pose_buffer.vertices.len();
                let capacity = count.next_power_of_two().min(NWN_ANIMMESH_MAX_GPU_VERTICES);
                pose_buffer.vertices.resize(
                    offset.saturating_add(capacity),
                    NwnAnimMeshGpuVertex::default(),
                );
                commands.entity(entity).insert(NwnAnimMeshGpuAllocation {
                    offset,
                    capacity,
                });
                (offset, capacity)
            }
        };
        let Some(destination) = pose_buffer
            .vertices
            .get_mut(offset..offset.saturating_add(count))
        else {
            continue;
        };
        let Some(source) = packed.get(..count) else {
            continue;
        };
        destination.copy_from_slice(source);
        pose_buffer.dirty = true;
        let next = Vec4::new(offset as f32, count as f32, 1.0, 0.0);
        if material_entry.animmesh != next {
            material_entry.animmesh = next;
            material_buffer.dirty = true;
        }
        if let Some(aabb) = animmesh_aabb(pose) {
            commands.entity(entity).insert(aabb);
        }
        let _ = capacity;
    }
}

fn pack_animmesh_pose(pose: &NwnAnimMeshPose) -> Vec<NwnAnimMeshGpuVertex> {
    let capacity = pose
        .faces
        .len()
        .saturating_mul(3)
        .min(NWN_ANIMMESH_MAX_GPU_VERTICES);
    let mut output = Vec::with_capacity(capacity);
    for face in &pose.faces {
        let positions = face.vertices.map(|index| {
            usize::try_from(index)
                .ok()
                .and_then(|index| pose.positions.get(index))
                .copied()
                .map(Vec3::from_array)
                .unwrap_or(Vec3::ZERO)
        });
        let [position_a, position_b, position_c] = positions;
        let normal = (position_b - position_a)
            .cross(position_c - position_a)
            .normalize_or_zero();
        for (position, uv_index) in positions.into_iter().zip(face.uvs) {
            if output.len() == capacity {
                return output;
            }
            let uv = usize::try_from(uv_index)
                .ok()
                .and_then(|index| pose.uvs.get(index))
                .copied()
                .map(Vec2::from_array)
                .unwrap_or(Vec2::ZERO);
            output.push(NwnAnimMeshGpuVertex {
                position: position.extend(1.0),
                normal:   normal.extend(0.0),
                uv:       Vec4::new(uv.x, uv.y, face.material as f32, 0.0),
            });
        }
    }
    output
}

fn animmesh_aabb(pose: &NwnAnimMeshPose) -> Option<Aabb> {
    let mut positions = pose
        .positions
        .iter()
        .copied()
        .map(Vec3::from_array)
        .filter(|position| position.is_finite());
    let first = positions.next()?;
    let (minimum, maximum) = positions.fold((first, first), |(minimum, maximum), position| {
        (minimum.min(position), maximum.max(position))
    });
    Some(Aabb::from_min_max(minimum, maximum))
}

/// Selects the small Aurora-only light set for each primitive after transform
/// propagation. Compatible positive lights are excluded because Bevy already
/// evaluates their [`PointLight`] components through its native clustered
/// lighting and shadow paths.
pub fn sync_nwn_material_lights(
    lights: NwnRuntimeLightQuery<'_, '_>,
    mut materials: NwnLitMaterialQuery<'_, '_>,
) {
    let mut runtime_lights = Vec::new();
    let mut positions = Vec::new();
    let mut any_light_changed = false;
    for (light, transform, point_light) in &lights {
        // Presence of the native component is the actual render-path
        // authority. This also keeps manually spawned `NwnLight` entities
        // useful without requiring callers to construct a PointLight first.
        if point_light.is_some() {
            continue;
        }
        any_light_changed |= light.is_changed() || transform.is_changed();
        runtime_lights.push(*light);
        positions.push(transform.translation().to_array());
    }

    for (transform, mut state) in &mut materials {
        if !any_light_changed && !transform.is_changed() && !state.is_added() {
            continue;
        }
        let selection = select_nwn_lights_for_recipient(
            &runtime_lights,
            &positions,
            transform.translation().to_array(),
            state.dynamic_recipient,
            NWN_MAX_AMBIENT_LIGHTS,
            NWN_MAX_DYNAMIC_LIGHTS,
        );
        let selected = crate::material::NwnLightUniforms::from_selection_at(
            &runtime_lights,
            &positions,
            &selection,
        );
        if state.lights != selected {
            state.lights = selected;
        }
    }
}

/// Uploads the changed CPU mirror to the one shared GPU storage asset.
pub fn flush_nwn_material_buffer(
    mut material_buffer: ResMut<NwnMaterialBuffer>,
    buffers: Option<ResMut<Assets<ShaderBuffer>>>,
) {
    if !material_buffer.dirty {
        return;
    }
    let Some(mut buffers) = buffers else {
        return;
    };
    if let Some(mut buffer) = buffers.get_mut(&material_buffer.handle) {
        *buffer = crate::material::storage_buffer(&material_buffer.entries);
    } else {
        let handle = material_buffer.handle.clone();
        let _ = buffers.insert(
            handle.id(),
            crate::material::storage_buffer(&material_buffer.entries),
        );
    }
    material_buffer.dirty = false;
}

fn flush_nwn_animmesh_buffer(
    mut pose_buffer: Option<ResMut<NwnAnimMeshBuffer>>,
    buffers: Option<ResMut<Assets<ShaderBuffer>>>,
) {
    let (Some(pose_buffer), Some(mut buffers)) = (pose_buffer.as_deref_mut(), buffers) else {
        return;
    };
    if !pose_buffer.dirty {
        return;
    }
    if let Some(mut buffer) = buffers.get_mut(&pose_buffer.handle) {
        *buffer = crate::material::storage_buffer(&pose_buffer.vertices);
    } else {
        let _ = buffers.insert(
            pose_buffer.handle.id(),
            crate::material::storage_buffer(&pose_buffer.vertices),
        );
    }
    pose_buffer.dirty = false;
}

/// Copies changed Bevy animation channels into the primitive state and hence
/// into the next shared-buffer upload.
pub fn sync_nwn_material_animation_channels(
    mut materials: Query<
        (&NwnMaterialAnimationChannels, &mut NwnMaterialInstanceState),
        Changed<NwnMaterialAnimationChannels>,
    >,
) {
    for (channels, mut state) in &mut materials {
        state.color = sanitize_vec3(channels.color, state.color);
        state.alpha = finite_channel_value(channels.alpha, state.alpha).clamp(0.0, 1.0);
        state.self_illumination =
            sanitize_vec3(channels.self_illumination, state.self_illumination);
        state.light_multiplier =
            finite_channel_value(channels.light_multiplier, state.light_multiplier);
        state.radius = finite_channel_value(channels.radius, state.radius);
    }
}

/// A dynamic NWN light attached to a scene node.
#[derive(Component, Clone, Copy, Debug, PartialEq, Reflect)]
#[reflect(Component, Clone)]
#[require(Transform, Visibility)]
pub struct NwnLight {
    /// Diffuse RGB color.
    pub color:          [f32; 3],
    /// Authored intensity multiplier.
    pub multiplier:     f32,
    /// Influence radius; non-positive values mean unlimited range.
    pub radius:         f32,
    /// Whether this light contributes only to ambient lighting.
    pub ambient_only:   bool,
    /// Whether this light is eligible for dynamic geometry.
    pub dynamic:        bool,
    /// Whether dynamic geometry may receive this light.
    pub affect_dynamic: bool,
    /// Whether this light subtracts instead of adds light.
    pub negative:       bool,
    /// Authored priority used by NWN's limited dynamic-light selection.
    pub priority:       i32,
    /// Authored shadow radius.
    pub shadow_radius:  f32,
}

impl Default for NwnLight {
    fn default() -> Self {
        Self {
            color:          [1.0; 3],
            multiplier:     1.0,
            radius:         0.0,
            ambient_only:   false,
            dynamic:        true,
            affect_dynamic: true,
            negative:       false,
            priority:       0,
            shadow_radius:  0.0,
        }
    }
}

/// Checks whether Bevy's native [`PointLight`] can preserve this light's
/// authored behavior without an Aurora-specific shader contribution.
#[must_use]
pub const fn nwn_light_uses_native_path(light: &NwnLight) -> bool {
    light.dynamic
        && !light.negative
        && !light.ambient_only
        && light.affect_dynamic
        && light.priority == 0
        && light.radius.is_finite()
        && light.radius > 0.0
        && light.multiplier.is_finite()
        && light.multiplier >= 0.0
}

/// Builds the native Bevy representation for an NWN light whose semantics
/// are fully representable by `PointLight`. Callers must gate this helper with
/// [`nwn_light_uses_native_path`].
pub(crate) fn native_point_light_from_runtime(light: &NwnLight) -> PointLight {
    let [red, green, blue] = light.color;
    PointLight {
        color: Color::srgb(
            finite_channel_value(red, 1.0),
            finite_channel_value(green, 1.0),
            finite_channel_value(blue, 1.0),
        ),
        intensity: light.multiplier * NWN_NATIVE_LIGHT_SCALE,
        range: light.radius,
        radius: finite_channel_value(light.shadow_radius, 0.0).max(0.0),
        shadow_maps_enabled: light.shadow_radius.is_finite() && light.shadow_radius > 0.0,
        ..PointLight::default()
    }
}

/// Selected light indices for one shaded point.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NwnLightSelection {
    /// Indices of ambient-only or non-dynamic lights.
    pub ambient: Vec<usize>,
    /// Indices of dynamic lights sorted by priority and distance.
    pub dynamic: Vec<usize>,
}

/// Selects nearby lights with deterministic NWN-style priority ordering.
///
/// Higher priority wins; equal priorities use nearest distance and then input
/// order. Radius culling is applied before sorting. Negative lights remain
/// eligible and are represented by [`NwnLight::negative`] for the shader.
#[must_use]
pub fn select_nwn_lights(
    lights: &[NwnLight],
    positions: &[[f32; 3]],
    point: [f32; 3],
    max_ambient: usize,
    max_dynamic: usize,
) -> NwnLightSelection {
    select_nwn_lights_for_recipient(lights, positions, point, false, max_ambient, max_dynamic)
}

/// Selects nearby lights for either static world geometry or a dynamic
/// recipient.
///
/// Aurora's `isdynamic` flag classifies the light, while `affectdynamic`
/// controls whether that light reaches moving recipients. Static geometry may
/// receive both classes. Dynamic recipients omit lights whose
/// `affect_dynamic` flag is false.
#[must_use]
pub fn select_nwn_lights_for_recipient(
    lights: &[NwnLight],
    positions: &[[f32; 3]],
    point: [f32; 3],
    recipient_dynamic: bool,
    max_ambient: usize,
    max_dynamic: usize,
) -> NwnLightSelection {
    let mut ambient = Vec::new();
    let mut candidates: Vec<(usize, i32, f32)> = Vec::new();

    for (index, light) in lights.iter().enumerate() {
        if recipient_dynamic && !light.affect_dynamic {
            continue;
        }
        let distance_squared = positions
            .get(index)
            .copied()
            .map_or(f32::INFINITY, |position| squared_distance(position, point));
        let radius = light.radius;
        if radius.is_finite() && radius > 0.0 && distance_squared > radius * radius {
            continue;
        }
        if light.ambient_only || !light.dynamic {
            ambient.push((index, light.priority, distance_squared));
        } else {
            candidates.push((index, light.priority, distance_squared));
        }
    }

    let order = |left: &(usize, i32, f32), right: &(usize, i32, f32)| {
        right
            .1
            .cmp(&left.1)
            .then_with(|| left.2.total_cmp(&right.2))
            .then_with(|| left.0.cmp(&right.0))
    };
    ambient.sort_by(order);
    candidates.sort_by(order);
    ambient.truncate(max_ambient);
    candidates.truncate(max_dynamic);

    NwnLightSelection {
        ambient: ambient.into_iter().map(|(index, _, _)| index).collect(),
        dynamic: candidates.into_iter().map(|(index, _, _)| index).collect(),
    }
}

fn squared_distance(left: [f32; 3], right: [f32; 3]) -> f32 {
    let delta = [left[0] - right[0], left[1] - right[1], left[2] - right[2]];
    delta[0].mul_add(delta[0], delta[1].mul_add(delta[1], delta[2] * delta[2]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn material_slots_are_unique_and_buffer_entries_are_instance_local() {
        let mut world = World::new();
        world.insert_resource(NwnMaterialBuffer::default());
        let first = world.spawn(NwnMaterialInstanceState::default()).id();
        let second = world.spawn(NwnMaterialInstanceState::default()).id();
        let mut schedule = Schedule::default();
        schedule.add_systems(assign_nwn_material_instance_slots);
        schedule.run(&mut world);

        let first_tag = world.get::<MeshTag>(first).map(|tag| tag.value);
        let second_tag = world.get::<MeshTag>(second).map(|tag| tag.value);
        assert!(first_tag.is_some());
        assert!(second_tag.is_some());
        assert_ne!(first_tag, second_tag);
        assert_eq!(world.resource::<NwnMaterialBuffer>().entries.len(), 3);
    }

    #[test]
    fn exceptional_animmesh_pose_is_packed_without_mesh_asset_mutation() {
        let pose = NwnAnimMeshPose {
            gpu_fallback: true,
            positions:    vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            uvs:          vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
            faces:        vec![crate::NwnAnimMeshFace {
                vertices: [0, 1, 2],
                uvs:      [0, 1, 2],
                material: 7,
            }],
        };
        let packed = pack_animmesh_pose(&pose);
        assert_eq!(packed.len(), 3);
        assert_eq!(packed.get(1).map(|vertex| vertex.position.x), Some(1.0));
        assert_eq!(packed.get(2).map(|vertex| vertex.uv.y), Some(1.0));
        assert_eq!(packed.first().map(|vertex| vertex.uv.z), Some(7.0));
        assert_eq!(packed.first().map(|vertex| vertex.normal.z), Some(1.0));
    }

    #[test]
    fn changed_animation_channels_only_update_shared_buffer_state() {
        let mut world = World::new();
        world.insert_resource(NwnMaterialBuffer::default());
        let entity = world
            .spawn((
                NwnMaterialInstanceState::default(),
                NwnMaterialAnimationChannels {
                    color:             Vec3::splat(0.75),
                    alpha:             0.4,
                    self_illumination: Vec3::new(0.1, 0.2, 0.3),
                    light_multiplier:  2.0,
                    radius:            4.0,
                },
            ))
            .id();
        let mut schedule = Schedule::default();
        schedule.add_systems(
            (
                assign_nwn_material_instance_slots,
                sync_nwn_material_animation_channels,
                sync_nwn_material_buffer,
            )
                .chain(),
        );
        schedule.run(&mut world);
        let state = world.get::<NwnMaterialInstanceState>(entity);
        assert!(state.is_some_and(|state| {
            state.slot.is_some()
                && (state.alpha - 0.4).abs() < 1.0e-6
                && (state.light_multiplier - 2.0).abs() < 1.0e-6
        }));
        let buffer = world.resource::<NwnMaterialBuffer>();
        let slot = world
            .get::<NwnMaterialInstanceState>(entity)
            .unwrap()
            .slot
            .unwrap();
        let entry = usize::try_from(slot)
            .ok()
            .and_then(|index| buffer.entries.get(index));
        assert_eq!(entry.map(|entry| entry.color_alpha.w), Some(0.4));
        assert_eq!(entry.map(|entry| entry.light_radius.x), Some(2.0));
    }

    #[test]
    fn light_selection_uses_priority_then_distance() {
        let lights = vec![
            NwnLight {
                priority: 1,
                ..NwnLight::default()
            },
            NwnLight {
                priority: 3,
                ..NwnLight::default()
            },
            NwnLight {
                priority: 1,
                ..NwnLight::default()
            },
        ];
        let selection = select_nwn_lights(
            &lights,
            &[[2.0, 0.0, 0.0], [10.0, 0.0, 0.0], [1.0, 0.0, 0.0]],
            [0.0, 0.0, 0.0],
            0,
            3,
        );
        assert_eq!(selection.dynamic, vec![1, 2, 0]);
    }

    #[test]
    fn static_recipients_keep_dynamic_lights_that_do_not_affect_dynamic_objects() {
        let lights = [NwnLight {
            dynamic: true,
            affect_dynamic: false,
            radius: 10.0,
            ..NwnLight::default()
        }];
        let selection = select_nwn_lights(&lights, &[[0.0; 3]], [0.0; 3], 4, 4);
        assert_eq!(selection.dynamic, vec![0]);
    }

    #[test]
    fn dynamic_recipients_filter_affect_dynamic_without_losing_static_lights() {
        let lights = [
            NwnLight {
                dynamic: false,
                affect_dynamic: true,
                radius: 10.0,
                ..NwnLight::default()
            },
            NwnLight {
                dynamic: true,
                affect_dynamic: false,
                radius: 10.0,
                ..NwnLight::default()
            },
        ];
        let selection =
            select_nwn_lights_for_recipient(&lights, &[[0.0; 3], [0.0; 3]], [0.0; 3], true, 4, 4);
        assert_eq!(selection.ambient, vec![0]);
        assert!(selection.dynamic.is_empty());
    }

    #[test]
    fn shared_buffer_light_selection_uses_propagated_positions() {
        let mut world = World::new();
        world.spawn((
            NwnLight {
                negative: true,
                radius: 20.0,
                ..NwnLight::default()
            },
            GlobalTransform::from_translation(Vec3::new(3.0, 4.0, 5.0)),
        ));
        let primitive = world
            .spawn((
                NwnMaterialInstanceState::default(),
                GlobalTransform::from_translation(Vec3::new(1.0, 1.0, 1.0)),
            ))
            .id();
        let mut schedule = Schedule::default();
        schedule.add_systems(sync_nwn_material_lights);
        schedule.run(&mut world);

        let Some(state) = world.get::<NwnMaterialInstanceState>(primitive) else {
            return;
        };
        assert_eq!(state.lights.counts.y, 1.0);
        assert_eq!(
            state.lights.dynamic[0].position_radius.truncate(),
            Vec3::new(3.0, 4.0, 5.0)
        );
        assert!(state.lights.dynamic[0].color_multiplier.w < 0.0);
    }

    #[test]
    fn native_compatible_lights_are_not_double_counted_in_extension() {
        assert!(!nwn_light_uses_native_path(&NwnLight::default()));
        assert!(nwn_light_uses_native_path(&NwnLight {
            radius: 10.0,
            ..NwnLight::default()
        }));
        assert!(!nwn_light_uses_native_path(&NwnLight {
            ambient_only: true,
            ..NwnLight::default()
        }));
        assert!(!nwn_light_uses_native_path(&NwnLight {
            priority: 1,
            ..NwnLight::default()
        }));
    }
}
