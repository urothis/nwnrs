//! Shared compilation helpers for composed NWN model hierarchies.

use std::collections::{BTreeMap, BTreeSet};

use bevy::{
    animation::{
        AnimationClip, AnimationTargetId, animated_field, animation_curves::AnimatableCurve,
        graph::AnimationGraph,
    },
    asset::{Handle, LoadContext, UntypedHandle},
    prelude::*,
};
use nwtypes::mdl::{
    NwnAppearanceOverrides, NwnComposedScene, NwnEmitterController, NwnPropertyValue, NwnScene,
};

use crate::{
    NwnAnimMeshFace, NwnAnimMeshPose, NwnAnimationCatalog, NwnAnimationClipInfo, NwnAnimationEvent,
    NwnBevyError, NwnDanglyAnimationChannels, NwnDiagnostic, NwnEmitterAnimationChannels,
    NwnLightAnimationChannels, NwnMaterialAnimationChannels,
    geometry::{ConvertedPrimitive, convert_primitive},
    morph::NwnMorphPlan,
};

/// Stable key identifying one primitive in a composed model topology.
pub(crate) type PrimitiveKey = (usize, usize, usize, usize);

/// Flattened member of an NWN composed-model tree.
pub(crate) struct ComposedPart<'a> {
    pub(crate) model_name:        String,
    /// Depth-first part index inside the source model asset.
    ///
    /// A blueprint can flatten several model roots into one world, so the
    /// flattened `part_index` is not necessarily the index used by the
    /// corresponding reusable `NwnModel` labels. Keeping the source-local
    /// index here lets blueprint worlds reference those labels without
    /// converting or duplicating the source mesh assets.
    pub(crate) model_part_index:  usize,
    pub(crate) scene:             &'a NwnScene,
    pub(crate) parent_part:       Option<usize>,
    pub(crate) attachment_target: Option<String>,
    pub(crate) hidden_nodes:      Vec<String>,
    pub(crate) appearance:        NwnAppearanceOverrides,
}

/// Geometry and morph metadata prepared once for one canonical model topology.
///
/// Blueprint assets intentionally do not call this helper. They reference the
/// model's labeled meshes and native animation graph instead, so this data is
/// produced only by the canonical model loader and never rebuilt for an
/// appearance-only composition.
pub(crate) struct PreparedPrimitive {
    pub(crate) converted: ConvertedPrimitive,
    pub(crate) morph:     NwnMorphPlan,
}

/// Tracks each handle once. Several primitives can share an image, mesh or
/// inverse bind pose, so recording every occurrence would repeat dependency
/// lookups.
pub(crate) fn push_dependency(dependencies: &mut Vec<UntypedHandle>, handle: UntypedHandle) {
    if !dependencies.iter().any(|existing| existing == &handle) {
        dependencies.push(handle);
    }
}

/// Converts every primitive in a composed topology and builds its native
/// animmesh plan from the same expanded source-index mapping.
pub(crate) fn prepare_composed_primitives(
    source: &str,
    parts: &[ComposedPart<'_>],
    animation_names: &[String],
) -> Result<
    (
        BTreeMap<PrimitiveKey, PreparedPrimitive>,
        Vec<NwnDiagnostic>,
    ),
    NwnBevyError,
> {
    let mut diagnostics = Vec::new();
    let mut prepared = BTreeMap::<PrimitiveKey, PreparedPrimitive>::new();
    for (part_index, part) in parts.iter().enumerate() {
        for (node_index, node) in part.scene.nodes.iter().enumerate() {
            let Some(mesh_index) = node.mesh else {
                continue;
            };
            let Some(mesh) = part.scene.meshes.get(mesh_index) else {
                continue;
            };
            for (primitive_index, primitive) in mesh.primitives.iter().enumerate() {
                let converted = convert_primitive(primitive).map_err(|error| {
                    NwnBevyError::new(
                        "prepare model primitive",
                        format!(
                            "part {part_index} node {node_index} mesh {mesh_index} primitive \
                             {primitive_index}: {error}"
                        ),
                        Some(source.to_string()),
                    )
                })?;
                let clip_sources = animation_names
                    .iter()
                    .map(|name| {
                        let selected = part.scene.animation(name);
                        let track = selected.and_then(|animation| {
                            animation.node_tracks.iter().find(|track| {
                                track.target_node == Some(node_index)
                                    || (track.target_node.is_none()
                                        && node.name.eq_ignore_ascii_case(&track.target_name))
                            })
                        });
                        (
                            name.as_str(),
                            selected.map_or(f32::EPSILON, |animation| animation.length),
                            track.and_then(|track| track.animmesh.as_ref()),
                        )
                    })
                    .collect::<Vec<_>>();
                let morph = crate::morph::build_morph_plan(primitive, &converted, &clip_sources);
                for (animation, reason) in &morph.fallbacks {
                    diagnostics.push(NwnDiagnostic::warning(
                        "animmesh.native_morph_fallback",
                        format!(
                            "part {part_index} node {node_index} mesh {mesh_index} primitive \
                             {primitive_index}, animation {animation:?}: {reason}"
                        ),
                        Some(source.to_string()),
                    ));
                }
                prepared.insert(
                    (part_index, node_index, mesh_index, primitive_index),
                    PreparedPrimitive {
                        converted,
                        morph,
                    },
                );
            }
        }
    }
    Ok((prepared, diagnostics))
}

/// Deterministically flattens one or more composed roots, preserving attachment
/// ancestry.
pub(crate) fn flatten_composed_roots<'a>(
    roots: &'a [NwnComposedScene],
) -> Result<Vec<ComposedPart<'a>>, NwnBevyError> {
    let mut parts = Vec::new();
    for root in roots {
        flatten_composed(root, None, None, 0, 0, &mut parts)?;
    }
    Ok(parts)
}

fn flatten_composed<'a>(
    composed: &'a NwnComposedScene,
    parent_part: Option<usize>,
    attachment_target: Option<String>,
    depth: usize,
    model_part_index: usize,
    parts: &mut Vec<ComposedPart<'a>>,
) -> Result<usize, NwnBevyError> {
    if depth > 256 {
        return Err(NwnBevyError::new(
            "flatten composed model",
            format!(
                "attachment hierarchy beneath model {:?} exceeds 256 levels",
                composed.model_name
            ),
            Some(composed.model_name.clone()),
        ));
    }
    let index = parts.len();
    parts.push(ComposedPart {
        model_name: composed.model_name.clone(),
        model_part_index,
        scene: &composed.scene,
        parent_part,
        attachment_target,
        hidden_nodes: composed.hidden_geometry_nodes.clone(),
        appearance: composed.appearance_overrides.clone(),
    });
    let mut next_model_part_index = model_part_index.saturating_add(1);
    for attachment in &composed.attachments {
        next_model_part_index = flatten_composed(
            &attachment.scene,
            Some(index),
            Some(attachment.target_node_name.clone()),
            depth + 1,
            next_model_part_index,
            parts,
        )?;
    }
    Ok(next_model_part_index)
}

/// Deterministic labels used by the shared graph compiler.
pub(crate) struct AnimationAssetLabels {
    pub(crate) graph:   String,
    pub(crate) catalog: String,
    pub(crate) clip:    fn(usize) -> String,
}

/// Compiles the transform/event portion of a composed topology into one native
/// Bevy graph.
pub(crate) fn compile_composed_animations(
    namespace: &str,
    parts: &[ComposedPart<'_>],
    morph_plans: &BTreeMap<PrimitiveKey, &NwnMorphPlan>,
    labels: &AnimationAssetLabels,
    load_context: &mut LoadContext<'_>,
) -> Result<Option<Handle<NwnAnimationCatalog>>, NwnBevyError> {
    validate_animation_targets(namespace, parts)?;
    let mut names = Vec::<String>::new();
    for animation in parts.iter().flat_map(|part| &part.scene.animations) {
        if !names
            .iter()
            .any(|name| name.eq_ignore_ascii_case(&animation.name))
        {
            names.push(animation.name.clone());
        }
    }
    if names.is_empty() {
        return Ok(None);
    }

    let mut clip_handles = Vec::new();
    let mut metadata = Vec::new();
    for (clip_index, name) in names.iter().enumerate() {
        let matching = parts
            .iter()
            .flat_map(|part| &part.scene.animations)
            .filter(|animation| animation.name.eq_ignore_ascii_case(name))
            .collect::<Vec<_>>();
        let duration = matching
            .iter()
            .map(|animation| animation.length)
            .filter(|duration| duration.is_finite())
            .fold(0.0_f32, f32::max)
            .max(f32::EPSILON);
        let transition_duration = matching
            .first()
            .map_or(0.0, |animation| animation.transition_time.max(0.0));
        let mut clip = AnimationClip::default();
        clip.set_duration(duration);
        for (part_index, part) in parts.iter().enumerate() {
            let selected = part.scene.animation(name);
            for (node_index, node) in part.scene.nodes.iter().enumerate() {
                let path = animation_target_path(namespace, part_index, part.scene, node_index)?;
                let target = AnimationTargetId::from_iter(path.iter());
                let track = selected.and_then(|animation| {
                    animation.node_tracks.iter().find(|track| {
                        track.target_node == Some(node_index)
                            || (track.target_node.is_none()
                                && node.name.eq_ignore_ascii_case(&track.target_name))
                    })
                });
                let translation = track.map_or_else(
                    || {
                        crate::animation::NwnVec3Curve::constant(
                            Vec3::from_array(node.local_transform.translation),
                            duration,
                        )
                    },
                    |track| {
                        crate::animation::NwnVec3Curve::new(
                            track
                                .transform
                                .translation_keys
                                .iter()
                                .map(|key| (key.time, Vec3::from_array(key.value))),
                            duration,
                            uses_bezier(track, "position"),
                        )
                    },
                );
                let rotation = track.map_or_else(
                    || {
                        crate::animation::NwnQuatCurve::constant(
                            axis_angle(node.local_transform.rotation_axis_angle),
                            duration,
                        )
                    },
                    |track| {
                        crate::animation::NwnQuatCurve::new(
                            track
                                .transform
                                .rotation_axis_angle_keys
                                .iter()
                                .map(|key| (key.time, axis_angle(key.value))),
                            duration,
                            uses_bezier(track, "orientation"),
                        )
                    },
                );
                let scale = track.map_or_else(
                    || {
                        crate::animation::NwnVec3Curve::constant(
                            Vec3::from_array(node.local_transform.scale),
                            duration,
                        )
                    },
                    |track| {
                        crate::animation::NwnVec3Curve::new(
                            track
                                .transform
                                .scale_keys
                                .iter()
                                .map(|key| (key.time, Vec3::from_array(key.value))),
                            duration,
                            uses_bezier(track, "scale"),
                        )
                    },
                );
                clip.add_curve_to_target(
                    target,
                    AnimatableCurve::new(animated_field!(Transform::translation), translation),
                );
                clip.add_curve_to_target(
                    target,
                    AnimatableCurve::new(animated_field!(Transform::rotation), rotation),
                );
                clip.add_curve_to_target(
                    target,
                    AnimatableCurve::new(animated_field!(Transform::scale), scale),
                );
                add_node_channel_curves(&mut clip, target, node, track, duration);

                if let Some(mesh_index) = node.mesh
                    && let Some(mesh) = part.scene.meshes.get(mesh_index)
                {
                    for (primitive_index, primitive) in mesh.primitives.iter().enumerate() {
                        let primitive_target = primitive_animation_target_id(
                            namespace,
                            part_index,
                            part.scene,
                            node_index,
                            mesh_index,
                            primitive_index,
                        )?;
                        let material = primitive
                            .material
                            .and_then(|index| part.scene.materials.get(index));
                        add_material_channel_curves(
                            &mut clip,
                            primitive_target,
                            node,
                            material,
                            track,
                            duration,
                        );
                        let morph_plan =
                            morph_plans.get(&(part_index, node_index, mesh_index, primitive_index));
                        let normalized_name = name.to_ascii_lowercase();
                        if let Some(morph_plan) =
                            morph_plan.filter(|plan| plan.clips.contains_key(&normalized_name))
                        {
                            clip.add_variable_curve_to_target(
                                primitive_target,
                                morph_plan.weights_curve(&normalized_name, duration),
                            );
                            if morph_plan.has_gpu_fallbacks() {
                                clip.add_variable_curve_to_target(
                                    primitive_target,
                                    crate::animation::NwnAnimMeshCurve::new(
                                        base_animmesh_pose(primitive),
                                        None,
                                        duration,
                                    )
                                    .variable(),
                                );
                            }
                        } else if track.and_then(|track| track.animmesh.as_ref()).is_some() {
                            let animmesh_track = track.and_then(|track| track.animmesh.as_ref());
                            clip.add_variable_curve_to_target(
                                primitive_target,
                                crate::animation::NwnAnimMeshCurve::new(
                                    base_animmesh_pose(primitive),
                                    animmesh_track,
                                    duration,
                                )
                                .variable(),
                            );
                        } else if let Some(morph_plan) =
                            morph_plan.filter(|plan| plan.has_targets())
                        {
                            // A zero-weight curve is intentionally emitted for clips without a
                            // native animmesh track. It clears weights left by a previous clip and
                            // restores the authored base pose through Bevy's native morph path.
                            clip.add_variable_curve_to_target(
                                primitive_target,
                                morph_plan.weights_curve(&normalized_name, duration),
                            );
                            if morph_plan.has_gpu_fallbacks() {
                                clip.add_variable_curve_to_target(
                                    primitive_target,
                                    crate::animation::NwnAnimMeshCurve::new(
                                        base_animmesh_pose(primitive),
                                        None,
                                        duration,
                                    )
                                    .variable(),
                                );
                            }
                        }
                    }
                }
            }
            if let Some(animation) = selected {
                for event in &animation.events {
                    if event.time.is_finite() {
                        let time = event.time.clamp(0.0, duration);
                        clip.add_event(
                            time,
                            NwnAnimationEvent {
                                animation: name.clone(),
                                name: event.name.clone(),
                                time,
                            },
                        );
                    }
                }
            }
        }
        let handle = load_context.add_labeled_asset((labels.clip)(clip_index), clip);
        clip_handles.push(handle.clone());
        metadata.push((name.clone(), handle, duration, transition_duration));
    }

    let (graph, nodes) = AnimationGraph::from_clips(clip_handles);
    let graph = load_context.add_labeled_asset(labels.graph.clone(), graph);
    let clips = metadata
        .into_iter()
        .zip(nodes)
        .map(
            |((name, clip, duration, transition_duration), node)| NwnAnimationClipInfo {
                normalized_name: name.to_ascii_lowercase(),
                name,
                node,
                clip,
                duration,
                transition_duration,
            },
        )
        .collect();
    Ok(Some(load_context.add_labeled_asset(
        labels.catalog.clone(),
        NwnAnimationCatalog::new(graph, clips),
    )))
}

/// Matches Aurora animation tracks to Bevy paths by node index or
/// case-insensitive name. A missing or ambiguous target fails the asset load so
/// a partial animation cannot pass as complete.
fn validate_animation_targets(
    namespace: &str,
    parts: &[ComposedPart<'_>],
) -> Result<(), NwnBevyError> {
    for (part_index, part) in parts.iter().enumerate() {
        let mut animation_names = BTreeSet::new();
        for animation in &part.scene.animations {
            let normalized_animation = animation.name.to_ascii_lowercase();
            if !animation_names.insert(normalized_animation) {
                return Err(NwnBevyError::new(
                    "compile animation graph",
                    format!(
                        "part {part_index} contains duplicate animation name {:?}",
                        animation.name
                    ),
                    Some(namespace.to_string()),
                ));
            }

            let mut targeted_nodes = BTreeSet::new();
            for track in &animation.node_tracks {
                let node_index = if let Some(node_index) = track.target_node {
                    if part.scene.nodes.get(node_index).is_none() {
                        return Err(NwnBevyError::new(
                            "compile animation graph",
                            format!(
                                "part {part_index} animation {:?} targets missing node index \
                                 {node_index}",
                                animation.name
                            ),
                            Some(namespace.to_string()),
                        ));
                    }
                    node_index
                } else {
                    let matches = part
                        .scene
                        .nodes
                        .iter()
                        .enumerate()
                        .filter(|(_, node)| node.name.eq_ignore_ascii_case(&track.target_name))
                        .map(|(index, _)| index)
                        .collect::<Vec<_>>();
                    match matches.as_slice() {
                        [node_index] => *node_index,
                        [] => {
                            return Err(NwnBevyError::new(
                                "compile animation graph",
                                format!(
                                    "part {part_index} animation {:?} targets unresolved node {:?}",
                                    animation.name, track.target_name
                                ),
                                Some(namespace.to_string()),
                            ));
                        }
                        _ => {
                            return Err(NwnBevyError::new(
                                "compile animation graph",
                                format!(
                                    "part {part_index} animation {:?} targets ambiguous node {:?} \
                                     at indices {matches:?}",
                                    animation.name, track.target_name
                                ),
                                Some(namespace.to_string()),
                            ));
                        }
                    }
                };
                if !targeted_nodes.insert(node_index) {
                    return Err(NwnBevyError::new(
                        "compile animation graph",
                        format!(
                            "part {part_index} animation {:?} contains multiple tracks for node \
                             {node_index}",
                            animation.name
                        ),
                        Some(namespace.to_string()),
                    ));
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn animation_target_path(
    namespace: &str,
    part_index: usize,
    scene: &NwnScene,
    node_index: usize,
) -> Result<Vec<String>, NwnBevyError> {
    let mut ancestry = Vec::new();
    let mut cursor = Some(node_index);
    let mut visited = BTreeSet::new();
    while let Some(index) = cursor {
        if !visited.insert(index) {
            return Err(NwnBevyError::new(
                "compile animation target",
                format!("node {node_index} participates in a parent cycle"),
                Some(namespace.to_string()),
            ));
        }
        let node = scene.nodes.get(index).ok_or_else(|| {
            NwnBevyError::new(
                "compile animation target",
                format!("node {node_index} references missing parent {index}"),
                Some(namespace.to_string()),
            )
        })?;
        ancestry.push(format!("node:{index}:{}", node.name.to_ascii_lowercase()));
        cursor = node.parent;
    }
    ancestry.reverse();
    let mut path = vec![
        "nwn".to_string(),
        namespace.to_ascii_lowercase(),
        format!("part:{part_index}:{}", scene.name.to_ascii_lowercase()),
    ];
    path.extend(ancestry);
    Ok(path)
}

fn uses_bezier(track: &nwtypes::mdl::NwnNodeAnimationTrack, name: &str) -> bool {
    track
        .bezier_controllers
        .iter()
        .any(|value| value.eq_ignore_ascii_case(name))
}

fn add_node_channel_curves(
    clip: &mut AnimationClip,
    target: AnimationTargetId,
    node: &nwtypes::mdl::NwnSceneNode,
    track: Option<&nwtypes::mdl::NwnNodeAnimationTrack>,
    duration: f32,
) {
    if let Some(light) = node.light.as_ref() {
        let material = track.map(|track| &track.material);
        let color = vec3_curve(
            material
                .into_iter()
                .flat_map(|material| material.color_keys.iter())
                .map(|key| (key.time, Vec3::from_array(key.value))),
            Vec3::from_array(node.color.unwrap_or([1.0; 3])),
            duration,
            track.is_some_and(|track| uses_bezier(track, "color")),
        );
        let radius = scalar_curve(
            material
                .into_iter()
                .flat_map(|material| material.radius_keys.iter())
                .map(|key| (key.time, key.value)),
            node.radius.unwrap_or(0.0),
            duration,
            track.is_some_and(|track| uses_bezier(track, "radius")),
        );
        let multiplier = scalar_curve(
            material
                .into_iter()
                .flat_map(|material| material.multiplier_keys.iter())
                .map(|key| (key.time, key.value)),
            light.multiplier,
            duration,
            track.is_some_and(|track| uses_bezier(track, "multiplier")),
        );
        let shadow_radius = scalar_curve(
            material
                .into_iter()
                .flat_map(|material| material.shadow_radius_keys.iter())
                .map(|key| (key.time, key.value)),
            light.shadow_radius,
            duration,
            track.is_some_and(|track| uses_bezier(track, "shadowradius")),
        );
        let vertical_displacement = scalar_curve(
            material
                .into_iter()
                .flat_map(|material| material.vertical_displacement_keys.iter())
                .map(|key| (key.time, key.value)),
            light.vertical_displacement,
            duration,
            track.is_some_and(|track| uses_bezier(track, "verticaldisplacement")),
        );
        clip.add_curve_to_target(
            target,
            AnimatableCurve::new(animated_field!(NwnLightAnimationChannels::color), color),
        );
        clip.add_curve_to_target(
            target,
            AnimatableCurve::new(animated_field!(NwnLightAnimationChannels::radius), radius),
        );
        clip.add_curve_to_target(
            target,
            AnimatableCurve::new(
                animated_field!(NwnLightAnimationChannels::multiplier),
                multiplier,
            ),
        );
        clip.add_curve_to_target(
            target,
            AnimatableCurve::new(
                animated_field!(NwnLightAnimationChannels::shadow_radius),
                shadow_radius,
            ),
        );
        clip.add_curve_to_target(
            target,
            AnimatableCurve::new(
                animated_field!(NwnLightAnimationChannels::vertical_displacement),
                vertical_displacement,
            ),
        );
    }
    if let Some(emitter) = node.emitter.as_ref() {
        add_emitter_channel_curves(clip, target, emitter, track, duration);
    }
    if let Some(dangly) = node.dangly.as_ref() {
        let values = track
            .and_then(|track| track.effects.dangly.as_ref())
            .map_or(
                (dangly.displacement, dangly.tightness, dangly.period),
                |value| (value.displacement, value.tightness, value.period),
            );
        clip.add_curve_to_target(
            target,
            AnimatableCurve::new(
                animated_field!(NwnDanglyAnimationChannels::displacement),
                crate::animation::NwnScalarCurve::constant(values.0, duration),
            ),
        );
        clip.add_curve_to_target(
            target,
            AnimatableCurve::new(
                animated_field!(NwnDanglyAnimationChannels::tightness),
                crate::animation::NwnScalarCurve::constant(values.1, duration),
            ),
        );
        clip.add_curve_to_target(
            target,
            AnimatableCurve::new(
                animated_field!(NwnDanglyAnimationChannels::period),
                crate::animation::NwnScalarCurve::constant(values.2, duration),
            ),
        );
    }
}

fn add_material_channel_curves(
    clip: &mut AnimationClip,
    target: AnimationTargetId,
    node: &nwtypes::mdl::NwnSceneNode,
    material: Option<&nwtypes::mdl::NwnMaterial>,
    track: Option<&nwtypes::mdl::NwnNodeAnimationTrack>,
    duration: f32,
) {
    let node_color = node.color.unwrap_or([1.0; 3]);
    let material_track = track.map(|track| &track.material);
    let color = vec3_curve(
        material_track
            .into_iter()
            .flat_map(|track| track.color_keys.iter())
            .map(|key| (key.time, Vec3::from_array(key.value))),
        Vec3::from_array(node_color),
        duration,
        track.is_some_and(|track| uses_bezier(track, "color")),
    );
    let alpha = scalar_curve(
        material_track
            .into_iter()
            .flat_map(|track| track.alpha_keys.iter())
            .map(|key| (key.time, key.value)),
        node.alpha.unwrap_or(1.0) * material.map_or(1.0, |material| material.alpha),
        duration,
        track.is_some_and(|track| uses_bezier(track, "alpha")),
    );
    let self_illumination = vec3_curve(
        material_track
            .into_iter()
            .flat_map(|track| track.self_illum_color_keys.iter())
            .map(|key| (key.time, Vec3::from_array(key.value))),
        Vec3::from_array(material.map_or([0.0; 3], |material| material.self_illum_color)),
        duration,
        track.is_some_and(|track| uses_bezier(track, "selfillumcolor")),
    );
    let light_multiplier = scalar_curve(
        material_track
            .into_iter()
            .flat_map(|track| track.multiplier_keys.iter())
            .map(|key| (key.time, key.value)),
        1.0,
        duration,
        track.is_some_and(|track| uses_bezier(track, "multiplier")),
    );
    let radius = scalar_curve(
        material_track
            .into_iter()
            .flat_map(|track| track.radius_keys.iter())
            .map(|key| (key.time, key.value)),
        node.radius.unwrap_or(0.0),
        duration,
        track.is_some_and(|track| uses_bezier(track, "radius")),
    );
    clip.add_curve_to_target(
        target,
        AnimatableCurve::new(animated_field!(NwnMaterialAnimationChannels::color), color),
    );
    clip.add_curve_to_target(
        target,
        AnimatableCurve::new(animated_field!(NwnMaterialAnimationChannels::alpha), alpha),
    );
    clip.add_curve_to_target(
        target,
        AnimatableCurve::new(
            animated_field!(NwnMaterialAnimationChannels::self_illumination),
            self_illumination,
        ),
    );
    clip.add_curve_to_target(
        target,
        AnimatableCurve::new(
            animated_field!(NwnMaterialAnimationChannels::light_multiplier),
            light_multiplier,
        ),
    );
    clip.add_curve_to_target(
        target,
        AnimatableCurve::new(
            animated_field!(NwnMaterialAnimationChannels::radius),
            radius,
        ),
    );
}

fn scalar_curve(
    keys: impl IntoIterator<Item = (f32, f32)>,
    baseline: f32,
    duration: f32,
    smoothstep: bool,
) -> crate::animation::NwnScalarCurve {
    let keys = keys.into_iter().collect::<Vec<_>>();
    if keys.is_empty() {
        crate::animation::NwnScalarCurve::constant(baseline, duration)
    } else {
        crate::animation::NwnScalarCurve::new(keys, duration, smoothstep)
    }
}

fn vec3_curve(
    keys: impl IntoIterator<Item = (f32, Vec3)>,
    baseline: Vec3,
    duration: f32,
    smoothstep: bool,
) -> crate::animation::NwnVec3Curve {
    let keys = keys.into_iter().collect::<Vec<_>>();
    if keys.is_empty() {
        crate::animation::NwnVec3Curve::constant(baseline, duration)
    } else {
        crate::animation::NwnVec3Curve::new(keys, duration, smoothstep)
    }
}

fn add_emitter_channel_curves(
    clip: &mut AnimationClip,
    target: AnimationTargetId,
    emitter: &nwtypes::mdl::NwnEmitter,
    track: Option<&nwtypes::mdl::NwnNodeAnimationTrack>,
    duration: f32,
) {
    let base = emitter_animation_channels(emitter);
    add_emitter_scalar_curve(
        clip,
        target,
        NwnEmitterController::Birthrate,
        base.birthrate,
        duration,
        track,
        animated_field!(NwnEmitterAnimationChannels::birthrate),
    );
    add_emitter_scalar_curve(
        clip,
        target,
        NwnEmitterController::LifeExpectancy,
        base.lifetime,
        duration,
        track,
        animated_field!(NwnEmitterAnimationChannels::lifetime),
    );
    add_emitter_scalar_curve(
        clip,
        target,
        NwnEmitterController::Velocity,
        base.velocity,
        duration,
        track,
        animated_field!(NwnEmitterAnimationChannels::velocity),
    );
    add_emitter_scalar_curve(
        clip,
        target,
        NwnEmitterController::RandomVelocity,
        base.random_velocity,
        duration,
        track,
        animated_field!(NwnEmitterAnimationChannels::random_velocity),
    );
    add_emitter_scalar_curve(
        clip,
        target,
        NwnEmitterController::Spread,
        base.spread,
        duration,
        track,
        animated_field!(NwnEmitterAnimationChannels::spread),
    );
    add_emitter_scalar_curve(
        clip,
        target,
        NwnEmitterController::Gravity,
        base.gravity,
        duration,
        track,
        animated_field!(NwnEmitterAnimationChannels::gravity),
    );
    add_emitter_scalar_curve(
        clip,
        target,
        NwnEmitterController::Drag,
        base.drag,
        duration,
        track,
        animated_field!(NwnEmitterAnimationChannels::drag),
    );
    add_emitter_scalar_curve(
        clip,
        target,
        NwnEmitterController::SizeStart,
        base.size_start,
        duration,
        track,
        animated_field!(NwnEmitterAnimationChannels::size_start),
    );
    add_emitter_scalar_curve(
        clip,
        target,
        NwnEmitterController::SizeEnd,
        base.size_end,
        duration,
        track,
        animated_field!(NwnEmitterAnimationChannels::size_end),
    );
    add_emitter_scalar_curve(
        clip,
        target,
        NwnEmitterController::AlphaStart,
        base.alpha_start,
        duration,
        track,
        animated_field!(NwnEmitterAnimationChannels::alpha_start),
    );
    add_emitter_scalar_curve(
        clip,
        target,
        NwnEmitterController::AlphaEnd,
        base.alpha_end,
        duration,
        track,
        animated_field!(NwnEmitterAnimationChannels::alpha_end),
    );
    add_emitter_scalar_curve(
        clip,
        target,
        NwnEmitterController::Detonate,
        0.0,
        duration,
        track,
        animated_field!(NwnEmitterAnimationChannels::detonate),
    );
    add_emitter_vec3_curve(
        clip,
        target,
        NwnEmitterController::ColorStart,
        base.color_start,
        duration,
        track,
        animated_field!(NwnEmitterAnimationChannels::color_start),
    );
    add_emitter_vec3_curve(
        clip,
        target,
        NwnEmitterController::ColorEnd,
        base.color_end,
        duration,
        track,
        animated_field!(NwnEmitterAnimationChannels::color_end),
    );
}

fn add_emitter_scalar_curve<P>(
    clip: &mut AnimationClip,
    target: AnimationTargetId,
    controller: NwnEmitterController,
    baseline: f32,
    duration: f32,
    track: Option<&nwtypes::mdl::NwnNodeAnimationTrack>,
    property: P,
) where
    P: bevy::prelude::AnimatableProperty<Property = f32> + Clone,
{
    let (keys, bezier) = emitter_keys(track, controller);
    let keys = keys
        .into_iter()
        .filter_map(|(time, values)| values.first().copied().map(|value| (time, value)));
    clip.add_curve_to_target(
        target,
        AnimatableCurve::new(property, scalar_curve(keys, baseline, duration, bezier)),
    );
}

fn add_emitter_vec3_curve<P>(
    clip: &mut AnimationClip,
    target: AnimationTargetId,
    controller: NwnEmitterController,
    baseline: Vec3,
    duration: f32,
    track: Option<&nwtypes::mdl::NwnNodeAnimationTrack>,
    property: P,
) where
    P: bevy::prelude::AnimatableProperty<Property = Vec3> + Clone,
{
    let (keys, bezier) = emitter_keys(track, controller);
    let curve = if keys.is_empty() {
        crate::animation::NwnVec3Curve::constant(baseline, duration)
    } else {
        crate::animation::NwnVec3Curve::new(
            keys.into_iter().filter_map(|(time, values)| {
                let [x, y, z] = values.as_slice() else {
                    return None;
                };
                Some((time, Vec3::new(*x, *y, *z)))
            }),
            duration,
            bezier,
        )
    };
    clip.add_curve_to_target(target, AnimatableCurve::new(property, curve));
}

fn emitter_keys(
    track: Option<&nwtypes::mdl::NwnNodeAnimationTrack>,
    controller: NwnEmitterController,
) -> (Vec<(f32, Vec<f32>)>, bool) {
    let Some(controller_track) = track
        .into_iter()
        .flat_map(|track| track.effects.emitter_controllers.iter())
        .find(|track| track.controller == controller)
    else {
        return (Vec::new(), false);
    };
    (
        controller_track
            .keys
            .iter()
            .filter(|key| key.time.is_finite())
            .map(|key| (key.time, key.values.clone()))
            .collect(),
        controller_track.bezier_keyed,
    )
}

fn emitter_animation_channels(emitter: &nwtypes::mdl::NwnEmitter) -> NwnEmitterAnimationChannels {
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

fn property_value_scalar(value: &NwnPropertyValue) -> Option<f32> {
    match value {
        NwnPropertyValue::Float(value) => Some(*value),
        NwnPropertyValue::Int(value) => Some(*value as f32),
        NwnPropertyValue::Bool(value) => Some(if *value { 1.0 } else { 0.0 }),
        NwnPropertyValue::Text(_) => None,
    }
}

pub(crate) fn base_animmesh_pose(primitive: &nwtypes::mdl::NwnPrimitive) -> NwnAnimMeshPose {
    NwnAnimMeshPose {
        gpu_fallback: false,
        positions:    primitive.positions.clone(),
        uvs:          primitive
            .uv_sets
            .iter()
            .find(|set| set.index == 0)
            .map_or_else(Vec::new, |set| set.coordinates.clone()),
        faces:        primitive.faces.iter().map(NwnAnimMeshFace::from).collect(),
    }
}

pub(crate) fn scene_has_animmesh_track(scene: &NwnScene, node_index: usize) -> bool {
    scene.animations.iter().any(|animation| {
        animation.node_tracks.iter().any(|track| {
            (track.target_node == Some(node_index)
                || (track.target_node.is_none()
                    && scene
                        .nodes
                        .get(node_index)
                        .is_some_and(|node| node.name.eq_ignore_ascii_case(&track.target_name))))
                && track.animmesh.is_some()
        })
    })
}

pub(crate) fn primitive_animation_target_id(
    namespace: &str,
    part_index: usize,
    scene: &NwnScene,
    node_index: usize,
    mesh_index: usize,
    primitive_index: usize,
) -> Result<AnimationTargetId, NwnBevyError> {
    let mut path = animation_target_path(namespace, part_index, scene, node_index)?;
    path.push(format!("mesh:{mesh_index}"));
    path.push(format!("primitive:{primitive_index}"));
    Ok(AnimationTargetId::from_iter(path.iter()))
}

fn axis_angle(value: [f32; 4]) -> Quat {
    let [x, y, z, angle] = value;
    let axis = Vec3::new(x, y, z).try_normalize().unwrap_or(Vec3::Y);
    if angle.is_finite() {
        Quat::from_axis_angle(axis, angle).normalize()
    } else {
        Quat::IDENTITY
    }
}
