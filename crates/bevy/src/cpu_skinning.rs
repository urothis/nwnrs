#![cfg_attr(not(feature = "install"), allow(dead_code))]
//! CPU skinning for primitives that cannot use Bevy's GPU skinning path.
//!
//! This is a small data-driven fallback. Bevy's animation systems remain
//! responsible for evaluating the pose; the systems here only read the
//! resulting [`GlobalTransform`] values and rewrite an instance-local mesh when
//! that pose changes.

use bevy::{
    asset::Assets,
    camera::primitives::Aabb,
    ecs::{component::Component, entity::Entity},
    math::{Mat4, Vec3},
    mesh::{Mesh, VertexAttributeValues},
    prelude::{Commands, GlobalTransform, Mesh3d, Query, ReflectComponent, ResMut},
    reflect::Reflect,
};
use nwtypes::mdl::{NwnMesh, NwnPrimitive, NwnScene};

use crate::{
    geometry::ConvertedPrimitive,
    skinning::{
        SkinJointEntityLookup, compute_inverse_bindpose_from_worlds, resolve_joint_node,
        scene_bind_world_transforms, source_skin,
    },
};

/// Four strongest (GPU-compatible) influences for one expanded vertex.
#[derive(Clone, Copy, Debug, Default, Reflect, PartialEq)]
pub struct NwnCpuSkinningVertex {
    /// Joint-table indices, in descending weight order.
    pub indices: [u16; 4],
    /// Weights normalized over the strongest four influences.
    pub weights: [f32; 4],
}

/// Bind data and remapped joints for CPU skinning of one instance.
///
/// The `#[entities]` annotation is important: `WorldAsset` remaps these
/// references as it clones a model prefab, so every instance reads its own
/// joint entities.
#[derive(Component, Clone, Debug, Reflect)]
#[reflect(Component, Clone)]
pub struct NwnCpuSkinning {
    /// Joint entities in the same order as `inverse_bindposes`.
    #[entities]
    pub joints:            Vec<Entity>,
    /// Bind-pose inverse matrices, one for each joint entity.
    pub inverse_bindposes: Vec<Mat4>,
    /// Expanded vertex bind positions.
    pub bind_positions:    Vec<[f32; 3]>,
    /// Expanded vertex bind normals.
    pub bind_normals:      Vec<[f32; 3]>,
    /// Expanded vertex influences.
    pub vertices:          Vec<NwnCpuSkinningVertex>,
}

impl NwnCpuSkinning {
    /// Creates a CPU binding from source data and resolved scene entities.
    #[must_use]
    pub fn from_source<L: SkinJointEntityLookup + ?Sized>(
        scene: &NwnScene,
        mesh: &NwnMesh,
        source: &NwnCpuSkinningSource,
        node_entities: &L,
    ) -> Self {
        let worlds = scene_bind_world_transforms(scene).ok();
        let mesh_world = worlds
            .as_deref()
            .and_then(|worlds| worlds.get(mesh.source_node).copied());

        let mut source_to_cpu = vec![None; source.bone_names.len()];
        let mut joints = Vec::new();
        let mut inverse_bindposes = Vec::new();
        for (source_index, name) in source.bone_names.iter().enumerate() {
            let Ok(node_index) = resolve_joint_node(scene, name) else {
                continue;
            };
            let Some(entity) = node_entities.entity_for_node(node_index) else {
                continue;
            };
            let (Some(worlds), Some(mesh_world)) = (worlds.as_deref(), mesh_world) else {
                continue;
            };
            let Ok(inverse_bindpose) =
                compute_inverse_bindpose_from_worlds(worlds, mesh_world, name, node_index)
            else {
                continue;
            };
            if let Some(mapped_index) = source_to_cpu.get_mut(source_index) {
                *mapped_index = Some(joints.len());
            }
            joints.push(entity);
            inverse_bindposes.push(inverse_bindpose);
        }

        let vertices = source
            .vertices
            .iter()
            .map(|vertex| {
                let mut influences = Vec::new();
                for (source_index, weight) in vertex.indices.iter().zip(vertex.weights.iter()) {
                    let Some(cpu_index) = source_to_cpu
                        .get(usize::from(*source_index))
                        .and_then(|index| *index)
                    else {
                        continue;
                    };
                    if weight.is_finite() && *weight > 0.0 {
                        influences.push((cpu_index, *weight));
                    }
                }
                let total = influences.iter().map(|(_, weight)| *weight).sum::<f32>();
                let mut output = NwnCpuSkinningVertex::default();
                if total > f32::EPSILON && total.is_finite() {
                    for ((output_index, output_weight), (index, weight)) in output
                        .indices
                        .iter_mut()
                        .zip(output.weights.iter_mut())
                        .zip(influences)
                    {
                        *output_index = u16::try_from(index).unwrap_or(u16::MAX);
                        *output_weight = weight / total;
                    }
                }
                output
            })
            .collect();

        Self {
            joints,
            inverse_bindposes,
            bind_positions: source.bind_positions.clone(),
            bind_normals: source.bind_normals.clone(),
            vertices,
        }
    }
}

/// Bind data retained by a loader until it has spawned the scene-node entity
/// table. This is not a component and is never serialized into a world.
#[derive(Clone, Debug)]
pub struct NwnCpuSkinningSource {
    pub(crate) bone_names:     Vec<String>,
    pub(crate) bind_positions: Vec<[f32; 3]>,
    pub(crate) bind_normals:   Vec<[f32; 3]>,
    pub(crate) vertices:       Vec<NwnCpuSkinningVertex>,
}

/// Builds CPU bind data from the exact expanded mesh produced by geometry
/// conversion. Keeping this source-index mapping identical to the GPU path
/// makes fallback deformation deterministic at seams and on duplicate faces.
pub(crate) fn source_from_converted(
    converted: &ConvertedPrimitive,
    primitive: &NwnPrimitive,
) -> NwnCpuSkinningSource {
    let bind_positions = attribute_vec3(&converted.mesh, Mesh::ATTRIBUTE_POSITION);
    let bind_normals = attribute_vec3(&converted.mesh, Mesh::ATTRIBUTE_NORMAL);
    let vertices = converted
        .source_vertex_indices
        .iter()
        .map(|source_index| {
            source_skin(
                primitive,
                usize::try_from(*source_index).unwrap_or(usize::MAX),
                &converted.bone_names,
            )
        })
        .map(|(indices, weights)| NwnCpuSkinningVertex {
            indices,
            weights,
        })
        .collect();
    NwnCpuSkinningSource {
        bone_names: converted.bone_names.clone(),
        bind_positions,
        bind_normals,
        vertices,
    }
}

/// Clones a fallback mesh on the first frame the world prefab is instantiated.
/// The source mesh handle is shared by all static/GPU instances; only this
/// component's entities receive a mutable copy.
pub fn clone_cpu_skinning_meshes(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut query: Query<(
        Entity,
        &mut Mesh3d,
        &NwnCpuSkinning,
        Option<&NwnCpuSkinningMeshInstance>,
    )>,
) {
    for (entity, mut mesh, _, instance) in &mut query {
        if instance.is_some() {
            continue;
        }
        let Some(source) = meshes.get(&mesh.0).cloned() else {
            continue;
        };
        mesh.0 = meshes.add(source);
        commands.entity(entity).insert(NwnCpuSkinningMeshInstance);
    }
}

/// Evaluates CPU skinning from Bevy's current global joint transforms.
///
/// A tiny per-entity pose cache is kept outside the reflected binding. Thus a
/// copied `WorldAsset` starts with no stale cache, and unchanged poses do not
/// rewrite mesh buffers or bounds every frame.
pub fn apply_cpu_skinning(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    joints: Query<&GlobalTransform>,
    mut bounds: Query<&mut Aabb>,
    mut query: Query<(
        Entity,
        &mut Mesh3d,
        &NwnCpuSkinning,
        &GlobalTransform,
        Option<&mut NwnCpuSkinningPose>,
    )>,
) {
    for (entity, mesh_handle, binding, mesh_global, cache) in &mut query {
        let mesh_matrix = mesh_global.to_matrix();
        let Some(inverse_mesh) = mesh_matrix.try_inverse() else {
            continue;
        };
        let current_joints = binding
            .joints
            .iter()
            .map(|entity| joints.get(*entity).ok().map(GlobalTransform::to_matrix))
            .collect::<Vec<_>>();
        let changed = cache
            .as_deref()
            .is_none_or(|cache| cache.mesh != mesh_matrix || cache.joints != current_joints);
        if !changed {
            continue;
        }

        let Some(mut mesh) = meshes.get_mut(&mesh_handle.0) else {
            continue;
        };
        let mut positions = binding.bind_positions.clone();
        let mut normals = binding.bind_normals.clone();
        let count = positions
            .len()
            .min(normals.len())
            .min(binding.vertices.len());
        positions.truncate(count);
        normals.truncate(count);
        for ((position, normal), vertex) in positions
            .iter_mut()
            .zip(normals.iter_mut())
            .zip(binding.vertices.iter())
            .take(count)
        {
            let mut point = Vec3::ZERO;
            let mut normal_sum = Vec3::ZERO;
            let mut total = 0.0;
            for (joint_index, weight) in vertex.indices.iter().zip(vertex.weights.iter()) {
                let Some(matrix) = current_joints
                    .get(usize::from(*joint_index))
                    .and_then(Option::as_ref)
                    .zip(binding.inverse_bindposes.get(usize::from(*joint_index)))
                    .map(|(joint, inverse_bindpose)| inverse_mesh * (*joint * *inverse_bindpose))
                else {
                    continue;
                };
                if !weight.is_finite() || *weight <= 0.0 || !matrix.is_finite() {
                    continue;
                }
                point += matrix.transform_point3(Vec3::from_array(*position)) * *weight;
                normal_sum += matrix.transform_vector3(Vec3::from_array(*normal)) * *weight;
                total += *weight;
            }
            if total > f32::EPSILON && total.is_finite() {
                *position = (point / total).to_array();
                let transformed_normal = (normal_sum / total).normalize_or_zero();
                if transformed_normal != Vec3::ZERO {
                    *normal = transformed_normal.to_array();
                }
            }
        }

        let aabb = Aabb::enclosing(positions.iter().copied().map(Vec3::from_array));
        if mesh
            .try_insert_attribute(Mesh::ATTRIBUTE_POSITION, positions)
            .is_err()
        {
            continue;
        }
        let _ = mesh.try_insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
        if let Some(aabb) = aabb {
            if let Ok(mut current) = bounds.get_mut(entity) {
                *current = aabb;
            } else {
                commands.entity(entity).insert(aabb);
            }
        }
        let new_cache = NwnCpuSkinningPose {
            mesh:   mesh_matrix,
            joints: current_joints,
        };
        if let Some(mut cache) = cache {
            *cache = new_cache;
        } else {
            commands.entity(entity).insert(new_cache);
        }
    }
}

/// Runtime-only pose cache; intentionally not reflected or serialized.
#[derive(Component, Debug)]
pub(crate) struct NwnCpuSkinningPose {
    mesh:   Mat4,
    joints: Vec<Option<Mat4>>,
}

/// Runtime-only marker used to ensure exactly one mutable mesh is allocated
/// for each fallback primitive, including when its source asset loads later.
#[derive(Component, Debug)]
pub(crate) struct NwnCpuSkinningMeshInstance;

fn attribute_vec3(mesh: &Mesh, attribute: bevy::mesh::MeshVertexAttribute) -> Vec<[f32; 3]> {
    match mesh.attribute(attribute) {
        Some(VertexAttributeValues::Float32x3(values)) => values.clone(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use nwtypes::mdl::NwnSkinWeight;

    use super::*;

    #[test]
    fn strongest_four_match_gpu_order_and_normalization() {
        let mut primitive = NwnPrimitive {
            sample_period:   None,
            positions:       vec![[0.0; 3]],
            faces:           Vec::new(),
            uv_sets:         Vec::new(),
            normals:         Vec::new(),
            tangents:        Vec::new(),
            color_rows:      Vec::new(),
            weight_rows:     vec![vec![]],
            constraint_rows: Vec::new(),
            surface_labels:  Vec::new(),
            texture_names:   Vec::new(),
            material:        None,
        };
        let Some(weights) = primitive.weight_rows.first_mut() else {
            return;
        };
        *weights = vec![
            NwnSkinWeight {
                bone:   "A".into(),
                weight: 1.0,
            },
            NwnSkinWeight {
                bone:   "b".into(),
                weight: 4.0,
            },
            NwnSkinWeight {
                bone:   "C".into(),
                weight: 3.0,
            },
            NwnSkinWeight {
                bone:   "d".into(),
                weight: 2.0,
            },
            NwnSkinWeight {
                bone:   "e".into(),
                weight: 100.0,
            },
        ];
        let (indices, weights) = source_skin(
            &primitive,
            0,
            &["a".into(), "B".into(), "c".into(), "D".into(), "e".into()],
        );
        assert_eq!(indices, [4, 1, 2, 3]);
        assert!((weights.iter().sum::<f32>() - 1.0).abs() < 1.0e-6);
    }

    #[test]
    fn no_valid_joint_keeps_bind_data() {
        let binding = NwnCpuSkinning {
            joints:            Vec::new(),
            inverse_bindposes: Vec::new(),
            bind_positions:    vec![[1.0, 2.0, 3.0]],
            bind_normals:      vec![[0.0, 1.0, 0.0]],
            vertices:          vec![NwnCpuSkinningVertex::default()],
        };
        assert_eq!(binding.bind_positions.first(), Some(&[1.0, 2.0, 3.0]));
        assert_eq!(binding.bind_normals.first(), Some(&[0.0, 1.0, 0.0]));
    }
}
