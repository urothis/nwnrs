//! Shared semantic projection and editing primitives.

use std::collections::BTreeMap;

use crate::{
    gff::{
        GffCExoLocString, GffDiagnostic, GffDocument, GffFieldKind, GffPath, GffPathSegment,
        GffResourceQuery, GffResourceReference, GffResourceResolution, GffResourceResolver,
        GffResult, GffStruct, GffValue,
    },
    localization::BAD_STRREF,
};

/// A stable document-local identity for a semantic row.
///
/// Identities are opaque to callers. In particular, a list index is not an
/// identity: reordering an authored list leaves the identity attached to its
/// original record.
pub type StableId = String;

/// Common boundary implemented by every semantic GFF document.
///
/// Package/editor adapters can use this trait for uniform lifecycle handling
/// (source bytes, encoding, dirty state, backup, and revert) without knowing
/// the format-specific projection or edit vocabulary.
pub trait SemanticGffDocument {
    /// Returns the source-aware document.
    fn gff_document(&self) -> &GffDocument;
    /// Mutably borrows the source-aware document.
    fn gff_document_mut(&mut self) -> &mut GffDocument;
    /// Returns the current root.
    fn gff_root(&self) -> &crate::gff::GffRoot {
        self.gff_document().root()
    }
}

/// A localized value with its TLK reference and every inline language entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalizedString {
    /// The authored TLK StrRef. [`BAD_STRREF`] is retained as-is.
    pub str_ref: u32,
    /// Inline language/gender entries in authored order.
    pub entries: Vec<LocalizedEntry>,
}

/// Inline localized language/gender entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalizedEntry {
    /// NWN language/gender key as stored by `CExoLocString`.
    pub language_gender: i32,
    /// The authored text, including an empty string when explicitly present.
    pub text:            String,
}

impl LocalizedString {
    /// Creates an empty localized value with no TLK reference.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            str_ref: BAD_STRREF,
            entries: Vec::new(),
        }
    }

    /// Converts a native GFF localized value without dropping any entries.
    #[must_use]
    pub fn from_gff(value: &GffCExoLocString) -> Self {
        Self {
            str_ref: value.str_ref,
            entries: value
                .entries
                .iter()
                .map(|(language_gender, text)| LocalizedEntry {
                    language_gender: *language_gender,
                    text:            text.clone(),
                })
                .collect(),
        }
    }

    /// Converts this value to its native GFF representation.
    #[must_use]
    pub fn to_gff(&self) -> GffCExoLocString {
        GffCExoLocString {
            str_ref: self.str_ref,
            entries: self
                .entries
                .iter()
                .map(|entry| (entry.language_gender, entry.text.clone()))
                .collect(),
        }
    }

    /// Returns the inline text for a language/gender key, if present.
    #[must_use]
    pub fn text(&self, language_gender: i32) -> Option<&str> {
        self.entries
            .iter()
            .find(|entry| entry.language_gender == language_gender)
            .map(|entry| entry.text.as_str())
    }

    /// Inserts or updates one language/gender override while retaining every
    /// other entry and the original StrRef.
    pub fn set_text(&mut self, language_gender: i32, text: impl Into<String>) {
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|entry| entry.language_gender == language_gender)
        {
            entry.text = text.into();
        } else {
            self.entries.push(LocalizedEntry {
                language_gender,
                text: text.into(),
            });
        }
    }
}

/// A field in a recursive semantic projection.
#[derive(Debug, Clone)]
pub struct SemanticField {
    /// Address of the field from the GFF root.
    pub path:  GffPath,
    /// Field label in authored spelling.
    pub label: String,
    /// Native field kind.
    pub kind:  GffFieldKind,
    /// Native typed value. Unknown fields are not erased or coerced.
    pub value: GffValue,
}

impl PartialEq for SemanticField {
    fn eq(&self, other: &Self) -> bool {
        self.path == other.path
            && self.label == other.label
            && self.kind == other.kind
            && values_semantically_equal(&self.value, &other.value)
    }
}

fn values_semantically_equal(left: &GffValue, right: &GffValue) -> bool {
    match (left, right) {
        (GffValue::Struct(left), GffValue::Struct(right)) => {
            left.id == right.id
                && left.fields().len() == right.fields().len()
                && left.fields().iter().zip(right.fields()).all(
                    |((left_label, left_field), (right_label, right_field))| {
                        left_label == right_label
                            && values_semantically_equal(left_field.value(), right_field.value())
                    },
                )
        }
        (GffValue::List(left), GffValue::List(right)) => {
            left.len() == right.len()
                && left.iter().zip(right).all(|(left, right)| {
                    values_semantically_equal(
                        &GffValue::Struct(left.clone()),
                        &GffValue::Struct(right.clone()),
                    )
                })
        }
        _ => left == right,
    }
}

/// A resolved resource reference together with the field that authored it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticResourceReference {
    /// Path to the source `ResRef` field.
    pub path:       GffPath,
    /// Resource reference parsed from the authored value.
    pub reference:  GffResourceReference,
    /// Resolution result, or `None` when the resolver returned no winner.
    pub resolution: Option<GffResourceResolution>,
    /// Non-blocking resolver diagnostic, when resolution failed.
    pub diagnostic: Option<GffDiagnostic>,
}

/// A generic semantic error that can be returned by a typed edit or
/// constructor without leaking an editor/package error type into `nwtypes`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticError {
    message: String,
}

impl SemanticError {
    /// Creates a semantic error.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    /// Returns the error message.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl std::fmt::Display for SemanticError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for SemanticError {}

impl From<crate::gff::GffError> for SemanticError {
    fn from(error: crate::gff::GffError) -> Self {
        Self::new(error.to_string())
    }
}

/// Recursively projects every field, including unknown and extension fields.
#[must_use]
pub fn project_fields(root: &crate::gff::GffRoot) -> Vec<SemanticField> {
    let mut fields = Vec::new();
    collect_fields(&root.root, &[], &mut fields);
    fields
}

fn collect_fields(
    structure: &GffStruct,
    prefix: &[GffPathSegment],
    fields: &mut Vec<SemanticField>,
) {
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
            GffValue::Struct(child) => collect_fields(child, &segments, fields),
            GffValue::List(entries) => {
                for (index, entry) in entries.iter().enumerate() {
                    let mut entry_segments = segments.clone();
                    entry_segments.push(GffPathSegment::ListIndex(index));
                    collect_fields(entry, &entry_segments, fields);
                }
            }
            _ => {}
        }
    }
}

/// Converts public path segments to a path value.
#[must_use]
pub fn path_from_segments(segments: &[GffPathSegment]) -> GffPath {
    let mut path = GffPath::root();
    for segment in segments {
        path = match segment {
            GffPathSegment::Field(label) => path.push_field(label.clone()),
            GffPathSegment::ListIndex(index) => path.push_list_index(*index),
        };
    }
    path
}

/// Returns the native field at a structural path.
#[must_use]
pub fn field_at<'a>(
    root: &'a crate::gff::GffRoot,
    path: &GffPath,
) -> Option<&'a crate::gff::GffField> {
    let GffPathSegment::Field(label) = path.segments().last()? else {
        return None;
    };
    let parent_end = path.segments().len().saturating_sub(1);
    let parent_path = path.segments().get(..parent_end)?;
    let structure = struct_at(root, parent_path)?;
    structure.get_field(label)
}

/// Returns the structure selected by a path.
#[must_use]
pub fn struct_at<'a>(
    root: &'a crate::gff::GffRoot,
    segments: &[GffPathSegment],
) -> Option<&'a GffStruct> {
    struct_at_from(&root.root, segments)
}

fn struct_at_from<'a>(
    current: &'a GffStruct,
    segments: &[GffPathSegment],
) -> Option<&'a GffStruct> {
    if segments.is_empty() {
        return Some(current);
    }
    let GffPathSegment::Field(label) = segments.first()? else {
        return None;
    };
    let field = current.get_field(label)?;
    match segments.get(1) {
        Some(GffPathSegment::ListIndex(index)) => {
            let GffValue::List(entries) = field.value() else {
                return None;
            };
            struct_at_from(entries.get(*index)?, segments.get(2..)?)
        }
        Some(GffPathSegment::Field(_)) => {
            let GffValue::Struct(child) = field.value() else {
                return None;
            };
            struct_at_from(child, segments.get(1..)?)
        }
        None => None,
    }
}

/// Returns a value selected by a path.
#[must_use]
pub fn value_at<'a>(root: &'a crate::gff::GffRoot, path: &GffPath) -> Option<&'a GffValue> {
    field_at(root, path).map(|field| field.value())
}

/// Best-effort integer extraction from every native integer kind.
#[must_use]
pub fn integer_value(value: &GffValue) -> Option<i64> {
    match value {
        GffValue::Byte(value) => Some(i64::from(*value)),
        GffValue::Char(value) => Some(i64::from(*value)),
        GffValue::Word(value) => Some(i64::from(*value)),
        GffValue::Short(value) => Some(i64::from(*value)),
        GffValue::Dword(value) => Some(i64::from(*value)),
        GffValue::Int(value) => Some(i64::from(*value)),
        GffValue::Dword64(value) => i64::try_from(*value).ok(),
        GffValue::Int64(value) => Some(*value),
        _ => None,
    }
}

/// Returns the first textual value among the field labels.
#[must_use]
pub fn first_text<'a>(structure: &'a GffStruct, labels: &[&str]) -> Option<&'a str> {
    labels.iter().find_map(|label| {
        let field = structure
            .fields()
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(label))
            .map(|(_, field)| field)?;
        match field.value() {
            GffValue::CExoString(value) | GffValue::ResRef(value) => Some(value.as_str()),
            _ => None,
        }
    })
}

/// Returns the first integer value among the field labels.
#[must_use]
pub fn first_integer(structure: &GffStruct, labels: &[&str]) -> Option<i64> {
    labels.iter().find_map(|label| {
        structure
            .fields()
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(label))
            .map(|(_, field)| field)
            .and_then(|field| integer_value(field.value()))
    })
}

/// Applies a set of already-typed field values to a native structure while
/// retaining the ordinary GFF field-order and type rules. Frontend adapters can
/// decode their wire values into [`GffValue`] and delegate the actual
/// structural mutation here instead of owning a second GFF writer.
pub fn apply_field_values<I>(structure: &mut GffStruct, fields: I) -> Result<(), SemanticError>
where
    I: IntoIterator<Item = (String, GffValue)>,
{
    for (label, value) in fields {
        structure
            .put_value(label, value)
            .map_err(SemanticError::from)?;
    }
    Ok(())
}

/// Returns the case-insensitive resource identity represented by a source file
/// name. Callers may pass either a full path or a bare file name. The optional
/// JSON and format suffixes are removed so `Foo.UTC.JSON`, `foo.utc`, and `foo`
/// all identify the same authored resource.
#[must_use]
pub fn source_resref(source: &str, extension: &str) -> String {
    let mut source = source
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(source)
        .trim()
        .to_ascii_lowercase();
    if source.ends_with(".json") {
        source.truncate(source.len().saturating_sub(".json".len()));
    }
    let suffix = format!(
        ".{}",
        extension.trim_start_matches('.').to_ascii_lowercase()
    );
    if source.ends_with(&suffix) {
        source.truncate(source.len().saturating_sub(suffix.len()));
    }
    source
}

/// Builds non-blocking diagnostics for a source-name/`ResRef` mismatch.
///
/// This is a native semantic helper rather than an editor concern: every
/// frontend should report the same mismatch while preserving the authored
/// value. `labels` is ordered and may contain aliases used by a format (for
/// example `TemplateResRef` and legacy `ResRef`).
#[must_use]
pub fn source_resref_diagnostics(
    root: &crate::gff::GffRoot,
    source: &str,
    extension: &str,
    labels: &[&str],
    code: &str,
) -> Vec<GffDiagnostic> {
    let source = source_resref(source, extension);
    labels
        .iter()
        .filter_map(|label| {
            let value = first_text(&root.root, &[*label])?;
            if value.trim().is_empty() || value.eq_ignore_ascii_case(&source) {
                return None;
            }
            Some(
                GffDiagnostic::warning(
                    code,
                    format!(
                        "{label} {value:?} does not match source ResRef {source:?}; authored \
                         value was preserved"
                    ),
                )
                .at_path(GffPath::field(*label)),
            )
        })
        .collect()
}

/// Returns a localized value among the field labels.
#[must_use]
pub fn first_localized(structure: &GffStruct, labels: &[&str]) -> Option<LocalizedString> {
    labels.iter().find_map(|label| {
        let field = structure
            .fields()
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(label))
            .map(|(_, field)| field)?;
        let GffValue::CExoLocString(value) = field.value() else {
            return None;
        };
        Some(LocalizedString::from_gff(value))
    })
}

/// Finds all authored `ResRef` fields and asks the resource graph to resolve
/// them. A missing resource or resolver error becomes a diagnostic, while
/// retaining the raw reference for editing and saving.
pub fn resolve_resource_references<R: GffResourceResolver>(
    root: &crate::gff::GffRoot,
    resolver: &R,
) -> Vec<SemanticResourceReference> {
    let fields = project_fields(root);
    fields
        .into_iter()
        .filter_map(|field| {
            let GffValue::ResRef(resref) = field.value else {
                return None;
            };
            if resref.trim().is_empty() {
                return None;
            }
            let extension = resource_extension(&field.label);
            let reference = if extension.is_empty() {
                GffResourceReference::new(resref)
            } else {
                GffResourceReference::new(resref).with_extension(extension)
            };
            let resource_type = resource_type(&field.label);
            let reference = if resource_type == 0 {
                reference
            } else {
                reference.with_resource_type(resource_type)
            };
            let query = GffResourceQuery::new(reference.clone());
            match resolver.resolve(&query) {
                Ok(Some(resolution)) => Some(SemanticResourceReference {
                    path: field.path,
                    reference,
                    resolution: Some(resolution),
                    diagnostic: None,
                }),
                Ok(None) => Some(SemanticResourceReference {
                    path:       field.path.clone(),
                    reference:  reference.clone(),
                    resolution: None,
                    diagnostic: Some(
                        GffDiagnostic::warning(
                            "gff.reference.unresolved",
                            format!(
                                "resource reference {:?} could not be resolved",
                                reference.resref
                            ),
                        )
                        .at_path(field.path),
                    ),
                }),
                Err(error) => Some(SemanticResourceReference {
                    path:       field.path.clone(),
                    reference:  reference.clone(),
                    resolution: None,
                    diagnostic: Some(
                        GffDiagnostic::warning(
                            "gff.reference.error",
                            format!(
                                "resource reference {:?} failed to resolve: {error}",
                                reference.resref
                            ),
                        )
                        .at_path(field.path),
                    ),
                }),
            }
        })
        .collect()
}

fn resource_extension(label: &str) -> String {
    let lower = label.to_ascii_lowercase();
    if lower.contains("script") {
        "nss".to_string()
    } else if lower.contains("conversation") || lower == "conversation" {
        "dlg".to_string()
    } else if lower.contains("portrait") {
        "plt".to_string()
    } else if lower.contains("item") || lower.contains("inventory") {
        "uti".to_string()
    } else {
        String::new()
    }
}

fn resource_type(label: &str) -> u16 {
    match resource_extension(label).as_str() {
        "nss" => 2009,
        "dlg" => 2029,
        "plt" => 6,
        "uti" => 2025,
        _ => 0,
    }
}

/// Internal identity state shared by creature and item projections.
#[derive(Debug, Clone, Default)]
pub(crate) struct StableIdentityStore {
    next:  u64,
    lists: BTreeMap<String, Vec<IdentitySlot>>,
}

#[derive(Debug, Clone)]
struct IdentitySlot {
    struct_id:   i32,
    fingerprint: String,
    id:          StableId,
}

impl StableIdentityStore {
    pub(crate) fn ids_for(
        &mut self,
        kind: &str,
        path: &GffPath,
        entries: &[GffStruct],
    ) -> Vec<StableId> {
        let key = format!("{kind}:{path}");
        let previous = self.lists.get(&key).cloned().unwrap_or_default();
        let mut used = vec![false; previous.len()];
        let mut slots = Vec::with_capacity(entries.len());
        let mut ids = Vec::with_capacity(entries.len());
        for entry in entries {
            let fingerprint = struct_fingerprint(entry);
            let found = previous
                .iter()
                .enumerate()
                .find_map(|(index, slot)| {
                    (!used.get(index).copied().unwrap_or(false)
                        && slot.struct_id == entry.id
                        && slot.fingerprint == fingerprint)
                        .then_some(index)
                })
                .or_else(|| {
                    previous.iter().enumerate().find_map(|(index, slot)| {
                        (!used.get(index).copied().unwrap_or(false) && slot.struct_id == entry.id)
                            .then_some(index)
                    })
                })
                .or_else(|| {
                    previous.iter().enumerate().find_map(|(index, slot)| {
                        (!used.get(index).copied().unwrap_or(false)
                            && slot.fingerprint == fingerprint)
                            .then_some(index)
                    })
                });
            let id = if let Some(index) = found {
                if let Some(slot) = used.get_mut(index) {
                    *slot = true;
                }
                previous
                    .get(index)
                    .map(|slot| slot.id.clone())
                    .unwrap_or_else(|| {
                        self.next = self.next.saturating_add(1);
                        format!("{kind}:{:016x}", self.next)
                    })
            } else {
                self.next = self.next.saturating_add(1);
                format!("{kind}:{:016x}", self.next)
            };
            ids.push(id.clone());
            slots.push(IdentitySlot {
                struct_id: entry.id,
                fingerprint,
                id,
            });
        }
        self.lists.insert(key, slots);
        ids
    }
}

/// Deterministic structural fingerprint used only to match stable rows.
#[must_use]
pub fn struct_fingerprint(value: &GffStruct) -> String {
    let mut output = format!("id:{};", value.id);
    for (label, field) in value.fields() {
        output.push_str(label);
        output.push(':');
        fingerprint_value(field.value(), &mut output);
        output.push(';');
    }
    output
}

fn fingerprint_value(value: &GffValue, output: &mut String) {
    match value {
        GffValue::Byte(value) => output.push_str(&format!("b{value}")),
        GffValue::Char(value) => output.push_str(&format!("c{value}")),
        GffValue::Word(value) => output.push_str(&format!("w{value}")),
        GffValue::Short(value) => output.push_str(&format!("s{value}")),
        GffValue::Dword(value) => output.push_str(&format!("d{value}")),
        GffValue::Int(value) => output.push_str(&format!("i{value}")),
        GffValue::Dword64(value) => output.push_str(&format!("q{value}")),
        GffValue::Int64(value) => output.push_str(&format!("j{value}")),
        GffValue::Float(value) => output.push_str(&format!("f{:08x}", value.to_bits())),
        GffValue::Double(value) => output.push_str(&format!("e{:016x}", value.to_bits())),
        GffValue::CExoString(value) => {
            output.push('x');
            output.push_str(value);
        }
        GffValue::ResRef(value) => {
            output.push('r');
            output.push_str(value);
        }
        GffValue::CExoLocString(value) => {
            output.push_str(&format!("l{}", value.str_ref));
            for (language_gender, text) in &value.entries {
                output.push_str(&format!("{language_gender}={text}"));
            }
        }
        GffValue::Void(value) => {
            output.push('v');
            for byte in value {
                output.push_str(&format!("{byte:02x}"));
            }
        }
        GffValue::Struct(value) => {
            output.push('t');
            output.push_str(&struct_fingerprint(value));
        }
        GffValue::List(values) => {
            output.push('L');
            for value in values {
                output.push_str(&struct_fingerprint(value));
            }
        }
    }
}

/// Builds a diagnostic with a conventional field path.
#[must_use]
pub fn type_diagnostic(
    code: &str,
    label: &str,
    expected: &str,
    actual: GffFieldKind,
) -> GffDiagnostic {
    GffDiagnostic::error(
        code,
        format!("field {label:?} expected {expected}, found {:?}", actual),
    )
    .at_path(GffPath::field(label))
}

/// Returns a warning for a duplicate struct identity in a semantic list.
#[must_use]
pub fn duplicate_id_diagnostic(path: GffPath, id: i32) -> GffDiagnostic {
    GffDiagnostic::warning(
        "gff.list.duplicateStructId",
        format!("list contains duplicate struct id {id}; authored identities were preserved"),
    )
    .at_path(path)
}

/// Converts a GFF operation error into a typed semantic error.
pub(crate) fn gff_result<T>(result: GffResult<T>) -> Result<T, SemanticError> {
    result.map_err(SemanticError::from)
}
