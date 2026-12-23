//! Native semantics for module information (`IFO `) resources.

use crate::{
    encoding::NwnTextContext,
    gff::{
        GffDiagnostic, GffDocument, GffEditResult, GffInverse, GffPath, GffResourceResolver,
        GffRoot, GffSourceEncoding, GffStruct, GffValue,
        semantic::{
            LocalizedString, SemanticError, SemanticField, SemanticGffDocument,
            SemanticResourceReference, StructuredConstructorRequest, StructuredDocument,
            StructuredEdit, StructuredKind, StructuredProjection, StructuredRowView,
            common_identity, first_localized, first_text,
        },
    },
};

/// Canonical GFF file type for module information.
pub const IFO_FILE_TYPE: &str = "IFO ";
/// NWN resource-table id for module information.
pub const IFO_RESOURCE_TYPE: u16 = 2014;

/// Alias for older editor clients.
pub type IfoSourceEncoding = GffSourceEncoding;

/// The small set of IFO identity values used by module navigation.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IfoIdentity {
    /// Localized module name.
    pub name:        Option<LocalizedString>,
    /// Localized module description.
    pub description: Option<LocalizedString>,
    /// Module tag.
    pub tag:         Option<String>,
    /// Creator/author field.
    pub creator:     Option<String>,
    /// Version field.
    pub version:     Option<String>,
    /// Entry area resource reference.
    pub entry_area:  Option<String>,
}

/// An area declaration from `Mod_Area_list`.
#[derive(Debug, Clone, PartialEq)]
pub struct IfoAreaView {
    /// Stable row identity.
    pub id:        String,
    /// Authored list position.
    pub index:     usize,
    /// Native row struct id.
    pub struct_id: i32,
    /// Area resource reference, when present.
    pub res_ref:   Option<String>,
    /// Localized display name, when embedded in this declaration.
    pub name:      Option<LocalizedString>,
    /// Complete native row for extension-aware callers.
    pub raw:       GffStruct,
}

/// One HAK declaration from the module.
#[derive(Debug, Clone, PartialEq)]
pub struct IfoHakView {
    /// Stable row identity.
    pub id:        String,
    /// Authored list position.
    pub index:     usize,
    /// Native row struct id.
    pub struct_id: i32,
    /// HAK resource reference.
    pub res_ref:   Option<String>,
    /// Complete native row.
    pub raw:       GffStruct,
}

/// Complete native IFO projection. `core` retains every field/list and is part
/// of the public projection so custom/EE fields are never hidden by the
/// semantic surface.
#[derive(Debug, Clone, PartialEq)]
pub struct IfoProjection {
    /// Generic lossless projection.
    pub core:        StructuredProjection,
    /// Typed module identity.
    pub identity:    IfoIdentity,
    /// Ordered area declarations.
    pub areas:       Vec<IfoAreaView>,
    /// Ordered HAK declarations.
    pub haks:        Vec<IfoHakView>,
    /// Every field recursively projected.
    pub fields:      Vec<SemanticField>,
    /// Domain diagnostics.
    pub diagnostics: Vec<GffDiagnostic>,
    /// Exact current root.
    pub root:        GffRoot,
}

/// IFO edits. The alias keeps one discriminated native vocabulary for generic
/// and format-specific forms while retaining an ergonomic IFO name at the
/// adapter boundary.
pub type IfoEdit = StructuredEdit;

/// Source-aware native module information document.
#[derive(Debug, Clone)]
pub struct IfoDocument(StructuredDocument);

impl IfoDocument {
    /// Parses binary or canonical JSON IFO bytes.
    pub fn from_bytes(
        bytes: impl AsRef<[u8]>,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        StructuredDocument::from_bytes(StructuredKind::Ifo, bytes, context).map(Self)
    }

    /// Parses IFO bytes while asserting the caller's source encoding.
    ///
    /// The assertion keeps path/capability metadata from silently diverging
    /// from the actual bytes while still retaining the exact source in the
    /// underlying [`GffDocument`].
    pub fn from_bytes_with_context(
        bytes: impl AsRef<[u8]>,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        let document = Self::from_bytes(bytes, context)?;
        if document.encoding() != encoding {
            return Err(SemanticError::new(format!(
                "IFO source encoding is {}, expected {}",
                document.encoding(),
                encoding
            )));
        }
        Ok(document)
    }

    /// Creates an IFO around a native root.
    pub fn from_root(
        root: GffRoot,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        StructuredDocument::from_root(StructuredKind::Ifo, root, encoding, context).map(Self)
    }

    /// Context-aware constructor retained for adapters migrating from the
    /// legacy editor model. Resource resolution is supplied separately by a
    /// [`GffResourceResolver`], so the installation path is not interpreted
    /// here.
    pub fn from_root_with_context_and_root(
        root: GffRoot,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
        _source_root: Option<&std::path::Path>,
    ) -> Result<Self, SemanticError> {
        Self::from_root(root, encoding, context)
    }

    /// Creates a neutral IFO with canonical area and HAK lists.
    pub fn new(
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        StructuredDocument::new(StructuredKind::Ifo, encoding, context).map(Self)
    }

    /// Creates a module from a typed native request.
    pub fn from_constructor_request(
        encoding: GffSourceEncoding,
        request: StructuredConstructorRequest,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        StructuredDocument::from_constructor_request(
            StructuredKind::Ifo,
            encoding,
            request,
            context,
        )
        .map(Self)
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

    /// Returns mutable root access for Advanced GFF.
    pub fn root_mut(&mut self) -> &mut GffRoot {
        self.0.root_mut()
    }

    /// Returns requested encoding.
    #[must_use]
    pub const fn encoding(&self) -> GffSourceEncoding {
        self.0.encoding()
    }

    /// Changes requested save encoding.
    pub fn set_encoding(&mut self, encoding: GffSourceEncoding) {
        self.0.set_encoding(encoding);
    }

    /// Checks whether the document or requested encoding is dirty.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.0.is_dirty()
    }

    /// Serializes in requested encoding.
    pub fn to_bytes(&self) -> Result<Vec<u8>, SemanticError> {
        self.0.to_bytes()
    }

    /// Serializes in explicit encoding.
    pub fn to_bytes_as(&self, encoding: GffSourceEncoding) -> Result<Vec<u8>, SemanticError> {
        self.0.to_bytes_as(encoding)
    }

    /// Marks persisted bytes as clean baseline.
    pub fn mark_saved(
        &mut self,
        bytes: impl AsRef<[u8]>,
        encoding: GffSourceEncoding,
    ) -> Result<(), SemanticError> {
        self.0.mark_saved(bytes, encoding)
    }

    /// Reverts to the exact retained source.
    pub fn revert(&mut self) -> Result<(), SemanticError> {
        self.0.revert()
    }

    /// Replaces the current root after Advanced GFF edits.
    pub fn replace_root(&mut self, root: GffRoot) -> Result<(), SemanticError> {
        self.0.replace_root(root)
    }

    /// Applies one typed edit and returns an exhaustive inverse.
    pub fn apply_edit(&mut self, edit: IfoEdit) -> Result<GffEditResult, SemanticError> {
        self.0.apply_edit(edit)
    }

    /// Applies a native inverse and returns a redo inverse.
    pub fn apply_inverse(&mut self, inverse: &GffInverse) -> Result<GffEditResult, SemanticError> {
        self.0.apply_inverse(inverse)
    }

    /// Creates a `Mod_Area_list` row. Pass the full row to preserve custom
    /// fields, or just a resource reference to set `Area_Name` and assign
    /// the next list struct ID.
    pub fn new_area_entry(
        root: &GffRoot,
        mut row: Option<GffStruct>,
        res_ref: Option<&str>,
    ) -> Result<GffStruct, SemanticError> {
        let mut row = row
            .take()
            .unwrap_or_else(|| GffStruct::new(next_list_struct_id(root, "Mod_Area_list")));
        if row.fields().is_empty()
            && let Some(value) = res_ref
        {
            row.put_value("Area_Name", GffValue::ResRef(value.to_string()))
                .map_err(SemanticError::from)?;
        }
        if row.id == 0 {
            row.id = next_list_struct_id(root, "Mod_Area_list");
        }
        Ok(row)
    }

    /// Creates a HAK declaration row for `Mod_HakList`.
    ///
    /// A complete row remains untouched; the convenience name form only fills
    /// the documented `Mod_Hak` field. This preserves unknown/custom fields
    /// supplied by callers while keeping the field-kind decision in the
    /// native IFO semantics.
    pub fn new_hak_entry(
        mut row: Option<GffStruct>,
        name: Option<&str>,
    ) -> Result<GffStruct, SemanticError> {
        let mut row = row.take().unwrap_or_else(|| GffStruct::new(0));
        if row.fields().is_empty() {
            let value = name.unwrap_or_default();
            row.put_value("Mod_Hak", GffValue::CExoString(value.to_string()))
                .map_err(SemanticError::from)?;
        }
        Ok(row)
    }

    /// Validates the file type for saving.
    pub fn validate_for_save(&self) -> Result<(), SemanticError> {
        self.0.validate_for_save()
    }

    /// Returns the typed projection.
    #[must_use]
    pub fn projection(&self) -> IfoProjection {
        let core = self.0.projection();
        let identity = identity_for(self.root());
        let areas = list_rows(self.root(), &core, "Mod_Area_list", |row| IfoAreaView {
            id:        row.id.clone(),
            index:     row.index,
            struct_id: row.struct_id,
            res_ref:   first_text(&row.raw, &["Area_Name", "ResRef", "AreaResRef"])
                .map(ToOwned::to_owned),
            name:      first_localized(&row.raw, &["Name", "AreaName"]),
            raw:       row.raw.clone(),
        });
        let haks = list_rows(self.root(), &core, "Mod_HakList", |row| IfoHakView {
            id:        row.id.clone(),
            index:     row.index,
            struct_id: row.struct_id,
            res_ref:   first_text(&row.raw, &["Mod_Hak", "Hak", "ResRef", "Name"])
                .map(ToOwned::to_owned),
            raw:       row.raw.clone(),
        });
        let mut diagnostics = core.diagnostics.clone();
        diagnostics.extend(ifo_diagnostics(self.root()));
        IfoProjection {
            fields: core.fields.clone(),
            root: core.root.clone(),
            core,
            identity,
            areas,
            haks,
            diagnostics,
        }
    }

    /// Returns non-blocking diagnostics.
    #[must_use]
    pub fn diagnostics(&self) -> Vec<GffDiagnostic> {
        let mut diagnostics = self.0.diagnostics();
        diagnostics.extend(ifo_diagnostics(self.root()));
        diagnostics
    }

    /// Resolves every authored resource reference.
    pub fn resolve_references<R: GffResourceResolver>(
        &self,
        resolver: &R,
    ) -> Vec<SemanticResourceReference> {
        self.0.resolve_references(resolver)
    }
}

impl SemanticGffDocument for IfoDocument {
    fn gff_document(&self) -> &GffDocument {
        self.document()
    }

    fn gff_document_mut(&mut self) -> &mut GffDocument {
        self.document_mut()
    }
}

/// Native IFO constructor with common module fields.
#[derive(Debug, Clone)]
pub struct IfoConstructor {
    encoding: GffSourceEncoding,
    context:  NwnTextContext,
    request:  StructuredConstructorRequest,
}

impl IfoConstructor {
    /// Starts a neutral IFO constructor.
    #[must_use]
    pub fn new(encoding: GffSourceEncoding) -> Self {
        Self {
            encoding,
            context: NwnTextContext::english(),
            request: StructuredConstructorRequest::new(),
        }
    }

    /// Supplies text context.
    #[must_use]
    pub const fn with_context(mut self, context: NwnTextContext) -> Self {
        self.context = context;
        self
    }

    /// Supplies a localized module name.
    #[must_use]
    pub fn with_name(mut self, text: impl Into<String>) -> Self {
        self.request = self
            .request
            .with_localized_name(crate::gff::semantic::localized_name(text));
        self
    }

    /// Supplies a module tag.
    #[must_use]
    pub fn with_tag(mut self, value: impl Into<String>) -> Self {
        self.request = self.request.with_tag(value);
        self
    }

    /// Supplies an entry area.
    #[must_use]
    pub fn with_entry_area(mut self, value: impl Into<String>) -> Self {
        self.request = self
            .request
            .with_field("Mod_Entry_Area", GffValue::ResRef(value.into()));
        self
    }

    /// Supplies an arbitrary typed module field.
    #[must_use]
    pub fn with_field(mut self, label: impl Into<String>, value: GffValue) -> Self {
        self.request = self.request.with_field(label, value);
        self
    }

    /// Builds a native IFO document.
    pub fn build(self) -> Result<IfoDocument, SemanticError> {
        IfoDocument::from_constructor_request(self.encoding, self.request, self.context)
    }
}

fn identity_for(root: &GffRoot) -> IfoIdentity {
    let (_, tag, _) = common_identity(root);
    IfoIdentity {
        name: first_localized(&root.root, &["Mod_Name", "Name"]),
        description: first_localized(&root.root, &["Mod_Description", "Description"]),
        tag,
        creator: first_text(&root.root, &["Mod_Creator", "Creator"]).map(ToOwned::to_owned),
        version: first_text(&root.root, &["Mod_Version", "Version"]).map(ToOwned::to_owned),
        entry_area: first_text(&root.root, &["Mod_Entry_Area", "EntryArea"]).map(ToOwned::to_owned),
    }
}

fn next_list_struct_id(root: &GffRoot, label: &str) -> i32 {
    root.fields()
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(label))
        .and_then(|(_, field)| match field.value() {
            GffValue::List(entries) => Some(
                entries
                    .iter()
                    .map(|entry| entry.id)
                    .max()
                    .unwrap_or(-1)
                    .saturating_add(1),
            ),
            _ => None,
        })
        .unwrap_or(0)
}

fn list_rows<T, F>(root: &GffRoot, core: &StructuredProjection, label: &str, mut map: F) -> Vec<T>
where
    F: FnMut(&StructuredRowView) -> T,
{
    let Some((_, field)) = root
        .fields()
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(label))
    else {
        return Vec::new();
    };
    let GffValue::List(entries) = field.value() else {
        return Vec::new();
    };
    entries
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let id = core
                .lists
                .iter()
                .find(|list| list.path == GffPath::field(label))
                .and_then(|list| list.rows.get(index))
                .map(|row| row.id.clone())
                .unwrap_or_else(|| format!("{}:{}:{}", label.to_ascii_lowercase(), index, row.id));
            let path = GffPath::field(label);
            let mut row_path = path.clone();
            row_path = row_path.push_list_index(index);
            let fields = row
                .fields()
                .iter()
                .map(|(name, field)| SemanticField {
                    path:  row_path.clone().push_field(name.clone()),
                    label: name.clone(),
                    kind:  field.kind(),
                    value: field.value().clone(),
                })
                .collect();
            let view = StructuredRowView {
                id,
                index,
                struct_id: row.id,
                list_path: path,
                path: row_path,
                fields,
                raw: row.clone(),
            };
            map(&view)
        })
        .collect()
}

fn ifo_diagnostics(root: &GffRoot) -> Vec<GffDiagnostic> {
    let mut diagnostics = Vec::new();
    for (label, field) in root.fields() {
        if (label.eq_ignore_ascii_case("Mod_Area_list")
            || label.eq_ignore_ascii_case("Mod_HakList"))
            && !matches!(field.value(), GffValue::List(_))
        {
            diagnostics.push(
                GffDiagnostic::error(
                    "ifo.listType",
                    format!("{label} must be a list, found {:?}", field.kind()),
                )
                .at_path(GffPath::field(label)),
            );
        }
    }
    diagnostics
}

/// Convenience constructor for a module with a name.
pub fn new_ifo(
    encoding: GffSourceEncoding,
    name: impl Into<String>,
) -> Result<IfoDocument, SemanticError> {
    IfoConstructor::new(encoding).with_name(name).build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declaration_helpers_keep_native_row_data_and_allocate_area_ids() {
        let mut root = GffRoot::new(IFO_FILE_TYPE);
        root.put_value("Mod_Area_list", GffValue::List(vec![GffStruct::new(7)]))
            .expect("area list");

        let area =
            IfoDocument::new_area_entry(&root, None, Some("start")).expect("area declaration");
        assert_eq!(area.id, 8);
        assert!(matches!(
            area.get_field("Area_Name").map(|field| field.value()),
            Some(GffValue::ResRef(value)) if value == "start"
        ));

        let mut extension = GffStruct::new(0);
        extension
            .put_value("CustomField", GffValue::Dword(42))
            .expect("custom field");
        let area = IfoDocument::new_area_entry(&root, Some(extension.clone()), Some("ignored"))
            .expect("extension area declaration");
        assert_eq!(area.id, 8);
        assert_eq!(area.fields(), extension.fields());

        let hak = IfoDocument::new_hak_entry(None, Some("example.hak")).expect("hak declaration");
        assert!(matches!(
            hak.get_field("Mod_Hak").map(|field| field.value()),
            Some(GffValue::CExoString(value)) if value == "example.hak"
        ));
    }
}
