//! [`AnalysisHost::analysis`] snapshots the virtual filesystem, projects and
//! Salsa database. Queries run without holding a write lock. Applying a
//! [`Change`] cancels the previous generation and publishes a new snapshot.

// Salsa generates constructors and setters for input fields.  The macro does
// not currently propagate field-level docs to those generated methods, so the
// module permits that narrow generated-item lint while public host APIs below
// remain documented.
#![allow(missing_docs)]

#[cfg(test)]
use std::cell::Cell;
#[cfg(not(test))]
use std::sync::atomic::AtomicU64;
use std::{
    collections::BTreeMap,
    fmt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use nwpkg::extension::DependencyMacroSnapshot;
use nwscript::CancellationToken;
use parking_lot::Mutex;
use salsa::Setter;
use url::Url;

use crate::{
    ide::{
        self, ContentChange, Document, DocumentId, DocumentUpdate, IdeDatabase, IdeError,
        IdeSnapshot, Position, Range as IdeRange, Severity,
    },
    project::{EventSnapshot, Project, ProjectError, ProjectId, ProjectSnapshot, ProjectStore},
    syntax::{self, Parse, SyntaxDiagnosticKind},
    text::{EncodingDiagnosticKind, EncodingError, SourceText, TextPosition, TextRange},
    vfs::{
        FileId, OverlayUpdate, VfsError, VfsFile, VfsSnapshot, VirtualFileSystem, normalized_path,
    },
};

pub(crate) mod call_queries;
pub(crate) mod event_queries;
mod ide_queries;
pub(crate) mod manifest;
mod semantic;

pub use semantic::{
    ExtensionAliasFact, ExtensionEnumFact, ExtensionFacts, ExtensionMacroFact,
    ExtensionVariantFact, RootContextId, RootIncludeEdge, RootInput, RootSemanticContext,
    RootSourceRecord, RootSymbolIndex, RootUnresolvedInclude, SemanticCall, SemanticDefinition,
    SemanticDiagnostic, SemanticMode, SemanticParameter, SemanticQueryStats, SemanticReference,
    SemanticSignature, SemanticSpan,
};

#[cfg(not(test))]
static SOURCE_QUERY_EXECUTIONS: AtomicU64 = AtomicU64::new(0);
#[cfg(not(test))]
static PROJECT_QUERY_EXECUTIONS: AtomicU64 = AtomicU64::new(0);
#[cfg(not(test))]
static PARSE_QUERY_EXECUTIONS: AtomicU64 = AtomicU64::new(0);
#[cfg(not(test))]
static SEMANTIC_CONTEXT_QUERY_EXECUTIONS: AtomicU64 = AtomicU64::new(0);
#[cfg(not(test))]
static SEMANTIC_INDEX_QUERY_EXECUTIONS: AtomicU64 = AtomicU64::new(0);
#[cfg(not(test))]
static SEMANTIC_DIAGNOSTICS_QUERY_EXECUTIONS: AtomicU64 = AtomicU64::new(0);

/// Counts of Salsa query bodies executed by the active instrumentation scope.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct QueryStats {
    /// Source fingerprint query executions.
    pub source_fingerprint:  u64,
    /// Project authority fingerprint query executions.
    pub project_fingerprint: u64,
    /// Lossless CST parse query executions.
    pub parse:               u64,
}

/// Unit tests run concurrently by default. Keep their instrumentation scoped
/// to the calling test thread so an unrelated test cannot make a cache delta
/// appear to be an invalidation. Non-test builds retain process-wide metrics.
#[cfg(test)]
#[derive(Clone, Copy, Default)]
struct TestQueryCounters {
    source_fingerprint:  u64,
    project_fingerprint: u64,
    parse:               u64,
    contexts:            u64,
    indexes:             u64,
    diagnostics:         u64,
}

#[cfg(test)]
thread_local! {
    static TEST_QUERY_COUNTERS: Cell<TestQueryCounters> = Cell::new(TestQueryCounters::default());
}

/// Returns query execution counters for invalidation tests and diagnostics. A
/// cached Salsa query does not increment its corresponding counter. Unit-test
/// builds scope these counters to the calling test thread; regular builds use
/// process-wide counters.
#[must_use]
pub fn query_stats() -> QueryStats {
    #[cfg(test)]
    {
        return TEST_QUERY_COUNTERS.with(|counters| {
            let counters = counters.get();
            QueryStats {
                source_fingerprint:  counters.source_fingerprint,
                project_fingerprint: counters.project_fingerprint,
                parse:               counters.parse,
            }
        });
    }

    #[cfg(not(test))]
    QueryStats {
        source_fingerprint:  SOURCE_QUERY_EXECUTIONS.load(Ordering::Relaxed),
        project_fingerprint: PROJECT_QUERY_EXECUTIONS.load(Ordering::Relaxed),
        parse:               PARSE_QUERY_EXECUTIONS.load(Ordering::Relaxed),
    }
}

pub(crate) fn record_semantic_context_query() {
    #[cfg(test)]
    TEST_QUERY_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        counters.contexts += 1;
        cell.set(counters);
    });
    #[cfg(not(test))]
    SEMANTIC_CONTEXT_QUERY_EXECUTIONS.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn record_semantic_index_query() {
    #[cfg(test)]
    TEST_QUERY_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        counters.indexes += 1;
        cell.set(counters);
    });
    #[cfg(not(test))]
    SEMANTIC_INDEX_QUERY_EXECUTIONS.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn record_semantic_diagnostics_query() {
    #[cfg(test)]
    TEST_QUERY_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        counters.diagnostics += 1;
        cell.set(counters);
    });
    #[cfg(not(test))]
    SEMANTIC_DIAGNOSTICS_QUERY_EXECUTIONS.fetch_add(1, Ordering::Relaxed);
}

/// Returns root semantic query execution counters. Unit-test builds scope
/// these counters to the calling test thread; regular builds use process-wide
/// counters.
#[must_use]
pub fn semantic_query_stats() -> SemanticQueryStats {
    #[cfg(test)]
    {
        return TEST_QUERY_COUNTERS.with(|counters| {
            let counters = counters.get();
            SemanticQueryStats {
                contexts:    counters.contexts,
                indexes:     counters.indexes,
                diagnostics: counters.diagnostics,
            }
        });
    }

    #[cfg(not(test))]
    SemanticQueryStats {
        contexts:    SEMANTIC_CONTEXT_QUERY_EXECUTIONS.load(Ordering::Relaxed),
        indexes:     SEMANTIC_INDEX_QUERY_EXECUTIONS.load(Ordering::Relaxed),
        diagnostics: SEMANTIC_DIAGNOSTICS_QUERY_EXECUTIONS.load(Ordering::Relaxed),
    }
}

fn record_source_fingerprint_query() {
    #[cfg(test)]
    TEST_QUERY_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        counters.source_fingerprint += 1;
        cell.set(counters);
    });
    #[cfg(not(test))]
    SOURCE_QUERY_EXECUTIONS.fetch_add(1, Ordering::Relaxed);
}

fn record_project_fingerprint_query() {
    #[cfg(test)]
    TEST_QUERY_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        counters.project_fingerprint += 1;
        cell.set(counters);
    });
    #[cfg(not(test))]
    PROJECT_QUERY_EXECUTIONS.fetch_add(1, Ordering::Relaxed);
}

fn record_parse_query() {
    #[cfg(test)]
    TEST_QUERY_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        counters.parse += 1;
        cell.set(counters);
    });
    #[cfg(not(test))]
    PARSE_QUERY_EXECUTIONS.fetch_add(1, Ordering::Relaxed);
}

/// Salsa input representing one physical source file at one VFS revision.
///
/// The input deliberately stores exact compiler bytes. Decoding to editor text
/// is a derived query and therefore cannot alter strict compiler input.
#[allow(missing_docs)]
#[salsa::input(debug)]
pub struct SourceInput {
    #[returns(copy)]
    id:      u32,
    #[returns(deref)]
    path:    String,
    #[returns(deref)]
    bytes:   Vec<u8>,
    #[returns(deref)]
    text:    String,
    #[returns(copy)]
    version: u64,
}

/// Salsa input for one project-resolution authority snapshot.
///
/// Its fingerprint is supplied by `ResolvedPackageSession` for package projects
/// and by the detached include graph for synthetic roots. This is separate from
/// physical source inputs so package metadata or dependency changes invalidate
/// project queries without invalidating every unrelated file.
#[salsa::input(debug)]
pub struct ProjectInput {
    #[returns(copy)]
    id:             u32,
    #[returns(deref)]
    fingerprint:    String,
    #[returns(clone)]
    event_snapshot: EventSnapshot,
}

/// Stable content fingerprint used to make fine-grained Salsa invalidation
/// observable without exposing Salsa handles in IDE result types.
#[salsa::tracked(returns(copy))]
fn source_fingerprint(db: &dyn salsa::Database, input: SourceInput) -> u64 {
    record_source_fingerprint_query();
    // FNV-1a is intentionally small and deterministic.  It is a query cache
    // key, not a security hash; source bytes remain the authority.
    let mut hash = 0xcbf29ce484222325_u64;
    for byte in input.bytes(db) {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash ^= input.version(db);
    hash = hash.wrapping_mul(0x100000001b3);
    hash
}

/// Stable query value for a project-resolution fingerprint.
#[salsa::tracked(returns(copy))]
fn project_fingerprint(db: &dyn salsa::Database, input: ProjectInput) -> u64 {
    record_project_fingerprint_query();
    let mut hash = 0xcbf29ce484222325_u64;
    for byte in input.fingerprint(db).as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Tracked package-wide event facts. The project refresh computes the
/// authoritative event plan once; this query makes that immutable snapshot
/// available to all IDE consumers without rerunning generation per root.
#[salsa::tracked(returns(clone))]
fn project_event_snapshot(db: &dyn salsa::Database, input: ProjectInput) -> EventSnapshot {
    input.event_snapshot(db).clone()
}

/// Lossless CST query for one physical source input.
#[salsa::tracked(returns(clone))]
fn parse_source(db: &dyn salsa::Database, input: SourceInput) -> Parse {
    record_parse_query();
    syntax::parse_text(
        nwscript::compiler::SourceId::new(input.id(db)),
        input.text(db).to_owned(),
    )
}

/// Concrete Salsa database used by the host.
#[salsa::db]
#[derive(Clone)]
struct AnalysisDatabase {
    storage: salsa::Storage<Self>,
}

impl Default for AnalysisDatabase {
    fn default() -> Self {
        Self {
            storage: salsa::Storage::new(None),
        }
    }
}

#[salsa::db]
impl salsa::Database for AnalysisDatabase {}

/// One VFS mutation submitted to the analysis host.
#[derive(Debug, Clone)]
enum FileChange {
    Overlay {
        path:    PathBuf,
        version: u64,
        bytes:   Vec<u8>,
    },
    OverlayText {
        path:    PathBuf,
        version: u64,
        source:  SourceText,
    },
    Disk {
        path:  PathBuf,
        bytes: Vec<u8>,
    },
    Generated {
        path:  PathBuf,
        bytes: Vec<u8>,
    },
    Delete {
        path: PathBuf,
    },
    CloseOverlay {
        path:    PathBuf,
        version: u64,
    },
}

/// A transaction applied atomically to the host's VFS and project model.
///
/// Document operations retain their order. A caller can combine a workspace
/// root update, several disk notifications, and one or more overlay changes
/// into a single Salsa revision.
#[derive(Debug, Clone, Default)]
pub struct Change {
    workspace_roots: Option<Vec<PathBuf>>,
    files:           Vec<FileChange>,
    discovery:       Vec<PathBuf>,
}

impl Change {
    /// Creates an empty transaction.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Checks whether this transaction contains no work.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.workspace_roots.is_none() && self.files.is_empty() && self.discovery.is_empty()
    }

    /// Replaces workspace discovery roots.
    #[must_use]
    pub fn with_workspace_roots<I, P>(mut self, roots: I) -> Self
    where
        I: IntoIterator<Item = P>,
        P: Into<PathBuf>,
    {
        self.workspace_roots = Some(roots.into_iter().map(Into::into).collect());
        self
    }

    /// Adds a workspace root replacement to this transaction.
    pub fn set_workspace_roots<I, P>(&mut self, roots: I)
    where
        I: IntoIterator<Item = P>,
        P: Into<PathBuf>,
    {
        self.workspace_roots = Some(roots.into_iter().map(Into::into).collect());
    }

    /// Adds an editor overlay update.
    pub fn set_overlay(&mut self, path: impl Into<PathBuf>, version: u64, bytes: Vec<u8>) {
        self.files.push(FileChange::Overlay {
            path: path.into(),
            version,
            bytes,
        });
    }

    /// Builder form of [`Change::set_overlay`].
    #[must_use]
    pub fn with_overlay(mut self, path: impl Into<PathBuf>, version: u64, bytes: Vec<u8>) -> Self {
        self.set_overlay(path, version, bytes);
        self
    }

    /// Adds an editor overlay retaining the original Unicode editor text.
    ///
    /// Use [`SourceText::from_str_lossy`] when the editor text contains a
    /// scalar outside Windows-1252. The resulting source remains visible to
    /// IDE queries and carries an encoding diagnostic; strict compiler
    /// paths must inspect [`SourceText::diagnostics`] before consuming its
    /// bytes.
    pub fn set_overlay_text(&mut self, path: impl Into<PathBuf>, version: u64, source: SourceText) {
        self.files.push(FileChange::OverlayText {
            path: path.into(),
            version,
            source,
        });
    }

    /// Adds a disk-file notification.
    pub fn set_disk_file(&mut self, path: impl Into<PathBuf>, bytes: Vec<u8>) {
        self.files.push(FileChange::Disk {
            path: path.into(),
            bytes,
        });
    }

    /// Adds a generated/read-only source update.
    pub fn set_generated_file(&mut self, path: impl Into<PathBuf>, bytes: Vec<u8>) {
        self.files.push(FileChange::Generated {
            path: path.into(),
            bytes,
        });
    }

    /// Removes a disk/generated source notification while retaining any
    /// unsaved overlay for the same path.
    pub fn delete_disk_file(&mut self, path: impl Into<PathBuf>) {
        self.files.push(FileChange::Delete {
            path: path.into()
        });
    }

    /// Removes an editor overlay and restores the current disk snapshot.
    pub fn close_overlay(&mut self, path: impl Into<PathBuf>, version: u64) {
        self.files.push(FileChange::CloseOverlay {
            path: path.into(),
            version,
        });
    }

    /// Requests project discovery for a path even when no file bytes changed.
    pub fn discover(&mut self, path: impl Into<PathBuf>) {
        self.discovery.push(path.into());
    }

    /// Builder form of [`Change::discover`].
    #[must_use]
    pub fn with_discovery(mut self, path: impl Into<PathBuf>) -> Self {
        self.discover(path);
        self
    }
}

/// Errors returned by analysis-host changes and snapshots.
#[derive(Debug)]
pub enum AnalysisError {
    /// VFS update or path normalization failure.
    Vfs(VfsError),
    /// Package/detached project discovery failure.
    Project(ProjectError),
    /// A client supplied a negative LSP document version.
    InvalidVersion(i64),
    /// An editor string could not be represented as Windows-1252 source.
    Encoding(EncodingError),
    /// A requested document is not present in the VFS.
    UnknownDocument(DocumentId),
    /// Manifest documents are owned by the UTF-8 package editor adapter and
    /// are never parsed as NWScript.
    ManifestDocument(DocumentId),
    /// The operation was canceled before it could publish a revision.
    Cancelled,
}

impl fmt::Display for AnalysisError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Vfs(error) => error.fmt(formatter),
            Self::Project(error) => error.fmt(formatter),
            Self::InvalidVersion(version) => {
                write!(formatter, "invalid negative document version {version}")
            }
            Self::Encoding(error) => error.fmt(formatter),
            Self::UnknownDocument(document) => write!(formatter, "unknown document {document}"),
            Self::ManifestDocument(document) => {
                write!(
                    formatter,
                    "manifest document is not an NWScript source: {document}"
                )
            }
            Self::Cancelled => formatter.write_str("analysis operation cancelled"),
        }
    }
}

impl std::error::Error for AnalysisError {}

impl From<VfsError> for AnalysisError {
    fn from(error: VfsError) -> Self {
        Self::Vfs(error)
    }
}

impl From<ProjectError> for AnalysisError {
    fn from(error: ProjectError) -> Self {
        Self::Project(error)
    }
}

impl From<EncodingError> for AnalysisError {
    fn from(error: EncodingError) -> Self {
        Self::Encoding(error)
    }
}

/// Mutable owner of VFS, project, and Salsa state.
#[derive(Clone)]
pub struct AnalysisHost {
    state: Arc<Mutex<HostState>>,
}

struct HostState {
    db:             AnalysisDatabase,
    vfs:            VirtualFileSystem,
    projects:       ProjectStore,
    inputs:         BTreeMap<FileId, SourceInput>,
    project_inputs: BTreeMap<ProjectId, ProjectInput>,
    root_inputs:    BTreeMap<RootContextId, RootInput>,
    current_lease:  SnapshotLease,
    generation:     u64,
    cancellation:   CancellationToken,
}

/// Generation-scoped Salsa storage lease.
///
/// A lease owns the cloned storage handle shared by immutable snapshots of a
/// generation. Revoking it makes every outstanding query stale immediately;
/// the handle itself is dropped only once in-flight queries release their
/// guards. This keeps the host database incremental and avoids replacing the
/// entire Salsa database when a snapshot overlaps a write.
#[derive(Clone)]
struct SnapshotLease {
    state: Arc<SnapshotLeaseState>,
}

struct SnapshotLeaseState {
    revoked: AtomicBool,
    active:  AtomicUsize,
    db:      Mutex<Option<AnalysisDatabase>>,
}

struct ActiveSnapshotQuery {
    lease: SnapshotLease,
}

impl SnapshotLease {
    fn new(db: AnalysisDatabase) -> Self {
        Self {
            state: Arc::new(SnapshotLeaseState {
                revoked: AtomicBool::new(false),
                active:  AtomicUsize::new(0),
                db:      Mutex::new(Some(db)),
            }),
        }
    }

    fn is_revoked(&self) -> bool {
        self.state.revoked.load(Ordering::Acquire)
    }

    fn revoke(&self) {
        self.state.revoked.store(true, Ordering::Release);
        self.drop_storage_if_idle();
    }

    fn begin(
        &self,
        cancellation: &CancellationToken,
    ) -> Result<ActiveSnapshotQuery, AnalysisError> {
        if self.is_revoked() || cancellation.is_cancelled() {
            return Err(AnalysisError::Cancelled);
        }
        self.state.active.fetch_add(1, Ordering::AcqRel);
        if self.is_revoked() || cancellation.is_cancelled() {
            self.release();
            return Err(AnalysisError::Cancelled);
        }
        if self.state.db.lock().is_none() {
            self.release();
            return Err(AnalysisError::Cancelled);
        }
        Ok(ActiveSnapshotQuery {
            lease: self.clone(),
        })
    }

    fn db_clone(&self) -> Result<AnalysisDatabase, AnalysisError> {
        self.state
            .db
            .lock()
            .as_ref()
            .cloned()
            .ok_or(AnalysisError::Cancelled)
    }

    fn with_db<R>(
        &self,
        cancellation: &CancellationToken,
        operation: impl FnOnce(&AnalysisDatabase) -> R,
    ) -> Result<R, AnalysisError> {
        let active = self.begin(cancellation)?;
        let db = self.db_clone()?;
        let result = operation(&db);
        drop(db);
        let stale = self.is_revoked() || cancellation.is_cancelled();
        drop(active);
        if stale {
            Err(AnalysisError::Cancelled)
        } else {
            Ok(result)
        }
    }

    fn release(&self) {
        self.state.active.fetch_sub(1, Ordering::AcqRel);
        self.drop_storage_if_idle();
    }

    fn drop_storage_if_idle(&self) {
        if self.is_revoked() && self.state.active.load(Ordering::Acquire) == 0 {
            self.state.db.lock().take();
        }
    }
}

impl Drop for ActiveSnapshotQuery {
    fn drop(&mut self) {
        self.lease.release();
    }
}

impl Default for AnalysisHost {
    fn default() -> Self {
        Self::new()
    }
}

impl AnalysisHost {
    /// Creates an empty analysis host.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(HostState {
                db:             AnalysisDatabase::default(),
                vfs:            VirtualFileSystem::new(),
                projects:       ProjectStore::new(),
                inputs:         BTreeMap::new(),
                project_inputs: BTreeMap::new(),
                root_inputs:    BTreeMap::new(),
                current_lease:  SnapshotLease::new(AnalysisDatabase::default()),
                generation:     0,
                cancellation:   CancellationToken::new(),
            })),
        }
    }

    /// Applies one transaction using a mutable host handle.
    pub fn apply_change(&mut self, change: Change) -> Result<(), AnalysisError> {
        self.apply_change_shared(change)
    }

    /// Applies one transaction through shared ownership.
    ///
    /// This is the method used by [`IdeDatabase`]. The lock is held only while
    /// the transaction mutates VFS/Salsa/project state; snapshots never
    /// retain this lock.
    pub fn apply_change_shared(&self, change: Change) -> Result<(), AnalysisError> {
        let mut state = self.state.lock();
        apply_change_inner(&mut state, change)
    }

    /// Returns an immutable analysis snapshot.
    #[must_use]
    pub fn analysis(&self) -> Analysis {
        let state = self.state.lock();
        Analysis {
            inputs:         Arc::new(state.inputs.clone()),
            project_inputs: Arc::new(state.project_inputs.clone()),
            root_inputs:    Arc::new(state.root_inputs.clone()),
            vfs:            state.vfs.snapshot(),
            projects:       state.projects.snapshot(),
            generation:     state.generation,
            cancellation:   state.cancellation.clone(),
            lease:          state.current_lease.clone(),
        }
    }

    /// Returns the latest published generation.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.state.lock().generation
    }

    /// Cancels the current generation without publishing a change.
    pub fn cancel(&self) {
        let state = self.state.lock();
        state.cancellation.cancel();
        state.current_lease.revoke();
    }

    /// Checks whether the host's current generation has been canceled.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.state.lock().cancellation.is_cancelled()
    }
}

fn apply_change_inner(state: &mut HostState, change: Change) -> Result<(), AnalysisError> {
    // Every mutation revokes the current generation before touching Salsa.
    // Existing snapshots remain immutable, but any expensive query that is
    // still running will finish as `Cancelled` and release its storage lease.
    state.cancellation.cancel();
    state.current_lease.revoke();
    let cancellation = CancellationToken::new();
    state.cancellation = cancellation.clone();

    let result = apply_change_body(state, change, &cancellation);
    // Even a failed package refresh must leave a usable current generation for
    // syntax/VFS queries. The project body restores its last valid graph for
    // nonfatal package errors; this only republishes the shared Salsa lease.
    state.current_lease = SnapshotLease::new(state.db.clone());
    if result.is_err() {
        state.cancellation = CancellationToken::new();
    }
    result
}

fn apply_change_body(
    state: &mut HostState,
    change: Change,
    cancellation: &CancellationToken,
) -> Result<(), AnalysisError> {
    if let Some(roots) = change.workspace_roots {
        state.vfs.set_workspace_roots(roots)?;
    }

    let mut discovery = change.discovery;
    for file_change in change.files {
        cancellation
            .check()
            .map_err(|_error| AnalysisError::Cancelled)?;
        match file_change {
            FileChange::Overlay {
                path,
                version,
                bytes,
            } => {
                if let OverlayUpdate::Applied(_) =
                    state.vfs.set_overlay(path.clone(), version, bytes)?
                {
                    discovery.push(path);
                }
            }
            FileChange::OverlayText {
                path,
                version,
                source,
            } => {
                if let OverlayUpdate::Applied(_) =
                    state
                        .vfs
                        .set_overlay_source_text(path.clone(), version, source)?
                {
                    discovery.push(path);
                }
            }
            FileChange::Disk {
                path,
                bytes,
            } => {
                state.vfs.set_disk_file(path.clone(), bytes)?;
                discovery.push(path);
            }
            FileChange::Generated {
                path,
                bytes,
            } => {
                state.vfs.set_generated_file(path.clone(), bytes)?;
                discovery.push(path);
            }
            FileChange::Delete {
                path,
            } => {
                let had_overlay = state
                    .vfs
                    .file_for_path(&path)
                    .is_some_and(|file| file.is_overlay());
                state.vfs.delete_disk_file(path.clone())?;
                if !had_overlay {
                    state.projects.forget_path(&path)?;
                }
                discovery.push(path);
            }
            FileChange::CloseOverlay {
                path,
                version,
            } => {
                if state.vfs.remove_overlay(&path, version)?.applied() {
                    let manifest_disappeared =
                        path.file_name()
                            .and_then(|name| name.to_str())
                            .is_some_and(|name| {
                                name.eq_ignore_ascii_case(nwpkg::PROJECT_MANIFEST_FILENAME)
                            })
                            && state.vfs.file_for_path(&path).is_some_and(|file| {
                                !file.is_overlay() && file.disk_bytes().is_none()
                            });
                    if manifest_disappeared {
                        state.projects.forget_path(&path)?;
                    }
                    discovery.push(path);
                }
            }
        }
    }

    // A manifest change should rebuild package ownership; ordinary non-NSS
    // files are harmless discovery hints and are ignored by nwpkg when no
    // manifest owns them.
    discovery.sort();
    discovery.dedup();
    let projects_before_discovery = state.projects.clone();
    let mut package_failure = None;
    'discover: for path in discovery {
        cancellation
            .check()
            .map_err(|_error| AnalysisError::Cancelled)?;
        for source_path in project_discovery_paths(&path, &state.vfs) {
            cancellation
                .check()
                .map_err(|_error| AnalysisError::Cancelled)?;
            match state
                .projects
                .discover(&source_path, &mut state.vfs, cancellation)
            {
                Ok(_) => state.projects.clear_diagnostics_for_path(&source_path),
                Err(ProjectError::Package(error))
                    if error.kind() != nwpkg::NwpkgErrorKind::Cancelled =>
                {
                    package_failure = Some((source_path, error));
                    break 'discover;
                }
                Err(ProjectError::Package(_error)) => {
                    return Err(AnalysisError::Cancelled);
                }
                Err(error) => return Err(error.into()),
            }
        }
    }
    if let Some((source_path, error)) = package_failure {
        // Discovery/building is deliberately transactional at the project
        // boundary. VFS bytes remain available for syntax queries, while the
        // last valid package graph is retained until a later refresh succeeds.
        state.projects = projects_before_discovery;
        state.projects.record_package_error(&source_path, &error);
    }

    // Package discovery may have materialized transitive sources.  Synchronize
    // all visible files after discovery so Salsa sees their exact bytes.
    let files = state.vfs.files().collect::<Vec<_>>();
    let db = &mut state.db;
    for file in files {
        upsert_source_input(db, &mut state.inputs, &file);
    }
    let current_projects = state.projects.projects().cloned().collect::<Vec<_>>();
    let current_ids = current_projects
        .iter()
        .map(Project::id)
        .collect::<std::collections::BTreeSet<_>>();
    state
        .project_inputs
        .retain(|project_id, _| current_ids.contains(project_id));
    for project in &current_projects {
        upsert_project_input(db, &mut state.project_inputs, project);
    }
    let current_roots = current_projects
        .iter()
        .flat_map(|project| {
            project.compilation_roots().iter().map(move |root| {
                (
                    RootContextId::new(project.id(), root.id().raw()),
                    project,
                    root,
                )
            })
        })
        .collect::<Vec<_>>();
    let current_root_ids = current_roots
        .iter()
        .map(|(context, _, _)| *context)
        .collect::<std::collections::BTreeSet<_>>();
    state
        .root_inputs
        .retain(|context, _| current_root_ids.contains(context));
    for (context, project, root) in current_roots {
        upsert_root_input(
            db,
            &mut state.root_inputs,
            context,
            project,
            root,
            &state.vfs,
        );
    }
    state.generation = state.generation.saturating_add(1);
    Ok(())
}

fn should_discover(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("nss")
                || extension.eq_ignore_ascii_case("toml")
                || extension.eq_ignore_ascii_case("lock")
        })
}

fn project_discovery_paths(path: &Path, vfs: &VirtualFileSystem) -> Vec<PathBuf> {
    let Ok(path) = normalized_path(path) else {
        return Vec::new();
    };
    if path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("nss"))
    {
        if vfs.file_for_path(&path).is_some() {
            return vec![path];
        }
        let Some(parent) = path.parent() else {
            return Vec::new();
        };
        let mut remaining = vfs
            .files()
            .filter(|file| {
                file.path().starts_with(parent)
                    && file
                        .path()
                        .extension()
                        .and_then(|extension| extension.to_str())
                        .is_some_and(|extension| extension.eq_ignore_ascii_case("nss"))
            })
            .map(|file| file.path().to_path_buf())
            .collect::<Vec<_>>();
        let manifest = parent.join(nwpkg::PROJECT_MANIFEST_FILENAME);
        if vfs.file_for_path(&manifest).is_some() {
            remaining.push(manifest);
        }
        remaining.sort();
        remaining.dedup();
        return remaining;
    }
    if !should_discover(&path) {
        return Vec::new();
    }
    let Some(parent) = path.parent() else {
        return Vec::new();
    };
    let mut sources = vfs
        .files()
        .filter(|file| {
            file.path().starts_with(parent)
                && file
                    .path()
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("nss"))
        })
        .map(|file| file.path().to_path_buf())
        .collect::<Vec<_>>();
    sources.sort();
    sources.dedup();
    sources
}

fn upsert_source_input(
    db: &mut AnalysisDatabase,
    inputs: &mut BTreeMap<FileId, SourceInput>,
    file: &VfsFile,
) {
    let path = file.path().to_string_lossy().into_owned();
    let bytes = file.bytes().to_vec();
    let text = file.text().to_owned();
    let version = file.revision();
    if let Some(input) = inputs.get(&file.id()).copied() {
        if input.id(db) != file.id().raw() {
            input.set_id(db).to(file.id().raw());
        }
        if input.path(db) != path {
            input.set_path(db).to(path);
        }
        if input.bytes(db) != bytes.as_slice() {
            input.set_bytes(db).to(bytes);
        }
        if input.text(db) != text {
            input.set_text(db).to(text);
        }
        if input.version(db) != version {
            input.set_version(db).to(version);
        }
    } else {
        let input = SourceInput::new(db, file.id().raw(), path, bytes, text, version);
        inputs.insert(file.id(), input);
    }
}

fn upsert_project_input(
    db: &mut AnalysisDatabase,
    inputs: &mut BTreeMap<ProjectId, ProjectInput>,
    project: &Project,
) {
    let fingerprint = project_authority_fingerprint(project);
    if let Some(input) = inputs.get(&project.id()).copied() {
        if input.id(db) != project.id().raw() {
            input.set_id(db).to(project.id().raw());
        }
        if input.fingerprint(db) != fingerprint {
            input.set_fingerprint(db).to(fingerprint);
        }
        let event_snapshot = project.event_snapshot().clone();
        if input.event_snapshot(db) != event_snapshot {
            input.set_event_snapshot(db).to(event_snapshot);
        }
    } else {
        let input = ProjectInput::new(
            db,
            project.id().raw(),
            fingerprint,
            project.event_snapshot().clone(),
        );
        inputs.insert(project.id(), input);
    }
}

const DEFAULT_MACRO_CONFIGURATION_ID: &str = "nwlsp.nwscript.default-macros.v1";

fn upsert_root_input(
    db: &mut AnalysisDatabase,
    inputs: &mut BTreeMap<RootContextId, RootInput>,
    context: RootContextId,
    project: &Project,
    root: &crate::project::CompilationRoot,
    vfs: &VirtualFileSystem,
) {
    let mut records = Vec::new();
    for file_id in root.files() {
        let Some(file) = vfs.file(*file_id) else {
            continue;
        };
        let logical_name = root_logical_name(project, root, *file_id, file.path());
        records.push(RootSourceRecord {
            file_id: file.id().raw(),
            path: file.path().to_string_lossy().into_owned(),
            logical_name,
            bytes: file.bytes().to_vec(),
            encoding_valid: file.source_text().diagnostics().is_empty(),
        });
    }
    let root_name = records
        .iter()
        .find(|record| record.file_id == root.root_file().raw())
        .map(|record| record.logical_name.clone())
        .unwrap_or_else(|| root.root_file().to_string());
    let include_edges = root
        .edges()
        .iter()
        .map(|edge| RootIncludeEdge {
            from:         edge.from.raw(),
            to:           edge.to.raw(),
            include_name: edge.include_name.clone(),
        })
        .collect::<Vec<_>>();
    let unresolved_includes = root
        .unresolved_includes()
        .iter()
        .map(|include| RootUnresolvedInclude {
            from:         include.from.raw(),
            include_name: include.include_name.clone(),
            start:        include.start,
            end:          include.end,
        })
        .collect::<Vec<_>>();
    let project_fingerprint = project_authority_fingerprint(project);
    let (macro_snapshot, macro_error) = dependency_macro_inputs(project);
    // The immutable snapshot itself is a tracked Salsa input.  Keep this
    // lightweight configuration identity separate from it; hashing every
    // dependency token stream for every root would reintroduce an
    // O(roots * dependency-bytes) refresh cost without adding invalidation
    // precision.
    let macro_identity = format!("{DEFAULT_MACRO_CONFIGURATION_ID}:{project_fingerprint}");
    if let Some(input) = inputs.get(&context).copied() {
        if input.id(db) != context.raw() {
            input.set_id(db).to(context.raw());
        }
        if input.compilation_root_id(db) != context.root_id() {
            input.set_compilation_root_id(db).to(context.root_id());
        }
        if input.project_id(db) != context.project_id().raw() {
            input.set_project_id(db).to(context.project_id().raw());
        }
        if input.root_file(db) != root.root_file().raw() {
            input.set_root_file(db).to(root.root_file().raw());
        }
        if input.root_name(db) != root_name {
            input.set_root_name(db).to(root_name);
        }
        if input.source_records(db) != records {
            input.set_source_records(db).to(records);
        }
        if input.include_edges(db) != include_edges {
            input.set_include_edges(db).to(include_edges);
        }
        if input.unresolved_includes(db) != unresolved_includes {
            input.set_unresolved_includes(db).to(unresolved_includes);
        }
        if input.project_fingerprint(db) != project_fingerprint {
            input.set_project_fingerprint(db).to(project_fingerprint);
        }
        if input.macro_identity(db) != macro_identity {
            input.set_macro_identity(db).to(macro_identity);
        }
        if input.macro_snapshot(db) != macro_snapshot {
            input.set_macro_snapshot(db).to(macro_snapshot);
        }
        if input.macro_error(db) != macro_error {
            input.set_macro_error(db).to(macro_error);
        }
    } else {
        inputs.insert(
            context,
            RootInput::new(
                db,
                context.raw(),
                context.root_id(),
                context.project_id().raw(),
                root.root_file().raw(),
                root_name,
                records,
                include_edges,
                unresolved_includes,
                project_fingerprint,
                macro_identity,
                macro_snapshot,
                macro_error,
            ),
        );
    }
}

fn dependency_macro_inputs(project: &Project) -> (DependencyMacroSnapshot, String) {
    let Some(package) = project.package() else {
        return (DependencyMacroSnapshot::default(), String::new());
    };
    let snapshot = package.dependency_macro_snapshot().clone();
    let macro_error = package
        .dependency_macro_error()
        .unwrap_or_default()
        .to_string();
    (snapshot, macro_error)
}

fn root_logical_name(
    project: &Project,
    root: &crate::project::CompilationRoot,
    file_id: FileId,
    path: &Path,
) -> String {
    if file_id == root.root_file() {
        return path.to_string_lossy().replace('\\', "/");
    }
    if let Some(edge) = root.edges().iter().find(|edge| edge.to == file_id) {
        return edge.include_name.clone();
    }
    if project
        .builtin_status()
        .source()
        .is_some_and(|source| nwscript::physical_sources_equal(source, path))
    {
        return "nwscript".to_string();
    }
    path.strip_prefix(root.source_root())
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn project_authority_fingerprint(project: &Project) -> String {
    let mut fingerprint = String::new();
    fingerprint.push_str(project.kind().as_str());
    fingerprint.push('\0');
    fingerprint.push_str(&project.root().to_string_lossy());
    fingerprint.push('\0');
    if let Some(root) = project.builtin_status().root() {
        fingerprint.push_str(&root.to_string_lossy());
    }
    fingerprint.push('\0');
    if let Some(source) = project.builtin_status().source() {
        fingerprint.push_str(&source.to_string_lossy());
    }
    fingerprint.push('\0');
    if let Some(package) = project.package() {
        for (path, digest) in package.session().fingerprint() {
            fingerprint.push_str(&path.to_string_lossy());
            fingerprint.push('\0');
            fingerprint.push_str(digest);
            fingerprint.push('\0');
        }
    }
    for root in project.compilation_roots() {
        fingerprint.push_str(&root.root_file().raw().to_string());
        fingerprint.push('\0');
        for file_id in root.files() {
            fingerprint.push_str(&file_id.raw().to_string());
            fingerprint.push(',');
        }
        fingerprint.push('\0');
        for edge in root.edges() {
            fingerprint.push_str(&edge.from.raw().to_string());
            fingerprint.push('>');
            fingerprint.push_str(&edge.to.raw().to_string());
            fingerprint.push(':');
            fingerprint.push_str(&edge.include_name);
            fingerprint.push('\0');
        }
        for include in root.unresolved_includes() {
            fingerprint.push_str(&include.from.raw().to_string());
            fingerprint.push(':');
            fingerprint.push_str(&include.include_name);
            fingerprint.push(':');
            fingerprint.push_str(&include.start.to_string());
            fingerprint.push('-');
            fingerprint.push_str(&include.end.to_string());
            fingerprint.push('\0');
        }
    }
    fingerprint
}

/// Immutable analysis snapshot. It owns no mutable host lock and remains safe
/// to query after a newer generation is published.
#[derive(Clone)]
pub struct Analysis {
    inputs:         Arc<BTreeMap<FileId, SourceInput>>,
    project_inputs: Arc<BTreeMap<ProjectId, ProjectInput>>,
    root_inputs:    Arc<BTreeMap<RootContextId, RootInput>>,
    vfs:            VfsSnapshot,
    projects:       ProjectSnapshot,
    generation:     u64,
    cancellation:   CancellationToken,
    lease:          SnapshotLease,
}

impl fmt::Debug for Analysis {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Analysis")
            .field("generation", &self.generation)
            .field("vfs_revision", &self.vfs.revision())
            .field("project_revision", &self.projects.revision())
            .field("files", &self.vfs.files().count())
            .finish()
    }
}

impl Analysis {
    /// Snapshot generation.
    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    /// Checks whether this snapshot was superseded or explicitly canceled.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancellation.is_cancelled() || self.lease.is_revoked()
    }

    /// Checks this snapshot's cancellation state.
    pub fn check_cancellation(&self) -> Result<(), AnalysisError> {
        if self.is_cancelled() {
            Err(AnalysisError::Cancelled)
        } else {
            Ok(())
        }
    }

    fn with_db<R>(
        &self,
        operation: impl FnOnce(&AnalysisDatabase) -> R,
    ) -> Result<R, AnalysisError> {
        self.lease.with_db(&self.cancellation, operation)
    }

    /// Immutable VFS view.
    #[must_use]
    pub const fn vfs(&self) -> &VfsSnapshot {
        &self.vfs
    }

    /// Immutable project graph view.
    #[must_use]
    pub const fn projects(&self) -> &ProjectSnapshot {
        &self.projects
    }

    /// Looks up a source file by stable VFS identity.
    #[must_use]
    pub fn file(&self, file_id: FileId) -> Option<&VfsFile> {
        self.vfs.file(file_id)
    }

    /// Returns the Salsa fingerprint captured for a source file.
    pub fn source_fingerprint(&self, file_id: FileId) -> Result<Option<u64>, AnalysisError> {
        let input = self.inputs.get(&file_id).copied();
        self.with_db(|db| input.map(|input| source_fingerprint(db, input)))
    }

    /// Returns the Salsa fingerprint for one project authority snapshot.
    pub fn project_fingerprint(&self, project_id: ProjectId) -> Result<Option<u64>, AnalysisError> {
        let input = self.project_inputs.get(&project_id).copied();
        self.with_db(|db| input.map(|input| project_fingerprint(db, input)))
    }

    /// Returns the package-authority event snapshot for one project.
    pub fn event_snapshot(
        &self,
        project_id: ProjectId,
    ) -> Result<Option<EventSnapshot>, AnalysisError> {
        let input = self.project_inputs.get(&project_id).copied();
        self.with_db(|db| input.map(|input| project_event_snapshot(db, input)))
    }

    /// Returns all flattened root contexts represented by this snapshot.
    pub fn root_contexts(&self) -> impl Iterator<Item = RootContextId> + '_ {
        self.root_inputs.keys().copied()
    }

    /// Computes one root-specific semantic context through Salsa.
    pub fn semantic_context(
        &self,
        context: RootContextId,
    ) -> Result<Option<RootSemanticContext>, AnalysisError> {
        self.check_cancellation()?;
        let Some(input) = self.root_inputs.get(&context).copied() else {
            return Ok(None);
        };
        self.with_db(|db| {
            semantic::root_semantic_context_with_cancellation(db, input, &self.cancellation)
                .map(Some)
                .map_err(|_error| AnalysisError::Cancelled)
        })?
    }

    /// Computes one root context while threading a caller-owned canonical
    /// compiler cancellation token through every expensive language phase.
    ///
    /// The ordinary [`Self::semantic_context`] method remains the memoized
    /// Salsa path. Callers handling a cancellable request should use this
    /// additive entry point so cancellation can interrupt compiler-owned
    /// traversal without putting request state into Salsa keys.
    pub fn semantic_context_with_cancellation(
        &self,
        context: RootContextId,
        cancellation: &nwscript::CancellationToken,
    ) -> Result<Option<RootSemanticContext>, AnalysisError> {
        self.check_cancellation()?;
        cancellation
            .check()
            .map_err(|_error| AnalysisError::Cancelled)?;
        let Some(input) = self.root_inputs.get(&context).copied() else {
            return Ok(None);
        };
        let result = self.with_db(|db| {
            semantic::root_semantic_context_with_cancellation(db, input, cancellation)
                .map(Some)
                .map_err(|_error| AnalysisError::Cancelled)
        })?;
        cancellation
            .check()
            .map_err(|_error| AnalysisError::Cancelled)?;
        result
    }

    /// Returns the separately tracked symbol index for one root context.
    pub fn root_symbol_index(
        &self,
        context: RootContextId,
    ) -> Result<Option<RootSymbolIndex>, AnalysisError> {
        self.check_cancellation()?;
        let Some(input) = self.root_inputs.get(&context).copied() else {
            return Ok(None);
        };
        self.with_db(|db| {
            semantic::root_symbol_index_with_cancellation(db, input, &self.cancellation)
                .map(Some)
                .map_err(|_error| AnalysisError::Cancelled)
        })?
    }

    /// Returns separately tracked diagnostics for one root context.
    pub fn root_diagnostics(
        &self,
        context: RootContextId,
    ) -> Result<Option<Vec<SemanticDiagnostic>>, AnalysisError> {
        self.check_cancellation()?;
        let Some(input) = self.root_inputs.get(&context).copied() else {
            return Ok(None);
        };
        self.with_db(|db| {
            semantic::root_diagnostics_with_cancellation(db, input, &self.cancellation)
                .map(Some)
                .map_err(|_error| AnalysisError::Cancelled)
        })?
    }

    /// Returns every contextual semantic result containing one physical file.
    /// Shared includes therefore remain visible in each owning root rather
    /// than being collapsed into one guessed global context.
    pub fn semantic_contexts_for_file(
        &self,
        file_id: FileId,
    ) -> Result<Vec<RootSemanticContext>, AnalysisError> {
        self.with_db(|db| {
            self.root_inputs
                .iter()
                .filter(|(_, input)| {
                    input
                        .source_records(db)
                        .iter()
                        .any(|record| record.file_id == file_id.raw())
                })
                .map(|(_, input)| {
                    semantic::root_semantic_context_with_cancellation(
                        db,
                        *input,
                        &self.cancellation,
                    )
                })
                .collect::<Result<Vec<_>, _>>()
        })?
        .map_err(|_error| AnalysisError::Cancelled)
    }

    /// Computes every root context containing a physical file while threading
    /// the caller's canonical compiler cancellation token.
    pub fn semantic_contexts_for_file_with_cancellation(
        &self,
        file_id: FileId,
        cancellation: &nwscript::CancellationToken,
    ) -> Result<Vec<RootSemanticContext>, AnalysisError> {
        self.check_cancellation()?;
        cancellation
            .check()
            .map_err(|_error| AnalysisError::Cancelled)?;
        let contexts = self.with_db(|db| {
            self.root_inputs
                .iter()
                .filter(|(_, input)| {
                    input
                        .source_records(db)
                        .iter()
                        .any(|record| record.file_id == file_id.raw())
                })
                .map(|(_, input)| {
                    semantic::root_semantic_context_with_cancellation(db, *input, cancellation)
                        .map_err(|_error| AnalysisError::Cancelled)
                })
                .collect::<Result<Vec<_>, _>>()
        })??;
        cancellation
            .check()
            .map_err(|_error| AnalysisError::Cancelled)?;
        Ok(contexts)
    }

    /// Parses the current editor source through the lossless CST.
    pub fn parse(&self, file_id: FileId) -> Result<Parse, AnalysisError> {
        self.check_cancellation()?;
        let input =
            self.inputs.get(&file_id).copied().ok_or_else(|| {
                AnalysisError::UnknownDocument(DocumentId::new(file_id.to_string()))
            })?;
        if self
            .vfs
            .file(file_id)
            .is_some_and(|file| is_manifest_path(file.path()))
        {
            return Err(AnalysisError::ManifestDocument(DocumentId::new(
                file_id.to_string(),
            )));
        }
        self.with_db(|db| parse_source(db, input))
    }

    /// Converts an editor document ID into the canonical physical path.
    pub fn document_path(document: &DocumentId) -> Result<PathBuf, AnalysisError> {
        document_path(document)
    }

    /// Returns syntax/encoding diagnostics for a physical source file.
    pub fn diagnostics_for_file(
        &self,
        file_id: FileId,
    ) -> Result<Vec<ide::Diagnostic>, AnalysisError> {
        self.check_cancellation()?;
        let file = self
            .vfs
            .file(file_id)
            .ok_or_else(|| AnalysisError::UnknownDocument(DocumentId::new(file_id.to_string())))?;
        let parse = self.parse(file_id)?;
        let mut diagnostics = Vec::new();
        for diagnostic in parse.diagnostics() {
            if diagnostic.kind == SyntaxDiagnosticKind::Encoding {
                continue;
            }
            let range = parse.source().utf8_range_to_bytes(diagnostic.range.clone());
            let text_range = parse.source().byte_range_to_position(range);
            diagnostics.push(ide::Diagnostic {
                range:    to_ide_range(text_range),
                severity: Severity::Error,
                code:     diagnostic_code(diagnostic.kind).to_string(),
                message:  diagnostic.message.clone(),
                source:   "nwlsp.syntax".to_string(),
            });
        }
        // Preserve source-encoding diagnostics with the correct coordinate
        // space. Compiler byte offsets and edited Unicode offsets differ.
        for diagnostic in file.source_text().diagnostics() {
            let text_range = match diagnostic.kind {
                EncodingDiagnosticKind::UndefinedByte => file
                    .source_text()
                    .byte_range_to_position(diagnostic.offset..diagnostic.offset.saturating_add(1)),
                EncodingDiagnosticKind::UnrepresentableCharacter => {
                    file.source_text().byte_range_to_position(
                        file.source_text()
                            .utf8_range_to_bytes(diagnostic.offset..diagnostic.offset),
                    )
                }
            };
            diagnostics.push(ide::Diagnostic {
                range:    to_ide_range(text_range),
                severity: Severity::Error,
                code:     match diagnostic.kind {
                    EncodingDiagnosticKind::UndefinedByte => "encoding.undefined-byte",
                    EncodingDiagnosticKind::UnrepresentableCharacter => {
                        "encoding.unrepresentable-character"
                    }
                }
                .to_string(),
                message:  diagnostic.message.clone(),
                source:   "nwlsp.encoding".to_string(),
            });
        }
        for diagnostic in self.projects.diagnostics_for_path(file.path()) {
            diagnostics.push(ide::Diagnostic {
                range:    IdeRange::new(Position::new(0, 0), Position::new(0, 0)),
                severity: Severity::Error,
                code:     diagnostic.code().to_string(),
                message:  diagnostic.message().to_string(),
                source:   "nwlsp.project".to_string(),
            });
        }
        self.check_cancellation()?;
        Ok(diagnostics)
    }
}

impl IdeDatabase for AnalysisHost {
    fn open(
        &self,
        document: Document,
        cancellation: &ide::CancellationToken,
    ) -> Result<(), IdeError> {
        if cancellation.is_canceled() {
            return Err(IdeError("analysis operation cancelled".to_string()));
        }
        let version = valid_version(document.version).map_err(to_ide_error)?;
        let path = document_path(&document.id).map_err(to_ide_error)?;
        let mut change = Change::new();
        if is_manifest_path(&path) {
            // TOML is UTF-8. Keep its exact editor bytes in the overlay so
            // nwpkg receives Unicode manifest text instead of the CP1252
            // projection used by the NWScript source view.
            change.set_overlay(path, version, document.text.into_bytes());
        } else {
            let source = SourceText::from_str_lossy(document.text);
            change.set_overlay_text(path, version, source);
        }
        self.apply_change_shared(change).map_err(to_ide_error)
    }

    fn change(
        &self,
        update: DocumentUpdate,
        cancellation: &ide::CancellationToken,
    ) -> Result<(), IdeError> {
        if cancellation.is_canceled() {
            return Err(IdeError("analysis operation cancelled".to_string()));
        }
        let version = valid_version(update.version).map_err(to_ide_error)?;
        let path = document_path(&update.id).map_err(to_ide_error)?;
        let snapshot = self.analysis();
        if is_manifest_path(&path) {
            let initial = snapshot
                .vfs()
                .file_for_path(&path)
                .map(|file| String::from_utf8_lossy(file.bytes()).into_owned())
                .unwrap_or_default();
            let text = apply_utf8_content_changes(initial, update.changes).map_err(to_ide_error)?;
            let mut change = Change::new();
            change.set_overlay(path, version, text.into_bytes());
            return self.apply_change_shared(change).map_err(to_ide_error);
        }
        let initial = snapshot
            .vfs()
            .file_for_path(&path)
            .map(|file| file.source_text().clone())
            .unwrap_or_else(|| SourceText::from_bytes([]));
        let source = apply_content_changes(initial, update.changes).map_err(to_ide_error)?;
        let mut change = Change::new();
        change.set_overlay_text(path, version, source);
        self.apply_change_shared(change).map_err(to_ide_error)
    }

    fn close(
        &self,
        document: &DocumentId,
        cancellation: &ide::CancellationToken,
    ) -> Result<(), IdeError> {
        if cancellation.is_canceled() {
            return Err(IdeError("analysis operation cancelled".to_string()));
        }
        let path = document_path(document).map_err(to_ide_error)?;
        let version = self
            .analysis()
            .vfs()
            .file_for_path(&path)
            .and_then(VfsFile::client_version)
            .unwrap_or(0);
        let mut change = Change::new();
        change.close_overlay(path, version);
        self.apply_change_shared(change).map_err(to_ide_error)
    }

    fn snapshot(&self) -> Arc<dyn IdeSnapshot> {
        Arc::new(AnalysisHost::analysis(self))
    }
}

fn valid_version(version: i64) -> Result<u64, AnalysisError> {
    u64::try_from(version).map_err(|_error| AnalysisError::InvalidVersion(version))
}

fn apply_content_changes(
    mut source: SourceText,
    changes: Vec<ContentChange>,
) -> Result<SourceText, AnalysisError> {
    for change in changes {
        let replacement = SourceText::from_str_lossy(change.text);
        if let Some(range) = change.range {
            let byte_range = source.position_range_to_bytes(TextRange::new(
                TextPosition::new(range.start.line, range.start.character),
                TextPosition::new(range.end.line, range.end.character),
            ));
            let utf8_range = source.byte_range_to_utf8(byte_range);
            let mut text = source.text().to_owned();
            let start = utf8_range.start.min(text.len());
            let end = utf8_range.end.min(text.len()).max(start);
            text.replace_range(start..end, replacement.text());
            source = SourceText::from_str_lossy(text);
        } else {
            source = replacement;
        }
    }
    Ok(source)
}

fn is_manifest_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case(nwpkg::PROJECT_MANIFEST_FILENAME))
}

fn apply_utf8_content_changes(
    mut text: String,
    changes: Vec<ContentChange>,
) -> Result<String, AnalysisError> {
    for change in changes {
        if let Some(range) = change.range {
            let start = utf8_position_to_offset(&text, range.start);
            let end = utf8_position_to_offset(&text, range.end).max(start);
            text.replace_range(start..end, &change.text);
        } else {
            text = change.text;
        }
    }
    Ok(text)
}

fn utf8_position_to_offset(text: &str, position: Position) -> usize {
    let mut line = 0_u32;
    let mut line_start = 0_usize;
    let mut index = 0_usize;
    let bytes = text.as_bytes();
    while index < text.len() && line < position.line {
        let Some(byte) = bytes.get(index).copied() else {
            break;
        };
        match byte {
            b'\n' => {
                line = line.saturating_add(1);
                line_start = index.saturating_add(1);
                index = index.saturating_add(1);
            }
            b'\r' if bytes.get(index.saturating_add(1)) != Some(&b'\n') => {
                line = line.saturating_add(1);
                line_start = index.saturating_add(1);
                index = index.saturating_add(1);
            }
            _ => {
                let character = text[index..].chars().next().unwrap_or('\0');
                index = index.saturating_add(character.len_utf8());
            }
        }
    }
    let line_end = text[line_start..]
        .find(['\r', '\n'])
        .map_or(text.len(), |end| line_start.saturating_add(end));
    let mut column = 0_u32;
    let mut offset = line_start;
    for (relative, character) in text[line_start..line_end].char_indices() {
        let width = u32::try_from(character.len_utf16()).unwrap_or(u32::MAX);
        if column.saturating_add(width) > position.character {
            break;
        }
        column = column.saturating_add(width);
        offset = line_start
            .saturating_add(relative)
            .saturating_add(character.len_utf8());
    }
    offset.min(line_end)
}

fn document_path(document: &DocumentId) -> Result<PathBuf, AnalysisError> {
    let value = document.as_str();
    if let Ok(url) = Url::parse(value)
        && url.scheme() == "file"
    {
        return url
            .to_file_path()
            .map_err(|()| AnalysisError::UnknownDocument(document.clone()));
    }
    Ok(PathBuf::from(value))
}

fn to_ide_range(range: TextRange) -> IdeRange {
    IdeRange::new(
        Position::new(range.start.line, range.start.utf16_col),
        Position::new(range.end.line, range.end.utf16_col),
    )
}

fn diagnostic_code(kind: SyntaxDiagnosticKind) -> &'static str {
    match kind {
        SyntaxDiagnosticKind::Lexical => "syntax.lexical",
        SyntaxDiagnosticKind::UnmatchedDelimiter => "syntax.unmatched-delimiter",
        SyntaxDiagnosticKind::UnclosedDelimiter => "syntax.unclosed-delimiter",
        SyntaxDiagnosticKind::Encoding => "encoding.invalid-byte",
    }
}

fn to_ide_error(error: AnalysisError) -> IdeError {
    IdeError(error.to_string())
}

#[cfg(test)]
mod tests {
    use salsa::Setter;

    use super::{
        AnalysisDatabase, AnalysisError, AnalysisHost, Change, RootInput, RootSourceRecord,
        RootUnresolvedInclude, query_stats, semantic_query_stats,
    };
    use crate::{
        ide::{ContentChange, Document, DocumentId, DocumentUpdate, IdeDatabase, Position},
        vfs::FileOrigin,
    };

    #[test]
    fn snapshots_are_immutable_and_previous_generation_is_canceled() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("main.nss");
        let mut host = AnalysisHost::new();
        let mut first = Change::new();
        first.set_overlay(path.clone(), 1, b"int value;\n".to_vec());
        host.apply_change(first).expect("first change");
        let snapshot = host.analysis();
        assert_eq!(snapshot.generation(), 1);
        assert_eq!(
            snapshot.vfs().file_for_path(&path).unwrap().bytes(),
            b"int value;\n"
        );

        let mut second = Change::new();
        second.set_overlay(path.clone(), 2, b"int next;\n".to_vec());
        host.apply_change(second).expect("second change");
        assert!(snapshot.is_cancelled());
        assert_eq!(
            snapshot.vfs().file_for_path(&path).unwrap().bytes(),
            b"int value;\n"
        );
        assert_eq!(
            host.analysis().vfs().file_for_path(&path).unwrap().bytes(),
            b"int next;\n"
        );
    }

    #[test]
    fn ide_incremental_changes_use_utf16_positions_and_versions() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("main.nss");
        let document = DocumentId::new(path.to_string_lossy().into_owned());
        let host = AnalysisHost::new();
        let token = crate::ide::CancellationToken::default();
        host.open(
            Document {
                id:      document.clone(),
                version: 1,
                text:    "int value;\n".to_string(),
            },
            &token,
        )
        .expect("open");
        host.change(
            DocumentUpdate {
                id:      document.clone(),
                version: 2,
                changes: vec![ContentChange {
                    range: Some(crate::ide::Range::new(
                        Position::new(0, 4),
                        Position::new(0, 9),
                    )),
                    text:  "next".to_string(),
                }],
            },
            &token,
        )
        .expect("change");
        let snapshot = AnalysisHost::analysis(&host);
        let file = snapshot.vfs().file_for_path(&path).expect("file");
        assert_eq!(file.origin(), FileOrigin::Overlay);
        assert_eq!(file.client_version(), Some(2));
        assert_eq!(file.bytes(), b"int next;\n");
    }

    #[test]
    fn salsa_fingerprint_invalidates_only_changed_content() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let first_path = directory.path().join("first.nss");
        let second_path = directory.path().join("second.nss");
        let mut host = AnalysisHost::new();
        let mut change = Change::new();
        change.set_overlay(first_path.clone(), 1, b"int first;".to_vec());
        change.set_overlay(second_path.clone(), 1, b"int second;".to_vec());
        host.apply_change(change).expect("initial");
        let old = host.analysis();
        let first_id = old.vfs().file_for_path(&first_path).unwrap().id();
        let second_id = old.vfs().file_for_path(&second_path).unwrap().id();
        let first_fingerprint = old
            .source_fingerprint(first_id)
            .unwrap()
            .expect("first source");
        let second_fingerprint = old
            .source_fingerprint(second_id)
            .unwrap()
            .expect("second source");

        let mut update = Change::new();
        update.set_overlay(first_path, 2, b"int changed;".to_vec());
        host.apply_change(update).expect("update");
        let current = host.analysis();
        assert_ne!(
            current.source_fingerprint(first_id).unwrap(),
            Some(first_fingerprint)
        );
        assert_eq!(
            current.source_fingerprint(second_id).unwrap(),
            Some(second_fingerprint)
        );
    }

    #[test]
    fn salsa_parse_query_reuses_unchanged_inputs() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let first_path = directory.path().join("first.nss");
        let second_path = directory.path().join("second.nss");
        let mut host = AnalysisHost::new();
        let mut initial = Change::new();
        initial.set_overlay(first_path.clone(), 1, b"int first;\n".to_vec());
        initial.set_overlay(second_path.clone(), 1, b"int second;\n".to_vec());
        host.apply_change(initial).expect("initial");

        let before = query_stats();
        let snapshot = host.analysis();
        let first_id = snapshot.vfs().file_for_path(&first_path).unwrap().id();
        let second_id = snapshot.vfs().file_for_path(&second_path).unwrap().id();
        snapshot.parse(first_id).expect("first parse");
        snapshot.parse(first_id).expect("cached first parse");
        snapshot.parse(second_id).expect("second parse");
        let after_initial = query_stats();
        assert_eq!(after_initial.parse - before.parse, 2);
        drop(snapshot);

        let mut update = Change::new();
        update.set_overlay(first_path, 2, b"int changed;\n".to_vec());
        host.apply_change(update).expect("update");
        let current = host.analysis();
        current.parse(second_id).expect("unchanged parse");
        current.parse(first_id).expect("changed parse");
        let after_update = query_stats();
        assert_eq!(after_update.parse - after_initial.parse, 1);
    }

    #[test]
    fn revoked_snapshot_cancels_and_preserves_unrelated_salsa_cache() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let changed_path = directory.path().join("changed.nss");
        let stable_path = directory.path().join("stable.nss");
        let mut host = AnalysisHost::new();
        let mut initial = Change::new();
        initial.set_overlay(changed_path.clone(), 1, b"int before;\n".to_vec());
        initial.set_overlay(stable_path.clone(), 1, b"int stable;\n".to_vec());
        host.apply_change(initial).expect("initial");

        let old = host.analysis();
        let changed_id = old.vfs().file_for_path(&changed_path).unwrap().id();
        let stable_id = old.vfs().file_for_path(&stable_path).unwrap().id();
        old.parse(stable_id).expect("seed stable cache");
        let before = query_stats();

        let mut update = Change::new();
        update.set_overlay(changed_path, 2, b"int after;\n".to_vec());
        host.apply_change(update)
            .expect("write while snapshot lives");
        assert!(old.is_cancelled());
        assert!(matches!(
            old.parse(changed_id),
            Err(AnalysisError::Cancelled)
        ));
        assert!(matches!(
            old.source_fingerprint(stable_id),
            Err(AnalysisError::Cancelled)
        ));

        let current = host.analysis();
        current.parse(stable_id).expect("stable root cache");
        current.parse(changed_id).expect("changed root parse");
        let after = query_stats();
        assert_eq!(after.parse - before.parse, 1);
    }

    #[test]
    fn snapshots_can_query_concurrently_with_host_updates() {
        use std::sync::{Arc, Barrier};

        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("concurrent.nss");
        let mut host = AnalysisHost::new();
        let mut initial = Change::new();
        initial.set_overlay(path.clone(), 1, b"int before;\n".to_vec());
        host.apply_change(initial).expect("initial");

        let snapshot = Arc::new(host.analysis());
        let file_id = snapshot.vfs().file_for_path(&path).expect("file").id();
        let barrier = Arc::new(Barrier::new(2));
        let reader_snapshot = Arc::clone(&snapshot);
        let reader_barrier = Arc::clone(&barrier);
        let reader = std::thread::spawn(move || {
            reader_barrier.wait();
            let result = reader_snapshot.parse(file_id);
            result.is_ok() || reader_snapshot.is_cancelled()
        });

        let writer_host = host.clone();
        let writer_barrier = Arc::clone(&barrier);
        let writer = std::thread::spawn(move || {
            writer_barrier.wait();
            let mut update = Change::new();
            update.set_overlay(path, 2, b"int after;\n".to_vec());
            writer_host.apply_change_shared(update).expect("update");
        });

        assert!(reader.join().expect("reader thread"));
        writer.join().expect("writer thread");
        assert_eq!(
            snapshot
                .vfs()
                .file_for_path(&directory.path().join("concurrent.nss"))
                .unwrap()
                .bytes(),
            b"int before;\n"
        );
        assert_eq!(
            host.analysis()
                .vfs()
                .file_for_path(&directory.path().join("concurrent.nss"))
                .unwrap()
                .bytes(),
            b"int after;\n"
        );
    }

    #[test]
    fn root_context_semantics_are_cached_and_keep_physical_identity() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("semantic-root.nss");
        let mut host = AnalysisHost::new();
        let mut change = Change::new();
        change.set_overlay(path.clone(), 1, b"void main() {}\n".to_vec());
        host.apply_change(change).expect("source");
        let snapshot = host.analysis();
        let file_id = snapshot.vfs().file_for_path(&path).expect("file").id();
        let context = snapshot
            .root_contexts()
            .find(|context| {
                snapshot
                    .projects()
                    .project(context.project_id())
                    .is_some_and(|project| {
                        project
                            .compilation_roots()
                            .iter()
                            .any(|root| root.id().raw() == context.root_id())
                    })
            })
            .expect("root context");
        let before = semantic_query_stats();
        let first = snapshot
            .semantic_context(context)
            .expect("semantic query")
            .expect("context");
        let after_first = semantic_query_stats();
        let second = snapshot
            .semantic_context(context)
            .expect("cached semantic query")
            .expect("context");
        let after_second = semantic_query_stats();
        assert_eq!(first, second);
        assert_eq!(after_first.contexts - before.contexts, 1);
        assert_eq!(after_second.contexts, after_first.contexts);
        assert!(first.index.definitions.iter().any(|definition| {
            definition.name == "main"
                && definition
                    .span
                    .is_some_and(|span| span.file_id == Some(file_id.raw()))
        }));
        assert!(
            snapshot
                .semantic_contexts_for_file(file_id)
                .expect("contexts")
                .iter()
                .any(|context| context.context == first.context)
        );
    }

    #[test]
    #[ignore = "requires an installed copy of NWN:EE"]
    fn successful_root_uses_the_discovered_vanilla_builtin_resource() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("without-game-builtins.nss");
        let mut host = AnalysisHost::new();
        let mut change = Change::new();
        change.set_overlay(path.clone(), 1, b"int value;\n".to_vec());
        host.apply_change(change).expect("source");
        let snapshot = host.analysis();
        let project = snapshot
            .projects()
            .project_for_path(&path)
            .expect("detached project");
        let builtin_source = project
            .builtin_status()
            .source()
            .expect("discovered vanilla builtin source");
        let builtin_file = snapshot
            .vfs()
            .file_for_path(builtin_source)
            .expect("materialized vanilla builtin source");
        assert!(project.files().contains(&builtin_file.id()));
        assert!(
            project
                .compilation_roots()
                .iter()
                .all(|root| root.files().contains(&builtin_file.id()))
        );
        let context = snapshot.root_contexts().next().expect("synthetic root");
        let root_input = snapshot.root_inputs[&context];
        let records = snapshot
            .with_db(|db| root_input.source_records(db).to_vec())
            .expect("root records");
        assert!(
            records
                .iter()
                .any(|record| record.logical_name == "nwscript"),
            "root context did not retain the reserved nwscript identity"
        );
        let semantic = snapshot
            .semantic_context(context)
            .expect("semantic query")
            .expect("context");
        assert!(semantic.valid, "vanilla source remains strictly valid");
        assert!(
            semantic
                .diagnostics
                .iter()
                .all(|diagnostic| { diagnostic.code != "environment.game-builtins-unavailable" }),
            "unexpected diagnostics: {:?}",
            semantic.diagnostics
        );
        assert!(semantic.index.definitions.iter().any(|definition| {
            definition.name == "PrintString" && definition.kind == "builtinfunction"
        }));
    }

    #[test]
    fn cancellable_root_query_honors_canonical_token_before_work() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("cancelled-root.nss");
        let mut host = AnalysisHost::new();
        let mut change = Change::new();
        change.set_overlay(path, 1, b"int value;\n".to_vec());
        host.apply_change(change).expect("source");
        let snapshot = host.analysis();
        let context = snapshot.root_contexts().next().expect("synthetic root");
        let cancellation = nwscript::CancellationToken::new();
        cancellation.cancel();
        assert!(matches!(
            snapshot.semantic_context_with_cancellation(context, &cancellation),
            Err(AnalysisError::Cancelled)
        ));
    }

    #[test]
    fn cancellable_root_query_stops_during_large_compiler_phase() {
        use std::{fmt::Write as _, sync::Arc, thread, time::Duration};

        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("large-cancelled-root.nss");
        let mut source = String::with_capacity(8 * 1024 * 1024);
        for index in 0..350_000_u32 {
            writeln!(source, "int value_{index};").expect("append source");
        }
        let mut host = AnalysisHost::new();
        let mut change = Change::new();
        change.set_overlay(path, 1, source.into_bytes());
        host.apply_change(change).expect("source");
        let snapshot = Arc::new(host.analysis());
        let context = snapshot.root_contexts().next().expect("synthetic root");

        let cancellation = nwscript::CancellationToken::new();
        let query_snapshot = Arc::clone(&snapshot);
        let query_cancellation = cancellation.clone();
        let query = thread::spawn(move || {
            query_snapshot.semantic_context_with_cancellation(context, &query_cancellation)
        });
        // The fixture is intentionally large enough that cancellation lands
        // during lossless lexing, extension indexing, or strict analysis on
        // every supported test runner rather than only at the entry check.
        thread::sleep(Duration::from_millis(2));
        cancellation.cancel();
        assert!(matches!(
            query.join().expect("query thread"),
            Err(AnalysisError::Cancelled)
        ));
    }

    #[test]
    fn root_authority_fingerprint_invalidates_without_source_change() {
        let mut db = AnalysisDatabase::default();
        let root = RootInput::new(
            &db,
            1,
            1,
            1,
            1,
            "main.nss".to_string(),
            vec![RootSourceRecord {
                file_id:        1,
                path:           "main.nss".to_string(),
                logical_name:   "main".to_string(),
                bytes:          b"int value;\n".to_vec(),
                encoding_valid: true,
            }],
            Vec::new(),
            Vec::new(),
            "project-fingerprint-a".to_string(),
            "macro-identity-a".to_string(),
            Default::default(),
            String::new(),
        );
        let first = super::semantic::root_semantic_context(&db, root);
        let before = semantic_query_stats();
        root.set_project_fingerprint(&mut db)
            .to("project-fingerprint-b".to_string());
        let second = super::semantic::root_semantic_context(&db, root);
        let after = semantic_query_stats();
        assert_eq!(first.index, second.index);
        assert_eq!(after.contexts - before.contexts, 1);
        // Changing only the macro identity is also an authority change, even
        // when the exact source bytes and package snapshot are unchanged.
        root.set_macro_identity(&mut db)
            .to("macro-identity-b".to_string());
        let _ = super::semantic::root_semantic_context(&db, root);
        let final_stats = semantic_query_stats();
        assert_eq!(final_stats.contexts - after.contexts, 1);
    }

    #[test]
    fn successful_extended_pipeline_keeps_macro_and_builtin_diagnostics() {
        let db = AnalysisDatabase::default();
        let root = RootInput::new(
            &db,
            2,
            2,
            2,
            2,
            "main.nss".to_string(),
            vec![RootSourceRecord {
                file_id:        2,
                path:           "main.nss".to_string(),
                logical_name:   "main".to_string(),
                bytes:          b"int value;\n".to_vec(),
                encoding_valid: true,
            }],
            Vec::new(),
            vec![RootUnresolvedInclude {
                from:         2,
                include_name: "missing.nss".to_string(),
                start:        0,
                end:          11,
            }],
            "project-fingerprint".to_string(),
            "macro-identity".to_string(),
            Default::default(),
            "dependency macro candidate is invalid".to_string(),
        );
        let semantic = super::semantic::root_semantic_context(&db, root);
        assert!(semantic.valid);
        assert!(semantic.diagnostics.iter().any(|diagnostic| {
            diagnostic.code == "extension.macro-registry"
                && diagnostic.message.contains("dependency macro candidate")
        }));
        assert!(
            semantic
                .diagnostics
                .iter()
                .any(|diagnostic| { diagnostic.code == "environment.game-builtins-unavailable" })
        );
        assert!(semantic.diagnostics.iter().any(|diagnostic| {
            diagnostic.code == "include.not-found" && diagnostic.message.contains("missing.nss")
        }));
        let unique = semantic
            .diagnostics
            .iter()
            .map(|diagnostic| {
                (
                    diagnostic.code.clone(),
                    diagnostic.message.clone(),
                    diagnostic
                        .span
                        .map(|span| (span.file_id, span.start, span.end)),
                )
            })
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(unique.len(), semantic.diagnostics.len());
    }

    #[test]
    fn manifest_notifications_refresh_open_source_ownership() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let source_directory = directory.path().join("src");
        std::fs::create_dir_all(&source_directory).expect("source directory");
        let source = source_directory.join("main.nss");
        let manifest = directory.path().join(nwpkg::PROJECT_MANIFEST_FILENAME);
        std::fs::write(&source, b"void main() {}\n").expect("source");

        let mut host = AnalysisHost::new();
        let mut open = Change::new();
        open.set_overlay(source.clone(), 1, b"void main() {}\n".to_vec());
        host.apply_change(open).expect("detached source");
        assert_eq!(
            host.analysis()
                .projects()
                .projects()
                .next()
                .expect("detached project")
                .kind(),
            crate::project::ProjectKind::Detached
        );

        nwpkg::write_project_manifest(
            directory.path(),
            nwpkg::ProjectKind::Mod,
            "analysis-transition",
            "src",
            false,
        )
        .expect("manifest");
        let manifest_bytes = std::fs::read(&manifest).expect("manifest bytes");
        std::fs::remove_file(&manifest).expect("remove disk manifest");
        let mut appeared = Change::new();
        // The package appears from an overlay-only manifest. This is the
        // ownership transition used by an editor before the first save.
        appeared.set_overlay(manifest.clone(), 1, manifest_bytes);
        host.apply_change(appeared).expect("package ownership");
        assert_eq!(
            host.analysis()
                .projects()
                .projects()
                .next()
                .expect("package project")
                .kind(),
            crate::project::ProjectKind::Package
        );

        let mut disappeared = Change::new();
        disappeared.close_overlay(manifest, 1);
        host.apply_change(disappeared)
            .expect("detached ownership after removal");
        assert_eq!(
            host.analysis()
                .projects()
                .projects()
                .next()
                .expect("detached project")
                .kind(),
            crate::project::ProjectKind::Detached
        );
    }
}
