//! Open edits take precedence over disk files. [`crate::text::SourceText`]
//! preserves characters outside Windows-1252. The VFS reports those characters
//! and marks the compiler buffer as lossy.

use std::{
    collections::{BTreeMap, HashMap},
    fmt, fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use nwscript::utils::canonicalize_with_missing_suffix;
use sha2::{Digest, Sha256};

use crate::text::SourceText;

static CACHE_TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Stable identity for one physical or virtual source file.
///
/// File identifiers are allocated by [`VirtualFileSystem`] and remain stable
/// for the lifetime of that VFS, including while a file changes between disk
/// and overlay state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileId(u32);

impl FileId {
    /// Creates a file identifier from its raw numeric value.
    #[must_use]
    pub const fn from_raw(raw: u32) -> Self {
        Self(raw)
    }

    /// Creates a file identifier from its raw numeric value.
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

impl fmt::Display for FileId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

/// Origin of the bytes currently visible to analysis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileOrigin {
    /// Bytes read from the physical file system.
    Disk,
    /// Unsaved editor bytes taking precedence over disk bytes.
    Overlay,
    /// Generated or installation-backed bytes with no editable disk file.
    Generated,
}

/// Result of trying to apply an overlay update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayUpdate {
    /// The update was accepted and the file now has this identity.
    Applied(FileId),
    /// The update was older than the current document version and was ignored.
    IgnoredStale {
        /// Current monotonic document version.
        current_version: u64,
    },
}

impl OverlayUpdate {
    /// Returns the file ID when the update was applied.
    #[must_use]
    pub const fn file_id(self) -> Option<FileId> {
        match self {
            Self::Applied(file_id) => Some(file_id),
            Self::IgnoredStale {
                ..
            } => None,
        }
    }

    /// Checks whether the update changed the VFS.
    #[must_use]
    pub const fn applied(self) -> bool {
        matches!(self, Self::Applied(_))
    }
}

/// Errors produced while normalizing or updating VFS paths.
#[derive(Debug)]
pub struct VfsError {
    message: String,
}

impl VfsError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for VfsError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for VfsError {}

impl From<std::io::Error> for VfsError {
    fn from(error: std::io::Error) -> Self {
        Self::new(error.to_string())
    }
}

/// Read-only content-addressed storage for packed and generated source files.
///
/// A materialized path is ordinary filesystem data, so protocol layers can
/// expose it through a normal file URI. The final rename is atomic and
/// duplicate writers converge on the same SHA-256 path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceCache {
    root: PathBuf,
}

impl Default for SourceCache {
    fn default() -> Self {
        Self::new(std::env::temp_dir().join("nwlsp-source-cache"))
    }
}

impl SourceCache {
    /// Creates a cache rooted at root.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into()
        }
    }

    /// Returns the cache root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Materializes bytes under a stable SHA-256 filename.
    pub fn materialize(
        &self,
        logical_name: impl AsRef<Path>,
        bytes: &[u8],
    ) -> Result<PathBuf, VfsError> {
        fs::create_dir_all(&self.root)?;
        let mut digest = Sha256::new();
        digest.update(bytes);
        let hash = digest.finalize();
        let stem = hash
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let extension = logical_name
            .as_ref()
            .extension()
            .and_then(|extension| extension.to_str())
            .filter(|extension| !extension.is_empty())
            .unwrap_or("nss");
        let destination = self.root.join(format!("{stem}.{extension}"));
        if destination.is_file() {
            // A cache path is part of the public, ordinary `file:` URI
            // surface.  A previous process (or a user copying a cache) may
            // have left the path writable; restore the cache invariant even
            // when no new write is necessary.
            let mut permissions = fs::metadata(&destination)?.permissions();
            if !permissions.readonly() {
                permissions.set_readonly(true);
                fs::set_permissions(&destination, permissions)?;
            }
            return Ok(destination);
        }

        let temporary = self.root.join(format!(
            ".{stem}.{}.{}.tmp",
            std::process::id(),
            CACHE_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(VfsError::from)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        let mut permissions = fs::metadata(&temporary)?.permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&temporary, permissions)?;
        match fs::rename(&temporary, &destination) {
            Ok(()) => Ok(destination),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                let _ = fs::remove_file(&temporary);
                Ok(destination)
            }
            Err(error) => {
                let _ = fs::remove_file(&temporary);
                Err(error.into())
            }
        }
    }
}

/// Immutable file state exposed by a [`VfsSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VfsFile {
    id:             FileId,
    path:           PathBuf,
    bytes:          Arc<[u8]>,
    source_text:    Arc<SourceText>,
    disk_bytes:     Option<Arc<[u8]>>,
    origin:         FileOrigin,
    version:        u64,
    revision:       u64,
    client_version: Option<u64>,
}

impl VfsFile {
    fn new(
        id: FileId,
        path: PathBuf,
        bytes: Arc<[u8]>,
        disk_bytes: Option<Arc<[u8]>>,
        origin: FileOrigin,
        source_text: Arc<SourceText>,
        version: u64,
        revision: u64,
        client_version: Option<u64>,
    ) -> Self {
        Self {
            id,
            path,
            bytes,
            source_text,
            disk_bytes,
            origin,
            version,
            revision,
            client_version,
        }
    }

    /// Stable file identity.
    #[must_use]
    pub const fn id(&self) -> FileId {
        self.id
    }

    /// Canonical path or stable virtual path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Exact bytes currently visible to analysis.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Exact byte-preserving Unicode view of the current source.
    #[must_use]
    pub fn text(&self) -> &str {
        self.source_text.text()
    }

    /// Reversible source text with byte, UTF-8, and UTF-16 maps.
    #[must_use]
    pub fn source_text(&self) -> &SourceText {
        &self.source_text
    }

    /// Current source origin.
    #[must_use]
    pub const fn origin(&self) -> FileOrigin {
        self.origin
    }

    /// Monotonic document version.
    #[must_use]
    pub const fn version(&self) -> u64 {
        self.version
    }

    /// Internal content revision, independent of a client's document
    /// version. It changes when visible source state or its disk base
    /// changes, so a newer client version with identical text does not force
    /// an unnecessary analysis invalidation.
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Current client overlay version, if this file is overlaid.
    #[must_use]
    pub const fn client_version(&self) -> Option<u64> {
        self.client_version
    }

    /// Returns the last disk snapshot, if one exists.
    #[must_use]
    pub fn disk_bytes(&self) -> Option<&[u8]> {
        self.disk_bytes.as_deref()
    }

    /// Checks whether an unsaved overlay currently shadows disk bytes.
    #[must_use]
    pub const fn is_overlay(&self) -> bool {
        matches!(self.origin, FileOrigin::Overlay)
    }
}

#[derive(Debug, Clone)]
struct FileState {
    id:              FileId,
    path:            PathBuf,
    disk_bytes:      Option<Arc<[u8]>>,
    current_bytes:   Arc<[u8]>,
    source_text:     Arc<SourceText>,
    origin:          FileOrigin,
    version:         u64,
    revision:        u64,
    overlay_version: Option<u64>,
}

impl FileState {
    fn snapshot(&self) -> VfsFile {
        VfsFile::new(
            self.id,
            self.path.clone(),
            Arc::clone(&self.current_bytes),
            self.disk_bytes.clone(),
            self.origin,
            Arc::clone(&self.source_text),
            self.version,
            self.revision,
            self.overlay_version,
        )
    }
}

/// Immutable VFS view suitable for concurrent analysis queries.
#[derive(Debug, Clone, Default)]
pub struct VfsSnapshot {
    files:           Arc<BTreeMap<FileId, VfsFile>>,
    paths:           Arc<HashMap<PathBuf, FileId>>,
    workspace_roots: Arc<Vec<PathBuf>>,
    revision:        u64,
}

impl VfsSnapshot {
    /// Returns the VFS revision from which this snapshot was taken.
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Looks up a file by stable identity.
    #[must_use]
    pub fn file(&self, file_id: FileId) -> Option<&VfsFile> {
        self.files.get(&file_id)
    }

    /// Looks up a file by normalized path.
    #[must_use]
    pub fn file_for_path(&self, path: &Path) -> Option<&VfsFile> {
        let normalized = normalized_path(path).ok()?;
        self.paths
            .get(&normalized)
            .and_then(|file_id| self.files.get(file_id))
    }

    /// Returns the file ID for a normalized path.
    #[must_use]
    pub fn file_id(&self, path: &Path) -> Option<FileId> {
        let normalized = normalized_path(path).ok()?;
        self.paths.get(&normalized).copied()
    }

    /// Returns all files in stable file-ID order.
    pub fn files(&self) -> impl Iterator<Item = &VfsFile> {
        self.files.values()
    }

    /// Returns all configured workspace roots in stable order.
    #[must_use]
    pub fn workspace_roots(&self) -> &[PathBuf] {
        &self.workspace_roots
    }

    /// Returns overlay bytes scoped by canonical path for package resolution.
    #[must_use]
    pub fn overlays(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        self.files
            .values()
            .filter(|file| file.is_overlay())
            .map(|file| (file.path.clone(), file.bytes.to_vec()))
            .collect()
    }
}

/// Mutable overlay-first VFS owned by [`crate::AnalysisHost`].
#[derive(Debug, Clone, Default)]
pub struct VirtualFileSystem {
    files:           BTreeMap<FileId, FileState>,
    paths:           HashMap<PathBuf, FileId>,
    workspace_roots: Vec<PathBuf>,
    next_file_id:    u32,
    revision:        u64,
    source_cache:    SourceCache,
}

impl VirtualFileSystem {
    /// Creates an empty VFS.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the current mutable-state revision.
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Returns the content-addressed cache used for generated sources.
    #[must_use]
    pub const fn source_cache(&self) -> &SourceCache {
        &self.source_cache
    }

    /// Drops generated files from the VFS indexes when the project no longer
    /// references them. Other snapshots and processes may still use the
    /// shared cache files, so they stay on disk.
    pub fn prune_unreferenced_cached_files(
        &mut self,
        retained: &std::collections::BTreeSet<FileId>,
    ) -> Vec<FileId> {
        // VFS paths are normalized through canonicalization, while the cache
        // root may still contain a platform temp-directory symlink (for
        // example `/var` -> `/private/var` on macOS). Normalize both sides
        // before checking ownership.
        let cache_root = fs::canonicalize(self.source_cache.root())
            .unwrap_or_else(|_| self.source_cache.root().to_path_buf());
        let stale = self
            .files
            .iter()
            .filter_map(|(file_id, state)| {
                (state.origin == FileOrigin::Generated
                    && state.disk_bytes.is_none()
                    && !retained.contains(file_id)
                    && state.path.starts_with(&cache_root))
                .then_some((*file_id, state.path.clone()))
            })
            .collect::<Vec<_>>();
        if stale.is_empty() {
            return Vec::new();
        }
        for (file_id, path) in &stale {
            self.paths.remove(path);
            self.files.remove(file_id);
        }
        self.bump_revision();
        stale.into_iter().map(|(file_id, _)| file_id).collect()
    }

    /// Replaces workspace roots after normalizing and sorting them.
    ///
    /// Workspace roots are discovery hints only. A source outside every root
    /// may still be opened explicitly by a client.
    pub fn set_workspace_roots<I, P>(&mut self, roots: I) -> Result<(), VfsError>
    where
        I: IntoIterator<Item = P>,
        P: Into<PathBuf>,
    {
        let mut normalized = roots
            .into_iter()
            .map(|root| normalized_path(&root.into()))
            .collect::<Result<Vec<_>, _>>()?;
        normalized.sort();
        normalized.dedup();
        if normalized != self.workspace_roots {
            self.workspace_roots = normalized;
            self.bump_revision();
        }
        Ok(())
    }

    /// Returns configured workspace roots.
    #[must_use]
    pub fn workspace_roots(&self) -> &[PathBuf] {
        &self.workspace_roots
    }

    /// Reads a physical file and records it as the disk snapshot.
    pub fn load_disk_file(&mut self, path: impl Into<PathBuf>) -> Result<FileId, VfsError> {
        let path = normalized_path(&path.into())?;
        let bytes = fs::read(&path).map_err(|error| {
            VfsError::new(format!("failed to read {}: {error}", path.display()))
        })?;
        self.set_disk_file(path, bytes)
    }

    /// Inserts or replaces a disk snapshot without touching a newer overlay.
    pub fn set_disk_file(
        &mut self,
        path: impl Into<PathBuf>,
        bytes: impl Into<Vec<u8>>,
    ) -> Result<FileId, VfsError> {
        let path = normalized_path(&path.into())?;
        let bytes = Arc::<[u8]>::from(bytes.into());
        let file_id = self.ensure_file(path.clone());
        let state = self
            .files
            .get_mut(&file_id)
            .ok_or_else(|| VfsError::new("VFS lost a file while inserting disk bytes"))?;
        let changed = state.disk_bytes.as_deref() != Some(bytes.as_ref());
        state.disk_bytes = Some(Arc::clone(&bytes));
        if !matches!(state.origin, FileOrigin::Overlay) {
            state.current_bytes = Arc::clone(&bytes);
            state.source_text = Arc::new(SourceText::from_bytes(&bytes));
            state.origin = FileOrigin::Disk;
        }
        if changed {
            state.version = state.version.saturating_add(1);
            state.revision = state.revision.saturating_add(1);
            self.bump_revision();
        }
        Ok(file_id)
    }

    /// Inserts generated or installation-backed bytes without claiming a disk
    /// snapshot.
    pub fn set_generated_file(
        &mut self,
        path: impl Into<PathBuf>,
        bytes: impl Into<Vec<u8>>,
    ) -> Result<FileId, VfsError> {
        let path = normalized_path(&path.into())?;
        let bytes = Arc::<[u8]>::from(bytes.into());
        let file_id = self.ensure_file(path);
        let state = self
            .files
            .get_mut(&file_id)
            .ok_or_else(|| VfsError::new("VFS lost a file while inserting generated bytes"))?;
        if !matches!(state.origin, FileOrigin::Overlay)
            && (state.current_bytes != bytes || state.origin != FileOrigin::Generated)
        {
            state.current_bytes = Arc::clone(&bytes);
            state.source_text = Arc::new(SourceText::from_bytes(&bytes));
            state.origin = FileOrigin::Generated;
            // A generated source supersedes any previous disk source at the
            // same path.  Do not retain that disk snapshot as an invisible
            // second authority: otherwise deleting the generated source
            // would silently discard the generated/disk distinction.
            state.disk_bytes = None;
            state.version = state.version.saturating_add(1);
            state.revision = state.revision.saturating_add(1);
            self.bump_revision();
        }
        Ok(file_id)
    }

    /// Removes the disk/generated base for a path. An active overlay remains
    /// visible and simply loses its hidden disk snapshot; without an overlay
    /// the path is removed from the visible VFS while its old ID remains safe
    /// in already-published snapshots.
    pub fn delete_disk_file(
        &mut self,
        path: impl Into<PathBuf>,
    ) -> Result<Option<FileId>, VfsError> {
        let path = normalized_path(&path.into())?;
        let Some(file_id) = self.paths.get(&path).copied() else {
            return Ok(None);
        };
        let Some(state) = self.files.get_mut(&file_id) else {
            return Ok(None);
        };
        if matches!(state.origin, FileOrigin::Overlay) {
            if state.disk_bytes.take().is_some() {
                state.revision = state.revision.saturating_add(1);
                self.bump_revision();
            }
            return Ok(Some(file_id));
        }
        self.paths.remove(&path);
        self.files.remove(&file_id);
        self.bump_revision();
        Ok(Some(file_id))
    }

    /// Materializes a generated source in the read-only cache and inserts it
    /// into the overlay-first VFS as a generated file.
    pub fn materialize_generated_source(
        &mut self,
        logical_name: impl AsRef<Path>,
        bytes: &[u8],
    ) -> Result<(PathBuf, FileId), VfsError> {
        let path = self.source_cache.materialize(logical_name, bytes)?;
        let file_id = self.set_generated_file(path.clone(), bytes.to_vec())?;
        Ok((path, file_id))
    }

    /// Opens or replaces an editor overlay, ignoring stale client versions.
    pub fn set_overlay(
        &mut self,
        path: impl Into<PathBuf>,
        version: u64,
        bytes: impl Into<Vec<u8>>,
    ) -> Result<OverlayUpdate, VfsError> {
        let bytes = bytes.into();
        self.set_overlay_source_text(path, version, SourceText::from_bytes(bytes))
    }

    /// Opens or replaces an editor overlay while retaining its original Unicode
    /// editor text. `SourceText::from_str_lossy` is the intended caller for
    /// unrepresentable client characters; its diagnostics remain available
    /// through [`VfsFile::source_text`].
    pub fn set_overlay_source_text(
        &mut self,
        path: impl Into<PathBuf>,
        version: u64,
        source_text: SourceText,
    ) -> Result<OverlayUpdate, VfsError> {
        let path = normalized_path(&path.into())?;
        let bytes = Arc::<[u8]>::from(source_text.bytes().to_vec());
        let file_id = self.ensure_file(path);
        let state = self
            .files
            .get_mut(&file_id)
            .ok_or_else(|| VfsError::new("VFS lost a file while inserting overlay bytes"))?;
        if state
            .overlay_version
            .is_some_and(|current| version <= current)
        {
            return Ok(OverlayUpdate::IgnoredStale {
                current_version: state.overlay_version.unwrap_or(0),
            });
        }
        let changed = state.current_bytes != bytes
            || state.source_text.as_ref() != &source_text
            || !matches!(state.origin, FileOrigin::Overlay);
        state.current_bytes = bytes;
        state.source_text = Arc::new(source_text);
        state.origin = FileOrigin::Overlay;
        state.overlay_version = Some(version);
        state.version = version;
        if changed {
            state.revision = state.revision.saturating_add(1);
            self.bump_revision();
        }
        Ok(OverlayUpdate::Applied(file_id))
    }

    /// Closes an editor overlay and restores its disk snapshot, if any.
    pub fn remove_overlay(
        &mut self,
        path: impl Into<PathBuf>,
        version: u64,
    ) -> Result<OverlayUpdate, VfsError> {
        let path = normalized_path(&path.into())?;
        let Some(file_id) = self.paths.get(&path).copied() else {
            return Ok(OverlayUpdate::IgnoredStale {
                current_version: 0
            });
        };
        let state = self
            .files
            .get_mut(&file_id)
            .ok_or_else(|| VfsError::new("VFS lost a file while closing overlay"))?;
        if state.overlay_version.is_none()
            || state
                .overlay_version
                .is_some_and(|current| version < current)
        {
            return Ok(OverlayUpdate::IgnoredStale {
                current_version: state.overlay_version.unwrap_or(0),
            });
        }
        state.overlay_version = None;
        state.version = state.version.max(version).saturating_add(1);
        if let Some(disk_bytes) = &state.disk_bytes {
            state.current_bytes = Arc::clone(disk_bytes);
            state.source_text = Arc::new(SourceText::from_bytes(disk_bytes));
            state.origin = FileOrigin::Disk;
        } else {
            state.current_bytes = Arc::from([]);
            state.source_text = Arc::new(SourceText::from_bytes([]));
            state.origin = FileOrigin::Generated;
        }
        state.revision = state.revision.saturating_add(1);
        self.bump_revision();
        Ok(OverlayUpdate::Applied(file_id))
    }

    /// Returns a file from the mutable VFS.
    #[must_use]
    pub fn file(&self, file_id: FileId) -> Option<VfsFile> {
        self.files.get(&file_id).map(FileState::snapshot)
    }

    /// Returns a mutable-VFS file by normalized path.
    #[must_use]
    pub fn file_for_path(&self, path: &Path) -> Option<VfsFile> {
        let path = normalized_path(path).ok()?;
        self.paths
            .get(&path)
            .and_then(|file_id| self.files.get(file_id))
            .map(FileState::snapshot)
    }

    /// Returns the stable ID for a path, if known.
    #[must_use]
    pub fn file_id(&self, path: &Path) -> Option<FileId> {
        let path = normalized_path(path).ok()?;
        self.paths.get(&path).copied()
    }

    /// Returns all current files in stable identity order.
    pub fn files(&self) -> impl Iterator<Item = VfsFile> + '_ {
        self.files.values().map(FileState::snapshot)
    }

    /// Takes an immutable snapshot suitable for analysis queries.
    #[must_use]
    pub fn snapshot(&self) -> VfsSnapshot {
        let files = self
            .files
            .values()
            .map(|file| (file.id, file.snapshot()))
            .collect::<BTreeMap<_, _>>();
        VfsSnapshot {
            files:           Arc::new(files),
            paths:           Arc::new(self.paths.clone()),
            workspace_roots: Arc::new(self.workspace_roots.clone()),
            revision:        self.revision,
        }
    }

    fn ensure_file(&mut self, path: PathBuf) -> FileId {
        if let Some(file_id) = self.paths.get(&path).copied() {
            return file_id;
        }
        let file_id = FileId::from_raw(self.next_file_id);
        self.next_file_id = self.next_file_id.saturating_add(1);
        self.paths.insert(path.clone(), file_id);
        self.files.insert(
            file_id,
            FileState {
                id: file_id,
                path,
                disk_bytes: None,
                current_bytes: Arc::from([]),
                source_text: Arc::new(SourceText::from_bytes([])),
                origin: FileOrigin::Generated,
                version: 0,
                revision: 0,
                overlay_version: None,
            },
        );
        file_id
    }

    fn bump_revision(&mut self) {
        self.revision = self.revision.saturating_add(1);
    }
}

/// Normalizes a path while preserving a suffix that does not exist yet.
pub fn normalized_path(path: &Path) -> Result<PathBuf, VfsError> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    canonicalize_with_missing_suffix(&absolute)
        .map_err(|error| VfsError::new(format!("failed to normalize {}: {error}", path.display())))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{FileOrigin, OverlayUpdate, SourceCache, VirtualFileSystem};
    use crate::text::SourceText;

    #[test]
    fn overlays_shadow_disk_and_restore_without_losing_disk_bytes() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("main.nss");
        let mut vfs = VirtualFileSystem::new();
        let file_id = vfs
            .set_disk_file(&path, b"disk".to_vec())
            .expect("disk file");
        assert_eq!(vfs.file(file_id).expect("file").origin(), FileOrigin::Disk);

        assert_eq!(
            vfs.set_overlay(&path, 1, b"overlay".to_vec())
                .expect("overlay"),
            OverlayUpdate::Applied(file_id)
        );
        let file = vfs.file(file_id).expect("overlay file");
        assert_eq!(file.bytes(), b"overlay");
        assert_eq!(file.disk_bytes(), Some(&b"disk"[..]));
        assert_eq!(file.origin(), FileOrigin::Overlay);

        assert_eq!(
            vfs.remove_overlay(&path, 1).expect("close overlay"),
            OverlayUpdate::Applied(file_id)
        );
        let file = vfs.file(file_id).expect("restored file");
        assert_eq!(file.bytes(), b"disk");
        assert_eq!(file.origin(), FileOrigin::Disk);
    }

    #[test]
    fn disk_updates_do_not_change_overlay_client_version() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("main.nss");
        let mut vfs = VirtualFileSystem::new();
        let file_id = vfs
            .set_disk_file(&path, b"disk".to_vec())
            .expect("disk file");
        vfs.set_overlay(&path, 7, b"overlay".to_vec())
            .expect("overlay");
        vfs.set_disk_file(&path, b"new disk".to_vec())
            .expect("disk notification behind overlay");
        let file = vfs.file(file_id).expect("file");
        assert_eq!(file.client_version(), Some(7));
        assert_eq!(file.bytes(), b"overlay");
        assert_eq!(file.disk_bytes(), Some(&b"new disk"[..]));
    }

    #[test]
    fn stale_overlay_versions_are_ignored() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("main.nss");
        let mut vfs = VirtualFileSystem::new();
        let file_id = match vfs.set_overlay(&path, 5, b"new".to_vec()).expect("overlay") {
            OverlayUpdate::Applied(file_id) => file_id,
            OverlayUpdate::IgnoredStale {
                ..
            } => panic!("first overlay is not stale"),
        };
        assert!(matches!(
            vfs.set_overlay(&path, 4, b"old".to_vec()).expect("stale"),
            OverlayUpdate::IgnoredStale {
                current_version: 5
            }
        ));
        assert_eq!(vfs.file(file_id).expect("file").bytes(), b"new");
    }

    #[test]
    fn accepted_unchanged_overlay_versions_track_client_version_exactly() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("main.nss");
        let mut vfs = VirtualFileSystem::new();
        let file_id = vfs
            .set_overlay(&path, 2, b"same".to_vec())
            .expect("first overlay")
            .file_id()
            .expect("file id");
        vfs.set_overlay(&path, 3, b"same".to_vec())
            .expect("newer unchanged overlay");
        let file = vfs.file(file_id).expect("file");
        assert_eq!(file.version(), 3);
        assert_eq!(file.client_version(), Some(3));
    }

    #[test]
    fn unchanged_newer_overlay_version_does_not_advance_content_revision() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("main.nss");
        let mut vfs = VirtualFileSystem::new();
        let file_id = vfs
            .set_overlay(&path, 2, b"same".to_vec())
            .expect("first overlay")
            .file_id()
            .expect("file id");
        let revision = vfs.file(file_id).expect("file").revision();
        vfs.set_overlay(&path, 3, b"same".to_vec())
            .expect("newer unchanged overlay");
        assert_eq!(vfs.file(file_id).expect("file").revision(), revision);
        vfs.set_overlay(&path, 4, b"changed".to_vec())
            .expect("changed overlay");
        assert!(vfs.file(file_id).expect("file").revision() > revision);
    }

    #[test]
    fn snapshots_are_immutable() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("main.nss");
        let mut vfs = VirtualFileSystem::new();
        let file_id = vfs
            .set_overlay(&path, 1, b"one".to_vec())
            .expect("overlay")
            .file_id()
            .expect("id");
        let before = vfs.snapshot();
        vfs.set_overlay(&path, 2, b"two".to_vec()).expect("overlay");
        assert_eq!(before.file(file_id).expect("before").bytes(), b"one");
        assert_eq!(vfs.snapshot().file(file_id).expect("after").bytes(), b"two");
    }

    #[test]
    fn lossy_editor_text_is_retained_with_encoding_diagnostics() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("unicode.nss");
        let source = SourceText::from_str_lossy("int π;\n");
        let mut vfs = VirtualFileSystem::new();
        let file_id = vfs
            .set_overlay_source_text(&path, 1, source)
            .expect("overlay")
            .file_id()
            .expect("id");
        let file = vfs.file(file_id).expect("file");
        assert_eq!(file.text(), "int π;\n");
        assert_eq!(file.source_text().diagnostics().len(), 1);
        assert_ne!(file.bytes(), "int π;\n".as_bytes());
    }

    #[test]
    fn source_cache_is_content_addressed_and_read_only() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let cache = SourceCache::new(directory.path().join("cache"));
        let first = cache
            .materialize("nwscript.nss", b"void PrintInteger(int value);")
            .expect("materialize");
        let second = cache
            .materialize("different-name.nss", b"void PrintInteger(int value);")
            .expect("same bytes");
        assert_eq!(first, second);
        assert_eq!(
            std::fs::read(&first).expect("cached bytes"),
            b"void PrintInteger(int value);"
        );
        assert!(
            std::fs::metadata(first)
                .expect("cached metadata")
                .permissions()
                .readonly()
        );
    }

    #[test]
    fn existing_writable_cache_entry_is_resecured_before_reuse() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let cache = SourceCache::new(directory.path().join("cache"));
        let first = cache
            .materialize("nwscript.nss", b"void PrintInteger(int value);")
            .expect("materialize");
        let mut permissions = std::fs::metadata(&first)
            .expect("cached metadata")
            .permissions();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            permissions.set_mode(0o644);
        }
        #[cfg(not(unix))]
        permissions.set_readonly(false);
        std::fs::set_permissions(&first, permissions).expect("make cache writable");
        let second = cache
            .materialize("nwscript.nss", b"void PrintInteger(int value);")
            .expect("re-materialize");
        assert_eq!(first, second);
        assert!(
            std::fs::metadata(second)
                .expect("cached metadata")
                .permissions()
                .readonly()
        );
    }

    #[test]
    fn generated_cache_entries_can_be_pruned_without_touching_shared_cache_bytes() {
        let mut vfs = VirtualFileSystem::new();
        // Use the VFS's private default cache only through its public
        // materialization API; the returned path proves which entries are
        // eligible for pruning.
        let (kept_path, kept_id) = vfs
            .materialize_generated_source("kept.nss", b"int kept;")
            .expect("kept source");
        let (stale_path, stale_id) = vfs
            .materialize_generated_source("stale.nss", b"int stale;")
            .expect("stale source");
        assert!(kept_path.is_file());
        assert!(stale_path.is_file());
        let removed = vfs.prune_unreferenced_cached_files(&BTreeSet::from([kept_id]));
        assert_eq!(removed, vec![stale_id]);
        assert!(vfs.file(kept_id).is_some());
        assert!(vfs.file(stale_id).is_none());
        // Content-addressed bytes remain available even though this VFS no
        // longer keeps a live identity for the stale entry.
        assert_eq!(
            std::fs::read(stale_path).expect("shared cache bytes"),
            b"int stale;"
        );
    }

    #[test]
    fn generated_replacement_does_not_retain_a_hidden_disk_authority() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("generated.nss");
        let mut vfs = VirtualFileSystem::new();
        let file_id = vfs
            .set_disk_file(&path, b"disk".to_vec())
            .expect("disk source");
        vfs.set_generated_file(&path, b"generated".to_vec())
            .expect("generated replacement");
        let file = vfs.file(file_id).expect("generated file");
        assert_eq!(file.origin(), FileOrigin::Generated);
        assert_eq!(file.bytes(), b"generated");
        assert_eq!(file.disk_bytes(), None);
        assert_eq!(
            vfs.delete_disk_file(&path).expect("delete generated"),
            Some(file_id)
        );
        assert!(vfs.file(file_id).is_none());
    }

    #[test]
    fn deleting_disk_source_removes_visible_file() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("deleted.nss");
        let mut vfs = VirtualFileSystem::new();
        let file_id = vfs
            .set_disk_file(&path, b"int deleted;".to_vec())
            .expect("disk file");
        assert_eq!(vfs.delete_disk_file(&path).expect("delete"), Some(file_id));
        assert!(vfs.file_for_path(&path).is_none());
    }

    #[test]
    fn deleting_disk_source_preserves_active_overlay() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("deleted-overlay.nss");
        let mut vfs = VirtualFileSystem::new();
        let file_id = vfs
            .set_disk_file(&path, b"disk".to_vec())
            .expect("disk file");
        vfs.set_overlay(&path, 4, b"overlay".to_vec())
            .expect("overlay");
        assert_eq!(vfs.delete_disk_file(&path).expect("delete"), Some(file_id));
        let file = vfs.file(file_id).expect("overlay remains");
        assert_eq!(file.bytes(), b"overlay");
        assert_eq!(file.disk_bytes(), None);
        assert_eq!(file.client_version(), Some(4));
    }
}
