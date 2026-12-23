#![forbid(unsafe_code)]
#![allow(clippy::expect_used)]
#![allow(missing_docs)]
#![cfg(feature = "jui")]

//! Structural coverage tests for the engine-generated current-build JUI corpus.

use std::collections::BTreeSet;

use serde_json::Value;

const FIXTURES: [(&str, &str); 7] = [
    (
        "01_minimal_window",
        include_str!("fixtures/jui/01_minimal_window.jui.json"),
    ),
    (
        "02_static_controls",
        include_str!("fixtures/jui/02_static_controls.jui.json"),
    ),
    (
        "03_layout_constraints",
        include_str!("fixtures/jui/03_layout_constraints.jui.json"),
    ),
    (
        "04_bind_driven",
        include_str!("fixtures/jui/04_bind_driven.jui.json"),
    ),
    (
        "05_lists_collections",
        include_str!("fixtures/jui/05_lists_collections.jui.json"),
    ),
    (
        "06_resources_localization",
        include_str!("fixtures/jui/06_resources_localization.jui.json"),
    ),
    (
        "07_chart_drawlist",
        include_str!("fixtures/jui/07_chart_drawlist.jui.json"),
    ),
];

fn fixture(name: &str) -> Value {
    let (_, source) = FIXTURES
        .iter()
        .find(|(candidate, _)| *candidate == name)
        .expect("maintained JUI fixture name is registered");
    serde_json::from_str(source).expect("maintained JUI fixture is valid JSON")
}

fn collect_string_types<'a>(value: &'a Value, values: &mut BTreeSet<&'a str>) {
    match value {
        Value::Object(object) => {
            if let Some(value) = object.get("type").and_then(Value::as_str) {
                values.insert(value);
            }
            for value in object.values() {
                collect_string_types(value, values);
            }
        }
        Value::Array(array) => {
            for value in array {
                collect_string_types(value, values);
            }
        }
        _ => {}
    }
}

fn collect_values_for_key<'a>(value: &'a Value, key: &str, values: &mut Vec<&'a Value>) {
    match value {
        Value::Object(object) => {
            if let Some(value) = object.get(key) {
                values.push(value);
            }
            for value in object.values() {
                collect_values_for_key(value, key, values);
            }
        }
        Value::Array(array) => {
            for value in array {
                collect_values_for_key(value, key, values);
            }
        }
        _ => {}
    }
}

fn string_types(value: &Value) -> BTreeSet<&str> {
    let mut values = BTreeSet::new();
    collect_string_types(value, &mut values);
    values
}

fn values_for_key<'a>(value: &'a Value, key: &str) -> Vec<&'a Value> {
    let mut values = Vec::new();
    collect_values_for_key(value, key, &mut values);
    values
}

fn object_with_id<'a>(value: &'a Value, id: &str) -> Option<&'a serde_json::Map<String, Value>> {
    match value {
        Value::Object(object) => {
            if object.get("id").and_then(Value::as_str) == Some(id) {
                return Some(object);
            }
            object.values().find_map(|value| object_with_id(value, id))
        }
        Value::Array(array) => array.iter().find_map(|value| object_with_id(value, id)),
        _ => None,
    }
}

fn collect_image_names(value: &Value, names: &mut Vec<String>) {
    match value {
        Value::Object(object) => {
            let kind = object.get("type").and_then(Value::as_str);
            if kind == Some("image") || kind == Some("button_image") {
                let key = if kind == Some("button_image") {
                    "label"
                } else {
                    "value"
                };
                if let Some(name) = object.get(key).and_then(Value::as_str) {
                    names.push(name.to_string());
                }
            }
            if let Some(name) = object.get("image").and_then(Value::as_str) {
                names.push(name.to_string());
            }
            for value in object.values() {
                collect_image_names(value, names);
            }
        }
        Value::Array(array) => {
            for value in array {
                collect_image_names(value, names);
            }
        }
        _ => {}
    }
}

#[test]
fn current_build_jui_fixtures_are_valid_version_one_windows() {
    for (name, source) in FIXTURES {
        assert!(source.ends_with('\n'), "{name} must end with a newline");
        let value: Value =
            serde_json::from_str(source).unwrap_or_else(|error| panic!("parse {name}: {error}"));
        assert_eq!(value.get("version").and_then(Value::as_i64), Some(1));
        assert_eq!(
            value.pointer("/root/type").and_then(Value::as_str),
            Some("col"),
            "{name} must expose a column root"
        );
        assert!(
            value.get("geometry").is_some(),
            "{name} must expose window geometry"
        );
    }
}

#[test]
fn authored_fixture_fonts_use_installed_skin_aliases() {
    for (name, source) in FIXTURES {
        let value: Value =
            serde_json::from_str(source).unwrap_or_else(|error| panic!("parse {name}: {error}"));
        for font in values_for_key(&value, "font") {
            let Some(font) = font.as_str() else {
                continue;
            };
            assert!(
                font.is_empty() || font == "(default)" || font == "(monospace)",
                "{name} authors an unverified current-build font `{font}`"
            );
        }
    }
}

#[test]
fn minimal_window_is_a_stable_authoring_baseline() {
    let value = fixture("01_minimal_window");
    assert_eq!(
        value.get("title").and_then(Value::as_str),
        Some("Minimal Window")
    );
    assert_eq!(
        value.pointer("/geometry/w").and_then(Value::as_f64),
        Some(400.0)
    );
    assert_eq!(
        value.pointer("/geometry/h").and_then(Value::as_f64),
        Some(240.0)
    );
    assert!(object_with_id(&value, "welcome_label").is_some());
}

#[test]
fn static_gallery_covers_all_ordinary_widget_kinds() {
    let value = fixture("02_static_controls");
    let actual = string_types(&value);
    let expected = BTreeSet::from([
        "button",
        "button_image",
        "button_select",
        "check",
        "col",
        "color_picker",
        "combo",
        "group",
        "image",
        "label",
        "options",
        "progress",
        "row",
        "slider",
        "sliderf",
        "spacer",
        "tabbar",
        "text",
        "textedit",
    ]);
    let missing = expected
        .difference(&actual)
        .copied()
        .collect::<BTreeSet<_>>();
    assert!(missing.is_empty(), "missing widget kinds: {missing:?}");
    for key in [
        "id",
        "enabled",
        "visible",
        "tooltip",
        "disabled_tooltip",
        "encouraged",
        "foreground_color",
        "font",
        "text_halign",
        "text_valign",
    ] {
        assert!(
            !values_for_key(&value, key).is_empty(),
            "gallery does not cover {key}"
        );
    }
}

#[test]
fn generated_gallery_controls_have_authored_sizes_and_verified_images() {
    let value = fixture("02_static_controls");
    for (id, width, height) in [
        ("gallery_button", 150.0, 34.0),
        ("gallery_image_button", 120.0, 34.0),
        ("gallery_select_button", 150.0, 34.0),
        ("gallery_check", 150.0, 32.0),
        ("gallery_slider", 150.0, 32.0),
        ("gallery_slider_float", 150.0, 32.0),
        ("gallery_progress", 150.0, 26.0),
        ("gallery_textedit", 620.0, 32.0),
        ("gallery_combo", 320.0, 32.0),
        ("gallery_options", 200.0, 35.0),
        ("gallery_tabbar", 240.0, 35.0),
        ("gallery_color", 220.0, 180.0),
        ("gallery_image", 240.0, 180.0),
    ] {
        let object = object_with_id(&value, id).unwrap_or_else(|| panic!("missing {id}"));
        assert_eq!(
            object.get("width").and_then(Value::as_f64),
            Some(width),
            "{id} width"
        );
        assert_eq!(
            object.get("height").and_then(Value::as_f64),
            Some(height),
            "{id} height"
        );
    }

    for name in [
        "02_static_controls",
        "03_layout_constraints",
        "07_chart_drawlist",
    ] {
        let mut images = Vec::new();
        collect_image_names(&fixture(name), &mut images);
        assert!(!images.is_empty(), "{name} has no image references");
        assert!(
            images.iter().all(|image| image == "nui_test"),
            "{name}: {images:?}"
        );
    }
}

#[test]
fn layout_fixture_covers_authored_and_window_constraints() {
    let value = fixture("03_layout_constraints");
    for key in [
        "width",
        "height",
        "aspect",
        "margin",
        "padding",
        "scrollbars",
    ] {
        assert!(
            !values_for_key(&value, key).is_empty(),
            "layout does not cover {key}"
        );
    }
    assert!(value.get("size_constraint").is_some_and(Value::is_object));
    assert!(value.get("edge_constraint").is_some_and(Value::is_object));
}

#[test]
fn layout_fixture_keeps_padding_inside_centered_box() {
    let value = fixture("03_layout_constraints");
    let root = object_with_id(&value, "constraint_body").expect("constraint body");
    assert_eq!(root.get("height").and_then(Value::as_f64), Some(340.0));
    let outer = value
        .pointer("/root/children/1/children/1")
        .expect("centered group");
    assert_eq!(outer.get("width").and_then(Value::as_f64), Some(680.0));
    assert_eq!(outer.get("height").and_then(Value::as_f64), Some(430.0));
    let content = outer.pointer("/children/0").expect("padded content");
    assert_eq!(content.get("padding").and_then(Value::as_f64), Some(7.0));
    assert_eq!(content.get("width").and_then(Value::as_f64), Some(680.0));
    assert_eq!(content.get("height").and_then(Value::as_f64), Some(430.0));
}

#[test]
fn bind_fixture_covers_window_widget_and_formatting_binds() {
    let value = fixture("04_bind_driven");
    let binds = values_for_key(&value, "bind")
        .into_iter()
        .filter_map(Value::as_str)
        .collect::<BTreeSet<_>>();
    for name in [
        "window_title",
        "window_geometry",
        "window_size_constraint",
        "character_name",
        "name_color",
        "action_enabled",
        "integer_value",
        "float_value",
        "edit_value",
        "image_resref",
    ] {
        assert!(binds.contains(name), "bind fixture does not cover {name}");
    }
    assert!(
        values_for_key(&value, "number_flags")
            .into_iter()
            .any(|value| value.as_i64() == Some(1))
    );
    assert!(
        values_for_key(&value, "number_precision")
            .into_iter()
            .any(|value| value.as_i64() == Some(3))
    );
    assert!(
        values_for_key(&value, "text_flags")
            .into_iter()
            .any(|value| value.as_i64() == Some(2))
    );
}

#[test]
fn collections_fixture_covers_templates_entries_options_and_tabs() {
    let value = fixture("05_lists_collections");
    let types = string_types(&value);
    for kind in ["list", "combo", "options", "tabbar"] {
        assert!(
            types.contains(kind),
            "collections fixture does not cover {kind}"
        );
    }
    let template = object_with_id(&value, "collection_list")
        .and_then(|object| object.get("row_template"))
        .and_then(Value::as_array)
        .expect("list row template");
    assert_eq!(template.len(), 3);
    assert!(template.iter().all(|cell| {
        cell.as_array()
            .is_some_and(|parts| parts.len() == 3 && parts.get(2).is_some_and(Value::is_boolean))
    }));
    assert!(
        values_for_key(&value, "row_count")
            .into_iter()
            .any(|value| value.get("bind").and_then(Value::as_str) == Some("row_count"))
    );
    assert_eq!(
        object_with_id(&value, "collection_options")
            .and_then(|object| object.get("height"))
            .and_then(Value::as_f64),
        Some(126.0)
    );
    assert!(template.iter().all(|cell| {
        cell.as_array()
            .and_then(|parts| parts.first())
            .and_then(|control| control.get("height"))
            .and_then(Value::as_f64)
            == Some(28.0)
    }));
}

#[test]
fn resources_fixture_covers_strrefs_fonts_images_regions_and_missing_assets() {
    let value = fixture("06_resources_localization");
    let strrefs = values_for_key(&value, "strref")
        .into_iter()
        .filter_map(Value::as_i64)
        .collect::<BTreeSet<_>>();
    assert_eq!(strrefs, BTreeSet::from([0, 1, 2, 3, 4, 5]));
    let strings = values_for_key(&value, "label")
        .into_iter()
        .chain(values_for_key(&value, "value"))
        .filter_map(Value::as_str)
        .collect::<BTreeSet<_>>();
    assert!(strings.contains("nui_test"));
    assert!(strings.contains("jui_missing_image"));
    assert!(!values_for_key(&value, "image_region").is_empty());
    assert!(
        values_for_key(&value, "font")
            .into_iter()
            .any(|value| value.as_str() == Some("(monospace)"))
    );
}

#[test]
fn chart_fixture_covers_chart_slots_and_every_draw_primitive() {
    let value = fixture("07_chart_drawlist");
    assert!(string_types(&value).contains("chart"));
    let slots = object_with_id(&value, "sample_chart")
        .and_then(|object| object.get("value"))
        .and_then(Value::as_array)
        .expect("chart slots");
    assert_eq!(
        slots
            .iter()
            .filter_map(|slot| slot.get("type")?.as_i64())
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([0, 1])
    );
    let draw_control = object_with_id(&value, "sample_draw_list").expect("draw-list control");
    let draw_list = draw_control
        .get("draw_list")
        .and_then(Value::as_array)
        .expect("draw list");
    assert_eq!(draw_list.len(), 8);
    assert_eq!(
        draw_list
            .iter()
            .filter_map(|item| item.get("type")?.as_i64())
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([0, 1, 2, 3, 4, 5, 6, 7])
    );
    assert!(
        draw_list
            .iter()
            .any(|item| item.get("arrayBinds").and_then(Value::as_bool) == Some(true))
    );
    assert_eq!(
        draw_list
            .iter()
            .filter_map(|item| item.get("render")?.as_i64())
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([0, 2, 3, 4, 5])
    );
    assert!(
        draw_control
            .get("draw_list_scissor")
            .is_some_and(Value::is_boolean)
    );
}
