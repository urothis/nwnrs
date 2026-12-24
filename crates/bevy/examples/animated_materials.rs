//! Drive animated alpha, node color, and self-illumination material state.

use std::error::Error;

mod support;

#[cfg(feature = "install")]
fn main() -> Result<(), Box<dyn Error>> {
    let args = support::Args::parse()?;
    let model =
        support::load_model_with_features(&args, &[support::ModelFeature::AnimatedMaterial])?;
    support::log_model_summary(&model);
    support::run_models(
        vec![model],
        support::ViewerConfig::titled("nwnrs Bevy - animated materials")
            .with_animation_policy(support::AnimationSelectionPolicy::DefaultThenFirst)
            .with_camera_path(support::CameraPath::orbit(0.75, 300)),
    )
}

#[cfg(not(feature = "install"))]
fn main() -> Result<(), Box<dyn Error>> {
    Err("animated_materials needs --features native,install".into())
}
