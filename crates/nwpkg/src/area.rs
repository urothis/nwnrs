//! Native planning helpers for composite ARE/GIT/GIC authoring.
//!
//! The package layer owns only topology, ownership, collision checks, and
//! transaction staging. Roots and their serialization remain in
//! `nwtypes::gff::semantic::area`; callers supply the already encoded bytes
//! when turning a validated plan into a transaction.

use std::{collections::BTreeMap, fs, path::PathBuf};

use nwtypes::{
    erf::read_erf_from_file,
    gff::{GffRoot, GffSourceEncoding, GffStruct, GffValue, semantic::BlueprintKind},
};
use serde::{Deserialize, Serialize};

use crate::{
    CreationDestination, ExpectedContent, InverseMetadata, NwpkgError, NwpkgErrorKind,
    PackageContext, PackageFingerprint, PreviousContent, ResourceCreationPlan,
    ResourceCreationRequest, ResourceEncoding, ResourceIdentity, ResourceKind, StagedTransaction,
};

/// Owned ARE/GIT/GIC companion target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AreaCreationPlan {
    /// ARE target, always present.
    pub are:              ResourceCreationPlan,
    /// Optional GIT target requested by the caller.
    pub git:              Option<ResourceCreationPlan>,
    /// Optional GIC target requested by the caller.
    pub gic:              Option<ResourceCreationPlan>,
    /// Package fingerprint observed while planning.
    pub expected_package: Option<PackageFingerprint>,
}

impl AreaCreationPlan {
    /// Returns all planned targets in companion order.
    pub fn targets(&self) -> impl Iterator<Item = &ResourceCreationPlan> {
        std::iter::once(&self.are)
            .chain(self.git.iter())
            .chain(self.gic.iter())
    }

    /// Checks whether this plan creates resources in an archive.
    #[must_use]
    pub fn is_archive(&self) -> bool {
        matches!(
            self.are.destination,
            CreationDestination::ArchiveEntry { .. }
        )
    }
}

/// Request for a new area companion trio.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AreaCreationRequest {
    /// New area ResRef without an extension.
    pub res_ref:            String,
    /// Explicit encoding, otherwise the package's native policy is used.
    pub encoding:           Option<ResourceEncoding>,
    /// Package-relative directory. New module areas default to `areas`.
    pub relative_directory: Option<PathBuf>,
    /// Whether a canonical empty GIT should be created with the ARE.
    pub create_git:         bool,
    /// Whether a canonical empty GIC should be created with the ARE.
    pub create_gic:         bool,
}

impl Default for AreaCreationRequest {
    fn default() -> Self {
        Self {
            res_ref:            String::new(),
            encoding:           None,
            relative_directory: None,
            create_git:         true,
            create_gic:         true,
        }
    }
}

/// Plans a collision-safe ARE/GIT/GIC creation in the owning package.
pub fn plan_area_creation(
    context: &PackageContext,
    request: &AreaCreationRequest,
) -> Result<AreaCreationPlan, NwpkgError> {
    let relative_directory = request.relative_directory.clone().or_else(|| {
        (context.package_kind == crate::PackageKind::Module).then(|| PathBuf::from("areas"))
    });
    let make = |kind| {
        crate::plan_resource_creation(
            context,
            &ResourceCreationRequest {
                kind,
                res_ref: request.res_ref.clone(),
                encoding: request.encoding,
                relative_directory: relative_directory.clone(),
            },
        )
    };
    let are = make(ResourceKind::Are)?;
    let git = request
        .create_git
        .then(|| make(ResourceKind::Git))
        .transpose()?;
    let gic = request
        .create_gic
        .then(|| make(ResourceKind::Gic))
        .transpose()?;
    let expected_package = are.expected_package.clone();
    Ok(AreaCreationPlan {
        are,
        git,
        gic,
        expected_package,
    })
}

/// Plans creation of one missing companion beside an existing ARE.
pub fn plan_area_companion_creation(
    context: &PackageContext,
    area_res_ref: &str,
    companion: crate::AreaCompanionKind,
    encoding: Option<ResourceEncoding>,
    relative_directory: Option<PathBuf>,
) -> Result<ResourceCreationPlan, NwpkgError> {
    let kind = companion.resource_kind();
    crate::plan_resource_creation(
        context,
        &ResourceCreationRequest {
            kind,
            res_ref: area_res_ref.to_string(),
            encoding,
            relative_directory,
        },
    )
}

/// Stages an entire new ARE/GIT/GIC trio as one package transaction.
pub fn stage_area_creation(
    plan: &AreaCreationPlan,
    are_bytes: Vec<u8>,
    git_bytes: Option<Vec<u8>>,
    gic_bytes: Option<Vec<u8>>,
) -> Result<StagedTransaction, NwpkgError> {
    let mut transaction = StagedTransaction::new(
        format!("area-create:{}", plan.are.identity.res_ref),
        "Create area companions",
    );
    if let Some(expected) = &plan.expected_package {
        transaction = transaction.with_expected_package(expected.clone());
    }
    stage_creation_target(&mut transaction, &plan.are, are_bytes)?;
    if let (Some(target), Some(bytes)) = (&plan.git, git_bytes) {
        stage_creation_target(&mut transaction, target, bytes)?;
    } else if plan.git.is_some() {
        return Err(NwpkgError::new(
            NwpkgErrorKind::Validation,
            "area creation plan requires GIT bytes",
        ));
    }
    if let (Some(target), Some(bytes)) = (&plan.gic, gic_bytes) {
        stage_creation_target(&mut transaction, target, bytes)?;
    } else if plan.gic.is_some() {
        return Err(NwpkgError::new(
            NwpkgErrorKind::Validation,
            "area creation plan requires GIC bytes",
        ));
    }
    Ok(transaction)
}

/// Stages creation of one explicitly selected missing companion.
pub fn stage_area_companion_creation(
    plan: &ResourceCreationPlan,
    bytes: Vec<u8>,
) -> Result<StagedTransaction, NwpkgError> {
    let mut transaction = StagedTransaction::new(
        format!("area-companion-create:{}", plan.identity),
        "Create area companion",
    );
    if let Some(expected) = &plan.expected_package {
        transaction = transaction.with_expected_package(expected.clone());
    }
    stage_creation_target(&mut transaction, plan, bytes)?;
    Ok(transaction)
}

fn stage_creation_target(
    transaction: &mut StagedTransaction,
    plan: &ResourceCreationPlan,
    bytes: Vec<u8>,
) -> Result<(), NwpkgError> {
    match &plan.destination {
        CreationDestination::LooseFile(path) => {
            let expected = ExpectedContent::from_path(path)?;
            if !matches!(expected, ExpectedContent::Missing) {
                return Err(NwpkgError::at(
                    NwpkgErrorKind::Validation,
                    path,
                    "area creation target already exists",
                ));
            }
            transaction.stage_loose_write(path.clone(), expected, PreviousContent::Absent, bytes)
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
            let erf = read_erf_from_file(archive).map_err(|error| {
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
                    format!("area creation target {entry} already exists in archive"),
                ));
            }
            transaction.stage_archive_entry(
                archive.clone(),
                entry.clone(),
                expected_archive,
                ExpectedContent::Missing,
                previous,
                Some(bytes),
            )
        }
    }
}

/// Returns a native identity for a companion filename without touching disk.
#[must_use]
pub fn area_companion_identity(
    res_ref: &str,
    companion: crate::AreaCompanionKind,
    encoding: ResourceEncoding,
) -> ResourceIdentity {
    ResourceIdentity {
        res_ref: res_ref.to_string(),
        kind: companion.resource_kind(),
        res_type: companion.resource_kind().res_type(),
        encoding,
    }
}

/// Alias for the complete transaction inverse used by package clients.
pub type AreaTransactionInverse = InverseMetadata;

/// A writable GIT source that contains matching placed instances.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum OwnedGitSource {
    /// A loose GIT file and its source encoding.
    Loose {
        /// Physical GIT path.
        path:     PathBuf,
        /// Binary or JSON source encoding.
        encoding: ResourceEncoding,
    },
    /// A nested GIT entry in a writable archive.
    Archive {
        /// Owning archive path.
        archive:  PathBuf,
        /// Exact archive entry filename.
        entry:    String,
        /// Archive entries are always binary GFF.
        encoding: ResourceEncoding,
    },
}

impl OwnedGitSource {
    /// Returns a stable target key suitable for overlay maps and editor session
    /// caches. The key retains the archive entry spelling while normalizing
    /// the owning physical path for case-insensitive filesystems.
    #[must_use]
    pub fn stable_key(&self) -> String {
        match self {
            Self::Loose {
                path, ..
            } => format!("loose:{}", normalized_area_path(path)),
            Self::Archive {
                archive,
                entry,
                ..
            } => {
                format!(
                    "archive:{}:{}",
                    normalized_area_path(archive),
                    entry.to_ascii_lowercase()
                )
            }
        }
    }
}

fn normalized_area_path(path: &std::path::Path) -> String {
    path.to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase()
}

/// Package-owned area target discovered for a blueprint update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnedAreaInstanceTarget {
    /// Stable area bundle identity when the source is loose.
    pub bundle_id:     Option<String>,
    /// GIT source containing the target instances.
    pub source:        OwnedGitSource,
    /// GIT list containing matching instances.
    pub list_label:    String,
    /// Authored indices of all matching instances.
    pub entry_indices: Vec<usize>,
}

/// Result of native package-wide GIT target discovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnedAreaInstanceDiscovery {
    /// Every writable target with at least one matching instance.
    pub targets:     Vec<OwnedAreaInstanceTarget>,
    /// Non-blocking and blocking target diagnostics.
    pub diagnostics: Vec<crate::PackageDiagnostic>,
}

/// Stages the encoded GIT roots produced by the native semantic instance update
/// operation. `nwtypes` owns the root transformation; this function owns the
/// package target and transaction semantics. Every discovered target must have
/// a replacement keyed by [`OwnedGitSource::stable_key`], so callers cannot
/// accidentally apply a partial package-wide update.
pub fn stage_owned_area_instance_updates(
    context: &PackageContext,
    discovery: &OwnedAreaInstanceDiscovery,
    replacements: &BTreeMap<String, Vec<u8>>,
) -> Result<StagedTransaction, NwpkgError> {
    if discovery
        .diagnostics
        .iter()
        .any(|diagnostic| matches!(diagnostic.severity, crate::PackageDiagnosticSeverity::Error))
    {
        return Err(NwpkgError::new(
            NwpkgErrorKind::Validation,
            "blueprint instance update has blocking package diagnostics",
        ));
    }
    let mut transaction =
        StagedTransaction::new("blueprint-instance-update", "Update blueprint instances");
    transaction = transaction.with_expected_package(context.fingerprint()?);
    for target in &discovery.targets {
        let key = target.source.stable_key();
        let bytes = replacements.get(&key).ok_or_else(|| {
            NwpkgError::new(
                NwpkgErrorKind::Validation,
                format!("missing encoded replacement for owned GIT target {key}"),
            )
        })?;
        match &target.source {
            OwnedGitSource::Loose {
                path, ..
            } => {
                let expected = ExpectedContent::from_path(path)?;
                let previous = match &expected {
                    ExpectedContent::Missing => {
                        return Err(NwpkgError::at(
                            NwpkgErrorKind::NotFound,
                            path,
                            "owned GIT target disappeared before update staging",
                        ));
                    }
                    ExpectedContent::Present(_) => {
                        PreviousContent::Present(fs::read(path).map_err(|error| {
                            NwpkgError::at(NwpkgErrorKind::Io, path, error.to_string())
                        })?)
                    }
                    ExpectedContent::Unspecified => unreachable!(),
                };
                transaction.stage_loose_write(path.clone(), expected, previous, bytes.clone())?;
            }
            OwnedGitSource::Archive {
                archive,
                entry,
                ..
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
                let erf = read_erf_from_file(archive).map_err(|error| {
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
                    .ok_or_else(|| {
                        NwpkgError::at(
                            NwpkgErrorKind::NotFound,
                            archive,
                            format!("owned GIT archive entry {entry} disappeared"),
                        )
                    })?;
                transaction.stage_archive_entry(
                    archive.clone(),
                    entry.clone(),
                    expected_archive,
                    ExpectedContent::Present(crate::ContentFingerprint::from_bytes(&previous)),
                    PreviousContent::Present(previous),
                    Some(bytes.clone()),
                )?;
            }
        }
    }
    Ok(transaction)
}

/// Reads one discovered GIT target using its authoritative source encoding.
/// This is package-side so callers do not need to reconstruct archive-entry
/// provenance or parse a path-derived encoding themselves.
pub fn read_owned_git_source(source: &OwnedGitSource) -> Result<Vec<u8>, NwpkgError> {
    match source {
        OwnedGitSource::Loose {
            path, ..
        } => fs::read(path).map_err(|error| {
            NwpkgError::at(
                NwpkgErrorKind::Io,
                path,
                format!("failed to read owned GIT source: {error}"),
            )
        }),
        OwnedGitSource::Archive {
            archive,
            entry,
            ..
        } => {
            let erf = read_erf_from_file(archive).map_err(|error| {
                NwpkgError::at(
                    NwpkgErrorKind::Validation,
                    archive,
                    format!("failed to inspect owning archive: {error}"),
                )
            })?;
            erf.entry_bytes(entry)
                .map_err(|error| {
                    NwpkgError::at(
                        NwpkgErrorKind::Validation,
                        archive,
                        format!("failed to read archive entry {entry}: {error}"),
                    )
                })?
                .ok_or_else(|| {
                    NwpkgError::at(
                        NwpkgErrorKind::NotFound,
                        archive,
                        format!("owned GIT archive entry {entry} was not found"),
                    )
                })
        }
    }
}

/// Discovers every loose or nested writable GIT containing instances that match
/// one blueprint identity. The function only discovers targets; root
/// transformation remains the responsibility of `nwtypes` semantic APIs.
pub fn discover_owned_area_instances(
    context: &PackageContext,
    kind: BlueprintKind,
    res_ref: &str,
) -> Result<OwnedAreaInstanceDiscovery, NwpkgError> {
    let wanted = res_ref.trim().to_ascii_lowercase();
    if wanted.is_empty() {
        return Err(NwpkgError::new(
            NwpkgErrorKind::Validation,
            "blueprint ResRef must not be empty",
        ));
    }
    let mut result = OwnedAreaInstanceDiscovery {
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
            if !resolved.res_ext().eq_ignore_ascii_case("git") {
                continue;
            }
            let entry = resolved.to_file();
            let bytes = resource
                .read_all(nwtypes::resman::CachePolicy::Bypass)
                .map_err(|error| {
                    NwpkgError::at(
                        NwpkgErrorKind::Io,
                        archive,
                        format!("failed to read archive entry {entry}: {error}"),
                    )
                })?;
            let root = match nwtypes::gff::read_gff_root(
                &mut std::io::Cursor::new(bytes),
                nwtypes::encoding::NwnTextContext::default(),
            ) {
                Ok(root) => root,
                Err(error) => {
                    result.diagnostics.push(crate::PackageDiagnostic {
                        code:     crate::PackageDiagnosticCode::Validation,
                        severity: crate::PackageDiagnosticSeverity::Warning,
                        message:  format!("could not parse archive GIT {entry}: {error}"),
                        paths:    vec![archive.clone()],
                    });
                    continue;
                }
            };
            append_matching_target(
                &mut result,
                None,
                OwnedGitSource::Archive {
                    archive: archive.clone(),
                    entry,
                    encoding: ResourceEncoding::Binary,
                },
                &root,
                kind,
                &wanted,
            );
        }
        return Ok(result);
    }

    let discovery = crate::discover_loose_area_bundles(context.loose_source_directory())?;
    result.diagnostics.extend(discovery.diagnostics.clone());
    for bundle in discovery.bundles {
        let bundle_id = bundle.stable_id.clone();
        let candidates = bundle.candidates(crate::AreaCompanionKind::Git);
        if candidates.len() != 1 {
            // Do not silently omit an ambiguous or missing GIT.  The caller
            // cannot safely apply a package-wide update until it has an
            // explicit companion choice (and a missing companion remains a
            // visible impact diagnostic even when no target exists).
            result.diagnostics.extend(
                bundle
                    .diagnostics
                    .iter()
                    .filter(|diagnostic| {
                        matches!(
                            diagnostic.code,
                            crate::PackageDiagnosticCode::MissingCompanion(
                                crate::AreaCompanionKind::Git
                            ) | crate::PackageDiagnosticCode::AmbiguousCompanion(
                                crate::AreaCompanionKind::Git
                            )
                        )
                    })
                    .cloned(),
            );
            continue;
        }
        let Some(candidate) = candidates.first() else {
            continue;
        };
        let bytes = match fs::read(&candidate.path) {
            Ok(bytes) => bytes,
            Err(error) => {
                result.diagnostics.push(crate::PackageDiagnostic {
                    code:     crate::PackageDiagnosticCode::Validation,
                    severity: crate::PackageDiagnosticSeverity::Warning,
                    message:  format!("could not read GIT {}: {error}", candidate.path.display()),
                    paths:    vec![candidate.path.clone()],
                });
                continue;
            }
        };
        let root = match parse_gff_bytes(&bytes, candidate.identity.encoding) {
            Ok(root) => root,
            Err(error) => {
                result.diagnostics.push(crate::PackageDiagnostic {
                    code:     crate::PackageDiagnosticCode::Validation,
                    severity: crate::PackageDiagnosticSeverity::Warning,
                    message:  format!("could not parse GIT {}: {error}", candidate.path.display()),
                    paths:    vec![candidate.path.clone()],
                });
                continue;
            }
        };
        append_matching_target(
            &mut result,
            Some(bundle_id),
            OwnedGitSource::Loose {
                path:     candidate.path.clone(),
                encoding: candidate.identity.encoding,
            },
            &root,
            kind,
            &wanted,
        );
    }
    Ok(result)
}

fn parse_gff_bytes(bytes: &[u8], encoding: ResourceEncoding) -> Result<GffRoot, String> {
    let encoding = match encoding {
        ResourceEncoding::Binary => GffSourceEncoding::Binary,
        ResourceEncoding::Json => GffSourceEncoding::Json,
    };
    match encoding {
        GffSourceEncoding::Binary => nwtypes::gff::read_gff_root(
            &mut std::io::Cursor::new(bytes),
            nwtypes::encoding::NwnTextContext::default(),
        )
        .map_err(|error| error.to_string()),
        GffSourceEncoding::Json => {
            nwtypes::gff::gff_root_from_json_bytes(bytes).map_err(|error| error.to_string())
        }
    }
}

fn append_matching_target(
    result: &mut OwnedAreaInstanceDiscovery,
    bundle_id: Option<String>,
    source: OwnedGitSource,
    root: &GffRoot,
    kind: BlueprintKind,
    wanted: &str,
) {
    let Some(field) = root.root.get_field(kind.git_list_label()) else {
        return;
    };
    let GffValue::List(entries) = field.value() else {
        result.diagnostics.push(crate::PackageDiagnostic {
            code:     crate::PackageDiagnosticCode::Validation,
            severity: crate::PackageDiagnosticSeverity::Error,
            message:  format!("{} in GIT is not a list", kind.git_list_label()),
            paths:    Vec::new(),
        });
        return;
    };
    let mut entry_indices = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let (identity, used_legacy_resref) = match instance_identity(kind, entry) {
            Ok(Some(identity)) => identity,
            Ok(None) => continue,
            Err(message) => {
                result.diagnostics.push(crate::PackageDiagnostic {
                    code:     crate::PackageDiagnosticCode::Validation,
                    severity: crate::PackageDiagnosticSeverity::Error,
                    message:  format!(
                        "{} entry {index} has an invalid blueprint identity: {message}",
                        kind.git_list_label()
                    ),
                    paths:    Vec::new(),
                });
                continue;
            }
        };
        if used_legacy_resref {
            result.diagnostics.push(crate::PackageDiagnostic {
                code:     crate::PackageDiagnosticCode::Validation,
                severity: crate::PackageDiagnosticSeverity::Warning,
                message:  format!(
                    "{} entry {index} uses legacy UTM ResRef identity; TemplateResRef is preferred",
                    kind.git_list_label()
                ),
                paths:    Vec::new(),
            });
        }
        if identity.eq_ignore_ascii_case(wanted) {
            entry_indices.push(index);
        }
    }
    if !entry_indices.is_empty() {
        result.targets.push(OwnedAreaInstanceTarget {
            bundle_id,
            source,
            list_label: kind.git_list_label().to_string(),
            entry_indices,
        });
    }
}

fn instance_identity(
    kind: BlueprintKind,
    entry: &GffStruct,
) -> Result<Option<(&str, bool)>, &'static str> {
    let template = identity_field(entry, "TemplateResRef")?;
    if kind != BlueprintKind::Utm {
        return template
            .map(|value| (value, false))
            .ok_or("missing TemplateResRef")
            .map(Some);
    }
    let legacy = identity_field(entry, "ResRef")?;
    match (template, legacy) {
        (Some(template), Some(legacy)) if !template.eq_ignore_ascii_case(legacy) => {
            Err("TemplateResRef and ResRef disagree")
        }
        (Some(template), _) => Ok(Some((template, false))),
        (None, Some(legacy)) => Ok(Some((legacy, true))),
        (None, None) => Err("missing TemplateResRef and ResRef"),
    }
}

fn identity_field<'a>(entry: &'a GffStruct, label: &str) -> Result<Option<&'a str>, &'static str> {
    let Some(field) = entry.get_field(label) else {
        return Ok(None);
    };
    let value = match field.value() {
        GffValue::CExoString(value) | GffValue::ResRef(value) => value.as_str(),
        _ => return Err("identity field is not a string or ResRef"),
    };
    if value.trim().is_empty() {
        return Err("identity field is empty");
    }
    Ok(Some(value))
}

#[cfg(test)]
mod tests {
    use std::{fs, io::Cursor};

    use nwtypes::gff::{GffStruct, GffValue, semantic::BlueprintKind, write_gff_root};
    use tempfile::tempdir;

    use super::*;
    use crate::{AreaCompanionKind, PackageDiagnosticCode, ProjectKind, ResourceEncoding};

    #[test]
    fn module_area_defaults_to_areas_and_shared_encoding() {
        let root = tempdir().expect("temp root");
        let source = root.path().join("module");
        fs::create_dir_all(&source).expect("source");
        fs::write(source.join("module.ifo.json"), b"module").expect("IFO authority");
        let mut context = PackageContext::new(root.path(), &source, ProjectKind::Mod);
        context.refresh_module_authority().expect("authority");
        let plan = plan_area_creation(
            &context,
            &AreaCreationRequest {
                res_ref: "Town".to_string(),
                ..AreaCreationRequest::default()
            },
        )
        .expect("area plan");
        assert_eq!(plan.are.identity.encoding, ResourceEncoding::Json);
        assert_eq!(
            plan.are.destination,
            CreationDestination::LooseFile(source.join("areas/Town.are.json"))
        );
        assert_eq!(
            plan.git.as_ref().map(|target| target.identity.encoding),
            Some(ResourceEncoding::Json)
        );
        assert_eq!(
            plan.gic.as_ref().map(|target| target.identity.encoding),
            Some(ResourceEncoding::Json)
        );
    }

    #[test]
    fn staging_area_creation_rejects_missing_companion_bytes() {
        let root = tempdir().expect("temp root");
        let source = root.path().join("include");
        fs::create_dir_all(&source).expect("source");
        let context = PackageContext::new(root.path(), &source, ProjectKind::Include);
        let plan = plan_area_creation(
            &context,
            &AreaCreationRequest {
                res_ref: "Town".to_string(),
                ..AreaCreationRequest::default()
            },
        )
        .expect("area plan");
        let error = stage_area_creation(&plan, vec![], None, Some(vec![]))
            .expect_err("missing GIT must block staging");
        assert!(error.to_string().contains("GIT bytes"));
    }

    #[test]
    fn owned_instance_discovery_is_native_and_case_insensitive() {
        let root = tempdir().expect("temp root");
        let source = root.path().join("include");
        fs::create_dir_all(&source).expect("source");
        let mut git = nwtypes::gff::GffRoot::new("GIT ");
        let mut instance = GffStruct::new(23);
        instance
            .put_value("TemplateResRef", GffValue::ResRef("DoorA".to_string()))
            .expect("template resref");
        git.put_value("Door List", GffValue::List(vec![instance]))
            .expect("door list");
        let mut bytes = Cursor::new(Vec::new());
        write_gff_root(
            &mut bytes,
            &git,
            nwtypes::encoding::NwnTextContext::default(),
        )
        .expect("GIT bytes");
        fs::write(source.join("doors.git"), bytes.into_inner()).expect("GIT source");
        let context = PackageContext::new(root.path(), &source, ProjectKind::Include);
        let discovery = discover_owned_area_instances(&context, BlueprintKind::Utd, "doora")
            .expect("discover owned instances");
        assert_eq!(discovery.targets.len(), 1);
        assert_eq!(
            discovery
                .targets
                .first()
                .map(|target| target.entry_indices.as_slice()),
            Some(&[0][..])
        );
        assert!(matches!(
            discovery.targets.first().map(|target| &target.source),
            Some(OwnedGitSource::Loose { .. })
        ));
    }

    #[test]
    fn owned_instance_discovery_reports_ambiguous_git_candidates() {
        let root = tempdir().expect("temp root");
        let source = root.path().join("module");
        fs::create_dir_all(&source).expect("source");
        fs::write(source.join("town.are"), []).expect("ARE");
        fs::write(source.join("town.git"), []).expect("binary GIT");
        fs::write(source.join("town.git.json"), []).expect("JSON GIT");
        let context = PackageContext::new(root.path(), &source, ProjectKind::Include);
        let discovery = discover_owned_area_instances(&context, BlueprintKind::Utd, "door")
            .expect("discover area instances");
        assert!(discovery.targets.is_empty());
        assert!(discovery.diagnostics.iter().any(|diagnostic| {
            matches!(
                diagnostic.code,
                PackageDiagnosticCode::AmbiguousCompanion(AreaCompanionKind::Git)
            )
        }));
    }

    #[test]
    fn area_trio_transaction_commits_and_restores_every_companion() {
        let root = tempdir().expect("temp root");
        let source = root.path().join("include");
        fs::create_dir_all(&source).expect("source");
        let context = PackageContext::new(root.path(), &source, ProjectKind::Include);
        let plan = plan_area_creation(
            &context,
            &AreaCreationRequest {
                res_ref: "Town".to_string(),
                ..AreaCreationRequest::default()
            },
        )
        .expect("area plan");
        let are_path = match &plan.are.destination {
            CreationDestination::LooseFile(path) => path.clone(),
            CreationDestination::ArchiveEntry {
                ..
            } => panic!("expected loose ARE"),
        };
        let git_path = match &plan.git.as_ref().expect("GIT plan").destination {
            CreationDestination::LooseFile(path) => path.clone(),
            CreationDestination::ArchiveEntry {
                ..
            } => panic!("expected loose GIT"),
        };
        let gic_path = match &plan.gic.as_ref().expect("GIC plan").destination {
            CreationDestination::LooseFile(path) => path.clone(),
            CreationDestination::ArchiveEntry {
                ..
            } => panic!("expected loose GIC"),
        };
        let transaction = stage_area_creation(
            &plan,
            b"ARE bytes".to_vec(),
            Some(b"GIT bytes".to_vec()),
            Some(b"GIC bytes".to_vec()),
        )
        .expect("stage area trio");
        let receipt = transaction
            .commit(Some(&context))
            .expect("commit area trio");
        assert_eq!(fs::read(&are_path).expect("ARE output"), b"ARE bytes");
        assert_eq!(fs::read(&git_path).expect("GIT output"), b"GIT bytes");
        assert_eq!(fs::read(&gic_path).expect("GIC output"), b"GIC bytes");

        let inverse =
            StagedTransaction::from_inverse("area-restore", "Restore area trio", &receipt.inverse)
                .expect("build inverse transaction");
        inverse.commit(None).expect("restore area trio");
        assert!(!are_path.exists());
        assert!(!git_path.exists());
        assert!(!gic_path.exists());
    }
}
