//! Package-only workspace and dependency authority.
//!
//! This module is independent from the compiler/document service in [`super`].
//! It owns only package discovery, workspace ignore state, dependency previews,
//! and dependency materialization. In particular, it has no document registry,
//! compiler index, or language query state.

use std::{
    collections::{BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};

use ignore::WalkBuilder;
use nwscript::{CancellationToken, PhysicalSourceId};

use super::{
    super::dependencies::{
        PackageDependencyPlan, PackageDependencySource, PackageDependencySourceContents,
        PackageDependencyStatus, PendingDependencyPlan, apply_update_plan, clean_cache,
        create_update_plan, dependency_status, execute_fetch, list_dependency_sources,
        read_dependency_source,
    },
    LanguageOperationError,
};
use crate as nwpkg;

/// Package discovered from a registered workspace.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspacePackage {
    /// Canonical package root.
    pub root:          PathBuf,
    /// Canonical manifest path.
    pub manifest_path: PathBuf,
}

/// Scheduler scopes affected by one physical package/workspace change.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceInvalidationScopes {
    /// Package roots known to this package authority. The package-only
    /// authority does not retain compiler sessions, so this is empty.
    pub package_roots: Vec<PathBuf>,
    /// Whether workspace package enumeration must be refreshed.
    pub workspace:     bool,
}

#[derive(Default)]
struct WorkspaceInventory {
    initialized: bool,
    manifests:   BTreeSet<PathBuf>,
}

#[derive(Default)]
pub(super) struct PackageServiceState {
    workspaces:                  Mutex<HashMap<PhysicalSourceId, WorkspaceInventory>>,
    pub(super) dependency_plans: Mutex<HashMap<PhysicalSourceId, (String, PendingDependencyPlan)>>,
}

/// Persistent authority for package/workspace operations.
///
/// `PackageService` intentionally has no editor-document, compiler, or
/// language-analysis state. The package dependency plans are the only mutable
/// operation state retained between calls.
#[derive(Clone, Default)]
pub struct PackageService {
    pub(super) state: Arc<PackageServiceState>,
}

impl PackageService {
    /// Creates an empty package authority.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a workspace root for package enumeration.
    pub fn add_workspace(&self, root: &Path) -> Result<(), LanguageOperationError> {
        let identity = PhysicalSourceId::resolve(root)
            .map_err(|error| format!("failed to resolve workspace {}: {error}", root.display()))?;
        lock(&self.state.workspaces, "workspace registry")?
            .entry(identity)
            .or_default();
        Ok(())
    }

    /// Removes a workspace and dependency plans below it.
    pub fn remove_workspace(&self, root: &Path) -> Result<(), LanguageOperationError> {
        let identity = PhysicalSourceId::resolve(root)
            .map_err(|error| format!("failed to resolve workspace {}: {error}", root.display()))?;
        lock(&self.state.workspaces, "workspace registry")?.remove(&identity);
        lock(&self.state.dependency_plans, "dependency update plans")?
            .retain(|package, _| !package.path().starts_with(identity.path()));
        Ok(())
    }

    /// Discovers every package below registered workspace roots.
    pub fn workspace_packages(
        &self,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Vec<WorkspacePackage>, LanguageOperationError> {
        let workspaces = lock(&self.state.workspaces, "workspace registry")?
            .iter()
            .map(|(identity, inventory)| {
                (
                    identity.clone(),
                    inventory.initialized,
                    inventory.manifests.clone(),
                )
            })
            .collect::<Vec<_>>();
        let mut manifests = BTreeSet::new();
        for (identity, initialized, cached) in workspaces {
            if initialized {
                manifests.extend(cached);
                continue;
            }
            let discovered = scan_workspace_manifests(identity.path(), cancellation)?;
            manifests.extend(discovered.iter().cloned());
            if let Some(inventory) =
                lock(&self.state.workspaces, "workspace registry")?.get_mut(&identity)
            {
                inventory.manifests = discovered;
                inventory.initialized = true;
            }
        }
        Ok(manifests
            .into_iter()
            .filter_map(|manifest_path| {
                let root = manifest_path.parent()?.to_path_buf();
                Some(WorkspacePackage {
                    root,
                    manifest_path,
                })
            })
            .collect())
    }

    /// Returns dependency status using the saved manifest on disk.
    pub fn package_dependencies(
        &self,
        manifest_path: &Path,
        git_executable: Option<PathBuf>,
        cache_root: Option<PathBuf>,
    ) -> Result<Vec<PackageDependencyStatus>, LanguageOperationError> {
        let source = read_manifest_source(manifest_path)?;
        self.package_dependencies_from_source(manifest_path, &source, git_executable, cache_root)
    }

    /// Returns dependency status from an explicitly supplied manifest source.
    pub(super) fn package_dependencies_from_source(
        &self,
        manifest_path: &Path,
        source: &str,
        git_executable: Option<PathBuf>,
        cache_root: Option<PathBuf>,
    ) -> Result<Vec<PackageDependencyStatus>, LanguageOperationError> {
        dependency_status(
            manifest_path,
            source,
            &dependency_configuration(git_executable, cache_root),
        )
    }

    /// Explicitly fetches and locks selected dependencies.
    pub fn fetch_package_dependencies(
        &self,
        manifest_path: &Path,
        git_executable: Option<PathBuf>,
        cache_root: Option<PathBuf>,
        selected: Option<&str>,
        cancellation: &CancellationToken,
        progress: Option<&nwpkg::DependencyProgressReporter>,
    ) -> Result<Vec<PackageDependencyStatus>, LanguageOperationError> {
        let root = package_root(manifest_path)?;
        let result = execute_fetch(
            root,
            &dependency_configuration(git_executable, cache_root),
            selected,
            cancellation,
            progress,
        )?;
        self.invalidate_source(&root.join(nwpkg::PACKAGE_LOCK_FILENAME))?;
        Ok(result)
    }

    /// Resolves an update and retains it until an explicit apply call.
    pub fn plan_package_dependency_update(
        &self,
        manifest_path: &Path,
        git_executable: Option<PathBuf>,
        cache_root: Option<PathBuf>,
        selected: Option<&str>,
        cancellation: &CancellationToken,
        progress: Option<&nwpkg::DependencyProgressReporter>,
    ) -> Result<PackageDependencyPlan, LanguageOperationError> {
        let root = package_root(manifest_path)?;
        self.plan_package_dependency_update_at_root(
            root,
            git_executable,
            cache_root,
            selected,
            cancellation,
            progress,
        )
    }

    fn plan_package_dependency_update_at_root(
        &self,
        root: &Path,
        git_executable: Option<PathBuf>,
        cache_root: Option<PathBuf>,
        selected: Option<&str>,
        cancellation: &CancellationToken,
        progress: Option<&nwpkg::DependencyProgressReporter>,
    ) -> Result<PackageDependencyPlan, LanguageOperationError> {
        let configuration = dependency_configuration(git_executable, cache_root);
        let (plan, pending) =
            create_update_plan(root, &configuration, selected, cancellation, progress)?;
        let identity = PhysicalSourceId::resolve(root).map_err(|error| {
            LanguageOperationError::new(
                "nwpkg.preview.identity",
                format!("failed to resolve package {}: {error}", root.display()),
            )
        })?;
        lock(&self.state.dependency_plans, "dependency update plans")?
            .insert(identity, (plan.token.clone(), pending));
        Ok(plan)
    }

    /// Applies a previously returned dependency update token.
    pub fn apply_package_dependency_update(
        &self,
        manifest_path: &Path,
        token: &str,
    ) -> Result<(), LanguageOperationError> {
        let root = package_root(manifest_path)?;
        let identity = PhysicalSourceId::resolve(root).map_err(|error| {
            LanguageOperationError::new(
                "nwpkg.preview.identity",
                format!("failed to resolve package {}: {error}", root.display()),
            )
        })?;
        let pending = {
            let mut plans = lock(&self.state.dependency_plans, "dependency update plans")?;
            if !plans
                .get(&identity)
                .is_some_and(|(expected_token, _)| expected_token == token)
            {
                return Err(LanguageOperationError::new(
                    "nwpkg.preview.expired",
                    "dependency update preview expired; create a new preview",
                ));
            }
            plans.remove(&identity).map(|(_, pending)| pending)
        }
        .ok_or_else(|| {
            LanguageOperationError::new(
                "nwpkg.preview.expired",
                "dependency update preview expired; create a new preview",
            )
        })?;
        if !nwscript::physical_sources_equal(&pending.project_root, root) {
            return Err(LanguageOperationError::new(
                "nwpkg.preview.packageMismatch",
                "dependency update preview belongs to another package",
            ));
        }
        apply_update_plan(pending)?;
        self.invalidate_source(&root.join(nwpkg::PACKAGE_LOCK_FILENAME))
    }

    /// Removes managed Git packages proven unused by the global lock registry.
    pub fn clean_package_dependency_cache(
        &self,
        git_executable: Option<PathBuf>,
        cache_root: Option<PathBuf>,
        cancellation: &CancellationToken,
    ) -> Result<Vec<PathBuf>, LanguageOperationError> {
        clean_cache(
            &dependency_configuration(git_executable, cache_root),
            cancellation,
        )
    }

    /// Lists materialized source files exposed by one dependency route.
    pub fn package_dependency_sources(
        &self,
        manifest_path: &Path,
        route: &str,
        git_executable: Option<PathBuf>,
        cache_root: Option<PathBuf>,
        cancellation: &CancellationToken,
    ) -> Result<Vec<PackageDependencySource>, LanguageOperationError> {
        let source = read_manifest_source(manifest_path)?;
        self.package_dependency_sources_from_source(
            manifest_path,
            &source,
            route,
            git_executable,
            cache_root,
            cancellation,
        )
    }

    pub(super) fn package_dependency_sources_from_source(
        &self,
        manifest_path: &Path,
        source: &str,
        route: &str,
        git_executable: Option<PathBuf>,
        cache_root: Option<PathBuf>,
        cancellation: &CancellationToken,
    ) -> Result<Vec<PackageDependencySource>, LanguageOperationError> {
        list_dependency_sources(
            manifest_path,
            source,
            route,
            &dependency_configuration(git_executable, cache_root),
            cancellation,
        )
    }

    /// Reads exact bytes from one exposed dependency source.
    pub fn read_package_dependency_source(
        &self,
        manifest_path: &Path,
        route: &str,
        relative_path: &str,
        git_executable: Option<PathBuf>,
        cache_root: Option<PathBuf>,
    ) -> Result<PackageDependencySourceContents, LanguageOperationError> {
        let source = read_manifest_source(manifest_path)?;
        self.read_package_dependency_source_from_source(
            manifest_path,
            &source,
            route,
            relative_path,
            git_executable,
            cache_root,
        )
    }

    pub(super) fn read_package_dependency_source_from_source(
        &self,
        manifest_path: &Path,
        source: &str,
        route: &str,
        relative_path: &str,
        git_executable: Option<PathBuf>,
        cache_root: Option<PathBuf>,
    ) -> Result<PackageDependencySourceContents, LanguageOperationError> {
        read_dependency_source(
            manifest_path,
            source,
            route,
            relative_path,
            &dependency_configuration(git_executable, cache_root),
        )
    }

    /// Invalidates dependency plans and workspace discovery affected by a
    /// package-control or ignore-file notification.
    pub fn invalidate_source(&self, path: &Path) -> Result<(), LanguageOperationError> {
        if path
            .file_name()
            .is_some_and(|name| name == "nwpkg.toml" || name == "nwpkg.lock")
        {
            let resolved = nwscript::canonicalize_with_missing_suffix(path).map_err(|error| {
                format!(
                    "failed to resolve dependency plan source {}: {error}",
                    path.display()
                )
            })?;
            lock(&self.state.dependency_plans, "dependency update plans")?
                .retain(|root, _| !resolved.starts_with(root.path()));
        }
        if path
            .file_name()
            .is_some_and(|name| name == "nwpkg.toml" || name == ".gitignore" || name == ".ignore")
        {
            let changed_path =
                nwscript::canonicalize_with_missing_suffix(path).map_err(|error| {
                    format!(
                        "failed to resolve workspace discovery input {}: {error}",
                        path.display()
                    )
                })?;
            let roots = lock(&self.state.workspaces, "workspace registry")?
                .keys()
                .filter(|root| changed_path.starts_with(root.path()))
                .cloned()
                .collect::<Vec<_>>();
            for root in roots {
                let manifests = scan_workspace_manifests(root.path(), None)?;
                if let Some(inventory) =
                    lock(&self.state.workspaces, "workspace registry")?.get_mut(&root)
                {
                    inventory.manifests = manifests;
                    inventory.initialized = true;
                }
            }
        }
        Ok(())
    }

    /// Checks whether `path` is excluded by the deepest registered workspace.
    pub fn workspace_path_is_ignored(&self, path: &Path) -> Result<bool, LanguageOperationError> {
        if path
            .file_name()
            .is_some_and(|name| name == ".gitignore" || name == ".ignore")
        {
            return Ok(false);
        }
        let target =
            nwscript::canonicalize_with_missing_suffix(path).map_err(|error| error.to_string())?;
        let root = lock(&self.state.workspaces, "workspace registry")?
            .keys()
            .filter(|root| target.starts_with(root.path()))
            .max_by_key(|root| root.path().components().count())
            .cloned();
        let Some(root) = root else {
            return Ok(false);
        };
        Ok(workspace_path_is_ignored(root.path(), &target)?)
    }

    /// Computes package/workspace invalidation scopes. Since this authority
    /// owns no compiler sessions, package roots are empty.
    pub fn invalidation_scopes(
        &self,
        path: &Path,
    ) -> Result<WorkspaceInvalidationScopes, LanguageOperationError> {
        let target =
            nwscript::canonicalize_with_missing_suffix(path).map_err(|error| error.to_string())?;
        let workspace = target
            .file_name()
            .is_some_and(|name| name == "nwpkg.toml" || name == ".gitignore" || name == ".ignore")
            && lock(&self.state.workspaces, "workspace registry")?
                .keys()
                .any(|root| target.starts_with(root.path()));
        Ok(WorkspaceInvalidationScopes {
            package_roots: Vec::new(),
            workspace,
        })
    }

    /// Invalidates all package-only caches and pending previews.
    pub fn invalidate_all(&self) -> Result<(), LanguageOperationError> {
        for inventory in lock(&self.state.workspaces, "workspace registry")?.values_mut() {
            inventory.initialized = false;
            inventory.manifests.clear();
        }
        lock(&self.state.dependency_plans, "dependency update plans")?.clear();
        Ok(())
    }

    /// Resolves the deepest package owning a physical source.
    pub fn resolve_package_root(&self, path: &Path) -> Result<PathBuf, LanguageOperationError> {
        discover_package_root(path, path.parent()).map_err(|message| {
            LanguageOperationError::new("nwpkg.ownership", message).with_path(path)
        })
    }

    /// Releases the dependency preview associated with the package owning a
    /// path.
    pub fn release_package(&self, path: &Path) -> Result<(), LanguageOperationError> {
        let root = discover_package_root(path, None)?;
        let identity = PhysicalSourceId::resolve(&root)
            .map_err(|error| format!("failed to resolve package {}: {error}", root.display()))?;
        lock(&self.state.dependency_plans, "dependency update plans")?.remove(&identity);
        Ok(())
    }
}

fn package_root(manifest_path: &Path) -> Result<&Path, LanguageOperationError> {
    manifest_path.parent().ok_or_else(|| {
        LanguageOperationError::new(
            "nwpkg.manifest.noRoot",
            format!("manifest has no package root: {}", manifest_path.display()),
        )
    })
}

fn read_manifest_source(path: &Path) -> Result<String, LanguageOperationError> {
    fs::read_to_string(path).map_err(|error| {
        LanguageOperationError::new(
            "nwpkg.manifest.read",
            format!("failed to read manifest {}: {error}", path.display()),
        )
        .with_path(path)
    })
}

pub(super) fn dependency_configuration(
    git_executable: Option<PathBuf>,
    cache_root: Option<PathBuf>,
) -> nwpkg::DependencyResolverConfiguration {
    let mut configuration = nwpkg::DependencyResolverConfiguration::from_environment();
    if let Some(git_executable) = git_executable {
        configuration.git_executable = git_executable;
    }
    if let Some(cache_root) = cache_root {
        configuration.cache_root = cache_root;
    }
    configuration
}

pub(super) fn discover_package_root(
    path: &Path,
    fallback: Option<&Path>,
) -> Result<PathBuf, String> {
    if let Some(root) = nwpkg::find_project_root(path).map_err(|error| error.to_string())? {
        return Ok(root);
    }
    let selected = fallback.unwrap_or(path);
    nwscript::canonicalize_with_missing_suffix(selected).map_err(|error| {
        format!(
            "failed to resolve non-package source root {}: {error}",
            selected.display()
        )
    })
}

pub(super) fn lock<'a, T>(mutex: &'a Mutex<T>, label: &str) -> Result<MutexGuard<'a, T>, String> {
    mutex
        .lock()
        .map_err(|error| format!("{label} is poisoned: {error}"))
}

fn scan_workspace_manifests(
    root: &Path,
    cancellation: Option<&CancellationToken>,
) -> Result<BTreeSet<PathBuf>, String> {
    const MAX_WORKSPACE_DIRECTORIES: usize = 100_000;
    const MAX_WORKSPACE_ENTRIES: usize = 1_000_000;
    const MAX_WORKSPACE_PACKAGES: usize = 20_000;
    const MAX_WORKSPACE_DEPTH: usize = 512;

    let mut manifests = BTreeSet::new();
    let mut directories_seen = 0_usize;
    let mut entries_seen = 0_usize;
    for entry in workspace_walker(root, None).build() {
        if let Some(cancellation) = cancellation {
            cancellation.check().map_err(|error| error.to_string())?;
        }
        let entry = entry.map_err(|error| {
            format!("failed to walk workspace below {}: {error}", root.display())
        })?;
        if entry.depth() > MAX_WORKSPACE_DEPTH {
            return Err(format!(
                "workspace package discovery exceeded maximum depth {MAX_WORKSPACE_DEPTH} below {}",
                root.display()
            ));
        }
        entries_seen = entries_seen.saturating_add(1);
        if entries_seen > MAX_WORKSPACE_ENTRIES {
            return Err(format!(
                "workspace package discovery exceeded {MAX_WORKSPACE_ENTRIES} entries below {}",
                root.display()
            ));
        }
        let Some(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            directories_seen = directories_seen.saturating_add(1);
            if directories_seen > MAX_WORKSPACE_DIRECTORIES {
                return Err(format!(
                    "workspace package discovery exceeded {MAX_WORKSPACE_DIRECTORIES} directories \
                     below {}",
                    root.display()
                ));
            }
            continue;
        }
        if !file_type.is_file() || entry.file_name() != nwpkg::PROJECT_MANIFEST_FILENAME {
            continue;
        }
        manifests.insert(
            nwscript::canonicalize_with_missing_suffix(entry.path())
                .map_err(|error| error.to_string())?,
        );
        if manifests.len() > MAX_WORKSPACE_PACKAGES {
            return Err(format!(
                "workspace package discovery exceeded {MAX_WORKSPACE_PACKAGES} packages below {}",
                root.display()
            ));
        }
    }
    Ok(manifests)
}

fn workspace_path_is_ignored(root: &Path, target: &Path) -> Result<bool, String> {
    let mut probe = target;
    while !probe.exists() && probe != root {
        let Some(parent) = probe.parent() else {
            break;
        };
        probe = parent;
    }
    for entry in workspace_walker(root, Some(probe)).build() {
        let entry = entry.map_err(|error| {
            format!(
                "failed to evaluate workspace ignore rules below {}: {error}",
                root.display()
            )
        })?;
        if entry.path() == probe {
            return Ok(false);
        }
    }
    Ok(true)
}

fn workspace_walker(root: &Path, descendant: Option<&Path>) -> WalkBuilder {
    let mut builder = WalkBuilder::new(root);
    builder
        .follow_links(false)
        .hidden(false)
        .parents(true)
        .ignore(true)
        .git_global(true)
        .git_ignore(true)
        .git_exclude(true)
        .require_git(false);
    let descendant = descendant.map(Path::to_path_buf);
    builder.filter_entry(move |entry| {
        !matches!(
            entry.file_name().to_str(),
            Some(".git" | "node_modules" | "target")
        ) && descendant
            .as_ref()
            .is_none_or(|target| target.starts_with(entry.path()))
    });
    builder
}

#[cfg(test)]
mod tests {
    use std::fs;

    use nwscript::CancellationToken;
    use tempfile::tempdir;

    use super::PackageService;

    fn manifest(name: &str, source: &str, dependencies: &str) -> String {
        format!(
            "[project]\nname = \"{name}\"\nkind = \"include\"\n\n[source]\npath = \
             \"{source}\"\n{dependencies}"
        )
    }

    #[test]
    fn package_authority_has_only_package_state_and_mutations() {
        let directory = tempdir().expect("temporary directory");
        let app = directory.path().join("app");
        let shared = directory.path().join("shared");
        fs::create_dir_all(app.join("src")).expect("create app source");
        fs::create_dir_all(shared.join("src")).expect("create shared source");
        fs::write(
            app.join("nwpkg.toml"),
            manifest(
                "app",
                "src",
                "\n[dependencies]\nshared = { path = \"../shared\" }\n",
            ),
        )
        .expect("write app manifest");
        fs::write(shared.join("nwpkg.toml"), manifest("shared", "src", ""))
            .expect("write shared manifest");
        fs::write(shared.join("src/shared.nss"), "void Shared() {}\n")
            .expect("write shared source");

        let service = PackageService::new();
        service
            .add_workspace(directory.path())
            .expect("register workspace");
        assert_eq!(
            service
                .workspace_packages(None)
                .expect("discover packages")
                .len(),
            2
        );
        assert!(
            !service
                .workspace_path_is_ignored(&app.join("nwpkg.toml"))
                .expect("active path")
        );

        let manifest_path = app.join("nwpkg.toml");
        let statuses = service
            .package_dependencies(&manifest_path, None, Some(directory.path().join("cache")))
            .expect("list dependencies");
        assert_eq!(statuses.len(), 1);
        let status = statuses
            .first()
            .expect("the dependency status should exist");
        assert_eq!(status.name, "shared");
        assert_eq!(status.state, "live");

        let fetched = service
            .fetch_package_dependencies(
                &manifest_path,
                None,
                Some(directory.path().join("cache")),
                None,
                &CancellationToken::new(),
                None,
            )
            .expect("fetch dependency");
        assert_eq!(fetched.len(), 1);
        service
            .clean_package_dependency_cache(
                None,
                Some(directory.path().join("cache")),
                &CancellationToken::new(),
            )
            .expect("clean dependency cache");

        let plan = service
            .plan_package_dependency_update(
                &manifest_path,
                None,
                Some(directory.path().join("cache")),
                None,
                &CancellationToken::new(),
                None,
            )
            .expect("plan dependency update");
        service
            .apply_package_dependency_update(&manifest_path, &plan.token)
            .expect("apply dependency update");
        assert!(app.join("nwpkg.lock").is_file());

        let sources = service
            .package_dependency_sources(
                &manifest_path,
                "shared",
                None,
                Some(directory.path().join("cache")),
                &CancellationToken::new(),
            )
            .expect("list dependency sources");
        assert_eq!(sources.len(), 2);
        let source = sources
            .iter()
            .find(|source| source.relative_path.ends_with("shared.nss"))
            .expect("NWScript dependency source");
        let contents = service
            .read_package_dependency_source(
                &manifest_path,
                "shared",
                &source.relative_path,
                None,
                Some(directory.path().join("cache")),
            )
            .expect("read dependency source");
        assert_eq!(contents.bytes, b"void Shared() {}\n");

        service
            .invalidate_source(&manifest_path)
            .expect("invalidate package control file");
        service
            .release_package(&app)
            .expect("release package preview");
        service
            .remove_workspace(directory.path())
            .expect("remove workspace");
        assert!(
            service
                .workspace_packages(None)
                .expect("empty workspace")
                .is_empty()
        );
    }
}
