//! Render the canonical NWN mesh path and expose independent index expansion.

use std::error::Error;

mod support;

#[cfg(feature = "install")]
fn main() -> Result<(), Box<dyn Error>> {
    let args = support::Args::parse()?;
    let model = support::load_presentable_model_with_any_feature(
        &args,
        &[
            support::ModelFeature::IndependentIndices,
            support::ModelFeature::MultipleUv,
            support::ModelFeature::VertexColors,
        ],
    )?;
    support::log_model_summary(&model);
    support::run_models(
        vec![model],
        support::ViewerConfig::titled("nwnrs Bevy - static geometry")
            .with_animation_policy(support::AnimationSelectionPolicy::Static)
            .with_camera_path(support::CameraPath::sweep(-0.35, 0.35, 0.08, 0.08, 180)),
    )
}

#[cfg(not(feature = "install"))]
fn main() -> Result<(), Box<dyn Error>> {
    Err("static_geometry needs --features native,install".into())
}
