//! Resolves joint names to entities and builds [`SkinnedMeshInverseBindposes`]
//! for Bevy's [`SkinnedMesh`] at spawn time. During playback, animation systems
//! only update the joint transforms.

use std::{
    collections::{BTreeMap, HashMap},
    error::Error,
    fmt,
};

use bevy::{
    asset::{Assets, Handle},
    ecs::{component::Component, entity::Entity},
    math::{Mat4, Quat, Vec3},
    mesh::skinning::{SkinnedMesh, SkinnedMeshInverseBindposes},
    pbr::MAX_JOINTS,
};
use nwtypes::mdl::{NwnCoordinateSystem, NwnMesh, NwnPrimitive, NwnScene, NwnSceneNode};

/// Maximum number of joints supported by Bevy's PBR skinning path.
///
/// Bevy 0.20.1 exposes the limit as [`bevy::pbr::MAX_JOINTS`]. Keeping the
/// value in this adapter makes validation and diagnostics independent of the
/// render implementation details used by callers.
pub const MAX_GPU_SKIN_JOINTS: usize = MAX_JOINTS;

/// Why one primitive cannot use the GPU skinning path.
///
/// A caller can use these values to attach a diagnostic and route the primitive
/// to its existing CPU fallback. The reasons are bind-time concerns: animation
/// sampling is not part of GPU skinning preparation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkinningFallbackReason {
    /// The primitive does not reference any named skin rows.
    NoSkinWeights,
    /// Skin rows exist, but none contain a finite positive influence.
    NoUsableWeights,
    /// A joint name in the primitive is empty or whitespace-only.
    EmptyJointName {
        /// Position of the empty name in the source joint table.
        index: usize,
    },
    /// The source primitive references more joints than Bevy can upload.
    TooManyJoints {
        /// Number of source joints.
        count: usize,
        /// Maximum supported by the active Bevy PBR path.
        max:   usize,
    },
    /// A named source joint cannot be found in the scene graph.
    MissingJoint {
        /// Authored joint name.
        name: String,
    },
    /// A source joint name resolves to more than one scene node.
    AmbiguousJoint {
        /// Authored joint name.
        name:         String,
        /// Matching scene-node indices.
        node_indices: Vec<usize>,
    },
    /// A resolved joint has no spawned Bevy entity yet.
    MissingJointEntity {
        /// Authored joint name.
        name: String,
        /// Scene-node index whose entity was requested.
        node: usize,
    },
    /// A mesh or joint points at a node index outside the scene graph.
    InvalidNodeIndex {
        /// Out-of-range node index.
        node: usize,
    },
    /// A node's parent index is outside the scene graph.
    InvalidParentIndex {
        /// Child node index.
        node:   usize,
        /// Out-of-range parent index.
        parent: usize,
    },
    /// The scene graph contains a parent cycle.
    NodeCycle {
        /// Node encountered while resolving the cycle.
        node: usize,
    },
    /// A bind-pose node transform contains non-finite values.
    InvalidBindTransform {
        /// Scene-node index.
        node: usize,
        /// Scene-node name, retained for diagnostics.
        name: String,
    },
    /// A joint's bind-world matrix cannot be inverted.
    NonInvertibleBindJoint {
        /// Authored joint name.
        name: String,
        /// Scene-node index.
        node: usize,
    },
    /// The computed inverse bind matrix contains non-finite values.
    InvalidInverseBindPose {
        /// Authored joint name.
        name: String,
        /// Scene-node index.
        node: usize,
    },
    /// The names and node indices in a resolved table do not line up.
    JointTableLengthMismatch {
        /// Number of names.
        names: usize,
        /// Number of node indices.
        nodes: usize,
    },
    /// The joint, entity, and inverse-bind-pose arrays have different sizes.
    JointCountMismatch {
        /// Number of resolved joint names/nodes.
        joints:            usize,
        /// Number of Bevy joint entities.
        entities:          usize,
        /// Number of inverse bind matrices.
        inverse_bindposes: usize,
    },
}

impl SkinningFallbackReason {
    /// Returns a stable machine-readable code for this fallback reason.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::NoSkinWeights => "no-skin-weights",
            Self::NoUsableWeights => "no-usable-skin-weights",
            Self::EmptyJointName {
                ..
            } => "empty-skin-joint-name",
            Self::TooManyJoints {
                ..
            } => "too-many-skin-joints",
            Self::MissingJoint {
                ..
            } => "skin-joint-missing",
            Self::AmbiguousJoint {
                ..
            } => "skin-joint-ambiguous",
            Self::MissingJointEntity {
                ..
            } => "skin-joint-entity-missing",
            Self::InvalidNodeIndex {
                ..
            } => "skin-node-index-invalid",
            Self::InvalidParentIndex {
                ..
            } => "skin-parent-index-invalid",
            Self::NodeCycle {
                ..
            } => "skin-node-cycle",
            Self::InvalidBindTransform {
                ..
            } => "skin-bind-transform-invalid",
            Self::NonInvertibleBindJoint {
                ..
            } => "skin-bind-joint-noninvertible",
            Self::InvalidInverseBindPose {
                ..
            } => "skin-inverse-bindpose-invalid",
            Self::JointTableLengthMismatch {
                ..
            } => "skin-joint-table-mismatch",
            Self::JointCountMismatch {
                ..
            } => "skin-joint-count-mismatch",
        }
    }

    /// Returns the human-readable description used by [`std::fmt::Display`].
    #[must_use]
    pub fn description(&self) -> String {
        self.to_string()
    }
}

impl fmt::Display for SkinningFallbackReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoSkinWeights => formatter.write_str("the primitive has no skin weights"),
            Self::NoUsableWeights => {
                formatter.write_str("the primitive has no finite positive skin weights")
            }
            Self::EmptyJointName {
                index,
            } => {
                write!(formatter, "skin joint name at table index {index} is empty")
            }
            Self::TooManyJoints {
                count,
                max,
            } => write!(
                formatter,
                "primitive references {count} skin joints, but Bevy supports at most {max}"
            ),
            Self::MissingJoint {
                name,
            } => {
                write!(formatter, "skin joint {name:?} is not present in the scene")
            }
            Self::AmbiguousJoint {
                name,
                node_indices,
            } => write!(
                formatter,
                "skin joint {name:?} resolves to multiple scene nodes {node_indices:?}"
            ),
            Self::MissingJointEntity {
                name,
                node,
            } => write!(
                formatter,
                "skin joint {name:?} (scene node {node}) has no spawned Bevy entity"
            ),
            Self::InvalidNodeIndex {
                node,
            } => {
                write!(formatter, "skin scene node index {node} is out of range")
            }
            Self::InvalidParentIndex {
                node,
                parent,
            } => write!(
                formatter,
                "skin scene node {node} has out-of-range parent index {parent}"
            ),
            Self::NodeCycle {
                node,
            } => {
                write!(
                    formatter,
                    "skin scene graph contains a parent cycle at node {node}"
                )
            }
            Self::InvalidBindTransform {
                node,
                name,
            } => write!(
                formatter,
                "bind transform for scene node {name:?} (index {node}) contains non-finite values"
            ),
            Self::NonInvertibleBindJoint {
                name,
                node,
            } => write!(
                formatter,
                "bind transform for skin joint {name:?} (scene node {node}) is not invertible"
            ),
            Self::InvalidInverseBindPose {
                name,
                node,
            } => write!(
                formatter,
                "inverse bind pose for skin joint {name:?} (scene node {node}) contains \
                 non-finite values"
            ),
            Self::JointTableLengthMismatch {
                names,
                nodes,
            } => write!(
                formatter,
                "resolved skin joint table has {names} names but {nodes} node indices"
            ),
            Self::JointCountMismatch {
                joints,
                entities,
                inverse_bindposes,
            } => write!(
                formatter,
                "skin table has {joints} joints, {entities} entities, and {inverse_bindposes} \
                 inverse bind poses"
            ),
        }
    }
}

impl Error for SkinningFallbackReason {}

/// A complete description of a CPU skinning fallback.
#[derive(Component, Debug, Clone, PartialEq, Eq)]
pub struct CpuSkinningFallback {
    /// Reasons the GPU path was not selected.
    pub reasons: Vec<SkinningFallbackReason>,
}

impl CpuSkinningFallback {
    /// Creates a fallback containing one reason.
    #[must_use]
    pub fn new(reason: SkinningFallbackReason) -> Self {
        Self {
            reasons: vec![reason],
        }
    }

    /// Creates a fallback from all reasons collected by a caller.
    #[must_use]
    pub const fn from_reasons(reasons: Vec<SkinningFallbackReason>) -> Self {
        Self {
            reasons,
        }
    }

    /// Returns the collected reasons.
    #[must_use]
    pub fn reasons(&self) -> &[SkinningFallbackReason] {
        &self.reasons
    }

    /// Returns the first reason, when one was recorded.
    #[must_use]
    pub fn primary_reason(&self) -> Option<&SkinningFallbackReason> {
        self.reasons.first()
    }

    /// Returns a concise human-readable summary of all reasons.
    #[must_use]
    pub fn describe(&self) -> String {
        self.to_string()
    }
}

impl fmt::Display for CpuSkinningFallback {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.reasons.is_empty() {
            return formatter.write_str("CPU skinning fallback (unspecified reason)");
        }
        formatter.write_str("CPU skinning fallback: ")?;
        for (index, reason) in self.reasons.iter().enumerate() {
            if index != 0 {
                formatter.write_str("; ")?;
            }
            formatter.write_str(&reason.to_string())?;
        }
        Ok(())
    }
}

impl Error for CpuSkinningFallback {}

/// The bind-time result for one primitive's skinning path.
#[derive(Debug, Clone)]
pub enum SkinningPreparation {
    /// The primitive can use Bevy's GPU skinning component.
    Gpu(PreparedGpuSkinning),
    /// The primitive should remain on the CPU path.
    Cpu(CpuSkinningFallback),
}

impl SkinningPreparation {
    /// Returns `true` when GPU skinning was prepared.
    #[must_use]
    pub const fn is_gpu(&self) -> bool {
        matches!(self, Self::Gpu(_))
    }

    /// Returns the prepared GPU data, when available.
    #[must_use]
    pub fn gpu(&self) -> Option<&PreparedGpuSkinning> {
        match self {
            Self::Gpu(prepared) => Some(prepared),
            Self::Cpu(_) => None,
        }
    }

    /// Returns the CPU fallback description, when the GPU path was rejected.
    #[must_use]
    pub fn cpu(&self) -> Option<&CpuSkinningFallback> {
        match self {
            Self::Gpu(_) => None,
            Self::Cpu(fallback) => Some(fallback),
        }
    }
}

/// Joint names and scene-node indices resolved from one NWN primitive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSkinJoints {
    /// Authored names, in the same first-seen order used by geometry
    /// conversion for `JOINT_INDEX` values.
    pub names:        Vec<String>,
    /// Scene-node index corresponding to each entry in [`Self::names`].
    pub node_indices: Vec<usize>,
}

impl ResolvedSkinJoints {
    /// Returns the number of resolved joints.
    #[must_use]
    pub fn len(&self) -> usize {
        self.names.len()
    }

    /// Checks whether no joints were resolved.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    /// Returns the authored names. This is an alias useful to integrations that
    /// call them bone names.
    #[must_use]
    pub fn bone_names(&self) -> &[String] {
        &self.names
    }
}

/// Resolved skin joints paired with their spawned Bevy entities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSkinJointEntities {
    /// Names and source scene-node indices.
    pub joints:   ResolvedSkinJoints,
    /// Entity corresponding to each entry in [`Self::joints`].
    pub entities: Vec<Entity>,
}

impl ResolvedSkinJointEntities {
    /// Returns the number of resolved joint entities.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entities.len()
    }

    /// Checks whether no joint entities were resolved.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
    }
}

/// A map-like source of scene-node entities used by joint resolution.
///
/// The blanket is small so scene integration can pass the `BTreeMap<usize,
/// Entity>` it already builds, while tests and callers may use a hash map or a
/// dense entity slice.
pub trait SkinJointEntityLookup {
    /// Returns the spawned entity for one source scene-node index.
    fn entity_for_node(&self, node_index: usize) -> Option<Entity>;
}

impl SkinJointEntityLookup for BTreeMap<usize, Entity> {
    fn entity_for_node(&self, node_index: usize) -> Option<Entity> {
        self.get(&node_index).copied()
    }
}

impl SkinJointEntityLookup for HashMap<usize, Entity> {
    fn entity_for_node(&self, node_index: usize) -> Option<Entity> {
        self.get(&node_index).copied()
    }
}

impl SkinJointEntityLookup for [Entity] {
    fn entity_for_node(&self, node_index: usize) -> Option<Entity> {
        self.get(node_index).copied()
    }
}

impl SkinJointEntityLookup for Vec<Entity> {
    fn entity_for_node(&self, node_index: usize) -> Option<Entity> {
        self.as_slice().entity_for_node(node_index)
    }
}

impl SkinJointEntityLookup for [Option<Entity>] {
    fn entity_for_node(&self, node_index: usize) -> Option<Entity> {
        self.get(node_index).copied().flatten()
    }
}

impl SkinJointEntityLookup for Vec<Option<Entity>> {
    fn entity_for_node(&self, node_index: usize) -> Option<Entity> {
        self.as_slice().entity_for_node(node_index)
    }
}

/// The pure bind-pose data needed before an inverse-bind-pose asset is added.
#[derive(Debug, Clone)]
pub struct GpuSkinningPlan {
    /// Source joints and their spawned Bevy entities.
    pub joints:            ResolvedSkinJointEntities,
    /// One Bevy matrix per source joint, in joint-table order.
    pub inverse_bindposes: Vec<Mat4>,
}

impl GpuSkinningPlan {
    /// Adds this plan's inverse bind poses to Bevy's asset collection.
    #[must_use]
    pub fn add_inverse_bindposes(
        &self,
        assets: &mut Assets<SkinnedMeshInverseBindposes>,
    ) -> Handle<SkinnedMeshInverseBindposes> {
        add_skinned_mesh_inverse_bindposes(assets, &self.inverse_bindposes)
    }

    /// Creates Bevy's [`SkinnedMesh`] component and registers its asset.
    #[must_use]
    pub fn skinned_mesh(&self, assets: &mut Assets<SkinnedMeshInverseBindposes>) -> SkinnedMesh {
        SkinnedMesh {
            inverse_bindposes: self.add_inverse_bindposes(assets),
            joints:            self.joints.entities.clone(),
        }
    }
}

/// GPU skinning data prepared with a Bevy inverse-bind-pose asset handle.
#[derive(Debug, Clone)]
pub struct PreparedGpuSkinning {
    /// Pure bind-pose data, including source names and matrices.
    pub plan:              GpuSkinningPlan,
    /// Handle of the registered inverse-bind-pose asset.
    pub inverse_bindposes: Handle<SkinnedMeshInverseBindposes>,
    /// Component to insert on the primitive's mesh entity.
    pub skinned_mesh:      SkinnedMesh,
}

/// Collects unique source bone names in the same order as geometry conversion.
///
/// Name comparison follows NWN's case-insensitive node lookup while preserving
/// the first authored spelling for diagnostics and stable table ordering.
#[must_use]
pub fn collect_skin_bone_names(primitive: &NwnPrimitive) -> Vec<String> {
    let mut names = Vec::new();
    for row in &primitive.weight_rows {
        for influence in row {
            if !names
                .iter()
                .any(|name: &String| name.eq_ignore_ascii_case(&influence.bone))
            {
                names.push(influence.bone.clone());
            }
        }
    }
    names
}

/// Converts one source vertex's NWN influences to Bevy's strongest-four
/// representation. Geometry conversion and the CPU fallback both call this
/// helper so joint ordering, duplicate-bone accumulation, tie breaking, and
/// normalization cannot drift between native and fallback paths.
pub(crate) fn source_skin(
    primitive: &NwnPrimitive,
    source_index: usize,
    bone_names: &[String],
) -> ([u16; 4], [f32; 4]) {
    let Some(row) = primitive.weight_rows.get(source_index) else {
        return ([0; 4], [0.0; 4]);
    };
    let mut influences = Vec::<(usize, f32)>::new();
    for influence in row {
        if !influence.weight.is_finite() || influence.weight <= 0.0 {
            continue;
        }
        let Some(index) = bone_names
            .iter()
            .position(|name| name.eq_ignore_ascii_case(&influence.bone))
        else {
            continue;
        };
        if let Some((_, weight)) = influences.iter_mut().find(|(bone, _)| *bone == index) {
            *weight += influence.weight;
        } else {
            influences.push((index, influence.weight));
        }
    }
    influences.sort_by(|left, right| {
        right
            .1
            .total_cmp(&left.1)
            .then_with(|| left.0.cmp(&right.0))
    });
    let total = influences
        .iter()
        .take(4)
        .map(|(_, weight)| *weight)
        .sum::<f32>();
    if total <= f32::EPSILON || !total.is_finite() {
        return ([0; 4], [0.0; 4]);
    }
    let mut indices = [0; 4];
    let mut weights = [0.0; 4];
    for ((destination_index, destination_weight), (bone, weight)) in indices
        .iter_mut()
        .zip(weights.iter_mut())
        .zip(influences.into_iter().take(4))
    {
        if let Ok(index) = u16::try_from(bone) {
            *destination_index = index;
            *destination_weight = weight / total;
        }
    }
    (indices, weights)
}

/// Resolves an explicit ordered joint-name table against scene nodes.
///
/// Resolution is case-insensitive. Ambiguous duplicate scene names are rejected
/// because choosing one would make the bind pose depend on source order rather
/// than authored identity.
pub fn resolve_joint_nodes(
    scene: &NwnScene,
    joint_names: &[String],
) -> Result<ResolvedSkinJoints, SkinningFallbackReason> {
    if joint_names.is_empty() {
        return Err(SkinningFallbackReason::NoSkinWeights);
    }
    if joint_names.len() > MAX_GPU_SKIN_JOINTS {
        return Err(SkinningFallbackReason::TooManyJoints {
            count: joint_names.len(),
            max:   MAX_GPU_SKIN_JOINTS,
        });
    }

    let mut node_indices = Vec::with_capacity(joint_names.len());
    for (index, name) in joint_names.iter().enumerate() {
        if name.trim().is_empty() {
            return Err(SkinningFallbackReason::EmptyJointName {
                index,
            });
        }
        node_indices.push(resolve_joint_node(scene, name)?);
    }

    Ok(ResolvedSkinJoints {
        names: joint_names.to_vec(),
        node_indices,
    })
}

/// Resolves one authored joint name using NWN's case-insensitive node
/// identity rules. Keeping this operation shared lets strict GPU preparation
/// and diagnosed CPU fallback use exactly the same lookup semantics.
pub(crate) fn resolve_joint_node(
    scene: &NwnScene,
    name: &str,
) -> Result<usize, SkinningFallbackReason> {
    if name.trim().is_empty() {
        return Err(SkinningFallbackReason::EmptyJointName {
            index: 0
        });
    }
    let matches = scene
        .nodes
        .iter()
        .enumerate()
        .filter_map(|(node_index, node)| node.name.eq_ignore_ascii_case(name).then_some(node_index))
        .collect::<Vec<_>>();
    match matches.as_slice() {
        [] => Err(SkinningFallbackReason::MissingJoint {
            name: name.to_string(),
        }),
        [node_index] => Ok(*node_index),
        _ => Err(SkinningFallbackReason::AmbiguousJoint {
            name:         name.to_string(),
            node_indices: matches,
        }),
    }
}

/// Collects and resolves the joint table referenced by one NWN primitive.
pub fn resolve_skin_joints(
    scene: &NwnScene,
    primitive: &NwnPrimitive,
) -> Result<ResolvedSkinJoints, SkinningFallbackReason> {
    let names = collect_skin_bone_names(primitive);
    if names.is_empty() {
        return Err(SkinningFallbackReason::NoSkinWeights);
    }
    let has_usable_weight = primitive
        .weight_rows
        .iter()
        .flatten()
        .any(|influence| influence.weight.is_finite() && influence.weight > 0.0);
    if !has_usable_weight {
        return Err(SkinningFallbackReason::NoUsableWeights);
    }
    resolve_joint_nodes(scene, &names)
}

/// Pairs resolved joint nodes with the entities created for those nodes.
pub fn resolve_joint_entities<L: SkinJointEntityLookup + ?Sized>(
    joints: &ResolvedSkinJoints,
    node_entities: &L,
) -> Result<ResolvedSkinJointEntities, SkinningFallbackReason> {
    if joints.names.len() != joints.node_indices.len() {
        return Err(SkinningFallbackReason::JointTableLengthMismatch {
            names: joints.names.len(),
            nodes: joints.node_indices.len(),
        });
    }
    let entities = joints
        .names
        .iter()
        .zip(&joints.node_indices)
        .map(|(name, node)| {
            node_entities.entity_for_node(*node).ok_or_else(|| {
                SkinningFallbackReason::MissingJointEntity {
                    name: name.clone(),
                    node: *node,
                }
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ResolvedSkinJointEntities {
        joints: joints.clone(),
        entities,
    })
}

/// Resolves one primitive's named joints and pairs them with spawned entities.
pub fn resolve_skin_joint_entities<L: SkinJointEntityLookup + ?Sized>(
    scene: &NwnScene,
    primitive: &NwnPrimitive,
    node_entities: &L,
) -> Result<ResolvedSkinJointEntities, SkinningFallbackReason> {
    let joints = resolve_skin_joints(scene, primitive)?;
    resolve_joint_entities(&joints, node_entities)
}

/// Computes bind-world matrices for every node in a scene.
///
/// The result uses the same local transform convention as the Bevy scene
/// adapter. Parent order does not matter; malformed parent indices and cycles
/// are reported as CPU fallback reasons.
pub fn scene_bind_world_transforms(scene: &NwnScene) -> Result<Vec<Mat4>, SkinningFallbackReason> {
    let mut worlds = vec![None; scene.nodes.len()];
    let mut states = vec![VisitState::Unvisited; scene.nodes.len()];
    for node_index in 0..scene.nodes.len() {
        resolve_world_transform(node_index, scene, &mut worlds, &mut states)?;
    }
    Ok(worlds
        .into_iter()
        .map(|world| world.unwrap_or(Mat4::IDENTITY))
        .collect())
}

/// Computes Bevy inverse bind poses for resolved joints in source table order.
///
/// Bevy's skin matrix is `joint_world * inverse_bindpose`. Therefore the
/// inverse bind pose for an NWN mesh is exactly `inverse(bind_joint_world) *
/// bind_mesh_world`.
pub fn compute_inverse_bindposes(
    scene: &NwnScene,
    mesh: &NwnMesh,
    joints: &ResolvedSkinJoints,
) -> Result<Vec<Mat4>, SkinningFallbackReason> {
    if joints.names.len() != joints.node_indices.len() {
        return Err(SkinningFallbackReason::JointTableLengthMismatch {
            names: joints.names.len(),
            nodes: joints.node_indices.len(),
        });
    }
    let worlds = scene_bind_world_transforms(scene)?;
    let Some(&mesh_world) = worlds.get(mesh.source_node) else {
        return Err(SkinningFallbackReason::InvalidNodeIndex {
            node: mesh.source_node,
        });
    };
    if !mesh_world.is_finite() {
        let name = scene
            .nodes
            .get(mesh.source_node)
            .map_or_else(|| mesh.name.clone(), |node| node.name.clone());
        return Err(SkinningFallbackReason::InvalidBindTransform {
            node: mesh.source_node,
            name,
        });
    }

    joints
        .names
        .iter()
        .zip(&joints.node_indices)
        .map(|(name, &node_index)| {
            compute_inverse_bindpose_from_worlds(&worlds, mesh_world, name, node_index)
        })
        .collect()
}

/// Computes one inverse bind pose from an already computed bind-world table.
/// This is shared by native preparation and the diagnosed CPU fallback, so
/// both paths use `inverse(bind_joint_world) * bind_mesh_world` exactly.
pub(crate) fn compute_inverse_bindpose_from_worlds(
    worlds: &[Mat4],
    mesh_world: Mat4,
    name: &str,
    node_index: usize,
) -> Result<Mat4, SkinningFallbackReason> {
    let Some(&joint_world) = worlds.get(node_index) else {
        return Err(SkinningFallbackReason::InvalidNodeIndex {
            node: node_index
        });
    };
    let Some(inverse_joint_world) = joint_world.try_inverse() else {
        return Err(SkinningFallbackReason::NonInvertibleBindJoint {
            name: name.to_string(),
            node: node_index,
        });
    };
    let inverse_bindpose = inverse_joint_world * mesh_world;
    if !inverse_bindpose.is_finite() {
        return Err(SkinningFallbackReason::InvalidInverseBindPose {
            name: name.to_string(),
            node: node_index,
        });
    }
    Ok(inverse_bindpose)
}

/// Resolves explicit names and computes their inverse bind poses.
pub fn compute_inverse_bindposes_for_names(
    scene: &NwnScene,
    mesh: &NwnMesh,
    joint_names: &[String],
) -> Result<(ResolvedSkinJoints, Vec<Mat4>), SkinningFallbackReason> {
    let joints = resolve_joint_nodes(scene, joint_names)?;
    let inverse_bindposes = compute_inverse_bindposes(scene, mesh, &joints)?;
    Ok((joints, inverse_bindposes))
}

/// Alias using the two-word spelling common in renderer documentation.
pub fn compute_inverse_bind_poses(
    scene: &NwnScene,
    mesh: &NwnMesh,
    joints: &ResolvedSkinJoints,
) -> Result<Vec<Mat4>, SkinningFallbackReason> {
    compute_inverse_bindposes(scene, mesh, joints)
}

/// Prepares pure GPU skinning data without allocating an asset.
pub fn prepare_gpu_skinning_plan<L: SkinJointEntityLookup + ?Sized>(
    scene: &NwnScene,
    mesh: &NwnMesh,
    primitive: &NwnPrimitive,
    node_entities: &L,
) -> Result<GpuSkinningPlan, SkinningFallbackReason> {
    let joints = resolve_skin_joint_entities(scene, primitive, node_entities)?;
    let inverse_bindposes = compute_inverse_bindposes(scene, mesh, &joints.joints)?;
    if joints.entities.len() != inverse_bindposes.len() {
        return Err(SkinningFallbackReason::JointCountMismatch {
            joints:            joints.joints.len(),
            entities:          joints.entities.len(),
            inverse_bindposes: inverse_bindposes.len(),
        });
    }
    Ok(GpuSkinningPlan {
        joints,
        inverse_bindposes,
    })
}

/// Prepares and registers GPU skinning data for one primitive.
pub fn prepare_gpu_skinning<L: SkinJointEntityLookup + ?Sized>(
    scene: &NwnScene,
    mesh: &NwnMesh,
    primitive: &NwnPrimitive,
    node_entities: &L,
    inverse_bindpose_assets: &mut Assets<SkinnedMeshInverseBindposes>,
) -> Result<PreparedGpuSkinning, SkinningFallbackReason> {
    let plan = prepare_gpu_skinning_plan(scene, mesh, primitive, node_entities)?;
    let inverse_bindposes = plan.add_inverse_bindposes(inverse_bindpose_assets);
    let skinned_mesh = SkinnedMesh {
        inverse_bindposes: inverse_bindposes.clone(),
        joints:            plan.joints.entities.clone(),
    };
    Ok(PreparedGpuSkinning {
        plan,
        inverse_bindposes,
        skinned_mesh,
    })
}

/// Selects GPU skinning when preparation succeeds and otherwise describes the
/// CPU fallback for the caller.
pub fn prepare_skinning<L: SkinJointEntityLookup + ?Sized>(
    scene: &NwnScene,
    mesh: &NwnMesh,
    primitive: &NwnPrimitive,
    node_entities: &L,
    inverse_bindpose_assets: &mut Assets<SkinnedMeshInverseBindposes>,
) -> SkinningPreparation {
    match prepare_gpu_skinning(
        scene,
        mesh,
        primitive,
        node_entities,
        inverse_bindpose_assets,
    ) {
        Ok(prepared) => SkinningPreparation::Gpu(prepared),
        Err(reason) => SkinningPreparation::Cpu(CpuSkinningFallback::new(reason)),
    }
}

/// Adds a Bevy inverse-bind-pose asset from matrices in joint-table order.
#[must_use]
pub fn add_skinned_mesh_inverse_bindposes(
    assets: &mut Assets<SkinnedMeshInverseBindposes>,
    inverse_bindposes: &[Mat4],
) -> Handle<SkinnedMeshInverseBindposes> {
    assets.add(SkinnedMeshInverseBindposes::from(
        inverse_bindposes.to_vec(),
    ))
}

/// Adds an inverse-bind-pose asset and creates the matching Bevy component.
#[must_use]
pub fn make_skinned_mesh(
    assets: &mut Assets<SkinnedMeshInverseBindposes>,
    joints: &[Entity],
    inverse_bindposes: &[Mat4],
) -> SkinnedMesh {
    SkinnedMesh {
        inverse_bindposes: add_skinned_mesh_inverse_bindposes(assets, inverse_bindposes),
        joints:            joints.to_vec(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VisitState {
    Unvisited,
    Visiting,
    Visited,
}

fn resolve_world_transform(
    node_index: usize,
    scene: &NwnScene,
    worlds: &mut [Option<Mat4>],
    states: &mut [VisitState],
) -> Result<Mat4, SkinningFallbackReason> {
    if let Some(world) = worlds.get(node_index).and_then(Option::as_ref) {
        return Ok(*world);
    }
    let Some(state) = states.get_mut(node_index) else {
        return Err(SkinningFallbackReason::InvalidNodeIndex {
            node: node_index
        });
    };
    match *state {
        VisitState::Visiting => {
            return Err(SkinningFallbackReason::NodeCycle {
                node: node_index
            });
        }
        VisitState::Visited => {
            return worlds
                .get(node_index)
                .and_then(Option::as_ref)
                .copied()
                .ok_or(SkinningFallbackReason::InvalidNodeIndex {
                    node: node_index
                });
        }
        VisitState::Unvisited => *state = VisitState::Visiting,
    }

    let node = scene
        .nodes
        .get(node_index)
        .ok_or(SkinningFallbackReason::InvalidNodeIndex {
            node: node_index
        })?;
    let parent_world = if let Some(parent_index) = node.parent {
        if parent_index >= scene.nodes.len() {
            return Err(SkinningFallbackReason::InvalidParentIndex {
                node:   node_index,
                parent: parent_index,
            });
        }
        resolve_world_transform(parent_index, scene, worlds, states)?
    } else {
        Mat4::IDENTITY
    };
    let local = local_transform_matrix(node, scene.coordinate_system);
    if !local.is_finite() {
        return Err(SkinningFallbackReason::InvalidBindTransform {
            node: node_index,
            name: node.name.clone(),
        });
    }
    let world = parent_world * local;
    if !world.is_finite() {
        return Err(SkinningFallbackReason::InvalidBindTransform {
            node: node_index,
            name: node.name.clone(),
        });
    }
    if let Some(output) = worlds.get_mut(node_index) {
        *output = Some(world);
    }
    if let Some(state) = states.get_mut(node_index) {
        *state = VisitState::Visited;
    }
    Ok(world)
}

fn local_transform_matrix(node: &NwnSceneNode, coordinate_system: NwnCoordinateSystem) -> Mat4 {
    let transform = &node.local_transform;
    // NwnCoordinateSystem currently has one variant.  Keep the match here so
    // adding another source basis later is a visible, compile-time decision.
    let (translation, axis) = match coordinate_system {
        NwnCoordinateSystem::AuroraSource => (
            Vec3::from_array(transform.translation),
            Vec3::from_array([
                transform.rotation_axis_angle[0],
                transform.rotation_axis_angle[1],
                transform.rotation_axis_angle[2],
            ]),
        ),
    };
    let rotation = axis.try_normalize().map_or(Quat::IDENTITY, |axis| {
        Quat::from_axis_angle(axis, transform.rotation_axis_angle[3])
    });
    Mat4::from_scale_rotation_translation(Vec3::from_array(transform.scale), rotation, translation)
}

#[cfg(test)]
mod tests {
    use nwtypes::mdl::{NodeKind, NwnFace, NwnTransform};

    use super::*;

    #[test]
    fn resolves_case_insensitive_names_in_geometry_order() {
        let scene = fixture_scene(vec![fixture_node("root", None, [0.0, 0.0, 0.0])]);
        let primitive = fixture_primitive(vec![("BONE", 0.75), ("root", 0.25), ("bone", 0.5)]);
        let mut scene = scene;
        scene
            .nodes
            .push(fixture_node("bone", Some(0), [1.0, 0.0, 0.0]));

        let resolved = resolve_skin_joints(&scene, &primitive).unwrap();
        assert_eq!(resolved.names, ["BONE", "root"]);
        assert_eq!(resolved.node_indices, [1, 0]);
    }

    #[test]
    fn computes_inverse_bind_pose_from_joint_and_mesh_worlds() {
        let scene = fixture_scene(vec![
            fixture_node("mesh", None, [2.0, 0.0, 0.0]),
            fixture_node("joint", None, [5.0, 0.0, 0.0]),
        ]);
        let mesh = fixture_mesh(0);
        let joints = ResolvedSkinJoints {
            names:        vec!["joint".into()],
            node_indices: vec![1],
        };

        let matrices = compute_inverse_bindposes(&scene, &mesh, &joints).unwrap();
        let transformed = matrices
            .first()
            .copied()
            .unwrap_or(Mat4::IDENTITY)
            .transform_point3(Vec3::ZERO);
        assert!((transformed.x + 3.0).abs() < 1.0e-5);
        assert!(transformed.y.abs() < 1.0e-5);
        assert!(transformed.z.abs() < 1.0e-5);
    }

    #[test]
    fn supports_parent_order_independent_bind_worlds() {
        let scene = fixture_scene(vec![
            fixture_node("child", Some(1), [2.0, 0.0, 0.0]),
            fixture_node("parent", None, [3.0, 0.0, 0.0]),
        ]);
        let worlds = scene_bind_world_transforms(&scene).unwrap();
        let child = worlds.first().copied().unwrap_or(Mat4::IDENTITY);
        assert!((child.transform_point3(Vec3::ZERO).x - 5.0).abs() < 1.0e-5);
    }

    #[test]
    fn adds_inverse_bind_asset_and_component() {
        let entity = Entity::from_raw_u32(7).unwrap();
        let mut assets = Assets::<SkinnedMeshInverseBindposes>::default();
        let component = make_skinned_mesh(&mut assets, &[entity], &[Mat4::IDENTITY]);
        assert_eq!(component.joints, vec![entity]);
        let matrices = assets.get(&component.inverse_bindposes).unwrap();
        assert_eq!(matrices.len(), 1);
        assert_eq!(matrices.first(), Some(&Mat4::IDENTITY));
    }

    #[test]
    fn represents_missing_joint_as_cpu_fallback() {
        let scene = fixture_scene(vec![fixture_node("root", None, [0.0, 0.0, 0.0])]);
        let primitive = fixture_primitive(vec![("missing", 1.0)]);
        let fallback = resolve_skin_joints(&scene, &primitive).unwrap_err();
        assert_eq!(fallback.code(), "skin-joint-missing");
        assert!(fallback.description().contains("missing"));
    }

    fn fixture_scene(nodes: Vec<NwnSceneNode>) -> NwnScene {
        NwnScene {
            name: "fixture".into(),
            supermodel: None,
            classification: None,
            animation_scale: None,
            ignore_fog: None,
            coordinate_system: NwnCoordinateSystem::AuroraSource,
            nodes,
            meshes: Vec::new(),
            materials: Vec::new(),
            animations: Vec::new(),
            diagnostics: Vec::new(),
        }
    }

    fn fixture_node(name: &str, parent: Option<usize>, translation: [f32; 3]) -> NwnSceneNode {
        NwnSceneNode {
            kind: NodeKind::Dummy,
            node_type: "dummy".into(),
            name: name.into(),
            parent,
            part_number: None,
            local_transform: NwnTransform {
                translation,
                rotation_axis_angle: [0.0, 0.0, 1.0, 0.0],
                scale: [1.0, 1.0, 1.0],
            },
            center: None,
            color: None,
            radius: None,
            alpha: None,
            wirecolor: None,
            light: None,
            emitter: None,
            dangly: None,
            reference: None,
            mesh: None,
            opaque_controllers: Vec::new(),
        }
    }

    fn fixture_mesh(source_node: usize) -> NwnMesh {
        NwnMesh {
            name: "mesh".into(),
            source_node,
            primitives: Vec::new(),
        }
    }

    fn fixture_primitive(influences: Vec<(&str, f32)>) -> NwnPrimitive {
        NwnPrimitive {
            sample_period:   None,
            positions:       vec![[0.0, 0.0, 0.0]],
            faces:           vec![NwnFace {
                vertex_indices: [0, 0, 0],
                group:          0,
                uv_indices:     [0, 0, 0],
                material_index: 0,
            }],
            uv_sets:         Vec::new(),
            normals:         Vec::new(),
            tangents:        Vec::new(),
            color_rows:      Vec::new(),
            weight_rows:     vec![
                influences
                    .into_iter()
                    .map(|(bone, weight)| nwtypes::mdl::NwnSkinWeight {
                        bone: bone.into(),
                        weight,
                    })
                    .collect(),
            ],
            constraint_rows: Vec::new(),
            surface_labels:  Vec::new(),
            texture_names:   Vec::new(),
            material:        None,
        }
    }
}
