//! Plans faction migrations. Faction IDs are list indices, so deleting or
//! moving a faction also changes references in blueprints and GIT instances.
//! Stage those edits together using
//! [`nwtypes::gff::semantic::remap_documented_faction_references`].

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use nwtypes::{
    encoding::NwnTextContext,
    erf::read_erf_from_file,
    gff::{GffRoot, GffValue, read_gff_root, semantic::documented_faction_references},
    resman::CachePolicy,
};
use serde::{Deserialize, Serialize};

use crate::{
    CreationDestination, ExpectedContent, NwpkgError, NwpkgErrorKind, PackageContext,
    PackageFingerprint, PreviousContent, ResourceEncoding, ResourceIdentity, ResourceKind,
    StagedTransaction,
};

/// A package-owned FAC, blueprint, or GIT source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FactionResourceSource {
    /// A loose source file.
    Loose {
        /// Physical file path.
        path:     PathBuf,
        /// Binary or canonical JSON source encoding.
        encoding: ResourceEncoding,
    },
    /// An entry in a writable ERF-family archive.
    Archive {
        /// Physical owning archive.
        archive: PathBuf,
        /// Exact archive entry name, retaining authored spelling.
        entry:   String,
    },
}

impl FactionResourceSource {
    /// Returns a stable key for overlay maps and replacement payloads.
    #[must_use]
    pub fn stable_key(&self) -> String {
        match self {
            Self::Loose {
                path, ..
            } => format!("loose:{}", normalized_path(path)),
            Self::Archive {
                archive,
                entry,
            } => format!(
                "archive:{}:{}",
                normalized_path(archive),
                entry.replace('\\', "/").to_ascii_lowercase()
            ),
        }
    }

    /// Returns the destination representation used by the generic package
    /// transaction engine.
    #[must_use]
    pub fn destination(&self) -> CreationDestination {
        match self {
            Self::Loose {
                path, ..
            } => CreationDestination::LooseFile(path.clone()),
            Self::Archive {
                archive,
                entry,
            } => CreationDestination::ArchiveEntry {
                archive: archive.clone(),
                entry:   entry.clone(),
            },
        }
    }

    /// Returns the source encoding. Archive entries are always binary GFF.
    #[must_use]
    pub const fn encoding(&self) -> ResourceEncoding {
        match self {
            Self::Loose {
                encoding, ..
            } => *encoding,
            Self::Archive {
                ..
            } => ResourceEncoding::Binary,
        }
    }
}

/// The kind of package-owned resource affected by a faction migration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FactionResourceRole {
    /// The authoritative `repute.fac` data.
    FactionData,
    /// A supported blueprint with a documented root `Faction` field.
    Blueprint,
    /// A GIT placement list with documented instance `Faction` fields.
    GitInstances,
}

/// Authored faction reference discovered in a package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FactionReference {
    /// Resource-local semantic location. This is informational and is not a
    /// free-form field-selection instruction.
    pub location:      String,
    /// Faction index as authored before migration.
    pub faction_index: usize,
}

/// Package target in a reviewed faction migration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FactionMigrationTarget {
    /// Resource identity including binary/JSON encoding.
    pub identity:         ResourceIdentity,
    /// Package-owned physical source.
    pub source:           FactionResourceSource,
    /// Semantic role of this target.
    pub role:             FactionResourceRole,
    /// Documented references found in this target. FAC has an empty list.
    pub references:       Vec<FactionReference>,
    /// Exact expected loose-file state, or entry state for archives.
    pub expected:         ExpectedContent,
    /// Exact expected archive state for archive targets.
    pub expected_archive: Option<ExpectedContent>,
    /// Complete pre-migration bytes for the exhaustive inverse.
    pub previous:         PreviousContent,
}

impl FactionMigrationTarget {
    /// Returns the stable replacement-payload key.
    #[must_use]
    pub fn stable_key(&self) -> String {
        self.source.stable_key()
    }
}

/// Reviewed faction migration operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FactionMigrationOperation {
    /// Reindex every faction using old-index to new-index mapping.
    Reindex {
        /// New-position to old-position order, retained for review.
        order:   Vec<usize>,
        /// Old-index to new-index mapping used by references.
        mapping: Vec<usize>,
    },
    /// Delete one custom faction and redirect it to a replacement.
    Delete {
        /// Old index to delete.
        index:       usize,
        /// Old index selected as the replacement.
        replacement: usize,
        /// Old-index to new-index mapping after deletion.
        mapping:     Vec<usize>,
    },
}

impl FactionMigrationOperation {
    fn mapping(&self) -> &[usize] {
        match self {
            Self::Reindex {
                mapping, ..
            }
            | Self::Delete {
                mapping, ..
            } => mapping,
        }
    }
}

/// Request for a package-wide faction migration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FactionMigrationRequest {
    /// Operation reviewed from the native FAC semantic document.
    pub operation:      FactionMigrationOperation,
    /// Explicit FAC source selected by the caller. When omitted, nwpkg may
    /// resolve exactly one FAC candidate in a module package.
    pub faction_source: Option<FactionResourceSource>,
}

/// Complete package-wide faction impact plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FactionMigrationPlan {
    /// Operation to apply.
    pub operation:        FactionMigrationOperation,
    /// Every FAC, blueprint, and GIT target to replace atomically.
    pub targets:          Vec<FactionMigrationTarget>,
    /// Structured blockers and non-blocking warnings.
    pub diagnostics:      Vec<FactionMigrationDiagnostic>,
    /// Package precondition for the transaction.
    pub expected_package: PackageFingerprint,
}

impl FactionMigrationPlan {
    /// Returns true when no safe atomic apply is possible.
    #[must_use]
    pub fn is_blocked(&self) -> bool {
        self.diagnostics
            .iter()
            .any(FactionMigrationDiagnostic::is_blocking)
    }

    /// Number of affected resources.
    #[must_use]
    pub const fn resource_count(&self) -> usize {
        self.targets.len()
    }

    /// Number of documented references, excluding the FAC itself.
    #[must_use]
    pub fn reference_count(&self) -> usize {
        self.targets
            .iter()
            .map(|target| target.references.len())
            .sum()
    }
}

/// Structured impact diagnostic for a faction migration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FactionMigrationDiagnostic {
    /// Stable operation diagnostic code.
    pub code:     String,
    /// Human-readable explanation.
    pub message:  String,
    /// Optional resource path/entry involved in the issue.
    pub source:   Option<FactionResourceSource>,
    /// Whether this diagnostic blocks preflight.
    pub blocking: bool,
}

impl FactionMigrationDiagnostic {
    fn blocking(
        code: impl Into<String>,
        message: impl Into<String>,
        source: Option<FactionResourceSource>,
    ) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            source,
            blocking: true,
        }
    }

    /// Checks whether this diagnostic prevents applying the plan.
    #[must_use]
    pub const fn is_blocking(&self) -> bool {
        self.blocking
    }
}

/// Plans a faction move or deletion across one module's FAC, blueprints and GIT
/// lists. Only documented references qualify. A standalone FAC has no module
/// owner and cannot be migrated here.
pub fn plan_faction_migration(
    context: &PackageContext,
    request: &FactionMigrationRequest,
) -> Result<FactionMigrationPlan, NwpkgError> {
    plan_faction_migration_with_root(context, request, None)
}

/// Plans a faction migration while using an unsaved FAC root for the
/// operation's faction count.
///
/// Package discovery and preconditions still come from the owning package on
/// disk. The optional root is an editor overlay: this lets a reviewed operation
/// include a newly-added or otherwise unsaved custom faction while keeping the
/// package fingerprint as the transaction precondition.
pub fn plan_faction_migration_with_root(
    context: &PackageContext,
    request: &FactionMigrationRequest,
    faction_root: Option<&GffRoot>,
) -> Result<FactionMigrationPlan, NwpkgError> {
    if context.package_kind != crate::PackageKind::Module {
        return Err(NwpkgError::new(
            NwpkgErrorKind::Validation,
            "FAC structural migration requires an unambiguous writable module/package owner",
        ));
    }
    if context.archive_path.is_none() && !context.loose_source_directory().is_dir() {
        return Err(NwpkgError::at(
            NwpkgErrorKind::NotFound,
            context.loose_source_directory(),
            "module package source is not available for faction migration",
        ));
    }
    if let Some(archive) = &context.archive_path
        && !path_is_writable(archive)
    {
        return Err(NwpkgError::at(
            NwpkgErrorKind::Validation,
            archive,
            "owning module archive is read-only",
        ));
    }

    let operation = request.operation.clone();
    let (faction_count, faction_source, faction_target) =
        discover_faction_data(context, request.faction_source.as_ref(), faction_root)?;
    validate_operation(&operation, faction_count)?;
    let mapping = operation.mapping();

    let mut targets = vec![faction_target];
    let mut diagnostics = Vec::new();
    let discovered = discover_owned_faction_references(context, &faction_source)?;
    diagnostics.extend(discovered.diagnostics);
    targets.extend(discovered.targets);

    // Validate every target's values against the FAC mapping during planning,
    // not while staging, so the impact view is a complete preflight result.
    for target in &targets {
        for reference in &target.references {
            if reference.faction_index >= mapping.len() {
                diagnostics.push(FactionMigrationDiagnostic::blocking(
                    "faction-reference-out-of-range",
                    format!(
                        "{} references faction index {}, but the migration has {} entries",
                        reference.location,
                        reference.faction_index,
                        mapping.len()
                    ),
                    Some(target.source.clone()),
                ));
            }
        }
    }

    Ok(FactionMigrationPlan {
        operation,
        targets,
        diagnostics,
        expected_package: context.fingerprint()?,
    })
}

/// Refreshes a migration target from an unsaved document. Run this for each
/// open FAC, blueprint and GIT file before reviewing changes. Edits can add or
/// remove fields recognized by [`documented_faction_references`].
pub fn overlay_faction_target(
    plan: &mut FactionMigrationPlan,
    source: &FactionResourceSource,
    root: &GffRoot,
) -> Result<(), NwpkgError> {
    let key = source.stable_key();
    if let Some(target) = plan
        .targets
        .iter_mut()
        .find(|target| target.stable_key() == key)
    {
        if target.role == FactionResourceRole::FactionData {
            return Ok(());
        }
        let references = collect_references(root, target.role)
            .map_err(|message| NwpkgError::new(NwpkgErrorKind::Validation, message))?
            .into_iter()
            .collect();
        let source = target.source.clone();
        target.references = references;
        let references = target.references.clone();
        append_out_of_range_diagnostics(plan, &source, &references);
        return Ok(());
    }

    let identity = source_identity(source)?;
    let Some(role) = role_for_kind(&identity.kind) else {
        return Err(NwpkgError::new(
            NwpkgErrorKind::Validation,
            format!("{} is not a documented faction target", identity),
        ));
    };
    let references = collect_references(root, role)
        .map_err(|message| NwpkgError::new(NwpkgErrorKind::Validation, message))?;
    if references.is_empty() {
        return Ok(());
    }
    let target = make_target(source.clone(), identity, role, references)?;
    append_out_of_range_diagnostics(plan, &target.source, &target.references);
    plan.targets.push(target);
    Ok(())
}

fn append_out_of_range_diagnostics(
    plan: &mut FactionMigrationPlan,
    source: &FactionResourceSource,
    references: &[FactionReference],
) {
    let mapping_len = plan.operation.mapping().len();
    for reference in references {
        if reference.faction_index >= mapping_len {
            plan.diagnostics.push(FactionMigrationDiagnostic::blocking(
                "faction-reference-out-of-range",
                format!(
                    "{} references faction index {}, but the migration has {} entries",
                    reference.location, reference.faction_index, mapping_len
                ),
                Some(source.clone()),
            ));
        }
    }
}

/// Stages a reviewed faction migration as one loose/archive transaction.
///
/// The replacement map must contain exactly one encoded replacement for every
/// target, including the FAC itself. The caller normally obtains these bytes by
/// applying the shared nwtypes faction-reference transformation to each root;
/// requiring exact coverage prevents partial package updates.
pub fn stage_faction_migration(
    plan: &FactionMigrationPlan,
    replacements: &std::collections::BTreeMap<String, Vec<u8>>,
) -> Result<StagedTransaction, NwpkgError> {
    if plan.is_blocked() {
        return Err(NwpkgError::new(
            NwpkgErrorKind::Validation,
            "faction migration has blocking diagnostics",
        ));
    }
    let expected_keys = plan
        .targets
        .iter()
        .map(FactionMigrationTarget::stable_key)
        .collect::<BTreeSet<_>>();
    if expected_keys.len() != plan.targets.len()
        || replacements.len() != expected_keys.len()
        || replacements.keys().any(|key| !expected_keys.contains(key))
    {
        return Err(NwpkgError::new(
            NwpkgErrorKind::Validation,
            "faction migration payloads do not cover exactly the planned targets",
        ));
    }

    let mut transaction =
        StagedTransaction::new("faction-migration", "Apply reviewed faction migration")
            .with_expected_package(plan.expected_package.clone());
    for target in &plan.targets {
        let contents = replacements.get(&target.stable_key()).ok_or_else(|| {
            NwpkgError::new(
                NwpkgErrorKind::Validation,
                format!(
                    "missing faction migration replacement for {}",
                    target.identity
                ),
            )
        })?;
        match &target.source {
            FactionResourceSource::Loose {
                path, ..
            } => {
                transaction.stage_loose_write(
                    path.clone(),
                    target.expected.clone(),
                    target.previous.clone(),
                    contents.clone(),
                )?;
            }
            FactionResourceSource::Archive {
                archive,
                entry,
            } => {
                let expected_archive = target.expected_archive.clone().ok_or_else(|| {
                    NwpkgError::new(
                        NwpkgErrorKind::Validation,
                        format!("archive target {entry} has no archive precondition"),
                    )
                })?;
                transaction.stage_archive_entry(
                    archive.clone(),
                    entry.clone(),
                    expected_archive,
                    target.expected.clone(),
                    target.previous.clone(),
                    Some(contents.clone()),
                )?;
            }
        }
    }
    Ok(transaction)
}

/// Compatibility name for callers that use an explicit plan/apply vocabulary.
/// The returned transaction is still uncommitted; the caller commits it through
/// the normal package transaction owner after applying its own in-memory
/// overlays.
pub fn apply_faction_migration(
    plan: &FactionMigrationPlan,
    replacements: &std::collections::BTreeMap<String, Vec<u8>>,
) -> Result<StagedTransaction, NwpkgError> {
    stage_faction_migration(plan, replacements)
}

fn discover_faction_data(
    context: &PackageContext,
    explicit: Option<&FactionResourceSource>,
    overlay_root: Option<&GffRoot>,
) -> Result<(usize, FactionResourceSource, FactionMigrationTarget), NwpkgError> {
    let candidates = if let Some(source) = explicit {
        validate_owned_source(context, source)?;
        vec![source.clone()]
    } else {
        discover_faction_sources(context)?
    };
    let [source] = candidates.as_slice() else {
        return Err(NwpkgError::at(
            NwpkgErrorKind::Validation,
            context.loose_source_directory(),
            if candidates.is_empty() {
                "module package has no repute.fac/repute.fac.json source"
            } else {
                "module package has multiple FAC candidates; choose one explicitly"
            },
        ));
    };
    let identity = source_identity(source)?;
    if identity.kind != ResourceKind::Fac {
        return Err(NwpkgError::new(
            NwpkgErrorKind::Validation,
            "faction migration source is not a FAC resource",
        ));
    }
    if identity.encoding != source.encoding() {
        return Err(NwpkgError::new(
            NwpkgErrorKind::Validation,
            format!(
                "FAC source encoding {} does not match its compound filename {}",
                source.encoding(),
                identity
            ),
        ));
    }
    let bytes = read_source(source)?;
    let root = parse_source_root(&bytes, source.encoding()).map_err(|message| {
        NwpkgError::new(
            NwpkgErrorKind::Validation,
            format!("could not parse FAC {}: {message}", identity),
        )
    })?;
    if !root.file_type.trim().eq_ignore_ascii_case("FAC") {
        return Err(NwpkgError::new(
            NwpkgErrorKind::Validation,
            format!("{} is not a FAC root", identity),
        ));
    }
    let faction_count_root = if let Some(overlay) = overlay_root {
        if !overlay.file_type.trim().eq_ignore_ascii_case("FAC") {
            return Err(NwpkgError::new(
                NwpkgErrorKind::Validation,
                format!(
                    "FAC overlay has unexpected root file type {:?}",
                    overlay.file_type
                ),
            ));
        }
        overlay
    } else {
        &root
    };
    let faction_count = faction_count_root
        .root
        .get_field("FactionList")
        .and_then(|field| match field.value() {
            GffValue::List(rows) => Some(rows.len()),
            _ => None,
        })
        .ok_or_else(|| {
            NwpkgError::new(
                NwpkgErrorKind::Validation,
                "FAC FactionList is missing or not a list",
            )
        })?;
    let (expected, expected_archive, previous) = source_preconditions(source)?;
    Ok((
        faction_count,
        source.clone(),
        FactionMigrationTarget {
            identity,
            source: source.clone(),
            role: FactionResourceRole::FactionData,
            references: Vec::new(),
            expected,
            expected_archive,
            previous,
        },
    ))
}

struct DiscoveredReferences {
    targets:     Vec<FactionMigrationTarget>,
    diagnostics: Vec<FactionMigrationDiagnostic>,
}

fn discover_owned_faction_references(
    context: &PackageContext,
    faction_source: &FactionResourceSource,
) -> Result<DiscoveredReferences, NwpkgError> {
    let mut output = DiscoveredReferences {
        targets:     Vec::new(),
        diagnostics: Vec::new(),
    };
    if let Some(archive) = &context.archive_path {
        let erf = read_erf_from_file(archive).map_err(|error| {
            NwpkgError::at(
                NwpkgErrorKind::Validation,
                archive,
                format!("failed to inspect owning archive: {error}"),
            )
        })?;
        for resource in erf.entries().values() {
            let Some(resolved) = resource.resref().resolve() else {
                continue;
            };
            let entry = resolved.to_file();
            let Ok(identity) = ResourceIdentity::from_filename(&entry) else {
                continue;
            };
            let role = match role_for_kind(&identity.kind) {
                Some(role) => role,
                None => continue,
            };
            if source_matches_entry(faction_source, archive, &entry) {
                continue;
            }
            let bytes = resource.read_all(CachePolicy::Bypass).map_err(|error| {
                NwpkgError::at(
                    NwpkgErrorKind::Io,
                    archive,
                    format!("failed to read archive entry {entry}: {error}"),
                )
            })?;
            let root = match parse_source_root(&bytes, ResourceEncoding::Binary) {
                Ok(root) => root,
                Err(message) => {
                    output
                        .diagnostics
                        .push(FactionMigrationDiagnostic::blocking(
                            "faction-target-parse",
                            format!("could not parse owned {entry}: {message}"),
                            Some(FactionResourceSource::Archive {
                                archive: archive.clone(),
                                entry,
                            }),
                        ));
                    continue;
                }
            };
            match collect_references(&root, role) {
                Ok(references) if !references.is_empty() => {
                    output.targets.push(make_target(
                        FactionResourceSource::Archive {
                            archive: archive.clone(),
                            entry,
                        },
                        identity,
                        role,
                        references,
                    )?);
                }
                Ok(_) => {}
                Err(message) => output
                    .diagnostics
                    .push(FactionMigrationDiagnostic::blocking(
                        "faction-target-invalid",
                        message,
                        Some(FactionResourceSource::Archive {
                            archive: archive.clone(),
                            entry,
                        }),
                    )),
            }
        }
        return Ok(output);
    }

    let root = context.loose_source_directory();
    let mut paths = Vec::new();
    collect_files(&root, &mut paths)?;
    paths.sort_by_key(|path| normalized_path(path));
    for path in paths {
        let Ok(identity) = ResourceIdentity::from_path(&path) else {
            continue;
        };
        let role = match role_for_kind(&identity.kind) {
            Some(role) => role,
            None => continue,
        };
        let source = FactionResourceSource::Loose {
            path:     path.clone(),
            encoding: identity.encoding,
        };
        if !path_is_writable(&path) {
            output
                .diagnostics
                .push(FactionMigrationDiagnostic::blocking(
                    "faction-target-read-only",
                    format!("owned faction target {} is read-only", path.display()),
                    Some(source.clone()),
                ));
        }
        if source.stable_key() == faction_source.stable_key() {
            continue;
        }
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) => {
                output
                    .diagnostics
                    .push(FactionMigrationDiagnostic::blocking(
                        "faction-target-read",
                        format!("could not read owned {}: {error}", path.display()),
                        Some(source),
                    ));
                continue;
            }
        };
        let root = match parse_source_root(&bytes, identity.encoding) {
            Ok(root) => root,
            Err(message) => {
                output
                    .diagnostics
                    .push(FactionMigrationDiagnostic::blocking(
                        "faction-target-parse",
                        format!("could not parse owned {}: {message}", path.display()),
                        Some(source),
                    ));
                continue;
            }
        };
        match collect_references(&root, role) {
            Ok(references) if !references.is_empty() => {
                output
                    .targets
                    .push(make_target(source, identity, role, references)?);
            }
            Ok(_) => {}
            Err(message) => output
                .diagnostics
                .push(FactionMigrationDiagnostic::blocking(
                    "faction-target-invalid",
                    message,
                    Some(source),
                )),
        }
    }
    Ok(output)
}

fn role_for_kind(kind: &ResourceKind) -> Option<FactionResourceRole> {
    match kind {
        ResourceKind::Utc
        | ResourceKind::Utd
        | ResourceKind::Ute
        | ResourceKind::Utm
        | ResourceKind::Utp
        | ResourceKind::Uts
        | ResourceKind::Utt
        | ResourceKind::Utw => Some(FactionResourceRole::Blueprint),
        ResourceKind::Git => Some(FactionResourceRole::GitInstances),
        _ => None,
    }
}

fn collect_references(
    root: &GffRoot,
    role: FactionResourceRole,
) -> Result<Vec<FactionReference>, String> {
    match role {
        FactionResourceRole::Blueprint
            if !matches!(
                root.file_type.trim().to_ascii_uppercase().as_str(),
                "UTC" | "UTD" | "UTE" | "UTM" | "UTP" | "UTS" | "UTT" | "UTW"
            ) =>
        {
            return Err(format!(
                "blueprint root has unexpected file type {:?}",
                root.file_type
            ));
        }
        FactionResourceRole::GitInstances if !root.file_type.trim().eq_ignore_ascii_case("GIT") => {
            return Err(format!(
                "GIT target has unexpected file type {:?}",
                root.file_type
            ));
        }
        FactionResourceRole::FactionData => return Ok(Vec::new()),
        _ => {}
    }
    documented_faction_references(root)
        .map(|references| {
            references
                .into_iter()
                .map(|reference| FactionReference {
                    location:      reference.location,
                    faction_index: reference.faction_index,
                })
                .collect()
        })
        .map_err(|error| error.to_string())
}

fn make_target(
    source: FactionResourceSource,
    identity: ResourceIdentity,
    role: FactionResourceRole,
    references: Vec<FactionReference>,
) -> Result<FactionMigrationTarget, NwpkgError> {
    let (expected, expected_archive, previous) = source_preconditions(&source)?;
    Ok(FactionMigrationTarget {
        identity,
        source,
        role,
        references,
        expected,
        expected_archive,
        previous,
    })
}

fn source_preconditions(
    source: &FactionResourceSource,
) -> Result<(ExpectedContent, Option<ExpectedContent>, PreviousContent), NwpkgError> {
    match source {
        FactionResourceSource::Loose {
            path, ..
        } => {
            let expected = ExpectedContent::from_path(path)?;
            let previous = match &expected {
                ExpectedContent::Present(_) => {
                    PreviousContent::Present(fs::read(path).map_err(|error| {
                        NwpkgError::at(NwpkgErrorKind::Io, path, error.to_string())
                    })?)
                }
                ExpectedContent::Missing => PreviousContent::Absent,
                ExpectedContent::Unspecified => PreviousContent::Absent,
            };
            Ok((expected, None, previous))
        }
        FactionResourceSource::Archive {
            archive,
            entry,
        } => {
            let archive_bytes = fs::read(archive)
                .map_err(|error| NwpkgError::at(NwpkgErrorKind::Io, archive, error.to_string()))?;
            let expected_archive =
                ExpectedContent::Present(crate::ContentFingerprint::from_bytes(&archive_bytes));
            let erf = read_erf_from_file(archive).map_err(|error| {
                NwpkgError::at(
                    NwpkgErrorKind::Validation,
                    archive,
                    format!("failed to inspect owning archive: {error}"),
                )
            })?;
            let bytes = erf
                .entry_bytes(entry)
                .map_err(|error| {
                    NwpkgError::at(
                        NwpkgErrorKind::Validation,
                        archive,
                        format!("failed to inspect archive entry {entry}: {error}"),
                    )
                })?
                .ok_or_else(|| {
                    NwpkgError::at(
                        NwpkgErrorKind::NotFound,
                        archive,
                        format!("archive entry {entry} is missing"),
                    )
                })?;
            let expected = ExpectedContent::Present(crate::ContentFingerprint::from_bytes(&bytes));
            Ok((
                expected,
                Some(expected_archive),
                PreviousContent::Present(bytes),
            ))
        }
    }
}

fn discover_faction_sources(
    context: &PackageContext,
) -> Result<Vec<FactionResourceSource>, NwpkgError> {
    if let Some(archive) = &context.archive_path {
        let erf = read_erf_from_file(archive).map_err(|error| {
            NwpkgError::at(
                NwpkgErrorKind::Validation,
                archive,
                format!("failed to inspect owning archive: {error}"),
            )
        })?;
        let mut output = Vec::new();
        for resource in erf.entries().values() {
            let Some(resolved) = resource.resref().resolve() else {
                continue;
            };
            let entry = resolved.to_file();
            let Ok(identity) = ResourceIdentity::from_filename(&entry) else {
                continue;
            };
            if identity.kind == ResourceKind::Fac {
                output.push(FactionResourceSource::Archive {
                    archive: archive.clone(),
                    entry,
                });
            }
        }
        output.sort_by_key(|source| source.stable_key());
        return Ok(output);
    }
    let mut paths = Vec::new();
    collect_files(&context.loose_source_directory(), &mut paths)?;
    let mut output = paths
        .into_iter()
        .filter_map(|path| {
            let identity = ResourceIdentity::from_path(&path).ok()?;
            (identity.kind == ResourceKind::Fac).then_some(FactionResourceSource::Loose {
                path,
                encoding: identity.encoding,
            })
        })
        .collect::<Vec<_>>();
    output.sort_by_key(|source| source.stable_key());
    Ok(output)
}

fn validate_owned_source(
    context: &PackageContext,
    source: &FactionResourceSource,
) -> Result<(), NwpkgError> {
    match source {
        FactionResourceSource::Loose {
            path, ..
        } => {
            if context.archive_path.is_some()
                || !path_is_within(path, &context.loose_source_directory())
            {
                return Err(NwpkgError::at(
                    NwpkgErrorKind::Validation,
                    path,
                    "FAC source is not owned by the writable module source",
                ));
            }
            if !path_is_writable(path) {
                return Err(NwpkgError::at(
                    NwpkgErrorKind::Validation,
                    path,
                    "FAC source is read-only",
                ));
            }
        }
        FactionResourceSource::Archive {
            archive, ..
        } => {
            if context
                .archive_path
                .as_deref()
                .is_none_or(|owner| normalized_path(owner) != normalized_path(archive))
            {
                return Err(NwpkgError::at(
                    NwpkgErrorKind::Validation,
                    archive,
                    "FAC archive source is not the owning writable module archive",
                ));
            }
            if !path_is_writable(archive) {
                return Err(NwpkgError::at(
                    NwpkgErrorKind::Validation,
                    archive,
                    "owning module archive is read-only",
                ));
            }
        }
    }
    Ok(())
}

fn source_identity(source: &FactionResourceSource) -> Result<ResourceIdentity, NwpkgError> {
    match source {
        FactionResourceSource::Loose {
            path, ..
        } => ResourceIdentity::from_path(path),
        FactionResourceSource::Archive {
            entry, ..
        } => ResourceIdentity::from_filename(entry),
    }
    .map_err(|error| NwpkgError::new(NwpkgErrorKind::Validation, error.to_string()))
}

fn source_matches_entry(source: &FactionResourceSource, archive: &Path, entry: &str) -> bool {
    matches!(
        source,
        FactionResourceSource::Archive {
            archive: selected,
            entry: selected_entry,
        } if normalized_path(selected) == normalized_path(archive)
            && selected_entry.eq_ignore_ascii_case(entry)
    )
}

fn read_source(source: &FactionResourceSource) -> Result<Vec<u8>, NwpkgError> {
    match source {
        FactionResourceSource::Loose {
            path, ..
        } => fs::read(path)
            .map_err(|error| NwpkgError::at(NwpkgErrorKind::Io, path, error.to_string())),
        FactionResourceSource::Archive {
            archive,
            entry,
        } => {
            let erf = read_erf_from_file(archive).map_err(|error| {
                NwpkgError::at(NwpkgErrorKind::Validation, archive, error.to_string())
            })?;
            erf.entry_bytes(entry)
                .map_err(|error| {
                    NwpkgError::at(NwpkgErrorKind::Validation, archive, error.to_string())
                })?
                .ok_or_else(|| {
                    NwpkgError::at(
                        NwpkgErrorKind::NotFound,
                        archive,
                        "archive FAC entry is missing",
                    )
                })
        }
    }
}

fn parse_source_root(bytes: &[u8], encoding: ResourceEncoding) -> Result<GffRoot, String> {
    match encoding {
        ResourceEncoding::Binary => {
            read_gff_root(&mut std::io::Cursor::new(bytes), NwnTextContext::default())
                .map_err(|error| error.to_string())
        }
        ResourceEncoding::Json => {
            nwtypes::gff::gff_root_from_json_bytes(bytes).map_err(|error| error.to_string())
        }
    }
}

fn validate_operation(
    operation: &FactionMigrationOperation,
    faction_count: usize,
) -> Result<(), NwpkgError> {
    let mapping = operation.mapping();
    if mapping.len() != faction_count || mapping.iter().any(|index| *index >= faction_count) {
        return Err(NwpkgError::new(
            NwpkgErrorKind::Validation,
            "faction migration mapping does not match FAC faction count",
        ));
    }
    match operation {
        FactionMigrationOperation::Reindex {
            order,
            mapping,
        } => {
            if order.len() != faction_count {
                return Err(NwpkgError::new(
                    NwpkgErrorKind::Validation,
                    "faction reindex order does not match FAC faction count",
                ));
            }
            let mut seen = BTreeSet::new();
            for (new_index, old_index) in order.iter().copied().enumerate() {
                if old_index >= faction_count
                    || !seen.insert(old_index)
                    || mapping.get(old_index) != Some(&new_index)
                {
                    return Err(NwpkgError::new(
                        NwpkgErrorKind::Validation,
                        "faction reindex order and mapping disagree",
                    ));
                }
            }
            if order.iter().take(5).copied().ne(0..5) {
                return Err(NwpkgError::new(
                    NwpkgErrorKind::Validation,
                    "canonical FAC factions must retain their authored indexes",
                ));
            }
        }
        FactionMigrationOperation::Delete {
            index,
            replacement,
            mapping,
        } => {
            if *index < 5
                || *index >= faction_count
                || *replacement >= faction_count
                || index == replacement
            {
                return Err(NwpkgError::new(
                    NwpkgErrorKind::Validation,
                    "FAC deletion index or replacement is invalid",
                ));
            }
            let mut expected = vec![usize::MAX; faction_count];
            for (old, expected_index) in expected.iter_mut().enumerate() {
                *expected_index = if old == *index {
                    if *replacement < *index {
                        *replacement
                    } else {
                        replacement - 1
                    }
                } else if old > *index {
                    old - 1
                } else {
                    old
                };
            }
            if mapping != expected.as_slice() {
                return Err(NwpkgError::new(
                    NwpkgErrorKind::Validation,
                    "FAC deletion mapping is inconsistent with the requested replacement",
                ));
            }
        }
    }
    Ok(())
}

fn collect_files(directory: &Path, output: &mut Vec<PathBuf>) -> Result<(), NwpkgError> {
    let entries = fs::read_dir(directory)
        .map_err(|error| NwpkgError::at(NwpkgErrorKind::Io, directory, error.to_string()))?;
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
                "faction migration discovery does not permit symbolic links",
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

fn path_is_within(path: &Path, root: &Path) -> bool {
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    path.starts_with(root)
}

fn path_is_writable(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|metadata| !metadata.permissions().readonly())
}

fn normalized_path(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use nwtypes::gff::{GffStruct, write_gff_root};
    use tempfile::tempdir;

    use super::*;
    use crate::{ProjectKind, ResourceEncoding};

    fn write_root(path: &Path, root: &GffRoot) {
        let mut bytes = Cursor::new(Vec::new());
        write_gff_root(&mut bytes, root, NwnTextContext::default()).expect("write GFF");
        fs::write(path, bytes.into_inner()).expect("write source");
    }

    fn fac_root(count: usize) -> GffRoot {
        let mut root = GffRoot::new("FAC ");
        let rows = (0..count)
            .map(|index| {
                let mut row = GffStruct::new(i32::try_from(index).unwrap_or(i32::MAX));
                row.put_value(
                    "FactionParentID",
                    GffValue::Dword(u32::try_from(index).unwrap_or(u32::MAX)),
                )
                .expect("parent");
                row.put_value("FactionRepList", GffValue::List(Vec::new()))
                    .expect("reputation");
                row
            })
            .collect();
        root.put_value("FactionList", GffValue::List(rows))
            .expect("faction list");
        root
    }

    fn module_context(root: &Path) -> PackageContext {
        let source = root.join("module");
        fs::create_dir_all(&source).expect("module source");
        PackageContext::new(root, source, ProjectKind::Mod)
    }

    #[test]
    fn plans_and_stages_only_documented_owned_references() {
        let temp = tempdir().expect("temp");
        let context = module_context(temp.path());
        let source = context.loose_source_directory();
        write_root(&source.join("repute.fac"), &fac_root(7));

        let mut blueprint = GffRoot::new("UTC ");
        blueprint
            .put_value("TemplateResRef", GffValue::ResRef("guard".into()))
            .expect("template");
        blueprint
            .put_value("Faction", GffValue::Dword(6))
            .expect("faction");
        blueprint
            .put_value("FactionCustom", GffValue::Dword(6))
            .expect("custom field");
        write_root(&source.join("guard.utc"), &blueprint);

        let mut instance = GffStruct::new(15);
        instance
            .put_value("TemplateResRef", GffValue::ResRef("guard".into()))
            .expect("template");
        instance
            .put_value("Faction", GffValue::Dword(6))
            .expect("faction");
        instance
            .put_value("FactionCustom", GffValue::Dword(6))
            .expect("custom field");
        let mut git = GffRoot::new("GIT ");
        git.put_value("Creature List", GffValue::List(vec![instance]))
            .expect("creature list");
        write_root(&source.join("town.git"), &git);

        let plan = plan_faction_migration(
            &context,
            &FactionMigrationRequest {
                operation:      FactionMigrationOperation::Reindex {
                    order:   vec![0, 1, 2, 3, 4, 6, 5],
                    mapping: vec![0, 1, 2, 3, 4, 6, 5],
                },
                faction_source: None,
            },
        )
        .expect("migration plan");
        assert!(!plan.is_blocked());
        assert_eq!(plan.targets.len(), 3);
        assert_eq!(plan.reference_count(), 2);
        assert!(plan.targets.iter().all(|target| {
            target.references.iter().all(|reference| {
                reference.location == "blueprint root"
                    || reference.location.contains("Creature List")
            })
        }));

        let mut replacements = std::collections::BTreeMap::new();
        for target in &plan.targets {
            let bytes = read_source(&target.source).expect("target bytes");
            if target.role == FactionResourceRole::FactionData {
                replacements.insert(target.stable_key(), bytes);
                continue;
            }
            let mut root =
                parse_source_root(&bytes, target.source.encoding()).expect("target root");
            nwtypes::gff::semantic::remap_documented_faction_references(
                &mut root,
                plan.operation.mapping(),
            )
            .expect("remap target");
            let mut encoded = Cursor::new(Vec::new());
            write_gff_root(&mut encoded, &root, NwnTextContext::default()).expect("encode target");
            replacements.insert(target.stable_key(), encoded.into_inner());
        }
        let transaction = stage_faction_migration(&plan, &replacements).expect("stage migration");
        transaction
            .commit(Some(&context))
            .expect("commit migration");
        let updated = read_gff_root(
            &mut Cursor::new(fs::read(source.join("guard.utc")).expect("updated blueprint")),
            NwnTextContext::default(),
        )
        .expect("read updated blueprint");
        assert_eq!(
            updated.root.get_field("Faction").map(|field| field.value()),
            Some(&GffValue::Dword(5))
        );
        assert_eq!(
            updated
                .root
                .get_field("FactionCustom")
                .map(|field| field.value()),
            Some(&GffValue::Dword(6))
        );
    }

    #[test]
    fn standalone_fac_structural_migration_is_rejected() {
        let temp = tempdir().expect("temp");
        let source = temp.path().join("fac");
        fs::create_dir_all(&source).expect("source");
        let context = PackageContext::new(temp.path(), &source, ProjectKind::Include);
        let error = plan_faction_migration(
            &context,
            &FactionMigrationRequest {
                operation:      FactionMigrationOperation::Reindex {
                    order:   vec![0],
                    mapping: vec![0],
                },
                faction_source: None,
            },
        )
        .expect_err("standalone FAC must block");
        assert!(
            error
                .to_string()
                .contains("unambiguous writable module/package owner")
        );
    }

    #[test]
    fn multiple_fac_candidates_require_explicit_selection() {
        let temp = tempdir().expect("temp");
        let context = module_context(temp.path());
        let source = context.loose_source_directory();
        write_root(&source.join("repute.fac"), &fac_root(5));
        write_root(&source.join("custom.fac.json"), &fac_root(5));
        let error = plan_faction_migration(
            &context,
            &FactionMigrationRequest {
                operation:      FactionMigrationOperation::Reindex {
                    order:   vec![0, 1, 2, 3, 4],
                    mapping: vec![0, 1, 2, 3, 4],
                },
                faction_source: None,
            },
        )
        .expect_err("ambiguous FAC must block");
        assert!(error.to_string().contains("multiple FAC candidates"));
    }

    #[test]
    fn json_fac_source_is_retained_as_json_target() {
        let temp = tempdir().expect("temp");
        let context = module_context(temp.path());
        let source = context.loose_source_directory();
        let root = fac_root(5);
        let bytes = nwtypes::gff::gff_root_to_json_bytes(&root).expect("JSON");
        fs::write(source.join("repute.fac.json"), bytes).expect("JSON FAC");
        let plan = plan_faction_migration(
            &context,
            &FactionMigrationRequest {
                operation:      FactionMigrationOperation::Reindex {
                    order:   vec![0, 1, 2, 3, 4],
                    mapping: vec![0, 1, 2, 3, 4],
                },
                faction_source: None,
            },
        )
        .expect("JSON plan");
        assert_eq!(
            plan.targets.first().map(|target| target.identity.encoding),
            Some(ResourceEncoding::Json)
        );
    }
}
