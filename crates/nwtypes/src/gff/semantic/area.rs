//! Native semantic model for NWN area (ARE/GIT/GIC) documents.
//!
//! The area workbench is backed by the original GFF roots. Typed projections
//! are derived from those roots, while every edit touches only the requested
//! field or list entry. Unknown fields, structure IDs, native text provenance,
//! and companion-specific data therefore survive semantic edits.

use std::{
    collections::{HashMap, HashSet},
    io::Cursor,
};

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use serde_json::{Map, Value, json};

#[cfg(feature = "set")]
use crate::set::{SetFile, SetTile, parse_set};
use crate::{
    encoding::NwnTextContext,
    gff::{
        GffCExoLocString, GffDocument, GffField, GffRoot, GffSourceEncoding, GffStruct, GffValue,
        gff_root_from_json, gff_root_from_json_bytes, gff_root_to_json, read_gff_root,
    },
};

/// Canonical ARE GFF file type.
pub const ARE_FILE_TYPE: &str = "ARE ";
/// Canonical GIT GFF file type.
pub const GIT_FILE_TYPE: &str = "GIT ";
/// Canonical GIC GFF file type.
pub const GIC_FILE_TYPE: &str = "GIC ";

/// Parses one ARE/GIT/GIC payload according to its source encoding.
///
/// The returned root remains the lossless native GFF representation; callers
/// can pass it to [`AreaDocument::from_roots`] to build a composite document.
pub fn parse_area_bytes(
    bytes: &[u8],
    encoding: AreaSourceEncoding,
    context: NwnTextContext,
) -> Result<GffRoot, String> {
    match encoding {
        AreaSourceEncoding::Json => {
            gff_root_from_json_bytes(bytes).map_err(|error| error.to_string())
        }
        AreaSourceEncoding::Binary => {
            read_gff_root(&mut Cursor::new(bytes), context).map_err(|error| error.to_string())
        }
    }
}

/// Compatibility alias for callers that name the primary companion directly.
pub fn parse_are_bytes(
    bytes: &[u8],
    encoding: AreaSourceEncoding,
    context: NwnTextContext,
) -> Result<GffRoot, String> {
    let root = parse_area_bytes(bytes, encoding, context)?;
    validate_file_type(&root, ARE_FILE_TYPE)?;
    Ok(root)
}

/// Parses and validates a specific companion payload.
pub fn parse_area_companion_bytes(
    bytes: &[u8],
    companion: AreaCompanion,
    encoding: AreaSourceEncoding,
    context: NwnTextContext,
) -> Result<GffRoot, String> {
    let root = parse_area_bytes(bytes, encoding, context)?;
    let expected = match companion {
        AreaCompanion::Are => ARE_FILE_TYPE,
        AreaCompanion::Git => GIT_FILE_TYPE,
        AreaCompanion::Gic => GIC_FILE_TYPE,
    };
    validate_file_type(&root, expected)?;
    Ok(root)
}

/// Source encoding used for one member of an area companion trio.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AreaSourceEncoding {
    /// Native binary GFF.
    Binary,
    /// Canonical JSON GFF.
    Json,
}

impl AreaSourceEncoding {
    /// Returns the wire representation used by semantic snapshots.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Binary => "binary",
            Self::Json => "json",
        }
    }
}

fn source_encoding_to_gff(encoding: AreaSourceEncoding) -> GffSourceEncoding {
    match encoding {
        AreaSourceEncoding::Binary => GffSourceEncoding::Binary,
        AreaSourceEncoding::Json => GffSourceEncoding::Json,
    }
}

fn source_document_from_bytes(
    bytes: &[u8],
    encoding: AreaSourceEncoding,
    context: NwnTextContext,
) -> Result<GffDocument, String> {
    let result = match encoding {
        AreaSourceEncoding::Binary => GffDocument::from_binary_bytes(bytes, context),
        AreaSourceEncoding::Json => GffDocument::from_json_bytes(bytes, context),
    };
    result.map_err(|error| error.to_string())
}

/// Which companion is being saved or converted.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AreaCompanion {
    /// ARE definition.
    Are,
    /// GIT placed instances.
    Git,
    /// GIC comments.
    Gic,
}

/// A stable category name for one GIT list.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum GitCategory {
    /// Creature instances.
    Creature,
    /// Door instances.
    Door,
    /// Encounter instances.
    Encounter,
    /// Legacy top-level List instances.
    Legacy,
    /// Sound instances.
    Sound,
    /// Store instances.
    Store,
    /// Trigger instances.
    Trigger,
    /// Waypoint instances.
    Waypoint,
    /// Placeable instances.
    Placeable,
}

impl GitCategory {
    /// All categories in the order used by the native GIT format.
    pub const ALL: [Self; 9] = [
        Self::Creature,
        Self::Door,
        Self::Encounter,
        Self::Legacy,
        Self::Sound,
        Self::Store,
        Self::Trigger,
        Self::Waypoint,
        Self::Placeable,
    ];

    /// Returns the GFF list label for this category.
    pub const fn list_label(self) -> &'static str {
        match self {
            Self::Creature => "Creature List",
            Self::Door => "Door List",
            Self::Encounter => "Encounter List",
            Self::Legacy => "List",
            Self::Sound => "SoundList",
            Self::Store => "StoreList",
            Self::Trigger => "TriggerList",
            Self::Waypoint => "WaypointList",
            Self::Placeable => "Placeable List",
        }
    }

    /// Returns the semantic category key exposed to the webview.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Creature => "creatures",
            Self::Door => "doors",
            Self::Encounter => "encounters",
            Self::Legacy => "legacy",
            Self::Sound => "sounds",
            Self::Store => "stores",
            Self::Trigger => "triggers",
            Self::Waypoint => "waypoints",
            Self::Placeable => "placeables",
        }
    }

    /// Returns the scene renderer's category name for GIT-backed objects.
    /// Legacy top-level list entries are preserved by the editor but are not
    /// projected by the current area scene loader.
    const fn scene_kind(self) -> Option<&'static str> {
        match self {
            Self::Creature => Some("creature"),
            Self::Door => Some("door"),
            Self::Encounter => Some("encounter"),
            Self::Legacy => None,
            Self::Sound => Some("sound"),
            Self::Store => Some("store"),
            Self::Trigger => Some("trigger"),
            Self::Waypoint => Some("waypoint"),
            Self::Placeable => Some("placeable"),
        }
    }

    /// Parses either the semantic key, singular name, or GFF list label.
    pub fn parse(value: &str) -> Option<Self> {
        let normalized = value.trim().to_ascii_lowercase();
        Self::ALL.into_iter().find(|category| {
            category.key().eq_ignore_ascii_case(&normalized)
                || category.list_label().eq_ignore_ascii_case(&normalized)
                || match category {
                    Self::Creature => normalized == "creature",
                    Self::Door => normalized == "door",
                    Self::Encounter => normalized == "encounter",
                    Self::Legacy => normalized == "list",
                    Self::Sound => normalized == "sound",
                    Self::Store => normalized == "store",
                    Self::Trigger => normalized == "trigger",
                    Self::Waypoint => normalized == "waypoint",
                    Self::Placeable => normalized == "placeable",
                }
        })
    }

    /// Returns the conventional structure ID for newly created instances.
    pub const fn default_struct_id(self) -> i32 {
        match self {
            Self::Creature => 4,
            Self::Door => 8,
            Self::Encounter => 5,
            Self::Legacy => 0,
            Self::Sound => 6,
            Self::Store => 7,
            Self::Trigger => 11,
            Self::Waypoint => 5,
            Self::Placeable => 9,
        }
    }
}

/// Severity of a native area diagnostic.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AreaDiagnosticSeverity {
    /// An issue that can prevent interpretation.
    Error,
    /// A recoverable structural or reference issue.
    Warning,
    /// An informational preservation note.
    Info,
}

impl AreaDiagnosticSeverity {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Info => "info",
        }
    }
}

/// Area-workbench diagnostic.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AreaDiagnostic {
    /// Stable machine-readable code.
    pub code:     String,
    /// Diagnostic severity.
    pub severity: AreaDiagnosticSeverity,
    /// Human-readable explanation.
    pub message:  String,
    /// Optional GFF path or semantic location.
    pub path:     Option<String>,
}

impl AreaDiagnostic {
    fn new(
        code: impl Into<String>,
        severity: AreaDiagnosticSeverity,
        message: impl Into<String>,
        path: Option<String>,
    ) -> Self {
        Self {
            code: code.into(),
            severity,
            message: message.into(),
            path,
        }
    }

    fn to_json(&self) -> Value {
        let mut result = json!({
            "code": self.code,
            "severity": self.severity.as_str(),
            "message": self.message,
        });
        if let Some(path) = &self.path
            && let Some(object) = result.as_object_mut()
        {
            object.insert("path".to_string(), Value::String(path.clone()));
        }
        result
    }
}

/// The three roots owned by an area workbench.
#[derive(Clone, Debug, PartialEq)]
pub struct AreaRoots {
    /// ARE definition root.
    pub are: GffRoot,
    /// Optional GIT placed-instance root.
    pub git: Option<GffRoot>,
    /// Optional GIC comment root.
    pub gic: Option<GffRoot>,
}

/// Deterministic SET-based tile choice.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SetTileChoice {
    /// Selected SET tile ID.
    pub tile_id:     u32,
    /// Quarter-turn orientation.
    pub orientation: i32,
    /// Choice score; lower is better.
    pub score:       i64,
}

/// Request used by the deterministic SET tile selector.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SetTileRequest {
    /// Requested terrain name.
    pub terrain:      Option<String>,
    /// Requested height step.
    pub height:       Option<i32>,
    /// Neighbor terrain/crosser names in top, right, bottom, left order.
    pub neighbors:    [Option<String>; 4],
    /// Optional group restriction.
    pub group:        Option<u32>,
    /// Optional preferred crosser name.
    pub crosser:      Option<String>,
    /// Optional preferred tile ID.
    pub preferred_id: Option<u32>,
}

/// A lossless composite area document.
#[derive(Clone)]
pub struct AreaDocument {
    are:                GffRoot,
    git:                Option<GffRoot>,
    gic:                Option<GffRoot>,
    /// Source-aware clean baselines for exact untouched companion saves.
    ///
    /// The roots above remain the authoritative composite projection while
    /// these documents retain the original bytes and encoding for each
    /// companion. Once a root changes, serialization is delegated to the
    /// native `GffDocument` writer.
    are_source:         GffDocument,
    git_source:         Option<GffDocument>,
    gic_source:         Option<GffDocument>,
    are_encoding:       AreaSourceEncoding,
    git_encoding:       AreaSourceEncoding,
    gic_encoding:       AreaSourceEncoding,
    ids_by_location:    HashMap<(GitCategory, usize), String>,
    fingerprints:       HashMap<String, String>,
    anchors:            HashMap<String, String>,
    next_object_id:     u64,
    restore_snapshots:  HashMap<String, AreaRoots>,
    next_restore_token: u64,
}

/// Exhaustive native result for one composite area mutation.
#[derive(Clone, Debug, PartialEq)]
pub struct AreaEditResult {
    /// Human-readable operation label.
    pub label:        String,
    /// Complete roots before the operation.
    pub roots_before: AreaRoots,
    /// Complete roots after the operation.
    pub roots_after:  AreaRoots,
}

impl AreaEditResult {
    /// Returns the complete inverse root payload for this operation.
    #[must_use]
    pub fn inverse_roots(&self) -> &AreaRoots {
        &self.roots_before
    }

    /// Returns the complete redo root payload for this operation.
    #[must_use]
    pub fn redo_roots(&self) -> &AreaRoots {
        &self.roots_after
    }
}

impl AreaDocument {
    /// Creates a structurally valid empty ARE and optional companion roots.
    ///
    /// The minimal roots are valid for all supported source encodings.
    #[must_use]
    #[expect(
        clippy::expect_used,
        reason = "preserve the existing infallible constructor for known-valid minimal roots"
    )]
    pub fn new(
        are_encoding: AreaSourceEncoding,
        git_encoding: AreaSourceEncoding,
        gic_encoding: AreaSourceEncoding,
        create_git: bool,
        create_gic: bool,
    ) -> Self {
        Self::try_new(
            are_encoding,
            git_encoding,
            gic_encoding,
            create_git,
            create_gic,
        )
        .expect("minimal area roots must serialize")
    }

    /// Creates a structurally valid empty ARE and optional companion roots.
    ///
    /// Fails if a root cannot be serialized in its selected source encoding.
    pub fn try_new(
        are_encoding: AreaSourceEncoding,
        git_encoding: AreaSourceEncoding,
        gic_encoding: AreaSourceEncoding,
        create_git: bool,
        create_gic: bool,
    ) -> Result<Self, String> {
        let are = minimal_are_root();
        let git = create_git.then(minimal_git_root);
        let gic = create_gic.then(minimal_gic_root);
        let are_source = GffDocument::from_root(
            are.clone(),
            source_encoding_to_gff(are_encoding),
            NwnTextContext::default(),
        )
        .map_err(|error| format!("minimal ARE source: {error}"))?;
        let git_source = git
            .clone()
            .map(|root| {
                GffDocument::from_root(
                    root,
                    source_encoding_to_gff(git_encoding),
                    NwnTextContext::default(),
                )
                .map_err(|error| format!("minimal GIT source: {error}"))
            })
            .transpose()?;
        let gic_source = gic
            .clone()
            .map(|root| {
                GffDocument::from_root(
                    root,
                    source_encoding_to_gff(gic_encoding),
                    NwnTextContext::default(),
                )
                .map_err(|error| format!("minimal GIC source: {error}"))
            })
            .transpose()?;
        let mut document = Self {
            are,
            git,
            gic,
            are_source,
            git_source,
            gic_source,
            are_encoding,
            git_encoding,
            gic_encoding,
            ids_by_location: HashMap::new(),
            fingerprints: HashMap::new(),
            anchors: HashMap::new(),
            next_object_id: 1,
            restore_snapshots: HashMap::new(),
            next_restore_token: 1,
        };
        document.reconcile_identities();
        Ok(document)
    }

    /// Builds an area document from decoded companion roots.
    pub fn from_roots(
        are: GffRoot,
        git: Option<GffRoot>,
        gic: Option<GffRoot>,
        are_encoding: AreaSourceEncoding,
        git_encoding: AreaSourceEncoding,
        gic_encoding: AreaSourceEncoding,
    ) -> Result<Self, String> {
        validate_file_type(&are, ARE_FILE_TYPE)?;
        if let Some(root) = &git {
            validate_file_type(root, GIT_FILE_TYPE)?;
        }
        if let Some(root) = &gic {
            validate_file_type(root, GIC_FILE_TYPE)?;
        }
        let are_source = GffDocument::from_root(
            are.clone(),
            source_encoding_to_gff(are_encoding),
            NwnTextContext::default(),
        )
        .map_err(|error| error.to_string())?;
        let git_source = git
            .clone()
            .map(|root| {
                GffDocument::from_root(
                    root,
                    source_encoding_to_gff(git_encoding),
                    NwnTextContext::default(),
                )
                .map_err(|error| error.to_string())
            })
            .transpose()?;
        let gic_source = gic
            .clone()
            .map(|root| {
                GffDocument::from_root(
                    root,
                    source_encoding_to_gff(gic_encoding),
                    NwnTextContext::default(),
                )
                .map_err(|error| error.to_string())
            })
            .transpose()?;
        let mut document = Self {
            are,
            git,
            gic,
            are_source,
            git_source,
            gic_source,
            are_encoding,
            git_encoding,
            gic_encoding,
            ids_by_location: HashMap::new(),
            fingerprints: HashMap::new(),
            anchors: HashMap::new(),
            next_object_id: 1,
            restore_snapshots: HashMap::new(),
            next_restore_token: 1,
        };
        document.reconcile_identities();
        Ok(document)
    }

    /// Builds a composite document directly from source companion bytes.
    ///
    /// This constructor is the preferred adapter boundary: each source-aware
    /// [`GffDocument`] retains its exact untouched bytes, while the composite
    /// projection remains responsible for cross-companion identity and GIC
    /// alignment.
    pub fn from_companion_bytes(
        are: &[u8],
        git: Option<&[u8]>,
        gic: Option<&[u8]>,
        are_encoding: AreaSourceEncoding,
        git_encoding: AreaSourceEncoding,
        gic_encoding: AreaSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, String> {
        let are_root = parse_area_companion_bytes(are, AreaCompanion::Are, are_encoding, context)?;
        let git_root = git
            .map(|bytes| {
                parse_area_companion_bytes(bytes, AreaCompanion::Git, git_encoding, context)
            })
            .transpose()?;
        let gic_root = gic
            .map(|bytes| {
                parse_area_companion_bytes(bytes, AreaCompanion::Gic, gic_encoding, context)
            })
            .transpose()?;
        let mut document = Self::from_roots(
            are_root,
            git_root,
            gic_root,
            are_encoding,
            git_encoding,
            gic_encoding,
        )?;
        document.are_source = source_document_from_bytes(are, are_encoding, context)?;
        document.git_source = git
            .map(|bytes| source_document_from_bytes(bytes, git_encoding, context))
            .transpose()?;
        document.gic_source = gic
            .map(|bytes| source_document_from_bytes(bytes, gic_encoding, context))
            .transpose()?;
        Ok(document)
    }

    /// Convenience constructor for a standalone ARE document.
    pub fn from_are_root(are: GffRoot, encoding: AreaSourceEncoding) -> Result<Self, String> {
        Self::from_roots(
            are,
            None,
            None,
            encoding,
            AreaSourceEncoding::Binary,
            AreaSourceEncoding::Binary,
        )
    }

    /// Alias matching the other semantic workbench document constructors.
    pub fn from_root(are: GffRoot, encoding: AreaSourceEncoding) -> Result<Self, String> {
        Self::from_are_root(are, encoding)
    }

    /// Context-aware constructor retained for resource-editor integration.
    /// Localization does not alter the lossless ARE/GIT/GIC roots, so the
    /// context and installation path are only compatibility parameters
    /// here.
    pub fn from_root_with_context_and_root(
        are: GffRoot,
        encoding: AreaSourceEncoding,
        _text_context: crate::encoding::NwnTextContext,
        _installation_root: Option<&std::path::Path>,
    ) -> Result<Self, String> {
        Self::from_are_root(are, encoding)
    }

    /// Returns the current companion roots by clone.
    pub fn roots(&self) -> AreaRoots {
        AreaRoots {
            are: self.are.clone(),
            git: self.git.clone(),
            gic: self.gic.clone(),
        }
    }

    /// Returns the ARE root.
    pub fn are_root(&self) -> &GffRoot {
        &self.are
    }

    /// Alias matching the standalone GFF semantic documents.
    pub fn root(&self) -> &GffRoot {
        &self.are
    }

    /// Returns the GIT root when present.
    pub fn git_root(&self) -> Option<&GffRoot> {
        self.git.as_ref()
    }

    /// Returns the GIC root when present.
    pub fn gic_root(&self) -> Option<&GffRoot> {
        self.gic.as_ref()
    }

    /// Returns a companion root by kind.
    pub fn companion_root(&self, companion: AreaCompanion) -> Option<&GffRoot> {
        match companion {
            AreaCompanion::Are => Some(&self.are),
            AreaCompanion::Git => self.git.as_ref(),
            AreaCompanion::Gic => self.gic.as_ref(),
        }
    }

    /// Checks whether a companion currently exists.
    pub fn has_companion(&self, companion: AreaCompanion) -> bool {
        self.companion_root(companion).is_some()
    }

    /// Returns a canonical JSON representation for one companion.
    pub fn companion_json(&self, companion: AreaCompanion) -> Option<Value> {
        self.companion_root(companion).map(root_json)
    }

    /// Returns a stable same-session fingerprint for one companion root.
    pub fn companion_fingerprint(&self, companion: AreaCompanion) -> Option<String> {
        self.companion_root(companion).map(root_fingerprint)
    }

    /// Serializes one companion according to its current source encoding.
    ///
    /// The host uses this method when staging the ARE/GIT/GIC multi-file save;
    /// no companion is synthesized when it is absent.
    pub fn serialize_companion(
        &self,
        companion: AreaCompanion,
        context: NwnTextContext,
    ) -> Result<Vec<u8>, String> {
        let root = self
            .companion_root(companion)
            .ok_or_else(|| "requested area companion is absent".to_string())?;
        let encoding = self.encoding(companion);
        let source = match companion {
            AreaCompanion::Are => Some(&self.are_source),
            AreaCompanion::Git => self.git_source.as_ref(),
            AreaCompanion::Gic => self.gic_source.as_ref(),
        };
        if let Some(source) = source
            && source.root() == root
            && source.source_encoding() == source_encoding_to_gff(encoding)
            && !source.is_dirty()
        {
            return Ok(source.source_bytes().to_vec());
        }
        let source =
            GffDocument::from_root(root.clone(), source_encoding_to_gff(encoding), context)
                .map_err(|error| error.to_string())?;
        source.to_bytes().map_err(|error| error.to_string())
    }

    /// Returns the source-aware companion document, when that companion is
    /// present. The adapter can use it to implement exact backups and mark
    /// a successful staged save as the new clean baseline.
    pub fn source_document(&self, companion: AreaCompanion) -> Option<&GffDocument> {
        match companion {
            AreaCompanion::Are => Some(&self.are_source),
            AreaCompanion::Git => self.git_source.as_ref(),
            AreaCompanion::Gic => self.gic_source.as_ref(),
        }
    }

    /// Marks one companion as saved after an outer transaction committed.
    pub fn mark_companion_saved(
        &mut self,
        companion: AreaCompanion,
        bytes: &[u8],
        encoding: AreaSourceEncoding,
    ) -> Result<(), String> {
        let root = self
            .companion_root(companion)
            .ok_or_else(|| "requested area companion is absent".to_string())?;
        let context = self
            .source_document(companion)
            .map_or_else(NwnTextContext::default, GffDocument::text_context);
        let source = source_document_from_bytes(bytes, encoding, context)?;
        if !roots_semantically_equal(source.root(), root) {
            return Err("saved area companion does not match the in-memory root".to_string());
        }
        match companion {
            AreaCompanion::Are => self.are_source = source,
            AreaCompanion::Git => self.git_source = Some(source),
            AreaCompanion::Gic => self.gic_source = Some(source),
        }
        self.set_encoding(companion, encoding);
        Ok(())
    }

    /// Returns the source encoding for one companion.
    pub const fn encoding(&self, companion: AreaCompanion) -> AreaSourceEncoding {
        match companion {
            AreaCompanion::Are => self.are_encoding,
            AreaCompanion::Git => self.git_encoding,
            AreaCompanion::Gic => self.gic_encoding,
        }
    }

    /// Returns the ARE source encoding.
    pub const fn are_encoding(&self) -> AreaSourceEncoding {
        self.are_encoding
    }

    /// Returns the GIT source encoding.
    pub const fn git_encoding(&self) -> AreaSourceEncoding {
        self.git_encoding
    }

    /// Returns the GIC source encoding.
    pub const fn gic_encoding(&self) -> AreaSourceEncoding {
        self.gic_encoding
    }

    /// Updates the source encoding used by the next save of one companion.
    pub fn set_encoding(&mut self, companion: AreaCompanion, encoding: AreaSourceEncoding) {
        match companion {
            AreaCompanion::Are => self.are_encoding = encoding,
            AreaCompanion::Git => self.git_encoding = encoding,
            AreaCompanion::Gic => self.gic_encoding = encoding,
        }
    }

    /// Replaces all roots after an Advanced-GFF edit.
    pub fn replace_roots(&mut self, roots: AreaRoots) -> Result<(), String> {
        validate_file_type(&roots.are, ARE_FILE_TYPE)?;
        if let Some(root) = &roots.git {
            validate_file_type(root, GIT_FILE_TYPE)?;
        }
        if let Some(root) = &roots.gic {
            validate_file_type(root, GIC_FILE_TYPE)?;
        }
        self.are = roots.are;
        self.git = roots.git;
        self.gic = roots.gic;
        if self.git.is_none() {
            self.git_source = None;
        }
        if self.gic.is_none() {
            self.gic_source = None;
        }
        self.reconcile_identities();
        Ok(())
    }

    /// Adds an explicitly created GIT companion.
    pub fn create_git(&mut self) -> Result<(), String> {
        if self.git.is_some() {
            return Err("GIT companion already exists".to_string());
        }
        let root = minimal_git_root();
        self.git_source = Some(
            GffDocument::from_root(
                root.clone(),
                source_encoding_to_gff(self.git_encoding),
                NwnTextContext::default(),
            )
            .map_err(|error| format!("minimal GIT source: {error}"))?,
        );
        self.git = Some(root);
        self.reconcile_identities();
        Ok(())
    }

    /// Adds an explicitly created GIC companion and pads it to current GIT
    /// list lengths when a GIT is present.
    pub fn create_gic(&mut self) -> Result<(), String> {
        if self.gic.is_some() {
            return Err("GIC companion already exists".to_string());
        }
        let mut root = minimal_gic_root();
        if let Some(git) = &self.git {
            for category in GitCategory::ALL {
                let count =
                    list_ref(&git.root, category.list_label()).map_or(0, <[GffStruct]>::len);
                let list = list_mut_or_create(&mut root.root, category.list_label())?;
                list.extend((0..count).map(|_| empty_comment_struct()));
            }
        }
        self.gic = Some(root);
        self.gic_source = self.gic.clone().and_then(|root| {
            GffDocument::from_root(
                root,
                source_encoding_to_gff(self.gic_encoding),
                NwnTextContext::default(),
            )
            .ok()
        });
        Ok(())
    }

    /// Returns all current diagnostics without preventing lossless save.
    pub fn diagnostics(&self) -> Vec<AreaDiagnostic> {
        let mut diagnostics = Vec::new();
        if !self.are.file_type.eq_ignore_ascii_case(ARE_FILE_TYPE) {
            diagnostics.push(AreaDiagnostic::new(
                "area.invalidAreType",
                AreaDiagnosticSeverity::Error,
                format!("expected ARE root, found {:?}", self.are.file_type),
                None,
            ));
        }
        let width = integer_value(&self.are.root, "Width");
        let height = integer_value(&self.are.root, "Height");
        if width.is_none() {
            diagnostics.push(AreaDiagnostic::new(
                "area.missingWidth",
                AreaDiagnosticSeverity::Warning,
                "ARE has no integer Width field",
                Some("Width".to_string()),
            ));
        }
        if height.is_none() {
            diagnostics.push(AreaDiagnostic::new(
                "area.missingHeight",
                AreaDiagnosticSeverity::Warning,
                "ARE has no integer Height field",
                Some("Height".to_string()),
            ));
        }
        if width.is_some_and(|value| value < 0) || height.is_some_and(|value| value < 0) {
            diagnostics.push(AreaDiagnostic::new(
                "area.negativeDimensions",
                AreaDiagnosticSeverity::Error,
                "ARE dimensions cannot be negative",
                Some("Width/Height".to_string()),
            ));
        }
        if let (Some(width), Some(height)) = (width, height) {
            let expected = usize::try_from(width).ok().and_then(|width| {
                usize::try_from(height)
                    .ok()
                    .and_then(|height| width.checked_mul(height))
            });
            if let Some(tiles) = list_ref(&self.are.root, "Tile_List")
                && expected.is_some_and(|expected| expected != tiles.len())
            {
                diagnostics.push(AreaDiagnostic::new(
                    "area.tileCountMismatch",
                    AreaDiagnosticSeverity::Warning,
                    format!(
                        "ARE dimensions declare {} tiles but Tile_List contains {}",
                        expected.unwrap_or(0),
                        tiles.len()
                    ),
                    Some("Tile_List".to_string()),
                ));
            }
        }
        if self.git.is_none() {
            diagnostics.push(AreaDiagnostic::new(
                "area.missingGit",
                AreaDiagnosticSeverity::Warning,
                "area has no GIT companion; create one explicitly to place objects",
                None,
            ));
        }
        if self.gic.is_none() {
            diagnostics.push(AreaDiagnostic::new(
                "area.missingGic",
                AreaDiagnosticSeverity::Info,
                "area has no GIC companion; comments are unavailable until one is created",
                None,
            ));
        }
        if let Some(git) = &self.git {
            for category in GitCategory::ALL {
                let Some(objects) = list_ref(&git.root, category.list_label()) else {
                    continue;
                };
                for (index, object) in objects.iter().enumerate() {
                    if matches!(category, GitCategory::Encounter | GitCategory::Trigger) {
                        diagnostics.extend(polygon_diagnostics(category, index, object));
                    }
                    // ARE dimensions are tile counts while GIT positions are
                    // authored in world units (one 10-unit tile edge in the
                    // game coordinate system). Keep the object untouched,
                    // but make a resized/cropped area visibly diagnosable.
                    if let (Some(width), Some(height)) = (width, height)
                        && width > 0
                        && height > 0
                    {
                        let x = numeric_field_any(object, &["XPosition", "X"]);
                        let y = numeric_field_any(object, &["YPosition", "Y"]);
                        let max_x = (width as f32) * 10.0;
                        let max_y = (height as f32) * 10.0;
                        if x.is_some_and(|value| {
                            !value.is_finite() || value < 0.0 || value >= max_x
                        }) || y.is_some_and(|value| {
                            !value.is_finite() || value < 0.0 || value >= max_y
                        }) {
                            diagnostics.push(AreaDiagnostic::new(
                                "area.objectOutsideGrid",
                                AreaDiagnosticSeverity::Warning,
                                format!(
                                    "{} object {} lies outside the {}x{} ARE grid; its authored \
                                     position was preserved",
                                    category.key(),
                                    index,
                                    width,
                                    height
                                ),
                                Some(format!("{}.{}", category.key(), index)),
                            ));
                        }
                    }
                    for (label, field) in object.fields() {
                        if label.is_empty() {
                            diagnostics.push(AreaDiagnostic::new(
                                "area.emptyFieldLabel",
                                AreaDiagnosticSeverity::Warning,
                                format!(
                                    "{} object {} contains an empty GFF field label",
                                    category.key(),
                                    index
                                ),
                                Some(format!("{}.{}", category.key(), index)),
                            ));
                        }
                        if matches!(field.value(), GffValue::Float(value) if !value.is_finite()) {
                            diagnostics.push(AreaDiagnostic::new(
                                "area.nonFiniteFloat",
                                AreaDiagnosticSeverity::Warning,
                                format!(
                                    "{} object {} field {label} contains a non-finite float",
                                    category.key(),
                                    index
                                ),
                                Some(format!("{}.{}.{}", category.key(), index, label)),
                            ));
                        }
                    }
                }
            }
            if let Some(gic) = &self.gic {
                for category in GitCategory::ALL {
                    let object_count =
                        list_ref(&git.root, category.list_label()).map_or(0, <[GffStruct]>::len);
                    let comment_count =
                        list_ref(&gic.root, category.list_label()).map_or(0, <[GffStruct]>::len);
                    if object_count != comment_count {
                        let severity = if comment_count < object_count {
                            AreaDiagnosticSeverity::Warning
                        } else {
                            AreaDiagnosticSeverity::Info
                        };
                        diagnostics.push(AreaDiagnostic::new(
                            "area.gicAlignment",
                            severity,
                            format!(
                                "{} has {} GIT entries but {} GIC comments; unmatched entries are \
                                 preserved",
                                category.key(),
                                object_count,
                                comment_count
                            ),
                            Some(category.list_label().to_string()),
                        ));
                    }
                }
            }
        } else if let Some(gic) = &self.gic
            && GitCategory::ALL.iter().any(|category| {
                list_ref(&gic.root, category.list_label()).is_some_and(|list| !list.is_empty())
            })
        {
            diagnostics.push(AreaDiagnostic::new(
                "area.gicWithoutGit",
                AreaDiagnosticSeverity::Warning,
                "GIC contains comment entries but the GIT companion is absent; entries were \
                 preserved",
                None,
            ));
        }
        diagnostics
    }

    /// Semantic validation is non-blocking for unusual existing data.
    pub fn validate_for_save(&self) -> Result<(), String> {
        validate_file_type(&self.are, ARE_FILE_TYPE)?;
        if let Some(root) = &self.git {
            validate_file_type(root, GIT_FILE_TYPE)?;
        }
        if let Some(root) = &self.gic {
            validate_file_type(root, GIC_FILE_TYPE)?;
        }
        Ok(())
    }

    /// Captures an exact same-session restore payload, including all roots.
    pub fn restore_payload(&mut self) -> Value {
        let token = format!("area-restore-{:016x}", self.next_restore_token);
        self.next_restore_token = self.next_restore_token.saturating_add(1);
        let roots = self.roots();
        self.restore_snapshots.insert(token.clone(), roots.clone());
        let mut result = roots_to_json(&roots);
        if let Some(object) = result.as_object_mut() {
            object.insert("__nativeSnapshotToken".to_string(), Value::String(token));
            // HashMap iteration order is deliberately unstable.  Snapshot
            // payloads are part of the editor undo wire contract, so keep
            // identity order deterministic across processes and restores.
            let mut identities: Vec<_> = self
                .ids_by_location
                .iter()
                .map(|((category, index), id)| (category.key(), *index, id))
                .collect();
            identities.sort_by(|left, right| {
                left.0
                    .cmp(right.0)
                    .then_with(|| left.1.cmp(&right.1))
                    .then_with(|| left.2.cmp(right.2))
            });
            object.insert(
                "__identities".to_string(),
                Value::Array(
                    identities
                        .into_iter()
                        .map(|(category, index, id)| {
                            json!({
                                "category": category,
                                "index": index,
                                "id": id,
                            })
                        })
                        .collect(),
                ),
            );
        }
        result
    }

    /// Builds the complete area workbench projection. The supplied Advanced
    /// GFF page is passed through unchanged.
    pub fn snapshot(&mut self, advanced_gff: Value) -> Value {
        self.ensure_identities();
        let are_projection = self.project_are();
        let objects = self.project_objects();
        let gic = self.project_gic();
        let diagnostics = self
            .diagnostics()
            .iter()
            .map(AreaDiagnostic::to_json)
            .collect::<Vec<_>>();
        let counts = GitCategory::ALL
            .iter()
            .map(|category| {
                (
                    category.key().to_string(),
                    Value::from(
                        objects
                            .get(category.key())
                            .and_then(Value::as_array)
                            .map_or(0, Vec::len) as u64,
                    ),
                )
            })
            .collect::<Map<_, _>>();
        json!({
            "schema": "nwnrs.are.v1",
            "fileType": self.are.file_type,
            "fileVersion": self.are.file_version,
            "mode": "area",
            "sourceEncoding": self.are_encoding.as_str(),
            "companionEncodings": {
                "are": self.are_encoding.as_str(),
                "git": self.git.as_ref().map_or("missing", |_| self.git_encoding.as_str()),
                "gic": self.gic.as_ref().map_or("missing", |_| self.gic_encoding.as_str()),
            },
            "companions": {
                "are": true,
                "git": self.git.is_some(),
                "gic": self.gic.is_some(),
            },
            "area": are_projection,
            "git": self.project_git(),
            "objects": objects,
            "gic": gic,
            "counts": counts,
            "advancedGff": advanced_gff,
            "diagnostics": diagnostics,
        })
    }

    /// Applies a semantic operation transactionally and returns an exhaustive
    /// restore inverse.
    pub fn apply_edit(&mut self, action: &str, edit: &Value) -> Result<(String, Value), String> {
        let before = self.restore_payload();
        let result = self.apply_edit_native(action, edit)?;
        Ok((
            result.label,
            json!({ "action": "areaRestoreDocument", "roots": before }),
        ))
    }

    /// Applies a semantic operation transactionally and returns complete
    /// before/after companion roots. The string action overload is retained
    /// only for the existing adapter wire format.
    pub fn apply_edit_native(
        &mut self,
        action: &str,
        edit: &Value,
    ) -> Result<AreaEditResult, String> {
        let roots_before = self.roots();
        let mut candidate = self.clone();
        let label = candidate.apply_edit_in_place(action, edit)?;
        if action == "areaRestoreDocument"
            || action == "areRestoreDocument"
            || is_object_structure_action(action)
        {
            candidate.reconcile_identities();
        }
        let roots_after = candidate.roots();
        *self = candidate;
        Ok(AreaEditResult {
            label,
            roots_before,
            roots_after,
        })
    }

    /// Restores an earlier native area mutation only when the document still
    /// contains the operation's post-edit roots. The returned result can be
    /// used as a redo inverse, and the complete roots make the operation
    /// safe for a host-level undo stack without reinterpreting semantic
    /// actions.
    pub fn apply_inverse(&mut self, inverse: &AreaEditResult) -> Result<AreaEditResult, String> {
        if self.roots() != inverse.roots_after {
            return Err(
                "area document changed since the native edit; inverse cannot be applied"
                    .to_string(),
            );
        }
        let roots_before = self.roots();
        self.replace_roots(inverse.roots_before.clone())?;
        Ok(AreaEditResult {
            label: format!("Undo {}", inverse.label),
            roots_before,
            roots_after: self.roots(),
        })
    }

    /// Applies the post-edit roots from a prior native operation after an
    /// inverse has been applied. This has the same revision guard as undo.
    pub fn apply_redo(&mut self, redo: &AreaEditResult) -> Result<AreaEditResult, String> {
        if self.roots() != redo.roots_after {
            return Err(
                "area document changed since the native inverse; redo cannot be applied"
                    .to_string(),
            );
        }
        let roots_before = self.roots();
        self.replace_roots(redo.roots_before.clone())?;
        Ok(AreaEditResult {
            label: format!("Redo {}", redo.label),
            roots_before,
            roots_after: self.roots(),
        })
    }

    fn apply_edit_in_place(&mut self, action: &str, edit: &Value) -> Result<String, String> {
        match action {
            "areaSetField" | "areSetField" | "areaSetEnvironmentField" => self.set_are_field(edit),
            "areaRemoveField" | "areRemoveField" => self.remove_are_field(edit),
            "areaSetGitField" | "gitSetField" => self.set_git_field(edit),
            "areaRemoveGitField" | "gitRemoveField" => self.remove_git_field(edit),
            "areaSetTileField" | "areSetTileField" => self.set_tile_field(edit),
            "areaSetTileExact" | "areSetTileExact" => self.set_tile_exact(edit),
            "areaResizeGrid" | "areResizeGrid" => self.resize_grid(edit),
            "areaSetObjectField" | "gitSetObjectField" | "areSetObjectField" => {
                self.set_object_field(edit)
            }
            "areaSetObjectTransform" | "gitSetObjectTransform" | "areSetTransform" => {
                self.set_object_transform(edit)
            }
            "areaTransformObjects" | "gitTransformObjects" => self.transform_objects(edit),
            "areaSetPolygon" | "gitSetPolygon" => self.set_polygon(edit),
            "areaSetPolygonVertex" | "gitSetPolygonVertex" => self.move_polygon_point(edit),
            "areaAddPolygonPoint" | "gitAddPolygonPoint" | "areAddPolygonVertex" => {
                self.add_polygon_point(edit)
            }
            "areaMovePolygonPoint" | "gitMovePolygonPoint" | "areSetPolygonVertex" => {
                self.move_polygon_point(edit)
            }
            "areaRemovePolygonPoint" | "gitRemovePolygonPoint" | "areRemovePolygonVertex" => {
                self.remove_polygon_point(edit)
            }
            "areaReorderPolygonPoint" | "gitReorderPolygonPoint" => {
                self.reorder_polygon_point(edit)
            }
            "areReversePolygon" => self.reverse_polygon(edit),
            "areaAddObject" | "gitAddObject" | "areAddObject" => self.add_object(edit),
            "areaRemoveObject" | "gitRemoveObject" | "areDeleteObject" => self.remove_object(edit),
            "areaDuplicateObject" | "gitDuplicateObject" | "areDuplicateObject" => {
                self.duplicate_object(edit)
            }
            "areaReorderObject" | "gitReorderObject" => self.reorder_object(edit),
            "areaSetGicComment" | "gicSetComment" => self.set_gic_comment(edit),
            "areaSetGicField" | "gicSetField" => self.set_gic_field(edit),
            "areaCreateGit" | "gitCreateDocument" => {
                self.create_git()?;
                Ok("Create GIT companion".to_string())
            }
            "areaCreateGic" | "gicCreateDocument" => {
                self.create_gic()?;
                Ok("Create GIC companion".to_string())
            }
            "areCreateCompanion" => self.create_companion(edit),
            "areaPadGic" | "gicRepairAlignment" => {
                self.pad_gic_alignment()?;
                Ok("Repair GIC alignment".to_string())
            }
            "areaPaintTerrain" | "arePaintTerrain" => self.paint_terrain(edit),
            "areaSetExactTile" | "areSetExactTile" => self.set_tile_exact(edit),
            "areValidateTileSeams" => self.validate_tile_seams(edit),
            "areaRestoreDocument" | "areRestoreDocument" => self.restore_document(edit),
            _ => Err(format!("unsupported semantic area edit {action}")),
        }
    }

    #[cfg(feature = "set")]
    /// Applies a SET-aware terrain brush operation using a resolved tileset.
    pub fn apply_terrain_brush(
        &mut self,
        edit: &Value,
        set: &SetFile,
    ) -> Result<(String, Value), String> {
        let before = self.restore_payload();
        let mut candidate = self.clone();
        let request = set_tile_request(edit)?;
        let choice = select_set_tile(set, &request)
            .ok_or_else(|| "SET catalog has no compatible tile for terrain brush".to_string())?;
        candidate.set_tile_exact_values(
            edit,
            Some(
                i32::try_from(choice.tile_id)
                    .map_err(|error| format!("SET tile ID is out of range: {error}"))?,
            ),
            Some(choice.orientation),
            None,
            None,
        )?;
        candidate.reconcile_identities();
        *self = candidate;
        Ok((
            format!("Paint terrain with SET tile {}", choice.tile_id),
            json!({ "action": "areaRestoreDocument", "roots": before }),
        ))
    }

    fn restore_document(&mut self, edit: &Value) -> Result<String, String> {
        let payload = edit
            .get("roots")
            .or_else(|| edit.get("root"))
            .unwrap_or(edit);
        let roots = payload
            .get("__nativeSnapshotToken")
            .and_then(Value::as_str)
            .and_then(|token| self.restore_snapshots.get(token).cloned())
            .map_or_else(|| roots_from_json(payload), Ok)?;
        self.replace_roots(roots)?;
        Ok("Restore area document".to_string())
    }

    fn set_are_field(&mut self, edit: &Value) -> Result<String, String> {
        let path = parse_path(edit.get("path"))?;
        let label = terminal_label(&path, edit)?;
        let value = edit
            .get("value")
            .ok_or_else(|| "area field value is required".to_string())?;
        let structure = resolve_struct_path_mut(&mut self.are.root, parent_path(&path))?;
        set_field_value(structure, &label, value, edit.get("kind"))?;
        Ok(format!("Edit ARE {label}"))
    }

    fn remove_are_field(&mut self, edit: &Value) -> Result<String, String> {
        let path = parse_path(edit.get("path"))?;
        let label = terminal_label(&path, edit)?;
        let structure = resolve_struct_path_mut(&mut self.are.root, parent_path(&path))?;
        if structure.remove(&label).is_none() {
            return Err(format!("ARE field not found: {label}"));
        }
        Ok(format!("Remove ARE {label}"))
    }

    fn set_git_field(&mut self, edit: &Value) -> Result<String, String> {
        let path = parse_path(edit.get("path"))?;
        let label = terminal_label(&path, edit)?;
        let value = edit
            .get("value")
            .ok_or_else(|| "GIT field value is required".to_string())?;
        let git = self
            .git
            .as_mut()
            .ok_or_else(|| "GIT companion is missing".to_string())?;
        let structure = resolve_struct_path_mut(&mut git.root, parent_path(&path))?;
        set_field_value(structure, &label, value, edit.get("kind"))?;
        Ok(format!("Edit GIT {label}"))
    }

    fn remove_git_field(&mut self, edit: &Value) -> Result<String, String> {
        let path = parse_path(edit.get("path"))?;
        let label = terminal_label(&path, edit)?;
        let structure = resolve_struct_path_mut(self.git_root_mut()?, parent_path(&path))?;
        if structure.remove(&label).is_none() {
            return Err(format!("GIT field not found: {label}"));
        }
        Ok(format!("Remove GIT {label}"))
    }

    fn git_root_mut(&mut self) -> Result<&mut GffStruct, String> {
        self.git
            .as_mut()
            .map(|root| &mut root.root)
            .ok_or_else(|| "GIT companion is missing".to_string())
    }

    fn set_tile_field(&mut self, edit: &Value) -> Result<String, String> {
        let index = resolve_tile_index(&self.are, edit)?;
        let path = strip_list_prefix(&parse_path(edit.get("path"))?, "Tile_List", index);
        let path = strip_list_prefix(&path, "tiles", index);
        let label = terminal_label(&path, edit)?;
        let value = edit
            .get("value")
            .ok_or_else(|| "area tile value is required".to_string())?;
        let tiles = list_mut_or_create(&mut self.are.root, "Tile_List")?;
        let tile = tiles
            .get_mut(index)
            .ok_or_else(|| format!("ARE tile index {index} is out of range"))?;
        let structure = resolve_struct_path_mut(tile, parent_path(&path))?;
        set_field_value(structure, &label, value, edit.get("kind"))?;
        Ok(format!("Edit ARE tile {index} {label}"))
    }

    fn set_tile_exact(&mut self, edit: &Value) -> Result<String, String> {
        let tile_id = optional_i32(edit, "tileId")?;
        let orientation = optional_i32(edit, "orientation")?;
        let height = optional_i32(edit, "height")?;
        let animation_loops = parse_optional_array::<bool>(edit.get("animationLoops"))?;
        let main_lights = parse_optional_array::<i32>(edit.get("mainLights"))?;
        let source_lights = parse_optional_array::<i32>(edit.get("sourceLights"))?;
        self.set_tile_exact_values(edit, tile_id, orientation, height, animation_loops)?;
        let index = resolve_tile_index(&self.are, edit)?;
        let tiles = list_mut_or_create(&mut self.are.root, "Tile_List")?;
        let tile = tiles
            .get_mut(index)
            .ok_or_else(|| format!("ARE tile index {index} is out of range"))?;
        set_optional_field(tile, "Tile_MainLight1", array_item(&main_lights, 0), "int")?;
        set_optional_field(tile, "Tile_MainLight2", array_item(&main_lights, 1), "int")?;
        set_optional_field(tile, "Tile_SrcLight1", array_item(&source_lights, 0), "int")?;
        set_optional_field(tile, "Tile_SrcLight2", array_item(&source_lights, 1), "int")?;
        Ok(format!("Edit exact ARE tile {index}"))
    }

    fn set_tile_exact_values(
        &mut self,
        edit: &Value,
        tile_id: Option<i32>,
        orientation: Option<i32>,
        height: Option<i32>,
        animation_loops: Option<Vec<bool>>,
    ) -> Result<(), String> {
        let index = resolve_tile_index(&self.are, edit)?;
        let tiles = list_mut_or_create(&mut self.are.root, "Tile_List")?;
        let tile = tiles
            .get_mut(index)
            .ok_or_else(|| format!("ARE tile index {index} is out of range"))?;
        set_optional_field(tile, "Tile_ID", tile_id, "int")?;
        set_optional_field(tile, "Tile_Orientation", orientation, "int")?;
        set_optional_field(tile, "Tile_Height", height, "int")?;
        if let Some(loops) = animation_loops {
            set_optional_field(tile, "Tile_AnimLoop1", loops.first().copied(), "byte")?;
            set_optional_field(tile, "Tile_AnimLoop2", loops.get(1).copied(), "byte")?;
            set_optional_field(tile, "Tile_AnimLoop3", loops.get(2).copied(), "byte")?;
        }
        Ok(())
    }

    fn resize_grid(&mut self, edit: &Value) -> Result<String, String> {
        let new_width = required_usize(edit, "width")?;
        let new_height = required_usize(edit, "height")?;
        let old_width = integer_value(&self.are.root, "Width")
            .and_then(|value| usize::try_from(value).ok())
            .unwrap_or(0);
        let old_height = integer_value(&self.are.root, "Height")
            .and_then(|value| usize::try_from(value).ok())
            .unwrap_or(0);
        if (new_width < old_width || new_height < old_height)
            && !edit
                .get("confirmCrop")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        {
            return Err("areaResizeGrid requires confirmCrop=true when cropping tiles".to_string());
        }
        let anchor = edit
            .get("anchor")
            .and_then(Value::as_str)
            .unwrap_or("topLeft");
        let (offset_x, offset_y) =
            anchor_offset(anchor, old_width, old_height, new_width, new_height)?;
        let fill = edit.get("fillTile").map(parse_fill_tile).transpose()?;
        let old_tiles =
            list_ref(&self.are.root, "Tile_List").map_or_else(Vec::new, <[GffStruct]>::to_vec);
        let mut new_tiles = Vec::with_capacity(new_width.saturating_mul(new_height));
        for y in 0..new_height {
            for x in 0..new_width {
                let source_x = x as isize - offset_x;
                let source_y = y as isize - offset_y;
                let tile = if source_x >= 0
                    && source_y >= 0
                    && usize::try_from(source_x)
                        .ok()
                        .is_some_and(|value| value < old_width)
                    && usize::try_from(source_y)
                        .ok()
                        .is_some_and(|value| value < old_height)
                {
                    let old_index = usize::try_from(source_y)
                        .unwrap_or(0)
                        .saturating_mul(old_width)
                        .saturating_add(usize::try_from(source_x).unwrap_or(0));
                    old_tiles
                        .get(old_index)
                        .cloned()
                        .unwrap_or_else(|| fill.clone().unwrap_or_else(default_tile_struct))
                } else {
                    fill.clone().unwrap_or_else(default_tile_struct)
                };
                new_tiles.push(tile);
            }
        }
        set_numeric_field(&mut self.are.root, "Width", new_width as i64, "int")?;
        set_numeric_field(&mut self.are.root, "Height", new_height as i64, "int")?;
        self.are
            .root
            .put_value("Tile_List", GffValue::List(new_tiles))
            .map_err(|error| error.to_string())?;
        Ok(format!("Resize ARE grid to {new_width}x{new_height}"))
    }

    fn set_object_field(&mut self, edit: &Value) -> Result<String, String> {
        let category = self.category_for_edit(edit)?;
        let index = self.resolve_object_index(category, edit)?;
        let path = strip_list_prefix(&parse_path(edit.get("path"))?, category.list_label(), index);
        let path = strip_list_prefix(&path, category.key(), index);
        let label = terminal_label(&path, edit)?;
        let value = edit
            .get("value")
            .ok_or_else(|| "GIT object value is required".to_string())?;
        let git = self
            .git
            .as_mut()
            .ok_or_else(|| "GIT companion is missing".to_string())?;
        let list = list_mut_or_create(&mut git.root, category.list_label())?;
        let object = list
            .get_mut(index)
            .ok_or_else(|| format!("{} object index {index} is out of range", category.key()))?;
        let structure = resolve_struct_path_mut(object, parent_path(&path))?;
        set_field_value(structure, &label, value, edit.get("kind"))?;
        Ok(format!("Edit {} object {index} {label}", category.key()))
    }

    fn set_object_transform(&mut self, edit: &Value) -> Result<String, String> {
        let category = self.category_for_edit(edit)?;
        let index = self.resolve_object_index(category, edit)?;
        let git = self
            .git
            .as_mut()
            .ok_or_else(|| "GIT companion is missing".to_string())?;
        let list = list_mut_or_create(&mut git.root, category.list_label())?;
        let object = list
            .get_mut(index)
            .ok_or_else(|| format!("{} object index {index} is out of range", category.key()))?;
        set_transform_values(object, edit, true)?;
        Ok(format!("Move {} object {index}", category.key()))
    }

    fn transform_objects(&mut self, edit: &Value) -> Result<String, String> {
        let category = self.category_for_edit(edit)?;
        let ids = edit
            .get("objectIds")
            .or_else(|| edit.get("ids"))
            .and_then(Value::as_array)
            .ok_or_else(|| "objectIds must be an array".to_string())?
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .map(str::to_string)
                    .ok_or_else(|| "objectIds must contain strings".to_string())
            })
            .collect::<Result<Vec<_>, _>>()?;
        if ids.is_empty() {
            return Err("at least one object id is required".to_string());
        }
        let dx = optional_f32(edit, "dx")?.unwrap_or(0.0);
        let dy = optional_f32(edit, "dy")?.unwrap_or(0.0);
        let dz = optional_f32(edit, "dz")?.unwrap_or(0.0);
        let rotate = optional_f32(edit, "rotate")?.unwrap_or(0.0);
        let indices = ids
            .iter()
            .map(|id| {
                self.index_for_id(category, id)
                    .ok_or_else(|| format!("{} object not found: {id}", category.key()))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let git = self
            .git
            .as_mut()
            .ok_or_else(|| "GIT companion is missing".to_string())?;
        let list = list_mut_or_create(&mut git.root, category.list_label())?;
        for index in indices {
            let object = list
                .get_mut(index)
                .ok_or_else(|| "GIT object index is out of range".to_string())?;
            let x = numeric_field_any(object, &["XPosition", "X"]).unwrap_or(0.0) + dx;
            let y = numeric_field_any(object, &["YPosition", "Y"]).unwrap_or(0.0) + dy;
            let z = numeric_field_any(object, &["ZPosition", "Z"]).unwrap_or(0.0) + dz;
            let mut values = json!({ "x": x, "y": y, "z": z });
            if rotate != 0.0
                && let Some(map) = values.as_object_mut()
            {
                let bearing = numeric_field(object, "Bearing").unwrap_or(0.0) + rotate;
                map.insert("bearing".to_string(), json!(bearing));
            }
            set_transform_values(object, &values, true)?;
        }
        Ok(format!(
            "Transform {} {} objects",
            category.key(),
            ids.len()
        ))
    }

    fn set_polygon(&mut self, edit: &Value) -> Result<String, String> {
        let category = self.category_for_edit(edit)?;
        if !matches!(category, GitCategory::Encounter | GitCategory::Trigger) {
            return Err("only encounter and trigger objects have editable polygons".to_string());
        }
        let index = self.resolve_object_index(category, edit)?;
        let points = parse_points(edit.get("points"))?;
        let git = self
            .git
            .as_mut()
            .ok_or_else(|| "GIT companion is missing".to_string())?;
        let list = list_mut_or_create(&mut git.root, category.list_label())?;
        let object = list
            .get_mut(index)
            .ok_or_else(|| format!("{} object index {index} is out of range", category.key()))?;
        replace_geometry(object, &points)?;
        Ok(format!("Edit {} polygon", category.key()))
    }

    fn add_polygon_point(&mut self, edit: &Value) -> Result<String, String> {
        let (category, index, point_index) = self.polygon_location(edit)?;
        let point = if edit.get("axis").is_some() {
            axis_point(edit)?
        } else {
            parse_point(edit)?
        };
        let git = self
            .git
            .as_mut()
            .ok_or_else(|| "GIT companion is missing".to_string())?;
        let list = list_mut_or_create(&mut git.root, category.list_label())?;
        let object = list
            .get_mut(index)
            .ok_or_else(|| "GIT polygon object is out of range".to_string())?;
        let geometry = geometry_mut_or_create(object)?;
        geometry.insert(point_index.min(geometry.len()), point);
        Ok(format!("Add {} polygon vertex", category.key()))
    }

    fn move_polygon_point(&mut self, edit: &Value) -> Result<String, String> {
        let (category, index, point_index) = self.polygon_location(edit)?;
        let git = self
            .git
            .as_mut()
            .ok_or_else(|| "GIT companion is missing".to_string())?;
        let list = list_mut_or_create(&mut git.root, category.list_label())?;
        let object = list
            .get_mut(index)
            .ok_or_else(|| "GIT polygon object is out of range".to_string())?;
        let geometry = geometry_mut_or_create(object)?;
        let target = geometry
            .get_mut(point_index)
            .ok_or_else(|| "polygon vertex index is out of range".to_string())?;
        if edit.get("axis").is_some() {
            update_point_axis(target, edit)?;
        } else {
            let point = parse_point(edit)?;
            update_point(target, &point)?;
        }
        Ok(format!("Move {} polygon vertex", category.key()))
    }

    fn remove_polygon_point(&mut self, edit: &Value) -> Result<String, String> {
        let (category, index, point_index) = self.polygon_location(edit)?;
        let git = self
            .git
            .as_mut()
            .ok_or_else(|| "GIT companion is missing".to_string())?;
        let list = list_mut_or_create(&mut git.root, category.list_label())?;
        let object = list
            .get_mut(index)
            .ok_or_else(|| "GIT polygon object is out of range".to_string())?;
        let geometry = geometry_mut_or_create(object)?;
        if point_index >= geometry.len() {
            return Err("polygon vertex index is out of range".to_string());
        }
        geometry.remove(point_index);
        Ok(format!("Remove {} polygon vertex", category.key()))
    }

    fn reorder_polygon_point(&mut self, edit: &Value) -> Result<String, String> {
        let category = self.category_for_edit(edit)?;
        if !matches!(category, GitCategory::Encounter | GitCategory::Trigger) {
            return Err("only encounter and trigger objects have editable polygons".to_string());
        }
        let index = self.resolve_object_index(category, edit)?;
        let from = required_usize(edit, "from")?;
        let to = required_usize(edit, "to")?;
        let git = self
            .git
            .as_mut()
            .ok_or_else(|| "GIT companion is missing".to_string())?;
        let list = list_mut_or_create(&mut git.root, category.list_label())?;
        let object = list
            .get_mut(index)
            .ok_or_else(|| "GIT polygon object is out of range".to_string())?;
        let geometry = geometry_mut_or_create(object)?;
        if from >= geometry.len() {
            return Err("polygon source index is out of range".to_string());
        }
        let point = geometry.remove(from);
        geometry.insert(to.min(geometry.len()), point);
        Ok(format!("Reorder {} polygon vertices", category.key()))
    }

    fn polygon_location(&self, edit: &Value) -> Result<(GitCategory, usize, usize), String> {
        let category = self.category_for_edit(edit)?;
        if !matches!(category, GitCategory::Encounter | GitCategory::Trigger) {
            return Err("only encounter and trigger objects have editable polygons".to_string());
        }
        Ok((
            category,
            self.resolve_object_index(category, edit)?,
            required_usize(edit, "pointIndex").or_else(|_| required_usize(edit, "index"))?,
        ))
    }

    fn add_object(&mut self, edit: &Value) -> Result<String, String> {
        let category = edit
            .get("category")
            .or_else(|| edit.get("list"))
            .and_then(Value::as_str)
            .and_then(GitCategory::parse)
            .or_else(|| {
                edit.get("kind")
                    .and_then(Value::as_str)
                    .and_then(GitCategory::parse)
            })
            .ok_or_else(|| "GIT object kind/category is required".to_string())?;
        let index = optional_usize(edit, "index");
        let mut object = edit
            .get("value")
            .or_else(|| edit.get("object"))
            .map(parse_struct)
            .transpose()?
            .unwrap_or_else(|| default_object_struct(category));
        if let Some(properties) = edit.get("fields") {
            apply_property_bag(&mut object, properties)?;
        }
        if let Some(template) = edit.get("template").and_then(Value::as_str) {
            let label = if matches!(category, GitCategory::Store) {
                "ResRef"
            } else {
                "TemplateResRef"
            };
            set_field_value(
                &mut object,
                label,
                &json!({"type": "resref", "value": template}),
                Some(&Value::String("resref".to_string())),
            )?;
        }
        if let Some(position) = edit.get("position").and_then(Value::as_object) {
            let mut transform = position
                .iter()
                .filter(|(key, _)| {
                    matches!(
                        key.to_ascii_lowercase().as_str(),
                        "x" | "y" | "z" | "bearing" | "rotation" | "angle"
                    )
                })
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect::<Map<_, _>>();
            if let Some(snap) = edit.get("snap") {
                transform.insert("snap".to_string(), snap.clone());
            }
            let transform = Value::Object(transform);
            set_transform_values(&mut object, &transform, true)?;
        }
        self.ensure_identities();
        let insertion;
        {
            let git = self
                .git
                .as_mut()
                .ok_or_else(|| "GIT companion is missing".to_string())?;
            let list = list_mut_or_create(&mut git.root, category.list_label())?;
            insertion = index.unwrap_or(list.len()).min(list.len());
            list.insert(insertion, object);
        }
        self.insert_identity(category, insertion);
        if let Some(gic) = &mut self.gic {
            let list = list_mut_or_create(&mut gic.root, category.list_label())?;
            let comment = edit.get("comment").and_then(Value::as_str).unwrap_or("");
            list.insert(insertion.min(list.len()), comment_struct(comment));
        }
        Ok(format!("Add {} object", category.key()))
    }

    fn remove_object(&mut self, edit: &Value) -> Result<String, String> {
        let category = self.category_for_edit(edit)?;
        let index = self.resolve_object_index(category, edit)?;
        self.ensure_identities();
        {
            let git = self
                .git
                .as_mut()
                .ok_or_else(|| "GIT companion is missing".to_string())?;
            let list = list_mut_or_create(&mut git.root, category.list_label())?;
            if index >= list.len() {
                return Err(format!(
                    "{} object index {index} is out of range",
                    category.key()
                ));
            }
            list.remove(index);
        }
        self.remove_identity(category, index);
        if let Some(gic) = &mut self.gic
            && let Some(list) = list_ref_mut(&mut gic.root, category.list_label())
            && index < list.len()
        {
            list.remove(index);
        }
        Ok(format!("Remove {} object", category.key()))
    }

    fn duplicate_object(&mut self, edit: &Value) -> Result<String, String> {
        let category = self.category_for_edit(edit)?;
        let source = self.resolve_object_index(category, edit)?;
        self.ensure_identities();
        let insertion = optional_usize(edit, "index");
        let duplicate = {
            let git = self
                .git
                .as_ref()
                .ok_or_else(|| "GIT companion is missing".to_string())?;
            let list = list_ref(&git.root, category.list_label()).unwrap_or(&[]);
            list.get(source).cloned().ok_or_else(|| {
                format!("{} object index {source} is out of range", category.key())
            })?
        };
        let target;
        {
            let git = self
                .git
                .as_mut()
                .ok_or_else(|| "GIT companion is missing".to_string())?;
            let list = list_mut_or_create(&mut git.root, category.list_label())?;
            target = insertion
                .unwrap_or(source.saturating_add(1))
                .min(list.len());
            list.insert(target, duplicate);
        }
        self.insert_identity(category, target);
        if let Some(gic) = &mut self.gic {
            let list = list_mut_or_create(&mut gic.root, category.list_label())?;
            let duplicate_comment = list
                .get(source)
                .cloned()
                .unwrap_or_else(empty_comment_struct);
            list.insert(target.min(list.len()), duplicate_comment);
        }
        Ok(format!("Duplicate {} object", category.key()))
    }

    fn reorder_object(&mut self, edit: &Value) -> Result<String, String> {
        let category = self.category_for_edit(edit)?;
        let from = self.resolve_object_index(category, edit)?;
        self.ensure_identities();
        let to = required_usize(edit, "to").or_else(|_| required_usize(edit, "index"))?;
        {
            let git = self
                .git
                .as_mut()
                .ok_or_else(|| "GIT companion is missing".to_string())?;
            let list = list_mut_or_create(&mut git.root, category.list_label())?;
            if from >= list.len() {
                return Err(format!(
                    "{} object index {from} is out of range",
                    category.key()
                ));
            }
            let object = list.remove(from);
            let target = to.min(list.len());
            list.insert(target, object);
        }
        let list_len = self
            .git
            .as_ref()
            .and_then(|git| list_ref(&git.root, category.list_label()))
            .map_or(0, <[GffStruct]>::len);
        self.move_identity(category, from, to.min(list_len.saturating_sub(1)));
        if let Some(gic) = &mut self.gic
            && let Some(list) = list_ref_mut(&mut gic.root, category.list_label())
            && from < list.len()
        {
            let comment = list.remove(from);
            list.insert(to.min(list.len()), comment);
        }
        Ok(format!("Reorder {} objects", category.key()))
    }

    fn set_gic_comment(&mut self, edit: &Value) -> Result<String, String> {
        let category = self.category_for_edit(edit)?;
        let index = self.resolve_object_index(category, edit)?;
        let comment = edit
            .get("comment")
            .or_else(|| edit.get("value"))
            .and_then(Value::as_str)
            .ok_or_else(|| "GIC comment must be a string".to_string())?;
        let gic = self
            .gic
            .as_mut()
            .ok_or_else(|| "GIC companion is missing".to_string())?;
        let list = list_mut_or_create(&mut gic.root, category.list_label())?;
        while list.len() <= index {
            list.push(empty_comment_struct());
        }
        let object = list
            .get_mut(index)
            .ok_or_else(|| format!("GIC index {index} is out of range"))?;
        set_string_field(object, "Comment", comment)?;
        Ok(format!("Edit {} GIC comment", category.key()))
    }

    fn set_gic_field(&mut self, edit: &Value) -> Result<String, String> {
        let category = self.category_for_edit(edit)?;
        let index = optional_usize(edit, "index")
            .or_else(|| {
                edit.get("objectId")
                    .and_then(Value::as_str)
                    .and_then(|id| self.index_for_id(category, id))
            })
            .ok_or_else(|| "GIC index or objectId is required".to_string())?;
        let label = required_string(edit, "label")?;
        let value = edit
            .get("value")
            .ok_or_else(|| "GIC field value is required".to_string())?;
        let gic = self
            .gic
            .as_mut()
            .ok_or_else(|| "GIC companion is missing".to_string())?;
        let list = list_mut_or_create(&mut gic.root, category.list_label())?;
        while list.len() <= index {
            list.push(empty_comment_struct());
        }
        let object = list
            .get_mut(index)
            .ok_or_else(|| format!("GIC index {index} is out of range"))?;
        set_field_value(object, &label, value, edit.get("kind"))?;
        Ok(format!("Edit {} GIC field", category.key()))
    }

    fn pad_gic_alignment(&mut self) -> Result<(), String> {
        let git = self
            .git
            .clone()
            .ok_or_else(|| "cannot align GIC without a GIT companion".to_string())?;
        let gic = self
            .gic
            .as_mut()
            .ok_or_else(|| "GIC companion is missing".to_string())?;
        for category in GitCategory::ALL {
            let count = list_ref(&git.root, category.list_label()).map_or(0, <[GffStruct]>::len);
            let list = list_mut_or_create(&mut gic.root, category.list_label())?;
            while list.len() < count {
                list.push(empty_comment_struct());
            }
        }
        Ok(())
    }

    fn create_companion(&mut self, edit: &Value) -> Result<String, String> {
        match edit
            .get("kind")
            .or_else(|| edit.get("companion"))
            .and_then(Value::as_str)
            .map(|value| value.to_ascii_lowercase())
            .as_deref()
        {
            Some("git") => {
                self.create_git()?;
                Ok("Create GIT companion".to_string())
            }
            Some("gic") => {
                self.create_gic()?;
                Ok("Create GIC companion".to_string())
            }
            Some(other) => Err(format!("unknown area companion {other}")),
            None => Err("area companion kind must be git or gic".to_string()),
        }
    }

    fn paint_terrain_fallback(&mut self, edit: &Value) -> Result<String, String> {
        // A webview without a resolved SET catalog must never guess a tile.
        // Supporting an explicit tile ID still makes the toolbar useful for
        // malformed/missing SET installations and is equivalent to Exact Tile.
        if edit.get("tileId").is_some() {
            return self.set_tile_exact(edit);
        }
        Err("terrain brush requires a resolved SET catalog".to_string())
    }

    #[cfg(feature = "set")]
    fn paint_terrain(&mut self, edit: &Value) -> Result<String, String> {
        let Some(set_text) = edit.get("setText").and_then(Value::as_str) else {
            return self.paint_terrain_fallback(edit);
        };
        let set =
            parse_set(set_text).map_err(|error| format!("parse resolved SET catalog: {error}"))?;
        let request = set_tile_request(edit)?;
        let choice = select_set_tile(&set, &request)
            .ok_or_else(|| "SET catalog has no compatible tile for terrain brush".to_string())?;
        self.set_tile_exact_values(
            edit,
            Some(
                i32::try_from(choice.tile_id)
                    .map_err(|error| format!("SET tile ID is out of range: {error}"))?,
            ),
            Some(choice.orientation),
            None,
            None,
        )?;
        Ok(format!("Paint terrain with SET tile {}", choice.tile_id))
    }

    #[cfg(not(feature = "set"))]
    fn paint_terrain(&mut self, edit: &Value) -> Result<String, String> {
        self.paint_terrain_fallback(edit)
    }

    fn validate_tile_seams(&self, edit: &Value) -> Result<String, String> {
        let width = integer_value(&self.are.root, "Width")
            .and_then(|value| usize::try_from(value).ok())
            .unwrap_or(0);
        let height = integer_value(&self.are.root, "Height")
            .and_then(|value| usize::try_from(value).ok())
            .unwrap_or(0);
        let index = resolve_tile_index(&self.are, edit)?;
        let tiles = list_ref(&self.are.root, "Tile_List").unwrap_or(&[]);
        if index >= tiles.len() {
            return Err(format!("ARE tile index {index} is out of range"));
        }
        let mut mismatches = 0_u32;
        let x = if width == 0 { 0 } else { index % width };
        let y = index.checked_div(width).unwrap_or_default();
        for (nx, ny) in [(x.saturating_add(1), y), (x, y.saturating_add(1))] {
            if nx >= width || ny >= height {
                continue;
            }
            let neighbor = ny.saturating_mul(width).saturating_add(nx);
            let left = tiles
                .get(index)
                .and_then(|tile| integer_value(tile, "Tile_ID"));
            let right = tiles
                .get(neighbor)
                .and_then(|tile| integer_value(tile, "Tile_ID"));
            // Without SET edge metadata, a missing or unknown ID is the only
            // seam that can be proven invalid natively. The renderer can add
            // SET model edge diagnostics later.
            if left.is_none() || right.is_none() {
                mismatches = mismatches.saturating_add(1);
            }
        }
        Ok(format!("Validated tile seams: {mismatches} unresolved"))
    }

    fn reverse_polygon(&mut self, edit: &Value) -> Result<String, String> {
        let category = self.category_for_edit(edit)?;
        if !matches!(category, GitCategory::Encounter | GitCategory::Trigger) {
            return Err("only encounter and trigger objects have editable polygons".to_string());
        }
        let index = self.resolve_object_index(category, edit)?;
        let git = self
            .git
            .as_mut()
            .ok_or_else(|| "GIT companion is missing".to_string())?;
        let list = list_mut_or_create(&mut git.root, category.list_label())?;
        let object = list
            .get_mut(index)
            .ok_or_else(|| format!("{} object index {index} is out of range", category.key()))?;
        let geometry = geometry_mut_or_create(object)?;
        geometry.reverse();
        Ok(format!("Reverse {} polygon", category.key()))
    }

    fn project_are(&self) -> Value {
        let width = integer_value(&self.are.root, "Width")
            .and_then(|value| usize::try_from(value).ok())
            .unwrap_or(0);
        let height = integer_value(&self.are.root, "Height")
            .and_then(|value| usize::try_from(value).ok())
            .unwrap_or(0);
        let tiles = list_ref(&self.are.root, "Tile_List").unwrap_or(&[]);
        let tile_projection = tiles
            .iter()
            .enumerate()
            .map(|(index, tile)| {
                json!({
                    "index": index,
                    "x": if width == 0 { 0 } else { index % width },
                    "y": index.checked_div(width).unwrap_or_default(),
                    "tileId": integer_value(tile, "Tile_ID"),
                    "height": integer_value(tile, "Tile_Height"),
                    "orientation": integer_value(tile, "Tile_Orientation"),
                    "animationLoops": [
                        boolean_value(tile, "Tile_AnimLoop1"),
                        boolean_value(tile, "Tile_AnimLoop2"),
                        boolean_value(tile, "Tile_AnimLoop3"),
                    ],
                    "mainLights": [
                        integer_value(tile, "Tile_MainLight1"),
                        integer_value(tile, "Tile_MainLight2")
                    ],
                    "sourceLights": [
                        integer_value(tile, "Tile_SrcLight1"),
                        integer_value(tile, "Tile_SrcLight2")
                    ],
                    "fields": struct_fields_json(tile),
                    "raw": struct_json(tile),
                })
            })
            .collect::<Vec<_>>();
        json!({
            "resref": string_value(&self.are.root, "ResRef"),
            "tag": string_value(&self.are.root, "Tag"),
            "localizedName": field_json(&self.are.root, "Name"),
            "tileset": string_value(&self.are.root, "Tileset"),
            "width": width,
            "height": height,
            "environment": field_group(
                &self.are.root,
                &[
                    "DayNightCycle",
                    "IsNight",
                    "FogClipDist",
                    "LightingScheme",
                    "SunAmbientColor",
                    "SunDiffuseColor",
                    "SunFogColor",
                    "SunFogAmount",
                    "SunShadows",
                    "MoonAmbientColor",
                    "MoonDiffuseColor",
                    "MoonFogColor",
                    "MoonFogAmount",
                    "MoonShadows",
                    "SkyBox",
                    "WindPower",
                    "ShadowOpacity",
                ],
            ),
            "weather": field_group(
                &self.are.root,
                &["ChanceRain", "ChanceSnow", "ChanceLightning"],
            ),
            "restPvp": field_group(
                &self.are.root,
                &[
                    "NoRest",
                    "NoPvP",
                    "PvP",
                    "PVP",
                    "RestingAllowed",
                    "AllowRest",
                ],
            ),
            "scripts": field_group(
                &self.are.root,
                &[
                    "OnEnter",
                    "OnExit",
                    "OnHeartbeat",
                    "OnUserDefined",
                    "OnAcquireItem",
                    "OnUnAcquireItem",
                ],
            ),
            "loadScreen": field_group(
                &self.are.root,
                &["LoadScreenID", "LoadScreen", "LoadScreenResRef"],
            ),
            "metadata": struct_fields_json(&self.are.root),
            "fields": struct_fields_json(&self.are.root),
            "references": object_references(&self.are.root),
            "tiles": tile_projection,
            "raw": root_json(&self.are),
        })
    }

    fn project_git(&self) -> Value {
        let Some(git) = &self.git else {
            return json!({
                "present": false,
                "areaProperties": Value::Null,
                "metadata": [],
                "fields": [],
                "raw": Value::Null,
            });
        };
        json!({
            "present": true,
            "areaProperties": field_json(&git.root, "AreaProperties"),
            "metadata": struct_fields_json(&git.root),
            "fields": struct_fields_json(&git.root),
            "raw": root_json(git),
        })
    }

    fn project_objects(&mut self) -> Map<String, Value> {
        let mut result = Map::new();
        let Some(git) = &self.git else {
            for category in GitCategory::ALL {
                result.insert(category.key().to_string(), Value::Array(Vec::new()));
            }
            return result;
        };
        for category in GitCategory::ALL {
            let entries = list_ref(&git.root, category.list_label()).unwrap_or(&[]);
            let values = entries
                .iter()
                .enumerate()
                .map(|(index, object)| {
                    let id = self
                        .ids_by_location
                        .get(&(category, index))
                        .cloned()
                        .unwrap_or_else(|| format!("area-object-{}-{index}", category.key()));
                    json!({
                        "id": id,
                        "category": category.key(),
                        "index": index,
                        "sceneObjectKey": category.scene_kind().map(|kind| format!("{kind}:{index}")),
                        "structId": object.id,
                        "tag": string_value(object, "Tag"),
                        "templateResRef": string_value_any(object, &["TemplateResRef", "ResRef"]),
                        "localizedName": field_json_any(object, &["LocName", "LocalizedName"]),
                        "description": field_json(object, "Description"),
                        "transform": transform_json(object),
                        "polygon": if matches!(category, GitCategory::Encounter | GitCategory::Trigger) {
                            geometry_json(object)
                        } else {
                            Value::Array(Vec::new())
                        },
                        "gicComment": self.gic_comment(category, index),
                        "references": object_references(object),
                        "fields": struct_fields_json(object),
                        "raw": struct_json(object),
                    })
                })
                .collect::<Vec<_>>();
            result.insert(category.key().to_string(), Value::Array(values));
        }
        result
    }

    fn project_gic(&self) -> Value {
        let Some(gic) = &self.gic else {
            return json!({ "present": false, "categories": {}, "raw": Value::Null });
        };
        let mut categories = Map::new();
        for category in GitCategory::ALL {
            let values = list_ref(&gic.root, category.list_label()).unwrap_or(&[]);
            categories.insert(
                category.key().to_string(),
                Value::Array(
                    values
                        .iter()
                        .enumerate()
                        .map(|(index, value)| {
                            json!({
                                "index": index,
                                "comment": string_value(value, "Comment").unwrap_or_default(),
                                "fields": struct_fields_json(value),
                                "raw": struct_json(value),
                            })
                        })
                        .collect(),
                ),
            );
        }
        json!({ "present": true, "categories": categories, "raw": root_json(gic) })
    }

    fn gic_comment(&self, category: GitCategory, index: usize) -> Option<String> {
        self.gic
            .as_ref()
            .and_then(|root| list_ref(&root.root, category.list_label()))
            .and_then(|list| list.get(index))
            .and_then(|value| string_value(value, "Comment"))
    }

    fn resolve_object_index(&self, category: GitCategory, edit: &Value) -> Result<usize, String> {
        if let Some(id) = edit
            .get("objectId")
            .or_else(|| edit.get("id"))
            .and_then(Value::as_str)
        {
            return self
                .index_for_id(category, id)
                .ok_or_else(|| format!("{} object not found: {id}", category.key()));
        }
        required_usize(edit, "index")
    }

    fn category_for_edit(&self, edit: &Value) -> Result<GitCategory, String> {
        if let Some(category) = edit
            .get("category")
            .or_else(|| edit.get("list"))
            .and_then(Value::as_str)
            .and_then(GitCategory::parse)
        {
            return Ok(category);
        }
        if let Some(id) = edit
            .get("objectId")
            .or_else(|| edit.get("id"))
            .and_then(Value::as_str)
        {
            for category in GitCategory::ALL {
                if self.index_for_id(category, id).is_some() {
                    return Ok(category);
                }
            }
        }
        required_category(edit)
    }

    fn index_for_id(&self, category: GitCategory, id: &str) -> Option<usize> {
        self.ids_by_location
            .iter()
            .find_map(|((candidate_category, index), candidate_id)| {
                (*candidate_category == category && candidate_id == id).then_some(*index)
            })
    }

    fn new_object_identity(&mut self, category: GitCategory) -> String {
        let id = format!(
            "area-object-{}-{:016x}",
            category.key(),
            self.next_object_id
        );
        self.next_object_id = self.next_object_id.saturating_add(1);
        id
    }

    fn insert_identity(&mut self, category: GitCategory, index: usize) {
        let mut shifted = HashMap::new();
        for ((candidate_category, candidate_index), id) in std::mem::take(&mut self.ids_by_location)
        {
            let candidate_index = if candidate_category == category && candidate_index >= index {
                candidate_index.saturating_add(1)
            } else {
                candidate_index
            };
            shifted.insert((candidate_category, candidate_index), id);
        }
        shifted.insert((category, index), self.new_object_identity(category));
        self.ids_by_location = shifted;
    }

    fn remove_identity(&mut self, category: GitCategory, index: usize) {
        let mut shifted = HashMap::new();
        for ((candidate_category, candidate_index), id) in std::mem::take(&mut self.ids_by_location)
        {
            if candidate_category == category && candidate_index == index {
                continue;
            }
            let candidate_index = if candidate_category == category && candidate_index > index {
                candidate_index.saturating_sub(1)
            } else {
                candidate_index
            };
            shifted.insert((candidate_category, candidate_index), id);
        }
        self.ids_by_location = shifted;
    }

    fn move_identity(&mut self, category: GitCategory, from: usize, to: usize) {
        if from == to {
            return;
        }
        let mut shifted = HashMap::new();
        let moved = self.ids_by_location.remove(&(category, from));
        for ((candidate_category, candidate_index), id) in std::mem::take(&mut self.ids_by_location)
        {
            let candidate_index = if candidate_category != category {
                candidate_index
            } else if from < to && candidate_index > from && candidate_index <= to {
                candidate_index.saturating_sub(1)
            } else if to < from && candidate_index >= to && candidate_index < from {
                candidate_index.saturating_add(1)
            } else {
                candidate_index
            };
            shifted.insert((candidate_category, candidate_index), id);
        }
        if let Some(id) = moved {
            shifted.insert((category, to), id);
        }
        self.ids_by_location = shifted;
    }

    fn reconcile_identities(&mut self) {
        let previous_ids = std::mem::take(&mut self.ids_by_location);
        let previous_fingerprints = std::mem::take(&mut self.fingerprints);
        let previous_anchors = std::mem::take(&mut self.anchors);
        self.ids_by_location = HashMap::new();
        self.fingerprints = HashMap::new();
        self.anchors = HashMap::new();
        let Some(git) = &self.git else {
            return;
        };
        let mut used = HashSet::new();
        for category in GitCategory::ALL {
            let entries = list_ref(&git.root, category.list_label()).unwrap_or(&[]);
            for (index, entry) in entries.iter().enumerate() {
                let current_fingerprint = fingerprint(entry);
                let current_anchor = identity_anchor(category, entry);
                // Prefer a content/anchor match across the category so an
                // Advanced-GFF reorder does not silently exchange selection
                // identities. A same-location fallback still preserves an
                // object whose edited fields changed its anchor/fingerprint.
                let candidate = previous_ids
                    .get(&(category, index))
                    .filter(|id| {
                        !used.contains(*id)
                            && (previous_fingerprints
                                .get(*id)
                                .is_some_and(|value| value == &current_fingerprint)
                                || previous_anchors
                                    .get(*id)
                                    .is_some_and(|value| value == &current_anchor))
                    })
                    .cloned()
                    .or_else(|| {
                        previous_ids.iter().find_map(|((old_category, _), id)| {
                            if *old_category != category || used.contains(id) {
                                return None;
                            }
                            (previous_fingerprints
                                .get(id)
                                .is_some_and(|value| value == &current_fingerprint)
                                || previous_anchors
                                    .get(id)
                                    .is_some_and(|value| value == &current_anchor))
                            .then(|| id.clone())
                        })
                    })
                    .or_else(|| {
                        previous_ids
                            .get(&(category, index))
                            .filter(|id| !used.contains(*id))
                            .cloned()
                    });
                let id = candidate
                    .filter(|id| used.insert(id.clone()))
                    .unwrap_or_else(|| {
                        let id = format!(
                            "area-object-{}-{:016x}",
                            category.key(),
                            self.next_object_id
                        );
                        self.next_object_id = self.next_object_id.saturating_add(1);
                        used.insert(id.clone());
                        id
                    });
                self.ids_by_location.insert((category, index), id.clone());
                self.fingerprints.insert(id.clone(), current_fingerprint);
                self.anchors.insert(id, current_anchor);
            }
        }
    }

    fn ensure_identities(&mut self) {
        let Some(git) = &self.git else {
            self.ids_by_location.clear();
            return;
        };
        let expected = GitCategory::ALL
            .iter()
            .map(|category| {
                list_ref(&git.root, category.list_label()).map_or(0, <[GffStruct]>::len)
            })
            .sum::<usize>();
        if self.ids_by_location.len() != expected {
            self.reconcile_identities();
        }
    }
}

fn is_object_structure_action(action: &str) -> bool {
    matches!(
        action,
        "areaAddObject"
            | "gitAddObject"
            | "areAddObject"
            | "areaRemoveObject"
            | "gitRemoveObject"
            | "areDeleteObject"
            | "areaDuplicateObject"
            | "gitDuplicateObject"
            | "areDuplicateObject"
            | "areaReorderObject"
            | "gitReorderObject"
            | "areaCreateGit"
            | "gitCreateDocument"
            | "areCreateCompanion"
    )
}

/// Alias retained for hosts that use the file-type spelling.
pub type AreDocument = AreaDocument;

/// Deterministically chooses a compatible tile from a parsed SET catalog.
///
/// Candidate ranking is stable: group restriction and explicit terrain
/// matches are applied first, then corner-height and neighbor/crosser matches,
/// then tile ID and orientation.
#[cfg(feature = "set")]
pub fn select_set_tile(set: &SetFile, request: &SetTileRequest) -> Option<SetTileChoice> {
    let group_ids = request
        .group
        .and_then(|group| set.groups.get(&group))
        .map(|group| {
            group
                .tiles
                .values()
                .filter_map(|tile| *tile)
                .collect::<HashSet<_>>()
        });
    let mut candidates = Vec::new();
    for (tile_id, tile) in &set.tiles {
        if let Some(group_ids) = &group_ids
            && !group_ids.contains(tile_id)
        {
            continue;
        }
        for orientation in 0..4_i32 {
            let score = tile_choice_score(tile, orientation, request);
            if score >= 0 {
                candidates.push(SetTileChoice {
                    tile_id: *tile_id,
                    orientation,
                    score,
                });
            }
        }
    }
    candidates.sort_by_key(|choice| {
        (
            choice.score,
            request
                .preferred_id
                .map_or(1_u8, |id| u8::from(choice.tile_id != id)),
            choice.tile_id,
            choice.orientation,
        )
    });
    candidates.into_iter().next()
}

#[cfg(feature = "set")]
fn tile_choice_score(tile: &SetTile, orientation: i32, request: &SetTileRequest) -> i64 {
    let corners = [
        (&tile.top_left.terrain, tile.top_left.height),
        (&tile.top_right.terrain, tile.top_right.height),
        (&tile.bottom_right.terrain, tile.bottom_right.height),
        (&tile.bottom_left.terrain, tile.bottom_left.height),
    ];
    let edges = [
        tile.edge_crossers.top.as_deref(),
        tile.edge_crossers.right.as_deref(),
        tile.edge_crossers.bottom.as_deref(),
        tile.edge_crossers.left.as_deref(),
    ];
    let terrain_match = request.terrain.as_deref().map_or(0, |terrain| {
        corners
            .iter()
            .filter(|(value, _)| {
                value
                    .as_deref()
                    .is_some_and(|value| value.eq_ignore_ascii_case(terrain))
            })
            .count()
    });
    if request.terrain.is_some() && terrain_match == 0 {
        return -1;
    }
    let terrain_penalty = 4_usize.saturating_sub(terrain_match);
    let mut score = i64::try_from(terrain_penalty).unwrap_or_default() * 100;
    if let Some(height) = request.height {
        let nearest = corners
            .iter()
            .filter_map(|(_, value)| *value)
            .map(|value| i64::from((value - height).abs()))
            .min()
            .unwrap_or(50);
        score += nearest * 10;
    }
    let rotation = usize::try_from(orientation.rem_euclid(4)).unwrap_or_default();
    let mut oriented_edges = edges;
    oriented_edges.rotate_right(rotation);
    for (edge, requested) in oriented_edges.iter().zip(request.neighbors.iter()) {
        if let Some(requested) = requested {
            if edge.is_some_and(|value| value.eq_ignore_ascii_case(requested)) {
                score -= 25;
            } else {
                score += 25;
            }
        }
    }
    if let Some(crosser) = &request.crosser {
        let matches = oriented_edges
            .iter()
            .filter(|value| value.is_some_and(|value| value.eq_ignore_ascii_case(crosser)))
            .count();
        if matches == 0 {
            score += 20;
        } else {
            score -= i64::try_from(matches).unwrap_or(0) * 10;
        }
    }
    if tile
        .orientation
        .is_some_and(|value| value.rem_euclid(4) != orientation)
    {
        score += 1;
    }
    score
}

#[cfg(feature = "set")]
fn set_tile_request(edit: &Value) -> Result<SetTileRequest, String> {
    let neighbors = edit
        .get("neighbors")
        .map(|value| {
            let values = value
                .as_array()
                .ok_or_else(|| "neighbors must be an array".to_string())?;
            let mut result: [Option<String>; 4] = [None, None, None, None];
            for (index, value) in values.iter().take(4).enumerate() {
                if let Some(target) = result.get_mut(index) {
                    *target = value.as_str().map(str::to_string);
                }
            }
            Ok::<[Option<String>; 4], String>(result)
        })
        .transpose()?
        .unwrap_or([None, None, None, None]);
    Ok(SetTileRequest {
        terrain: edit
            .get("terrain")
            .and_then(Value::as_str)
            .map(str::to_string),
        height: optional_i32(edit, "height")?,
        neighbors,
        group: edit
            .get("group")
            .and_then(Value::as_u64)
            .and_then(|value| u32::try_from(value).ok()),
        crosser: edit
            .get("crosser")
            .and_then(Value::as_str)
            .map(str::to_string),
        preferred_id: edit
            .get("preferredId")
            .and_then(Value::as_u64)
            .and_then(|value| u32::try_from(value).ok()),
    })
}

/// Creates a minimally valid ARE root for native area creation workflows.
pub fn minimal_are_root() -> GffRoot {
    let mut root = GffRoot::new(ARE_FILE_TYPE);
    let _ = root.put_value("Width", GffValue::Int(0));
    let _ = root.put_value("Height", GffValue::Int(0));
    let _ = root.put_value("Tile_List", GffValue::List(Vec::new()));
    root
}

/// Semantic choices for constructing a new authored area trio.
#[derive(Debug, Clone, PartialEq)]
pub struct AreaConstructorRequest {
    /// Area resource identity and default tag.
    pub res_ref:        String,
    /// Tileset ResRef authored by the ARE.
    pub tileset:        String,
    /// Tile-grid width.
    pub width:          usize,
    /// Tile-grid height.
    pub height:         usize,
    /// Initial tile ID used for every cell.
    pub fill_tile:      i32,
    /// Optional complete localized area name.
    pub localized_name: Option<GffCExoLocString>,
}

/// Constructs the canonical ARE/GIT/GIC roots for a new area.
///
/// Package layers decide where and in which encoding these roots are stored;
/// all format defaults and GFF field kinds remain owned by `nwtypes`.
pub fn construct_area_roots(request: AreaConstructorRequest) -> Result<AreaRoots, String> {
    validate_area_res_ref(&request.res_ref)?;
    validate_area_res_ref(&request.tileset)?;
    if request.width == 0 || request.height == 0 {
        return Err("area width and height must be greater than zero".to_string());
    }
    let tile_count = request
        .width
        .checked_mul(request.height)
        .ok_or_else(|| "area dimensions overflow".to_string())?;
    if tile_count > 1_000_000 {
        return Err("area dimensions exceed the one-million-tile safety limit".to_string());
    }
    let width = i32::try_from(request.width)
        .map_err(|error| format!("area width exceeds GFF integer range: {error}"))?;
    let height = i32::try_from(request.height)
        .map_err(|error| format!("area height exceeds GFF integer range: {error}"))?;

    let mut are = GffRoot::new(ARE_FILE_TYPE);
    are.put_value("ResRef", GffValue::ResRef(request.res_ref.clone()))
        .map_err(|error| error.to_string())?;
    are.put_value("Tag", GffValue::CExoString(request.res_ref))
        .map_err(|error| error.to_string())?;
    are.put_value("Tileset", GffValue::ResRef(request.tileset))
        .map_err(|error| error.to_string())?;
    are.put_value("Width", GffValue::Int(width))
        .map_err(|error| error.to_string())?;
    are.put_value("Height", GffValue::Int(height))
        .map_err(|error| error.to_string())?;
    if let Some(name) = request.localized_name {
        are.put_value("Name", GffValue::CExoLocString(name))
            .map_err(|error| error.to_string())?;
    }
    let mut tiles = Vec::with_capacity(tile_count);
    for _ in 0..tile_count {
        let mut tile = GffStruct::new(1);
        tile.put_value("Tile_ID", GffValue::Int(request.fill_tile))
            .map_err(|error| error.to_string())?;
        tile.put_value("Tile_Height", GffValue::Int(0))
            .map_err(|error| error.to_string())?;
        tile.put_value("Tile_Orientation", GffValue::Int(0))
            .map_err(|error| error.to_string())?;
        tiles.push(tile);
    }
    are.put_value("Tile_List", GffValue::List(tiles))
        .map_err(|error| error.to_string())?;

    Ok(AreaRoots {
        are,
        git: Some(minimal_git_root()),
        gic: Some(minimal_gic_root()),
    })
}

fn validate_area_res_ref(value: &str) -> Result<(), String> {
    if value.is_empty() || value.len() > 16 {
        return Err("area and tileset ResRefs must contain 1 to 16 characters".to_string());
    }
    if !value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    {
        return Err(
            "area and tileset ResRefs may contain only letters, numbers, underscores, and hyphens"
                .to_string(),
        );
    }
    Ok(())
}

/// Creates a minimally valid GIT root for native area creation workflows.
pub fn minimal_git_root() -> GffRoot {
    let mut root = GffRoot::new(GIT_FILE_TYPE);
    for category in GitCategory::ALL {
        let _ = root.put_value(category.list_label(), GffValue::List(Vec::new()));
    }
    root
}

/// Creates a minimally valid GIC root for native area creation workflows.
pub fn minimal_gic_root() -> GffRoot {
    let mut root = GffRoot::new(GIC_FILE_TYPE);
    for category in GitCategory::ALL {
        let _ = root.put_value(category.list_label(), GffValue::List(Vec::new()));
    }
    root
}

/// Creates a correctly typed neutral GIT object for a category.
pub fn default_object_struct(category: GitCategory) -> GffStruct {
    let mut object = GffStruct::new(category.default_struct_id());
    let _ = object.put_value("XPosition", GffValue::Float(0.0));
    let _ = object.put_value("YPosition", GffValue::Float(0.0));
    let _ = object.put_value("ZPosition", GffValue::Float(0.0));
    let _ = object.put_value("Bearing", GffValue::Float(0.0));
    if matches!(category, GitCategory::Encounter | GitCategory::Trigger) {
        let _ = object.put_value("Geometry", GffValue::List(Vec::new()));
    }
    object
}

fn empty_comment_struct() -> GffStruct {
    GffStruct::new(0)
}

fn comment_struct(comment: &str) -> GffStruct {
    let mut result = empty_comment_struct();
    let _ = result.put_value("Comment", GffValue::CExoString(comment.to_string()));
    result
}

fn validate_file_type(root: &GffRoot, expected: &str) -> Result<(), String> {
    root.file_type
        .eq_ignore_ascii_case(expected)
        .then_some(())
        .ok_or_else(|| format!("expected {expected:?} root, found {:?}", root.file_type))
}

/// Compares roots without treating field provenance as an authored edit.
/// `GffDocument` uses the same rule when validating a persisted write; the
/// composite document repeats it here so a host may mark each companion
/// saved even when the native writer rebuilt field wrappers during encoding.
fn roots_semantically_equal(left: &GffRoot, right: &GffRoot) -> bool {
    left.file_type == right.file_type
        && left.file_version == right.file_version
        && structs_semantically_equal(&left.root, &right.root)
}

fn structs_semantically_equal(left: &GffStruct, right: &GffStruct) -> bool {
    left.id == right.id
        && left.fields().len() == right.fields().len()
        && left.fields().iter().all(|(left_label, left_field)| {
            right.get_field(left_label).is_some_and(|right_field| {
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

fn list_ref<'a>(structure: &'a GffStruct, label: &str) -> Option<&'a [GffStruct]> {
    match structure.get_field(label)?.value() {
        GffValue::List(values) => Some(values.as_slice()),
        _ => None,
    }
}

fn list_mut_or_create<'a>(
    structure: &'a mut GffStruct,
    label: &str,
) -> Result<&'a mut Vec<GffStruct>, String> {
    if structure.get_field(label).is_none() {
        structure
            .put_value(label, GffValue::List(Vec::new()))
            .map_err(|error| error.to_string())?;
    }
    match structure.get_field_mut(label).map(GffField::value_mut) {
        Some(GffValue::List(values)) => Ok(values),
        Some(_) => Err(format!("GFF field {label} is not a list")),
        None => Err(format!("GFF list field missing: {label}")),
    }
}

fn list_ref_mut<'a>(root: &'a mut GffStruct, label: &str) -> Option<&'a mut Vec<GffStruct>> {
    match root.get_field_mut(label).map(GffField::value_mut) {
        Some(GffValue::List(values)) => Some(values),
        _ => None,
    }
}

fn integer_value(structure: &GffStruct, label: &str) -> Option<i64> {
    match structure.get_field(label)?.value() {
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

fn boolean_value(structure: &GffStruct, label: &str) -> Option<bool> {
    integer_value(structure, label).map(|value| value != 0)
}

#[allow(clippy::cast_precision_loss)]
fn numeric_field(structure: &GffStruct, label: &str) -> Option<f32> {
    match structure.get_field(label)?.value() {
        GffValue::Byte(value) => Some(f32::from(*value)),
        GffValue::Char(value) => Some(f32::from(*value)),
        GffValue::Word(value) => Some(f32::from(*value)),
        GffValue::Short(value) => Some(f32::from(*value)),
        GffValue::Dword(value) => Some(*value as f32),
        GffValue::Int(value) => Some(*value as f32),
        GffValue::Dword64(value) => Some(*value as f32),
        GffValue::Int64(value) => Some(*value as f32),
        GffValue::Float(value) => Some(*value),
        GffValue::Double(value) => Some(gff_float_from_f64(*value)),
        _ => None,
    }
}

// GFF FLOAT values are IEEE f32; callers intentionally retain the format's
// narrowing and overflow behavior when adapting wider JSON/GFF doubles.
#[expect(
    clippy::cast_possible_truncation,
    reason = "the GFF FLOAT wire type is f32, so decoding a wider double requires IEEE narrowing"
)]
fn gff_float_from_f64(value: f64) -> f32 {
    value as f32
}

fn string_value(structure: &GffStruct, label: &str) -> Option<String> {
    match structure.get_field(label)?.value() {
        GffValue::CExoString(value) | GffValue::ResRef(value) if !value.is_empty() => {
            Some(value.clone())
        }
        _ => None,
    }
}

fn string_value_any(structure: &GffStruct, labels: &[&str]) -> Option<String> {
    labels
        .iter()
        .find_map(|label| string_value(structure, label))
}

fn field_json(structure: &GffStruct, label: &str) -> Option<Value> {
    structure_json_map(structure).get(label).cloned()
}

fn field_json_any(structure: &GffStruct, labels: &[&str]) -> Option<Value> {
    labels.iter().find_map(|label| field_json(structure, label))
}

fn struct_json(structure: &GffStruct) -> Value {
    let mut root = GffRoot::new("GFF ");
    root.root = structure.clone();
    gff_root_to_json(&root).unwrap_or_else(|_| json!({ "__struct_id": structure.id }))
}

fn structure_json_map(structure: &GffStruct) -> Map<String, Value> {
    struct_json(structure)
        .as_object()
        .cloned()
        .unwrap_or_default()
}

fn root_json(root: &GffRoot) -> Value {
    gff_root_to_json(root).unwrap_or_else(|_| json!({ "__data_type": root.file_type }))
}

fn field_kind_name(value: &GffValue) -> &'static str {
    match value {
        GffValue::Byte(_) => "byte",
        GffValue::Char(_) => "char",
        GffValue::Word(_) => "word",
        GffValue::Short(_) => "short",
        GffValue::Dword(_) => "dword",
        GffValue::Int(_) => "int",
        GffValue::Dword64(_) => "dword64",
        GffValue::Int64(_) => "int64",
        GffValue::Float(_) => "float",
        GffValue::Double(_) => "double",
        GffValue::CExoString(_) => "cexostring",
        GffValue::ResRef(_) => "resref",
        GffValue::CExoLocString(_) => "cexolocstring",
        GffValue::Void(_) => "void",
        GffValue::Struct(_) => "struct",
        GffValue::List(_) => "list",
    }
}

fn struct_fields_json(structure: &GffStruct) -> Value {
    Value::Array(
        structure
            .fields()
            .iter()
            .map(|(label, field)| {
                let encoded = field_json(structure, label).unwrap_or(Value::Null);
                json!({
                    "label": label,
                    "kind": field_kind_name(field.value()),
                    "value": encoded.get("value").cloned().unwrap_or(Value::Null),
                    "encoded": encoded,
                })
            })
            .collect(),
    )
}

fn field_group(structure: &GffStruct, labels: &[&str]) -> Value {
    Value::Array(
        structure
            .fields()
            .iter()
            .filter(|(label, _)| {
                labels
                    .iter()
                    .any(|candidate| candidate.eq_ignore_ascii_case(label))
            })
            .map(|(label, field)| {
                let encoded = field_json(structure, label).unwrap_or(Value::Null);
                json!({
                    "label": label,
                    "kind": field_kind_name(field.value()),
                    "value": encoded.get("value").cloned().unwrap_or(Value::Null),
                    "encoded": encoded,
                })
            })
            .collect(),
    )
}

fn transform_json(object: &GffStruct) -> Value {
    json!({
        "x": numeric_field_any(object, &["XPosition", "X"]),
        "y": numeric_field_any(object, &["YPosition", "Y"]),
        "z": numeric_field_any(object, &["ZPosition", "Z"]),
        "bearing": numeric_field(object, "Bearing"),
        "xOrientation": numeric_field(object, "XOrientation"),
        "yOrientation": numeric_field(object, "YOrientation"),
        "positionLabels": {
            "x": if object.get_field("XPosition").is_some() { "XPosition" } else { "X" },
            "y": if object.get_field("YPosition").is_some() { "YPosition" } else { "Y" },
            "z": if object.get_field("ZPosition").is_some() { "ZPosition" } else { "Z" },
        },
    })
}

fn object_references(object: &GffStruct) -> Value {
    let labels = [
        "TemplateResRef",
        "ResRef",
        "Tileset",
        "LoadScreenResRef",
        "LinkedTo",
        "OnClick",
        "OnHeartbeat",
        "OnEnter",
        "OnExit",
        "OnUsed",
        "OnOpen",
        "OnClosed",
        "OnDamaged",
        "OnDeath",
        "OnConversation",
    ];
    Value::Array(
        labels
            .iter()
            .filter_map(|label| {
                string_value(object, label).map(|value| json!({ "field": label, "value": value }))
            })
            .collect(),
    )
}

fn geometry_json(object: &GffStruct) -> Value {
    let Some(points) = geometry_ref(object) else {
        return Value::Array(Vec::new());
    };
    Value::Array(
        points
            .iter()
            .map(|point| {
                json!({
                    "x": numeric_field(point, "X"),
                    "y": numeric_field(point, "Y"),
                    "z": numeric_field(point, "Z"),
                    "raw": struct_json(point),
                })
            })
            .collect(),
    )
}

fn geometry_ref(object: &GffStruct) -> Option<&[GffStruct]> {
    ["Geometry", "Polygon", "Points"]
        .iter()
        .find_map(|label| list_ref(object, label))
}

fn numeric_field_any(object: &GffStruct, labels: &[&str]) -> Option<f32> {
    labels.iter().find_map(|label| numeric_field(object, label))
}

fn polygon_diagnostics(
    category: GitCategory,
    index: usize,
    object: &GffStruct,
) -> Vec<AreaDiagnostic> {
    let path = format!("{}.{}.Geometry", category.key(), index);
    let Some(points) = geometry_ref(object) else {
        return vec![AreaDiagnostic::new(
            "area.missingPolygon",
            AreaDiagnosticSeverity::Warning,
            format!("{} object {index} has no Geometry list", category.key()),
            Some(path),
        )];
    };
    let mut diagnostics = Vec::new();
    if points.len() < 3 {
        diagnostics.push(AreaDiagnostic::new(
            "area.degeneratePolygon",
            AreaDiagnosticSeverity::Warning,
            format!(
                "{} object {index} polygon has {} vertices; at least three are required",
                category.key(),
                points.len()
            ),
            Some(path.clone()),
        ));
    }
    let mut signed_area = 0.0_f64;
    for pair in points.windows(2) {
        let [first, second] = pair else {
            continue;
        };
        let x1 = f64::from(numeric_field(first, "X").unwrap_or(0.0));
        let y1 = f64::from(numeric_field(first, "Y").unwrap_or(0.0));
        let x2 = f64::from(numeric_field(second, "X").unwrap_or(0.0));
        let y2 = f64::from(numeric_field(second, "Y").unwrap_or(0.0));
        signed_area += x1 * y2 - x2 * y1;
        if (x1 - x2).abs() < f64::EPSILON && (y1 - y2).abs() < f64::EPSILON {
            diagnostics.push(AreaDiagnostic::new(
                "area.duplicatePolygonVertex",
                AreaDiagnosticSeverity::Warning,
                format!(
                    "{} object {index} polygon contains adjacent duplicate vertices",
                    category.key()
                ),
                Some(path.clone()),
            ));
        }
    }
    if points.len() > 2
        && let (Some(first), Some(last)) = (points.first(), points.last())
    {
        let x1 = f64::from(numeric_field(last, "X").unwrap_or(0.0));
        let y1 = f64::from(numeric_field(last, "Y").unwrap_or(0.0));
        let x2 = f64::from(numeric_field(first, "X").unwrap_or(0.0));
        let y2 = f64::from(numeric_field(first, "Y").unwrap_or(0.0));
        signed_area += x1 * y2 - x2 * y1;
    }
    if signed_area.abs() < f64::EPSILON && points.len() >= 3 {
        diagnostics.push(AreaDiagnostic::new(
            "area.zeroAreaPolygon",
            AreaDiagnosticSeverity::Warning,
            format!(
                "{} object {index} polygon has zero signed area",
                category.key()
            ),
            Some(path),
        ));
    }
    diagnostics
}

fn fingerprint(value: &GffStruct) -> String {
    serde_json::to_string(&struct_json(value)).unwrap_or_else(|_| format!("{value:?}"))
}

fn root_fingerprint(value: &GffRoot) -> String {
    serde_json::to_string(&root_json(value)).unwrap_or_else(|_| format!("{value:?}"))
}

fn identity_anchor(category: GitCategory, value: &GffStruct) -> String {
    let tag = string_value(value, "Tag").unwrap_or_default();
    let template = string_value_any(value, &["TemplateResRef", "ResRef"]).unwrap_or_default();
    format!("{}|{}|{}|{}", category.key(), value.id, tag, template)
}

fn roots_to_json(roots: &AreaRoots) -> Value {
    json!({
        "are": root_json(&roots.are),
        "git": roots.git.as_ref().map(root_json),
        "gic": roots.gic.as_ref().map(root_json),
    })
}

fn roots_from_json(value: &Value) -> Result<AreaRoots, String> {
    let are = value
        .get("are")
        .ok_or_else(|| "area restore payload is missing are".to_string())
        .and_then(|value| gff_root_from_json(value).map_err(|error| error.to_string()))?;
    let git = value
        .get("git")
        .filter(|value| !value.is_null())
        .map(gff_root_from_json)
        .transpose()
        .map_err(|error| error.to_string())?;
    let gic = value
        .get("gic")
        .filter(|value| !value.is_null())
        .map(gff_root_from_json)
        .transpose()
        .map_err(|error| error.to_string())?;
    validate_file_type(&are, ARE_FILE_TYPE)?;
    if let Some(root) = &git {
        validate_file_type(root, GIT_FILE_TYPE)?;
    }
    if let Some(root) = &gic {
        validate_file_type(root, GIC_FILE_TYPE)?;
    }
    Ok(AreaRoots {
        are,
        git,
        gic,
    })
}

#[derive(Clone, Debug)]
enum PathSegment {
    Field(String),
    Index(usize),
}

fn parse_path(value: Option<&Value>) -> Result<Vec<PathSegment>, String> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let values = value
        .as_array()
        .ok_or_else(|| "GFF path must be an array".to_string())?;
    values
        .iter()
        .map(|value| {
            if let Some(label) = value.as_str() {
                Ok(PathSegment::Field(label.to_string()))
            } else if let Some(index) = value.as_u64() {
                Ok(PathSegment::Index(usize::try_from(index).map_err(
                    |error| format!("GFF path index is too large: {error}"),
                )?))
            } else {
                Err("GFF path segments must be strings or indexes".to_string())
            }
        })
        .collect()
}

fn terminal_label(path: &[PathSegment], edit: &Value) -> Result<String, String> {
    if let Some(label) = edit.get("label").and_then(Value::as_str) {
        return Ok(label.to_string());
    }
    path.iter()
        .rev()
        .find_map(|segment| match segment {
            PathSegment::Field(label) => Some(label.clone()),
            PathSegment::Index(_) => None,
        })
        .ok_or_else(|| "GFF field path must end in a field label".to_string())
}

fn strip_list_prefix(path: &[PathSegment], list_label: &str, index: usize) -> Vec<PathSegment> {
    if let [
        PathSegment::Field(label),
        PathSegment::Index(path_index),
        tail @ ..,
    ] = path
        && label.eq_ignore_ascii_case(list_label)
        && *path_index == index
    {
        return tail.to_vec();
    }
    path.to_vec()
}

fn parent_path(path: &[PathSegment]) -> &[PathSegment] {
    match path.last() {
        Some(PathSegment::Field(_)) => path.split_last().map_or(path, |(_, parent)| parent),
        _ => path,
    }
}

fn resolve_struct_path_mut<'a>(
    root: &'a mut GffStruct,
    path: &[PathSegment],
) -> Result<&'a mut GffStruct, String> {
    let mut current = root;
    let mut position = 0;
    while position < path.len() {
        let Some(PathSegment::Field(label)) = path.get(position) else {
            return Err("GFF structure path must enter a field before a list index".to_string());
        };
        let field = current
            .get_field_mut(label)
            .ok_or_else(|| format!("GFF path field not found: {label}"))?;
        match field.value_mut() {
            GffValue::Struct(value) => current = value,
            GffValue::List(values) => {
                position = position.saturating_add(1);
                let Some(PathSegment::Index(index)) = path.get(position) else {
                    return Err("GFF list path requires an index".to_string());
                };
                current = values
                    .get_mut(*index)
                    .ok_or_else(|| format!("GFF list index {index} is out of range"))?;
            }
            _ => return Err(format!("GFF path field {label} is not a structure or list")),
        }
        position = position.saturating_add(1);
    }
    Ok(current)
}

fn set_field_value(
    structure: &mut GffStruct,
    label: &str,
    value: &Value,
    kind: Option<&Value>,
) -> Result<(), String> {
    if let Some(field) = structure.get_field_mut(label) {
        let kind_name = field_kind_name(field.value()).to_string();
        *field.value_mut() = decode_value(value, Some(&kind_name))?;
    } else {
        let kind_name = kind
            .and_then(Value::as_str)
            .ok_or_else(|| format!("missing GFF kind for new field {label}"))?;
        structure
            .put_value(label, decode_value(value, Some(kind_name))?)
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn set_string_field(structure: &mut GffStruct, label: &str, value: &str) -> Result<(), String> {
    if let Some(field) = structure.get_field_mut(label) {
        let kind = field_kind_name(field.value());
        if !matches!(kind, "cexostring" | "resref") {
            return Err(format!("GFF field {label} is not a string"));
        }
        *field.value_mut() = if kind == "resref" {
            GffValue::ResRef(value.to_string())
        } else {
            GffValue::CExoString(value.to_string())
        };
        return Ok(());
    }
    structure
        .put_value(label, GffValue::CExoString(value.to_string()))
        .map_err(|error| error.to_string())
}

fn set_optional_field<T>(
    structure: &mut GffStruct,
    label: &str,
    value: Option<T>,
    kind: &str,
) -> Result<(), String>
where
    T: Into<Value>,
{
    if let Some(value) = value {
        let encoded = json!({ "type": kind, "value": value.into() });
        set_field_value(
            structure,
            label,
            &encoded,
            Some(&Value::String(kind.to_string())),
        )?;
    }
    Ok(())
}

fn set_numeric_field(
    structure: &mut GffStruct,
    label: &str,
    value: i64,
    kind: &str,
) -> Result<(), String> {
    set_optional_field(structure, label, Some(value), kind)
}

fn decode_value(value: &Value, expected_kind: Option<&str>) -> Result<GffValue, String> {
    let (kind, value) = if let Some(object) = value.as_object() {
        let encoded_kind = object
            .get("type")
            .or_else(|| object.get("kind"))
            .and_then(Value::as_str);
        (
            expected_kind
                .or(encoded_kind)
                .unwrap_or("cexostring")
                .to_ascii_lowercase(),
            object.get("value").unwrap_or(value),
        )
    } else {
        (
            expected_kind.unwrap_or("cexostring").to_ascii_lowercase(),
            value,
        )
    };
    match kind.as_str() {
        "byte" => {
            Ok(GffValue::Byte(to_u64(value)?.try_into().map_err(
                |error| format!("byte value is out of range: {error}"),
            )?))
        }
        "char" => {
            Ok(GffValue::Char(to_i64(value)?.try_into().map_err(
                |error| format!("char value is out of range: {error}"),
            )?))
        }
        "word" => {
            Ok(GffValue::Word(to_u64(value)?.try_into().map_err(
                |error| format!("word value is out of range: {error}"),
            )?))
        }
        "short" => {
            Ok(GffValue::Short(to_i64(value)?.try_into().map_err(
                |error| format!("short value is out of range: {error}"),
            )?))
        }
        "dword" => {
            Ok(GffValue::Dword(to_u64(value)?.try_into().map_err(
                |error| format!("dword value is out of range: {error}"),
            )?))
        }
        "int" => {
            Ok(GffValue::Int(to_i64(value)?.try_into().map_err(
                |error| format!("int value is out of range: {error}"),
            )?))
        }
        "dword64" => Ok(GffValue::Dword64(to_u64(value)?)),
        "int64" => Ok(GffValue::Int64(to_i64(value)?)),
        "float" => Ok(GffValue::Float(gff_float_from_f64(to_f64(value)?))),
        "double" => Ok(GffValue::Double(to_f64(value)?)),
        "string" | "cexostring" => Ok(GffValue::CExoString(to_string(value)?)),
        "resref" => Ok(GffValue::ResRef(to_string(value)?)),
        "locstring" | "cexolocstring" => decode_locstring(value),
        "void" => {
            let encoded = value
                .get("value64")
                .and_then(Value::as_str)
                .unwrap_or_else(|| value.as_str().unwrap_or_default());
            Ok(GffValue::Void(BASE64.decode(encoded).map_err(|error| {
                format!("invalid void base64: {error}")
            })?))
        }
        "struct" => Ok(GffValue::Struct(parse_struct(value)?)),
        "list" => {
            let values = value
                .as_array()
                .or_else(|| value.get("value").and_then(Value::as_array))
                .ok_or_else(|| "GFF list value must be an array".to_string())?;
            values
                .iter()
                .map(parse_struct)
                .collect::<Result<Vec<_>, _>>()
                .map(GffValue::List)
        }
        other => Err(format!("unsupported GFF value kind {other}")),
    }
}

fn decode_locstring(value: &Value) -> Result<GffValue, String> {
    let object = value
        .as_object()
        .ok_or_else(|| "localized string must be an object".to_string())?;
    let mut result = GffCExoLocString::default();
    for (language, text) in object {
        if language == "id" || language == "strRef" {
            result.str_ref = to_u64(text)?
                .try_into()
                .map_err(|error| format!("localized string reference is out of range: {error}"))?;
        } else {
            let language = language
                .parse::<i32>()
                .map_err(|error| format!("invalid localized language {language}: {error}"))?;
            result.entries.push((language, to_string(text)?));
        }
    }
    Ok(GffValue::CExoLocString(result))
}

fn parse_struct(value: &Value) -> Result<GffStruct, String> {
    let object = value
        .as_object()
        .ok_or_else(|| "GFF struct must be an object".to_string())?;
    if object
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(|kind| kind.eq_ignore_ascii_case("struct"))
    {
        let mut root = object
            .get("value")
            .cloned()
            .unwrap_or_else(|| Value::Object(object.clone()));
        if let Some(struct_id) = object.get("__struct_id")
            && let Some(map) = root.as_object_mut()
        {
            map.insert("__struct_id".to_string(), struct_id.clone());
        }
        return parse_struct(&root);
    }
    let mut root_object = object.clone();
    root_object.insert("__data_type".to_string(), Value::String("GFF ".to_string()));
    let root =
        gff_root_from_json(&Value::Object(root_object)).map_err(|error| error.to_string())?;
    Ok(root.root)
}

fn apply_property_bag(structure: &mut GffStruct, properties: &Value) -> Result<(), String> {
    let object = properties
        .as_object()
        .ok_or_else(|| "object fields must be an object".to_string())?;
    for (label, value) in object {
        let kind = value.get("type").or_else(|| value.get("kind"));
        set_field_value(structure, label, value, kind)?;
    }
    Ok(())
}

fn set_transform_values(
    object: &mut GffStruct,
    edit: &Value,
    absolute: bool,
) -> Result<(), String> {
    // UI transforms use axis/value, while bulk transforms use x/y/z. Accept
    // both so native callers and the webview share one operation.
    if let (Some(axis), Some(value)) = (edit.get("axis").and_then(Value::as_str), edit.get("value"))
    {
        let label = match axis.to_ascii_lowercase().as_str() {
            "x" => {
                if object.get_field("XPosition").is_some() {
                    "XPosition"
                } else {
                    "X"
                }
            }
            "y" => {
                if object.get_field("YPosition").is_some() {
                    "YPosition"
                } else {
                    "Y"
                }
            }
            "z" => {
                if object.get_field("ZPosition").is_some() {
                    "ZPosition"
                } else {
                    "Z"
                }
            }
            "bearing" | "rotation" | "angle" => "Bearing",
            "xorientation" | "orientationx" => "XOrientation",
            "yorientation" | "orientationy" => "YOrientation",
            other => return Err(format!("unknown transform axis {other}")),
        };
        let mut value = gff_float_from_f64(to_f64(value)?);
        let snap = edit.get("snap").and_then(Value::as_f64);
        if let Some(snap) = snap.filter(|snap| *snap > 0.0) {
            value = gff_float_from_f64((f64::from(value) / snap).round() * snap);
        }
        if !absolute && !matches!(label, "Bearing" | "XOrientation" | "YOrientation") {
            value += numeric_field(object, label).unwrap_or(0.0);
        }
        if object.get_field(label).is_some() {
            set_field_value(object, label, &json!(value), None)?;
        } else {
            set_field_value(
                object,
                label,
                &json!({ "type": "float", "value": value }),
                Some(&Value::String("float".to_string())),
            )?;
        }
        return Ok(());
    }
    let labels = [
        (
            "x",
            if object.get_field("XPosition").is_some() {
                "XPosition"
            } else {
                "X"
            },
        ),
        (
            "y",
            if object.get_field("YPosition").is_some() {
                "YPosition"
            } else {
                "Y"
            },
        ),
        (
            "z",
            if object.get_field("ZPosition").is_some() {
                "ZPosition"
            } else {
                "Z"
            },
        ),
        ("bearing", "Bearing"),
        ("xOrientation", "XOrientation"),
        ("yOrientation", "YOrientation"),
    ];
    for (key, label) in labels {
        let value = edit.get(key).or_else(|| match key {
            "bearing" => edit.get("rotation").or_else(|| edit.get("angle")),
            _ => None,
        });
        let Some(value) = value else {
            continue;
        };
        let mut value = gff_float_from_f64(to_f64(value)?);
        if !absolute && !matches!(label, "Bearing" | "XOrientation" | "YOrientation") {
            value += numeric_field(object, label).unwrap_or(0.0);
        }
        if let Some(snap) = edit
            .get("snap")
            .and_then(Value::as_f64)
            .filter(|snap| *snap > 0.0)
        {
            value = gff_float_from_f64((f64::from(value) / snap).round() * snap);
        }
        if object.get_field(label).is_some() {
            set_field_value(object, label, &json!(value), None)?;
        } else {
            set_field_value(
                object,
                label,
                &json!({ "type": "float", "value": value }),
                Some(&Value::String("float".to_string())),
            )?;
        }
    }
    Ok(())
}

fn parse_points(value: Option<&Value>) -> Result<Vec<GffStruct>, String> {
    let values = value
        .and_then(Value::as_array)
        .ok_or_else(|| "polygon points must be an array".to_string())?;
    values.iter().map(parse_point).collect()
}

fn parse_point(value: &Value) -> Result<GffStruct, String> {
    if let Some(object) = value.as_object()
        && (object.contains_key("x") || object.contains_key("X") || object.contains_key("type"))
    {
        if object.get("type").is_some()
            && let Ok(point) = parse_struct(value)
        {
            return Ok(point);
        }
        let mut point = GffStruct::new(0);
        set_field_value(
            &mut point,
            "X",
            object
                .get("x")
                .or_else(|| object.get("X"))
                .ok_or_else(|| "polygon point X is required".to_string())?,
            Some(&Value::String("float".to_string())),
        )?;
        set_field_value(
            &mut point,
            "Y",
            object
                .get("y")
                .or_else(|| object.get("Y"))
                .ok_or_else(|| "polygon point Y is required".to_string())?,
            Some(&Value::String("float".to_string())),
        )?;
        if let Some(z) = object.get("z").or_else(|| object.get("Z")) {
            set_field_value(
                &mut point,
                "Z",
                z,
                Some(&Value::String("float".to_string())),
            )?;
        }
        return Ok(point);
    }
    parse_struct(value)
}

fn axis_point(edit: &Value) -> Result<GffStruct, String> {
    let mut point = GffStruct::new(0);
    for axis in ["X", "Y", "Z"] {
        set_field_value(
            &mut point,
            axis,
            &json!(0.0_f32),
            Some(&Value::String("float".to_string())),
        )?;
    }
    update_point_axis(&mut point, edit)?;
    Ok(point)
}

fn update_point_axis(target: &mut GffStruct, edit: &Value) -> Result<(), String> {
    let axis = edit
        .get("axis")
        .and_then(Value::as_str)
        .ok_or_else(|| "polygon vertex axis is required".to_string())?;
    let label = match axis.to_ascii_lowercase().as_str() {
        "x" => "X",
        "y" => "Y",
        "z" => "Z",
        other => return Err(format!("unknown polygon vertex axis {other}")),
    };
    let value = edit
        .get("value")
        .ok_or_else(|| "polygon vertex value is required".to_string())?;
    let mut value = gff_float_from_f64(to_f64(value)?);
    if let Some(snap) = edit
        .get("snap")
        .and_then(Value::as_f64)
        .filter(|snap| *snap > 0.0)
    {
        value = gff_float_from_f64((f64::from(value) / snap).round() * snap);
    }
    set_field_value(target, label, &json!(value), None)
}

fn replace_geometry(object: &mut GffStruct, points: &[GffStruct]) -> Result<(), String> {
    let label = ["Geometry", "Polygon", "Points"]
        .iter()
        .find(|label| object.get_field(label).is_some())
        .copied()
        .unwrap_or("Geometry");
    if let Some(field) = object.get_field_mut(label)
        && let GffValue::List(existing) = field.value_mut()
    {
        let mut replacement = points.to_vec();
        for (old, new) in existing.iter().zip(replacement.iter_mut()) {
            let mut merged = old.clone();
            update_point(&mut merged, new)?;
            *new = merged;
        }
        *existing = replacement;
        return Ok(());
    }
    object
        .put_value(label, GffValue::List(points.to_vec()))
        .map_err(|error| error.to_string())
}

fn geometry_mut_or_create(object: &mut GffStruct) -> Result<&mut Vec<GffStruct>, String> {
    let label = ["Geometry", "Polygon", "Points"]
        .iter()
        .find(|label| object.get_field(label).is_some())
        .copied()
        .unwrap_or("Geometry");
    list_mut_or_create(object, label)
}

fn update_point(target: &mut GffStruct, replacement: &GffStruct) -> Result<(), String> {
    for label in ["X", "Y", "Z"] {
        if let Some(field) = replacement.get_field(label) {
            let kind = field_kind_name(field.value()).to_string();
            let encoded = field_json(replacement, label)
                .and_then(|value| value.get("value").cloned())
                .unwrap_or(Value::Null);
            set_field_value(target, label, &encoded, Some(&Value::String(kind)))?;
        }
    }
    Ok(())
}

fn parse_fill_tile(value: &Value) -> Result<GffStruct, String> {
    if let Some(id) = value.as_i64() {
        let mut tile = default_tile_struct();
        let tile_id =
            i32::try_from(id).map_err(|error| format!("fill tile ID is out of range: {error}"))?;
        set_optional_field(&mut tile, "Tile_ID", Some(tile_id), "int")?;
        return Ok(tile);
    }
    parse_struct(value)
}

fn default_tile_struct() -> GffStruct {
    GffStruct::new(0)
}

fn anchor_offset(
    anchor: &str,
    old_width: usize,
    old_height: usize,
    new_width: usize,
    new_height: usize,
) -> Result<(isize, isize), String> {
    let dx = new_width as isize - old_width as isize;
    let dy = new_height as isize - old_height as isize;
    match anchor.to_ascii_lowercase().as_str() {
        "topleft" | "top-left" => Ok((0, 0)),
        "topright" | "top-right" => Ok((dx, 0)),
        "bottomleft" | "bottom-left" => Ok((0, dy)),
        "bottomright" | "bottom-right" => Ok((dx, dy)),
        "center" | "middle" => Ok((dx.div_euclid(2), dy.div_euclid(2))),
        other => Err(format!("unknown grid anchor {other}")),
    }
}

fn resolve_tile_index(are: &GffRoot, edit: &Value) -> Result<usize, String> {
    if let Some(index) = optional_usize(edit, "index") {
        return Ok(index);
    }
    let x = required_usize(edit, "x")?;
    let y = required_usize(edit, "y")?;
    let width = integer_value(&are.root, "Width")
        .and_then(|value| usize::try_from(value).ok())
        .ok_or_else(|| "ARE Width is required to address a tile by x/y".to_string())?;
    if x >= width {
        return Err(format!(
            "ARE tile x coordinate {x} is outside width {width}"
        ));
    }
    if let Some(height) =
        integer_value(&are.root, "Height").and_then(|value| usize::try_from(value).ok())
        && y >= height
    {
        return Err(format!(
            "ARE tile y coordinate {y} is outside height {height}"
        ));
    }
    y.checked_mul(width)
        .and_then(|value| value.checked_add(x))
        .ok_or_else(|| "ARE tile coordinate overflows index".to_string())
}

fn required_category(edit: &Value) -> Result<GitCategory, String> {
    let value = edit
        .get("category")
        .or_else(|| edit.get("list"))
        .and_then(Value::as_str)
        .ok_or_else(|| "GIT category is required".to_string())?;
    GitCategory::parse(value).ok_or_else(|| format!("unknown GIT category {value}"))
}

fn required_string(edit: &Value, key: &str) -> Result<String, String> {
    edit.get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| format!("{key} must be a string"))
}

fn required_usize(edit: &Value, key: &str) -> Result<usize, String> {
    edit.get(key)
        .and_then(Value::as_u64)
        .and_then(|value| usize::try_from(value).ok())
        .ok_or_else(|| format!("{key} must be a non-negative integer"))
}

fn optional_usize(edit: &Value, key: &str) -> Option<usize> {
    edit.get(key)
        .and_then(Value::as_u64)
        .and_then(|value| usize::try_from(value).ok())
}

fn optional_i32(edit: &Value, key: &str) -> Result<Option<i32>, String> {
    edit.get(key).map_or(Ok(None), |value| {
        to_i64(value).and_then(|value| {
            i32::try_from(value)
                .map(Some)
                .map_err(|error| format!("{key} is out of range: {error}"))
        })
    })
}

fn optional_f32(edit: &Value, key: &str) -> Result<Option<f32>, String> {
    edit.get(key).map_or(Ok(None), |value| {
        Ok(Some(gff_float_from_f64(to_f64(value)?)))
    })
}

fn parse_optional_array<T>(value: Option<&Value>) -> Result<Option<Vec<T>>, String>
where
    T: TryFrom<i64>,
    <T as TryFrom<i64>>::Error: std::fmt::Display,
{
    value.map_or(Ok(None), |value| {
        let values = value
            .as_array()
            .ok_or_else(|| "value must be an array".to_string())?;
        values
            .iter()
            .map(|value| {
                to_i64(value)?
                    .try_into()
                    .map_err(|error| format!("array value is out of range: {error}"))
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Some)
    })
}

fn array_item<T: Clone>(values: &Option<Vec<T>>, index: usize) -> Option<T> {
    values
        .as_ref()
        .and_then(|values| values.get(index).cloned())
}

fn to_string(value: &Value) -> Result<String, String> {
    value
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| "value must be a string".to_string())
}

fn to_i64(value: &Value) -> Result<i64, String> {
    value
        .as_i64()
        .or_else(|| value.as_u64().and_then(|value| i64::try_from(value).ok()))
        .or_else(|| value.as_bool().map(i64::from))
        .ok_or_else(|| "value must be an integer".to_string())
}

fn to_u64(value: &Value) -> Result<u64, String> {
    value
        .as_u64()
        .or_else(|| value.as_i64().and_then(|value| u64::try_from(value).ok()))
        .or_else(|| value.as_bool().map(u64::from))
        .ok_or_else(|| "value must be an unsigned integer".to_string())
}

fn to_f64(value: &Value) -> Result<f64, String> {
    value
        .as_f64()
        .ok_or_else(|| "value must be a number".to_string())
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;
    use crate::gff::{gff_root_to_json_bytes, write_gff_root};

    fn root_with_area(width: i32, height: i32, tile_ids: &[i32]) -> GffRoot {
        let mut root = GffRoot::new(ARE_FILE_TYPE);
        root.put_value("Width", GffValue::Int(width))
            .unwrap_or_else(|error| panic!("width: {error}"));
        root.put_value("Height", GffValue::Int(height))
            .unwrap_or_else(|error| panic!("height: {error}"));
        root.put_value(
            "Tile_List",
            GffValue::List(
                tile_ids
                    .iter()
                    .map(|id| {
                        let mut tile = GffStruct::new(0);
                        tile.put_value("Tile_ID", GffValue::Int(*id))
                            .unwrap_or_else(|error| panic!("tile: {error}"));
                        tile.put_value("Unknown", GffValue::CExoString("kept".to_string()))
                            .unwrap_or_else(|error| panic!("unknown: {error}"));
                        tile
                    })
                    .collect(),
            ),
        )
        .unwrap_or_else(|error| panic!("tiles: {error}"));
        root
    }

    fn root_with_objects() -> GffRoot {
        let mut root = minimal_git_root();
        let mut creature = default_object_struct(GitCategory::Creature);
        creature
            .put_value("Tag", GffValue::CExoString("orc".to_string()))
            .unwrap_or_else(|error| panic!("tag: {error}"));
        creature
            .put_value("TemplateResRef", GffValue::ResRef("orc".to_string()))
            .unwrap_or_else(|error| panic!("template: {error}"));
        root.root
            .get_field_mut("Creature List")
            .and_then(|field| match field.value_mut() {
                GffValue::List(values) => {
                    values.push(creature);
                    Some(())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("creature list"));
        root
    }

    #[test]
    fn semantic_objects_publish_category_local_scene_keys() {
        let are = root_with_area(1, 1, &[1]);
        let mut git = root_with_objects();
        let placeable = default_object_struct(GitCategory::Placeable);
        list_mut_or_create(&mut git.root, GitCategory::Placeable.list_label())
            .unwrap_or_else(|error| panic!("placeable list: {error}"))
            .push(placeable);
        let mut document = AreaDocument::from_roots(
            are,
            Some(git),
            None,
            AreaSourceEncoding::Binary,
            AreaSourceEncoding::Binary,
            AreaSourceEncoding::Binary,
        )
        .unwrap_or_else(|error| panic!("document: {error}"));

        let snapshot = document.snapshot(Value::Null);
        let creature = snapshot
            .get("objects")
            .and_then(|objects| objects.get("creatures"))
            .and_then(Value::as_array)
            .and_then(|objects| objects.first())
            .unwrap_or(&Value::Null);
        let placeable = snapshot
            .get("objects")
            .and_then(|objects| objects.get("placeables"))
            .and_then(Value::as_array)
            .and_then(|objects| objects.first())
            .unwrap_or(&Value::Null);
        assert_eq!(creature["sceneObjectKey"], "creature:0");
        assert_eq!(placeable["sceneObjectKey"], "placeable:0");
        assert_ne!(creature["id"], creature["sceneObjectKey"]);
        assert_ne!(placeable["id"], placeable["sceneObjectKey"]);
    }

    #[test]
    fn semantic_edit_preserves_unknown_tile_fields_and_restores() {
        let are = root_with_area(2, 1, &[1, 2]);
        let mut document = AreaDocument::from_are_root(are, AreaSourceEncoding::Binary)
            .unwrap_or_else(|error| panic!("document: {error}"));
        let (_, inverse) = document
            .apply_edit(
                "areaSetTileExact",
                &json!({"index": 0, "tileId": 9, "orientation": 2}),
            )
            .unwrap_or_else(|error| panic!("edit: {error}"));
        let tiles = list_ref(&document.are.root, "Tile_List").unwrap_or(&[]);
        assert_eq!(
            tiles
                .first()
                .and_then(|tile| integer_value(tile, "Tile_ID")),
            Some(9)
        );
        assert_eq!(
            tiles
                .first()
                .and_then(|tile| string_value(tile, "Unknown"))
                .as_deref(),
            Some("kept")
        );
        let roots = inverse.get("roots").cloned().unwrap_or(Value::Null);
        document
            .apply_edit(
                inverse
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
                &json!({"roots": roots}),
            )
            .unwrap_or_else(|error| panic!("restore: {error}"));
        let tiles = list_ref(&document.are.root, "Tile_List").unwrap_or(&[]);
        assert_eq!(
            tiles
                .first()
                .and_then(|tile| integer_value(tile, "Tile_ID")),
            Some(1)
        );
    }

    #[test]
    fn native_area_inverse_round_trips_with_revision_guard() {
        let are = root_with_area(1, 1, &[1]);
        let mut document = AreaDocument::from_are_root(are, AreaSourceEncoding::Binary)
            .unwrap_or_else(|error| panic!("document: {error}"));
        let result = document
            .apply_edit_native("areaSetTileExact", &json!({"index": 0, "tileId": 8}))
            .unwrap_or_else(|error| panic!("edit: {error}"));
        let undo = document
            .apply_inverse(&result)
            .unwrap_or_else(|error| panic!("undo: {error}"));
        let tiles = list_ref(&document.are.root, "Tile_List").unwrap_or(&[]);
        assert_eq!(
            tiles
                .first()
                .and_then(|tile| integer_value(tile, "Tile_ID")),
            Some(1)
        );
        document
            .apply_redo(&undo)
            .unwrap_or_else(|error| panic!("redo: {error}"));
        let tiles = list_ref(&document.are.root, "Tile_List").unwrap_or(&[]);
        assert_eq!(
            tiles
                .first()
                .and_then(|tile| integer_value(tile, "Tile_ID")),
            Some(8)
        );

        let mut changed = document.clone();
        let changed_result = changed
            .apply_edit_native("areaSetTileExact", &json!({"index": 0, "tileId": 9}))
            .unwrap_or_else(|error| panic!("second edit: {error}"));
        assert!(document.apply_inverse(&changed_result).is_err());
    }

    #[test]
    fn gic_alignment_follows_object_crud_and_preserves_comments() {
        let are = root_with_area(1, 1, &[1]);
        let git = root_with_objects();
        let mut gic = minimal_gic_root();
        let mut comment = GffStruct::new(0);
        comment
            .put_value("Comment", GffValue::CExoString("original".to_string()))
            .unwrap_or_else(|error| panic!("comment: {error}"));
        gic.root
            .get_field_mut("Creature List")
            .and_then(|field| match field.value_mut() {
                GffValue::List(values) => {
                    values.push(comment);
                    Some(())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("gic list"));
        let mut document = AreaDocument::from_roots(
            are,
            Some(git),
            Some(gic),
            AreaSourceEncoding::Binary,
            AreaSourceEncoding::Binary,
            AreaSourceEncoding::Binary,
        )
        .unwrap_or_else(|error| panic!("document: {error}"));
        document
            .apply_edit(
                "areaAddObject",
                &json!({"category": "creatures", "index": 0, "comment": "new"}),
            )
            .unwrap_or_else(|error| panic!("add: {error}"));
        assert_eq!(
            document.gic_comment(GitCategory::Creature, 0).as_deref(),
            Some("new")
        );
        assert_eq!(
            document.gic_comment(GitCategory::Creature, 1).as_deref(),
            Some("original")
        );
        document
            .apply_edit(
                "areaRemoveObject",
                &json!({"category": "creatures", "index": 0}),
            )
            .unwrap_or_else(|error| panic!("remove: {error}"));
        assert_eq!(
            document.gic_comment(GitCategory::Creature, 0).as_deref(),
            Some("original")
        );
    }

    #[test]
    fn resize_requires_crop_confirmation_and_uses_fill() {
        let are = root_with_area(1, 1, &[4]);
        let mut document = AreaDocument::from_are_root(are, AreaSourceEncoding::Binary)
            .unwrap_or_else(|error| panic!("document: {error}"));
        assert!(
            document
                .apply_edit("areaResizeGrid", &json!({"width": 0, "height": 1}))
                .is_err()
        );
        document
            .apply_edit(
                "areaResizeGrid",
                &json!({"width": 2, "height": 1, "fillTile": 8}),
            )
            .unwrap_or_else(|error| panic!("resize: {error}"));
        let tiles = list_ref(&document.are.root, "Tile_List").unwrap_or(&[]);
        assert_eq!(tiles.len(), 2);
        assert_eq!(
            tiles
                .first()
                .and_then(|tile| integer_value(tile, "Tile_ID")),
            Some(4)
        );
        assert_eq!(
            tiles.get(1).and_then(|tile| integer_value(tile, "Tile_ID")),
            Some(8)
        );
    }

    #[test]
    fn polygon_edit_preserves_unknown_point_fields_and_diagnoses_degenerate() {
        let are = root_with_area(1, 1, &[1]);
        let mut git = minimal_git_root();
        let mut trigger = default_object_struct(GitCategory::Trigger);
        let mut point = GffStruct::new(0);
        point
            .put_value("X", GffValue::Float(0.0))
            .unwrap_or_else(|error| panic!("x: {error}"));
        point
            .put_value("Y", GffValue::Float(0.0))
            .unwrap_or_else(|error| panic!("y: {error}"));
        point
            .put_value("Custom", GffValue::Int(12))
            .unwrap_or_else(|error| panic!("custom: {error}"));
        trigger
            .put_value("Geometry", GffValue::List(vec![point]))
            .unwrap_or_else(|error| panic!("geometry: {error}"));
        git.root
            .get_field_mut("TriggerList")
            .and_then(|field| match field.value_mut() {
                GffValue::List(values) => {
                    values.push(trigger);
                    Some(())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("trigger list"));
        let mut document = AreaDocument::from_roots(
            are,
            Some(git),
            None,
            AreaSourceEncoding::Binary,
            AreaSourceEncoding::Binary,
            AreaSourceEncoding::Binary,
        )
        .unwrap_or_else(|error| panic!("document: {error}"));
        document
            .apply_edit(
                "areaSetPolygon",
                &json!({"category": "triggers", "index": 0, "points": [{"x": 3.0, "y": 4.0}]}),
            )
            .unwrap_or_else(|error| panic!("polygon: {error}"));
        let trigger = document
            .git
            .as_ref()
            .and_then(|root| list_ref(&root.root, "TriggerList"))
            .and_then(|list| list.first())
            .unwrap_or_else(|| panic!("trigger"));
        let point = geometry_ref(trigger)
            .and_then(|points| points.first())
            .unwrap_or_else(|| panic!("point"));
        assert_eq!(numeric_field(point, "X"), Some(3.0));
        assert_eq!(integer_value(point, "Custom"), Some(12));
        assert!(
            document
                .diagnostics()
                .iter()
                .any(|diagnostic| diagnostic.code == "area.degeneratePolygon")
        );
    }

    #[test]
    fn source_aware_companion_noop_save_retains_exact_json_bytes() {
        let are_root = root_with_area(1, 1, &[7]);
        let git_root = minimal_git_root();
        let are_canonical =
            gff_root_to_json_bytes(&are_root).unwrap_or_else(|error| panic!("ARE JSON: {error}"));
        let git_canonical =
            gff_root_to_json_bytes(&git_root).unwrap_or_else(|error| panic!("GIT JSON: {error}"));
        let are_bytes = (*b" \n")
            .into_iter()
            .chain(are_canonical)
            .collect::<Vec<_>>();
        let git_bytes = (*b"\t")
            .into_iter()
            .chain(git_canonical)
            .collect::<Vec<_>>();
        let document = AreaDocument::from_companion_bytes(
            &are_bytes,
            Some(&git_bytes),
            None,
            AreaSourceEncoding::Json,
            AreaSourceEncoding::Json,
            AreaSourceEncoding::Binary,
            NwnTextContext::default(),
        )
        .unwrap_or_else(|error| panic!("area document: {error}"));
        assert_eq!(
            document
                .serialize_companion(AreaCompanion::Are, NwnTextContext::default())
                .unwrap_or_else(|error| panic!("ARE save: {error}")),
            are_bytes
        );
        assert_eq!(
            document
                .serialize_companion(AreaCompanion::Git, NwnTextContext::default())
                .unwrap_or_else(|error| panic!("GIT save: {error}")),
            git_bytes
        );
    }

    #[test]
    fn source_aware_companion_noop_save_retains_exact_binary_bytes() {
        let are_root = root_with_area(1, 1, &[11]);
        let git_root = minimal_git_root();
        let mut are_cursor = Cursor::new(Vec::new());
        write_gff_root(&mut are_cursor, &are_root, NwnTextContext::default())
            .unwrap_or_else(|error| panic!("ARE binary: {error}"));
        let mut git_cursor = Cursor::new(Vec::new());
        write_gff_root(&mut git_cursor, &git_root, NwnTextContext::default())
            .unwrap_or_else(|error| panic!("GIT binary: {error}"));
        let are_bytes = are_cursor.into_inner();
        let git_bytes = git_cursor.into_inner();
        let document = AreaDocument::from_companion_bytes(
            &are_bytes,
            Some(&git_bytes),
            None,
            AreaSourceEncoding::Binary,
            AreaSourceEncoding::Binary,
            AreaSourceEncoding::Binary,
            NwnTextContext::default(),
        )
        .unwrap_or_else(|error| panic!("area document: {error}"));
        assert_eq!(
            document
                .serialize_companion(AreaCompanion::Are, NwnTextContext::default())
                .unwrap_or_else(|error| panic!("ARE save: {error}")),
            are_bytes
        );
        assert_eq!(
            document
                .serialize_companion(AreaCompanion::Git, NwnTextContext::default())
                .unwrap_or_else(|error| panic!("GIT save: {error}")),
            git_bytes
        );
    }

    #[test]
    fn native_area_constructor_owns_grid_and_companion_defaults() {
        let roots = construct_area_roots(AreaConstructorRequest {
            res_ref:        "new_area".to_string(),
            tileset:        "tno01".to_string(),
            width:          3,
            height:         2,
            fill_tile:      17,
            localized_name: Some(GffCExoLocString {
                str_ref: u32::MAX,
                entries: vec![(0, "New Area".to_string())],
            }),
        })
        .expect("native area roots");

        assert_eq!(roots.are.file_type, ARE_FILE_TYPE);
        assert_eq!(
            roots.git.as_ref().map(|root| root.file_type.as_str()),
            Some(GIT_FILE_TYPE)
        );
        assert_eq!(
            roots.gic.as_ref().map(|root| root.file_type.as_str()),
            Some(GIC_FILE_TYPE)
        );
        let tiles = roots
            .are
            .root
            .get_field("Tile_List")
            .and_then(|field| match field.value() {
                GffValue::List(entries) => Some(entries),
                _ => None,
            })
            .expect("tile list");
        assert_eq!(tiles.len(), 6);
        assert!(tiles.iter().all(|tile| matches!(
            tile.get_field("Tile_ID").map(|field| field.value()),
            Some(GffValue::Int(17))
        )));
        assert!(roots.git.as_ref().is_some_and(|root| {
            GitCategory::ALL
                .iter()
                .all(|category| root.root.get_field(category.list_label()).is_some())
        }));
    }

    #[cfg(feature = "set")]
    #[test]
    fn set_tile_selection_is_deterministic() {
        let mut set = SetFile::default();
        let mut first = SetTile {
            id: 1,
            ..SetTile::default()
        };
        first.top_left.terrain = Some("grass".to_string());
        first.top_right.terrain = Some("grass".to_string());
        set.tiles.insert(1, first);
        let mut second = SetTile {
            id: 2,
            ..SetTile::default()
        };
        second.top_left.terrain = Some("grass".to_string());
        set.tiles.insert(2, second);
        let request = SetTileRequest {
            terrain: Some("grass".to_string()),
            ..SetTileRequest::default()
        };
        let choice = select_set_tile(&set, &request).unwrap_or_else(|| panic!("choice"));
        assert_eq!(choice.tile_id, 1);
        assert_eq!(choice.orientation, 0);
    }

    #[cfg(feature = "set")]
    #[test]
    fn semantic_terrain_action_uses_resolved_set_text() {
        let mut document =
            AreaDocument::from_are_root(root_with_area(1, 1, &[7]), AreaSourceEncoding::Binary)
                .unwrap_or_else(|error| panic!("document: {error}"));
        let set_text = r#"
            [GENERAL]
            Name=TST01
            Type=SET
            Version=V1.0
            Interior=0
            [TERRAIN TYPES]
            Count=1
            [TERRAIN0]
            Name=Grass
            StrRef=42
            [TILES]
            Count=1
            [TILE0]
            Model=tst01_a01_01
            WalkMesh=msb01
            TopLeft=Grass
            TopLeftHeight=0
            TopRight=Grass
            TopRightHeight=0
            BottomLeft=Grass
            BottomLeftHeight=0
            BottomRight=Grass
            BottomRightHeight=0
            PathNode=A
            Orientation=0
        "#;
        document
            .apply_edit(
                "areaPaintTerrain",
                &json!({"index": 0, "terrain": "Grass", "setText": set_text}),
            )
            .unwrap_or_else(|error| panic!("terrain edit: {error}"));
        let tiles = list_ref(&document.are.root, "Tile_List").unwrap_or(&[]);
        assert_eq!(
            tiles
                .first()
                .and_then(|tile| integer_value(tile, "Tile_ID")),
            Some(0)
        );
    }
}
