//! Play an installed creature animation and exercise the skinning adapter.

use std::error::Error;

mod support;

#[cfg(feature = "install")]
fn main() -> Result<(), Box<dyn Error>> {
    let args = support::Args::parse()?;
    let model = support::load_model(&args, "a_ba2")?;
    support::log_model_summary(&model);
    support::run_models(
        vec![model],
        support::ViewerConfig::titled("nwnrs Bevy - animation and skinning")
            .with_animation_policy(support::AnimationSelectionPolicy::StrongestCoverage)
            .with_camera_path(support::CameraPath::orbit(0.5, 300)),
    )
}

#[cfg(not(feature = "install"))]
fn main() -> Result<(), Box<dyn Error>> {
    Err("animation_and_skinning needs --features native,install".into())
}
