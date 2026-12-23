//! JUI document views, stable widget IDs and undoable edits. The document
//! retains the original hierarchy and unrecognized properties.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::{
    CURRENT_JUI_GAME_BUILD, JuiDiagnostic, JuiDocument, JuiDocumentMode, JuiDrawPrimitiveKind,
    JuiElementContext, JuiElementKind, JuiError, JuiFile, JuiGameBuild, JuiPath, JuiPathSegment,
    JuiPropertyValue, JuiReferenceValue, JuiResourceKind, JuiSeverity, JuiSourceEdit,
    JuiValidationOptions,
};

/// JUI has one source encoding: UTF-8 JSON. Both `.jui` and `.jui.json`
/// identify this encoding; the suffix is a resource identity concern.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum JuiSourceEncoding {
    /// UTF-8 JSON.
    Json,
}

/// A page request for the projected element hierarchy.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JuiPageRequest {
    /// Number of matching elements to skip.
    pub offset: Option<usize>,
    /// Maximum number of matching elements to return.
    pub limit:  Option<usize>,
    /// Case-insensitive query over labels, ids, paths, kinds, and values.
    pub query:  Option<String>,
}

impl JuiPageRequest {
    /// Parses the historical editor request shape, including aliases used by
    /// older webviews.
    #[must_use]
    pub fn from_value(value: &Value) -> Self {
        let object = value.as_object();
        let read_usize = |key: &str, alternate: &str| {
            object
                .and_then(|object| object.get(key).or_else(|| object.get(alternate)))
                .and_then(value_as_usize)
        };
        let query = object
            .and_then(|object| object.get("query").or_else(|| object.get("search")))
            .and_then(Value::as_str)
            .map(str::to_string);
        Self {
            offset: read_usize("offset", "start"),
            limit: read_usize("limit", "pageSize"),
            query,
        }
    }
}

/// A literal, bind-backed, or StrRef property shown in an inspector.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum JuiSemanticProperty {
    /// A literal JSON value.
    Literal {
        /// Literal JSON value.
        value: Value,
    },
    /// A runtime NUI bind expression and opaque conversion members.
    Bind {
        /// Runtime binding name.
        name:  String,
        /// Additional binding conversion members.
        #[serde(default)]
        extra: Map<String, Value>,
    },
    /// A localization StrRef.
    StrRef {
        /// StrRef integer.
        value: u32,
    },
}

/// Draw-list primitive in a node projection.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JuiPrimitiveProjection {
    /// Stable identity within its owner.
    pub id:        String,
    /// JSON pointer to the primitive object.
    pub path:      String,
    /// Current authored array position.
    pub index:     usize,
    /// Numeric primitive code, if valid.
    pub type_code: Option<i64>,
    /// Known primitive name or `unknown`.
    pub kind:      String,
    /// Original primitive object.
    pub raw:       Value,
}

/// Array-valued property available for lazy editing.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JuiCollectionProjection {
    /// Property name.
    pub name:         String,
    /// JSON pointer to the array.
    pub path:         String,
    /// Number of entries.
    pub count:        usize,
    /// Whether this is the ordinary child hierarchy.
    pub is_children:  bool,
    /// Whether this is a draw list.
    pub is_draw_list: bool,
}

/// Projected element with a stable identity and raw fallback data.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JuiNodeProjection {
    /// Stable editor identity.
    pub id:                String,
    /// Stable parent identity, if any.
    pub parent_id:         Option<String>,
    /// Current position in the owning collection.
    pub index:             usize,
    /// Depth below `/root`.
    pub depth:             usize,
    /// Structural context.
    pub element_context:   String,
    /// Whether this is embedded in a non-children extension collection.
    pub embedded:          bool,
    /// Whether the element can be addressed by semantic edits.
    pub editable:          bool,
    /// Recognized extension name, if any.
    pub extension:         Option<String>,
    /// JSON pointer to the element.
    pub path:              String,
    /// Authored `type` string.
    pub type_name:         String,
    /// Known semantic kind or the unknown authored name.
    pub kind:              String,
    /// Optional authored interactive id.
    pub interactive_id:    Option<String>,
    /// Best display text.
    pub display:           String,
    /// Raw label property.
    pub label:             Option<Value>,
    /// Raw value property.
    pub value:             Option<Value>,
    /// Typed common properties.
    pub properties:        BTreeMap<String, JuiSemanticProperty>,
    /// Child stable identities in authored order.
    pub children:          Vec<String>,
    /// Embedded row-template/swap children.
    pub embedded_children: Vec<String>,
    /// Array-valued property summaries.
    pub collections:       Vec<JuiCollectionProjection>,
    /// Draw-list primitive summaries.
    pub draw_primitives:   Vec<JuiPrimitiveProjection>,
    /// Complete element object, including unknown keys.
    pub raw:               Value,
    /// Element-local diagnostics.
    pub diagnostics:       Vec<Value>,
    /// Whether this record was included as an ancestor context record.
    pub context:           bool,
}

/// A paged hierarchy projection.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JuiHierarchyPage {
    /// Stable identities of root elements.
    pub roots:  Vec<String>,
    /// Page records and required ancestor context records.
    pub nodes:  Vec<JuiNodeProjection>,
    /// Number of primary matching records before paging.
    pub total:  usize,
    /// Normalized query.
    pub query:  String,
    /// Effective offset.
    pub offset: usize,
    /// Effective limit.
    pub limit:  usize,
    /// Number of primary records in the page.
    pub count:  usize,
    /// Cursor metadata.
    pub page:   JuiPageInfo,
}

/// Cursor metadata for a hierarchy page.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JuiPageInfo {
    /// Effective offset.
    pub offset: usize,
    /// Effective limit.
    pub limit:  usize,
    /// Number of primary records.
    pub count:  usize,
}

/// Recovery information returned alongside a best-effort raw projection.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JuiRecoverySnapshot {
    /// Parser or duplicate-key message.
    pub error:             String,
    /// Source text when UTF-8.
    pub raw_text:          Option<String>,
    /// Exact bytes when not UTF-8.
    pub raw_bytes:         Option<Vec<u8>>,
    /// Whether duplicate object keys were rejected.
    pub duplicate_keys:    bool,
    /// Whether ordinary JSON produced a partial value.
    pub has_partial_value: bool,
}

type JuiSourceProjection = (
    Value,
    Option<Value>,
    Option<String>,
    Option<Vec<u8>>,
    Option<JuiRecoverySnapshot>,
);

/// Complete editor projection for a JUI source document.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JuiSnapshot {
    /// Resource file type.
    pub file_type:       String,
    /// Always JSON for JUI.
    pub source_encoding: JuiSourceEncoding,
    /// Semantic or recovery mode.
    pub mode:            JuiDocumentMode,
    /// Target game build used for validation.
    pub target_build:    String,
    /// Authored schema version, if readable.
    pub schema_version:  Option<u64>,
    /// Top-level properties excluding `root`.
    pub window:          Value,
    /// Paged hierarchy, if any.
    pub tree:            Option<JuiHierarchyPage>,
    /// Static and bind-backed resource references.
    pub resources:       Vec<Value>,
    /// Validation and recovery diagnostics.
    pub diagnostics:     Vec<Value>,
    /// Recovery details, if present.
    pub recovery:        Option<JuiRecoverySnapshot>,
    /// Complete raw value where ordinary JSON is available.
    pub raw_value:       Option<Value>,
    /// Current source as UTF-8 text.
    pub raw_text:        Option<String>,
    /// Current source bytes for non-UTF-8 recovery.
    pub raw_bytes:       Option<Vec<u8>>,
    /// Source shown by Advanced JSON.
    pub advanced_json:   String,
    /// Whether save is blocked by recovery or a save-blocking diagnostic.
    pub save_blocked:    bool,
    /// Page cursor duplicated at the envelope.
    pub page:            JuiPageInfo,
}

/// The typed operation family understood by the native JUI editor.
///
/// The payload is retained as JSON because several JUI extension shapes are
/// opaque. The operation itself is closed and exhaustive; callers cannot
/// accidentally invent a semantic operation name.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum JuiEditKind {
    /// Set a value or property.
    SetValue,
    /// Restore a property's previous presence/value.
    RestoreProperty,
    /// Remove a property/value.
    RemoveProperty,
    /// Set a literal property.
    SetLiteral,
    /// Set a bind property.
    SetBind,
    /// Set a StrRef property.
    SetStrRef,
    /// Insert a collection item.
    Insert,
    /// Duplicate a collection item.
    Duplicate,
    /// Remove a collection item.
    Remove,
    /// Restore one value.
    RestoreValue,
    /// Restore a collection range.
    RestoreRange,
    /// Remove a collection range.
    RemoveRange,
    /// Reorder a collection.
    Reorder,
    /// Reparent an element.
    Reparent,
    /// Wrap an element.
    Wrap,
    /// Unwrap an element.
    Unwrap,
    /// Change an element kind.
    SetKind,
    /// Patch source bytes by range.
    TextPatch,
    /// Replace complete source bytes.
    ReplaceSource,
    /// Replace the complete semantic JSON value.
    ReplaceValue,
}

impl JuiEditKind {
    /// Converts the compatibility action identifiers used by existing
    /// webviews into a closed native operation kind.
    #[must_use]
    pub fn from_action(action: &str) -> Option<Self> {
        Some(match action {
            "juiSetValue" | "juiSetProperty" | "juiSetWindowProperty" => Self::SetValue,
            "juiRestoreProperty" => Self::RestoreProperty,
            "juiRemoveProperty" => Self::RemoveProperty,
            "juiSetLiteral" => Self::SetLiteral,
            "juiSetBind" => Self::SetBind,
            "juiSetStrRef" => Self::SetStrRef,
            "juiInsert" | "juiInsertCollection" | "juiInsertDrawPrimitive" | "juiInsertElement" => {
                Self::Insert
            }
            "juiDuplicate"
            | "juiDuplicateCollection"
            | "juiDuplicateDrawPrimitive"
            | "juiDuplicateElement" => Self::Duplicate,
            "juiRemove" | "juiRemoveCollection" | "juiRemoveDrawPrimitive" | "juiRemoveElement" => {
                Self::Remove
            }
            "juiRestoreValue" => Self::RestoreValue,
            "juiRestoreRange" => Self::RestoreRange,
            "juiRemoveRange" => Self::RemoveRange,
            "juiReorder" | "juiReorderCollection" | "juiReorderDrawPrimitive" => Self::Reorder,
            "juiReparent" | "juiReparentElement" => Self::Reparent,
            "juiWrap" | "juiWrapElement" => Self::Wrap,
            "juiUnwrap" | "juiUnwrapElement" => Self::Unwrap,
            "juiSetKind" | "juiSetElementKind" => Self::SetKind,
            "juiTextPatch" | "juiRawTextPatch" => Self::TextPatch,
            "juiReplaceSource" | "juiReplaceText" => Self::ReplaceSource,
            "juiReplaceValue" => Self::ReplaceValue,
            _ => return None,
        })
    }

    /// The canonical action identifier for a native inverse payload.
    #[must_use]
    pub const fn canonical_action(self) -> &'static str {
        match self {
            Self::SetValue => "juiSetValue",
            Self::RestoreProperty => "juiRestoreProperty",
            Self::RemoveProperty => "juiRemoveProperty",
            Self::SetLiteral => "juiSetLiteral",
            Self::SetBind => "juiSetBind",
            Self::SetStrRef => "juiSetStrRef",
            Self::Insert => "juiInsert",
            Self::Duplicate => "juiDuplicate",
            Self::Remove => "juiRemove",
            Self::RestoreValue => "juiRestoreValue",
            Self::RestoreRange => "juiRestoreRange",
            Self::RemoveRange => "juiRemoveRange",
            Self::Reorder => "juiReorder",
            Self::Reparent => "juiReparent",
            Self::Wrap => "juiWrap",
            Self::Unwrap => "juiUnwrap",
            Self::SetKind => "juiSetKind",
            Self::TextPatch => "juiTextPatch",
            Self::ReplaceSource => "juiReplaceSource",
            Self::ReplaceValue => "juiReplaceValue",
        }
    }
}

/// A closed native JUI edit with an extension-compatible payload.
#[derive(Clone, Debug, PartialEq)]
pub struct JuiEdit {
    /// Closed operation kind.
    pub kind:    JuiEditKind,
    /// Validated operation payload.
    pub payload: Value,
}

impl JuiEdit {
    /// Parses one compatibility action into a typed native operation.
    pub fn from_action(action: &str, payload: &Value) -> Result<Self, JuiError> {
        let kind = JuiEditKind::from_action(action)
            .ok_or_else(|| JuiError::msg(format!("unsupported semantic JUI edit {action}")))?;
        Ok(Self {
            kind,
            payload: payload.clone(),
        })
    }

    /// Constructs an operation with a canonical inverse action.
    #[must_use]
    pub fn canonical(kind: JuiEditKind, payload: Value) -> Self {
        Self {
            kind,
            payload,
        }
    }

    /// Returns the compatibility action name used by the existing host.
    #[must_use]
    pub const fn action(&self) -> &'static str {
        self.kind.canonical_action()
    }
}

/// Native result of a JUI edit, including an exhaustive inverse operation.
#[derive(Clone, Debug, PartialEq)]
pub struct JuiEditResult {
    /// Undo presentation label.
    pub label:   String,
    /// Exact native inverse.
    pub inverse: JuiEdit,
}

/// Source-aware semantic JUI document.
#[derive(Clone, Debug)]
pub struct JuiSemanticDocument {
    content: JuiDocument,
    ids_by_path: HashMap<String, String>,
    fingerprints_by_path: HashMap<String, String>,
    identity_fingerprints_by_path: HashMap<String, String>,
    next_node_id: u64,
    target_build: JuiGameBuild,
}

impl JuiSemanticDocument {
    /// Opens valid or recovery-mode source without discarding bytes.
    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Self {
        let mut document = Self {
            content: JuiDocument::from_bytes(bytes),
            ids_by_path: HashMap::new(),
            fingerprints_by_path: HashMap::new(),
            identity_fingerprints_by_path: HashMap::new(),
            next_node_id: 1,
            target_build: CURRENT_JUI_GAME_BUILD,
        };
        let _ = document.project_nodes();
        document
    }

    /// Creates a semantic source document from an authored JUI file.
    pub fn from_file(file: JuiFile) -> Result<Self, JuiError> {
        let content = JuiDocument::from_file(file)?;
        let mut document = Self {
            content,
            ids_by_path: HashMap::new(),
            fingerprints_by_path: HashMap::new(),
            identity_fingerprints_by_path: HashMap::new(),
            next_node_id: 1,
            target_build: CURRENT_JUI_GAME_BUILD,
        };
        let _ = document.project_nodes();
        Ok(document)
    }

    /// Returns the current source mode.
    #[must_use]
    pub const fn mode(&self) -> JuiDocumentMode {
        self.content.mode()
    }

    /// Checks whether semantic editing is unavailable until source repair.
    #[must_use]
    pub const fn is_recovery(&self) -> bool {
        matches!(self.mode(), JuiDocumentMode::Recovery)
    }

    /// Returns the parsed file, if semantic.
    #[must_use]
    pub const fn file(&self) -> Option<&JuiFile> {
        self.content.file()
    }

    /// Returns the best-effort value in semantic or recovery mode.
    #[must_use]
    pub fn value(&self) -> Option<&Value> {
        self.content.file().map(JuiFile::value).or_else(|| {
            self.content
                .recovery()
                .and_then(|recovery| recovery.partial_value.as_ref())
        })
    }

    /// Returns the exact current source bytes.
    pub fn source_bytes(&self) -> Result<Vec<u8>, JuiError> {
        self.content.to_bytes()
    }

    /// Validates save-critical JUI invariants.
    pub fn validate_for_save(&self) -> Result<(), JuiError> {
        self.content
            .validate_for_save(&JuiValidationOptions::for_target(self.target_build))
    }

    /// Replaces source in recovery tests and repair tooling.
    pub fn apply_source_edit(&mut self, edit: JuiSourceEdit) -> Result<(), JuiError> {
        self.content.apply_source_edit(edit)?;
        let _ = self.project_nodes();
        Ok(())
    }

    /// Marks the current bytes as the saved baseline.
    pub fn mark_saved(&mut self) -> Result<(), JuiError> {
        self.content.mark_saved()?;
        let _ = self.project_nodes();
        Ok(())
    }

    /// Restores the exact saved baseline.
    pub fn revert(&mut self) {
        self.content.revert();
        let _ = self.project_nodes();
    }

    /// Returns a JSON-friendly snapshot.
    pub fn snapshot_value(&mut self, request: &Value) -> Value {
        serde_json::to_value(self.snapshot(&JuiPageRequest::from_value(request))).unwrap_or_else(
            |_| {
                json!({
                    "fileType": "JUI ",
                    "sourceEncoding": "json",
                    "mode": "recovery",
                    "diagnostics": [{
                        "code": "jui.snapshot-serialization",
                        "severity": "error",
                        "message": "JUI snapshot could not be serialized"
                    }]
                })
            },
        )
    }

    /// Returns a typed semantic/recovery snapshot.
    pub fn snapshot(&mut self, request: &JuiPageRequest) -> JuiSnapshot {
        let nodes = self.project_nodes();
        let diagnostics = self.document_diagnostics();
        let query = request
            .query
            .as_deref()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let roots = nodes
            .iter()
            .filter(|node| node.parent_id.is_none())
            .map(|node| node.id.clone())
            .collect::<Vec<_>>();
        let matches = direct_node_matches(&nodes, &query);
        let total = matches.iter().filter(|matched| **matched).count();
        let offset = request.offset.unwrap_or(0).min(total);
        let limit = request.limit.unwrap_or(200).clamp(1, 2_000);
        let primary_ids = nodes
            .iter()
            .zip(matches.iter())
            .filter_map(|(node, matched)| matched.then_some(node.id.clone()))
            .skip(offset)
            .take(limit)
            .collect::<HashSet<_>>();
        let by_id = nodes
            .iter()
            .map(|node| (node.id.as_str(), node))
            .collect::<HashMap<_, _>>();
        let mut page_ids = primary_ids.clone();
        for id in &primary_ids {
            let mut parent = by_id
                .get(id.as_str())
                .and_then(|node| node.parent_id.as_deref());
            while let Some(parent_id) = parent {
                if !page_ids.insert(parent_id.to_string()) {
                    break;
                }
                parent = by_id
                    .get(parent_id)
                    .and_then(|node| node.parent_id.as_deref());
            }
        }
        let page_nodes = nodes
            .iter()
            .filter(|node| page_ids.contains(&node.id))
            .map(|node| projected_node(node, !primary_ids.contains(&node.id)))
            .collect::<Vec<_>>();
        let count = primary_ids.len();
        let page = JuiPageInfo {
            offset,
            limit,
            count,
        };
        let tree = (!nodes.is_empty()).then(|| JuiHierarchyPage {
            roots,
            nodes: page_nodes,
            total,
            query: query.clone(),
            offset,
            limit,
            count,
            page: page.clone(),
        });
        let (window, raw_value, raw_text, raw_bytes, recovery) = self.source_projection();
        let schema_version = raw_value
            .as_ref()
            .and_then(|value| value.get("version"))
            .and_then(Value::as_u64);
        let advanced_json = raw_text.clone().unwrap_or_else(|| {
            raw_bytes
                .as_deref()
                .map(String::from_utf8_lossy)
                .unwrap_or_default()
                .into_owned()
        });
        JuiSnapshot {
            file_type: "JUI ".to_string(),
            source_encoding: JuiSourceEncoding::Json,
            mode: self.mode(),
            target_build: self.target_build.to_string(),
            schema_version,
            window,
            tree,
            resources: self.resource_projection(),
            diagnostics,
            recovery,
            raw_value,
            raw_text,
            raw_bytes,
            advanced_json,
            save_blocked: self.validate_for_save().is_err(),
            page,
        }
    }

    /// Applies a compatibility action through the closed native operation
    /// family and returns a typed inverse result.
    pub fn apply_typed_edit(&mut self, edit: JuiEdit) -> Result<JuiEditResult, JuiError> {
        let mut candidate = self.clone();
        let (label, inverse) = candidate.apply_kind_in_place(edit.kind, &edit.payload)?;
        let _ = candidate.project_nodes();
        *self = candidate;
        let inverse_kind = JuiEditKind::from_action(
            inverse
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or(edit.kind.canonical_action()),
        )
        .unwrap_or(edit.kind);
        Ok(JuiEditResult {
            label,
            inverse: JuiEdit::canonical(inverse_kind, inverse),
        })
    }

    /// Compatibility entrypoint used only by the adapter boundary.
    pub fn apply_edit(&mut self, action: &str, edit: &Value) -> Result<(String, Value), JuiError> {
        let typed = JuiEdit::from_action(action, edit)?;
        let result = self.apply_typed_edit(typed)?;
        Ok((result.label, result.inverse.payload))
    }

    fn apply_kind_in_place(
        &mut self,
        kind: JuiEditKind,
        edit: &Value,
    ) -> Result<(String, Value), JuiError> {
        match kind {
            JuiEditKind::SetValue => self.set_value(edit),
            JuiEditKind::RestoreProperty => self.restore_property(edit),
            JuiEditKind::RemoveProperty => self.remove_property(edit),
            JuiEditKind::SetLiteral => self.set_literal(edit),
            JuiEditKind::SetBind => self.set_bind(edit),
            JuiEditKind::SetStrRef => self.set_strref(edit),
            JuiEditKind::Insert => self.insert_value(edit),
            JuiEditKind::Duplicate => self.duplicate_value(edit),
            JuiEditKind::Remove => self.remove_value(edit),
            JuiEditKind::RestoreValue => self.restore_value(edit),
            JuiEditKind::RestoreRange => self.restore_range(edit),
            JuiEditKind::RemoveRange => self.remove_range(edit),
            JuiEditKind::Reorder => self.reorder_value(edit),
            JuiEditKind::Reparent => self.reparent_value(edit),
            JuiEditKind::Wrap => self.wrap_value(edit),
            JuiEditKind::Unwrap => self.unwrap_value(edit),
            JuiEditKind::SetKind => self.set_kind(edit),
            JuiEditKind::TextPatch => self.raw_text_patch(edit),
            JuiEditKind::ReplaceSource => self.replace_source_edit(edit),
            JuiEditKind::ReplaceValue => self.replace_value(edit),
        }
    }

    fn ensure_semantic(&self) -> Result<(), JuiError> {
        if self.is_recovery() {
            return Err(JuiError::msg(
                "JUI document is in recovery mode; repair the raw source before semantic editing",
            ));
        }
        Ok(())
    }

    fn semantic_value_mut(&mut self) -> Result<&mut Value, JuiError> {
        self.content
            .file_mut()
            .map(JuiFile::value_mut)
            .ok_or_else(|| {
                JuiError::msg(
                    "JUI document is in recovery mode; repair the raw source before semantic \
                     editing",
                )
            })
    }

    fn target_path(&mut self, edit: &Value, key: &str) -> Result<JuiPath, JuiError> {
        if let Some(path) = edit.get(key) {
            return parse_edit_path(path);
        }
        let id = edit
            .get(if key == "sourcePath" {
                "sourceId"
            } else {
                "nodeId"
            })
            .or_else(|| (key == "sourcePath").then(|| edit.get("nodeId")).flatten())
            .and_then(Value::as_str)
            .ok_or_else(|| {
                let id_key = if key == "sourcePath" {
                    "sourceId or nodeId"
                } else {
                    "nodeId"
                };
                JuiError::msg(format!("JUI edit requires {key} or {id_key}"))
            })?;
        let node_path = self
            .project_nodes()
            .into_iter()
            .find(|node| node.id == id)
            .map(|node| node.path)
            .ok_or_else(|| JuiError::msg(format!("JUI node not found: {id}")))?;
        if let Some(property) = edit.get("property").and_then(Value::as_str) {
            return Ok(node_path.child_key(property));
        }
        Ok(node_path)
    }

    fn collection_path(&mut self, edit: &Value) -> Result<JuiPath, JuiError> {
        if let Some(path) = edit
            .get("path")
            .or_else(|| edit.get("destinationPath"))
            .or_else(|| edit.get("parentPath"))
        {
            return parse_edit_path(path);
        }
        let id = edit
            .get("nodeId")
            .or_else(|| edit.get("parentId"))
            .and_then(Value::as_str)
            .ok_or_else(|| JuiError::msg("JUI collection edit requires a path or nodeId"))?;
        let mut path = self
            .project_nodes()
            .into_iter()
            .find(|node| node.id == id)
            .map(|node| node.path)
            .ok_or_else(|| JuiError::msg(format!("JUI node not found: {id}")))?;
        if let Some(collection) = edit
            .get("collection")
            .or_else(|| edit.get("property"))
            .and_then(Value::as_str)
        {
            path = path.child_key(collection);
        }
        Ok(path)
    }

    fn set_value(&mut self, edit: &Value) -> Result<(String, Value), JuiError> {
        self.ensure_semantic()?;
        let path = self.target_path(edit, "path")?;
        let replacement = edit
            .get("value")
            .cloned()
            .ok_or_else(|| JuiError::msg("JUI property value is required"))?;
        let before = self
            .value()
            .and_then(|value| value_at(value, &path))
            .cloned();
        let root = self.semantic_value_mut()?;
        set_value_at(root, &path, replacement)?;
        Ok((
            "Edit JUI property".to_string(),
            restore_property_inverse(&path, before),
        ))
    }

    fn restore_property(&mut self, edit: &Value) -> Result<(String, Value), JuiError> {
        self.ensure_semantic()?;
        let path = self.target_path(edit, "path")?;
        let before = self
            .value()
            .and_then(|value| value_at(value, &path))
            .cloned();
        let existed = edit
            .get("existed")
            .and_then(Value::as_bool)
            .unwrap_or_else(|| edit.get("value").is_some());
        let root = self.semantic_value_mut()?;
        if existed {
            let replacement = edit
                .get("value")
                .cloned()
                .ok_or_else(|| JuiError::msg("JUI property restore value is required"))?;
            set_value_at(root, &path, replacement)?;
        } else if !path.segments().is_empty() && value_at(root, &path).is_some() {
            remove_value_at(root, &path)?;
        }
        Ok((
            "Restore JUI property".to_string(),
            restore_property_inverse(&path, before),
        ))
    }

    fn remove_property(&mut self, edit: &Value) -> Result<(String, Value), JuiError> {
        self.ensure_semantic()?;
        let path = self.target_path(edit, "path")?;
        let before = self
            .value()
            .and_then(|value| value_at(value, &path))
            .cloned()
            .ok_or_else(|| JuiError::msg(format!("JUI property does not exist at {path}")))?;
        let root = self.semantic_value_mut()?;
        remove_value_at(root, &path)?;
        Ok((
            "Remove JUI property".to_string(),
            restore_property_inverse(&path, Some(before)),
        ))
    }

    fn set_literal(&mut self, edit: &Value) -> Result<(String, Value), JuiError> {
        let mut edit = edit.clone();
        let value = edit
            .get("value")
            .cloned()
            .ok_or_else(|| JuiError::msg("JUI literal value is required"))?;
        edit.as_object_mut()
            .ok_or_else(|| JuiError::msg("JUI edit must be an object"))?
            .insert("value".to_string(), value);
        self.set_value(&edit)
    }

    fn set_bind(&mut self, edit: &Value) -> Result<(String, Value), JuiError> {
        let bind_name = edit
            .get("bind")
            .and_then(Value::as_str)
            .or_else(|| edit.pointer("/value/bind").and_then(Value::as_str))
            .ok_or_else(|| JuiError::msg("JUI bind name is required"))?;
        let mut bind = Map::new();
        bind.insert("bind".to_string(), Value::String(bind_name.to_string()));
        for key in ["number_flags", "number_precision", "text_flags"] {
            if let Some(value) = edit
                .get(key)
                .or_else(|| edit.get("value").and_then(|value| value.get(key)))
            {
                bind.insert(key.to_string(), value.clone());
            }
        }
        if let Some(extra) = edit.get("extra").and_then(Value::as_object) {
            for (key, value) in extra {
                if key != "bind" {
                    bind.insert(key.clone(), value.clone());
                }
            }
        }
        let mut property = edit.clone();
        property
            .as_object_mut()
            .ok_or_else(|| JuiError::msg("JUI edit must be an object"))?
            .insert("value".to_string(), Value::Object(bind));
        self.set_value(&property)
    }

    fn set_strref(&mut self, edit: &Value) -> Result<(String, Value), JuiError> {
        let raw = edit
            .get("strref")
            .or_else(|| edit.get("value"))
            .and_then(value_as_u64)
            .ok_or_else(|| JuiError::msg("JUI StrRef must be an unsigned integer"))?;
        let value = u32::try_from(raw)
            .map_err(|_error| JuiError::msg("JUI StrRef must fit in an unsigned 32-bit integer"))?;
        let mut property = edit.clone();
        property
            .as_object_mut()
            .ok_or_else(|| JuiError::msg("JUI edit must be an object"))?
            .insert("value".to_string(), json!({ "strref": value }));
        self.set_value(&property)
    }

    fn insert_value(&mut self, edit: &Value) -> Result<(String, Value), JuiError> {
        self.ensure_semantic()?;
        let array_path = self.collection_path(edit)?;
        let value = edit
            .get("value")
            .cloned()
            .ok_or_else(|| JuiError::msg("JUI inserted value is required"))?;
        let requested = edit.get("index").and_then(value_as_usize);
        let root = self.semantic_value_mut()?;
        let array = array_at_mut(root, &array_path)?;
        let index = requested.unwrap_or(array.len()).min(array.len());
        array.insert(index, value);
        let item_path = array_path.child_index(index);
        Ok((
            "Insert JUI value".to_string(),
            json!({ "action": "juiRemove", "path": item_path.to_json_pointer() }),
        ))
    }

    fn duplicate_value(&mut self, edit: &Value) -> Result<(String, Value), JuiError> {
        self.ensure_semantic()?;
        let source_path = self.target_path(edit, "sourcePath")?;
        if let Some((cell_array, cell_index)) = self
            .value()
            .and_then(|value| row_template_cell_location(value, &source_path))
        {
            let source = self
                .value()
                .and_then(|value| value_at(value, &cell_array))
                .and_then(Value::as_array)
                .and_then(|entries| entries.get(cell_index))
                .cloned()
                .ok_or_else(|| JuiError::msg("JUI row-template cell does not exist"))?;
            let destination = edit
                .get("destinationPath")
                .or_else(|| edit.get("parentPath"))
                .or_else(|| edit.get("path"))
                .map(parse_edit_path)
                .transpose()?
                .unwrap_or_else(|| cell_array.clone());
            let destination = self.normalize_collection_destination(destination, "row_template")?;
            if starts_with(&destination, &source_path) {
                return Err(JuiError::msg(
                    "cannot duplicate a JUI value inside its own subtree",
                ));
            }
            let requested = edit.get("index").and_then(value_as_usize);
            let root = self.semantic_value_mut()?;
            let array = array_at_mut(root, &destination)?;
            let mut index = requested.unwrap_or(array.len()).min(array.len());
            if destination == cell_array && index <= cell_index {
                index = cell_index.saturating_add(1).min(array.len());
            }
            array.insert(index, source);
            let item_path = destination.child_index(index).child_index(0);
            return Ok((
                "Duplicate JUI row-template cell".to_string(),
                json!({ "action": "juiRemove", "path": item_path.to_json_pointer() }),
            ));
        }
        let source = self
            .value()
            .and_then(|value| value_at(value, &source_path))
            .cloned()
            .ok_or_else(|| JuiError::msg("JUI value does not exist"))?;
        let source_parent = parent_array_path(&source_path)?;
        let requested = edit.get("index").and_then(value_as_usize);
        let destination = edit
            .get("destinationPath")
            .or_else(|| edit.get("parentPath"))
            .or_else(|| edit.get("path"))
            .map(parse_edit_path)
            .transpose()?
            .unwrap_or_else(|| source_parent.clone());
        if starts_with(&destination, &source_path) {
            return Err(JuiError::msg(
                "cannot duplicate a JUI value inside its own subtree",
            ));
        }
        let root = self.semantic_value_mut()?;
        let array = array_at_mut(root, &destination)?;
        let mut index = requested.unwrap_or(array.len()).min(array.len());
        let source_index = source_path.segments().last().and_then(segment_index);
        if destination == source_parent
            && let Some(source_index) = source_index
        {
            index = source_index.saturating_add(1).min(array.len());
        }
        array.insert(index, source);
        let item_path = destination.child_index(index);
        Ok((
            "Duplicate JUI value".to_string(),
            json!({ "action": "juiRemove", "path": item_path.to_json_pointer() }),
        ))
    }

    fn remove_value(&mut self, edit: &Value) -> Result<(String, Value), JuiError> {
        self.ensure_semantic()?;
        let path = self.target_path(edit, "path")?;
        if let Some((cell_array, cell_index)) = self
            .value()
            .and_then(|value| row_template_cell_location(value, &path))
        {
            let root = self.semantic_value_mut()?;
            let array = array_at_mut(root, &cell_array)?;
            if cell_index >= array.len() {
                return Err(JuiError::msg("JUI row-template cell index is out of range"));
            }
            let removed = array.remove(cell_index);
            return Ok((
                "Remove JUI row-template cell".to_string(),
                json!({
                    "action": "juiInsert",
                    "path": cell_array.to_json_pointer(),
                    "index": cell_index,
                    "value": removed,
                }),
            ));
        }
        let parent = parent_array_path(&path)?;
        let index = path
            .segments()
            .last()
            .and_then(segment_index)
            .ok_or_else(|| JuiError::msg("JUI remove target must be an array item"))?;
        let root = self.semantic_value_mut()?;
        let array = array_at_mut(root, &parent)?;
        if index >= array.len() {
            return Err(JuiError::msg("JUI array index is out of range"));
        }
        let removed = array.remove(index);
        Ok((
            "Remove JUI value".to_string(),
            json!({
                "action": "juiInsert",
                "path": parent.to_json_pointer(),
                "index": index,
                "value": removed,
            }),
        ))
    }

    fn restore_value(&mut self, edit: &Value) -> Result<(String, Value), JuiError> {
        self.ensure_semantic()?;
        let path = self.target_path(edit, "path")?;
        let before = self
            .value()
            .and_then(|value| value_at(value, &path))
            .cloned();
        let value = edit
            .get("value")
            .cloned()
            .ok_or_else(|| JuiError::msg("JUI restore value is required"))?;
        let root = self.semantic_value_mut()?;
        set_value_at(root, &path, value)?;
        let inverse = before.map_or_else(
            || json!({ "action": "juiRemove", "path": path.to_json_pointer() }),
            |before| {
                json!({
                    "action": "juiRestoreValue",
                    "path": path.to_json_pointer(),
                    "value": before,
                })
            },
        );
        Ok(("Restore JUI value".to_string(), inverse))
    }

    fn restore_range(&mut self, edit: &Value) -> Result<(String, Value), JuiError> {
        self.ensure_semantic()?;
        let parent = self.collection_path(edit)?;
        let index = edit
            .get("index")
            .and_then(value_as_usize)
            .ok_or_else(|| JuiError::msg("JUI restore range index is required"))?;
        let values = edit
            .get("values")
            .and_then(Value::as_array)
            .ok_or_else(|| JuiError::msg("JUI restore range values must be an array"))?
            .clone();
        let root = self.semantic_value_mut()?;
        let array = array_at_mut(root, &parent)?;
        let index = index.min(array.len());
        for (offset, value) in values.iter().cloned().enumerate() {
            array.insert(index + offset, value);
        }
        Ok((
            "Restore JUI range".to_string(),
            json!({
                "action": "juiRemoveRange",
                "path": parent.to_json_pointer(),
                "index": index,
                "count": values.len(),
            }),
        ))
    }

    fn remove_range(&mut self, edit: &Value) -> Result<(String, Value), JuiError> {
        self.ensure_semantic()?;
        let parent = self.collection_path(edit)?;
        let index = edit
            .get("index")
            .and_then(value_as_usize)
            .ok_or_else(|| JuiError::msg("JUI remove range index is required"))?;
        let count = edit
            .get("count")
            .and_then(value_as_usize)
            .ok_or_else(|| JuiError::msg("JUI remove range count is required"))?;
        let root = self.semantic_value_mut()?;
        let array = array_at_mut(root, &parent)?;
        if index > array.len() || count > array.len().saturating_sub(index) {
            return Err(JuiError::msg("JUI remove range is out of range"));
        }
        let values = array.drain(index..index + count).collect::<Vec<_>>();
        Ok((
            "Remove JUI range".to_string(),
            json!({
                "action": "juiRestoreRange",
                "path": parent.to_json_pointer(),
                "index": index,
                "values": values,
            }),
        ))
    }

    fn reorder_value(&mut self, edit: &Value) -> Result<(String, Value), JuiError> {
        self.ensure_semantic()?;
        let path = self.collection_path(edit)?;
        let from = edit
            .get("from")
            .or_else(|| edit.get("fromIndex"))
            .and_then(value_as_usize)
            .ok_or_else(|| JuiError::msg("JUI reorder source index is required"))?;
        let to = edit
            .get("to")
            .or_else(|| edit.get("toIndex"))
            .or_else(|| edit.get("index"))
            .and_then(value_as_usize)
            .ok_or_else(|| JuiError::msg("JUI reorder destination index is required"))?;
        let root = self.semantic_value_mut()?;
        let array = array_at_mut(root, &path)?;
        if from >= array.len() {
            return Err(JuiError::msg("JUI reorder source index is out of range"));
        }
        let value = array.remove(from);
        let final_to = to.min(array.len());
        array.insert(final_to, value);
        Ok((
            "Reorder JUI values".to_string(),
            json!({
                "action": "juiReorder",
                "path": path.to_json_pointer(),
                "from": final_to,
                "to": from,
            }),
        ))
    }

    fn reparent_value(&mut self, edit: &Value) -> Result<(String, Value), JuiError> {
        self.ensure_semantic()?;
        let source_path = self.target_path(edit, "sourcePath")?;
        let requested_destination = edit
            .get("destinationPath")
            .or_else(|| edit.get("parentPath"))
            .or_else(|| edit.get("path"))
            .ok_or_else(|| JuiError::msg("JUI reparent destination path is required"))?;
        let mut destination = parse_edit_path(requested_destination)?;
        if let Some((source_array, source_index)) = self
            .value()
            .and_then(|value| row_template_cell_location(value, &source_path))
        {
            destination = self.normalize_collection_destination(destination, "row_template")?;
            if starts_with(&destination, &source_path)
                || !is_row_template_collection_path(&destination)
            {
                return Err(JuiError::msg(
                    "invalid JUI row-template reparent destination",
                ));
            }
            let root = self.semantic_value_mut()?;
            let value = {
                let array = array_at_mut(root, &source_array)?;
                if source_index >= array.len() {
                    return Err(JuiError::msg("JUI row-template source is out of range"));
                }
                array.remove(source_index)
            };
            destination = adjust_path_after_removal(destination, &source_array, source_index)?;
            let index = edit
                .get("index")
                .and_then(value_as_usize)
                .unwrap_or(usize::MAX);
            let array = array_at_mut(root, &destination)?;
            let index = if index == usize::MAX {
                array.len()
            } else {
                index.min(array.len())
            };
            array.insert(index, value);
            let inserted = destination.child_index(index).child_index(0);
            return Ok((
                "Reparent JUI row-template cell".to_string(),
                json!({
                    "action": "juiReparent",
                    "sourcePath": inserted.to_json_pointer(),
                    "destinationPath": source_array.to_json_pointer(),
                    "index": source_index,
                }),
            ));
        }
        let source_parent = parent_array_path(&source_path)?;
        let source_index = source_path
            .segments()
            .last()
            .and_then(segment_index)
            .ok_or_else(|| JuiError::msg("JUI reparent source must be an array item"))?;
        if starts_with(&destination, &source_path) {
            return Err(JuiError::msg(
                "cannot reparent a JUI element inside its own subtree",
            ));
        }
        let requested_index = edit.get("index").and_then(value_as_usize);
        let root = self.semantic_value_mut()?;
        let value = {
            let array = array_at_mut(root, &source_parent)?;
            if source_index >= array.len() {
                return Err(JuiError::msg("JUI source index is out of range"));
            }
            array.remove(source_index)
        };
        destination = adjust_path_after_removal(destination, &source_parent, source_index)?;
        let array = array_at_mut(root, &destination)?;
        let index = requested_index.unwrap_or(array.len()).min(array.len());
        array.insert(index, value);
        let inserted = destination.child_index(index);
        Ok((
            "Reparent JUI element".to_string(),
            json!({
                "action": "juiReparent",
                "sourcePath": inserted.to_json_pointer(),
                "destinationPath": source_parent.to_json_pointer(),
                "index": source_index,
            }),
        ))
    }

    fn wrap_value(&mut self, edit: &Value) -> Result<(String, Value), JuiError> {
        self.ensure_semantic()?;
        let path = self.target_path(edit, "path")?;
        let old = self
            .value()
            .and_then(|value| value_at(value, &path))
            .cloned()
            .ok_or_else(|| JuiError::msg("JUI wrap target does not exist"))?;
        let mut wrapper = edit.get("wrapper").cloned().unwrap_or_else(|| json!({}));
        let object = wrapper
            .as_object_mut()
            .ok_or_else(|| JuiError::msg("JUI wrapper must be an object"))?;
        if let Some(kind) = edit.get("kind").and_then(Value::as_str) {
            object.insert("type".to_string(), Value::String(kind.to_string()));
        }
        object.insert("children".to_string(), Value::Array(vec![old.clone()]));
        let root = self.semantic_value_mut()?;
        set_value_at(root, &path, wrapper)?;
        Ok((
            "Wrap JUI element".to_string(),
            json!({
                "action": "juiRestoreValue",
                "path": path.to_json_pointer(),
                "value": old,
            }),
        ))
    }

    fn unwrap_value(&mut self, edit: &Value) -> Result<(String, Value), JuiError> {
        self.ensure_semantic()?;
        let path = self.target_path(edit, "path")?;
        let wrapper = self
            .value()
            .and_then(|value| value_at(value, &path))
            .cloned()
            .ok_or_else(|| JuiError::msg("JUI unwrap target does not exist"))?;
        let children = wrapper
            .get("children")
            .and_then(Value::as_array)
            .cloned()
            .ok_or_else(|| JuiError::msg("JUI unwrap target must contain a children array"))?;
        if children.is_empty() {
            return Err(JuiError::msg("JUI unwrap target has no children"));
        }
        let parent = parent_array_path(&path)?;
        let index = path
            .segments()
            .last()
            .and_then(segment_index)
            .ok_or_else(|| JuiError::msg("JUI unwrap target must be an array item"))?;
        let root = self.semantic_value_mut()?;
        let array = array_at_mut(root, &parent)?;
        if index >= array.len() {
            return Err(JuiError::msg("JUI unwrap index is out of range"));
        }
        array.remove(index);
        for (offset, child) in children.iter().cloned().enumerate() {
            array.insert(index + offset, child);
        }
        Ok((
            "Unwrap JUI element".to_string(),
            json!({
                "action": "juiRestoreRange",
                "path": parent.to_json_pointer(),
                "index": index,
                "values": [wrapper],
            }),
        ))
    }

    fn set_kind(&mut self, edit: &Value) -> Result<(String, Value), JuiError> {
        self.ensure_semantic()?;
        let path = self.target_path(edit, "path")?;
        let kind = edit
            .get("kind")
            .or_else(|| edit.get("type"))
            .and_then(Value::as_str)
            .ok_or_else(|| JuiError::msg("JUI element kind must be a string"))?;
        let mut property = edit.clone();
        let object = property
            .as_object_mut()
            .ok_or_else(|| JuiError::msg("JUI edit must be an object"))?;
        object.insert(
            "path".to_string(),
            Value::String(path.child_key("type").to_json_pointer()),
        );
        object.insert("value".to_string(), Value::String(kind.to_string()));
        self.set_value(&property)
    }

    fn raw_text_patch(&mut self, edit: &Value) -> Result<(String, Value), JuiError> {
        let source = self.source_bytes()?;
        let (start, end) = patch_range(edit, source.len())?;
        let replacement = patch_bytes(edit)?;
        let before = source
            .get(start..end)
            .ok_or_else(|| JuiError::msg("JUI text patch range is outside source"))?
            .to_vec();
        self.content.apply_source_edit(JuiSourceEdit::PatchSource {
            start,
            end,
            bytes: replacement.clone(),
        })?;
        Ok((
            "Patch JUI source text".to_string(),
            json!({
                "action": "juiTextPatch",
                "start": start,
                "end": start + replacement.len(),
                "replacement": bytes_as_value(&before),
            }),
        ))
    }

    fn replace_source_edit(&mut self, edit: &Value) -> Result<(String, Value), JuiError> {
        let before = self.source_bytes()?;
        let replacement = patch_bytes(edit)?;
        self.content
            .apply_source_edit(JuiSourceEdit::ReplaceSource {
                bytes: replacement
            })?;
        Ok((
            "Replace JUI source".to_string(),
            json!({
                "action": "juiReplaceSource",
                "replacement": bytes_as_value(&before),
            }),
        ))
    }

    fn replace_value(&mut self, edit: &Value) -> Result<(String, Value), JuiError> {
        self.ensure_semantic()?;
        let before = self
            .value()
            .cloned()
            .ok_or_else(|| JuiError::msg("JUI document has no JSON value"))?;
        let replacement = edit
            .get("value")
            .cloned()
            .ok_or_else(|| JuiError::msg("JUI replacement value is required"))?;
        self.content = JuiDocument::from_file(JuiFile::from_value(replacement))?;
        Ok((
            "Replace JUI JSON value".to_string(),
            json!({ "action": "juiReplaceValue", "value": before }),
        ))
    }

    fn normalize_collection_destination(
        &self,
        mut destination: JuiPath,
        collection: &str,
    ) -> Result<JuiPath, JuiError> {
        let value = self
            .value()
            .ok_or_else(|| JuiError::msg("JUI document has no JSON value"))?;
        if value_at(value, &destination)
            .and_then(Value::as_array)
            .is_some()
        {
            return Ok(destination);
        }
        if value_at(value, &destination)
            .and_then(Value::as_object)
            .is_some_and(|object| object.get(collection).is_some_and(Value::is_array))
        {
            destination = destination.child_key(collection);
            return Ok(destination);
        }
        Err(JuiError::msg(format!(
            "JUI destination {} is not an array or object containing {collection:?}",
            destination
        )))
    }

    fn project_nodes(&mut self) -> Vec<ProjectedNode> {
        let Some(value) = self.value().cloned() else {
            self.ids_by_path.clear();
            self.fingerprints_by_path.clear();
            self.identity_fingerprints_by_path.clear();
            return Vec::new();
        };
        let mut paths = Vec::new();
        if let Some(root) = value.get("root") {
            collect_paths(
                root,
                JuiPath::root().child_key("root"),
                None,
                0,
                0,
                JuiElementContext::Root,
                false,
                &mut paths,
            );
        }
        let old_ids = self.ids_by_path.clone();
        let old_fingerprints = self.fingerprints_by_path.clone();
        let old_identity_fingerprints = self.identity_fingerprints_by_path.clone();
        let mut used = HashSet::new();
        let mut next_ids = HashMap::new();
        let mut next_fingerprints = HashMap::new();
        let mut next_identity_fingerprints = HashMap::new();
        let mut id_by_path = HashMap::new();
        for descriptor in &paths {
            let Some(element) = value_at(&value, &descriptor.path) else {
                continue;
            };
            let fingerprint = value_fingerprint(element);
            let identity_fingerprint = value_identity_fingerprint(element);
            let key = descriptor.path.to_json_pointer();
            let id = stable_id(
                &key,
                &fingerprint,
                &old_ids,
                &old_fingerprints,
                identity_fingerprint.as_deref(),
                &old_identity_fingerprints,
                &used,
                &mut self.next_node_id,
            );
            used.insert(id.clone());
            next_ids.insert(key.clone(), id.clone());
            next_fingerprints.insert(key.clone(), fingerprint);
            if let Some(identity) = identity_fingerprint {
                next_identity_fingerprints.insert(key.clone(), identity);
            }
            id_by_path.insert(key, id);
        }
        self.ids_by_path = next_ids;
        self.fingerprints_by_path = next_fingerprints;
        self.identity_fingerprints_by_path = next_identity_fingerprints;
        paths
            .into_iter()
            .filter_map(|descriptor| {
                let key = descriptor.path.to_json_pointer();
                let id = id_by_path.get(&key)?.clone();
                let element = value_at(&value, &descriptor.path)?.as_object()?;
                let parent_id = descriptor
                    .parent_path
                    .as_ref()
                    .and_then(|path| id_by_path.get(&path.to_json_pointer()).cloned());
                let type_name = element
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let kind = JuiElementKind::from_name(&type_name).to_string();
                let interactive_id = element
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let label = element.get("label").cloned();
                let value_property = element.get("value").cloned();
                let child_paths = direct_child_paths(element, &descriptor.path);
                let children = child_paths
                    .iter()
                    .filter_map(|path| id_by_path.get(&path.to_json_pointer()).cloned())
                    .collect::<Vec<_>>();
                let embedded_child_paths = embedded_child_paths(element, &descriptor.path);
                let embedded_children = embedded_child_paths
                    .iter()
                    .filter_map(|path| id_by_path.get(&path.to_json_pointer()).cloned())
                    .collect::<Vec<_>>();
                Some(ProjectedNode {
                    path: descriptor.path.clone(),
                    parent_id,
                    index: descriptor.index,
                    depth: descriptor.depth,
                    context: descriptor.context,
                    embedded: descriptor.embedded || descriptor.context.is_embedded(),
                    editable: true,
                    extension: descriptor
                        .context
                        .is_external_extension()
                        .then(|| "swap".to_string())
                        .or_else(|| has_swap_extension(element).then(|| "swap".to_string())),
                    id,
                    type_name: type_name.clone(),
                    kind,
                    interactive_id,
                    display: display_label(element, &type_name),
                    label,
                    value: value_property,
                    properties: semantic_properties(element),
                    children,
                    embedded_children,
                    collections: collection_projections(element, &descriptor.path),
                    draw_primitives: primitive_projections(element, &descriptor.path, &key),
                    raw: Value::Object(element.clone()),
                    diagnostics: node_diagnostics(element, &descriptor.path, &type_name),
                })
            })
            .collect()
    }

    fn document_diagnostics(&self) -> Vec<Value> {
        match self.content.file() {
            Some(file) => file
                .validate(&JuiValidationOptions::for_target(self.target_build))
                .iter()
                .map(diagnostic_json)
                .collect(),
            None => {
                let Some(recovery) = self.content.recovery() else {
                    return Vec::new();
                };
                let mut diagnostics = vec![json!({
                    "code": if recovery.duplicate_keys { "jui.duplicate-key" } else { "jui.recovery" },
                    "severity": "error",
                    "message": recovery.error,
                })];
                if recovery.duplicate_keys {
                    diagnostics.push(json!({
                        "code": "jui.recovery-lossy-projection",
                        "severity": "warning",
                        "message": "The best-effort JSON tree collapses duplicate object keys; raw source remains authoritative.",
                    }));
                }
                if recovery.partial_value.is_none() {
                    diagnostics.push(json!({
                        "code": "jui.recovery-no-value",
                        "severity": "error",
                        "message": "Repair the raw JSON before using semantic editing.",
                    }));
                }
                diagnostics
            }
        }
    }

    fn source_projection(&self) -> JuiSourceProjection {
        match self.content.file() {
            Some(file) => {
                let value = file.value().clone();
                let window = window_projection(&value);
                let raw_text = self
                    .source_bytes()
                    .ok()
                    .and_then(|bytes| String::from_utf8(bytes).ok());
                (window, Some(value), raw_text, None, None)
            }
            None => {
                let Some(recovery) = self.content.recovery() else {
                    return (Value::Null, None, None, None, None);
                };
                let raw_text = String::from_utf8(recovery.bytes.clone()).ok();
                let raw_bytes = raw_text.is_none().then(|| recovery.bytes.clone());
                let value = &recovery.partial_value;
                let window = value.as_ref().map(window_projection).unwrap_or(Value::Null);
                (
                    window,
                    value.clone(),
                    raw_text.clone(),
                    raw_bytes.clone(),
                    Some(JuiRecoverySnapshot {
                        error: recovery.error.clone(),
                        raw_text,
                        raw_bytes,
                        duplicate_keys: recovery.duplicate_keys,
                        has_partial_value: value.is_some(),
                    }),
                )
            }
        }
    }

    fn resource_projection(&self) -> Vec<Value> {
        let Some(value) = self.value() else {
            return Vec::new();
        };
        match self.content.file() {
            Some(file) => file
                .resource_references()
                .into_iter()
                .map(|reference| {
                    json!({
                        "path": reference.path.to_json_pointer(),
                        "property": reference.property,
                        "kind": match reference.kind {
                            JuiResourceKind::Image => "image",
                            JuiResourceKind::Font => "font",
                            _ => "strref",
                        },
                        "name": reference.name,
                        "bind": reference.bind,
                        "strRef": reference.str_ref,
                        "valueKind": match reference.value {
                            JuiReferenceValue::Literal => "literal",
                            JuiReferenceValue::Bind => "bind",
                            JuiReferenceValue::StrRef => "strref",
                        },
                        "candidateTypes": reference.candidate_types.iter().map(|value| value.0).collect::<Vec<_>>(),
                    })
                })
                .collect(),
            None => {
                let mut references = Vec::new();
                collect_recovery_resources(value, &mut references);
                references
            }
        }
    }
}

#[derive(Clone, Debug)]
struct PathNode {
    path:        JuiPath,
    parent_path: Option<JuiPath>,
    index:       usize,
    depth:       usize,
    context:     JuiElementContext,
    embedded:    bool,
}

#[derive(Clone, Debug)]
struct ProjectedNode {
    path:              JuiPath,
    parent_id:         Option<String>,
    index:             usize,
    depth:             usize,
    context:           JuiElementContext,
    embedded:          bool,
    editable:          bool,
    extension:         Option<String>,
    id:                String,
    type_name:         String,
    kind:              String,
    interactive_id:    Option<String>,
    display:           String,
    label:             Option<Value>,
    value:             Option<Value>,
    properties:        BTreeMap<String, JuiSemanticProperty>,
    children:          Vec<String>,
    embedded_children: Vec<String>,
    collections:       Vec<JuiCollectionProjection>,
    draw_primitives:   Vec<JuiPrimitiveProjection>,
    raw:               Value,
    diagnostics:       Vec<Value>,
}

fn projected_node(node: &ProjectedNode, context: bool) -> JuiNodeProjection {
    JuiNodeProjection {
        id: node.id.clone(),
        parent_id: node.parent_id.clone(),
        index: node.index,
        depth: node.depth,
        element_context: node.context.as_str().to_string(),
        embedded: node.embedded,
        editable: node.editable,
        extension: node.extension.clone(),
        path: node.path.to_json_pointer(),
        type_name: node.type_name.clone(),
        kind: node.kind.clone(),
        interactive_id: node.interactive_id.clone(),
        display: node.display.clone(),
        label: node.label.clone(),
        value: node.value.clone(),
        properties: node.properties.clone(),
        children: node.children.clone(),
        embedded_children: node.embedded_children.clone(),
        collections: node.collections.clone(),
        draw_primitives: node.draw_primitives.clone(),
        raw: node.raw.clone(),
        diagnostics: node.diagnostics.clone(),
        context,
    }
}

fn window_projection(value: &Value) -> Value {
    let Some(object) = value.as_object() else {
        return Value::Null;
    };
    let mut window = object.clone();
    window.remove("root");
    Value::Object(window)
}

fn direct_node_matches(nodes: &[ProjectedNode], query: &str) -> Vec<bool> {
    let mut matches = vec![query.is_empty(); nodes.len()];
    if query.is_empty() {
        return matches;
    }
    for (matched, node) in matches.iter_mut().zip(nodes) {
        let searchable = format!(
            "{} {} {} {} {} {:?} {:?}",
            node.display,
            node.type_name,
            node.kind,
            node.interactive_id.as_deref().unwrap_or_default(),
            node.path,
            node.label.as_ref().map(value_display),
            node.value.as_ref().map(value_display),
        )
        .to_ascii_lowercase();
        *matched = searchable.contains(query);
    }
    matches
}

fn display_label(object: &Map<String, Value>, type_name: &str) -> String {
    if let Some(label) = object.get("label") {
        let label = value_display(label);
        if !label.is_empty() && label != "null" {
            return label;
        }
    }
    if let Some(id) = object
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    {
        return id.to_string();
    }
    if !type_name.is_empty() {
        return type_name.to_string();
    }
    "Unnamed JUI element".to_string()
}

fn value_display(value: &Value) -> String {
    match JuiPropertyValue::from_value(value) {
        JuiPropertyValue::Literal(Value::String(value)) => value,
        JuiPropertyValue::Literal(Value::Null) => "null".to_string(),
        JuiPropertyValue::Literal(value) => value.to_string(),
        JuiPropertyValue::Bind(bind) => format!("{{bind:{}}}", bind.name),
        JuiPropertyValue::StrRef(strref) => format!("StrRef {strref}"),
    }
}

fn semantic_properties(object: &Map<String, Value>) -> BTreeMap<String, JuiSemanticProperty> {
    object
        .iter()
        .filter(|(key, _)| !matches!(key.as_str(), "children" | "draw_list"))
        .map(|(key, value)| (key.clone(), semantic_property(value)))
        .collect()
}

fn semantic_property(value: &Value) -> JuiSemanticProperty {
    match JuiPropertyValue::from_value(value) {
        JuiPropertyValue::Literal(value) => JuiSemanticProperty::Literal {
            value,
        },
        JuiPropertyValue::StrRef(value) => JuiSemanticProperty::StrRef {
            value,
        },
        JuiPropertyValue::Bind(bind) => {
            let mut extra = bind.extra;
            if let Some(value) = bind.number_flags {
                extra.insert("number_flags".to_string(), json!(value));
            }
            if let Some(value) = bind.number_precision {
                extra.insert("number_precision".to_string(), json!(value));
            }
            if let Some(value) = bind.text_flags {
                extra.insert("text_flags".to_string(), json!(value));
            }
            JuiSemanticProperty::Bind {
                name: bind.name,
                extra,
            }
        }
    }
}

fn collection_projections(
    object: &Map<String, Value>,
    path: &JuiPath,
) -> Vec<JuiCollectionProjection> {
    object
        .iter()
        .filter_map(|(name, value)| {
            let values = value.as_array()?;
            let collection_path = path.child_key(name);
            Some(JuiCollectionProjection {
                name:         name.clone(),
                path:         collection_path.to_json_pointer(),
                count:        values.len(),
                is_children:  name == "children",
                is_draw_list: name == "draw_list",
            })
        })
        .collect()
}

fn primitive_projections(
    object: &Map<String, Value>,
    path: &JuiPath,
    owner: &str,
) -> Vec<JuiPrimitiveProjection> {
    let Some(values) = object.get("draw_list").and_then(Value::as_array) else {
        return Vec::new();
    };
    values
        .iter()
        .enumerate()
        .map(|(index, value)| {
            let primitive_path = path.child_key("draw_list").child_index(index);
            let type_code = value.get("type").and_then(value_as_i64);
            let kind = type_code
                .map(JuiDrawPrimitiveKind::from_code)
                .map(|kind| format!("{kind:?}").to_ascii_lowercase())
                .unwrap_or_else(|| "unknown".to_string());
            JuiPrimitiveProjection {
                id: format!("{owner}:primitive:{index}"),
                path: primitive_path.to_json_pointer(),
                index,
                type_code,
                kind,
                raw: value.clone(),
            }
        })
        .collect()
}

fn node_diagnostics(object: &Map<String, Value>, path: &JuiPath, type_name: &str) -> Vec<Value> {
    let mut diagnostics = Vec::new();
    match object.get("type") {
        None => diagnostics.push(json!({
            "code": "jui.missing-element-type",
            "severity": "warning",
            "message": "JUI element is missing its type",
            "path": path.to_json_pointer(),
        })),
        Some(Value::String(_)) if !JuiElementKind::from_name(type_name).is_known() => diagnostics
            .push(json!({
                "code": "jui.unknown-element-kind",
                "severity": "warning",
                "message": format!("Unknown JUI element kind {type_name:?} is preserved"),
                "path": path.child_key("type").to_json_pointer(),
            })),
        Some(_) => diagnostics.push(json!({
            "code": "jui.type-not-string",
            "severity": "warning",
            "message": "JUI element type must be a string",
            "path": path.child_key("type").to_json_pointer(),
        })),
    }
    if object.contains_key("children") && !object.get("children").is_some_and(Value::is_array) {
        diagnostics.push(json!({
            "code": "jui.children-not-array",
            "severity": "error",
            "message": "JUI children must be an array",
            "path": path.child_key("children").to_json_pointer(),
        }));
    }
    diagnostics
}

fn collect_paths(
    value: &Value,
    path: JuiPath,
    parent_path: Option<JuiPath>,
    index: usize,
    depth: usize,
    context: JuiElementContext,
    embedded: bool,
    output: &mut Vec<PathNode>,
) {
    let Some(object) = value.as_object() else {
        return;
    };
    output.push(PathNode {
        path: path.clone(),
        parent_path: parent_path.clone(),
        index,
        depth,
        context,
        embedded,
    });
    if let Some(Value::Array(children)) = object.get("children") {
        for (index, child) in children.iter().enumerate() {
            collect_paths(
                child,
                path.child_key("children").child_index(index),
                Some(path.clone()),
                index,
                depth + 1,
                if context.is_embedded() {
                    context
                } else {
                    JuiElementContext::Child
                },
                embedded,
                output,
            );
        }
    }
    if let Some(Value::Array(entries)) = object.get("row_template") {
        for (index, entry) in entries.iter().enumerate() {
            let entry_path = path.child_key("row_template").child_index(index);
            let (element_path, element) = match entry {
                Value::Array(parts) => (
                    parts.first().map(|_| entry_path.child_index(0)),
                    parts.first(),
                ),
                Value::Object(_) => (Some(entry_path.clone()), Some(entry)),
                _ => (None, None),
            };
            if let (Some(element_path), Some(element)) = (element_path, element) {
                collect_paths(
                    element,
                    element_path,
                    Some(path.clone()),
                    index,
                    depth + 1,
                    JuiElementContext::ListRowTemplate,
                    true,
                    output,
                );
            }
        }
    }
    if let Some(Value::Array(views)) = object.get("swap_views") {
        for (index, view) in views.iter().enumerate() {
            if view.get("type").and_then(Value::as_str).is_none() {
                continue;
            }
            collect_paths(
                view,
                path.child_key("swap_views").child_index(index),
                Some(path.clone()),
                index,
                depth + 1,
                JuiElementContext::ExternalSwapView,
                true,
                output,
            );
        }
    }
    if object
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(is_swap_view_type)
        && let Some(view @ Value::Object(view_object)) = object.get("view")
        && view_object.get("type").and_then(Value::as_str).is_some()
    {
        collect_paths(
            view,
            path.child_key("view"),
            Some(path),
            0,
            depth + 1,
            JuiElementContext::ExternalSwapView,
            true,
            output,
        );
    }
}

fn direct_child_paths(object: &Map<String, Value>, path: &JuiPath) -> Vec<JuiPath> {
    object
        .get("children")
        .and_then(Value::as_array)
        .into_iter()
        .flat_map(|children| children.iter().enumerate())
        .filter(|(_, child)| child.is_object())
        .map(|(index, _child)| path.child_key("children").child_index(index))
        .collect()
}

fn embedded_child_paths(object: &Map<String, Value>, path: &JuiPath) -> Vec<JuiPath> {
    let mut paths = Vec::new();
    if let Some(Value::Array(entries)) = object.get("row_template") {
        for (index, entry) in entries.iter().enumerate() {
            let entry_path = path.child_key("row_template").child_index(index);
            match entry {
                Value::Array(parts) if parts.first().is_some_and(Value::is_object) => {
                    paths.push(entry_path.child_index(0));
                }
                Value::Object(_) => paths.push(entry_path),
                _ => {}
            }
        }
    }
    if let Some(Value::Array(views)) = object.get("swap_views") {
        for (index, view) in views.iter().enumerate() {
            if view.get("type").and_then(Value::as_str).is_some() {
                paths.push(path.child_key("swap_views").child_index(index));
            }
        }
    }
    if object
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(is_swap_view_type)
        && object
            .get("view")
            .and_then(Value::as_object)
            .is_some_and(|view| view.get("type").and_then(Value::as_str).is_some())
    {
        paths.push(path.child_key("view"));
    }
    paths
}

fn has_swap_extension(object: &Map<String, Value>) -> bool {
    object.contains_key("swap_id")
        || object.contains_key("swap_routes")
        || object.contains_key("swap_views")
}

fn is_swap_view_type(type_name: &str) -> bool {
    matches!(
        type_name.to_ascii_lowercase().as_str(),
        "swap_view" | "swapview" | "nuiswap" | "nuiswapview"
    )
}

fn value_fingerprint(value: &Value) -> String {
    serde_json::to_string(&canonical_value(value)).unwrap_or_default()
}

fn value_identity_fingerprint(value: &Value) -> Option<String> {
    let object = value.as_object()?;
    let id = object
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())?;
    let type_name = object
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    Some(format!("id:{id}\0type:{type_name}"))
}

fn canonical_value(value: &Value) -> Value {
    match value {
        Value::Object(object) => {
            let mut entries = object.iter().collect::<Vec<_>>();
            entries.sort_by_key(|(key, _)| key.as_str());
            let mut canonical = Map::new();
            for (key, value) in entries {
                canonical.insert(key.clone(), canonical_value(value));
            }
            Value::Object(canonical)
        }
        Value::Array(values) => Value::Array(values.iter().map(canonical_value).collect()),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => value.clone(),
    }
}

fn stable_id(
    key: &str,
    fingerprint: &str,
    old_ids: &HashMap<String, String>,
    old_fingerprints: &HashMap<String, String>,
    identity_fingerprint: Option<&str>,
    old_identity_fingerprints: &HashMap<String, String>,
    used: &HashSet<String>,
    next: &mut u64,
) -> String {
    if let Some(id) = old_ids.get(key)
        && old_fingerprints
            .get(key)
            .is_some_and(|value| value == fingerprint)
        && !used.contains(id)
    {
        return id.clone();
    }
    let mut candidates = old_ids
        .iter()
        .filter(|(old_key, id)| {
            old_fingerprints
                .get(*old_key)
                .is_some_and(|value| value == fingerprint)
                && !used.contains(*id)
        })
        .map(|(_, id)| id.clone())
        .collect::<Vec<_>>();
    candidates.sort();
    if let Some(id) = candidates.into_iter().next() {
        return id;
    }
    if let Some(identity_fingerprint) = identity_fingerprint {
        let mut candidates = old_ids
            .iter()
            .filter(|(old_key, id)| {
                old_identity_fingerprints
                    .get(*old_key)
                    .is_some_and(|value| value == identity_fingerprint)
                    && !used.contains(*id)
            })
            .map(|(_, id)| id.clone())
            .collect::<Vec<_>>();
        candidates.sort();
        if let Some(id) = candidates.into_iter().next() {
            return id;
        }
    }
    if let Some(id) = old_ids.get(key).filter(|id| !used.contains(*id)) {
        return id.clone();
    }
    let id = format!("jui-{next:016x}");
    *next = next.saturating_add(1);
    id
}

fn diagnostic_json(diagnostic: &JuiDiagnostic) -> Value {
    json!({
        "code": diagnostic.code,
        "severity": severity_name(diagnostic.severity),
        "message": diagnostic.message,
        "path": diagnostic.path.as_ref().map(JuiPath::to_json_pointer),
        "saveBlocking": diagnostic.save_blocking(),
    })
}

fn severity_name(severity: JuiSeverity) -> &'static str {
    match severity {
        JuiSeverity::Error => "error",
        JuiSeverity::Warning => "warning",
        JuiSeverity::Info => "info",
    }
}

fn collect_recovery_resources(value: &Value, references: &mut Vec<Value>) {
    match value {
        Value::Object(object) => {
            for (key, child) in object {
                if matches!(key.as_str(), "font" | "image") {
                    references.push(json!({
                        "path": key,
                        "property": key,
                        "kind": key,
                        "value": child,
                        "dynamic": JuiPropertyValue::from_value(child).as_bind().is_some(),
                    }));
                }
                collect_recovery_resources(child, references);
            }
        }
        Value::Array(values) => values
            .iter()
            .for_each(|child| collect_recovery_resources(child, references)),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

fn parse_edit_path(value: &Value) -> Result<JuiPath, JuiError> {
    match value {
        Value::String(pointer) => JuiPath::from_json_pointer(pointer),
        Value::Array(segments) => {
            let mut path = JuiPath::root();
            for segment in segments {
                path = match segment {
                    Value::String(key) => path.child_key(key),
                    Value::Number(index) => index
                        .as_u64()
                        .and_then(|index| usize::try_from(index).ok())
                        .map(|index| path.child_index(index))
                        .ok_or_else(|| {
                            JuiError::msg("JUI path indices must be non-negative integers")
                        })?,
                    _ => {
                        return Err(JuiError::msg(
                            "JUI path segments must be strings or indices",
                        ))
                    }
                };
            }
            Ok(path)
        }
        _ => Err(JuiError::msg(
            "JUI JSON path must be an RFC 6901 string or segment array",
        )),
    }
}

fn value_at<'a>(root: &'a Value, path: &JuiPath) -> Option<&'a Value> {
    let mut current = root;
    for segment in path.segments() {
        current = match segment {
            JuiPathSegment::Key(key) => current.as_object()?.get(key)?,
            JuiPathSegment::Index(index) => current
                .as_array()
                .and_then(|array| array.get(*index))
                .or_else(|| current.as_object()?.get(&index.to_string()))?,
        };
    }
    Some(current)
}

fn value_at_mut<'a>(root: &'a mut Value, path: &JuiPath) -> Result<&'a mut Value, JuiError> {
    let mut current = root;
    for segment in path.segments() {
        current = match segment {
            JuiPathSegment::Key(key) => current
                .as_object_mut()
                .and_then(|object| object.get_mut(key))
                .ok_or_else(|| JuiError::msg(format!("JUI object property {key:?} not found")))?,
            JuiPathSegment::Index(index) => {
                if current.is_array() {
                    current
                        .as_array_mut()
                        .and_then(|array| array.get_mut(*index))
                        .ok_or_else(|| JuiError::msg("JUI array index is out of range"))?
                } else {
                    current
                        .as_object_mut()
                        .and_then(|object| object.get_mut(&index.to_string()))
                        .ok_or_else(|| JuiError::msg("JUI numeric object key was not found"))?
                }
            }
        };
    }
    Ok(current)
}

fn set_value_at(root: &mut Value, path: &JuiPath, replacement: Value) -> Result<(), JuiError> {
    if path.segments().is_empty() {
        *root = replacement;
        return Ok(());
    }
    let (parent, segment) = split_last_path(path)?;
    let parent_value = value_at_mut(root, &parent)?;
    match segment {
        JuiPathSegment::Key(key) => {
            let object = parent_value
                .as_object_mut()
                .ok_or_else(|| JuiError::msg("JUI parent is not an object"))?;
            object.insert(key, replacement);
        }
        JuiPathSegment::Index(index) => {
            if let Some(array) = parent_value.as_array_mut() {
                let slot = array
                    .get_mut(index)
                    .ok_or_else(|| JuiError::msg("JUI array index is out of range"))?;
                *slot = replacement;
            } else {
                let object = parent_value
                    .as_object_mut()
                    .ok_or_else(|| JuiError::msg("JUI parent is not an array"))?;
                let slot = object
                    .get_mut(&index.to_string())
                    .ok_or_else(|| JuiError::msg("JUI numeric object key was not found"))?;
                *slot = replacement;
            }
        }
    }
    Ok(())
}

fn remove_value_at(root: &mut Value, path: &JuiPath) -> Result<Value, JuiError> {
    if path.segments().is_empty() {
        return Err(JuiError::msg("cannot remove the JUI document root"));
    }
    let (parent, segment) = split_last_path(path)?;
    let parent_value = value_at_mut(root, &parent)?;
    match segment {
        JuiPathSegment::Key(key) => parent_value
            .as_object_mut()
            .and_then(|object| object.remove(&key))
            .ok_or_else(|| JuiError::msg("JUI object property was not found")),
        JuiPathSegment::Index(index) => {
            if let Some(array) = parent_value.as_array_mut() {
                if index >= array.len() {
                    return Err(JuiError::msg("JUI array index is out of range"));
                }
                Ok(array.remove(index))
            } else {
                parent_value
                    .as_object_mut()
                    .and_then(|object| object.remove(&index.to_string()))
                    .ok_or_else(|| JuiError::msg("JUI numeric object key was not found"))
            }
        }
    }
}

fn array_at_mut<'a>(root: &'a mut Value, path: &JuiPath) -> Result<&'a mut Vec<Value>, JuiError> {
    value_at_mut(root, path)?
        .as_array_mut()
        .ok_or_else(|| JuiError::msg(format!("JUI collection at {path} is not an array")))
}

fn split_last_path(path: &JuiPath) -> Result<(JuiPath, JuiPathSegment), JuiError> {
    let Some((last, parent)) = path.segments().split_last() else {
        return Err(JuiError::msg("JUI path is empty"));
    };
    let mut parent_path = JuiPath::root();
    for segment in parent {
        parent_path = match segment {
            JuiPathSegment::Key(key) => parent_path.child_key(key),
            JuiPathSegment::Index(index) => parent_path.child_index(*index),
        };
    }
    Ok((parent_path, last.clone()))
}

fn parent_array_path(path: &JuiPath) -> Result<JuiPath, JuiError> {
    if !matches!(path.segments().last(), Some(JuiPathSegment::Index(_))) {
        return Err(JuiError::msg(format!(
            "JUI path is not an array item: {path}"
        )));
    }
    split_last_path(path).map(|(parent, _)| parent)
}

fn row_template_cell_location(root: &Value, path: &JuiPath) -> Option<(JuiPath, usize)> {
    if path.segments().len() < 3 {
        return None;
    }
    let Some(JuiPathSegment::Index(0)) = path.segments().last() else {
        return None;
    };
    let tuple_index = match path.segments().get(path.segments().len() - 2)? {
        JuiPathSegment::Index(index) => *index,
        JuiPathSegment::Key(_) => return None,
    };
    if !matches!(path.segments().get(path.segments().len() - 3), Some(JuiPathSegment::Key(key)) if key == "row_template")
    {
        return None;
    }
    let list_path = path.segments().get(..path.segments().len() - 3)?;
    let mut cell_array_path = JuiPath::root();
    for segment in list_path {
        cell_array_path = match segment {
            JuiPathSegment::Key(key) => cell_array_path.child_key(key),
            JuiPathSegment::Index(index) => cell_array_path.child_index(*index),
        };
    }
    cell_array_path = cell_array_path.child_key("row_template");
    let tuple = value_at(root, &cell_array_path)?
        .as_array()?
        .get(tuple_index)?;
    if !tuple.as_array()?.first().is_some_and(Value::is_object) {
        return None;
    }
    Some((cell_array_path, tuple_index))
}

fn is_row_template_collection_path(path: &JuiPath) -> bool {
    matches!(path.segments().last(), Some(JuiPathSegment::Key(key)) if key == "row_template")
}

fn adjust_path_after_removal(
    path: JuiPath,
    source_parent: &JuiPath,
    source_index: usize,
) -> Result<JuiPath, JuiError> {
    if starts_with(&path, source_parent) && path.segments().len() > source_parent.segments().len() {
        let segment = path.segments().get(source_parent.segments().len()).cloned();
        match segment {
            Some(JuiPathSegment::Index(index)) if index == source_index => {
                return Err(JuiError::msg(
                    "JUI destination is inside the removed subtree",
                ));
            }
            Some(JuiPathSegment::Index(index)) if index > source_index => {
                let mut segments = path.segments().to_vec();
                if let Some(JuiPathSegment::Index(value)) =
                    segments.get_mut(source_parent.segments().len())
                {
                    *value = value.saturating_sub(1);
                }
                let mut adjusted = JuiPath::root();
                for segment in segments {
                    adjusted = match segment {
                        JuiPathSegment::Key(key) => adjusted.child_key(key),
                        JuiPathSegment::Index(index) => adjusted.child_index(index),
                    };
                }
                return Ok(adjusted);
            }
            _ => {}
        }
    }
    Ok(path)
}

fn starts_with(path: &JuiPath, prefix: &JuiPath) -> bool {
    path.segments().starts_with(prefix.segments())
}

fn segment_index(segment: &JuiPathSegment) -> Option<usize> {
    match segment {
        JuiPathSegment::Index(index) => Some(*index),
        JuiPathSegment::Key(_) => None,
    }
}

fn restore_property_inverse(path: &JuiPath, before: Option<Value>) -> Value {
    match before {
        Some(value) => json!({
            "action": "juiRestoreProperty",
            "path": path.to_json_pointer(),
            "existed": true,
            "value": value,
        }),
        None => json!({
            "action": "juiRestoreProperty",
            "path": path.to_json_pointer(),
            "existed": false,
        }),
    }
}

fn patch_range(edit: &Value, length: usize) -> Result<(usize, usize), JuiError> {
    let object = edit.as_object();
    let range = object.and_then(|object| object.get("range"));
    let start = object
        .and_then(|object| object.get("startByte").or_else(|| object.get("start")))
        .or_else(|| range.and_then(|range| range.get("startByte").or_else(|| range.get("start"))))
        .and_then(value_as_usize)
        .ok_or_else(|| JuiError::msg("JUI text patch start byte is required"))?;
    let end = object
        .and_then(|object| object.get("endByte").or_else(|| object.get("end")))
        .or_else(|| range.and_then(|range| range.get("endByte").or_else(|| range.get("end"))))
        .and_then(value_as_usize)
        .ok_or_else(|| JuiError::msg("JUI text patch end byte is required"))?;
    if start > end || end > length {
        return Err(JuiError::msg(format!(
            "JUI text patch range {start}..{end} is outside source length {length}"
        )));
    }
    Ok((start, end))
}

fn patch_bytes(edit: &Value) -> Result<Vec<u8>, JuiError> {
    let replacement = edit
        .get("replacement")
        .or_else(|| edit.get("text"))
        .or_else(|| edit.get("rawText"))
        .or_else(|| edit.get("source"))
        .or_else(|| edit.get("bytes"))
        .ok_or_else(|| JuiError::msg("JUI source replacement is required"))?;
    bytes_from_value(replacement)
}

fn bytes_from_value(value: &Value) -> Result<Vec<u8>, JuiError> {
    match value {
        Value::String(text) => Ok(text.as_bytes().to_vec()),
        Value::Array(values) => values
            .iter()
            .map(|value| {
                value_as_u64(value)
                    .and_then(|value| u8::try_from(value).ok())
                    .ok_or_else(|| {
                        JuiError::msg("JUI source bytes must contain integers in 0..255")
                    })
            })
            .collect(),
        Value::Object(object) => object
            .get("text")
            .or_else(|| object.get("rawText"))
            .or_else(|| object.get("bytes"))
            .map(bytes_from_value)
            .unwrap_or_else(|| {
                Err(JuiError::msg(
                    "JUI source replacement object needs text or bytes",
                ))
            }),
        _ => Err(JuiError::msg(
            "JUI source replacement must be text or a byte array",
        )),
    }
}

fn bytes_as_value(bytes: &[u8]) -> Value {
    match String::from_utf8(bytes.to_vec()) {
        Ok(text) => Value::String(text),
        Err(_) => Value::Array(bytes.iter().map(|byte| json!(*byte)).collect()),
    }
}

fn value_as_u64(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_i64().and_then(|value| u64::try_from(value).ok()))
}

fn value_as_usize(value: &Value) -> Option<usize> {
    value_as_u64(value).and_then(|value| usize::try_from(value).ok())
}

fn value_as_i64(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_u64().and_then(|value| i64::try_from(value).ok()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &[u8] = br#"{
  "version": 1,
  "title": "Editor test",
  "geometry": {"x": -1, "y": -1, "w": 640, "h": 480},
  "root": {
    "type": "col",
    "id": "root",
    "children": [
      {"type": "label", "id": "first", "label": "First", "value": {"strref": 7}},
      {"type": "button", "id": "second", "label": {"bind": "button_text"}, "children": []}
    ],
    "unknown_window_member": {"kept": true}
  }
}"#;

    fn node_id(snapshot: &JuiSnapshot, interactive_id: &str) -> String {
        snapshot
            .tree
            .as_ref()
            .and_then(|tree| {
                tree.nodes.iter().find_map(|node| {
                    (node.interactive_id.as_deref() == Some(interactive_id))
                        .then(|| node.id.clone())
                })
            })
            .unwrap_or_default()
    }

    #[test]
    fn projection_and_identity_are_native() {
        let mut document = JuiSemanticDocument::from_bytes(SOURCE);
        let snapshot = document.snapshot(&JuiPageRequest::default());
        assert_eq!(snapshot.mode, JuiDocumentMode::Semantic);
        assert_eq!(snapshot.tree.as_ref().map(|tree| tree.total), Some(3));
        assert_eq!(
            snapshot
                .tree
                .as_ref()
                .and_then(|tree| tree.nodes.get(1))
                .and_then(|node| node.properties.get("value")),
            Some(&JuiSemanticProperty::StrRef {
                value: 7
            })
        );
        assert_eq!(
            snapshot
                .raw_value
                .as_ref()
                .and_then(|value| value.pointer("/root/unknown_window_member/kept"))
                .and_then(Value::as_bool),
            Some(true)
        );
        let first = node_id(&snapshot, "first");
        let second = node_id(&snapshot, "second");
        document
            .apply_edit(
                "juiReorder",
                &json!({"path":"/root/children","from":0,"to":1}),
            )
            .expect("reorder");
        let reordered = document.snapshot(&JuiPageRequest::default());
        assert_eq!(node_id(&reordered, "first"), first);
        assert_eq!(node_id(&reordered, "second"), second);
    }

    #[test]
    fn typed_edit_inverse_restores_exact_semantic_value() {
        let mut document = JuiSemanticDocument::from_bytes(SOURCE);
        let before = document.value().cloned().expect("value");
        let result = document
            .apply_typed_edit(
                JuiEdit::from_action(
                    "juiSetLiteral",
                    &json!({"path":"/root/children/0/label","value":"Edited"}),
                )
                .expect("typed edit"),
            )
            .expect("apply");
        assert_eq!(result.inverse.kind, JuiEditKind::RestoreProperty);
        document.apply_typed_edit(result.inverse).expect("undo");
        assert_eq!(document.value(), Some(&before));
    }

    #[test]
    fn raw_recovery_and_source_inverse_are_native_and_exact() {
        let source = br#"{"version":1,"version":2,"root":{"type":"col"}}"#;
        let mut document = JuiSemanticDocument::from_bytes(source);
        assert!(document.is_recovery());
        let result = document
            .apply_typed_edit(
                JuiEdit::from_action(
                    "juiTextPatch",
                    &json!({"start":20,"end":21,"replacement":"1"}),
                )
                .expect("typed patch"),
            )
            .expect("patch");
        assert!(!document.is_recovery());
        document
            .apply_typed_edit(result.inverse)
            .expect("inverse patch");
        assert_eq!(document.source_bytes().expect("bytes"), source);
    }
}
