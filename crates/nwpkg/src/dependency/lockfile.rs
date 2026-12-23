use std::{fs, path::Path};

use nwtypes::checksums;
use serde::{Deserialize, Serialize};

use crate::{
    NwpkgError, NwpkgErrorKind, PACKAGE_LOCK_FILENAME, PROJECT_MANIFEST_FILENAME,
    dependency::model::DependencyLock, fs::atomic_write, manifest::read_project_manifest,
};

#[derive(Debug, Default, Serialize, Deserialize)]
struct DependencyLockEnvelope {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dependency_resolution: Option<DependencyLock>,
}

/// Reads and validates the dependency-resolution section of `nwpkg.lock`.
///
/// # Errors
///
/// Fails when the lock cannot be read, decoded, or validated.
pub fn read_dependency_lock(project_root: &Path) -> Result<Option<DependencyLock>, NwpkgError> {
    let path = project_root.join(PACKAGE_LOCK_FILENAME);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(NwpkgError::at(
                NwpkgErrorKind::Io,
                &path,
                format!("failed to read dependency lock: {error}"),
            ));
        }
    };
    let envelope = toml::from_str::<DependencyLockEnvelope>(&text).map_err(|error| {
        NwpkgError::at(
            NwpkgErrorKind::Parse,
            &path,
            format!("failed to parse dependency lock: {error}"),
        )
    })?;
    if let Some(lock) = &envelope.dependency_resolution {
        lock.validate(&path)?;
    }
    Ok(envelope.dependency_resolution)
}

/// Atomically replaces the dependency-resolution section while retaining pack
/// provenance stored in the same lock document.
///
/// # Errors
///
/// Fails when either section is invalid or cannot be persisted.
pub fn write_dependency_lock(project_root: &Path, lock: &DependencyLock) -> Result<(), NwpkgError> {
    let path = project_root.join(PACKAGE_LOCK_FILENAME);
    lock.validate(&path)?;
    let mut document = match fs::read_to_string(&path) {
        Ok(text) => toml::from_str::<toml::Table>(&text).map_err(|error| {
            NwpkgError::at(
                NwpkgErrorKind::Parse,
                &path,
                format!("failed to parse existing lock before update: {error}"),
            )
        })?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => toml::Table::new(),
        Err(error) => {
            return Err(NwpkgError::at(
                NwpkgErrorKind::Io,
                &path,
                format!("failed to read existing lock before update: {error}"),
            ));
        }
    };
    let encoded = toml::Value::try_from(lock).map_err(|error| {
        NwpkgError::at(
            NwpkgErrorKind::Parse,
            &path,
            format!("failed to encode dependency lock: {error}"),
        )
    })?;
    document.insert("dependency_resolution".to_string(), encoded);
    let text = toml::to_string_pretty(&document).map_err(|error| {
        NwpkgError::at(
            NwpkgErrorKind::Parse,
            &path,
            format!("failed to serialize dependency lock: {error}"),
        )
    })?;
    atomic_write(&path, text.as_bytes(), true)
}

/// Adds an empty dependency graph to a new lockfile and keeps existing artifact
/// records. For projects with dependencies, run `nwnrs nwpkg fetch` instead.
///
/// # Errors
///
/// Fails if the manifest is missing, invalid, unreadable or declares
/// dependencies, or if hashing or atomic replacement fails.
pub fn write_initial_dependency_lock(project_root: &Path) -> Result<(), NwpkgError> {
    let manifest_path = project_root.join(PROJECT_MANIFEST_FILENAME);
    let manifest = read_project_manifest(project_root)?.ok_or_else(|| {
        NwpkgError::at(
            NwpkgErrorKind::NotFound,
            &manifest_path,
            "cannot initialize nwpkg.lock without nwpkg.toml",
        )
    })?;
    if !manifest.dependencies.is_empty() {
        return Err(NwpkgError::at(
            NwpkgErrorKind::Validation,
            &manifest_path,
            "cannot initialize an empty lock for a project with dependencies; run `nwnrs nwpkg \
             fetch`",
        ));
    }
    let manifest_bytes = fs::read(&manifest_path).map_err(|error| {
        NwpkgError::at(
            NwpkgErrorKind::Io,
            &manifest_path,
            format!("failed to read project manifest for lock initialization: {error}"),
        )
    })?;
    write_dependency_lock(
        project_root,
        &DependencyLock {
            manifest_sha256: checksums::sha256_digest(&manifest_bytes).to_string(),
            root:            Default::default(),
            packages:        Default::default(),
        },
    )
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, fs};

    use tempfile::TempDir;

    use super::{read_dependency_lock, write_dependency_lock, write_initial_dependency_lock};
    use crate::{DependencyLock, LockedDependency, LockedDependencySource, PACKAGE_LOCK_FILENAME};

    #[test]
    fn initial_lock_records_an_empty_graph_and_manifest_hash() {
        let fixture = TempDir::new().expect("create lock fixture");
        let root = fixture.path();
        fs::write(
            root.join(crate::PROJECT_MANIFEST_FILENAME),
            "[project]\nname = \"shared\"\nkind = \"include\"\n\n[source]\npath = \".\"\n",
        )
        .expect("write manifest");

        write_initial_dependency_lock(root).expect("initialize dependency lock");
        let lock = read_dependency_lock(root)
            .expect("read dependency lock")
            .expect("dependency section");
        assert!(lock.root.is_empty());
        assert!(lock.packages.is_empty());
        assert_eq!(lock.manifest_sha256.len(), 64);
    }

    #[test]
    fn dependency_lock_update_preserves_pack_provenance() {
        let fixture = TempDir::new().expect("create lock fixture");
        let root = fixture.path();
        fs::write(
            root.join(PACKAGE_LOCK_FILENAME),
            "kind = \"mod\"\nproject_name = \"fixture\"\n",
        )
        .expect("write pack lock section");
        let dependency = LockedDependency {
            name:            "shared".to_string(),
            source:          LockedDependencySource::Path {
                path: "../shared".into(),
            },
            manifest_sha256: "b".repeat(64),
            dependencies:    BTreeMap::new(),
        };
        let lock = DependencyLock {
            manifest_sha256: "a".repeat(64),
            root:            BTreeMap::from([("shared".to_string(), "shared".to_string())]),
            packages:        BTreeMap::from([("shared".to_string(), dependency)]),
        };

        write_dependency_lock(root, &lock).expect("write dependency section");
        assert_eq!(
            read_dependency_lock(root).expect("read dependency section"),
            Some(lock)
        );
        let document = fs::read_to_string(root.join(PACKAGE_LOCK_FILENAME))
            .expect("read unified lock document");
        assert!(document.contains("project_name = \"fixture\""));
        assert!(document.contains("[dependency_resolution]"));
    }
}
