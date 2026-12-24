//! Native semantics for Plot Manager (`PTM `) and Plot Template (`PTT `).

use std::collections::{BTreeSet, HashMap};

use crate::{
    encoding::NwnTextContext,
    gff::{
        GffDiagnostic, GffDocument, GffEdit, GffEditResult, GffInverse, GffPath,
        GffResourceReference, GffResourceResolver, GffRoot, GffSourceEncoding, GffStruct, GffValue,
        semantic::{
            LocalizedString, SemanticError, SemanticField, SemanticGffDocument,
            SemanticResourceReference, StableId, StructuredConstructorRequest, StructuredDocument,
            StructuredEdit, StructuredKind, StructuredProjection, first_integer, first_localized,
            first_text,
        },
    },
};

/// Canonical PTM GFF file type.
pub const PTM_FILE_TYPE: &str = "PTM ";
/// Canonical PTT GFF file type.
pub const PTT_FILE_TYPE: &str = "PTT ";
/// NWN resource-table id for PTM.
pub const PTM_RESOURCE_TYPE: u16 = 2065;
/// NWN resource-table id for PTT.
pub const PTT_RESOURCE_TYPE: u16 = 2066;

/// Alias for older editor clients.
pub type PlotSourceEncoding = GffSourceEncoding;
/// Compatibility alias for PTM adapters.
pub type PtmSourceEncoding = GffSourceEncoding;
/// Compatibility alias for PTT adapters.
pub type PttSourceEncoding = GffSourceEncoding;

/// Plot resource kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlotKind {
    /// Deployed module plot manager.
    Ptm,
    /// Reusable plot template.
    Ptt,
}

impl PlotKind {
    /// Returns canonical GFF type.
    #[must_use]
    pub const fn file_type(self) -> &'static str {
        match self {
            Self::Ptm => PTM_FILE_TYPE,
            Self::Ptt => PTT_FILE_TYPE,
        }
    }

    /// Returns lower-case resource key.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Ptm => "ptm",
            Self::Ptt => "ptt",
        }
    }

    /// Returns the short human-readable format label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Ptm => "PTM",
            Self::Ptt => "PTT",
        }
    }

    /// Returns numeric resource type.
    #[must_use]
    pub const fn resource_type(self) -> u16 {
        match self {
            Self::Ptm => PTM_RESOURCE_TYPE,
            Self::Ptt => PTT_RESOURCE_TYPE,
        }
    }
}

/// Ordered PTM/PTT list record.
#[derive(Debug, Clone, PartialEq)]
pub struct PlotRecordView {
    /// Stable identity.
    pub id:          StableId,
    /// List section label.
    pub section:     String,
    /// Authored index.
    pub index:       usize,
    /// GFF struct ID.
    pub struct_id:   i32,
    /// Optional semantic resource reference.
    pub res_ref:     Option<String>,
    /// Optional localized display name.
    pub name:        Option<LocalizedString>,
    /// Optional authored numeric ID.
    pub authored_id: Option<i64>,
    /// Complete row fields.
    pub fields:      Vec<SemanticField>,
    /// Exact row.
    pub raw:         GffStruct,
}

/// Complete native plot projection.
#[derive(Debug, Clone, PartialEq)]
pub struct PlotProjection {
    /// PTM/PTT kind.
    pub kind:        PlotKind,
    /// Generic recursive projection.
    pub core:        StructuredProjection,
    /// Ordered records in all known lists.
    pub records:     Vec<PlotRecordView>,
    /// All fields.
    pub fields:      Vec<SemanticField>,
    /// Diagnostics.
    pub diagnostics: Vec<GffDiagnostic>,
    /// Exact root.
    pub root:        GffRoot,
}

/// Typed plot edit vocabulary.
#[derive(Debug, Clone, PartialEq)]
pub enum PlotEdit {
    /// Generic field/list operation.
    Generic(StructuredEdit),
    /// Set one record field.
    SetRecordField {
        /// List path.
        list_path: GffPath,
        /// Record index.
        index:     usize,
        /// Field label.
        label:     String,
        /// Native value.
        value:     GffValue,
    },
    /// Insert a record.
    AddRecord {
        /// List path.
        list_path: GffPath,
        /// Insertion index.
        index:     Option<usize>,
        /// Native row.
        record:    GffStruct,
    },
    /// Remove one record.
    RemoveRecord {
        /// List path.
        list_path: GffPath,
        /// Record index.
        index:     usize,
    },
    /// Duplicate one record.
    DuplicateRecord {
        /// List path.
        list_path:   GffPath,
        /// Source index.
        index:       usize,
        /// Destination index.
        destination: Option<usize>,
    },
    /// Move one record without changing its struct id.
    MoveRecord {
        /// List path.
        list_path: GffPath,
        /// Source index.
        from:      usize,
        /// Destination after removal.
        to:        usize,
    },
    /// Low-level GFF operation.
    Raw(GffEdit),
}

/// Artifact mentioned by a plot deployment plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlotDeploymentArtifact {
    /// Authored resource reference.
    pub reference: GffResourceReference,
    /// GFF path where it was found.
    pub path:      GffPath,
    /// Whether the artifact is a direct or indirect plot dependency.
    pub role:      String,
}

/// Reviewable, deterministic plot deployment plan. Package coordinators own
/// target discovery and apply this plan atomically; `nwtypes` only describes
/// authored impact and never touches disk or archives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlotDeploymentPlan {
    /// Plot kind.
    pub kind:      PlotKind,
    /// Every explicit resource artifact referenced by the plot.
    pub artifacts: Vec<PlotDeploymentArtifact>,
    /// Native blockers found while planning.
    pub blockers:  Vec<GffDiagnostic>,
}

/// Native plot document.
#[derive(Debug, Clone)]
pub struct PlotDocument {
    document:           StructuredDocument,
    kind:               PlotKind,
    requested_encoding: GffSourceEncoding,
}

/// Builds a PTM or PTT plot. Sets both `Name` and `JournalName`, stores the
/// plot ID as a `ResRef` and puts the first cast role in `Cast_List`.
#[derive(Debug, Clone)]
pub struct PlotConstructor {
    kind:           PlotKind,
    encoding:       GffSourceEncoding,
    context:        NwnTextContext,
    res_ref:        Option<String>,
    localized_name: Option<LocalizedString>,
    journal_tag:    Option<String>,
    initial_role:   Option<String>,
}

impl PlotConstructor {
    /// Starts a neutral constructor for the selected plot kind and encoding.
    #[must_use]
    pub fn new(kind: PlotKind, encoding: GffSourceEncoding) -> Self {
        Self {
            kind,
            encoding,
            context: NwnTextContext::english(),
            res_ref: None,
            localized_name: None,
            journal_tag: None,
            initial_role: None,
        }
    }

    /// Starts a PTM constructor.
    #[must_use]
    pub fn ptm(encoding: GffSourceEncoding) -> Self {
        Self::new(PlotKind::Ptm, encoding)
    }

    /// Compatibility alias for callers that name constructors after the
    /// resource extension.
    #[must_use]
    pub fn new_ptm(encoding: GffSourceEncoding) -> Self {
        Self::ptm(encoding)
    }

    /// Starts a PTT constructor.
    #[must_use]
    pub fn ptt(encoding: GffSourceEncoding) -> Self {
        Self::new(PlotKind::Ptt, encoding)
    }

    /// Compatibility alias for callers that name constructors after the
    /// resource extension.
    #[must_use]
    pub fn new_ptt(encoding: GffSourceEncoding) -> Self {
        Self::ptt(encoding)
    }

    /// Supplies the text context used by the native GFF writer.
    #[must_use]
    pub const fn with_context(mut self, context: NwnTextContext) -> Self {
        self.context = context;
        self
    }

    /// Supplies the plot's authored `ResRef`.
    #[must_use]
    pub fn with_res_ref(mut self, value: impl Into<String>) -> Self {
        self.res_ref = Some(value.into());
        self
    }

    /// Supplies a complete localized plot name, retaining its StrRef and all
    /// language/gender entries.
    #[must_use]
    pub fn with_localized_name(mut self, value: LocalizedString) -> Self {
        self.localized_name = Some(value);
        self
    }

    /// Supplies an English/default inline plot name.
    #[must_use]
    pub fn with_name(mut self, value: impl Into<String>) -> Self {
        self.localized_name = Some(crate::gff::semantic::localized_name(value));
        self
    }

    /// Supplies the journal category/tag associated with the plot.
    #[must_use]
    pub fn with_journal_tag(mut self, value: impl Into<String>) -> Self {
        self.journal_tag = Some(value.into());
        self
    }

    /// Supplies an optional initial plot-giver cast role.
    #[must_use]
    pub fn with_initial_role(mut self, value: impl Into<String>) -> Self {
        self.initial_role = Some(value.into());
        self
    }

    /// Builds a typed, structurally valid PTM or PTT document.
    pub fn build(self) -> Result<PlotDocument, SemanticError> {
        let res_ref = self.res_ref.map(normalize_plot_res_ref).transpose()?;
        let journal_tag = self.journal_tag.map(normalize_journal_tag).transpose()?;
        let mut document = PlotDocument::new(self.kind, self.encoding, self.context)?;
        let root = document.root_mut();

        if let Some(value) = res_ref {
            root.put_value("ResRef", GffValue::ResRef(value))
                .map_err(SemanticError::from)?;
        }
        if let Some(name) = self.localized_name {
            let value = GffValue::CExoLocString(name.to_gff());
            root.put_value("Name", value.clone())
                .map_err(SemanticError::from)?;
            // The toolset stores the journal-facing display name separately;
            // retaining both fields is important for round trips and mirrors
            // the source format rather than inferring one at read time.
            root.put_value("JournalName", value)
                .map_err(SemanticError::from)?;
        }
        if let Some(value) = journal_tag {
            root.put_value("JournalTag", GffValue::CExoString(value))
                .map_err(SemanticError::from)?;
        }

        // `WizCreated` is a format-level discriminator used by the toolset:
        // templates are wizard-created, deployed managers are not.
        root.put_value(
            "WizCreated",
            GffValue::Byte(u8::from(matches!(self.kind, PlotKind::Ptt))),
        )
        .map_err(SemanticError::from)?;

        if let Some(role) = self
            .initial_role
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
        {
            let mut cast = GffStruct::new(0);
            cast.put_value("ID", GffValue::Dword(0))
                .map_err(SemanticError::from)?;
            cast.put_value("Name", GffValue::CExoString(role))
                .map_err(SemanticError::from)?;
            cast.put_value("ResRef", GffValue::ResRef(String::new()))
                .map_err(SemanticError::from)?;
            let Some(field) = root.root.get_field_mut("Cast_List") else {
                return Err(SemanticError::new(
                    "new plot root is missing the Cast_List container",
                ));
            };
            let GffValue::List(entries) = field.value_mut() else {
                return Err(SemanticError::new(
                    "new plot Cast_List container is not a list",
                ));
            };
            entries.push(cast);
        }

        Ok(document)
    }
}

/// Builds a plot document from the shared typed constructor request.
///
/// `StructuredConstructorRequest::tag` is interpreted as `JournalTag` for
/// plot resources because PTM/PTT's canonical identity is `ResRef` and the
/// journal association is the only tag-like field in the format.
pub fn plot_from_constructor_request(
    kind: PlotKind,
    encoding: GffSourceEncoding,
    request: StructuredConstructorRequest,
    context: NwnTextContext,
) -> Result<PlotDocument, SemanticError> {
    let StructuredConstructorRequest {
        res_ref,
        template_res_ref,
        tag,
        localized_name,
        fields,
    } = request;
    let mut constructor = PlotConstructor::new(kind, encoding).with_context(context);
    if let Some(value) = res_ref {
        constructor = constructor.with_res_ref(value);
    }
    if let Some(value) = localized_name {
        constructor = constructor.with_localized_name(value);
    }
    if let Some(value) = tag {
        constructor = constructor.with_journal_tag(value);
    }
    let mut document = constructor.build()?;
    if let Some(value) = template_res_ref {
        document
            .root_mut()
            .put_value("TemplateResRef", GffValue::ResRef(value))
            .map_err(SemanticError::from)?;
    }
    for (label, value) in fields {
        document
            .root_mut()
            .put_value(label, value)
            .map_err(SemanticError::from)?;
    }
    Ok(document)
}

/// Builds a PTM from a typed constructor request.
pub fn ptm_from_constructor_request(
    encoding: GffSourceEncoding,
    request: StructuredConstructorRequest,
    context: NwnTextContext,
) -> Result<PlotDocument, SemanticError> {
    plot_from_constructor_request(PlotKind::Ptm, encoding, request, context)
}

/// Builds a PTT from a typed constructor request.
pub fn ptt_from_constructor_request(
    encoding: GffSourceEncoding,
    request: StructuredConstructorRequest,
    context: NwnTextContext,
) -> Result<PlotDocument, SemanticError> {
    plot_from_constructor_request(PlotKind::Ptt, encoding, request, context)
}

fn normalize_plot_res_ref(value: String) -> Result<String, SemanticError> {
    let value = value.trim().to_ascii_lowercase();
    if value.is_empty() {
        return Err(SemanticError::new("plot ResRef cannot be empty"));
    }
    if value.len() > 16 {
        return Err(SemanticError::new(
            "plot ResRef cannot be longer than 16 characters",
        ));
    }
    if !value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    {
        return Err(SemanticError::new(
            "plot ResRef may contain only letters, numbers, underscores, and hyphens",
        ));
    }
    Ok(value)
}

fn normalize_journal_tag(value: String) -> Result<String, SemanticError> {
    let value = value.trim().to_owned();
    if value.is_empty() {
        return Err(SemanticError::new("plot JournalTag cannot be empty"));
    }
    if value.len() > 16 {
        return Err(SemanticError::new(
            "plot JournalTag cannot be longer than 16 characters",
        ));
    }
    if !value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    {
        return Err(SemanticError::new(
            "plot JournalTag may contain only letters, numbers, underscores, and hyphens",
        ));
    }
    Ok(value)
}

/// Compatibility name for a PTM document.
pub type PtmDocument = PlotDocument;
/// Compatibility name for a PTT document.
pub type PttDocument = PlotDocument;

impl PlotDocument {
    /// Creates a deployed PTM from an existing PTT source.
    ///
    /// The template remains an independent document. The returned PTM starts
    /// with the template's complete lossless GFF tree, including extension
    /// fields and authored list order, and changes only the format-owned
    /// deployment identity fields requested by the caller.
    pub fn ptm_from_template_bytes(
        source: &[u8],
        encoding: GffSourceEncoding,
        context: NwnTextContext,
        res_ref: impl Into<String>,
        name: Option<String>,
        journal_tag: Option<String>,
    ) -> Result<Self, SemanticError> {
        let template = Self::from_bytes(PlotKind::Ptt, source, context)?;
        let res_ref = normalize_plot_res_ref(res_ref.into())?;
        let journal_tag = journal_tag.map(normalize_journal_tag).transpose()?;
        let mut root = template.root().clone();
        root.file_type = PlotKind::Ptm.file_type().to_string();
        root.put_value("ResRef", GffValue::ResRef(res_ref))?;
        root.put_value("WizCreated", GffValue::Byte(0))?;
        if let Some(name) = name {
            let value =
                GffValue::CExoLocString(crate::gff::semantic::localized_name(name).to_gff());
            root.put_value("Name", value.clone())?;
            root.put_value("JournalName", value)?;
        }
        if let Some(tag) = journal_tag {
            root.put_value("JournalTag", GffValue::CExoString(tag))?;
        }
        Self::from_root(PlotKind::Ptm, root, encoding, context)
    }

    /// Creates an empty PTM through the native constructor.
    pub fn new_ptm(encoding: GffSourceEncoding) -> Result<Self, SemanticError> {
        PlotConstructor::ptm(encoding).build()
    }

    /// Creates an empty PTT through the native constructor.
    pub fn new_ptt(encoding: GffSourceEncoding) -> Result<Self, SemanticError> {
        PlotConstructor::ptt(encoding).build()
    }

    /// Parses binary or JSON PTM/PTT bytes.
    pub fn from_bytes(
        kind: PlotKind,
        bytes: impl AsRef<[u8]>,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        StructuredDocument::from_bytes(kind.into_structured(), bytes, context).map(|document| {
            let requested_encoding = document.encoding();
            Self {
                document,
                kind,
                requested_encoding,
            }
        })
    }

    /// Parses PTM/PTT bytes while asserting the source encoding supplied by
    /// the package/editor boundary.
    pub fn from_bytes_with_context(
        kind: PlotKind,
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

    /// Creates a plot around a native root.
    pub fn from_root(
        kind: PlotKind,
        root: GffRoot,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        StructuredDocument::from_root(kind.into_structured(), root, encoding, context).map(
            |document| Self {
                document,
                kind,
                requested_encoding: encoding,
            },
        )
    }

    /// Context-aware constructor retained for migrating adapters.
    pub fn from_root_with_context_and_root(
        kind: PlotKind,
        root: GffRoot,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
        _source_root: Option<&std::path::Path>,
    ) -> Result<Self, SemanticError> {
        Self::from_root(kind, root, encoding, context)
    }

    /// Creates a neutral plot root with all four standard lists.
    pub fn new(
        kind: PlotKind,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        StructuredDocument::new(kind.into_structured(), encoding, context).map(|document| Self {
            document,
            kind,
            requested_encoding: encoding,
        })
    }

    /// Creates a PTM or PTT from a typed native constructor request.
    pub fn from_constructor_request(
        kind: PlotKind,
        encoding: GffSourceEncoding,
        request: StructuredConstructorRequest,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        plot_from_constructor_request(kind, encoding, request, context)
    }

    /// Returns plot kind.
    #[must_use]
    pub const fn kind(&self) -> PlotKind {
        self.kind
    }

    /// Returns source-aware document.
    #[must_use]
    pub fn document(&self) -> &GffDocument {
        self.document.document()
    }

    /// Returns mutable source-aware document.
    pub fn document_mut(&mut self) -> &mut GffDocument {
        self.document.document_mut()
    }

    /// Returns root.
    #[must_use]
    pub fn root(&self) -> &GffRoot {
        self.document.root()
    }

    /// Returns mutable root.
    pub fn root_mut(&mut self) -> &mut GffRoot {
        self.document.root_mut()
    }

    /// Returns requested encoding.
    #[must_use]
    pub const fn encoding(&self) -> GffSourceEncoding {
        self.requested_encoding
    }

    /// Changes requested source encoding.
    pub fn set_encoding(&mut self, encoding: GffSourceEncoding) {
        self.requested_encoding = encoding;
    }

    /// Returns dirty state.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.document.is_dirty() || self.requested_encoding != self.document.encoding()
    }

    /// Validates only the non-negotiable plot file type.
    pub fn validate_for_save(&self) -> Result<(), SemanticError> {
        self.document.validate_for_save()
    }

    /// Serializes in the source encoding.
    pub fn to_bytes(&self) -> Result<Vec<u8>, SemanticError> {
        self.document.to_bytes_as(self.requested_encoding)
    }

    /// Serializes in explicit encoding.
    pub fn to_bytes_as(&self, encoding: GffSourceEncoding) -> Result<Vec<u8>, SemanticError> {
        self.document.to_bytes_as(encoding)
    }

    /// Marks persisted bytes as clean.
    pub fn mark_saved(
        &mut self,
        bytes: impl AsRef<[u8]>,
        encoding: GffSourceEncoding,
    ) -> Result<(), SemanticError> {
        self.document.mark_saved(bytes, encoding)?;
        self.requested_encoding = encoding;
        Ok(())
    }

    /// Reverts to original source.
    pub fn revert(&mut self) -> Result<(), SemanticError> {
        self.document.revert()?;
        self.requested_encoding = self.document.encoding();
        Ok(())
    }

    /// Replaces root after Advanced GFF edit.
    pub fn replace_root(&mut self, root: GffRoot) -> Result<(), SemanticError> {
        if !root.file_type.eq_ignore_ascii_case(self.kind.file_type()) {
            return Err(SemanticError::new(
                "plot root file type does not match plot kind",
            ));
        }
        *self.document.root_mut() = root;
        Ok(())
    }

    /// Applies typed plot edit and returns an exhaustive inverse.
    pub fn apply_edit(&mut self, edit: PlotEdit) -> Result<GffEditResult, SemanticError> {
        match edit {
            PlotEdit::Generic(edit) => self.document.apply_edit(edit),
            PlotEdit::Raw(edit) => self.document.apply_edit(StructuredEdit::Raw(edit)),
            PlotEdit::SetRecordField {
                list_path,
                index,
                label,
                value,
            } => self.document.apply_edit(StructuredEdit::SetFieldAt {
                path: list_path.push_list_index(index).push_field(label),
                value,
            }),
            PlotEdit::AddRecord {
                list_path,
                index,
                record,
            } => self.document.apply_edit(StructuredEdit::InsertListEntry {
                path:  list_path,
                index: index.unwrap_or(usize::MAX),
                entry: record,
            }),
            PlotEdit::RemoveRecord {
                list_path,
                index,
            } => self.document.apply_edit(StructuredEdit::RemoveListEntry {
                path: list_path,
                index,
            }),
            PlotEdit::DuplicateRecord {
                list_path,
                index,
                destination,
            } => self
                .document
                .apply_edit(StructuredEdit::DuplicateListEntry {
                    path: list_path,
                    index,
                    destination,
                }),
            PlotEdit::MoveRecord {
                list_path,
                from,
                to,
            } => self.document.apply_edit(StructuredEdit::MoveListEntry {
                path: list_path,
                from,
                to,
            }),
        }
    }

    /// Applies native inverse.
    pub fn apply_inverse(&mut self, inverse: &GffInverse) -> Result<GffEditResult, SemanticError> {
        self.document.apply_inverse(inverse)
    }

    /// Returns generic and plot-specific diagnostics.
    #[must_use]
    pub fn diagnostics(&self) -> Vec<GffDiagnostic> {
        let mut diagnostics = self.document.diagnostics();
        diagnostics.extend(plot_diagnostics(self.root(), self.kind));
        diagnostics
    }

    /// Projects plot lists and identity fields.
    #[must_use]
    pub fn projection(&self) -> PlotProjection {
        let core = self.document.projection();
        let records = core
            .lists
            .iter()
            .filter(|list| {
                matches!(
                    list.label.to_ascii_lowercase().as_str(),
                    "reslist" | "cast_list" | "prop_list" | "node_list"
                )
            })
            .flat_map(|list| {
                list.rows.iter().map(move |row| PlotRecordView {
                    id:          row.id.clone(),
                    section:     list.label.clone(),
                    index:       row.index,
                    struct_id:   row.struct_id,
                    res_ref:     first_text(&row.raw, &["ResRef", "Resource", "TemplateResRef"])
                        .map(ToOwned::to_owned),
                    name:        first_localized(&row.raw, &["Name", "LocalizedName"]),
                    authored_id: first_integer(&row.raw, &["ID", "NodeID", "Index"]),
                    fields:      row.fields.clone(),
                    raw:         row.raw.clone(),
                })
            })
            .collect();
        let diagnostics = self.diagnostics();
        PlotProjection {
            kind: self.kind,
            fields: core.fields.clone(),
            root: core.root.clone(),
            core,
            records,
            diagnostics,
        }
    }

    /// Resolves every plot resource reference.
    pub fn resolve_references<R: GffResourceResolver>(
        &self,
        resolver: &R,
    ) -> Vec<SemanticResourceReference> {
        crate::gff::semantic::resolve_resource_references(self.root(), resolver)
    }

    /// Builds a deterministic review plan from explicit resource references.
    pub fn plan_deployment(&self) -> PlotDeploymentPlan {
        plan_plot_deployment(self)
    }
}

impl SemanticGffDocument for PlotDocument {
    fn gff_document(&self) -> &GffDocument {
        self.document()
    }

    fn gff_document_mut(&mut self) -> &mut GffDocument {
        self.document_mut()
    }
}

impl PlotKind {
    const fn into_structured(self) -> StructuredKind {
        match self {
            Self::Ptm => StructuredKind::Ptm,
            Self::Ptt => StructuredKind::Ptt,
        }
    }
}

fn plot_diagnostics(root: &GffRoot, kind: PlotKind) -> Vec<GffDiagnostic> {
    let mut diagnostics = Vec::new();
    let lists = [
        ("ResList", "resource"),
        ("Cast_List", "cast"),
        ("Prop_List", "prop"),
        ("Node_List", "node"),
    ];
    let mut node_ids = BTreeSet::new();
    let mut prerequisites = HashMap::<i64, Vec<i64>>::new();
    for (canonical_label, section) in lists {
        let Some((actual_label, field)) = root
            .fields()
            .iter()
            .find(|(label, _)| label.eq_ignore_ascii_case(canonical_label))
        else {
            continue;
        };
        let GffValue::List(rows) = field.value() else {
            diagnostics.push(
                GffDiagnostic::error(
                    "plot.listType",
                    format!("{} must be a list for {:?}", actual_label, kind),
                )
                .at_path(GffPath::field(actual_label)),
            );
            continue;
        };

        let mut row_ids = BTreeSet::new();
        for (index, row) in rows.iter().enumerate() {
            let path = GffPath::field(actual_label).push_list_index(index);
            let authored_id = first_integer(row, &["ID", "NodeID", "ResourceID", "PropID"]);
            if section == "node" {
                if let Some(id) = authored_id {
                    if !node_ids.insert(id) {
                        diagnostics.push(
                            GffDiagnostic::warning(
                                "plot.duplicateNodeId",
                                format!("plot node ID {id} is duplicated"),
                            )
                            .at_path(path.clone()),
                        );
                    }
                } else {
                    diagnostics.push(
                        GffDiagnostic::warning(
                            "plot.missingNodeId",
                            "plot node has no authored ID",
                        )
                        .at_path(path.clone()),
                    );
                }
            } else if let Some(id) = authored_id
                && !row_ids.insert(id)
            {
                diagnostics.push(
                    GffDiagnostic::warning(
                        "plot.duplicateRecordId",
                        format!("plot {section} record ID {id} is duplicated"),
                    )
                    .at_path(path.clone()),
                );
            }

            for label in ["ResType", "ResourceType", "Type"] {
                if let Some(value) = first_integer(row, &[label])
                    && !(0..=i64::from(u16::MAX)).contains(&value)
                {
                    diagnostics.push(
                        GffDiagnostic::warning(
                            "plot.invalidResourceType",
                            format!("plot resource type {value} is outside the u16 range"),
                        )
                        .at_path(path.clone().push_field(label)),
                    );
                    break;
                }
            }

            if section == "node" {
                let Some(id) = authored_id else {
                    continue;
                };
                let mut targets = Vec::new();
                collect_integer_fields(
                    row,
                    &["Prerequisite", "PrerequisiteID", "ParentID", "Requires"],
                    &mut targets,
                );
                prerequisites.insert(id, targets);
            }
        }
    }

    for (node, targets) in &prerequisites {
        for target in targets {
            if !node_ids.contains(target) {
                diagnostics.push(GffDiagnostic::warning(
                    "plot.brokenPrerequisite",
                    format!("plot node {node} references missing prerequisite {target}"),
                ));
            }
        }
    }
    for node in prerequisites.keys().copied() {
        let mut visiting = BTreeSet::new();
        let mut visited = BTreeSet::new();
        if plot_node_has_cycle(node, &prerequisites, &mut visiting, &mut visited) {
            diagnostics.push(GffDiagnostic::warning(
                "plot.prerequisiteCycle",
                format!("plot prerequisites contain a cycle involving node {node}"),
            ));
            break;
        }
    }
    diagnostics
}

fn collect_integer_fields(structure: &GffStruct, labels: &[&str], values: &mut Vec<i64>) {
    for label in labels {
        let Some(field) = structure
            .fields()
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(label))
            .map(|(_, field)| field)
        else {
            continue;
        };
        if let Some(number) = crate::gff::semantic::integer_value(field.value()) {
            values.push(number);
        }
    }
}

fn plot_node_has_cycle(
    node: i64,
    graph: &HashMap<i64, Vec<i64>>,
    visiting: &mut BTreeSet<i64>,
    visited: &mut BTreeSet<i64>,
) -> bool {
    if visiting.contains(&node) {
        return true;
    }
    if visited.contains(&node) {
        return false;
    }
    visiting.insert(node);
    if graph
        .get(&node)
        .into_iter()
        .flatten()
        .any(|target| plot_node_has_cycle(*target, graph, visiting, visited))
    {
        return true;
    }
    visiting.remove(&node);
    visited.insert(node);
    false
}

/// Builds a deployment plan without mutating the source document.
#[must_use]
pub fn plan_plot_deployment(document: &PlotDocument) -> PlotDeploymentPlan {
    let mut artifacts = Vec::new();
    for field in crate::gff::semantic::project_fields(document.root()) {
        let GffValue::ResRef(value) = field.value else {
            continue;
        };
        if value.trim().is_empty() {
            continue;
        }
        let lower = field.label.to_ascii_lowercase();
        let role = if lower.contains("cast") {
            "cast"
        } else if lower.contains("prop") {
            "prop"
        } else if lower.contains("dialog") || lower.contains("conversation") {
            "conversation"
        } else if lower.contains("journal") {
            "journal"
        } else {
            "resource"
        };
        artifacts.push(PlotDeploymentArtifact {
            reference: GffResourceReference::new(value),
            path:      field.path,
            role:      role.to_string(),
        });
    }
    artifacts.sort_by(|left, right| {
        left.reference
            .normalized_resref()
            .cmp(&right.reference.normalized_resref())
            .then_with(|| left.path.to_string().cmp(&right.path.to_string()))
    });
    artifacts.dedup_by(|left, right| left.reference == right.reference && left.role == right.role);
    PlotDeploymentPlan {
        kind: document.kind,
        artifacts,
        blockers: document.diagnostics(),
    }
}

/// Validates a reviewed deployment plan. Actual multi-resource writes are
/// implemented by `nwpkg`, which owns package topology and atomic transactions;
/// this function is the native preflight boundary.
pub fn apply_plot_deployment(
    document: &PlotDocument,
    plan: &PlotDeploymentPlan,
) -> Result<(), SemanticError> {
    if plan.kind != document.kind {
        return Err(SemanticError::new(
            "plot deployment kind does not match document",
        ));
    }
    if !plan.blockers.is_empty() {
        return Err(SemanticError::new(
            "plot deployment is blocked by native diagnostics; package preflight must resolve them",
        ));
    }
    Ok(())
}

/// Convenience PTM constructor.
pub fn new_ptm(encoding: GffSourceEncoding) -> Result<PlotDocument, SemanticError> {
    PlotConstructor::ptm(encoding).build()
}

/// Parses PTM bytes with an explicit source-encoding assertion.
pub fn ptm_from_bytes_with_context(
    bytes: impl AsRef<[u8]>,
    encoding: GffSourceEncoding,
    context: NwnTextContext,
) -> Result<PlotDocument, SemanticError> {
    PlotDocument::from_bytes_with_context(PlotKind::Ptm, bytes, encoding, context)
}

/// Convenience PTT constructor.
pub fn new_ptt(encoding: GffSourceEncoding) -> Result<PlotDocument, SemanticError> {
    PlotConstructor::ptt(encoding).build()
}

/// Parses PTT bytes with an explicit source-encoding assertion.
pub fn ptt_from_bytes_with_context(
    bytes: impl AsRef<[u8]>,
    encoding: GffSourceEncoding,
    context: NwnTextContext,
) -> Result<PlotDocument, SemanticError> {
    PlotDocument::from_bytes_with_context(PlotKind::Ptt, bytes, encoding, context)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constructor_emits_canonical_ptt_fields_and_initial_role() {
        let mut name = LocalizedString::empty();
        name.set_text(0, "A Small Errand");
        name.set_text(1, "Une petite tâche");
        let document = PlotConstructor::ptt(GffSourceEncoding::Json)
            .with_res_ref(" Quest_Plot ")
            .with_localized_name(name.clone())
            .with_journal_tag("quest_main")
            .with_initial_role("  Plot Giver  ")
            .build()
            .expect("native PTT constructor");

        assert_eq!(document.kind(), PlotKind::Ptt);
        assert!(matches!(
            document.root().root.get_field("ResRef").map(|field| field.value()),
            Some(GffValue::ResRef(value)) if value == "quest_plot"
        ));
        assert!(matches!(
            document.root().root.get_field("JournalTag").map(|field| field.value()),
            Some(GffValue::CExoString(value)) if value == "quest_main"
        ));
        assert!(matches!(
            document
                .root()
                .root
                .get_field("WizCreated")
                .map(|field| field.value()),
            Some(GffValue::Byte(1))
        ));
        for label in ["Name", "JournalName"] {
            assert!(matches!(
                document.root().root.get_field(label).map(|field| field.value()),
                Some(GffValue::CExoLocString(value)) if value == &name.to_gff()
            ));
        }
        let cast = document
            .root()
            .root
            .get_field("Cast_List")
            .and_then(|field| match field.value() {
                GffValue::List(entries) => entries.first(),
                _ => None,
            })
            .expect("initial cast role");
        assert!(matches!(
            cast.get_field("Name").map(|field| field.value()),
            Some(GffValue::CExoString(value)) if value == "Plot Giver"
        ));
        assert!(matches!(
            cast.get_field("ResRef").map(|field| field.value()),
            Some(GffValue::ResRef(value)) if value.is_empty()
        ));
    }

    #[test]
    fn ptm_from_template_is_native_and_preserves_template_extensions() {
        let context = NwnTextContext::english();
        let mut template = PlotConstructor::ptt(GffSourceEncoding::Json)
            .with_res_ref("template")
            .with_name("Template")
            .build()
            .expect("PTT template");
        template
            .root_mut()
            .put_value("CustomField", GffValue::Int(47))
            .expect("custom extension");
        let source = template.to_bytes().expect("template bytes");

        let deployed = PlotDocument::ptm_from_template_bytes(
            &source,
            GffSourceEncoding::Binary,
            context,
            "deployed",
            Some("Deployed Plot".to_string()),
            Some("journal_tag".to_string()),
        )
        .expect("native PTM deployment");

        assert_eq!(deployed.kind(), PlotKind::Ptm);
        assert_eq!(deployed.root().file_type, "PTM ");
        assert!(matches!(
            deployed
                .root()
                .root
                .get_field("CustomField")
                .map(|field| field.value()),
            Some(GffValue::Int(47))
        ));
        assert!(matches!(
            deployed
                .root()
                .root
                .get_field("WizCreated")
                .map(|field| field.value()),
            Some(GffValue::Byte(0))
        ));
        let bytes = deployed.to_bytes().expect("binary PTM bytes");
        assert!(!bytes.starts_with(b"{"));
    }

    #[test]
    fn constructor_rejects_invalid_plot_resref() {
        let result = PlotConstructor::ptm(GffSourceEncoding::Json)
            .with_res_ref("not a valid resref")
            .build();
        assert!(result.is_err());
    }
}
