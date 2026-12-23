#![forbid(unsafe_code)]
#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]
#![allow(missing_docs)]
#![cfg(feature = "jui")]

//! Semantic JUI parser, preservation, validation, and resource-manager tests.

use std::{collections::BTreeSet, io::Cursor, sync::Arc};

use nwtypes::{
    encoding::NwnTextContext,
    jui::{
        CURRENT_JUI_GAME_BUILD, JUI_RES_TYPE, JuiDrawPrimitiveKind, JuiElementContext,
        JuiElementKind, JuiFile, JuiGameBuild, JuiMutationError, JuiPath, JuiPropertyValue,
        JuiReferenceValue, JuiSeverity, JuiValidationOptions, NuiChart, NuiCombo, NuiDrawList,
        NuiLayout, NuiList, NuiTabBar, NuiWidget, NuiWindow, parse_jui, read_jui, write_jui,
    },
    resman::{CachePolicy, ResMan, ResRef, ResType, read_resmemfile},
};
use serde_json::{Value, json};

const FIXTURES: [&str; 7] = [
    include_str!("fixtures/jui/01_minimal_window.jui.json"),
    include_str!("fixtures/jui/02_static_controls.jui.json"),
    include_str!("fixtures/jui/03_layout_constraints.jui.json"),
    include_str!("fixtures/jui/04_bind_driven.jui.json"),
    include_str!("fixtures/jui/05_lists_collections.jui.json"),
    include_str!("fixtures/jui/06_resources_localization.jui.json"),
    include_str!("fixtures/jui/07_chart_drawlist.jui.json"),
];

fn parse_fixture(source: &str) -> JuiFile {
    parse_jui(source).unwrap_or_else(|error| panic!("parse fixture: {error}"))
}

#[test]
fn all_engine_fixtures_expose_valid_semantic_windows() {
    for source in FIXTURES {
        let file = parse_fixture(source);
        let window = file.window().expect("fixture window object");
        assert_eq!(window.version(), Some(1));
        assert!(window.property("geometry").is_some());
        assert!(window.root().is_some());
        assert!(!file.elements().is_empty());
        assert!(
            !file
                .validate(&JuiValidationOptions::default())
                .iter()
                .any(|diagnostic| diagnostic.save_blocking())
        );
    }
}

#[test]
fn static_fixture_exposes_current_widget_vocabulary() {
    let file = parse_fixture(FIXTURES[1]);
    let actual = file
        .elements()
        .into_iter()
        .map(|element| element.kind().as_str().to_string())
        .collect::<BTreeSet<_>>();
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
    ])
    .into_iter()
    .map(str::to_string)
    .collect::<BTreeSet<_>>();
    assert!(
        expected.is_subset(&actual),
        "missing: {:?}",
        expected.difference(&actual)
    );

    let list = file
        .elements()
        .into_iter()
        .find(|element| matches!(element.kind(), JuiElementKind::Combo))
        .expect("combo control");
    assert!(list.as_combo().is_some());
    assert!(list.as_widget().is_some());
}

#[test]
fn bind_and_strref_properties_have_typed_views() {
    let bound = parse_fixture(FIXTURES[3]);
    let window = bound.window().expect("window");
    assert!(matches!(
        window.title(),
        Some(JuiPropertyValue::Bind(bind)) if bind.name == "window_title"
    ));
    let name = bound
        .elements()
        .into_iter()
        .find(|element| element.id() == Some("bound_name"))
        .expect("bound label");
    assert!(matches!(
        name.property_value("value"),
        Some(JuiPropertyValue::Bind(bind)) if bind.name == "character_name" && bind.text_flags == Some(2)
    ));

    let localized = parse_fixture(FIXTURES[5]);
    let label = localized
        .elements()
        .into_iter()
        .find(|element| element.id() == Some("localized_label"))
        .expect("localized label");
    assert!(matches!(
        label.property_value("value"),
        Some(JuiPropertyValue::StrRef(1))
    ));
}

#[test]
fn draw_list_codes_match_engine_wire_values() {
    let file = parse_fixture(FIXTURES[6]);
    let primitive_kinds = file
        .elements()
        .into_iter()
        .find(|element| element.property("draw_list").is_some())
        .expect("draw-list element")
        .draw_primitives()
        .into_iter()
        .map(|primitive| primitive.kind())
        .collect::<Vec<_>>();
    assert_eq!(
        primitive_kinds,
        vec![
            JuiDrawPrimitiveKind::Polyline,
            JuiDrawPrimitiveKind::Curve,
            JuiDrawPrimitiveKind::Circle,
            JuiDrawPrimitiveKind::Arc,
            JuiDrawPrimitiveKind::Text,
            JuiDrawPrimitiveKind::Image,
            JuiDrawPrimitiveKind::Line,
            JuiDrawPrimitiveKind::Rect,
        ]
    );
}

#[test]
fn resource_discovery_includes_static_dynamic_and_draw_list_assets() {
    let localized = parse_fixture(FIXTURES[5]);
    let references = localized.resource_references();
    assert!(!references.is_empty(), "references: {references:?}");
    assert!(references.iter().any(|reference| {
        reference.name.as_deref() == Some("(monospace)")
            && matches!(reference.kind, nwtypes::jui::JuiResourceKind::Font)
    }));
    assert!(references.iter().any(|reference| {
        reference.name.as_deref() == Some("nui_test")
            && matches!(reference.kind, nwtypes::jui::JuiResourceKind::Image)
    }));
    assert!(
        references
            .iter()
            .any(|reference| { reference.name.as_deref() == Some("jui_missing_image") })
    );
    let strref = references
        .iter()
        .find(|reference| reference.str_ref == Some(1))
        .expect("literal StrRef reference");
    assert!(strref.is_strref());
    assert!(strref.is_literal());
    assert!(!strref.is_dynamic());
    assert_eq!(strref.value, JuiReferenceValue::StrRef);
    let localized_label = localized
        .elements()
        .into_iter()
        .find(|element| element.id() == Some("localized_label"))
        .expect("localized label");
    assert_eq!(
        strref.json_pointer(),
        format!("{}/value", localized_label.path().to_json_pointer())
    );

    let bound = parse_fixture(FIXTURES[3]);
    assert!(bound.resource_references().iter().any(|reference| {
        reference.bind.as_deref() == Some("image_resref") && reference.is_dynamic()
    }));
    let bound_strref = bound
        .resource_references()
        .into_iter()
        .find(|reference| reference.bind.as_deref() == Some("character_name"))
        .expect("bind-backed StrRef reference");
    assert!(bound_strref.is_strref());
    assert!(!bound_strref.is_literal());
    assert_eq!(bound_strref.value, JuiReferenceValue::Bind);
    assert_eq!(bound_strref.str_ref, None);
    let draw = parse_fixture(FIXTURES[6]);
    assert!(draw.resource_references().iter().any(|reference| {
        reference.name.as_deref() == Some("nui_test") && reference.property == "image"
    }));
}

#[test]
fn extension_qualified_resources_resolve_without_changing_authored_names() {
    let file = JuiFile::from_value(json!({
        "version": 1,
        "font": "legacy_font.fnt",
        "root": {
            "type": "image",
            "value": "portrait.tga"
        }
    }));
    let image = read_resmemfile(
        "image",
        ResRef::new("portrait", ResType(3)).expect("image resref"),
        Vec::new(),
    )
    .expect("image resource");
    let font = read_resmemfile(
        "font",
        ResRef::new("legacy_font", ResType(2005)).expect("font resref"),
        Vec::new(),
    )
    .expect("font resource");
    let mut resman = ResMan::new(0, NwnTextContext::english());
    resman.add(Arc::new(image));
    resman.add(Arc::new(font));

    let references = file.resource_references();
    let image_reference = references
        .iter()
        .find(|reference| reference.name.as_deref() == Some("portrait.tga"))
        .expect("qualified image reference");
    assert_eq!(
        image_reference.candidate_types,
        vec![
            ResType(2081),
            ResType(3),
            ResType(2080),
            ResType(2079),
            ResType(2071),
            ResType(2033),
        ]
    );
    let font_reference = references
        .iter()
        .find(|reference| reference.name.as_deref() == Some("legacy_font.fnt"))
        .expect("qualified font reference");
    assert_eq!(
        font_reference.candidate_types,
        vec![ResType(2074), ResType(2005)]
    );

    let resolved = file.resolve_resources(&mut resman);
    let image_resolved = resolved
        .iter()
        .find(|resource| resource.reference.name.as_deref() == Some("portrait.tga"))
        .and_then(|resource| resource.resolved.as_ref())
        .expect("qualified image resolves");
    assert_eq!(image_resolved.res_ref(), "portrait");
    assert_eq!(image_resolved.res_type(), ResType(3));
    assert_eq!(image_resolved.to_file(), "portrait.tga");
    let font_resolved = resolved
        .iter()
        .find(|resource| resource.reference.name.as_deref() == Some("legacy_font.fnt"))
        .and_then(|resource| resource.resolved.as_ref())
        .expect("qualified font resolves");
    assert_eq!(font_resolved.res_ref(), "legacy_font");
    assert_eq!(font_resolved.res_type(), ResType(2005));
    assert_eq!(font_resolved.to_file(), "legacy_font.fnt");
}

#[test]
fn json_pointer_numeric_segments_follow_the_document_shape() {
    let mut file = JuiFile::from_value(json!({
        "version": 1,
        "root": {
            "type": "group",
            "metadata": {
                "0": {"label": "numeric object key"},
                "01": {"label": "leading-zero object key"}
            },
            "children": [{"type": "label", "value": "array element"}]
        }
    }));

    // The same RFC 6901 segment is an object key here, not array index zero.
    file.set_value_at("/root/metadata/0/label", json!("edited object key"))
        .expect("numeric object-key path");
    assert_eq!(
        file.raw()
            .pointer("/root/metadata/0/label")
            .and_then(Value::as_str),
        Some("edited object key")
    );
    file.set_value_at("/root/metadata/01/label", json!("edited leading zero key"))
        .expect("leading-zero object-key path");
    assert_eq!(
        file.raw()
            .pointer("/root/metadata/01/label")
            .and_then(Value::as_str),
        Some("edited leading zero key")
    );

    // Numeric segments remain array indices when the document contains an
    // array at that point.
    file.set_value_at("/root/children/0/value", json!("edited array element"))
        .expect("numeric array-index path");
    assert_eq!(
        file.raw()
            .pointer("/root/children/0/value")
            .and_then(Value::as_str),
        Some("edited array element")
    );
}

#[test]
fn bind_formatting_flags_must_be_integers() {
    let file = JuiFile::from_value(json!({
        "version": 1,
        "root": {
            "type": "label",
            "value": {
                "bind": "display_value",
                "number_flags": 1.5,
                "number_precision": true,
                "text_flags": "uppercase"
            },
            "unknown_property": {
                "bind": "opaque_extension_value",
                "number_flags": 1.5,
                "preserve": [true, 7]
            }
        }
    }));
    let diagnostics = file.validate(&JuiValidationOptions::default());
    for key in ["number_flags", "number_precision", "text_flags"] {
        assert!(
            diagnostics.iter().any(|diagnostic| {
                diagnostic.code == "jui.bind-flag-invalid"
                    && diagnostic
                        .path
                        .as_ref()
                        .is_some_and(|path| path.to_json_pointer() == format!("/root/value/{key}"))
                    && !diagnostic.save_blocking()
            }),
            "missing integer diagnostic for {key}: {diagnostics:?}"
        );
    }
    assert_eq!(
        file.raw()
            .pointer("/root/unknown_property/preserve/1")
            .and_then(Value::as_i64),
        Some(7)
    );
    assert!(!diagnostics.iter().any(|diagnostic| {
        diagnostic
            .path
            .as_ref()
            .is_some_and(|path| path.to_json_pointer().starts_with("/root/unknown_property"))
    }));
}

#[test]
fn raw_source_is_exact_until_dirty_and_then_deterministic() {
    let source = br#" { "version": 1, "root": { "type": "col" } }"#;
    let mut file = read_jui(&mut Cursor::new(source.to_vec())).expect("read source");
    let mut untouched = Vec::new();
    write_jui(&mut untouched, &file).expect("write untouched source");
    assert_eq!(untouched, source);
    assert!(!file.is_dirty());

    file.value_mut()
        .as_object_mut()
        .expect("root object")
        .insert("custom".to_string(), json!({"kept": true}));
    let mut dirty = Vec::new();
    write_jui(&mut dirty, &file).expect("write dirty source");
    assert!(dirty.ends_with(b"\n"));
    assert_ne!(dirty, source);
    assert_eq!(dirty, file.to_json_bytes().expect("canonical bytes"));
    assert_eq!(
        parse_jui(std::str::from_utf8(&dirty).expect("utf8"))
            .expect("round trip")
            .value()
            .pointer("/custom/kept"),
        Some(&Value::Bool(true))
    );
}

#[test]
fn duplicate_keys_are_rejected_before_value_conversion() {
    let top =
        JuiFile::parse(br#"{"version":1,"version":1}"#).expect_err("top-level duplicate must fail");
    assert!(matches!(top, nwtypes::jui::JuiError::DuplicateKey { .. }));
    let nested = JuiFile::parse(br#"{"root":{"type":"col","type":"row"}}"#)
        .expect_err("nested duplicate must fail");
    assert!(nested.to_string().contains("/root"));
}

#[test]
fn invalid_source_and_known_property_failures_are_distinct() {
    let invalid_utf8 = JuiFile::parse(&[0xff]).expect_err("invalid UTF-8 must fail parsing");
    assert!(matches!(invalid_utf8, nwtypes::jui::JuiError::Utf8(_)));
    assert!(JuiFile::parse(br#"{"version":1,"root":}"#).is_err());

    for (source, expected_code) in [
        (json!([]), "jui.root-not-object"),
        (json!({"version": 1}), "jui.missing-root"),
        (json!({"version": 1, "root": []}), "jui.root-not-object"),
    ] {
        let diagnostics = JuiFile::from_value(source).validate(&JuiValidationOptions::default());
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == expected_code && diagnostic.save_blocking()),
            "missing blocking {expected_code}: {diagnostics:?}"
        );
    }

    let malformed_optional = JuiFile::from_value(json!({
        "version": 1,
        "root": {"type": "label", "width": "wide", "enabled": 7}
    }));
    let diagnostics = malformed_optional.validate(&JuiValidationOptions::default());
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic.code == "jui.number-property-invalid" && !diagnostic.save_blocking()
    }));
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic.code == "jui.boolean-property-invalid" && !diagnostic.save_blocking()
    }));
}

#[test]
fn unknown_kinds_and_properties_remain_raw_and_warn() {
    let file = JuiFile::from_value(json!({
        "version": 1,
        "root": {
            "type": "future_widget",
            "future_property": {"nested": [1, 2, 3]},
            "id": "same"
        },
        "extra_window_property": "preserve"
    }));
    let root = file.window().expect("window").root().expect("root");
    assert!(matches!(root.kind(), JuiElementKind::Unknown(name) if name == "future_widget"));
    assert!(
        root.unknown_properties()
            .iter()
            .any(|(key, _)| *key == "future_property")
    );
    assert!(
        file.window()
            .expect("window")
            .unknown_properties()
            .iter()
            .any(|(key, _)| *key == "extra_window_property")
    );
    let diagnostics = file.validate(&JuiValidationOptions::default());
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "jui.unknown-element-kind")
    );
    assert!(
        diagnostics
            .iter()
            .all(|diagnostic| !diagnostic.save_blocking())
    );
}

#[test]
fn validation_reports_structural_errors_and_target_compatibility() {
    let file = JuiFile::from_value(json!({
        "version": 2,
        "root": {"type": "col", "children": "not-an-array"}
    }));
    let diagnostics = file.validate(&JuiValidationOptions::for_target(JuiGameBuild::new(
        8193, 30, 0,
    )));
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "jui.future-version")
    );
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "jui.children-not-array")
    );
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "jui.unsupported-target")
    );
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.severity == JuiSeverity::Error
                && diagnostic.save_blocking())
    );
}

#[test]
fn only_the_established_current_target_is_compatibility_clean() {
    let file = parse_fixture(FIXTURES[0]);
    let current = file.validate(&JuiValidationOptions::for_target(CURRENT_JUI_GAME_BUILD));
    assert!(
        !current
            .iter()
            .any(|diagnostic| diagnostic.code == "jui.unsupported-target")
    );
    for target in [
        JuiGameBuild::new(8193, 37, 16),
        JuiGameBuild::new(8193, 38, 0),
        JuiGameBuild::new(9999, 1, 0),
    ] {
        let diagnostics = file.validate(&JuiValidationOptions::for_target(target));
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == "jui.unsupported-target"),
            "target {target} should be explicitly unsupported"
        );
    }
}

#[test]
fn resource_manager_loading_and_optional_lookup_work() {
    let source = include_bytes!("fixtures/jui/01_minimal_window.jui.json").to_vec();
    let rr = ResRef::new("sample", JUI_RES_TYPE).expect("valid jui resref");
    let container = read_resmemfile("jui-test", rr, source).expect("memory resource");
    let mut resman = ResMan::new(0, NwnTextContext::english());
    resman.add(Arc::new(container));

    let file = JuiFile::from_resman(&mut resman, "sample", CachePolicy::Bypass)
        .expect("load JUI from manager");
    assert_eq!(file.window().and_then(|window| window.version()), Some(1));
    assert!(
        JuiFile::optional_from_resman(&mut resman, "sample", CachePolicy::Bypass)
            .expect("optional existing")
            .is_some()
    );
    assert!(
        JuiFile::optional_from_resman(&mut resman, "missing", CachePolicy::Bypass)
            .expect("optional missing")
            .is_none()
    );

    let wrong_rr = ResRef::new("wrong", ResType(2022)).expect("valid wrong resref");
    let wrong = read_resmemfile("wrong-type", wrong_rr, b"{}".to_vec()).expect("wrong resource");
    let error = JuiFile::from_res(&wrong.res(), CachePolicy::Bypass)
        .expect_err("wrong resource type must fail");
    assert!(error.to_string().contains("expected jui resource"));
}

#[test]
fn canonical_nui_names_are_public() {
    fn assert_names<'a>(
        _window: Option<NuiWindow<'a>>,
        _layout: Option<NuiLayout<'a>>,
        _widget: Option<NuiWidget<'a>>,
        _list: Option<NuiList<'a>>,
        _combo: Option<NuiCombo<'a>>,
        _tabs: Option<NuiTabBar<'a>>,
        _chart: Option<NuiChart<'a>>,
        _draw: Option<NuiDrawList<'a>>,
    ) {
    }
    assert_names(None, None, None, None, None, None, None, None);
}

#[test]
fn semantic_views_expose_authoritative_raw_values() {
    let file = parse_fixture(FIXTURES[6]);
    assert_eq!(file.raw(), file.value());
    let window = file.window().expect("window");
    assert_eq!(
        window.raw().pointer("/version").and_then(Value::as_u64),
        Some(1)
    );
    let element = file
        .elements()
        .into_iter()
        .find(|element| element.id() == Some("sample_draw_list"))
        .expect("draw list element");
    assert_eq!(
        element.raw().pointer("/type").and_then(Value::as_str),
        Some("spacer")
    );
    let primitive = element
        .draw_primitives()
        .into_iter()
        .next()
        .expect("primitive");
    assert_eq!(
        primitive.raw().pointer("/type").and_then(Value::as_i64),
        Some(0)
    );
}

#[test]
fn raw_backed_property_mutations_preserve_unknown_values() {
    let mut file = parse_fixture(FIXTURES[0]);
    let welcome_value = format!(
        "{}/value",
        file.elements()
            .into_iter()
            .find(|element| element.id() == Some("welcome_label"))
            .expect("welcome label")
            .path()
            .to_json_pointer()
    );
    let root = JuiPath::from_json_pointer("/root").expect("root path");
    assert!(
        file.set_property(&root, "unknown_property", json!({"kept": [true, 2]}))
            .expect("set property")
            .is_none()
    );
    assert_eq!(
        file.raw()
            .pointer("/root/unknown_property/kept/1")
            .and_then(Value::as_i64),
        Some(2)
    );
    let previous = file
        .set_value_at(&welcome_value, json!("Changed"))
        .expect("set existing value");
    assert_eq!(previous.as_str(), Some("Hello from JUI"));
    assert_eq!(
        file.raw().pointer(&welcome_value).and_then(Value::as_str),
        Some("Changed")
    );
    assert_eq!(
        file.remove_property_at("/root", "unknown_property")
            .expect("remove property")
            .pointer("/kept/0")
            .and_then(Value::as_bool),
        Some(true)
    );
    assert!(file.raw().pointer("/root/unknown_property").is_none());
    assert_eq!(
        file.remove_value_at(&welcome_value)
            .expect("remove value")
            .as_str(),
        Some("Changed")
    );
}

#[test]
fn embedded_row_template_and_swap_views_have_exact_paths_and_contexts() {
    let file = JuiFile::from_value(json!({
        "version": 1,
        "root": {
            "type": "col",
            "id": "root",
            "children": [{
                "type": "list",
                "id": "items",
                "row_template": [
                    [{
                        "type": "button_image",
                        "id": "row_image",
                        "label": "row_texture"
                    }, 48, false]
                ],
                "swap_id": "items_view",
                "swap_routes": ["show_items", "show_other"],
                "swap_views": [{
                    "type": "group",
                    "id": "alternate",
                    "children": [{
                        "type": "label",
                        "id": "alternate_label",
                        "font": "alternate_font",
                        "value": "Alternate"
                    }]
                }]
            }]
        }
    }));
    let elements = file.elements();
    let row = elements
        .iter()
        .find(|element| element.id() == Some("row_image"))
        .expect("row-template element");
    assert_eq!(
        row.path().to_json_pointer(),
        "/root/children/0/row_template/0/0"
    );
    assert_eq!(row.context(), JuiElementContext::ListRowTemplate);
    assert!(row.is_embedded());

    let host = elements
        .iter()
        .find(|element| element.id() == Some("items"))
        .expect("list host");
    let cell = host
        .row_template()
        .into_iter()
        .next()
        .expect("template cell");
    assert_eq!(
        cell.path().to_json_pointer(),
        "/root/children/0/row_template/0"
    );
    assert!(cell.is_tuple());
    assert_eq!(cell.width(), Some(48.0));
    assert_eq!(cell.variable(), Some(false));
    assert_eq!(
        cell.element().expect("cell element").id(),
        Some("row_image")
    );
    assert_eq!(host.swap_id(), Some("items_view"));
    assert_eq!(host.swap_routes(), vec!["show_items", "show_other"]);
    let views = host.swap_views();
    assert_eq!(views.len(), 1);
    let view = views.first().expect("one swap view");
    assert_eq!(
        view.path().to_json_pointer(),
        "/root/children/0/swap_views/0"
    );
    assert_eq!(view.context(), JuiElementContext::ExternalSwapView);
    assert!(view.is_external_extension());
    assert!(host.has_swap_extension());
    assert!(
        host.extension_properties()
            .iter()
            .any(|(key, _)| *key == "swap_views")
    );

    let references = file.resource_references();
    assert!(references.iter().any(|reference| {
        reference.name.as_deref() == Some("row_texture")
            && reference.json_pointer() == "/root/children/0/row_template/0/0/label"
    }));
    assert!(references.iter().any(|reference| {
        reference.name.as_deref() == Some("alternate_font")
            && reference.json_pointer() == "/root/children/0/swap_views/0/children/0/font"
    }));
}

#[test]
fn embedded_ids_are_validated_and_unknown_extension_payloads_round_trip() {
    let mut file = JuiFile::from_value(json!({
        "version": 1,
        "root": {
            "type": "group",
            "children": [],
            "row_template": [[
                {"type": "label", "id": "duplicate", "value": "A"},
                0,
                true
            ]],
            "swap_views": [{
                "type": "future_widget",
                "id": "duplicate",
                "future": {"preserve": true}
            }],
            "swap_routes": ["route_a"],
            "authoring_extension": {"keep": [1, 2, 3]}
        }
    }));
    let diagnostics = file.validate(&JuiValidationOptions::default());
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic.code == "jui.duplicate-id"
            && diagnostic.path.as_ref().is_some_and(|path| {
                path.to_json_pointer().contains("row_template")
                    || path.to_json_pointer().contains("swap_views")
            })
    }));
    assert!(
        diagnostics
            .iter()
            .all(|diagnostic| !diagnostic.save_blocking())
    );
    let original = file.raw().clone();
    file.set_value_at(
        "/root/row_template/0/0/value",
        json!("edited embedded value"),
    )
    .expect("edit embedded value");
    assert_eq!(
        file.raw()
            .pointer("/root/row_template/0/0/value")
            .and_then(Value::as_str),
        Some("edited embedded value")
    );
    assert_eq!(
        file.raw()
            .pointer("/root/authoring_extension/keep/2")
            .and_then(Value::as_i64),
        Some(3)
    );
    let bytes = file.to_json_bytes().expect("write edited embedded value");
    let round_trip = JuiFile::parse(&bytes).expect("parse edited embedded value");
    assert_eq!(
        round_trip
            .raw()
            .pointer("/root/row_template/0/0/value")
            .and_then(Value::as_str),
        Some("edited embedded value")
    );
    assert_ne!(round_trip.raw(), &original);
}

#[test]
fn child_insert_remove_reorder_and_reparent_move_raw_values() {
    let mut file = JuiFile::from_value(json!({
        "version": 1,
        "root": {
            "type": "col",
            "unknown_root": {"preserve": true},
            "children": [
                {"id": "a", "type": "label", "value": "A"},
                {"id": "b", "type": "group", "children": [
                    {"id": "b1", "type": "label", "value": "B1"}
                ]}
            ]
        }
    }));
    file.insert_child_at(
        "/root",
        1,
        json!({"id": "c", "type": "future_widget", "unknown": {"raw": 7}}),
    )
    .expect("insert child");
    file.reorder_child_at("/root/children/2", 0)
        .expect("reorder child");
    assert_eq!(
        file.raw()
            .pointer("/root/children/0/id")
            .and_then(Value::as_str),
        Some("b")
    );
    assert_eq!(
        file.raw()
            .pointer("/root/children/2/id")
            .and_then(Value::as_str),
        Some("c")
    );

    file.reparent_child_at("/root/children/2", "/root/children/0", 0)
        .expect("reparent child");
    assert_eq!(
        file.raw()
            .pointer("/root/children/0/children/0/id")
            .and_then(Value::as_str),
        Some("c")
    );
    assert_eq!(
        file.raw()
            .pointer("/root/children/0/children/0/unknown/raw")
            .and_then(Value::as_i64),
        Some(7)
    );

    let removed = file
        .remove_child_at("/root/children/0/children/0")
        .expect("remove child");
    assert_eq!(removed.get("id").and_then(Value::as_str), Some("c"));
    assert!(file.raw().pointer("/root/unknown_root/preserve").is_some());
}

#[test]
fn invalid_mutation_paths_return_structured_errors() {
    let mut file = parse_fixture(FIXTURES[0]);
    let error = file
        .set_property_at("/root/missing", "key", Value::Null)
        .expect_err("missing object path");
    assert!(matches!(
        error,
        nwtypes::jui::JuiError::Mutation(JuiMutationError::PathNotFound { .. })
    ));

    let error = file
        .insert_child_at("/root/children/0/value", 0, json!({"type": "label"}))
        .expect_err("widget is not a child parent");
    assert!(matches!(
        error,
        nwtypes::jui::JuiError::Mutation(JuiMutationError::ExpectedObject { .. })
    ));

    let error = file
        .remove_child_at("/root/children")
        .expect_err("array path is not a child element");
    assert!(matches!(
        error,
        nwtypes::jui::JuiError::Mutation(JuiMutationError::InvalidChildPath { .. })
    ));
    assert!(JuiPath::from_json_pointer("root").is_err());
    assert!(JuiPath::from_json_pointer("/root/~2bad").is_err());
}
