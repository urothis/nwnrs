//! Native semantics for faction matrices (`FAC ` / `repute.fac`).

use std::collections::BTreeSet;

use crate::{
    encoding::NwnTextContext,
    gff::{
        GffDiagnostic, GffDocument, GffEdit, GffEditResult, GffInverse, GffPath,
        GffResourceResolver, GffRoot, GffSourceEncoding, GffStruct, GffValue,
        semantic::{
            LocalizedString, SemanticError, SemanticField, SemanticGffDocument,
            SemanticResourceReference, StableId, StructuredConstructorRequest, StructuredDocument,
            StructuredEdit, StructuredKind, StructuredProjection, first_integer, first_localized,
            gff_result,
        },
    },
};

/// Canonical GFF file type for faction data.
pub const FAC_FILE_TYPE: &str = "FAC ";
/// NWN resource-table id for faction data.
pub const FAC_RESOURCE_TYPE: u16 = 2038;

/// Alias for older editor clients.
pub type FacSourceEncoding = GffSourceEncoding;

const STANDARD_FACTIONS: [&str; 5] = ["Player", "Hostile", "Commoner", "Merchant", "Defender"];

/// Typed faction identity. The stored faction id remains its list index; `id`
/// is a document-local stable identity for selection.
#[derive(Debug, Clone, PartialEq)]
pub struct FactionView {
    /// Stable ID within this document.
    pub id:        StableId,
    /// Authored faction index.
    pub index:     usize,
    /// Native row struct id.
    pub struct_id: i32,
    /// Authored localized faction name.
    pub name:      Option<LocalizedString>,
    /// Parent faction index.
    pub parent:    Option<i64>,
    /// Global flag.
    pub global:    Option<i64>,
    /// Engine-protected standard row.
    pub standard:  bool,
    /// Complete row field projection.
    pub fields:    Vec<SemanticField>,
    /// Exact native row.
    pub raw:       GffStruct,
}

/// Directed faction reputation edge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReputationView {
    /// Source faction index.
    pub source:   usize,
    /// Target faction index.
    pub target:   usize,
    /// Authored reputation value.
    pub value:    Option<i64>,
    /// Whether this edge is explicitly authored in the source.
    pub authored: bool,
}

/// A documented faction reference found outside the FAC matrix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactionReferenceView {
    /// Resource-local semantic location.
    pub location:      String,
    /// Authored faction list index.
    pub faction_index: usize,
}

/// Complete faction projection with source/target matrix orientation.
#[derive(Debug, Clone, PartialEq)]
pub struct FacProjection {
    /// Generic recursive lossless projection.
    pub core:        StructuredProjection,
    /// Ordered factions.
    pub factions:    Vec<FactionView>,
    /// Directed source-to-target reputation entries.
    pub matrix:      Vec<ReputationView>,
    /// All fields, including unknown extensions.
    pub fields:      Vec<SemanticField>,
    /// Domain diagnostics.
    pub diagnostics: Vec<GffDiagnostic>,
    /// Exact current root.
    pub root:        GffRoot,
}

/// Reviewed faction reindex plan. Package-owned blueprint/GIT references are
/// discovered and migrated by `nwpkg`; this native plan describes the exact
/// matrix transformation that must accompany that transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FacReindexPlan {
    /// New-position to old-position order.
    pub order:    Vec<usize>,
    /// Old-index to new-index mapping.
    pub mapping:  Vec<usize>,
    /// Native blockers.
    pub blockers: Vec<GffDiagnostic>,
}

/// Reviewed custom-faction deletion plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FacDeletePlan {
    /// Faction index to remove.
    pub index:       usize,
    /// Replacement index before deletion.
    pub replacement: usize,
    /// Old-index to new-index mapping.
    pub mapping:     Vec<usize>,
    /// Native blockers.
    pub blockers:    Vec<GffDiagnostic>,
}

/// Typed faction mutations. `Raw` and `Generic` operations remain available so
/// Advanced GFF can express data outside the documented dialect.
#[derive(Debug, Clone, PartialEq)]
pub enum FacEdit {
    /// Generic structured field/list edit.
    Generic(StructuredEdit),
    /// Set a directed reputation edge, creating a sparse row when absent.
    SetReputation {
        /// Source faction index.
        source: usize,
        /// Target faction index.
        target: usize,
        /// Value in the engine's 0..=100 range.
        value:  u8,
    },
    /// Add a custom faction with initial directed reputations.
    AddFaction {
        /// Localized faction name.
        name:        LocalizedString,
        /// Parent faction index.
        parent:      usize,
        /// Global flag.
        global:      bool,
        /// Initial target/value edges.
        reputations: Vec<(usize, u8)>,
    },
    /// Reindex all factions using a complete old-index order.
    Reindex {
        /// New order, containing every old index exactly once.
        order: Vec<usize>,
    },
    /// Delete a custom faction and redirect references to a replacement.
    Delete {
        /// Faction index to remove.
        index:       usize,
        /// Existing replacement index.
        replacement: usize,
    },
    /// Direct low-level GFF edit.
    Raw(GffEdit),
}

/// Native constructor for a canonical FAC document.
///
/// FAC has no standalone resource-reference identity. The engine assigns
/// special meaning to its first five rows, so construction always starts with
/// those rows in their canonical order and applies optional authored fields on
/// top. Structural edits remain explicit `FacEdit` operations.
#[derive(Debug, Clone)]
pub struct FacConstructor {
    encoding:       GffSourceEncoding,
    context:        NwnTextContext,
    localized_name: Option<LocalizedString>,
    tag:            Option<String>,
    fields:         Vec<(String, GffValue)>,
}

impl FacConstructor {
    /// Starts a canonical FAC constructor.
    #[must_use]
    pub fn new(encoding: GffSourceEncoding) -> Self {
        Self {
            encoding,
            context: NwnTextContext::english(),
            localized_name: None,
            tag: None,
            fields: Vec::new(),
        }
    }

    /// Supplies the text context used by the native GFF writer.
    #[must_use]
    pub const fn with_context(mut self, context: NwnTextContext) -> Self {
        self.context = context;
        self
    }

    /// Overrides the canonical Player row's localized name.
    #[must_use]
    pub fn with_localized_name(mut self, value: LocalizedString) -> Self {
        self.localized_name = Some(value);
        self
    }

    /// Overrides the canonical Player row's English/default name.
    #[must_use]
    pub fn with_name(mut self, value: impl Into<String>) -> Self {
        self.localized_name = Some(crate::gff::semantic::localized_name(value));
        self
    }

    /// Adds an optional root tag field.
    #[must_use]
    pub fn with_tag(mut self, value: impl Into<String>) -> Self {
        self.tag = Some(value.into());
        self
    }

    /// Adds a correctly typed root extension field.
    #[must_use]
    pub fn with_field(mut self, label: impl Into<String>, value: GffValue) -> Self {
        self.fields.push((label.into(), value));
        self
    }

    /// Builds the canonical FAC document.
    pub fn build(self) -> Result<FacDocument, SemanticError> {
        FacDocument::from_constructor_request(
            self.encoding,
            StructuredConstructorRequest {
                localized_name: self.localized_name,
                tag: self.tag,
                fields: self.fields,
                ..StructuredConstructorRequest::new()
            },
            self.context,
        )
    }
}

/// Source-aware FAC document.
#[derive(Debug, Clone)]
pub struct FacDocument(StructuredDocument);

impl FacDocument {
    /// Parses binary or canonical JSON FAC bytes.
    pub fn from_bytes(
        bytes: impl AsRef<[u8]>,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        StructuredDocument::from_bytes(StructuredKind::Fac, bytes, context).map(Self)
    }

    /// Parses FAC bytes while asserting the source encoding supplied by the
    /// package/editor boundary.
    pub fn from_bytes_with_context(
        bytes: impl AsRef<[u8]>,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        let document = Self::from_bytes(bytes, context)?;
        if document.encoding() != encoding {
            return Err(SemanticError::new(format!(
                "FAC source encoding is {}, expected {}",
                document.encoding(),
                encoding
            )));
        }
        Ok(document)
    }

    /// Creates a FAC around a native root.
    pub fn from_root(
        root: GffRoot,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        StructuredDocument::from_root(StructuredKind::Fac, root, encoding, context).map(Self)
    }

    /// Context-aware constructor retained for migrating adapters. Package and
    /// installation resolution is outside `nwtypes`.
    pub fn from_root_with_context_and_root(
        root: GffRoot,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
        _source_root: Option<&std::path::Path>,
    ) -> Result<Self, SemanticError> {
        Self::from_root(root, encoding, context)
    }

    /// Creates a neutral FAC with the five engine rows.
    pub fn new(
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        let mut root = GffRoot::new(FAC_FILE_TYPE);
        let mut rows = Vec::with_capacity(STANDARD_FACTIONS.len());
        for (index, name) in STANDARD_FACTIONS.iter().enumerate() {
            let struct_id = i32::try_from(index)
                .map_err(|_error| SemanticError::new("FAC standard faction ID is too large"))?;
            let faction_id = u32::try_from(index)
                .map_err(|_error| SemanticError::new("FAC standard faction index is too large"))?;
            let mut row = GffStruct::new(struct_id);
            let mut localized = LocalizedString::empty();
            localized.set_text(0, *name);
            row.put_value("FactionName", GffValue::CExoLocString(localized.to_gff()))
                .map_err(SemanticError::from)?;
            row.put_value("FactionParentID", GffValue::Dword(faction_id))
                .map_err(SemanticError::from)?;
            row.put_value("FactionGlobal", GffValue::Byte(1))
                .map_err(SemanticError::from)?;
            row.put_value("FactionRepList", GffValue::List(Vec::new()))
                .map_err(SemanticError::from)?;
            rows.push(row);
        }
        root.put_value("FactionList", GffValue::List(rows))
            .map_err(SemanticError::from)?;
        Self::from_root(root, encoding, context)
    }

    /// Creates a FAC from the shared constructor request.
    pub fn from_constructor_request(
        encoding: GffSourceEncoding,
        request: StructuredConstructorRequest,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        // A constructor must always produce the canonical engine rows.  The
        // generic request then supplies additional authored root fields.
        let mut document = Self::new(encoding, context)?;
        let root = document.root_mut();
        if let Some(name) = request.localized_name
            && let Some(row) = faction_rows_mut(root)?.first_mut()
        {
            row.put_value("FactionName", GffValue::CExoLocString(name.to_gff()))
                .map_err(SemanticError::from)?;
        }
        if let Some(tag) = request.tag {
            root.put_value("Tag", GffValue::CExoString(tag))
                .map_err(SemanticError::from)?;
        }
        for (label, value) in request.fields {
            root.put_value(label, value).map_err(SemanticError::from)?;
        }
        Ok(document)
    }

    /// Returns the source-aware document.
    #[must_use]
    pub fn document(&self) -> &GffDocument {
        self.0.document()
    }

    /// Returns mutable source-aware document access.
    pub fn document_mut(&mut self) -> &mut GffDocument {
        self.0.document_mut()
    }

    /// Returns the root.
    #[must_use]
    pub fn root(&self) -> &GffRoot {
        self.0.root()
    }

    /// Returns mutable root access.
    pub fn root_mut(&mut self) -> &mut GffRoot {
        self.0.root_mut()
    }

    /// Replaces the root after a raw GFF edit.
    pub fn replace_root(&mut self, root: GffRoot) -> Result<(), SemanticError> {
        self.0.replace_root(root)
    }

    /// Returns requested encoding.
    #[must_use]
    pub const fn encoding(&self) -> GffSourceEncoding {
        self.0.encoding()
    }

    /// Changes requested output encoding.
    pub fn set_encoding(&mut self, encoding: GffSourceEncoding) {
        self.0.set_encoding(encoding);
    }

    /// Checks whether source data or output encoding changed.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.0.is_dirty()
    }

    /// Validates only the non-negotiable FAC file type.
    pub fn validate_for_save(&self) -> Result<(), SemanticError> {
        self.0.validate_for_save()
    }

    /// Serializes in the requested encoding.
    pub fn to_bytes(&self) -> Result<Vec<u8>, SemanticError> {
        self.0.to_bytes()
    }

    /// Serializes in an explicit encoding.
    pub fn to_bytes_as(&self, encoding: GffSourceEncoding) -> Result<Vec<u8>, SemanticError> {
        self.0.to_bytes_as(encoding)
    }

    /// Marks persisted bytes as the source baseline.
    pub fn mark_saved(
        &mut self,
        bytes: impl AsRef<[u8]>,
        encoding: GffSourceEncoding,
    ) -> Result<(), SemanticError> {
        self.0.mark_saved(bytes, encoding)
    }

    /// Reverts to the source baseline.
    pub fn revert(&mut self) -> Result<(), SemanticError> {
        self.0.revert()
    }

    /// Applies a typed faction edit and returns a complete inverse.
    pub fn apply_edit(&mut self, edit: FacEdit) -> Result<GffEditResult, SemanticError> {
        let mut candidate = self.clone();
        let result = candidate.apply_edit_inner(edit)?;
        *self = candidate;
        Ok(result)
    }

    fn apply_edit_inner(&mut self, edit: FacEdit) -> Result<GffEditResult, SemanticError> {
        match edit {
            FacEdit::Generic(edit) => self.0.apply_edit(edit),
            FacEdit::Raw(edit) => gff_result(self.0.document_mut().apply_edit(edit)),
            FacEdit::SetReputation {
                source,
                target,
                value,
            } => self.set_reputation(source, target, value),
            FacEdit::AddFaction {
                name,
                parent,
                global,
                reputations,
            } => self.add_faction(name, parent, global, reputations),
            FacEdit::Reindex {
                order,
            } => self.reindex(order),
            FacEdit::Delete {
                index,
                replacement,
            } => self.delete_faction(index, replacement),
        }
    }

    /// Applies a native inverse.
    pub fn apply_inverse(&mut self, inverse: &GffInverse) -> Result<GffEditResult, SemanticError> {
        self.0.apply_inverse(inverse)
    }

    /// Returns the typed faction/matrix projection.
    #[must_use]
    pub fn projection(&self) -> FacProjection {
        let core = self.0.projection();
        let factions = faction_rows(self.root(), &core);
        let matrix = reputation_matrix(self.root());
        let diagnostics = self.diagnostics();
        FacProjection {
            fields: core.fields.clone(),
            root: core.root.clone(),
            core,
            factions,
            matrix,
            diagnostics,
        }
    }

    /// Returns non-blocking faction diagnostics.
    #[must_use]
    pub fn diagnostics(&self) -> Vec<GffDiagnostic> {
        let mut diagnostics = self.0.diagnostics();
        let Some(rows) = faction_rows_ref(self.root()) else {
            return diagnostics;
        };
        for (index, row) in rows.iter().enumerate() {
            if let Some(parent) = first_integer(row, &["FactionParentID", "ParentID"])
                && (parent < 0 || parent >= rows.len() as i64)
            {
                diagnostics.push(
                    GffDiagnostic::warning(
                        "fac.parentIndex",
                        format!(
                            "faction {index} has parent index {parent} outside the faction list"
                        ),
                    )
                    .at_path(GffPath::field("FactionList")),
                );
            }
            if let Some(field) = find_field_ci(row, "FactionRepList") {
                if let GffValue::List(entries) = field.value() {
                    let mut targets = BTreeSet::new();
                    for entry in entries {
                        if let Some(target) = first_integer(entry, &["FactionID", "TargetID"])
                            && !targets.insert(target)
                        {
                            diagnostics.push(GffDiagnostic::warning(
                                "fac.duplicateReputation",
                                format!(
                                    "faction {index} contains duplicate reputation target {target}"
                                ),
                            ));
                        }
                        if let Some(value) =
                            first_integer(entry, &["FactionRep", "Reputation", "Rep", "Value"])
                            && !(0..=100).contains(&value)
                        {
                            diagnostics.push(GffDiagnostic::warning(
                                "fac.reputationRange",
                                format!(
                                    "faction {index} contains reputation {value} outside 0..=100"
                                ),
                            ));
                        }
                    }
                } else {
                    diagnostics.push(GffDiagnostic::error(
                        "fac.reputationType",
                        format!("faction {index} FactionRepList is not a list"),
                    ));
                }
            }
        }
        diagnostics
    }

    /// Builds a reviewed custom-reindex plan without changing the root.
    pub fn plan_reindex(&self, order: Vec<usize>) -> Result<FacReindexPlan, SemanticError> {
        let rows = faction_rows_ref(self.root())
            .ok_or_else(|| SemanticError::new("FAC FactionList is missing or not a list"))?;
        validate_order(&order, rows.len())?;
        let mut mapping = vec![usize::MAX; order.len()];
        for (new_index, old_index) in order.iter().copied().enumerate() {
            *mapping.get_mut(old_index).ok_or_else(|| {
                SemanticError::new("FAC reindex order contains an invalid index")
            })? = new_index;
        }
        Ok(FacReindexPlan {
            order,
            mapping,
            blockers: self.diagnostics(),
        })
    }

    /// Builds a reviewed custom-deletion plan without changing the root.
    pub fn plan_delete(
        &self,
        index: usize,
        replacement: usize,
    ) -> Result<FacDeletePlan, SemanticError> {
        let rows = faction_rows_ref(self.root())
            .ok_or_else(|| SemanticError::new("FAC FactionList is missing or not a list"))?;
        if index < STANDARD_FACTIONS.len() {
            return Err(SemanticError::new(
                "canonical FAC factions cannot be deleted",
            ));
        }
        if index >= rows.len() || replacement >= rows.len() || replacement == index {
            return Err(SemanticError::new(
                "FAC replacement faction index is invalid",
            ));
        }
        let mut mapping = vec![usize::MAX; rows.len()];
        for (old_index, mapped_index) in mapping.iter_mut().enumerate() {
            *mapped_index = if old_index == index {
                if replacement < index {
                    replacement
                } else {
                    replacement - 1
                }
            } else if old_index > index {
                old_index - 1
            } else {
                old_index
            };
        }
        Ok(FacDeletePlan {
            index,
            replacement,
            mapping,
            blockers: self.diagnostics(),
        })
    }

    /// Resolves resource references through the caller-owned graph.
    pub fn resolve_references<R: GffResourceResolver>(
        &self,
        resolver: &R,
    ) -> Vec<SemanticResourceReference> {
        self.0.resolve_references(resolver)
    }

    fn set_reputation(
        &mut self,
        source: usize,
        target: usize,
        value: u8,
    ) -> Result<GffEditResult, SemanticError> {
        if value > 100 {
            return Err(SemanticError::new(
                "FAC reputation must be between 0 and 100",
            ));
        }
        let path = GffPath::field("FactionList");
        let rows = faction_rows_ref(self.root())
            .ok_or_else(|| SemanticError::new("FAC FactionList is missing or not a list"))?;
        if source >= rows.len() || target >= rows.len() {
            return Err(SemanticError::new(
                "FAC reputation faction index is out of range",
            ));
        }
        let mut updated = rows.to_vec();
        let row = updated
            .get_mut(source)
            .ok_or_else(|| SemanticError::new("FAC reputation faction index is out of range"))?;
        let target_id = i64::try_from(target)
            .map_err(|_error| SemanticError::new("FAC target index exceeds integer range"))?;
        let rep_label =
            find_field_label(row, "FactionRepList").unwrap_or_else(|| "FactionRepList".to_string());
        let entries = match row.get_field_mut(&rep_label).map(|field| field.value_mut()) {
            Some(GffValue::List(entries)) => entries,
            Some(_) => return Err(SemanticError::new("FAC FactionRepList is not a list")),
            None => {
                row.put_value(&rep_label, GffValue::List(Vec::new()))
                    .map_err(SemanticError::from)?;
                match row.get_field_mut(&rep_label).map(|field| field.value_mut()) {
                    Some(GffValue::List(entries)) => entries,
                    _ => {
                        return Err(SemanticError::new(
                            "FAC FactionRepList could not be created",
                        ))
                    }
                }
            }
        };
        if let Some(rep) = entries
            .iter_mut()
            .find(|entry| first_integer(entry, &["FactionID", "TargetID"]) == Some(target_id))
        {
            let label = find_field_label_any(rep, &["FactionRep", "Reputation", "Rep", "Value"])
                .unwrap_or_else(|| "FactionRep".to_string());
            let old = rep
                .get_field(&label)
                .map(|field| field.value().clone())
                .unwrap_or(GffValue::Dword(0));
            let replacement = numeric_like(&old, i64::from(value))?;
            rep.put_value(label, replacement)
                .map_err(SemanticError::from)?;
        } else {
            let mut rep = GffStruct::new(next_id(entries));
            rep.put_value(
                "FactionID",
                GffValue::Dword(u32::try_from(target).map_err(|_error| {
                    SemanticError::new("FAC target index exceeds Dword range")
                })?),
            )
            .map_err(SemanticError::from)?;
            rep.put_value("FactionRep", GffValue::Dword(u32::from(value)))
                .map_err(SemanticError::from)?;
            entries.push(rep);
        }
        replace_list(self, path, updated)
    }

    fn add_faction(
        &mut self,
        name: LocalizedString,
        parent: usize,
        global: bool,
        reputations: Vec<(usize, u8)>,
    ) -> Result<GffEditResult, SemanticError> {
        let old = faction_rows_ref(self.root())
            .ok_or_else(|| SemanticError::new("FAC FactionList is missing or not a list"))?;
        let index = old.len();
        if parent >= index && index != 0 {
            return Err(SemanticError::new(
                "FAC parent faction index is out of range",
            ));
        }
        let mut row = GffStruct::new(next_id(old));
        row.put_value("FactionName", GffValue::CExoLocString(name.to_gff()))
            .map_err(SemanticError::from)?;
        row.put_value(
            "FactionParentID",
            GffValue::Dword(
                u32::try_from(parent)
                    .map_err(|_error| SemanticError::new("FAC parent index exceeds Dword range"))?,
            ),
        )
        .map_err(SemanticError::from)?;
        row.put_value("FactionGlobal", GffValue::Byte(u8::from(global)))
            .map_err(SemanticError::from)?;
        let mut reps = Vec::new();
        for (target, value) in reputations {
            if target > index || value > 100 {
                return Err(SemanticError::new("FAC initial reputation is out of range"));
            }
            let mut rep = GffStruct::new(next_id(&reps));
            rep.put_value(
                "FactionID",
                GffValue::Dword(u32::try_from(target).map_err(|_error| {
                    SemanticError::new("FAC target index exceeds Dword range")
                })?),
            )
            .map_err(SemanticError::from)?;
            rep.put_value("FactionRep", GffValue::Dword(u32::from(value)))
                .map_err(SemanticError::from)?;
            reps.push(rep);
        }
        row.put_value("FactionRepList", GffValue::List(reps))
            .map_err(SemanticError::from)?;
        let mut updated = old.to_vec();
        updated.push(row);
        replace_list(self, GffPath::field("FactionList"), updated)
    }

    fn reindex(&mut self, order: Vec<usize>) -> Result<GffEditResult, SemanticError> {
        let old = faction_rows_ref(self.root())
            .ok_or_else(|| SemanticError::new("FAC FactionList is missing or not a list"))?;
        validate_order(&order, old.len())?;
        let mut mapping = vec![usize::MAX; old.len()];
        for (new, old_index) in order.iter().copied().enumerate() {
            *mapping.get_mut(old_index).ok_or_else(|| {
                SemanticError::new("FAC reindex order contains an invalid index")
            })? = new;
        }
        let mut updated = order
            .iter()
            .map(|index| {
                old.get(*index).cloned().ok_or_else(|| {
                    SemanticError::new("FAC reindex order contains an invalid index")
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        for row in &mut updated {
            if let Some(parent) = first_integer(row, &["FactionParentID", "ParentID"])
                && let Ok(parent_index) = usize::try_from(parent)
                && parent_index < mapping.len()
            {
                let mapped = u32::try_from(*mapping.get(parent_index).ok_or_else(|| {
                    SemanticError::new("FAC parent index is outside the reindex mapping")
                })?)
                .map_err(|_error| {
                    SemanticError::new("FAC mapped parent index exceeds Dword range")
                })?;
                let label = find_field_label_any(row, &["FactionParentID", "ParentID"])
                    .unwrap_or_else(|| "FactionParentID".to_string());
                row.put_value(label, GffValue::Dword(mapped))
                    .map_err(SemanticError::from)?;
            }
            remap_reputation_targets(row, &mapping)?;
        }
        replace_list(self, GffPath::field("FactionList"), updated)
    }

    fn delete_faction(
        &mut self,
        index: usize,
        replacement: usize,
    ) -> Result<GffEditResult, SemanticError> {
        let old = faction_rows_ref(self.root())
            .ok_or_else(|| SemanticError::new("FAC FactionList is missing or not a list"))?;
        if index < STANDARD_FACTIONS.len() {
            return Err(SemanticError::new(
                "canonical FAC factions cannot be deleted",
            ));
        }
        if replacement >= old.len() || replacement == index {
            return Err(SemanticError::new(
                "FAC replacement faction index is invalid",
            ));
        }
        let mut mapping = vec![usize::MAX; old.len()];
        for (old_index, mapped_index) in mapping.iter_mut().enumerate() {
            *mapped_index = if old_index == index {
                if replacement < index {
                    replacement
                } else {
                    replacement.saturating_sub(1)
                }
            } else if old_index > index {
                old_index - 1
            } else {
                old_index
            };
        }
        let mut updated = old.to_vec();
        updated.remove(index);
        for row in &mut updated {
            if let Some(parent) = first_integer(row, &["FactionParentID", "ParentID"])
                && let Ok(parent_index) = usize::try_from(parent)
                && parent_index < mapping.len()
            {
                let mapped = u32::try_from(*mapping.get(parent_index).ok_or_else(|| {
                    SemanticError::new("FAC parent index is outside the deletion mapping")
                })?)
                .map_err(|_error| {
                    SemanticError::new("FAC mapped parent index exceeds Dword range")
                })?;
                let label = find_field_label_any(row, &["FactionParentID", "ParentID"])
                    .unwrap_or_else(|| "FactionParentID".to_string());
                row.put_value(label, GffValue::Dword(mapped))
                    .map_err(SemanticError::from)?;
            }
            remap_reputation_targets(row, &mapping)?;
        }
        replace_list(self, GffPath::field("FactionList"), updated)
    }
}

impl SemanticGffDocument for FacDocument {
    fn gff_document(&self) -> &GffDocument {
        self.document()
    }

    fn gff_document_mut(&mut self) -> &mut GffDocument {
        self.document_mut()
    }
}

fn faction_rows_ref(root: &GffRoot) -> Option<&Vec<GffStruct>> {
    root.fields()
        .iter()
        .find(|(label, _)| label.eq_ignore_ascii_case("FactionList"))
        .and_then(|(_, field)| match field.value() {
            GffValue::List(rows) => Some(rows),
            _ => None,
        })
}

fn faction_rows_mut(root: &mut GffRoot) -> Result<&mut Vec<GffStruct>, SemanticError> {
    let label = root
        .fields()
        .iter()
        .find(|(label, _)| label.eq_ignore_ascii_case("FactionList"))
        .map(|(label, _)| label.clone())
        .unwrap_or_else(|| "FactionList".to_string());
    if root.root.get_field(&label).is_none() {
        root.put_value(&label, GffValue::List(Vec::new()))
            .map_err(SemanticError::from)?;
    }
    match root
        .root
        .get_field_mut(&label)
        .map(|field| field.value_mut())
    {
        Some(GffValue::List(rows)) => Ok(rows),
        Some(value) => Err(SemanticError::new(format!(
            "FAC FactionList is {:?}, expected list",
            value.kind()
        ))),
        None => Err(SemanticError::new("FAC FactionList is unavailable")),
    }
}

fn faction_rows(root: &GffRoot, core: &StructuredProjection) -> Vec<FactionView> {
    faction_rows_ref(root)
        .map(|rows| {
            rows.iter()
                .enumerate()
                .map(|(index, row)| {
                    let id = core
                        .lists
                        .iter()
                        .find(|list| list.path == GffPath::field("FactionList"))
                        .and_then(|list| list.rows.get(index))
                        .map(|row| row.id.clone())
                        .unwrap_or_else(|| format!("fac:faction:{index}:{}", row.id));
                    FactionView {
                        id,
                        index,
                        struct_id: row.id,
                        name: first_localized(row, &["FactionName", "Name"]),
                        parent: first_integer(row, &["FactionParentID", "ParentID"]),
                        global: first_integer(row, &["FactionGlobal", "Global"]),
                        standard: index < STANDARD_FACTIONS.len(),
                        fields: project_fields_for_row(row, index),
                        raw: row.clone(),
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

fn project_fields_for_row(row: &GffStruct, index: usize) -> Vec<SemanticField> {
    row.fields()
        .iter()
        .map(|(label, field)| SemanticField {
            path:  GffPath::field("FactionList")
                .push_list_index(index)
                .push_field(label.clone()),
            label: label.clone(),
            kind:  field.kind(),
            value: field.value().clone(),
        })
        .collect()
}

fn reputation_matrix(root: &GffRoot) -> Vec<ReputationView> {
    let Some(rows) = faction_rows_ref(root) else {
        return Vec::new();
    };
    let mut output = Vec::new();
    for (source, row) in rows.iter().enumerate() {
        let Some(field) = find_field_ci(row, "FactionRepList") else {
            continue;
        };
        let GffValue::List(entries) = field.value() else {
            continue;
        };
        for entry in entries {
            let Some(target) = first_integer(entry, &["FactionID", "TargetID"])
                .and_then(|value| usize::try_from(value).ok())
            else {
                continue;
            };
            output.push(ReputationView {
                source,
                target,
                value: first_integer(entry, &["FactionRep", "Reputation", "Rep", "Value"]),
                authored: true,
            });
        }
    }
    output
}

fn replace_list(
    document: &mut FacDocument,
    path: GffPath,
    rows: Vec<GffStruct>,
) -> Result<GffEditResult, SemanticError> {
    let value = GffValue::List(rows);
    gff_result(document.0.document_mut().apply_edit(GffEdit::SetField {
        path,
        value,
    }))
}

fn find_field_ci<'a>(row: &'a GffStruct, label: &str) -> Option<&'a crate::gff::GffField> {
    row.fields()
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(label))
        .map(|(_, field)| field)
}

fn find_field_label(row: &GffStruct, label: &str) -> Option<String> {
    row.fields()
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(label))
        .map(|(name, _)| name.clone())
}

fn find_field_label_any(row: &GffStruct, labels: &[&str]) -> Option<String> {
    labels.iter().find_map(|label| find_field_label(row, label))
}

fn next_id(rows: &[GffStruct]) -> i32 {
    rows.iter()
        .map(|row| row.id)
        .max()
        .unwrap_or(-1)
        .saturating_add(1)
}

fn numeric_like(value: &GffValue, number: i64) -> Result<GffValue, SemanticError> {
    Ok(match value {
        GffValue::Byte(_) => GffValue::Byte(
            u8::try_from(number).map_err(|_error| SemanticError::new("value does not fit byte"))?,
        ),
        GffValue::Char(_) => GffValue::Char(
            i8::try_from(number).map_err(|_error| SemanticError::new("value does not fit char"))?,
        ),
        GffValue::Word(_) => GffValue::Word(
            u16::try_from(number)
                .map_err(|_error| SemanticError::new("value does not fit word"))?,
        ),
        GffValue::Short(_) => GffValue::Short(
            i16::try_from(number)
                .map_err(|_error| SemanticError::new("value does not fit short"))?,
        ),
        GffValue::Int(_) => GffValue::Int(
            i32::try_from(number).map_err(|_error| SemanticError::new("value does not fit int"))?,
        ),
        GffValue::Int64(_) => GffValue::Int64(number),
        GffValue::Dword64(_) => GffValue::Dword64(
            u64::try_from(number)
                .map_err(|_error| SemanticError::new("value does not fit dword64"))?,
        ),
        _ => GffValue::Dword(
            u32::try_from(number)
                .map_err(|_error| SemanticError::new("value does not fit dword"))?,
        ),
    })
}

fn remap_reputation_targets(row: &mut GffStruct, mapping: &[usize]) -> Result<(), SemanticError> {
    let Some(label) = find_field_label(row, "FactionRepList") else {
        return Ok(());
    };
    let Some(GffValue::List(entries)) = row.get_field_mut(&label).map(|field| field.value_mut())
    else {
        return Ok(());
    };
    for entry in entries {
        let Some(target) = first_integer(entry, &["FactionID", "TargetID"])
            .and_then(|value| usize::try_from(value).ok())
        else {
            continue;
        };
        let Some(mapped) = mapping
            .get(target)
            .copied()
            .filter(|value| *value != usize::MAX)
        else {
            continue;
        };
        let field_label = find_field_label_any(entry, &["FactionID", "TargetID"])
            .unwrap_or_else(|| "FactionID".to_string());
        entry
            .put_value(
                field_label,
                GffValue::Dword(u32::try_from(mapped).map_err(|_error| {
                    SemanticError::new("FAC mapped reputation target exceeds Dword range")
                })?),
            )
            .map_err(SemanticError::from)?;
    }
    Ok(())
}

fn validate_order(order: &[usize], length: usize) -> Result<(), SemanticError> {
    if order.len() != length {
        return Err(SemanticError::new(
            "FAC reindex order must contain every faction",
        ));
    }
    let mut seen = BTreeSet::new();
    if order
        .iter()
        .any(|index| *index >= length || !seen.insert(*index))
    {
        return Err(SemanticError::new(
            "FAC reindex order contains duplicate or invalid indexes",
        ));
    }
    for (index, expected) in (0..STANDARD_FACTIONS.len()).enumerate() {
        if order.get(index).copied() != Some(expected) {
            return Err(SemanticError::new(
                "canonical FAC factions must retain their authored indexes",
            ));
        }
    }
    Ok(())
}

/// Convenience constructor for a canonical FAC.
pub fn new_fac(encoding: GffSourceEncoding) -> Result<FacDocument, SemanticError> {
    FacConstructor::new(encoding).build()
}

/// Updates faction indices in blueprint roots and GIT instance lists. Pass the
/// old-to-new index map from [`FacDocument::plan_reindex`] or
/// [`FacDocument::plan_delete`]. Only known `Faction` fields change. Custom
/// fields stay intact.
///
/// Returns the number of references changed.
///
/// # Errors
///
/// A non-integer or out-of-range index fails the operation so the caller can
/// abort the package transaction before saving.
pub fn remap_documented_faction_references(
    root: &mut GffRoot,
    mapping: &[usize],
) -> Result<usize, SemanticError> {
    if mapping.is_empty() {
        return Err(SemanticError::new(
            "faction reference mapping must not be empty",
        ));
    }

    if root.file_type.trim().eq_ignore_ascii_case("GIT") {
        return remap_git_faction_references(root, mapping);
    }
    if matches!(
        root.file_type.trim().to_ascii_uppercase().as_str(),
        "UTC" | "UTD" | "UTE" | "UTM" | "UTP" | "UTS" | "UTT" | "UTW"
    ) {
        return remap_faction_field(&mut root.root, mapping, "blueprint root");
    }
    Ok(0)
}

/// Inspects only the documented blueprint and GIT instance faction fields.
///
/// This is the read-only counterpart to
/// [`remap_documented_faction_references`]. Package services use it to build
/// impact plans without copying the format's field allow-list into a package or
/// editor adapter.
pub fn documented_faction_references(
    root: &GffRoot,
) -> Result<Vec<FactionReferenceView>, SemanticError> {
    if root.file_type.trim().eq_ignore_ascii_case("GIT") {
        let mut references = Vec::new();
        for list_label in DOCUMENTED_GIT_LISTS {
            let Some(field) = root
                .fields()
                .iter()
                .find(|(label, _)| label.eq_ignore_ascii_case(list_label))
            else {
                continue;
            };
            let GffValue::List(entries) = field.1.value() else {
                return Err(SemanticError::new(format!(
                    "GIT {list_label} is not a list"
                )));
            };
            for (index, entry) in entries.iter().enumerate() {
                references.extend(documented_faction_reference_in_struct(
                    entry,
                    &format!("GIT {list_label} entry {index}"),
                )?);
            }
        }
        return Ok(references);
    }
    if matches!(
        root.file_type.trim().to_ascii_uppercase().as_str(),
        "UTC" | "UTD" | "UTE" | "UTM" | "UTP" | "UTS" | "UTT" | "UTW"
    ) {
        return documented_faction_reference_in_struct(&root.root, "blueprint root");
    }
    Ok(Vec::new())
}

const DOCUMENTED_GIT_LISTS: [&str; 7] = [
    "Creature List",
    "Door List",
    "Encounter List",
    "StoreList",
    "SoundList",
    "TriggerList",
    "WaypointList",
];

fn remap_git_faction_references(
    root: &mut GffRoot,
    mapping: &[usize],
) -> Result<usize, SemanticError> {
    let mut changed = 0;
    for list_label in DOCUMENTED_GIT_LISTS {
        let Some(field_label) = root
            .fields()
            .iter()
            .find(|(label, _)| label.eq_ignore_ascii_case(list_label))
            .map(|(label, _)| label.clone())
        else {
            continue;
        };
        let Some(field) = root.root.get_field_mut(&field_label) else {
            continue;
        };
        let GffValue::List(entries) = field.value_mut() else {
            return Err(SemanticError::new(format!(
                "GIT {list_label} is not a list"
            )));
        };
        for (index, entry) in entries.iter_mut().enumerate() {
            changed +=
                remap_faction_field(entry, mapping, &format!("GIT {list_label} entry {index}"))?;
        }
    }
    Ok(changed)
}

fn remap_faction_field(
    structure: &mut GffStruct,
    mapping: &[usize],
    location: &str,
) -> Result<usize, SemanticError> {
    let Some(field_label) = structure
        .fields()
        .iter()
        .find(|(label, _)| label.eq_ignore_ascii_case("Faction"))
        .map(|(label, _)| label.clone())
    else {
        return Ok(0);
    };
    let Some(field) = structure.get_field(&field_label) else {
        return Ok(0);
    };
    let old = crate::gff::semantic::integer_value(field.value())
        .ok_or_else(|| SemanticError::new(format!("{location} Faction is not an integer")))?;
    let old_index = usize::try_from(old).map_err(|_error| {
        SemanticError::new(format!("{location} Faction index {old} is negative"))
    })?;
    let new_index = mapping.get(old_index).copied().ok_or_else(|| {
        SemanticError::new(format!(
            "{location} Faction index {old_index} is outside the migration mapping"
        ))
    })?;
    let replacement = numeric_like(
        field.value(),
        i64::try_from(new_index).map_err(|_error| {
            SemanticError::new(format!("{location} mapped Faction index is too large"))
        })?,
    )?;
    if replacement == *field.value() {
        return Ok(0);
    }
    structure
        .put_value(field_label, replacement)
        .map_err(SemanticError::from)?;
    Ok(1)
}

fn documented_faction_reference_in_struct(
    structure: &GffStruct,
    location: &str,
) -> Result<Vec<FactionReferenceView>, SemanticError> {
    let Some((_, field)) = structure
        .fields()
        .iter()
        .find(|(label, _)| label.eq_ignore_ascii_case("Faction"))
    else {
        return Ok(Vec::new());
    };
    let faction_index = crate::gff::semantic::integer_value(field.value())
        .ok_or_else(|| SemanticError::new(format!("{location} Faction is not an integer")))?;
    let faction_index = usize::try_from(faction_index)
        .map_err(|_error| SemanticError::new(format!("{location} Faction index is negative")))?;
    Ok(vec![FactionReferenceView {
        location: location.to_string(),
        faction_index,
    }])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remaps_only_documented_blueprint_and_git_faction_fields() {
        let mut blueprint = GffRoot::new("UTP ");
        blueprint
            .put_value("Faction", GffValue::Word(5))
            .expect("faction");
        blueprint
            .put_value("FactionExt", GffValue::Dword(5))
            .expect("custom field");
        assert_eq!(
            remap_documented_faction_references(&mut blueprint, &[0, 1, 2, 3, 4, 6, 5])
                .expect("remap"),
            1
        );
        assert_eq!(
            blueprint.root.get_field("Faction").map(|f| f.value()),
            Some(&GffValue::Word(6))
        );
        assert_eq!(
            blueprint.root.get_field("FactionExt").map(|f| f.value()),
            Some(&GffValue::Dword(5))
        );

        let mut git = GffRoot::new("GIT ");
        let mut door = GffStruct::new(42);
        door.put_value("Faction", GffValue::Dword(6))
            .expect("faction");
        door.put_value("FactionExt", GffValue::Dword(6))
            .expect("custom field");
        git.put_value("Door List", GffValue::List(vec![door]))
            .expect("door list");
        assert_eq!(
            remap_documented_faction_references(&mut git, &[0, 1, 2, 3, 4, 6, 5]).expect("remap"),
            1
        );
        let GffValue::List(entries) = git.root.get_field("Door List").unwrap().value() else {
            panic!("door list remains a list");
        };
        assert_eq!(
            entries
                .first()
                .and_then(|entry| entry.get_field("Faction"))
                .map(|field| field.value()),
            Some(&GffValue::Dword(5))
        );
        assert_eq!(
            entries
                .first()
                .and_then(|entry| entry.get_field("FactionExt"))
                .map(|field| field.value()),
            Some(&GffValue::Dword(6))
        );
    }

    #[test]
    fn malformed_documented_faction_reference_blocks_remap() {
        let mut blueprint = GffRoot::new("UTC ");
        blueprint
            .put_value("Faction", GffValue::CExoString("custom".to_string()))
            .expect("faction");
        let error = remap_documented_faction_references(&mut blueprint, &[0, 1])
            .expect_err("non-integer faction must block");
        assert!(error.to_string().contains("Faction is not an integer"));
    }
}
