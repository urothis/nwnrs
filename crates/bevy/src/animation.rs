#![cfg_attr(not(feature = "install"), allow(dead_code))]
//! Compilation-facing animation types for NWN models.
//!
//! Playback, clocks, looping, seeking, graph blending, transitions, and event
//! dispatch are owned by Bevy. This module contains only the immutable NWN
//! catalog and the interpolation curves needed to preserve Aurora controller
//! semantics inside Bevy's animation evaluator.

use std::{
    any::{Any, TypeId},
    time::Duration,
};

use bevy::{
    animation::{
        AnimationEntityMut, AnimationEvaluationError, AnimationEvent, AnimationPlayer,
        VariableCurve,
        animation_curves::{AnimationCurve, AnimationCurveEvaluator, EvaluatorId},
        graph::{AnimationGraph, AnimationNodeIndex},
    },
    asset::VisitAssetDependencies,
    curve::{Curve, Interval},
    prelude::*,
};

use crate::NwnBevyError;

/// Face used by a graph-evaluated animmesh pose.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Reflect)]
pub struct NwnAnimMeshFace {
    /// Source position indices.
    pub vertices: [u32; 3],
    /// Source UV indices.
    pub uvs:      [u32; 3],
    /// Authored surface/material index.
    pub material: i32,
}

/// Animmesh geometry committed by Bevy's animation evaluator.
#[derive(Component, Clone, Debug, Default, PartialEq, Reflect)]
#[reflect(Component, Clone)]
pub struct NwnAnimMeshPose {
    /// Whether this pose must use the exceptional GPU storage-buffer path.
    /// Native morph-compatible clips keep this false.
    pub gpu_fallback: bool,
    /// Current source-space vertex positions.
    pub positions:    Vec<[f32; 3]>,
    /// Current primary UV coordinates.
    pub uvs:          Vec<[f32; 2]>,
    /// Current discrete face selection.
    pub faces:        Vec<NwnAnimMeshFace>,
}

/// A graph-native variable-size animmesh curve.
#[derive(Clone, Debug)]
pub(crate) struct NwnAnimMeshCurve {
    base:          NwnAnimMeshPose,
    gpu_fallback:  bool,
    vertices:      Vec<Vec<[f32; 3]>>,
    uvs:           Vec<Vec<[f32; 2]>>,
    faces:         Vec<NwnAnimMeshFace>,
    sample_period: Option<f32>,
    duration:      f32,
}

impl NwnAnimMeshCurve {
    pub(crate) fn new(
        base: NwnAnimMeshPose,
        track: Option<&nwtypes::mdl::NwnAnimMeshTrack>,
        duration: f32,
    ) -> Self {
        Self {
            base,
            gpu_fallback: track.is_some(),
            vertices: track.map_or_else(Vec::new, |track| {
                track
                    .vertex_samples
                    .iter()
                    .map(|sample| sample.values.clone())
                    .collect()
            }),
            uvs: track.map_or_else(Vec::new, |track| {
                track
                    .uv_samples
                    .iter()
                    .map(|sample| sample.values.clone())
                    .collect()
            }),
            faces: track.map_or_else(Vec::new, |track| {
                track
                    .face_overrides
                    .iter()
                    .map(NwnAnimMeshFace::from)
                    .collect()
            }),
            sample_period: track.and_then(|track| track.sample_period),
            duration: finite_duration(duration),
        }
    }

    pub(crate) fn variable(self) -> VariableCurve {
        VariableCurve::new(self)
    }

    fn sample_pose(&self, time: f32) -> NwnAnimMeshPose {
        NwnAnimMeshPose {
            gpu_fallback: self.gpu_fallback,
            positions:    sample_animmesh_frames(
                &self.vertices,
                self.sample_period,
                self.duration,
                &self.base.positions,
                time,
            ),
            uvs:          sample_animmesh_frames(
                &self.uvs,
                self.sample_period,
                self.duration,
                &self.base.uvs,
                time,
            ),
            faces:        if self.faces.is_empty() {
                self.base.faces.clone()
            } else {
                self.faces.clone()
            },
        }
    }
}

impl From<&nwtypes::mdl::NwnFace> for NwnAnimMeshFace {
    fn from(face: &nwtypes::mdl::NwnFace) -> Self {
        Self {
            vertices: face.vertex_indices,
            uvs:      face.uv_indices,
            material: face.material_index,
        }
    }
}

impl AnimationCurve for NwnAnimMeshCurve {
    fn clone_value(&self) -> Box<dyn AnimationCurve> {
        Box::new(self.clone())
    }

    fn domain(&self) -> Interval {
        curve_domain(self.duration)
    }

    fn evaluator_id(&self) -> EvaluatorId<'_> {
        EvaluatorId::Type(TypeId::of::<NwnAnimMeshCurveEvaluator>())
    }

    fn create_evaluator(&self) -> Box<dyn AnimationCurveEvaluator> {
        Box::<NwnAnimMeshCurveEvaluator>::default()
    }

    fn apply(
        &self,
        evaluator: &mut dyn AnimationCurveEvaluator,
        time: f32,
        weight: f32,
        graph_node: AnimationNodeIndex,
    ) -> Result<(), AnimationEvaluationError> {
        let evaluator = evaluator
            .downcast_mut::<NwnAnimMeshCurveEvaluator>()
            .ok_or_else(|| {
                AnimationEvaluationError::InconsistentEvaluatorImplementation(TypeId::of::<
                    NwnAnimMeshCurveEvaluator,
                >())
            })?;
        evaluator.stack.push(WeightedAnimMeshPose {
            pose: self.sample_pose(time),
            weight,
            stack_node: graph_node,
            winner_weight: weight,
            winner_node: graph_node,
        });
        Ok(())
    }

    fn sample_clamped(&self, time: f32) -> Box<dyn Any> {
        Box::new(self.sample_pose(self.domain().clamp(time)))
    }
}

#[derive(Clone, Debug)]
struct WeightedAnimMeshPose {
    pose:          NwnAnimMeshPose,
    weight:        f32,
    stack_node:    AnimationNodeIndex,
    winner_weight: f32,
    winner_node:   AnimationNodeIndex,
}

#[derive(Default)]
struct NwnAnimMeshCurveEvaluator {
    stack: Vec<WeightedAnimMeshPose>,
    blend: Option<WeightedAnimMeshPose>,
}

impl AnimationCurveEvaluator for NwnAnimMeshCurveEvaluator {
    fn blend(&mut self, graph_node: AnimationNodeIndex) -> Result<(), AnimationEvaluationError> {
        self.combine(graph_node);
        Ok(())
    }

    fn add(&mut self, graph_node: AnimationNodeIndex) -> Result<(), AnimationEvaluationError> {
        let _ = graph_node;
        Err(
            AnimationEvaluationError::InconsistentEvaluatorImplementation(TypeId::of::<
                NwnAnimMeshCurveEvaluator,
            >()),
        )
    }

    fn push_blend_register(
        &mut self,
        weight: f32,
        graph_node: AnimationNodeIndex,
    ) -> Result<(), AnimationEvaluationError> {
        if let Some(mut value) = self.blend.take() {
            let scale = if value.weight.abs() <= f32::EPSILON {
                0.0
            } else {
                weight / value.weight
            };
            value.winner_weight *= scale;
            value.weight = weight;
            value.stack_node = graph_node;
            self.stack.push(value);
        }
        Ok(())
    }

    fn commit(&mut self, mut entity: AnimationEntityMut) -> Result<(), AnimationEvaluationError> {
        let Some(value) = self.stack.pop() else {
            return Ok(());
        };
        let mut pose = entity.get_mut::<NwnAnimMeshPose>().ok_or(
            AnimationEvaluationError::ComponentNotPresent(TypeId::of::<NwnAnimMeshPose>()),
        )?;
        if *pose != value.pose {
            *pose = value.pose;
        }
        self.stack.clear();
        self.blend = None;
        Ok(())
    }
}

impl NwnAnimMeshCurveEvaluator {
    fn combine(&mut self, graph_node: AnimationNodeIndex) {
        let Some(incoming) = self.stack.last() else {
            return;
        };
        if incoming.stack_node != graph_node {
            return;
        }
        let Some(incoming) = self.stack.pop() else {
            return;
        };
        self.blend = Some(match self.blend.take() {
            None => incoming,
            Some(current) => blend_animmesh(current, incoming),
        });
    }
}

fn blend_animmesh(
    mut current: WeightedAnimMeshPose,
    incoming: WeightedAnimMeshPose,
) -> WeightedAnimMeshPose {
    let total = current.weight + incoming.weight;
    let factor = if total.abs() <= f32::EPSILON {
        0.0
    } else {
        (incoming.weight / total).clamp(0.0, 1.0)
    };
    blend_arrays(
        &mut current.pose.positions,
        &incoming.pose.positions,
        factor,
    );
    blend_arrays(&mut current.pose.uvs, &incoming.pose.uvs, factor);
    if incoming.winner_weight > current.winner_weight
        || (incoming.winner_weight == current.winner_weight
            && incoming.winner_node.index() < current.winner_node.index())
    {
        current.pose.faces = incoming.pose.faces;
        current.winner_weight = incoming.winner_weight;
        current.winner_node = incoming.winner_node;
    }
    current.weight = total;
    current
}

trait AnimMeshValue: Copy {
    fn blend(self, other: Self, factor: f32) -> Self;
}

impl AnimMeshValue for [f32; 3] {
    fn blend(self, other: Self, factor: f32) -> Self {
        Vec3::from_array(self)
            .lerp(Vec3::from_array(other), factor)
            .to_array()
    }
}

impl AnimMeshValue for [f32; 2] {
    fn blend(self, other: Self, factor: f32) -> Self {
        Vec2::from_array(self)
            .lerp(Vec2::from_array(other), factor)
            .to_array()
    }
}

fn blend_arrays<T: AnimMeshValue>(current: &mut Vec<T>, incoming: &[T], factor: f32) {
    if current.len() != incoming.len() {
        if factor >= 0.5 {
            current.clear();
            current.extend_from_slice(incoming);
        }
        return;
    }
    for (current, incoming) in current.iter_mut().zip(incoming) {
        *current = current.blend(*incoming, factor);
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn sample_animmesh_frames<T: AnimMeshValue>(
    samples: &[Vec<T>],
    sample_period: Option<f32>,
    duration: f32,
    fallback: &[T],
    elapsed: f32,
) -> Vec<T> {
    if samples.is_empty() {
        return fallback.to_vec();
    }
    if let [sample] = samples {
        return sample.clone();
    }
    let count = samples.len() as f32;
    let period = sample_period
        .filter(|period| period.is_finite() && *period > f32::EPSILON)
        .unwrap_or_else(|| (duration / count).max(f32::EPSILON));
    let frame = elapsed.rem_euclid(period * count) / period;
    let current = (frame.floor() as usize).min(samples.len() - 1);
    let next = (current + 1) % samples.len();
    let factor = frame.fract();
    let Some(mut result) = samples.get(current).cloned() else {
        return fallback.to_vec();
    };
    let Some(next_sample) = samples.get(next) else {
        return result;
    };
    blend_arrays(&mut result, next_sample, factor);
    result
}

/// Metadata for one NWN animation compiled into a Bevy graph node.
#[derive(Clone, Debug, Reflect, VisitAssetDependencies)]
pub struct NwnAnimationClipInfo {
    /// Authored, case-preserving animation name.
    pub name:                String,
    /// Lowercase name used for deterministic NWN lookup.
    pub normalized_name:     String,
    /// Clip node in [`NwnAnimationCatalog::graph`].
    pub node:                AnimationNodeIndex,
    /// Shared Bevy animation clip.
    #[dependency]
    pub clip:                Handle<AnimationClip>,
    /// Authored clip length in seconds.
    pub duration:            f32,
    /// Authored default cross-fade duration in seconds.
    pub transition_duration: f32,
}

/// Immutable mapping from NWN animation names to ordinary Bevy assets.
#[derive(Asset, Reflect, Clone, Debug)]
pub struct NwnAnimationCatalog {
    /// Shared default graph containing every compiled clip.
    #[dependency]
    pub graph: Handle<AnimationGraph>,
    /// Compiled clips in stable source order.
    #[dependency]
    pub clips: Vec<NwnAnimationClipInfo>,
}

impl NwnAnimationCatalog {
    /// Creates a catalog from a generated graph and stable clip metadata.
    #[must_use]
    pub fn new(graph: Handle<AnimationGraph>, clips: Vec<NwnAnimationClipInfo>) -> Self {
        Self {
            graph,
            clips,
        }
    }

    /// Resolves an authored animation name case-insensitively.
    #[must_use]
    pub fn find(&self, name: &str) -> Option<&NwnAnimationClipInfo> {
        let normalized = name.to_ascii_lowercase();
        self.clips
            .iter()
            .find(|clip| clip.normalized_name == normalized)
    }

    /// Returns animation names in stable source order.
    pub fn names(&self) -> impl ExactSizeIterator<Item = &str> {
        self.clips.iter().map(|clip| clip.name.as_str())
    }

    /// Starts an NWN animation through Bevy's native transition/player state.
    ///
    /// The returned node index can be used with
    /// [`AnimationPlayer::animation_mut`] to configure repeat, speed, seek
    /// time, and other standard Bevy controls.
    pub fn play(
        &self,
        player: &mut AnimationPlayer,
        transitions: &mut AnimationTransitions,
        name: &str,
    ) -> Result<AnimationNodeIndex, NwnBevyError> {
        let clip = self.find(name).ok_or_else(|| {
            NwnBevyError::new(
                "play animation",
                format!(
                    "animation {name:?} was not found; available animations: {}",
                    self.names().collect::<Vec<_>>().join(", ")
                ),
                None,
            )
        })?;
        let duration = finite_non_negative(clip.transition_duration);
        if duration == 0.0 {
            // Avoid creating Bevy's zero-duration transition entry. The graph
            // still remains authoritative: this only selects its active node.
            player.stop_all();
            *transitions = AnimationTransitions::new();
        }
        transitions.play(player, clip.node, Duration::from_secs_f32(duration));
        Ok(clip.node)
    }
}

/// Component linking an NWN instance to its immutable animation catalog.
#[derive(Component, Clone, Debug, Reflect)]
#[reflect(Component, Clone)]
pub struct NwnAnimationCatalogHandle(pub Handle<NwnAnimationCatalog>);

/// Requests one native Bevy animation to start when the catalog dependency is
/// available on an instantiated [`WorldAsset`]. The marker is a one-shot
/// convenience adapter: applications can remove it before the first update or
/// use [`NwnAnimationCatalog::play`] directly for full control.
#[derive(Component, Clone, Debug, Default, Reflect)]
#[reflect(Component, Clone)]
pub struct NwnAnimationAutoPlay {
    /// Optional case-insensitive animation name. `None` uses NWN's `default`
    /// animation policy, then the first generated clip.
    pub animation: Option<String>,
}

/// Starts the one-shot native Bevy animation requested by
/// [`NwnAnimationAutoPlay`]. Catalogs may be loaded after the prefab world is
/// instantiated, so this system simply retains the marker until the asset is
/// available; it owns no clock or playback state.
pub fn start_nwn_initial_animation(
    mut commands: Commands,
    catalogs: Res<Assets<NwnAnimationCatalog>>,
    mut players: Query<(
        Entity,
        &NwnAnimationCatalogHandle,
        &mut AnimationPlayer,
        &mut AnimationTransitions,
        &NwnAnimationAutoPlay,
    )>,
) {
    for (entity, handle, mut player, mut transitions, request) in &mut players {
        let Some(catalog) = catalogs.get(&handle.0) else {
            continue;
        };
        let animation = request
            .animation
            .as_deref()
            .and_then(|name| catalog.find(name))
            .or_else(|| catalog.find("default"))
            .or_else(|| catalog.clips.first());
        let Some(animation) = animation else {
            commands.entity(entity).remove::<NwnAnimationAutoPlay>();
            continue;
        };
        let _ = catalog.play(&mut player, &mut transitions, animation.name.as_str());
        commands.entity(entity).remove::<NwnAnimationAutoPlay>();
    }
}

/// Disables the exceptional animmesh pose once Bevy has no active animation
/// contribution for its owning player. This restores the ordinary authored
/// mesh without introducing a second playback clock.
pub fn restore_idle_nwn_animmesh_poses(
    players: Query<&AnimationPlayer>,
    mut poses: Query<(&bevy::animation::AnimatedBy, &mut NwnAnimMeshPose)>,
) {
    for (animated_by, mut pose) in &mut poses {
        if pose.gpu_fallback
            && players
                .get(animated_by.0)
                .is_ok_and(AnimationPlayer::all_finished)
        {
            pose.gpu_fallback = false;
        }
    }
}

/// An NWN animation event dispatched through Bevy's observer system.
#[derive(AnimationEvent, Clone, Debug, Reflect)]
pub struct NwnAnimationEvent {
    /// Authored animation containing this event.
    pub animation: String,
    /// Authored event name, for example `footstep` or `attack`.
    pub name:      String,
    /// Authored event time in seconds.
    pub time:      f32,
}

/// Material properties evaluated by Bevy on an individual render primitive.
#[derive(Component, Clone, Copy, Debug, Reflect, PartialEq)]
#[reflect(Component, Clone)]
pub struct NwnMaterialAnimationChannels {
    /// RGB node/material color.
    pub color:             Vec3,
    /// Material opacity multiplier.
    pub alpha:             f32,
    /// RGB self-illumination color.
    pub self_illumination: Vec3,
    /// Material-side light multiplier.
    pub light_multiplier:  f32,
    /// Animated owning-node radius.
    pub radius:            f32,
}

/// Light properties evaluated by Bevy on an NWN light node.
#[derive(Component, Clone, Copy, Debug, Reflect, PartialEq)]
#[reflect(Component, Clone)]
pub struct NwnLightAnimationChannels {
    /// RGB light color.
    pub color:                 Vec3,
    /// Light influence radius.
    pub radius:                f32,
    /// Light intensity multiplier.
    pub multiplier:            f32,
    /// Authored shadow radius.
    pub shadow_radius:         f32,
    /// Offset along the light node's local Z axis.
    pub vertical_displacement: f32,
}

/// Emitter properties currently consumed by the native effects renderer.
#[derive(Component, Clone, Copy, Debug, Reflect, PartialEq)]
#[reflect(Component, Clone)]
pub struct NwnEmitterAnimationChannels {
    /// Emitter width.
    pub x_size:          f32,
    /// Emitter height.
    pub y_size:          f32,
    /// Particle births per second.
    pub birthrate:       f32,
    /// Particle lifetime in seconds.
    pub lifetime:        f32,
    /// Forward particle velocity.
    pub velocity:        f32,
    /// Symmetric random velocity contribution.
    pub random_velocity: f32,
    /// Emission cone spread.
    pub spread:          f32,
    /// Downward gravity strength.
    pub gravity:         f32,
    /// Velocity drag coefficient.
    pub drag:            f32,
    /// Particle size at birth.
    pub size_start:      f32,
    /// Particle size at death.
    pub size_end:        f32,
    /// Particle alpha at birth.
    pub alpha_start:     f32,
    /// Particle alpha at death.
    pub alpha_end:       f32,
    /// Particle RGB color at birth.
    pub color_start:     Vec3,
    /// Particle RGB color at death.
    pub color_end:       Vec3,
    /// Detonation controller value; consumers trigger on its rising edge.
    pub detonate:        f32,
}

/// Danglymesh properties evaluated by Bevy on the owning node.
#[derive(Component, Clone, Copy, Debug, Reflect, PartialEq)]
#[reflect(Component, Clone)]
pub struct NwnDanglyAnimationChannels {
    /// Maximum authored displacement.
    pub displacement: f32,
    /// Return-force/tightness value.
    pub tightness:    f32,
    /// Oscillation period in seconds.
    pub period:       f32,
}

/// Exact NWN scalar-key interpolation as a Bevy curve.
#[derive(Clone, Debug, Reflect)]
pub struct NwnScalarCurve {
    keys:       Vec<(f32, f32)>,
    duration:   f32,
    smoothstep: bool,
}

impl NwnScalarCurve {
    #[must_use]
    pub fn new(
        keys: impl IntoIterator<Item = (f32, f32)>,
        duration: f32,
        smoothstep: bool,
    ) -> Self {
        let mut keys = sanitize_keys(keys.into_iter().filter(|(_, value)| value.is_finite()));
        if keys.is_empty() {
            keys.push((0.0, 0.0));
        }
        Self {
            keys,
            duration: finite_duration(duration),
            smoothstep,
        }
    }

    #[must_use]
    pub fn constant(value: f32, duration: f32) -> Self {
        Self::new([(0.0, value)], duration, false)
    }
}

impl Curve<f32> for NwnScalarCurve {
    fn domain(&self) -> Interval {
        curve_domain(self.duration)
    }

    fn sample_unchecked(&self, time: f32) -> f32 {
        sample_keys(&self.keys, time, self.smoothstep, |left, right, factor| {
            left + (right - left) * factor
        })
    }
}

/// Exact NWN vector-key interpolation as a Bevy curve.
#[derive(Clone, Debug, Reflect)]
pub struct NwnVec3Curve {
    keys:       Vec<(f32, Vec3)>,
    duration:   f32,
    smoothstep: bool,
}

impl NwnVec3Curve {
    #[must_use]
    pub fn new(
        keys: impl IntoIterator<Item = (f32, Vec3)>,
        duration: f32,
        smoothstep: bool,
    ) -> Self {
        let mut keys = sanitize_keys(keys.into_iter().filter(|(_, value)| value.is_finite()));
        if keys.is_empty() {
            keys.push((0.0, Vec3::ZERO));
        }
        Self {
            keys,
            duration: finite_duration(duration),
            smoothstep,
        }
    }

    #[must_use]
    pub fn constant(value: Vec3, duration: f32) -> Self {
        Self::new([(0.0, value)], duration, false)
    }
}

impl Curve<Vec3> for NwnVec3Curve {
    fn domain(&self) -> Interval {
        curve_domain(self.duration)
    }

    fn sample_unchecked(&self, time: f32) -> Vec3 {
        sample_keys(&self.keys, time, self.smoothstep, Vec3::lerp)
    }
}

/// Exact NWN quaternion-key interpolation as a Bevy curve.
#[derive(Clone, Debug, Reflect)]
pub struct NwnQuatCurve {
    keys:       Vec<(f32, Quat)>,
    duration:   f32,
    smoothstep: bool,
}

impl NwnQuatCurve {
    #[must_use]
    pub fn new(
        keys: impl IntoIterator<Item = (f32, Quat)>,
        duration: f32,
        smoothstep: bool,
    ) -> Self {
        let mut keys = sanitize_keys(
            keys.into_iter()
                .map(|(time, value)| (time, normalize_quat(value))),
        );
        if keys.is_empty() {
            keys.push((0.0, Quat::IDENTITY));
        }
        let mut previous = None;
        for (_, value) in &mut keys {
            if previous.is_some_and(|previous: Quat| previous.dot(*value) < 0.0) {
                *value = -*value;
            }
            previous = Some(*value);
        }
        Self {
            keys,
            duration: finite_duration(duration),
            smoothstep,
        }
    }

    #[must_use]
    pub fn constant(value: Quat, duration: f32) -> Self {
        Self::new([(0.0, value)], duration, false)
    }
}

impl Curve<Quat> for NwnQuatCurve {
    fn domain(&self) -> Interval {
        curve_domain(self.duration)
    }

    fn sample_unchecked(&self, time: f32) -> Quat {
        sample_keys(&self.keys, time, self.smoothstep, Quat::slerp)
    }
}

fn sanitize_keys<T>(keys: impl IntoIterator<Item = (f32, T)>) -> Vec<(f32, T)> {
    let mut keys = keys
        .into_iter()
        .filter(|(time, _)| time.is_finite())
        .collect::<Vec<_>>();
    keys.sort_by(|left, right| left.0.total_cmp(&right.0));
    keys.dedup_by(|left, right| left.0 == right.0);
    keys
}

fn sample_keys<T: Copy>(
    keys: &[(f32, T)],
    time: f32,
    smoothstep: bool,
    interpolate: impl Fn(T, T, f32) -> T,
) -> T {
    let Some(&(first_time, first_value)) = keys.first() else {
        unreachable!("NWN animation curves always retain at least one key");
    };
    if time <= first_time || keys.len() == 1 {
        return first_value;
    }
    let Some(&(last_time, last_value)) = keys.last() else {
        unreachable!("NWN animation curves always retain at least one key");
    };
    if time >= last_time {
        return last_value;
    }
    for pair in keys.windows(2) {
        let [(start_time, start), (end_time, end)] = pair else {
            continue;
        };
        if time <= *end_time {
            let mut factor =
                ((time - start_time) / (end_time - start_time).max(f32::EPSILON)).clamp(0.0, 1.0);
            if smoothstep {
                factor = factor * factor * (3.0 - 2.0 * factor);
            }
            return interpolate(*start, *end, factor);
        }
    }
    last_value
}

fn curve_domain(duration: f32) -> Interval {
    Interval::new(0.0, finite_duration(duration)).unwrap_or(Interval::UNIT)
}

fn finite_duration(duration: f32) -> f32 {
    finite_non_negative(duration).max(f32::EPSILON)
}

fn finite_non_negative(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

fn normalize_quat(value: Quat) -> Quat {
    if value.is_finite() && value.length_squared() > f32::EPSILON {
        value.normalize()
    } else {
        Quat::IDENTITY
    }
}

#[cfg(test)]
mod tests {
    use bevy::{
        animation::{AnimatedBy, AnimationTargetId, graph::AnimationGraphHandle},
        asset::AssetPlugin,
    };

    use super::*;

    #[test]
    fn catalog_lookup_is_case_insensitive() {
        let catalog = NwnAnimationCatalog::new(
            Handle::default(),
            vec![NwnAnimationClipInfo {
                name:                "Walk".into(),
                normalized_name:     "walk".into(),
                node:                AnimationNodeIndex::new(1),
                clip:                Handle::default(),
                duration:            1.0,
                transition_duration: 0.25,
            }],
        );
        assert_eq!(
            catalog.find("WALK").map(|clip| clip.name.as_str()),
            Some("Walk")
        );
    }

    #[test]
    fn scalar_curve_matches_nwn_smoothstep() {
        let curve = NwnScalarCurve::new([(0.0, 0.0), (1.0, 1.0)], 1.0, true);
        assert!((curve.sample_unchecked(0.25) - 0.15625).abs() < 1.0e-6);
    }

    #[test]
    fn quaternion_curve_uses_shortest_path() {
        let rotation = Quat::from_rotation_z(1.0);
        let curve = NwnQuatCurve::new([(0.0, Quat::IDENTITY), (1.0, -rotation)], 1.0, false);
        assert!(curve.sample_unchecked(1.0).abs_diff_eq(rotation, 1.0e-5));
    }

    #[test]
    fn zero_duration_catalog_play_is_immediate() {
        let node = AnimationNodeIndex::new(2);
        let catalog = NwnAnimationCatalog::new(
            Handle::default(),
            vec![NwnAnimationClipInfo {
                name: "Idle".into(),
                normalized_name: "idle".into(),
                node,
                clip: Handle::default(),
                duration: 1.0,
                transition_duration: 0.0,
            }],
        );
        let mut player = AnimationPlayer::default();
        let mut transitions = AnimationTransitions::new();
        let selected = catalog
            .play(&mut player, &mut transitions, "IDLE")
            .expect("catalog animation should resolve");
        assert_eq!(selected, node);
        assert!(player.is_playing_animation(node));
    }

    #[test]
    fn animmesh_without_track_restores_authored_pose() {
        let base = NwnAnimMeshPose {
            gpu_fallback: false,
            positions:    vec![[1.0, 2.0, 3.0]],
            uvs:          vec![[0.25, 0.75]],
            faces:        vec![NwnAnimMeshFace {
                vertices: [0, 0, 0],
                uvs:      [0, 0, 0],
                material: 7,
            }],
        };
        let curve = NwnAnimMeshCurve::new(base.clone(), None, 1.0);
        assert_eq!(curve.sample_pose(0.5), base);
    }

    #[test]
    fn idle_bevy_player_disables_exceptional_animmesh_pose() {
        let mut world = World::new();
        let player = world.spawn(AnimationPlayer::default()).id();
        let primitive = world
            .spawn((
                AnimatedBy(player),
                NwnAnimMeshPose {
                    gpu_fallback: true,
                    ..NwnAnimMeshPose::default()
                },
            ))
            .id();
        let mut schedule = Schedule::default();
        schedule.add_systems(restore_idle_nwn_animmesh_poses);
        schedule.run(&mut world);
        assert!(
            world
                .get::<NwnAnimMeshPose>(primitive)
                .is_some_and(|pose| !pose.gpu_fallback)
        );
    }

    #[test]
    fn animmesh_blending_uses_weight_and_stable_face_winner() {
        let node_one = AnimationNodeIndex::new(1);
        let node_two = AnimationNodeIndex::new(2);
        let first = WeightedAnimMeshPose {
            pose:          NwnAnimMeshPose {
                gpu_fallback: true,
                positions:    vec![[0.0, 0.0, 0.0]],
                uvs:          vec![[0.0, 0.0]],
                faces:        vec![NwnAnimMeshFace {
                    vertices: [0; 3],
                    uvs:      [0; 3],
                    material: 1,
                }],
            },
            weight:        1.0,
            stack_node:    node_one,
            winner_weight: 1.0,
            winner_node:   node_one,
        };
        let second = WeightedAnimMeshPose {
            pose:          NwnAnimMeshPose {
                gpu_fallback: true,
                positions:    vec![[2.0, 0.0, 0.0]],
                uvs:          vec![[1.0, 0.0]],
                faces:        vec![NwnAnimMeshFace {
                    vertices: [0; 3],
                    uvs:      [0; 3],
                    material: 2,
                }],
            },
            weight:        1.0,
            stack_node:    node_two,
            winner_weight: 1.0,
            winner_node:   node_two,
        };
        let blended = blend_animmesh(first, second);
        assert_eq!(blended.pose.positions, vec![[1.0, 0.0, 0.0]]);
        assert_eq!(blended.pose.uvs, vec![[0.5, 0.0]]);
        assert_eq!(
            blended.pose.faces.first().map(|face| face.material),
            Some(1)
        );
    }

    #[test]
    fn bevy_graph_evaluates_the_animmesh_curve() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), AnimationPlugin));

        let target = AnimationTargetId::from_iter(["nwn", "animmesh"]);
        let base = NwnAnimMeshPose {
            gpu_fallback: false,
            positions:    vec![[0.0, 0.0, 0.0]],
            uvs:          vec![[0.0, 0.0]],
            faces:        vec![NwnAnimMeshFace {
                vertices: [0; 3],
                uvs:      [0; 3],
                material: 0,
            }],
        };
        let curve = NwnAnimMeshCurve {
            base:          base.clone(),
            gpu_fallback:  true,
            vertices:      vec![vec![[0.0, 0.0, 0.0]], vec![[2.0, 0.0, 0.0]]],
            uvs:           Vec::new(),
            faces:         Vec::new(),
            sample_period: Some(1.0),
            duration:      2.0,
        };
        let mut clip = AnimationClip::default();
        clip.set_duration(2.0);
        clip.add_variable_curve_to_target(target, curve.variable());
        let clip = app
            .world_mut()
            .resource_mut::<Assets<AnimationClip>>()
            .add(clip);
        let (graph, nodes) = AnimationGraph::from_clips([clip]);
        let graph = app
            .world_mut()
            .resource_mut::<Assets<AnimationGraph>>()
            .add(graph);
        let node = nodes.first().copied().unwrap();
        let mut player = AnimationPlayer::default();
        player.play(node).pause().seek_to(0.5);
        let root = app
            .world_mut()
            .spawn((player, AnimationGraphHandle(graph)))
            .id();
        let animated = app.world_mut().spawn((target, AnimatedBy(root), base)).id();

        app.update();
        app.update();

        let pose = app.world().get::<NwnAnimMeshPose>(animated).unwrap();
        assert_eq!(pose.positions, vec![[1.0, 0.0, 0.0]]);
    }
}
