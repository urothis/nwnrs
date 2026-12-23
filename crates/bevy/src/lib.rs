//! Load NWN models and blueprints through Bevy's [`AssetServer`]. Spawn the
//! resulting [`bevy::world_serialization::WorldAsset`] with
//! [`bevy::world_serialization::WorldAssetRoot`]. Area and module assembly are
//! outside this crate's scope.

mod animation;
mod asset;
#[cfg(feature = "install")]
mod asset_source;
#[cfg(feature = "install")]
mod blueprint_loader;
#[cfg(feature = "install")]
mod composition;
mod cpu_skinning;
mod error;
#[cfg(feature = "install")]
mod model_loader;
mod morph;
mod texture;
#[cfg(feature = "ui")]
mod ui;

pub mod effects;
pub mod geometry;
pub mod material;
pub mod runtime;
pub mod skinning;

pub use animation::{
    NwnAnimMeshFace, NwnAnimMeshPose, NwnAnimationAutoPlay, NwnAnimationCatalog,
    NwnAnimationCatalogHandle, NwnAnimationClipInfo, NwnAnimationEvent, NwnDanglyAnimationChannels,
    NwnEmitterAnimationChannels, NwnLightAnimationChannels, NwnMaterialAnimationChannels,
};
pub use asset::{
    NWN_TO_BEVY_BASIS, NwnBlueprint, NwnBlueprintAssetLabel, NwnBlueprintKind,
    NwnBlueprintMaterialOverride, NwnBlueprintPart, NwnBlueprintRef, NwnModel, NwnModelAssetLabel,
    NwnModelNode, NwnPrimitiveRef, NwnResourceRef, nwn_transform,
};
#[cfg(feature = "install")]
pub use asset_source::{
    NWN_ASSET_SOURCE_ID, NWN_GLOBAL_NAMESPACE, NwnAssetReader, NwnAssetSourceError,
    NwnAssetSourcePlugin, NwnGlobalPath, NwnInstallConfig, NwnResourceSnapshot,
    parse_nwn_global_path,
};
use bevy::{
    animation::AnimationPlugin,
    app::{PluginGroup, PluginGroupBuilder},
    asset::AssetApp,
    pbr::MaterialPlugin,
    prelude::*,
};
pub use cpu_skinning::{NwnCpuSkinning, NwnCpuSkinningVertex};
pub use effects::{
    NwnDangly, NwnEffectBatchVisual, NwnEffectVisualKind, NwnEmitter, NwnExplosion,
    NwnExplosionChunkVisual, NwnFlareElement, NwnLensFlare, NwnLensFlareTextureHandles, NwnRibbon,
    NwnRibbonPoint,
};
pub use error::{NwnBevyError, NwnDiagnostic, NwnDiagnosticSeverity};
pub use material::{
    NwnLightUniform, NwnLightUniforms, NwnMaterialBuffer, NwnMaterialBufferEntry,
    NwnMaterialExtension, NwnRenderMaterial,
};
pub use runtime::{
    NWN_MAX_AMBIENT_LIGHTS, NWN_MAX_DYNAMIC_LIGHTS, NwnLight, NwnMaterialInstanceState,
};
#[cfg(feature = "ui")]
pub use ui::{
    NwnUiButton, NwnUiCoverImage, NwnUiDisabled, NwnUiInsets, NwnUiMenuItem, NwnUiPalette,
    NwnUiPanel, NwnUiPlugin, NwnUiScrollEdge, NwnUiScrollFade, NwnUiSelected, NwnUiTab,
    NwnUiTableRow, NwnUiTheme, NwnUiThemeError, NwnUiThemeImages, NwnUiTitlebar,
};

/// Registers NWN model, blueprint, texture, and supporting asset types.
///
/// With the `install` feature enabled, [`NwnAssetSourcePlugin`] must be added
/// before `DefaultPlugins`; this plugin is then added afterward as part of
/// [`NwnBevyPlugins`].
#[derive(Debug, Default)]
pub struct NwnAssetPlugin;

impl Plugin for NwnAssetPlugin {
    fn build(&self, app: &mut App) {
        app.init_asset::<NwnModel>()
            .init_asset::<NwnBlueprint>()
            .init_asset::<NwnAnimationCatalog>()
            .init_asset_loader::<texture::NwnTextureLoader>();
        #[cfg(feature = "install")]
        {
            app.register_type::<NwnInstallConfig>()
                .init_asset_loader::<model_loader::NwnModelLoader>()
                .init_asset_loader::<blueprint_loader::NwnBlueprintLoader>();
        }
        register_world_asset_types(app);
    }
}

/// Registers the native `ExtendedMaterial<StandardMaterial, _>` NWN path.
#[derive(Debug, Default)]
pub struct NwnMaterialPlugin;

impl Plugin for NwnMaterialPlugin {
    fn build(&self, app: &mut App) {
        material::register_nwn_material_shader(app);
        material::initialize_nwn_material_buffer(app);
        app.add_plugins(MaterialPlugin::<NwnRenderMaterial>::default())
            .register_type::<NwnMaterialExtension>()
            .register_type::<material::NwnMaterialUniform>()
            .register_type::<NwnLightUniform>()
            .register_type::<NwnLightUniforms>();
    }
}

/// Registers Bevy AnimationGraph assets and NWN graph-driven channels.
#[derive(Debug, Default)]
pub struct NwnAnimationPlugin;

impl Plugin for NwnAnimationPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<AnimationPlugin>() {
            app.add_plugins(AnimationPlugin);
        }
        app.register_type::<NwnAnimationCatalogHandle>()
            .register_type::<NwnAnimationAutoPlay>()
            .register_type::<NwnAnimationCatalog>()
            .register_type::<NwnAnimationClipInfo>()
            .register_type::<NwnMaterialAnimationChannels>()
            .register_type::<NwnLightAnimationChannels>()
            .register_type::<NwnEmitterAnimationChannels>()
            .register_type::<NwnDanglyAnimationChannels>()
            .register_type::<NwnCpuSkinning>()
            .register_type::<NwnCpuSkinningVertex>()
            .add_systems(
                PostUpdate,
                (
                    cpu_skinning::clone_cpu_skinning_meshes,
                    cpu_skinning::apply_cpu_skinning,
                )
                    .chain()
                    .after(bevy::transform::TransformSystems::Propagate),
            );
        app.add_systems(Update, animation::start_nwn_initial_animation);
    }
}

/// Complete model-first runtime plugin group.
///
/// This deliberately excludes [`NwnAssetSourcePlugin`], because named asset
/// sources must be registered before Bevy's `AssetPlugin`/`DefaultPlugins`.
#[derive(Debug, Default)]
pub struct NwnBevyPlugins;

impl PluginGroup for NwnBevyPlugins {
    fn build(self) -> PluginGroupBuilder {
        PluginGroupBuilder::start::<Self>()
            .add(NwnAssetPlugin)
            .add(NwnMaterialPlugin)
            .add(NwnAnimationPlugin)
            .add(runtime::NwnRuntimePlugin)
            .add(effects::NwnEffectsPlugin)
    }
}

fn register_world_asset_types(app: &mut App) {
    app.register_type::<NwnModel>()
        .register_type::<NwnBlueprint>()
        .register_type::<NwnDiagnostic>()
        .register_type::<NwnDiagnosticSeverity>()
        .register_type::<NwnBevyError>()
        .register_type::<NwnResourceRef>()
        .register_type::<NwnModelNode>()
        .register_type::<NwnPrimitiveRef>()
        .register_type::<NwnBlueprintMaterialOverride>()
        .register_type::<NwnBlueprintPart>()
        .register_type::<NwnBlueprintRef>()
        .register_type::<NwnBlueprintKind>()
        .register_type::<NwnLight>()
        .register_type::<runtime::NwnMaterialInstanceState>()
        .register_type::<NwnCpuSkinningVertex>()
        .register_type::<effects::NwnParticle>()
        .register_type::<effects::NwnEmitterRenderMode>()
        .register_type::<effects::NwnEmitter>()
        .register_type::<effects::NwnRibbonPoint>()
        .register_type::<effects::NwnRibbon>()
        .register_type::<effects::NwnFlareElement>()
        .register_type::<effects::NwnLensFlare>()
        .register_type::<effects::NwnLensFlareTextureHandles>()
        .register_type::<effects::NwnExplosionChunk>()
        .register_type::<effects::NwnExplosionChunkVisual>()
        .register_type::<effects::NwnEffectVisualKind>()
        .register_type::<effects::NwnEffectBatchVisual>()
        .register_type::<effects::NwnExplosion>()
        .register_type::<effects::NwnDanglyVertex>()
        .register_type::<effects::NwnDangly>()
        .register_type::<NwnAnimMeshFace>()
        .register_type::<NwnAnimMeshPose>();
}
