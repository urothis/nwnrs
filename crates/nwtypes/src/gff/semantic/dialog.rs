//! Native, lossless semantics for dialog (`DLG `) GFF resources.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fmt,
};

use crate::{
    encoding::NwnTextContext,
    gff::{
        GffDiagnostic, GffDocument, GffEdit, GffEditResult, GffFieldKind, GffInverse, GffPath,
        GffPathSegment, GffResourceResolver, GffRoot, GffSourceEncoding, GffStruct, GffValue,
        semantic::{
            LocalizedString, SemanticError, SemanticField, SemanticGffDocument,
            SemanticResourceReference, StableId, StructuredConstructorRequest, StructuredDocument,
            StructuredEdit, StructuredKind, StructuredListView, StructuredProjection,
            StructuredRowView, first_integer, first_localized, first_text, gff_result,
            integer_value,
        },
    },
};

/// Canonical DLG GFF file type.
pub const DLG_FILE_TYPE: &str = "DLG ";
/// NWN resource-table id for conversations.
pub const DLG_RESOURCE_TYPE: u16 = 2029;
/// Stable id of the synthetic conversation root.
pub const DLG_ROOT_ID: &str = "dlg-root";

/// Alias for older editor clients.
pub type DlgSourceEncoding = GffSourceEncoding;

/// Dialog node classification used by the graph workbench.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DialogNodeKind {
    /// Root/start node.
    Start,
    /// Conversation entry node.
    Entry,
    /// Conversation reply node.
    Reply,
    /// Unknown/custom node collection.
    Unknown,
}

/// Classification of one authored DLG edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DialogEdgeKind {
    /// Synthetic edge from the conversation root through `StartingList`.
    Start,
    /// Authored child edge (`IsChild == 0`).
    Canonical,
    /// Authored alias/reference edge (`IsChild != 0`).
    Link,
}

/// Dialog node projection.
#[derive(Debug, Clone, PartialEq)]
pub struct DialogNodeView {
    /// Stable ID within this document.
    pub id:             StableId,
    /// Node kind.
    pub kind:           DialogNodeKind,
    /// Authored list index.
    pub index:          usize,
    /// GFF struct ID.
    pub struct_id:      i32,
    /// List path owning this node.
    pub list_path:      GffPath,
    /// Localized node text.
    pub text:           Option<LocalizedString>,
    /// Script or resource reference if present.
    pub res_ref:        Option<String>,
    /// Speaker field, when authored as a textual value.
    pub speaker:        Option<String>,
    /// Developer comment field, when authored as a textual value.
    pub comment:        Option<String>,
    /// Action script field, when authored as a textual/resource value.
    pub script:         Option<String>,
    /// Complete row fields.
    pub fields:         Vec<SemanticField>,
    /// Exact native node.
    pub raw:            GffStruct,
    /// Number of incoming graph edges.
    pub incoming_count: usize,
    /// Number of outgoing graph edges.
    pub outgoing_count: usize,
    /// Canonical depth from a start node, if reachable.
    pub depth:          Option<usize>,
    /// Diagnostics associated with this node's authored path.
    pub diagnostics:    Vec<GffDiagnostic>,
}

/// Projected DLG edge and its lossless authored link row.
#[derive(Debug, Clone, PartialEq)]
pub struct DialogEdgeView {
    /// Stable ID within this document.
    pub id:           StableId,
    /// Stable source node identity.
    pub source:       StableId,
    /// Stable target node identity, or a deterministic missing-target id.
    pub target:       StableId,
    /// Native edge classification.
    pub kind:         DialogEdgeKind,
    /// Authored sibling order.
    pub order:        usize,
    /// List owning the authored edge row.
    pub list_path:    GffPath,
    /// Authored edge-row index in `list_path`.
    pub index:        usize,
    /// Native struct id of the edge row.
    pub struct_id:    i32,
    /// Target table index when the link has a valid integer target.
    pub target_index: Option<usize>,
    /// Complete edge-row fields.
    pub fields:       Vec<SemanticField>,
    /// Exact native edge row.
    pub raw:          GffStruct,
    /// Diagnostics associated with this edge's authored path.
    pub diagnostics:  Vec<GffDiagnostic>,
}

/// A native-owned DLG branch payload suitable for cloning/importing.
#[derive(Debug, Clone, PartialEq)]
pub struct DialogBranch {
    /// Id of the branch root in `nodes`.
    pub root_id: StableId,
    /// Authored nodes included in the branch.
    pub nodes:   Vec<DialogBranchNode>,
    /// Authored edges between included nodes.
    pub edges:   Vec<DialogBranchEdge>,
}

/// Raw node in a [`DialogBranch`].
#[derive(Debug, Clone, PartialEq)]
pub struct DialogBranchNode {
    /// Source document-local identity.
    pub id:   StableId,
    /// Entry/player node kind.
    pub kind: DialogNodeKind,
    /// Exact authored row.
    pub raw:  GffStruct,
}

/// Raw edge in a [`DialogBranch`].
#[derive(Debug, Clone, PartialEq)]
pub struct DialogBranchEdge {
    /// Source document-local identity.
    pub id:     StableId,
    /// Source node identity.
    pub source: StableId,
    /// Target node identity.
    pub target: StableId,
    /// Authored edge kind.
    pub kind:   DialogEdgeKind,
    /// Exact authored link row.
    pub raw:    GffStruct,
}

/// Complete DLG projection.
#[derive(Debug, Clone, PartialEq)]
pub struct DlgProjection {
    /// Generic recursive projection.
    pub core:        StructuredProjection,
    /// Ordered graph nodes.
    pub nodes:       Vec<DialogNodeView>,
    /// Synthetic root identity.
    pub root_id:     StableId,
    /// Ordered graph edges.
    pub edges:       Vec<DialogEdgeView>,
    /// Start edge ids in authored order.
    pub starts:      Vec<StableId>,
    /// All fields, including unknown extensions.
    pub fields:      Vec<SemanticField>,
    /// Non-blocking diagnostics.
    pub diagnostics: Vec<GffDiagnostic>,
    /// Exact current root.
    pub root:        GffRoot,
}

/// DLG edit vocabulary.
#[derive(Debug, Clone, PartialEq)]
pub enum DlgEdit {
    /// Generic structured operation.
    Generic(StructuredEdit),
    /// Set a field in an entry/reply list row.
    SetNodeField {
        /// List path.
        list_path: GffPath,
        /// Node index.
        index:     usize,
        /// Field label.
        label:     String,
        /// Native value.
        value:     GffValue,
    },
    /// Insert a node.
    AddNode {
        /// List path.
        list_path: GffPath,
        /// Authored insertion index.
        index:     Option<usize>,
        /// Native node.
        node:      GffStruct,
    },
    /// Remove a node.
    RemoveNode {
        /// List path.
        list_path: GffPath,
        /// Node index.
        index:     usize,
    },
    /// Duplicate a node with a new struct id.
    DuplicateNode {
        /// List path.
        list_path:   GffPath,
        /// Source node index.
        index:       usize,
        /// Optional destination.
        destination: Option<usize>,
    },
    /// Reorder nodes within one list.
    MoveNode {
        /// List path.
        list_path: GffPath,
        /// Source index.
        from:      usize,
        /// Destination index after removal.
        to:        usize,
    },
    /// Low-level GFF operation.
    Raw(GffEdit),
    /// Set a field on a node selected by stable identity.
    SetNodeFieldById {
        /// Stable node identity.
        node_id: StableId,
        /// Authored field label.
        label:   String,
        /// Replacement value of the existing native kind.
        value:   GffValue,
    },
    /// Set a field on an edge selected by stable identity.
    SetEdgeField {
        /// Stable edge identity.
        edge_id: StableId,
        /// Authored field label.
        label:   String,
        /// Replacement value of the existing native kind.
        value:   GffValue,
    },
    /// Add a canonical child below a node or the synthetic root.
    AddNodeById {
        /// Destination parent node identity.
        parent_id: StableId,
        /// Authored sibling position, or append when absent.
        index:     Option<usize>,
        /// Complete authored node row. Its struct id is replaced with a fresh
        /// id. `None` requests the native empty node template.
        node:      Option<GffStruct>,
    },
    /// Add an alias/link edge between existing same-document nodes.
    AddLink {
        /// Source node identity.
        source_id: StableId,
        /// Target node identity.
        target_id: StableId,
        /// Authored sibling position, or append when absent.
        index:     Option<usize>,
    },
    /// Detach one edge, optionally deleting its now-unreferenced canonical
    /// branch.
    RemoveBranch {
        /// Edge identity to remove.
        edge_id: StableId,
        /// `detachBranch` or `deleteOrphanedSubtree`.
        mode:    String,
    },
    /// Reorder one edge in its authored sibling list.
    ReorderEdge {
        /// Edge identity to move.
        edge_id: StableId,
        /// New sibling position.
        index:   usize,
    },
    /// Clone a canonical subtree under another node.
    CloneBranch {
        /// Existing source node identity.
        source_id: StableId,
        /// Destination parent identity.
        parent_id: StableId,
        /// Authored sibling position, or append when absent.
        index:     Option<usize>,
    },
    /// Import a native-owned branch payload under another node.
    ImportBranch {
        /// Destination parent identity.
        parent_id: StableId,
        /// Native branch payload.
        branch:    DialogBranch,
        /// Authored sibling position, or append when absent.
        index:     Option<usize>,
    },
}

/// Source-aware DLG document.
#[derive(Debug, Clone)]
pub struct DlgDocument(StructuredDocument);

impl DlgDocument {
    /// Parses binary or canonical JSON DLG bytes.
    pub fn from_bytes(
        bytes: impl AsRef<[u8]>,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        StructuredDocument::from_bytes(StructuredKind::Dlg, bytes, context).map(Self)
    }

    /// Parses DLG bytes while asserting the source encoding supplied by the
    /// package/editor boundary.
    pub fn from_bytes_with_context(
        bytes: impl AsRef<[u8]>,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        let document = Self::from_bytes(bytes, context)?;
        if document.encoding() != encoding {
            return Err(SemanticError::new(format!(
                "DLG source encoding is {}, expected {}",
                document.encoding(),
                encoding
            )));
        }
        Ok(document)
    }

    /// Creates a DLG around a native root.
    pub fn from_root(
        root: GffRoot,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        StructuredDocument::from_root(StructuredKind::Dlg, root, encoding, context).map(Self)
    }

    /// Context-aware constructor retained for migrating adapters.
    pub fn from_root_with_context_and_root(
        root: GffRoot,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
        _source_root: Option<&std::path::Path>,
    ) -> Result<Self, SemanticError> {
        Self::from_root(root, encoding, context)
    }

    /// Creates a neutral DLG root with the standard node lists.
    pub fn new(
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        // Keep the neutral root useful to both the semantic workbench and the
        // game: these scalar defaults are part of the ordinary empty DLG
        // shape, while every list remains explicitly editable.
        let mut root = GffRoot::new(DLG_FILE_TYPE);
        root.put_value("DelayEntry", GffValue::Dword(0))
            .map_err(SemanticError::from)?;
        root.put_value("DelayReply", GffValue::Dword(0))
            .map_err(SemanticError::from)?;
        root.put_value("EndConverAbort", GffValue::ResRef(String::new()))
            .map_err(SemanticError::from)?;
        root.put_value("EndConversation", GffValue::ResRef(String::new()))
            .map_err(SemanticError::from)?;
        root.put_value("NumWords", GffValue::Dword(0))
            .map_err(SemanticError::from)?;
        root.put_value("PreventZoomIn", GffValue::Byte(0))
            .map_err(SemanticError::from)?;
        root.put_value("StartingList", GffValue::List(Vec::new()))
            .map_err(SemanticError::from)?;
        root.put_value("EntryList", GffValue::List(Vec::new()))
            .map_err(SemanticError::from)?;
        root.put_value("ReplyList", GffValue::List(Vec::new()))
            .map_err(SemanticError::from)?;
        StructuredDocument::from_root(StructuredKind::Dlg, root, encoding, context).map(Self)
    }

    /// Creates a DLG from a typed request.
    pub fn from_constructor_request(
        encoding: GffSourceEncoding,
        request: StructuredConstructorRequest,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        StructuredDocument::from_constructor_request(
            StructuredKind::Dlg,
            encoding,
            request,
            context,
        )
        .map(Self)
    }

    /// Returns source-aware document.
    #[must_use]
    pub fn document(&self) -> &GffDocument {
        self.0.document()
    }

    /// Returns mutable source-aware document.
    pub fn document_mut(&mut self) -> &mut GffDocument {
        self.0.document_mut()
    }

    /// Returns root.
    #[must_use]
    pub fn root(&self) -> &GffRoot {
        self.0.root()
    }

    /// Returns mutable root.
    pub fn root_mut(&mut self) -> &mut GffRoot {
        self.0.root_mut()
    }

    /// Returns encoding.
    #[must_use]
    pub const fn encoding(&self) -> GffSourceEncoding {
        self.0.encoding()
    }

    /// Changes encoding.
    pub fn set_encoding(&mut self, encoding: GffSourceEncoding) {
        self.0.set_encoding(encoding);
    }

    /// Returns dirty state.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.0.is_dirty()
    }

    /// Validates the non-negotiable DLG file type.
    ///
    /// Malformed authored graph links are surfaced by [`Self::diagnostics`]
    /// but deliberately do not block a lossless save. Structural operations
    /// validate the portion of the graph they mutate before applying it.
    pub fn validate_for_save(&self) -> Result<(), SemanticError> {
        self.0.validate_for_save()
    }

    /// Serializes in requested encoding.
    pub fn to_bytes(&self) -> Result<Vec<u8>, SemanticError> {
        self.0.to_bytes()
    }

    /// Serializes in explicit encoding.
    pub fn to_bytes_as(&self, encoding: GffSourceEncoding) -> Result<Vec<u8>, SemanticError> {
        self.0.to_bytes_as(encoding)
    }

    /// Marks persisted bytes clean.
    pub fn mark_saved(
        &mut self,
        bytes: impl AsRef<[u8]>,
        encoding: GffSourceEncoding,
    ) -> Result<(), SemanticError> {
        self.0.mark_saved(bytes, encoding)
    }

    /// Reverts source baseline.
    pub fn revert(&mut self) -> Result<(), SemanticError> {
        self.0.revert()
    }

    /// Replaces root after Advanced GFF changes.
    pub fn replace_root(&mut self, root: GffRoot) -> Result<(), SemanticError> {
        self.0.replace_root(root)
    }

    /// Applies a typed DLG edit.
    pub fn apply_edit(&mut self, edit: DlgEdit) -> Result<GffEditResult, SemanticError> {
        let mut candidate = self.clone();
        let result = candidate.apply_inner(edit)?;
        *self = candidate;
        Ok(result)
    }

    fn apply_inner(&mut self, edit: DlgEdit) -> Result<GffEditResult, SemanticError> {
        match edit {
            DlgEdit::Generic(edit) => self.0.apply_edit(edit),
            DlgEdit::Raw(edit) => gff_result(self.0.document_mut().apply_edit(edit)),
            DlgEdit::SetNodeField {
                list_path,
                index,
                label,
                value,
            } => self.0.apply_edit(StructuredEdit::SetListEntryField {
                list_path,
                index,
                label,
                value,
            }),
            DlgEdit::AddNode {
                list_path,
                index,
                node,
            } => {
                let index = index.unwrap_or_else(|| list_len(self.root(), &list_path));
                self.0.apply_edit(StructuredEdit::InsertListEntry {
                    path: list_path,
                    index,
                    entry: node,
                })
            }
            DlgEdit::RemoveNode {
                list_path,
                index,
            } => self.0.apply_edit(StructuredEdit::RemoveListEntry {
                path: list_path,
                index,
            }),
            DlgEdit::DuplicateNode {
                list_path,
                index,
                destination,
            } => self.0.apply_edit(StructuredEdit::DuplicateListEntry {
                path: list_path,
                index,
                destination,
            }),
            DlgEdit::MoveNode {
                list_path,
                from,
                to,
            } => self.0.apply_edit(StructuredEdit::MoveListEntry {
                path: list_path,
                from,
                to,
            }),
            DlgEdit::SetNodeFieldById {
                node_id,
                label,
                value,
            } => self.set_node_field_by_id(&node_id, &label, value),
            DlgEdit::SetEdgeField {
                edge_id,
                label,
                value,
            } => self.set_edge_field(&edge_id, &label, value),
            DlgEdit::AddNodeById {
                parent_id,
                index,
                node,
            } => self.add_node_by_id(&parent_id, index, node),
            DlgEdit::AddLink {
                source_id,
                target_id,
                index,
            } => self.add_link(&source_id, &target_id, index),
            DlgEdit::RemoveBranch {
                edge_id,
                mode,
            } => self.remove_branch(&edge_id, &mode),
            DlgEdit::ReorderEdge {
                edge_id,
                index,
            } => self.reorder_edge(&edge_id, index),
            DlgEdit::CloneBranch {
                source_id,
                parent_id,
                index,
            } => self.clone_branch(&source_id, &parent_id, index),
            DlgEdit::ImportBranch {
                parent_id,
                branch,
                index,
            } => self.import_branch(&parent_id, branch, index),
        }
    }

    /// Applies a native inverse.
    pub fn apply_inverse(&mut self, inverse: &GffInverse) -> Result<GffEditResult, SemanticError> {
        self.0.apply_inverse(inverse)
    }

    /// Projects dialog graph nodes and all raw fields.
    #[must_use]
    pub fn projection(&self) -> DlgProjection {
        let core = self.0.projection();
        let graph = project_graph(self.root(), &core);
        let mut diagnostics = core.diagnostics.clone();
        diagnostics.extend(graph.diagnostics.clone());
        DlgProjection {
            fields: core.fields.clone(),
            root: core.root.clone(),
            core,
            nodes: graph.nodes,
            root_id: DLG_ROOT_ID.to_string(),
            edges: graph.edges,
            starts: graph.starts,
            diagnostics,
        }
    }

    /// Returns non-blocking DLG diagnostics.
    #[must_use]
    pub fn diagnostics(&self) -> Vec<GffDiagnostic> {
        let mut diagnostics = self.0.diagnostics();
        diagnostics.extend(graph_diagnostics(self.root()));
        diagnostics
    }

    /// Captures the canonical descendants of an authored node as a native
    /// branch payload. The returned rows retain every unknown field and are
    /// suitable for [`DlgEdit::ImportBranch`] in this or another DLG.
    pub fn capture_branch(&self, source_id: &str) -> Result<DialogBranch, SemanticError> {
        capture_branch(&self.projection(), source_id)
    }

    /// Returns the authored or canonical kind of a semantic node field.
    pub fn node_field_kind(
        &self,
        node_id: &str,
        label: &str,
    ) -> Result<GffFieldKind, SemanticError> {
        let projection = self.projection();
        let node = projection
            .nodes
            .iter()
            .find(|node| node.id == node_id)
            .ok_or_else(|| SemanticError::new(format!("DLG node {node_id:?} was not found")))?;
        if let Some(field) = node
            .raw
            .fields()
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(label))
            .map(|(_, field)| field)
        {
            return Ok(field.kind());
        }
        canonical_node_field_kind(node.kind, label).ok_or_else(|| {
            SemanticError::new(format!(
                "DLG field {label:?} is not a known semantic node field; create unknown fields in \
                 Advanced GFF"
            ))
        })
    }

    /// Returns the authored or canonical kind of a semantic edge field.
    pub fn edge_field_kind(
        &self,
        edge_id: &str,
        label: &str,
    ) -> Result<GffFieldKind, SemanticError> {
        let projection = self.projection();
        let edge = projection
            .edges
            .iter()
            .find(|edge| edge.id == edge_id)
            .ok_or_else(|| SemanticError::new(format!("DLG edge {edge_id:?} was not found")))?;
        if let Some(field) = edge
            .raw
            .fields()
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(label))
            .map(|(_, field)| field)
        {
            return Ok(field.kind());
        }
        canonical_edge_field_kind(label).ok_or_else(|| {
            SemanticError::new(format!(
                "DLG field {label:?} is not a known semantic edge field; create unknown fields in \
                 Advanced GFF"
            ))
        })
    }

    /// Resolves all authored resource references.
    pub fn resolve_references<R: GffResourceResolver>(
        &self,
        resolver: &R,
    ) -> Vec<SemanticResourceReference> {
        self.0.resolve_references(resolver)
    }

    fn set_node_field_by_id(
        &mut self,
        node_id: &str,
        label: &str,
        value: GffValue,
    ) -> Result<GffEditResult, SemanticError> {
        let projection = self.projection();
        let node = projection
            .nodes
            .iter()
            .find(|node| node.id == node_id)
            .ok_or_else(|| SemanticError::new(format!("DLG node {node_id:?} was not found")))?;
        if node.kind == DialogNodeKind::Unknown {
            return Err(SemanticError::new(format!(
                "DLG node {node_id:?} is not editable"
            )));
        }
        let authored_label = field_label(&node.raw, label).unwrap_or_else(|| label.to_string());
        if authored_label.is_empty() {
            return Err(SemanticError::new("DLG field labels cannot be empty"));
        }
        if let Some(field) = node.raw.get_field(&authored_label)
            && field.kind() != value.kind()
        {
            return Err(SemanticError::new(format!(
                "DLG node field {authored_label:?} has kind {:?}, received {:?}",
                field.kind(),
                value.kind()
            )));
        }
        let path = if node.id == DLG_ROOT_ID {
            GffPath::root().push_field(authored_label)
        } else {
            node.list_path
                .clone()
                .push_list_index(node.index)
                .push_field(authored_label)
        };
        self.0.apply_edit(StructuredEdit::SetFieldAt {
            path,
            value,
        })
    }

    fn set_edge_field(
        &mut self,
        edge_id: &str,
        label: &str,
        value: GffValue,
    ) -> Result<GffEditResult, SemanticError> {
        let projection = self.projection();
        let edge = projection
            .edges
            .iter()
            .find(|edge| edge.id == edge_id)
            .ok_or_else(|| SemanticError::new(format!("DLG edge {edge_id:?} was not found")))?;
        let authored_label = field_label(&edge.raw, label).unwrap_or_else(|| label.to_string());
        if authored_label.is_empty() {
            return Err(SemanticError::new("DLG field labels cannot be empty"));
        }
        if let Some(field) = edge.raw.get_field(&authored_label)
            && field.kind() != value.kind()
        {
            return Err(SemanticError::new(format!(
                "DLG edge field {authored_label:?} has kind {:?}, received {:?}",
                field.kind(),
                value.kind()
            )));
        }
        let path = edge
            .list_path
            .clone()
            .push_list_index(edge.index)
            .push_field(authored_label);
        self.0.apply_edit(StructuredEdit::SetFieldAt {
            path,
            value,
        })
    }

    fn add_node_by_id(
        &mut self,
        parent_id: &str,
        index: Option<usize>,
        node: Option<GffStruct>,
    ) -> Result<GffEditResult, SemanticError> {
        let projection = self.projection();
        let parent = projection
            .nodes
            .iter()
            .find(|node| node.id == parent_id)
            .ok_or_else(|| {
                SemanticError::new(format!("DLG parent node {parent_id:?} was not found"))
            })?;
        let child_table = match parent.kind {
            DialogNodeKind::Start => DialogTable::Entry,
            DialogNodeKind::Entry => DialogTable::Reply,
            DialogNodeKind::Reply => DialogTable::Entry,
            DialogNodeKind::Unknown => {
                return Err(SemanticError::new("DLG unknown nodes cannot own children"));
            }
        };
        let before = self.root().clone();
        let mut after = before.clone();
        let next_struct_id = next_struct_id_in_root(&after)?;
        let (list_label, mut rows) = root_list_with_label(&after, child_table.list_label())?;
        let old_len = rows.len();
        let insertion = index.unwrap_or(rows.len()).min(rows.len());
        let mut authored = node.unwrap_or_else(|| GffStruct::new(0));
        authored.id = next_struct_id;
        if field_with_label(&authored, "Text").is_none() {
            authored
                .put_value(
                    "Text",
                    GffValue::CExoLocString(LocalizedString::empty().to_gff()),
                )
                .map_err(SemanticError::from)?;
        }
        ensure_child_list(&mut authored, child_table)?;
        rows.insert(insertion, authored);
        set_root_list(&mut after, &list_label, rows)?;

        // Inserting a row changes every authored target at or after the new
        // position.  Remap all references before adding the new parent edge.
        remap_table_indices(&mut after, child_table, |old| {
            Some(if old < old_len && old >= insertion {
                old.saturating_add(1)
            } else {
                old
            })
        })?;
        let parent_edge_id = next_struct_id_in_root(&after)?;
        append_parent_edge(
            &mut after,
            parent,
            child_table,
            insertion,
            index,
            parent_edge_id,
        )?;
        apply_root_table_diff(self, &before, &after, "Add DLG node")
    }

    fn add_link(
        &mut self,
        source_id: &str,
        target_id: &str,
        index: Option<usize>,
    ) -> Result<GffEditResult, SemanticError> {
        let projection = self.projection();
        let source = projection
            .nodes
            .iter()
            .find(|node| node.id == source_id)
            .ok_or_else(|| {
                SemanticError::new(format!("DLG source node {source_id:?} was not found"))
            })?;
        let target = projection
            .nodes
            .iter()
            .find(|node| node.id == target_id)
            .ok_or_else(|| {
                SemanticError::new(format!("DLG target node {target_id:?} was not found"))
            })?;
        let source_table = table_for_kind(source.kind)
            .ok_or_else(|| SemanticError::new("DLG root cannot be the source of an alias link"))?;
        let target_table = table_for_kind(target.kind)
            .ok_or_else(|| SemanticError::new("DLG link target must be an authored node"))?;
        if target_table != source_table.opposite() {
            return Err(SemanticError::new(format!(
                "DLG link from {:?} must target {:?}, found {:?}",
                source.kind,
                source_table.opposite().node_kind(),
                target.kind
            )));
        }
        let before = self.root().clone();
        let mut after = before.clone();
        let next_struct_id = next_struct_id_in_root(&after)?;
        append_link(
            &mut after,
            source_table,
            source.index,
            target.index,
            true,
            index,
            next_struct_id,
        )?;
        apply_root_table_diff(self, &before, &after, "Add DLG link")
    }

    fn reorder_edge(
        &mut self,
        edge_id: &str,
        index: usize,
    ) -> Result<GffEditResult, SemanticError> {
        let edge = self
            .projection()
            .edges
            .into_iter()
            .find(|edge| edge.id == edge_id)
            .ok_or_else(|| SemanticError::new(format!("DLG edge {edge_id:?} was not found")))?;
        self.0.apply_edit(StructuredEdit::MoveListEntry {
            path: edge.list_path,
            from: edge.index,
            to:   index,
        })
    }

    fn remove_branch(&mut self, edge_id: &str, mode: &str) -> Result<GffEditResult, SemanticError> {
        let projection = self.projection();
        let edge = projection
            .edges
            .iter()
            .find(|edge| edge.id == edge_id)
            .cloned()
            .ok_or_else(|| SemanticError::new(format!("DLG edge {edge_id:?} was not found")))?;
        let mode = mode.to_ascii_lowercase();
        if mode != "detachbranch" && mode != "deleteorphanedsubtree" {
            return Err(SemanticError::new(format!(
                "unknown DLG branch removal mode {mode:?}"
            )));
        }
        let before = self.root().clone();
        let mut after = before.clone();
        remove_list_entry_at(&mut after, &edge.list_path, edge.index)?;
        if mode == "deleteorphanedsubtree" {
            let target_table = projection
                .nodes
                .iter()
                .find(|node| node.id == edge.target)
                .and_then(|node| table_for_kind(node.kind));
            if let (Some(table), Some(target_index)) = (target_table, edge.target_index) {
                let candidate = canonical_descendants(
                    &after,
                    DialogNodeKey {
                        table,
                        index: target_index,
                    },
                );
                let has_external = raw_dialog_edges(&after).iter().any(|other| {
                    other.target_index.is_some_and(|index| {
                        candidate.contains(&DialogNodeKey {
                            table: other.target_table,
                            index,
                        })
                    }) && other
                        .source
                        .is_none_or(|source| !candidate.contains(&source))
                });
                if !has_external && !candidate.is_empty() {
                    remove_node_keys_and_remap(&mut after, &candidate)?;
                }
            }
        }
        apply_root_table_diff(self, &before, &after, "Remove DLG branch")
    }

    fn clone_branch(
        &mut self,
        source_id: &str,
        parent_id: &str,
        index: Option<usize>,
    ) -> Result<GffEditResult, SemanticError> {
        let branch = capture_branch(&self.projection(), source_id)?;
        self.import_branch(parent_id, branch, index)
    }

    fn import_branch(
        &mut self,
        parent_id: &str,
        branch: DialogBranch,
        index: Option<usize>,
    ) -> Result<GffEditResult, SemanticError> {
        let projection = self.projection();
        let parent = projection
            .nodes
            .iter()
            .find(|node| node.id == parent_id)
            .ok_or_else(|| {
                SemanticError::new(format!("DLG parent node {parent_id:?} was not found"))
            })?;
        let expected = match parent.kind {
            DialogNodeKind::Start => DialogNodeKind::Entry,
            DialogNodeKind::Entry => DialogNodeKind::Reply,
            DialogNodeKind::Reply => DialogNodeKind::Entry,
            DialogNodeKind::Unknown => {
                return Err(SemanticError::new("DLG unknown nodes cannot own children"));
            }
        };
        let branch_root = branch
            .nodes
            .iter()
            .find(|node| node.id == branch.root_id)
            .ok_or_else(|| SemanticError::new("DLG branch root is missing from branch nodes"))?;
        if branch_root.kind != expected {
            return Err(SemanticError::new(format!(
                "DLG imported branch root must be {:?}, found {:?}",
                expected, branch_root.kind
            )));
        }
        validate_branch(&branch)?;
        let before = self.root().clone();
        let mut after = before.clone();
        let next_struct_id = next_struct_id_after_branch(&after, &branch)?;
        let mut ids = BTreeMap::<StableId, (DialogTable, usize)>::new();
        let mut nodes_by_table = BTreeMap::<DialogTable, Vec<(StableId, GffStruct)>>::new();
        for (node_offset, node) in branch.nodes.iter().enumerate() {
            let table = table_for_kind(node.kind)
                .ok_or_else(|| SemanticError::new("DLG branch contains a non-authored node"))?;
            let id = next_struct_id
                .checked_add(
                    i32::try_from(node_offset)
                        .map_err(|_error| SemanticError::new("DLG struct id space is exhausted"))?,
                )
                .ok_or_else(|| SemanticError::new("DLG struct id space is exhausted"))?;
            let mut raw = node.raw.clone();
            raw.id = id;
            ensure_child_list(&mut raw, table)?;
            nodes_by_table
                .entry(table)
                .or_default()
                .push((node.id.clone(), raw));
        }
        for table in [DialogTable::Entry, DialogTable::Reply] {
            let Some(branch_nodes) = nodes_by_table.remove(&table) else {
                continue;
            };
            let (label, mut rows) = root_list_with_label(&after, table.list_label())?;
            for (source_id, raw) in branch_nodes {
                let new_index = rows.len();
                ids.insert(source_id, (table, new_index));
                rows.push(raw);
            }
            set_root_list(&mut after, &label, rows)?;
        }
        // Build every internal edge against the newly appended indexes.  The
        // payload's row order is its authored order, so no synthetic sorting
        // can perturb unknown edge fields.
        let mut edges_by_source = BTreeMap::<StableId, Vec<&DialogBranchEdge>>::new();
        for edge in &branch.edges {
            if edge.kind == DialogEdgeKind::Start {
                return Err(SemanticError::new(
                    "DLG imported branches cannot contain start edges",
                ));
            }
            edges_by_source
                .entry(edge.source.clone())
                .or_default()
                .push(edge);
        }
        let mut next_link_id = next_struct_id_in_root(&after)?;
        for node in &branch.nodes {
            let Some((table, new_index)) = ids.get(&node.id).copied() else {
                continue;
            };
            let links = edges_by_source.get(&node.id).cloned().unwrap_or_default();
            let mut raw_links = Vec::with_capacity(links.len());
            for edge in links {
                let (_, target_index) = ids.get(&edge.target).copied().ok_or_else(|| {
                    SemanticError::new(format!(
                        "DLG branch edge target {:?} is missing",
                        edge.target
                    ))
                })?;
                let mut raw = edge.raw.clone();
                raw.id = next_link_id;
                next_link_id = next_link_id
                    .checked_add(1)
                    .ok_or_else(|| SemanticError::new("DLG struct id space is exhausted"))?;
                set_link_fields(
                    &mut raw,
                    i64::try_from(target_index).map_err(|_error| {
                        SemanticError::new("DLG target index exceeds integer range")
                    })?,
                    edge.kind == DialogEdgeKind::Link,
                )?;
                raw_links.push(raw);
            }
            let rows = root_list_mut(&mut after, table.list_label())?;
            let row = rows
                .get_mut(new_index)
                .ok_or_else(|| SemanticError::new("DLG imported node index disappeared"))?;
            let child_label = field_label(row, table.child_label())
                .unwrap_or_else(|| table.child_label().to_string());
            set_list_on_structure(row, &child_label, raw_links)?;
        }
        let (root_table, root_index) = ids
            .get(&branch.root_id)
            .copied()
            .ok_or_else(|| SemanticError::new("DLG branch root was not imported"))?;
        let parent_edge_id = next_link_id;
        append_parent_edge(
            &mut after,
            parent,
            root_table,
            root_index,
            index,
            parent_edge_id,
        )?;
        apply_root_table_diff(self, &before, &after, "Import DLG branch")
    }
}

impl SemanticGffDocument for DlgDocument {
    fn gff_document(&self) -> &GffDocument {
        self.document()
    }

    fn gff_document_mut(&mut self) -> &mut GffDocument {
        self.document_mut()
    }
}

impl fmt::Display for DialogEdgeKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Start => "start",
            Self::Canonical => "canonical",
            Self::Link => "link",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum DialogTable {
    Entry,
    Reply,
}

impl DialogTable {
    fn list_label(self) -> &'static str {
        match self {
            Self::Entry => "EntryList",
            Self::Reply => "ReplyList",
        }
    }

    fn child_label(self) -> &'static str {
        match self {
            Self::Entry => "RepliesList",
            Self::Reply => "EntriesList",
        }
    }

    fn node_kind(self) -> DialogNodeKind {
        match self {
            Self::Entry => DialogNodeKind::Entry,
            Self::Reply => DialogNodeKind::Reply,
        }
    }

    fn opposite(self) -> Self {
        match self {
            Self::Entry => Self::Reply,
            Self::Reply => Self::Entry,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct DialogNodeKey {
    table: DialogTable,
    index: usize,
}

#[derive(Debug, Clone)]
struct RawDialogEdge {
    kind:         DialogEdgeKind,
    source:       Option<DialogNodeKey>,
    target_table: DialogTable,
    target_index: Option<usize>,
}

#[derive(Debug)]
struct GraphBuild {
    nodes:       Vec<DialogNodeView>,
    edges:       Vec<DialogEdgeView>,
    starts:      Vec<StableId>,
    diagnostics: Vec<GffDiagnostic>,
}

fn project_graph(root: &GffRoot, core: &StructuredProjection) -> GraphBuild {
    let diagnostics = graph_diagnostics(root);
    let mut node_ids = BTreeMap::<DialogNodeKey, StableId>::new();
    let mut nodes = Vec::new();
    let root_fields = core
        .fields
        .iter()
        .filter(|field| field.path.segments().len() == 1)
        .cloned()
        .collect::<Vec<_>>();
    nodes.push(DialogNodeView {
        id:             DLG_ROOT_ID.to_string(),
        kind:           DialogNodeKind::Start,
        index:          0,
        struct_id:      root.root.id,
        list_path:      GffPath::root(),
        text:           None,
        res_ref:        None,
        speaker:        None,
        comment:        None,
        script:         None,
        fields:         root_fields,
        raw:            root.root.clone(),
        incoming_count: 0,
        outgoing_count: 0,
        depth:          Some(0),
        diagnostics:    diagnostics_for_prefix(&diagnostics, &GffPath::root()),
    });

    for table in [DialogTable::Entry, DialogTable::Reply] {
        let Some(list) = top_level_list(core, table.list_label()) else {
            continue;
        };
        for row in &list.rows {
            let key = DialogNodeKey {
                table,
                index: row.index,
            };
            node_ids.insert(key, row.id.clone());
            let text = first_localized(&row.raw, &["Text", "TextOverride", "ReplyText"]);
            let script = first_text(&row.raw, &["Script", "ActionScript", "ActionsTaken"])
                .map(ToOwned::to_owned);
            nodes.push(DialogNodeView {
                id: row.id.clone(),
                kind: table.node_kind(),
                index: row.index,
                struct_id: row.struct_id,
                list_path: row.list_path.clone(),
                text,
                res_ref: script.clone(),
                speaker: first_text(&row.raw, &["Speaker", "SpeakerTag"]).map(ToOwned::to_owned),
                comment: first_text(&row.raw, &["Comment", "Comments"]).map(ToOwned::to_owned),
                script,
                fields: row.fields.clone(),
                raw: row.raw.clone(),
                incoming_count: 0,
                outgoing_count: 0,
                depth: None,
                diagnostics: diagnostics_for_prefix(&diagnostics, &row.path),
            });
        }
    }

    let mut edges = Vec::new();
    let mut starts = Vec::new();
    let mut edge_occurrences = BTreeMap::<(StableId, i32), usize>::new();
    if let Some((starting_label, starting_rows)) = list_field_with_label(&root.root, "StartingList")
    {
        let starting_path = GffPath::field(starting_label.clone());
        for (index, row) in starting_rows.iter().enumerate() {
            let target_index =
                first_integer(row, &["Index"]).and_then(|value| usize::try_from(value).ok());
            let target = target_index
                .and_then(|target_index| {
                    node_ids.get(&DialogNodeKey {
                        table: DialogTable::Entry,
                        index: target_index,
                    })
                })
                .cloned()
                .unwrap_or_else(|| missing_target_id(DialogTable::Entry, target_index, index));
            let row_path = starting_path.clone().push_list_index(index);
            let row_view = row_for_list(core, &starting_path, index);
            let row_id = edge_identity_key(DLG_ROOT_ID, row, &mut edge_occurrences);
            let edge_id = edge_id(&row_id);
            edges.push(DialogEdgeView {
                id: edge_id.clone(),
                source: DLG_ROOT_ID.to_string(),
                target,
                kind: DialogEdgeKind::Start,
                order: index,
                list_path: starting_path.clone(),
                index,
                struct_id: row.id,
                target_index,
                fields: row_view
                    .map(|row| row.fields.clone())
                    .unwrap_or_else(|| fields_for_path(core, &row_path)),
                raw: row.clone(),
                diagnostics: diagnostics_for_prefix(&diagnostics, &row_path),
            });
            starts.push(edge_id);
        }
    }

    for table in [DialogTable::Entry, DialogTable::Reply] {
        let Some(list) = top_level_list(core, table.list_label()) else {
            continue;
        };
        for row in &list.rows {
            let source_key = DialogNodeKey {
                table,
                index: row.index,
            };
            let Some(source_id) = node_ids.get(&source_key).cloned() else {
                continue;
            };
            let Some((child_label, child_rows)) =
                list_field_with_label(&row.raw, table.child_label())
            else {
                continue;
            };
            let child_path = row
                .list_path
                .clone()
                .push_list_index(row.index)
                .push_field(child_label.clone());
            for (index, child) in child_rows.iter().enumerate() {
                let target_index =
                    first_integer(child, &["Index"]).and_then(|value| usize::try_from(value).ok());
                let target_table = table.opposite();
                let target = target_index
                    .and_then(|target_index| {
                        node_ids.get(&DialogNodeKey {
                            table: target_table,
                            index: target_index,
                        })
                    })
                    .cloned()
                    .unwrap_or_else(|| missing_target_id(target_table, target_index, index));
                let row_path = child_path.clone().push_list_index(index);
                let row_view = row_for_list(core, &child_path, index);
                let row_id = edge_identity_key(&source_id, child, &mut edge_occurrences);
                let edge_id = edge_id(&row_id);
                let kind = if first_integer(child, &["IsChild"]).is_some_and(|value| value != 0) {
                    DialogEdgeKind::Link
                } else {
                    DialogEdgeKind::Canonical
                };
                edges.push(DialogEdgeView {
                    id: edge_id,
                    source: source_id.clone(),
                    target,
                    kind,
                    order: index,
                    list_path: child_path.clone(),
                    index,
                    struct_id: child.id,
                    target_index,
                    fields: row_view
                        .map(|row| row.fields.clone())
                        .unwrap_or_else(|| fields_for_path(core, &row_path)),
                    raw: child.clone(),
                    diagnostics: diagnostics_for_prefix(&diagnostics, &row_path),
                });
            }
        }
    }

    let mut incoming = BTreeMap::<StableId, usize>::new();
    let mut outgoing = BTreeMap::<StableId, usize>::new();
    for edge in &edges {
        *outgoing.entry(edge.source.clone()).or_default() += 1;
        *incoming.entry(edge.target.clone()).or_default() += 1;
    }
    let mut depths = BTreeMap::<StableId, usize>::new();
    depths.insert(DLG_ROOT_ID.to_string(), 0);
    let mut queue = VecDeque::new();
    for edge in &edges {
        if edge.kind == DialogEdgeKind::Start
            && node_ids.values().any(|id| id == &edge.target)
            && depths.insert(edge.target.clone(), 1).is_none()
        {
            queue.push_back(edge.target.clone());
        }
    }
    while let Some(source) = queue.pop_front() {
        let Some(source_depth) = depths.get(&source).copied() else {
            continue;
        };
        for edge in edges
            .iter()
            .filter(|edge| edge.source == source && edge.kind == DialogEdgeKind::Canonical)
        {
            if !node_ids.values().any(|id| id == &edge.target) {
                continue;
            }
            if depths
                .insert(edge.target.clone(), source_depth.saturating_add(1))
                .is_none()
            {
                queue.push_back(edge.target.clone());
            }
        }
    }
    for node in &mut nodes {
        node.incoming_count = incoming.get(&node.id).copied().unwrap_or_default();
        node.outgoing_count = outgoing.get(&node.id).copied().unwrap_or_default();
        node.depth = depths.get(&node.id).copied();
    }
    GraphBuild {
        nodes,
        edges,
        starts,
        diagnostics,
    }
}

fn table_for_kind(kind: DialogNodeKind) -> Option<DialogTable> {
    match kind {
        DialogNodeKind::Entry => Some(DialogTable::Entry),
        DialogNodeKind::Reply => Some(DialogTable::Reply),
        DialogNodeKind::Start | DialogNodeKind::Unknown => None,
    }
}

fn canonical_node_field_kind(kind: DialogNodeKind, label: &str) -> Option<GffFieldKind> {
    let label = label.to_ascii_lowercase();
    match (kind, label.as_str()) {
        (DialogNodeKind::Start, "delayentry" | "delayreply" | "numwords") => {
            Some(GffFieldKind::Dword)
        }
        (DialogNodeKind::Start, "preventzoomin") => Some(GffFieldKind::Byte),
        (DialogNodeKind::Start, "endconverabort" | "endconversation") => Some(GffFieldKind::ResRef),
        (DialogNodeKind::Entry | DialogNodeKind::Reply, "text" | "replytext") => {
            Some(GffFieldKind::CExoLocString)
        }
        (
            DialogNodeKind::Entry | DialogNodeKind::Reply,
            "script" | "actionscript" | "actionstaken",
        ) => Some(GffFieldKind::ResRef),
        (
            DialogNodeKind::Entry | DialogNodeKind::Reply,
            "speaker" | "speakertag" | "comment" | "comments",
        ) => Some(GffFieldKind::CExoString),
        (DialogNodeKind::Entry | DialogNodeKind::Reply, "delay") => Some(GffFieldKind::Dword),
        _ => None,
    }
}

fn canonical_edge_field_kind(label: &str) -> Option<GffFieldKind> {
    match label.to_ascii_lowercase().as_str() {
        "index" => Some(GffFieldKind::Dword),
        "ischild" => Some(GffFieldKind::Byte),
        "active" | "condition" | "appearswhen" | "scriptcondition" => Some(GffFieldKind::ResRef),
        "linkcomment" | "comment" => Some(GffFieldKind::CExoString),
        _ => None,
    }
}

fn field_label(structure: &GffStruct, label: &str) -> Option<String> {
    structure
        .fields()
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(label))
        .map(|(name, _)| name.clone())
}

fn list_field_with_label<'a>(
    structure: &'a GffStruct,
    label: &str,
) -> Option<(String, &'a [GffStruct])> {
    structure
        .fields()
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(label))
        .and_then(|(name, field)| match field.value() {
            GffValue::List(entries) => Some((name.clone(), entries.as_slice())),
            _ => None,
        })
}

fn root_list_with_label(
    root: &GffRoot,
    label: &str,
) -> Result<(String, Vec<GffStruct>), SemanticError> {
    if let Some(actual) = field_label(&root.root, label) {
        let field = root
            .root
            .get_field(&actual)
            .ok_or_else(|| SemanticError::new(format!("DLG field {actual:?} disappeared")))?;
        let GffValue::List(entries) = field.value() else {
            return Err(SemanticError::new(format!(
                "DLG field {actual:?} must be a list, found {:?}",
                field.kind()
            )));
        };
        return Ok((actual, entries.clone()));
    }
    Ok((label.to_string(), Vec::new()))
}

fn root_list_mut<'a>(
    root: &'a mut GffRoot,
    label: &str,
) -> Result<&'a mut Vec<GffStruct>, SemanticError> {
    let actual = field_label(&root.root, label).unwrap_or_else(|| label.to_string());
    if root.root.get_field(&actual).is_none() {
        root.put_value(actual.clone(), GffValue::List(Vec::new()))
            .map_err(SemanticError::from)?;
    }
    let field = root
        .root
        .get_field_mut(&actual)
        .ok_or_else(|| SemanticError::new(format!("DLG field {actual:?} disappeared")))?;
    match field.value_mut() {
        GffValue::List(entries) => Ok(entries),
        value => Err(SemanticError::new(format!(
            "DLG field {actual:?} must be a list, found {:?}",
            value.kind()
        ))),
    }
}

fn set_root_list(
    root: &mut GffRoot,
    label: &str,
    entries: Vec<GffStruct>,
) -> Result<(), SemanticError> {
    let actual = field_label(&root.root, label).unwrap_or_else(|| label.to_string());
    if let Some(field) = root.root.get_field_mut(&actual) {
        if !matches!(field.value(), GffValue::List(_)) {
            return Err(SemanticError::new(format!(
                "DLG field {actual:?} must be a list, found {:?}",
                field.kind()
            )));
        }
        *field.value_mut() = GffValue::List(entries);
    } else {
        root.put_value(actual, GffValue::List(entries))
            .map_err(SemanticError::from)?;
    }
    Ok(())
}

fn set_list_on_structure(
    structure: &mut GffStruct,
    label: &str,
    entries: Vec<GffStruct>,
) -> Result<(), SemanticError> {
    let actual = field_label(structure, label).unwrap_or_else(|| label.to_string());
    if let Some(field) = structure.get_field_mut(&actual) {
        if !matches!(field.value(), GffValue::List(_)) {
            return Err(SemanticError::new(format!(
                "DLG field {actual:?} must be a list, found {:?}",
                field.kind()
            )));
        }
        *field.value_mut() = GffValue::List(entries);
    } else {
        structure
            .put_value(actual, GffValue::List(entries))
            .map_err(SemanticError::from)?;
    }
    Ok(())
}

fn ensure_child_list(structure: &mut GffStruct, table: DialogTable) -> Result<(), SemanticError> {
    let label = table.child_label();
    if let Some(actual) = field_label(structure, label) {
        let field = structure
            .get_field(&actual)
            .ok_or_else(|| SemanticError::new(format!("DLG field {actual:?} disappeared")))?;
        if !matches!(field.value(), GffValue::List(_)) {
            return Err(SemanticError::new(format!(
                "DLG child field {actual:?} must be a list, found {:?}",
                field.kind()
            )));
        }
        return Ok(());
    }
    structure
        .put_value(label, GffValue::List(Vec::new()))
        .map_err(SemanticError::from)
}

fn list_at_mut<'a>(
    root: &'a mut GffRoot,
    path: &GffPath,
) -> Result<&'a mut Vec<GffStruct>, SemanticError> {
    if path.is_root() {
        return Err(SemanticError::new("DLG root is not a list"));
    }
    list_at_mut_from(&mut root.root, path.segments())
}

fn list_at_mut_from<'a>(
    structure: &'a mut GffStruct,
    segments: &[GffPathSegment],
) -> Result<&'a mut Vec<GffStruct>, SemanticError> {
    let Some(GffPathSegment::Field(label)) = segments.first() else {
        return Err(SemanticError::new("DLG list path must start with a field"));
    };
    let field = structure
        .get_field_mut(label)
        .ok_or_else(|| SemanticError::new(format!("DLG field {label:?} was not found")))?;
    if segments.len() == 1 {
        return match field.value_mut() {
            GffValue::List(entries) => Ok(entries),
            value => Err(SemanticError::new(format!(
                "DLG path field {label:?} is not a list, found {:?}",
                value.kind()
            ))),
        };
    }
    match segments.get(1) {
        Some(GffPathSegment::ListIndex(index)) => {
            let GffValue::List(entries) = field.value_mut() else {
                return Err(SemanticError::new(format!(
                    "DLG field {label:?} is not a list"
                )));
            };
            let row = entries.get_mut(*index).ok_or_else(|| {
                SemanticError::new(format!(
                    "DLG list index {index} is out of range at {label:?}"
                ))
            })?;
            let remaining = segments
                .get(2..)
                .ok_or_else(|| SemanticError::new("DLG list path is incomplete"))?;
            list_at_mut_from(row, remaining)
        }
        Some(GffPathSegment::Field(next)) => {
            let GffValue::Struct(child) = field.value_mut() else {
                return Err(SemanticError::new(format!(
                    "DLG field {label:?} is not a structure"
                )));
            };
            let remaining = segments
                .get(1..)
                .ok_or_else(|| SemanticError::new("DLG list path is incomplete"))?;
            list_at_mut_from(child, remaining).map_err(|error| {
                SemanticError::new(format!("DLG nested field {next:?} is invalid: {error}"))
            })
        }
        None => Err(SemanticError::new("DLG list path is incomplete")),
    }
}

fn remove_list_entry_at(
    root: &mut GffRoot,
    path: &GffPath,
    index: usize,
) -> Result<GffStruct, SemanticError> {
    let list = list_at_mut(root, path)?;
    if index >= list.len() {
        return Err(SemanticError::new(format!(
            "DLG list index {index} is out of range at {path}"
        )));
    }
    Ok(list.remove(index))
}

fn set_integer_field(
    structure: &mut GffStruct,
    label: &str,
    value: i64,
) -> Result<(), SemanticError> {
    let actual = field_label(structure, label).unwrap_or_else(|| label.to_string());
    if let Some(field) = structure.get_field_mut(&actual) {
        let replacement = match field.value() {
            GffValue::Byte(_) => GffValue::Byte(u8::try_from(value).map_err(|_error| {
                SemanticError::new(format!("DLG integer {value} does not fit Byte"))
            })?),
            GffValue::Char(_) => GffValue::Char(i8::try_from(value).map_err(|_error| {
                SemanticError::new(format!("DLG integer {value} does not fit Char"))
            })?),
            GffValue::Word(_) => GffValue::Word(u16::try_from(value).map_err(|_error| {
                SemanticError::new(format!("DLG integer {value} does not fit Word"))
            })?),
            GffValue::Short(_) => GffValue::Short(i16::try_from(value).map_err(|_error| {
                SemanticError::new(format!("DLG integer {value} does not fit Short"))
            })?),
            GffValue::Dword(_) => GffValue::Dword(u32::try_from(value).map_err(|_error| {
                SemanticError::new(format!("DLG integer {value} does not fit Dword"))
            })?),
            GffValue::Int(_) => GffValue::Int(i32::try_from(value).map_err(|_error| {
                SemanticError::new(format!("DLG integer {value} does not fit Int"))
            })?),
            GffValue::Dword64(_) => GffValue::Dword64(u64::try_from(value).map_err(|_error| {
                SemanticError::new(format!("DLG integer {value} does not fit Dword64"))
            })?),
            GffValue::Int64(_) => GffValue::Int64(value),
            other => {
                return Err(SemanticError::new(format!(
                    "DLG field {actual:?} must be integer, found {:?}",
                    other.kind()
                )))
            }
        };
        *field.value_mut() = replacement;
        return Ok(());
    }
    structure
        .put_value(
            actual,
            GffValue::Dword(u32::try_from(value).map_err(|_error| {
                SemanticError::new(format!("DLG integer {value} does not fit Dword"))
            })?),
        )
        .map_err(SemanticError::from)
}

fn make_link(
    struct_id: i32,
    target_index: usize,
    is_child: bool,
    template: Option<&GffStruct>,
) -> Result<GffStruct, SemanticError> {
    let mut row = template
        .cloned()
        .unwrap_or_else(|| GffStruct::new(struct_id));
    row.id = struct_id;
    let target_index = i64::try_from(target_index)
        .map_err(|_error| SemanticError::new("DLG target index exceeds signed integer range"))?;
    set_link_fields(&mut row, target_index, is_child)?;
    Ok(row)
}

fn set_link_fields(
    row: &mut GffStruct,
    target_index: i64,
    is_child: bool,
) -> Result<(), SemanticError> {
    if field_label(row, "Index").is_some() {
        set_integer_field(row, "Index", target_index)?;
    } else {
        row.put_value(
            "Index",
            GffValue::Dword(
                u32::try_from(target_index)
                    .map_err(|_error| SemanticError::new("DLG target index does not fit Dword"))?,
            ),
        )
        .map_err(SemanticError::from)?;
    }
    if field_label(row, "IsChild").is_some() {
        set_integer_field(row, "IsChild", i64::from(u8::from(is_child)))?;
    } else {
        row.put_value("IsChild", GffValue::Byte(u8::from(is_child)))
            .map_err(SemanticError::from)?;
    }
    Ok(())
}

fn append_link(
    root: &mut GffRoot,
    source_table: DialogTable,
    source_index: usize,
    target_index: usize,
    is_child: bool,
    index: Option<usize>,
    struct_id: i32,
) -> Result<(), SemanticError> {
    let rows = root_list_mut(root, source_table.list_label())?;
    let source = rows.get_mut(source_index).ok_or_else(|| {
        SemanticError::new(format!("DLG source index {source_index} is out of range"))
    })?;
    let child_label = field_label(source, source_table.child_label())
        .unwrap_or_else(|| source_table.child_label().to_string());
    if source.get_field(&child_label).is_none() {
        source
            .put_value(child_label.clone(), GffValue::List(Vec::new()))
            .map_err(SemanticError::from)?;
    }
    let field = source
        .get_field_mut(&child_label)
        .ok_or_else(|| SemanticError::new("DLG child list disappeared"))?;
    let GffValue::List(links) = field.value_mut() else {
        return Err(SemanticError::new(format!(
            "DLG child field {child_label:?} must be a list"
        )));
    };
    let template = links.first();
    let link = make_link(struct_id, target_index, is_child, template)?;
    let insertion = index.unwrap_or(links.len()).min(links.len());
    links.insert(insertion, link);
    Ok(())
}

fn append_parent_edge(
    root: &mut GffRoot,
    parent: &DialogNodeView,
    target_table: DialogTable,
    target_index: usize,
    index: Option<usize>,
    struct_id: i32,
) -> Result<(), SemanticError> {
    match parent.kind {
        DialogNodeKind::Start => {
            if target_table != DialogTable::Entry {
                return Err(SemanticError::new("DLG start edges must target EntryList"));
            }
            let rows = root_list_mut(root, "StartingList")?;
            let template = rows.first();
            let link = make_link(struct_id, target_index, false, template)?;
            let insertion = index.unwrap_or(rows.len()).min(rows.len());
            rows.insert(insertion, link);
            Ok(())
        }
        DialogNodeKind::Entry => {
            if target_table != DialogTable::Reply {
                return Err(SemanticError::new(
                    "DLG Entry children must target ReplyList",
                ));
            }
            append_link(
                root,
                DialogTable::Entry,
                parent.index,
                target_index,
                false,
                index,
                struct_id,
            )
        }
        DialogNodeKind::Reply => {
            if target_table != DialogTable::Entry {
                return Err(SemanticError::new(
                    "DLG Reply children must target EntryList",
                ));
            }
            append_link(
                root,
                DialogTable::Reply,
                parent.index,
                target_index,
                false,
                index,
                struct_id,
            )
        }
        DialogNodeKind::Unknown => Err(SemanticError::new("DLG unknown nodes cannot own edges")),
    }
}

fn next_struct_id_in_root(root: &GffRoot) -> Result<i32, SemanticError> {
    let mut maximum = i32::MIN;
    max_struct_id(&root.root, &mut maximum);
    maximum
        .checked_add(1)
        .ok_or_else(|| SemanticError::new("DLG struct id space is exhausted"))
}

fn next_struct_id_after_branch(
    root: &GffRoot,
    branch: &DialogBranch,
) -> Result<i32, SemanticError> {
    let mut maximum = i32::MIN;
    max_struct_id(&root.root, &mut maximum);
    for node in &branch.nodes {
        max_struct_id(&node.raw, &mut maximum);
    }
    for edge in &branch.edges {
        max_struct_id(&edge.raw, &mut maximum);
    }
    maximum
        .checked_add(1)
        .ok_or_else(|| SemanticError::new("DLG struct id space is exhausted"))
}

fn max_struct_id(structure: &GffStruct, maximum: &mut i32) {
    *maximum = (*maximum).max(structure.id);
    for (_, field) in structure.fields() {
        match field.value() {
            GffValue::Struct(child) => max_struct_id(child, maximum),
            GffValue::List(entries) => {
                for entry in entries {
                    max_struct_id(entry, maximum);
                }
            }
            _ => {}
        }
    }
}

fn apply_root_table_diff(
    document: &mut DlgDocument,
    before: &GffRoot,
    after: &GffRoot,
    label: &str,
) -> Result<GffEditResult, SemanticError> {
    let mut edits = Vec::new();
    for known in ["StartingList", "EntryList", "ReplyList"] {
        let old = field_with_label(&before.root, known);
        let new = field_with_label(&after.root, known);
        let old_value = old.map(|(_, field)| field.value());
        let new_value = new.map(|(_, field)| field.value());
        if old_value == new_value {
            continue;
        }
        let authored_label = new
            .map(|(label, _)| label.clone())
            .or_else(|| old.map(|(label, _)| label.clone()))
            .unwrap_or_else(|| known.to_string());
        let path = GffPath::field(authored_label);
        if let Some(value) = new_value {
            edits.push(GffEdit::SetField {
                path,
                value: value.clone(),
            });
        } else {
            edits.push(GffEdit::RemoveField {
                path,
            });
        }
    }
    if edits.is_empty() {
        return Ok(GffEditResult {
            label:   label.to_string(),
            inverse: GffInverse::new(Vec::new()),
        });
    }
    let mut result = gff_result(document.0.document_mut().apply_edits(edits))?;
    result.label = label.to_string();
    Ok(result)
}

fn field_with_label<'a>(
    structure: &'a GffStruct,
    label: &str,
) -> Option<&'a (String, crate::gff::GffField)> {
    structure
        .fields()
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(label))
}

fn top_level_list<'a>(
    core: &'a StructuredProjection,
    label: &str,
) -> Option<&'a StructuredListView> {
    core.lists
        .iter()
        .find(|list| list.path.segments().len() == 1 && list.label.eq_ignore_ascii_case(label))
}

fn row_for_list<'a>(
    core: &'a StructuredProjection,
    path: &GffPath,
    index: usize,
) -> Option<&'a StructuredRowView> {
    core.lists
        .iter()
        .find(|list| list.path == *path)
        .and_then(|list| list.rows.get(index))
}

fn fields_for_path(core: &StructuredProjection, path: &GffPath) -> Vec<SemanticField> {
    let prefix = path.segments();
    core.fields
        .iter()
        .filter(|field| field.path.segments().starts_with(prefix))
        .cloned()
        .collect()
}

fn diagnostics_for_prefix(diagnostics: &[GffDiagnostic], path: &GffPath) -> Vec<GffDiagnostic> {
    let prefix = path.segments();
    diagnostics
        .iter()
        .filter(|diagnostic| {
            diagnostic
                .path
                .as_ref()
                .is_some_and(|diagnostic_path| diagnostic_path.segments().starts_with(prefix))
        })
        .cloned()
        .collect()
}

fn edge_id(row_id: &str) -> StableId {
    format!("dlg-edge:{row_id}")
}

fn edge_identity_key(
    source_id: &str,
    row: &GffStruct,
    occurrences: &mut BTreeMap<(StableId, i32), usize>,
) -> String {
    let key = (source_id.to_string(), row.id);
    let occurrence = occurrences.entry(key).or_default();
    let result = format!("{source_id}:struct-{}:{occurrence}", row.id);
    *occurrence = occurrence.saturating_add(1);
    result
}

fn missing_target_id(table: DialogTable, index: Option<usize>, edge_index: usize) -> StableId {
    format!(
        "dlg-missing-{}:{}",
        table.list_label(),
        index.map_or_else(|| format!("edge-{edge_index}"), |index| index.to_string())
    )
}

fn remap_table_indices<F>(
    root: &mut GffRoot,
    target_table: DialogTable,
    mut map: F,
) -> Result<(), SemanticError>
where
    F: FnMut(usize) -> Option<usize>,
{
    if target_table == DialogTable::Entry {
        remap_links_in_root_starting(root, &mut map)?;
    }
    for source_table in [DialogTable::Entry, DialogTable::Reply] {
        let Some(source_rows) = root_list_existing_mut(root, source_table.list_label())? else {
            continue;
        };
        for source in source_rows {
            let Some(child_label) = field_label(source, source_table.child_label()) else {
                continue;
            };
            let field = source
                .get_field_mut(&child_label)
                .ok_or_else(|| SemanticError::new("DLG child list disappeared during remap"))?;
            let GffValue::List(links) = field.value_mut() else {
                return Err(SemanticError::new(format!(
                    "DLG child field {child_label:?} must be a list, found {:?}",
                    field.kind()
                )));
            };
            if source_table.opposite() != target_table {
                continue;
            }
            let mut index = 0;
            while index < links.len() {
                let link = links
                    .get(index)
                    .ok_or_else(|| SemanticError::new("DLG child link index disappeared"))?;
                let Some(old_target) =
                    first_integer(link, &["Index"]).and_then(|value| usize::try_from(value).ok())
                else {
                    index += 1;
                    continue;
                };
                match map(old_target) {
                    Some(new_target) => {
                        let link = links.get_mut(index).ok_or_else(|| {
                            SemanticError::new("DLG child link index disappeared")
                        })?;
                        set_integer_field(
                            link,
                            "Index",
                            i64::try_from(new_target).map_err(|_error| {
                                SemanticError::new("DLG remapped index exceeds integer range")
                            })?,
                        )?;
                        index += 1;
                    }
                    None => {
                        links.remove(index);
                    }
                }
            }
        }
    }
    Ok(())
}

fn remap_links_in_root_starting<F>(root: &mut GffRoot, map: &mut F) -> Result<(), SemanticError>
where
    F: FnMut(usize) -> Option<usize>,
{
    let Some(rows) = root_list_existing_mut(root, "StartingList")? else {
        return Ok(());
    };
    let mut index = 0;
    while index < rows.len() {
        let row = rows
            .get(index)
            .ok_or_else(|| SemanticError::new("DLG starting link index disappeared"))?;
        let Some(old_target) =
            first_integer(row, &["Index"]).and_then(|value| usize::try_from(value).ok())
        else {
            index += 1;
            continue;
        };
        match map(old_target) {
            Some(new_target) => {
                let row = rows
                    .get_mut(index)
                    .ok_or_else(|| SemanticError::new("DLG starting link index disappeared"))?;
                set_integer_field(
                    row,
                    "Index",
                    i64::try_from(new_target).map_err(|_error| {
                        SemanticError::new("DLG remapped index exceeds integer range")
                    })?,
                )?;
                index += 1;
            }
            None => {
                rows.remove(index);
            }
        }
    }
    Ok(())
}

fn root_list_existing_mut<'a>(
    root: &'a mut GffRoot,
    label: &str,
) -> Result<Option<&'a mut Vec<GffStruct>>, SemanticError> {
    let Some(actual) = field_label(&root.root, label) else {
        return Ok(None);
    };
    let field = root
        .root
        .get_field_mut(&actual)
        .ok_or_else(|| SemanticError::new(format!("DLG field {actual:?} disappeared")))?;
    match field.value_mut() {
        GffValue::List(entries) => Ok(Some(entries)),
        value => Err(SemanticError::new(format!(
            "DLG field {actual:?} must be a list, found {:?}",
            value.kind()
        ))),
    }
}

fn raw_dialog_edges(root: &GffRoot) -> Vec<RawDialogEdge> {
    let mut edges = Vec::new();
    if let Some((_label, rows)) = list_field_with_label(&root.root, "StartingList") {
        for row in rows {
            edges.push(RawDialogEdge {
                kind:         DialogEdgeKind::Start,
                source:       None,
                target_table: DialogTable::Entry,
                target_index: first_integer(row, &["Index"])
                    .and_then(|value| usize::try_from(value).ok()),
            });
        }
    }
    for table in [DialogTable::Entry, DialogTable::Reply] {
        let Some((_table_label, rows)) = list_field_with_label(&root.root, table.list_label())
        else {
            continue;
        };
        for (row_index, row) in rows.iter().enumerate() {
            let source = DialogNodeKey {
                table,
                index: row_index,
            };
            let Some((_child_label, links)) = list_field_with_label(row, table.child_label())
            else {
                continue;
            };
            for link in links {
                edges.push(RawDialogEdge {
                    kind:         if first_integer(link, &["IsChild"])
                        .is_some_and(|value| value != 0)
                    {
                        DialogEdgeKind::Link
                    } else {
                        DialogEdgeKind::Canonical
                    },
                    source:       Some(source),
                    target_table: table.opposite(),
                    target_index: first_integer(link, &["Index"])
                        .and_then(|value| usize::try_from(value).ok()),
                });
            }
        }
    }
    edges
}

fn node_exists(root: &GffRoot, key: DialogNodeKey) -> bool {
    list_field(&root.root, key.table.list_label()).is_some_and(|rows| key.index < rows.len())
}

fn canonical_descendants(root: &GffRoot, root_key: DialogNodeKey) -> BTreeSet<DialogNodeKey> {
    if !node_exists(root, root_key) {
        return BTreeSet::new();
    }
    let edges = raw_dialog_edges(root);
    let mut result = BTreeSet::new();
    let mut queue = VecDeque::new();
    result.insert(root_key);
    queue.push_back(root_key);
    while let Some(source) = queue.pop_front() {
        for edge in edges
            .iter()
            .filter(|edge| edge.kind == DialogEdgeKind::Canonical && edge.source == Some(source))
        {
            let Some(index) = edge.target_index else {
                continue;
            };
            let target = DialogNodeKey {
                table: edge.target_table,
                index,
            };
            if node_exists(root, target) && result.insert(target) {
                queue.push_back(target);
            }
        }
    }
    result
}

fn remove_node_keys_and_remap(
    root: &mut GffRoot,
    keys: &BTreeSet<DialogNodeKey>,
) -> Result<(), SemanticError> {
    let entry_removed = keys
        .iter()
        .filter(|key| key.table == DialogTable::Entry)
        .map(|key| key.index)
        .collect::<BTreeSet<_>>();
    let reply_removed = keys
        .iter()
        .filter(|key| key.table == DialogTable::Reply)
        .map(|key| key.index)
        .collect::<BTreeSet<_>>();
    let entry_map = index_map(root_list_len(root, DialogTable::Entry), &entry_removed);
    let reply_map = index_map(root_list_len(root, DialogTable::Reply), &reply_removed);
    remap_table_indices(root, DialogTable::Entry, |index| {
        entry_map.get(index).copied().unwrap_or(Some(index))
    })?;
    remap_table_indices(root, DialogTable::Reply, |index| {
        reply_map.get(index).copied().unwrap_or(Some(index))
    })?;
    for table in [DialogTable::Entry, DialogTable::Reply] {
        let removed = if table == DialogTable::Entry {
            &entry_removed
        } else {
            &reply_removed
        };
        if removed.is_empty() {
            continue;
        }
        let (label, rows) = root_list_with_label(root, table.list_label())?;
        let rows = rows
            .into_iter()
            .enumerate()
            .filter_map(|(index, row)| (!removed.contains(&index)).then_some(row))
            .collect();
        set_root_list(root, &label, rows)?;
    }
    Ok(())
}

fn root_list_len(root: &GffRoot, table: DialogTable) -> usize {
    list_field(&root.root, table.list_label()).map_or(0, |rows| rows.len())
}

fn index_map(length: usize, removed: &BTreeSet<usize>) -> Vec<Option<usize>> {
    let mut next = 0usize;
    (0..length)
        .map(|index| {
            if removed.contains(&index) {
                None
            } else {
                let mapped = Some(next);
                next = next.saturating_add(1);
                mapped
            }
        })
        .collect()
}

fn graph_diagnostics(root: &GffRoot) -> Vec<GffDiagnostic> {
    let mut diagnostics = Vec::new();
    if let Some((label, rows)) = list_field_with_label(&root.root, "StartingList") {
        for (index, row) in rows.iter().enumerate() {
            let path = GffPath::field(label.clone()).push_list_index(index);
            let Some(value) = first_integer(row, &["Index"]) else {
                diagnostics.push(
                    GffDiagnostic::warning(
                        "dlg.start.missing-index",
                        "DLG start edge has no integer Index; the authored row was preserved",
                    )
                    .at_path(path.push_field("Index")),
                );
                continue;
            };
            if value < 0
                || usize::try_from(value).map_or(true, |target| {
                    root_list_len(root, DialogTable::Entry) <= target
                })
            {
                let index_label = field_label(row, "Index").unwrap_or_else(|| "Index".to_string());
                diagnostics.push(
                    GffDiagnostic::warning(
                        "dlg.start.invalid-index",
                        format!("DLG start edge Index {value} does not refer to an EntryList row"),
                    )
                    .at_path(path.push_field(index_label)),
                );
            }
        }
    } else if field_with_label(&root.root, "StartingList").is_some() {
        diagnostics.push(
            GffDiagnostic::error(
                "dlg.start.list-type",
                "DLG StartingList must be a GFF list; the authored value was preserved",
            )
            .at_path(GffPath::field("StartingList")),
        );
    }
    for table in [DialogTable::Entry, DialogTable::Reply] {
        let Some((table_label, rows)) = list_field_with_label(&root.root, table.list_label())
        else {
            if field_with_label(&root.root, table.list_label()).is_some() {
                diagnostics.push(
                    GffDiagnostic::error(
                        "dlg.node.list-type",
                        format!("DLG {} must be a GFF list", table.list_label()),
                    )
                    .at_path(GffPath::field(table.list_label())),
                );
            }
            continue;
        };
        for (row_index, row) in rows.iter().enumerate() {
            let row_path = GffPath::field(table_label.clone()).push_list_index(row_index);
            let Some((child_label, links)) = list_field_with_label(row, table.child_label()) else {
                if field_with_label(row, table.child_label()).is_some() {
                    diagnostics.push(
                        GffDiagnostic::error(
                            "dlg.edge.list-type",
                            format!("DLG {} must be a GFF list", table.child_label()),
                        )
                        .at_path(row_path.clone().push_field(table.child_label())),
                    );
                }
                continue;
            };
            for (link_index, link) in links.iter().enumerate() {
                let link_path = row_path
                    .clone()
                    .push_field(child_label.clone())
                    .push_list_index(link_index);
                let Some(target) = first_integer(link, &["Index"]) else {
                    diagnostics.push(
                        GffDiagnostic::warning(
                            "dlg.edge.missing-index",
                            "DLG edge has no integer Index; the authored row was preserved",
                        )
                        .at_path(link_path.clone().push_field("Index")),
                    );
                    continue;
                };
                if target < 0
                    || usize::try_from(target).map_or(true, |target| {
                        root_list_len(root, table.opposite()) <= target
                    })
                {
                    let index_label =
                        field_label(link, "Index").unwrap_or_else(|| "Index".to_string());
                    diagnostics.push(
                        GffDiagnostic::warning(
                            "dlg.edge.invalid-index",
                            format!(
                                "DLG {} edge Index {target} does not refer to a {} row",
                                table.child_label(),
                                table.opposite().list_label()
                            ),
                        )
                        .at_path(link_path.push_field(index_label)),
                    );
                }
                if field_with_label(link, "IsChild")
                    .is_some_and(|(_, field)| integer_value(field.value()).is_none())
                {
                    let is_child_label =
                        field_label(link, "IsChild").unwrap_or_else(|| "IsChild".to_string());
                    diagnostics.push(
                        GffDiagnostic::warning(
                            "dlg.edge.invalid-is-child",
                            "DLG edge IsChild is not an integer; the authored value was preserved",
                        )
                        .at_path(
                            GffPath::field(table_label.clone())
                                .push_list_index(row_index)
                                .push_field(child_label.clone())
                                .push_list_index(link_index)
                                .push_field(is_child_label),
                        ),
                    );
                }
            }
        }
    }
    diagnostics
}

fn capture_branch(
    projection: &DlgProjection,
    source_id: &str,
) -> Result<DialogBranch, SemanticError> {
    let source = projection
        .nodes
        .iter()
        .find(|node| node.id == source_id)
        .ok_or_else(|| SemanticError::new(format!("DLG node {source_id:?} was not found")))?;
    if table_for_kind(source.kind).is_none() {
        return Err(SemanticError::new(
            "DLG branches must start at an Entry or Reply",
        ));
    }
    let mut ids = BTreeSet::new();
    let mut queue = VecDeque::new();
    ids.insert(source.id.clone());
    queue.push_back(source.id.clone());
    while let Some(current) = queue.pop_front() {
        for edge in projection
            .edges
            .iter()
            .filter(|edge| edge.source == current && edge.kind == DialogEdgeKind::Canonical)
        {
            if projection.nodes.iter().any(|node| node.id == edge.target)
                && ids.insert(edge.target.clone())
            {
                queue.push_back(edge.target.clone());
            }
        }
    }
    let nodes = projection
        .nodes
        .iter()
        .filter(|node| ids.contains(&node.id) && table_for_kind(node.kind).is_some())
        .map(|node| DialogBranchNode {
            id:   node.id.clone(),
            kind: node.kind,
            raw:  node.raw.clone(),
        })
        .collect::<Vec<_>>();
    let edges = projection
        .edges
        .iter()
        .filter(|edge| {
            matches!(edge.kind, DialogEdgeKind::Canonical | DialogEdgeKind::Link)
                && ids.contains(&edge.source)
                && ids.contains(&edge.target)
        })
        .map(|edge| DialogBranchEdge {
            id:     edge.id.clone(),
            source: edge.source.clone(),
            target: edge.target.clone(),
            kind:   edge.kind,
            raw:    edge.raw.clone(),
        })
        .collect::<Vec<_>>();
    Ok(DialogBranch {
        root_id: source.id.clone(),
        nodes,
        edges,
    })
}

fn validate_branch(branch: &DialogBranch) -> Result<(), SemanticError> {
    let mut nodes = BTreeMap::<&str, DialogNodeKind>::new();
    for node in &branch.nodes {
        if table_for_kind(node.kind).is_none() {
            return Err(SemanticError::new(
                "DLG branch contains a non-authored node",
            ));
        }
        if nodes.insert(node.id.as_str(), node.kind).is_some() {
            return Err(SemanticError::new(format!(
                "DLG branch contains duplicate node id {:?}",
                node.id
            )));
        }
    }
    if !nodes.contains_key(branch.root_id.as_str()) {
        return Err(SemanticError::new("DLG branch root is missing"));
    }
    let mut edge_ids = BTreeSet::new();
    for edge in &branch.edges {
        if edge.kind == DialogEdgeKind::Start {
            return Err(SemanticError::new("DLG branch cannot contain start edges"));
        }
        if !edge_ids.insert(edge.id.clone()) {
            return Err(SemanticError::new(format!(
                "DLG branch contains duplicate edge id {:?}",
                edge.id
            )));
        }
        let source = nodes.get(edge.source.as_str()).ok_or_else(|| {
            SemanticError::new(format!(
                "DLG branch edge source {:?} is missing",
                edge.source
            ))
        })?;
        let target = nodes.get(edge.target.as_str()).ok_or_else(|| {
            SemanticError::new(format!(
                "DLG branch edge target {:?} is missing",
                edge.target
            ))
        })?;
        let source_table = table_for_kind(*source)
            .ok_or_else(|| SemanticError::new("DLG branch edge source kind is not authored"))?;
        let target_table = table_for_kind(*target)
            .ok_or_else(|| SemanticError::new("DLG branch edge target kind is not authored"))?;
        if source_table.opposite() != target_table {
            return Err(SemanticError::new(format!(
                "DLG branch edge {:?} connects incompatible node kinds",
                edge.id
            )));
        }
        if !matches!(edge.kind, DialogEdgeKind::Canonical | DialogEdgeKind::Link) {
            return Err(SemanticError::new(format!(
                "DLG branch edge {:?} has unsupported kind {:?}",
                edge.id, edge.kind
            )));
        }
    }
    Ok(())
}

fn list_len(root: &GffRoot, path: &GffPath) -> usize {
    crate::gff::semantic::field_at(root, path)
        .and_then(|field| match field.value() {
            GffValue::List(entries) => Some(entries.len()),
            _ => None,
        })
        .unwrap_or_default()
}

fn list_field<'a>(structure: &'a GffStruct, label: &str) -> Option<&'a [GffStruct]> {
    structure
        .fields()
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(label))
        .and_then(|(_, field)| match field.value() {
            GffValue::List(entries) => Some(entries.as_slice()),
            _ => None,
        })
}

/// Convenience constructor for a neutral DLG.
pub fn new_dlg(encoding: GffSourceEncoding) -> Result<DlgDocument, SemanticError> {
    DlgDocument::new(encoding, NwnTextContext::english())
}
