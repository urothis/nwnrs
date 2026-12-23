//! Shared native semantics for BIC player characters and UTC creature
//! blueprints.

use std::{cell::RefCell, collections::BTreeSet};

use crate::{
    encoding::NwnTextContext,
    gff::{
        GffDiagnostic, GffDocument, GffEdit, GffEditResult, GffFieldKind, GffInverse, GffPath,
        GffPathSegment, GffResourceResolver, GffRoot, GffSourceEncoding, GffStruct, GffValue,
        semantic::{
            LocalizedString, SemanticError, SemanticField, SemanticGffDocument,
            SemanticResourceReference, StableId, StableIdentityStore, duplicate_id_diagnostic,
            field_at, first_integer, first_localized, first_text, gff_result, integer_value,
            path_from_segments, project_fields, resolve_resource_references,
            source_resref_diagnostics,
        },
    },
};

/// Canonical GFF file type for a BIC player-character record.
pub const BIC_FILE_TYPE: &str = "BIC ";
/// Canonical GFF file type for a UTC creature blueprint.
pub const UTC_FILE_TYPE: &str = "UTC ";
/// NWN resource type id for BIC records.
pub const BIC_RESOURCE_TYPE: u16 = 2015;
/// NWN resource type id for UTC blueprints.
pub const UTC_RESOURCE_TYPE: u16 = 2027;

/// The two creature-family semantic document kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CreatureKind {
    /// Saved player-character record (`BIC `).
    Bic,
    /// Creature blueprint (`UTC `).
    Utc,
}

impl CreatureKind {
    /// Returns the four-byte GFF file type.
    #[must_use]
    pub const fn file_type(self) -> &'static str {
        match self {
            Self::Bic => BIC_FILE_TYPE,
            Self::Utc => UTC_FILE_TYPE,
        }
    }

    /// Returns the NWN resource type identifier.
    #[must_use]
    pub const fn resource_type(self) -> u16 {
        match self {
            Self::Bic => BIC_RESOURCE_TYPE,
            Self::Utc => UTC_RESOURCE_TYPE,
        }
    }

    /// Returns the stable semantic label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Bic => "BIC",
            Self::Utc => "UTC",
        }
    }
}

/// Indexed creature record (class, skill, feat, spell, equipment, or an
/// Enhanced Edition/custom list entry).
#[derive(Debug, Clone, PartialEq)]
pub struct CreatureRecordView {
    /// Stable identity for the lifetime of the semantic document.
    pub id:        StableId,
    /// Current authored index in its containing list.
    pub index:     usize,
    /// Native structure id.
    pub struct_id: i32,
    /// Path to the containing list.
    pub list_path: GffPath,
    /// Path to this record's structure.
    pub path:      GffPath,
    /// Complete recursive record fields, including unknown fields.
    pub fields:    Vec<SemanticField>,
    /// Exact native record retained for clients that need custom fields.
    pub raw:       GffStruct,
}

/// A list and its stable semantic rows.
#[derive(Debug, Clone, PartialEq)]
pub struct CreatureListView {
    /// Path to the list field.
    pub path:    GffPath,
    /// Authored list label.
    pub label:   String,
    /// Stable rows in authored list order.
    pub records: Vec<CreatureRecordView>,
}

/// Common identity fields exposed by creature workbenches.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CreatureIdentity {
    /// `TemplateResRef`, when present.
    pub template_res_ref: Option<String>,
    /// `Tag`, when present.
    pub tag:              Option<String>,
    /// `LocName`/`LocalizedName` retaining StrRef and overrides.
    pub localized_name:   Option<LocalizedString>,
    /// Numeric appearance row.
    pub appearance_type:  Option<i64>,
    /// Numeric race row.
    pub race:             Option<i64>,
    /// Numeric gender row.
    pub gender:           Option<i64>,
    /// Numeric phenotype row.
    pub phenotype:        Option<i64>,
    /// Numeric portrait row.
    pub portrait:         Option<i64>,
}

/// Complete native projection of a BIC or UTC root.
#[derive(Debug, Clone, PartialEq)]
pub struct CreatureProjection {
    /// Semantic family kind.
    pub kind:            CreatureKind,
    /// Current requested source encoding.
    pub source_encoding: GffSourceEncoding,
    /// File type retained by the root.
    pub file_type:       String,
    /// Typed identity summary.
    pub identity:        CreatureIdentity,
    /// Every field recursively projected from the root.
    pub fields:          Vec<SemanticField>,
    /// Every list recursively projected from the root.
    pub lists:           Vec<CreatureListView>,
    /// Non-blocking structural diagnostics.
    pub diagnostics:     Vec<GffDiagnostic>,
    /// Exact root snapshot for native callers that need a lossless fallback.
    pub root:            GffRoot,
}

/// Typed creature-family semantic edits.
#[derive(Debug, Clone, PartialEq)]
pub enum CreatureEdit {
    /// Set an existing field or explicitly create a missing field.
    SetField {
        /// Field path.
        path:  GffPath,
        /// Replacement native value.
        value: GffValue,
    },
    /// Remove a field.
    RemoveField {
        /// Field path.
        path: GffPath,
    },
    /// Update one localized override while retaining StrRef and other
    /// language entries.
    SetLocalizedField {
        /// Field path to a `CExoLocString`.
        path:            GffPath,
        /// Language/gender key.
        language_gender: i32,
        /// New inline text.
        text:            String,
    },
    /// Insert a structure into a list.
    InsertListEntry {
        /// List field path.
        path:  GffPath,
        /// Authored insertion index.
        index: usize,
        /// Structure to insert.
        entry: GffStruct,
    },
    /// Duplicate one existing list record.
    DuplicateListEntry {
        /// List field path.
        path:        GffPath,
        /// Source row index.
        index:       usize,
        /// Optional destination index.
        destination: Option<usize>,
    },
    /// Remove a list record.
    RemoveListEntry {
        /// List field path.
        path:  GffPath,
        /// Row index.
        index: usize,
    },
    /// Reorder a list record without changing its native struct id.
    MoveListEntry {
        /// List field path.
        path: GffPath,
        /// Source row index.
        from: usize,
        /// Destination row index after removal.
        to:   usize,
    },
    /// Apply a generic lossless GFF edit for an extension/Advanced GFF
    /// operation.
    Raw(GffEdit),
}

impl CreatureEdit {
    fn into_gff(self, root: &GffRoot) -> Result<GffEdit, SemanticError> {
        match self {
            Self::SetField {
                path,
                value,
            } => Ok(GffEdit::SetField {
                path,
                value,
            }),
            Self::RemoveField {
                path,
            } => Ok(GffEdit::RemoveField {
                path,
            }),
            Self::SetLocalizedField {
                path,
                language_gender,
                text,
            } => {
                let current = field_at(root, &path);
                let localized = match current.map(|field| field.value()) {
                    Some(GffValue::CExoLocString(value)) => {
                        let mut value = LocalizedString::from_gff(value);
                        value.set_text(language_gender, text);
                        value.to_gff()
                    }
                    Some(value) => {
                        return Err(SemanticError::new(format!(
                            "localized edit requires CExoLocString, found {:?}",
                            value.kind()
                        )))
                    }
                    None => {
                        let mut value = LocalizedString::empty();
                        value.set_text(language_gender, text);
                        value.to_gff()
                    }
                };
                Ok(GffEdit::SetField {
                    path,
                    value: GffValue::CExoLocString(localized),
                })
            }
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
                let Some(source) = list.get(index) else {
                    return Err(SemanticError::new(format!(
                        "list index {index} is out of range at {path}"
                    )));
                };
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

/// A source-aware semantic BIC/UTC document.
#[derive(Debug, Clone)]
pub struct CreatureDocument {
    document:           GffDocument,
    kind:               CreatureKind,
    requested_encoding: GffSourceEncoding,
    identities:         RefCell<StableIdentityStore>,
}

impl CreatureDocument {
    /// Parses a binary or canonical JSON creature source.
    pub fn from_bytes(
        kind: CreatureKind,
        bytes: impl AsRef<[u8]>,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        let document = gff_result(GffDocument::from_bytes(bytes, context))?;
        Self::from_document(kind, document)
    }

    /// Parses source bytes while asserting the encoding selected by the
    /// package/editor boundary. The source bytes remain retained by the
    /// underlying document for exact clean saves.
    pub fn from_bytes_with_context(
        kind: CreatureKind,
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

    /// Creates a semantic document around a native root.
    pub fn from_root(
        kind: CreatureKind,
        root: GffRoot,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        let document = gff_result(GffDocument::from_root(root, encoding, context))?;
        Self::from_document(kind, document)
    }

    /// Creates a new empty semantic document with a valid root.
    pub fn new(
        kind: CreatureKind,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        Self::from_root(kind, GffRoot::new(kind.file_type()), encoding, context)
    }

    fn from_document(kind: CreatureKind, document: GffDocument) -> Result<Self, SemanticError> {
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

    /// Returns the creature kind.
    #[must_use]
    pub const fn kind(&self) -> CreatureKind {
        self.kind
    }

    /// Returns the GFF document.
    #[must_use]
    pub fn document(&self) -> &GffDocument {
        &self.document
    }

    /// Mutably borrows the GFF document for package edits.
    pub fn document_mut(&mut self) -> &mut GffDocument {
        &mut self.document
    }

    /// Returns the root.
    #[must_use]
    pub fn root(&self) -> &GffRoot {
        self.document.root()
    }

    /// Mutably borrows the root.
    pub fn root_mut(&mut self) -> &mut GffRoot {
        self.document.root_mut()
    }

    /// Returns the requested output encoding.
    #[must_use]
    pub const fn encoding(&self) -> GffSourceEncoding {
        self.requested_encoding
    }

    /// Changes the output encoding without changing the authored root.
    pub fn set_encoding(&mut self, encoding: GffSourceEncoding) {
        self.requested_encoding = encoding;
    }

    /// Checks whether the root differs from its source baseline.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.document.is_dirty() || self.requested_encoding != self.document.source_encoding()
    }

    /// Serializes the current root in the requested encoding.
    pub fn to_bytes(&self) -> Result<Vec<u8>, SemanticError> {
        gff_result(self.document.to_bytes_as(self.requested_encoding))
    }

    /// Serializes the current root in an explicit encoding.
    pub fn to_bytes_as(&self, encoding: GffSourceEncoding) -> Result<Vec<u8>, SemanticError> {
        gff_result(self.document.to_bytes_as(encoding))
    }

    /// Marks successfully persisted bytes as the new source baseline.
    pub fn mark_saved(
        &mut self,
        bytes: impl AsRef<[u8]>,
        encoding: GffSourceEncoding,
    ) -> Result<(), SemanticError> {
        gff_result(self.document.mark_saved(bytes, encoding))?;
        self.requested_encoding = encoding;
        Ok(())
    }

    /// Reverts the root to its retained source baseline.
    pub fn revert(&mut self) -> Result<(), SemanticError> {
        gff_result(self.document.revert())?;
        self.requested_encoding = self.document.source_encoding();
        self.identities
            .borrow_mut()
            .clone_from(&StableIdentityStore::default());
        Ok(())
    }

    /// Replaces the root after a generic Advanced GFF change.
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
        Ok(())
    }

    /// Applies one typed mutation and returns its exhaustive native inverse.
    pub fn apply_edit(&mut self, edit: CreatureEdit) -> Result<GffEditResult, SemanticError> {
        let gff_edit = edit.into_gff(self.root())?;
        let result = gff_result(self.document.apply_edit(gff_edit))?;
        Ok(result)
    }

    /// Applies a previously returned inverse and returns the inverse of that
    /// operation for redo.
    pub fn apply_inverse(&mut self, inverse: &GffInverse) -> Result<GffEditResult, SemanticError> {
        gff_result(self.document.apply_inverse(inverse))
    }

    /// Validates the current root without silently repairing it.
    #[must_use]
    pub fn diagnostics(&self) -> Vec<GffDiagnostic> {
        diagnostics_for(self.kind, self.root())
    }

    /// Returns structural diagnostics plus a source-name/`TemplateResRef`
    /// mismatch diagnostic. The source is treated only as an identity hint.
    #[must_use]
    pub fn diagnostics_for_source(&self, source: &str) -> Vec<GffDiagnostic> {
        let mut diagnostics = self.diagnostics();
        diagnostics.extend(source_resref_diagnostics(
            self.root(),
            source,
            match self.kind {
                CreatureKind::Bic => "bic",
                CreatureKind::Utc => "utc",
            },
            &["TemplateResRef"],
            match self.kind {
                CreatureKind::Bic => "bic.resRef.mismatch",
                CreatureKind::Utc => "utc.resRef.mismatch",
            },
        ));
        diagnostics
    }

    /// Checks whether the root can be serialized as this creature kind.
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

    /// Projects all typed and unknown fields and stable indexed rows.
    #[must_use]
    pub fn projection(&self) -> CreatureProjection {
        let fields = project_fields(self.root());
        let lists = collect_lists(&self.root().root, &[], self.kind, &self.identities);
        CreatureProjection {
            kind: self.kind,
            source_encoding: self.requested_encoding,
            file_type: self.root().file_type.clone(),
            identity: identity_for(&self.root().root),
            fields,
            lists,
            diagnostics: self.diagnostics(),
            root: self.root().clone(),
        }
    }

    /// Resolves all resource-reference fields through a host-supplied graph.
    pub fn resolve_references<R: GffResourceResolver>(
        &self,
        resolver: &R,
    ) -> Vec<SemanticResourceReference> {
        resolve_resource_references(self.root(), resolver)
    }
}

impl SemanticGffDocument for CreatureDocument {
    fn gff_document(&self) -> &GffDocument {
        self.document()
    }

    fn gff_document_mut(&mut self) -> &mut GffDocument {
        self.document_mut()
    }
}

/// A UTC-specific semantic wrapper with a small, discoverable API.
#[derive(Debug, Clone)]
pub struct UtcDocument(CreatureDocument);

impl UtcDocument {
    /// Creates an empty UTC document.
    pub fn new(encoding: GffSourceEncoding) -> Result<Self, SemanticError> {
        CreatureDocument::new(CreatureKind::Utc, encoding, NwnTextContext::english()).map(Self)
    }

    /// Parses UTC bytes.
    pub fn from_bytes(
        bytes: impl AsRef<[u8]>,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        CreatureDocument::from_bytes(CreatureKind::Utc, bytes, context).map(Self)
    }

    /// Parses UTC bytes while asserting their source encoding.
    pub fn from_bytes_with_context(
        bytes: impl AsRef<[u8]>,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        CreatureDocument::from_bytes_with_context(CreatureKind::Utc, bytes, encoding, context)
            .map(Self)
    }

    /// Creates a UTC around a root.
    pub fn from_root(
        root: GffRoot,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        CreatureDocument::from_root(CreatureKind::Utc, root, encoding, context).map(Self)
    }

    /// Returns the shared creature document.
    #[must_use]
    pub fn as_creature(&self) -> &CreatureDocument {
        &self.0
    }

    /// Mutably borrows the shared creature document.
    pub fn as_creature_mut(&mut self) -> &mut CreatureDocument {
        &mut self.0
    }
}

impl std::ops::Deref for UtcDocument {
    type Target = CreatureDocument;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for UtcDocument {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl SemanticGffDocument for UtcDocument {
    fn gff_document(&self) -> &GffDocument {
        self.0.gff_document()
    }

    fn gff_document_mut(&mut self) -> &mut GffDocument {
        self.0.gff_document_mut()
    }
}

/// A BIC-specific semantic wrapper with a small, discoverable API.
#[derive(Debug, Clone)]
pub struct BicDocument(CreatureDocument);

impl BicDocument {
    /// Creates an empty BIC document.
    pub fn new(encoding: GffSourceEncoding) -> Result<Self, SemanticError> {
        CreatureDocument::new(CreatureKind::Bic, encoding, NwnTextContext::english()).map(Self)
    }

    /// Parses BIC bytes.
    pub fn from_bytes(
        bytes: impl AsRef<[u8]>,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        CreatureDocument::from_bytes(CreatureKind::Bic, bytes, context).map(Self)
    }

    /// Parses BIC bytes while asserting their source encoding.
    pub fn from_bytes_with_context(
        bytes: impl AsRef<[u8]>,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        CreatureDocument::from_bytes_with_context(CreatureKind::Bic, bytes, encoding, context)
            .map(Self)
    }

    /// Creates a BIC around a root.
    pub fn from_root(
        root: GffRoot,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        CreatureDocument::from_root(CreatureKind::Bic, root, encoding, context).map(Self)
    }

    /// Returns the shared creature document.
    #[must_use]
    pub fn as_creature(&self) -> &CreatureDocument {
        &self.0
    }

    /// Mutably borrows the shared creature document.
    pub fn as_creature_mut(&mut self) -> &mut CreatureDocument {
        &mut self.0
    }
}

impl std::ops::Deref for BicDocument {
    type Target = CreatureDocument;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for BicDocument {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl SemanticGffDocument for BicDocument {
    fn gff_document(&self) -> &GffDocument {
        self.0.gff_document()
    }

    fn gff_document_mut(&mut self) -> &mut GffDocument {
        self.0.gff_document_mut()
    }
}

/// Builder for native BIC/UTC constructors.
#[derive(Debug, Clone)]
pub struct CreatureConstructor {
    kind:             CreatureKind,
    encoding:         GffSourceEncoding,
    context:          NwnTextContext,
    template_res_ref: Option<String>,
    tag:              Option<String>,
    localized_name:   Option<LocalizedString>,
    appearance_type:  Option<i64>,
    race:             Option<i64>,
    gender:           Option<i64>,
    phenotype:        Option<i64>,
    class:            Option<(i64, i64)>,
}

impl CreatureConstructor {
    /// Creates a UTC constructor with English text defaults.
    #[must_use]
    pub fn utc(encoding: GffSourceEncoding) -> Self {
        Self::new(CreatureKind::Utc, encoding)
    }

    /// Creates a BIC constructor with English text defaults.
    #[must_use]
    pub fn bic(encoding: GffSourceEncoding) -> Self {
        Self::new(CreatureKind::Bic, encoding)
    }

    /// Creates a constructor for the selected family kind.
    #[must_use]
    pub fn new(kind: CreatureKind, encoding: GffSourceEncoding) -> Self {
        Self {
            kind,
            encoding,
            context: NwnTextContext::english(),
            template_res_ref: None,
            tag: None,
            localized_name: None,
            appearance_type: None,
            race: None,
            gender: None,
            phenotype: None,
            class: None,
        }
    }

    /// Sets the text encoding context used when writing the initial source.
    #[must_use]
    pub const fn with_context(mut self, context: NwnTextContext) -> Self {
        self.context = context;
        self
    }

    /// Sets `TemplateResRef`.
    #[must_use]
    pub fn with_template_res_ref(mut self, value: impl Into<String>) -> Self {
        self.template_res_ref = Some(value.into());
        self
    }

    /// Sets `Tag`.
    #[must_use]
    pub fn with_tag(mut self, value: impl Into<String>) -> Self {
        self.tag = Some(value.into());
        self
    }

    /// Sets the complete localized name.
    #[must_use]
    pub fn with_localized_name(mut self, value: LocalizedString) -> Self {
        self.localized_name = Some(value);
        self
    }

    /// Sets the localized name's active inline language text.
    #[must_use]
    pub fn with_name(mut self, text: impl Into<String>) -> Self {
        let mut value = LocalizedString::empty();
        value.set_text(0, text);
        self.localized_name = Some(value);
        self
    }

    /// Sets the appearance row.
    #[must_use]
    pub const fn with_appearance_type(mut self, value: i64) -> Self {
        self.appearance_type = Some(value);
        self
    }

    /// Sets the race row.
    #[must_use]
    pub const fn with_race(mut self, value: i64) -> Self {
        self.race = Some(value);
        self
    }

    /// Sets the gender row.
    #[must_use]
    pub const fn with_gender(mut self, value: i64) -> Self {
        self.gender = Some(value);
        self
    }

    /// Sets the phenotype row.
    #[must_use]
    pub const fn with_phenotype(mut self, value: i64) -> Self {
        self.phenotype = Some(value);
        self
    }

    /// Sets one class row and class level.
    #[must_use]
    pub const fn with_class(mut self, class: i64, level: i64) -> Self {
        self.class = Some((class, level));
        self
    }

    /// Builds a correctly typed neutral root.
    pub fn build(self) -> Result<CreatureDocument, SemanticError> {
        let mut root = GffRoot::new(self.kind.file_type());
        if let Some(value) = self.template_res_ref {
            root.put_value("TemplateResRef", GffValue::ResRef(value))
                .map_err(SemanticError::from)?;
        }
        if let Some(value) = self.tag {
            root.put_value("Tag", GffValue::CExoString(value))
                .map_err(SemanticError::from)?;
        }
        if let Some(value) = self.localized_name {
            root.put_value("LocName", GffValue::CExoLocString(value.to_gff()))
                .map_err(SemanticError::from)?;
        }
        put_optional_dword(&mut root, "Appearance_Type", self.appearance_type)?;
        put_optional_dword(&mut root, "Race", self.race)?;
        put_optional_dword(&mut root, "Gender", self.gender)?;
        put_optional_dword(&mut root, "Phenotype", self.phenotype)?;
        if let Some((class, level)) = self.class {
            let mut class_entry = GffStruct::new(0);
            let class = i32::try_from(class)
                .map_err(|_error| SemanticError::new("Class must fit a signed 32-bit value"))?;
            let level = i16::try_from(level).map_err(|_error| {
                SemanticError::new("ClassLevel must fit a signed 16-bit value")
            })?;
            class_entry
                .put_value("Class", GffValue::Int(class))
                .map_err(SemanticError::from)?;
            class_entry
                .put_value("ClassLevel", GffValue::Short(level))
                .map_err(SemanticError::from)?;
            root.put_value("ClassList", GffValue::List(vec![class_entry]))
                .map_err(SemanticError::from)?;
        } else {
            root.put_value("ClassList", GffValue::List(Vec::new()))
                .map_err(SemanticError::from)?;
        }
        for label in [
            "SkillList",
            "FeatList",
            "SpellList",
            "SpecAbilityList",
            "InventoryList",
            "Equip_ItemList",
        ] {
            root.put_value(label, GffValue::List(Vec::new()))
                .map_err(SemanticError::from)?;
        }
        CreatureDocument::from_root(self.kind, root, self.encoding, self.context)
    }
}

fn put_optional_dword(
    root: &mut GffRoot,
    label: &str,
    value: Option<i64>,
) -> Result<(), SemanticError> {
    if let Some(value) = value {
        let value = u32::try_from(value).map_err(|_error| {
            SemanticError::new(format!("{label} must fit an unsigned 32-bit value"))
        })?;
        root.put_value(label, GffValue::Dword(value))
            .map_err(SemanticError::from)?;
    }
    Ok(())
}

fn identity_for(root: &GffStruct) -> CreatureIdentity {
    CreatureIdentity {
        template_res_ref: first_text(root, &["TemplateResRef"]).map(ToOwned::to_owned),
        tag:              first_text(root, &["Tag"]).map(ToOwned::to_owned),
        localized_name:   first_localized(root, &["LocName", "LocalizedName"]),
        appearance_type:  first_integer(root, &["Appearance_Type", "AppearanceType", "Appearance"]),
        race:             first_integer(root, &["Race", "RaceId"]),
        gender:           first_integer(root, &["Gender", "GenderId"]),
        phenotype:        first_integer(root, &["Phenotype", "PhenotypeId"]),
        portrait:         first_integer(root, &["Portrait", "PortraitId", "PortraitID"]),
    }
}

fn collect_lists(
    structure: &GffStruct,
    prefix: &[GffPathSegment],
    kind: CreatureKind,
    identities: &RefCell<StableIdentityStore>,
) -> Vec<CreatureListView> {
    let mut lists = Vec::new();
    for (label, field) in structure.fields() {
        let mut field_segments = prefix.to_vec();
        field_segments.push(GffPathSegment::Field(label.clone()));
        match field.value() {
            GffValue::List(entries) => {
                let list_path = path_from_segments(&field_segments);
                let row_ids = identities
                    .borrow_mut()
                    .ids_for(kind.label(), &list_path, entries);
                let records = entries
                    .iter()
                    .enumerate()
                    .zip(row_ids.iter())
                    .map(|((index, entry), row_id)| {
                        let mut entry_segments = field_segments.clone();
                        entry_segments.push(GffPathSegment::ListIndex(index));
                        CreatureRecordView {
                            id: row_id.clone(),
                            index,
                            struct_id: entry.id,
                            list_path: list_path.clone(),
                            path: path_from_segments(&entry_segments),
                            fields: project_record_fields(entry, &entry_segments),
                            raw: entry.clone(),
                        }
                    })
                    .collect();
                lists.push(CreatureListView {
                    path: list_path,
                    label: label.clone(),
                    records,
                });
                for (index, entry) in entries.iter().enumerate() {
                    let mut entry_segments = field_segments.clone();
                    entry_segments.push(GffPathSegment::ListIndex(index));
                    lists.extend(collect_lists(entry, &entry_segments, kind, identities));
                }
            }
            GffValue::Struct(child) => {
                lists.extend(collect_lists(child, &field_segments, kind, identities));
            }
            _ => {}
        }
    }
    lists
}

fn project_record_fields(structure: &GffStruct, prefix: &[GffPathSegment]) -> Vec<SemanticField> {
    let mut fields = Vec::new();
    for (label, field) in structure.fields() {
        let mut segments = prefix.to_vec();
        segments.push(GffPathSegment::Field(label.clone()));
        let path = path_from_segments(&segments);
        fields.push(SemanticField {
            path:  path.clone(),
            label: label.clone(),
            kind:  field.kind(),
            value: field.value().clone(),
        });
        match field.value() {
            GffValue::Struct(child) => fields.extend(project_record_fields(child, &segments)),
            GffValue::List(entries) => {
                for (index, entry) in entries.iter().enumerate() {
                    let mut entry_segments = segments.clone();
                    entry_segments.push(GffPathSegment::ListIndex(index));
                    fields.extend(project_record_fields(entry, &entry_segments));
                }
            }
            _ => {}
        }
    }
    fields
}

fn list_at<'a>(root: &'a GffRoot, path: &GffPath) -> Option<&'a Vec<GffStruct>> {
    let field = field_at(root, path)?;
    match field.value() {
        GffValue::List(values) => Some(values),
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

fn diagnostics_for(kind: CreatureKind, root: &GffRoot) -> Vec<GffDiagnostic> {
    let mut diagnostics = Vec::new();
    if !root.file_type.eq_ignore_ascii_case(kind.file_type()) {
        diagnostics.push(
            GffDiagnostic::error(
                "creature.fileType",
                format!(
                    "expected file type {:?}, found {:?}",
                    kind.file_type(),
                    root.file_type
                ),
            )
            .at_path(GffPath::root()),
        );
    }
    for label in [
        "ClassList",
        "SkillList",
        "FeatList",
        "SpellList",
        "SpecAbilityList",
        "InventoryList",
        "Equip_ItemList",
    ] {
        if let Some(field) = root.root.get_field(label) {
            if field.kind() != GffFieldKind::List {
                diagnostics.push(
                    GffDiagnostic::error(
                        "creature.listType",
                        format!("{label} must be a GFF list, found {:?}", field.kind()),
                    )
                    .at_path(GffPath::field(label)),
                );
                continue;
            }
            let GffValue::List(entries) = field.value() else {
                continue;
            };
            let mut seen = BTreeSet::new();
            for entry in entries {
                if !seen.insert(entry.id) {
                    diagnostics.push(duplicate_id_diagnostic(GffPath::field(label), entry.id));
                }
            }
            if label.eq_ignore_ascii_case("ClassList") {
                for (index, entry) in entries.iter().enumerate() {
                    for required in ["Class", "ClassLevel"] {
                        if let Some(field) = entry.get_field(required)
                            && integer_value(field.value()).is_none()
                        {
                            diagnostics.push(
                                GffDiagnostic::error(
                                    "creature.classFieldType",
                                    format!("class row {index} field {required:?} is not numeric"),
                                )
                                .at_path(
                                    GffPath::field(label)
                                        .push_list_index(index)
                                        .push_field(required),
                                ),
                            );
                        }
                    }
                }
            }
        }
    }
    diagnostics
}
