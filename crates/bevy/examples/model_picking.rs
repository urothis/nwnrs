//! Load an ordinary model suitable for Bevy's MeshRayCast and picking plugins.

use std::error::Error;

mod support;

fn main() -> Result<(), Box<dyn Error>> {
    let args = support::Args::parse()?;
    let model = support::load_model(&args, "c_cat")?;
    support::run_models(
        vec![model],
        support::ViewerConfig::titled("nwnrs Bevy - native model picking")
            .with_animation_policy(support::AnimationSelectionPolicy::Static)
            .with_mesh_raycast(),
    )
}
