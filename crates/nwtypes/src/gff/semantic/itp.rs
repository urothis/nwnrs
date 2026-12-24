//! Native semantics for palette (`ITP `) GFF resources.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
};

use crate::{
    encoding::NwnTextContext,
    gff::{
        GffDiagnostic, GffDocument, GffEdit, GffEditResult, GffFieldKind, GffInverse, GffPath,
        GffPathSegment, GffResourceResolver, GffRoot, GffSourceEncoding, GffStruct, GffValue,
        semantic::{
            LocalizedString, SemanticError, SemanticField, SemanticGffDocument,
            SemanticResourceReference, StableId, StructuredConstructorRequest, StructuredDocument,
            StructuredEdit, StructuredKind, StructuredProjection, first_integer, first_localized,
            first_text, gff_result, struct_fingerprint,
        },
    },
    localization::BAD_STRREF,
};

/// Canonical ITP GFF file type.
pub const ITP_FILE_TYPE: &str = "ITP ";
/// NWN resource-table id for palettes.
pub const ITP_RESOURCE_TYPE: u16 = 2030;

/// Alias for older editor clients.
pub type ItpSourceEncoding = GffSourceEncoding;

/// A palette dialect inferred from authored top-level fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PaletteDialect {
    /// Main toolset palette tree.
    Main,
    /// Creature palette.
    Creature,
    /// Door palette.
    Door,
    /// Placeable palette.
    Placeable,
    /// Encounter palette.
    Encounter,
    /// Store palette.
    Store,
    /// Unknown/custom palette layout.
    Unknown,
}

/// Native template kinds accepted by the palette hierarchy editor.
///
/// The kind is format-local rather than a free-form string. A caller that
/// receives a wire-level `kind` should convert it with
/// [`PaletteNodeKind::parse`] before constructing an [`ItpEdit`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PaletteNodeKind {
    /// A container that may own a child `LIST`.
    Branch,
    /// A category that may own a child `LIST`.
    Category,
    /// A resource leaf that cannot own children.
    Resource,
}

impl PaletteNodeKind {
    /// Parses the stable renderer vocabulary and a few historical aliases.
    pub fn parse(value: &str) -> Result<Self, SemanticError> {
        match value.trim().to_ascii_lowercase().as_str() {
            "branch" | "folder" | "main" => Ok(Self::Branch),
            "category" | "cat" => Ok(Self::Category),
            "resource" | "leaf" | "blueprint" | "item" => Ok(Self::Resource),
            _ => Err(SemanticError::new(format!(
                "unsupported ITP node template kind {value:?}"
            ))),
        }
    }

    /// Returns the canonical renderer vocabulary.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Branch => "branch",
            Self::Category => "category",
            Self::Resource => "resource",
        }
    }

    /// Checks whether this kind may own a child list.
    #[must_use]
    pub const fn is_container(self) -> bool {
        !matches!(self, Self::Resource)
    }
}

/// Recursively projected palette node.
#[derive(Debug, Clone, PartialEq)]
pub struct PaletteNodeView {
    /// Stable ID within this document.
    pub id:            StableId,
    /// Authored list index.
    pub index:         usize,
    /// GFF struct ID.
    pub struct_id:     i32,
    /// Exact path to the containing list.
    pub list_path:     GffPath,
    /// Exact path to this row's structure.
    pub path:          GffPath,
    /// Nesting depth.
    pub depth:         usize,
    /// Parent identity when known.
    pub parent_id:     Option<StableId>,
    /// Display/localized name.
    pub name:          Option<LocalizedString>,
    /// Authored non-localized name used by palette dialects which store NAME
    /// as a CExoString.
    pub name_text:     Option<String>,
    /// Numeric talk-table reference.
    pub str_ref:       Option<i64>,
    /// Blueprint resource reference.
    pub res_ref:       Option<String>,
    /// Category identifier.
    pub category_id:   Option<i64>,
    /// Numeric node type.
    pub node_type:     Option<i64>,
    /// Resource type identifier.
    pub res_type:      Option<i64>,
    /// Authored challenge rating.
    pub cr:            Option<f64>,
    /// Authored faction label/reference.
    pub faction:       Option<String>,
    /// Native presentation kind inferred from the authored fields.
    pub kind:          PaletteNodeKind,
    /// Child semantic identities in authored order.
    pub children:      Vec<StableId>,
    /// Number of siblings in the owning list.
    pub sibling_count: usize,
    /// Complete fields.
    pub fields:        Vec<SemanticField>,
    /// Exact row.
    pub raw:           GffStruct,
}

/// Complete native palette projection.
#[derive(Debug, Clone, PartialEq)]
pub struct ItpProjection {
    /// Generic recursive projection.
    pub core:        StructuredProjection,
    /// Inferred dialect.
    pub dialect:     PaletteDialect,
    /// Ordered flattened nodes.
    pub nodes:       Vec<PaletteNodeView>,
    /// All fields.
    pub fields:      Vec<SemanticField>,
    /// Diagnostics.
    pub diagnostics: Vec<GffDiagnostic>,
    /// Exact root.
    pub root:        GffRoot,
}

/// ITP edit operations.
#[derive(Debug, Clone, PartialEq)]
pub enum ItpEdit {
    /// Generic field/list edit.
    Generic(StructuredEdit),
    /// Set one palette node field by its stable semantic identity.
    SetNodeFieldById {
        /// Opaque document-local node identity.
        node_id: StableId,
        /// Authored field label.
        label:   String,
        /// Replacement value. Existing fields must retain their kind.
        value:   GffValue,
    },
    /// Insert a palette node by its destination parent identity.
    AddNodeById {
        /// Destination parent, or `None` for the root `MAIN` list.
        parent_id: Option<StableId>,
        /// Optional destination sibling position.
        index:     Option<usize>,
        /// Dialect-aware node template kind.
        kind:      PaletteNodeKind,
        /// Complete node supplied by the caller. `None` requests a native
        /// dialect-aware template.
        node:      Option<GffStruct>,
    },
    /// Remove a palette node and its nested child lists by identity.
    RemoveNodeById {
        /// Opaque document-local node identity.
        node_id: StableId,
    },
    /// Duplicate a palette node under a destination parent by identity.
    DuplicateNodeById {
        /// Existing source node identity.
        node_id:   StableId,
        /// Destination parent, or `None` for the root `MAIN` list.
        parent_id: Option<StableId>,
        /// Optional destination sibling position.
        index:     Option<usize>,
    },
    /// Move a palette node to a destination parent/list position by identity.
    MoveNodeById {
        /// Existing source node identity.
        node_id:   StableId,
        /// Destination parent, or `None` for the root `MAIN` list.
        parent_id: Option<StableId>,
        /// Destination sibling position after removal.
        index:     usize,
    },
    /// Set one palette node field.
    SetNodeField {
        /// Node list path.
        list_path: GffPath,
        /// Node index.
        index:     usize,
        /// Field label.
        label:     String,
        /// Native value.
        value:     GffValue,
    },
    /// Insert a palette node.
    AddNode {
        /// Node list path.
        list_path: GffPath,
        /// Insertion index.
        index:     Option<usize>,
        /// Native node.
        node:      GffStruct,
    },
    /// Remove a node.
    RemoveNode {
        /// Node list path.
        list_path: GffPath,
        /// Node index.
        index:     usize,
    },
    /// Duplicate a node.
    DuplicateNode {
        /// Node list path.
        list_path:   GffPath,
        /// Source index.
        index:       usize,
        /// Destination index.
        destination: Option<usize>,
    },
    /// Reorder a node list.
    MoveNode {
        /// Node list path.
        list_path: GffPath,
        /// Source index.
        from:      usize,
        /// Destination after removal.
        to:        usize,
    },
    /// Low-level GFF edit.
    Raw(GffEdit),
}

#[derive(Debug, Clone)]
struct ItpIdentitySlot {
    struct_id:   i32,
    fingerprint: String,
    path:        GffPath,
    id:          StableId,
    active:      bool,
}

#[derive(Debug, Clone, Default)]
struct ItpIdentityStore {
    next:  u64,
    slots: Vec<ItpIdentitySlot>,
}

impl ItpIdentityStore {
    fn clear(&mut self) {
        self.next = 0;
        self.slots.clear();
    }

    fn assign(
        &mut self,
        path: GffPath,
        struct_id: i32,
        fingerprint: String,
        used: &mut HashSet<usize>,
    ) -> StableId {
        let found = self
            .slots
            .iter()
            .enumerate()
            .filter(|(index, slot)| !used.contains(index) && !slot.active)
            .find(|(_, slot)| {
                slot.path == path && slot.struct_id == struct_id && slot.fingerprint == fingerprint
            })
            .map(|(index, _)| index)
            .or_else(|| {
                self.slots
                    .iter()
                    .enumerate()
                    .filter(|(index, slot)| !used.contains(index) && !slot.active)
                    .find(|(_, slot)| {
                        slot.struct_id == struct_id && slot.fingerprint == fingerprint
                    })
                    .map(|(index, _)| index)
            })
            .or_else(|| {
                self.slots
                    .iter()
                    .enumerate()
                    .filter(|(index, slot)| !used.contains(index) && !slot.active)
                    .find(|(_, slot)| slot.struct_id == struct_id)
                    .map(|(index, _)| index)
            })
            .or_else(|| {
                self.slots
                    .iter()
                    .enumerate()
                    .filter(|(index, slot)| !used.contains(index) && !slot.active)
                    .find(|(_, slot)| slot.fingerprint == fingerprint)
                    .map(|(index, _)| index)
            });
        if let Some(index) = found {
            used.insert(index);
            if let Some(slot) = self.slots.get_mut(index) {
                slot.struct_id = struct_id;
                slot.fingerprint = fingerprint;
                slot.path = path;
                slot.active = true;
                return slot.id.clone();
            }
        }
        self.next = self.next.saturating_add(1);
        let id = format!("itp:{:016x}", self.next);
        self.slots.push(ItpIdentitySlot {
            struct_id,
            fingerprint,
            path,
            id: id.clone(),
            active: true,
        });
        id
    }

    fn begin_projection(&mut self) {
        for slot in &mut self.slots {
            slot.active = false;
        }
    }
}

#[derive(Debug, Clone)]
struct ItpNodeLocation {
    list_path: GffPath,
    path:      GffPath,
    index:     usize,
    kind:      PaletteNodeKind,
}

/// Source-aware native ITP document.
#[derive(Debug, Clone)]
pub struct ItpDocument(StructuredDocument, RefCell<ItpIdentityStore>);

impl ItpDocument {
    /// Parses binary or JSON bytes.
    pub fn from_bytes(
        bytes: impl AsRef<[u8]>,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        StructuredDocument::from_bytes(StructuredKind::Itp, bytes, context)
            .map(|document| Self(document, RefCell::new(ItpIdentityStore::default())))
    }

    /// Parses ITP bytes while asserting the source encoding supplied by the
    /// package/editor boundary.
    pub fn from_bytes_with_context(
        bytes: impl AsRef<[u8]>,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        let document = Self::from_bytes(bytes, context)?;
        if document.encoding() != encoding {
            return Err(SemanticError::new(format!(
                "ITP source encoding is {}, expected {}",
                document.encoding(),
                encoding
            )));
        }
        Ok(document)
    }

    /// Creates a document around a root.
    pub fn from_root(
        root: GffRoot,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        StructuredDocument::from_root(StructuredKind::Itp, root, encoding, context)
            .map(|document| Self(document, RefCell::new(ItpIdentityStore::default())))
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

    /// Creates an empty MAIN palette.
    pub fn new(
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        StructuredDocument::new(StructuredKind::Itp, encoding, context)
            .map(|document| Self(document, RefCell::new(ItpIdentityStore::default())))
    }

    /// Creates from a typed constructor request.
    pub fn from_constructor_request(
        encoding: GffSourceEncoding,
        request: StructuredConstructorRequest,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        StructuredDocument::from_constructor_request(
            StructuredKind::Itp,
            encoding,
            request,
            context,
        )
        .map(|document| Self(document, RefCell::new(ItpIdentityStore::default())))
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

    /// Validates only the non-negotiable ITP file type.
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
        self.0.revert()?;
        self.1.borrow_mut().clear();
        Ok(())
    }

    /// Replaces root after Advanced GFF edits.
    pub fn replace_root(&mut self, root: GffRoot) -> Result<(), SemanticError> {
        self.0.replace_root(root)?;
        self.1.borrow_mut().clear();
        Ok(())
    }

    /// Applies typed palette edit.
    pub fn apply_edit(&mut self, edit: ItpEdit) -> Result<GffEditResult, SemanticError> {
        match edit {
            ItpEdit::Generic(edit) => self.0.apply_edit(edit),
            ItpEdit::Raw(edit) => gff_result(self.0.document_mut().apply_edit(edit)),
            ItpEdit::SetNodeFieldById {
                node_id,
                label,
                value,
            } => self.apply_set_node_field_by_id(&node_id, label, value),
            ItpEdit::AddNodeById {
                parent_id,
                index,
                kind,
                node,
            } => self.apply_add_node_by_id(parent_id.as_deref(), index, kind, node),
            ItpEdit::RemoveNodeById {
                node_id,
            } => self.apply_remove_node_by_id(&node_id),
            ItpEdit::DuplicateNodeById {
                node_id,
                parent_id,
                index,
            } => self.apply_duplicate_node_by_id(&node_id, parent_id.as_deref(), index),
            ItpEdit::MoveNodeById {
                node_id,
                parent_id,
                index,
            } => self.apply_move_node_by_id(&node_id, parent_id.as_deref(), index),
            ItpEdit::SetNodeField {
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
            ItpEdit::AddNode {
                list_path,
                index,
                node,
            } => self.0.apply_edit(StructuredEdit::InsertListEntry {
                path:  list_path,
                index: index.unwrap_or(usize::MAX),
                entry: node,
            }),
            ItpEdit::RemoveNode {
                list_path,
                index,
            } => self.0.apply_edit(StructuredEdit::RemoveListEntry {
                path: list_path,
                index,
            }),
            ItpEdit::DuplicateNode {
                list_path,
                index,
                destination,
            } => self.0.apply_edit(StructuredEdit::DuplicateListEntry {
                path: list_path,
                index,
                destination,
            }),
            ItpEdit::MoveNode {
                list_path,
                from,
                to,
            } => self.0.apply_edit(StructuredEdit::MoveListEntry {
                path: list_path,
                from,
                to,
            }),
        }
    }

    fn apply_set_node_field_by_id(
        &mut self,
        node_id: &str,
        label: String,
        value: GffValue,
    ) -> Result<GffEditResult, SemanticError> {
        let location = self.node_location(node_id)?;
        if location.kind == PaletteNodeKind::Resource && value.kind() == GffFieldKind::List {
            return Err(SemanticError::new(format!(
                "ITP resource leaf {node_id:?} cannot receive a child LIST"
            )));
        }
        let authored_label = self
            .projection()
            .nodes
            .iter()
            .find(|node| node.id == node_id)
            .and_then(|node| {
                node.raw
                    .fields()
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case(&label))
                    .map(|(name, _)| name.clone())
            })
            .unwrap_or(label);
        let path = location.path.push_field(authored_label);
        if let Some(existing) = crate::gff::semantic::field_at(self.root(), &path)
            && existing.kind() != value.kind()
        {
            return Err(SemanticError::new(format!(
                "ITP field at {path} is {:?}; replacement is {:?}",
                existing.kind(),
                value.kind()
            )));
        }
        self.0.apply_edit(StructuredEdit::SetFieldAt {
            path,
            value,
        })
    }

    fn apply_add_node_by_id(
        &mut self,
        parent_id: Option<&str>,
        index: Option<usize>,
        kind: PaletteNodeKind,
        node: Option<GffStruct>,
    ) -> Result<GffEditResult, SemanticError> {
        let projection = self.projection();
        let destination = self.destination(parent_id, &projection)?;
        let mut edits = Vec::new();
        if destination.create_list {
            edits.push(GffEdit::SetField {
                path:  destination.list_path.clone(),
                value: GffValue::List(Vec::new()),
            });
        }
        let node = match node {
            Some(node) => node,
            None => self.node_template(kind, &projection)?,
        };
        validate_node_shape(kind, &node)?;
        edits.push(GffEdit::InsertListEntry {
            path:  destination.list_path,
            index: index.unwrap_or(usize::MAX),
            entry: node,
        });
        gff_result(self.0.document_mut().apply_edits(edits))
    }

    fn apply_remove_node_by_id(&mut self, node_id: &str) -> Result<GffEditResult, SemanticError> {
        let location = self.node_location(node_id)?;
        gff_result(self.0.document_mut().apply_edit(GffEdit::RemoveListEntry {
            path:  location.list_path,
            index: location.index,
        }))
    }

    fn apply_duplicate_node_by_id(
        &mut self,
        node_id: &str,
        parent_id: Option<&str>,
        index: Option<usize>,
    ) -> Result<GffEditResult, SemanticError> {
        let projection = self.projection();
        let source = projection
            .nodes
            .iter()
            .find(|node| node.id == node_id)
            .ok_or_else(|| SemanticError::new(format!("ITP node {node_id:?} was not found")))?;
        let destination = self.destination(parent_id, &projection)?;
        let mut entry = source.raw.clone();
        entry.id = next_struct_id(self.root())?;
        validate_node_shape(source.kind, &entry)?;
        let mut edits = Vec::new();
        if destination.create_list {
            edits.push(GffEdit::SetField {
                path:  destination.list_path.clone(),
                value: GffValue::List(Vec::new()),
            });
        }
        let destination_index = index.or_else(|| {
            (destination.list_path == source.list_path).then_some(source.index.saturating_add(1))
        });
        edits.push(GffEdit::InsertListEntry {
            path: destination.list_path,
            index: destination_index.unwrap_or(usize::MAX),
            entry,
        });
        gff_result(self.0.document_mut().apply_edits(edits))
    }

    fn apply_move_node_by_id(
        &mut self,
        node_id: &str,
        parent_id: Option<&str>,
        index: usize,
    ) -> Result<GffEditResult, SemanticError> {
        let projection = self.projection();
        let source = projection
            .nodes
            .iter()
            .find(|node| node.id == node_id)
            .ok_or_else(|| SemanticError::new(format!("ITP node {node_id:?} was not found")))?;
        let destination = self.destination(parent_id, &projection)?;
        if let Some(parent) = parent_id
            && let Some(parent_node) = projection.nodes.iter().find(|node| node.id == parent)
            && (parent_node.path == source.path || is_path_prefix(&source.path, &parent_node.path))
        {
            return Err(SemanticError::new(format!(
                "cannot move ITP node {node_id:?} below its own descendant {parent:?}"
            )));
        }
        if destination.list_path == source.list_path && !destination.create_list {
            return gff_result(self.0.document_mut().apply_edit(GffEdit::MoveListEntry {
                path: source.list_path.clone(),
                from: source.index,
                to:   index,
            }));
        }
        let source_entry = source.raw.clone();
        let destination_path =
            path_after_remove(&destination.list_path, &source.list_path, source.index)?;
        let mut edits = Vec::new();
        edits.push(GffEdit::RemoveListEntry {
            path:  source.list_path.clone(),
            index: source.index,
        });
        if destination.create_list {
            edits.push(GffEdit::SetField {
                path:  destination_path.clone(),
                value: GffValue::List(Vec::new()),
            });
        }
        edits.push(GffEdit::InsertListEntry {
            path: destination_path,
            index,
            entry: source_entry,
        });
        gff_result(self.0.document_mut().apply_edits(edits))
    }

    fn node_location(&self, node_id: &str) -> Result<ItpNodeLocation, SemanticError> {
        self.projection()
            .nodes
            .into_iter()
            .find(|node| node.id == node_id)
            .map(|node| ItpNodeLocation {
                list_path: node.list_path,
                path:      node.path,
                index:     node.index,
                kind:      node.kind,
            })
            .ok_or_else(|| SemanticError::new(format!("ITP node {node_id:?} was not found")))
    }

    fn destination(
        &self,
        parent_id: Option<&str>,
        projection: &ItpProjection,
    ) -> Result<ItpDestination, SemanticError> {
        let Some(parent_id) = parent_id else {
            let path = projection
                .core
                .lists
                .iter()
                .find(|list| {
                    list.path.segments().len() == 1
                        && matches!(list.path.segments().first(), Some(GffPathSegment::Field(label))
                            if label.eq_ignore_ascii_case("MAIN") || label.eq_ignore_ascii_case("MAINLIST"))
                })
                .map(|list| list.path.clone())
                .ok_or_else(|| SemanticError::new("ITP root MAIN list is missing"))?;
            return Ok(ItpDestination {
                list_path:   path,
                create_list: false,
            });
        };
        let parent = projection
            .nodes
            .iter()
            .find(|node| node.id == parent_id)
            .ok_or_else(|| {
                SemanticError::new(format!("ITP parent node {parent_id:?} was not found"))
            })?;
        if !parent.kind.is_container() {
            return Err(SemanticError::new(format!(
                "ITP resource leaf {parent_id:?} cannot own children"
            )));
        }
        let path = parent
            .raw
            .fields()
            .iter()
            .find(|(label, field)| {
                matches!(field.value(), GffValue::List(_)) && label.eq_ignore_ascii_case("LIST")
            })
            .map(|(label, _)| parent.path.clone().push_field(label.clone()));
        if path.is_none()
            && parent.raw.fields().iter().any(|(label, field)| {
                label.eq_ignore_ascii_case("LIST") && !matches!(field.value(), GffValue::List(_))
            })
        {
            return Err(SemanticError::new(format!(
                "ITP parent {parent_id:?} has a non-list LIST field"
            )));
        }
        let create_list = path.is_none();
        Ok(ItpDestination {
            list_path: path.unwrap_or_else(|| parent.path.clone().push_field("LIST")),
            create_list,
        })
    }

    fn node_template(
        &self,
        kind: PaletteNodeKind,
        projection: &ItpProjection,
    ) -> Result<GffStruct, SemanticError> {
        let id = next_struct_id(self.root())?;
        let exemplar = projection.nodes.iter().find(|node| node.kind == kind);
        let mut node = exemplar
            .map(|node| node.raw.clone())
            .unwrap_or_else(|| GffStruct::new(id));
        node.id = id;
        if exemplar.is_some() {
            reset_template_fields(&mut node, kind);
            if kind.is_container()
                && !node.fields().iter().any(|(label, field)| {
                    label.eq_ignore_ascii_case("LIST") && matches!(field.value(), GffValue::List(_))
                })
            {
                node.put_value("LIST", GffValue::List(Vec::new()))?;
            }
        } else {
            add_canonical_template_fields(&mut node, kind, projection.dialect)?;
        }
        Ok(node)
    }

    /// Applies native inverse.
    pub fn apply_inverse(&mut self, inverse: &GffInverse) -> Result<GffEditResult, SemanticError> {
        self.0.apply_inverse(inverse)
    }

    /// Projects palette tree rows.
    #[must_use]
    pub fn projection(&self) -> ItpProjection {
        let mut core = self.0.projection();
        let dialect = detect_dialect(self.root());
        let palette_lists = core
            .lists
            .iter()
            .filter(|list| is_palette_list(list.label.as_str()))
            .map(|list| list.path.clone())
            .collect::<HashSet<_>>();
        let mut id_by_path = HashMap::new();
        {
            let mut identities = self.1.borrow_mut();
            identities.begin_projection();
            let mut used = HashSet::new();
            for list in &core.lists {
                if !palette_lists.contains(&list.path) {
                    continue;
                }
                for row in &list.rows {
                    let id = identities.assign(
                        row.path.clone(),
                        row.struct_id,
                        struct_fingerprint(&row.raw),
                        &mut used,
                    );
                    id_by_path.insert(row.path.clone(), id);
                }
            }
        }
        for list in &mut core.lists {
            if !palette_lists.contains(&list.path) {
                continue;
            }
            for row in &mut list.rows {
                if let Some(id) = id_by_path.get(&row.path) {
                    row.id = id.clone();
                }
            }
        }
        let row_records = core
            .lists
            .iter()
            .filter(|list| palette_lists.contains(&list.path))
            .flat_map(|list| {
                list.rows.iter().map(|row| {
                    (
                        row.path.clone(),
                        row.list_path.clone(),
                        row.index,
                        row.id.clone(),
                        row.raw.clone(),
                    )
                })
            })
            .collect::<Vec<_>>();
        let parents = row_records
            .iter()
            .map(|(path, list_path, _, _, _)| {
                row_records
                    .iter()
                    .filter(|(candidate_path, _, _, _, _)| {
                        candidate_path != path && is_path_prefix(candidate_path, list_path)
                    })
                    .max_by_key(|(candidate_path, _, _, _, _)| candidate_path.segments().len())
                    .map(|(_, _, _, id, _)| id.clone())
            })
            .collect::<Vec<_>>();
        let mut children_by_parent = HashMap::<StableId, Vec<StableId>>::new();
        for (record, parent) in row_records.iter().zip(parents.iter()) {
            if let Some(parent) = parent {
                children_by_parent
                    .entry(parent.clone())
                    .or_default()
                    .push(record.3.clone());
            }
        }
        let nodes = row_records
            .into_iter()
            .zip(parents)
            .map(|((path, list_path, index, id, raw), parent_id)| {
                let kind = classify_node(&raw);
                let depth = path
                    .segments()
                    .iter()
                    .filter(|segment| matches!(segment, GffPathSegment::ListIndex(_)))
                    .count()
                    .saturating_sub(1);
                let children = children_by_parent.get(&id).cloned().unwrap_or_default();
                let sibling_count = core
                    .lists
                    .iter()
                    .find(|list| list.path == list_path)
                    .map(|list| list.rows.len())
                    .unwrap_or(1);
                let fields = core
                    .lists
                    .iter()
                    .flat_map(|list| list.rows.iter())
                    .find(|row| row.path == path)
                    .map(|row| row.fields.clone())
                    .unwrap_or_default();
                PaletteNodeView {
                    id,
                    index,
                    struct_id: raw.id,
                    list_path,
                    path,
                    depth,
                    parent_id,
                    name: first_localized(&raw, &["Name", "LocalizedName"]),
                    name_text: first_text(&raw, &["Name", "LocalizedName"]).map(ToOwned::to_owned),
                    str_ref: first_integer(&raw, &["STRREF", "DELETE_ME_STRREF"]),
                    res_ref: first_text(&raw, &["ResRef", "Resource", "TemplateResRef"])
                        .map(ToOwned::to_owned),
                    category_id: first_integer(&raw, &["ID", "CategoryID"]),
                    node_type: first_integer(&raw, &["TYPE", "NodeType"]),
                    res_type: first_integer(&raw, &["RESTYPE", "ResourceType"]),
                    cr: first_number(&raw, &["CR", "ChallengeRating"]),
                    faction: first_text(&raw, &["FACTION", "Faction"]).map(ToOwned::to_owned),
                    kind,
                    children,
                    sibling_count,
                    fields,
                    raw,
                }
            })
            .collect();
        let diagnostics = self.diagnostics();
        ItpProjection {
            fields: core.fields.clone(),
            root: core.root.clone(),
            core,
            dialect,
            nodes,
            diagnostics,
        }
    }

    /// Returns non-blocking diagnostics.
    #[must_use]
    pub fn diagnostics(&self) -> Vec<GffDiagnostic> {
        self.0.diagnostics()
    }

    /// Returns the authored, observed-dialect, or canonical kind of a node
    /// field selected by stable identity.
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
            .ok_or_else(|| SemanticError::new(format!("ITP node {node_id:?} was not found")))?;
        if let Some(kind) = node
            .raw
            .fields()
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(label))
            .map(|(_, field)| field.kind())
        {
            return Ok(kind);
        }
        if let Some(kind) = projection.nodes.iter().find_map(|candidate| {
            candidate
                .raw
                .fields()
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(label))
                .map(|(_, field)| field.kind())
        }) {
            return Ok(kind);
        }
        canonical_itp_field_kind(label).ok_or_else(|| {
            SemanticError::new(format!(
                "ITP field {label:?} is not a known semantic node field; create unknown fields in \
                 Advanced GFF"
            ))
        })
    }

    /// Resolves palette resource references.
    pub fn resolve_references<R: GffResourceResolver>(
        &self,
        resolver: &R,
    ) -> Vec<SemanticResourceReference> {
        self.0.resolve_references(resolver)
    }
}

fn first_number(structure: &GffStruct, labels: &[&str]) -> Option<f64> {
    labels.iter().find_map(|label| {
        let value = structure
            .fields()
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(label))
            .map(|(_, field)| field.value())?;
        match value {
            GffValue::Byte(value) => Some(f64::from(*value)),
            GffValue::Char(value) => Some(f64::from(*value)),
            GffValue::Word(value) => Some(f64::from(*value)),
            GffValue::Short(value) => Some(f64::from(*value)),
            GffValue::Dword(value) => Some(f64::from(*value)),
            GffValue::Int(value) => Some(f64::from(*value)),
            GffValue::Dword64(value) => Some(*value as f64),
            GffValue::Int64(value) => Some(*value as f64),
            GffValue::Float(value) => Some(f64::from(*value)),
            GffValue::Double(value) => Some(*value),
            _ => None,
        }
    })
}

#[derive(Debug, Clone)]
struct ItpDestination {
    list_path:   GffPath,
    create_list: bool,
}

fn is_palette_list(label: &str) -> bool {
    let lower = label.to_ascii_lowercase();
    matches!(lower.as_str(), "main" | "mainlist" | "list")
}

fn canonical_itp_field_kind(label: &str) -> Option<GffFieldKind> {
    match label.to_ascii_lowercase().as_str() {
        "id" | "type" => Some(GffFieldKind::Byte),
        "restype" => Some(GffFieldKind::Word),
        "cr" => Some(GffFieldKind::Float),
        "strref" => Some(GffFieldKind::Dword),
        "name" | "delete_me" | "faction" => Some(GffFieldKind::CExoString),
        "resref" => Some(GffFieldKind::ResRef),
        "list" => Some(GffFieldKind::List),
        _ => None,
    }
}

fn is_path_prefix(prefix: &GffPath, path: &GffPath) -> bool {
    let prefix = prefix.segments();
    let path = path.segments();
    prefix.len() < path.len() && path.starts_with(prefix)
}

fn classify_node(node: &GffStruct) -> PaletteNodeKind {
    if first_text(node, &["ResRef", "Resource", "TemplateResRef"]).is_some() {
        PaletteNodeKind::Resource
    } else if node
        .fields()
        .iter()
        .any(|(_, field)| matches!(field.value(), GffValue::List(_)))
    {
        // Stock palettes distinguish a branch from a category by the
        // presence of an ID field: branches carry only their child LIST (and
        // often a STRREF), while categories carry ID/STRREF plus LIST.
        if first_integer(node, &["ID", "PaletteID", "CategoryID"]).is_some() {
            PaletteNodeKind::Category
        } else {
            PaletteNodeKind::Branch
        }
    } else {
        PaletteNodeKind::Category
    }
}

fn validate_node_shape(kind: PaletteNodeKind, node: &GffStruct) -> Result<(), SemanticError> {
    if matches!(kind, PaletteNodeKind::Resource)
        && node
            .fields()
            .iter()
            .any(|(_, field)| matches!(field.value(), GffValue::List(_)))
    {
        return Err(SemanticError::new(
            "ITP resource leaves cannot contain child lists",
        ));
    }
    Ok(())
}

fn next_struct_id(root: &GffRoot) -> Result<i32, SemanticError> {
    fn maximum(structure: &GffStruct, max: &mut i32) {
        *max = (*max).max(structure.id);
        for (_, field) in structure.fields() {
            match field.value() {
                GffValue::Struct(child) => maximum(child, max),
                GffValue::List(entries) => {
                    for entry in entries {
                        maximum(entry, max);
                    }
                }
                _ => {}
            }
        }
    }
    let mut max = i32::MIN;
    maximum(&root.root, &mut max);
    max.checked_add(1)
        .ok_or_else(|| SemanticError::new("ITP struct id space is exhausted"))
}

fn add_canonical_template_fields(
    node: &mut GffStruct,
    kind: PaletteNodeKind,
    dialect: PaletteDialect,
) -> Result<(), SemanticError> {
    // ITP dialects share the canonical MAIN/LIST storage vocabulary.  Keep
    // the dialect in this helper nevertheless: callers that supplied a
    // dialect-specific exemplar are handled by `node_template`, while a
    // newly authored document receives the canonical field spellings for its
    // detected dialect.  This makes the fallback intentional rather than an
    // untyped JSON-shaped row.
    let child_list_label = match dialect {
        PaletteDialect::Main
        | PaletteDialect::Creature
        | PaletteDialect::Door
        | PaletteDialect::Placeable
        | PaletteDialect::Encounter
        | PaletteDialect::Store
        | PaletteDialect::Unknown => "LIST",
    };
    match kind {
        PaletteNodeKind::Branch => {
            node.put_value(child_list_label, GffValue::List(Vec::new()))?;
        }
        PaletteNodeKind::Category => {
            node.put_value("ID", GffValue::Byte(0))?;
            node.put_value("STRREF", GffValue::Dword(BAD_STRREF))?;
            node.put_value(child_list_label, GffValue::List(Vec::new()))?;
        }
        PaletteNodeKind::Resource => {
            node.put_value("RESREF", GffValue::ResRef(String::new()))?;
            node.put_value("STRREF", GffValue::Dword(BAD_STRREF))?;
        }
    }
    Ok(())
}

fn reset_template_fields(node: &mut GffStruct, kind: PaletteNodeKind) {
    for (label, field) in node.fields_mut() {
        let lower = label.to_ascii_lowercase();
        if matches!(field.value(), GffValue::List(_)) {
            // Only the authored child-list field is template state.  Unknown
            // extension lists are retained verbatim for lossless semantics.
            if kind.is_container() && lower == "list" {
                *field.value_mut() = GffValue::List(Vec::new());
            }
            continue;
        }
        if lower == "strref" || lower == "delete_me_strref" {
            if let GffValue::Dword(_) = field.value() {
                *field.value_mut() = GffValue::Dword(BAD_STRREF);
            }
        } else if lower == "resref" || lower == "resource" || lower == "templateresref" {
            if let GffValue::ResRef(_) = field.value() {
                *field.value_mut() = GffValue::ResRef(String::new());
            }
        } else if lower == "name"
            || lower == "localizedname"
            || lower == "lname"
            || lower == "catname"
            || lower == "delete_me"
        {
            match field.value() {
                GffValue::CExoString(_) => {
                    *field.value_mut() = GffValue::CExoString(String::new());
                }
                GffValue::CExoLocString(_) => {
                    *field.value_mut() = GffValue::CExoLocString(LocalizedString::empty().to_gff());
                }
                _ => {}
            }
        } else if lower == "id" || lower == "paletteid" || lower == "categoryid" {
            reset_numeric_field(field.value_mut());
        }
    }
}

fn reset_numeric_field(value: &mut GffValue) {
    match value {
        GffValue::Byte(value) => *value = 0,
        GffValue::Char(value) => *value = 0,
        GffValue::Word(value) => *value = 0,
        GffValue::Short(value) => *value = 0,
        GffValue::Dword(value) => *value = 0,
        GffValue::Int(value) => *value = 0,
        GffValue::Float(value) => *value = 0.0,
        GffValue::Dword64(value) => *value = 0,
        GffValue::Int64(value) => *value = 0,
        GffValue::Double(value) => *value = 0.0,
        _ => {}
    }
}

fn path_after_remove(
    destination: &GffPath,
    source: &GffPath,
    source_index: usize,
) -> Result<GffPath, SemanticError> {
    if destination == source {
        return Ok(destination.clone());
    }
    let source_segments = source.segments();
    let destination_segments = destination.segments();
    if source_segments.len() > destination_segments.len()
        || destination_segments.get(..source_segments.len()) != Some(source_segments)
    {
        return Ok(destination.clone());
    }
    let Some(GffPathSegment::ListIndex(index)) = destination_segments.get(source_segments.len())
    else {
        return Ok(destination.clone());
    };
    if *index < source_index {
        return Ok(destination.clone());
    }
    if *index == source_index {
        return Err(SemanticError::new(
            "ITP destination path was inside the removed node",
        ));
    }
    let mut adjusted = destination_segments.to_vec();
    if let Some(GffPathSegment::ListIndex(index)) = adjusted.get_mut(source_segments.len()) {
        *index = index.saturating_sub(1);
    }
    let mut path = GffPath::root();
    for segment in adjusted {
        path = match segment {
            GffPathSegment::Field(label) => path.push_field(label),
            GffPathSegment::ListIndex(index) => path.push_list_index(index),
        };
    }
    Ok(path)
}

impl SemanticGffDocument for ItpDocument {
    fn gff_document(&self) -> &GffDocument {
        self.document()
    }

    fn gff_document_mut(&mut self) -> &mut GffDocument {
        self.document_mut()
    }
}

fn detect_dialect(root: &GffRoot) -> PaletteDialect {
    let labels = root
        .fields()
        .iter()
        .map(|(label, _)| label.to_ascii_lowercase())
        .collect::<Vec<_>>();
    if labels
        .iter()
        .any(|label| label == "main" || label == "mainlist")
    {
        PaletteDialect::Main
    } else if labels.iter().any(|label| label.contains("creature")) {
        PaletteDialect::Creature
    } else if labels.iter().any(|label| label.contains("door")) {
        PaletteDialect::Door
    } else if labels.iter().any(|label| label.contains("placeable")) {
        PaletteDialect::Placeable
    } else if labels.iter().any(|label| label.contains("encounter")) {
        PaletteDialect::Encounter
    } else if labels.iter().any(|label| label.contains("store")) {
        PaletteDialect::Store
    } else {
        PaletteDialect::Unknown
    }
}

/// Convenience constructor for an empty palette.
pub fn new_itp(encoding: GffSourceEncoding) -> Result<ItpDocument, SemanticError> {
    ItpDocument::new(encoding, NwnTextContext::english())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gff::semantic::{struct_at, value_at};

    fn nested_root() -> GffRoot {
        let mut resource = GffStruct::new(30);
        resource
            .put_value("RESREF", GffValue::ResRef("nw_it_sword".to_string()))
            .unwrap();
        resource
            .put_value("NAME", GffValue::CExoString("Sword".to_string()))
            .unwrap();
        resource
            .put_value("UNKNOWN_RESOURCE", GffValue::Int(9))
            .unwrap();

        let mut category = GffStruct::new(20);
        category.put_value("ID", GffValue::Byte(1)).unwrap();
        category.put_value("STRREF", GffValue::Dword(100)).unwrap();
        category
            .put_value("LIST", GffValue::List(vec![resource]))
            .unwrap();
        category
            .put_value("UNKNOWN_CATEGORY", GffValue::Word(4))
            .unwrap();

        let mut branch = GffStruct::new(10);
        branch.put_value("STRREF", GffValue::Dword(10)).unwrap();
        branch
            .put_value("LIST", GffValue::List(vec![category]))
            .unwrap();
        branch
            .put_value("UNKNOWN_BRANCH", GffValue::Int(8))
            .unwrap();

        let mut other_category = GffStruct::new(11);
        other_category.put_value("ID", GffValue::Byte(2)).unwrap();
        other_category
            .put_value("STRREF", GffValue::Dword(11))
            .unwrap();
        other_category
            .put_value(
                "UNKNOWN_OTHER",
                GffValue::CExoString("retained".to_string()),
            )
            .unwrap();

        let mut root = GffRoot::new(ITP_FILE_TYPE);
        root.put_value("MAIN", GffValue::List(vec![branch, other_category]))
            .unwrap();
        root.put_value("OpaqueExtension", GffValue::Struct(GffStruct::new(99)))
            .unwrap();
        root
    }

    fn document() -> ItpDocument {
        ItpDocument::from_root(
            nested_root(),
            GffSourceEncoding::Json,
            NwnTextContext::english(),
        )
        .unwrap()
    }

    fn node_id_for_struct(projection: &ItpProjection, struct_id: i32) -> StableId {
        projection
            .nodes
            .iter()
            .find(|node| node.struct_id == struct_id)
            .map(|node| node.id.clone())
            .unwrap_or_else(|| panic!("missing ITP struct id {struct_id}"))
    }

    fn node<'a>(projection: &'a ItpProjection, id: &str) -> &'a PaletteNodeView {
        projection
            .nodes
            .iter()
            .find(|node| node.id == id)
            .unwrap_or_else(|| panic!("missing ITP node {id:?}"))
    }

    #[test]
    fn projection_recurses_with_parent_depth_children_and_siblings() {
        let document = document();
        let projection = document.projection();
        assert_eq!(projection.dialect, PaletteDialect::Main);
        assert_eq!(projection.nodes.len(), 4);

        let branch_id = node_id_for_struct(&projection, 10);
        let category_id = node_id_for_struct(&projection, 20);
        let resource_id = node_id_for_struct(&projection, 30);
        let other_id = node_id_for_struct(&projection, 11);
        let branch = node(&projection, &branch_id);
        let category = node(&projection, &category_id);
        let resource = node(&projection, &resource_id);
        let other = node(&projection, &other_id);

        assert_eq!(branch.kind, PaletteNodeKind::Branch);
        assert_eq!(category.kind, PaletteNodeKind::Category);
        assert_eq!(resource.kind, PaletteNodeKind::Resource);
        assert_eq!(other.kind, PaletteNodeKind::Category);
        assert_eq!(branch.depth, 0);
        assert_eq!(category.depth, 1);
        assert_eq!(resource.depth, 2);
        assert_eq!(other.depth, 0);
        assert_eq!(branch.parent_id, None);
        assert_eq!(category.parent_id.as_deref(), Some(branch_id.as_str()));
        assert_eq!(resource.parent_id.as_deref(), Some(category_id.as_str()));
        assert_eq!(other.parent_id, None);
        assert_eq!(branch.children, vec![category_id.clone()]);
        assert_eq!(category.children, vec![resource_id.clone()]);
        assert!(resource.children.is_empty());
        assert_eq!(branch.sibling_count, 2);
        assert_eq!(other.sibling_count, 2);
        assert_eq!(category.sibling_count, 1);
        assert_eq!(resource.sibling_count, 1);
        assert!(
            branch
                .fields
                .iter()
                .any(|field| field.label == "UNKNOWN_BRANCH")
        );
        assert!(
            projection
                .fields
                .iter()
                .any(|field| field.label == "OpaqueExtension")
        );
    }

    #[test]
    fn ids_survive_reorder_reparent_and_exhaustive_inverse() {
        let mut document = document();
        let initial = document.projection();
        let branch_id = node_id_for_struct(&initial, 10);
        let category_id = node_id_for_struct(&initial, 20);
        let resource_id = node_id_for_struct(&initial, 30);
        let other_id = node_id_for_struct(&initial, 11);
        let before = document.root().clone();

        let moved = document
            .apply_edit(ItpEdit::MoveNodeById {
                node_id:   resource_id.clone(),
                parent_id: Some(other_id.clone()),
                index:     0,
            })
            .unwrap();
        let after_move = document.projection();
        let moved_resource = node(&after_move, &resource_id);
        assert_eq!(moved_resource.parent_id.as_deref(), Some(other_id.as_str()));
        assert_eq!(moved_resource.struct_id, 30);
        assert!(matches!(
            moved_resource
                .raw
                .get_field("UNKNOWN_RESOURCE")
                .map(|field| field.value()),
            Some(GffValue::Int(9))
        ));
        assert_eq!(node(&after_move, &branch_id).id, branch_id);
        assert_eq!(node(&after_move, &category_id).id, category_id);
        assert_eq!(
            node(&after_move, &other_id).children,
            vec![resource_id.clone()]
        );

        document.apply_inverse(&moved.inverse).unwrap();
        assert_eq!(document.root(), &before);
        let restored = document.projection();
        assert_eq!(node_id_for_struct(&restored, 10), branch_id);
        assert_eq!(node_id_for_struct(&restored, 20), category_id);
        assert_eq!(node_id_for_struct(&restored, 30), resource_id);
        assert_eq!(node_id_for_struct(&restored, 11), other_id);

        let reordered = document
            .apply_edit(ItpEdit::MoveNodeById {
                node_id:   branch_id.clone(),
                parent_id: None,
                index:     1,
            })
            .unwrap();
        let after_reorder = document.projection();
        assert_eq!(node_id_for_struct(&after_reorder, 10), branch_id);
        assert_eq!(node_id_for_struct(&after_reorder, 11), other_id);
        document.apply_inverse(&reordered.inverse).unwrap();
        assert_eq!(document.root(), &before);
    }

    #[test]
    fn add_duplicate_remove_and_set_by_id_preserve_native_types_and_unknowns() {
        let mut document = document();
        let initial = document.projection();
        let branch_id = node_id_for_struct(&initial, 10);
        let category_id = node_id_for_struct(&initial, 20);
        let other_id = node_id_for_struct(&initial, 11);
        let before = document.root().clone();

        let mut supplied = GffStruct::new(40);
        supplied
            .put_value("RESREF", GffValue::ResRef("nw_it_shield".to_string()))
            .unwrap();
        supplied
            .put_value("UNKNOWN_SUPPLIED", GffValue::Dword(77))
            .unwrap();
        let added = document
            .apply_edit(ItpEdit::AddNodeById {
                parent_id: Some(other_id.clone()),
                index:     Some(0),
                kind:      PaletteNodeKind::Resource,
                node:      Some(supplied),
            })
            .unwrap();
        let after_add = document.projection();
        let added_node = node_id_for_struct(&after_add, 40);
        assert_eq!(
            node(&after_add, &added_node).parent_id.as_deref(),
            Some(other_id.as_str())
        );
        assert!(matches!(
            value_at(
                document.root(),
                &GffPath::field("MAIN")
                    .push_list_index(1)
                    .push_field("LIST")
                    .push_list_index(0)
                    .push_field("UNKNOWN_SUPPLIED"),
            ),
            Some(GffValue::Dword(77))
        ));
        document.apply_inverse(&added.inverse).unwrap();
        assert_eq!(document.root(), &before);

        let duplicated = document
            .apply_edit(ItpEdit::DuplicateNodeById {
                node_id:   branch_id.clone(),
                parent_id: None,
                index:     None,
            })
            .unwrap();
        let after_duplicate = document.projection();
        let duplicate = after_duplicate
            .nodes
            .iter()
            .find(|node| node.struct_id != 10 && node.raw.get_field("UNKNOWN_BRANCH").is_some())
            .unwrap();
        assert_ne!(duplicate.struct_id, 10);
        assert_eq!(duplicate.children.len(), 1);
        assert!(
            duplicate
                .raw
                .get_field("UNKNOWN_BRANCH")
                .is_some_and(|field| matches!(field.value(), GffValue::Int(8)))
        );
        document.apply_inverse(&duplicated.inverse).unwrap();
        assert_eq!(document.root(), &before);

        let changed = document
            .apply_edit(ItpEdit::SetNodeFieldById {
                node_id: category_id.clone(),
                label:   "ID".to_string(),
                value:   GffValue::Byte(9),
            })
            .unwrap();
        assert!(matches!(
            node(&document.projection(), &category_id)
                .raw
                .get_field("ID")
                .map(|field| field.value()),
            Some(GffValue::Byte(9))
        ));
        let mismatch = document.apply_edit(ItpEdit::SetNodeFieldById {
            node_id: category_id.clone(),
            label:   "ID".to_string(),
            value:   GffValue::Dword(9),
        });
        assert!(mismatch.is_err());
        document.apply_inverse(&changed.inverse).unwrap();
        assert_eq!(document.root(), &before);

        let removed = document
            .apply_edit(ItpEdit::RemoveNodeById {
                node_id: branch_id
            })
            .unwrap();
        assert_eq!(document.projection().nodes.len(), 1);
        document.apply_inverse(&removed.inverse).unwrap();
        assert_eq!(document.root(), &before);
    }

    #[test]
    fn templates_use_dialect_exemplars_and_reject_resource_children() {
        let mut document = document();
        let initial = document.projection();
        let resource_id = node_id_for_struct(&initial, 30);
        let before = document.root().clone();

        let branch = document
            .apply_edit(ItpEdit::AddNodeById {
                parent_id: None,
                index:     None,
                kind:      PaletteNodeKind::Branch,
                node:      None,
            })
            .unwrap();
        let branch_projection = document.projection();
        let templated_branch = branch_projection
            .nodes
            .iter()
            .find(|node| node.struct_id != 10 && node.raw.get_field("UNKNOWN_BRANCH").is_some())
            .unwrap();
        assert_eq!(templated_branch.kind, PaletteNodeKind::Branch);
        assert!(matches!(
            templated_branch
                .raw
                .get_field("LIST")
                .map(|field| field.value()),
            Some(GffValue::List(entries)) if entries.is_empty()
        ));
        assert!(templated_branch.raw.get_field("UNKNOWN_BRANCH").is_some());
        document.apply_inverse(&branch.inverse).unwrap();
        assert_eq!(document.root(), &before);

        let category = document
            .apply_edit(ItpEdit::AddNodeById {
                parent_id: None,
                index:     None,
                kind:      PaletteNodeKind::Category,
                node:      None,
            })
            .unwrap();
        let category_projection = document.projection();
        let templated_category = category_projection
            .nodes
            .iter()
            .find(|node| node.struct_id != 11 && node.raw.get_field("UNKNOWN_OTHER").is_some())
            .unwrap();
        assert!(matches!(
            templated_category
                .raw
                .get_field("LIST")
                .map(|field| field.value()),
            Some(GffValue::List(entries)) if entries.is_empty()
        ));
        document.apply_inverse(&category.inverse).unwrap();
        assert_eq!(document.root(), &before);

        let resource = document
            .apply_edit(ItpEdit::AddNodeById {
                parent_id: None,
                index:     None,
                kind:      PaletteNodeKind::Resource,
                node:      None,
            })
            .unwrap();
        let resource_projection = document.projection();
        let templated_resource = resource_projection
            .nodes
            .iter()
            .find(|node| {
                node.struct_id != 30
                    && node.raw.get_field("RESREF").is_some_and(|field| {
                        matches!(field.value(), GffValue::ResRef(value) if value.is_empty())
                    })
            })
            .unwrap();
        assert_eq!(templated_resource.kind, PaletteNodeKind::Resource);
        assert!(
            templated_resource
                .raw
                .fields()
                .iter()
                .all(|(_, field)| !matches!(field.value(), GffValue::List(_)))
        );
        document.apply_inverse(&resource.inverse).unwrap();
        assert_eq!(document.root(), &before);

        let self_move = document.apply_edit(ItpEdit::MoveNodeById {
            node_id:   resource_id.clone(),
            parent_id: Some(resource_id.clone()),
            index:     0,
        });
        assert!(self_move.is_err());
        assert_eq!(document.root(), &before);

        let mut malformed = GffStruct::new(41);
        malformed
            .put_value("RESREF", GffValue::ResRef("bad".to_string()))
            .unwrap();
        malformed
            .put_value("LIST", GffValue::List(Vec::new()))
            .unwrap();
        let malformed_add = document.apply_edit(ItpEdit::AddNodeById {
            parent_id: None,
            index:     None,
            kind:      PaletteNodeKind::Resource,
            node:      Some(malformed),
        });
        assert!(malformed_add.is_err());
        assert_eq!(document.root(), &before);

        assert_eq!(
            PaletteNodeKind::parse("folder").unwrap(),
            PaletteNodeKind::Branch
        );
        assert_eq!(
            PaletteNodeKind::parse("cat").unwrap(),
            PaletteNodeKind::Category
        );
        assert_eq!(
            PaletteNodeKind::parse("blueprint").unwrap(),
            PaletteNodeKind::Resource
        );
        assert!(PaletteNodeKind::parse("not-a-kind").is_err());
        assert!(struct_at(document.root(), &[]).is_some());
    }
}
