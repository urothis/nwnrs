#![allow(missing_docs)]

use nwtypes::{
    encoding::NwnTextContext,
    gff::{
        GffCExoLocString, GffResourceQuery, GffResourceResolution, GffResourceResolver, GffRoot,
        GffSourceEncoding, GffStruct, GffValue,
        semantic::{
            DialogEdgeKind, DialogNodeKind, DlgDocument, DlgEdit, LocalizedString,
            creature::{BicDocument, CreatureConstructor, CreatureEdit, CreatureKind, UtcDocument},
            item::{ItemConstructor, ItemDocument, ItemEdit},
        },
    },
};

trait TestResultExt<T> {
    fn test_context(self, context: &str) -> Result<T, String>;
}

impl<T, E: std::fmt::Display> TestResultExt<T> for Result<T, E> {
    fn test_context(self, context: &str) -> Result<T, String> {
        self.map_err(|error| format!("{context}: {error}"))
    }
}

impl<T> TestResultExt<T> for Option<T> {
    fn test_context(self, context: &str) -> Result<T, String> {
        self.ok_or_else(|| context.to_string())
    }
}

fn utc_root() -> Result<GffRoot, String> {
    let mut root = GffRoot::new("UTC ");
    root.put_value("TemplateResRef", GffValue::ResRef("guard".to_string()))
        .test_context("template")?;
    root.put_value(
        "LocName",
        GffValue::CExoLocString(GffCExoLocString {
            str_ref: 42,
            entries: vec![(0, "Guard".to_string()), (1, "Garde".to_string())],
        }),
    )
    .test_context("name")?;
    root.put_value("Appearance_Type", GffValue::Dword(6))
        .test_context("appearance")?;
    let mut class = GffStruct::new(7);
    class
        .put_value("Class", GffValue::Dword(2))
        .test_context("class")?;
    class
        .put_value("ClassLevel", GffValue::Dword(3))
        .test_context("level")?;
    class
        .put_value("CustomBlob", GffValue::Void(vec![0, 1, 2]))
        .test_context("custom")?;
    root.put_value("ClassList", GffValue::List(vec![class]))
        .test_context("classes")?;
    Ok(root)
}

fn uti_root() -> Result<GffRoot, String> {
    let mut root = GffRoot::new("UTI ");
    root.put_value("TemplateResRef", GffValue::ResRef("longsword".to_string()))
        .test_context("template")?;
    root.put_value("Tag", GffValue::ResRef("longsword".to_string()))
        .test_context("tag")?;
    root.put_value(
        "LocalizedName",
        GffValue::CExoLocString(GffCExoLocString {
            str_ref: 0x0100_0001,
            entries: vec![(0, "Longsword".to_string())],
        }),
    )
    .test_context("name")?;
    root.put_value("BaseItem", GffValue::Dword(1))
        .test_context("base item")?;
    let mut property = GffStruct::new(3);
    property
        .put_value("PropertyName", GffValue::Dword(5))
        .test_context("property")?;
    property
        .put_value("Subtype", GffValue::Dword(1))
        .test_context("subtype")?;
    root.put_value("PropertiesList", GffValue::List(vec![property]))
        .test_context("properties")?;
    Ok(root)
}

fn dlg_link(id: i32, index: i64, is_child: bool) -> Result<GffStruct, String> {
    let mut link = GffStruct::new(id);
    link.put_value(
        "Index",
        GffValue::Dword(u32::try_from(index).test_context("fixture index")?),
    )
    .test_context("index")?;
    link.put_value("IsChild", GffValue::Byte(u8::from(is_child)))
        .test_context("is child")?;
    Ok(link)
}

fn dlg_root() -> Result<GffRoot, String> {
    let mut root = GffRoot::new("DLG ");
    root.put_value("Tag", GffValue::CExoString("guard_talk".to_string()))
        .test_context("tag")?;
    root.put_value(
        "StartingList",
        GffValue::List(vec![dlg_link(30, 0, false).test_context("starting link")?]),
    )
    .test_context("starting list")?;

    let mut entry = GffStruct::new(10);
    entry
        .put_value(
            "Text",
            GffValue::CExoLocString(GffCExoLocString {
                str_ref: 11,
                entries: vec![(0, "Greetings".to_string())],
            }),
        )
        .test_context("entry text")?;
    entry
        .put_value("Speaker", GffValue::CExoString("Guard".to_string()))
        .test_context("speaker")?;
    entry
        .put_value(
            "Comment",
            GffValue::CExoString("Greeting branch".to_string()),
        )
        .test_context("comment")?;
    entry
        .put_value("Script", GffValue::ResRef("guard_start".to_string()))
        .test_context("script")?;
    entry
        .put_value(
            "RepliesList",
            GffValue::List(vec![dlg_link(40, 0, false).test_context("reply link")?]),
        )
        .test_context("entry replies")?;

    let mut reply = GffStruct::new(20);
    reply
        .put_value(
            "Text",
            GffValue::CExoLocString(GffCExoLocString {
                str_ref: 12,
                entries: vec![(0, "Farewell".to_string())],
            }),
        )
        .test_context("reply text")?;
    reply
        .put_value(
            "EntriesList",
            GffValue::List(vec![dlg_link(42, 0, true).test_context("entry link")?]),
        )
        .test_context("reply entries")?;
    root.put_value("EntryList", GffValue::List(vec![entry]))
        .test_context("entry list")?;
    root.put_value("ReplyList", GffValue::List(vec![reply]))
        .test_context("reply list")?;
    Ok(root)
}

fn dlg_document() -> Result<DlgDocument, String> {
    DlgDocument::from_root(
        dlg_root().test_context("DLG root")?,
        GffSourceEncoding::Json,
        NwnTextContext::english(),
    )
    .test_context("dlg")
}

fn dlg_node_id(
    document: &DlgDocument,
    kind: DialogNodeKind,
    index: usize,
) -> Result<String, String> {
    Ok(document
        .projection()
        .nodes
        .into_iter()
        .find(|node| node.kind == kind && node.index == index)
        .test_context("dialog node")?
        .id)
}

#[test]
fn binary_and_json_sources_have_equivalent_creature_projections() -> Result<(), String> {
    let root = utc_root().test_context("UTC root")?;
    let json = nwtypes::gff::gff_root_to_json_bytes(&root).test_context("json")?;
    let source = nwtypes::gff::GffDocument::from_root(
        root.clone(),
        GffSourceEncoding::Binary,
        NwnTextContext::english(),
    )
    .test_context("binary source")?;
    let binary = source.to_bytes().test_context("binary bytes")?;
    let from_json =
        UtcDocument::from_bytes(&json, NwnTextContext::english()).test_context("utc json")?;
    let from_binary =
        UtcDocument::from_bytes(&binary, NwnTextContext::english()).test_context("utc binary")?;
    assert_eq!(
        from_json.projection().identity,
        from_binary.projection().identity
    );
    let mut json_fields = from_json.projection().fields;
    let mut binary_fields = from_binary.projection().fields;
    json_fields.sort_by_key(|field| field.path.to_string());
    binary_fields.sort_by_key(|field| field.path.to_string());
    assert_eq!(json_fields, binary_fields);
    assert_eq!(from_json.to_bytes().test_context("json no-op")?, json);
    assert_eq!(from_binary.to_bytes().test_context("binary no-op")?, binary);
    Ok(())
}

#[test]
fn creature_localized_edit_preserves_strref_and_inverse() -> Result<(), String> {
    let mut document = UtcDocument::from_root(
        utc_root().test_context("UTC root")?,
        GffSourceEncoding::Json,
        NwnTextContext::english(),
    )
    .test_context("utc")?;
    let result = document
        .apply_edit(CreatureEdit::SetLocalizedField {
            path:            nwtypes::gff::GffPath::field("LocName"),
            language_gender: 0,
            text:            "Updated guard".to_string(),
        })
        .test_context("edit")?;
    let localized = document
        .root()
        .root
        .get_field("LocName")
        .and_then(|field| match field.value() {
            GffValue::CExoLocString(value) => Some(value),
            _ => None,
        })
        .test_context("localized GFF field is missing or has the wrong type")?;
    assert_eq!(localized.str_ref, 42);
    assert_eq!(
        localized
            .entries
            .get(1)
            .map(|(language, text)| (*language, text.as_str())),
        Some((1, "Garde"))
    );
    assert_eq!(
        localized
            .entries
            .first()
            .map(|(language, text)| (*language, text.as_str())),
        Some((0, "Updated guard"))
    );
    document
        .apply_inverse(&result.inverse)
        .test_context("inverse")?;
    assert_eq!(
        document.root(),
        &utc_root().test_context("UTC root after inverse")?
    );
    Ok(())
}

#[test]
fn stable_creature_ids_follow_reordering() -> Result<(), String> {
    let mut root = utc_root().test_context("UTC root")?;
    let mut second = GffStruct::new(9);
    second
        .put_value("Class", GffValue::Dword(3))
        .test_context("class")?;
    root.put_value(
        "ClassList",
        GffValue::List(vec![
            root.root
                .get_field("ClassList")
                .and_then(|field| match field.value() {
                    GffValue::List(entries) => entries.first().cloned(),
                    _ => None,
                })
                .test_context("first class fixture is missing")?,
            second,
        ]),
    )
    .test_context("classes")?;
    let mut document =
        UtcDocument::from_root(root, GffSourceEncoding::Json, NwnTextContext::english())
            .test_context("utc")?;
    let before = document.projection();
    let list = nwtypes::gff::GffPath::field("ClassList");
    document
        .apply_edit(CreatureEdit::MoveListEntry {
            path: list,
            from: 0,
            to:   1,
        })
        .test_context("move")?;
    let after = document.projection();
    let old_second = before
        .lists
        .first()
        .and_then(|list| list.records.get(1))
        .map(|record| record.id.clone())
        .test_context("second projected record is missing")?;
    assert_eq!(
        after
            .lists
            .first()
            .and_then(|list| list.records.first())
            .map(|record| record.id.as_str()),
        Some(old_second.as_str())
    );
    Ok(())
}

#[test]
fn item_property_edit_is_typed_and_lossless() -> Result<(), String> {
    let mut document = ItemDocument::from_root(
        uti_root().test_context("UTI root")?,
        GffSourceEncoding::Json,
        NwnTextContext::english(),
    )
    .test_context("uti")?;
    let result = document
        .apply_edit(ItemEdit::SetPropertyField {
            list_path: nwtypes::gff::GffPath::field("PropertiesList"),
            index:     0,
            label:     "Subtype".to_string(),
            value:     GffValue::Dword(4),
        })
        .test_context("property edit")?;
    assert_eq!(
        document
            .projection()
            .properties
            .first()
            .and_then(|property| property.subtype),
        Some(4)
    );
    document
        .apply_inverse(&result.inverse)
        .test_context("undo")?;
    let restored = document.projection();
    assert_eq!(
        restored
            .properties
            .first()
            .and_then(|property| property.subtype),
        Some(1)
    );
    assert_eq!(
        restored.properties.first().map(|property| property.raw.id),
        Some(3)
    );
    Ok(())
}

#[test]
fn constructors_produce_typed_neutral_roots() -> Result<(), String> {
    let utc = CreatureConstructor::new(CreatureKind::Utc, GffSourceEncoding::Json)
        .with_template_res_ref("new_guard")
        .with_name("New Guard")
        .with_class(2, 1)
        .build()
        .test_context("utc constructor")?;
    assert_eq!(utc.root().file_type, "UTC ");
    assert!(matches!(
        utc.root().root.get_field("ClassList").map(|field| field.value()),
        Some(GffValue::List(entries)) if entries.len() == 1
    ));

    let item = ItemConstructor::new(GffSourceEncoding::Json)
        .with_template_res_ref("new_sword")
        .with_name("New Sword")
        .with_base_item(1)
        .build()
        .test_context("uti constructor")?;
    assert_eq!(item.root().file_type, "UTI ");
    assert_eq!(item.projection().identity.stack_size, Some(1));
    assert_eq!(item.projection().identity.tag.as_deref(), Some("new_sword"));
    Ok(())
}

#[derive(Default)]
struct Resolver;

impl GffResourceResolver for Resolver {
    fn resolve(
        &self,
        query: &GffResourceQuery,
    ) -> Result<Option<GffResourceResolution>, nwtypes::gff::GffResolveError> {
        let mut resolution = GffResourceResolution::new(query.reference.clone());
        resolution.label = Some(query.reference.resref.to_ascii_uppercase());
        resolution.writable = true;
        Ok(Some(resolution))
    }
}

#[test]
fn resolver_hooks_preserve_raw_references() -> Result<(), String> {
    let document = BicDocument::from_root(
        {
            let mut root = GffRoot::new("BIC ");
            root.put_value("ScriptHeartbeat", GffValue::ResRef("heartbeat".to_string()))
                .test_context("script")?;
            root
        },
        GffSourceEncoding::Json,
        NwnTextContext::english(),
    )
    .test_context("bic")?;
    let references = document.resolve_references(&Resolver);
    assert_eq!(references.len(), 1);
    assert_eq!(
        references
            .first()
            .map(|reference| reference.reference.resref.as_str()),
        Some("heartbeat")
    );
    assert_eq!(
        references.first().and_then(|reference| reference
            .resolution
            .as_ref()
            .and_then(|value| value.label.as_deref())),
        Some("HEARTBEAT")
    );
    Ok(())
}

#[test]
fn localized_primitive_round_trips_every_entry() -> Result<(), String> {
    let mut value = LocalizedString {
        str_ref: 99,
        entries: vec![
            nwtypes::gff::semantic::LocalizedEntry {
                language_gender: 0,
                text:            "one".to_string(),
            },
            nwtypes::gff::semantic::LocalizedEntry {
                language_gender: 3,
                text:            "trois".to_string(),
            },
        ],
    };
    value.set_text(0, "updated");
    let native = value.to_gff();
    assert_eq!(native.str_ref, 99);
    assert_eq!(native.entries.len(), 2);
    assert_eq!(LocalizedString::from_gff(&native).text(3), Some("trois"));
    Ok(())
}

#[test]
fn dlg_projection_owns_top_level_nodes_and_typed_edges() -> Result<(), String> {
    let document = dlg_document().test_context("DLG document")?;
    let projection = document.projection();
    assert_eq!(projection.nodes.len(), 3);
    assert_eq!(
        projection.nodes.first().map(|node| node.id.as_str()),
        Some(projection.root_id.as_str())
    );
    assert_eq!(
        projection
            .nodes
            .iter()
            .filter(|node| node.kind == DialogNodeKind::Entry)
            .count(),
        1
    );
    assert_eq!(
        projection
            .nodes
            .iter()
            .filter(|node| node.kind == DialogNodeKind::Reply)
            .count(),
        1
    );
    assert_eq!(projection.edges.len(), 3);
    assert_eq!(projection.starts.len(), 1);
    assert_eq!(
        projection
            .edges
            .iter()
            .filter(|edge| edge.kind == DialogEdgeKind::Start)
            .count(),
        1
    );
    assert_eq!(
        projection
            .edges
            .iter()
            .filter(|edge| edge.kind == DialogEdgeKind::Canonical)
            .count(),
        1
    );
    assert_eq!(
        projection
            .edges
            .iter()
            .filter(|edge| edge.kind == DialogEdgeKind::Link)
            .count(),
        1
    );
    let entry = projection
        .nodes
        .iter()
        .find(|node| node.kind == DialogNodeKind::Entry)
        .test_context("entry node is missing")?;
    assert_eq!(entry.speaker.as_deref(), Some("Guard"));
    assert_eq!(entry.comment.as_deref(), Some("Greeting branch"));
    assert_eq!(entry.script.as_deref(), Some("guard_start"));
    assert_eq!(entry.depth, Some(1));
    assert_eq!(
        projection
            .nodes
            .iter()
            .find(|node| node.kind == DialogNodeKind::Reply)
            .and_then(|node| node.depth),
        Some(2)
    );
    Ok(())
}

#[test]
fn dlg_id_edits_are_typed_and_have_exhaustive_inverses() -> Result<(), String> {
    let mut document = dlg_document().test_context("DLG document")?;
    let entry_id = dlg_node_id(&document, DialogNodeKind::Entry, 0)?;
    let edge_id = document
        .projection()
        .edges
        .into_iter()
        .find(|edge| edge.kind == DialogEdgeKind::Canonical)
        .test_context("canonical edge is missing")?
        .id;
    let node_edit = document
        .apply_edit(DlgEdit::SetNodeFieldById {
            node_id: entry_id.clone(),
            label:   "Comment".to_string(),
            value:   GffValue::CExoString("Updated".to_string()),
        })
        .test_context("node edit")?;
    let edge_edit = document
        .apply_edit(DlgEdit::SetEdgeField {
            edge_id: edge_id.clone(),
            label:   "IsChild".to_string(),
            value:   GffValue::Byte(1),
        })
        .test_context("edge edit")?;
    assert_eq!(
        document
            .projection()
            .nodes
            .iter()
            .find(|node| node.kind == DialogNodeKind::Entry)
            .and_then(|node| node.comment.as_deref()),
        Some("Updated")
    );
    assert_eq!(
        document
            .projection()
            .edges
            .iter()
            .find(|edge| edge.id == edge_id && edge.kind == DialogEdgeKind::Link)
            .map(|edge| edge.source.clone()),
        Some(entry_id.clone())
    );
    document
        .apply_inverse(&edge_edit.inverse)
        .test_context("undo edge")?;
    document
        .apply_inverse(&node_edit.inverse)
        .test_context("undo node")?;
    assert_eq!(
        document.root(),
        &dlg_root().test_context("DLG root after inverses")?
    );
    Ok(())
}

#[test]
fn dlg_add_node_link_and_reorder_remap_indices() -> Result<(), String> {
    let mut document = dlg_document().test_context("DLG document")?;
    let old_entry = dlg_node_id(&document, DialogNodeKind::Entry, 0)?;
    let before_projection = document.projection();
    let old_start_edge = before_projection
        .edges
        .iter()
        .find(|edge| edge.kind == DialogEdgeKind::Start)
        .test_context("start edge is missing")?
        .id
        .clone();
    let old_canonical_edge = before_projection
        .edges
        .iter()
        .find(|edge| edge.kind == DialogEdgeKind::Canonical)
        .test_context("canonical edge is missing")?
        .id
        .clone();
    let add = document
        .apply_edit(DlgEdit::AddNodeById {
            parent_id: nwtypes::gff::semantic::DLG_ROOT_ID.to_string(),
            index:     Some(0),
            node:      None,
        })
        .test_context("add node")?;
    assert_eq!(
        document
            .root()
            .root
            .get_field("EntryList")
            .and_then(|field| match field.value() {
                GffValue::List(rows) => Some(rows.len()),
                _ => None,
            }),
        Some(2)
    );
    let projection = document.projection();
    let moved_old_entry = projection
        .nodes
        .iter()
        .find(|node| node.id == old_entry)
        .test_context("old entry was not retained")?
        .index;
    assert_eq!(moved_old_entry, 1);
    assert!(
        projection
            .edges
            .iter()
            .any(|edge| { edge.kind == DialogEdgeKind::Start && edge.target_index == Some(1) })
    );
    assert!(
        projection
            .edges
            .iter()
            .any(|edge| edge.id == old_start_edge)
    );
    assert!(
        projection
            .edges
            .iter()
            .any(|edge| edge.id == old_canonical_edge)
    );
    let entry_id = dlg_node_id(&document, DialogNodeKind::Entry, 1)?;
    let reply_id = dlg_node_id(&document, DialogNodeKind::Reply, 0)?;
    document
        .apply_edit(DlgEdit::AddLink {
            source_id: entry_id.clone(),
            target_id: reply_id,
            index:     Some(0),
        })
        .test_context("add link")?;
    let links = document
        .projection()
        .edges
        .into_iter()
        .filter(|edge| edge.source == entry_id)
        .collect::<Vec<_>>();
    assert_eq!(links.len(), 2);
    let first_link = links.first().test_context("the added link is missing")?;
    assert_eq!(first_link.kind, DialogEdgeKind::Link);
    let reorder = document
        .apply_edit(DlgEdit::ReorderEdge {
            edge_id: first_link.id.clone(),
            index:   1,
        })
        .test_context("reorder")?;
    assert_eq!(
        document
            .projection()
            .edges
            .iter()
            .find(|edge| edge.source == entry_id)
            .map(|edge| edge.kind),
        Some(DialogEdgeKind::Canonical)
    );
    document
        .apply_inverse(&reorder.inverse)
        .test_context("undo reorder")?;
    document
        .apply_inverse(&add.inverse)
        .test_context("undo add")?;
    assert_eq!(
        document.root(),
        &dlg_root().test_context("DLG root after inverses")?
    );
    Ok(())
}

#[test]
fn dlg_delete_orphaned_subtree_remaps_and_undoes_atomically() -> Result<(), String> {
    let mut document = dlg_document().test_context("DLG document")?;
    let start_id = document
        .projection()
        .edges
        .into_iter()
        .find(|edge| edge.kind == DialogEdgeKind::Start)
        .test_context("start edge is missing")?
        .id;
    let result = document
        .apply_edit(DlgEdit::RemoveBranch {
            edge_id: start_id,
            mode:    "deleteOrphanedSubtree".to_string(),
        })
        .test_context("delete branch")?;
    for label in ["StartingList", "EntryList", "ReplyList"] {
        assert!(matches!(
            document.root().root.get_field(label).map(|field| field.value()),
            Some(GffValue::List(rows)) if rows.is_empty()
        ));
    }
    document
        .apply_inverse(&result.inverse)
        .test_context("undo branch")?;
    assert_eq!(
        document.root(),
        &dlg_root().test_context("DLG root after inverse")?
    );
    Ok(())
}

#[test]
fn dlg_clone_branch_allocates_fresh_ids_and_keeps_original() -> Result<(), String> {
    let mut document = dlg_document().test_context("DLG document")?;
    let original_entry = dlg_node_id(&document, DialogNodeKind::Entry, 0)?;
    let result = document
        .apply_edit(DlgEdit::CloneBranch {
            source_id: original_entry.clone(),
            parent_id: nwtypes::gff::semantic::DLG_ROOT_ID.to_string(),
            index:     None,
        })
        .test_context("clone branch")?;
    let projection = document.projection();
    assert_eq!(
        projection
            .nodes
            .iter()
            .filter(|node| node.kind == DialogNodeKind::Entry)
            .count(),
        2
    );
    assert_eq!(projection.starts.len(), 2);
    assert_eq!(
        projection
            .nodes
            .iter()
            .filter(|node| node.kind == DialogNodeKind::Reply)
            .count(),
        2
    );
    let ids = projection
        .nodes
        .iter()
        .filter(|node| node.kind == DialogNodeKind::Entry)
        .map(|node| node.struct_id)
        .collect::<Vec<_>>();
    assert!(ids.contains(&10));
    assert!(ids.iter().any(|id| *id != 10));
    document
        .apply_inverse(&result.inverse)
        .test_context("undo clone")?;
    assert_eq!(
        document.root(),
        &dlg_root().test_context("DLG root after inverse")?
    );
    Ok(())
}

#[test]
fn dlg_capture_and_import_branch_remap_native_rows() -> Result<(), String> {
    let document = dlg_document().test_context("DLG document")?;
    let source = dlg_node_id(&document, DialogNodeKind::Entry, 0)?;
    let branch = document
        .capture_branch(&source)
        .test_context("capture branch")?;
    assert_eq!(branch.root_id, source);
    assert_eq!(branch.nodes.len(), 2);
    assert_eq!(branch.edges.len(), 2);

    let mut imported = DlgDocument::new(GffSourceEncoding::Json, NwnTextContext::english())
        .test_context("new dlg")?;
    imported
        .apply_edit(DlgEdit::ImportBranch {
            parent_id: nwtypes::gff::semantic::DLG_ROOT_ID.to_string(),
            branch,
            index: None,
        })
        .test_context("import branch")?;
    let projection = imported.projection();
    assert_eq!(projection.starts.len(), 1);
    assert_eq!(
        projection
            .nodes
            .iter()
            .filter(|node| node.kind == DialogNodeKind::Entry)
            .count(),
        1
    );
    assert_eq!(
        projection
            .nodes
            .iter()
            .filter(|node| node.kind == DialogNodeKind::Reply)
            .count(),
        1
    );
    assert!(
        projection
            .edges
            .iter()
            .any(|edge| edge.kind == DialogEdgeKind::Canonical)
    );
    Ok(())
}

#[test]
fn dlg_malformed_indices_diagnose_but_remain_saveable() -> Result<(), String> {
    let mut root = dlg_root().test_context("DLG root")?;
    root.put_value(
        "StartingList",
        GffValue::List(vec![
            dlg_link(30, 99, false).test_context("malformed link")?,
        ]),
    )
    .test_context("malformed start")?;
    let document = DlgDocument::from_root(root, GffSourceEncoding::Json, NwnTextContext::english())
        .test_context("dlg")?;
    assert!(
        document
            .diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.code == "dlg.start.invalid-index")
    );
    assert!(!document.to_bytes().test_context("save")?.is_empty());
    Ok(())
}
