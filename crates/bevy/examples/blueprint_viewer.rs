//! Load any supported installed blueprint as a reusable Bevy WorldAsset.

use std::error::Error;

mod support;

fn main() -> Result<(), Box<dyn Error>> {
    let args = support::Args::parse()?;
    let resource = args
        .resource
        .as_deref()
        .unwrap_or("nw_chicken.utc")
        .to_string();
    support::run_blueprint(
        resource,
        support::ViewerConfig::titled("nwnrs Bevy - blueprint viewer")
            .with_animation_policy(support::AnimationSelectionPolicy::DefaultThenFirst),
    )
}
