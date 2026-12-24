//! Native semantics for journal (`JRL `) resources.

use std::collections::BTreeSet;

use crate::{
    encoding::NwnTextContext,
    gff::{
        GffDiagnostic, GffDocument, GffEdit, GffEditResult, GffInverse, GffPath,
        GffResourceResolver, GffRoot, GffSourceEncoding, GffStruct, GffValue,
        semantic::{
            LocalizedString, SemanticError, SemanticField, SemanticGffDocument,
            SemanticResourceReference, StableId, StructuredConstructorRequest, StructuredDocument,
            StructuredEdit, StructuredKind, StructuredProjection, field_at, first_integer,
            first_localized, first_text, gff_result,
        },
    },
    localization::BAD_STRREF,
};

/// Canonical JRL GFF file type.
pub const JRL_FILE_TYPE: &str = "JRL ";
/// NWN resource-table id for journals.
pub const JRL_RESOURCE_TYPE: u16 = 2056;

/// Alias for older editor clients.
pub type JrlSourceEncoding = GffSourceEncoding;

const CATEGORIES: &str = "Categories";
const ENTRY_LIST: &str = "EntryList";

/// A journal category row.
#[derive(Debug, Clone, PartialEq)]
pub struct JournalCategoryView {
    /// Stable ID within this document.
    pub id:        StableId,
    /// Authored category index.
    pub index:     usize,
    /// GFF struct ID.
    pub struct_id: i32,
    /// Category tag.
    pub tag:       Option<String>,
    /// Localized category name.
    pub name:      Option<LocalizedString>,
    /// Category priority.
    pub priority:  Option<i64>,
    /// Category XP reward.
    pub xp:        Option<i64>,
    /// Complete row fields.
    pub fields:    Vec<SemanticField>,
    /// Ordered journal entries.
    pub entries:   Vec<JournalEntryView>,
    /// Exact native row.
    pub raw:       GffStruct,
}

/// An ordered journal entry row.
#[derive(Debug, Clone, PartialEq)]
pub struct JournalEntryView {
    /// Stable ID within this document.
    pub id:        StableId,
    /// Authored entry index.
    pub index:     usize,
    /// GFF struct ID.
    pub struct_id: i32,
    /// Authored engine entry ID (not a list position).
    pub entry_id:  Option<i64>,
    /// Endpoint flag.
    pub end:       Option<i64>,
    /// Localized entry text.
    pub text:      Option<LocalizedString>,
    /// Complete row fields.
    pub fields:    Vec<SemanticField>,
    /// Exact native row.
    pub raw:       GffStruct,
}

/// Complete typed JRL projection.
#[derive(Debug, Clone, PartialEq)]
pub struct JrlProjection {
    /// Generic recursive lossless projection.
    pub core:        StructuredProjection,
    /// Ordered category tree.
    pub categories:  Vec<JournalCategoryView>,
    /// All fields.
    pub fields:      Vec<SemanticField>,
    /// Non-blocking diagnostics.
    pub diagnostics: Vec<GffDiagnostic>,
    /// Exact current root.
    pub root:        GffRoot,
}

/// JRL semantic edits.
#[derive(Debug, Clone, PartialEq)]
pub enum JrlEdit {
    /// Generic lossless GFF edit.
    Generic(StructuredEdit),
    /// Set a category field.
    SetCategoryField {
        /// Category index.
        category: usize,
        /// Field label.
        label:    String,
        /// Native value.
        value:    GffValue,
    },
    /// Set an entry field.
    SetEntryField {
        /// Category index.
        category: usize,
        /// Entry index.
        entry:    usize,
        /// Field label.
        label:    String,
        /// Native value.
        value:    GffValue,
    },
    /// Add an empty category at an authored position.
    AddCategory {
        /// Insertion index.
        index: Option<usize>,
        /// Optional tag.
        tag:   Option<String>,
    },
    /// Remove a category by index.
    RemoveCategory {
        /// Category index.
        index: usize,
    },
    /// Duplicate a category, assigning a unique tag.
    DuplicateCategory {
        /// Source category index.
        index:       usize,
        /// Optional destination index.
        destination: Option<usize>,
    },
    /// Reorder categories.
    MoveCategory {
        /// Source index.
        from: usize,
        /// Destination index after removal.
        to:   usize,
    },
    /// Add an empty entry with the next unused authored ID.
    AddEntry {
        /// Category index.
        category: usize,
        /// Optional insertion index.
        index:    Option<usize>,
    },
    /// Remove an entry.
    RemoveEntry {
        /// Category index.
        category: usize,
        /// Entry index.
        index:    usize,
    },
    /// Duplicate an entry with a fresh authored ID.
    DuplicateEntry {
        /// Category index.
        category:    usize,
        /// Source entry index.
        index:       usize,
        /// Optional destination index.
        destination: Option<usize>,
    },
    /// Reorder an entry without changing its authored ID.
    MoveEntry {
        /// Category index.
        category: usize,
        /// Source index.
        from:     usize,
        /// Destination index after removal.
        to:       usize,
    },
    /// Low-level Advanced GFF operation.
    Raw(GffEdit),
}

/// Source-aware native JRL document.
#[derive(Debug, Clone)]
pub struct JrlDocument(StructuredDocument);

impl JrlDocument {
    /// Parses binary or JSON JRL bytes.
    pub fn from_bytes(
        bytes: impl AsRef<[u8]>,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        StructuredDocument::from_bytes(StructuredKind::Jrl, bytes, context).map(Self)
    }

    /// Parses JRL bytes while asserting the source encoding supplied by the
    /// package/editor boundary.
    pub fn from_bytes_with_context(
        bytes: impl AsRef<[u8]>,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        let document = Self::from_bytes(bytes, context)?;
        if document.encoding() != encoding {
            return Err(SemanticError::new(format!(
                "JRL source encoding is {}, expected {}",
                document.encoding(),
                encoding
            )));
        }
        Ok(document)
    }

    /// Creates a JRL around a native root.
    pub fn from_root(
        root: GffRoot,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        StructuredDocument::from_root(StructuredKind::Jrl, root, encoding, context).map(Self)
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

    /// Creates a neutral empty journal.
    pub fn new(
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        StructuredDocument::new(StructuredKind::Jrl, encoding, context).map(Self)
    }

    /// Creates a JRL from a typed request.
    pub fn from_constructor_request(
        encoding: GffSourceEncoding,
        request: StructuredConstructorRequest,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        StructuredDocument::from_constructor_request(
            StructuredKind::Jrl,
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

    /// Returns current root.
    #[must_use]
    pub fn root(&self) -> &GffRoot {
        self.0.root()
    }

    /// Returns mutable root.
    pub fn root_mut(&mut self) -> &mut GffRoot {
        self.0.root_mut()
    }

    /// Returns requested encoding.
    #[must_use]
    pub const fn encoding(&self) -> GffSourceEncoding {
        self.0.encoding()
    }

    /// Sets requested encoding.
    pub fn set_encoding(&mut self, encoding: GffSourceEncoding) {
        self.0.set_encoding(encoding);
    }

    /// Returns dirty state.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.0.is_dirty()
    }

    /// Validates only the non-negotiable JRL file type.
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

    /// Reverts to source baseline.
    pub fn revert(&mut self) -> Result<(), SemanticError> {
        self.0.revert()
    }

    /// Replaces root after Advanced GFF edit.
    pub fn replace_root(&mut self, root: GffRoot) -> Result<(), SemanticError> {
        self.0.replace_root(root)
    }

    /// Applies a typed edit transactionally.
    pub fn apply_edit(&mut self, edit: JrlEdit) -> Result<GffEditResult, SemanticError> {
        let mut candidate = self.clone();
        let result = candidate.apply_inner(edit)?;
        *self = candidate;
        Ok(result)
    }

    fn apply_inner(&mut self, edit: JrlEdit) -> Result<GffEditResult, SemanticError> {
        match edit {
            JrlEdit::Generic(edit) => self.0.apply_edit(edit),
            JrlEdit::Raw(edit) => gff_result(self.0.document_mut().apply_edit(edit)),
            JrlEdit::SetCategoryField {
                category,
                label,
                value,
            } => {
                let field_path = GffPath::field(CATEGORIES)
                    .push_list_index(category)
                    .push_field(label.clone());
                let value = preserve_localized_field(self.root(), &field_path, value);
                self.0.apply_edit(StructuredEdit::SetListEntryField {
                    list_path: GffPath::field(CATEGORIES),
                    index: category,
                    label,
                    value,
                })
            }
            JrlEdit::SetEntryField {
                category,
                entry,
                label,
                value,
            } => {
                let field_path = GffPath::field(CATEGORIES)
                    .push_list_index(category)
                    .push_field(ENTRY_LIST)
                    .push_list_index(entry)
                    .push_field(label.clone());
                let value = preserve_localized_field(self.root(), &field_path, value);
                self.0.apply_edit(StructuredEdit::SetListEntryField {
                    list_path: GffPath::field(CATEGORIES)
                        .push_list_index(category)
                        .push_field(ENTRY_LIST),
                    index: entry,
                    label,
                    value,
                })
            }
            JrlEdit::AddCategory {
                index,
                tag,
            } => self.add_category(index, tag),
            JrlEdit::RemoveCategory {
                index,
            } => self.remove_category(index),
            JrlEdit::DuplicateCategory {
                index,
                destination,
            } => self.duplicate_category(index, destination),
            JrlEdit::MoveCategory {
                from,
                to,
            } => self.move_category(from, to),
            JrlEdit::AddEntry {
                category,
                index,
            } => self.add_entry(category, index),
            JrlEdit::RemoveEntry {
                category,
                index,
            } => self.remove_entry(category, index),
            JrlEdit::DuplicateEntry {
                category,
                index,
                destination,
            } => self.duplicate_entry(category, index, destination),
            JrlEdit::MoveEntry {
                category,
                from,
                to,
            } => self.move_entry(category, from, to),
        }
    }

    /// Applies a native inverse.
    pub fn apply_inverse(&mut self, inverse: &GffInverse) -> Result<GffEditResult, SemanticError> {
        self.0.apply_inverse(inverse)
    }

    /// Projects categories and ordered entries.
    #[must_use]
    pub fn projection(&self) -> JrlProjection {
        let core = self.0.projection();
        let categories = categories_projection(self.root(), &core);
        let diagnostics = self.diagnostics();
        JrlProjection {
            fields: core.fields.clone(),
            root: core.root.clone(),
            core,
            categories,
            diagnostics,
        }
    }

    /// Returns non-blocking JRL diagnostics.
    #[must_use]
    pub fn diagnostics(&self) -> Vec<GffDiagnostic> {
        let mut diagnostics = self.0.diagnostics();
        let Some(categories) = categories_ref(self.root()) else {
            diagnostics.push(GffDiagnostic::warning(
                "jrl.missingCategories",
                "JRL Categories is missing; the document remains losslessly editable",
            ));
            return diagnostics;
        };
        let mut tags = BTreeSet::new();
        for (category_index, category) in categories.iter().enumerate() {
            if let Some(tag) = first_text(category, &["Tag"])
                && !tag.is_empty()
                && !tags.insert(tag.to_ascii_lowercase())
            {
                diagnostics.push(
                    GffDiagnostic::warning(
                        "jrl.duplicateCategoryTag",
                        format!("category tag {tag:?} is duplicated"),
                    )
                    .at_path(GffPath::field(CATEGORIES).push_list_index(category_index)),
                );
            }
            if let Some(priority) = first_integer(category, &["Priority"])
                && !(0..=4).contains(&priority)
            {
                diagnostics.push(
                    GffDiagnostic::warning(
                        "jrl.priorityRange",
                        format!("category priority {priority} is outside 0..=4"),
                    )
                    .at_path(GffPath::field(CATEGORIES).push_list_index(category_index)),
                );
            }
            if let Some(entries) = entry_list(category) {
                let mut ids = BTreeSet::new();
                for (entry_index, entry) in entries.iter().enumerate() {
                    if let Some(id) = first_integer(entry, &["ID"])
                        && !ids.insert(id)
                    {
                        diagnostics.push(
                            GffDiagnostic::warning(
                                "jrl.duplicateEntryId",
                                format!(
                                    "category {category_index} contains duplicate entry ID {id}"
                                ),
                            )
                            .at_path(
                                GffPath::field(CATEGORIES)
                                    .push_list_index(category_index)
                                    .push_field(ENTRY_LIST)
                                    .push_list_index(entry_index),
                            ),
                        );
                    }
                }
            }
        }
        diagnostics
    }

    /// Resolves all authored resource references.
    pub fn resolve_references<R: GffResourceResolver>(
        &self,
        resolver: &R,
    ) -> Vec<SemanticResourceReference> {
        self.0.resolve_references(resolver)
    }

    fn add_category(
        &mut self,
        index: Option<usize>,
        tag: Option<String>,
    ) -> Result<GffEditResult, SemanticError> {
        let categories = categories_ref(self.root()).map_or(&[][..], |value| value.as_slice());
        let mut row = default_category();
        let chosen = tag.unwrap_or_else(|| unique_tag(categories));
        row.put_value("Tag", GffValue::CExoString(chosen))
            .map_err(SemanticError::from)?;
        let position = index.unwrap_or(categories.len()).min(categories.len());
        let mut updated = categories.to_vec();
        updated.insert(position, row);
        replace_list(self, GffPath::field(CATEGORIES), updated)
    }

    fn remove_category(&mut self, index: usize) -> Result<GffEditResult, SemanticError> {
        let categories = categories_ref(self.root())
            .ok_or_else(|| SemanticError::new("JRL Categories is missing or not a list"))?;
        if index >= categories.len() {
            return Err(SemanticError::new("JRL category index is out of range"));
        }
        let mut updated = categories.to_vec();
        updated.remove(index);
        replace_list(self, GffPath::field(CATEGORIES), updated)
    }

    fn duplicate_category(
        &mut self,
        index: usize,
        destination: Option<usize>,
    ) -> Result<GffEditResult, SemanticError> {
        let categories = categories_ref(self.root())
            .ok_or_else(|| SemanticError::new("JRL Categories is missing or not a list"))?;
        let source = categories
            .get(index)
            .ok_or_else(|| SemanticError::new("JRL category index is out of range"))?;
        let mut row = source.clone();
        row.id = next_id(categories);
        row.put_value("Tag", GffValue::CExoString(unique_tag(categories)))
            .map_err(SemanticError::from)?;
        let position = destination
            .unwrap_or(index.saturating_add(1))
            .min(categories.len());
        let mut updated = categories.to_vec();
        updated.insert(position, row);
        replace_list(self, GffPath::field(CATEGORIES), updated)
    }

    fn move_category(&mut self, from: usize, to: usize) -> Result<GffEditResult, SemanticError> {
        let categories = categories_ref(self.root())
            .ok_or_else(|| SemanticError::new("JRL Categories is missing or not a list"))?;
        if from >= categories.len() {
            return Err(SemanticError::new("JRL category index is out of range"));
        }
        let mut updated = categories.to_vec();
        let row = updated.remove(from);
        let destination = to.min(updated.len());
        updated.insert(destination, row);
        replace_list(self, GffPath::field(CATEGORIES), updated)
    }

    fn add_entry(
        &mut self,
        category: usize,
        index: Option<usize>,
    ) -> Result<GffEditResult, SemanticError> {
        let categories = categories_ref(self.root())
            .ok_or_else(|| SemanticError::new("JRL Categories is missing or not a list"))?;
        let category_row = categories
            .get(category)
            .ok_or_else(|| SemanticError::new("JRL category index is out of range"))?;
        let entries = entry_list(category_row).map_or(&[][..], |value| value.as_slice());
        let row = default_entry(next_entry_id(entries));
        let position = index.unwrap_or(entries.len()).min(entries.len());
        let mut updated_entries = entries.to_vec();
        updated_entries.insert(position, row);
        let mut updated_categories = categories.to_vec();
        let category_row = updated_categories
            .get_mut(category)
            .ok_or_else(|| SemanticError::new("JRL category index is out of range"))?;
        set_entry_list(category_row, updated_entries)?;
        replace_list(self, GffPath::field(CATEGORIES), updated_categories)
    }

    fn remove_entry(
        &mut self,
        category: usize,
        index: usize,
    ) -> Result<GffEditResult, SemanticError> {
        let categories = categories_ref(self.root())
            .ok_or_else(|| SemanticError::new("JRL Categories is missing or not a list"))?;
        let Some(category_row) = categories.get(category) else {
            return Err(SemanticError::new("JRL category index is out of range"));
        };
        let entries = entry_list(category_row)
            .ok_or_else(|| SemanticError::new("JRL EntryList is missing or not a list"))?;
        if index >= entries.len() {
            return Err(SemanticError::new("JRL entry index is out of range"));
        }
        let mut updated_entries = entries.to_vec();
        updated_entries.remove(index);
        let mut updated_categories = categories.to_vec();
        let category_row = updated_categories
            .get_mut(category)
            .ok_or_else(|| SemanticError::new("JRL category index is out of range"))?;
        set_entry_list(category_row, updated_entries)?;
        replace_list(self, GffPath::field(CATEGORIES), updated_categories)
    }

    fn duplicate_entry(
        &mut self,
        category: usize,
        index: usize,
        destination: Option<usize>,
    ) -> Result<GffEditResult, SemanticError> {
        let categories = categories_ref(self.root())
            .ok_or_else(|| SemanticError::new("JRL Categories is missing or not a list"))?;
        let category_row = categories
            .get(category)
            .ok_or_else(|| SemanticError::new("JRL category index is out of range"))?;
        let entries = entry_list(category_row)
            .ok_or_else(|| SemanticError::new("JRL EntryList is missing or not a list"))?;
        let source = entries
            .get(index)
            .ok_or_else(|| SemanticError::new("JRL entry index is out of range"))?;
        let mut row = source.clone();
        row.id = next_id(entries);
        row.put_value("ID", GffValue::Dword(next_entry_id(entries)))
            .map_err(SemanticError::from)?;
        let position = destination
            .unwrap_or(index.saturating_add(1))
            .min(entries.len());
        let mut updated_entries = entries.to_vec();
        updated_entries.insert(position, row);
        let mut updated_categories = categories.to_vec();
        let category_row = updated_categories
            .get_mut(category)
            .ok_or_else(|| SemanticError::new("JRL category index is out of range"))?;
        set_entry_list(category_row, updated_entries)?;
        replace_list(self, GffPath::field(CATEGORIES), updated_categories)
    }

    fn move_entry(
        &mut self,
        category: usize,
        from: usize,
        to: usize,
    ) -> Result<GffEditResult, SemanticError> {
        let categories = categories_ref(self.root())
            .ok_or_else(|| SemanticError::new("JRL Categories is missing or not a list"))?;
        let category_row = categories
            .get(category)
            .ok_or_else(|| SemanticError::new("JRL category index is out of range"))?;
        let entries = entry_list(category_row)
            .ok_or_else(|| SemanticError::new("JRL EntryList is missing or not a list"))?;
        if from >= entries.len() {
            return Err(SemanticError::new("JRL entry index is out of range"));
        }
        let mut updated_entries = entries.to_vec();
        let row = updated_entries.remove(from);
        let destination = to.min(updated_entries.len());
        updated_entries.insert(destination, row);
        let mut updated_categories = categories.to_vec();
        let category_row = updated_categories
            .get_mut(category)
            .ok_or_else(|| SemanticError::new("JRL category index is out of range"))?;
        set_entry_list(category_row, updated_entries)?;
        replace_list(self, GffPath::field(CATEGORIES), updated_categories)
    }
}

impl SemanticGffDocument for JrlDocument {
    fn gff_document(&self) -> &GffDocument {
        self.document()
    }

    fn gff_document_mut(&mut self) -> &mut GffDocument {
        self.document_mut()
    }
}

fn categories_ref(root: &GffRoot) -> Option<&Vec<GffStruct>> {
    root.fields()
        .iter()
        .find(|(label, _)| label.eq_ignore_ascii_case(CATEGORIES))
        .and_then(|(_, field)| match field.value() {
            GffValue::List(rows) => Some(rows),
            _ => None,
        })
}

fn entry_list(row: &GffStruct) -> Option<&Vec<GffStruct>> {
    row.fields()
        .iter()
        .find(|(label, _)| label.eq_ignore_ascii_case(ENTRY_LIST))
        .and_then(|(_, field)| match field.value() {
            GffValue::List(entries) => Some(entries),
            _ => None,
        })
}

fn set_entry_list(row: &mut GffStruct, entries: Vec<GffStruct>) -> Result<(), SemanticError> {
    if let Some(label) = row
        .fields()
        .iter()
        .find(|(label, _)| label.eq_ignore_ascii_case(ENTRY_LIST))
        .map(|(label, _)| label.clone())
    {
        row.put_value(label, GffValue::List(entries))
            .map_err(SemanticError::from)
    } else {
        row.put_value(ENTRY_LIST, GffValue::List(entries))
            .map_err(SemanticError::from)
    }
}

fn default_category() -> GffStruct {
    let mut row = GffStruct::new(-1);
    let _ = row.put_value("Comment", GffValue::CExoString(String::new()));
    let _ = row.put_value("EntryList", GffValue::List(Vec::new()));
    let _ = row.put_value(
        "Name",
        GffValue::CExoLocString(LocalizedString::empty().to_gff()),
    );
    let _ = row.put_value("Picture", GffValue::Dword(0));
    let _ = row.put_value("Priority", GffValue::Dword(0));
    let _ = row.put_value("Tag", GffValue::CExoString(String::new()));
    let _ = row.put_value("XP", GffValue::Dword(0));
    row
}

fn default_entry(id: u32) -> GffStruct {
    let mut row = GffStruct::new(-1);
    let _ = row.put_value("End", GffValue::Byte(0));
    let _ = row.put_value("ID", GffValue::Dword(id));
    let _ = row.put_value(
        "Text",
        GffValue::CExoLocString(LocalizedString::empty().to_gff()),
    );
    row
}

fn next_id(rows: &[GffStruct]) -> i32 {
    rows.iter()
        .map(|row| row.id)
        .max()
        .unwrap_or(-1)
        .saturating_add(1)
}

fn next_entry_id(rows: &[GffStruct]) -> u32 {
    rows.iter()
        .filter_map(|row| first_integer(row, &["ID"]))
        .filter_map(|value| u32::try_from(value).ok())
        .max()
        .unwrap_or(0)
        .saturating_add(1)
}

fn unique_tag(categories: &[GffStruct]) -> String {
    let used = categories
        .iter()
        .filter_map(|row| first_text(row, &["Tag"]))
        .map(str::to_ascii_lowercase)
        .collect::<BTreeSet<_>>();
    (0..)
        .map(|index| format!("new_category_{index}"))
        .find(|tag| !used.contains(tag))
        .unwrap_or_else(|| "new_category".to_string())
}

fn categories_projection(root: &GffRoot, core: &StructuredProjection) -> Vec<JournalCategoryView> {
    let Some(categories) = categories_ref(root) else {
        return Vec::new();
    };
    categories
        .iter()
        .enumerate()
        .map(|(category_index, category)| {
            let category_path = GffPath::field(CATEGORIES).push_list_index(category_index);
            let category_id = core
                .lists
                .iter()
                .find(|list| list.path == GffPath::field(CATEGORIES))
                .and_then(|list| list.rows.get(category_index))
                .map(|row| row.id.clone())
                .unwrap_or_else(|| format!("jrl:category:{category_index}:{}", category.id));
            let entries = entry_list(category)
                .map(|entries| {
                    let list_path = category_path.clone().push_field(ENTRY_LIST);
                    let stable_rows = core.lists.iter().find(|list| list.path == list_path);
                    entries
                        .iter()
                        .enumerate()
                        .map(|(entry_index, entry)| {
                            let id = stable_rows
                                .and_then(|list| list.rows.get(entry_index))
                                .map(|row| row.id.clone())
                                .unwrap_or_else(|| {
                                    format!("jrl:entry:{category_index}:{entry_index}:{}", entry.id)
                                });
                            JournalEntryView {
                                id,
                                index: entry_index,
                                struct_id: entry.id,
                                entry_id: first_integer(entry, &["ID"]),
                                end: first_integer(entry, &["End"]),
                                text: first_localized(entry, &["Text"]),
                                fields: row_fields(entry, &list_path, entry_index),
                                raw: entry.clone(),
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            JournalCategoryView {
                id: category_id,
                index: category_index,
                struct_id: category.id,
                tag: first_text(category, &["Tag"]).map(ToOwned::to_owned),
                name: first_localized(category, &["Name"]),
                priority: first_integer(category, &["Priority"]),
                xp: first_integer(category, &["XP"]),
                fields: row_fields(category, &GffPath::field(CATEGORIES), category_index),
                entries,
                raw: category.clone(),
            }
        })
        .collect()
}

fn row_fields(row: &GffStruct, list_path: &GffPath, index: usize) -> Vec<SemanticField> {
    row.fields()
        .iter()
        .map(|(label, field)| SemanticField {
            path:  list_path
                .clone()
                .push_list_index(index)
                .push_field(label.clone()),
            label: label.clone(),
            kind:  field.kind(),
            value: field.value().clone(),
        })
        .collect()
}

/// Updates the selected language in a journal's `CExoLocString` when the edit
/// contains only text. Keeps the TLK reference and all other translations.
fn preserve_localized_field(root: &GffRoot, path: &GffPath, replacement: GffValue) -> GffValue {
    let GffValue::CExoLocString(replacement) = replacement else {
        return replacement;
    };
    let Some(field) = field_at(root, path) else {
        return GffValue::CExoLocString(replacement);
    };
    let GffValue::CExoLocString(current) = field.value() else {
        return GffValue::CExoLocString(replacement);
    };

    let mut merged = current.clone();
    if replacement.str_ref != BAD_STRREF {
        merged.str_ref = replacement.str_ref;
    }
    for (language_gender, text) in replacement.entries {
        if let Some((_, current_text)) = merged
            .entries
            .iter_mut()
            .find(|(current_language_gender, _)| *current_language_gender == language_gender)
        {
            *current_text = text;
        } else {
            merged.entries.push((language_gender, text));
        }
    }
    GffValue::CExoLocString(merged)
}

fn replace_list(
    document: &mut JrlDocument,
    path: GffPath,
    rows: Vec<GffStruct>,
) -> Result<GffEditResult, SemanticError> {
    gff_result(document.0.document_mut().apply_edit(GffEdit::SetField {
        path,
        value: GffValue::List(rows),
    }))
}

/// Convenience constructor for an empty journal.
pub fn new_jrl(encoding: GffSourceEncoding) -> Result<JrlDocument, SemanticError> {
    JrlDocument::new(encoding, NwnTextContext::english())
}
