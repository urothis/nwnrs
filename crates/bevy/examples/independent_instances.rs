//! Prove that two instances can share source assets while animating separately.

use std::error::Error;

mod support;

#[cfg(feature = "install")]
fn main() -> Result<(), Box<dyn Error>> {
    let args = support::Args::parse()?;
    let model = support::load_model(&args, "a_ba2")?;
    support::log_model_summary(&model);
    support::run_models(
        vec![model],
        support::ViewerConfig {
            copies_per_model: 2,
            animation_policy: support::AnimationSelectionPolicy::Staggered,
            camera_path: Some(support::CameraPath::orbit(0.5, 300)),
            ..support::ViewerConfig::titled("nwnrs Bevy - independent instances")
        },
    )
}

#[cfg(not(feature = "install"))]
fn main() -> Result<(), Box<dyn Error>> {
    Err("independent_instances needs --features native,install".into())
}
