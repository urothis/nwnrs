//! [`GffRoot`] holds the field tree. [`GffDocument`] adds the original bytes,
//! source encoding and saved state. Each edit transaction records how to undo
//! it.

use std::{fmt, io::Cursor};

use crate::{
    encoding::NwnTextContext,
    gff::{GffError, GffField, GffResult, GffRoot, GffStruct, GffValue},
};

/// The source encoding used by a GFF document.
///
/// GFF has the same typed tree in its binary and canonical JSON forms. The
/// encoding is kept on the document rather than inferred again by a caller so
/// Save As and no-op writes can make an intentional choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GffSourceEncoding {
    /// BioWare's binary `GFF V3.2` representation.
    Binary,
    /// The canonical `neverwinter.nim` JSON representation.
    Json,
}

impl GffSourceEncoding {
    /// Returns the stable presentation label for this encoding.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Binary => "binary",
            Self::Json => "json",
        }
    }

    /// Checks whether this is the canonical JSON representation.
    #[must_use]
    pub const fn is_json(self) -> bool {
        matches!(self, Self::Json)
    }
}

impl fmt::Display for GffSourceEncoding {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.label())
    }
}

/// Segment of a path through a GFF tree.
///
/// A field segment selects a field on the current structure. A list-index
/// segment selects one structure in the immediately preceding list field. For
/// example, `Field("CreatureList")`, `ListIndex(2)`, `Field("ResRef")`
/// identifies the `ResRef` field in the third creature.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum GffPathSegment {
    /// A field label on the current structure.
    Field(String),
    /// An element index in a list field.
    ListIndex(usize),
}

/// A path into a GFF tree. Separate path segments keep labels containing
/// punctuation unambiguous in edits and diagnostics.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct GffPath {
    segments: Vec<GffPathSegment>,
}

impl GffPath {
    /// Creates a path referring to the root structure.
    #[must_use]
    pub const fn root() -> Self {
        Self {
            segments: Vec::new(),
        }
    }

    /// Creates a path referring to a root field.
    #[must_use]
    pub fn field(label: impl Into<String>) -> Self {
        Self::root().push_field(label)
    }

    /// Appends a field segment.
    #[must_use]
    pub fn push_field(mut self, label: impl Into<String>) -> Self {
        self.segments.push(GffPathSegment::Field(label.into()));
        self
    }

    /// Appends a list-index segment.
    #[must_use]
    pub fn push_list_index(mut self, index: usize) -> Self {
        self.segments.push(GffPathSegment::ListIndex(index));
        self
    }

    /// Returns all path segments in authored traversal order.
    #[must_use]
    pub fn segments(&self) -> &[GffPathSegment] {
        &self.segments
    }

    /// Checks whether this path refers to the root structure.
    #[must_use]
    pub fn is_root(&self) -> bool {
        self.segments.is_empty()
    }

    /// Returns the final field label, if the path ends at a field.
    #[must_use]
    pub fn last_field(&self) -> Option<&str> {
        match self.segments.last() {
            Some(GffPathSegment::Field(label)) => Some(label.as_str()),
            _ => None,
        }
    }

    fn parent_and_label(&self) -> GffResult<(&[GffPathSegment], &str)> {
        let Some(GffPathSegment::Field(label)) = self.segments.last() else {
            return Err(GffError::msg(format!(
                "GFF path must end in a field label: {self}"
            )));
        };
        let parent_len = self
            .segments
            .len()
            .checked_sub(1)
            .ok_or_else(|| GffError::msg("GFF field path is empty"))?;
        let parent = self
            .segments
            .get(..parent_len)
            .ok_or_else(|| GffError::msg("GFF field path parent is invalid"))?;
        Ok((parent, label.as_str()))
    }

    fn with_last_field(&self, label: impl Into<String>) -> GffResult<Self> {
        if self.last_field().is_none() {
            return Err(GffError::msg(format!(
                "GFF path must end in a field label: {self}"
            )));
        }
        let mut result = self.clone();
        if let Some(GffPathSegment::Field(last)) = result.segments.last_mut() {
            *last = label.into();
        }
        Ok(result)
    }
}

impl fmt::Display for GffPath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.segments.is_empty() {
            return formatter.write_str("$");
        }
        for segment in &self.segments {
            match segment {
                GffPathSegment::Field(label) => {
                    formatter.write_str(".")?;
                    formatter.write_str(label)?;
                }
                GffPathSegment::ListIndex(index) => write!(formatter, "[{index}]")?,
            }
        }
        Ok(())
    }
}

/// Severity of a format or authored-data diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GffDiagnosticSeverity {
    /// Informational detail that does not indicate invalid data.
    Info,
    /// An unusual or unresolved value that can still be saved losslessly.
    Warning,
    /// A structural or reference problem that blocks a specific operation.
    Error,
}

/// A format-independent, source-addressable GFF diagnostic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GffDiagnostic {
    /// Stable diagnostic code.
    pub code:     String,
    /// Human-readable explanation.
    pub message:  String,
    /// Severity of the problem.
    pub severity: GffDiagnosticSeverity,
    /// GFF path associated with the problem, when one is known.
    pub path:     Option<GffPath>,
}

impl GffDiagnostic {
    /// Creates a diagnostic without a path.
    #[must_use]
    pub fn new(
        code: impl Into<String>,
        severity: GffDiagnosticSeverity,
        message: impl Into<String>,
    ) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            severity,
            path: None,
        }
    }

    /// Creates an informational diagnostic.
    #[must_use]
    pub fn info(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(code, GffDiagnosticSeverity::Info, message)
    }

    /// Creates a warning diagnostic.
    #[must_use]
    pub fn warning(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(code, GffDiagnosticSeverity::Warning, message)
    }

    /// Creates an error diagnostic.
    #[must_use]
    pub fn error(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(code, GffDiagnosticSeverity::Error, message)
    }

    /// Associates this diagnostic with a GFF path.
    #[must_use]
    pub fn at_path(mut self, path: GffPath) -> Self {
        self.path = Some(path);
        self
    }
}

/// A resource reference used by semantic projections and resolvers.
///
/// This deliberately contains no package or filesystem policy. A package layer
/// can attach provenance to the corresponding resolution without making the
/// format crate depend on that layer.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GffResourceReference {
    /// Authored resource reference, without a required extension.
    pub resref:        String,
    /// Optional authored extension, without a leading dot.
    pub extension:     Option<String>,
    /// Optional numeric NWN resource type identifier.
    pub resource_type: Option<u16>,
}

impl GffResourceReference {
    /// Creates a reference with no extension or numeric type.
    #[must_use]
    pub fn new(resref: impl Into<String>) -> Self {
        Self {
            resref:        resref.into(),
            extension:     None,
            resource_type: None,
        }
    }

    /// Sets an extension on this reference.
    #[must_use]
    pub fn with_extension(mut self, extension: impl Into<String>) -> Self {
        let extension = extension.into();
        self.extension = Some(extension.trim_start_matches('.').to_ascii_lowercase());
        self
    }

    /// Sets a numeric NWN resource type on this reference.
    #[must_use]
    pub const fn with_resource_type(mut self, resource_type: u16) -> Self {
        self.resource_type = Some(resource_type);
        self
    }

    /// Returns the case-insensitive identity used for matching authored
    /// resource references.
    #[must_use]
    pub fn normalized_resref(&self) -> String {
        self.resref.trim().to_ascii_lowercase()
    }
}

/// Query supplied to a [`GffResourceResolver`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GffResourceQuery {
    /// Reference to resolve.
    pub reference:     GffResourceReference,
    /// Whether the caller needs resource bytes in addition to metadata.
    pub include_bytes: bool,
}

impl GffResourceQuery {
    /// Creates a metadata-only query.
    #[must_use]
    pub fn new(reference: GffResourceReference) -> Self {
        Self {
            reference,
            include_bytes: false,
        }
    }

    /// Requests bytes as part of the resolution.
    #[must_use]
    pub const fn with_bytes(mut self, include_bytes: bool) -> Self {
        self.include_bytes = include_bytes;
        self
    }
}

/// Resource metadata and optional bytes returned by a resolver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GffResourceResolution {
    /// Reference that was resolved.
    pub reference:  GffResourceReference,
    /// Optional display name supplied by the resource graph.
    pub label:      Option<String>,
    /// Optional bytes requested by the query.
    pub bytes:      Option<Vec<u8>>,
    /// Human-readable provenance, such as a package or installation layer.
    pub provenance: Option<String>,
    /// Whether the resolved source is writable by the owning package layer.
    pub writable:   bool,
}

impl GffResourceResolution {
    /// Creates an empty resolution for a known reference.
    #[must_use]
    pub fn new(reference: GffResourceReference) -> Self {
        Self {
            reference,
            label: None,
            bytes: None,
            provenance: None,
            writable: false,
        }
    }
}

/// A resolver error that can cross a format/frontend boundary without
/// requiring the format crate to know a package error type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GffResolveError {
    message: String,
}

impl GffResolveError {
    /// Creates a resolver error.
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

impl fmt::Display for GffResolveError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for GffResolveError {}

/// Format-independent resource resolution supplied by a host package layer.
pub trait GffResourceResolver {
    /// Resolves one resource reference, optionally returning its bytes.
    fn resolve(
        &self,
        query: &GffResourceQuery,
    ) -> Result<Option<GffResourceResolution>, GffResolveError>;
}

/// A single lossless mutation against a GFF tree.
///
/// `RestoreField` is public because inverse edits must be complete: it retains
/// the original [`GffField`] (including its native provenance) instead of
/// reducing an undo operation to a value-only replacement.
#[derive(Debug, Clone, PartialEq)]
pub enum GffEdit {
    /// Replaces a field or inserts it at the end when it is absent.
    SetField {
        /// Path ending at the target field.
        path:  GffPath,
        /// New typed value.
        value: GffValue,
    },
    /// Removes a field if it exists.
    RemoveField {
        /// Path ending at the target field.
        path: GffPath,
    },
    /// Inserts a new field into a structure at a stored-order position.
    InsertField {
        /// Path to the containing structure.
        path:  GffPath,
        /// Stored-order insertion position.
        index: usize,
        /// New field label.
        label: String,
        /// New typed value.
        value: GffValue,
    },
    /// Renames a field without changing its position or value.
    RenameField {
        /// Path ending at the existing field label.
        path:      GffPath,
        /// Replacement label.
        new_label: String,
    },
    /// Inserts a structure into a list field.
    InsertListEntry {
        /// Path ending at the list field.
        path:  GffPath,
        /// Stored-order insertion position.
        index: usize,
        /// New list entry.
        entry: GffStruct,
    },
    /// Removes a structure from a list field.
    RemoveListEntry {
        /// Path ending at the list field.
        path:  GffPath,
        /// Entry index to remove.
        index: usize,
    },
    /// Moves one structure within a list field.
    MoveListEntry {
        /// Path ending at the list field.
        path: GffPath,
        /// Original entry index.
        from: usize,
        /// Destination entry index after removal.
        to:   usize,
    },
    /// Restores an existing field at its original stored-order position.
    RestoreField {
        /// Path to the containing structure.
        path:  GffPath,
        /// Original stored-order position.
        index: usize,
        /// Original field label.
        label: String,
        /// Original field, including native provenance.
        field: GffField,
    },
}

impl GffEdit {
    /// Returns a stable human-readable operation label.
    #[must_use]
    pub fn label(&self) -> &'static str {
        match self {
            Self::SetField {
                ..
            } => "Set GFF field",
            Self::RemoveField {
                ..
            } => "Remove GFF field",
            Self::InsertField {
                ..
            } => "Insert GFF field",
            Self::RenameField {
                ..
            } => "Rename GFF field",
            Self::InsertListEntry {
                ..
            } => "Insert GFF list entry",
            Self::RemoveListEntry {
                ..
            } => "Remove GFF list entry",
            Self::MoveListEntry {
                ..
            } => "Move GFF list entry",
            Self::RestoreField {
                ..
            } => "Restore GFF field",
        }
    }
}

/// An ordered, exhaustive inverse for a GFF mutation.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GffInverse {
    edits: Vec<GffEdit>,
}

impl GffInverse {
    /// Creates an inverse from ordered edit operations.
    #[must_use]
    pub fn new(edits: Vec<GffEdit>) -> Self {
        Self {
            edits,
        }
    }

    /// Returns the inverse operations in application order.
    #[must_use]
    pub fn edits(&self) -> &[GffEdit] {
        &self.edits
    }

    /// Checks whether this inverse contains no operations.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.edits.is_empty()
    }

    /// Consumes the inverse and returns its operations.
    #[must_use]
    pub fn into_edits(self) -> Vec<GffEdit> {
        self.edits
    }
}

/// The result of a transactional GFF mutation.
#[derive(Debug, Clone, PartialEq)]
pub struct GffEditResult {
    /// Stable human-readable operation label.
    pub label:   String,
    /// Complete inverse operation set.
    pub inverse: GffInverse,
}

/// A source-aware, lossless GFF document.
///
/// The original bytes and parsed root form the clean baseline. A document whose
/// root is unchanged always returns the retained bytes for a same- encoding
/// write, including non-canonical JSON formatting and binary layout. Once
/// edited, binary and JSON output is produced by the native GFF writers.
#[derive(Debug, Clone)]
pub struct GffDocument {
    root:            GffRoot,
    original_root:   GffRoot,
    original_bytes:  Vec<u8>,
    source_encoding: GffSourceEncoding,
    context:         NwnTextContext,
    dirty:           bool,
}

impl GffDocument {
    /// Parses either binary GFF or canonical JSON based on its leading bytes.
    ///
    /// JSON is identified after optional UTF-8 whitespace or a UTF-8 BOM. A
    /// malformed payload is returned as a native [`GffError`] rather than
    /// being treated as a different format.
    pub fn from_bytes(bytes: impl AsRef<[u8]>, context: NwnTextContext) -> GffResult<Self> {
        let bytes = bytes.as_ref();
        if is_json_source(bytes) {
            Self::from_json_bytes(bytes, context)
        } else {
            Self::from_binary_bytes(bytes, context)
        }
    }

    /// Parses a binary GFF source while retaining its exact bytes.
    pub fn from_binary_bytes(bytes: impl AsRef<[u8]>, context: NwnTextContext) -> GffResult<Self> {
        let bytes = bytes.as_ref();
        let root = crate::gff::read_gff_root(&mut Cursor::new(bytes), context)?;
        Ok(Self::from_parsed_root(
            root,
            bytes.to_vec(),
            GffSourceEncoding::Binary,
            context,
        ))
    }

    /// Parses canonical GFF JSON while retaining its exact source bytes.
    pub fn from_json_bytes(bytes: impl AsRef<[u8]>, context: NwnTextContext) -> GffResult<Self> {
        let bytes = bytes.as_ref();
        let root = crate::gff::gff_root_from_json_bytes(bytes)?;
        Ok(Self::from_parsed_root(
            root,
            bytes.to_vec(),
            GffSourceEncoding::Json,
            context,
        ))
    }

    /// Creates a document from a root and emits the selected encoding as its
    /// initial clean source.
    pub fn from_root(
        root: GffRoot,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> GffResult<Self> {
        let bytes = encode_root(&root, encoding, context)?;
        Ok(Self::from_parsed_root(root, bytes, encoding, context))
    }

    fn from_parsed_root(
        root: GffRoot,
        original_bytes: Vec<u8>,
        source_encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Self {
        Self {
            original_root: root.clone(),
            root,
            original_bytes,
            source_encoding,
            context,
            dirty: false,
        }
    }

    /// Returns the mutable GFF tree.
    ///
    /// The document recomputes dirty state from the clean baseline, so merely
    /// borrowing this value does not create a false dirty state.
    pub fn root_mut(&mut self) -> &mut GffRoot {
        &mut self.root
    }

    /// Returns the GFF tree.
    #[must_use]
    pub fn root(&self) -> &GffRoot {
        &self.root
    }

    /// Returns the original clean GFF tree.
    #[must_use]
    pub fn original_root(&self) -> &GffRoot {
        &self.original_root
    }

    /// Returns the exact source bytes from which this document was opened or
    /// last marked saved.
    #[must_use]
    pub fn original_bytes(&self) -> &[u8] {
        &self.original_bytes
    }

    /// Compatibility alias for callers that call source bytes the source.
    #[must_use]
    pub fn source_bytes(&self) -> &[u8] {
        self.original_bytes()
    }

    /// Returns the source encoding retained by this document.
    #[must_use]
    pub const fn source_encoding(&self) -> GffSourceEncoding {
        self.source_encoding
    }

    /// Returns the text context used to decode and encode native strings.
    #[must_use]
    pub const fn text_context(&self) -> NwnTextContext {
        self.context
    }

    /// Checks whether the authoritative root differs from the clean source.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.dirty || self.root != self.original_root
    }

    /// Returns the current bytes in the retained source encoding.
    ///
    /// Same-encoding clean output is the exact original byte sequence. Dirty
    /// output is generated by the native binary or JSON writer.
    pub fn to_bytes(&self) -> GffResult<Vec<u8>> {
        self.to_bytes_as(self.source_encoding)
    }

    /// Returns the current bytes in an explicitly selected encoding.
    pub fn to_bytes_as(&self, encoding: GffSourceEncoding) -> GffResult<Vec<u8>> {
        if encoding == self.source_encoding && !self.is_dirty() {
            return Ok(self.original_bytes.clone());
        }
        encode_root(&self.root, encoding, self.context)
    }

    /// Writes the current bytes in the retained source encoding.
    pub fn write<W: std::io::Write>(&self, writer: &mut W) -> GffResult<()> {
        writer.write_all(&self.to_bytes()?)?;
        Ok(())
    }

    /// Writes the current bytes in an explicitly selected encoding.
    pub fn write_as<W: std::io::Write>(
        &self,
        writer: &mut W,
        encoding: GffSourceEncoding,
    ) -> GffResult<()> {
        writer.write_all(&self.to_bytes_as(encoding)?)?;
        Ok(())
    }

    /// Applies one generic mutation transactionally and returns its complete
    /// inverse.
    pub fn apply_edit(&mut self, edit: GffEdit) -> GffResult<GffEditResult> {
        let result = self.root.apply_edit(edit)?;
        self.dirty = self.root != self.original_root;
        Ok(result)
    }

    /// Applies a sequence of generic mutations as one transaction.
    ///
    /// Every edit is evaluated against a cloned root. If any edit fails the
    /// document is left untouched; on success the returned inverse contains
    /// the individual inverse edits in reverse application order, so the
    /// complete batch can be undone atomically by a host editor.
    pub fn apply_edits<I>(&mut self, edits: I) -> GffResult<GffEditResult>
    where
        I: IntoIterator<Item = GffEdit>,
    {
        let mut candidate = self.root.clone();
        let mut inverses = Vec::new();
        let mut count = 0usize;
        for edit in edits {
            let result = candidate.apply_edit(edit)?;
            inverses.push(result.inverse.into_edits());
            count = count.saturating_add(1);
        }
        let mut inverse = Vec::new();
        for edits in inverses.into_iter().rev() {
            inverse.extend(edits);
        }
        self.root = candidate;
        self.dirty = self.root != self.original_root;
        Ok(GffEditResult {
            label:   format!("Apply {count} GFF edits"),
            inverse: GffInverse::new(inverse),
        })
    }

    /// Applies an inverse transactionally. The returned result is itself
    /// undoable and can be registered by a host editor.
    pub fn apply_inverse(&mut self, inverse: &GffInverse) -> GffResult<GffEditResult> {
        let mut candidate = self.root.clone();
        let mut redo = Vec::new();
        for edit in inverse.edits() {
            let applied = apply_edit_to_root(&mut candidate, edit)?;
            redo.extend(applied.into_edits());
        }
        redo.reverse();
        self.root = candidate;
        self.dirty = self.root != self.original_root;
        Ok(GffEditResult {
            label:   "Apply GFF inverse".to_string(),
            inverse: GffInverse::new(redo),
        })
    }

    /// Commits a successfully persisted byte sequence as the new clean
    /// baseline. The bytes are reparsed in the selected encoding first so a
    /// caller cannot accidentally mark unrelated data as saved.
    pub fn mark_saved(
        &mut self,
        bytes: impl AsRef<[u8]>,
        encoding: GffSourceEncoding,
    ) -> GffResult<()> {
        let bytes = bytes.as_ref();
        let parsed = match encoding {
            GffSourceEncoding::Binary => Self::from_binary_bytes(bytes, self.context)?,
            GffSourceEncoding::Json => Self::from_json_bytes(bytes, self.context)?,
        };
        if !roots_semantically_equal(&parsed.root, &self.root) {
            return Err(GffError::msg(
                "cannot mark GFF bytes saved: serialized root differs from document root",
            ));
        }
        self.root = parsed.root;
        self.original_root = self.root.clone();
        self.original_bytes = bytes.to_vec();
        self.source_encoding = encoding;
        self.dirty = false;
        Ok(())
    }

    /// Reverts the document to its retained clean source.
    pub fn revert(&mut self) -> GffResult<()> {
        let restored = match self.source_encoding {
            GffSourceEncoding::Binary => {
                Self::from_binary_bytes(&self.original_bytes, self.context)?
            }
            GffSourceEncoding::Json => Self::from_json_bytes(&self.original_bytes, self.context)?,
        };
        self.root = restored.root;
        self.original_root = self.root.clone();
        self.dirty = false;
        Ok(())
    }
}

impl PartialEq for GffDocument {
    fn eq(&self, other: &Self) -> bool {
        self.root == other.root
            && self.original_root == other.original_root
            && self.original_bytes == other.original_bytes
            && self.source_encoding == other.source_encoding
            && self.context == other.context
            && self.is_dirty() == other.is_dirty()
    }
}

fn is_json_source(bytes: &[u8]) -> bool {
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    bytes
        .iter()
        .find(|byte| !byte.is_ascii_whitespace())
        .is_some_and(|byte| *byte == b'{')
}

fn encode_root(
    root: &GffRoot,
    encoding: GffSourceEncoding,
    context: NwnTextContext,
) -> GffResult<Vec<u8>> {
    match encoding {
        GffSourceEncoding::Binary => {
            let mut output = Cursor::new(Vec::new());
            crate::gff::write_gff_root(&mut output, root, context)?;
            Ok(output.into_inner())
        }
        GffSourceEncoding::Json => crate::gff::gff_root_to_json_bytes(root),
    }
}

fn roots_semantically_equal(left: &GffRoot, right: &GffRoot) -> bool {
    left.file_type == right.file_type
        && left.file_version == right.file_version
        && structs_semantically_equal(&left.root, &right.root)
}

fn structs_semantically_equal(left: &GffStruct, right: &GffStruct) -> bool {
    left.id == right.id
        && left.fields().len() == right.fields().len()
        // The binary decoder retains authored field order while the
        // canonical JSON writer orders fields for deterministic output.  A
        // persisted root is therefore semantically equal when it contains
        // the same labelled fields, regardless of that representation-level
        // ordering.  List rows remain ordered in `values_semantically_equal`.
        && left.fields().iter().all(|(left_label, left_field)| {
            right
                .get_field(left_label)
                .is_some_and(|right_field| {
                    values_semantically_equal(left_field.value(), right_field.value())
                })
        })
}

fn values_semantically_equal(left: &GffValue, right: &GffValue) -> bool {
    match (left, right) {
        (GffValue::Struct(left), GffValue::Struct(right)) => {
            structs_semantically_equal(left, right)
        }
        (GffValue::List(left), GffValue::List(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .zip(right)
                    .all(|(left, right)| structs_semantically_equal(left, right))
        }
        _ => left == right,
    }
}

impl GffRoot {
    /// Applies one generic mutation transactionally and returns its complete
    /// inverse.
    pub fn apply_edit(&mut self, edit: GffEdit) -> GffResult<GffEditResult> {
        let mut candidate = self.clone();
        let inverse = apply_edit_to_root(&mut candidate, &edit)?;
        *self = candidate;
        Ok(GffEditResult {
            label: edit.label().to_string(),
            inverse,
        })
    }
}

fn apply_edit_to_root(root: &mut GffRoot, edit: &GffEdit) -> GffResult<GffInverse> {
    match edit {
        GffEdit::SetField {
            path,
            value,
        } => {
            let (parent_path, label) = path.parent_and_label()?;
            let parent = resolve_struct_mut(root, parent_path)?;
            if let Some(index) = parent
                .fields()
                .iter()
                .position(|(existing, _)| existing == label)
            {
                let old = parent
                    .fields()
                    .get(index)
                    .map(|(_, field)| field.clone())
                    .ok_or_else(|| GffError::msg("GFF field disappeared during mutation"))?;
                let field = parent
                    .get_field_mut(label)
                    .ok_or_else(|| GffError::msg("GFF field disappeared during mutation"))?;
                *field.value_mut() = value.clone();
                Ok(GffInverse::new(vec![GffEdit::RestoreField {
                    path: path_for_segments(parent_path),
                    index,
                    label: label.to_string(),
                    field: old,
                }]))
            } else {
                parent.put_value(label.to_string(), value.clone())?;
                Ok(GffInverse::new(vec![GffEdit::RemoveField {
                    path: path.clone(),
                }]))
            }
        }
        GffEdit::RemoveField {
            path,
        } => {
            let (parent_path, label) = path.parent_and_label()?;
            let parent = resolve_struct_mut(root, parent_path)?;
            let index = parent
                .fields()
                .iter()
                .position(|(existing, _)| existing == label)
                .ok_or_else(|| GffError::msg(format!("GFF field not found at {path}")))?;
            let field = parent
                .remove(label)
                .ok_or_else(|| GffError::msg(format!("GFF field not found at {path}")))?;
            Ok(GffInverse::new(vec![GffEdit::RestoreField {
                path: path_for_segments(parent_path),
                index,
                label: label.to_string(),
                field,
            }]))
        }
        GffEdit::InsertField {
            path,
            index,
            label,
            value,
        } => {
            let parent = resolve_struct_mut(root, path.segments())?;
            parent.insert_field(*index, label.clone(), GffField::new(value.clone()))?;
            let inverse_path = path.clone().push_field(label.clone());
            Ok(GffInverse::new(vec![GffEdit::RemoveField {
                path: inverse_path,
            }]))
        }
        GffEdit::RenameField {
            path,
            new_label,
        } => {
            let old_label = path
                .last_field()
                .ok_or_else(|| GffError::msg(format!("GFF path must end in a field: {path}")))?;
            let parent_len =
                path.segments().len().checked_sub(1).ok_or_else(|| {
                    GffError::msg(format!("GFF path must end in a field: {path}"))
                })?;
            let parent_path = path
                .segments()
                .get(..parent_len)
                .ok_or_else(|| GffError::msg("GFF field path parent is invalid"))?;
            let parent = resolve_struct_mut(root, parent_path)?;
            parent.rename_field(old_label, new_label.clone())?;
            Ok(GffInverse::new(vec![GffEdit::RenameField {
                path:      path.with_last_field(new_label.clone())?,
                new_label: old_label.to_string(),
            }]))
        }
        GffEdit::InsertListEntry {
            path,
            index,
            entry,
        } => {
            let list = resolve_list_mut(root, path)?;
            let actual_index = (*index).min(list.len());
            list.insert(actual_index, entry.clone());
            Ok(GffInverse::new(vec![GffEdit::RemoveListEntry {
                path:  path.clone(),
                index: actual_index,
            }]))
        }
        GffEdit::RemoveListEntry {
            path,
            index,
        } => {
            let list = resolve_list_mut(root, path)?;
            let entry = list.get(*index).cloned().ok_or_else(|| {
                GffError::msg(format!("GFF list index out of bounds at {path}[{index}]"))
            })?;
            list.remove(*index);
            Ok(GffInverse::new(vec![GffEdit::InsertListEntry {
                path: path.clone(),
                index: *index,
                entry,
            }]))
        }
        GffEdit::MoveListEntry {
            path,
            from,
            to,
        } => {
            let list = resolve_list_mut(root, path)?;
            if *from >= list.len() {
                return Err(GffError::msg(format!(
                    "GFF list index out of bounds at {path}[{from}]"
                )));
            }
            let entry = list.remove(*from);
            let actual_to = (*to).min(list.len());
            list.insert(actual_to, entry);
            Ok(GffInverse::new(vec![GffEdit::MoveListEntry {
                path: path.clone(),
                from: actual_to,
                to:   *from,
            }]))
        }
        GffEdit::RestoreField {
            path,
            index,
            label,
            field,
        } => {
            let parent = resolve_struct_mut(root, path.segments())?;
            if let Some(existing_index) = parent
                .fields()
                .iter()
                .position(|(existing, _)| existing == label)
            {
                let existing_field = parent
                    .remove(label)
                    .ok_or_else(|| GffError::msg("GFF field disappeared during restoration"))?;
                parent.insert_field(*index, label.clone(), field.clone())?;
                return Ok(GffInverse::new(vec![GffEdit::RestoreField {
                    path:  path.clone(),
                    index: existing_index,
                    label: label.clone(),
                    field: existing_field,
                }]));
            }
            parent.insert_field(*index, label.clone(), field.clone())?;
            let inverse_path = path.clone().push_field(label.clone());
            Ok(GffInverse::new(vec![GffEdit::RemoveField {
                path: inverse_path,
            }]))
        }
    }
}

fn path_for_segments(segments: &[GffPathSegment]) -> GffPath {
    GffPath {
        segments: segments.to_vec(),
    }
}

fn resolve_struct_mut<'root>(
    root: &'root mut GffRoot,
    segments: &[GffPathSegment],
) -> GffResult<&'root mut GffStruct> {
    resolve_struct_mut_from(&mut root.root, segments)
}

fn resolve_struct_mut_from<'root>(
    current: &'root mut GffStruct,
    segments: &[GffPathSegment],
) -> GffResult<&'root mut GffStruct> {
    if segments.is_empty() {
        return Ok(current);
    }
    let Some(GffPathSegment::Field(label)) = segments.first() else {
        return Err(GffError::msg("GFF structure path must begin with a field"));
    };
    let field = current
        .get_field_mut(label)
        .ok_or_else(|| GffError::msg(format!("GFF field not found at .{label}")))?;
    match segments.get(1) {
        Some(GffPathSegment::ListIndex(index)) => {
            let GffValue::List(entries) = field.value_mut() else {
                return Err(GffError::msg(format!("GFF field .{label} is not a list")));
            };
            let entry = entries.get_mut(*index).ok_or_else(|| {
                GffError::msg(format!("GFF list index out of bounds at .{label}[{index}]"))
            })?;
            let remaining = segments
                .get(2..)
                .ok_or_else(|| GffError::msg("GFF structure path is invalid"))?;
            resolve_struct_mut_from(entry, remaining)
        }
        Some(GffPathSegment::Field(next_label)) => {
            let GffValue::Struct(entry) = field.value_mut() else {
                return Err(GffError::msg(format!("GFF field .{label} is not a struct")));
            };
            let remaining = segments
                .get(1..)
                .ok_or_else(|| GffError::msg("GFF structure path is invalid"))?;
            resolve_struct_mut_from(entry, remaining)
                .map_err(|error| GffError::msg(format!("{error} (while entering .{next_label})")))
        }
        None => Err(GffError::msg(format!(
            "GFF path ending at .{label} refers to a field, not a structure"
        ))),
    }
}

fn resolve_field_mut<'root>(
    root: &'root mut GffRoot,
    path: &GffPath,
) -> GffResult<&'root mut GffField> {
    let (parent_path, label) = path.parent_and_label()?;
    let parent = resolve_struct_mut(root, parent_path)?;
    parent
        .get_field_mut(label)
        .ok_or_else(|| GffError::msg(format!("GFF field not found at {path}")))
}

fn resolve_list_mut<'root>(
    root: &'root mut GffRoot,
    path: &GffPath,
) -> GffResult<&'root mut Vec<GffStruct>> {
    let field = resolve_field_mut(root, path)?;
    match field.value_mut() {
        GffValue::List(entries) => Ok(entries),
        value => Err(GffError::msg(format!(
            "GFF field at {path} is {}, expected list",
            value.kind() as u32
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gff::{GffValue, write_gff_root};

    fn binary_fixture() -> Vec<u8> {
        let mut root = GffRoot::new("UTC ");
        root.put_value("Tag", GffValue::CExoString("before".to_string()))
            .expect("valid fixture");
        root.put_value(
            "Items",
            GffValue::List(vec![GffStruct::new(1), GffStruct::new(2)]),
        )
        .expect("valid fixture");
        let mut bytes = Cursor::new(Vec::new());
        write_gff_root(&mut bytes, &root, NwnTextContext::english()).expect("write fixture");
        bytes.into_inner()
    }

    #[test]
    fn binary_noop_reuses_original_bytes() {
        let bytes = binary_fixture();
        let document = GffDocument::from_binary_bytes(&bytes, NwnTextContext::english())
            .expect("parse fixture");
        assert!(!document.is_dirty());
        assert_eq!(document.to_bytes().expect("write"), bytes);
    }

    #[test]
    fn json_noop_reuses_noncanonical_original_bytes() {
        let bytes =
            br#" { "__data_type": "UTC ", "Tag": { "type": "cexostring", "value": "before" } }
"#;
        let document = GffDocument::from_json_bytes(bytes, NwnTextContext::english())
            .expect("parse JSON fixture");
        assert!(!document.is_dirty());
        assert_eq!(document.to_bytes().expect("write"), bytes);
    }

    #[test]
    fn edit_and_inverse_restore_exact_source() {
        let bytes = binary_fixture();
        let mut document =
            GffDocument::from_bytes(&bytes, NwnTextContext::english()).expect("parse fixture");
        let result = document
            .apply_edit(GffEdit::SetField {
                path:  GffPath::field("Tag"),
                value: GffValue::CExoString("after".to_string()),
            })
            .expect("set field");
        assert!(document.is_dirty());
        assert_ne!(document.to_bytes().expect("write"), bytes);
        document
            .apply_inverse(&result.inverse)
            .expect("apply inverse");
        assert!(!document.is_dirty());
        assert_eq!(document.to_bytes().expect("write"), bytes);
    }

    #[test]
    fn nested_list_paths_and_order_are_transactional() {
        let mut root = GffRoot::new("GIT ");
        let mut first = GffStruct::new(10);
        first
            .put_value("Tag", GffValue::CExoString("first".to_string()))
            .expect("field");
        root.put_value("Objects", GffValue::List(vec![first, GffStruct::new(20)]))
            .expect("list");
        let mut document =
            GffDocument::from_root(root, GffSourceEncoding::Json, NwnTextContext::english())
                .expect("document");
        let path = GffPath::field("Objects")
            .push_list_index(0)
            .push_field("Tag");
        let result = document
            .apply_edit(GffEdit::SetField {
                path,
                value: GffValue::CExoString("changed".to_string()),
            })
            .expect("nested edit");
        assert!(document.is_dirty());
        document.apply_inverse(&result.inverse).expect("undo");
        assert!(!document.is_dirty());
    }

    #[test]
    fn edit_batches_are_atomic_and_have_one_exhaustive_inverse() {
        let bytes = binary_fixture();
        let mut document =
            GffDocument::from_bytes(&bytes, NwnTextContext::english()).expect("parse fixture");
        let result = document
            .apply_edits([
                GffEdit::SetField {
                    path:  GffPath::field("Tag"),
                    value: GffValue::CExoString("one".to_string()),
                },
                GffEdit::SetField {
                    path:  GffPath::field("Missing").push_field("Nested"),
                    value: GffValue::Int(2),
                },
            ])
            .expect_err("invalid second edit must abort the complete batch");
        assert!(result.to_string().contains("GFF field not found"));
        assert_eq!(
            document.root().root.get_field("Tag").unwrap().value(),
            &GffValue::CExoString("before".to_string())
        );
        assert!(!document.is_dirty());

        let result = document
            .apply_edits([
                GffEdit::SetField {
                    path:  GffPath::field("Tag"),
                    value: GffValue::CExoString("one".to_string()),
                },
                GffEdit::SetField {
                    path:  GffPath::field("Tag"),
                    value: GffValue::CExoString("two".to_string()),
                },
            ])
            .expect("valid batch");
        assert_eq!(
            document.root().root.get_field("Tag").unwrap().value(),
            &GffValue::CExoString("two".to_string())
        );
        document.apply_inverse(&result.inverse).expect("undo batch");
        assert_eq!(document.to_bytes().expect("restored bytes"), bytes);
        assert!(!document.is_dirty());
    }

    #[test]
    fn resource_queries_are_normalized_without_package_policy() {
        let reference = GffResourceReference::new(" NW_CHICKEN ")
            .with_extension(".utc")
            .with_resource_type(2027);
        assert_eq!(reference.normalized_resref(), "nw_chicken");
        assert_eq!(reference.extension.as_deref(), Some("utc"));
        assert_eq!(reference.resource_type, Some(2027));
    }

    #[test]
    fn inverse_application_rolls_back_when_any_operation_fails() {
        let bytes = binary_fixture();
        let mut document =
            GffDocument::from_bytes(&bytes, NwnTextContext::english()).expect("parse fixture");
        let inverse = GffInverse::new(vec![
            GffEdit::SetField {
                path:  GffPath::field("Tag"),
                value: GffValue::CExoString("changed".to_string()),
            },
            GffEdit::RemoveField {
                path: GffPath::field("Missing"),
            },
        ]);

        assert!(document.apply_inverse(&inverse).is_err());
        assert_eq!(document.to_bytes().expect("write"), bytes);
        assert!(!document.is_dirty());
    }
}
