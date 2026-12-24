use std::{collections::BTreeSet, io::Cursor};

use nwtypes::{
    encoding::NwnTextContext,
    gff::prelude::{GffRoot, GffStruct, GffValue, gff_root_from_json_bytes, read_gff_root},
    resman::{CachePolicy, Res, ResMan, ResRef, ResType, ResolvedResRef},
    twoda::prelude::{TwoDa, as_2da},
};

use crate::mdl::{
    MODEL_RES_TYPE, ModelDiagnostic, ModelDiagnosticKind, ModelError, ModelResult, NwnAnimation,
    NwnAppearanceOverrides, NwnScene, apply_appearance_overrides,
};

const INVENTORY_SLOT_MASK_HEAD: i32 = 1;
const INVENTORY_SLOT_MASK_CHEST: i32 = 2;
const INVENTORY_SLOT_MASK_BOOTS: i32 = 4;
const INVENTORY_SLOT_MASK_ARMS: i32 = 8;
const INVENTORY_SLOT_MASK_RIGHT_HAND: i32 = 16;
const INVENTORY_SLOT_MASK_LEFT_HAND: i32 = 32;
const INVENTORY_SLOT_MASK_CLOAK: i32 = 64;
const INVENTORY_SLOT_MASK_LEFT_RING: i32 = 128;
const INVENTORY_SLOT_MASK_RIGHT_RING: i32 = 256;
const INVENTORY_SLOT_MASK_NECK: i32 = 512;
const INVENTORY_SLOT_MASK_BELT: i32 = 1024;

/// NWN resource type id for item blueprints (`UTI`).
pub const ITEM_BLUEPRINT_RES_TYPE: ResType = ResType(2025);
/// NWN resource type id for player character files (`BIC`).
///
/// A BIC uses the same creature appearance/paperdoll data vocabulary as a UTC,
/// but is a saved player-character record rather than an authored creature
/// blueprint. Keeping the resource identity separate lets callers choose the
/// appropriate semantic editor while sharing the renderer.
pub const PLAYER_CHARACTER_RES_TYPE: ResType = ResType(2015);
/// NWN resource type id for creature blueprints (`UTC`).
pub const CREATURE_BLUEPRINT_RES_TYPE: ResType = ResType(2027);
/// NWN resource type id for door blueprints (`UTD`).
pub const DOOR_BLUEPRINT_RES_TYPE: ResType = ResType(2042);
/// NWN resource type id for placeable blueprints (`UTP`).
pub const PLACEABLE_BLUEPRINT_RES_TYPE: ResType = ResType(2044);
/// NWN resource type id for waypoint blueprints (`UTW`).
///
/// Waypoint blueprints are toolset-facing records. Unlike placed waypoint
/// markers in a GIT, their appearance is resolved through the toolset-only
/// `waypoint.2da` table.
pub const WAYPOINT_BLUEPRINT_RES_TYPE: ResType = ResType(2058);

/// A composed NWN scene tree with explicit attachment points and suppressed
/// base-geometry nodes.
#[derive(Debug, Clone, PartialEq)]
pub struct NwnComposedScene {
    /// Source model name.
    pub model_name:            String,
    /// Scene data for this model.
    pub scene:                 NwnScene,
    /// Node names whose base geometry should be excluded when flattening.
    pub hidden_geometry_nodes: Vec<String>,
    /// Child scenes attached to specific node names.
    pub attachments:           Vec<NwnSceneAttachment>,
    /// Appearance selections used for this specific model tree, including PLT
    /// palette rows needed by faithful texture decoding.
    pub appearance_overrides:  NwnAppearanceOverrides,
}

/// Child model attached to a scene node.
#[derive(Debug, Clone, PartialEq)]
pub struct NwnSceneAttachment {
    /// Target node name on the parent scene.
    pub target_node_name: String,
    /// Referenced child model name.
    pub model_name:       String,
    /// Loaded child scene tree.
    pub scene:            Box<NwnComposedScene>,
}

/// Blueprint categories that have a renderable visual representation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NwnBlueprintKind {
    /// Player character file (`BIC`).
    Bic,
    /// Creature blueprint (`UTC`).
    Creature,
    /// Door blueprint (`UTD`).
    Door,
    /// Placeable blueprint (`UTP`).
    Placeable,
    /// Item blueprint (`UTI`).
    Item,
    /// Waypoint blueprint (`UTW`).
    Waypoint,
}

impl NwnBlueprintKind {
    /// Resolves a blueprint category from its NWN resource type.
    #[must_use]
    pub const fn from_res_type(res_type: ResType) -> Option<Self> {
        match res_type {
            PLAYER_CHARACTER_RES_TYPE => Some(Self::Bic),
            CREATURE_BLUEPRINT_RES_TYPE => Some(Self::Creature),
            DOOR_BLUEPRINT_RES_TYPE => Some(Self::Door),
            PLACEABLE_BLUEPRINT_RES_TYPE => Some(Self::Placeable),
            ITEM_BLUEPRINT_RES_TYPE => Some(Self::Item),
            WAYPOINT_BLUEPRINT_RES_TYPE => Some(Self::Waypoint),
            _ => None,
        }
    }

    /// Returns the NWN resource type for this blueprint category.
    #[must_use]
    pub const fn res_type(self) -> ResType {
        match self {
            Self::Bic => PLAYER_CHARACTER_RES_TYPE,
            Self::Creature => CREATURE_BLUEPRINT_RES_TYPE,
            Self::Door => DOOR_BLUEPRINT_RES_TYPE,
            Self::Placeable => PLACEABLE_BLUEPRINT_RES_TYPE,
            Self::Item => ITEM_BLUEPRINT_RES_TYPE,
            Self::Waypoint => WAYPOINT_BLUEPRINT_RES_TYPE,
        }
    }

    /// Returns the canonical lowercase resource extension.
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Bic => "bic",
            Self::Creature => "utc",
            Self::Door => "utd",
            Self::Placeable => "utp",
            Self::Item => "uti",
            Self::Waypoint => "utw",
        }
    }
}

/// Fully resolved visual models for one NWN blueprint.
///
/// A vector is used because composite item blueprints can author independent
/// bottom, middle, and top models rather than one attachment hierarchy.
#[derive(Debug, Clone, PartialEq)]
pub struct NwnBlueprintVisual {
    /// Blueprint category.
    pub kind:          NwnBlueprintKind,
    /// Resource name when loaded through a resource manager.
    pub resource_name: Option<String>,
    /// All model trees required to display the blueprint.
    pub models:        Vec<NwnComposedScene>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PlayerCreatureFamily {
    base_model_name: String,
    model_prefix:    String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CreaturePartAttachment {
    node_name:            String,
    model_name:           String,
    appearance_overrides: NwnAppearanceOverrides,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct EquippedPaperdoll {
    armor:        Option<EquippedArmorVisual>,
    helmet:       Option<EquippedItemVisual>,
    right_hand:   Vec<EquippedItemVisual>,
    left_hand:    Vec<EquippedItemVisual>,
    cloak:        Option<EquippedItemVisual>,
    neck:         Option<EquippedItemVisual>,
    belt:         Option<EquippedItemVisual>,
    boots:        Option<EquippedBootVisual>,
    gloves:       Option<EquippedPartVisual>,
    bracers:      Option<EquippedPartVisual>,
    left_ring:    Option<EquippedPartVisual>,
    right_ring:   Option<EquippedPartVisual>,
    hidden_parts: BTreeSet<String>,
    diagnostics:  Vec<ModelDiagnostic>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct EquippedItemVisual {
    model_name:           String,
    appearance_overrides: NwnAppearanceOverrides,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct EquippedPartVisual {
    model_number:         u32,
    appearance_overrides: NwnAppearanceOverrides,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct EquippedBootVisual {
    foot_model_number:    Option<u32>,
    shin_model_number:    Option<u32>,
    leg_model_number:     Option<u32>,
    appearance_overrides: NwnAppearanceOverrides,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct EquippedArmorVisual {
    parts:                std::collections::BTreeMap<String, u32>,
    robe_model_number:    Option<u32>,
    appearance_overrides: NwnAppearanceOverrides,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BaseItemInfo {
    model_type:         Option<u32>,
    item_class:         Option<String>,
    default_model:      Option<u32>,
    default_model_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CloakModelInfo {
    model_number: u32,
    hidden_parts: BTreeSet<String>,
}

/// Loads one NWN model from `resman`, applies appearance overrides, and
/// resolves authored `refmodel` attachments into a composed scene tree.
pub fn load_composed_scene_from_resman(
    resman: &mut ResMan,
    model_name: &str,
    overrides: &NwnAppearanceOverrides,
) -> ModelResult<NwnComposedScene> {
    let text_context = resman.text_context();
    load_composed_scene_with_stack(
        resman,
        model_name,
        overrides,
        text_context,
        &mut BTreeSet::new(),
    )
}

/// Composes a model after its primary MDL payload has already been parsed by
/// the caller.
///
/// Asset systems such as Bevy provide the primary resource bytes directly to
/// their loader. This entry point keeps that parse authoritative and uses the
/// [`ResMan`] only for supermodels and reference attachments. The resulting
/// composition is otherwise identical to [`load_composed_scene_from_resman`].
pub fn load_composed_scene_from_primary(
    resman: &mut ResMan,
    model_name: &str,
    primary_scene: NwnScene,
    overrides: &NwnAppearanceOverrides,
) -> ModelResult<NwnComposedScene> {
    let text_context = resman.text_context();
    let normalized_name = model_name.trim().to_ascii_lowercase();
    let mut loading = BTreeSet::new();
    loading.insert(normalized_name);
    compose_scene_with_primary(
        resman,
        model_name,
        primary_scene,
        overrides,
        text_context,
        &mut loading,
    )
}

fn compose_scene_with_primary(
    resman: &mut ResMan,
    model_name: &str,
    primary_scene: NwnScene,
    overrides: &NwnAppearanceOverrides,
    text_context: NwnTextContext,
    loading: &mut BTreeSet<String>,
) -> ModelResult<NwnComposedScene> {
    let mut scene = if overrides.slots.is_empty() && overrides.plt_rows.is_empty() {
        primary_scene
    } else {
        apply_appearance_overrides(&primary_scene, overrides)
    };
    let supermodel_name = scene
        .supermodel
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty() && !name.eq_ignore_ascii_case("null"))
        .filter(|name| !name.eq_ignore_ascii_case(model_name))
        .map(str::to_string);
    if let Some(supermodel_name) = supermodel_name {
        let supermodel = load_scene_with_supermodels(
            resman,
            &supermodel_name,
            overrides,
            text_context,
            loading,
        )?;
        inherit_supermodel_animations(&mut scene, &supermodel);
    }

    let mut attachments = Vec::new();
    for node in &scene.nodes {
        let Some(reference_model) = node
            .reference
            .as_ref()
            .and_then(|reference| reference.model.as_deref())
        else {
            continue;
        };
        let child = load_composed_scene_with_stack(
            resman,
            reference_model,
            overrides,
            text_context,
            loading,
        )?;
        attachments.push(NwnSceneAttachment {
            target_node_name: node.name.clone(),
            model_name:       reference_model.to_string(),
            scene:            Box::new(child),
        });
    }

    Ok(NwnComposedScene {
        model_name: model_name.to_string(),
        scene,
        hidden_geometry_nodes: Vec::new(),
        attachments,
        appearance_overrides: overrides.clone(),
    })
}

fn load_composed_scene_with_stack(
    resman: &mut ResMan,
    model_name: &str,
    overrides: &NwnAppearanceOverrides,
    text_context: NwnTextContext,
    loading: &mut BTreeSet<String>,
) -> ModelResult<NwnComposedScene> {
    let normalized_name = model_name.trim().to_ascii_lowercase();
    if !loading.insert(normalized_name.clone()) {
        return Err(ModelError::msg(format!(
            "reference-model cycle detected while loading {model_name}.mdl"
        )));
    }
    let scene = load_scene_from_resman_with_overrides(resman, model_name, overrides, text_context)?;
    let mut attachments = Vec::new();
    for node in &scene.nodes {
        let Some(reference_model) = node
            .reference
            .as_ref()
            .and_then(|reference| reference.model.as_deref())
        else {
            continue;
        };
        attachments.push(NwnSceneAttachment {
            target_node_name: node.name.clone(),
            model_name:       reference_model.to_string(),
            scene:            Box::new(load_composed_scene_with_stack(
                resman,
                reference_model,
                overrides,
                text_context,
                loading,
            )?),
        });
    }

    loading.remove(&normalized_name);
    Ok(NwnComposedScene {
        model_name: model_name.to_string(),
        scene,
        hidden_geometry_nodes: Vec::new(),
        attachments,
        appearance_overrides: overrides.clone(),
    })
}

/// Composes an equipped player creature from one parsed `UTC` blueprint and
/// resolves all attached model parts into a composed scene tree.
///
/// # Errors
///
/// Returns [`ModelError`] if the appearance cannot be resolved or a model fails
/// to load.
pub fn compose_player_creature_from_utc(
    resman: &mut ResMan,
    root: &GffRoot,
) -> ModelResult<NwnComposedScene> {
    let text_context = resman.text_context();
    let Some(appearance) = creature_appearance_row_from_blueprint(resman, root)? else {
        return Err(ModelError::msg(
            "UTC does not resolve to a player appearance row",
        ));
    };
    let table = load_twoda(resman, "appearance", text_context)?;
    let Some(row) = twoda_row_index_for_appearance(&table, appearance) else {
        return Err(ModelError::msg(format!(
            "appearance.2da is missing row {appearance}"
        )));
    };
    let Some(race_token) = table
        .cell(row, "RACE")
        .map(|value| value.trim().to_string())
    else {
        return Err(ModelError::msg("appearance row is missing RACE"));
    };
    let model_type = table
        .cell(row, "MODELTYPE")
        .map(|value| value.trim().to_ascii_uppercase())
        .unwrap_or_default();
    if model_type != "P" && !is_player_appearance_token(race_token.as_str()) {
        return Err(ModelError::msg(format!(
            "appearance row {appearance} does not resolve to a player creature"
        )));
    }

    let Some(family) = player_creature_family_from_blueprint(resman, root, race_token.as_str())?
    else {
        return Err(ModelError::msg("failed to resolve player creature family"));
    };
    let creature_overrides = creature_paperdoll_appearance_overrides(root);
    let equipped = resolve_equipped_paperdoll(resman, root, &family)?;

    assemble_player_creature(resman, root, &family, &creature_overrides, &equipped)
}

/// Builds a player character's appearance from a BIC record. BIC and UTC share
/// the same GFF fields for body parts, palettes, cloaks and equipment, so both
/// use the UTC composer. The scene still identifies the source as BIC.
///
/// # Errors
///
/// Returns [`ModelError`] if appearance lookup fails or a required model or
/// dependency cannot load.
pub fn compose_player_creature_from_bic(
    resman: &mut ResMan,
    root: &GffRoot,
) -> ModelResult<NwnComposedScene> {
    compose_player_creature_from_utc(resman, root).map_err(|error| {
        ModelError::msg(format!("BIC player-character composition failed: {error}"))
    })
}

fn assemble_player_creature(
    resman: &mut ResMan,
    root: &GffRoot,
    family: &PlayerCreatureFamily,
    creature_overrides: &NwnAppearanceOverrides,
    equipped: &EquippedPaperdoll,
) -> ModelResult<NwnComposedScene> {
    let mut model = load_composed_scene_from_resman(
        resman,
        family.base_model_name.as_str(),
        creature_overrides,
    )?;
    model.scene.diagnostics.extend(equipped.diagnostics.clone());
    let attachments =
        build_player_creature_part_attachments(resman, root, family, creature_overrides, equipped)?;
    model.hidden_geometry_nodes = hidden_geometry_nodes_for_attachments(&attachments);
    for attachment in attachments {
        model.attachments.push(NwnSceneAttachment {
            target_node_name: attachment.node_name.clone(),
            model_name:       attachment.model_name.clone(),
            scene:            Box::new(load_composed_scene_from_resman(
                resman,
                attachment.model_name.as_str(),
                &attachment.appearance_overrides,
            )?),
        });
    }
    Ok(model)
}

/// Loads a `UTC` blueprint from `resman` by resource name and composes it into
/// an equipped player-creature scene tree.
///
/// # Errors
///
/// Returns [`ModelError`] if the blueprint cannot be loaded or the creature
/// cannot be composed.
pub fn compose_player_creature_from_resman(
    resman: &mut ResMan,
    blueprint_name: &str,
) -> ModelResult<NwnComposedScene> {
    let text_context = resman.text_context();
    let root = load_gff_root_from_resman(resman, blueprint_name, "utc", text_context)?
        .ok_or_else(|| ModelError::msg(format!("utc not found in ResMan: {blueprint_name}.utc")))?;
    compose_player_creature_from_utc(resman, &root)
}

/// Loads blueprint preview models through [`ResMan`]. Player creatures use the
/// paperdoll composer. NPCs, doors and placeables use 2DA appearance rows. Each
/// part of a composite item gets its own model tree.
///
/// # Errors
///
/// Returns [`ModelError`] for the wrong blueprint type, an invalid appearance
/// row or a missing model.
pub fn compose_blueprint_visual_from_root(
    resman: &mut ResMan,
    kind: NwnBlueprintKind,
    root: &GffRoot,
) -> ModelResult<NwnBlueprintVisual> {
    let text_context = resman.text_context();
    let expected_type = match kind {
        NwnBlueprintKind::Bic => "BIC",
        NwnBlueprintKind::Creature => "UTC",
        NwnBlueprintKind::Door => "UTD",
        NwnBlueprintKind::Placeable => "UTP",
        NwnBlueprintKind::Item => "UTI",
        NwnBlueprintKind::Waypoint => "UTW",
    };
    if !root.file_type.trim().eq_ignore_ascii_case(expected_type) {
        return Err(ModelError::msg(format!(
            "expected {expected_type} blueprint, got {:?}",
            root.file_type
        )));
    }

    let models = match kind {
        NwnBlueprintKind::Bic => {
            vec![compose_player_creature_from_bic(resman, root)?]
        }
        NwnBlueprintKind::Creature => {
            vec![compose_creature_visual_from_utc(
                resman,
                root,
                text_context,
            )?]
        }
        NwnBlueprintKind::Door => {
            let appearance = gff_u32_any(&root.root, &["Appearance"])
                .ok_or_else(|| ModelError::msg("UTD is missing Appearance"))?;
            vec![load_door_appearance_model(
                resman,
                appearance as usize,
                text_context,
            )?]
        }
        NwnBlueprintKind::Placeable => {
            let appearance = gff_u32_any(&root.root, &["Appearance"])
                .ok_or_else(|| ModelError::msg("UTP is missing Appearance"))?;
            vec![load_appearance_model(
                resman,
                "placeables",
                appearance as usize,
                "ModelName",
                &item_plt_appearance_overrides(&root.root),
                text_context,
            )?]
        }
        NwnBlueprintKind::Item => compose_item_visual_from_uti(resman, root, text_context)?,
        NwnBlueprintKind::Waypoint => {
            let appearance = gff_u32_any(&root.root, &["Appearance"])
                .ok_or_else(|| ModelError::msg("UTW is missing Appearance"))?;
            vec![load_waypoint_appearance_model(
                resman,
                appearance as usize,
                text_context,
            )?]
        }
    };

    Ok(NwnBlueprintVisual {
        kind,
        resource_name: None,
        models,
    })
}

/// Loads and resolves every model needed to preview one blueprint resource.
///
/// # Errors
///
/// Returns [`ModelError`] when the blueprint is missing, malformed, or has an
/// unresolved visual dependency.
pub fn compose_blueprint_visual_from_resman(
    resman: &mut ResMan,
    kind: NwnBlueprintKind,
    blueprint_name: &str,
) -> ModelResult<NwnBlueprintVisual> {
    let text_context = resman.text_context();
    let root = load_gff_root_from_resman(resman, blueprint_name, kind.extension(), text_context)?
        .ok_or_else(|| {
        ModelError::msg(format!(
            "blueprint not found in ResMan: {blueprint_name}.{}",
            kind.extension()
        ))
    })?;
    let mut visual = compose_blueprint_visual_from_root(resman, kind, &root)?;
    visual.resource_name = Some(blueprint_name.to_string());
    Ok(visual)
}

fn compose_creature_visual_from_utc(
    resman: &mut ResMan,
    root: &GffRoot,
    text_context: NwnTextContext,
) -> ModelResult<NwnComposedScene> {
    let appearance = creature_appearance_row_from_blueprint(resman, root)?
        .ok_or_else(|| ModelError::msg("UTC has no resolvable appearance"))?;
    let table = load_twoda(resman, "appearance", text_context)?;
    let row = twoda_row_index_for_appearance(&table, appearance)
        .ok_or_else(|| ModelError::msg(format!("appearance.2da is missing row {appearance}")))?;
    let race_token = table
        .cell(row, "RACE")
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty() && value != "****")
        .ok_or_else(|| ModelError::msg(format!("appearance row {appearance} has no RACE")))?;
    let model_type = table
        .cell(row, "MODELTYPE")
        .map(|value| value.trim().to_ascii_uppercase())
        .unwrap_or_default();

    if model_type == "P" || is_player_appearance_token(&race_token) {
        compose_player_creature_from_utc(resman, root)
    } else {
        let mut scene = load_composed_scene_from_resman(
            resman,
            &race_token,
            &creature_paperdoll_appearance_overrides(root),
        )?;
        append_non_player_equipment(resman, root, &mut scene)?;
        Ok(scene)
    }
}

/// Attaches equipment to an NPC or monster. Resolves UTI entries in the GIT or
/// UTC `Equip_ItemList` and adds weapons, torches, shields or helmets only
/// where the model has a matching hand or head node.
fn append_non_player_equipment(
    resman: &mut ResMan,
    root: &GffRoot,
    scene: &mut NwnComposedScene,
) -> ModelResult<()> {
    let Some(entries) = root
        .root
        .get_field("Equip_ItemList")
        .map(nwtypes::gff::GffField::value)
        .and_then(gff_list)
    else {
        return Ok(());
    };

    for entry in entries {
        let target_candidates: &[&str] = match entry.id {
            INVENTORY_SLOT_MASK_HEAD => &["head", "head_g", "headhook", "head_hook"],
            INVENTORY_SLOT_MASK_RIGHT_HAND => {
                &["rhand", "rhand_g", "r_hand", "right_hand", "hand_r"]
            }
            INVENTORY_SLOT_MASK_LEFT_HAND => &["lhand", "lhand_g", "l_hand", "left_hand", "hand_l"],
            _ => continue,
        };
        let item_root = equipment_item_root(resman, entry)?;
        let item_models =
            match compose_item_visual_from_uti(resman, &item_root, resman.text_context()) {
                Ok(models) => models,
                Err(error) => {
                    scene.scene.diagnostics.push(ModelDiagnostic {
                        kind:    ModelDiagnosticKind::UnsupportedValue,
                        message: format!(
                            "equipped item in slot {} has no usable visual: {error}",
                            entry.id
                        ),
                    });
                    continue;
                }
            };
        for item in item_models {
            if !attach_to_first_matching_node(scene, target_candidates, &item) {
                scene.scene.diagnostics.push(ModelDiagnostic {
                    kind:    ModelDiagnosticKind::MissingParent,
                    message: format!(
                        "equipped model {} cannot find a compatible attachment node for slot {}",
                        item.model_name, entry.id
                    ),
                });
            }
        }
    }
    Ok(())
}

fn attach_to_first_matching_node(
    scene: &mut NwnComposedScene,
    target_candidates: &[&str],
    item: &NwnComposedScene,
) -> bool {
    if let Some(target_node_name) = target_candidates.iter().find(|candidate| {
        scene
            .scene
            .nodes
            .iter()
            .any(|node| node.name.eq_ignore_ascii_case(candidate))
    }) {
        let model_name = item.model_name.clone();
        scene.attachments.push(NwnSceneAttachment {
            target_node_name: (*target_node_name).to_string(),
            model_name,
            scene: Box::new(item.clone()),
        });
        return true;
    }
    for attachment in &mut scene.attachments {
        if attach_to_first_matching_node(&mut attachment.scene, target_candidates, item) {
            return true;
        }
    }
    false
}

fn load_appearance_model(
    resman: &mut ResMan,
    table_name: &str,
    appearance: usize,
    column: &str,
    overrides: &NwnAppearanceOverrides,
    text_context: NwnTextContext,
) -> ModelResult<NwnComposedScene> {
    let table = load_twoda(resman, table_name, text_context)?;
    let row = twoda_row_index_for_appearance(&table, appearance)
        .ok_or_else(|| ModelError::msg(format!("{table_name}.2da is missing row {appearance}")))?;
    let model_name = table
        .cell(row, column)
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty() && value != "****")
        .ok_or_else(|| {
            ModelError::msg(format!(
                "{table_name}.2da row {appearance} has no {column} model"
            ))
        })?;
    load_composed_scene_from_resman(resman, &model_name, overrides)
}

fn load_door_appearance_model(
    resman: &mut ResMan,
    appearance: usize,
    text_context: NwnTextContext,
) -> ModelResult<NwnComposedScene> {
    // The runtime doortypes.2da table is present in the install, but its rows
    // describe collision/animation metadata and do not consistently carry a
    // render model. Generic door appearances are the authoritative visual
    // catalog (ModelName), as used by the Prelude GIT. Keep the legacy table
    // as a first attempt for custom modules that do populate it, then fall
    // back to the generic catalog.
    let mut failures = Vec::new();
    for (table_name, column) in [("doortypes", "Model"), ("genericdoors", "ModelName")] {
        match load_appearance_model(
            resman,
            table_name,
            appearance,
            column,
            &NwnAppearanceOverrides::default(),
            text_context,
        ) {
            Ok(model) => return Ok(model),
            Err(error) => failures.push(format!("{table_name}.{column}: {error}")),
        }
    }
    Err(ModelError::msg(format!(
        "door appearance {appearance} has no renderable model ({})",
        failures.join("; ")
    )))
}

/// Looks up a waypoint model in `waypoint.2da` by row label, then by position.
/// Prefers `Model` and `ModelName` but also accepts common toolset and EE
/// column aliases.
fn load_waypoint_appearance_model(
    resman: &mut ResMan,
    appearance: usize,
    text_context: NwnTextContext,
) -> ModelResult<NwnComposedScene> {
    let table = load_twoda(resman, "waypoint", text_context)?;
    let row = twoda_row_index_for_appearance(&table, appearance)
        .ok_or_else(|| ModelError::msg(format!("waypoint.2da is missing row {appearance}")))?;
    let model_name = [
        "Model",
        "ModelName",
        "ModelResRef",
        "NWN_Model",
        "NWN_ModelName",
    ]
    .into_iter()
    .find_map(|column| {
        table.cell(row, column).filter(|value| {
            let value = value.trim();
            !value.is_empty() && !value.eq_ignore_ascii_case("****")
        })
    })
    .ok_or_else(|| {
        ModelError::msg(format!(
            "waypoint.2da row {appearance} has no display model (expected Model or ModelName)"
        ))
    })?;
    load_composed_scene_from_resman(
        resman,
        model_name.trim(),
        &NwnAppearanceOverrides::default(),
    )
}

fn compose_item_visual_from_uti(
    resman: &mut ResMan,
    root: &GffRoot,
    text_context: NwnTextContext,
) -> ModelResult<Vec<NwnComposedScene>> {
    let base_item = gff_u32_any(&root.root, &["BaseItem"])
        .ok_or_else(|| ModelError::msg("UTI is missing BaseItem"))?;
    let info = base_item_info(resman, base_item as usize)?
        .ok_or_else(|| ModelError::msg(format!("baseitems.2da is missing row {base_item}")))?;
    if info.model_type == Some(3) {
        return Ok(vec![compose_armor_item_preview(
            resman,
            root,
            text_context,
        )?]);
    }
    let item_class = info.item_class.as_deref().ok_or_else(|| {
        ModelError::msg(format!("baseitems.2da row {base_item} has no ItemClass"))
    })?;
    let default_model = info.default_model.filter(|value| *value > 0);
    let mut parts = match info.model_type {
        Some(2) => [
            (
                "b",
                item_model_part_including_zero(root, "ModelPart1").or(default_model),
            ),
            (
                "m",
                item_model_part_including_zero(root, "ModelPart2").or(default_model),
            ),
            (
                "t",
                item_model_part_including_zero(root, "ModelPart3").or(default_model),
            ),
        ]
        .into_iter()
        .filter_map(|(part, number)| {
            number.map(|number| format!("{item_class}_{part}_{number:03}"))
        })
        .collect::<Vec<_>>(),
        Some(1) => item_model_part_including_zero(root, "ModelPart1")
            .or(default_model)
            .map(|number| vec![format!("helm_{number:03}")])
            .unwrap_or_default(),
        _ => item_model_part_including_zero(root, "ModelPart1")
            .or(default_model)
            .map(|number| vec![format!("{item_class}_{number:03}")])
            .unwrap_or_default(),
    };
    if parts.is_empty()
        && let Some(default_model_name) = &info.default_model_name
    {
        parts.push(default_model_name.clone());
    }
    if parts.is_empty() {
        return Err(ModelError::msg(format!(
            "UTI base item {base_item} has no renderable model parts"
        )));
    }
    let overrides = item_plt_appearance_overrides(&root.root);
    parts
        .into_iter()
        .map(|model_name| load_composed_scene_from_resman(resman, &model_name, &overrides))
        .collect()
}

fn compose_armor_item_preview(
    resman: &mut ResMan,
    armor_root: &GffRoot,
    text_context: NwnTextContext,
) -> ModelResult<NwnComposedScene> {
    let appearance_table = load_twoda(resman, "appearance", text_context)?;
    let phenotype_table = load_twoda(resman, "phenotype", text_context)?;
    let phenotype_digit = default_player_phenotype_digit(&phenotype_table, 0);
    let mut candidates = (0..appearance_table.len())
        .filter_map(|row| {
            let model_type_value = appearance_table.cell(row, "MODELTYPE")?;
            let race_value = appearance_table.cell(row, "RACE")?;
            let model_type = model_type_value.trim();
            let race = race_value.trim();
            if !model_type.eq_ignore_ascii_case("P") && !is_player_appearance_token(race) {
                return None;
            }
            let race_letter = race.chars().next()?.to_ascii_lowercase();
            let model_name = player_creature_model_prefix('m', race_letter, phenotype_digit);
            let appearance = appearance_table
                .row_label(row)
                .and_then(|label| label.trim().parse::<u32>().ok())
                .unwrap_or_else(|| u32::try_from(row).unwrap_or_default());
            Some((race_letter != 'h', appearance, model_name))
        })
        .collect::<Vec<_>>();
    candidates.sort_by_key(|candidate| candidate.0);
    let (appearance, model_name) = candidates
        .into_iter()
        .find_map(|(_fallback, appearance, model_name)| {
            first_existing_model_candidate(resman, std::slice::from_ref(&model_name))
                .map(|_| (appearance, model_name))
        })
        .ok_or_else(|| {
            ModelError::msg("no installed player creature model is available for armor preview")
        })?;

    let mut preview = GffRoot::new("UTC ");
    preview
        .put_value("Appearance_Type", GffValue::Dword(appearance))
        .map_err(|error| ModelError::msg(format!("build armor preview appearance: {error}")))?;
    preview
        .put_value("Gender", GffValue::Byte(0))
        .map_err(|error| ModelError::msg(format!("build armor preview gender: {error}")))?;
    preview
        .put_value("Phenotype", GffValue::Dword(0))
        .map_err(|error| ModelError::msg(format!("build armor preview phenotype: {error}")))?;
    let family = PlayerCreatureFamily {
        base_model_name: model_name.clone(),
        model_prefix:    model_name,
    };
    let armor = equipped_armor_visual_from_item(resman, armor_root)?.ok_or_else(|| {
        ModelError::msg("armor UTI did not contain any representable armor visual data")
    })?;
    let equipped = EquippedPaperdoll {
        armor: Some(armor),
        ..Default::default()
    };
    let overrides = creature_paperdoll_appearance_overrides(&preview);
    assemble_player_creature(resman, &preview, &family, &overrides, &equipped)
}

fn load_scene_from_resman_with_overrides(
    resman: &mut ResMan,
    model_name: &str,
    overrides: &NwnAppearanceOverrides,
    text_context: NwnTextContext,
) -> ModelResult<NwnScene> {
    let mut loading = BTreeSet::new();
    load_scene_with_supermodels(resman, model_name, overrides, text_context, &mut loading)
}

fn load_scene_with_supermodels(
    resman: &mut ResMan,
    model_name: &str,
    overrides: &NwnAppearanceOverrides,
    text_context: NwnTextContext,
    loading: &mut BTreeSet<String>,
) -> ModelResult<NwnScene> {
    let normalized_name = model_name.to_ascii_lowercase();
    if !loading.insert(normalized_name.clone()) {
        return Err(ModelError::msg(format!(
            "supermodel cycle detected while loading {model_name}.mdl"
        )));
    }
    let resref = ResRef::new(model_name.to_string(), MODEL_RES_TYPE)
        .map_err(|error| ModelError::msg(format!("invalid mdl resref {model_name}: {error}")))?;
    let res = resman
        .get(&resref)
        .ok_or_else(|| ModelError::msg(format!("model not found in ResMan: {model_name}.mdl")))?;
    let mut scene = apply_appearance_overrides(
        &NwnScene::from_auto_res(&res, CachePolicy::Use, text_context)?,
        overrides,
    );
    let supermodel_name = scene
        .supermodel
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty() && !name.eq_ignore_ascii_case("null"))
        .filter(|name| !name.eq_ignore_ascii_case(model_name))
        .map(str::to_string);
    if let Some(supermodel_name) = supermodel_name {
        let supermodel = load_scene_with_supermodels(
            resman,
            &supermodel_name,
            overrides,
            text_context,
            loading,
        )?;
        inherit_supermodel_animations(&mut scene, &supermodel);
    }
    loading.remove(&normalized_name);
    Ok(scene)
}

/// Inherits animations from an already-resolved supermodel into `scene`.
///
/// Locally authored animations win by name. Inherited node tracks are matched
/// case-insensitively, the supermodel root is remapped to the child root, and
/// inherited translation keys honor the child's `setanimationscale` value.
/// Returns the number of inherited animations added.
pub fn inherit_supermodel_animations(scene: &mut NwnScene, supermodel: &NwnScene) -> usize {
    let child_root = scene_root_index(scene);
    let super_root_name = scene_root_index(supermodel)
        .and_then(|index| supermodel.nodes.get(index))
        .map(|node| node.name.clone())
        .unwrap_or_else(|| supermodel.name.clone());
    let animation_scale = scene.animation_scale.unwrap_or(1.0);
    let inherited = supermodel
        .animations
        .iter()
        .filter(|animation| {
            !scene
                .animations
                .iter()
                .any(|local| local.name.eq_ignore_ascii_case(&animation.name))
        })
        .filter_map(|animation| {
            remap_supermodel_animation(
                scene,
                animation,
                super_root_name.as_str(),
                child_root,
                animation_scale,
            )
        })
        .collect::<Vec<_>>();
    let added = inherited.len();
    scene.animations.extend(inherited);
    added
}

fn scene_root_index(scene: &NwnScene) -> Option<usize> {
    scene
        .nodes
        .iter()
        .position(|node| node.parent.is_none() && node.name.eq_ignore_ascii_case(&scene.name))
        .or_else(|| scene.nodes.iter().position(|node| node.parent.is_none()))
}

fn remap_supermodel_animation(
    scene: &NwnScene,
    animation: &NwnAnimation,
    super_root_name: &str,
    child_root: Option<usize>,
    animation_scale: f32,
) -> Option<NwnAnimation> {
    let mut inherited = animation.clone();
    inherited.model_name = scene.name.clone();
    inherited.node_tracks = animation
        .node_tracks
        .iter()
        .filter_map(|source_track| {
            let target_index = if source_track
                .target_name
                .eq_ignore_ascii_case(super_root_name)
            {
                child_root
            } else {
                scene.nodes.iter().position(|node| {
                    node.name
                        .eq_ignore_ascii_case(source_track.target_name.as_str())
                })
            }?;
            let mut track = source_track.clone();
            track.target_node = Some(target_index);
            track.target_name = scene.nodes.get(target_index)?.name.clone();
            if animation_scale != 1.0 {
                for key in &mut track.transform.translation_keys {
                    for value in &mut key.value {
                        *value *= animation_scale;
                    }
                }
            }
            Some(track)
        })
        .collect();
    inherited.root_node = animation
        .root_name
        .as_deref()
        .and_then(|name| {
            if name.eq_ignore_ascii_case(super_root_name) {
                child_root
            } else {
                scene
                    .nodes
                    .iter()
                    .position(|node| node.name.eq_ignore_ascii_case(name))
            }
        })
        .or(child_root);
    inherited.root_name = inherited
        .root_node
        .and_then(|index| scene.nodes.get(index))
        .map(|node| node.name.clone());
    (!inherited.node_tracks.is_empty()).then_some(inherited)
}

fn creature_appearance_row_from_blueprint(
    resman: &mut ResMan,
    root: &GffRoot,
) -> ModelResult<Option<usize>> {
    if let Some(appearance) = gff_u32_any(
        &root.root,
        &["Appearance_Type", "AppearanceType", "Appearance"],
    ) {
        return Ok(Some(appearance as usize));
    }

    let Some(race) = gff_u32_any(&root.root, &["Race", "Subrace", "RacialType"]) else {
        return Ok(None);
    };
    racialtype_appearance_row(resman, race as usize)
}

fn player_creature_family_from_blueprint(
    resman: &mut ResMan,
    root: &GffRoot,
    race_token: &str,
) -> ModelResult<Option<PlayerCreatureFamily>> {
    let gender = gff_u32_any(&root.root, &["Gender"]).unwrap_or(0);
    let gender_token = match gender {
        1 => 'f',
        _ => 'm',
    };
    let race_token = race_token.trim().to_ascii_lowercase();
    let Some(race_letter) = race_token.chars().next().filter(char::is_ascii_alphabetic) else {
        return Ok(None);
    };
    let phenotype = gff_u32_any(&root.root, &["Phenotype"]).unwrap_or(0);
    let phenotype_digit = player_creature_phenotype_digit(resman, phenotype as usize)?;
    let model_prefix = player_creature_model_prefix(gender_token, race_letter, phenotype_digit);
    Ok(Some(PlayerCreatureFamily {
        base_model_name: model_prefix.clone(),
        model_prefix,
    }))
}

fn player_creature_phenotype_digit(resman: &mut ResMan, phenotype: usize) -> ModelResult<u8> {
    let table = load_twoda(resman, "phenotype", resman.text_context())?;
    Ok(default_player_phenotype_digit(&table, phenotype))
}

fn player_creature_model_prefix(
    gender_token: char,
    race_letter: char,
    phenotype_digit: u8,
) -> String {
    format!(
        "p{gender_token}{}{phenotype_digit}",
        race_letter.to_ascii_lowercase()
    )
}

fn default_player_phenotype_digit(table: &TwoDa, phenotype: usize) -> u8 {
    let Some(row) = twoda_row_index_for_appearance(table, phenotype) else {
        return 0;
    };
    table
        .cell(row, "DefaultPhenoType")
        .and_then(|value| value.trim().parse::<u8>().ok())
        .unwrap_or(0)
}

fn build_player_creature_part_attachments(
    resman: &mut ResMan,
    root: &GffRoot,
    family: &PlayerCreatureFamily,
    creature_overrides: &NwnAppearanceOverrides,
    equipped: &EquippedPaperdoll,
) -> ModelResult<Vec<CreaturePartAttachment>> {
    let mut attachments = Vec::new();
    let armor_overrides = equipped.armor.as_ref().map_or_else(
        || creature_overrides.clone(),
        |armor| merged_appearance_overrides(creature_overrides, &armor.appearance_overrides),
    );
    let equipped_part_overrides = equipped_player_part_overrides(equipped);
    let capart = load_twoda(resman, "capart", resman.text_context())?;
    for row in 0..capart.len() {
        let Some(model_stem_value) = capart.cell(row, "MDLNAME") else {
            continue;
        };
        let Some(node_name_value) = capart.cell(row, "NODENAME") else {
            continue;
        };
        let model_stem = model_stem_value.trim();
        let node_name = node_name_value.trim();
        let model_stem_key = model_stem.to_ascii_uppercase();
        if equipped.hidden_parts.contains(&model_stem_key) {
            continue;
        }
        if model_stem.eq_ignore_ascii_case("robe") {
            if let Some(robe_model_number) = equipped
                .armor
                .as_ref()
                .and_then(|armor| armor.robe_model_number)
            {
                attachments.push(CreaturePartAttachment {
                    node_name:            "rootdummy".to_string(),
                    model_name:           format!(
                        "{}_robe{robe_model_number:03}",
                        family.model_prefix
                    ),
                    appearance_overrides: armor_overrides.clone(),
                });
            }
            continue;
        }
        if model_stem.is_empty()
            || model_stem == "****"
            || node_name.is_empty()
            || node_name == "****"
            || node_name.eq_ignore_ascii_case("root")
        {
            continue;
        }
        let (model_number, appearance_overrides) =
            if let Some(visual) = equipped_part_overrides.get(&model_stem_key) {
                (
                    visual.model_number,
                    merged_appearance_overrides(creature_overrides, &visual.appearance_overrides),
                )
            } else if let Some(model_number) = equipped
                .armor
                .as_ref()
                .and_then(|armor| armor.parts.get(&model_stem_key).copied())
            {
                (model_number, armor_overrides.clone())
            } else {
                (
                    creature_body_part_model_number(
                        &root.root,
                        creature_body_part_field_aliases(model_stem),
                    )
                    .unwrap_or(1),
                    creature_overrides.clone(),
                )
            };
        if model_number == 0 {
            continue;
        }
        attachments.push(CreaturePartAttachment {
            node_name: node_name.to_string(),
            model_name: format!(
                "{}_{}{:03}",
                family.model_prefix,
                model_stem.to_ascii_lowercase(),
                model_number
            ),
            appearance_overrides,
        });
    }

    // Creature records use `Appearance_Head` for the head variation.  A few
    // toolset/exporter variants use the older `BodyPart_Head` or the runtime
    // `HeadVariation` spelling, so accept all of them before falling back to
    // the first authored head model.
    let head_model_number = creature_body_part_model_number(
        &root.root,
        &["Appearance_Head", "BodyPart_Head", "HeadVariation", "Head"],
    )
    .unwrap_or(1);
    if head_model_number > 0 {
        attachments.push(CreaturePartAttachment {
            node_name:            "head_g".to_string(),
            model_name:           format!("{}_head{:03}", family.model_prefix, head_model_number),
            appearance_overrides: creature_overrides.clone(),
        });
    }

    if !equipped.hidden_parts.contains("TAIL")
        && let Some(tail_model) = appearance_model_name_from_named_twoda(
            resman,
            "tailmodel",
            usize::try_from(
                gff_u32_any(&root.root, &["Tail", "Tail_New", "TailVariation"]).unwrap_or(0),
            )
            .unwrap_or_default(),
            "MODEL",
        )?
    {
        attachments.push(CreaturePartAttachment {
            node_name:            "tail".to_string(),
            model_name:           tail_model,
            appearance_overrides: creature_overrides.clone(),
        });
    }
    if !equipped.hidden_parts.contains("WINGS")
        && let Some(wing_model) = appearance_model_name_from_named_twoda(
            resman,
            "wingmodel",
            usize::try_from(
                gff_u32_any(&root.root, &["Wings", "Wings_New", "WingVariation"]).unwrap_or(0),
            )
            .unwrap_or_default(),
            "MODEL",
        )?
    {
        attachments.push(CreaturePartAttachment {
            node_name:            "wings".to_string(),
            model_name:           wing_model,
            appearance_overrides: creature_overrides.clone(),
        });
    }
    if let Some(neck) = equipped.neck.as_ref() {
        attachments.push(CreaturePartAttachment {
            node_name:            "neck_g".to_string(),
            model_name:           neck.model_name.clone(),
            appearance_overrides: neck.appearance_overrides.clone(),
        });
    }
    if let Some(belt) = equipped.belt.as_ref() {
        attachments.push(CreaturePartAttachment {
            node_name:            "belt_g".to_string(),
            model_name:           belt.model_name.clone(),
            appearance_overrides: belt.appearance_overrides.clone(),
        });
    }
    if let Some(cloak) = equipped.cloak.as_ref() {
        attachments.push(CreaturePartAttachment {
            node_name:            "rootdummy".to_string(),
            model_name:           cloak.model_name.clone(),
            appearance_overrides: cloak.appearance_overrides.clone(),
        });
    }
    if let Some(helmet) = equipped.helmet.as_ref() {
        attachments.push(CreaturePartAttachment {
            node_name:            "head".to_string(),
            model_name:           helmet.model_name.clone(),
            appearance_overrides: merged_appearance_overrides(
                creature_overrides,
                &helmet.appearance_overrides,
            ),
        });
    }
    for right_hand in &equipped.right_hand {
        attachments.push(CreaturePartAttachment {
            node_name:            "rhand".to_string(),
            model_name:           right_hand.model_name.clone(),
            appearance_overrides: right_hand.appearance_overrides.clone(),
        });
    }
    for left_hand in &equipped.left_hand {
        attachments.push(CreaturePartAttachment {
            node_name:            "lhand".to_string(),
            model_name:           left_hand.model_name.clone(),
            appearance_overrides: left_hand.appearance_overrides.clone(),
        });
    }

    Ok(attachments)
}

fn hidden_geometry_nodes_for_attachments(attachments: &[CreaturePartAttachment]) -> Vec<String> {
    let mut hidden = Vec::new();
    for attachment in attachments {
        if attachment.node_name.eq_ignore_ascii_case("head") {
            continue;
        }
        if !hidden
            .iter()
            .any(|existing: &String| existing.eq_ignore_ascii_case(attachment.node_name.as_str()))
        {
            hidden.push(attachment.node_name.clone());
        }
    }
    hidden
}

/// Loads an equipped-item template and overlays the instance fields.
///
/// GIT equipment entries frequently contain a complete inline UTI record
/// while their template resource is absent from a module archive. The inline
/// values are authoritative (and can include appearance/model parts), so
/// preserve them even when a named template cannot be resolved.
fn equipment_item_root(resman: &mut ResMan, entry: &GffStruct) -> ModelResult<GffRoot> {
    let resref = gff_string_any(
        entry,
        &["EquippedRes", "TemplateResRef", "ResRef", "ItemResRef"],
    );
    let mut item_root = match resref.as_deref() {
        Some(resref) => load_gff_root_from_resman(resman, resref, "uti", resman.text_context())?
            .unwrap_or_else(|| GffRoot::new("UTI ")),
        None => GffRoot::new("UTI "),
    };
    for (label, field) in entry.fields() {
        item_root
            .root
            .put_field(label.clone(), field.clone())
            .map_err(|error| {
                ModelError::msg(format!("overlay equipped item field {label}: {error}"))
            })?;
    }
    Ok(item_root)
}

fn resolve_equipped_paperdoll(
    resman: &mut ResMan,
    root: &GffRoot,
    family: &PlayerCreatureFamily,
) -> ModelResult<EquippedPaperdoll> {
    let mut equipped = EquippedPaperdoll::default();
    let Some(entries) = root
        .root
        .get_field("Equip_ItemList")
        .map(nwtypes::gff::GffField::value)
        .and_then(gff_list)
    else {
        return Ok(equipped);
    };

    for entry in entries {
        // GIT exports disagree on the equipped-resource field name, and the
        // complete inline item is authoritative after local appearance edits.
        let item_root = equipment_item_root(resman, entry)?;
        match entry.id {
            INVENTORY_SLOT_MASK_CHEST => {
                if let Some(armor) = equipped_armor_visual_from_item(resman, &item_root)? {
                    equipped.armor = Some(armor);
                }
            }
            INVENTORY_SLOT_MASK_HEAD => {
                equipped.helmet = equipped_held_item_visual_from_item(resman, &item_root)?;
            }
            INVENTORY_SLOT_MASK_RIGHT_HAND => {
                match equipped_held_item_visuals_from_item(resman, &item_root) {
                    Ok(visuals) => equipped.right_hand = visuals,
                    Err(error) => equipped.diagnostics.push(ModelDiagnostic {
                        kind:    ModelDiagnosticKind::UnsupportedValue,
                        message: format!("right-hand equipment has no usable visual: {error}"),
                    }),
                }
            }
            INVENTORY_SLOT_MASK_LEFT_HAND => {
                match equipped_held_item_visuals_from_item(resman, &item_root) {
                    Ok(visuals) => equipped.left_hand = visuals,
                    Err(error) => equipped.diagnostics.push(ModelDiagnostic {
                        kind:    ModelDiagnosticKind::UnsupportedValue,
                        message: format!("left-hand equipment has no usable visual: {error}"),
                    }),
                }
            }
            INVENTORY_SLOT_MASK_BOOTS => {
                equipped.boots = equipped_boot_visual_from_item(resman, &item_root, family)?;
            }
            INVENTORY_SLOT_MASK_ARMS => {
                let Some(base_item) = gff_u32(
                    item_root
                        .root
                        .get_field("BaseItem")
                        .map(nwtypes::gff::GffField::value),
                ) else {
                    continue;
                };
                let Some(base_item_info) = base_item_info(resman, base_item as usize)? else {
                    continue;
                };
                match base_item_info.item_class.as_deref() {
                    Some("it_glove") => {
                        equipped.gloves = equipped_symmetric_part_visual_from_item(
                            resman, &item_root, family, "HAND",
                        );
                    }
                    Some("it_bracer") => {
                        equipped.bracers = equipped_symmetric_part_visual_from_item(
                            resman, &item_root, family, "FORE",
                        );
                    }
                    _ => {}
                }
            }
            INVENTORY_SLOT_MASK_CLOAK => {
                if let Some((cloak, hidden_parts)) =
                    equipped_cloak_visual_from_item(resman, &item_root, family)?
                {
                    equipped.hidden_parts = hidden_parts;
                    equipped.cloak = Some(cloak);
                }
            }
            INVENTORY_SLOT_MASK_LEFT_RING => {
                equipped.left_ring =
                    equipped_single_part_visual_from_item(resman, &item_root, family, "HANDL");
            }
            INVENTORY_SLOT_MASK_RIGHT_RING => {
                equipped.right_ring =
                    equipped_single_part_visual_from_item(resman, &item_root, family, "HANDR");
            }
            INVENTORY_SLOT_MASK_NECK => {
                equipped.neck =
                    equipped_family_accessory_visual_from_item(resman, &item_root, family, "neck");
            }
            INVENTORY_SLOT_MASK_BELT => {
                equipped.belt =
                    equipped_family_accessory_visual_from_item(resman, &item_root, family, "belt");
            }
            _ => {}
        }
    }

    Ok(equipped)
}

fn equipped_armor_visual_from_item(
    resman: &mut ResMan,
    root: &GffRoot,
) -> ModelResult<Option<EquippedArmorVisual>> {
    let Some(base_item) = gff_u32(
        root.root
            .get_field("BaseItem")
            .map(nwtypes::gff::GffField::value),
    ) else {
        return Ok(None);
    };
    if base_item_info(resman, base_item as usize)?.and_then(|info| info.model_type) != Some(3) {
        return Ok(None);
    }

    let mut armor = EquippedArmorVisual::default();
    for model_stem in [
        "FOOTR", "FOOTL", "SHINR", "SHINL", "LEGR", "LEGL", "PELVIS", "CHEST", "BELT", "NECK",
        "FORER", "FOREL", "BICEPR", "BICEPL", "SHOR", "SHOL", "HANDR", "HANDL",
    ] {
        if let Some(model_number) =
            creature_body_part_model_number(&root.root, armor_part_field_aliases(model_stem))
                .filter(|value| *value > 0)
        {
            armor.parts.insert(model_stem.to_string(), model_number);
        }
    }
    if let Some(robe_model_number) =
        creature_body_part_model_number(&root.root, &["ArmorPart_Robe"]).filter(|value| *value > 0)
    {
        armor.robe_model_number = Some(robe_model_number);
    }
    armor.appearance_overrides = item_plt_appearance_overrides(&root.root);

    Ok(Some(armor))
}

fn equipped_held_item_visual_from_item(
    resman: &mut ResMan,
    root: &GffRoot,
) -> ModelResult<Option<EquippedItemVisual>> {
    let Some(base_item) = gff_u32(
        root.root
            .get_field("BaseItem")
            .map(nwtypes::gff::GffField::value),
    ) else {
        return Ok(None);
    };
    let Some(base_item_info) = base_item_info(resman, base_item as usize)? else {
        return Ok(None);
    };
    let Some(model_name) = held_item_model_name(resman, root, &base_item_info) else {
        return Ok(None);
    };
    Ok(Some(EquippedItemVisual {
        model_name,
        appearance_overrides: item_plt_appearance_overrides(&root.root),
    }))
}

fn equipped_held_item_visuals_from_item(
    resman: &mut ResMan,
    root: &GffRoot,
) -> ModelResult<Vec<EquippedItemVisual>> {
    let overrides = item_plt_appearance_overrides(&root.root);
    let models = compose_item_visual_from_uti(resman, root, resman.text_context())?;
    Ok(models
        .into_iter()
        .map(|model| EquippedItemVisual {
            model_name:           model.model_name,
            appearance_overrides: overrides.clone(),
        })
        .collect())
}

fn equipped_boot_visual_from_item(
    resman: &mut ResMan,
    root: &GffRoot,
    family: &PlayerCreatureFamily,
) -> ModelResult<Option<EquippedBootVisual>> {
    let Some(base_item) = gff_u32(
        root.root
            .get_field("BaseItem")
            .map(nwtypes::gff::GffField::value),
    ) else {
        return Ok(None);
    };
    let Some(base_item_info) = base_item_info(resman, base_item as usize)? else {
        return Ok(None);
    };
    if base_item_info.item_class.as_deref() != Some("it_boots") {
        return Ok(None);
    }
    let mut visual = EquippedBootVisual {
        appearance_overrides: item_plt_appearance_overrides(&root.root),
        ..Default::default()
    };
    visual.foot_model_number = item_model_part(root, "ModelPart1")
        .filter(|value| player_part_model_exists(resman, family, "FOOTR", *value));
    visual.shin_model_number = item_model_part(root, "ModelPart2")
        .filter(|value| player_part_model_exists(resman, family, "SHINR", *value));
    visual.leg_model_number = item_model_part(root, "ModelPart3")
        .filter(|value| player_part_model_exists(resman, family, "LEGR", *value));
    if visual.foot_model_number.is_none()
        && visual.shin_model_number.is_none()
        && visual.leg_model_number.is_none()
    {
        return Ok(None);
    }
    Ok(Some(visual))
}

fn equipped_symmetric_part_visual_from_item(
    resman: &mut ResMan,
    root: &GffRoot,
    family: &PlayerCreatureFamily,
    stem_prefix: &str,
) -> Option<EquippedPartVisual> {
    let model_number = item_model_part(root, "ModelPart1")?;
    if !player_part_model_exists(resman, family, &format!("{stem_prefix}R"), model_number) {
        return None;
    }
    Some(EquippedPartVisual {
        model_number,
        appearance_overrides: item_plt_appearance_overrides(&root.root),
    })
}

fn equipped_single_part_visual_from_item(
    resman: &mut ResMan,
    root: &GffRoot,
    family: &PlayerCreatureFamily,
    stem: &str,
) -> Option<EquippedPartVisual> {
    let model_number = item_model_part(root, "ModelPart1")?;
    if !player_part_model_exists(resman, family, stem, model_number) {
        return None;
    }
    Some(EquippedPartVisual {
        model_number,
        appearance_overrides: item_plt_appearance_overrides(&root.root),
    })
}

fn equipped_family_accessory_visual_from_item(
    resman: &mut ResMan,
    root: &GffRoot,
    family: &PlayerCreatureFamily,
    stem: &str,
) -> Option<EquippedItemVisual> {
    let model_part = item_model_part(root, "ModelPart1")?;
    let model_name = format!("{}_{stem}{model_part:03}", family.model_prefix);
    first_existing_model_candidate(resman, std::slice::from_ref(&model_name))?;
    Some(EquippedItemVisual {
        model_name,
        appearance_overrides: item_plt_appearance_overrides(&root.root),
    })
}

fn equipped_cloak_visual_from_item(
    resman: &mut ResMan,
    root: &GffRoot,
    family: &PlayerCreatureFamily,
) -> ModelResult<Option<(EquippedItemVisual, BTreeSet<String>)>> {
    let Some(cloak_appearance) = item_model_part(root, "ModelPart1") else {
        return Ok(None);
    };
    let cloak_table = load_twoda(resman, "cloakmodel", resman.text_context())?;
    let Some(info) = cloak_model_info(&cloak_table, cloak_appearance) else {
        return Ok(None);
    };
    let model_name = format!("{}_cloak_{:03}", family.model_prefix, info.model_number);
    if first_existing_model_candidate(resman, std::slice::from_ref(&model_name)).is_none() {
        return Ok(None);
    }
    Ok(Some((
        EquippedItemVisual {
            model_name,
            appearance_overrides: item_plt_appearance_overrides(&root.root),
        },
        info.hidden_parts,
    )))
}

fn base_item_info(resman: &mut ResMan, base_item: usize) -> ModelResult<Option<BaseItemInfo>> {
    let table = load_twoda(resman, "baseitems", resman.text_context())?;
    let Some(row) = twoda_row_index_for_appearance(&table, base_item) else {
        return Ok(None);
    };
    let default_model = table
        .cell(row, "DefaultModel")
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty() && !value.eq_ignore_ascii_case("****"));
    Ok(Some(BaseItemInfo {
        model_type:         table
            .cell(row, "ModelType")
            .and_then(|value| value.trim().parse::<u32>().ok()),
        item_class:         table
            .cell(row, "ItemClass")
            .map(|value| value.trim().to_ascii_lowercase())
            .filter(|value| !value.is_empty() && value != "****"),
        default_model:      default_model
            .as_deref()
            .and_then(|value| value.parse::<u32>().ok()),
        default_model_name: default_model.filter(|value| value.parse::<u32>().is_err()),
    }))
}

fn cloak_model_info(table: &TwoDa, appearance: u32) -> Option<CloakModelInfo> {
    let row = twoda_row_index_for_appearance(table, appearance as usize)?;
    let model_number = table
        .cell(row, "MODEL")
        .and_then(|value| value.trim().parse::<u32>().ok())
        .filter(|value| *value > 0)?;
    let mut hidden_parts = BTreeSet::new();
    if twoda_truthy_cell(table, row, "HIDEWING") {
        hidden_parts.insert("WINGS".to_string());
    }
    if twoda_truthy_cell(table, row, "HIDETAIL") {
        hidden_parts.insert("TAIL".to_string());
    }
    if twoda_truthy_cell(table, row, "HIDESHOL") {
        hidden_parts.insert("SHOL".to_string());
    }
    if twoda_truthy_cell(table, row, "HIDESHOR") {
        hidden_parts.insert("SHOR".to_string());
    }
    Some(CloakModelInfo {
        model_number,
        hidden_parts,
    })
}

fn twoda_truthy_cell(table: &TwoDa, row: usize, column: &str) -> bool {
    table
        .cell(row, column)
        .is_some_and(|value| matches!(value.trim(), "1" | "true" | "TRUE"))
}

fn item_model_part(root: &GffRoot, field: &str) -> Option<u32> {
    gff_u32(
        root.root
            .get_field(field)
            .map(nwtypes::gff::GffField::value),
    )
    .filter(|value| *value > 0)
}

fn item_model_part_including_zero(root: &GffRoot, field: &str) -> Option<u32> {
    gff_u32(
        root.root
            .get_field(field)
            .map(nwtypes::gff::GffField::value),
    )
}

fn player_part_model_exists(
    resman: &mut ResMan,
    family: &PlayerCreatureFamily,
    model_stem: &str,
    model_number: u32,
) -> bool {
    first_existing_model_candidate(
        resman,
        &[format!(
            "{}_{}{:03}",
            family.model_prefix,
            model_stem.to_ascii_lowercase(),
            model_number
        )],
    )
    .is_some()
}

fn equipped_player_part_overrides(
    equipped: &EquippedPaperdoll,
) -> std::collections::BTreeMap<String, EquippedPartVisual> {
    let mut overrides = std::collections::BTreeMap::new();
    if let Some(boots) = equipped.boots.as_ref() {
        if let Some(model_number) = boots.foot_model_number {
            let visual = EquippedPartVisual {
                model_number,
                appearance_overrides: boots.appearance_overrides.clone(),
            };
            overrides.insert("FOOTL".to_string(), visual.clone());
            overrides.insert("FOOTR".to_string(), visual);
        }
        if let Some(model_number) = boots.shin_model_number {
            let visual = EquippedPartVisual {
                model_number,
                appearance_overrides: boots.appearance_overrides.clone(),
            };
            overrides.insert("SHINL".to_string(), visual.clone());
            overrides.insert("SHINR".to_string(), visual);
        }
        if let Some(model_number) = boots.leg_model_number {
            let visual = EquippedPartVisual {
                model_number,
                appearance_overrides: boots.appearance_overrides.clone(),
            };
            overrides.insert("LEGL".to_string(), visual.clone());
            overrides.insert("LEGR".to_string(), visual);
        }
    }
    if let Some(bracers) = equipped.bracers.as_ref() {
        overrides.insert("FOREL".to_string(), bracers.clone());
        overrides.insert("FORER".to_string(), bracers.clone());
    }
    if let Some(left_ring) = equipped.left_ring.as_ref() {
        overrides.insert("HANDL".to_string(), left_ring.clone());
    }
    if let Some(right_ring) = equipped.right_ring.as_ref() {
        overrides.insert("HANDR".to_string(), right_ring.clone());
    }
    if let Some(gloves) = equipped.gloves.as_ref() {
        overrides.insert("HANDL".to_string(), gloves.clone());
        overrides.insert("HANDR".to_string(), gloves.clone());
    }
    overrides
}

fn creature_paperdoll_appearance_overrides(root: &GffRoot) -> NwnAppearanceOverrides {
    let mut overrides = NwnAppearanceOverrides::default();
    insert_plt_row_override(
        &mut overrides,
        0,
        &root.root,
        &["Color_Skin", "SkinColor", "ColorSkin"],
    );
    insert_plt_row_override(
        &mut overrides,
        1,
        &root.root,
        &["Color_Hair", "HairColor", "ColorHair"],
    );
    insert_plt_row_override(
        &mut overrides,
        8,
        &root.root,
        &["Color_Tattoo1", "Tattoo1Color", "ColorTattoo1"],
    );
    insert_plt_row_override(
        &mut overrides,
        9,
        &root.root,
        &["Color_Tattoo2", "Tattoo2Color", "ColorTattoo2"],
    );
    overrides
}

fn item_plt_appearance_overrides(value: &GffStruct) -> NwnAppearanceOverrides {
    let mut overrides = NwnAppearanceOverrides::default();
    insert_plt_row_override(&mut overrides, 2, value, &["Metal1Color"]);
    insert_plt_row_override(&mut overrides, 3, value, &["Metal2Color"]);
    insert_plt_row_override(&mut overrides, 4, value, &["Cloth1Color"]);
    insert_plt_row_override(&mut overrides, 5, value, &["Cloth2Color"]);
    insert_plt_row_override(&mut overrides, 6, value, &["Leather1Color"]);
    insert_plt_row_override(&mut overrides, 7, value, &["Leather2Color"]);
    overrides
}

fn insert_plt_row_override(
    overrides: &mut NwnAppearanceOverrides,
    layer_id: u8,
    value: &GffStruct,
    fields: &[&str],
) {
    if let Some(row) = fields
        .iter()
        .find_map(|field| gff_u8(value.get_field(field).map(nwtypes::gff::GffField::value)))
    {
        overrides.plt_rows.insert(layer_id, row);
    }
}

fn merged_appearance_overrides(
    base: &NwnAppearanceOverrides,
    extra: &NwnAppearanceOverrides,
) -> NwnAppearanceOverrides {
    let mut merged = base.clone();
    for (slot, value) in &extra.slots {
        merged.slots.insert(slot.clone(), value.clone());
    }
    for (layer_id, row) in &extra.plt_rows {
        merged.plt_rows.insert(*layer_id, *row);
    }
    merged
}

fn held_item_model_name(
    resman: &mut ResMan,
    root: &GffRoot,
    base_item_info: &BaseItemInfo,
) -> Option<String> {
    // Zero is a valid numbered held-item variant (`it_torch_000` is used by
    // Prelude), while an absent field falls back to a numeric base-item
    // default when one exists.
    let model_part = gff_u32(
        root.root
            .get_field("ModelPart1")
            .map(nwtypes::gff::GffField::value),
    );
    if model_part.is_none()
        && let Some(default_model_name) = &base_item_info.default_model_name
        && first_existing_model_candidate(resman, std::slice::from_ref(default_model_name))
            .is_some()
    {
        return Some(default_model_name.clone());
    }
    let model_part =
        model_part.or_else(|| base_item_info.default_model.filter(|value| *value > 0))?;
    let item_class = base_item_info.item_class.as_deref()?;
    let model_candidates = match base_item_info.model_type {
        Some(1) => vec![format!("helm_{model_part:03}")],
        Some(2) => vec![
            format!("{item_class}_m_{model_part:03}"),
            format!("{item_class}_b_{model_part:03}"),
            format!("{item_class}_t_{model_part:03}"),
            format!("{item_class}_{model_part:03}"),
        ],
        Some(0) => vec![
            format!("{item_class}_{model_part:03}"),
            format!("{item_class}_m_{model_part:03}"),
            format!("{item_class}_b_{model_part:03}"),
            format!("{item_class}_t_{model_part:03}"),
        ],
        _ => Vec::new(),
    };

    first_existing_model_candidate(resman, &model_candidates)
}

fn first_existing_model_candidate(resman: &mut ResMan, candidates: &[String]) -> Option<String> {
    candidates.iter().find_map(|candidate| {
        ResRef::new(candidate.clone(), MODEL_RES_TYPE)
            .ok()
            .and_then(|resref| resman.get(&resref).map(|_res| candidate.clone()))
    })
}

fn load_gff_root_from_resman(
    resman: &mut ResMan,
    stem: &str,
    extension: &str,
    text_context: NwnTextContext,
) -> ModelResult<Option<GffRoot>> {
    let resolved = ResolvedResRef::from_filename(&format!("{stem}.{extension}"))
        .map_err(|error| ModelError::msg(format!("invalid resref {stem}.{extension}: {error}")))?;
    let Some(res) = resman.get_resolved(&resolved) else {
        return Ok(None);
    };
    Ok(Some(read_gff_root_from_res(&res, text_context)?))
}

fn read_gff_root_from_res(res: &Res, text_context: NwnTextContext) -> ModelResult<GffRoot> {
    let bytes = res
        .read_all(CachePolicy::Use)
        .map_err(|error| ModelError::msg(format!("read {}: {error}", res.resref())))?;
    match read_gff_root(&mut Cursor::new(bytes.clone()), text_context) {
        Ok(root) => Ok(root),
        Err(binary_error) => gff_root_from_json_bytes(&bytes).map_err(|json_error| {
            ModelError::msg(format!(
                "parse {} as binary GFF ({binary_error}) or canonical JSON GFF ({json_error})",
                res.resref()
            ))
        }),
    }
}

fn appearance_model_name_from_named_twoda(
    resman: &mut ResMan,
    table_name: &str,
    appearance: usize,
    column: &str,
) -> ModelResult<Option<String>> {
    if appearance == 0 {
        return Ok(None);
    }
    let table = load_twoda(resman, table_name, resman.text_context())?;
    let Some(row) = twoda_row_index_for_appearance(&table, appearance) else {
        return Ok(None);
    };
    Ok(table
        .cell(row, column)
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty() && *value != "****")
        .map(str::to_string))
}

fn creature_body_part_model_number(value: &GffStruct, fields: &[&str]) -> Option<u32> {
    fields
        .iter()
        .find_map(|field| gff_u32(value.get_field(field).map(nwtypes::gff::GffField::value)))
}

fn creature_body_part_field_aliases(model_stem: &str) -> &'static [&'static str] {
    match model_stem.to_ascii_uppercase().as_str() {
        "FOOTR" => &["BodyPart_RFoot", "BodyPart_Foot_R", "ArmorPart_RFoot"],
        "FOOTL" => &["BodyPart_LFoot", "BodyPart_Foot_L"],
        "SHINR" => &["BodyPart_RShin", "BodyPart_Shin_R"],
        "SHINL" => &["BodyPart_LShin", "BodyPart_Shin_L"],
        "LEGR" => &["BodyPart_RThigh", "BodyPart_Thigh_R"],
        "LEGL" => &["BodyPart_LThigh", "BodyPart_Thigh_L"],
        "PELVIS" => &["BodyPart_Pelvis"],
        "CHEST" => &["BodyPart_Torso", "BodyPart_Chest"],
        "BELT" => &["BodyPart_Belt"],
        "NECK" => &["BodyPart_Neck"],
        "FORER" => &[
            "BodyPart_RFArm",
            "BodyPart_RForeArm",
            "BodyPart_RForearm",
            "BodyPart_ForeArm_R",
            "BodyPart_Forearm_R",
        ],
        "FOREL" => &[
            "BodyPart_LFArm",
            "BodyPart_LForeArm",
            "BodyPart_LForearm",
            "BodyPart_ForeArm_L",
            "BodyPart_Forearm_L",
        ],
        "BICEPR" => &["BodyPart_RBicep", "BodyPart_Bicep_R"],
        "BICEPL" => &["BodyPart_LBicep", "BodyPart_Bicep_L"],
        "SHOR" => &[
            "BodyPart_RShoul",
            "BodyPart_RShoulder",
            "BodyPart_Shoulder_R",
        ],
        "SHOL" => &[
            "BodyPart_LShoul",
            "BodyPart_LShoulder",
            "BodyPart_Shoulder_L",
        ],
        "HANDR" => &["BodyPart_RHand", "BodyPart_Hand_R"],
        "HANDL" => &["BodyPart_LHand", "BodyPart_Hand_L"],
        _ => &[],
    }
}

fn armor_part_field_aliases(model_stem: &str) -> &'static [&'static str] {
    match model_stem.to_ascii_uppercase().as_str() {
        "FOOTR" => &["ArmorPart_RFoot"],
        "FOOTL" => &["ArmorPart_LFoot"],
        "SHINR" => &["ArmorPart_RShin"],
        "SHINL" => &["ArmorPart_LShin"],
        "LEGR" => &["ArmorPart_RThigh"],
        "LEGL" => &["ArmorPart_LThigh"],
        "PELVIS" => &["ArmorPart_Pelvis"],
        "CHEST" => &["ArmorPart_Torso"],
        "BELT" => &["ArmorPart_Belt"],
        "NECK" => &["ArmorPart_Neck"],
        "FORER" => &[
            "ArmorPart_RFArm",
            "ArmorPart_RForearm",
            "ArmorPart_RForeArm",
        ],
        "FOREL" => &[
            "ArmorPart_LFArm",
            "ArmorPart_LForearm",
            "ArmorPart_LForeArm",
        ],
        "BICEPR" => &["ArmorPart_RBicep"],
        "BICEPL" => &["ArmorPart_LBicep"],
        "SHOR" => &["ArmorPart_RShoul", "ArmorPart_RShoulder"],
        "SHOL" => &["ArmorPart_LShoul", "ArmorPart_LShoulder"],
        "HANDR" => &["ArmorPart_RHand"],
        "HANDL" => &["ArmorPart_LHand"],
        _ => &[],
    }
}

fn racialtype_appearance_row(resman: &mut ResMan, race: usize) -> ModelResult<Option<usize>> {
    let table = load_twoda(resman, "racialtypes", resman.text_context())?;
    let Some(row) = twoda_row_index_for_appearance(&table, race) else {
        return Ok(None);
    };
    Ok(table
        .cell(row, "Appearance")
        .and_then(|value| value.trim().parse::<usize>().ok()))
}

fn is_player_appearance_token(value: &str) -> bool {
    let trimmed = value.trim();
    trimmed.len() <= 2 && trimmed.chars().all(|ch| ch.is_ascii_alphabetic())
}

fn twoda_row_index_for_appearance(table: &TwoDa, appearance: usize) -> Option<usize> {
    (0..table.len())
        .find(|&row| {
            table
                .row_label(row)
                .and_then(|label| label.trim().parse::<usize>().ok())
                .is_some_and(|row_id| row_id == appearance)
        })
        .or_else(|| (appearance < table.len()).then_some(appearance))
}

fn load_twoda(
    resman: &mut ResMan,
    table_name: &str,
    text_context: NwnTextContext,
) -> ModelResult<TwoDa> {
    let resolved = ResolvedResRef::from_filename(&format!("{table_name}.2da"))
        .map_err(|error| ModelError::msg(format!("2da resref {table_name}.2da: {error}")))?;
    let res = resman
        .get_resolved(&resolved)
        .ok_or_else(|| ModelError::msg(format!("2da not found in ResMan: {table_name}.2da")))?;
    as_2da(&res, text_context)
        .map_err(|error| ModelError::msg(format!("read {table_name}.2da: {error}")))
}

fn gff_u32(value: Option<&GffValue>) -> Option<u32> {
    match value? {
        GffValue::Byte(value) => Some(u32::from(*value)),
        GffValue::Word(value) => Some(u32::from(*value)),
        GffValue::Dword(value) => Some(*value),
        GffValue::Int(value) => u32::try_from(*value).ok(),
        _ => None,
    }
}

fn gff_u32_any(value: &GffStruct, fields: &[&str]) -> Option<u32> {
    fields
        .iter()
        .find_map(|field| gff_u32(value.get_field(field).map(nwtypes::gff::GffField::value)))
}

fn gff_string(value: Option<&GffValue>) -> Option<String> {
    match value? {
        GffValue::CExoString(value) | GffValue::ResRef(value) => Some(value.clone()),
        _ => None,
    }
}

fn gff_string_any(value: &GffStruct, fields: &[&str]) -> Option<String> {
    fields
        .iter()
        .find_map(|field| gff_string(value.get_field(field).map(nwtypes::gff::GffField::value)))
}

fn gff_list(value: &GffValue) -> Option<&Vec<GffStruct>> {
    match value {
        GffValue::List(value) => Some(value),
        _ => None,
    }
}

fn gff_u8(value: Option<&GffValue>) -> Option<u8> {
    match value? {
        GffValue::Byte(value) => Some(*value),
        GffValue::Word(value) => u8::try_from(*value).ok(),
        GffValue::Dword(value) => u8::try_from(*value).ok(),
        GffValue::Int(value) => u8::try_from(*value).ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nwtypes::{
        encoding::NwnTextContext,
        gff::{GffRoot, GffStruct, GffValue, gff_root_to_json_bytes},
        resman::{ResContainer, ResMan, ResolvedResRef, read_resmemfile},
    };

    use crate::mdl::{
        NwnAppearanceOverrides, NwnBlueprintKind, PLAYER_CHARACTER_RES_TYPE,
        WAYPOINT_BLUEPRINT_RES_TYPE, compose_blueprint_visual_from_root,
        inherit_supermodel_animations, load_composed_scene_from_resman, parse_scene_model,
    };

    #[test]
    fn bic_uses_distinct_blueprint_kind_and_canonical_json_fallback() {
        assert_eq!(
            NwnBlueprintKind::from_res_type(PLAYER_CHARACTER_RES_TYPE),
            Some(NwnBlueprintKind::Bic)
        );
        assert_eq!(NwnBlueprintKind::Bic.res_type(), PLAYER_CHARACTER_RES_TYPE);
        assert_eq!(NwnBlueprintKind::Bic.extension(), "bic");

        let root = GffRoot::new("BIC ");
        let bytes = gff_root_to_json_bytes(&root).expect("canonical BIC JSON");
        let resolved =
            ResolvedResRef::from_filename("preview.bic").expect("BIC resource reference");
        assert_eq!(resolved.base().res_type(), PLAYER_CHARACTER_RES_TYPE);
        let container =
            read_resmemfile("preview.bic", resolved.into(), bytes).expect("BIC memory resource");
        let mut manager = ResMan::new(1, NwnTextContext::english());
        manager.add(Arc::new(container) as Arc<dyn ResContainer>);
        let loaded = manager
            .get_resolved(
                &ResolvedResRef::from_filename("preview.bic").expect("BIC resource reference"),
            )
            .expect("BIC memory resource resolves");
        let parsed = super::read_gff_root_from_res(&loaded, NwnTextContext::english())
            .expect("canonical JSON fallback parses");
        assert_eq!(parsed.file_type, "BIC ");
    }

    #[test]
    fn waypoint_appearance_resolves_toolset_model_from_waypoint_2da() {
        let mut manager = ResMan::new(1, NwnTextContext::english());
        add_memory_resource(
            &mut manager,
            "waypoint.2da",
            b"2DA V2.0\n\n LABEL MODEL\n0 Default default_wp\n1 Custom custom_wp\n",
        );
        add_memory_resource(
            &mut manager,
            "custom_wp.mdl",
            b"newmodel custom_wp\nsetsupermodel custom_wp null\nbeginmodelgeom custom_wp\nnode dummy custom_wp\n  parent null\nendnode\nendmodelgeom custom_wp\ndonemodel custom_wp\n",
        );

        let mut root = GffRoot::new("UTW ");
        root.put_value("Appearance", nwtypes::gff::GffValue::Byte(1))
            .expect("waypoint appearance");
        let visual =
            compose_blueprint_visual_from_root(&mut manager, NwnBlueprintKind::Waypoint, &root)
                .expect("waypoint visual");

        assert_eq!(visual.kind, NwnBlueprintKind::Waypoint);
        assert_eq!(visual.models.len(), 1);
        assert!(
            visual
                .models
                .first()
                .is_some_and(|model| model.model_name == "custom_wp")
        );
        assert_eq!(
            NwnBlueprintKind::from_res_type(WAYPOINT_BLUEPRINT_RES_TYPE),
            Some(NwnBlueprintKind::Waypoint)
        );
        assert_eq!(NwnBlueprintKind::Waypoint.extension(), "utw");
    }

    #[test]
    fn waypoint_visual_reports_missing_row_or_model() {
        let mut manager = ResMan::new(1, NwnTextContext::english());
        add_memory_resource(
            &mut manager,
            "waypoint.2da",
            b"2DA V2.0\n\n LABEL MODEL\n0 Default default_wp\n",
        );
        let mut root = GffRoot::new("UTW ");
        root.put_value("Appearance", nwtypes::gff::GffValue::Byte(1))
            .expect("waypoint appearance");
        let error =
            compose_blueprint_visual_from_root(&mut manager, NwnBlueprintKind::Waypoint, &root)
                .expect_err("missing waypoint row should be reported");
        assert!(error.to_string().contains("waypoint.2da is missing row 1"));

        root.put_value("Appearance", nwtypes::gff::GffValue::Byte(0))
            .expect("waypoint appearance");
        let error =
            compose_blueprint_visual_from_root(&mut manager, NwnBlueprintKind::Waypoint, &root)
                .expect_err("missing waypoint model should be reported");
        assert!(error.to_string().contains("model not found in ResMan"));
    }

    #[test]
    fn door_appearance_falls_back_to_generic_door_model_table() {
        let mut manager = ResMan::new(1, NwnTextContext::english());
        add_memory_resource(
            &mut manager,
            "genericdoors.2da",
            b"2DA V2.0\n\n LABEL MODELNAME\n0 Default custom_door\n",
        );
        add_memory_resource(
            &mut manager,
            "custom_door.mdl",
            b"newmodel custom_door\nsetsupermodel custom_door null\nbeginmodelgeom custom_door\nnode dummy custom_door\n  parent null\nendnode\nendmodelgeom custom_door\ndonemodel custom_door\n",
        );

        let mut root = GffRoot::new("UTD ");
        root.put_value("Appearance", GffValue::Byte(0))
            .expect("door appearance");
        let visual =
            compose_blueprint_visual_from_root(&mut manager, NwnBlueprintKind::Door, &root)
                .expect("generic door visual");
        assert!(
            visual
                .models
                .first()
                .is_some_and(|model| model.model_name == "custom_door")
        );
    }

    #[test]
    fn embedded_equipment_uses_template_resref_alias_and_instance_fields() {
        let mut manager = ResMan::new(1, NwnTextContext::english());
        let mut entry = GffStruct::new(32);
        entry
            .put_value(
                "TemplateResRef",
                GffValue::ResRef("missing_item".to_string()),
            )
            .expect("template resref");
        entry
            .put_value("BaseItem", GffValue::Dword(15))
            .expect("base item");
        entry
            .put_value("ModelPart1", GffValue::Byte(3))
            .expect("model part");

        let item = super::equipment_item_root(&mut manager, &entry)
            .expect("inline item falls back without its template");
        assert_eq!(
            item.root
                .get_field("TemplateResRef")
                .and_then(|field| match field.value() {
                    GffValue::ResRef(value) => Some(value.as_str()),
                    _ => None,
                }),
            Some("missing_item")
        );
        assert_eq!(
            item.root
                .get_field("BaseItem")
                .and_then(|field| match field.value() {
                    GffValue::Dword(value) => Some(*value),
                    _ => None,
                }),
            Some(15)
        );
        assert_eq!(
            item.root
                .get_field("ModelPart1")
                .and_then(|field| match field.value() {
                    GffValue::Byte(value) => Some(*value),
                    _ => None,
                }),
            Some(3)
        );
    }

    #[test]
    fn non_player_creature_attaches_inline_held_item_to_authored_hand_node() {
        let mut manager = ResMan::new(1, NwnTextContext::english());
        add_memory_resource(
            &mut manager,
            "appearance.2da",
            b"2DA V2.0\n\n LABEL RACE MODELTYPE\n0 monster monster N\n",
        );
        add_memory_resource(
            &mut manager,
            "baseitems.2da",
            b"2DA V2.0\n\n LABEL MODELTYPE ITEMCLASS DEFAULTMODEL\n15 weapon 0 it_sword 1\n",
        );
        add_memory_resource(
            &mut manager,
            "monster.mdl",
            b"newmodel monster\nsetsupermodel monster null\nbeginmodelgeom monster\nnode dummy monster\n  parent null\nendnode\nnode dummy rhand\n  parent monster\nendnode\nendmodelgeom monster\ndonemodel monster\n",
        );
        add_memory_resource(
            &mut manager,
            "it_sword_001.mdl",
            b"newmodel it_sword_001\nsetsupermodel it_sword_001 null\nbeginmodelgeom it_sword_001\nnode dummy it_sword_001\n  parent null\nendnode\nendmodelgeom it_sword_001\ndonemodel it_sword_001\n",
        );

        let mut item = GffStruct::new(16);
        item.put_value(
            "TemplateResRef",
            GffValue::ResRef("missing_item".to_string()),
        )
        .expect("item template");
        item.put_value("BaseItem", GffValue::Dword(15))
            .expect("item base type");
        item.put_value("ModelPart1", GffValue::Dword(1))
            .expect("item model part");
        let mut creature = GffRoot::new("UTC ");
        creature
            .put_value("Appearance_Type", GffValue::Dword(0))
            .expect("creature appearance");
        creature
            .put_value("Equip_ItemList", GffValue::List(vec![item]))
            .expect("creature equipment");

        let visual =
            compose_blueprint_visual_from_root(&mut manager, NwnBlueprintKind::Creature, &creature)
                .expect("non-player creature visual");
        assert_eq!(visual.models.len(), 1);
        assert!(visual.models.first().is_some_and(|model| {
            model.attachments.len() == 1
                && model.attachments.first().is_some_and(|attachment| {
                    attachment.target_node_name == "rhand"
                        && attachment.model_name == "it_sword_001"
                })
        }));
    }

    #[test]
    fn held_item_uses_base_item_default_when_model_part_is_absent() {
        let mut manager = ResMan::new(1, NwnTextContext::english());
        add_memory_resource(
            &mut manager,
            "it_torch_001.mdl",
            b"newmodel it_torch_001\nsetsupermodel it_torch_001 null\nbeginmodelgeom it_torch_001\nnode dummy it_torch_001\n  parent null\nendnode\nendmodelgeom it_torch_001\ndonemodel it_torch_001\n",
        );
        let item = GffRoot::new("UTI ");
        let info = super::BaseItemInfo {
            model_type:         Some(0),
            item_class:         Some("it_torch".to_string()),
            default_model:      Some(1),
            default_model_name: None,
        };
        assert_eq!(
            super::held_item_model_name(&mut manager, &item, &info).as_deref(),
            Some("it_torch_001")
        );
    }

    #[test]
    fn held_item_preserves_zero_as_an_authored_model_variant() {
        let mut manager = ResMan::new(1, NwnTextContext::english());
        add_memory_resource(
            &mut manager,
            "it_torch_000.mdl",
            b"newmodel it_torch_000\nsetsupermodel it_torch_000 null\nbeginmodelgeom it_torch_000\nnode dummy it_torch_000\n  parent null\nendnode\nendmodelgeom it_torch_000\ndonemodel it_torch_000\n",
        );
        let mut item = GffRoot::new("UTI ");
        item.put_value("ModelPart1", GffValue::Byte(0))
            .expect("zero model part");
        let info = super::BaseItemInfo {
            model_type:         Some(0),
            item_class:         Some("it_torch".to_string()),
            default_model:      Some(1),
            default_model_name: None,
        };
        assert_eq!(
            super::held_item_model_name(&mut manager, &item, &info).as_deref(),
            Some("it_torch_000")
        );
    }

    #[test]
    fn item_uses_textual_base_item_default_model() {
        let mut manager = ResMan::new(1, NwnTextContext::english());
        add_memory_resource(
            &mut manager,
            "baseitems.2da",
            b"2DA V2.0\n\n LABEL MODELTYPE ITEMCLASS DEFAULTMODEL\n15 bag 0 it_bag it_bag\n",
        );
        add_memory_resource(
            &mut manager,
            "it_bag.mdl",
            b"newmodel it_bag\nsetsupermodel it_bag null\nbeginmodelgeom it_bag\nnode dummy it_bag\n  parent null\nendnode\nendmodelgeom it_bag\ndonemodel it_bag\n",
        );
        let mut item = GffRoot::new("UTI ");
        item.put_value("BaseItem", GffValue::Dword(15))
            .expect("base item");

        let visual =
            compose_blueprint_visual_from_root(&mut manager, NwnBlueprintKind::Item, &item)
                .expect("textual default model visual");
        assert_eq!(visual.models.len(), 1);
        assert!(
            visual
                .models
                .first()
                .is_some_and(|model| model.model_name == "it_bag")
        );
    }

    #[test]
    fn equipment_target_can_live_in_a_reference_model_child() {
        let mut manager = ResMan::new(1, NwnTextContext::english());
        add_memory_resource(
            &mut manager,
            "monster.mdl",
            b"newmodel monster\nsetsupermodel monster null\nbeginmodelgeom monster\nnode dummy monster\n  parent null\nendnode\nnode reference bodyref\n  parent monster\n  refmodel monster_body\nendnode\nendmodelgeom monster\ndonemodel monster\n",
        );
        add_memory_resource(
            &mut manager,
            "monster_body.mdl",
            b"newmodel monster_body\nsetsupermodel monster_body null\nbeginmodelgeom monster_body\nnode dummy monster_body\n  parent null\nendnode\nnode dummy rhand\n  parent monster_body\nendnode\nendmodelgeom monster_body\ndonemodel monster_body\n",
        );
        add_memory_resource(
            &mut manager,
            "it_sword_001.mdl",
            b"newmodel it_sword_001\nsetsupermodel it_sword_001 null\nbeginmodelgeom it_sword_001\nnode dummy it_sword_001\n  parent null\nendnode\nendmodelgeom it_sword_001\ndonemodel it_sword_001\n",
        );
        let mut monster = load_composed_scene_from_resman(
            &mut manager,
            "monster",
            &NwnAppearanceOverrides::default(),
        )
        .expect("monster with reference child");
        let sword = load_composed_scene_from_resman(
            &mut manager,
            "it_sword_001",
            &NwnAppearanceOverrides::default(),
        )
        .expect("sword model");

        assert!(super::attach_to_first_matching_node(
            &mut monster,
            &["rhand"],
            &sword,
        ));
        assert_eq!(monster.attachments.len(), 1);
        assert!(monster.attachments.first().is_some_and(|attachment| {
            attachment.scene.attachments.len() == 1
                && attachment
                    .scene
                    .attachments
                    .first()
                    .is_some_and(|scene_attachment| scene_attachment.target_node_name == "rhand")
        }));
    }

    #[test]
    fn held_composite_item_keeps_base_middle_and_tip_models() {
        let mut manager = ResMan::new(1, NwnTextContext::english());
        add_memory_resource(
            &mut manager,
            "baseitems.2da",
            b"2DA V2.0\n\n LABEL MODELTYPE ITEMCLASS DEFAULTMODEL\n5 weapon 2 wblade ****\n",
        );
        for name in ["wblade_b_001", "wblade_m_002", "wblade_t_003"] {
            add_memory_resource(
                &mut manager,
                &format!("{name}.mdl"),
                format!(
                    "newmodel {name}\nsetsupermodel {name} null\nbeginmodelgeom {name}\nnode \
                     dummy {name}\n  parent null\nendnode\nendmodelgeom {name}\ndonemodel {name}\n"
                )
                .as_bytes(),
            );
        }
        let mut item = GffRoot::new("UTI ");
        item.put_value("BaseItem", GffValue::Dword(5))
            .expect("base item");
        item.put_value("ModelPart1", GffValue::Byte(1))
            .expect("base model part");
        item.put_value("ModelPart2", GffValue::Byte(2))
            .expect("middle model part");
        item.put_value("ModelPart3", GffValue::Byte(3))
            .expect("tip model part");

        let visuals = super::equipped_held_item_visuals_from_item(&mut manager, &item)
            .expect("composite held item");
        assert_eq!(visuals.len(), 3);
        assert_eq!(
            visuals.first().map(|visual| visual.model_name.as_str()),
            Some("wblade_b_001")
        );
        assert_eq!(
            visuals.get(1).map(|visual| visual.model_name.as_str()),
            Some("wblade_m_002")
        );
        assert_eq!(
            visuals.get(2).map(|visual| visual.model_name.as_str()),
            Some("wblade_t_003")
        );
    }

    fn add_memory_resource(manager: &mut ResMan, filename: &str, bytes: &[u8]) {
        let resolved = ResolvedResRef::from_filename(filename)
            .unwrap_or_else(|error| panic!("resolve {filename}: {error}"));
        let resource = read_resmemfile(filename, resolved.into(), bytes.to_vec())
            .unwrap_or_else(|error| panic!("build {filename}: {error}"));
        manager.add(Arc::new(resource) as Arc<dyn ResContainer>);
    }

    #[test]
    fn inherits_and_remaps_supermodel_animations() {
        let supermodel = parse_scene_model(
            "\
newmodel super_root
setsupermodel super_root null
setanimationscale 1
beginmodelgeom super_root
node dummy super_root
  parent NULL
endnode
node dummy Bone
  parent super_root
endnode
endmodelgeom super_root
newanim walk super_root
  length 1
  animroot super_root
  node dummy super_root
    parent NULL
    positionkey 1
      0 1 0 0
  endnode
  node dummy bone
    parent super_root
    positionkey 1
      0 0 2 0
  endnode
doneanim walk super_root
newanim idle super_root
  length 1
  node dummy Bone
    parent super_root
  endnode
doneanim idle super_root
donemodel super_root
",
        )
        .unwrap_or_else(|error| panic!("parse supermodel: {error}"));
        let mut child = parse_scene_model(
            "\
newmodel child_root
setsupermodel child_root super_root
setanimationscale 2
beginmodelgeom child_root
node dummy child_root
  parent NULL
endnode
node dummy BONE
  parent child_root
endnode
endmodelgeom child_root
newanim idle child_root
  length 1
  node dummy BONE
    parent child_root
  endnode
doneanim idle child_root
donemodel child_root
",
        )
        .unwrap_or_else(|error| panic!("parse child: {error}"));

        assert_eq!(inherit_supermodel_animations(&mut child, &supermodel), 1);
        assert_eq!(child.animations.len(), 2);
        let walk = child
            .animation("walk")
            .unwrap_or_else(|| panic!("missing inherited walk"));
        assert_eq!(walk.model_name, "child_root");
        assert_eq!(walk.root_name.as_deref(), Some("child_root"));
        let root = walk
            .node_track("child_root")
            .unwrap_or_else(|| panic!("missing remapped root track"));
        assert_eq!(root.target_node, Some(0));
        assert_eq!(
            root.transform.translation_keys.first().map(|key| key.value),
            Some([2.0, 0.0, 0.0])
        );
        let bone = walk
            .node_track("BONE")
            .unwrap_or_else(|| panic!("missing case-remapped bone track"));
        assert_eq!(bone.target_node, Some(1));
        assert_eq!(
            bone.transform.translation_keys.first().map(|key| key.value),
            Some([0.0, 4.0, 0.0])
        );
    }

    #[test]
    fn resman_loader_resolves_supermodel_chain() {
        let mut manager = ResMan::new(1, nwtypes::encoding::NwnTextContext::english());
        for (label, filename, contents) in [
            (
                "super",
                "base.mdl",
                "\
newmodel base
setsupermodel base null
beginmodelgeom base
node dummy base
  parent NULL
endnode
endmodelgeom base
newanim walk base
  length 1
  node dummy base
    parent NULL
    positionkey 1
      0 1 0 0
  endnode
doneanim walk base
donemodel base
",
            ),
            (
                "child",
                "child.mdl",
                "\
newmodel child
setsupermodel child base
beginmodelgeom child
node dummy child
  parent NULL
endnode
endmodelgeom child
donemodel child
",
            ),
        ] {
            let resref = ResolvedResRef::from_filename(filename)
                .unwrap_or_else(|error| panic!("resolve {filename}: {error}"));
            let container = read_resmemfile(label.to_string(), resref.into(), contents.as_bytes())
                .unwrap_or_else(|error| panic!("build {filename}: {error}"));
            manager.add(Arc::new(container) as Arc<dyn ResContainer>);
        }

        let composed = load_composed_scene_from_resman(
            &mut manager,
            "child",
            &NwnAppearanceOverrides::default(),
        )
        .unwrap_or_else(|error| panic!("load composed child: {error}"));
        assert!(composed.scene.animation("walk").is_some());
    }

    #[test]
    fn resman_loader_rejects_reference_model_cycles() {
        let mut manager = ResMan::new(1, nwtypes::encoding::NwnTextContext::english());
        for (label, filename, model_name, reference) in [
            ("first", "first.mdl", "first", "second"),
            ("second", "second.mdl", "second", "first"),
        ] {
            let contents = format!(
                "newmodel {model_name}\nsetsupermodel {model_name} null\nbeginmodelgeom \
                 {model_name}\nnode dummy {model_name}\n  parent null\nendnode\nnode reference \
                 child\n  parent {model_name}\n  refmodel {reference}\nendnode\nendmodelgeom \
                 {model_name}\ndonemodel {model_name}\n"
            );
            let resref = ResolvedResRef::from_filename(filename)
                .unwrap_or_else(|error| panic!("resolve {filename}: {error}"));
            let container = read_resmemfile(label, resref.into(), contents.into_bytes())
                .unwrap_or_else(|error| panic!("build {filename}: {error}"));
            manager.add(Arc::new(container) as Arc<dyn ResContainer>);
        }

        let result = load_composed_scene_from_resman(
            &mut manager,
            "first",
            &NwnAppearanceOverrides::default(),
        );
        let error = result
            .err()
            .unwrap_or_else(|| panic!("reference cycle must fail"));
        assert!(error.to_string().contains("reference-model cycle"));
    }
}
