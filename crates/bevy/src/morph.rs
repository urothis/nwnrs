#![cfg_attr(not(feature = "install"), allow(dead_code))]
//! Converts each Aurora vertex snapshot into a displacement from the base mesh
//! using [`ConvertedPrimitive::source_vertex_indices`]. Playback updates each
//! instance's [`MorphWeights`] and leaves the mesh unchanged.

use std::collections::HashMap;

use bevy::{
    animation::{VariableCurve, animation_curves::WeightsCurve},
    curve::{Interval, iterable::IterableCurve},
    math::Vec3,
    mesh::{Mesh, VertexAttributeValues, morph::MorphAttributes},
    reflect::Reflect,
};
use nwtypes::mdl::{NwnAnimMeshTrack, NwnPrimitive};

use crate::geometry::ConvertedPrimitive;

/// The largest native morph target set supported by Bevy 0.20.
pub(crate) const MAX_NATIVE_MORPH_TARGETS: usize = 256;

/// A native morph frame group belonging to one animation clip.
#[derive(Clone, Debug, Reflect)]
#[reflect(Clone)]
pub(crate) struct NwnMorphClip {
    /// First target in [`NwnMorphPlan::targets`] belonging to this clip.
    pub target_start:  usize,
    /// Number of source vertex snapshots in this clip.
    pub frame_count:   usize,
    /// Authored NWN sample period, when valid.
    pub sample_period: Option<f32>,
    /// Clip duration used for the evenly-spaced fallback period.
    pub duration:      f32,
}

/// Native morph targets and per-clip target ranges for one mesh primitive.
#[derive(Clone, Debug, Default)]
pub(crate) struct NwnMorphPlan {
    /// Immutable Bevy morph displacements, in deterministic clip/frame order.
    pub targets:      Vec<MorphAttributes>,
    /// Expanded vertex stride of every morph target.
    pub vertex_count: usize,
    /// Native-compatible clips keyed by normalized animation name.
    pub clips:        HashMap<String, NwnMorphClip>,
    /// Incompatible animmesh clips and their explicit fallback reason.
    pub fallbacks:    Vec<(String, String)>,
}

impl NwnMorphPlan {
    pub(crate) fn has_targets(&self) -> bool {
        self.target_count() > 0
    }

    pub(crate) fn has_gpu_fallbacks(&self) -> bool {
        !self.fallbacks.is_empty()
    }

    pub(crate) fn target_count(&self) -> usize {
        self.targets
            .len()
            .checked_div(self.vertex_count)
            .unwrap_or_default()
    }

    /// Return a native weights curve for a clip. A missing clip gets an
    /// all-zero curve so switching away from an animmesh clip restores the
    /// authored base geometry instead of leaving stale weights behind.
    pub(crate) fn weights_curve(&self, normalized_name: &str, duration: f32) -> VariableCurve {
        VariableCurve::new(WeightsCurve(NwnMorphWeightCurve {
            target_count: self.target_count(),
            clip:         self.clips.get(normalized_name).cloned(),
            duration:     finite_duration(duration),
        }))
    }
}

/// Builds morph targets from `(name, duration, animmesh_track)` entries in
/// `clip_sources`. Route clips with animated UVs, face or material overrides,
/// invalid sample widths, nonfinite values or too many targets to the GPU
/// fallback. Other clips can still use native morphs.
pub(crate) fn build_morph_plan<'a>(
    primitive: &NwnPrimitive,
    converted: &ConvertedPrimitive,
    clip_sources: &[(&'a str, f32, Option<&'a NwnAnimMeshTrack>)],
) -> NwnMorphPlan {
    let mut plan = NwnMorphPlan {
        vertex_count: converted.source_vertex_indices.len(),
        ..Default::default()
    };
    let base_normals = authored_or_generated_normals(primitive, converted, &primitive.positions);

    for &(name, duration, track) in clip_sources {
        let Some(track) = track else {
            continue;
        };
        if !track.uv_samples.is_empty() {
            plan.fallbacks.push((
                name.to_ascii_lowercase(),
                "animated UV samples require the NWN GPU animmesh fallback".to_string(),
            ));
            continue;
        }
        if !track.face_overrides.is_empty() {
            plan.fallbacks.push((
                name.to_ascii_lowercase(),
                "animated face/material overrides require the NWN GPU animmesh fallback"
                    .to_string(),
            ));
            continue;
        }
        if track.vertex_samples.is_empty() {
            continue;
        }
        if let Some(period) = track.sample_period
            && (!period.is_finite() || period <= f32::EPSILON)
        {
            plan.fallbacks.push((
                name.to_ascii_lowercase(),
                "animmesh sample period is non-finite or non-positive".to_string(),
            ));
            continue;
        }

        let expected_width = primitive.positions.len();
        let Some(invalid_sample) = track.vertex_samples.iter().position(|sample| {
            sample.values.len() != expected_width
                || sample
                    .values
                    .iter()
                    .flatten()
                    .any(|value| !value.is_finite())
        }) else {
            let frame_count = track.vertex_samples.len();
            if plan.target_count() + frame_count > MAX_NATIVE_MORPH_TARGETS {
                plan.fallbacks.push((
                    name.to_ascii_lowercase(),
                    format!(
                        "native morph target limit exceeded ({} targets, maximum {})",
                        plan.target_count() + frame_count,
                        MAX_NATIVE_MORPH_TARGETS
                    ),
                ));
                continue;
            }

            let target_start = plan.target_count();
            for sample in &track.vertex_samples {
                let frame_normals =
                    authored_or_generated_normals(primitive, converted, &sample.values);
                for (expanded_index, &source_index) in
                    converted.source_vertex_indices.iter().enumerate()
                {
                    let Some(source_index) = usize::try_from(source_index).ok() else {
                        continue;
                    };
                    let Some(&base_position) = primitive.positions.get(source_index) else {
                        // The geometry converter has already validated this mapping. Keep the
                        // branch defensive in case a future converter adds a sparse topology.
                        continue;
                    };
                    let Some(&sample_position) = sample.values.get(source_index) else {
                        continue;
                    };
                    let position =
                        Vec3::from_array(sample_position) - Vec3::from_array(base_position);
                    let normal = frame_normals
                        .get(expanded_index)
                        .copied()
                        .unwrap_or(Vec3::ZERO)
                        - base_normals
                            .get(expanded_index)
                            .copied()
                            .unwrap_or(Vec3::ZERO);
                    plan.targets
                        .push(MorphAttributes::new(position, normal, Vec3::ZERO));
                }
            }
            // `source_vertex_indices` has one entry per expanded vertex. A frame must
            // produce a complete target or the mesh would have a subtly shifted
            // target stride.
            let expected_targets =
                (target_start + frame_count) * converted.source_vertex_indices.len();
            if plan.targets.len() != expected_targets {
                plan.targets
                    .truncate(target_start * converted.source_vertex_indices.len());
                plan.fallbacks.push((
                    name.to_ascii_lowercase(),
                    "animmesh source-index mapping does not match expanded topology".to_string(),
                ));
                continue;
            }
            plan.clips.insert(
                name.to_ascii_lowercase(),
                NwnMorphClip {
                    target_start,
                    frame_count,
                    sample_period: track.sample_period,
                    duration: finite_duration(duration),
                },
            );
            continue;
        };

        plan.fallbacks.push((
            name.to_ascii_lowercase(),
            format!(
                "animmesh frame {invalid_sample} has {} vertices; expected {expected_width}",
                track
                    .vertex_samples
                    .get(invalid_sample)
                    .map_or(0, |sample| sample.values.len())
            ),
        ));
    }

    plan
}

/// Attach immutable morph targets to the mesh while it is still in the main
/// world. No runtime system should call `set_morph_targets`; only weights are
/// mutable per instance.
pub(crate) fn set_native_morph_targets(mesh: &mut Mesh, plan: &NwnMorphPlan) -> Result<(), String> {
    if !plan.has_targets() {
        return Ok(());
    }
    mesh.try_set_morph_targets(plan.targets.clone())
        .map_err(|error| error.to_string())?;
    mesh.try_set_morph_target_names(
        (0..plan.target_count())
            .map(|index| format!("nwn_animmesh_{index}"))
            .collect(),
    )
    .map_err(|error| error.to_string())
}

/// NWN's animmesh sampler expressed as Bevy's iterable morph-weight curve.
///
/// Bevy owns the [`WeightsCurve`] evaluator, including graph blending,
/// weighting, and committing values into [`MorphWeights`]. This type only
/// converts Aurora's evenly sampled vertex snapshots into one weight vector; it
/// has no evaluator, playback clock, or transition state of its own.
#[derive(Clone, Debug, Reflect)]
#[reflect(Clone)]
pub(crate) struct NwnMorphWeightCurve {
    target_count: usize,
    clip:         Option<NwnMorphClip>,
    duration:     f32,
}

impl IterableCurve<f32> for NwnMorphWeightCurve {
    fn domain(&self) -> Interval {
        Interval::new(0.0, self.duration).unwrap_or(Interval::UNIT)
    }

    fn sample_iter_unchecked(&self, time: f32) -> impl Iterator<Item = f32> {
        self.sample_weights(time).into_iter()
    }
}

impl NwnMorphWeightCurve {
    fn sample_weights(&self, time: f32) -> Vec<f32> {
        let mut weights = vec![0.0; self.target_count];
        let Some(clip) = &self.clip else {
            return weights;
        };
        if clip.frame_count == 0 {
            return weights;
        }
        if clip.frame_count == 1 {
            if let Some(value) = weights.get_mut(clip.target_start) {
                *value = 1.0;
            }
            return weights;
        }

        let period = clip
            .sample_period
            .filter(|period| period.is_finite() && *period > f32::EPSILON)
            .unwrap_or_else(|| {
                (clip.duration / frame_count_as_f32(clip.frame_count)).max(f32::EPSILON)
            });
        let frame = time
            .max(0.0)
            .rem_euclid(period * frame_count_as_f32(clip.frame_count))
            / period;
        let current = frame_index(frame, clip.frame_count);
        let next = (current + 1) % clip.frame_count;
        let factor = frame.fract();
        if let Some(value) = weights.get_mut(clip.target_start + current) {
            *value = 1.0 - factor;
        }
        if let Some(value) = weights.get_mut(clip.target_start + next) {
            *value = factor;
        }
        weights
    }
}

fn authored_or_generated_normals(
    primitive: &NwnPrimitive,
    converted: &ConvertedPrimitive,
    positions: &[[f32; 3]],
) -> Vec<Vec3> {
    if std::ptr::eq(positions, primitive.positions.as_slice())
        && let Some(VertexAttributeValues::Float32x3(normals)) =
            converted.mesh.attribute(Mesh::ATTRIBUTE_NORMAL)
    {
        return normals.iter().copied().map(Vec3::from_array).collect();
    }

    let mut expanded = vec![Vec3::ZERO; converted.source_vertex_indices.len()];
    let mut smoothed = HashMap::<(u32, i32), Vec3>::new();
    for (face_index, face) in primitive.faces.iter().enumerate() {
        let offset = face_index.saturating_mul(3);
        let Some(&source_a) = converted.source_vertex_indices.get(offset) else {
            continue;
        };
        let Some(&source_b) = converted.source_vertex_indices.get(offset + 1) else {
            continue;
        };
        let Some(&source_c) = converted.source_vertex_indices.get(offset + 2) else {
            continue;
        };
        let source_indices = [source_a, source_b, source_c];
        let Some(source_a) = usize::try_from(source_a).ok() else {
            continue;
        };
        let Some(&a) = positions.get(source_a) else {
            continue;
        };
        let Some(source_b) = usize::try_from(source_b).ok() else {
            continue;
        };
        let Some(&b) = positions.get(source_b) else {
            continue;
        };
        let Some(source_c) = usize::try_from(source_c).ok() else {
            continue;
        };
        let Some(&c) = positions.get(source_c) else {
            continue;
        };
        let normal = (Vec3::from_array(b) - Vec3::from_array(a))
            .cross(Vec3::from_array(c) - Vec3::from_array(a))
            .try_normalize()
            .unwrap_or(Vec3::ZERO);
        if face.group > 0 {
            for source in source_indices {
                *smoothed.entry((source, face.group)).or_default() += normal;
            }
        } else {
            expanded
                .iter_mut()
                .skip(offset)
                .take(3)
                .for_each(|value| *value = normal);
        }
    }
    for (face_index, face) in primitive.faces.iter().enumerate() {
        if face.group <= 0 {
            continue;
        }
        let offset = face_index.saturating_mul(3);
        for corner in 0..3 {
            let Some(&source) = converted.source_vertex_indices.get(offset + corner) else {
                continue;
            };
            let Some(value) = expanded.get_mut(offset + corner) else {
                continue;
            };
            *value = smoothed
                .get(&(source, face.group))
                .copied()
                .and_then(|normal| normal.try_normalize())
                .unwrap_or(Vec3::ZERO);
        }
    }
    expanded
}

fn finite_duration(duration: f32) -> f32 {
    if duration.is_finite() && duration > f32::EPSILON {
        duration
    } else {
        f32::EPSILON
    }
}

/// Converts a native frame count to the scalar type used by the animation
/// clock. Accepted native morph clips are bounded by
/// `MAX_NATIVE_MORPH_TARGETS`, so this conversion cannot lose meaningful
/// frame-addressing precision.
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
fn frame_count_as_f32(value: usize) -> f32 {
    value as f32
}

/// Converts the finite, non-negative frame clock to a bounded frame index.
///
/// The range is established by `sample_weights`: `frame` comes from
/// `rem_euclid` with a positive period and is therefore below `frame_count`.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn frame_index(frame: f32, frame_count: usize) -> usize {
    if frame_count == 0 || !frame.is_finite() || frame <= 0.0 {
        return 0;
    }
    let index = frame.floor() as usize;
    index.min(frame_count.saturating_sub(1))
}

#[cfg(test)]
mod tests {
    use bevy::{
        asset::RenderAssetUsages,
        mesh::{Mesh, PrimitiveTopology},
    };
    use nwtypes::mdl::{
        NwnAnimMeshTrack, NwnFace, NwnPrimitive, NwnUvSet, NwnVec2Sample, NwnVec3Sample,
    };

    use super::*;

    fn primitive() -> (NwnPrimitive, ConvertedPrimitive) {
        let primitive = NwnPrimitive {
            sample_period:   None,
            positions:       vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            normals:         vec![[0.0, 0.0, 1.0]; 3],
            faces:           vec![NwnFace {
                vertex_indices: [0, 1, 2],
                uv_indices:     [0, 1, 2],
                material_index: 0,
                group:          0,
            }],
            uv_sets:         vec![NwnUvSet {
                index:       0,
                coordinates: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
            }],
            tangents:        vec![],
            color_rows:      vec![],
            weight_rows:     vec![],
            constraint_rows: vec![],
            surface_labels:  vec![],
            texture_names:   vec![],
            material:        Some(0),
        };
        let mesh = Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        );
        let converted = ConvertedPrimitive {
            mesh,
            source_vertex_indices: vec![0, 1, 2],
            source_uv_indices: vec![vec![0, 1, 2]],
            face_material_indices: vec![0],
            face_groups: vec![0],
            surface_labels: vec![],
            bone_names: vec![],
            has_skinning: false,
            has_constraints: false,
        };
        (primitive, converted)
    }

    #[test]
    fn native_targets_follow_expanded_source_indices() {
        let (primitive, converted) = primitive();
        let track = NwnAnimMeshTrack {
            sample_period:  Some(0.25),
            face_overrides: vec![],
            vertex_samples: vec![NwnVec3Sample {
                values: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 2.0, 0.0]],
            }],
            uv_samples:     vec![],
        };
        let plan = build_morph_plan(&primitive, &converted, &[("Walk", 1.0, Some(&track))]);
        assert_eq!(plan.targets.len(), 3);
        assert_eq!(
            plan.targets.get(2).map(|target| target.position),
            Some(Vec3::new(0.0, 1.0, 0.0))
        );
        assert!(plan.fallbacks.is_empty());
    }

    #[test]
    fn incompatible_uv_and_face_tracks_are_diagnosed() {
        let (primitive, converted) = primitive();
        let track = NwnAnimMeshTrack {
            sample_period:  Some(0.25),
            face_overrides: vec![NwnFace {
                vertex_indices: [0, 1, 2],
                group:          0,
                uv_indices:     [0, 1, 2],
                material_index: 0,
            }],
            vertex_samples: vec![],
            uv_samples:     vec![NwnVec2Sample {
                values: vec![[0.0, 0.0]],
            }],
        };
        let plan = build_morph_plan(&primitive, &converted, &[("Morph", 1.0, Some(&track))]);
        assert_eq!(plan.fallbacks.len(), 1);
        assert!(plan.targets.is_empty());
    }

    #[test]
    fn weights_restore_base_for_missing_clip() {
        let plan = NwnMorphPlan {
            targets: vec![MorphAttributes::new(Vec3::ZERO, Vec3::ZERO, Vec3::ZERO); 2],
            vertex_count: 1,
            ..NwnMorphPlan::default()
        };
        let curve = NwnMorphWeightCurve {
            target_count: 2,
            clip:         None,
            duration:     1.0,
        };
        let weights = curve.sample_weights(0.5);
        assert_eq!(weights, vec![0.0, 0.0]);
        assert_eq!(plan.target_count(), 2);
    }
}
