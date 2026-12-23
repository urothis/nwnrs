//! Compilation of model resources into dependency-tracked Bevy assets.

use std::collections::BTreeMap;

use bevy::{
    animation::{
        AnimatedBy, AnimationPlayer, AnimationTargetId, graph::AnimationGraphHandle,
        transition::AnimationTransitions,
    },
    asset::{AssetLoader, LoadContext, io::Reader},
    camera::visibility::{DynamicSkinnedMeshBounds, NoFrustumCulling},
    image::Image,
    light::{NotShadowCaster, NotShadowReceiver, PointLight},
    mesh::{
        morph::{MeshMorphWeights, MorphWeights},
        skinning::{SkinnedMesh, SkinnedMeshInverseBindposes},
    },
    pbr::MeshMaterial3d,
    prelude::*,
    reflect::TypePath,
    world_serialization::WorldAsset,
};
use nwtypes::mdl::{
    ModelResourceKind, NwnAppearanceOverrides, NwnComposedScene, NwnMaterialTextureRole,
    NwnPropertyValue, NwnTextureRef, NwnTextureSlot, TextureResolverOptions,
    load_composed_scene_from_primary, parse_scene_resource_auto, resolve_scene_materials,
    resolve_texture_ref,
};

use crate::{
    NwnAnimationAutoPlay, NwnAnimationCatalogHandle, NwnBevyError, NwnCpuSkinning,
    NwnDanglyAnimationChannels, NwnDiagnostic, NwnEmitterAnimationChannels,
    NwnLightAnimationChannels, NwnMaterialAnimationChannels, NwnMaterialInstanceState,
    NwnRenderMaterial,
    asset::{
        NWN_TO_BEVY_BASIS, NwnModel, NwnModelAssetLabel, NwnModelNode, NwnPrimitiveRef,
        NwnResourceRef, nwn_transform,
    },
    asset_source::NwnResourceSnapshot,
    composition::{
        AnimationAssetLabels, ComposedPart, animation_target_path, base_animmesh_pose,
        compile_composed_animations, flatten_composed_roots, prepare_composed_primitives,
        primitive_animation_target_id, push_dependency, scene_has_animmesh_track,
    },
    cpu_skinning::source_from_converted,
    effects::{
        NwnDangly, NwnEmitter, NwnEmitterRenderMode, NwnExplosion, NwnFlareElement, NwnLensFlare,
    },
    material::{material_from_nwn, nwn_shadow_policy},
    morph::set_native_morph_targets,
    runtime::{NwnLight, native_point_light_from_runtime, nwn_light_uses_native_path},
    skinning::prepare_gpu_skinning_plan,
};

/// Bevy loader for `.mdl` resources in the global `nwn://` namespace.
#[derive(Clone, TypePath)]
pub struct NwnModelLoader {
    resources: NwnResourceSnapshot,
}

impl FromWorld for NwnModelLoader {
    fn from_world(world: &mut World) -> Self {
        Self {
            resources: world.resource::<NwnResourceSnapshot>().clone(),
        }
    }
}

impl AssetLoader for NwnModelLoader {
    type Asset = NwnModel;
    type Error = NwnBevyError;
    type Settings = ();

    async fn load(
        &self,
        reader: &mut dyn Reader,
        _settings: &Self::Settings,
        load_context: &mut LoadContext<'_>,
    ) -> Result<Self::Asset, Self::Error> {
        let source = canonical_source(load_context);
        let model_name = load_context
            .path()
            .path()
            .file_stem()
            .and_then(|value| value.to_str())
            .ok_or_else(|| model_error(load_context, "model path has no UTF-8 resource name"))?
            .to_string();
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await.map_err(|error| {
            model_error(load_context, format!("failed to read model bytes: {error}"))
        })?;
        let mut resman = self.resources.new_resman();
        let primary_scene = parse_scene_resource_auto(
            ModelResourceKind::Model,
            &model_name,
            &bytes,
            self.resources.text_context(),
        )
        .map_err(|error| model_error(load_context, error.to_string()))?;
        let composed = load_composed_scene_from_primary(
            &mut resman,
            &model_name,
            primary_scene,
            &NwnAppearanceOverrides::default(),
        )
        .map_err(|error| model_error(load_context, error.to_string()))?;
        compile_model(source, &composed, &mut resman, load_context)
    }

    fn extensions(&self) -> &[&str] {
        &["mdl"]
    }
}

fn compile_model(
    source: String,
    composed: &NwnComposedScene,
    resman: &mut nwtypes::resman::ResMan,
    load_context: &mut LoadContext<'_>,
) -> Result<NwnModel, NwnBevyError> {
    let parts = flatten_composed_roots(std::slice::from_ref(composed))?;
    let mut diagnostics = Vec::new();
    let animation_names = collect_animation_names(&parts);
    let (mut prepared_primitives, preparation_diagnostics) =
        prepare_composed_primitives(&source, &parts, &animation_names)?;
    diagnostics.extend(preparation_diagnostics);
    let morph_plans = prepared_primitives
        .iter()
        .map(|(&key, prepared)| (key, &prepared.morph))
        .collect::<BTreeMap<_, _>>();
    let animation_catalog = compile_composed_animations(
        &composed.model_name,
        &parts,
        &morph_plans,
        &AnimationAssetLabels {
            graph:   NwnModelAssetLabel::AnimationGraph.to_string(),
            catalog: NwnModelAssetLabel::AnimationCatalog.to_string(),
            clip:    model_animation_label,
        },
        load_context,
    )?;
    let mut dependencies = Vec::new();

    let mut world = World::new();
    let root = world
        .spawn((
            NwnResourceRef::new(source.clone()),
            Name::new(composed.model_name.clone()),
            Transform::from_rotation(NWN_TO_BEVY_BASIS),
            Visibility::default(),
        ))
        .id();

    if let Some(catalog_handle) = &animation_catalog {
        let mut player = AnimationPlayer::default();
        // The initial clip is selected after instantiation by applications or
        // example support. The complete native player state belongs in the
        // prefab so each clone is independent.
        player.stop_all();
        world.entity_mut(root).insert((
            AnimationGraphHandle(
                load_context.get_label_handle(NwnModelAssetLabel::AnimationGraph.to_string()),
            ),
            NwnAnimationCatalogHandle(catalog_handle.clone()),
            AnimationTransitions::new(),
            player,
            NwnAnimationAutoPlay::default(),
        ));
    }

    let mut part_nodes: Vec<BTreeMap<usize, Entity>> = Vec::with_capacity(parts.len());
    let mut pending_skins = Vec::new();
    for (part_index, part) in parts.iter().enumerate() {
        let part_root = match (part.parent_part, part.attachment_target.as_deref()) {
            (None, _) => root,
            (Some(parent_part), Some(target)) => {
                find_named_node(&parts, &part_nodes, parent_part, target).ok_or_else(|| {
                    NwnBevyError::new(
                        "compose model attachment",
                        format!(
                            "model {:?} cannot find parent part {parent_part} node {target:?}",
                            part.model_name
                        ),
                        Some(source.clone()),
                    )
                })?
            }
            (Some(parent_part), None) => {
                return Err(NwnBevyError::new(
                    "compose model attachment",
                    format!("part {part_index} has parent {parent_part} but no attachment target"),
                    Some(source.clone()),
                ));
            }
        };
        let resolved_materials =
            resolve_scene_materials(part.scene, resman, &TextureResolverOptions::default())
                .map_err(|error| {
                    NwnBevyError::new(
                        "resolve model materials",
                        error.to_string(),
                        Some(source.clone()),
                    )
                })?;
        let mut materials = Vec::with_capacity(part.scene.materials.len());
        let mut shadow_policies = Vec::with_capacity(part.scene.materials.len());
        for (material_index, source_material) in part.scene.materials.iter().enumerate() {
            let resolved = resolved_materials
                .iter()
                .find(|material| material.material_index == material_index);
            let image_handles = resolved
                .map(|material| image_handles(material, load_context))
                .unwrap_or_default();
            for handle in image_handles.values() {
                push_dependency(&mut dependencies, handle.clone().untyped());
            }
            let material =
                material_from_nwn(source_material, resolved, &image_handles, &mut diagnostics);
            shadow_policies.push(nwn_shadow_policy(source_material, resolved));
            let handle = load_context.add_labeled_asset(
                NwnModelAssetLabel::Material {
                    part:     part_index,
                    material: material_index,
                }
                .to_string(),
                material,
            );
            push_dependency(&mut dependencies, handle.clone().untyped());
            materials.push(handle);
        }

        let mut nodes = BTreeMap::new();
        for (node_index, node) in part.scene.nodes.iter().enumerate() {
            let animation_path =
                animation_target_path(&composed.model_name, part_index, part.scene, node_index)?;
            let mut entity = world.spawn((
                NwnModelNode {
                    name: node.name.clone(),
                    animation_path: animation_path.join("/"),
                    node_index,
                    part_index,
                },
                nwn_transform(&node.local_transform),
                Visibility::default(),
                Name::new(node.name.clone()),
            ));

            // Keep authored NWN node payloads attached to the node that owns
            // them.  The model asset is a reusable prefab: these components
            // are cloned per WorldAssetRoot instance, while their source mesh,
            // images, and material handles remain shared.
            if let Some(light) = node.light.as_ref() {
                let runtime_light = runtime_light_from_nwn(node, light);
                let native_light = native_point_light_from_nwn(node, light);
                entity.insert(runtime_light);
                if let Some(native_light) = native_light {
                    entity.insert(native_light);
                }
                if let Some((flare, texture_handles)) =
                    lens_flare_from_nwn_with_assets(light, resman, load_context, &mut dependencies)
                {
                    entity.insert((flare, texture_handles));
                }
                if animation_catalog.is_some() {
                    entity.insert(light_animation_channels(node, light));
                }
            }
            if let Some(emitter) = node.emitter.as_ref() {
                let mut emitter_runtime =
                    emitter_from_nwn(emitter, stable_effect_seed(&source, part_index, node_index));
                if let Some(texture) = resolve_effect_texture(
                    property_text(&emitter.properties, "texture"),
                    resman,
                    load_context,
                ) {
                    push_dependency(&mut dependencies, texture.clone().untyped());
                    emitter_runtime.texture = Some(texture);
                }
                let explosion = emitter_runtime.render_mode == NwnEmitterRenderMode::Explosion;
                entity.insert(emitter_runtime);
                if explosion {
                    let mut runtime = NwnExplosion::new();
                    if let Some(chunk_model) = property_text(&emitter.properties, "chunkname") {
                        let path = model_world_path(chunk_model);
                        let handle: Handle<WorldAsset> =
                            load_context.load(NwnModelAssetLabel::World.from_asset(path));
                        push_dependency(&mut dependencies, handle.clone().untyped());
                        runtime.chunk_model = Some(handle);
                    }
                    entity.insert(runtime);
                }
                if animation_catalog.is_some() {
                    entity.insert(emitter_animation_channels(emitter));
                }
            }
            if let Some(dangly) = node.dangly.as_ref() {
                let source_mesh = node
                    .mesh
                    .and_then(|mesh_index| part.scene.meshes.get(mesh_index));
                entity.insert(dangly_from_nwn(dangly, source_mesh));
                if animation_catalog.is_some() {
                    entity.insert(dangly_animation_channels(dangly));
                }
            }
            if animation_catalog.is_some() {
                entity.insert((
                    AnimationTargetId::from_iter(animation_path.iter()),
                    AnimatedBy(root),
                ));
            }
            let entity = entity.id();
            nodes.insert(node_index, entity);
        }

        for (node_index, node) in part.scene.nodes.iter().enumerate() {
            let Some(&node_entity) = nodes.get(&node_index) else {
                continue;
            };
            let parent = node
                .parent
                .and_then(|index| nodes.get(&index).copied())
                .unwrap_or(part_root);
            world.entity_mut(parent).add_child(node_entity);

            let Some(mesh_index) = node.mesh else {
                continue;
            };
            let Some(source_mesh) = part.scene.meshes.get(mesh_index) else {
                continue;
            };
            let hidden = part
                .hidden_nodes
                .iter()
                .any(|name| name.eq_ignore_ascii_case(&node.name));
            for (primitive_index, primitive) in source_mesh.primitives.iter().enumerate() {
                let prepared = prepared_primitives
                    .remove(&(part_index, node_index, mesh_index, primitive_index))
                    .ok_or_else(|| {
                        NwnBevyError::new(
                            "prepare model primitive",
                            "primitive was not present in the preparation map",
                            Some(source.clone()),
                        )
                    })?;
                let morph_plan = prepared.morph;
                let has_gpu_animmesh_fallback = morph_plan.has_gpu_fallbacks();
                let converted = prepared.converted;
                let has_skinning = converted.has_skinning;
                let cpu_source = has_skinning.then(|| source_from_converted(&converted, primitive));
                let mut mesh = converted.mesh;
                set_native_morph_targets(&mut mesh, &morph_plan).map_err(|error| {
                    NwnBevyError::new(
                        "prepare native morph targets",
                        format!(
                            "part {part_index} node {node_index} mesh {mesh_index} primitive \
                             {primitive_index}: {error}"
                        ),
                        Some(source.clone()),
                    )
                })?;
                if has_skinning {
                    mesh.generate_skinned_mesh_bounds().map_err(|error| {
                        NwnBevyError::new(
                            "prepare skin bounds",
                            error.to_string(),
                            Some(source.clone()),
                        )
                    })?;
                }
                let mesh_handle = load_context.add_labeled_asset(
                    NwnModelAssetLabel::Mesh {
                        part:      part_index,
                        node:      node_index,
                        mesh:      mesh_index,
                        primitive: primitive_index,
                    }
                    .to_string(),
                    mesh,
                );
                push_dependency(&mut dependencies, mesh_handle.clone().untyped());
                let material_index = primitive.material.unwrap_or(0);
                let material = materials.get(material_index).cloned().unwrap_or_default();
                let shadow_policy = shadow_policies
                    .get(material_index)
                    .copied()
                    .unwrap_or((false, false));
                let source_material = part.scene.materials.get(material_index);
                let visible = !hidden
                    && source_material.is_none_or(|material| {
                        material.render_enabled && material.helper_bitmap.is_none()
                    });
                let mut primitive_entity = world.spawn((
                    Mesh3d(mesh_handle.clone()),
                    MeshMaterial3d::<NwnRenderMaterial>(material),
                    NwnMaterialInstanceState::new(
                        Vec3::from_array(node.color.unwrap_or([1.0; 3])),
                        node.alpha.unwrap_or(1.0)
                            * source_material.map_or(1.0, |material| material.alpha),
                        Vec3::from_array(
                            source_material.map_or([0.0; 3], |material| material.self_illum_color),
                        ),
                        node.radius.unwrap_or(0.0),
                    )
                    .with_dynamic_recipient(
                        has_skinning
                            || morph_plan.has_targets()
                            || scene_has_animmesh_track(part.scene, node_index),
                    ),
                    NwnPrimitiveRef {
                        source_node: node_index,
                        mesh_index,
                        primitive_index,
                        material_index,
                        part_index,
                    },
                    Transform::IDENTITY,
                    if visible {
                        Visibility::Inherited
                    } else {
                        Visibility::Hidden
                    },
                    Name::new(format!("{} primitive {primitive_index}", node.name)),
                ));
                if !shadow_policy.0 {
                    primitive_entity.insert(NotShadowCaster);
                }
                if !shadow_policy.1 {
                    primitive_entity.insert(NotShadowReceiver);
                }
                if has_gpu_animmesh_fallback {
                    // The exceptional vertex-storage path is evaluated only
                    // in the forward shader. Conservative culling and shadow
                    // opt-out avoid stale native bounds/prepass geometry.
                    primitive_entity.insert((NoFrustumCulling, NotShadowCaster, NotShadowReceiver));
                }
                if morph_plan.has_targets() {
                    let weights = MorphWeights::new(
                        vec![0.0; morph_plan.target_count()],
                        Some(mesh_handle.clone()),
                    )
                    .map_err(|error| {
                        NwnBevyError::new(
                            "prepare native morph weights",
                            error.to_string(),
                            Some(source.clone()),
                        )
                    })?;
                    primitive_entity.insert(weights);
                }
                if animation_catalog.is_some() {
                    let base_material = source_material;
                    let node_color = node.color.unwrap_or([1.0; 3]);
                    let alpha = node.alpha.unwrap_or(1.0)
                        * base_material.map_or(1.0, |material| material.alpha);
                    let self_illumination =
                        base_material.map_or([0.0; 3], |material| material.self_illum_color);
                    primitive_entity.insert((
                        primitive_animation_target_id(
                            &composed.model_name,
                            part_index,
                            part.scene,
                            node_index,
                            mesh_index,
                            primitive_index,
                        )?,
                        AnimatedBy(root),
                        NwnMaterialAnimationChannels {
                            color: Vec3::from_array(node_color),
                            alpha,
                            self_illumination: Vec3::from_array(self_illumination),
                            light_multiplier: 1.0,
                            radius: node.radius.unwrap_or(0.0),
                        },
                    ));

                    // Animmesh pose is evaluated by Bevy's animation graph.
                    // It is deliberately kept as instance-local component
                    // data; a renderer can consume it as morph/GPU pose data
                    // without mutating the shared Mesh asset.
                    if has_gpu_animmesh_fallback {
                        primitive_entity.insert(base_animmesh_pose(primitive));
                    }
                }
                let primitive_entity = primitive_entity.id();
                if morph_plan.has_targets() {
                    // MorphWeights is animated by the graph, while this
                    // render-facing component points the primitive at its own
                    // instance-local weights without allocating a second
                    // weights vector or mutating the shared mesh asset.
                    world
                        .entity_mut(primitive_entity)
                        .insert(MeshMorphWeights::Reference(primitive_entity));
                }
                world.entity_mut(node_entity).add_child(primitive_entity);
                if let Some(cpu_source) = cpu_source {
                    pending_skins.push((
                        primitive_entity,
                        part_index,
                        node_index,
                        mesh_index,
                        primitive_index,
                        cpu_source,
                    ));
                }
            }
        }
        part_nodes.push(nodes);
    }

    for (entity, part_index, node_index, mesh_index, primitive_index, cpu_source) in pending_skins {
        let part = parts.get(part_index).ok_or_else(|| {
            NwnBevyError::new(
                "prepare skin",
                "missing composed part",
                Some(source.clone()),
            )
        })?;
        let mesh = part.scene.meshes.get(mesh_index).ok_or_else(|| {
            NwnBevyError::new("prepare skin", "missing source mesh", Some(source.clone()))
        })?;
        let primitive = mesh.primitives.get(primitive_index).ok_or_else(|| {
            NwnBevyError::new(
                "prepare skin",
                "missing source primitive",
                Some(source.clone()),
            )
        })?;
        let Some(nodes) = part_nodes.get(part_index) else {
            continue;
        };
        match prepare_gpu_skinning_plan(part.scene, mesh, primitive, nodes) {
            Ok(plan) => {
                let inverse_bindposes = load_context.add_labeled_asset(
                    NwnModelAssetLabel::InverseBindposes {
                        part:      part_index,
                        node:      node_index,
                        mesh:      mesh_index,
                        primitive: primitive_index,
                    }
                    .to_string(),
                    SkinnedMeshInverseBindposes::from(plan.inverse_bindposes),
                );
                push_dependency(&mut dependencies, inverse_bindposes.clone().untyped());
                world.entity_mut(entity).insert((
                    SkinnedMesh {
                        inverse_bindposes,
                        joints: plan.joints.entities,
                    },
                    DynamicSkinnedMeshBounds,
                ));
            }
            Err(reason) => {
                world.entity_mut(entity).insert(NwnCpuSkinning::from_source(
                    part.scene,
                    mesh,
                    &cpu_source,
                    nodes,
                ));
                diagnostics.push(NwnDiagnostic::warning(
                    "skinning.cpu_fallback",
                    format!(
                        "part {part_index} mesh {mesh_index} primitive {primitive_index}: {reason}"
                    ),
                    Some(source.clone()),
                ));
            }
        }
    }

    let world_handle = load_context.add_labeled_asset(
        NwnModelAssetLabel::World.to_string(),
        WorldAsset::new(world),
    );
    Ok(NwnModel {
        source,
        world: world_handle,
        animations: animation_catalog,
        dependencies,
        diagnostics,
    })
}

pub(crate) fn light_animation_channels(
    node: &nwtypes::mdl::NwnSceneNode,
    light: &nwtypes::mdl::NwnLight,
) -> NwnLightAnimationChannels {
    NwnLightAnimationChannels {
        color:                 Vec3::from_array(node.color.unwrap_or([1.0; 3])),
        radius:                node.radius.unwrap_or(0.0),
        multiplier:            light.multiplier,
        shadow_radius:         light.shadow_radius,
        vertical_displacement: light.vertical_displacement,
    }
}

pub(crate) fn emitter_animation_channels(
    emitter: &nwtypes::mdl::NwnEmitter,
) -> NwnEmitterAnimationChannels {
    NwnEmitterAnimationChannels {
        x_size:          property_scalar(&emitter.properties, "xsize", emitter.x_size),
        y_size:          property_scalar(&emitter.properties, "ysize", emitter.y_size),
        birthrate:       property_scalar(&emitter.properties, "birthrate", 0.0),
        lifetime:        property_scalar(&emitter.properties, "lifeexp", 1.0),
        velocity:        property_scalar(&emitter.properties, "velocity", 1.0),
        random_velocity: property_scalar(&emitter.properties, "randvel", 0.0),
        spread:          property_scalar(&emitter.properties, "spread", 0.0),
        gravity:         property_scalar(&emitter.properties, "grav", 0.0),
        drag:            property_scalar(&emitter.properties, "drag", 0.0),
        size_start:      property_scalar(&emitter.properties, "sizestart", 1.0),
        size_end:        property_scalar(&emitter.properties, "sizeend", 1.0),
        alpha_start:     property_scalar(&emitter.properties, "alphastart", 1.0),
        alpha_end:       property_scalar(&emitter.properties, "alphaend", 1.0),
        color_start:     Vec3::from_array(property_vec3(
            &emitter.properties,
            "colorstart",
            [1.0; 3],
        )),
        color_end:       Vec3::from_array(property_vec3(&emitter.properties, "colorend", [1.0; 3])),
        detonate:        property_scalar(&emitter.properties, "detonate", 0.0),
    }
}

pub(crate) fn dangly_animation_channels(
    dangly: &nwtypes::mdl::NwnDangly,
) -> NwnDanglyAnimationChannels {
    NwnDanglyAnimationChannels {
        displacement: dangly.displacement,
        tightness:    dangly.tightness,
        period:       dangly.period,
    }
}

pub(crate) fn runtime_light_from_nwn(
    node: &nwtypes::mdl::NwnSceneNode,
    light: &nwtypes::mdl::NwnLight,
) -> NwnLight {
    let color = node.color.unwrap_or([1.0; 3]);
    NwnLight {
        color,
        multiplier: light.multiplier,
        radius: node.radius.unwrap_or(0.0),
        ambient_only: light.ambient_only != 0,
        dynamic: light.is_dynamic != 0,
        affect_dynamic: light.affect_dynamic != 0,
        negative: light.negative_light != 0,
        priority: light.light_priority,
        shadow_radius: light.shadow_radius,
    }
}

pub(crate) fn native_point_light_from_nwn(
    node: &nwtypes::mdl::NwnSceneNode,
    light: &nwtypes::mdl::NwnLight,
) -> Option<PointLight> {
    let runtime_light = runtime_light_from_nwn(node, light);
    if !nwn_light_uses_native_path(&runtime_light) {
        return None;
    }
    Some(native_point_light_from_runtime(&runtime_light))
}

pub(crate) fn lens_flare_from_nwn(light: &nwtypes::mdl::NwnLight) -> Option<NwnLensFlare> {
    let mut elements = Vec::new();
    for (index, texture) in light.flare_textures.iter().enumerate() {
        if texture.trim().is_empty() {
            continue;
        }
        elements.push(NwnFlareElement {
            texture:     texture.clone(),
            size:        light.flare_sizes.get(index).copied().unwrap_or(1.0),
            position:    light.flare_positions.get(index).copied().unwrap_or(0.0),
            color_shift: light
                .flare_color_shifts
                .get(index)
                .copied()
                .unwrap_or([1.0; 3]),
        });
    }
    if elements.is_empty() {
        None
    } else {
        Some(NwnLensFlare::new(light.flare_radius, elements))
    }
}

/// Builds flare metadata and resolves each authored image through the
/// canonical NWN texture resolver. The resolved handles are retained on the
/// immutable world asset and copied by [`WorldAssetRoot`] instancing.
pub(crate) fn lens_flare_from_nwn_with_assets(
    light: &nwtypes::mdl::NwnLight,
    resman: &mut nwtypes::resman::ResMan,
    load_context: &mut LoadContext<'_>,
    dependencies: &mut Vec<bevy::asset::UntypedHandle>,
) -> Option<(NwnLensFlare, crate::effects::NwnLensFlareTextureHandles)> {
    let mut flare = lens_flare_from_nwn(light)?;
    let mut texture_handles = Vec::with_capacity(flare.elements.len());
    for element in &mut flare.elements {
        if let Some(handle) =
            resolve_effect_texture(Some(element.texture.as_str()), resman, load_context)
        {
            push_dependency(dependencies, handle.clone().untyped());
            texture_handles.push(Some(handle));
        } else {
            texture_handles.push(None);
        }
    }
    Some((
        flare,
        crate::effects::NwnLensFlareTextureHandles {
            handles: texture_handles,
        },
    ))
}

/// Resolves a node effect image using the same canonical `nwn://global` image
/// path used by model materials.
pub(crate) fn resolve_effect_texture(
    name: Option<&str>,
    resman: &mut nwtypes::resman::ResMan,
    load_context: &mut LoadContext<'_>,
) -> Option<Handle<Image>> {
    let name = name?.trim();
    if name.is_empty() || name.eq_ignore_ascii_case("null") {
        return None;
    }
    let texture = NwnTextureRef {
        slot: NwnTextureSlot::Bitmap,
        name: name.to_string(),
    };
    let resolved =
        resolve_texture_ref(&texture, resman, &TextureResolverOptions::default()).ok()?;
    Some(load_context.load(format!("nwn://global/{}", resolved.resolved.to_file())))
}

fn model_world_path(name: &str) -> String {
    format!(
        "nwn://global/{}.mdl",
        name.trim().trim_end_matches(".mdl").to_ascii_lowercase()
    )
}

pub(crate) fn emitter_from_nwn(emitter: &nwtypes::mdl::NwnEmitter, seed: u64) -> NwnEmitter {
    let channels = emitter_animation_channels(emitter);
    let render = property_text(&emitter.properties, "render");
    let update = property_text(&emitter.properties, "update");
    let render_mode = if render.is_some_and(|value| value.eq_ignore_ascii_case("linked")) {
        NwnEmitterRenderMode::Linked
    } else if render.is_some_and(|value| value.eq_ignore_ascii_case("explosion"))
        || update.is_some_and(|value| value.eq_ignore_ascii_case("explosion"))
    {
        NwnEmitterRenderMode::Explosion
    } else if render.is_some_and(|value| value.eq_ignore_ascii_case("worldz")) {
        NwnEmitterRenderMode::WorldZ
    } else {
        NwnEmitterRenderMode::Billboard
    };
    let mut result = NwnEmitter::new(seed);
    result.x_size = channels.x_size;
    result.y_size = channels.y_size;
    result.birthrate = channels.birthrate.max(0.0);
    result.lifetime = channels.lifetime.max(0.0);
    result.velocity = [0.0, 0.0, channels.velocity];
    result.random_velocity = [channels.random_velocity; 3];
    result.spread = channels.spread;
    result.gravity = [0.0, 0.0, channels.gravity];
    result.drag = channels.drag.max(0.0);
    result.size = channels.size_start;
    result.end_size = channels.size_end;
    result.color = [
        channels.color_start.x,
        channels.color_start.y,
        channels.color_start.z,
        channels.alpha_start.clamp(0.0, 1.0),
    ];
    result.end_color = [
        channels.color_end.x,
        channels.color_end.y,
        channels.color_end.z,
        channels.alpha_end.clamp(0.0, 1.0),
    ];
    result.render_mode = render_mode;
    result.additive = property_text(&emitter.properties, "blend").is_some_and(|value| {
        value.eq_ignore_ascii_case("lighten") || value.eq_ignore_ascii_case("additive")
    });
    result
}

pub(crate) fn dangly_from_nwn(
    dangly: &nwtypes::mdl::NwnDangly,
    mesh: Option<&nwtypes::mdl::NwnMesh>,
) -> NwnDangly {
    let mut result = NwnDangly {
        displacement: dangly.displacement,
        tightness: dangly.tightness,
        period: dangly.period,
        ..NwnDangly::default()
    };
    if let Some(primitive) = mesh.and_then(|mesh| mesh.primitives.first()) {
        let constraints = primitive.constraint_rows.first();
        for (index, position) in primitive.positions.iter().copied().enumerate() {
            let constraint = constraints
                .and_then(|constraints| constraints.get(index).copied())
                .unwrap_or(1.0);
            result.add_vertex(position, constraint);
        }
    }
    result
}

fn property_scalar(
    properties: &[nwtypes::mdl::NwnEmitterProperty],
    name: &str,
    fallback: f32,
) -> f32 {
    properties
        .iter()
        .find(|property| property.name.eq_ignore_ascii_case(name))
        .and_then(|property| property.values.first())
        .and_then(property_value_scalar)
        .filter(|value| value.is_finite())
        .unwrap_or(fallback)
}

fn property_vec3(
    properties: &[nwtypes::mdl::NwnEmitterProperty],
    name: &str,
    fallback: [f32; 3],
) -> [f32; 3] {
    let Some(property) = properties
        .iter()
        .find(|property| property.name.eq_ignore_ascii_case(name))
    else {
        return fallback;
    };
    let mut values = property.values.iter().filter_map(property_value_scalar);
    let Some(x) = values.next() else {
        return fallback;
    };
    let Some(y) = values.next() else {
        return fallback;
    };
    let Some(z) = values.next() else {
        return fallback;
    };
    if x.is_finite() && y.is_finite() && z.is_finite() {
        [x, y, z]
    } else {
        fallback
    }
}

fn property_text<'a>(
    properties: &'a [nwtypes::mdl::NwnEmitterProperty],
    name: &str,
) -> Option<&'a str> {
    properties
        .iter()
        .find(|property| property.name.eq_ignore_ascii_case(name))
        .and_then(|property| property.values.first())
        .and_then(|value| match value {
            NwnPropertyValue::Text(value) => Some(value.as_str()),
            _ => None,
        })
}

fn property_value_scalar(value: &NwnPropertyValue) -> Option<f32> {
    match value {
        NwnPropertyValue::Float(value) => Some(*value),
        NwnPropertyValue::Int(value) => Some(*value as f32),
        NwnPropertyValue::Bool(value) => Some(if *value { 1.0 } else { 0.0 }),
        NwnPropertyValue::Text(_) => None,
    }
}

pub(crate) fn stable_effect_seed(source: &str, part_index: usize, node_index: usize) -> u64 {
    let mut hash = 0xcbf29ce484222325_u64;
    for byte in source
        .bytes()
        .chain(part_index.to_le_bytes())
        .chain(node_index.to_le_bytes())
    {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn image_handles(
    material: &nwtypes::mdl::ResolvedSceneMaterial,
    load_context: &mut LoadContext<'_>,
) -> BTreeMap<NwnMaterialTextureRole, Handle<Image>> {
    material
        .slots
        .iter()
        .filter_map(|slot| {
            let resolved = slot.resolved.as_ref()?;
            let path = format!("nwn://global/{}", resolved.resolved.to_file());
            Some((slot.role, load_context.load(path)))
        })
        .collect()
}

fn find_named_node(
    parts: &[ComposedPart<'_>],
    part_nodes: &[BTreeMap<usize, Entity>],
    part_index: usize,
    name: &str,
) -> Option<Entity> {
    let part = parts.get(part_index)?;
    let node_index = part
        .scene
        .nodes
        .iter()
        .position(|node| node.name.eq_ignore_ascii_case(name))?;
    part_nodes.get(part_index)?.get(&node_index).copied()
}

fn canonical_source(load_context: &LoadContext<'_>) -> String {
    format!("nwn://{}", load_context.path())
}

fn model_animation_label(index: usize) -> String {
    NwnModelAssetLabel::AnimationClip(index).to_string()
}

fn collect_animation_names(parts: &[ComposedPart<'_>]) -> Vec<String> {
    let mut names = Vec::new();
    for animation in parts.iter().flat_map(|part| &part.scene.animations) {
        if !names
            .iter()
            .any(|name: &String| name.eq_ignore_ascii_case(&animation.name))
        {
            names.push(animation.name.clone());
        }
    }
    names
}

fn model_error(load_context: &LoadContext<'_>, message: impl Into<String>) -> NwnBevyError {
    NwnBevyError::new("load model", message, Some(load_context.path().to_string()))
}
