//! Read NWN assets through the `nwn://` source. Each lookup uses a private,
//! cache-free [`ResMan`] over a shared snapshot of the KEY/BIF archives and
//! loose files.

use std::{
    collections::BTreeMap,
    fmt,
    path::{Path, PathBuf},
    sync::Arc,
};

use bevy::{
    asset::{
        AssetApp,
        io::{
            AssetReader, AssetReaderError, AssetSourceBuilder, AssetSourceId, PathStream, Reader,
            VecReader,
        },
    },
    ecs::prelude::Resource,
    prelude::{App, Plugin, Reflect},
};
use nwtypes::{
    encoding::NwnTextContext,
    install::{
        InstallError, find_nwnrs_root, find_user_root, new_default_resman, resolve_language_root,
    },
    resman::{CachePolicy, ResContainer, ResMan, ResManError, ResolvedResRef, read_resdir},
};

/// The Bevy asset-source id used by NWN resources.
pub const NWN_ASSET_SOURCE_ID: &str = "nwn";

/// Default language selected by [`NwnInstallConfig`].
pub const NWN_DEFAULT_LANGUAGE: &str = "english";

/// The immutable namespace exposed by [`NwnAssetSourcePlugin`].
pub const NWN_GLOBAL_NAMESPACE: &str = "global";

/// Errors raised while discovering an NWN installation or assembling the
/// read-only resource source.
#[derive(Debug)]
pub enum NwnAssetSourceError {
    /// Installation discovery or KEY/BIF setup failed.
    Install(Box<InstallError>),
    /// A resource container could not provide a requested payload.
    Resource(Box<ResManError>),
    /// A configured root or resource path violates the source contract.
    InvalidPath(String),
}

impl NwnAssetSourceError {
    fn invalid_path(message: impl Into<String>) -> Self {
        Self::InvalidPath(message.into())
    }
}

impl fmt::Display for NwnAssetSourceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Install(error) => error.fmt(formatter),
            Self::Resource(error) => error.fmt(formatter),
            Self::InvalidPath(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for NwnAssetSourceError {}

impl From<InstallError> for NwnAssetSourceError {
    fn from(value: InstallError) -> Self {
        Self::Install(Box::new(value))
    }
}

impl From<ResManError> for NwnAssetSourceError {
    fn from(value: ResManError) -> Self {
        Self::Resource(Box::new(value))
    }
}

/// Paths for [`NwnAssetSourcePlugin`]. Set `install_root`. Leave `user_root`
/// unset if the user directory does not exist. Modules, HAKs, ERFs and NWSync
/// content must be added separately.
#[derive(Debug, Clone, PartialEq, Eq, Reflect)]
pub struct NwnInstallConfig {
    install_root: PathBuf,
    user_root:    Option<PathBuf>,
    language:     String,
}

impl NwnInstallConfig {
    /// Creates an explicit installation configuration with an optional user
    /// directory.
    #[must_use]
    pub fn from_install_root(install_root: impl Into<PathBuf>) -> Self {
        Self {
            install_root: install_root.into(),
            user_root:    None,
            language:     NWN_DEFAULT_LANGUAGE.to_string(),
        }
    }

    /// Creates an explicit installation and user-directory configuration.
    #[must_use]
    pub fn from_roots(install_root: impl Into<PathBuf>, user_root: impl Into<PathBuf>) -> Self {
        Self::from_install_root(install_root).with_user_root(user_root)
    }

    /// Explicit-root constructor with a name that makes discovery policy
    /// obvious at call sites.
    #[must_use]
    pub fn explicit(install_root: impl Into<PathBuf>, user_root: impl Into<PathBuf>) -> Self {
        Self::from_roots(install_root, user_root)
    }

    /// Alias for [`Self::from_roots`] for callers that prefer a constructor
    /// named `new`.
    #[must_use]
    pub fn new(install_root: impl Into<PathBuf>, user_root: impl Into<PathBuf>) -> Self {
        Self::from_roots(install_root, user_root)
    }

    /// Discovers the platform's NWN installation and user roots.
    ///
    /// Discovery delegates to `nwtypes`, preserving its explicit environment
    /// overrides (`NWN_ROOT` and `NWN_HOME`) and deterministic platform search
    /// order.
    pub fn discover() -> Result<Self, NwnAssetSourceError> {
        let install_root = find_nwnrs_root("")?;
        let user_root = find_user_root("")?;
        Ok(Self::from_roots(install_root, user_root))
    }

    /// Returns the configured installation root.
    #[must_use]
    pub fn install_root(&self) -> &Path {
        &self.install_root
    }

    /// Returns the configured user root, when one was supplied or discovered.
    #[must_use]
    pub fn user_root(&self) -> Option<&Path> {
        self.user_root.as_deref()
    }

    /// Returns the configured language name.
    #[must_use]
    pub fn language(&self) -> &str {
        &self.language
    }

    /// Sets the user directory used for the optional `override` layer.
    #[must_use]
    pub fn with_user_root(mut self, user_root: impl Into<PathBuf>) -> Self {
        self.user_root = Some(user_root.into());
        self
    }

    /// Removes the user-directory layer from this configuration.
    #[must_use]
    pub fn without_user_root(mut self) -> Self {
        self.user_root = None;
        self
    }

    /// Sets the language root used to resolve localized KEY/BIF archives.
    #[must_use]
    pub fn with_language(mut self, language: impl Into<String>) -> Self {
        self.language = language.into();
        self
    }

    /// Loads the base, localized and retail KEY files, then the installation's
    /// `ovr` and the user's `override` directories if present. User
    /// overrides win. The snapshot excludes modules, HAKs, ERFs and NWSync.
    pub fn build_snapshot(&self) -> Result<NwnResourceSnapshot, NwnAssetSourceError> {
        if !self.install_root.is_dir() {
            return Err(NwnAssetSourceError::invalid_path(format!(
                "NWN installation root is not a directory: {}",
                self.install_root.display()
            )));
        }
        if let Some(user_root) = &self.user_root
            && user_root.exists()
            && !user_root.is_dir()
        {
            return Err(NwnAssetSourceError::invalid_path(format!(
                "NWN user root is not a directory: {}",
                user_root.display()
            )));
        }
        if self.language.trim().is_empty() {
            return Err(NwnAssetSourceError::invalid_path(
                "NWN installation language cannot be empty",
            ));
        }

        // Resolve this explicitly before `new_default_resman` so an invalid
        // language produces a useful install diagnostic even when a future
        // nwtypes builder changes which optional key files happen to exist.
        let _language_root = resolve_language_root(&self.install_root, &self.language)?;

        // A zero manager cache is intentional.  Asset loaders receive a fresh
        // cache-free manager from the immutable snapshot, so no mutex-protected
        // global manager cache can serialize concurrent reads.
        let fallback_user_root = self
            .user_root
            .as_deref()
            .unwrap_or(self.install_root.as_path());
        let mut manager = new_default_resman(
            &self.install_root,
            fallback_user_root,
            &self.language,
            0,
            true,
            false,
            &[],
            &[],
            &[],
            &[],
        )?;

        let install_override = self.install_root.join("ovr");
        if install_override.is_dir() {
            manager.add(Arc::new(
                read_resdir(install_override).map_err(InstallError::from)?,
            ));
        }

        if let Some(user_root) = &self.user_root {
            let user_override = user_root.join("override");
            if user_override.is_dir() {
                manager.add(Arc::new(
                    read_resdir(user_override).map_err(InstallError::from)?,
                ));
            }
        }

        Ok(NwnResourceSnapshot::from_resman(&manager))
    }
}

/// A snapshot of the global resource containers. Clones share indexes through
/// `Arc`. Call [`Self::new_resman`] for an independent manager with caching
/// disabled.
#[derive(Clone, Resource)]
pub struct NwnResourceSnapshot {
    containers:   Arc<[Arc<dyn ResContainer>]>,
    text_context: NwnTextContext,
}

impl fmt::Debug for NwnResourceSnapshot {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("NwnResourceSnapshot")
            .field("container_count", &self.containers.len())
            .field("text_context", &self.text_context)
            .finish()
    }
}

impl NwnResourceSnapshot {
    /// Creates a snapshot from an already assembled manager.
    #[must_use]
    pub fn from_resman(resman: &ResMan) -> Self {
        Self {
            containers:   resman.containers().to_vec().into(),
            text_context: resman.text_context(),
        }
    }

    /// Creates a snapshot from a caller-supplied high-to-low precedence list.
    ///
    /// The first container has the highest precedence, matching
    /// [`ResMan::containers`].
    #[must_use]
    pub fn from_containers(
        containers: Vec<Arc<dyn ResContainer>>,
        text_context: NwnTextContext,
    ) -> Self {
        Self {
            containers: containers.into(),
            text_context,
        }
    }

    /// Creates a snapshot from a caller-supplied high-to-low precedence list.
    #[must_use]
    pub fn new(containers: Vec<Arc<dyn ResContainer>>, text_context: NwnTextContext) -> Self {
        Self::from_containers(containers, text_context)
    }

    /// Returns the snapshotted containers in high-to-low precedence order.
    #[must_use]
    pub fn containers(&self) -> &[Arc<dyn ResContainer>] {
        &self.containers
    }

    /// Returns the number of immutable containers in this snapshot.
    #[must_use]
    pub fn container_count(&self) -> usize {
        self.containers.len()
    }

    /// Returns the native text context captured with this source.
    #[must_use]
    pub const fn text_context(&self) -> NwnTextContext {
        self.text_context
    }

    /// Creates a fresh cache-free manager over the immutable container list.
    #[must_use]
    pub fn new_resman(&self) -> ResMan {
        let mut manager = ResMan::new(0, self.text_context);
        // ResMan::add inserts at the front.  Reverse the snapshot so the
        // caller-visible order remains high-to-low precedence.
        for container in self.containers.iter().rev() {
            manager.add(container.clone());
        }
        manager
    }

    /// Alias for [`Self::new_resman`] with the conventional native-manager
    /// spelling used by format loaders.
    #[must_use]
    pub fn resman(&self) -> ResMan {
        self.new_resman()
    }

    /// Returns a reader over this snapshot.
    #[must_use]
    pub fn reader(&self) -> NwnAssetReader {
        NwnAssetReader::from_snapshot(self.clone())
    }
}

/// A read-only Bevy asset reader for `nwn://global/...` resources.
#[derive(Clone, Debug)]
pub struct NwnAssetReader {
    snapshot: NwnResourceSnapshot,
}

impl NwnAssetReader {
    /// Creates a reader over an immutable resource snapshot.
    #[must_use]
    pub fn from_snapshot(snapshot: NwnResourceSnapshot) -> Self {
        Self {
            snapshot,
        }
    }

    /// Returns the snapshot used by this reader.
    #[must_use]
    pub fn snapshot(&self) -> &NwnResourceSnapshot {
        &self.snapshot
    }
}

impl AssetReader for NwnAssetReader {
    async fn read<'a>(&'a self, path: &'a Path) -> Result<impl Reader + 'a, AssetReaderError> {
        let resource =
            parse_nwn_read_resource(path).map_err(|error| map_path_error(path, error))?;
        let mut manager = self.snapshot.new_resman();
        if !manager.contains(resource.base(), CachePolicy::Bypass) {
            return Err(AssetReaderError::NotFound(path.to_path_buf()));
        }

        let resource = manager
            .demand(resource.base(), CachePolicy::Bypass)
            .map_err(|error| map_resource_error(path, error))?;
        let bytes = resource
            .read_all(CachePolicy::Bypass)
            .map_err(|error| map_resource_error(path, error))?;
        Ok(VecReader::new(bytes))
    }

    async fn read_meta<'a>(&'a self, path: &'a Path) -> Result<impl Reader + 'a, AssetReaderError> {
        // Global NWN resources are immutable source data and do not have Bevy
        // sidecar metadata.  Returning NotFound makes AssetServer use its
        // default loader settings without pretending metadata is writable.
        Err::<VecReader, _>(AssetReaderError::NotFound(path.to_path_buf()))
    }

    async fn read_directory<'a>(
        &'a self,
        path: &'a Path,
    ) -> Result<Box<PathStream>, AssetReaderError> {
        let directory =
            canonical_directory_path(path).map_err(|error| map_path_error(path, error))?;

        // Asset readers receive source-relative paths.  The root listing
        // therefore exposes the single immutable namespace, while a
        // `global` listing exposes canonical resource paths.  The stream is
        // built directly from the snapshot rather than through a temporary
        // in-memory asset tree: directory enumeration must never imply that
        // NWN resources are writable files.
        let entries = if directory.is_empty() {
            vec![PathBuf::from(NWN_GLOBAL_NAMESPACE)]
        } else {
            self.snapshot
                .resolved_contents()
                .into_iter()
                .map(PathBuf::from)
                .collect()
        };
        Ok(Box::new(bevy::tasks::futures_lite::stream::iter(entries)))
    }

    async fn is_directory<'a>(&'a self, path: &'a Path) -> Result<bool, AssetReaderError> {
        Ok(matches!(
            canonical_directory_path(path),
            Ok(directory) if directory.is_empty() || directory == NWN_GLOBAL_NAMESPACE
        ))
    }
}

/// Builds the canonical internal path for one PLT plus normalized appearance
/// rows. The complete row map is part of the Bevy asset identity, so equal
/// appearances share one `Image` even when referenced by different blueprints.
pub(crate) fn nwn_palette_texture_path(
    filename: &str,
    rows: &BTreeMap<u8, u8>,
) -> Result<String, NwnAssetSourceError> {
    let resource = ResolvedResRef::from_filename(filename).map_err(|error| {
        NwnAssetSourceError::invalid_path(format!("invalid PLT resource {filename:?}: {error}"))
    })?;
    if resource.res_ext() != "plt" {
        return Err(NwnAssetSourceError::invalid_path(format!(
            "palette image resource must be PLT: {filename:?}"
        )));
    }
    if filename != resource.to_file() {
        return Err(NwnAssetSourceError::invalid_path(format!(
            "palette image path must use exact canonical case {}: {filename:?}",
            resource.to_file()
        )));
    }
    let rows = encode_palette_rows(rows);
    Ok(format!(
        "nwn://{NWN_GLOBAL_NAMESPACE}/__plt/{rows}/{}",
        resource.to_file()
    ))
}

pub(crate) fn palette_rows_from_path(path: &Path) -> Option<BTreeMap<u8, u8>> {
    let raw = path.to_str()?;
    let components = raw.split(['/', '\\']).collect::<Vec<_>>();
    let [namespace, marker, encoded, filename] = components.as_slice() else {
        return None;
    };
    if *namespace != NWN_GLOBAL_NAMESPACE || *marker != "__plt" || !filename.ends_with(".plt") {
        return None;
    }
    let resource = ResolvedResRef::from_filename(filename).ok()?;
    if *filename != resource.to_file() {
        return None;
    }
    decode_palette_rows(encoded)
}

fn parse_nwn_read_resource(path: &Path) -> Result<ResolvedResRef, NwnAssetSourceError> {
    if palette_rows_from_path(path).is_some() {
        let filename = path
            .file_name()
            .and_then(|filename| filename.to_str())
            .ok_or_else(|| NwnAssetSourceError::invalid_path("PLT path has no filename"))?;
        return ResolvedResRef::from_filename(filename).map_err(|error| {
            NwnAssetSourceError::invalid_path(format!(
                "invalid NWN palette resource path {}: {error}",
                path.display()
            ))
        });
    }
    parse_nwn_global_path(path).map(|path| path.resource)
}

fn encode_palette_rows(rows: &BTreeMap<u8, u8>) -> String {
    if rows.is_empty() {
        return "default".to_string();
    }
    rows.iter()
        .map(|(layer, row)| format!("{layer:02x}{row:02x}"))
        .collect::<Vec<_>>()
        .join("-")
}

fn decode_palette_rows(encoded: &str) -> Option<BTreeMap<u8, u8>> {
    if encoded == "default" {
        return Some(BTreeMap::new());
    }
    let mut rows = BTreeMap::new();
    for pair in encoded.split('-') {
        if pair.len() != 4 || !pair.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        let layer = u8::from_str_radix(pair.get(..2)?, 16).ok()?;
        let row = u8::from_str_radix(pair.get(2..)?, 16).ok()?;
        rows.insert(layer, row);
    }
    Some(rows)
}

/// Plugin that must be added before Bevy's [`bevy::asset::AssetPlugin`].
///
/// It registers the `nwn` source builder and inserts the immutable snapshot as
/// [`NwnResourceSnapshot`] for the model/blueprint loaders. The plugin never
/// installs a writer or watcher.
#[derive(Clone, Debug)]
pub struct NwnAssetSourcePlugin {
    config:   NwnInstallConfig,
    snapshot: NwnResourceSnapshot,
}

impl NwnAssetSourcePlugin {
    /// Discovers/assembles the source from the configuration.
    pub fn new(config: NwnInstallConfig) -> Result<Self, NwnAssetSourceError> {
        let snapshot = config.build_snapshot()?;
        Ok(Self {
            config,
            snapshot,
        })
    }

    /// Creates a source plugin from an existing immutable snapshot.
    ///
    /// This constructor is useful for tests and tools that already own a
    /// resource topology. Installation configuration remains available from
    /// [`Self::config`], but no additional containers are loaded.
    #[must_use]
    pub fn from_snapshot(snapshot: NwnResourceSnapshot) -> Self {
        Self {
            config: NwnInstallConfig::from_install_root(PathBuf::new()),
            snapshot,
        }
    }

    /// Creates a source plugin from an already assembled native manager.
    ///
    /// The manager is sampled immediately; later additions to it do not alter
    /// the source, preserving the immutable global namespace contract.
    #[must_use]
    pub fn from_resman(resman: &ResMan) -> Self {
        Self::from_snapshot(NwnResourceSnapshot::from_resman(resman))
    }

    /// Returns the installation policy used to assemble this source.
    #[must_use]
    pub fn config(&self) -> &NwnInstallConfig {
        &self.config
    }

    /// Returns the immutable resource snapshot.
    #[must_use]
    pub fn snapshot(&self) -> &NwnResourceSnapshot {
        &self.snapshot
    }
}

impl Plugin for NwnAssetSourcePlugin {
    fn build(&self, app: &mut App) {
        let snapshot = Arc::new(self.snapshot.clone());
        app.insert_resource(self.snapshot.clone())
            .register_asset_source(
                AssetSourceId::Name(NWN_ASSET_SOURCE_ID.into()),
                AssetSourceBuilder::new(move || {
                    Box::new(NwnAssetReader::from_snapshot((*snapshot).clone()))
                }),
            );
    }
}

/// Parsed path within the global NWN namespace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NwnGlobalPath {
    resource:  ResolvedResRef,
    canonical: String,
}

impl NwnGlobalPath {
    /// Returns the canonical `name.ext` resource reference.
    #[must_use]
    pub fn resource(&self) -> &ResolvedResRef {
        &self.resource
    }

    /// Returns the canonical source-relative `global/name.ext` path.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.canonical
    }

    /// Returns the canonical source-relative path as a `PathBuf`.
    #[must_use]
    pub fn to_path_buf(&self) -> PathBuf {
        PathBuf::from(&self.canonical)
    }
}

impl fmt::Display for NwnGlobalPath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.canonical)
    }
}

/// Parses a path under `global`. Bevy assigns distinct IDs to `c_cat.mdl` and
/// `C_CAT.MDL`, so only the lowercase spelling from [`ResolvedResRef::to_file`]
/// is valid.
pub fn parse_nwn_global_path(path: &Path) -> Result<NwnGlobalPath, NwnAssetSourceError> {
    let raw = path
        .to_str()
        .ok_or_else(|| NwnAssetSourceError::invalid_path("NWN asset path is not UTF-8"))?;
    let components = raw.split(['/', '\\']).collect::<Vec<_>>();
    let [namespace, filename] = components.as_slice() else {
        return Err(NwnAssetSourceError::invalid_path(format!(
            "NWN asset path must be global/name.ext: {}",
            path.display()
        )));
    };
    if namespace.is_empty()
        || filename.is_empty()
        || *namespace == "."
        || *namespace == ".."
        || *filename == "."
        || *filename == ".."
        || *namespace != NWN_GLOBAL_NAMESPACE
    {
        return Err(NwnAssetSourceError::invalid_path(format!(
            "NWN asset path must be global/name.ext: {}",
            path.display()
        )));
    }

    let resource = ResolvedResRef::from_filename(filename).map_err(|error| {
        NwnAssetSourceError::invalid_path(format!(
            "invalid NWN global resource path {}: {error}",
            path.display()
        ))
    })?;
    if *filename != resource.to_file() {
        return Err(NwnAssetSourceError::invalid_path(format!(
            "NWN asset path must use exact canonical case {}: {}",
            resource.to_file(),
            path.display()
        )));
    }
    Ok(NwnGlobalPath {
        canonical: format!("{NWN_GLOBAL_NAMESPACE}/{}", resource.to_file()),
        resource,
    })
}

fn canonical_directory_path(path: &Path) -> Result<String, NwnAssetSourceError> {
    let raw = path
        .to_str()
        .ok_or_else(|| NwnAssetSourceError::invalid_path("NWN directory path is not UTF-8"))?;
    if raw.is_empty() || raw == "." {
        return Ok(String::new());
    }
    let components = raw.split(['/', '\\']).collect::<Vec<_>>();
    if let [namespace] = components.as_slice()
        && *namespace == NWN_GLOBAL_NAMESPACE
    {
        return Ok(NWN_GLOBAL_NAMESPACE.to_string());
    }
    Err(NwnAssetSourceError::invalid_path(format!(
        "unknown NWN asset directory: {}",
        path.display()
    )))
}

fn map_resource_error(path: &Path, error: ResManError) -> AssetReaderError {
    AssetReaderError::Io(Arc::new(std::io::Error::other(format!(
        "failed to read NWN resource {}: {error}",
        path.display()
    ))))
}

fn map_path_error(path: &Path, _error: NwnAssetSourceError) -> AssetReaderError {
    AssetReaderError::NotFound(path.to_path_buf())
}

impl NwnResourceSnapshot {
    fn resolved_contents(&self) -> Vec<String> {
        let mut resources = std::collections::BTreeSet::new();
        for container in self.containers() {
            for resource in container.contents() {
                if let Some(resolved) = resource.resolve() {
                    resources.insert(format!("{NWN_GLOBAL_NAMESPACE}/{}", resolved.to_file()));
                }
            }
        }
        resources.into_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::HashMap,
        io::Cursor,
        sync::Arc,
        time::{SystemTime, UNIX_EPOCH},
    };

    use bevy::{asset::io::AssetReader, tasks::block_on};
    use nwtypes::{
        checksums::EMPTY_SHA1_DIGEST,
        encoding::NwnTextContext,
        exo::ExoResFileCompressionType,
        resman::{
            CachePolicy, Res, ResContainer, ResManResult, ResRef, ResType, ResolvedResRef,
            new_res_origin,
        },
    };

    use super::{NwnAssetReader, NwnInstallConfig, NwnResourceSnapshot, parse_nwn_global_path};

    #[derive(Clone)]
    struct TestContainer {
        entries: HashMap<ResRef, Res>,
    }

    impl std::fmt::Display for TestContainer {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("test")
        }
    }

    impl ResContainer for TestContainer {
        fn contains(&self, resource: &ResRef) -> bool {
            self.entries.contains_key(resource)
        }

        fn demand(&self, resource: &ResRef) -> ResManResult<Res> {
            self.entries
                .get(resource)
                .cloned()
                .ok_or_else(|| nwtypes::resman::ResManError::Io(std::io::Error::other("missing")))
        }

        fn count(&self) -> usize {
            self.entries.len()
        }

        fn contents(&self) -> Vec<ResRef> {
            self.entries.keys().cloned().collect()
        }
    }

    fn test_resource(name: &str, bytes: &[u8]) -> Res {
        let resref =
            ResRef::new(name, ResType(2017)).unwrap_or_else(|error| panic!("resref: {error}"));
        let io_size = i64::try_from(bytes.len()).unwrap_or(i64::MAX);
        Res::new_with_stream(
            new_res_origin("test", name),
            resref,
            SystemTime::UNIX_EPOCH,
            nwtypes::resman::shared_stream(Cursor::new(bytes.to_vec())),
            io_size,
            0,
            ExoResFileCompressionType::None,
            None,
            bytes.len(),
            EMPTY_SHA1_DIGEST,
        )
    }

    #[test]
    fn global_paths_require_exact_canonical_case() {
        let parsed = parse_nwn_global_path(std::path::Path::new("global/hello.2da"))
            .unwrap_or_else(|error| panic!("parse path: {error}"));
        assert_eq!(parsed.as_str(), "global/hello.2da");
        assert_eq!(parsed.resource().res_ref(), "hello");
        for path in ["GLOBAL/hello.2da", "global/HELLO.2DA"] {
            assert!(
                parse_nwn_global_path(std::path::Path::new(path)).is_err(),
                "accepted non-canonical path {path}"
            );
        }
    }

    #[test]
    fn global_paths_reject_traversal_and_unknown_extensions() {
        for path in [
            "global/../hello.2da",
            "global/nested/hello.2da",
            "other/hello.2da",
            "global/hello.not-an-nwn-type",
        ] {
            assert!(
                parse_nwn_global_path(std::path::Path::new(path)).is_err(),
                "accepted {path}"
            );
        }
    }

    #[test]
    fn palette_rows_are_normalized_into_the_image_asset_path() {
        let first = std::collections::BTreeMap::from([(5, 17), (1, 9)]);
        let second = std::collections::BTreeMap::from([(1, 9), (5, 17)]);
        let first_path = super::nwn_palette_texture_path("body.plt", &first)
            .unwrap_or_else(|error| panic!("palette path: {error}"));
        let second_path = super::nwn_palette_texture_path("body.plt", &second)
            .unwrap_or_else(|error| panic!("palette path: {error}"));
        assert_eq!(first_path, second_path);
        assert_eq!(first_path, "nwn://global/__plt/0109-0511/body.plt");
        assert_eq!(
            super::palette_rows_from_path(std::path::Path::new("global/__plt/0109-0511/body.plt")),
            Some(first)
        );
        assert!(
            super::palette_rows_from_path(std::path::Path::new("global/__plt/0109-0511/BODY.PLT"))
                .is_none()
        );
        assert!(
            super::nwn_palette_texture_path("BODY.PLT", &second).is_err(),
            "accepted non-canonical palette path"
        );
    }

    #[test]
    fn snapshot_rebuilds_precedence_without_sharing_a_manager_cache() {
        let resref =
            ResRef::new("hello", ResType(2017)).unwrap_or_else(|error| panic!("resref: {error}"));
        let low = TestContainer {
            entries: HashMap::from([(resref.clone(), test_resource("hello", b"low"))]),
        };
        let high = TestContainer {
            entries: HashMap::from([(resref.clone(), test_resource("hello", b"high"))]),
        };
        let snapshot = NwnResourceSnapshot::from_containers(
            vec![Arc::new(high), Arc::new(low)],
            NwnTextContext::english(),
        );
        let mut first = snapshot.new_resman();
        let mut second = snapshot.new_resman();
        assert_eq!(
            first
                .demand(&resref, CachePolicy::Bypass)
                .unwrap_or_else(|error| panic!("first: {error}"))
                .read_all(CachePolicy::Bypass)
                .unwrap_or_else(|error| panic!("first bytes: {error}")),
            b"high"
        );
        assert_eq!(
            second
                .demand(&resref, CachePolicy::Bypass)
                .unwrap_or_else(|error| panic!("second: {error}"))
                .read_all(CachePolicy::Bypass)
                .unwrap_or_else(|error| panic!("second bytes: {error}")),
            b"high"
        );
    }

    #[test]
    fn concurrent_readers_share_containers_but_not_manager_state() {
        let resref =
            ResRef::new("hello", ResType(2017)).unwrap_or_else(|error| panic!("resref: {error}"));
        let container = TestContainer {
            entries: HashMap::from([(resref, test_resource("hello", b"payload"))]),
        };
        let snapshot = NwnResourceSnapshot::from_containers(
            vec![Arc::new(container)],
            NwnTextContext::english(),
        );
        let reader = Arc::new(NwnAssetReader::from_snapshot(snapshot));
        let mut threads = Vec::new();
        for _ in 0..8 {
            let reader = Arc::clone(&reader);
            threads.push(std::thread::spawn(move || {
                let mut bytes = Vec::new();
                let mut source_reader =
                    block_on(reader.read(std::path::Path::new("global/hello.2da")))
                        .unwrap_or_else(|error| panic!("read: {error}"));
                block_on(bevy::asset::AsyncReadExt::read_to_end(
                    &mut source_reader,
                    &mut bytes,
                ))
                .unwrap_or_else(|error| panic!("read bytes: {error}"));
                bytes
            }));
        }
        for thread in threads {
            assert_eq!(
                thread
                    .join()
                    .unwrap_or_else(|_| panic!("reader thread panicked")),
                b"payload"
            );
        }
    }

    #[test]
    fn explicit_config_loads_install_and_user_override_layers_when_present() {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_else(|error| panic!("clock: {error}"))
            .as_nanos();
        let root = std::env::temp_dir().join(format!("nwbevy-source-{suffix}"));
        let user = root.join("user");
        std::fs::create_dir_all(root.join("lang/en"))
            .unwrap_or_else(|error| panic!("lang: {error}"));
        std::fs::create_dir_all(root.join("ovr"))
            .unwrap_or_else(|error| panic!("install ovr: {error}"));
        std::fs::create_dir_all(user.join("override"))
            .unwrap_or_else(|error| panic!("user override: {error}"));
        std::fs::write(root.join("ovr/layer.utc"), b"install")
            .unwrap_or_else(|error| panic!("install resource: {error}"));
        std::fs::write(user.join("override/layer.utc"), b"user")
            .unwrap_or_else(|error| panic!("user resource: {error}"));

        let snapshot = NwnInstallConfig::from_roots(&root, &user)
            .build_snapshot()
            .unwrap_or_else(|error| panic!("build snapshot: {error}"));
        let mut manager = snapshot.new_resman();
        let resource = ResolvedResRef::from_filename("layer.utc")
            .unwrap_or_else(|error| panic!("layer resref: {error}"));
        let bytes = manager
            .demand(resource.base(), CachePolicy::Bypass)
            .unwrap_or_else(|error| panic!("demand layer: {error}"))
            .read_all(CachePolicy::Bypass)
            .unwrap_or_else(|error| panic!("read layer: {error}"));
        assert_eq!(bytes, b"user");

        let _ = std::fs::remove_dir_all(root);
    }
}
