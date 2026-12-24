//! Spawn 1,000 WorldAsset instances while sharing model sub-assets.

use std::error::Error;

mod support;

fn main() -> Result<(), Box<dyn Error>> {
    let args = support::Args::parse()?;
    let model = support::load_model(&args, "c_cat")?;
    support::run_models(
        vec![model],
        support::ViewerConfig {
            copies_per_model: 1_000,
            animation_policy: support::AnimationSelectionPolicy::Staggered,
            camera_path: None,
            ..support::ViewerConfig::titled("nwnrs Bevy - 1,000 shared instances")
        },
    )
}
