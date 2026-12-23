//! Exercise texture slots, TXI metadata, alpha, and NWN material flags.

use std::error::Error;

mod support;

#[cfg(feature = "install")]
fn main() -> Result<(), Box<dyn Error>> {
    let args = support::Args::parse()?;
    let models = support::load_feature_models(
        &args,
        &[
            support::ModelFeature::Alpha,
            support::ModelFeature::Additive,
            support::ModelFeature::SelfIllumination,
            support::ModelFeature::NormalOrEmissive,
            support::ModelFeature::Plt,
            support::ModelFeature::TxiCycle,
        ],
    )?;
    for model in &models {
        support::log_model_summary(model);
    }
    support::run_models(
        models,
        support::ViewerConfig::titled("nwnrs Bevy - material gallery")
            .with_animation_policy(support::AnimationSelectionPolicy::Static)
            .with_camera_path(support::CameraPath::orbit(1.0, 240)),
    )
}

#[cfg(not(feature = "install"))]
fn main() -> Result<(), Box<dyn Error>> {
    Err("material_gallery needs --features native,install".into())
}
