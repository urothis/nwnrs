//! Shared editing operations for module metadata, journals, dialogs, palettes,
//! GUIs and plots. Each format edits the underlying GFF document so changes
//! preserve unrelated fields.

use std::{cell::RefCell, collections::BTreeSet};

use crate::{
    encoding::NwnTextContext,
    gff::{
        GffDiagnostic, GffDocument, GffEdit, GffEditResult, GffFieldKind, GffInverse, GffPath,
        GffPathSegment, GffResourceResolver, GffRoot, GffSourceEncoding, GffStruct, GffValue,
        semantic::{
            LocalizedString, SemanticError, SemanticField, SemanticGffDocument,
            SemanticResourceReference, StableId, StableIdentityStore, duplicate_id_diagnostic,
            field_at, first_integer, first_localized, first_text, gff_result, path_from_segments,
            project_fields, resolve_resource_references,
        },
    },
};

/// The structured GFF kinds which share the generic lossless document core.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StructuredKind {
    /// Module information (`IFO `).
    Ifo,
    /// Faction data (`FAC `).
    Fac,
    /// Journal (`JRL `).
    Jrl,
    /// Dialog (`DLG `).
    Dlg,
    /// Palette (`ITP `).
    Itp,
    /// JSON UI skin (`GUI `).
    Gui,
    /// Plot manager (`PTM `).
    Ptm,
    /// Plot wizard template (`PTT `).
    Ptt,
}

impl StructuredKind {
    /// Returns the canonical four-byte GFF file type.
    #[must_use]
    pub const fn file_type(self) -> &'static str {
        match self {
            Self::Ifo => "IFO ",
            Self::Fac => "FAC ",
            Self::Jrl => "JRL ",
            Self::Dlg => "DLG ",
            Self::Itp => "ITP ",
            Self::Gui => "GUI ",
            Self::Ptm => "PTM ",
            Self::Ptt => "PTT ",
        }
    }

    /// Returns the stable lower-case resource key.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Ifo => "ifo",
            Self::Fac => "fac",
            Self::Jrl => "jrl",
            Self::Dlg => "dlg",
            Self::Itp => "itp",
            Self::Gui => "gui",
            Self::Ptm => "ptm",
            Self::Ptt => "ptt",
        }
    }

    /// Returns the NWN resource-table identifier for this kind.
    #[must_use]
    pub const fn resource_type(self) -> u16 {
        match self {
            Self::Ifo => 2014,
            Self::Fac => 2038,
            Self::Jrl => 2056,
            Self::Dlg => 2029,
            Self::Itp => 2030,
            Self::Gui => 2047,
            Self::Ptm => 2065,
            Self::Ptt => 2066,
        }
    }

    /// Returns a human-readable format label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Ifo => "IFO",
            Self::Fac => "FAC",
            Self::Jrl => "JRL",
            Self::Dlg => "DLG",
            Self::Itp => "ITP",
            Self::Gui => "GUI",
            Self::Ptm => "PTM",
            Self::Ptt => "PTT",
        }
    }

    /// Returns the semantic workbench mode used by frontend adapters.
    #[must_use]
    pub const fn mode(self) -> &'static str {
        match self {
            Self::Ifo => "moduleInfo",
            Self::Fac => "factionMatrix",
            Self::Jrl => "journal",
            Self::Dlg => "dialog",
            Self::Itp => "palette",
            Self::Gui => "gui",
            Self::Ptm => "plotManager",
            Self::Ptt => "plotTemplate",
        }
    }
}

/// A recursively projected ordered GFF list.
#[derive(Debug, Clone, PartialEq)]
pub struct StructuredListView {
    /// Path to the list field.
    pub path:  GffPath,
    /// Authored field label.
    pub label: String,
    /// Ordered rows.
    pub rows:  Vec<StructuredRowView>,
}

/// Complete lossless row in a structured list.
#[derive(Debug, Clone, PartialEq)]
pub struct StructuredRowView {
    /// Stable ID within this document.
    pub id:        StableId,
    /// Authored list index.
    pub index:     usize,
    /// GFF struct ID.
    pub struct_id: i32,
    /// Path to the containing list.
    pub list_path: GffPath,
    /// Path to this row's structure.
    pub path:      GffPath,
    /// All row fields, including unknown extensions.
    pub fields:    Vec<SemanticField>,
    /// Exact native row.
    pub raw:       GffStruct,
}

/// Generic typed projection for all structured GFF resources.
#[derive(Debug, Clone, PartialEq)]
pub struct StructuredProjection {
    /// Format kind.
    pub kind:            StructuredKind,
    /// Requested save encoding.
    pub source_encoding: GffSourceEncoding,
    /// File type retained from the source.
    pub file_type:       String,
    /// All fields recursively, without dropping unknown data.
    pub fields:          Vec<SemanticField>,
    /// All recursively discovered lists.
    pub lists:           Vec<StructuredListView>,
    /// Non-blocking data diagnostics.
    pub diagnostics:     Vec<GffDiagnostic>,
    /// Exact current root snapshot.
    pub root:            GffRoot,
}

/// Native edit vocabulary shared by structured workbenches.
#[derive(Debug, Clone, PartialEq)]
pub enum StructuredEdit {
    /// Set a field on a selected structure, creating it when absent.
    SetField {
        /// Path to the containing structure.
        path:  GffPath,
        /// Field label.
        label: String,
        /// Native replacement value.
        value: GffValue,
    },
    /// Remove a field from a selected structure.
    RemoveField {
        /// Path to the containing structure.
        path:  GffPath,
        /// Field label.
        label: String,
    },
    /// Set a field by its complete path.
    SetFieldAt {
        /// Path ending at the field.
        path:  GffPath,
        /// Native replacement value.
        value: GffValue,
    },
    /// Update one localized override without replacing the StrRef or siblings.
    SetLocalizedField {
        /// Path to a localized field.
        path:            GffPath,
        /// Language/gender key.
        language_gender: i32,
        /// New inline text.
        text:            String,
    },
    /// Set one field in a list row.
    SetListEntryField {
        /// Path to the list field.
        list_path: GffPath,
        /// Row index.
        index:     usize,
        /// Field label.
        label:     String,
        /// Native replacement value.
        value:     GffValue,
    },
    /// Insert a native list row.
    InsertListEntry {
        /// Path to the list field.
        path:  GffPath,
        /// Authored insertion index.
        index: usize,
        /// Complete native row.
        entry: GffStruct,
    },
    /// Duplicate a row, allocating a fresh struct id but retaining all fields.
    DuplicateListEntry {
        /// Path to the list field.
        path:        GffPath,
        /// Source row index.
        index:       usize,
        /// Optional destination index.
        destination: Option<usize>,
    },
    /// Remove one list row.
    RemoveListEntry {
        /// Path to the list field.
        path:  GffPath,
        /// Row index.
        index: usize,
    },
    /// Reorder a row without changing its struct id.
    MoveListEntry {
        /// Path to the list field.
        path: GffPath,
        /// Source index.
        from: usize,
        /// Destination index after removal.
        to:   usize,
    },
    /// Apply a generic low-level GFF operation.
    Raw(GffEdit),
}

impl StructuredEdit {
    fn into_gff(self, root: &GffRoot) -> Result<GffEdit, SemanticError> {
        match self {
            Self::SetField {
                path,
                label,
                value,
            } => Ok(GffEdit::SetField {
                path: path.push_field(label),
                value,
            }),
            Self::RemoveField {
                path,
                label,
            } => Ok(GffEdit::RemoveField {
                path: path.push_field(label),
            }),
            Self::SetFieldAt {
                path,
                value,
            } => Ok(GffEdit::SetField {
                path,
                value,
            }),
            Self::SetLocalizedField {
                path,
                language_gender,
                text,
            } => {
                let value = match field_at(root, &path).map(|field| field.value()) {
                    Some(GffValue::CExoLocString(value)) => {
                        let mut localized = LocalizedString::from_gff(value);
                        localized.set_text(language_gender, text);
                        localized.to_gff()
                    }
                    Some(value) => {
                        return Err(SemanticError::new(format!(
                            "localized edit requires CExoLocString, found {:?}",
                            value.kind()
                        )))
                    }
                    None => {
                        let mut localized = LocalizedString::empty();
                        localized.set_text(language_gender, text);
                        localized.to_gff()
                    }
                };
                Ok(GffEdit::SetField {
                    path,
                    value: GffValue::CExoLocString(value),
                })
            }
            Self::SetListEntryField {
                list_path,
                index,
                label,
                value,
            } => Ok(GffEdit::SetField {
                path: list_path.push_list_index(index).push_field(label),
                value,
            }),
            Self::InsertListEntry {
                path,
                index,
                entry,
            } => Ok(GffEdit::InsertListEntry {
                path,
                index,
                entry,
            }),
            Self::DuplicateListEntry {
                path,
                index,
                destination,
            } => {
                let list = list_at(root, &path)
                    .ok_or_else(|| SemanticError::new(format!("list not found at {path}")))?;
                let source = list.get(index).ok_or_else(|| {
                    SemanticError::new(format!("list index {index} is out of range at {path}"))
                })?;
                let mut entry = source.clone();
                entry.id = next_struct_id(list);
                Ok(GffEdit::InsertListEntry {
                    path,
                    index: destination.unwrap_or(index.saturating_add(1)),
                    entry,
                })
            }
            Self::RemoveListEntry {
                path,
                index,
            } => Ok(GffEdit::RemoveListEntry {
                path,
                index,
            }),
            Self::MoveListEntry {
                path,
                from,
                to,
            } => Ok(GffEdit::MoveListEntry {
                path,
                from,
                to,
            }),
            Self::Raw(edit) => Ok(edit),
        }
    }
}

/// Constructor request shared by structured GFF records.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StructuredConstructorRequest {
    /// Preferred authored resource reference.
    pub res_ref:          Option<String>,
    /// Authored template resource reference.
    pub template_res_ref: Option<String>,
    /// Authored tag.
    pub tag:              Option<String>,
    /// Complete localized name.
    pub localized_name:   Option<LocalizedString>,
    /// Additional correctly typed root fields, in deterministic insertion
    /// order.
    pub fields:           Vec<(String, GffValue)>,
}

impl StructuredConstructorRequest {
    /// Creates an empty request.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            res_ref:          None,
            template_res_ref: None,
            tag:              None,
            localized_name:   None,
            fields:           Vec::new(),
        }
    }

    /// Sets a resource reference.
    #[must_use]
    pub fn with_res_ref(mut self, value: impl Into<String>) -> Self {
        self.res_ref = Some(value.into());
        self
    }

    /// Sets a template resource reference.
    #[must_use]
    pub fn with_template_res_ref(mut self, value: impl Into<String>) -> Self {
        self.template_res_ref = Some(value.into());
        self
    }

    /// Sets a tag.
    #[must_use]
    pub fn with_tag(mut self, value: impl Into<String>) -> Self {
        self.tag = Some(value.into());
        self
    }

    /// Sets a complete localized name.
    #[must_use]
    pub fn with_localized_name(mut self, value: LocalizedString) -> Self {
        self.localized_name = Some(value);
        self
    }

    /// Adds a correctly typed root field.
    #[must_use]
    pub fn with_field(mut self, label: impl Into<String>, value: GffValue) -> Self {
        self.fields.push((label.into(), value));
        self
    }
}

/// Source-aware native structured GFF document.
#[derive(Debug, Clone)]
pub struct StructuredDocument {
    document:           GffDocument,
    kind:               StructuredKind,
    requested_encoding: GffSourceEncoding,
    identities:         RefCell<StableIdentityStore>,
}

impl StructuredDocument {
    /// Parses a binary or JSON structured resource and retains exact source
    /// bytes.
    pub fn from_bytes(
        kind: StructuredKind,
        bytes: impl AsRef<[u8]>,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        let document = gff_result(GffDocument::from_bytes(bytes, context))?;
        Self::from_document(kind, document)
    }

    /// Parses structured GFF bytes while asserting the source encoding known
    /// by the package/editor boundary.
    pub fn from_bytes_with_context(
        kind: StructuredKind,
        bytes: impl AsRef<[u8]>,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        let document = Self::from_bytes(kind, bytes, context)?;
        if document.encoding() != encoding {
            return Err(SemanticError::new(format!(
                "{} source encoding is {}, expected {}",
                kind.label(),
                document.encoding(),
                encoding
            )));
        }
        Ok(document)
    }

    /// Creates a document around an already parsed root.
    pub fn from_root(
        kind: StructuredKind,
        root: GffRoot,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        let document = gff_result(GffDocument::from_root(root, encoding, context))?;
        Self::from_document(kind, document)
    }

    /// Creates a neutral root with the standard list containers for the kind.
    pub fn new(
        kind: StructuredKind,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        Self::from_root(kind, neutral_root(kind), encoding, context)
    }

    /// Creates a neutral root from a typed request.
    pub fn from_constructor_request(
        kind: StructuredKind,
        encoding: GffSourceEncoding,
        request: StructuredConstructorRequest,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        let mut root = neutral_root(kind);
        if let Some(value) = request.res_ref {
            root.put_value("ResRef", GffValue::ResRef(value))
                .map_err(SemanticError::from)?;
        }
        if let Some(value) = request.template_res_ref {
            root.put_value("TemplateResRef", GffValue::ResRef(value))
                .map_err(SemanticError::from)?;
        }
        if let Some(value) = request.tag {
            let kind = if matches!(
                kind,
                StructuredKind::Ifo
                    | StructuredKind::Jrl
                    | StructuredKind::Fac
                    | StructuredKind::Dlg
                    | StructuredKind::Ptm
                    | StructuredKind::Ptt
                    | StructuredKind::Gui
            ) {
                GffValue::CExoString(value)
            } else {
                GffValue::ResRef(value)
            };
            root.put_value("Tag", kind).map_err(SemanticError::from)?;
        }
        if let Some(value) = request.localized_name {
            let label = match kind {
                StructuredKind::Ifo => "Mod_Name",
                StructuredKind::Jrl => "Name",
                StructuredKind::Fac => "FactionName",
                StructuredKind::Ptm | StructuredKind::Ptt => "Name",
                _ => "Name",
            };
            root.put_value(label, GffValue::CExoLocString(value.to_gff()))
                .map_err(SemanticError::from)?;
        }
        for (label, value) in request.fields {
            root.put_value(label, value).map_err(SemanticError::from)?;
        }
        Self::from_root(kind, root, encoding, context)
    }

    fn from_document(kind: StructuredKind, document: GffDocument) -> Result<Self, SemanticError> {
        if !document
            .root()
            .file_type
            .eq_ignore_ascii_case(kind.file_type())
        {
            return Err(SemanticError::new(format!(
                "{} semantic document requires file type {:?}, found {:?}",
                kind.label(),
                kind.file_type(),
                document.root().file_type
            )));
        }
        let requested_encoding = document.source_encoding();
        Ok(Self {
            document,
            kind,
            requested_encoding,
            identities: RefCell::new(StableIdentityStore::default()),
        })
    }

    /// Returns the semantic kind.
    #[must_use]
    pub const fn kind(&self) -> StructuredKind {
        self.kind
    }

    /// Returns the document.
    #[must_use]
    pub fn document(&self) -> &GffDocument {
        &self.document
    }

    /// Mutably borrows the source-aware document.
    pub fn document_mut(&mut self) -> &mut GffDocument {
        &mut self.document
    }

    /// Returns the current root.
    #[must_use]
    pub fn root(&self) -> &GffRoot {
        self.document.root()
    }

    /// Returns mutable root access.
    pub fn root_mut(&mut self) -> &mut GffRoot {
        self.document.root_mut()
    }

    /// Returns the requested output encoding.
    #[must_use]
    pub const fn encoding(&self) -> GffSourceEncoding {
        self.requested_encoding
    }

    /// Changes output encoding without changing authored values.
    pub fn set_encoding(&mut self, encoding: GffSourceEncoding) {
        self.requested_encoding = encoding;
    }

    /// Checks whether authored data or requested encoding changed.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.document.is_dirty() || self.requested_encoding != self.document.source_encoding()
    }

    /// Serializes in the requested encoding, preserving exact clean bytes.
    pub fn to_bytes(&self) -> Result<Vec<u8>, SemanticError> {
        gff_result(self.document.to_bytes_as(self.requested_encoding))
    }

    /// Serializes in an explicit encoding.
    pub fn to_bytes_as(&self, encoding: GffSourceEncoding) -> Result<Vec<u8>, SemanticError> {
        gff_result(self.document.to_bytes_as(encoding))
    }

    /// Commits persisted bytes as the clean baseline.
    pub fn mark_saved(
        &mut self,
        bytes: impl AsRef<[u8]>,
        encoding: GffSourceEncoding,
    ) -> Result<(), SemanticError> {
        gff_result(self.document.mark_saved(bytes, encoding))?;
        self.requested_encoding = encoding;
        Ok(())
    }

    /// Reverts to the exact retained source baseline.
    pub fn revert(&mut self) -> Result<(), SemanticError> {
        gff_result(self.document.revert())?;
        self.requested_encoding = self.document.source_encoding();
        self.identities
            .borrow_mut()
            .clone_from(&StableIdentityStore::default());
        Ok(())
    }

    /// Replaces the root after a raw GFF edit.
    pub fn replace_root(&mut self, root: GffRoot) -> Result<(), SemanticError> {
        if !root.file_type.eq_ignore_ascii_case(self.kind.file_type()) {
            return Err(SemanticError::new(format!(
                "semantic {} root must retain file type {:?}, found {:?}",
                self.kind.label(),
                self.kind.file_type(),
                root.file_type
            )));
        }
        *self.document.root_mut() = root;
        self.identities
            .borrow_mut()
            .clone_from(&StableIdentityStore::default());
        Ok(())
    }

    /// Applies one typed edit and returns an exhaustive native inverse.
    pub fn apply_edit(&mut self, edit: StructuredEdit) -> Result<GffEditResult, SemanticError> {
        let gff_edit = edit.into_gff(self.root())?;
        gff_result(self.document.apply_edit(gff_edit))
    }

    /// Applies an inverse and returns a redo inverse.
    pub fn apply_inverse(&mut self, inverse: &GffInverse) -> Result<GffEditResult, SemanticError> {
        gff_result(self.document.apply_inverse(inverse))
    }

    /// Validates only the non-negotiable file type. Data diagnostics remain
    /// non-blocking so malformed authored resources can be saved
    /// losslessly.
    pub fn validate_for_save(&self) -> Result<(), SemanticError> {
        if self
            .root()
            .file_type
            .eq_ignore_ascii_case(self.kind.file_type())
        {
            Ok(())
        } else {
            Err(SemanticError::new(format!(
                "{} save requires file type {:?}, found {:?}",
                self.kind.label(),
                self.kind.file_type(),
                self.root().file_type
            )))
        }
    }

    /// Projects all fields, lists, identities, and diagnostics.
    #[must_use]
    pub fn projection(&self) -> StructuredProjection {
        StructuredProjection {
            kind:            self.kind,
            source_encoding: self.requested_encoding,
            file_type:       self.root().file_type.clone(),
            fields:          project_fields(self.root()),
            lists:           collect_lists(self.root(), &[], self.kind, &self.identities),
            diagnostics:     self.diagnostics(),
            root:            self.root().clone(),
        }
    }

    /// Returns non-blocking structural diagnostics.
    #[must_use]
    pub fn diagnostics(&self) -> Vec<GffDiagnostic> {
        diagnostics_for(self.kind, self.root())
    }

    /// Resolves every authored resource reference through a caller-owned graph.
    pub fn resolve_references<R: GffResourceResolver>(
        &self,
        resolver: &R,
    ) -> Vec<SemanticResourceReference> {
        resolve_resource_references(self.root(), resolver)
    }
}

impl SemanticGffDocument for StructuredDocument {
    fn gff_document(&self) -> &GffDocument {
        self.document()
    }

    fn gff_document_mut(&mut self) -> &mut GffDocument {
        self.document_mut()
    }
}

fn neutral_root(kind: StructuredKind) -> GffRoot {
    let mut root = GffRoot::new(kind.file_type());
    let list_labels: &[&str] = match kind {
        StructuredKind::Ifo => &["Mod_Area_list", "Mod_HakList"],
        StructuredKind::Fac => &["FactionList"],
        StructuredKind::Jrl => &["Categories"],
        StructuredKind::Dlg => &["EntryList", "ReplyList"],
        StructuredKind::Itp => &["MAIN"],
        StructuredKind::Gui => &["CONTROLS"],
        StructuredKind::Ptm | StructuredKind::Ptt => {
            &["ResList", "Cast_List", "Prop_List", "Node_List"]
        }
    };
    for label in list_labels {
        let _ = root.put_value(*label, GffValue::List(Vec::new()));
    }
    root
}

fn collect_lists(
    root: &GffRoot,
    _prefix: &[GffPathSegment],
    kind: StructuredKind,
    identities: &RefCell<StableIdentityStore>,
) -> Vec<StructuredListView> {
    let mut output = Vec::new();
    collect_lists_from(&root.root, &[], kind, identities, &mut output);
    output
}

fn collect_lists_from(
    structure: &GffStruct,
    prefix: &[GffPathSegment],
    kind: StructuredKind,
    identities: &RefCell<StableIdentityStore>,
    output: &mut Vec<StructuredListView>,
) {
    for (label, field) in structure.fields() {
        let mut field_segments = prefix.to_vec();
        field_segments.push(GffPathSegment::Field(label.clone()));
        let field_path = path_from_segments(&field_segments);
        match field.value() {
            GffValue::List(entries) => {
                let ids = identities.borrow_mut().ids_for(
                    &format!("{}.{}", kind.key(), label),
                    &field_path,
                    entries,
                );
                let rows = entries
                    .iter()
                    .enumerate()
                    .map(|(index, entry)| {
                        let mut path_segments = field_segments.clone();
                        path_segments.push(GffPathSegment::ListIndex(index));
                        StructuredRowView {
                            id: ids
                                .get(index)
                                .cloned()
                                .unwrap_or_else(|| format!("{}:{}", kind.key(), index)),
                            index,
                            struct_id: entry.id,
                            list_path: field_path.clone(),
                            path: path_from_segments(&path_segments),
                            fields: project_fields_for_struct(entry, &path_segments),
                            raw: entry.clone(),
                        }
                    })
                    .collect();
                output.push(StructuredListView {
                    path: field_path,
                    label: label.clone(),
                    rows,
                });
                for (index, entry) in entries.iter().enumerate() {
                    let mut row_prefix = field_segments.clone();
                    row_prefix.push(GffPathSegment::ListIndex(index));
                    collect_lists_from(entry, &row_prefix, kind, identities, output);
                }
            }
            GffValue::Struct(child) => {
                collect_lists_from(child, &field_segments, kind, identities, output);
            }
            _ => {}
        }
    }
}

fn project_fields_for_struct(
    structure: &GffStruct,
    prefix: &[GffPathSegment],
) -> Vec<SemanticField> {
    let mut output = Vec::new();
    for (label, field) in structure.fields() {
        let mut segments = prefix.to_vec();
        segments.push(GffPathSegment::Field(label.clone()));
        let path = path_from_segments(&segments);
        output.push(SemanticField {
            path:  path.clone(),
            label: label.clone(),
            kind:  field.kind(),
            value: field.value().clone(),
        });
        match field.value() {
            GffValue::Struct(child) => output.extend(project_fields_for_struct(child, &segments)),
            GffValue::List(entries) => {
                for (index, entry) in entries.iter().enumerate() {
                    let mut row = segments.clone();
                    row.push(GffPathSegment::ListIndex(index));
                    output.extend(project_fields_for_struct(entry, &row));
                }
            }
            _ => {}
        }
    }
    output
}

fn list_at<'a>(root: &'a GffRoot, path: &GffPath) -> Option<&'a Vec<GffStruct>> {
    match field_at(root, path)?.value() {
        GffValue::List(entries) => Some(entries),
        _ => None,
    }
}

fn next_struct_id(entries: &[GffStruct]) -> i32 {
    entries
        .iter()
        .map(|entry| entry.id)
        .max()
        .unwrap_or(-1)
        .saturating_add(1)
}

fn diagnostics_for(kind: StructuredKind, root: &GffRoot) -> Vec<GffDiagnostic> {
    let mut diagnostics = Vec::new();
    if !root.file_type.eq_ignore_ascii_case(kind.file_type()) {
        diagnostics.push(GffDiagnostic::error(
            "gff.fileType",
            format!(
                "expected file type {:?}, found {:?}",
                kind.file_type(),
                root.file_type
            ),
        ));
    }
    let list_labels: BTreeSet<&str> = match kind {
        StructuredKind::Ifo => ["Mod_Area_list", "Mod_HakList", "Mod_CacheList"]
            .into_iter()
            .collect(),
        StructuredKind::Fac => ["FactionList"].into_iter().collect(),
        StructuredKind::Jrl => ["Categories"].into_iter().collect(),
        StructuredKind::Dlg => ["EntryList", "ReplyList"].into_iter().collect(),
        StructuredKind::Itp => ["MAIN", "MAINLIST"].into_iter().collect(),
        StructuredKind::Gui => ["CONTROLS", "Controls"].into_iter().collect(),
        StructuredKind::Ptm | StructuredKind::Ptt => {
            ["ResList", "Cast_List", "Prop_List", "Node_List"]
                .into_iter()
                .collect()
        }
    };
    if kind == StructuredKind::Dlg {
        for required in ["StartingList", "EntryList", "ReplyList"] {
            if !root
                .fields()
                .iter()
                .any(|(label, _)| label.eq_ignore_ascii_case(required))
            {
                diagnostics.push(
                    GffDiagnostic::warning(
                        "dlg.missing-list",
                        format!("DLG {required} is missing; Advanced GFF mode is active"),
                    )
                    .at_path(GffPath::field(required)),
                );
            }
        }
    }
    for (label, field) in root.fields() {
        if list_labels
            .iter()
            .any(|known| label.eq_ignore_ascii_case(known))
        {
            if field.kind() != GffFieldKind::List {
                diagnostics.push(
                    GffDiagnostic::error(
                        "gff.semantic.listType",
                        format!("{label} must be a GFF list, found {:?}", field.kind()),
                    )
                    .at_path(GffPath::field(label)),
                );
            } else if let GffValue::List(entries) = field.value() {
                let mut seen = BTreeSet::new();
                for entry in entries {
                    if !seen.insert(entry.id) {
                        diagnostics.push(duplicate_id_diagnostic(GffPath::field(label), entry.id));
                    }
                }
            }
        }
    }
    // Empty labels are legal enough to retain in the lossless native root,
    // but they cannot be addressed reliably by the semantic workbenches.
    // Surface them uniformly as warnings so Advanced GFF can repair them
    // without making a source document unsaveable.
    collect_empty_label_diagnostics(&root.root, &GffPath::root(), &mut diagnostics);
    diagnostics
}

fn collect_empty_label_diagnostics(
    structure: &GffStruct,
    path: &GffPath,
    diagnostics: &mut Vec<GffDiagnostic>,
) {
    for (label, field) in structure.fields() {
        let field_path = path.clone().push_field(label.clone());
        if label.is_empty() {
            diagnostics.push(
                GffDiagnostic::warning("emptyGffLabel", "GFF field label is empty")
                    .at_path(field_path.clone()),
            );
        }
        match field.value() {
            GffValue::Struct(child) => {
                collect_empty_label_diagnostics(child, &field_path, diagnostics);
            }
            GffValue::List(entries) => {
                for (index, entry) in entries.iter().enumerate() {
                    collect_empty_label_diagnostics(
                        entry,
                        &field_path.clone().push_list_index(index),
                        diagnostics,
                    );
                }
            }
            _ => {}
        }
    }
}

/// Extracts common identity fields without coercing the authored field types.
#[must_use]
pub fn common_identity(
    root: &GffRoot,
) -> (Option<String>, Option<String>, Option<LocalizedString>) {
    (
        first_text(&root.root, &["ResRef", "TemplateResRef"]).map(ToOwned::to_owned),
        first_text(&root.root, &["Tag"]).map(ToOwned::to_owned),
        first_localized(
            &root.root,
            &[
                "LocName",
                "LocalizedName",
                "Name",
                "Mod_Name",
                "FactionName",
            ],
        ),
    )
}

/// Common numeric field lookup for format-specific projections.
#[must_use]
pub fn common_integer(root: &GffRoot, labels: &[&str]) -> Option<i64> {
    first_integer(&root.root, labels)
}

/// Stable structural identity for one row selected by a projection.
#[must_use]
pub fn row_identity(kind: StructuredKind, list: &GffPath, row: &GffStruct) -> String {
    format!("{}:{}:{}", kind.key(), list, row.id)
}

/// Constructs a default native localized value from English text.
#[must_use]
pub fn localized_name(text: impl Into<String>) -> LocalizedString {
    let mut value = LocalizedString::empty();
    value.set_text(0, text);
    value
}

/// Makes an empty list row with a deterministic struct id.
#[must_use]
pub fn empty_row(id: i32) -> GffStruct {
    GffStruct::new(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(kind: StructuredKind) -> GffRoot {
        let mut root = GffRoot::new(kind.file_type());
        root.put_value("Tag", GffValue::CExoString("sample".to_string()))
            .expect("tag");
        let mut row = GffStruct::new(42);
        row.put_value("ResRef", GffValue::ResRef("resource".to_string()))
            .expect("resref");
        root.put_value("Records", GffValue::List(vec![row]))
            .expect("records");
        root
    }

    #[test]
    fn clean_binary_and_json_sources_are_exactly_retained() {
        let context = NwnTextContext::english();
        for kind in [
            StructuredKind::Ifo,
            StructuredKind::Fac,
            StructuredKind::Jrl,
            StructuredKind::Dlg,
            StructuredKind::Itp,
            StructuredKind::Gui,
            StructuredKind::Ptm,
            StructuredKind::Ptt,
        ] {
            let root = sample(kind);
            let binary = {
                let mut output = std::io::Cursor::new(Vec::new());
                crate::gff::write_gff_root(&mut output, &root, context).expect("binary");
                output.into_inner()
            };
            let document = StructuredDocument::from_bytes(kind, &binary, context).expect("parse");
            assert_eq!(document.to_bytes().expect("binary bytes"), binary);

            let json = crate::gff::gff_root_to_json_bytes(&root).expect("json");
            let document =
                StructuredDocument::from_bytes(kind, &json, context).expect("parse json");
            assert_eq!(document.to_bytes().expect("json bytes"), json);
        }
    }

    #[test]
    fn typed_edit_has_an_exhaustive_inverse_and_preserves_unknown_fields() {
        let context = NwnTextContext::english();
        let mut document = StructuredDocument::from_root(
            StructuredKind::Jrl,
            sample(StructuredKind::Jrl),
            GffSourceEncoding::Json,
            context,
        )
        .expect("document");
        let before = document.root().clone();
        let inverse = document
            .apply_edit(StructuredEdit::SetField {
                path:  GffPath::root(),
                label: "Custom".to_string(),
                value: GffValue::Dword(7),
            })
            .expect("edit")
            .inverse;
        assert_ne!(&before, document.root());
        document.apply_inverse(&inverse).expect("inverse");
        assert_eq!(&before, document.root());
    }
}
