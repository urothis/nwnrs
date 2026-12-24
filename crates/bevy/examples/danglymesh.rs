//! Find and render a dangling mesh using the deterministic physics adapter.

use std::error::Error;

mod support;

#[cfg(feature = "install")]
fn main() -> Result<(), Box<dyn Error>> {
    let args = support::Args::parse()?;
    let model = support::load_feature_model(&args, support::ModelFeature::Dangly)?;
    support::log_model_summary(&model);
    support::run_models(
        vec![model],
        support::ViewerConfig::titled("nwnrs Bevy - danglymesh")
            .with_animation_policy(support::AnimationSelectionPolicy::First)
            .with_camera_path(support::CameraPath::sweep(-0.35, 0.35, 0.08, 0.08, 240)),
    )
}

#[cfg(not(feature = "install"))]
fn main() -> Result<(), Box<dyn Error>> {
    Err("danglymesh needs --features native,install".into())
}
