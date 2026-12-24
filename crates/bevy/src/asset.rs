//! First-class Bevy assets and metadata for NWN models and blueprints.

use std::fmt;

use bevy::{
    asset::{AssetPath, UntypedHandle},
    prelude::*,
    world_serialization::WorldAsset,
};

use crate::{NwnAnimationCatalog, NwnDiagnostic, NwnRenderMaterial};

/// Root rotation mapping Aurora Z-up coordinates into Bevy Y-up space.
pub const NWN_TO_BEVY_BASIS: Quat = Quat::from_xyzw(
    -std::f32::consts::FRAC_1_SQRT_2,
    0.0,
    0.0,
    std::f32::consts::FRAC_1_SQRT_2,
);

/// A canonical, immutable NWN resource identity such as
/// `nwn://global/c_cat.mdl`.
#[derive(Component, Clone, Debug, Reflect, PartialEq, Eq)]
#[reflect(Component, Clone)]
#[require(Transform, Visibility)]
pub struct NwnResourceRef {
    /// Canonical Bevy asset path.
    pub path: String,
}

impl NwnResourceRef {
    /// Creates metadata for a canonical NWN asset path.
    #[must_use]
    pub fn new(path: impl Into<String>) -> Self {
        Self {
            path: path.into()
        }
    }
}

/// Stable authored-node metadata attached to every model node entity.
#[derive(Component, Clone, Debug, Reflect, PartialEq, Eq)]
#[reflect(Component, Clone)]
#[require(Transform, Visibility)]
pub struct NwnModelNode {
    /// Authored, case-preserving node name.
    pub name:           String,
    /// Deterministic lowercase animation target path.
    pub animation_path: String,
    /// Node index inside its composed model part.
    pub node_index:     usize,
    /// Stable composed-part index.
    pub part_index:     usize,
}

/// Source indices attached to an ordinary Bevy mesh primitive.
#[derive(Component, Clone, Copy, Debug, Reflect, PartialEq, Eq)]
#[reflect(Component, Clone)]
#[require(Transform, Visibility)]
pub struct NwnPrimitiveRef {
    /// Source node index inside the composed part.
    pub source_node:     usize,
    /// Mesh index inside the composed part.
    pub mesh_index:      usize,
    /// Primitive index inside the source mesh.
    pub primitive_index: usize,
    /// Source material index used by this primitive.
    ///
    /// Keeping this authored index on the ordinary Bevy mesh entity lets
    /// blueprint appearance adapters replace only the affected material
    /// handles after a canonical model world has been instantiated. The
    /// adapter does not need a second copy of the source scene or a second
    /// primitive database to recover this relationship.
    pub material_index:  usize,
    /// Stable composed-part index.
    pub part_index:      usize,
}

/// Appearance-specific material replacements for one source model part.
///
/// Blueprint worlds instantiate canonical [`NwnModel`] worlds and retain only
/// these small override records. Geometry, animation, effects, and ordinary
/// materials therefore remain shared with the source model; replacement
/// handles are generated only when a blueprint actually changes appearance.
#[derive(Clone, Debug, Reflect)]
#[reflect(Clone)]
pub struct NwnBlueprintMaterialOverride {
    /// Part index in the canonical source model's flattened topology.
    pub part_index:   usize,
    /// Material handles indexed by authored material index. `None` means the
    /// canonical model material remains active for that slot.
    pub materials:    Vec<Option<Handle<NwnRenderMaterial>>>,
    /// Node names whose source geometry is hidden for this blueprint part.
    pub hidden_nodes: Vec<String>,
}

/// Connects a blueprint part to its model. Each top-level model has one
/// [`bevy::world_serialization::WorldAssetRoot`] child. Once Bevy spawns it,
/// the runtime updates its `MeshMaterial3d` and `Visibility` components.
#[derive(Component, Clone, Debug, Reflect)]
#[reflect(Component, Clone)]
#[require(Transform, Visibility)]
pub struct NwnBlueprintPart {
    /// Canonical model world path instantiated below this entity.
    pub source_model: String,
    /// Appearance and hidden-node overrides for the source model's parts.
    pub overrides:    Vec<NwnBlueprintMaterialOverride>,
}

/// Supported NWN blueprint categories.
#[derive(Clone, Copy, Debug, Reflect, PartialEq, Eq, Hash)]
pub enum NwnBlueprintKind {
    /// Saved player character (`BIC`).
    Bic,
    /// Creature blueprint (`UTC`).
    Creature,
    /// Door blueprint (`UTD`).
    Door,
    /// Placeable blueprint (`UTP`).
    Placeable,
    /// Item blueprint (`UTI`).
    Item,
    /// Waypoint blueprint (`UTW`).
    Waypoint,
}

impl From<nwtypes::mdl::NwnBlueprintKind> for NwnBlueprintKind {
    fn from(value: nwtypes::mdl::NwnBlueprintKind) -> Self {
        match value {
            nwtypes::mdl::NwnBlueprintKind::Bic => Self::Bic,
            nwtypes::mdl::NwnBlueprintKind::Creature => Self::Creature,
            nwtypes::mdl::NwnBlueprintKind::Door => Self::Door,
            nwtypes::mdl::NwnBlueprintKind::Placeable => Self::Placeable,
            nwtypes::mdl::NwnBlueprintKind::Item => Self::Item,
            nwtypes::mdl::NwnBlueprintKind::Waypoint => Self::Waypoint,
        }
    }
}

/// Blueprint identity attached to the root of a composed blueprint world.
#[derive(Component, Clone, Debug, Reflect, PartialEq, Eq)]
#[reflect(Component, Clone)]
#[require(Transform, Visibility)]
pub struct NwnBlueprintRef {
    /// Canonical blueprint resource path.
    pub path: String,
    /// Blueprint category.
    pub kind: NwnBlueprintKind,
}

/// An NWN model compiled into reusable Bevy assets.
#[derive(Asset, Reflect, Debug)]
pub struct NwnModel {
    /// Canonical source identity.
    pub source:       String,
    /// Reusable entity hierarchy.
    #[dependency]
    pub world:        Handle<WorldAsset>,
    /// Shared graph and clip catalog, when the model is animated.
    #[dependency]
    pub animations:   Option<Handle<NwnAnimationCatalog>>,
    /// All additional labeled sub-assets retained by this model.
    #[dependency]
    pub dependencies: Vec<UntypedHandle>,
    /// Contextual conversion diagnostics.
    pub diagnostics:  Vec<NwnDiagnostic>,
}

/// An NWN blueprint visual compiled into one reusable Bevy world.
#[derive(Asset, Reflect, Debug)]
pub struct NwnBlueprint {
    /// Blueprint category.
    pub kind:         NwnBlueprintKind,
    /// Canonical source identity.
    pub source:       String,
    /// Composed prefab world.
    #[dependency]
    pub world:        Handle<WorldAsset>,
    /// Source model assets referenced by the composition.
    #[dependency]
    pub models:       Vec<Handle<NwnModel>>,
    /// Other labeled sub-assets retained by this blueprint.
    #[dependency]
    pub dependencies: Vec<UntypedHandle>,
    /// Contextual conversion diagnostics.
    pub diagnostics:  Vec<NwnDiagnostic>,
}

/// Deterministic labels emitted by the model loader.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum NwnModelAssetLabel {
    /// The reusable Bevy world.
    World,
    /// Shared animation catalog.
    AnimationCatalog,
    /// Shared animation graph.
    AnimationGraph,
    /// Animation clip in stable source order.
    AnimationClip(usize),
    /// Source mesh primitive.
    Mesh {
        /// Composed-part index.
        part:      usize,
        /// Source node index. Mesh indices are local to a node's authored
        /// primitive stream; retaining this component prevents two nodes that
        /// reuse one mesh slot from colliding when their morph/skin topology
        /// differs.
        node:      usize,
        /// Mesh index.
        mesh:      usize,
        /// Primitive index.
        primitive: usize,
    },
    /// Source material.
    Material {
        /// Composed-part index.
        part:     usize,
        /// Material index.
        material: usize,
    },
    /// Skin inverse-bind-pose collection.
    InverseBindposes {
        /// Composed-part index.
        part:      usize,
        /// Source node index whose bind transform owns this primitive.
        node:      usize,
        /// Mesh index.
        mesh:      usize,
        /// Primitive index.
        primitive: usize,
    },
}

impl fmt::Display for NwnModelAssetLabel {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::World => formatter.write_str("World"),
            Self::AnimationCatalog => formatter.write_str("AnimationCatalog"),
            Self::AnimationGraph => formatter.write_str("AnimationGraph"),
            Self::AnimationClip(index) => write!(formatter, "Animation{index}"),
            Self::Mesh {
                part,
                node,
                mesh,
                primitive,
            } => write!(
                formatter,
                "Part{part}/Node{node}/Mesh{mesh}/Primitive{primitive}"
            ),
            Self::Material {
                part,
                material,
            } => {
                write!(formatter, "Part{part}/Material{material}")
            }
            Self::InverseBindposes {
                part,
                node,
                mesh,
                primitive,
            } => write!(
                formatter,
                "Part{part}/Node{node}/Mesh{mesh}/Primitive{primitive}/InverseBindposes"
            ),
        }
    }
}

impl NwnModelAssetLabel {
    /// Appends this deterministic label to an asset path.
    #[must_use]
    pub fn from_asset(&self, path: impl Into<AssetPath<'static>>) -> AssetPath<'static> {
        canonical_asset_path(path.into()).with_label(self.to_string())
    }
}

/// Deterministic labels emitted by the blueprint loader.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum NwnBlueprintAssetLabel {
    /// The reusable composed Bevy world.
    World,
    /// Appearance-specific material in the flattened composition.
    Material {
        /// Top-level model root index.
        root:     usize,
        /// Flattened composed-part index.
        part:     usize,
        /// Material index inside the source model.
        material: usize,
    },
}

impl fmt::Display for NwnBlueprintAssetLabel {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::World => formatter.write_str("World"),
            Self::Material {
                root,
                part,
                material,
            } => {
                write!(formatter, "Root{root}/Part{part}/Material{material}")
            }
        }
    }
}

impl NwnBlueprintAssetLabel {
    /// Appends this deterministic label to an asset path.
    #[must_use]
    pub fn from_asset(&self, path: impl Into<AssetPath<'static>>) -> AssetPath<'static> {
        canonical_asset_path(path.into()).with_label(self.to_string())
    }
}

fn canonical_asset_path(path: AssetPath<'static>) -> AssetPath<'static> {
    // Bevy asset paths are identity-bearing strings. Do not normalize case
    // here: the NWN source validates the exact canonical spelling and two
    // differently-cased paths must never silently alias one Bevy asset.
    path
}

/// Converts an authored NWN transform without changing its coordinate basis.
/// The basis is carried once by the world root.
#[must_use]
pub fn nwn_transform(transform: &nwtypes::mdl::NwnTransform) -> Transform {
    let [x, y, z, angle] = transform.rotation_axis_angle;
    let axis = Vec3::new(x, y, z);
    let rotation = if !angle.is_finite() {
        Quat::IDENTITY
    } else {
        Quat::from_axis_angle(axis.try_normalize().unwrap_or(Vec3::Y), angle).normalize()
    };
    Transform {
        translation: Vec3::from_array(transform.translation),
        rotation,
        scale: Vec3::from_array(transform.scale),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_are_stable_and_path_safe() {
        assert_eq!(NwnModelAssetLabel::World.to_string(), "World");
        assert_eq!(
            NwnModelAssetLabel::Mesh {
                part:      2,
                node:      1,
                mesh:      3,
                primitive: 4,
            }
            .to_string(),
            "Part2/Node1/Mesh3/Primitive4"
        );
        assert_eq!(
            NwnModelAssetLabel::World
                .from_asset("nwn://global/c_cat.mdl")
                .to_string(),
            "nwn://global/c_cat.mdl#World"
        );
        assert_eq!(
            NwnModelAssetLabel::World
                .from_asset("nwn://global/C_CAT.MDL")
                .to_string(),
            "nwn://global/C_CAT.MDL#World"
        );
    }

    #[test]
    fn zero_rotation_axis_uses_the_nwn_y_axis_fallback() {
        let source = nwtypes::mdl::NwnTransform {
            translation:         [0.0; 3],
            rotation_axis_angle: [0.0, 0.0, 0.0, std::f32::consts::FRAC_PI_2],
            scale:               [1.0; 3],
        };
        let converted = nwn_transform(&source);
        let expected = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        assert!(converted.rotation.abs_diff_eq(expected, 1.0e-6));
    }
}
