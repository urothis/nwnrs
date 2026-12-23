//! Show composed model trees, parent transforms, and attachment points.

use std::error::Error;

mod support;

#[cfg(feature = "install")]
fn main() -> Result<(), Box<dyn Error>> {
    let args = support::Args::parse()?;
    let model = support::load_model(&args, "a_ba_casts")?;
    support::log_model_summary(&model);
    support::run_models(
        vec![model],
        support::ViewerConfig::titled("nwnrs Bevy - hierarchy and attachments")
            .with_animation_policy(support::AnimationSelectionPolicy::DefaultThenFirst)
            .with_camera_path(support::CameraPath::sweep(-0.3, 0.3, 0.1, 0.1, 210)),
    )
}

#[cfg(not(feature = "install"))]
fn main() -> Result<(), Box<dyn Error>> {
    Err("hierarchy_and_attachments needs --features native,install".into())
}
