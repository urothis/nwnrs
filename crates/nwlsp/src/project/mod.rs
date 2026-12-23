//! Package and detached-file project modeling.
//!
//! Package discovery is delegated to `nwpkg`. This module turns the resulting
//! immutable package snapshot into editor identities and compilation-root
//! contexts. A physical file can occur in multiple roots; the model keeps
//! every occurrence rather than selecting one arbitrary active context.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fmt, fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use nwpkg::{
    DependencyResolverConfiguration, NwpkgError, NwpkgErrorKind, ResolvedPackageSession,
    extension::{
        DependencyMacroSnapshot, EventLanguageDefinition, EventLanguageSchema,
        dependency_macro_registry_from_snapshot, dependency_macro_snapshot_from_session,
        event_language_snapshot_from_session_with_cancellation,
    },
    find_project_root_with_cancellation,
};
use nwscript::{
    CancellationToken,
    compiler::{CompilerDiagnostic, Keyword, Lexer, SourceFile, SourceId, TokenKind},
    extension::generation::EventProjectPlan,
    utils::canonicalize_with_missing_suffix,
};
use nwtypes::resman::prelude::{CachePolicy, ResRef};

use crate::vfs::{FileId, VfsError, VirtualFileSystem, normalized_path};

/// Stable identity for one discovered project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProjectId(u32);

impl ProjectId {
    /// Creates an identifier from its raw numeric value.
    #[must_use]
    pub const fn from_raw(raw: u32) -> Self {
        Self(raw)
    }

    /// Creates an identifier from its raw numeric value.
    #[must_use]
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    /// Returns the raw numeric value.
    #[must_use]
    pub const fn raw(self) -> u32 {
        self.0
    }

    /// Returns the raw numeric value.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}

impl fmt::Display for ProjectId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

/// Project ownership model used by the analysis graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProjectKind {
    /// A project governed by an `nwpkg.toml` manifest.
    Package,
    /// A synthetic project created for a loose `.nss` file.
    Detached,
}

impl ProjectKind {
    /// Returns the stable lowercase name used in logs and diagnostics.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Package => "package",
            Self::Detached => "detached",
        }
    }
}

impl fmt::Display for ProjectKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Stable identity for one physical root-file compilation context.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CompilationRootId(u32);

impl CompilationRootId {
    /// Creates an identifier from its raw numeric value.
    #[must_use]
    pub const fn from_raw(raw: u32) -> Self {
        Self(raw)
    }

    /// Returns the raw numeric value.
    #[must_use]
    pub const fn raw(self) -> u32 {
        self.0
    }
}

/// Physical include edge in a compilation root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncludeEdge {
    /// Including physical file.
    pub from:         FileId,
    /// Included physical file.
    pub to:           FileId,
    /// Include spelling as authored in the source.
    pub include_name: String,
}

/// An authored include whose target could not be resolved in this root.
///
/// Unresolved edges are retained instead of being dropped during project
/// discovery. This is important for incomplete files: the semantic layer can
/// report a stable diagnostic and the IDE layer can offer an include quick-fix
/// without having to re-lex the source independently.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnresolvedInclude {
    /// Physical file containing the include directive.
    pub from:         FileId,
    /// Include spelling as authored between the quotes.
    pub include_name: String,
    /// Byte range of the include argument in the source file.
    pub start:        usize,
    /// Exclusive byte end of the include argument.
    pub end:          usize,
}

/// Flattened compilation-root context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompilationRoot {
    id:                  CompilationRootId,
    root_file:           FileId,
    source_root:         PathBuf,
    files:               Vec<FileId>,
    edges:               Vec<IncludeEdge>,
    unresolved_includes: Vec<UnresolvedInclude>,
}

impl CompilationRoot {
    /// Stable context identity.
    #[must_use]
    pub const fn id(&self) -> CompilationRootId {
        self.id
    }

    /// Physical file whose compilation requested this context.
    #[must_use]
    pub const fn root_file(&self) -> FileId {
        self.root_file
    }

    /// Package or synthetic source root used for include lookup.
    #[must_use]
    pub fn source_root(&self) -> &Path {
        &self.source_root
    }

    /// All physical files visible after transitive include traversal.
    #[must_use]
    pub fn files(&self) -> &[FileId] {
        &self.files
    }

    /// Include edges observed in this context.
    #[must_use]
    pub fn edges(&self) -> &[IncludeEdge] {
        &self.edges
    }

    /// Authored includes which were not found in this root's lookup graph.
    #[must_use]
    pub fn unresolved_includes(&self) -> &[UnresolvedInclude] {
        &self.unresolved_includes
    }
}

/// Package information retained from an immutable ResolvedPackageSession.
///
/// The session is kept as an authority handle so later analysis can consult
/// manifest, dependency, overlay, and fingerprint data without rebuilding a
/// second package model.
#[derive(Clone)]
pub struct PackageInfo {
    session:                   Arc<ResolvedPackageSession>,
    project_root:              PathBuf,
    manifest_path:             PathBuf,
    source_root:               PathBuf,
    dependency_source_roots:   Vec<PathBuf>,
    source_paths:              Vec<PathBuf>,
    dependency_macro_snapshot: DependencyMacroSnapshot,
    dependency_macro_error:    Option<String>,
    builtin_status:            BuiltinStatus,
}

impl fmt::Debug for PackageInfo {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PackageInfo")
            .field("project_root", &self.project_root)
            .field("manifest_path", &self.manifest_path)
            .field("source_root", &self.source_root)
            .field("dependency_source_roots", &self.dependency_source_roots)
            .field("source_paths", &self.source_paths)
            .field("dependency_macro_snapshot", &self.dependency_macro_snapshot)
            .field("dependency_macro_error", &self.dependency_macro_error)
            .field("builtin_status", &self.builtin_status)
            .finish()
    }
}

impl PartialEq for PackageInfo {
    fn eq(&self, other: &Self) -> bool {
        self.project_root == other.project_root
            && self.manifest_path == other.manifest_path
            && self.source_root == other.source_root
            && self.dependency_source_roots == other.dependency_source_roots
            && self.source_paths == other.source_paths
            && self.dependency_macro_snapshot == other.dependency_macro_snapshot
            && self.dependency_macro_error == other.dependency_macro_error
            && self.builtin_status == other.builtin_status
    }
}

impl Eq for PackageInfo {}

impl PackageInfo {
    /// Returns the read-only package session.
    #[must_use]
    pub fn session(&self) -> &ResolvedPackageSession {
        &self.session
    }

    /// Canonical package root containing the manifest.
    #[must_use]
    pub fn project_root(&self) -> &Path {
        &self.project_root
    }

    /// Canonical manifest path.
    #[must_use]
    pub fn manifest_path(&self) -> &Path {
        &self.manifest_path
    }

    /// Canonical source root declared by the manifest.
    #[must_use]
    pub fn source_root(&self) -> &Path {
        &self.source_root
    }

    /// Canonical source roots of transitive include dependencies.
    #[must_use]
    pub fn dependency_source_roots(&self) -> &[PathBuf] {
        &self.dependency_source_roots
    }

    /// All .nss sources visible in the resolved package graph.
    #[must_use]
    pub fn source_paths(&self) -> &[PathBuf] {
        &self.source_paths
    }

    /// Exact dependency macro snapshot selected and preprocessed by nwpkg
    /// authority. The snapshot is immutable and contains the same bundles
    /// and token streams used by the strict compiler.
    #[must_use]
    pub fn dependency_macro_snapshot(&self) -> &DependencyMacroSnapshot {
        &self.dependency_macro_snapshot
    }

    /// Validation error captured while checking dependency macro candidates.
    #[must_use]
    pub fn dependency_macro_error(&self) -> Option<&str> {
        self.dependency_macro_error.as_deref()
    }

    /// Status of automatically discovered game builtin roots.
    #[must_use]
    pub const fn builtin_status(&self) -> &BuiltinStatus {
        &self.builtin_status
    }
}

/// Result of offline game-builtin discovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuiltinStatus {
    /// No configured or automatically discoverable game root was available.
    Unavailable,
    /// A game root was found without network or mutation.
    Available {
        /// Canonical root that can be used by a compiler-backed resolver.
        root:   PathBuf,
        /// Read-only materialized nwscript.nss source.
        source: PathBuf,
    },
}

/// Immutable event-generation facts for one package snapshot.
///
/// The event dispatcher macro remains the authority for registrations, ordering
/// relations, handler ranges, and diagnostics. nwlsp stores its result once per
/// project refresh so root-specific semantic queries do not repeatedly re-run
/// package-wide event expansion.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EventSnapshot {
    plan:               Option<EventProjectPlan>,
    generated_source:   Option<Vec<u8>>,
    initializer_source: Option<Vec<u8>>,
    generated_name:     Option<String>,
    initializer_name:   Option<String>,
    definitions:        Vec<EventLanguageDefinition>,
    schemas:            Vec<EventLanguageSchema>,
    diagnostic:         Option<CompilerDiagnostic>,
}

impl EventSnapshot {
    /// Canonical event registrations, lanes, includes, and relations.
    #[must_use]
    pub fn plan(&self) -> Option<&EventProjectPlan> {
        self.plan.as_ref()
    }

    /// Generated dispatcher source bytes, when the package has event output.
    #[must_use]
    pub fn generated_source(&self) -> Option<&[u8]> {
        self.generated_source.as_deref()
    }

    /// Generated initializer source bytes, when the package has event output.
    #[must_use]
    pub fn initializer_source(&self) -> Option<&[u8]> {
        self.initializer_source.as_deref()
    }

    /// Logical generated dispatcher name.
    #[must_use]
    pub fn generated_name(&self) -> Option<&str> {
        self.generated_name.as_deref()
    }

    /// Logical generated initializer name.
    #[must_use]
    pub fn initializer_name(&self) -> Option<&str> {
        self.initializer_name.as_deref()
    }

    /// Source-addressable event handler definitions from the canonical event
    /// project plan.
    #[must_use]
    pub fn definitions(&self) -> &[EventLanguageDefinition] {
        &self.definitions
    }

    /// Authored event schemas visible through the package/dependency session.
    #[must_use]
    pub fn schemas(&self) -> &[EventLanguageSchema] {
        &self.schemas
    }

    /// Returns an event handler definition at an exact physical source
    /// location.
    #[must_use]
    pub fn definition_at(&self, path: &Path, offset: usize) -> Option<&EventLanguageDefinition> {
        self.definitions.iter().find(|definition| {
            nwscript::physical_sources_equal(&definition.range.path, path)
                && offset >= definition.range.start_offset
                && offset < definition.range.end_offset
        })
    }

    /// Package-authority diagnostic when event analysis could not complete.
    #[must_use]
    pub fn diagnostic(&self) -> Option<&CompilerDiagnostic> {
        self.diagnostic.as_ref()
    }

    /// Whether the authority produced a complete event plan.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.plan.as_ref().is_some_and(|plan| plan.complete)
    }
}

impl BuiltinStatus {
    /// Returns the canonical game installation root, when available.
    #[must_use]
    pub fn root(&self) -> Option<&Path> {
        match self {
            Self::Unavailable => None,
            Self::Available {
                root, ..
            } => Some(root),
        }
    }

    /// Returns the materialized builtin source, when available.
    #[must_use]
    pub fn source(&self) -> Option<&Path> {
        match self {
            Self::Unavailable => None,
            Self::Available {
                source, ..
            } => Some(source),
        }
    }
}

/// Project and all of its physical and contextual source identities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    id:              ProjectId,
    kind:            ProjectKind,
    root:            PathBuf,
    source_root:     PathBuf,
    builtin_status:  BuiltinStatus,
    event_snapshot:  EventSnapshot,
    package:         Option<PackageInfo>,
    files:           Vec<FileId>,
    generated_files: Vec<FileId>,
    roots:           Vec<CompilationRoot>,
    file_contexts:   BTreeMap<FileId, Vec<CompilationRootId>>,
}

impl Project {
    /// Stable project identity.
    #[must_use]
    pub const fn id(&self) -> ProjectId {
        self.id
    }

    /// Ownership kind.
    #[must_use]
    pub const fn kind(&self) -> ProjectKind {
        self.kind
    }

    /// Package root, or the directory containing a detached source.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Include lookup root for this project.
    #[must_use]
    pub fn source_root(&self) -> &Path {
        &self.source_root
    }

    /// Status of the automatically discovered game builtin source.
    ///
    /// This belongs to the project rather than only to [`PackageInfo`]: a
    /// detached source still needs the same canonical builtin context.
    #[must_use]
    pub const fn builtin_status(&self) -> &BuiltinStatus {
        &self.builtin_status
    }

    /// Package-wide event registrations and generated definitions.
    #[must_use]
    pub const fn event_snapshot(&self) -> &EventSnapshot {
        &self.event_snapshot
    }

    /// Package metadata when this is a manifest-owned project.
    #[must_use]
    pub fn package(&self) -> Option<&PackageInfo> {
        self.package.as_ref()
    }

    /// Physical files retained by this project.
    #[must_use]
    pub fn files(&self) -> &[FileId] {
        &self.files
    }

    /// Generated dispatcher/initializer files materialized for this project.
    ///
    /// These are ordinary read-only VFS files backed by the content-addressed
    /// source cache, so protocol adapters can expose their URIs and symbols
    /// without treating generated output as an in-memory special case.
    #[must_use]
    pub fn generated_files(&self) -> &[FileId] {
        &self.generated_files
    }

    /// Every flattened compilation-root context.
    #[must_use]
    pub fn compilation_roots(&self) -> &[CompilationRoot] {
        &self.roots
    }

    /// Returns every context in which a physical file participates.
    #[must_use]
    pub fn contexts_for_file(&self, file_id: FileId) -> &[CompilationRootId] {
        self.file_contexts
            .get(&file_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
}

/// Immutable project graph snapshot.
#[derive(Debug, Clone, Default)]
pub struct ProjectSnapshot {
    projects:    Arc<BTreeMap<ProjectId, Project>>,
    paths:       Arc<BTreeMap<PathBuf, ProjectId>>,
    diagnostics: Arc<BTreeMap<PathBuf, Vec<ProjectDiagnostic>>>,
    revision:    u64,
}

impl ProjectSnapshot {
    /// Returns the project graph revision.
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Looks up a project by stable identity.
    #[must_use]
    pub fn project(&self, project_id: ProjectId) -> Option<&Project> {
        self.projects.get(&project_id)
    }

    /// Returns all projects in stable identity order.
    pub fn projects(&self) -> impl Iterator<Item = &Project> {
        self.projects.values()
    }

    /// Returns package/project diagnostics in deterministic path order.
    pub fn diagnostics(&self) -> impl Iterator<Item = &ProjectDiagnostic> {
        self.diagnostics.values().flatten()
    }

    /// Returns diagnostics which affect an NSS document at `path`.
    ///
    /// A package-resolution failure can be associated with a lockfile or a
    /// cached dependency rather than the source currently being edited. Such
    /// a diagnostic is still visible to every source under its owning root.
    #[must_use]
    pub fn diagnostics_for_path(&self, path: &Path) -> Vec<ProjectDiagnostic> {
        let Ok(path) = normalized_path(path) else {
            return Vec::new();
        };
        self.diagnostics()
            .filter(|diagnostic| diagnostic.applies_to(&path))
            .cloned()
            .collect()
    }

    /// Finds the project whose identity path contains a source path.
    #[must_use]
    pub fn project_for_path(&self, path: &Path) -> Option<&Project> {
        let normalized = normalized_path(path).ok()?;
        self.paths
            .iter()
            .filter(|(root, _)| normalized.starts_with(root))
            .max_by_key(|(root, _)| root.components().count())
            .and_then(|(_, project_id)| self.projects.get(project_id))
    }
}

/// Stable, protocol-neutral diagnostic emitted while resolving a project.
///
/// The source/package graph remains usable when a package refresh fails. The
/// diagnostic identifies both the path that triggered the failure and the
/// owning root so protocol adapters can publish it for affected NSS files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectDiagnostic {
    path:    PathBuf,
    root:    PathBuf,
    code:    String,
    message: String,
}

impl ProjectDiagnostic {
    /// Path reported by the authority, or the discovered source path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Project root associated with this diagnostic.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Stable diagnostic code.
    #[must_use]
    pub fn code(&self) -> &str {
        &self.code
    }

    /// Human-readable authority diagnostic.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    fn applies_to(&self, path: &Path) -> bool {
        path == self.path || path.starts_with(&self.root)
    }
}

/// Errors while discovering package or detached projects.
#[derive(Debug)]
pub enum ProjectError {
    /// VFS path or update failure.
    Vfs(VfsError),
    /// Package resolution failure reported by nwpkg.
    Package(nwpkg::NwpkgError),
    /// A source needed for detached analysis could not be loaded.
    Source {
        /// Source path that could not be loaded or resolved.
        path:    PathBuf,
        /// Underlying source-loading detail.
        message: String,
    },
    /// The operation was cancelled.
    Cancelled,
}

impl fmt::Display for ProjectError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Vfs(error) => error.fmt(formatter),
            Self::Package(error) => error.fmt(formatter),
            Self::Source {
                path,
                message,
            } => write!(formatter, "{}: {message}", path.display()),
            Self::Cancelled => formatter.write_str("operation cancelled"),
        }
    }
}

impl std::error::Error for ProjectError {}

impl From<VfsError> for ProjectError {
    fn from(error: VfsError) -> Self {
        Self::Vfs(error)
    }
}

impl From<nwpkg::NwpkgError> for ProjectError {
    fn from(error: nwpkg::NwpkgError) -> Self {
        Self::Package(error)
    }
}

/// Mutable project registry used by the analysis host.
#[derive(Debug, Clone, Default)]
pub struct ProjectStore {
    projects:        BTreeMap<ProjectId, Project>,
    identities:      BTreeMap<PathBuf, ProjectId>,
    diagnostics:     BTreeMap<PathBuf, Vec<ProjectDiagnostic>>,
    next_project_id: u32,
    revision:        u64,
}

impl ProjectStore {
    /// Creates an empty project registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Discovers the project owning path, or a synthetic detached project.
    pub fn discover(
        &mut self,
        path: &Path,
        vfs: &mut VirtualFileSystem,
        cancellation: &CancellationToken,
    ) -> Result<ProjectId, ProjectError> {
        check_cancellation(cancellation)?;
        let path = normalized_path(path)?;
        // Resolve packages from the immutable VFS view, not a second direct
        // filesystem read.  This includes both disk snapshots and unsaved
        // overlays: the VFS has already applied overlay precedence and the
        // resulting bytes are the exact source authority visible to the
        // editor.  nwpkg still owns confinement, dependency, and manifest
        // validation; unrelated generated/cache paths are ignored by its
        // workspace-overlay policy.
        let overlays = vfs
            .snapshot()
            .files()
            .filter(|file| is_nss(file.path()))
            .map(|file| (file.path().to_path_buf(), file.bytes().to_vec()))
            .collect::<BTreeMap<_, _>>();
        let overlay_manifest = visible_manifest_for_path(&path, vfs);
        let package_root = overlay_manifest
            .as_ref()
            .map(|(root, _)| root.clone())
            .or(find_project_root_with_cancellation(&path, cancellation)?);
        let project = if let Some((project_root, manifest_bytes)) = overlay_manifest {
            let manifest = nwpkg::parse_project_manifest_bytes_with_cancellation(
                &project_root,
                &manifest_bytes,
                cancellation,
            )?;
            let session = ResolvedPackageSession::open_with_project_root_manifest_and_workspace_overlays_and_dependency_configuration(
                &project_root,
                &manifest,
                &overlays,
                cancellation,
                &DependencyResolverConfiguration::from_environment(),
            )?;
            self.build_package_project(session, vfs, cancellation)?
        } else if package_root.is_some() {
            match ResolvedPackageSession::open_with_workspace_overlays_and_dependency_configuration(
                &path,
                &overlays,
                cancellation,
                &DependencyResolverConfiguration::from_environment(),
            )? {
                Some(session) => self.build_package_project(session, vfs, cancellation)?,
                None => self.build_detached_project(&path, vfs, cancellation)?,
            }
        } else {
            self.build_detached_project(&path, vfs, cancellation)?
        };
        let identity = if project.kind == ProjectKind::Package {
            project.root.clone()
        } else {
            path.clone()
        };

        // Project ownership is exclusive. A source may have been discovered
        // as detached before its manifest appeared; when the package now
        // owns it, remove those stale detached contexts. Conversely, when a
        // manifest disappears, a later source discovery must not leave the
        // invalid package context alongside its synthetic replacement. The
        // VFS owns physical FileIds, so graph removal preserves source and
        // overlay identity.
        let stale_ids = self
            .projects
            .iter()
            .filter_map(|(project_id, existing)| {
                let stale = match project.kind {
                    ProjectKind::Package => {
                        existing.kind == ProjectKind::Detached
                            && path_is_within(&existing.root, &project.root)
                    }
                    ProjectKind::Detached => {
                        existing.kind == ProjectKind::Package
                            && path_is_within(&path, &existing.root)
                    }
                };
                stale.then_some(*project_id)
            })
            .collect::<Vec<_>>();
        let mut ownership_changed = false;
        for stale_id in stale_ids {
            ownership_changed |= self.remove_project(stale_id);
        }

        let project_id = self.identities.get(&identity).copied().unwrap_or_else(|| {
            let project_id = ProjectId::from_raw(self.next_project_id);
            self.next_project_id = self.next_project_id.saturating_add(1);
            self.identities.insert(identity, project_id);
            project_id
        });
        let mut project = project;
        project.id = project_id;
        let project_root_identity = project.root.clone();
        let changed = self.projects.get(&project_id) != Some(&project);
        self.projects.insert(project_id, project);
        if changed || ownership_changed {
            self.revision = self.revision.saturating_add(1);
        }

        // A dependency-owned source update must refresh every already-open
        // package that resolves it.  The dependency package itself is the
        // project just built above; dependent sessions retain their own
        // immutable source/fingerprint/macro snapshots and therefore need a
        // transactional rebuild as well.  Collect roots before recursing so
        // the map can be safely updated by the nested discoveries.
        let dependent_roots = self
            .projects
            .values()
            .filter(|existing| existing.kind == ProjectKind::Package)
            .filter(|existing| existing.root != project_root_identity)
            .filter(|existing| {
                existing.package().is_some_and(|package| {
                    package
                        .dependency_source_roots()
                        .iter()
                        .any(|root| path_is_within(&path, root))
                })
            })
            .map(|existing| existing.root.clone())
            .collect::<Vec<_>>();
        for dependent_root in dependent_roots {
            self.discover(&dependent_root, vfs, cancellation)?;
        }

        // Rebuilding a package can produce a new content-addressed event,
        // builtin, or packed-game source path.  Keep only cache-backed files
        // reachable from the complete current project graph in this mutable
        // VFS.  Immutable snapshots retain their own `Arc` buffers, while
        // the shared on-disk cache remains available to other hosts.
        let retained_generated = self
            .projects
            .values()
            .flat_map(|existing| existing.files().iter().copied())
            .collect::<BTreeSet<_>>();
        vfs.prune_unreferenced_cached_files(&retained_generated);
        Ok(project_id)
    }

    /// Removes the project identity controlled by a deleted physical path.
    ///
    /// Package projects are keyed by their root rather than by individual
    /// source paths, so only a deleted manifest removes one. Detached
    /// projects are keyed by their root source path and are removed when that
    /// source disappears. The VFS itself retains stable IDs for overlays and
    /// snapshots; this only changes project ownership state.
    pub fn forget_path(&mut self, path: &Path) -> Result<bool, ProjectError> {
        let path = normalized_path(path)?;
        let package_ids = self
            .projects
            .iter()
            .filter_map(|(project_id, project)| {
                (project.kind == ProjectKind::Package
                    && project.root.join(nwpkg::PROJECT_MANIFEST_FILENAME) == path)
                    .then_some(*project_id)
            })
            .collect::<Vec<_>>();
        let detached_id = self.identities.get(&path).copied();
        let mut removed = false;
        for project_id in package_ids {
            removed |= self.remove_project(project_id);
        }
        if let Some(project_id) = detached_id {
            removed |= self.remove_project(project_id);
        }
        if removed {
            self.revision = self.revision.saturating_add(1);
        }
        Ok(removed)
    }

    fn remove_project(&mut self, project_id: ProjectId) -> bool {
        let removed = self.projects.remove(&project_id).is_some();
        if removed {
            self.identities
                .retain(|_, identity| *identity != project_id);
        }
        removed
    }

    /// Returns an immutable project graph snapshot.
    #[must_use]
    pub fn snapshot(&self) -> ProjectSnapshot {
        ProjectSnapshot {
            projects:    Arc::new(self.projects.clone()),
            paths:       Arc::new(self.identities.clone()),
            diagnostics: Arc::new(self.diagnostics.clone()),
            revision:    self.revision,
        }
    }

    /// Records a nonfatal package-resolution failure without replacing an
    /// existing valid project graph.
    pub fn record_package_error(&mut self, path: &Path, error: &NwpkgError) {
        let path = normalized_path(path).unwrap_or_else(|_| path.to_path_buf());
        let authority_path = error.path().unwrap_or(&path);
        let authority_path =
            normalized_path(authority_path).unwrap_or_else(|_| authority_path.to_path_buf());
        let root = self
            .projects
            .values()
            .find(|project| path_is_within(&path, &project.root))
            .map(|project| project.root.clone())
            .or_else(|| {
                path.ancestors()
                    .find(|candidate| candidate.join(nwpkg::PROJECT_MANIFEST_FILENAME).is_file())
                    .map(Path::to_path_buf)
            })
            .or_else(|| path.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| path.clone());
        let diagnostic = ProjectDiagnostic {
            path: authority_path,
            root,
            code: package_error_code(error).to_string(),
            message: error.to_string(),
        };
        let changed = self
            .diagnostics
            .get(&path)
            .is_none_or(|entries| entries.len() != 1 || entries.first() != Some(&diagnostic));
        if changed {
            self.diagnostics.insert(path, vec![diagnostic]);
            self.revision = self.revision.saturating_add(1);
        }
    }

    /// Clears package diagnostics associated with a successfully refreshed
    /// path and its owning root.
    pub fn clear_diagnostics_for_path(&mut self, path: &Path) {
        let path = normalized_path(path).unwrap_or_else(|_| path.to_path_buf());
        let root = self
            .projects
            .values()
            .find(|project| path_is_within(&path, &project.root))
            .map(|project| project.root.clone());
        let before = self.diagnostics.len();
        self.diagnostics.retain(|key, diagnostics| {
            let under_root = root.as_ref().is_some_and(|root| path_is_within(key, root));
            if key == &path || under_root {
                return false;
            }
            diagnostics.retain(|diagnostic| {
                !(diagnostic.path == path
                    || root
                        .as_ref()
                        .is_some_and(|root| path_is_within(&diagnostic.root, root)))
            });
            !diagnostics.is_empty()
        });
        if before != self.diagnostics.len() {
            self.revision = self.revision.saturating_add(1);
        }
    }

    /// Returns all retained project diagnostics.
    pub fn diagnostics(&self) -> impl Iterator<Item = &ProjectDiagnostic> {
        self.diagnostics.values().flatten()
    }

    /// Returns a project by stable identity.
    #[must_use]
    pub fn project(&self, project_id: ProjectId) -> Option<&Project> {
        self.projects.get(&project_id)
    }

    /// Returns all projects in stable identity order.
    pub fn projects(&self) -> impl Iterator<Item = &Project> {
        self.projects.values()
    }

    fn build_package_project(
        &self,
        session: ResolvedPackageSession,
        vfs: &mut VirtualFileSystem,
        cancellation: &CancellationToken,
    ) -> Result<Project, ProjectError> {
        let session = Arc::new(session);
        let project_root = session.project_root().to_path_buf();
        let source_root = session.source_root().to_path_buf();
        let dependency_source_roots = session
            .dependencies()
            .iter()
            .map(|dependency| dependency.source_root.clone())
            .collect::<Vec<_>>();
        // Candidate discovery and preprocessing belong to nwpkg.  Capture
        // that immutable authority snapshot once per package refresh; root
        // semantic queries clone it rather than reopening files or repeating
        // dependency selection.
        let (dependency_macro_snapshot, dependency_macro_error) =
            match dependency_macro_snapshot_from_session(&session, cancellation) {
                Ok(snapshot) => {
                    let error = dependency_macro_registry_from_snapshot(&snapshot, cancellation)
                        .err()
                        .map(|error| error.to_string());
                    (snapshot, error)
                }
                Err(error) => (DependencyMacroSnapshot::default(), Some(error.to_string())),
            };
        let event_snapshot = discover_event_snapshot(&session, cancellation);
        let all_paths = session.all_nss_source_paths_with_cancellation(cancellation)?;
        let mut project_paths = session.nss_source_paths_with_cancellation(cancellation)?;
        let mut paths = Vec::new();
        let mut file_ids = Vec::new();
        let mut bytes = BTreeMap::new();
        for (path, contents) in session.sources() {
            check_cancellation(cancellation)?;
            if !is_nss(path) {
                continue;
            }
            let file_id = if session.overlays().contains_key(path) {
                // The package session's overlay map is authoritative for
                // resolution, but must never be written into the VFS disk
                // snapshot.  Reuse an already-open VFS overlay when present;
                // otherwise install the session overlay over any disk base.
                if let Some(file_id) = vfs.file_id(path)
                    && vfs.file(file_id).is_some_and(|file| file.is_overlay())
                {
                    file_id
                } else {
                    vfs.set_overlay(path.clone(), 0, contents.to_vec())?
                        .file_id()
                        .ok_or_else(|| ProjectError::Source {
                            path:    path.clone(),
                            message: "package overlay was rejected as stale".to_string(),
                        })?
                }
            } else {
                // Updating disk bytes while an existing editor overlay is
                // open updates the hidden base snapshot without replacing the
                // visible overlay.
                vfs.set_disk_file(path.clone(), contents.to_vec())?
            };
            paths.push(path.clone());
            file_ids.push(file_id);
            bytes.insert(file_id, contents.to_vec());
        }
        let mut entries = paths.into_iter().zip(file_ids).collect::<Vec<_>>();
        entries.sort_by(|left, right| left.0.cmp(&right.0));
        let (mut paths, mut file_ids): (Vec<_>, Vec<_>) = entries.into_iter().unzip();
        // Generated dispatchers and initializers are ordinary read-only
        // physical sources. Materialize them before root construction so
        // each receives its own semantic context and its authored includes
        // participate in the same canonical flattening rules as package
        // sources. Keeping them only in `Project::files` would expose a URI
        // with no diagnostics, symbols, or navigation.
        let generated_files = materialize_event_sources(&event_snapshot, vfs)?;
        for file_id in &generated_files {
            check_cancellation(cancellation)?;
            let Some(file) = vfs.file(*file_id) else {
                continue;
            };
            let path = file.path().to_path_buf();
            if !paths.contains(&path) {
                paths.push(path.clone());
                file_ids.push(*file_id);
                bytes.insert(*file_id, file.bytes().to_vec());
            }
            if !project_paths.contains(&path) {
                project_paths.push(path);
            }
        }
        let mut game_aliases = HashMap::new();
        materialize_game_include_closure(
            &project_paths,
            &mut paths,
            &mut file_ids,
            &mut bytes,
            &source_root,
            &dependency_source_roots,
            &mut game_aliases,
            vfs,
            cancellation,
        )?;
        let mut roots = build_compilation_roots(
            &project_paths,
            &paths,
            &file_ids,
            &bytes,
            &source_root,
            &dependency_source_roots,
            &game_aliases,
            cancellation,
        )?;
        let builtin_status = discover_builtin_status(vfs);
        let mut files = file_ids;
        attach_builtin_context(&builtin_status, vfs, &mut files, &mut roots);
        files.extend(generated_files.iter().copied());
        files.sort();
        files.dedup();
        let file_contexts = contexts_for_roots(&roots);
        Ok(Project {
            id: ProjectId::from_raw(0),
            kind: ProjectKind::Package,
            root: project_root.clone(),
            source_root: source_root.clone(),
            builtin_status: builtin_status.clone(),
            event_snapshot,
            package: Some(PackageInfo {
                session,
                project_root: project_root.clone(),
                manifest_path: project_root.join(nwpkg::PROJECT_MANIFEST_FILENAME),
                source_root,
                dependency_source_roots,
                source_paths: all_paths,
                dependency_macro_snapshot,
                dependency_macro_error,
                builtin_status,
            }),
            files,
            generated_files,
            roots,
            file_contexts,
        })
    }

    fn build_detached_project(
        &self,
        path: &Path,
        vfs: &mut VirtualFileSystem,
        cancellation: &CancellationToken,
    ) -> Result<Project, ProjectError> {
        let root_file = ensure_vfs_file(path, vfs)?;
        let mut source_paths = BTreeSet::new();
        source_paths.insert(path.to_path_buf());
        let mut pending = vec![path.to_path_buf()];
        while let Some(current) = pending.pop() {
            check_cancellation(cancellation)?;
            let Some(file) = vfs.file_for_path(&current) else {
                continue;
            };
            for include in include_names(&current, file.bytes(), cancellation) {
                let Some(include_path) = resolve_local_include(&current, &include.name, vfs)?
                else {
                    continue;
                };
                if source_paths.insert(include_path.clone()) {
                    pending.push(include_path);
                }
            }
        }
        let mut paths = source_paths.into_iter().collect::<Vec<_>>();
        paths.sort();
        let mut file_ids = Vec::new();
        let mut bytes = BTreeMap::new();
        for source_path in &paths {
            let file_id = ensure_vfs_file(source_path, vfs)?;
            let Some(file) = vfs.file(file_id) else {
                return Err(ProjectError::Source {
                    path:    source_path.clone(),
                    message: "source disappeared while building detached project".to_string(),
                });
            };
            file_ids.push(file_id);
            bytes.insert(file_id, file.bytes().to_vec());
        }
        let mut game_aliases = HashMap::new();
        materialize_game_include_closure(
            &[path.to_path_buf()],
            &mut paths,
            &mut file_ids,
            &mut bytes,
            path.parent().unwrap_or(path),
            &[],
            &mut game_aliases,
            vfs,
            cancellation,
        )?;
        let mut roots = build_one_root(
            root_file,
            &paths,
            &file_ids,
            &bytes,
            path.parent().unwrap_or(path),
            &game_aliases,
            cancellation,
        )?;
        let builtin_status = discover_builtin_status(vfs);
        let mut files = file_ids;
        attach_builtin_context(&builtin_status, vfs, &mut files, &mut roots);
        let generated_files = Vec::new();
        let file_contexts = contexts_for_roots(&roots);
        Ok(Project {
            id: ProjectId::from_raw(0),
            kind: ProjectKind::Detached,
            root: path.parent().unwrap_or(path).to_path_buf(),
            source_root: path.parent().unwrap_or(path).to_path_buf(),
            builtin_status,
            event_snapshot: EventSnapshot::default(),
            package: None,
            files,
            generated_files,
            roots,
            file_contexts,
        })
    }
}

/// Returns the nearest manifest currently visible through the overlay-first
/// VFS, including a manifest which has never existed on disk.
fn visible_manifest_for_path(path: &Path, vfs: &VirtualFileSystem) -> Option<(PathBuf, Vec<u8>)> {
    let start = if path.extension().is_some() {
        path.parent()?
    } else {
        path
    };
    for root in start.ancestors() {
        let manifest_path = root.join(nwpkg::PROJECT_MANIFEST_FILENAME);
        let Some(file) = vfs.file_for_path(&manifest_path) else {
            continue;
        };
        // A closed overlay with no disk backing remains as an empty stable VFS
        // identity. It must not continue controlling project ownership.
        if !file.is_overlay() && file.disk_bytes().is_none() {
            continue;
        }
        return Some((root.to_path_buf(), file.bytes().to_vec()));
    }
    None
}

fn check_cancellation(cancellation: &CancellationToken) -> Result<(), ProjectError> {
    match cancellation.check() {
        Ok(()) => Ok(()),
        Err(_) => Err(ProjectError::Cancelled),
    }
}

fn package_error_code(error: &NwpkgError) -> &'static str {
    let message = error.message().to_ascii_lowercase();
    if message.contains("git dependency")
        && (message.contains("not locked")
            || message.contains("is not cached")
            || (message.contains("cache")
                && (message.contains("failed") || message.contains("unavailable"))))
    {
        return "package.dependency-cache-missing";
    }
    match error.kind() {
        NwpkgErrorKind::NotFound => "package.not-found",
        NwpkgErrorKind::Parse => "package.manifest-invalid",
        NwpkgErrorKind::Validation => "package.invalid",
        NwpkgErrorKind::Io => "package.io",
        NwpkgErrorKind::Cancelled => "package.cancelled",
        _ => "package.error",
    }
}

fn path_is_within(path: &Path, root: &Path) -> bool {
    path == root || path.starts_with(root)
}

fn ensure_vfs_file(path: &Path, vfs: &mut VirtualFileSystem) -> Result<FileId, ProjectError> {
    if let Some(file_id) = vfs.file_id(path) {
        return Ok(file_id);
    }
    vfs.load_disk_file(path).map_err(ProjectError::from)
}

/// Loads missing NSS includes before flattening a root. Open documents, package
/// files and dependencies take precedence over the game installation. Each
/// newly loaded file enters the VFS cache and is scanned for further includes.
fn materialize_game_include_closure(
    root_paths: &[PathBuf],
    paths: &mut Vec<PathBuf>,
    file_ids: &mut Vec<FileId>,
    bytes: &mut BTreeMap<FileId, Vec<u8>>,
    source_root: &Path,
    dependency_roots: &[PathBuf],
    aliases: &mut HashMap<String, FileId>,
    vfs: &mut VirtualFileSystem,
    cancellation: &CancellationToken,
) -> Result<(), ProjectError> {
    let mut lookup = source_lookup(paths, file_ids, source_root, dependency_roots);
    let mut pending = root_paths.to_vec();
    let mut visited = HashSet::new();
    while let Some(path) = pending.pop() {
        check_cancellation(cancellation)?;
        let Some(file_id) = paths
            .iter()
            .zip(file_ids.iter().copied())
            .find_map(|(candidate, file_id)| (candidate == &path).then_some(file_id))
            .or_else(|| vfs.file_id(&path))
        else {
            continue;
        };
        if !visited.insert(file_id) {
            continue;
        }
        let Some(source) = bytes
            .get(&file_id)
            .cloned()
            .or_else(|| vfs.file(file_id).map(|file| file.bytes().to_vec()))
        else {
            continue;
        };
        for include in include_names(&path, &source, cancellation) {
            if resolve_from_lookup(&include.name, &lookup).is_some() {
                if let Some(child) = resolve_from_lookup(&include.name, &lookup)
                    && !visited.contains(&child)
                    && let Some(child_path) = paths.iter().zip(file_ids.iter().copied()).find_map(
                        |(candidate, child_id)| (child_id == child).then_some(candidate.clone()),
                    )
                {
                    pending.push(child_path);
                }
                continue;
            }
            let Some((game_path, game_file_id)) = materialize_game_source(&include.name, vfs)?
            else {
                continue;
            };
            if !paths.iter().any(|candidate| candidate == &game_path) {
                paths.push(game_path.clone());
                file_ids.push(game_file_id);
                if let Some(file) = vfs.file(game_file_id) {
                    bytes.insert(game_file_id, file.bytes().to_vec());
                }
                lookup = source_lookup(paths, file_ids, source_root, dependency_roots);
            }
            let normalized_name = include.name.replace('\\', "/").to_ascii_lowercase();
            lookup.insert(normalized_name.clone(), game_file_id);
            aliases.insert(normalized_name.clone(), game_file_id);
            if Path::new(&normalized_name).extension().is_none() {
                let with_extension = format!("{normalized_name}.nss");
                lookup.insert(with_extension.clone(), game_file_id);
                aliases.insert(with_extension, game_file_id);
            }
            pending.push(game_path);
        }
    }
    Ok(())
}

/// Resolves one packed game script through nwpkg's canonical installation
/// resource manager and materializes it into the VFS source cache.
fn materialize_game_source(
    include_name: &str,
    vfs: &mut VirtualFileSystem,
) -> Result<Option<(PathBuf, FileId)>, ProjectError> {
    let include_name = include_name.replace('\\', "/");
    let include_path = Path::new(&include_name);
    if include_path.is_absolute() || include_path.components().count() != 1 {
        return Ok(None);
    }
    let stem = include_path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default();
    if stem.is_empty()
        || include_path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| !extension.eq_ignore_ascii_case("nss"))
    {
        return Ok(None);
    }
    let Some(shared) = nwpkg::extension::autodetected_install_resman() else {
        return Ok(None);
    };
    let Ok(resref) = ResRef::new(
        stem.to_ascii_lowercase(),
        nwscript::compiler::NW_SCRIPT_SOURCE_RES_TYPE,
    ) else {
        return Ok(None);
    };
    let Ok(mut resman) = shared.lock() else {
        return Ok(None);
    };
    let Some(resource) = resman.get(&resref) else {
        return Ok(None);
    };
    let bytes = resource
        .read_all(CachePolicy::Bypass)
        .map_err(|error| ProjectError::Source {
            path:    PathBuf::from(&include_name),
            message: format!("failed to read packed game source: {error}"),
        })?;
    let logical_name = format!("game/{stem}.nss");
    let (path, file_id) = vfs.materialize_generated_source(logical_name, &bytes)?;
    Ok(Some((path, file_id)))
}

fn materialize_event_sources(
    snapshot: &EventSnapshot,
    vfs: &mut VirtualFileSystem,
) -> Result<Vec<FileId>, ProjectError> {
    let mut files = Vec::new();
    if let (Some(name), Some(bytes)) = (snapshot.generated_name(), snapshot.generated_source()) {
        let (_, file_id) = vfs.materialize_generated_source(format!("{name}.nss"), bytes)?;
        files.push(file_id);
    }
    if let (Some(name), Some(bytes)) = (snapshot.initializer_name(), snapshot.initializer_source())
    {
        let (_, file_id) = vfs.materialize_generated_source(format!("{name}.nss"), bytes)?;
        files.push(file_id);
    }
    files.sort();
    files.dedup();
    Ok(files)
}

fn build_compilation_roots(
    root_paths: &[PathBuf],
    paths: &[PathBuf],
    file_ids: &[FileId],
    bytes: &BTreeMap<FileId, Vec<u8>>,
    source_root: &Path,
    dependency_roots: &[PathBuf],
    aliases: &HashMap<String, FileId>,
    cancellation: &CancellationToken,
) -> Result<Vec<CompilationRoot>, ProjectError> {
    let mut lookup = source_lookup(paths, file_ids, source_root, dependency_roots);
    lookup.extend(
        aliases
            .iter()
            .map(|(name, file_id)| (name.clone(), *file_id)),
    );
    let path_ids = paths
        .iter()
        .zip(file_ids)
        .map(|(path, file_id)| (path, *file_id))
        .collect::<HashMap<_, _>>();
    let mut roots = Vec::with_capacity(root_paths.len());
    for (index, path) in root_paths.iter().enumerate() {
        check_cancellation(cancellation)?;
        let Some(file_id) = path_ids.get(path).copied() else {
            continue;
        };
        let root = source_root_for(path, source_root, dependency_roots);
        roots.push(build_root_with_lookup(
            CompilationRootId::from_raw(u32::try_from(index).unwrap_or(u32::MAX)),
            file_id,
            root,
            paths,
            file_ids,
            bytes,
            &lookup,
            cancellation,
        )?);
    }
    Ok(roots)
}

fn build_one_root(
    root_file: FileId,
    paths: &[PathBuf],
    file_ids: &[FileId],
    bytes: &BTreeMap<FileId, Vec<u8>>,
    source_root: &Path,
    aliases: &HashMap<String, FileId>,
    cancellation: &CancellationToken,
) -> Result<Vec<CompilationRoot>, ProjectError> {
    let mut lookup = source_lookup(paths, file_ids, source_root, &[]);
    lookup.extend(
        aliases
            .iter()
            .map(|(name, file_id)| (name.clone(), *file_id)),
    );
    Ok(vec![build_root_with_lookup(
        CompilationRootId::from_raw(0),
        root_file,
        source_root.to_path_buf(),
        paths,
        file_ids,
        bytes,
        &lookup,
        cancellation,
    )?])
}

fn build_root_with_lookup(
    id: CompilationRootId,
    root_file: FileId,
    source_root: PathBuf,
    paths: &[PathBuf],
    file_ids: &[FileId],
    bytes: &BTreeMap<FileId, Vec<u8>>,
    lookup: &HashMap<String, FileId>,
    cancellation: &CancellationToken,
) -> Result<CompilationRoot, ProjectError> {
    let by_id = file_ids
        .iter()
        .zip(paths)
        .map(|(file_id, path)| (*file_id, path))
        .collect::<HashMap<_, _>>();
    let mut files = Vec::new();
    let mut visited = HashSet::new();
    let mut pending = vec![root_file];
    let mut edges = Vec::new();
    let mut unresolved_includes = Vec::new();
    while let Some(file_id) = pending.pop() {
        check_cancellation(cancellation)?;
        if !visited.insert(file_id) {
            continue;
        }
        files.push(file_id);
        let Some(path) = by_id.get(&file_id) else {
            continue;
        };
        let Some(source) = bytes.get(&file_id) else {
            continue;
        };
        for include in include_names(path, source, cancellation) {
            let Some(child) = resolve_from_lookup(&include.name, lookup) else {
                unresolved_includes.push(UnresolvedInclude {
                    from:         file_id,
                    include_name: include.name,
                    start:        include.start,
                    end:          include.end,
                });
                continue;
            };
            edges.push(IncludeEdge {
                from:         file_id,
                to:           child,
                include_name: include.name,
            });
            pending.push(child);
        }
    }
    files.sort();
    edges.sort_by_key(|edge| (edge.from, edge.to, edge.include_name.clone()));
    unresolved_includes.sort_by_key(|include| {
        (
            include.from,
            include.start,
            include.end,
            include.include_name.clone(),
        )
    });
    Ok(CompilationRoot {
        id,
        root_file,
        source_root,
        files,
        edges,
        unresolved_includes,
    })
}

fn contexts_for_roots(roots: &[CompilationRoot]) -> BTreeMap<FileId, Vec<CompilationRootId>> {
    let mut contexts = BTreeMap::<FileId, Vec<CompilationRootId>>::new();
    for root in roots {
        for file_id in &root.files {
            contexts.entry(*file_id).or_default().push(root.id);
        }
    }
    contexts
}

fn attach_builtin_context(
    status: &BuiltinStatus,
    vfs: &VirtualFileSystem,
    files: &mut Vec<FileId>,
    roots: &mut [CompilationRoot],
) {
    let Some(source) = status.source() else {
        return;
    };
    let Some(file_id) = vfs.file_id(source) else {
        return;
    };
    files.push(file_id);
    files.sort();
    files.dedup();
    for root in roots {
        if !root.files.contains(&file_id) {
            root.files.push(file_id);
            root.files.sort();
        }
    }
}

fn source_lookup(
    paths: &[PathBuf],
    file_ids: &[FileId],
    source_root: &Path,
    dependency_roots: &[PathBuf],
) -> HashMap<String, FileId> {
    let mut lookup = HashMap::new();
    for (path, file_id) in paths.iter().zip(file_ids) {
        if let Ok(relative) = path.strip_prefix(source_root) {
            lookup.insert(
                relative
                    .to_string_lossy()
                    .replace('\\', "/")
                    .to_ascii_lowercase(),
                *file_id,
            );
        }
        for dependency_root in dependency_roots {
            if let Ok(relative) = path.strip_prefix(dependency_root) {
                lookup.insert(
                    relative
                        .to_string_lossy()
                        .replace('\\', "/")
                        .to_ascii_lowercase(),
                    *file_id,
                );
            }
        }
        if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
            lookup.entry(name.to_ascii_lowercase()).or_insert(*file_id);
        }
    }
    lookup
}

fn resolve_from_lookup(name: &str, lookup: &HashMap<String, FileId>) -> Option<FileId> {
    let normalized = name.replace('\\', "/").to_ascii_lowercase();
    lookup.get(&normalized).copied().or_else(|| {
        Path::new(&normalized)
            .extension()
            .is_none()
            .then(|| lookup.get(&format!("{normalized}.nss")).copied())
            .flatten()
    })
}

fn source_root_for(path: &Path, source_root: &Path, dependency_roots: &[PathBuf]) -> PathBuf {
    dependency_roots
        .iter()
        .filter(|root| path.starts_with(root))
        .max_by_key(|root| root.components().count())
        .cloned()
        .or_else(|| {
            path.starts_with(source_root)
                .then(|| source_root.to_path_buf())
        })
        .unwrap_or_else(|| source_root.to_path_buf())
}

fn resolve_local_include(
    current: &Path,
    include_name: &str,
    vfs: &mut VirtualFileSystem,
) -> Result<Option<PathBuf>, ProjectError> {
    let include_name = include_name.replace('\\', "/");
    let relative = Path::new(&include_name);
    if relative.is_absolute()
        || relative
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Ok(None);
    }
    let parent = current.parent().unwrap_or(current);
    let mut candidates = vec![parent.join(relative)];
    if relative.extension().is_none() {
        candidates.push(parent.join(format!("{include_name}.nss")));
    }
    for candidate in candidates {
        let candidate =
            canonicalize_with_missing_suffix(&candidate).map_err(|error| ProjectError::Source {
                path:    candidate.clone(),
                message: error.to_string(),
            })?;
        if let Some(file_id) = vfs.file_id(&candidate) {
            return Ok(Some(
                vfs.file(file_id)
                    .map(|file| file.path().to_path_buf())
                    .unwrap_or(candidate),
            ));
        }
        if let Ok(bytes) = fs::read(&candidate) {
            vfs.set_disk_file(candidate.clone(), bytes)?;
            return Ok(Some(candidate));
        }
        if let Some(found) = find_case_insensitive_sibling(&candidate)?
            && let Ok(bytes) = fs::read(&found)
        {
            vfs.set_disk_file(found.clone(), bytes)?;
            return Ok(Some(found));
        }
    }
    Ok(None)
}

fn find_case_insensitive_sibling(path: &Path) -> Result<Option<PathBuf>, ProjectError> {
    let Some(parent) = path.parent() else {
        return Ok(None);
    };
    let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
        return Ok(None);
    };
    let target = file_name.to_ascii_lowercase();
    let entries = fs::read_dir(parent).map_err(|error| ProjectError::Source {
        path:    parent.to_path_buf(),
        message: error.to_string(),
    })?;
    for entry in entries {
        let entry = entry.map_err(|error| ProjectError::Source {
            path:    parent.to_path_buf(),
            message: error.to_string(),
        })?;
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.to_ascii_lowercase() == target)
        {
            return Ok(Some(entry.path()));
        }
    }
    Ok(None)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct IncludeOccurrence {
    name:  String,
    start: usize,
    end:   usize,
}

fn include_names(
    path: &Path,
    bytes: &[u8],
    cancellation: &CancellationToken,
) -> Vec<IncludeOccurrence> {
    let source_id = SourceId::new(0);
    let source = SourceFile::new(source_id, path.to_string_lossy(), bytes.to_vec());
    let mut lexer = Lexer::new(source_id, source.bytes());
    let Ok(lexed) = lexer.lex_recovering() else {
        return Vec::new();
    };
    if cancellation.is_cancelled() {
        return Vec::new();
    }
    let mut includes = Vec::new();
    let mut index = 0;
    while index < lexed.tokens.len() {
        if let Some(current) = lexed.tokens.get(index)
            && current.kind == TokenKind::Keyword(Keyword::Include)
            && let Some(argument) = lexed.tokens.get(index + 1)
            && argument.kind == TokenKind::String
        {
            includes.push(IncludeOccurrence {
                name:  argument.text.clone(),
                start: argument.span.start,
                end:   argument.span.end,
            });
            index += 2;
        } else {
            index += 1;
        }
    }
    includes
}

fn is_nss(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("nss"))
}

fn discover_builtin_status(vfs: &mut VirtualFileSystem) -> BuiltinStatus {
    // `nwpkg` owns install discovery and the reserved vanilla resource rule.
    // Do not independently probe the installation or allow project files to
    // masquerade as the compiler's implicit language definition here.
    let Some(resource) = nwpkg::extension::autodetected_vanilla_nwscript_resource() else {
        return BuiltinStatus::Unavailable;
    };
    let Ok((source, _file_id)) = vfs.materialize_generated_source("nwscript.nss", resource.bytes())
    else {
        return BuiltinStatus::Unavailable;
    };
    BuiltinStatus::Available {
        root: resource.install_root().to_path_buf(),
        source,
    }
}

fn discover_event_snapshot(
    session: &ResolvedPackageSession,
    cancellation: &CancellationToken,
) -> EventSnapshot {
    match event_language_snapshot_from_session_with_cancellation(session, cancellation) {
        Ok(Some(snapshot)) => EventSnapshot {
            plan:               Some(snapshot.plan),
            generated_source:   Some(snapshot.generated_source),
            initializer_source: Some(snapshot.initializer_source),
            generated_name:     Some(snapshot.generated_name),
            initializer_name:   Some(snapshot.initializer_name),
            definitions:        snapshot.definitions,
            schemas:            snapshot.schemas,
            diagnostic:         None,
        },
        Ok(None) => EventSnapshot::default(),
        Err(error) => EventSnapshot {
            diagnostic: Some(*error),
            ..EventSnapshot::default()
        },
    }
}

/// Discovers one project into a temporary VFS and returns its immutable view.
pub fn discover_project(
    path: &Path,
    vfs: &mut VirtualFileSystem,
    cancellation: &CancellationToken,
) -> Result<(ProjectId, ProjectSnapshot), ProjectError> {
    let mut store = ProjectStore::new();
    let project_id = store.discover(path, vfs, cancellation)?;
    Ok((project_id, store.snapshot()))
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};

    use nwscript::CancellationToken;

    use super::{
        BuiltinStatus, CompilationRoot, CompilationRootId, ProjectKind, ProjectStore,
        attach_builtin_context, build_one_root, contexts_for_roots,
    };
    use crate::vfs::{FileId, VirtualFileSystem};

    #[test]
    fn materialized_game_aliases_become_recursive_include_edges() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let root_path = directory.path().join("main.nss");
        let packed_path = directory.path().join("cache-packed.nss");
        let nested_path = directory.path().join("cache-nested.nss");
        let root_id = FileId::from_raw(1);
        let packed_id = FileId::from_raw(2);
        let nested_id = FileId::from_raw(3);
        let paths = vec![root_path.clone(), packed_path, nested_path];
        let file_ids = vec![root_id, packed_id, nested_id];
        let bytes = BTreeMap::from([
            (
                root_id,
                b"#include \"packed.nss\"\nvoid main() {}\n".to_vec(),
            ),
            (
                packed_id,
                b"#include \"nested.nss\"\nint packed_value;\n".to_vec(),
            ),
            (nested_id, b"int nested_value;\n".to_vec()),
        ]);
        let aliases = HashMap::from([
            ("packed.nss".to_string(), packed_id),
            ("nested.nss".to_string(), nested_id),
        ]);
        let roots = build_one_root(
            root_id,
            &paths,
            &file_ids,
            &bytes,
            directory.path(),
            &aliases,
            &CancellationToken::new(),
        )
        .expect("flatten packed closure");
        let root = roots.first().expect("root");
        assert_eq!(root.files().len(), 3);
        assert!(root.unresolved_includes().is_empty());
        assert_eq!(root.edges().len(), 2);
        assert!(
            root.edges()
                .iter()
                .any(|edge| { edge.include_name == "packed.nss" && edge.to == packed_id })
        );
        assert!(
            root.edges()
                .iter()
                .any(|edge| { edge.include_name == "nested.nss" && edge.to == nested_id })
        );
    }

    #[test]
    fn detached_projects_include_only_reachable_local_sources() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let root = directory.path().join("main.nss");
        std::fs::write(&root, b"#include \"shared.nss\"\nvoid main() {}\n").expect("root source");
        std::fs::write(directory.path().join("shared.nss"), b"int value;\n")
            .expect("reachable include");
        std::fs::write(directory.path().join("unreachable.nss"), b"int unused;\n")
            .expect("unreachable source");

        let mut vfs = VirtualFileSystem::new();
        let mut store = ProjectStore::new();
        let project_id = store
            .discover(&root, &mut vfs, &CancellationToken::new())
            .expect("detached project");
        let project = store.project(project_id).expect("project");
        assert_eq!(project.kind(), ProjectKind::Detached);
        let local_files = project
            .files()
            .iter()
            .filter(|file_id| {
                vfs.file(**file_id)
                    .is_some_and(|file| file.path().starts_with(project.source_root()))
            })
            .count();
        assert_eq!(local_files, 2);
        assert_eq!(project.compilation_roots().len(), 1);
        let local_root_files = project.compilation_roots()[0]
            .files()
            .iter()
            .filter(|file_id| {
                vfs.file(**file_id)
                    .is_some_and(|file| file.path().starts_with(project.source_root()))
            })
            .count();
        assert_eq!(local_root_files, 2);
    }

    #[test]
    fn detached_projects_retain_unresolved_include_occurrences() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let root = directory.path().join("main.nss");
        let source = b"#include \"missing.nss\"\nvoid main() {}\n";
        std::fs::write(&root, source).expect("root source");

        let mut vfs = VirtualFileSystem::new();
        let mut store = ProjectStore::new();
        let project_id = store
            .discover(&root, &mut vfs, &CancellationToken::new())
            .expect("detached project");
        let project = store.project(project_id).expect("project");
        let unresolved = project.compilation_roots()[0].unresolved_includes();
        assert_eq!(unresolved.len(), 1);
        assert_eq!(
            unresolved[0].from,
            project.compilation_roots()[0].root_file()
        );
        assert_eq!(unresolved[0].include_name, "missing.nss");
        assert_eq!(
            &source[unresolved[0].start..unresolved[0].end],
            b"\"missing.nss\""
        );
    }

    #[test]
    fn manifest_appearance_and_disappearance_reassigns_ownership() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let source_directory = directory.path().join("src");
        std::fs::create_dir_all(&source_directory).expect("source directory");
        let source = source_directory.join("main.nss");
        let secondary_source = source_directory.join("secondary.nss");
        std::fs::write(&source, b"void main() {}\n").expect("source");
        std::fs::write(&secondary_source, b"void secondary() {}\n").expect("secondary source");

        let mut vfs = VirtualFileSystem::new();
        let mut store = ProjectStore::new();
        let detached_id = store
            .discover(&source, &mut vfs, &CancellationToken::new())
            .expect("detached project");
        let detached_secondary_id = store
            .discover(&secondary_source, &mut vfs, &CancellationToken::new())
            .expect("secondary detached project");
        let file_id = vfs.file_id(&source).expect("stable file id");
        let secondary_file_id = vfs
            .file_id(&secondary_source)
            .expect("stable secondary file id");
        assert_eq!(store.projects().count(), 2);
        assert_eq!(
            store
                .project(detached_secondary_id)
                .expect("detached project")
                .kind(),
            ProjectKind::Detached
        );

        nwpkg::write_project_manifest(
            directory.path(),
            nwpkg::ProjectKind::Mod,
            "transition",
            "src",
            false,
        )
        .expect("manifest");
        let package_id = store
            .discover(&source, &mut vfs, &CancellationToken::new())
            .expect("package project");
        assert_eq!(store.projects().count(), 1);
        assert!(store.project(detached_id).is_none());
        assert!(store.project(detached_secondary_id).is_none());
        assert_eq!(
            store.project(package_id).expect("package project").kind(),
            ProjectKind::Package
        );
        assert_eq!(vfs.file_id(&source), Some(file_id));
        assert_eq!(vfs.file_id(&secondary_source), Some(secondary_file_id));

        std::fs::remove_file(directory.path().join(nwpkg::PROJECT_MANIFEST_FILENAME))
            .expect("remove manifest");
        let detached_again = store
            .discover(&source, &mut vfs, &CancellationToken::new())
            .expect("detached project after removal");
        assert_eq!(store.projects().count(), 1);
        assert!(store.project(package_id).is_none());
        assert_eq!(
            store
                .project(detached_again)
                .expect("detached project")
                .kind(),
            ProjectKind::Detached
        );
        assert_eq!(vfs.file_id(&source), Some(file_id));
        assert_eq!(vfs.file_id(&secondary_source), Some(secondary_file_id));
    }

    #[test]
    fn cached_builtin_is_a_physical_file_in_each_root_context() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let source = directory.path().join("nwscript.nss");
        let user_source = directory.path().join("main.nss");
        let mut vfs = VirtualFileSystem::new();
        let builtin_id = vfs
            .set_generated_file(&source, b"void PrintInteger(int value);\n".to_vec())
            .expect("builtin source");
        let user_id = vfs
            .set_generated_file(&user_source, b"void main() {}\n".to_vec())
            .expect("user source");
        let mut roots = vec![CompilationRoot {
            id:                  CompilationRootId::from_raw(0),
            root_file:           user_id,
            source_root:         directory.path().to_path_buf(),
            files:               vec![user_id],
            edges:               Vec::new(),
            unresolved_includes: Vec::new(),
        }];
        let status = BuiltinStatus::Available {
            root:   directory.path().to_path_buf(),
            source: source.clone(),
        };
        let mut files = vec![user_id];
        attach_builtin_context(&status, &vfs, &mut files, &mut roots);

        assert_eq!(vfs.file_id(&source), Some(builtin_id));
        assert!(files.contains(&builtin_id));
        assert!(roots[0].files().contains(&builtin_id));
        assert_eq!(
            contexts_for_roots(&roots).get(&builtin_id),
            Some(&vec![roots[0].id()])
        );
    }
}
