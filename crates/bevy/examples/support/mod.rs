#![allow(dead_code)]
#![allow(missing_docs)]

use std::{error::Error, path::PathBuf};

use bevy::{
    app::AppExit,
    picking::prelude::{MeshRayCast, MeshRayCastSettings, RayCastVisibility},
    prelude::*,
    window::{PrimaryWindow, WindowResolution},
    world_serialization::{WorldAsset, WorldAssetRoot, WorldInstanceReady},
};
use nwbevy::{
    NwnAnimationCatalog, NwnAnimationCatalogHandle, NwnAssetSourcePlugin, NwnBevyPlugins,
    NwnBlueprintAssetLabel, NwnInstallConfig, NwnModelAssetLabel, NwnPrimitiveRef,
};

#[derive(Debug, Clone, Default)]
pub struct Args {
    pub root:     Option<PathBuf>,
    pub user:     Option<PathBuf>,
    pub resource: Option<String>,
    pub smoke:    bool,
}

impl Args {
    pub fn parse() -> Result<Self, Box<dyn Error>> {
        let mut result = Self::default();
        let mut values = std::env::args().skip(1);
        while let Some(value) = values.next() {
            match value.as_str() {
                "--root" => {
                    result.root = Some(PathBuf::from(values.next().ok_or("--root needs a path")?));
                }
                "--user" | "--userdirectory" => {
                    result.user = Some(PathBuf::from(values.next().ok_or("--user needs a path")?));
                }
                "--resource" | "--model" => {
                    result.resource = Some(values.next().ok_or("--resource needs a resref")?);
                }
                "--smoke" => result.smoke = true,
                "--help" | "-h" => {
                    return Err(
                        "usage: [--root PATH] [--user PATH] [--resource RESREF] [--smoke]".into(),
                    )
                }
                other if other.starts_with('-') => {
                    return Err(format!("unknown option {other}").into())
                }
                other if result.resource.is_none() => result.resource = Some(other.to_string()),
                other => return Err(format!("unexpected argument {other}").into()),
            }
        }
        Ok(result)
    }

    pub fn install_config(&self) -> Result<NwnInstallConfig, Box<dyn Error>> {
        match (&self.root, &self.user) {
            (Some(root), Some(user)) => Ok(NwnInstallConfig::from_roots(root, user)),
            (Some(root), None) => Ok(NwnInstallConfig::from_install_root(root)),
            (None, Some(_)) => Err("--user requires --root".into()),
            (None, None) => Ok(NwnInstallConfig::discover()?),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum AnimationSelectionPolicy {
    Static,
    First,
    DefaultThenFirst,
    StrongestCoverage,
    Staggered,
}

#[derive(Debug, Clone, Copy)]
pub struct CameraPath;

impl CameraPath {
    pub fn orbit(_speed: f32, _frames: u32) -> Self {
        Self
    }

    pub fn sweep(_start: f32, _end: f32, _pitch_start: f32, _pitch_end: f32, _frames: u32) -> Self {
        Self
    }
}

#[derive(Resource, Debug, Clone)]
pub struct ViewerConfig {
    pub title:            String,
    pub copies_per_model: usize,
    pub animation_policy: AnimationSelectionPolicy,
    pub camera_path:      Option<CameraPath>,
    pub mesh_raycast:     bool,
}

impl ViewerConfig {
    pub fn titled(title: impl Into<String>) -> Self {
        Self {
            title:            title.into(),
            copies_per_model: 1,
            animation_policy: AnimationSelectionPolicy::DefaultThenFirst,
            camera_path:      None,
            mesh_raycast:     false,
        }
    }

    pub fn with_animation_policy(mut self, policy: AnimationSelectionPolicy) -> Self {
        self.animation_policy = policy;
        self
    }

    pub fn with_camera_path(mut self, path: CameraPath) -> Self {
        self.camera_path = Some(path);
        self
    }

    /// Enables the example's direct Bevy [`MeshRayCast`] probe.
    ///
    /// This is opt-in so the ordinary model viewers do not do a ray cast every
    /// frame. The picking example uses the native Bevy system parameter
    /// directly; no second NWN triangle database is involved.
    pub fn with_mesh_raycast(mut self) -> Self {
        self.mesh_raycast = true;
        self
    }
}

#[derive(Debug, Clone, Copy)]
pub enum ModelFeature {
    IndependentIndices,
    MultipleUv,
    VertexColors,
    Alpha,
    Additive,
    SelfIllumination,
    NormalOrEmissive,
    Plt,
    TxiCycle,
    AnimatedMaterial,
    AnimMesh,
    VisibleEmitter,
    LinkedEmitter,
    LensFlare,
    ExplosionChunks,
    Dangly,
}

pub fn load_model(args: &Args, default: &str) -> Result<String, Box<dyn Error>> {
    let resource = args.resource.as_deref().unwrap_or(default);
    Ok(resource.trim_end_matches(".mdl").to_ascii_lowercase())
}

pub fn load_feature_model(args: &Args, feature: ModelFeature) -> Result<String, Box<dyn Error>> {
    load_model_with_features(args, &[feature])
}

pub fn load_model_with_features(
    args: &Args,
    features: &[ModelFeature],
) -> Result<String, Box<dyn Error>> {
    if args.resource.is_some() {
        return load_model(args, "c_cat");
    }
    find_installed_model(args, features, false)
}

pub fn load_presentable_model_with_any_feature(
    args: &Args,
    features: &[ModelFeature],
) -> Result<String, Box<dyn Error>> {
    if args.resource.is_some() {
        return load_model(args, "c_cat");
    }
    find_installed_model(args, features, true)
}

pub fn load_feature_models(
    args: &Args,
    features: &[ModelFeature],
) -> Result<Vec<String>, Box<dyn Error>> {
    if args.resource.is_some() {
        return Ok(vec![load_model(args, "c_cat")?]);
    }

    use nwtypes::mdl::{NwnAppearanceOverrides, load_composed_scene_from_resman};

    let snapshot = args.install_config()?.build_snapshot()?;
    let mut names = snapshot
        .containers()
        .iter()
        .flat_map(|container| container.contents())
        .filter(|resource| resource.res_type() == nwtypes::mdl::MODEL_RES_TYPE)
        .map(|resource| resource.res_ref().to_ascii_lowercase())
        .collect::<Vec<_>>();
    names.sort();
    names.dedup();

    let mut missing = features.to_vec();
    let mut result = Vec::new();
    for name in names {
        let mut resman = snapshot.new_resman();
        let Ok(model) =
            load_composed_scene_from_resman(&mut resman, &name, &NwnAppearanceOverrides::default())
        else {
            continue;
        };
        let resolved_features = missing
            .iter()
            .copied()
            .any(is_resolved_material_feature)
            .then(|| model_resolved_material_features(&model, &mut resman));
        let mut selected = false;
        missing.retain(|&feature| {
            let matches = resolved_features
                .as_ref()
                .is_some_and(|resolved| resolved.matches(feature))
                || (!is_resolved_material_feature(feature)
                    && model_has_feature(&model, feature, &mut resman));
            selected |= matches;
            !matches
        });
        if selected {
            result.push(name);
        }
        if missing.is_empty() {
            return Ok(result);
        }
    }

    let requested = missing
        .iter()
        .map(|feature| format!("{feature:?}"))
        .collect::<Vec<_>>()
        .join(", ");
    Err(format!("no installed model satisfies: {requested}").into())
}

#[derive(Default)]
struct ResolvedMaterialFeatures {
    additive:           bool,
    normal_or_emissive: bool,
    plt:                bool,
    txi_cycle:          bool,
}

impl ResolvedMaterialFeatures {
    fn matches(&self, feature: ModelFeature) -> bool {
        match feature {
            ModelFeature::Additive => self.additive,
            ModelFeature::NormalOrEmissive => self.normal_or_emissive,
            ModelFeature::Plt => self.plt,
            ModelFeature::TxiCycle => self.txi_cycle,
            _ => false,
        }
    }

    fn complete(&self) -> bool {
        self.additive && self.normal_or_emissive && self.plt && self.txi_cycle
    }
}

fn is_resolved_material_feature(feature: ModelFeature) -> bool {
    matches!(
        feature,
        ModelFeature::Additive
            | ModelFeature::NormalOrEmissive
            | ModelFeature::Plt
            | ModelFeature::TxiCycle
    )
}

fn model_resolved_material_features(
    model: &nwtypes::mdl::NwnComposedScene,
    resman: &mut nwtypes::resman::ResMan,
) -> ResolvedMaterialFeatures {
    let mut scenes = vec![&model.scene];
    fn append<'a>(
        model: &'a nwtypes::mdl::NwnComposedScene,
        scenes: &mut Vec<&'a nwtypes::mdl::NwnScene>,
    ) {
        for attachment in &model.attachments {
            scenes.push(&attachment.scene.scene);
            append(&attachment.scene, scenes);
        }
    }
    append(model, &mut scenes);

    let mut result = ResolvedMaterialFeatures::default();
    for scene in scenes {
        let Ok(materials) =
            nwtypes::mdl::resolve_scene_materials(scene, resman, &Default::default())
        else {
            continue;
        };
        for slot in materials.iter().flat_map(|material| &material.slots) {
            result.additive |= slot
                .txi
                .as_ref()
                .and_then(|txi| txi.directive("blending"))
                .and_then(|directive| directive.arguments.first())
                .is_some_and(|value| value.eq_ignore_ascii_case("additive"));
            result.normal_or_emissive |= matches!(
                slot.role,
                nwtypes::mdl::NwnMaterialTextureRole::Normal
                    | nwtypes::mdl::NwnMaterialTextureRole::Emissive
            );
            result.plt |= slot
                .resolved
                .as_ref()
                .is_some_and(|texture| texture.kind == nwtypes::mdl::TextureResourceKind::Plt);
            result.txi_cycle |= slot
                .txi
                .as_ref()
                .and_then(|txi| txi.procedure_type.as_deref())
                .is_some_and(|value| value.eq_ignore_ascii_case("cycle"));
        }
        if result.complete() {
            break;
        }
    }
    result
}

fn find_installed_model(
    args: &Args,
    features: &[ModelFeature],
    any: bool,
) -> Result<String, Box<dyn Error>> {
    use nwtypes::mdl::{NwnAppearanceOverrides, load_composed_scene_from_resman};
    let snapshot = args.install_config()?.build_snapshot()?;
    let mut names = snapshot
        .containers()
        .iter()
        .flat_map(|container| container.contents())
        .filter(|resource| resource.res_type() == nwtypes::mdl::MODEL_RES_TYPE)
        .map(|resource| resource.res_ref().to_ascii_lowercase())
        .collect::<Vec<_>>();
    names.sort();
    names.dedup();
    for name in names {
        let mut resman = snapshot.new_resman();
        let Ok(model) =
            load_composed_scene_from_resman(&mut resman, &name, &NwnAppearanceOverrides::default())
        else {
            continue;
        };
        let matches = if any {
            features
                .iter()
                .copied()
                .any(|feature| model_has_feature(&model, feature, &mut resman))
        } else {
            features
                .iter()
                .copied()
                .all(|feature| model_has_feature(&model, feature, &mut resman))
        };
        if matches {
            return Ok(name);
        }
    }
    let requested = features
        .iter()
        .map(|feature| format!("{feature:?}"))
        .collect::<Vec<_>>()
        .join(", ");
    Err(format!("no installed model satisfies: {requested}").into())
}

fn property_text<'a>(
    properties: &'a [nwtypes::mdl::NwnEmitterProperty],
    name: &str,
) -> Option<&'a str> {
    properties
        .iter()
        .find(|property| property.name.eq_ignore_ascii_case(name))?
        .values
        .first()
        .and_then(|value| match value {
            nwtypes::mdl::NwnPropertyValue::Text(value) => Some(value.as_str()),
            _ => None,
        })
}

fn property_number(properties: &[nwtypes::mdl::NwnEmitterProperty], name: &str) -> Option<f32> {
    properties
        .iter()
        .find(|property| property.name.eq_ignore_ascii_case(name))?
        .values
        .first()
        .and_then(|value| match value {
            nwtypes::mdl::NwnPropertyValue::Float(value) => Some(*value),
            nwtypes::mdl::NwnPropertyValue::Int(value) => Some(*value as f32),
            _ => None,
        })
}

fn model_has_feature(
    model: &nwtypes::mdl::NwnComposedScene,
    feature: ModelFeature,
    resman: &mut nwtypes::resman::ResMan,
) -> bool {
    let mut scenes = vec![&model.scene];
    fn append<'a>(
        model: &'a nwtypes::mdl::NwnComposedScene,
        scenes: &mut Vec<&'a nwtypes::mdl::NwnScene>,
    ) {
        for attachment in &model.attachments {
            scenes.push(&attachment.scene.scene);
            append(&attachment.scene, scenes);
        }
    }
    append(model, &mut scenes);
    match feature {
        ModelFeature::IndependentIndices => scenes
            .iter()
            .flat_map(|scene| &scene.meshes)
            .flat_map(|mesh| &mesh.primitives)
            .flat_map(|primitive| &primitive.faces)
            .any(|face| face.vertex_indices != face.uv_indices),
        ModelFeature::MultipleUv => scenes
            .iter()
            .flat_map(|scene| &scene.meshes)
            .flat_map(|mesh| &mesh.primitives)
            .any(|primitive| primitive.uv_sets.len() > 1),
        ModelFeature::VertexColors => scenes
            .iter()
            .flat_map(|scene| &scene.meshes)
            .flat_map(|mesh| &mesh.primitives)
            .any(|primitive| !primitive.color_rows.is_empty()),
        ModelFeature::Alpha => scenes
            .iter()
            .flat_map(|scene| &scene.materials)
            .any(|material| material.alpha < 0.999 || material.transparency_hint != 0),
        ModelFeature::SelfIllumination => scenes
            .iter()
            .flat_map(|scene| &scene.materials)
            .any(|material| material.self_illum_color.iter().any(|value| *value > 0.001)),
        ModelFeature::AnimatedMaterial => scenes
            .iter()
            .flat_map(|scene| &scene.animations)
            .flat_map(|animation| &animation.node_tracks)
            .any(|track| {
                !track.material.alpha_keys.is_empty()
                    || !track.material.color_keys.is_empty()
                    || !track.material.self_illum_color_keys.is_empty()
            }),
        ModelFeature::AnimMesh => scenes
            .iter()
            .flat_map(|scene| &scene.animations)
            .flat_map(|animation| &animation.node_tracks)
            .any(|track| track.animmesh.is_some()),
        ModelFeature::VisibleEmitter => scenes
            .iter()
            .flat_map(|scene| &scene.nodes)
            .filter_map(|node| node.emitter.as_ref())
            .any(|emitter| property_number(&emitter.properties, "birthrate").unwrap_or(0.0) > 0.0),
        ModelFeature::LinkedEmitter => scenes
            .iter()
            .flat_map(|scene| &scene.nodes)
            .filter_map(|node| node.emitter.as_ref())
            .any(|emitter| {
                property_text(&emitter.properties, "render")
                    .is_some_and(|value| value.eq_ignore_ascii_case("linked"))
            }),
        ModelFeature::LensFlare => scenes
            .iter()
            .flat_map(|scene| &scene.nodes)
            .filter_map(|node| node.light.as_ref())
            .any(|light| light.lens_flares != 0 || !light.flare_textures.is_empty()),
        ModelFeature::ExplosionChunks => scenes
            .iter()
            .flat_map(|scene| &scene.nodes)
            .filter_map(|node| node.emitter.as_ref())
            .any(|emitter| {
                property_text(&emitter.properties, "update")
                    .is_some_and(|value| value.eq_ignore_ascii_case("explosion"))
            }),
        ModelFeature::Dangly => scenes
            .iter()
            .flat_map(|scene| &scene.nodes)
            .any(|node| node.dangly.is_some()),
        ModelFeature::Additive
        | ModelFeature::NormalOrEmissive
        | ModelFeature::Plt
        | ModelFeature::TxiCycle => scenes.iter().any(|scene| {
            nwtypes::mdl::resolve_scene_materials(scene, resman, &Default::default()).is_ok_and(
                |materials| {
                    materials.iter().any(|material| {
                        material.slots.iter().any(|slot| match feature {
                            ModelFeature::Additive => slot
                                .txi
                                .as_ref()
                                .and_then(|txi| txi.directive("blending"))
                                .and_then(|directive| directive.arguments.first())
                                .is_some_and(|value| value.eq_ignore_ascii_case("additive")),
                            ModelFeature::NormalOrEmissive => matches!(
                                slot.role,
                                nwtypes::mdl::NwnMaterialTextureRole::Normal
                                    | nwtypes::mdl::NwnMaterialTextureRole::Emissive
                            ),
                            ModelFeature::Plt => slot.resolved.as_ref().is_some_and(|texture| {
                                texture.kind == nwtypes::mdl::TextureResourceKind::Plt
                            }),
                            ModelFeature::TxiCycle => slot
                                .txi
                                .as_ref()
                                .and_then(|txi| txi.procedure_type.as_deref())
                                .is_some_and(|value| value.eq_ignore_ascii_case("cycle")),
                            _ => false,
                        })
                    })
                },
            )
        }),
    }
}

pub fn log_model_summary(model: &str) {
    info!("loading nwn://global/{model}.mdl through AssetServer");
}

#[derive(Resource)]
struct RequestedModels(Vec<String>);

#[derive(Resource, Default)]
struct SmokeState {
    expected_instances: usize,
    ready_instances:    usize,
    frames_after_ready: u32,
}

#[derive(Component)]
struct ExampleAnimationStarted;

pub fn run_models(models: Vec<String>, config: ViewerConfig) -> Result<(), Box<dyn Error>> {
    let args = Args::parse()?;
    let source = NwnAssetSourcePlugin::new(args.install_config()?)?;
    let title = config.title.clone();
    let smoke = args.smoke;
    let mesh_raycast = config.mesh_raycast;
    let expected_instances = models.len().saturating_mul(config.copies_per_model.max(1));
    let mut app = App::new();
    app.add_plugins(source)
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title,
                resolution: WindowResolution::new(960, 540).with_scale_factor_override(1.0),
                ..Default::default()
            }),
            ..Default::default()
        }))
        .add_plugins(NwnBevyPlugins)
        .insert_resource(RequestedModels(models))
        .insert_resource(config)
        .insert_resource(SmokeState {
            expected_instances,
            ..Default::default()
        })
        .add_systems(Startup, setup)
        .add_systems(
            Update,
            (
                start_animations,
                orbit_camera,
                move |state: ResMut<SmokeState>, exit: MessageWriter<AppExit>| {
                    exit_after_ready(smoke, state, exit);
                },
            ),
        );
    if mesh_raycast {
        app.add_systems(
            PostUpdate,
            report_mesh_raycast.after(TransformSystems::Propagate),
        );
    }
    app.run();
    Ok(())
}

/// Demonstrates Bevy's immediate-mode mesh picking API against the expanded
/// model world. The current pointer position is used when available; while the
/// cursor is outside the window, the viewport center is probed instead. Results
/// are logged only when the nearest primitive changes.
fn report_mesh_raycast(
    mut ray_cast: MeshRayCast,
    windows: Query<&Window, With<PrimaryWindow>>,
    cameras: Query<(&Camera, &GlobalTransform), With<Camera3d>>,
    primitives: Query<&NwnPrimitiveRef>,
    mut previous_hit: Local<Option<Entity>>,
) {
    let Some(window) = windows.iter().next() else {
        return;
    };
    let Some((camera, camera_transform)) = cameras.iter().next() else {
        return;
    };
    let Some(cursor) = window
        .cursor_position()
        .or_else(|| camera.logical_viewport_size().map(|size| size * 0.5))
    else {
        return;
    };
    let Ok(ray) = camera.viewport_to_world(camera_transform, cursor) else {
        return;
    };
    let filter = |entity| primitives.contains(entity);
    let settings = MeshRayCastSettings::default()
        .with_visibility(RayCastVisibility::Visible)
        .with_filter(&filter)
        .always_early_exit();
    let nearest = ray_cast.cast_ray(ray, &settings).first();
    let hit_entity = nearest.map(|(entity, _)| *entity);
    if hit_entity == *previous_hit {
        return;
    }
    *previous_hit = hit_entity;
    if let Some((entity, hit)) = nearest
        && let Ok(primitive) = primitives.get(*entity)
    {
        bevy::log::info!(
            "MeshRayCast hit {entity:?}: part {}, mesh {}, primitive {}, distance {:.3}, triangle \
             {:?}",
            primitive.part_index,
            primitive.mesh_index,
            primitive.primitive_index,
            hit.distance,
            hit.triangle_index,
        );
    } else {
        bevy::log::info!("MeshRayCast: no NWN primitive under cursor");
    }
}

pub fn run_blueprint(resource: String, config: ViewerConfig) -> Result<(), Box<dyn Error>> {
    let args = Args::parse()?;
    let source = NwnAssetSourcePlugin::new(args.install_config()?)?;
    let title = config.title.clone();
    let smoke = args.smoke;
    App::new()
        .add_plugins(source)
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title,
                resolution: WindowResolution::new(960, 540).with_scale_factor_override(1.0),
                ..Default::default()
            }),
            ..Default::default()
        }))
        .add_plugins(NwnBevyPlugins)
        .insert_resource(config)
        .insert_resource(SmokeState {
            expected_instances: 1,
            ..Default::default()
        })
        .add_systems(
            Startup,
            move |mut commands: Commands, server: Res<AssetServer>| {
                commands.spawn((
                    Camera3d::default(),
                    Transform::from_xyz(5.5, 4.0, 8.0).looking_at(Vec3::ZERO, Vec3::Y),
                ));
                commands.spawn((
                    DirectionalLight {
                        illuminance: 3_000.0,
                        shadow_maps_enabled: true,
                        ..Default::default()
                    },
                    Transform::from_rotation(Quat::from_euler(EulerRot::XYZ, -0.8, -0.5, 0.0)),
                ));
                let path = format!("nwn://global/{}", resource.to_ascii_lowercase());
                let world: Handle<WorldAsset> =
                    server.load(NwnBlueprintAssetLabel::World.from_asset(path));
                commands
                    .spawn(WorldAssetRoot(world))
                    .observe(note_world_instance_ready);
            },
        )
        .add_systems(
            Update,
            (
                start_animations,
                orbit_camera,
                move |state: ResMut<SmokeState>, exit: MessageWriter<AppExit>| {
                    exit_after_ready(smoke, state, exit);
                },
            ),
        )
        .run();
    Ok(())
}

fn setup(
    mut commands: Commands,
    server: Res<AssetServer>,
    models: Res<RequestedModels>,
    config: Res<ViewerConfig>,
) {
    commands.spawn((
        Camera3d::default(),
        Transform::from_xyz(5.5, 4.0, 8.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    commands.spawn((
        DirectionalLight {
            illuminance: 3_000.0,
            shadow_maps_enabled: true,
            ..Default::default()
        },
        Transform::from_rotation(Quat::from_euler(EulerRot::XYZ, -0.8, -0.5, 0.0)),
    ));
    let model_count = models.0.len().max(1);
    let copies = config.copies_per_model.max(1);
    let instance_count = model_count.saturating_mul(copies);
    let mut columns = 1_usize;
    while columns.saturating_mul(columns) < instance_count {
        columns = columns.saturating_add(1);
    }
    let rows = instance_count.div_ceil(columns);
    let spacing = 2.5;
    let mut instance_index = 0_usize;
    for model in &models.0 {
        let path = format!("nwn://global/{model}.mdl");
        let world: Handle<WorldAsset> = server.load(NwnModelAssetLabel::World.from_asset(path));
        for _copy in 0..copies {
            let column = instance_index % columns;
            let row = instance_index / columns;
            let x = (column as f32 - (columns.saturating_sub(1)) as f32 * 0.5) * spacing;
            let z = (row as f32 - (rows.saturating_sub(1)) as f32 * 0.5) * spacing;
            commands
                .spawn((
                    WorldAssetRoot(world.clone()),
                    Transform::from_xyz(x, 0.0, z),
                    Visibility::default(),
                ))
                .observe(note_world_instance_ready);
            instance_index += 1;
        }
    }
}

fn start_animations(
    mut commands: Commands,
    catalogs: Res<Assets<NwnAnimationCatalog>>,
    config: Res<ViewerConfig>,
    mut started: Local<usize>,
    mut players: Query<
        (
            Entity,
            &NwnAnimationCatalogHandle,
            &mut AnimationPlayer,
            &mut AnimationTransitions,
        ),
        Without<ExampleAnimationStarted>,
    >,
) {
    if matches!(config.animation_policy, AnimationSelectionPolicy::Static) {
        return;
    }
    for (entity, catalog_handle, mut player, mut transitions) in &mut players {
        let Some(catalog) = catalogs.get(&catalog_handle.0) else {
            continue;
        };
        let instance = *started;
        *started = started.saturating_add(1);
        let selected = match config.animation_policy {
            AnimationSelectionPolicy::Static => None,
            AnimationSelectionPolicy::First => catalog.clips.first(),
            AnimationSelectionPolicy::DefaultThenFirst => {
                catalog.find("default").or_else(|| catalog.clips.first())
            }
            AnimationSelectionPolicy::StrongestCoverage => catalog
                .clips
                .iter()
                .max_by(|left, right| left.duration.total_cmp(&right.duration)),
            AnimationSelectionPolicy::Staggered => {
                let index = instance % catalog.clips.len().max(1);
                catalog.clips.get(index)
            }
        };
        if let Some(selected) = selected
            && let Ok(node) = catalog.play(&mut player, &mut transitions, &selected.name)
            && let Some(animation) = player.animation_mut(node)
        {
            animation
                .repeat()
                .set_speed(0.75 + (instance % 5) as f32 * 0.125);
            if matches!(config.animation_policy, AnimationSelectionPolicy::Staggered)
                && selected.duration > 0.0
            {
                let phase = (instance % 8) as f32 / 8.0;
                animation.seek_to(selected.duration * phase);
            }
            commands.entity(entity).insert(ExampleAnimationStarted);
        }
    }
}

fn note_world_instance_ready(_event: On<WorldInstanceReady>, mut state: ResMut<SmokeState>) {
    state.ready_instances = state.ready_instances.saturating_add(1);
}

fn exit_after_ready(
    enabled: bool,
    mut state: ResMut<SmokeState>,
    mut exit: MessageWriter<AppExit>,
) {
    if !enabled || state.ready_instances < state.expected_instances {
        return;
    }
    state.frames_after_ready = state.frames_after_ready.saturating_add(1);
    if state.frames_after_ready > 12 {
        exit.write(AppExit::Success);
    }
}

fn orbit_camera(
    time: Res<Time>,
    config: Res<ViewerConfig>,
    mut cameras: Query<&mut Transform, With<Camera3d>>,
) {
    for mut transform in &mut cameras {
        let copies = config.copies_per_model.max(1) as f32;
        let radius = if copies > 4.0 {
            copies.sqrt() * 2.2
        } else {
            9.0
        };
        let angle = time.elapsed_secs() * 0.12;
        let height = if copies > 4.0 { radius * 0.65 } else { 4.0 };
        transform.translation = Vec3::new(angle.cos() * radius, height, angle.sin() * radius);
        transform.look_at(Vec3::ZERO, Vec3::Y);
    }
}
