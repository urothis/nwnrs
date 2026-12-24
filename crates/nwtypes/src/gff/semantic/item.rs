//! Native semantic primitives for UTI item blueprints and embedded item
//! records.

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
            project_fields, resolve_resource_references, source_resref_diagnostics,
        },
    },
};

/// Canonical GFF file type for an item blueprint.
pub const UTI_FILE_TYPE: &str = "UTI ";
/// NWN resource type id for item blueprints.
pub const UTI_RESOURCE_TYPE: u16 = 2025;

/// Common typed identity fields for an item or embedded item record.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ItemIdentity {
    /// Authored `TemplateResRef`.
    pub template_res_ref: Option<String>,
    /// Authored `Tag`.
    pub tag:              Option<String>,
    /// Localized item name retaining StrRef and every override.
    pub localized_name:   Option<LocalizedString>,
    /// `BaseItem` row.
    pub base_item:        Option<i64>,
    /// `StackSize` value.
    pub stack_size:       Option<i64>,
    /// `Charges` value.
    pub charges:          Option<i64>,
    /// Authored base cost.
    pub cost:             Option<i64>,
    /// Authored additional cost.
    pub add_cost:         Option<i64>,
}

/// Ordered item-property row.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemPropertyView {
    /// Stable identity for the document lifetime.
    pub id:              StableId,
    /// Current authored property index.
    pub index:           usize,
    /// GFF struct ID.
    pub struct_id:       i32,
    /// Path to `PropertiesList` (or an Enhanced Edition equivalent).
    pub list_path:       GffPath,
    /// Path to the property structure.
    pub path:            GffPath,
    /// Complete typed property fields.
    pub fields:          Vec<SemanticField>,
    /// Exact native property structure.
    pub raw:             GffStruct,
    /// Common numeric property name/type field.
    pub property:        Option<i64>,
    /// Common subtype field.
    pub subtype:         Option<i64>,
    /// Common cost-table field.
    pub cost_table:      Option<i64>,
    /// Common cost/value field.
    pub cost_value:      Option<i64>,
    /// Common parameter fields.
    pub parameter:       Option<i64>,
    /// Common parameter value field.
    pub parameter_value: Option<i64>,
    /// Optional chance/uses fields.
    pub chance:          Option<i64>,
    /// Optional uses field.
    pub uses:            Option<i64>,
}

/// Complete native projection of a UTI root.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemProjection {
    /// Current requested output encoding.
    pub source_encoding: GffSourceEncoding,
    /// File type retained by the source root.
    pub file_type:       String,
    /// Typed item identity summary.
    pub identity:        ItemIdentity,
    /// All root and nested fields, including unknown extensions.
    pub fields:          Vec<SemanticField>,
    /// Ordered item properties.
    pub properties:      Vec<ItemPropertyView>,
    /// Non-blocking validation diagnostics.
    pub diagnostics:     Vec<GffDiagnostic>,
    /// Exact root snapshot.
    pub root:            GffRoot,
}

/// Typed edits for item fields and the ordered property list.
#[derive(Debug, Clone, PartialEq)]
pub enum ItemEdit {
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
    /// Update one localized override while retaining all other data.
    SetLocalizedField {
        /// Field path to a localized value.
        path:            GffPath,
        /// Language/gender key.
        language_gender: i32,
        /// New text.
        text:            String,
    },
    /// Set one field on an item property record.
    SetPropertyField {
        /// Path to the property list.
        list_path: GffPath,
        /// Property index.
        index:     usize,
        /// Field label.
        label:     String,
        /// Replacement value.
        value:     GffValue,
    },
    /// Insert an item property.
    InsertProperty {
        /// Path to the property list.
        list_path: GffPath,
        /// Authored insertion index.
        index:     usize,
        /// Property structure.
        property:  GffStruct,
    },
    /// Duplicate an item property.
    DuplicateProperty {
        /// Path to the property list.
        list_path:   GffPath,
        /// Source property index.
        index:       usize,
        /// Optional destination index.
        destination: Option<usize>,
    },
    /// Remove an item property.
    RemoveProperty {
        /// Path to the property list.
        list_path: GffPath,
        /// Property index.
        index:     usize,
    },
    /// Move an item property without changing its struct id.
    MoveProperty {
        /// Path to the property list.
        list_path: GffPath,
        /// Source index.
        from:      usize,
        /// Destination index after removal.
        to:        usize,
    },
    /// Apply a generic lossless GFF operation.
    Raw(GffEdit),
}

impl ItemEdit {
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
                let localized = match field_at(root, &path).map(|field| field.value()) {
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
            Self::SetPropertyField {
                list_path,
                index,
                label,
                value,
            } => {
                let property_path = list_path.clone().push_list_index(index).push_field(label);
                Ok(GffEdit::SetField {
                    path: property_path,
                    value,
                })
            }
            Self::InsertProperty {
                list_path,
                index,
                property,
            } => {
                if let Some(entries) = list_at(root, &list_path) {
                    let actual_index = index.min(entries.len());
                    Ok(GffEdit::InsertListEntry {
                        path:  list_path,
                        index: actual_index,
                        entry: property,
                    })
                } else if field_at(root, &list_path).is_some() {
                    Err(SemanticError::new(format!(
                        "property list at {list_path} is not a GFF list"
                    )))
                } else {
                    Ok(GffEdit::SetField {
                        path:  list_path,
                        value: GffValue::List(vec![property]),
                    })
                }
            }
            Self::DuplicateProperty {
                list_path,
                index,
                destination,
            } => {
                let list = list_at(root, &list_path).ok_or_else(|| {
                    SemanticError::new(format!("property list not found at {list_path}"))
                })?;
                let Some(source) = list.get(index) else {
                    return Err(SemanticError::new(format!(
                        "property index {index} is out of range at {list_path}"
                    )));
                };
                let mut property = source.clone();
                property.id = next_struct_id(list);
                Ok(GffEdit::InsertListEntry {
                    path:  list_path,
                    index: destination.unwrap_or(index.saturating_add(1)),
                    entry: property,
                })
            }
            Self::RemoveProperty {
                list_path,
                index,
            } => Ok(GffEdit::RemoveListEntry {
                path: list_path,
                index,
            }),
            Self::MoveProperty {
                list_path,
                from,
                to,
            } => Ok(GffEdit::MoveListEntry {
                path: list_path,
                from,
                to,
            }),
            Self::Raw(edit) => Ok(edit),
        }
    }
}

/// A source-aware native UTI document.
#[derive(Debug, Clone)]
pub struct ItemDocument {
    document:           GffDocument,
    requested_encoding: GffSourceEncoding,
    identities:         RefCell<StableIdentityStore>,
}

impl ItemDocument {
    /// Parses binary or canonical JSON UTI bytes.
    pub fn from_bytes(
        bytes: impl AsRef<[u8]>,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        let document = gff_result(GffDocument::from_bytes(bytes, context))?;
        Self::from_document(document)
    }

    /// Parses source bytes while asserting the encoding selected by the
    /// package/editor boundary. The source bytes remain retained for exact
    /// clean saves.
    pub fn from_bytes_with_context(
        bytes: impl AsRef<[u8]>,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        let document = Self::from_bytes(bytes, context)?;
        if document.encoding() != encoding {
            return Err(SemanticError::new(format!(
                "UTI source encoding is {}, expected {}",
                document.encoding(),
                encoding
            )));
        }
        Ok(document)
    }

    /// Creates a UTI document around a native root.
    pub fn from_root(
        root: GffRoot,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        let document = gff_result(GffDocument::from_root(root, encoding, context))?;
        Self::from_document(document)
    }

    /// Creates a new empty UTI root.
    pub fn new(
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        Self::from_root(GffRoot::new(UTI_FILE_TYPE), encoding, context)
    }

    fn from_document(document: GffDocument) -> Result<Self, SemanticError> {
        if !document
            .root()
            .file_type
            .eq_ignore_ascii_case(UTI_FILE_TYPE)
        {
            return Err(SemanticError::new(format!(
                "UTI semantic document requires file type {:?}, found {:?}",
                UTI_FILE_TYPE,
                document.root().file_type
            )));
        }
        let requested_encoding = document.source_encoding();
        Ok(Self {
            document,
            requested_encoding,
            identities: RefCell::new(StableIdentityStore::default()),
        })
    }

    /// Returns the GFF document.
    #[must_use]
    pub fn document(&self) -> &GffDocument {
        &self.document
    }

    /// Mutably borrows the document for package edits.
    pub fn document_mut(&mut self) -> &mut GffDocument {
        &mut self.document
    }

    /// Returns the root.
    #[must_use]
    pub fn root(&self) -> &GffRoot {
        self.document.root()
    }

    /// Returns mutable root access.
    pub fn root_mut(&mut self) -> &mut GffRoot {
        self.document.root_mut()
    }

    /// Returns requested source encoding.
    #[must_use]
    pub const fn encoding(&self) -> GffSourceEncoding {
        self.requested_encoding
    }

    /// Changes output encoding without changing the root.
    pub fn set_encoding(&mut self, encoding: GffSourceEncoding) {
        self.requested_encoding = encoding;
    }

    /// Checks whether content or output encoding changed.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.document.is_dirty() || self.requested_encoding != self.document.source_encoding()
    }

    /// Serializes in the requested encoding.
    pub fn to_bytes(&self) -> Result<Vec<u8>, SemanticError> {
        gff_result(self.document.to_bytes_as(self.requested_encoding))
    }

    /// Serializes in an explicit encoding.
    pub fn to_bytes_as(&self, encoding: GffSourceEncoding) -> Result<Vec<u8>, SemanticError> {
        gff_result(self.document.to_bytes_as(encoding))
    }

    /// Marks persisted bytes as the new clean baseline.
    pub fn mark_saved(
        &mut self,
        bytes: impl AsRef<[u8]>,
        encoding: GffSourceEncoding,
    ) -> Result<(), SemanticError> {
        gff_result(self.document.mark_saved(bytes, encoding))?;
        self.requested_encoding = encoding;
        Ok(())
    }

    /// Reverts to the retained source baseline.
    pub fn revert(&mut self) -> Result<(), SemanticError> {
        gff_result(self.document.revert())?;
        self.requested_encoding = self.document.source_encoding();
        self.identities
            .borrow_mut()
            .clone_from(&StableIdentityStore::default());
        Ok(())
    }

    /// Replaces the root after a generic Advanced GFF operation.
    pub fn replace_root(&mut self, root: GffRoot) -> Result<(), SemanticError> {
        if !root.file_type.eq_ignore_ascii_case(UTI_FILE_TYPE) {
            return Err(SemanticError::new(format!(
                "semantic UTI root must retain file type {:?}, found {:?}",
                UTI_FILE_TYPE, root.file_type
            )));
        }
        *self.document.root_mut() = root;
        Ok(())
    }

    /// Applies a typed edit and returns its complete native inverse.
    pub fn apply_edit(&mut self, edit: ItemEdit) -> Result<GffEditResult, SemanticError> {
        let gff_edit = edit.into_gff(self.root())?;
        gff_result(self.document.apply_edit(gff_edit))
    }

    /// Applies an inverse and returns the inverse for redo.
    pub fn apply_inverse(&mut self, inverse: &GffInverse) -> Result<GffEditResult, SemanticError> {
        gff_result(self.document.apply_inverse(inverse))
    }

    /// Returns non-blocking UTI diagnostics.
    #[must_use]
    pub fn diagnostics(&self) -> Vec<GffDiagnostic> {
        diagnostics_for(self.root())
    }

    /// Returns structural diagnostics plus a source-name/`TemplateResRef`
    /// mismatch diagnostic. The source is treated only as an identity hint.
    #[must_use]
    pub fn diagnostics_for_source(&self, source: &str) -> Vec<GffDiagnostic> {
        let mut diagnostics = self.diagnostics();
        diagnostics.extend(source_resref_diagnostics(
            self.root(),
            source,
            "uti",
            &["TemplateResRef"],
            "uti.resRef.mismatch",
        ));
        diagnostics
    }

    /// Validates only the root type for lossless save.
    pub fn validate_for_save(&self) -> Result<(), SemanticError> {
        if self.root().file_type.eq_ignore_ascii_case(UTI_FILE_TYPE) {
            Ok(())
        } else {
            Err(SemanticError::new(format!(
                "UTI save requires file type {:?}, found {:?}",
                UTI_FILE_TYPE,
                self.root().file_type
            )))
        }
    }

    /// Projects all fields and the ordered `PropertiesList` rows.
    #[must_use]
    pub fn projection(&self) -> ItemProjection {
        let properties =
            find_property_list(self.root()).map_or_else(Vec::new, |(path, entries)| {
                let ids = self
                    .identities
                    .borrow_mut()
                    .ids_for("UTI.properties", &path, entries);
                entries
                    .iter()
                    .enumerate()
                    .zip(ids.iter())
                    .map(|((index, property), property_id)| {
                        let mut segments = path.segments().to_vec();
                        segments.push(GffPathSegment::ListIndex(index));
                        let property_path = path_from_segments(&segments);
                        ItemPropertyView {
                            id: property_id.clone(),
                            index,
                            struct_id: property.id,
                            list_path: path.clone(),
                            path: property_path.clone(),
                            fields: project_property_fields(property, &segments),
                            property: first_integer(
                                property,
                                &["PropertyName", "Property", "Name"],
                            ),
                            subtype: first_integer(property, &["Subtype", "SubType"]),
                            cost_table: first_integer(property, &["CostTable", "CostTableId"]),
                            cost_value: first_integer(property, &["CostValue", "Cost"]),
                            parameter: first_integer(property, &["Param1", "Parameter", "Param"]),
                            parameter_value: first_integer(
                                property,
                                &["Param1Value", "ParameterValue", "Value"],
                            ),
                            chance: first_integer(property, &["Chance"]),
                            uses: first_integer(property, &["Uses"]),
                            raw: property.clone(),
                        }
                    })
                    .collect()
            });
        ItemProjection {
            source_encoding: self.requested_encoding,
            file_type: self.root().file_type.clone(),
            identity: identity_for(&self.root().root),
            fields: project_fields(self.root()),
            properties,
            diagnostics: self.diagnostics(),
            root: self.root().clone(),
        }
    }

    /// Resolves every authored `ResRef` through a supplied resource graph.
    pub fn resolve_references<R: GffResourceResolver>(
        &self,
        resolver: &R,
    ) -> Vec<SemanticResourceReference> {
        resolve_resource_references(self.root(), resolver)
    }
}

impl SemanticGffDocument for ItemDocument {
    fn gff_document(&self) -> &GffDocument {
        self.document()
    }

    fn gff_document_mut(&mut self) -> &mut GffDocument {
        self.document_mut()
    }
}

/// A UTI-named wrapper suitable for frontend APIs.
#[derive(Debug, Clone)]
pub struct UtiDocument(ItemDocument);

impl UtiDocument {
    /// Creates an empty UTI document.
    pub fn new(encoding: GffSourceEncoding) -> Result<Self, SemanticError> {
        ItemDocument::new(encoding, NwnTextContext::english()).map(Self)
    }

    /// Parses UTI bytes.
    pub fn from_bytes(
        bytes: impl AsRef<[u8]>,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        ItemDocument::from_bytes(bytes, context).map(Self)
    }

    /// Parses UTI bytes while asserting their source encoding.
    pub fn from_bytes_with_context(
        bytes: impl AsRef<[u8]>,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        ItemDocument::from_bytes_with_context(bytes, encoding, context).map(Self)
    }

    /// Creates a UTI around a native root.
    pub fn from_root(
        root: GffRoot,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        ItemDocument::from_root(root, encoding, context).map(Self)
    }

    /// Returns the shared item document.
    #[must_use]
    pub fn as_item(&self) -> &ItemDocument {
        &self.0
    }

    /// Mutably borrows the shared item document.
    pub fn as_item_mut(&mut self) -> &mut ItemDocument {
        &mut self.0
    }
}

impl std::ops::Deref for UtiDocument {
    type Target = ItemDocument;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for UtiDocument {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl SemanticGffDocument for UtiDocument {
    fn gff_document(&self) -> &GffDocument {
        self.0.gff_document()
    }

    fn gff_document_mut(&mut self) -> &mut GffDocument {
        self.0.gff_document_mut()
    }
}

/// Builder for a valid neutral UTI root.
#[derive(Debug, Clone)]
pub struct ItemConstructor {
    encoding:         GffSourceEncoding,
    context:          NwnTextContext,
    template_res_ref: Option<String>,
    tag:              Option<String>,
    localized_name:   Option<LocalizedString>,
    base_item:        Option<i64>,
}

impl ItemConstructor {
    /// Creates a UTI constructor.
    #[must_use]
    pub fn new(encoding: GffSourceEncoding) -> Self {
        Self {
            encoding,
            context: NwnTextContext::english(),
            template_res_ref: None,
            tag: None,
            localized_name: None,
            base_item: None,
        }
    }

    /// Sets text encoding context.
    #[must_use]
    pub const fn with_context(mut self, context: NwnTextContext) -> Self {
        self.context = context;
        self
    }

    /// Sets `TemplateResRef` and, when no tag is supplied, the default tag.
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

    /// Sets a complete localized name.
    #[must_use]
    pub fn with_localized_name(mut self, value: LocalizedString) -> Self {
        self.localized_name = Some(value);
        self
    }

    /// Sets a simple English/default inline name.
    #[must_use]
    pub fn with_name(mut self, text: impl Into<String>) -> Self {
        let mut value = LocalizedString::empty();
        value.set_text(0, text);
        self.localized_name = Some(value);
        self
    }

    /// Sets the `BaseItem` row.
    #[must_use]
    pub const fn with_base_item(mut self, value: i64) -> Self {
        self.base_item = Some(value);
        self
    }

    /// Builds a correctly typed, neutral UTI.
    pub fn build(self) -> Result<ItemDocument, SemanticError> {
        let mut root = GffRoot::new(UTI_FILE_TYPE);
        if let Some(template) = self.template_res_ref {
            root.put_value("TemplateResRef", GffValue::ResRef(template.clone()))
                .map_err(SemanticError::from)?;
            if self.tag.is_none() {
                root.put_value("Tag", GffValue::CExoString(template))
                    .map_err(SemanticError::from)?;
            }
        }
        if let Some(tag) = self.tag {
            root.put_value("Tag", GffValue::CExoString(tag))
                .map_err(SemanticError::from)?;
        }
        if let Some(name) = self.localized_name {
            root.put_value("LocalizedName", GffValue::CExoLocString(name.to_gff()))
                .map_err(SemanticError::from)?;
        }
        if let Some(base_item) = self.base_item {
            let base_item = u32::try_from(base_item).map_err(|_error| {
                SemanticError::new("BaseItem must fit an unsigned 32-bit value")
            })?;
            root.put_value("BaseItem", GffValue::Dword(base_item))
                .map_err(SemanticError::from)?;
        }
        for (label, value) in [
            ("StackSize", GffValue::Dword(1)),
            ("Charges", GffValue::Dword(0)),
            ("Cost", GffValue::Dword(0)),
            ("AddCost", GffValue::Dword(0)),
        ] {
            root.put_value(label, value).map_err(SemanticError::from)?;
        }
        root.put_value("PropertiesList", GffValue::List(Vec::new()))
            .map_err(SemanticError::from)?;
        ItemDocument::from_root(root, self.encoding, self.context)
    }
}

fn identity_for(root: &GffStruct) -> ItemIdentity {
    ItemIdentity {
        template_res_ref: first_text(root, &["TemplateResRef"]).map(ToOwned::to_owned),
        tag:              first_text(root, &["Tag"]).map(ToOwned::to_owned),
        localized_name:   first_localized(root, &["LocalizedName", "LocName"]),
        base_item:        first_integer(root, &["BaseItem"]),
        stack_size:       first_integer(root, &["StackSize"]),
        charges:          first_integer(root, &["Charges"]),
        cost:             first_integer(root, &["Cost"]),
        add_cost:         first_integer(root, &["AddCost", "AdditionalCost"]),
    }
}

fn find_property_list(root: &GffRoot) -> Option<(GffPath, &Vec<GffStruct>)> {
    for (label, field) in root.fields() {
        if (label.eq_ignore_ascii_case("PropertiesList")
            || label.eq_ignore_ascii_case("PropertyList")
            || label.eq_ignore_ascii_case("ItemPropertyList"))
            && let GffValue::List(entries) = field.value()
        {
            return Some((GffPath::field(label), entries));
        }
    }
    None
}

fn project_property_fields(structure: &GffStruct, prefix: &[GffPathSegment]) -> Vec<SemanticField> {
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
            GffValue::Struct(child) => fields.extend(project_property_fields(child, &segments)),
            GffValue::List(entries) => {
                for (index, entry) in entries.iter().enumerate() {
                    let mut entry_segments = segments.clone();
                    entry_segments.push(GffPathSegment::ListIndex(index));
                    fields.extend(project_property_fields(entry, &entry_segments));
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

fn diagnostics_for(root: &GffRoot) -> Vec<GffDiagnostic> {
    let mut diagnostics = Vec::new();
    if !root.file_type.eq_ignore_ascii_case(UTI_FILE_TYPE) {
        diagnostics.push(GffDiagnostic::error(
            "uti.fileType",
            format!(
                "expected file type {:?}, found {:?}",
                UTI_FILE_TYPE, root.file_type
            ),
        ));
    }
    for (label, field) in root.fields() {
        if label.eq_ignore_ascii_case("PropertiesList")
            || label.eq_ignore_ascii_case("PropertyList")
            || label.eq_ignore_ascii_case("ItemPropertyList")
        {
            if field.kind() != GffFieldKind::List {
                diagnostics.push(
                    GffDiagnostic::error(
                        "uti.propertiesType",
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
    if let Some(stack_size) = first_integer(&root.root, &["StackSize"])
        && stack_size < 1
    {
        diagnostics.push(
            GffDiagnostic::warning(
                "uti.stackSize",
                format!("StackSize {stack_size} is outside the usual positive range"),
            )
            .at_path(GffPath::field("StackSize")),
        );
    }
    diagnostics
}
