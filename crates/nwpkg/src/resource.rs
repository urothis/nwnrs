//! Identifies resources in binary files, JSON files and archives. A name ending
//! in `.<type>.json` identifies a resource of that type, so both forms share a
//! resource ID.

use std::{
    collections::BTreeMap,
    fmt, fs,
    path::{Path, PathBuf},
};

use nwtypes::resman::{ResType, lookup_res_type};
use serde::{Deserialize, Serialize};

use crate::{PackageSourceCategory, source_category_for_extension};

/// The source encoding selected by a compound resource suffix.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Ord, PartialOrd, Serialize, Deserialize,
)]
pub enum ResourceEncoding {
    /// Native binary resource encoding.
    #[default]
    Binary,
    /// Canonical JSON counterpart encoding.
    Json,
}

impl ResourceEncoding {
    /// Returns the optional compound suffix component.
    #[must_use]
    pub const fn suffix(self) -> Option<&'static str> {
        match self {
            Self::Binary => None,
            Self::Json => Some("json"),
        }
    }

    /// Returns the stable serialized encoding name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Binary => "binary",
            Self::Json => "json",
        }
    }
}

impl fmt::Display for ResourceEncoding {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// The semantic resource family used by package and editor routing.
///
/// The enum includes the known NWN resource extensions even when a given
/// extension is not itself a package project kind. Unknown extensions remain
/// represented by [`Self::Other`] so discovery can report them without throwing
/// away a valid resource identity.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
#[non_exhaustive]
pub enum ResourceKind {
    /// Area layout.
    Are,
    /// Player character.
    Bic,
    /// Creature blueprint.
    Utc,
    /// Door blueprint.
    Utd,
    /// Encounter blueprint.
    Ute,
    /// Item blueprint.
    Uti,
    /// Merchant blueprint.
    Utm,
    /// Placeable blueprint.
    Utp,
    /// Sound blueprint.
    Uts,
    /// Trigger blueprint.
    Utt,
    /// Waypoint blueprint.
    Utw,
    /// Area instance data.
    Git,
    /// Area comment alignment data.
    Gic,
    /// Module properties.
    Ifo,
    /// Journal data.
    Jrl,
    /// JSON UI.
    Jui,
    /// Conversation.
    Dlg,
    /// Faction data.
    Fac,
    /// Generic GFF.
    Gff,
    /// Palette tree.
    Itp,
    /// GUI definition.
    Gui,
    /// Plot manager.
    Ptm,
    /// Plot template.
    Ptt,
    /// Tileset definition.
    Set,
    /// Two-dimensional array.
    TwoDa,
    /// Talk table.
    Tlk,
    /// NWScript source.
    Nss,
    /// NWScript bytecode.
    Ncs,
    /// Model.
    Mdl,
    /// DirectDraw texture.
    Dds,
    /// Targa texture.
    Tga,
    /// Palette texture.
    Plt,
    /// Sound-set table.
    Ssf,
    /// Encapsulated resource archive.
    Erf,
    /// Module archive.
    Mod,
    /// Campaign module archive.
    Nwm,
    /// Hak archive.
    Hak,
    /// KEY resource index.
    Key,
    /// Unknown but syntactically valid extension.
    Other(String),
}

impl ResourceKind {
    /// Resolves a case-insensitive extension to a known resource family.
    #[must_use]
    pub fn from_extension(extension: &str) -> Self {
        match extension
            .trim_start_matches('.')
            .to_ascii_lowercase()
            .as_str()
        {
            "are" => Self::Are,
            "bic" => Self::Bic,
            "utc" => Self::Utc,
            "utd" => Self::Utd,
            "ute" => Self::Ute,
            "uti" => Self::Uti,
            "utm" => Self::Utm,
            "utp" => Self::Utp,
            "uts" => Self::Uts,
            "utt" => Self::Utt,
            "utw" => Self::Utw,
            "git" => Self::Git,
            "gic" => Self::Gic,
            "ifo" => Self::Ifo,
            "jrl" => Self::Jrl,
            "jui" => Self::Jui,
            "dlg" => Self::Dlg,
            "fac" => Self::Fac,
            "gff" => Self::Gff,
            "itp" => Self::Itp,
            "gui" => Self::Gui,
            "ptm" => Self::Ptm,
            "ptt" => Self::Ptt,
            "set" => Self::Set,
            "2da" => Self::TwoDa,
            "tlk" => Self::Tlk,
            "nss" => Self::Nss,
            "ncs" => Self::Ncs,
            "mdl" => Self::Mdl,
            "dds" => Self::Dds,
            "tga" => Self::Tga,
            "plt" => Self::Plt,
            "ssf" => Self::Ssf,
            "erf" => Self::Erf,
            "mod" => Self::Mod,
            "nwm" => Self::Nwm,
            "hak" => Self::Hak,
            "key" => Self::Key,
            other => Self::Other(other.to_string()),
        }
    }

    /// Returns the canonical lowercase extension.
    #[must_use]
    pub fn extension(&self) -> &str {
        match self {
            Self::Are => "are",
            Self::Bic => "bic",
            Self::Utc => "utc",
            Self::Utd => "utd",
            Self::Ute => "ute",
            Self::Uti => "uti",
            Self::Utm => "utm",
            Self::Utp => "utp",
            Self::Uts => "uts",
            Self::Utt => "utt",
            Self::Utw => "utw",
            Self::Git => "git",
            Self::Gic => "gic",
            Self::Ifo => "ifo",
            Self::Jrl => "jrl",
            Self::Jui => "jui",
            Self::Dlg => "dlg",
            Self::Fac => "fac",
            Self::Gff => "gff",
            Self::Itp => "itp",
            Self::Gui => "gui",
            Self::Ptm => "ptm",
            Self::Ptt => "ptt",
            Self::Set => "set",
            Self::TwoDa => "2da",
            Self::Tlk => "tlk",
            Self::Nss => "nss",
            Self::Ncs => "ncs",
            Self::Mdl => "mdl",
            Self::Dds => "dds",
            Self::Tga => "tga",
            Self::Plt => "plt",
            Self::Ssf => "ssf",
            Self::Erf => "erf",
            Self::Mod => "mod",
            Self::Nwm => "nwm",
            Self::Hak => "hak",
            Self::Key => "key",
            Self::Other(extension) => extension,
        }
    }

    /// Returns the numeric NWN resource type when the extension is registered.
    #[must_use]
    pub fn res_type(&self) -> Option<ResType> {
        lookup_res_type(self.extension())
    }

    /// Checks whether this family is a GFF-family resource.
    #[must_use]
    pub const fn is_gff_family(&self) -> bool {
        matches!(
            self,
            Self::Are
                | Self::Bic
                | Self::Utc
                | Self::Utd
                | Self::Ute
                | Self::Uti
                | Self::Utm
                | Self::Utp
                | Self::Uts
                | Self::Utt
                | Self::Utw
                | Self::Git
                | Self::Gic
                | Self::Ifo
                | Self::Jrl
                | Self::Dlg
                | Self::Fac
                | Self::Gff
                | Self::Itp
                | Self::Gui
                | Self::Ptm
                | Self::Ptt
        )
    }

    /// Checks whether this is one of the ARE composite companions.
    #[must_use]
    pub fn area_companion(&self) -> Option<AreaCompanionKind> {
        match self {
            Self::Are => Some(AreaCompanionKind::Are),
            Self::Git => Some(AreaCompanionKind::Git),
            Self::Gic => Some(AreaCompanionKind::Gic),
            _ => None,
        }
    }
}

impl fmt::Display for ResourceKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.extension())
    }
}

/// A resource's base extension and binary/JSON compound encoding.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
pub struct CompoundResourceSuffix {
    /// Resource extension without a leading dot.
    pub extension: String,
    /// Binary or JSON encoding.
    pub encoding:  ResourceEncoding,
}

impl CompoundResourceSuffix {
    /// Classifies the resource suffix of a filename without requiring its
    /// stem to be a valid engine ResRef.
    ///
    /// Editors use this path when opening an unusual authored filename so
    /// they can diagnose the invalid ResRef without losing the ability to
    /// inspect or save the resource. Creation and package matching continue
    /// to use [`ResourceIdentity::from_filename`], which enforces ResRef
    /// validity.
    pub fn from_filename(filename: impl AsRef<Path>) -> Result<Self, ResourceIdentityError> {
        let filename = filename.as_ref();
        let name = filename
            .file_name()
            .and_then(|value| value.to_str())
            .ok_or_else(|| {
                ResourceIdentityError::InvalidFilename(filename.display().to_string())
            })?;
        let (resource_name, encoding) = name
            .rsplit_once('.')
            .filter(|(_, extension)| extension.eq_ignore_ascii_case("json"))
            .map_or((name, ResourceEncoding::Binary), |(stem, _)| {
                (stem, ResourceEncoding::Json)
            });
        let (_, extension) = resource_name.rsplit_once('.').ok_or_else(|| {
            ResourceIdentityError::InvalidFilename(filename.display().to_string())
        })?;
        let kind = ResourceKind::from_extension(extension);
        if matches!(kind, ResourceKind::Other(_)) {
            return Err(ResourceIdentityError::UnsupportedExtension(
                extension.to_string(),
            ));
        }
        Ok(Self {
            extension: kind.extension().to_string(),
            encoding,
        })
    }

    /// Returns the semantic family represented by this suffix.
    #[must_use]
    pub fn kind(&self) -> ResourceKind {
        ResourceKind::from_extension(&self.extension)
    }
}

/// Stable identity independent of a physical source layer.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
pub struct ResourceIdentity {
    /// Authored resource name, retaining its original case.
    pub res_ref:  String,
    /// Semantic resource family.
    pub kind:     ResourceKind,
    /// Numeric resource type where registered.
    pub res_type: Option<ResType>,
    /// Binary or JSON source encoding.
    pub encoding: ResourceEncoding,
}

impl ResourceIdentity {
    /// Parses a filename such as `foo.utc` or `foo.utc.json`.
    pub fn from_filename(filename: impl AsRef<Path>) -> Result<Self, ResourceIdentityError> {
        let filename = filename.as_ref();
        let name = filename
            .file_name()
            .and_then(|value| value.to_str())
            .ok_or_else(|| {
                ResourceIdentityError::InvalidFilename(filename.display().to_string())
            })?;
        let suffix = CompoundResourceSuffix::from_filename(filename)?;
        let resource_name = if suffix.encoding == ResourceEncoding::Json {
            name.rsplit_once('.').map(|(stem, _)| stem).unwrap_or(name)
        } else {
            name
        };
        let (res_ref, extension) = resource_name.rsplit_once('.').ok_or_else(|| {
            ResourceIdentityError::InvalidFilename(filename.display().to_string())
        })?;
        if res_ref.is_empty() || res_ref.len() > 16 || !is_valid_resref(res_ref) {
            return Err(ResourceIdentityError::InvalidResRef(res_ref.to_string()));
        }
        let kind = suffix.kind();
        debug_assert!(extension.eq_ignore_ascii_case(kind.extension()));
        Ok(Self {
            res_ref: res_ref.to_string(),
            res_type: kind.res_type(),
            kind,
            encoding: suffix.encoding,
        })
    }

    /// Parses a path's final filename into a resource identity.
    pub fn from_path(path: impl AsRef<Path>) -> Result<Self, ResourceIdentityError> {
        Self::from_filename(path)
    }

    /// Returns the normalized identity name used for case-insensitive matching.
    #[must_use]
    pub fn normalized_res_ref(&self) -> String {
        self.res_ref.to_ascii_lowercase()
    }

    /// Returns the canonical compound extension (for example `utc.json`).
    #[must_use]
    pub fn compound_extension(&self) -> String {
        match self.encoding.suffix() {
            Some(suffix) => format!("{}.{}", self.kind.extension(), suffix),
            None => self.kind.extension().to_string(),
        }
    }

    /// Returns a canonical filename using the authored resource-name spelling.
    #[must_use]
    pub fn filename(&self) -> String {
        format!("{}.{}", self.res_ref, self.compound_extension())
    }

    /// Returns the compact suffix descriptor.
    #[must_use]
    pub fn suffix(&self) -> CompoundResourceSuffix {
        CompoundResourceSuffix {
            extension: self.kind.extension().to_string(),
            encoding:  self.encoding,
        }
    }
}

impl fmt::Display for ResourceIdentity {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.filename())
    }
}

/// Failure to parse a physical resource filename.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResourceIdentityError {
    /// The filename has no valid `resref.extension` shape.
    InvalidFilename(String),
    /// The resource-name component violates NWN ResRef rules.
    InvalidResRef(String),
    /// The extension is not registered in the native resource registry.
    UnsupportedExtension(String),
}

impl fmt::Display for ResourceIdentityError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidFilename(value) => write!(formatter, "invalid resource filename: {value}"),
            Self::InvalidResRef(value) => write!(formatter, "invalid resource resref: {value}"),
            Self::UnsupportedExtension(value) => {
                write!(formatter, "unsupported resource extension: {value}")
            }
        }
    }
}

impl std::error::Error for ResourceIdentityError {}

fn is_valid_resref(value: &str) -> bool {
    value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

/// The three resource families that make up a loose area bundle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
pub enum AreaCompanionKind {
    /// The authoritative area layout resource.
    Are,
    /// Area instance placement data.
    Git,
    /// Optional area comment alignment data.
    Gic,
}

impl AreaCompanionKind {
    /// Returns the corresponding resource family.
    #[must_use]
    pub const fn resource_kind(self) -> ResourceKind {
        match self {
            Self::Are => ResourceKind::Are,
            Self::Git => ResourceKind::Git,
            Self::Gic => ResourceKind::Gic,
        }
    }
}

/// Metadata for one resource exposed by an archive editor.
///
/// The package layer does not own archive bytes or ERF write transactions. It
/// does own the filename semantics used to classify those entries, so archive
/// adapters can ask the same native resource service used by loose packages
/// for grouping and composite-area discovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveResourceDescriptor {
    /// Position in the owning archive's ordered entry list.
    pub index:    usize,
    /// Authored archive entry name.
    pub resource: String,
    /// Numeric NWN resource type, when supplied by the archive reader.
    pub type_id:  u16,
}

/// Native module IFO candidate discovered in an archive entry list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleIfoCandidate {
    /// Position in the archive entry list.
    pub index:    usize,
    /// Authored archive entry name.
    pub resource: String,
    /// Encoding implied by the entry's compound suffix.
    pub encoding: ResourceEncoding,
}

/// An ARE/GIT/GIC group discovered in an archive.
///
/// Unlike [`AreaBundle`], this representation intentionally retains archive
/// indexes and does not select a binary/JSON winner. The editor may present the
/// first candidate for preview while still reporting ambiguity to the caller,
/// or let a user choose the exact entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveAreaBundle {
    /// Case-insensitive ResRef grouping key represented by its first entry.
    pub res_ref: String,
    /// ARE candidates, in archive order.
    pub are:     Vec<ArchiveResourceDescriptor>,
    /// GIT candidates, in archive order.
    pub git:     Vec<ArchiveResourceDescriptor>,
    /// GIC candidates, in archive order.
    pub gic:     Vec<ArchiveResourceDescriptor>,
}

impl ArchiveAreaBundle {
    /// Returns candidates for one area companion kind.
    #[must_use]
    pub fn candidates(&self, kind: AreaCompanionKind) -> &[ArchiveResourceDescriptor] {
        match kind {
            AreaCompanionKind::Are => &self.are,
            AreaCompanionKind::Git => &self.git,
            AreaCompanionKind::Gic => &self.gic,
        }
    }

    /// Returns the first authored resource name for a companion, if present.
    #[must_use]
    pub fn first_resource(&self, kind: AreaCompanionKind) -> Option<&str> {
        self.candidates(kind)
            .first()
            .map(|candidate| candidate.resource.as_str())
    }
}

/// Checks whether an authored resource is one of the canonical module IFO
/// entries.
#[must_use]
pub fn is_module_ifo_resource(resource: &str) -> bool {
    let name = std::path::Path::new(resource)
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or(resource);
    matches!(
        name.to_ascii_lowercase().as_str(),
        "module.ifo" | "module.ifo.json"
    )
}

/// Returns the source encoding implied by a module IFO entry name.
#[must_use]
pub fn module_ifo_encoding(resource: &str) -> Option<ResourceEncoding> {
    if !is_module_ifo_resource(resource) {
        return None;
    }
    let json = resource
        .rsplit_once('.')
        .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("json"));
    Some(if json {
        ResourceEncoding::Json
    } else {
        ResourceEncoding::Binary
    })
}

/// Returns the canonical archive entry name for a module IFO encoding.
#[must_use]
pub const fn module_ifo_resource_name(encoding: ResourceEncoding) -> &'static str {
    match encoding {
        ResourceEncoding::Binary => "module.ifo",
        ResourceEncoding::Json => "module.ifo.json",
    }
}

/// Groups an archive's area companions by case-insensitive ResRef.
///
/// Archive entries are kept in their original order and duplicate candidates
/// remain visible. No source-layer or encoding winner is selected here.
#[must_use]
pub fn discover_archive_area_bundles(
    entries: &[ArchiveResourceDescriptor],
) -> Vec<ArchiveAreaBundle> {
    let mut groups = BTreeMap::<String, ArchiveAreaBundle>::new();
    for entry in entries {
        let Some((res_ref, kind)) = archive_area_identity(&entry.resource) else {
            continue;
        };
        let group = groups
            .entry(res_ref.to_ascii_lowercase())
            .or_insert_with(|| ArchiveAreaBundle {
                res_ref: res_ref.clone(),
                are:     Vec::new(),
                git:     Vec::new(),
                gic:     Vec::new(),
            });
        match kind {
            AreaCompanionKind::Are => group.are.push(entry.clone()),
            AreaCompanionKind::Git => group.git.push(entry.clone()),
            AreaCompanionKind::Gic => group.gic.push(entry.clone()),
        }
    }
    groups.into_values().collect()
}

/// Discovers all canonical module IFO candidates in an archive entry list.
#[must_use]
pub fn discover_module_ifo_candidates(
    entries: &[ArchiveResourceDescriptor],
) -> Vec<ModuleIfoCandidate> {
    entries
        .iter()
        .filter_map(|entry| {
            module_ifo_encoding(&entry.resource).map(|encoding| ModuleIfoCandidate {
                index: entry.index,
                resource: entry.resource.clone(),
                encoding,
            })
        })
        .collect()
}

/// Returns the archive group label for a resource extension. Package source
/// inspection uses the same labels.
#[must_use]
pub fn resource_group_for_extension(extension: &str) -> &'static str {
    let extension = extension.trim_start_matches('.').to_ascii_lowercase();
    if matches!(
        extension.as_str(),
        "are" | "git" | "gic" | "wok" | "dwk" | "pwk"
    ) {
        return "Areas";
    }
    if extension == "ssf" {
        return "UI";
    }
    match source_category_for_extension(&extension) {
        PackageSourceCategory::Dialogs => "Dialogs",
        PackageSourceCategory::Scripts | PackageSourceCategory::Code => "Scripts",
        PackageSourceCategory::Blueprints => "Blueprints",
        PackageSourceCategory::Journals | PackageSourceCategory::Plots => "Journals/Factions",
        PackageSourceCategory::Ui => "UI",
        PackageSourceCategory::Tilesets => "Tilesets",
        PackageSourceCategory::Module
        | PackageSourceCategory::Characters
        | PackageSourceCategory::Other => "Other Resources",
    }
}

/// Maps a complete authored resource filename to the stable archive-dashboard
/// group label, including compound `*.type.json` names.
#[must_use]
pub fn resource_group_for_filename(resource: &str) -> &'static str {
    let name = std::path::Path::new(resource)
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or(resource);
    let (name, _) = name
        .rsplit_once('.')
        .filter(|(_, extension)| extension.eq_ignore_ascii_case("json"))
        .map_or((name, ResourceEncoding::Binary), |(name, _)| {
            (name, ResourceEncoding::Json)
        });
    let extension = name
        .rsplit_once('.')
        .map_or(name, |(_, extension)| extension);
    resource_group_for_extension(extension)
}

fn archive_area_identity(resource: &str) -> Option<(String, AreaCompanionKind)> {
    let name = std::path::Path::new(resource)
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or(resource);
    let (name, _) = name
        .rsplit_once('.')
        .filter(|(_, extension)| extension.eq_ignore_ascii_case("json"))
        .map_or((name, ResourceEncoding::Binary), |(name, _)| {
            (name, ResourceEncoding::Json)
        });
    let (res_ref, extension) = name.rsplit_once('.')?;
    let kind = match extension.to_ascii_lowercase().as_str() {
        "are" => AreaCompanionKind::Are,
        "git" => AreaCompanionKind::Git,
        "gic" => AreaCompanionKind::Gic,
        _ => return None,
    };
    (!res_ref.is_empty()).then(|| (res_ref.to_string(), kind))
}

/// Source-layer metadata attached to a resource candidate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceProvenance {
    /// Precedence layer from which the resource was selected.
    pub layer:     ResourceLayer,
    /// Owning package or source layer.
    pub owner:     ResourceOwner,
    /// Physical origin of the resource.
    pub origin:    ResourceOrigin,
    /// Optional enclosing archive/container path.
    pub container: Option<PathBuf>,
    /// Whether ordinary edits may write the origin.
    pub writable:  bool,
}

/// Resource precedence layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
pub enum ResourceLayer {
    /// Current workspace source.
    Workspace,
    /// User override directory.
    UserOverride,
    /// Owning package source.
    Package,
    /// Include/dependency package.
    Dependency,
    /// Installed game data.
    Installation,
    /// Archive-provided resource.
    Archive,
    /// Unknown or externally supplied layer.
    Unknown,
}

/// Owning resource scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResourceOwner {
    /// A workspace-owned file.
    Workspace(PathBuf),
    /// A named package root.
    Package(PathBuf),
    /// A user override root that shadows package/install resources.
    UserOverride(PathBuf),
    /// A dependency package root.
    Dependency(PathBuf),
    /// An archive session or physical archive path.
    Archive(PathBuf),
    /// A game installation root.
    Installation(PathBuf),
    /// Ownership has not been resolved.
    Unknown,
}

/// Physical origin of a resolved resource.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResourceOrigin {
    /// A loose resource file.
    File(PathBuf),
    /// An archive entry, retaining the archive and exact entry name.
    ArchiveEntry {
        /// Owning archive path.
        archive: PathBuf,
        /// Exact archive entry name.
        entry:   String,
    },
}

/// Physical candidate participating in discovery or resource search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceCandidate {
    /// Physical candidate path.
    pub path:       PathBuf,
    /// Parsed identity including compound encoding.
    pub identity:   ResourceIdentity,
    /// Optional package-layer provenance.
    pub provenance: Option<ResourceProvenance>,
}

/// Structured package/resource diagnostic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageDiagnostic {
    /// Stable diagnostic code.
    pub code:     PackageDiagnosticCode,
    /// Severity used by editor consumers.
    pub severity: PackageDiagnosticSeverity,
    /// Human-readable explanation.
    pub message:  String,
    /// Physical paths involved in the diagnostic.
    pub paths:    Vec<PathBuf>,
}

/// Diagnostic categories emitted by package discovery.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub enum PackageDiagnosticCode {
    /// The authoritative ARE companion is absent.
    MissingArea,
    /// A GIT or GIC companion is absent.
    MissingCompanion(AreaCompanionKind),
    /// More than one candidate exists for one companion kind.
    AmbiguousCompanion(AreaCompanionKind),
    /// Same ResRef exists in multiple directories and is not paired.
    CrossDirectoryMatch,
    /// A candidate filename could not be parsed.
    InvalidResourceName,
    /// A candidate has an unsupported extension.
    UnsupportedResourceExtension,
    /// A package creation target collides with an existing file.
    CreationCollision,
    /// A target is not writable under its resolved ownership.
    ReadOnlyResource,
    /// Generic package validation diagnostic.
    Validation,
}

/// Severity of a package diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PackageDiagnosticSeverity {
    /// Informational state.
    Info,
    /// Recoverable inconsistency.
    Warning,
    /// Operation-blocking inconsistency.
    Error,
}

/// Selection state for one area companion kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AreaCompanionSelection {
    /// No candidate exists.
    Missing,
    /// Exactly one candidate exists.
    Present(ResourceCandidate),
    /// Multiple candidates require explicit user selection.
    Ambiguous(Vec<ResourceCandidate>),
}

/// A stable loose ARE/GIT/GIC bundle grouped by source directory and ResRef.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AreaBundle {
    /// Stable document-local/package-local identity.
    pub stable_id:        String,
    /// Canonical source directory containing the candidates.
    pub source_directory: PathBuf,
    /// Authored ResRef spelling from the deterministic group representative.
    pub res_ref:          String,
    /// Candidates grouped by semantic companion kind.
    pub companions:       BTreeMap<AreaCompanionKind, Vec<ResourceCandidate>>,
    /// Diagnostics that apply to this bundle.
    pub diagnostics:      Vec<PackageDiagnostic>,
}

impl AreaBundle {
    /// Returns candidates for `kind` without choosing a binary/JSON winner.
    #[must_use]
    pub fn candidates(&self, kind: AreaCompanionKind) -> &[ResourceCandidate] {
        self.companions.get(&kind).map_or(&[], Vec::as_slice)
    }

    /// Returns the explicit selection state for one companion.
    #[must_use]
    pub fn selection(&self, kind: AreaCompanionKind) -> AreaCompanionSelection {
        match self.candidates(kind) {
            [] => AreaCompanionSelection::Missing,
            [candidate] => AreaCompanionSelection::Present(candidate.clone()),
            candidates => AreaCompanionSelection::Ambiguous(candidates.to_vec()),
        }
    }

    /// Returns true only when exactly one ARE candidate exists.
    #[must_use]
    pub fn can_open_workbench(&self) -> bool {
        self.candidates(AreaCompanionKind::Are).len() == 1
    }

    /// Returns true when GIT or GIC is absent.
    #[must_use]
    pub fn is_partial(&self) -> bool {
        self.candidates(AreaCompanionKind::Git).is_empty()
            || self.candidates(AreaCompanionKind::Gic).is_empty()
    }
}

/// Result of deterministic loose-area discovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AreaDiscovery {
    /// All grouped area bundles in stable order.
    pub bundles:     Vec<AreaBundle>,
    /// Discovery-wide diagnostics, including cross-directory matches.
    pub diagnostics: Vec<PackageDiagnostic>,
}

/// Discovers loose ARE/GIT/GIC bundles under `root`.
///
/// Bundles are grouped by the exact source directory (case-insensitive for the
/// stable identity) plus case-insensitive ResRef. Consequently resources with
/// the same ResRef in different directories are never combined. Both a binary
/// and a JSON candidate are retained and reported as ambiguous.
pub fn discover_area_bundles(root: impl AsRef<Path>) -> Result<AreaDiscovery, crate::NwpkgError> {
    let root = root.as_ref();
    let root = fs::canonicalize(root).map_err(|error| {
        crate::NwpkgError::at(
            crate::NwpkgErrorKind::Io,
            root,
            format!("failed to resolve area discovery root: {error}"),
        )
    })?;
    if !root.is_dir() {
        return Err(crate::NwpkgError::at(
            crate::NwpkgErrorKind::Validation,
            &root,
            "area discovery root is not a directory",
        ));
    }

    let mut candidates = Vec::new();
    collect_area_candidates(&root, &mut candidates)?;
    candidates.sort_by(|lhs: &ResourceCandidate, rhs: &ResourceCandidate| {
        normalized_path(&lhs.path)
            .cmp(&normalized_path(&rhs.path))
            .then_with(|| lhs.path.cmp(&rhs.path))
    });

    let mut groups =
        BTreeMap::<(String, String), BTreeMap<AreaCompanionKind, Vec<ResourceCandidate>>>::new();
    for candidate in candidates {
        let Some(companion) = candidate.identity.kind.area_companion() else {
            continue;
        };
        let directory = candidate
            .path
            .parent()
            .map_or_else(|| root.clone(), Path::to_path_buf);
        let key = (
            normalized_path(&directory),
            candidate.identity.normalized_res_ref(),
        );
        groups
            .entry(key)
            .or_default()
            .entry(companion)
            .or_default()
            .push(candidate);
    }

    let mut bundles = Vec::with_capacity(groups.len());
    for ((normalized_directory, normalized_res_ref), companions) in groups {
        let source_directory = companions
            .values()
            .flat_map(|items| items.iter())
            .next()
            .and_then(|candidate| candidate.path.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from(&normalized_directory));
        let res_ref = companions
            .values()
            .flat_map(|items| items.iter())
            .next()
            .map_or_else(
                || normalized_res_ref.clone(),
                |candidate| candidate.identity.res_ref.clone(),
            );
        let mut bundle = AreaBundle {
            stable_id: format!("area:{normalized_directory}::{normalized_res_ref}"),
            source_directory,
            res_ref,
            companions,
            diagnostics: Vec::new(),
        };
        for companion in [
            AreaCompanionKind::Are,
            AreaCompanionKind::Git,
            AreaCompanionKind::Gic,
        ] {
            match bundle.candidates(companion) {
                [] if companion == AreaCompanionKind::Are => {
                    bundle.diagnostics.push(PackageDiagnostic {
                        code:     PackageDiagnosticCode::MissingArea,
                        severity: PackageDiagnosticSeverity::Warning,
                        message:  format!("area {} has no ARE resource", bundle.res_ref),
                        paths:    Vec::new(),
                    });
                }
                [] => bundle.diagnostics.push(PackageDiagnostic {
                    code:     PackageDiagnosticCode::MissingCompanion(companion),
                    severity: PackageDiagnosticSeverity::Info,
                    message:  format!(
                        "area {} has no {} companion",
                        bundle.res_ref,
                        companion_name(companion)
                    ),
                    paths:    Vec::new(),
                }),
                [_] => {}
                candidates => bundle.diagnostics.push(PackageDiagnostic {
                    code:     PackageDiagnosticCode::AmbiguousCompanion(companion),
                    severity: PackageDiagnosticSeverity::Error,
                    message:  format!(
                        "area {} has {} {} candidates; choose one explicitly",
                        bundle.res_ref,
                        candidates.len(),
                        companion_name(companion)
                    ),
                    paths:    candidates
                        .iter()
                        .map(|candidate| candidate.path.clone())
                        .collect(),
                }),
            }
        }
        bundles.push(bundle);
    }

    let mut by_resref = BTreeMap::<String, Vec<PathBuf>>::new();
    for bundle in &bundles {
        by_resref
            .entry(bundle.res_ref.to_ascii_lowercase())
            .or_default()
            .push(bundle.source_directory.clone());
    }
    let mut diagnostics = Vec::new();
    for (res_ref, mut directories) in by_resref {
        directories.sort_by_key(|path| normalized_path(path));
        directories.dedup_by(|lhs, rhs| normalized_path(lhs) == normalized_path(rhs));
        if directories.len() > 1 {
            let diagnostic = PackageDiagnostic {
                code:     PackageDiagnosticCode::CrossDirectoryMatch,
                severity: PackageDiagnosticSeverity::Warning,
                message:  format!(
                    "resources with ResRef {res_ref} exist in multiple directories; companions \
                     were not combined"
                ),
                paths:    directories.clone(),
            };
            for bundle in &mut bundles {
                if bundle.res_ref.eq_ignore_ascii_case(&res_ref)
                    && directories.iter().any(|directory| {
                        normalized_path(directory) == normalized_path(&bundle.source_directory)
                    })
                {
                    bundle.diagnostics.push(diagnostic.clone());
                }
            }
            diagnostics.push(diagnostic);
        }
    }
    bundles.sort_by(|lhs, rhs| lhs.stable_id.cmp(&rhs.stable_id));
    Ok(AreaDiscovery {
        bundles,
        diagnostics,
    })
}

/// Compatibility alias emphasizing that this API only scans loose files.
pub fn discover_loose_area_bundles(
    root: impl AsRef<Path>,
) -> Result<AreaDiscovery, crate::NwpkgError> {
    discover_area_bundles(root)
}

fn collect_area_candidates(
    directory: &Path,
    output: &mut Vec<ResourceCandidate>,
) -> Result<(), crate::NwpkgError> {
    let mut entries = fs::read_dir(directory)
        .map_err(|error| {
            crate::NwpkgError::at(crate::NwpkgErrorKind::Io, directory, error.to_string())
        })?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| {
            crate::NwpkgError::at(crate::NwpkgErrorKind::Io, directory, error.to_string())
        })?;
    entries.sort_by_key(|entry| entry.file_name().to_string_lossy().to_ascii_lowercase());
    for entry in entries {
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path).map_err(|error| {
            crate::NwpkgError::at(crate::NwpkgErrorKind::Io, &path, error.to_string())
        })?;
        if metadata.file_type().is_symlink() {
            return Err(crate::NwpkgError::at(
                crate::NwpkgErrorKind::Validation,
                &path,
                "area discovery does not permit symbolic links",
            ));
        }
        if metadata.is_dir() {
            collect_area_candidates(&path, output)?;
            continue;
        }
        if !metadata.is_file() {
            continue;
        }
        let Ok(identity) = ResourceIdentity::from_path(&path) else {
            continue;
        };
        if identity.kind.area_companion().is_some() {
            output.push(ResourceCandidate {
                path,
                identity,
                provenance: None,
            });
        }
    }
    Ok(())
}

fn companion_name(kind: AreaCompanionKind) -> &'static str {
    match kind {
        AreaCompanionKind::Are => "ARE",
        AreaCompanionKind::Git => "GIT",
        AreaCompanionKind::Gic => "GIC",
    }
}

fn normalized_path(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::tempdir;

    use super::{
        ArchiveResourceDescriptor, AreaCompanionKind, CompoundResourceSuffix,
        PackageDiagnosticCode, ResourceEncoding, ResourceIdentity, ResourceKind,
        discover_archive_area_bundles, discover_area_bundles, discover_module_ifo_candidates,
        module_ifo_encoding, resource_group_for_filename,
    };

    #[test]
    fn parses_binary_and_compound_json_identities() {
        let binary = ResourceIdentity::from_filename("Hero.UTC").expect("binary identity");
        assert_eq!(binary.kind, ResourceKind::Utc);
        assert_eq!(binary.encoding, ResourceEncoding::Binary);
        assert_eq!(binary.filename(), "Hero.utc");

        let json = ResourceIdentity::from_filename("Hero.utc.JSON").expect("json identity");
        assert_eq!(json.encoding, ResourceEncoding::Json);
        assert_eq!(json.compound_extension(), "utc.json");
    }

    #[test]
    fn classifies_suffix_without_requiring_a_valid_resref() {
        let suffix = CompoundResourceSuffix::from_filename(
            "this authored filename is intentionally too long.UTC.JSON",
        )
        .expect("classify suffix");
        assert_eq!(suffix.kind(), ResourceKind::Utc);
        assert_eq!(suffix.encoding, ResourceEncoding::Json);
        assert!(
            ResourceIdentity::from_filename(
                "this authored filename is intentionally too long.UTC.JSON"
            )
            .is_err()
        );
    }

    #[test]
    fn groups_by_directory_and_reports_mixed_encoding_ambiguity() {
        let root = tempdir().expect("temp root");
        let first = root.path().join("areas");
        let second = root.path().join("other");
        fs::create_dir_all(&first).expect("first directory");
        fs::create_dir_all(&second).expect("second directory");
        let first = fs::canonicalize(first).expect("canonical first directory");
        let second = fs::canonicalize(second).expect("canonical second directory");
        fs::write(first.join("Town.are"), []).expect("are");
        fs::write(first.join("town.are.json"), []).expect("are json");
        fs::write(first.join("town.git"), []).expect("git");
        fs::write(second.join("TOWN.gic"), []).expect("second gic");

        let discovery = discover_area_bundles(root.path()).expect("discover areas");
        assert_eq!(discovery.bundles.len(), 2);
        let first_bundle = discovery
            .bundles
            .iter()
            .find(|bundle| bundle.source_directory == first)
            .expect("first bundle");
        assert!(!first_bundle.can_open_workbench());
        assert!(first_bundle.diagnostics.iter().any(|diagnostic| matches!(
            diagnostic.code,
            PackageDiagnosticCode::AmbiguousCompanion(AreaCompanionKind::Are)
        )));
        assert!(discovery.diagnostics.iter().any(|diagnostic| matches!(
            diagnostic.code,
            PackageDiagnosticCode::CrossDirectoryMatch
        )));
    }

    #[test]
    fn missing_are_is_partial_but_surviving_companions_are_retained() {
        let root = tempdir().expect("temp root");
        fs::write(root.path().join("orphan.git.json"), []).expect("git json");
        let discovery = discover_area_bundles(root.path()).expect("discover areas");
        assert_eq!(
            discovery
                .bundles
                .first()
                .map(|bundle| bundle.can_open_workbench()),
            Some(false)
        );
        assert_eq!(
            discovery.bundles.first().map(|bundle| bundle.is_partial()),
            Some(true)
        );
        assert!(matches!(
            discovery
                .bundles
                .first()
                .map(|bundle| bundle.selection(AreaCompanionKind::Git)),
            Some(super::AreaCompanionSelection::Present(_))
        ));
        assert!(discovery.bundles.first().is_some_and(|bundle| {
            bundle
                .diagnostics
                .iter()
                .any(|diagnostic| matches!(diagnostic.code, PackageDiagnosticCode::MissingArea))
        }));
    }

    #[test]
    fn archive_semantics_retain_ifo_candidates_and_area_companions() {
        let entries = [
            ArchiveResourceDescriptor {
                index:    0,
                resource: "module.ifo".to_string(),
                type_id:  2014,
            },
            ArchiveResourceDescriptor {
                index:    1,
                resource: "module.ifo.json".to_string(),
                type_id:  2014,
            },
            ArchiveResourceDescriptor {
                index:    2,
                resource: "Town.are".to_string(),
                type_id:  2012,
            },
            ArchiveResourceDescriptor {
                index:    3,
                resource: "town.git".to_string(),
                type_id:  2023,
            },
            ArchiveResourceDescriptor {
                index:    4,
                resource: "TOWN.gic".to_string(),
                type_id:  2046,
            },
        ];
        let ifos = discover_module_ifo_candidates(&entries);
        assert_eq!(ifos.len(), 2);
        assert_eq!(
            ifos.first().map(|candidate| candidate.encoding),
            Some(ResourceEncoding::Binary)
        );
        assert_eq!(
            ifos.get(1).map(|candidate| candidate.encoding),
            Some(ResourceEncoding::Json)
        );
        assert_eq!(
            module_ifo_encoding("MODULE.IFO.JSON"),
            Some(ResourceEncoding::Json)
        );

        let areas = discover_archive_area_bundles(&entries);
        assert_eq!(areas.len(), 1);
        assert_eq!(
            areas.first().map(|area| area.res_ref.as_str()),
            Some("Town")
        );
        assert_eq!(
            areas
                .first()
                .map(|area| area.candidates(AreaCompanionKind::Are).len()),
            Some(1)
        );
        assert_eq!(
            areas
                .first()
                .and_then(|area| area.first_resource(AreaCompanionKind::Git)),
            Some("town.git")
        );
        assert_eq!(
            areas
                .first()
                .and_then(|area| area.first_resource(AreaCompanionKind::Gic)),
            Some("TOWN.gic")
        );
        assert_eq!(resource_group_for_filename("town.are.json"), "Areas");
    }
}
