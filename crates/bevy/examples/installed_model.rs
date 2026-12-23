//! Open one installed model, defaulting to the small c_cat fixture.

use std::error::Error;

mod support;

#[cfg(feature = "install")]
fn main() -> Result<(), Box<dyn Error>> {
    let args = support::Args::parse()?;
    let model = support::load_model(&args, "c_cat")?;
    support::log_model_summary(&model);
    support::run_models(
        vec![model],
        support::ViewerConfig::titled("nwnrs Bevy - installed model")
            .with_animation_policy(support::AnimationSelectionPolicy::Static)
            .with_camera_path(support::CameraPath::sweep(-0.25, 0.25, 0.05, 0.05, 180)),
    )
}

#[cfg(not(feature = "install"))]
fn main() -> Result<(), Box<dyn Error>> {
    Err("installed_model needs --features native,install".into())
}
