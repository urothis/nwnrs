//! Loads blueprints by reusing model assets. The blueprint supplies material
//! overrides that take effect after Bevy spawns the models. Geometry,
//! animations, effects and skins come from the model loader.

use std::collections::BTreeMap;

use bevy::{
    asset::{AssetLoader, LoadContext, UntypedHandle, io::Reader},
    image::Image,
    prelude::*,
    reflect::TypePath,
    world_serialization::{WorldAsset, WorldAssetRoot},
};
use nwtypes::{
    gff::read_gff_root_auto,
    mdl::{
        NwnBlueprintKind as SourceBlueprintKind, NwnMaterialTextureRole, ResolvedSceneMaterial,
        TextureResolverOptions, TextureResourceKind, compose_blueprint_visual_from_root,
        resolve_scene_materials,
    },
};

use crate::{
    NwnBevyError, NwnBlueprintMaterialOverride, NwnBlueprintPart, NwnDiagnostic,
    asset::{
        NwnBlueprint, NwnBlueprintAssetLabel, NwnBlueprintKind, NwnBlueprintRef, NwnModel,
        NwnModelAssetLabel, NwnResourceRef,
    },
    asset_source::{NwnResourceSnapshot, nwn_palette_texture_path},
    composition::{ComposedPart, flatten_composed_roots, push_dependency},
    material::material_from_nwn,
};

/// Bevy loader for renderable NWN blueprint resources.
#[derive(Clone, TypePath)]
pub struct NwnBlueprintLoader {
    resources: NwnResourceSnapshot,
}

impl FromWorld for NwnBlueprintLoader {
    fn from_world(world: &mut World) -> Self {
        Self {
            resources: world.resource::<NwnResourceSnapshot>().clone(),
        }
    }
}

impl AssetLoader for NwnBlueprintLoader {
    type Asset = NwnBlueprint;
    type Error = NwnBevyError;
    type Settings = ();

    async fn load(
        &self,
        reader: &mut dyn Reader,
        _settings: &Self::Settings,
        load_context: &mut LoadContext<'_>,
    ) -> Result<Self::Asset, Self::Error> {
        let extension = load_context
            .path()
            .get_extension()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let source_kind = source_kind(&extension).ok_or_else(|| {
            blueprint_error(
                load_context,
                format!("unsupported blueprint extension {extension:?}"),
            )
        })?;
        let name = load_context
            .path()
            .path()
            .file_stem()
            .and_then(|value| value.to_str())
            .ok_or_else(|| blueprint_error(load_context, "blueprint path has no resource name"))?
            .to_string();
        let source = format!("nwn://{}", load_context.path());
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await.map_err(|error| {
            blueprint_error(
                load_context,
                format!("failed to read blueprint bytes: {error}"),
            )
        })?;
        let mut resman = self.resources.new_resman();
        let root = read_gff_root_auto(&bytes, self.resources.text_context()).map_err(|error| {
            blueprint_error(
                load_context,
                format!("failed to parse blueprint GFF: {error}"),
            )
        })?;
        let visual = compose_blueprint_visual_from_root(&mut resman, source_kind, &root)
            .map_err(|error| blueprint_error(load_context, error.to_string()))?;
        compile_blueprint(
            NwnBlueprintKind::from(visual.kind),
            source,
            name,
            &visual.models,
            &mut resman,
            load_context,
        )
    }

    fn extensions(&self) -> &[&str] {
        &["utc", "bic", "utd", "utp", "uti", "utw"]
    }
}

/// Builds a thin blueprint world whose children are canonical model-world
/// instances. This is the only blueprint-specific compilation path; all
/// hierarchy, mesh, skinning, effects, and native animation assets are owned
/// by [`NwnModelLoader`].
fn compile_blueprint(
    kind: NwnBlueprintKind,
    source: String,
    name: String,
    roots: &[nwtypes::mdl::NwnComposedScene],
    resman: &mut nwtypes::resman::ResMan,
    load_context: &mut LoadContext<'_>,
) -> Result<NwnBlueprint, NwnBevyError> {
    let mut dependencies = Vec::<UntypedHandle>::new();
    let mut source_models = BTreeMap::<String, Handle<NwnModel>>::new();
    let mut diagnostics = Vec::<NwnDiagnostic>::new();
    let mut world = World::new();
    let root = world
        .spawn((
            NwnBlueprintRef {
                path: source.clone(),
                kind,
            },
            NwnResourceRef::new(source.clone()),
            Name::new(name),
            // Each canonical model world carries the one NWN-to-Bevy basis
            // root. Keeping this composition root identity avoids rotating
            // every model part twice.
            Transform::IDENTITY,
            Visibility::default(),
        ))
        .id();

    for (root_index, composed) in roots.iter().enumerate() {
        let model_path = model_path(&composed.model_name);
        let model_world: Handle<WorldAsset> =
            load_context.load(NwnModelAssetLabel::World.from_asset(model_path.clone()));
        source_models
            .entry(model_path.clone())
            .or_insert_with(|| load_context.load(model_path.clone()));

        // The source model owns all geometry and effect preparation. The
        // flattened metadata here is used only to create appearance records.
        let parts = flatten_composed_roots(std::slice::from_ref(composed))?;
        let overrides = build_material_overrides(
            root_index,
            &parts,
            resman,
            load_context,
            &mut dependencies,
            &mut diagnostics,
            &source,
        )?;
        let part = world
            .spawn((
                WorldAssetRoot(model_world),
                NwnBlueprintPart {
                    source_model: model_path.clone(),
                    overrides,
                },
                NwnResourceRef::new(model_path.clone()),
                Name::new(format!("{} model {root_index}", composed.model_name)),
                Transform::IDENTITY,
                Visibility::Inherited,
            ))
            .id();
        world.entity_mut(root).add_child(part);
    }

    let world_handle = load_context.add_labeled_asset(
        NwnBlueprintAssetLabel::World.to_string(),
        WorldAsset::new(world),
    );
    Ok(NwnBlueprint {
        kind,
        source,
        world: world_handle,
        models: source_models.into_values().collect(),
        dependencies,
        diagnostics,
    })
}

#[allow(clippy::too_many_arguments)]
fn build_material_overrides(
    root_index: usize,
    parts: &[ComposedPart<'_>],
    resman: &mut nwtypes::resman::ResMan,
    load_context: &mut LoadContext<'_>,
    dependencies: &mut Vec<UntypedHandle>,
    diagnostics: &mut Vec<NwnDiagnostic>,
    source: &str,
) -> Result<Vec<NwnBlueprintMaterialOverride>, NwnBevyError> {
    let mut overrides = Vec::new();
    for (part_index, part) in parts.iter().enumerate() {
        if part.appearance.slots.is_empty() && part.appearance.plt_rows.is_empty() {
            if part.hidden_nodes.is_empty() {
                continue;
            }
            overrides.push(NwnBlueprintMaterialOverride {
                part_index:   part.model_part_index,
                materials:    Vec::new(),
                hidden_nodes: part.hidden_nodes.clone(),
            });
            continue;
        }
        let resolved_materials =
            resolve_scene_materials(part.scene, resman, &TextureResolverOptions::default())
                .map_err(|error| {
                    NwnBevyError::new(
                        "resolve blueprint materials",
                        error.to_string(),
                        Some(source.to_string()),
                    )
                })?;
        let mut materials = Vec::with_capacity(part.scene.materials.len());
        for (material_index, source_material) in part.scene.materials.iter().enumerate() {
            let resolved = resolved_materials
                .iter()
                .find(|material| material.material_index == material_index);
            let images = blueprint_image_handles(part, resolved, load_context, dependencies)?;
            let material = material_from_nwn(source_material, resolved, &images, diagnostics);
            let handle = load_context.add_labeled_asset(
                NwnBlueprintAssetLabel::Material {
                    // Labels are local to the blueprint asset, but include
                    // the root and flattened source part to keep every
                    // appearance material deterministic and collision-free.
                    root:     root_index,
                    part:     part_index,
                    material: material_index,
                }
                .to_string(),
                material,
            );
            push_dependency(dependencies, handle.clone().untyped());
            materials.push(Some(handle));
        }
        overrides.push(NwnBlueprintMaterialOverride {
            part_index: part.model_part_index,
            materials,
            hidden_nodes: part.hidden_nodes.clone(),
        });
    }
    Ok(overrides)
}

#[allow(clippy::too_many_arguments)]
fn blueprint_image_handles(
    part: &ComposedPart<'_>,
    material: Option<&ResolvedSceneMaterial>,
    load_context: &mut LoadContext<'_>,
    dependencies: &mut Vec<UntypedHandle>,
) -> Result<BTreeMap<NwnMaterialTextureRole, Handle<Image>>, NwnBevyError> {
    let mut images = BTreeMap::new();
    let Some(material) = material else {
        return Ok(images);
    };
    for slot in &material.slots {
        let Some(resolved) = slot.resolved.as_ref() else {
            continue;
        };
        let handle = if resolved.kind == TextureResourceKind::Plt {
            let path =
                nwn_palette_texture_path(&resolved.resolved.to_file(), &part.appearance.plt_rows)
                    .map_err(|error| {
                    NwnBevyError::new(
                        "identify blueprint PLT",
                        error.to_string(),
                        Some(resolved.resolved.to_string()),
                    )
                })?;
            load_context.load(path)
        } else {
            load_context.load(format!("nwn://global/{}", resolved.resolved.to_file()))
        };
        push_dependency(dependencies, handle.clone().untyped());
        images.insert(slot.role, handle);
    }
    Ok(images)
}

fn model_path(model_name: &str) -> String {
    format!(
        "nwn://global/{}.mdl",
        model_name
            .trim()
            .trim_end_matches(".mdl")
            .to_ascii_lowercase()
    )
}

fn source_kind(extension: &str) -> Option<SourceBlueprintKind> {
    match extension {
        "bic" => Some(SourceBlueprintKind::Bic),
        "utc" => Some(SourceBlueprintKind::Creature),
        "utd" => Some(SourceBlueprintKind::Door),
        "utp" => Some(SourceBlueprintKind::Placeable),
        "uti" => Some(SourceBlueprintKind::Item),
        "utw" => Some(SourceBlueprintKind::Waypoint),
        _ => None,
    }
}

fn blueprint_error(load_context: &LoadContext<'_>, message: impl Into<String>) -> NwnBevyError {
    NwnBevyError::new(
        "load blueprint",
        message,
        Some(load_context.path().to_string()),
    )
}
