//! Display particle/ribbon content and any light lens-flare metadata.

use std::error::Error;

mod support;

#[cfg(feature = "install")]
fn main() -> Result<(), Box<dyn Error>> {
    let args = support::Args::parse()?;
    let models = support::load_feature_models(
        &args,
        &[
            support::ModelFeature::LinkedEmitter,
            support::ModelFeature::LensFlare,
            support::ModelFeature::ExplosionChunks,
        ],
    )?;
    for model in &models {
        support::log_model_summary(model);
    }
    support::run_models(
        models,
        support::ViewerConfig::titled("nwnrs Bevy - ribbons, flares, chunks")
            .with_animation_policy(support::AnimationSelectionPolicy::First)
            .with_camera_path(support::CameraPath::orbit(1.0, 360)),
    )
}

#[cfg(not(feature = "install"))]
fn main() -> Result<(), Box<dyn Error>> {
    Err("ribbons_flares_chunks needs --features native,install".into())
}
