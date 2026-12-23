//! Find a shipped model with animmesh/TXI data and render it through Bevy.

use std::error::Error;

mod support;

#[cfg(feature = "install")]
fn main() -> Result<(), Box<dyn Error>> {
    let args = support::Args::parse()?;
    let models = support::load_feature_models(
        &args,
        &[
            support::ModelFeature::AnimMesh,
            support::ModelFeature::TxiCycle,
        ],
    )?;
    for model in &models {
        support::log_model_summary(model);
    }
    support::run_models(
        models,
        support::ViewerConfig::titled("nwnrs Bevy - animmesh and TXI")
            .with_animation_policy(support::AnimationSelectionPolicy::First)
            .with_camera_path(support::CameraPath::sweep(-0.45, 0.45, 0.12, 0.12, 240)),
    )
}

#[cfg(not(feature = "install"))]
fn main() -> Result<(), Box<dyn Error>> {
    Err("animmesh_and_txi needs --features native,install".into())
}
