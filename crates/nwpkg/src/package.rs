//! Typed package context, source fingerprints, and creation target planning.

use std::{
    collections::BTreeMap,
    fs,
    path::{Component, Path, PathBuf},
};

use nwtypes::resman::ResRef;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    ContentFingerprint, ExpectedContent, NwpkgError, NwpkgErrorKind, PreviousContent, ProjectKind,
    ProjectManifest, StagedTransaction,
    resource::{
        CompoundResourceSuffix, ResourceEncoding, ResourceIdentity, ResourceKind, ResourceLayer,
        ResourceOwner,
    },
};

/// High-level package topology used by native resource services.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
pub enum PackageKind {
    /// A module source/package with an IFO authority.
    Module,
    /// A reusable include package.
    Include,
    /// A single loose resource package.
    Resource,
    /// An archive package without module semantics.
    Archive,
}

impl PackageKind {
    /// Maps the existing manifest project-kind taxonomy to package topology.
    #[must_use]
    pub const fn from_project_kind(kind: ProjectKind) -> Self {
        match kind {
            ProjectKind::Include => Self::Include,
            ProjectKind::Mod => Self::Module,
            ProjectKind::Erf | ProjectKind::Hak | ProjectKind::Nwm | ProjectKind::Key => {
                Self::Archive
            }
            _ => Self::Resource,
        }
    }

    /// Returns the stable serialized name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Module => "module",
            Self::Include => "include",
            Self::Resource => "resource",
            Self::Archive => "archive",
        }
    }

    /// Checks whether this package owns a loose source tree.
    #[must_use]
    pub const fn supports_loose_resources(self) -> bool {
        matches!(self, Self::Module | Self::Include | Self::Resource)
    }
}

impl std::fmt::Display for PackageKind {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Canonical package context used by package/resource editors.
///
/// The context contains topology and encoding policy but does not own a
/// filesystem session. Callers can retain it across requests and use
/// [`Self::fingerprint`] to detect changes before applying a transaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageContext {
    /// Stable project root containing the manifest.
    pub project_root:      PathBuf,
    /// Configured source root, which may be a file for resource packages.
    pub source_root:       PathBuf,
    /// Existing manifest project kind.
    pub project_kind:      ProjectKind,
    /// High-level package topology.
    pub package_kind:      PackageKind,
    /// Encoding used for newly-created loose resources.
    pub default_encoding:  ResourceEncoding,
    /// Optional writable archive owner for nested resources.
    pub archive_path:      Option<PathBuf>,
    /// Unambiguous authoritative module IFO encoding, when this is a loose
    /// module source.
    pub module_encoding:   Option<ResourceEncoding>,
    /// Every physical `module.ifo`/`module.ifo.json` candidate used to explain
    /// a missing or ambiguous module authority.
    pub module_candidates: Vec<PathBuf>,
}

impl PackageContext {
    /// Creates a context without requiring the source root to exist.
    #[must_use]
    pub fn new(
        project_root: impl Into<PathBuf>,
        source_root: impl Into<PathBuf>,
        project_kind: ProjectKind,
    ) -> Self {
        let package_kind = PackageKind::from_project_kind(project_kind);
        let default_encoding = match package_kind {
            PackageKind::Module | PackageKind::Archive => ResourceEncoding::Binary,
            PackageKind::Include | PackageKind::Resource => ResourceEncoding::Json,
        };
        Self {
            project_root: project_root.into(),
            source_root: source_root.into(),
            project_kind,
            package_kind,
            default_encoding,
            archive_path: None,
            module_encoding: None,
            module_candidates: Vec::new(),
        }
    }

    /// Builds a context from an already parsed manifest.
    ///
    /// This performs the same relative-path confinement checks needed by
    /// package resource operations while permitting a not-yet-created source
    /// root for creation planning.
    pub fn from_manifest(
        project_root: impl Into<PathBuf>,
        manifest: &ProjectManifest,
    ) -> Result<Self, NwpkgError> {
        let project_root = project_root.into();
        if manifest.source.path.is_absolute()
            || manifest.source.path.components().any(|component| {
                matches!(
                    component,
                    Component::ParentDir | Component::RootDir | Component::Prefix(_)
                )
            })
        {
            return Err(NwpkgError::at(
                NwpkgErrorKind::Validation,
                &project_root,
                "package source path must be relative and confined to the project root",
            ));
        }
        let source_root = project_root.join(&manifest.source.path);
        let mut context = Self::new(project_root, source_root, manifest.project.kind);
        context.refresh_module_authority()?;
        Ok(context)
    }

    /// Returns a copy with an explicit resource encoding policy.
    #[must_use]
    pub fn with_default_encoding(mut self, encoding: ResourceEncoding) -> Self {
        self.default_encoding = encoding;
        self
    }

    /// Returns a copy associated with a writable archive owner.
    #[must_use]
    pub fn with_archive_path(mut self, archive_path: impl Into<PathBuf>) -> Self {
        self.archive_path = Some(archive_path.into());
        self.module_encoding = Some(ResourceEncoding::Binary);
        self
    }

    /// Classifies a resolved resource using native package ownership rules.
    ///
    /// The viewer/resource adapter supplies the already-resolved origin
    /// container and any physical path, while nwpkg owns the layer ordering,
    /// package/dependency ownership, and write policy. The tuple keeps this
    /// boundary small while retaining the typed native enums.
    #[must_use]
    pub fn classify_resource_ownership(
        &self,
        container: &str,
        file_path: Option<&Path>,
        dependency_roots: &[PathBuf],
        override_roots: &[PathBuf],
        archive_roots: &[PathBuf],
        installation_root: Option<&Path>,
    ) -> (ResourceLayer, ResourceOwner, bool) {
        if container.starts_with("KeyTable:")
            || container.starts_with("ResNWSync")
            || container.starts_with("NwnInstall:")
        {
            return (
                ResourceLayer::Installation,
                installation_root.map_or_else(
                    || ResourceOwner::Unknown,
                    |root| ResourceOwner::Installation(root.to_path_buf()),
                ),
                false,
            );
        }

        if container.starts_with("Erf:")
            || archive_roots
                .iter()
                .any(|archive| container.contains(&nwscript::physical_path_display(archive)))
        {
            let archive = archive_roots
                .iter()
                .find(|archive| container.contains(&nwscript::physical_path_display(archive)))
                .cloned()
                .or_else(|| {
                    container
                        .strip_prefix("Erf:")
                        .filter(|value| !value.is_empty())
                        .map(PathBuf::from)
                });
            if let Some(path) = archive.as_deref() {
                if let Some(root) = installation_root.filter(|root| path_is_within(path, root)) {
                    return (
                        ResourceLayer::Installation,
                        ResourceOwner::Installation(root.to_path_buf()),
                        false,
                    );
                }
                if let Some(root) = dependency_roots
                    .iter()
                    .find(|root| path_is_within(path, root))
                {
                    return (
                        ResourceLayer::Dependency,
                        ResourceOwner::Dependency(root.clone()),
                        false,
                    );
                }
            }
            // An archive can be edited in place only when it is an owned
            // package artifact.  External archives remain read-only even if
            // their filesystem permission happens to be writable.
            let writable = archive.as_deref().is_some_and(|path| {
                path_is_within(path, &self.project_root) && path_is_writable(path)
            });
            return (
                ResourceLayer::Archive,
                archive.map_or(ResourceOwner::Unknown, ResourceOwner::Archive),
                writable,
            );
        }

        if let Some(root) = override_roots
            .iter()
            .find(|root| file_path.is_some_and(|path| path_is_within(path, root)))
        {
            return (
                ResourceLayer::UserOverride,
                ResourceOwner::UserOverride(root.to_path_buf()),
                file_path.is_some_and(path_is_writable),
            );
        }

        if file_path.is_some_and(|path| {
            path_is_within(path, &self.source_root)
                || (path_is_within(path, &self.project_root)
                    && !dependency_roots
                        .iter()
                        .any(|root| path_is_within(path, root)))
        }) {
            return (
                ResourceLayer::Package,
                ResourceOwner::Package(self.project_root.clone()),
                file_path.is_some_and(path_is_writable),
            );
        }

        if let Some(root) = dependency_roots
            .iter()
            .find(|root| file_path.is_some_and(|path| path_is_within(path, root)))
        {
            return (
                ResourceLayer::Dependency,
                ResourceOwner::Dependency(root.clone()),
                false,
            );
        }

        (ResourceLayer::Unknown, ResourceOwner::Unknown, false)
    }

    /// Re-inspects the configured source for the authoritative module IFO.
    /// Include/resource packages intentionally retain no module authority.
    pub fn refresh_module_authority(&mut self) -> Result<(), NwpkgError> {
        self.module_candidates.clear();
        self.module_encoding = None;
        if self.package_kind != PackageKind::Module || self.archive_path.is_some() {
            return Ok(());
        }
        let directory = if self.source_root.is_dir() || self.source_root.extension().is_none() {
            self.source_root.clone()
        } else {
            self.source_root
                .parent()
                .map_or_else(|| self.project_root.clone(), Path::to_path_buf)
        };
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                return Err(NwpkgError::at(
                    NwpkgErrorKind::Io,
                    &directory,
                    format!("failed to inspect module source: {error}"),
                ));
            }
        };
        for entry in entries {
            let entry = entry.map_err(|error| {
                NwpkgError::at(
                    NwpkgErrorKind::Io,
                    &directory,
                    format!("failed to inspect module source entry: {error}"),
                )
            })?;
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if name == "module.ifo" || name == "module.ifo.json" {
                self.module_candidates.push(entry.path());
            }
        }
        self.module_candidates
            .sort_by_key(|path| normalized_path(path));
        if let [candidate] = self.module_candidates.as_slice() {
            let suffix = crate::resource::CompoundResourceSuffix::from_filename(candidate)
                .map_err(|error| {
                    NwpkgError::at(NwpkgErrorKind::Validation, candidate, error.to_string())
                })?;
            self.module_encoding = Some(suffix.encoding);
            self.default_encoding = suffix.encoding;
        }
        Ok(())
    }

    /// Returns the directory in which loose resources should be created.
    #[must_use]
    pub fn loose_source_directory(&self) -> PathBuf {
        if self.source_root.is_dir() {
            self.source_root.clone()
        } else if self.source_root.extension().is_some() {
            self.source_root
                .parent()
                .map_or_else(|| self.project_root.clone(), Path::to_path_buf)
        } else {
            self.source_root.clone()
        }
    }

    /// Computes a deterministic package fingerprint over context metadata and
    /// all files below the configured source root.
    pub fn fingerprint(&self) -> Result<PackageFingerprint, NwpkgError> {
        let mut hasher = Sha256::new();
        update_text(&mut hasher, self.package_kind.as_str());
        update_text(&mut hasher, self.project_kind.as_str());
        update_text(&mut hasher, &normalized_path(&self.project_root));
        update_text(&mut hasher, &normalized_path(&self.source_root));
        update_text(&mut hasher, self.default_encoding.as_str());
        update_text(
            &mut hasher,
            self.module_encoding
                .map_or("none", ResourceEncoding::as_str),
        );
        let mut files = 0_u64;
        let mut bytes = 0_u64;
        if self.source_root.is_file() {
            let relative = self
                .source_root
                .file_name()
                .map_or_else(String::new, |value| value.to_string_lossy().into_owned());
            hash_file(&mut hasher, &relative, &self.source_root, &mut bytes)?;
            files = 1;
        } else if self.source_root.is_dir() {
            let mut paths = Vec::new();
            collect_files(&self.source_root, &mut paths)?;
            paths.sort_by_key(|path| normalized_path(path));
            for path in paths {
                let relative = path
                    .strip_prefix(&self.source_root)
                    .map_or_else(|_| path.clone(), Path::to_path_buf);
                hash_file(&mut hasher, &normalized_path(&relative), &path, &mut bytes)?;
                files = files.saturating_add(1);
            }
        }
        Ok(PackageFingerprint {
            digest:     digest_hex(hasher.finalize()),
            file_count: files,
            byte_count: bytes,
        })
    }
}

fn path_is_within(path: &Path, root: &Path) -> bool {
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    path.starts_with(root)
}

fn path_is_writable(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|metadata| !metadata.permissions().readonly())
}

/// Content hash and aggregate size of a package snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PackageFingerprint {
    /// Lowercase SHA-256 digest over package metadata and file contents.
    pub digest:     String,
    /// Number of files included in the snapshot.
    pub file_count: u64,
    /// Total file bytes included in the snapshot.
    pub byte_count: u64,
}

impl PackageFingerprint {
    /// Returns the digest as a stable cache key.
    #[must_use]
    pub fn cache_key(&self) -> &str {
        &self.digest
    }
}

/// Fingerprint combining a package snapshot and in-memory overlays.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SessionFingerprint {
    /// Package-on-disk fingerprint.
    pub package:         PackageFingerprint,
    /// Lowercase SHA-256 digest of sorted overlay paths and bytes/digests.
    pub overlays_digest: String,
}

impl SessionFingerprint {
    /// Creates a session fingerprint from an existing package fingerprint and
    /// deterministic path-to-digest source map.
    #[must_use]
    pub fn from_source_fingerprints(
        package: PackageFingerprint,
        source_fingerprints: &BTreeMap<PathBuf, String>,
    ) -> Self {
        let mut hasher = Sha256::new();
        for (path, digest) in source_fingerprints {
            update_text(&mut hasher, &normalized_path(path));
            update_text(&mut hasher, digest);
        }
        Self {
            package,
            overlays_digest: digest_hex(hasher.finalize()),
        }
    }

    /// Returns a stable cache key combining both dimensions.
    #[must_use]
    pub fn cache_key(&self) -> String {
        format!("{}:{}", self.package.digest, self.overlays_digest)
    }
}

/// Request to plan creation of one loose or archive resource.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceCreationRequest {
    /// Resource semantic family.
    pub kind:               ResourceKind,
    /// New resource name without an extension.
    pub res_ref:            String,
    /// Explicit encoding; otherwise package policy is used.
    pub encoding:           Option<ResourceEncoding>,
    /// Optional package-relative directory for a loose resource.
    pub relative_directory: Option<PathBuf>,
}

/// Planned destination for a new resource.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CreationDestination {
    /// New loose file path.
    LooseFile(PathBuf),
    /// New binary archive entry.
    ArchiveEntry {
        /// Owning archive path.
        archive: PathBuf,
        /// Exact entry name.
        entry:   String,
    },
}

/// Validated native creation target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceCreationPlan {
    /// Parsed identity of the resource to create.
    pub identity:         ResourceIdentity,
    /// Destination selected by package ownership.
    pub destination:      CreationDestination,
    /// Expected package fingerprint before applying the plan, when available.
    pub expected_package: Option<PackageFingerprint>,
}

/// A package-owned resource deployment request.
///
/// This is format-agnostic. A semantic document (for example PTM/PTT) supplies
/// the authored identity and encoded replacement bytes; package discovery
/// decides whether the replacement belongs in a loose file or a writable
/// archive entry. Keeping the request here prevents editor hosts from inferring
/// ownership from URI/path strings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceDeploymentRequest {
    /// Resource identity to replace or create.
    pub identity:             ResourceIdentity,
    /// Permit creation when no existing owned target is present.
    pub allow_create:         bool,
    /// Optional package-relative directory for a newly-created loose target.
    pub relative_directory:   Option<PathBuf>,
    /// Optional source target excluded from deployment (for example, the
    /// currently-open PTM being deployed into a separate PTM resource).
    pub excluded_destination: Option<CreationDestination>,
}

/// Whether a reviewed deployment replaces an existing target or creates one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResourceDeploymentAction {
    /// No target existed at planning time.
    Create,
    /// An existing owned target will be replaced.
    Replace,
}

/// Native package target selected for a reviewed deployment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceDeploymentTarget {
    /// Authored resource identity, with the target's actual source encoding.
    pub identity:    ResourceIdentity,
    /// Loose file or archive entry selected by package ownership.
    pub destination: CreationDestination,
    /// Create versus replace operation.
    pub action:      ResourceDeploymentAction,
    /// Exact target precondition captured during planning.
    pub expected:    ExpectedContent,
    /// Exact bytes needed for the exhaustive inverse.
    pub previous:    PreviousContent,
}

impl ResourceDeploymentTarget {
    /// Returns a stable key for payload maps and adapter overlays.
    #[must_use]
    pub fn stable_key(&self) -> String {
        match &self.destination {
            CreationDestination::LooseFile(path) => {
                format!("loose:{}", normalized_path(path))
            }
            CreationDestination::ArchiveEntry {
                archive,
                entry,
            } => format!(
                "archive:{}:{}",
                normalized_path(archive),
                entry.to_ascii_lowercase()
            ),
        }
    }

    /// Checks whether the target is an archive entry.
    #[must_use]
    pub const fn is_archive(&self) -> bool {
        matches!(self.destination, CreationDestination::ArchiveEntry { .. })
    }
}

/// Native package-wide deployment plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceDeploymentPlan {
    /// Every selected owned target, in request order.
    pub targets:          Vec<ResourceDeploymentTarget>,
    /// Package snapshot used as the transaction-level precondition.
    pub expected_package: PackageFingerprint,
}

impl ResourceDeploymentPlan {
    /// Returns the target for one authored identity.
    #[must_use]
    pub fn target_for(&self, identity: &ResourceIdentity) -> Option<&ResourceDeploymentTarget> {
        self.targets.iter().find(|target| {
            target.identity.kind == identity.kind
                && target
                    .identity
                    .res_ref
                    .eq_ignore_ascii_case(&identity.res_ref)
        })
    }

    /// Returns a copy containing only targets not present in `excluded`.
    #[must_use]
    pub fn excluding_keys(&self, excluded: &std::collections::BTreeSet<String>) -> Self {
        Self {
            targets:          self
                .targets
                .iter()
                .filter(|target| !excluded.contains(&target.stable_key()))
                .cloned()
                .collect(),
            expected_package: self.expected_package.clone(),
        }
    }
}

/// Alias used by callers that refer to creation targets rather than plans.
pub type CreationTargetPlan = ResourceCreationPlan;

/// Stage a newly-created resource using a previously validated creation plan.
///
/// The package layer owns the destination and its precondition; callers supply
/// bytes produced by the format constructor in `nwtypes`. Keeping this helper
/// here prevents editor hosts from reimplementing loose-file/archive target
/// selection or from writing a resource before its collision checks complete.
pub fn stage_resource_creation(
    plan: &ResourceCreationPlan,
    contents: Vec<u8>,
) -> Result<StagedTransaction, NwpkgError> {
    let mut transaction = StagedTransaction::new(
        format!("resource-create:{}", plan.identity),
        format!(
            "Create {} resource",
            plan.identity.kind.extension().to_ascii_uppercase()
        ),
    );
    if let Some(expected) = &plan.expected_package {
        transaction = transaction.with_expected_package(expected.clone());
    }
    match &plan.destination {
        CreationDestination::LooseFile(path) => {
            let expected = ExpectedContent::from_path(path)?;
            if !matches!(expected, ExpectedContent::Missing) {
                return Err(NwpkgError::at(
                    NwpkgErrorKind::Validation,
                    path,
                    "resource creation target already exists",
                ));
            }
            transaction.stage_loose_write(
                path.clone(),
                expected,
                PreviousContent::Absent,
                contents,
            )?;
        }
        CreationDestination::ArchiveEntry {
            archive,
            entry,
        } => {
            let archive_bytes = fs::read(archive).map_err(|error| {
                NwpkgError::at(
                    NwpkgErrorKind::Io,
                    archive,
                    format!("failed to read owning archive: {error}"),
                )
            })?;
            let expected_archive =
                ExpectedContent::Present(crate::ContentFingerprint::from_bytes(&archive_bytes));
            let erf = nwtypes::erf::read_erf_from_file(archive).map_err(|error| {
                NwpkgError::at(
                    NwpkgErrorKind::Validation,
                    archive,
                    format!("failed to inspect owning archive: {error}"),
                )
            })?;
            let previous = erf
                .entry_bytes(entry)
                .map_err(|error| {
                    NwpkgError::at(
                        NwpkgErrorKind::Validation,
                        archive,
                        format!("failed to inspect archive entry {entry}: {error}"),
                    )
                })?
                .map_or(PreviousContent::Absent, PreviousContent::Present);
            if !matches!(previous, PreviousContent::Absent) {
                return Err(NwpkgError::at(
                    NwpkgErrorKind::Validation,
                    archive,
                    format!("resource creation target {entry} already exists in archive"),
                ));
            }
            transaction.stage_archive_entry(
                archive.clone(),
                entry.clone(),
                expected_archive,
                ExpectedContent::Missing,
                previous,
                Some(contents),
            )?;
        }
    }
    Ok(transaction)
}

/// Plans a collision-safe resource creation target without writing anything.
pub fn plan_resource_creation(
    context: &PackageContext,
    request: &ResourceCreationRequest,
) -> Result<ResourceCreationPlan, NwpkgError> {
    let res_ref = request.res_ref.trim();
    let res_type = request.kind.res_type().ok_or_else(|| {
        NwpkgError::new(
            NwpkgErrorKind::Validation,
            format!(
                "resource kind {} has no registered NWN resource type",
                request.kind
            ),
        )
    })?;
    ResRef::new(res_ref, res_type).map_err(|error| {
        NwpkgError::new(
            NwpkgErrorKind::Validation,
            format!("invalid resource ResRef {res_ref:?}: {error}"),
        )
    })?;
    if context.package_kind == PackageKind::Module
        && context.archive_path.is_none()
        && context.module_encoding.is_none()
    {
        let message = if context.module_candidates.is_empty() {
            "module.ifo or module.ifo.json was not found"
        } else {
            "multiple module.ifo/module.ifo.json candidates are ambiguous"
        };
        return Err(NwpkgError::at(
            NwpkgErrorKind::Validation,
            &context.source_root,
            format!("cannot create a module resource: {message}"),
        ));
    }
    if context.archive_path.is_some() && request.encoding == Some(ResourceEncoding::Json) {
        return Err(NwpkgError::new(
            NwpkgErrorKind::Validation,
            "archive resources must use native binary encoding",
        ));
    }
    if request.kind == ResourceKind::Set && request.encoding == Some(ResourceEncoding::Json) {
        return Err(NwpkgError::new(
            NwpkgErrorKind::Validation,
            "SET resources are source text and do not have a JSON counterpart",
        ));
    }
    let encoding = if context.archive_path.is_some() || request.kind == ResourceKind::Set {
        ResourceEncoding::Binary
    } else {
        request
            .encoding
            .or(context.module_encoding)
            .unwrap_or(context.default_encoding)
    };
    let identity = ResourceIdentity {
        res_ref: res_ref.to_string(),
        kind: request.kind.clone(),
        res_type: Some(res_type),
        encoding,
    };
    // Semantic source categories have stable native-owned directories.  A
    // caller may still supply an explicit package-relative directory for
    // specialized workflows, but ordinary creation requests should not need
    // to reproduce this topology in an editor adapter.
    let relative_directory = request
        .relative_directory
        .as_deref()
        .or_else(|| default_resource_directory(&request.kind).map(Path::new))
        .unwrap_or_else(|| Path::new(""));
    if relative_directory.is_absolute()
        || relative_directory.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(NwpkgError::at(
            NwpkgErrorKind::Validation,
            relative_directory,
            "resource creation directory must remain package-relative",
        ));
    }

    // Planning is the transaction precondition.  Do not silently drop a
    // fingerprinting error: a symlink or unreadable package source would
    // otherwise turn a reviewed creation into an unguarded write.
    let expected_package = Some(context.fingerprint()?);
    let destination = if let Some(archive) = &context.archive_path {
        CreationDestination::ArchiveEntry {
            archive: archive.clone(),
            entry:   identity.filename(),
        }
    } else if context.package_kind == PackageKind::Archive {
        return Err(NwpkgError::new(
            NwpkgErrorKind::Validation,
            "archive resource creation requires an explicit archive owner",
        ));
    } else {
        let source_directory = context.loose_source_directory();
        let directory = source_directory.join(relative_directory);
        let path = directory.join(identity.filename());
        ensure_loose_creation_available(&source_directory, &identity)?;
        CreationDestination::LooseFile(path)
    };
    Ok(ResourceCreationPlan {
        identity,
        destination,
        expected_package,
    })
}

fn default_resource_directory(kind: &ResourceKind) -> Option<&'static str> {
    match kind {
        ResourceKind::Are | ResourceKind::Git | ResourceKind::Gic => Some("areas"),
        ResourceKind::Ptm | ResourceKind::Ptt => Some("plots"),
        ResourceKind::Set => Some("tilesets"),
        ResourceKind::Utc
        | ResourceKind::Utd
        | ResourceKind::Ute
        | ResourceKind::Uti
        | ResourceKind::Utm
        | ResourceKind::Utp
        | ResourceKind::Uts
        | ResourceKind::Utt
        | ResourceKind::Utw => Some("blueprints"),
        _ => None,
    }
}

/// Short alias for [`plan_resource_creation`].
pub fn plan_creation(
    context: &PackageContext,
    request: &ResourceCreationRequest,
) -> Result<ResourceCreationPlan, NwpkgError> {
    plan_resource_creation(context, request)
}

/// Finds deployment targets recursively, including nested source directories.
/// Duplicate files and binary/JSON pairs are errors. Archive entries match by
/// case-insensitive ResRef and type. Missing targets require explicit
/// permission to create them.
pub fn plan_resource_deployment(
    context: &PackageContext,
    requests: &[ResourceDeploymentRequest],
) -> Result<ResourceDeploymentPlan, NwpkgError> {
    let expected_package = context.fingerprint()?;
    let mut targets = Vec::with_capacity(requests.len());
    let mut seen = BTreeMap::<String, usize>::new();
    for (request_index, request) in requests.iter().enumerate() {
        let identity = validate_deployment_identity(&request.identity)?;
        let target = if let Some(archive) = &context.archive_path {
            plan_archive_deployment_target(
                archive,
                &identity,
                request.allow_create,
                request.excluded_destination.as_ref(),
            )?
        } else {
            plan_loose_deployment_target(context, &identity, request)?
        };
        let key = target.stable_key();
        if let Some(previous_index) = seen.insert(key.clone(), request_index) {
            return Err(NwpkgError::new(
                NwpkgErrorKind::Validation,
                format!(
                    "deployment requests {} and {} select the same target {key}",
                    previous_index + 1,
                    request_index + 1
                ),
            ));
        }
        targets.push(target);
    }
    Ok(ResourceDeploymentPlan {
        targets,
        expected_package,
    })
}

/// Stages one complete reviewed deployment. The caller supplies encoded
/// payloads keyed by [`ResourceDeploymentTarget::stable_key`]; every planned
/// target must have exactly one payload, so partial application is impossible
/// by construction.
pub fn stage_resource_deployment(
    plan: &ResourceDeploymentPlan,
    replacements: &BTreeMap<String, Vec<u8>>,
) -> Result<StagedTransaction, NwpkgError> {
    let mut transaction =
        StagedTransaction::new("resource-deployment", "Apply reviewed resource deployment")
            .with_expected_package(plan.expected_package.clone());
    let expected_keys = plan
        .targets
        .iter()
        .map(ResourceDeploymentTarget::stable_key)
        .collect::<std::collections::BTreeSet<_>>();
    if replacements.len() != expected_keys.len()
        || replacements.keys().any(|key| !expected_keys.contains(key))
    {
        return Err(NwpkgError::new(
            NwpkgErrorKind::Validation,
            "resource deployment payloads do not cover exactly the planned targets",
        ));
    }
    for target in &plan.targets {
        let key = target.stable_key();
        let contents = replacements.get(&key).ok_or_else(|| {
            NwpkgError::new(
                NwpkgErrorKind::Validation,
                format!("missing encoded replacement for deployment target {key}"),
            )
        })?;
        stage_deployment_target(&mut transaction, target, contents.clone())?;
    }
    Ok(transaction)
}

fn validate_deployment_identity(
    identity: &ResourceIdentity,
) -> Result<ResourceIdentity, NwpkgError> {
    let res_type = identity.kind.res_type().ok_or_else(|| {
        NwpkgError::new(
            NwpkgErrorKind::Validation,
            format!(
                "resource kind {} has no registered NWN resource type",
                identity.kind
            ),
        )
    })?;
    ResRef::new(identity.res_ref.trim(), res_type).map_err(|error| {
        NwpkgError::new(
            NwpkgErrorKind::Validation,
            format!(
                "invalid deployment resource ResRef {:?}: {error}",
                identity.res_ref
            ),
        )
    })?;
    Ok(ResourceIdentity {
        res_ref:  identity.res_ref.trim().to_string(),
        kind:     identity.kind.clone(),
        res_type: Some(res_type),
        encoding: identity.encoding,
    })
}

fn plan_loose_deployment_target(
    context: &PackageContext,
    identity: &ResourceIdentity,
    request: &ResourceDeploymentRequest,
) -> Result<ResourceDeploymentTarget, NwpkgError> {
    let candidates = loose_resource_candidates(context, identity)?;
    let candidates = candidates
        .into_iter()
        .filter(|path| {
            !matches!(
                request.excluded_destination.as_ref(),
                Some(CreationDestination::LooseFile(excluded))
                    if normalized_path(excluded) == normalized_path(path)
            )
        })
        .collect::<Vec<_>>();
    if candidates.len() > 1 {
        let paths = candidates
            .iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(NwpkgError::at(
            NwpkgErrorKind::Validation,
            context.loose_source_directory(),
            format!(
                "ambiguous deployment target for {}: {paths}; choose one candidate explicitly",
                identity
            ),
        ));
    }
    if let Some(path) = candidates.into_iter().next() {
        let expected = ExpectedContent::from_path(&path)?;
        let previous = previous_file_content(&path)?;
        return Ok(ResourceDeploymentTarget {
            identity: ResourceIdentity {
                encoding: CompoundResourceSuffix::from_filename(&path)
                    .map(|suffix| suffix.encoding)
                    .unwrap_or(identity.encoding),
                ..identity.clone()
            },
            destination: CreationDestination::LooseFile(path),
            action: ResourceDeploymentAction::Replace,
            expected,
            previous,
        });
    }
    if !request.allow_create {
        return Err(NwpkgError::at(
            NwpkgErrorKind::NotFound,
            context.loose_source_directory(),
            format!("no owned deployment target exists for {identity}"),
        ));
    }
    let creation = plan_resource_creation(
        context,
        &ResourceCreationRequest {
            kind:               identity.kind.clone(),
            res_ref:            identity.res_ref.clone(),
            encoding:           Some(identity.encoding),
            relative_directory: request.relative_directory.clone(),
        },
    )?;
    let CreationDestination::LooseFile(path) = creation.destination else {
        return Err(NwpkgError::new(
            NwpkgErrorKind::Validation,
            "loose deployment unexpectedly selected an archive destination",
        ));
    };
    Ok(ResourceDeploymentTarget {
        identity:    creation.identity,
        destination: CreationDestination::LooseFile(path),
        action:      ResourceDeploymentAction::Create,
        expected:    ExpectedContent::Missing,
        previous:    PreviousContent::Absent,
    })
}

fn plan_archive_deployment_target(
    archive: &Path,
    identity: &ResourceIdentity,
    allow_create: bool,
    excluded_destination: Option<&CreationDestination>,
) -> Result<ResourceDeploymentTarget, NwpkgError> {
    let archive_bytes = fs::read(archive).map_err(|error| {
        NwpkgError::at(
            NwpkgErrorKind::Io,
            archive,
            format!("failed to read deployment archive: {error}"),
        )
    })?;
    let expected_archive = ExpectedContent::Present(ContentFingerprint::from_bytes(&archive_bytes));
    let parsed = nwtypes::erf::read_erf_from_file(archive).map_err(|error| {
        NwpkgError::at(
            NwpkgErrorKind::Validation,
            archive,
            format!("failed to inspect deployment archive: {error}"),
        )
    })?;
    let expected_name = identity.filename();
    let matches = parsed
        .entries()
        .values()
        .filter_map(|resource| resource.resref().resolve())
        .filter(|resolved| {
            resolved.res_ref().eq_ignore_ascii_case(&identity.res_ref)
                && resolved
                    .res_ext()
                    .eq_ignore_ascii_case(identity.kind.extension())
        })
        .map(|resolved| resolved.to_file())
        .collect::<Vec<_>>();
    if matches.len() > 1 {
        return Err(NwpkgError::at(
            NwpkgErrorKind::Validation,
            archive,
            format!(
                "archive contains ambiguous deployment targets for {identity}: {}",
                matches.join(", ")
            ),
        ));
    }
    let entry = matches.into_iter().next().unwrap_or(expected_name);
    if matches!(
        excluded_destination,
        Some(CreationDestination::ArchiveEntry {
            archive: excluded_archive,
            entry: excluded_entry,
        }) if normalized_path(excluded_archive) == normalized_path(archive)
            && excluded_entry.eq_ignore_ascii_case(&entry)
    ) {
        return Err(NwpkgError::at(
            NwpkgErrorKind::Validation,
            archive,
            format!("deployment target {entry} is the source resource and cannot be replaced"),
        ));
    }
    let previous = parsed
        .entry_bytes(&entry)
        .map_err(|error| {
            NwpkgError::at(
                NwpkgErrorKind::Validation,
                archive,
                format!("failed to inspect archive deployment entry {entry}: {error}"),
            )
        })?
        .map_or(PreviousContent::Absent, PreviousContent::Present);
    let action = if matches!(previous, PreviousContent::Absent) {
        if !allow_create {
            return Err(NwpkgError::at(
                NwpkgErrorKind::NotFound,
                archive,
                format!("no owned archive deployment target exists for {identity}"),
            ));
        }
        ResourceDeploymentAction::Create
    } else {
        ResourceDeploymentAction::Replace
    };
    Ok(ResourceDeploymentTarget {
        identity: ResourceIdentity {
            encoding: ResourceEncoding::Binary,
            ..identity.clone()
        },
        destination: CreationDestination::ArchiveEntry {
            archive: archive.to_path_buf(),
            entry,
        },
        action,
        expected: expected_archive,
        previous,
    })
}

fn loose_resource_candidates(
    context: &PackageContext,
    identity: &ResourceIdentity,
) -> Result<Vec<PathBuf>, NwpkgError> {
    let root = context.loose_source_directory();
    let mut files = Vec::new();
    if root.is_file() {
        files.push(root);
    } else if root.is_dir() {
        collect_files(&root, &mut files)?;
    } else {
        return Ok(Vec::new());
    }
    let mut candidates = files
        .into_iter()
        .filter_map(|path| {
            let candidate = ResourceIdentity::from_filename(&path).ok()?;
            (candidate.kind == identity.kind
                && candidate.res_ref.eq_ignore_ascii_case(&identity.res_ref))
            .then_some(path)
        })
        .collect::<Vec<_>>();
    candidates.sort_by_key(|path| normalized_path(path));
    Ok(candidates)
}

fn stage_deployment_target(
    transaction: &mut StagedTransaction,
    target: &ResourceDeploymentTarget,
    contents: Vec<u8>,
) -> Result<(), NwpkgError> {
    match &target.destination {
        CreationDestination::LooseFile(path) => transaction.stage_loose_write(
            path.clone(),
            target.expected.clone(),
            target.previous.clone(),
            contents,
        ),
        CreationDestination::ArchiveEntry {
            archive,
            entry,
        } => transaction.stage_archive_entry(
            archive.clone(),
            entry.clone(),
            target.expected.clone(),
            match &target.previous {
                PreviousContent::Absent => ExpectedContent::Missing,
                PreviousContent::Present(bytes) => {
                    ExpectedContent::Present(ContentFingerprint::from_bytes(bytes))
                }
            },
            target.previous.clone(),
            Some(contents),
        ),
    }
}

fn previous_file_content(path: &Path) -> Result<PreviousContent, NwpkgError> {
    match fs::read(path) {
        Ok(bytes) => Ok(PreviousContent::Present(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(PreviousContent::Absent),
        Err(error) => Err(NwpkgError::at(
            NwpkgErrorKind::Io,
            path,
            format!("failed to read deployment target: {error}"),
        )),
    }
}

fn ensure_loose_creation_available(
    source_directory: &Path,
    identity: &ResourceIdentity,
) -> Result<(), NwpkgError> {
    let expected = identity.filename().to_ascii_lowercase();
    let semantic_prefix = format!(
        "{}.{}",
        identity.res_ref.to_ascii_lowercase(),
        identity.kind.extension()
    );
    inspect_creation_directory(source_directory, &expected, &semantic_prefix)
}

fn inspect_creation_directory(
    directory: &Path,
    expected: &str,
    semantic_prefix: &str,
) -> Result<(), NwpkgError> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(NwpkgError::at(
                NwpkgErrorKind::Io,
                directory,
                error.to_string(),
            ));
        }
    };
    for entry in entries {
        let entry = entry
            .map_err(|error| NwpkgError::at(NwpkgErrorKind::Io, directory, error.to_string()))?;
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)
            .map_err(|error| NwpkgError::at(NwpkgErrorKind::Io, &path, error.to_string()))?;
        if metadata.file_type().is_symlink() {
            return Err(NwpkgError::at(
                NwpkgErrorKind::Validation,
                &path,
                "resource creation cannot inspect through symbolic links",
            ));
        }
        if metadata.is_dir() {
            inspect_creation_directory(&path, expected, semantic_prefix)?;
            continue;
        }
        if !metadata.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if name == expected || name == semantic_prefix || name == format!("{semantic_prefix}.json")
        {
            return Err(NwpkgError::at(
                NwpkgErrorKind::Validation,
                &path,
                format!(
                    "resource creation collides with existing {}",
                    path.display()
                ),
            ));
        }
    }
    Ok(())
}

fn collect_files(directory: &Path, output: &mut Vec<PathBuf>) -> Result<(), NwpkgError> {
    let mut entries = fs::read_dir(directory)
        .map_err(|error| NwpkgError::at(NwpkgErrorKind::Io, directory, error.to_string()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| NwpkgError::at(NwpkgErrorKind::Io, directory, error.to_string()))?;
    entries.sort_by_key(|entry| entry.file_name().to_string_lossy().to_ascii_lowercase());
    for entry in entries {
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)
            .map_err(|error| NwpkgError::at(NwpkgErrorKind::Io, &path, error.to_string()))?;
        if metadata.file_type().is_symlink() {
            return Err(NwpkgError::at(
                NwpkgErrorKind::Validation,
                &path,
                "package fingerprint traversal does not permit symbolic links",
            ));
        }
        if metadata.is_dir() {
            collect_files(&path, output)?;
        } else if metadata.is_file() {
            output.push(path);
        }
    }
    Ok(())
}

fn hash_file(
    hasher: &mut Sha256,
    relative: &str,
    path: &Path,
    total_bytes: &mut u64,
) -> Result<(), NwpkgError> {
    update_text(hasher, relative);
    let bytes = fs::read(path)
        .map_err(|error| NwpkgError::at(NwpkgErrorKind::Io, path, error.to_string()))?;
    let length = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    *total_bytes = total_bytes.saturating_add(length);
    hasher.update(length.to_le_bytes());
    hasher.update(&bytes);
    Ok(())
}

fn update_text(hasher: &mut Sha256, value: &str) {
    hasher.update(u64::try_from(value.len()).unwrap_or(u64::MAX).to_le_bytes());
    hasher.update(value.as_bytes());
}

fn digest_hex(digest: impl AsRef<[u8]>) -> String {
    digest
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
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
        PackageContext, PackageKind, ResourceCreationRequest, ResourceDeploymentRequest,
        ResourceEncoding, plan_resource_creation, plan_resource_deployment,
        stage_resource_creation, stage_resource_deployment,
    };
    use crate::{
        ProjectKind,
        resource::{ResourceKind, ResourceLayer, ResourceOwner},
    };

    #[test]
    fn package_kind_and_encoding_are_typed_for_module_include_and_resource() {
        let root = tempdir().expect("temp root");
        let module = PackageContext::new(root.path(), root.path().join("module"), ProjectKind::Mod);
        assert_eq!(module.package_kind, PackageKind::Module);
        assert_eq!(module.default_encoding, ResourceEncoding::Binary);
        let include = PackageContext::new(
            root.path(),
            root.path().join("include"),
            ProjectKind::Include,
        );
        assert_eq!(include.package_kind, PackageKind::Include);
        assert_eq!(include.default_encoding, ResourceEncoding::Json);
        let resource =
            PackageContext::new(root.path(), root.path().join("one.utc"), ProjectKind::Utc);
        assert_eq!(resource.package_kind, PackageKind::Resource);
        assert_eq!(resource.loose_source_directory(), root.path());
    }

    #[test]
    fn creation_planning_defaults_encoding_and_rejects_binary_json_collisions() {
        let root = tempdir().expect("temp root");
        let source = root.path().join("module");
        fs::create_dir_all(&source).expect("source");
        fs::write(source.join("module.ifo"), []).expect("module authority");
        let mut context = PackageContext::new(root.path(), &source, ProjectKind::Mod);
        context
            .refresh_module_authority()
            .expect("refresh module authority");
        let request = ResourceCreationRequest {
            kind:               ResourceKind::Utc,
            res_ref:            "Hero".to_string(),
            encoding:           None,
            relative_directory: None,
        };
        let plan = plan_resource_creation(&context, &request).expect("creation plan");
        assert_eq!(plan.identity.encoding, ResourceEncoding::Binary);
        assert_eq!(plan.identity.filename(), "Hero.utc");
        assert!(matches!(
            plan.destination,
            super::CreationDestination::LooseFile(ref path)
                if path == &source.join("blueprints/Hero.utc")
        ));
        fs::write(source.join("hero.utc.json"), []).expect("json collision");
        let error = plan_resource_creation(&context, &request).expect_err("collision");
        assert!(error.message().contains("collides"));
    }

    #[test]
    fn archive_creation_requires_and_retains_explicit_owner() {
        let root = tempdir().expect("temp root");
        let context = PackageContext::new(root.path(), root.path(), ProjectKind::Erf)
            .with_archive_path(root.path().join("content.erf"));
        let request = ResourceCreationRequest {
            kind:               ResourceKind::Uti,
            res_ref:            "Sword".to_string(),
            encoding:           Some(ResourceEncoding::Binary),
            relative_directory: None,
        };
        let plan = plan_resource_creation(&context, &request).expect("archive plan");
        assert!(matches!(
            plan.destination,
            super::CreationDestination::ArchiveEntry { .. }
        ));
        assert_eq!(plan.identity.encoding, ResourceEncoding::Binary);
    }

    #[test]
    fn deployment_discovers_loose_target_and_restores_exact_inverse() {
        let root = tempdir().expect("temp root");
        let source = root.path().join("module");
        fs::create_dir_all(source.join("plots")).expect("source");
        fs::write(source.join("plots/story.ptm.json"), b"old plot").expect("old plot");
        let context = PackageContext::new(root.path(), &source, ProjectKind::Include);
        let identity =
            super::ResourceIdentity::from_filename("story.ptm.json").expect("plot identity");
        let plan = plan_resource_deployment(
            &context,
            &[ResourceDeploymentRequest {
                identity,
                allow_create: false,
                relative_directory: None,
                excluded_destination: None,
            }],
        )
        .expect("deployment plan");
        assert_eq!(plan.targets.len(), 1);
        let target = plan.targets.first().expect("single deployment target");
        assert_eq!(target.action, super::ResourceDeploymentAction::Replace);
        let mut replacements = std::collections::BTreeMap::new();
        replacements.insert(target.stable_key(), b"new plot".to_vec());
        let transaction = stage_resource_deployment(&plan, &replacements).expect("stage plot");
        let receipt = transaction.commit(Some(&context)).expect("commit plot");
        assert_eq!(
            fs::read(source.join("plots/story.ptm.json")).expect("new plot"),
            b"new plot"
        );
        let inverse = super::StagedTransaction::from_inverse(
            "plot-restore",
            "Restore plot",
            &receipt.inverse,
        )
        .expect("inverse");
        inverse.commit(Some(&context)).expect("restore plot");
        assert_eq!(
            fs::read(source.join("plots/story.ptm.json")).expect("restored plot"),
            b"old plot"
        );
    }

    #[test]
    fn deployment_rejects_ambiguous_loose_binary_and_json_candidates() {
        let root = tempdir().expect("temp root");
        let source = root.path().join("include");
        fs::create_dir_all(&source).expect("source");
        fs::write(source.join("story.ptm"), b"binary").expect("binary");
        fs::write(source.join("story.ptm.json"), b"json").expect("json");
        let context = PackageContext::new(root.path(), &source, ProjectKind::Include);
        let identity = super::ResourceIdentity::from_filename("story.ptm").expect("plot identity");
        let error = plan_resource_deployment(
            &context,
            &[ResourceDeploymentRequest {
                identity,
                allow_create: true,
                relative_directory: None,
                excluded_destination: None,
            }],
        )
        .expect_err("ambiguous deployment target");
        assert!(error.message().contains("ambiguous deployment target"));
    }

    #[test]
    fn deployment_preflight_rejects_stale_package_before_writing() {
        let root = tempdir().expect("temp root");
        let source = root.path().join("include");
        fs::create_dir_all(&source).expect("source");
        fs::write(source.join("story.ptm"), b"old plot").expect("old plot");
        let context = PackageContext::new(root.path(), &source, ProjectKind::Include);
        let identity = super::ResourceIdentity::from_filename("story.ptm").expect("plot identity");
        let plan = plan_resource_deployment(
            &context,
            &[ResourceDeploymentRequest {
                identity,
                allow_create: false,
                relative_directory: None,
                excluded_destination: None,
            }],
        )
        .expect("deployment plan");
        assert_eq!(plan.targets.len(), 1);
        let target = plan.targets.first().expect("single deployment target");
        let mut replacements = std::collections::BTreeMap::new();
        replacements.insert(target.stable_key(), b"new plot".to_vec());
        let transaction = stage_resource_deployment(&plan, &replacements).expect("stage plot");
        fs::write(source.join("story.ptm"), b"external").expect("external edit");
        assert!(transaction.commit(Some(&context)).is_err());
        assert_eq!(
            fs::read(source.join("story.ptm")).expect("plot"),
            b"external"
        );
    }

    #[test]
    fn module_authority_selects_json_and_blocks_missing_or_ambiguous_sources() {
        let root = tempdir().expect("temp root");
        let source = root.path().join("module");
        fs::create_dir_all(&source).expect("source");
        let request = ResourceCreationRequest {
            kind:               ResourceKind::Utc,
            res_ref:            "Hero".to_string(),
            encoding:           None,
            relative_directory: None,
        };
        let mut context = PackageContext::new(root.path(), &source, ProjectKind::Mod);
        context
            .refresh_module_authority()
            .expect("missing authority inspection");
        assert!(plan_resource_creation(&context, &request).is_err());

        fs::write(source.join("module.ifo.json"), []).expect("json authority");
        context
            .refresh_module_authority()
            .expect("json authority inspection");
        let plan = plan_resource_creation(&context, &request).expect("json creation plan");
        assert_eq!(plan.identity.encoding, ResourceEncoding::Json);

        fs::write(source.join("module.ifo"), []).expect("binary authority");
        context
            .refresh_module_authority()
            .expect("ambiguous authority inspection");
        assert!(plan_resource_creation(&context, &request).is_err());
    }

    #[test]
    fn package_fingerprint_changes_when_source_changes() {
        let root = tempdir().expect("temp root");
        let source = root.path().join("module");
        fs::create_dir_all(&source).expect("source");
        fs::write(source.join("module.ifo"), b"one").expect("ifo");
        let context = PackageContext::new(root.path(), &source, ProjectKind::Mod);
        let first = context.fingerprint().expect("first fingerprint");
        fs::write(source.join("module.ifo"), b"two").expect("ifo update");
        let second = context.fingerprint().expect("second fingerprint");
        assert_ne!(first, second);
    }

    #[test]
    fn resource_creation_stages_exact_loose_inverse() {
        let root = tempdir().expect("temp root");
        let source = root.path().join("include");
        fs::create_dir_all(&source).expect("source");
        let context = PackageContext::new(root.path(), &source, ProjectKind::Include);
        let plan = plan_resource_creation(
            &context,
            &ResourceCreationRequest {
                kind:               ResourceKind::Utc,
                res_ref:            "Hero".to_string(),
                encoding:           Some(ResourceEncoding::Json),
                relative_directory: Some("blueprints".into()),
            },
        )
        .expect("creation plan");
        let path = match &plan.destination {
            super::CreationDestination::LooseFile(path) => path.clone(),
            _ => panic!("expected loose destination"),
        };
        let transaction =
            stage_resource_creation(&plan, b"created".to_vec()).expect("stage resource creation");
        transaction.commit(Some(&context)).expect("commit resource");
        assert_eq!(fs::read(&path).expect("created resource"), b"created");
        let inverse = super::StagedTransaction::from_inverse(
            "resource-undo",
            "Undo resource creation",
            &transaction.inverse,
        )
        .expect("inverse");
        inverse.commit(None).expect("undo resource");
        assert!(!path.exists());
    }

    #[test]
    fn resource_ownership_classification_keeps_winner_and_shadowed_layers_typed() {
        let root = tempdir().expect("temp root");
        let source = root.path().join("src");
        let override_root = root.path().join("override");
        let dependency_root = root.path().join("dependency");
        let installation_root = root.path().join("installation");
        let archive = root.path().join("module.mod");
        fs::create_dir_all(&source).expect("source");
        fs::create_dir_all(&override_root).expect("override");
        fs::create_dir_all(&dependency_root).expect("dependency");
        fs::create_dir_all(&installation_root).expect("installation");

        let package_resource = source.join("hero.utc");
        let override_resource = override_root.join("hero.utc");
        let dependency_resource = dependency_root.join("hero.utc");
        let installation_resource = installation_root.join("hero.utc");
        let dependency_archive = dependency_root.join("dependency.mod");
        let installation_archive = installation_root.join("installation.mod");
        for path in [
            &package_resource,
            &override_resource,
            &dependency_resource,
            &installation_resource,
            &dependency_archive,
            &installation_archive,
            &archive,
        ] {
            fs::write(path, []).expect("resource fixture");
        }

        let context = PackageContext::new(root.path(), &source, ProjectKind::Mod);
        let no_dependencies = Vec::new();
        let overrides = vec![override_root.clone()];
        let archives = vec![archive.clone()];

        // A package resource is the shadowed candidate when the same identity
        // is won by the explicit user override layer.  Ownership and write
        // policy are returned by the native classifier, not inferred from a
        // presentation label.
        let (layer, owner, writable) = context.classify_resource_ownership(
            "ResDir:package",
            Some(&package_resource),
            &no_dependencies,
            &overrides,
            &archives,
            Some(&installation_root),
        );
        assert_eq!(layer, ResourceLayer::Package);
        assert_eq!(owner, ResourceOwner::Package(root.path().to_path_buf()));
        assert!(writable);

        let (layer, owner, writable) = context.classify_resource_ownership(
            "ResDir:override",
            Some(&override_resource),
            &no_dependencies,
            &overrides,
            &archives,
            Some(&installation_root),
        );
        assert_eq!(layer, ResourceLayer::UserOverride);
        assert_eq!(owner, ResourceOwner::UserOverride(override_root.clone()));
        assert!(writable);

        let (layer, owner, writable) = context.classify_resource_ownership(
            "ResDir:dependency",
            Some(&dependency_resource),
            std::slice::from_ref(&dependency_root),
            &overrides,
            &archives,
            Some(&installation_root),
        );
        assert_eq!(layer, ResourceLayer::Dependency);
        assert_eq!(owner, ResourceOwner::Dependency(dependency_root.clone()));
        assert!(!writable);

        let (layer, owner, writable) = context.classify_resource_ownership(
            "KeyTable:base.key(base.bif)",
            Some(&installation_resource),
            &no_dependencies,
            &overrides,
            &archives,
            Some(&installation_root),
        );
        assert_eq!(layer, ResourceLayer::Installation);
        assert_eq!(
            owner,
            ResourceOwner::Installation(installation_root.clone())
        );
        assert!(!writable);

        let (layer, owner, writable) = context.classify_resource_ownership(
            &format!("Erf:{}", archive.display()),
            None,
            &no_dependencies,
            &overrides,
            &archives,
            Some(&installation_root),
        );
        assert_eq!(layer, ResourceLayer::Archive);
        assert_eq!(owner, ResourceOwner::Archive(archive));
        assert!(writable);

        let (layer, owner, writable) = context.classify_resource_ownership(
            &format!("Erf:{}", dependency_archive.display()),
            None,
            std::slice::from_ref(&dependency_root),
            &overrides,
            &archives,
            Some(&installation_root),
        );
        assert_eq!(layer, ResourceLayer::Dependency);
        assert_eq!(owner, ResourceOwner::Dependency(dependency_root.clone()));
        assert!(!writable);

        let (layer, owner, writable) = context.classify_resource_ownership(
            &format!("Erf:{}", installation_archive.display()),
            None,
            &no_dependencies,
            &overrides,
            &archives,
            Some(&installation_root),
        );
        assert_eq!(layer, ResourceLayer::Installation);
        assert_eq!(
            owner,
            ResourceOwner::Installation(installation_root.clone())
        );
        assert!(!writable);
    }
}
