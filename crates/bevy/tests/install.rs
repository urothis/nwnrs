//! Strict tests against the discovered NWN installation.

#![cfg(feature = "install")]

use std::error::Error;

use nwbevy::{NwnInstallConfig, NwnModelAssetLabel, parse_nwn_global_path};
use nwtypes::mdl::{NwnAppearanceOverrides, load_composed_scene_from_resman};

#[test]
#[ignore = "requires an installed copy of NWN:EE"]
fn installed_cat_composes_without_document_scene_layer() -> Result<(), Box<dyn Error>> {
    let snapshot = NwnInstallConfig::discover()?.build_snapshot()?;
    let mut resman = snapshot.new_resman();
    let model =
        load_composed_scene_from_resman(&mut resman, "c_cat", &NwnAppearanceOverrides::default())?;
    assert!(!model.scene.nodes.is_empty());
    assert_eq!(model.model_name.to_ascii_lowercase(), "c_cat");
    Ok(())
}

#[test]
fn canonical_model_world_label_is_stable() -> Result<(), Box<dyn Error>> {
    let canonical = parse_nwn_global_path(std::path::Path::new("global/c_cat.mdl"))?;
    assert_eq!(canonical.as_str(), "global/c_cat.mdl");
    let labeled = NwnModelAssetLabel::World.from_asset("nwn://global/c_cat.mdl");
    assert_eq!(labeled.to_string(), "nwn://global/c_cat.mdl#World");
    Ok(())
}
