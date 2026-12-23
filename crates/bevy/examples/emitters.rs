//! Find and display an installed emitter model with deterministic simulation.

use std::error::Error;

mod support;

#[cfg(feature = "install")]
fn main() -> Result<(), Box<dyn Error>> {
    let args = support::Args::parse()?;
    let model = support::load_model_with_features(&args, &[support::ModelFeature::VisibleEmitter])?;
    support::log_model_summary(&model);
    support::run_models(
        vec![model],
        support::ViewerConfig::titled("nwnrs Bevy - emitters")
            .with_animation_policy(support::AnimationSelectionPolicy::First)
            .with_camera_path(support::CameraPath::orbit(1.0, 360)),
    )
}

#[cfg(not(feature = "install"))]
fn main() -> Result<(), Box<dyn Error>> {
    Err("emitters needs --features native,install".into())
}
