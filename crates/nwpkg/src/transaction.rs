//! Plans edits and records rollback data. Commit loose files here or pass
//! archive entries to an archive writer with the same expected fingerprints and
//! undo data.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Cursor,
    path::{Path, PathBuf},
};

use nwtypes::erf::{read_erf_from_file, write_erf_archive};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    NwpkgError, NwpkgErrorKind,
    fs::atomic_write,
    package::{PackageContext, PackageFingerprint},
};

/// Fingerprint of one resource payload.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ContentFingerprint {
    /// Lowercase SHA-256 digest.
    pub digest:     String,
    /// Payload byte length.
    pub byte_count: u64,
}

impl ContentFingerprint {
    /// Hashes an in-memory payload.
    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(bytes);
        Self {
            digest:     digest_hex(hasher.finalize()),
            byte_count: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
        }
    }

    /// Hashes a physical file.
    pub fn from_path(path: impl AsRef<Path>) -> Result<Self, NwpkgError> {
        let path = path.as_ref();
        let bytes = fs::read(path).map_err(|error| {
            NwpkgError::at(
                NwpkgErrorKind::Io,
                path,
                format!("failed to fingerprint file: {error}"),
            )
        })?;
        Ok(Self::from_bytes(&bytes))
    }
}

/// Expected state of a target before a transaction applies.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ExpectedContent {
    /// The target must not exist.
    Missing,
    /// The target must have this exact content fingerprint.
    Present(ContentFingerprint),
    /// Skip preflight content matching; useful only for explicit callers.
    Unspecified,
}

impl ExpectedContent {
    /// Reads the expected state of a loose file.
    pub fn from_path(path: impl AsRef<Path>) -> Result<Self, NwpkgError> {
        let path = path.as_ref();
        match fs::metadata(path) {
            Ok(metadata) if metadata.is_file() => {
                Ok(Self::Present(ContentFingerprint::from_path(path)?))
            }
            Ok(_) => Err(NwpkgError::at(
                NwpkgErrorKind::Validation,
                path,
                "transaction target exists but is not a regular file",
            )),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::Missing),
            Err(error) => Err(NwpkgError::at(
                NwpkgErrorKind::Io,
                path,
                format!("failed to inspect transaction target: {error}"),
            )),
        }
    }
}

/// Complete prior payload needed to restore one resource.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PreviousContent {
    /// The target was absent before the transaction.
    Absent,
    /// The target existed with these exact bytes.
    Present(Vec<u8>),
}

impl PreviousContent {
    fn expected(&self) -> ExpectedContent {
        match self {
            Self::Absent => ExpectedContent::Missing,
            Self::Present(bytes) => ExpectedContent::Present(ContentFingerprint::from_bytes(bytes)),
        }
    }
}

/// A loose-file mutation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LooseMutation {
    /// Atomically create or replace a file.
    Write {
        /// Destination file path.
        path:     PathBuf,
        /// New file bytes.
        contents: Vec<u8>,
    },
    /// Remove a file that is expected to exist.
    Delete {
        /// File path to remove.
        path: PathBuf,
    },
}

/// An archive-entry mutation planned by a package operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveEntryMutation {
    /// Owning archive path.
    pub archive:  PathBuf,
    /// Exact archive entry name, retaining authored spelling.
    pub entry:    String,
    /// New entry bytes; `None` means remove the entry.
    pub contents: Option<Vec<u8>>,
}

/// Transaction mutation, including its expected precondition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum StagedMutation {
    /// Loose file change.
    Loose {
        /// Expected state before applying.
        expected: ExpectedContent,
        /// Mutation to perform.
        mutation: LooseMutation,
    },
    /// Archive entry change. The archive fingerprint guards the whole archive;
    /// entry state guards the named entry when the backend can inspect it.
    Archive {
        /// Expected archive file state.
        expected_archive: ExpectedContent,
        /// Expected named-entry state.
        expected_entry:   ExpectedContent,
        /// Mutation to perform.
        mutation:         ArchiveEntryMutation,
    },
}

/// Exhaustive inverse metadata for one mutation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum InverseMutation {
    /// Restores a loose file to its exact prior state.
    Loose {
        /// File path to restore.
        path:           PathBuf,
        /// Prior file bytes or absence.
        previous:       PreviousContent,
        /// Expected post-transaction state before undo.
        expected_after: ExpectedContent,
    },
    /// Restores an archive entry to its exact prior state.
    Archive {
        /// Archive path.
        archive:                PathBuf,
        /// Exact entry name.
        entry:                  String,
        /// Prior entry bytes or absence.
        previous:               PreviousContent,
        /// Expected post-transaction archive state before undo.
        expected_after_archive: ExpectedContent,
        /// Expected post-transaction entry state before undo.
        expected_after_entry:   ExpectedContent,
    },
}

/// Exhaustive inverse payload returned to an editor/session coordinator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InverseMetadata {
    /// Mutations in reverse application order.
    pub mutations: Vec<InverseMutation>,
}

/// Summary of work represented by a staged transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransactionImpact {
    /// Number of staged mutations.
    pub mutation_count:      usize,
    /// Number of loose-file targets.
    pub loose_file_count:    usize,
    /// Number of archive-entry targets.
    pub archive_entry_count: usize,
    /// Number of inverse records.
    pub inverse_count:       usize,
}

/// A package-wide staged transaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedTransaction {
    /// Stable caller-supplied operation identity.
    pub id:               String,
    /// Human-readable operation label.
    pub label:            String,
    /// Optional owning package fingerprint checked before commit.
    pub expected_package: Option<PackageFingerprint>,
    /// Ordered forward changes.
    pub mutations:        Vec<StagedMutation>,
    /// Exhaustive inverse metadata in reverse order.
    pub inverse:          InverseMetadata,
}

impl StagedTransaction {
    /// Starts an empty transaction.
    #[must_use]
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id:               id.into(),
            label:            label.into(),
            expected_package: None,
            mutations:        Vec::new(),
            inverse:          InverseMetadata {
                mutations: Vec::new(),
            },
        }
    }

    /// Builds a new staged transaction that applies exhaustive inverse
    /// metadata returned by an earlier commit.
    ///
    /// Current loose-file and archive-entry bytes are captured as the inverse
    /// of this new transaction, so the returned transaction can itself be
    /// committed to implement redo. Every recorded postcondition is verified
    /// before any target is changed.
    pub fn from_inverse(
        id: impl Into<String>,
        label: impl Into<String>,
        inverse: &InverseMetadata,
    ) -> Result<Self, NwpkgError> {
        let mut transaction = Self::new(id, label);
        let mut archives = BTreeMap::new();
        for mutation in &inverse.mutations {
            match mutation {
                InverseMutation::Loose {
                    path,
                    previous,
                    expected_after,
                } => {
                    let current = read_previous_file(path)?;
                    validate_expected(
                        path,
                        expected_after,
                        &current.expected(),
                        "transaction target changed since the inverse was recorded",
                    )?;
                    match previous {
                        PreviousContent::Absent => {
                            transaction.stage_loose_delete(
                                path,
                                expected_after.clone(),
                                current,
                            )?;
                        }
                        PreviousContent::Present(contents) => transaction.stage_loose_write(
                            path,
                            expected_after.clone(),
                            current,
                            contents.clone(),
                        )?,
                    }
                }
                InverseMutation::Archive {
                    archive,
                    entry,
                    previous,
                    expected_after_archive,
                    expected_after_entry,
                } => {
                    let current_archive = read_previous_file(archive)?;
                    validate_expected(
                        archive,
                        expected_after_archive,
                        &current_archive.expected(),
                        "archive changed since the inverse was recorded",
                    )?;
                    let archive_key = normalized_path(archive);
                    if !archives.contains_key(&archive_key) {
                        let parsed = read_erf_from_file(archive).map_err(|error| {
                            NwpkgError::at(
                                NwpkgErrorKind::Validation,
                                archive,
                                format!("failed to parse inverse transaction archive: {error}"),
                            )
                        })?;
                        archives.insert(archive_key.clone(), parsed);
                    }
                    let parsed = archives.get(&archive_key).ok_or_else(|| {
                        NwpkgError::at(
                            NwpkgErrorKind::Validation,
                            archive,
                            "inverse transaction archive cache is incomplete",
                        )
                    })?;
                    let current_entry = parsed
                        .entry_bytes(entry)
                        .map_err(|error| {
                            NwpkgError::at(
                                NwpkgErrorKind::Validation,
                                archive,
                                format!("failed to read inverse archive entry {entry}: {error}"),
                            )
                        })?
                        .map_or(PreviousContent::Absent, PreviousContent::Present);
                    validate_expected(
                        archive,
                        expected_after_entry,
                        &current_entry.expected(),
                        &format!("archive entry {entry} changed since the inverse was recorded"),
                    )?;
                    transaction.stage_archive_entry(
                        archive,
                        entry,
                        expected_after_archive.clone(),
                        expected_after_entry.clone(),
                        current_entry,
                        match previous {
                            PreviousContent::Absent => None,
                            PreviousContent::Present(contents) => Some(contents.clone()),
                        },
                    )?;
                }
            }
        }
        Ok(transaction)
    }

    /// Associates the transaction with a package snapshot fingerprint.
    #[must_use]
    pub fn with_expected_package(mut self, fingerprint: PackageFingerprint) -> Self {
        self.expected_package = Some(fingerprint);
        self
    }

    /// Stages a loose write and its exact inverse.
    pub fn stage_loose_write(
        &mut self,
        path: impl Into<PathBuf>,
        expected: ExpectedContent,
        previous: PreviousContent,
        contents: impl Into<Vec<u8>>,
    ) -> Result<(), NwpkgError> {
        let path = path.into();
        let contents = contents.into();
        if !matches!(expected, ExpectedContent::Unspecified) && expected != previous.expected() {
            return Err(NwpkgError::at(
                NwpkgErrorKind::Validation,
                &path,
                "loose write inverse does not match its expected precondition",
            ));
        }
        let expected_after = ExpectedContent::Present(ContentFingerprint::from_bytes(&contents));
        self.ensure_unique_target(format!("file:{}", normalized_path(&path)))?;
        self.mutations.push(StagedMutation::Loose {
            expected,
            mutation: LooseMutation::Write {
                path: path.clone(),
                contents,
            },
        });
        self.inverse.mutations.insert(
            0,
            InverseMutation::Loose {
                path,
                previous,
                expected_after,
            },
        );
        Ok(())
    }

    /// Stages a loose delete and its exact inverse.
    pub fn stage_loose_delete(
        &mut self,
        path: impl Into<PathBuf>,
        expected: ExpectedContent,
        previous: PreviousContent,
    ) -> Result<(), NwpkgError> {
        let path = path.into();
        if !matches!(expected, ExpectedContent::Unspecified) && expected != previous.expected() {
            return Err(NwpkgError::at(
                NwpkgErrorKind::Validation,
                &path,
                "loose delete inverse does not match its expected precondition",
            ));
        }
        self.ensure_unique_target(format!("file:{}", normalized_path(&path)))?;
        self.mutations.push(StagedMutation::Loose {
            expected,
            mutation: LooseMutation::Delete {
                path: path.clone()
            },
        });
        self.inverse.mutations.insert(
            0,
            InverseMutation::Loose {
                path,
                previous,
                expected_after: ExpectedContent::Missing,
            },
        );
        Ok(())
    }

    /// Stages an archive entry replacement/removal and exact inverse data.
    pub fn stage_archive_entry(
        &mut self,
        archive: impl Into<PathBuf>,
        entry: impl Into<String>,
        expected_archive: ExpectedContent,
        expected_entry: ExpectedContent,
        previous: PreviousContent,
        contents: Option<Vec<u8>>,
    ) -> Result<(), NwpkgError> {
        let archive = archive.into();
        let entry = entry.into();
        if !matches!(expected_entry, ExpectedContent::Unspecified)
            && expected_entry != previous.expected()
        {
            return Err(NwpkgError::at(
                NwpkgErrorKind::Validation,
                &archive,
                "archive inverse does not match its expected entry precondition",
            ));
        }
        self.ensure_unique_target(format!(
            "archive:{}:{}",
            normalized_path(&archive),
            entry.to_ascii_lowercase()
        ))?;
        let expected_after_entry = contents
            .as_deref()
            .map_or(ExpectedContent::Missing, |bytes| {
                ExpectedContent::Present(ContentFingerprint::from_bytes(bytes))
            });
        self.mutations.push(StagedMutation::Archive {
            expected_archive,
            expected_entry,
            mutation: ArchiveEntryMutation {
                archive: archive.clone(),
                entry: entry.clone(),
                contents,
            },
        });
        self.inverse.mutations.insert(
            0,
            InverseMutation::Archive {
                archive,
                entry,
                previous,
                expected_after_archive: ExpectedContent::Unspecified,
                expected_after_entry,
            },
        );
        Ok(())
    }

    /// Returns a preflight summary.
    #[must_use]
    pub fn impact(&self) -> TransactionImpact {
        let loose_file_count = self
            .mutations
            .iter()
            .filter(|mutation| matches!(mutation, StagedMutation::Loose { .. }))
            .count();
        let archive_entry_count = self.mutations.len().saturating_sub(loose_file_count);
        TransactionImpact {
            mutation_count: self.mutations.len(),
            loose_file_count,
            archive_entry_count,
            inverse_count: self.inverse.mutations.len(),
        }
    }

    /// Validates duplicate targets, inverse coverage, and current loose-file
    /// fingerprints without changing the filesystem.
    pub fn preflight_loose(&self) -> Result<(), NwpkgError> {
        if self.mutations.len() != self.inverse.mutations.len() {
            return Err(NwpkgError::new(
                NwpkgErrorKind::Validation,
                "transaction does not have exhaustive inverse metadata",
            ));
        }
        for mutation in &self.mutations {
            if let StagedMutation::Loose {
                expected,
                mutation,
            } = mutation
            {
                let path = match mutation {
                    LooseMutation::Write {
                        path, ..
                    }
                    | LooseMutation::Delete {
                        path,
                    } => path,
                };
                let actual = ExpectedContent::from_path(path)?;
                if !matches!(expected, ExpectedContent::Unspecified) && &actual != expected {
                    return Err(NwpkgError::at(
                        NwpkgErrorKind::Validation,
                        path,
                        "transaction target changed since it was staged",
                    ));
                }
            }
        }
        Ok(())
    }

    /// Commits a transaction containing loose-file mutations only.
    ///
    /// Archive mutations are rejected here; an archive backend can consume
    /// [`Self::mutations`] and use the same inverse metadata in one
    /// archive-level atomic replacement.
    pub fn commit_loose(&self) -> Result<TransactionReceipt, NwpkgError> {
        if self
            .mutations
            .iter()
            .any(|mutation| matches!(mutation, StagedMutation::Archive { .. }))
        {
            return Err(NwpkgError::new(
                NwpkgErrorKind::Validation,
                "archive mutations require an archive transaction backend",
            ));
        }
        self.preflight_loose()?;
        let prepared = self.prepare_loose_files()?;
        let mut applied = 0_usize;
        for file in &prepared {
            if let Err(error) = apply_prepared_file(file) {
                for previous in prepared.iter().take(applied).rev() {
                    let _ = restore_prepared_file(previous);
                }
                return Err(error);
            }
            applied = applied.saturating_add(1);
        }
        Ok(TransactionReceipt {
            id:      self.id.clone(),
            inverse: self.inverse.clone(),
        })
    }

    /// Commits loose files and ERF-family archive entries as one staged,
    /// rollback-capable package transaction.
    ///
    /// Every precondition and every archive serialization is completed before
    /// the first target is replaced. If a later replacement fails, all prior
    /// files are restored from their exact original bytes. The returned
    /// inverse records the final archive fingerprint for coordinated undo.
    pub fn commit(
        &self,
        package: Option<&PackageContext>,
    ) -> Result<TransactionReceipt, NwpkgError> {
        self.preflight_package(package)?;
        if self.mutations.len() != self.inverse.mutations.len() {
            return Err(NwpkgError::new(
                NwpkgErrorKind::Validation,
                "transaction does not have exhaustive inverse metadata",
            ));
        }

        let mut prepared = self.prepare_loose_files()?;
        let archives = self.prepare_archives()?;
        prepared.extend(archives.files);

        let mut applied = 0_usize;
        for file in &prepared {
            if let Err(error) = apply_prepared_file(file) {
                for previous in prepared.iter().take(applied).rev() {
                    let _ = restore_prepared_file(previous);
                }
                return Err(error);
            }
            applied = applied.saturating_add(1);
        }

        let mut inverse = self.inverse.clone();
        for mutation in &mut inverse.mutations {
            if let InverseMutation::Archive {
                archive,
                expected_after_archive,
                ..
            } = mutation
                && let Some(fingerprint) = archives.after.get(&normalized_path(archive))
            {
                *expected_after_archive = ExpectedContent::Present(fingerprint.clone());
            }
        }
        Ok(TransactionReceipt {
            id: self.id.clone(),
            inverse,
        })
    }

    fn preflight_package(&self, package: Option<&PackageContext>) -> Result<(), NwpkgError> {
        let Some(expected) = &self.expected_package else {
            return Ok(());
        };
        let package = package.ok_or_else(|| {
            NwpkgError::new(
                NwpkgErrorKind::Validation,
                "transaction requires an owning package fingerprint",
            )
        })?;
        let actual = package.fingerprint()?;
        if &actual == expected {
            Ok(())
        } else {
            Err(NwpkgError::at(
                NwpkgErrorKind::Validation,
                &package.project_root,
                "package changed since the transaction was staged",
            ))
        }
    }

    fn prepare_loose_files(&self) -> Result<Vec<PreparedFile>, NwpkgError> {
        let mut prepared = Vec::new();
        for mutation in &self.mutations {
            let StagedMutation::Loose {
                expected,
                mutation,
            } = mutation
            else {
                continue;
            };
            let (path, contents) = match mutation {
                LooseMutation::Write {
                    path,
                    contents,
                } => (path, Some(contents.clone())),
                LooseMutation::Delete {
                    path,
                } => (path, None),
            };
            let previous = read_previous_file(path)?;
            let actual = previous.expected();
            if !matches!(expected, ExpectedContent::Unspecified) && &actual != expected {
                return Err(NwpkgError::at(
                    NwpkgErrorKind::Validation,
                    path,
                    "transaction target changed since it was staged",
                ));
            }
            prepared.push(PreparedFile {
                path: path.clone(),
                previous,
                contents,
            });
        }
        Ok(prepared)
    }

    fn prepare_archives(&self) -> Result<PreparedArchives, NwpkgError> {
        let mut grouped = BTreeMap::<String, Vec<&StagedMutation>>::new();
        for mutation in &self.mutations {
            if let StagedMutation::Archive {
                mutation: archive_mutation,
                ..
            } = mutation
            {
                grouped
                    .entry(normalized_path(&archive_mutation.archive))
                    .or_default()
                    .push(mutation);
            }
        }
        let mut result = PreparedArchives::default();
        for mutations in grouped.values() {
            let Some(StagedMutation::Archive {
                mutation: first, ..
            }) = mutations.first().copied()
            else {
                continue;
            };
            let archive_path = &first.archive;
            let original = fs::read(archive_path).map_err(|error| {
                NwpkgError::at(
                    NwpkgErrorKind::Io,
                    archive_path,
                    format!("failed to read transaction archive: {error}"),
                )
            })?;
            let actual_archive =
                ExpectedContent::Present(ContentFingerprint::from_bytes(&original));
            let mut archive = read_erf_from_file(archive_path).map_err(|error| {
                NwpkgError::at(
                    NwpkgErrorKind::Validation,
                    archive_path,
                    format!("failed to parse transaction archive: {error}"),
                )
            })?;
            for mutation in mutations {
                let StagedMutation::Archive {
                    expected_archive,
                    expected_entry,
                    mutation,
                } = mutation
                else {
                    continue;
                };
                if !matches!(expected_archive, ExpectedContent::Unspecified)
                    && expected_archive != &actual_archive
                {
                    return Err(NwpkgError::at(
                        NwpkgErrorKind::Validation,
                        archive_path,
                        "transaction archive changed since it was staged",
                    ));
                }
                let previous = archive
                    .entry_bytes(&mutation.entry)
                    .map_err(|error| {
                        NwpkgError::at(
                            NwpkgErrorKind::Validation,
                            archive_path,
                            format!("failed to read archive entry {}: {error}", mutation.entry),
                        )
                    })?
                    .map_or(PreviousContent::Absent, PreviousContent::Present);
                let actual_entry = previous.expected();
                if !matches!(expected_entry, ExpectedContent::Unspecified)
                    && expected_entry != &actual_entry
                {
                    return Err(NwpkgError::at(
                        NwpkgErrorKind::Validation,
                        archive_path,
                        format!(
                            "archive entry {} changed since it was staged",
                            mutation.entry
                        ),
                    ));
                }
                match &mutation.contents {
                    Some(contents) => {
                        archive
                            .replace_entry_bytes(&mutation.entry, contents.clone())
                            .map_err(|error| {
                                NwpkgError::at(
                                    NwpkgErrorKind::Validation,
                                    archive_path,
                                    format!(
                                        "failed to replace archive entry {}: {error}",
                                        mutation.entry
                                    ),
                                )
                            })?;
                    }
                    None => {
                        archive
                            .remove_entry_bytes(&mutation.entry)
                            .map_err(|error| {
                                NwpkgError::at(
                                    NwpkgErrorKind::Validation,
                                    archive_path,
                                    format!(
                                        "failed to remove archive entry {}: {error}",
                                        mutation.entry
                                    ),
                                )
                            })?;
                    }
                }
            }
            let mut output = Cursor::new(Vec::new());
            write_erf_archive(&mut output, &archive).map_err(|error| {
                NwpkgError::at(
                    NwpkgErrorKind::Validation,
                    archive_path,
                    format!("failed to encode transaction archive: {error}"),
                )
            })?;
            let contents = output.into_inner();
            result.after.insert(
                normalized_path(archive_path),
                ContentFingerprint::from_bytes(&contents),
            );
            result.files.push(PreparedFile {
                path:     archive_path.clone(),
                previous: PreviousContent::Present(original),
                contents: Some(contents),
            });
        }
        Ok(result)
    }

    fn ensure_unique_target(&self, key: String) -> Result<(), NwpkgError> {
        let mut keys = BTreeSet::new();
        for mutation in &self.mutations {
            let existing = match mutation {
                StagedMutation::Loose {
                    mutation, ..
                } => match mutation {
                    LooseMutation::Write {
                        path, ..
                    }
                    | LooseMutation::Delete {
                        path,
                    } => {
                        format!("file:{}", normalized_path(path))
                    }
                },
                StagedMutation::Archive {
                    mutation, ..
                } => format!(
                    "archive:{}:{}",
                    normalized_path(&mutation.archive),
                    mutation.entry.to_ascii_lowercase()
                ),
            };
            keys.insert(existing);
        }
        if keys.contains(&key) {
            return Err(NwpkgError::new(
                NwpkgErrorKind::Validation,
                format!("transaction stages the same target more than once: {key}"),
            ));
        }
        Ok(())
    }
}

#[derive(Default)]
struct PreparedArchives {
    files: Vec<PreparedFile>,
    after: BTreeMap<String, ContentFingerprint>,
}

struct PreparedFile {
    path:     PathBuf,
    previous: PreviousContent,
    contents: Option<Vec<u8>>,
}

/// Receipt returned after a successful commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransactionReceipt {
    /// Operation identity.
    pub id:      String,
    /// Inverse data sufficient for a coordinated undo.
    pub inverse: InverseMetadata,
}

fn read_previous_file(path: &Path) -> Result<PreviousContent, NwpkgError> {
    match fs::read(path) {
        Ok(bytes) => Ok(PreviousContent::Present(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(PreviousContent::Absent),
        Err(error) => Err(NwpkgError::at(
            NwpkgErrorKind::Io,
            path,
            format!("failed to read transaction target: {error}"),
        )),
    }
}

fn validate_expected(
    path: &Path,
    expected: &ExpectedContent,
    actual: &ExpectedContent,
    message: &str,
) -> Result<(), NwpkgError> {
    if matches!(expected, ExpectedContent::Unspecified) || expected == actual {
        Ok(())
    } else {
        Err(NwpkgError::at(NwpkgErrorKind::Validation, path, message))
    }
}

fn apply_prepared_file(file: &PreparedFile) -> Result<(), NwpkgError> {
    match &file.contents {
        Some(contents) => atomic_write(&file.path, contents, true),
        None => match fs::remove_file(&file.path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(NwpkgError::at(
                NwpkgErrorKind::Io,
                &file.path,
                format!("failed to remove transaction target: {error}"),
            )),
        },
    }
}

fn restore_prepared_file(file: &PreparedFile) -> Result<(), NwpkgError> {
    match &file.previous {
        PreviousContent::Absent => match fs::remove_file(&file.path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(NwpkgError::at(
                NwpkgErrorKind::Io,
                &file.path,
                format!("failed to remove rolled-back target: {error}"),
            )),
        },
        PreviousContent::Present(bytes) => atomic_write(&file.path, bytes, true),
    }
}

fn normalized_path(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase()
}

fn digest_hex(digest: impl AsRef<[u8]>) -> String {
    digest
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, fs, io::Cursor};

    use nwtypes::{
        checksums::sha1_digest,
        compressedbuf::Algorithm,
        erf::{ErfVersion, read_erf_from_file, write_erf},
        exo::ExoResFileCompressionType,
        resman::ResolvedResRef,
    };
    use tempfile::tempdir;

    use super::{ContentFingerprint, ExpectedContent, PreviousContent, StagedTransaction};

    #[test]
    fn stages_loose_write_with_exhaustive_inverse_and_commits() {
        let root = tempdir().expect("temp root");
        let path = root.path().join("resource.utc");
        fs::write(&path, b"old").expect("old resource");
        let mut transaction = StagedTransaction::new("edit-1", "edit resource");
        transaction
            .stage_loose_write(
                &path,
                ExpectedContent::Present(ContentFingerprint::from_bytes(b"old")),
                PreviousContent::Present(b"old".to_vec()),
                b"new".to_vec(),
            )
            .expect("stage write");
        assert_eq!(transaction.impact().inverse_count, 1);
        let receipt = transaction.commit_loose().expect("commit");
        assert_eq!(receipt.id, "edit-1");
        assert_eq!(fs::read(&path).expect("new resource"), b"new");
        assert!(matches!(
            receipt.inverse.mutations.as_slice(),
            [super::InverseMutation::Loose { .. }]
        ));
    }

    #[test]
    fn stale_loose_target_blocks_commit_without_writing() {
        let root = tempdir().expect("temp root");
        let path = root.path().join("resource.utc");
        fs::write(&path, b"old").expect("old resource");
        let mut transaction = StagedTransaction::new("edit-2", "stale edit");
        transaction
            .stage_loose_write(
                &path,
                ExpectedContent::Present(ContentFingerprint::from_bytes(b"old")),
                PreviousContent::Present(b"old".to_vec()),
                b"new".to_vec(),
            )
            .expect("stage write");
        fs::write(&path, b"external").expect("external write");
        assert!(transaction.commit_loose().is_err());
        assert_eq!(fs::read(path).expect("resource"), b"external");
    }

    #[test]
    fn duplicate_targets_and_archive_mutations_are_explicitly_rejected() {
        let root = tempdir().expect("temp root");
        let path = root.path().join("resource.utc");
        let mut transaction = StagedTransaction::new("edit-3", "duplicate");
        transaction
            .stage_loose_write(
                &path,
                ExpectedContent::Missing,
                PreviousContent::Absent,
                b"one".to_vec(),
            )
            .expect("first stage");
        assert!(
            transaction
                .stage_loose_write(
                    &path,
                    ExpectedContent::Missing,
                    PreviousContent::Absent,
                    b"two".to_vec(),
                )
                .is_err()
        );
        transaction
            .stage_archive_entry(
                root.path().join("module.mod"),
                "foo.utc",
                ExpectedContent::Unspecified,
                ExpectedContent::Missing,
                PreviousContent::Absent,
                Some(b"bytes".to_vec()),
            )
            .expect("archive stage");
        assert!(transaction.commit_loose().is_err());
    }

    #[test]
    fn mixed_loose_and_archive_transaction_commits_with_complete_inverse() {
        let root = tempdir().expect("temp root");
        let archive_path = root.path().join("module.mod");
        let loose_path = root.path().join("journal.jrl");
        fs::write(&loose_path, b"old loose").expect("old loose");
        let entry = ResolvedResRef::from_filename("creature.utc")
            .expect("entry")
            .into();
        let mut archive_bytes = Cursor::new(Vec::new());
        write_erf(
            &mut archive_bytes,
            "MOD ",
            ErfVersion::V1,
            2026,
            100,
            ExoResFileCompressionType::None,
            Algorithm::None,
            &BTreeMap::new(),
            -1,
            &[entry],
            None,
            |_rr, output| {
                output.write_all(b"old entry")?;
                Ok((9, sha1_digest(b"old entry")))
            },
            |_rr| Algorithm::None,
        )
        .expect("write archive");
        let original_archive = archive_bytes.into_inner();
        fs::write(&archive_path, &original_archive).expect("archive");

        let mut transaction = StagedTransaction::new("mixed", "mixed resources");
        transaction
            .stage_loose_write(
                &loose_path,
                ExpectedContent::Present(ContentFingerprint::from_bytes(b"old loose")),
                PreviousContent::Present(b"old loose".to_vec()),
                b"new loose".to_vec(),
            )
            .expect("stage loose");
        transaction
            .stage_archive_entry(
                &archive_path,
                "creature.utc",
                ExpectedContent::Present(ContentFingerprint::from_bytes(&original_archive)),
                ExpectedContent::Present(ContentFingerprint::from_bytes(b"old entry")),
                PreviousContent::Present(b"old entry".to_vec()),
                Some(b"new entry".to_vec()),
            )
            .expect("stage archive");

        let receipt = transaction.commit(None).expect("commit mixed transaction");
        assert_eq!(fs::read(&loose_path).expect("loose"), b"new loose");
        let archive = read_erf_from_file(&archive_path).expect("updated archive");
        assert_eq!(
            archive.entry_bytes("creature.utc").expect("entry bytes"),
            Some(b"new entry".to_vec())
        );
        assert!(matches!(
            receipt.inverse.mutations.first(),
            Some(super::InverseMutation::Archive {
                expected_after_archive: ExpectedContent::Present(_),
                ..
            })
        ));
    }

    #[test]
    fn inverse_records_follow_reverse_application_order() {
        let root = tempdir().expect("temp root");
        let first = root.path().join("first.utc");
        let second = root.path().join("second.uti");
        let mut transaction = StagedTransaction::new("ordered", "ordered inverse");
        transaction
            .stage_loose_write(
                &first,
                ExpectedContent::Missing,
                PreviousContent::Absent,
                b"first".to_vec(),
            )
            .expect("first mutation");
        transaction
            .stage_loose_write(
                &second,
                ExpectedContent::Missing,
                PreviousContent::Absent,
                b"second".to_vec(),
            )
            .expect("second mutation");

        let receipt = transaction.commit_loose().expect("commit");
        let paths = receipt
            .inverse
            .mutations
            .iter()
            .map(|mutation| match mutation {
                super::InverseMutation::Loose {
                    path, ..
                } => path,
                super::InverseMutation::Archive {
                    ..
                } => unreachable!(),
            })
            .collect::<Vec<_>>();
        assert_eq!(paths, vec![&second, &first]);
    }

    #[test]
    fn mixed_transaction_inverse_is_revision_checked_and_redoable() {
        let root = tempdir().expect("temp root");
        let archive_path = root.path().join("module.mod");
        let loose_path = root.path().join("journal.jrl");
        fs::write(&loose_path, b"old loose").expect("old loose");
        let entry = ResolvedResRef::from_filename("creature.utc")
            .expect("entry")
            .into();
        let mut archive_bytes = Cursor::new(Vec::new());
        write_erf(
            &mut archive_bytes,
            "MOD ",
            ErfVersion::V1,
            2026,
            100,
            ExoResFileCompressionType::None,
            Algorithm::None,
            &BTreeMap::new(),
            -1,
            &[entry],
            None,
            |_rr, output| {
                output.write_all(b"old entry")?;
                Ok((9, sha1_digest(b"old entry")))
            },
            |_rr| Algorithm::None,
        )
        .expect("write archive");
        let original_archive = archive_bytes.into_inner();
        fs::write(&archive_path, &original_archive).expect("archive");

        let mut forward = StagedTransaction::new("forward", "forward");
        forward
            .stage_loose_write(
                &loose_path,
                ExpectedContent::Present(ContentFingerprint::from_bytes(b"old loose")),
                PreviousContent::Present(b"old loose".to_vec()),
                b"new loose".to_vec(),
            )
            .expect("stage loose");
        forward
            .stage_archive_entry(
                &archive_path,
                "creature.utc",
                ExpectedContent::Present(ContentFingerprint::from_bytes(&original_archive)),
                ExpectedContent::Present(ContentFingerprint::from_bytes(b"old entry")),
                PreviousContent::Present(b"old entry".to_vec()),
                Some(b"new entry".to_vec()),
            )
            .expect("stage archive");
        let receipt = forward.commit(None).expect("commit forward");

        let undo =
            StagedTransaction::from_inverse("undo", "undo", &receipt.inverse).expect("stage undo");
        let undo_receipt = undo.commit(None).expect("commit undo");
        assert_eq!(fs::read(&loose_path).expect("restored loose"), b"old loose");
        assert_eq!(
            read_erf_from_file(&archive_path)
                .expect("restored archive")
                .entry_bytes("creature.utc")
                .expect("restored entry"),
            Some(b"old entry".to_vec())
        );

        let redo = StagedTransaction::from_inverse("redo", "redo", &undo_receipt.inverse)
            .expect("stage redo");
        redo.commit(None).expect("commit redo");
        assert_eq!(fs::read(&loose_path).expect("redone loose"), b"new loose");
        assert_eq!(
            read_erf_from_file(&archive_path)
                .expect("redone archive")
                .entry_bytes("creature.utc")
                .expect("redone entry"),
            Some(b"new entry".to_vec())
        );
    }
}
