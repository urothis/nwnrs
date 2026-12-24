//! Package-owned tileset migration planning.
//!
//! SET itself is a source-preserving document owned by `nwtypes`. This module
//! does not project or reconstruct SET text. It only discovers the writable
//! package consumers, asks the native format APIs for transformed bytes, and
//! stages the complete loose/archive mutation through [`StagedTransaction`].

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use nwtypes::{
    encoding::NwnTextContext,
    erf::read_erf_from_file,
    gff::{GffDocument, GffRoot, GffStruct, GffValue},
    set::{SetDocument, SetSourceSection},
};
use serde::{Deserialize, Serialize};

use crate::{
    ContentFingerprint, ExpectedContent, NwpkgError, NwpkgErrorKind, PackageContext,
    PackageDiagnostic, PackageDiagnosticCode, PackageDiagnosticSeverity, PackageFingerprint,
    PreviousContent, StagedTransaction,
};

/// A SET source owned by a loose package or writable archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TilesetSource {
    /// Physical source-preserving SET file.
    Loose(PathBuf),
    /// SET entry in an ERF-family archive.
    ArchiveEntry {
        /// Owning archive path.
        archive: PathBuf,
        /// Exact authored entry name.
        entry:   String,
    },
}

/// Reviewed package-wide SET operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TilesetMigrationOperation {
    /// Reassign tile section indexes and the documented group/door/ARE refs.
    ReindexTiles,
    /// Reassign terrain section indexes and documented numeric references.
    ReindexTerrains,
    /// Reassign crosser section indexes and documented numeric references.
    ReindexCrossers,
    /// Rename the SET resource and owned ARE references.
    RenameSet {
        /// Destination SET resource name without extension.
        new_name: String,
    },
    /// Rename a selected resource reference in owned SET/GFF consumers.
    RenameAsset {
        /// Existing authored resource/reference spelling.
        from: String,
        /// Replacement authored resource/reference spelling.
        to:   String,
    },
}

impl TilesetMigrationOperation {
    /// Stable protocol operation name.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::ReindexTiles => "reindexTiles",
            Self::ReindexTerrains => "reindexTerrains",
            Self::ReindexCrossers => "reindexCrossers",
            Self::RenameSet {
                ..
            } => "renameSet",
            Self::RenameAsset {
                ..
            } => "renameAsset",
        }
    }
}

/// Request for a native SET migration plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TilesetMigrationRequest {
    /// Selected source SET.
    pub source:    TilesetSource,
    /// Reviewed operation to plan.
    pub operation: TilesetMigrationOperation,
}

/// Resource affected by a SET migration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TilesetMigrationImpact {
    /// Stable target description (`path` or `archive!entry`).
    pub target:  String,
    /// Consumer family (`set`, `area`, `archive`, or `asset`).
    pub kind:    String,
    /// Number of semantic references/records changed.
    pub changes: usize,
}

/// Complete native SET migration review result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TilesetMigrationPlan {
    /// Requested source and operation.
    pub request:          TilesetMigrationRequest,
    /// Mapping generated for indexed catalog operations.
    pub mapping:          BTreeMap<u32, u32>,
    /// All package-owned resources that would change.
    pub impacts:          Vec<TilesetMigrationImpact>,
    /// Structured blockers/warnings discovered while planning.
    pub diagnostics:      Vec<PackageDiagnostic>,
    /// Package fingerprint used as the commit precondition.
    pub expected_package: Option<PackageFingerprint>,
    /// The staged transformation and exhaustive inverse metadata.
    pub transaction:      StagedTransaction,
}

impl TilesetMigrationPlan {
    /// Returns true when the operation is safe to submit for review/apply.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        !self
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.severity == PackageDiagnosticSeverity::Error)
    }

    /// Returns the number of staged package mutations.
    #[must_use]
    pub fn mutation_count(&self) -> usize {
        self.transaction.impact().mutation_count
    }
}

/// Plans a package-wide SET migration without mutating disk or open sessions.
///
/// The package context limits discovery to its own loose source or writable
/// archive. Protected dependency/installation resources are consequently never
/// silently included in a migration.
pub fn plan_tileset_migration(
    context: &PackageContext,
    request: &TilesetMigrationRequest,
) -> Result<TilesetMigrationPlan, NwpkgError> {
    let package_fingerprint = context.fingerprint()?;
    let (set_bytes, set_target, set_name) = read_tileset_source(context, &request.source)?;
    let set_document =
        SetDocument::from_bytes(&set_bytes, NwnTextContext::default()).map_err(|error| {
            NwpkgError::new(
                NwpkgErrorKind::Validation,
                format!("failed to parse selected SET source: {error}"),
            )
        })?;
    let mapping = indexed_mapping(&set_document, &request.operation)?;

    let mut transaction = StagedTransaction::new(
        format!("tileset-migration:{}", set_name),
        format!("Apply {}", request.operation.name()),
    )
    .with_expected_package(package_fingerprint.clone());
    let mut impacts = Vec::new();
    let mut diagnostics = Vec::new();

    let transformed_set = transform_set(&set_bytes, &request.operation, &mapping)?;
    if transformed_set != set_bytes {
        stage_source_target(&mut transaction, &set_target, &set_bytes, transformed_set)?;
        impacts.push(TilesetMigrationImpact {
            target:  target_display(&set_target),
            kind:    "set".to_string(),
            changes: 1,
        });
    }

    let mut discovered = Vec::new();
    discover_package_files(context, &mut discovered)?;
    for path in discovered {
        if is_same_loose_source(&request.source, &path) {
            continue;
        }
        let lower = path.to_string_lossy().to_ascii_lowercase();
        if is_archive_path(&path) {
            plan_archive_consumers(
                &mut transaction,
                &mut impacts,
                &mut diagnostics,
                &path,
                &request.operation,
                &mapping,
                &request.source,
                &set_name,
            )?;
        } else if is_set_path(&path) {
            if let TilesetMigrationOperation::RenameAsset {
                from,
                to,
            } = &request.operation
            {
                let before = fs::read(&path).map_err(|error| io_error(&path, error))?;
                let mut document = SetDocument::from_bytes(&before, NwnTextContext::default())
                    .map_err(|error| validation_error(&path, error.to_string()))?;
                match document.rename_asset(from, to) {
                    Ok(_) => {
                        let after = document
                            .to_bytes()
                            .map_err(|error| validation_error(&path, error.to_string()))?;
                        if after != before {
                            stage_loose_target(&mut transaction, &path, &before, after)?;
                            impacts.push(TilesetMigrationImpact {
                                target:  path.to_string_lossy().into_owned(),
                                kind:    "set".to_string(),
                                changes: 1,
                            });
                        }
                    }
                    Err(error) if error.to_string().contains("not found") => {}
                    Err(error) => diagnostics.push(warning(&path, error.to_string())),
                }
            }
        } else if is_are_path(&path) {
            let before = fs::read(&path).map_err(|error| io_error(&path, error))?;
            match transform_area(&before, &request.operation, &mapping, &set_name) {
                Ok(Some((after, changes))) if after != before => {
                    stage_loose_target(&mut transaction, &path, &before, after)?;
                    impacts.push(TilesetMigrationImpact {
                        target: path.to_string_lossy().into_owned(),
                        kind: "area".to_string(),
                        changes,
                    });
                }
                Ok(_) => {}
                Err(error) => diagnostics.push(warning(&path, error)),
            }
        }
        // Keep a local binding for diagnostics when a future package scanner
        // adds extension-specific candidates; it also prevents accidental
        // path inference from widening this package's source scope.
        let _ = lower;
    }

    // A direct archive SET source is not part of the loose file walk.  Its
    // sibling ARE entries and same-archive SET consumers are handled here.
    if let TilesetSource::ArchiveEntry {
        archive,
        entry,
    } = &request.source
    {
        plan_archive_consumers(
            &mut transaction,
            &mut impacts,
            &mut diagnostics,
            archive,
            &request.operation,
            &mapping,
            &request.source,
            &set_name,
        )?;
        // The selected entry was staged above; avoid treating it as an
        // unrelated package consumer if an archive backend returns aliases.
        let _ = entry;
    }

    // Explicit asset renames may optionally include a file extension.  When
    // an owned loose/archive resource has exactly that identity, move the
    // bytes as part of the same transaction.  A bare ResRef remains a
    // reference-only rename, which is useful for custom SET metadata.
    if let TilesetMigrationOperation::RenameAsset {
        from,
        to,
    } = &request.operation
    {
        stage_owned_asset_moves(
            context,
            &mut transaction,
            &mut impacts,
            &mut diagnostics,
            &request.source,
            from,
            to,
        )?;
    }

    Ok(TilesetMigrationPlan {
        request: request.clone(),
        mapping,
        impacts,
        diagnostics,
        expected_package: Some(package_fingerprint),
        transaction,
    })
}

/// Applies a previously reviewed plan through the package transaction engine.
///
/// Callers may pass an owning context to enforce the package fingerprint. No
/// writes happen when any loose/archive precondition is stale.
pub fn apply_tileset_migration(
    context: &PackageContext,
    plan: &TilesetMigrationPlan,
) -> Result<crate::TransactionReceipt, NwpkgError> {
    if !plan.is_ready() {
        return Err(NwpkgError::new(
            NwpkgErrorKind::Validation,
            "tileset migration plan contains blocking diagnostics",
        ));
    }
    plan.transaction.commit(Some(context))
}

fn read_tileset_source(
    context: &PackageContext,
    source: &TilesetSource,
) -> Result<(Vec<u8>, Target, String), NwpkgError> {
    match source {
        TilesetSource::Loose(path) => {
            ensure_loose_owned(context, path)?;
            let bytes = fs::read(path).map_err(|error| io_error(path, error))?;
            let document = SetDocument::from_bytes(&bytes, NwnTextContext::default())
                .map_err(|error| validation_error(path, error.to_string()))?;
            let name = document
                .set_file()
                .general
                .name
                .clone()
                .filter(|value| !value.trim().is_empty())
                .or_else(|| {
                    path.file_stem()
                        .map(|value| value.to_string_lossy().into_owned())
                })
                .ok_or_else(|| validation_error(path, "SET has no resource name"))?;
            Ok((
                bytes,
                Target::Loose(path.clone()),
                name.to_ascii_lowercase(),
            ))
        }
        TilesetSource::ArchiveEntry {
            archive,
            entry,
        } => {
            ensure_archive_owned(context, archive)?;
            let archive_file = read_erf_from_file(archive).map_err(|error| {
                validation_error(archive, format!("failed to parse archive: {error}"))
            })?;
            let bytes = archive_file
                .entry_bytes(entry)
                .map_err(|error| validation_error(archive, error.to_string()))?
                .ok_or_else(|| {
                    validation_error(archive, format!("archive entry not found: {entry}"))
                })?;
            let document = SetDocument::from_bytes(&bytes, NwnTextContext::default())
                .map_err(|error| validation_error(archive, error.to_string()))?;
            let name = document
                .set_file()
                .general
                .name
                .clone()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| {
                    entry
                        .rsplit_once('.')
                        .map_or_else(|| entry.clone(), |v| v.0.to_string())
                });
            Ok((
                bytes,
                Target::Archive {
                    archive: archive.clone(),
                    entry:   entry.clone(),
                },
                name.to_ascii_lowercase(),
            ))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    Loose(PathBuf),
    Archive { archive: PathBuf, entry: String },
}

fn transform_set(
    bytes: &[u8],
    operation: &TilesetMigrationOperation,
    mapping: &BTreeMap<u32, u32>,
) -> Result<Vec<u8>, NwpkgError> {
    let mut document = SetDocument::from_bytes(bytes, NwnTextContext::default())
        .map_err(|error| validation_error(Path::new("SET"), error.to_string()))?;
    match operation {
        TilesetMigrationOperation::ReindexTiles => document
            .reindex_tiles(mapping.clone())
            .map_err(|error| validation_error(Path::new("SET"), error.to_string()))?,
        TilesetMigrationOperation::ReindexTerrains => document
            .reindex_terrains(mapping.clone())
            .map_err(|error| validation_error(Path::new("SET"), error.to_string()))?,
        TilesetMigrationOperation::ReindexCrossers => document
            .reindex_crossers(mapping.clone())
            .map_err(|error| validation_error(Path::new("SET"), error.to_string()))?,
        TilesetMigrationOperation::RenameAsset {
            from,
            to,
        } => document
            .rename_asset(from, to)
            .map_err(|error| validation_error(Path::new("SET"), error.to_string()))?,
        TilesetMigrationOperation::RenameSet {
            new_name,
        } => document
            .rename_set(new_name)
            .map_err(|error| validation_error(Path::new("SET"), error.to_string()))?,
    };
    document
        .to_bytes()
        .map_err(|error| validation_error(Path::new("SET"), error.to_string()))
}

fn indexed_mapping(
    document: &SetDocument,
    operation: &TilesetMigrationOperation,
) -> Result<BTreeMap<u32, u32>, NwpkgError> {
    let kind = match operation {
        TilesetMigrationOperation::ReindexTiles => Some("tile"),
        TilesetMigrationOperation::ReindexTerrains => Some("terrain"),
        TilesetMigrationOperation::ReindexCrossers => Some("crosser"),
        _ => None,
    };
    let Some(kind) = kind else {
        return Ok(BTreeMap::new());
    };
    let mut ids = document
        .sections()
        .iter()
        .filter_map(|section| indexed_section_id(section, kind))
        .collect::<Vec<_>>();
    ids.sort_unstable();
    ids.dedup();
    Ok(ids
        .into_iter()
        .enumerate()
        .filter_map(|(new, old)| {
            let new = u32::try_from(new).ok()?;
            (old != new).then_some((old, new))
        })
        .collect())
}

fn indexed_section_id(section: &SetSourceSection, kind: &str) -> Option<u32> {
    let normalized = section
        .name
        .chars()
        .filter(|character| {
            !character.is_ascii_whitespace() && *character != '_' && *character != '-'
        })
        .flat_map(char::to_lowercase)
        .collect::<String>();
    let suffix = normalized.strip_prefix(kind)?;
    if kind == "tile" && suffix.contains("door") {
        return None;
    }
    suffix.parse().ok()
}

fn transform_area(
    bytes: &[u8],
    operation: &TilesetMigrationOperation,
    mapping: &BTreeMap<u32, u32>,
    set_name: &str,
) -> Result<Option<(Vec<u8>, usize)>, String> {
    let mut document = GffDocument::from_bytes(bytes, NwnTextContext::default())
        .map_err(|error| error.to_string())?;
    if !document.root().file_type.eq_ignore_ascii_case("ARE ") {
        return Ok(None);
    }
    let root = document.root_mut();
    if !area_uses_set(root, set_name)
        && !matches!(operation, TilesetMigrationOperation::RenameAsset { .. })
    {
        return Ok(None);
    }
    let mut changes = 0;
    match operation {
        TilesetMigrationOperation::ReindexTiles => {
            changes = update_area_tile_ids(root, mapping)?;
        }
        TilesetMigrationOperation::RenameSet {
            new_name,
        } => {
            let field = find_field_mut(&mut root.root, "Tileset")
                .ok_or_else(|| "ARE has no Tileset field".to_string())?;
            match field.value_mut() {
                GffValue::ResRef(value) | GffValue::CExoString(value) => {
                    if !value.eq_ignore_ascii_case(new_name) {
                        *value = new_name.clone();
                        changes = 1;
                    }
                }
                _ => return Err("ARE Tileset field is not a resource string".to_string()),
            }
        }
        TilesetMigrationOperation::RenameAsset {
            from,
            to,
        } => {
            changes = rename_gff_references(&mut root.root, from, to);
        }
        TilesetMigrationOperation::ReindexTerrains | TilesetMigrationOperation::ReindexCrossers => {
        }
    }
    if changes == 0 {
        return Ok(None);
    }
    document
        .to_bytes()
        .map(|bytes| Some((bytes, changes)))
        .map_err(|error| error.to_string())
}

fn area_uses_set(root: &GffRoot, set_name: &str) -> bool {
    find_field(&root.root, "Tileset").is_some_and(|field| match field.value() {
        GffValue::ResRef(value) | GffValue::CExoString(value) => {
            value.eq_ignore_ascii_case(set_name)
        }
        _ => false,
    })
}

fn update_area_tile_ids(root: &mut GffRoot, mapping: &BTreeMap<u32, u32>) -> Result<usize, String> {
    let Some(field) = find_field_mut(&mut root.root, "Tile_List") else {
        return Ok(0);
    };
    let GffValue::List(tiles) = field.value_mut() else {
        return Err("ARE Tile_List is not a list".to_string());
    };
    let mut changes = 0;
    for tile in tiles {
        let Some(field) = find_field_mut(tile, "Tile_ID") else {
            continue;
        };
        let Some(old) = integer_value(field.value()) else {
            return Err("ARE Tile_ID is malformed".to_string());
        };
        if let Some(new) = mapping.get(&old) {
            set_integer(field.value_mut(), *new)?;
            changes += 1;
        }
    }
    Ok(changes)
}

fn integer_value(value: &GffValue) -> Option<u32> {
    match value {
        GffValue::Byte(value) => Some(u32::from(*value)),
        GffValue::Char(value) => (*value >= 0).then_some(*value as u32),
        GffValue::Word(value) => Some(u32::from(*value)),
        GffValue::Short(value) => (*value >= 0).then_some(*value as u32),
        GffValue::Dword(value) => Some(*value),
        GffValue::Int(value) => (*value >= 0).then_some(*value as u32),
        GffValue::Dword64(value) => u32::try_from(*value).ok(),
        GffValue::Int64(value) => u32::try_from(*value).ok(),
        _ => None,
    }
}

fn set_integer(value: &mut GffValue, new: u32) -> Result<(), String> {
    match value {
        GffValue::Byte(value) => {
            *value = u8::try_from(new)
                .map_err(|error| format!("Tile_ID exceeds BYTE range: {error}"))?;
        }
        GffValue::Char(value) => {
            *value = i8::try_from(new)
                .map_err(|error| format!("Tile_ID exceeds CHAR range: {error}"))?;
        }
        GffValue::Word(value) => {
            *value = u16::try_from(new)
                .map_err(|error| format!("Tile_ID exceeds WORD range: {error}"))?;
        }
        GffValue::Short(value) => {
            *value = i16::try_from(new)
                .map_err(|error| format!("Tile_ID exceeds SHORT range: {error}"))?;
        }
        GffValue::Dword(value) => *value = new,
        GffValue::Int(value) => {
            *value = i32::try_from(new)
                .map_err(|error| format!("Tile_ID exceeds INT range: {error}"))?;
        }
        GffValue::Dword64(value) => *value = u64::from(new),
        GffValue::Int64(value) => *value = i64::from(new),
        _ => return Err("Tile_ID is not an integer field".to_string()),
    }
    Ok(())
}

fn find_field<'a>(record: &'a GffStruct, label: &str) -> Option<&'a nwtypes::gff::GffField> {
    record
        .fields()
        .iter()
        .find_map(|(name, field)| name.eq_ignore_ascii_case(label).then_some(field))
}

fn find_field_mut<'a>(
    record: &'a mut GffStruct,
    label: &str,
) -> Option<&'a mut nwtypes::gff::GffField> {
    record
        .fields_mut()
        .iter_mut()
        .find_map(|(name, field)| name.eq_ignore_ascii_case(label).then_some(field))
}

fn rename_gff_references(record: &mut GffStruct, from: &str, to: &str) -> usize {
    let mut changes = 0;
    for (_, field) in record.fields_mut() {
        match field.value_mut() {
            GffValue::CExoString(value) | GffValue::ResRef(value) => {
                if value.eq_ignore_ascii_case(from) {
                    *value = to.to_string();
                    changes += 1;
                }
            }
            GffValue::Struct(record) => changes += rename_gff_references(record, from, to),
            GffValue::List(records) => {
                for record in records {
                    changes += rename_gff_references(record, from, to);
                }
            }
            _ => {}
        }
    }
    changes
}

fn plan_archive_consumers(
    transaction: &mut StagedTransaction,
    impacts: &mut Vec<TilesetMigrationImpact>,
    diagnostics: &mut Vec<PackageDiagnostic>,
    archive_path: &Path,
    operation: &TilesetMigrationOperation,
    mapping: &BTreeMap<u32, u32>,
    selected: &TilesetSource,
    set_name: &str,
) -> Result<(), NwpkgError> {
    if !is_writable(archive_path) {
        diagnostics.push(error(
            archive_path,
            "archive consumer is protected/read-only",
        ));
        return Ok(());
    }
    let original = fs::read(archive_path).map_err(|error| io_error(archive_path, error))?;
    let archive = read_erf_from_file(archive_path).map_err(|error| {
        validation_error(archive_path, format!("failed to parse archive: {error}"))
    })?;
    let archive_fingerprint = ExpectedContent::Present(ContentFingerprint::from_bytes(&original));
    for (resref, resource) in archive.entries() {
        let Some(resolved) = resref.resolve() else {
            continue;
        };
        let entry = resolved.to_file();
        if is_same_archive_source(selected, archive_path, &entry) {
            continue;
        }
        let bytes = resource
            .read_all(nwtypes::resman::CachePolicy::Bypass)
            .map_err(|error| validation_error(archive_path, error.to_string()))?;
        let lower = entry.to_ascii_lowercase();
        if lower.ends_with(".are") {
            match transform_area(&bytes, operation, mapping, set_name) {
                Ok(Some((after, changes))) if after != bytes => {
                    transaction.stage_archive_entry(
                        archive_path.to_path_buf(),
                        entry.clone(),
                        archive_fingerprint.clone(),
                        ExpectedContent::Present(ContentFingerprint::from_bytes(&bytes)),
                        PreviousContent::Present(bytes),
                        Some(after),
                    )?;
                    impacts.push(TilesetMigrationImpact {
                        target: format!("{}!{}", archive_path.display(), entry),
                        kind: "area".to_string(),
                        changes,
                    });
                }
                Ok(_) => {}
                Err(error) => diagnostics.push(warning(archive_path, error)),
            }
        } else if lower.ends_with(".set")
            && let TilesetMigrationOperation::RenameAsset {
                from,
                to,
            } = operation
        {
            let mut document = SetDocument::from_bytes(&bytes, NwnTextContext::default())
                .map_err(|error| validation_error(archive_path, error.to_string()))?;
            match document.rename_asset(from, to) {
                Ok(_) => {
                    let after = document
                        .to_bytes()
                        .map_err(|error| validation_error(archive_path, error.to_string()))?;
                    if after != bytes {
                        transaction.stage_archive_entry(
                            archive_path.to_path_buf(),
                            entry.clone(),
                            archive_fingerprint.clone(),
                            ExpectedContent::Present(ContentFingerprint::from_bytes(&bytes)),
                            PreviousContent::Present(bytes),
                            Some(after),
                        )?;
                        impacts.push(TilesetMigrationImpact {
                            target:  format!("{}!{}", archive_path.display(), entry),
                            kind:    "set".to_string(),
                            changes: 1,
                        });
                    }
                }
                Err(error) if error.to_string().contains("not found") => {}
                Err(error) => diagnostics.push(warning(archive_path, error.to_string())),
            }
        }
    }
    Ok(())
}

fn stage_owned_asset_moves(
    context: &PackageContext,
    transaction: &mut StagedTransaction,
    impacts: &mut Vec<TilesetMigrationImpact>,
    diagnostics: &mut Vec<PackageDiagnostic>,
    selected: &TilesetSource,
    from: &str,
    to: &str,
) -> Result<(), NwpkgError> {
    let Some((from_name, to_name)) = asset_filenames(from, to) else {
        return Ok(());
    };
    let mut files = Vec::new();
    discover_package_files(context, &mut files)?;
    for path in files {
        if !is_archive_path(&path) || !matches!(selected, TilesetSource::ArchiveEntry { .. }) {
            if is_same_loose_source(selected, &path) {
                continue;
            }
            if is_archive_path(&path) {
                // An archive is only writable when it is the package's
                // configured owner; `ensure_archive_owned` enforces that
                // before staging the rename.
                continue;
            }
            let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
                continue;
            };
            if !name.eq_ignore_ascii_case(&from_name) {
                continue;
            }
            let destination = path.with_file_name(&to_name);
            if destination.exists() {
                diagnostics.push(error(
                    &path,
                    format!(
                        "asset rename destination already exists: {}",
                        destination.display()
                    ),
                ));
                continue;
            }
            let bytes = fs::read(&path).map_err(|error| io_error(&path, error))?;
            let expected = ExpectedContent::Present(ContentFingerprint::from_bytes(&bytes));
            transaction.stage_loose_delete(
                path.clone(),
                expected,
                PreviousContent::Present(bytes.clone()),
            )?;
            transaction.stage_loose_write(
                destination.clone(),
                ExpectedContent::Missing,
                PreviousContent::Absent,
                bytes,
            )?;
            impacts.push(TilesetMigrationImpact {
                target:  format!("{} -> {}", path.display(), destination.display()),
                kind:    "asset".to_string(),
                changes: 1,
            });
        }
    }

    if let TilesetSource::ArchiveEntry {
        archive, ..
    } = selected
    {
        ensure_archive_owned(context, archive)?;
        let original = fs::read(archive).map_err(|error| io_error(archive, error))?;
        let parsed = read_erf_from_file(archive).map_err(|error| {
            validation_error(archive, format!("failed to parse archive: {error}"))
        })?;
        let archive_fingerprint =
            ExpectedContent::Present(ContentFingerprint::from_bytes(&original));
        for (resref, resource) in parsed.entries() {
            let Some(resolved) = resref.resolve() else {
                continue;
            };
            let entry = resolved.to_file();
            if !entry.eq_ignore_ascii_case(&from_name) {
                continue;
            }
            let bytes = resource
                .read_all(nwtypes::resman::CachePolicy::Bypass)
                .map_err(|error| validation_error(archive, error.to_string()))?;
            if parsed
                .entry_bytes(&to_name)
                .map_err(|error| validation_error(archive, error.to_string()))?
                .is_some()
            {
                diagnostics.push(error(
                    archive,
                    format!("asset rename destination already exists in archive: {to_name}"),
                ));
                continue;
            }
            transaction.stage_archive_entry(
                archive.clone(),
                entry.clone(),
                archive_fingerprint.clone(),
                ExpectedContent::Present(ContentFingerprint::from_bytes(&bytes)),
                PreviousContent::Present(bytes.clone()),
                None,
            )?;
            transaction.stage_archive_entry(
                archive.clone(),
                to_name.clone(),
                archive_fingerprint.clone(),
                ExpectedContent::Missing,
                PreviousContent::Absent,
                Some(bytes),
            )?;
            impacts.push(TilesetMigrationImpact {
                target:  format!("{}!{} -> {}", archive.display(), entry, to_name),
                kind:    "asset".to_string(),
                changes: 1,
            });
        }
    }
    Ok(())
}

fn asset_filenames(from: &str, to: &str) -> Option<(String, String)> {
    let from = Path::new(from.trim()).file_name()?.to_str()?.to_string();
    let mut to = Path::new(to.trim()).file_name()?.to_str()?.to_string();
    if Path::new(&to).extension().is_none() {
        let extension = Path::new(&from).extension()?.to_str()?;
        to.push('.');
        to.push_str(extension);
    }
    (Path::new(&from).extension().is_some()).then_some((from, to))
}

fn stage_source_target(
    transaction: &mut StagedTransaction,
    target: &Target,
    before: &[u8],
    after: Vec<u8>,
) -> Result<(), NwpkgError> {
    match target {
        Target::Loose(path) => stage_loose_target(transaction, path, before, after),
        Target::Archive {
            archive,
            entry,
        } => {
            let archive_bytes = fs::read(archive).map_err(|error| io_error(archive, error))?;
            transaction.stage_archive_entry(
                archive.clone(),
                entry.clone(),
                ExpectedContent::Present(ContentFingerprint::from_bytes(&archive_bytes)),
                ExpectedContent::Present(ContentFingerprint::from_bytes(before)),
                PreviousContent::Present(before.to_vec()),
                Some(after),
            )?;
            Ok(())
        }
    }
}

fn stage_loose_target(
    transaction: &mut StagedTransaction,
    path: &Path,
    before: &[u8],
    after: Vec<u8>,
) -> Result<(), NwpkgError> {
    transaction.stage_loose_write(
        path.to_path_buf(),
        ExpectedContent::Present(ContentFingerprint::from_bytes(before)),
        PreviousContent::Present(before.to_vec()),
        after,
    )?;
    Ok(())
}

fn discover_package_files(
    context: &PackageContext,
    files: &mut Vec<PathBuf>,
) -> Result<(), NwpkgError> {
    if context.archive_path.is_some() {
        return Ok(());
    }
    // Resource packages may intentionally own one loose file.  Do not widen
    // discovery to that file's parent directory in that topology.
    let root = if context.source_root.is_file() {
        context.source_root.clone()
    } else {
        context.loose_source_directory()
    };
    if root.is_file() {
        files.push(root);
        return Ok(());
    }
    collect_files(&root, files)
}

fn collect_files(root: &Path, files: &mut Vec<PathBuf>) -> Result<(), NwpkgError> {
    let entries = fs::read_dir(root).map_err(|error| io_error(root, error))?;
    for entry in entries {
        let entry = entry.map_err(|error| io_error(root, error))?;
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path).map_err(|error| io_error(&path, error))?;
        if metadata.file_type().is_symlink() {
            continue;
        }
        if metadata.is_dir() {
            collect_files(&path, files)?;
        } else if metadata.is_file() {
            files.push(path);
        }
    }
    files.sort_by_key(|path| path.to_string_lossy().to_ascii_lowercase());
    Ok(())
}

fn is_set_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|value| value.to_str())
        .is_some_and(|name| {
            name.to_ascii_lowercase().ends_with(".set")
                || name.to_ascii_lowercase().ends_with(".set.json")
        })
}

fn is_are_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|value| value.to_str())
        .is_some_and(|name| {
            name.to_ascii_lowercase().ends_with(".are")
                || name.to_ascii_lowercase().ends_with(".are.json")
        })
}

fn is_archive_path(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| {
            matches!(
                value.to_ascii_lowercase().as_str(),
                "mod" | "erf" | "hak" | "nwm"
            )
        })
}

fn is_same_loose_source(source: &TilesetSource, path: &Path) -> bool {
    matches!(source, TilesetSource::Loose(selected) if same_path(selected, path))
}

fn is_same_archive_source(source: &TilesetSource, archive: &Path, entry: &str) -> bool {
    matches!(source, TilesetSource::ArchiveEntry { archive: selected_archive, entry: selected_entry }
        if same_path(selected_archive, archive) && selected_entry.eq_ignore_ascii_case(entry))
}

fn target_display(target: &Target) -> String {
    match target {
        Target::Loose(path) => path.to_string_lossy().into_owned(),
        Target::Archive {
            archive,
            entry,
        } => format!("{}!{}", archive.display(), entry),
    }
}

fn same_path(left: &Path, right: &Path) -> bool {
    let left = fs::canonicalize(left).unwrap_or_else(|_| left.to_path_buf());
    let right = fs::canonicalize(right).unwrap_or_else(|_| right.to_path_buf());
    left == right
}

fn ensure_loose_owned(context: &PackageContext, path: &Path) -> Result<(), NwpkgError> {
    if context.archive_path.is_some() {
        return Err(validation_error(
            path,
            "archive package requires an archive SET source",
        ));
    }
    let root = if context.source_root.is_file() {
        context.source_root.clone()
    } else {
        context.loose_source_directory()
    };
    if !same_or_within(path, &root) {
        return Err(validation_error(
            path,
            "SET source is outside the owning package source",
        ));
    }
    if !path.is_file() {
        return Err(validation_error(path, "SET source does not exist"));
    }
    if !is_writable(path) {
        return Err(NwpkgError::at(
            NwpkgErrorKind::Validation,
            path,
            "SET source is protected/read-only",
        ));
    }
    Ok(())
}

fn ensure_archive_owned(context: &PackageContext, archive: &Path) -> Result<(), NwpkgError> {
    if context
        .archive_path
        .as_deref()
        .is_none_or(|owner| !same_path(owner, archive))
    {
        return Err(validation_error(
            archive,
            "archive is not the owning writable package",
        ));
    }
    if !archive.is_file() || !is_writable(archive) {
        return Err(NwpkgError::at(
            NwpkgErrorKind::Validation,
            archive,
            "archive is protected/read-only",
        ));
    }
    Ok(())
}

fn same_or_within(path: &Path, root: &Path) -> bool {
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    path == root || path.starts_with(root)
}

fn is_writable(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|metadata| !metadata.permissions().readonly())
}

fn io_error(path: &Path, error: impl std::fmt::Display) -> NwpkgError {
    NwpkgError::at(
        NwpkgErrorKind::Io,
        path,
        format!("{}: {error}", path.display()),
    )
}

fn validation_error(path: &Path, message: impl Into<String>) -> NwpkgError {
    NwpkgError::at(NwpkgErrorKind::Validation, path, message)
}

fn warning(path: &Path, message: impl Into<String>) -> PackageDiagnostic {
    PackageDiagnostic {
        code:     PackageDiagnosticCode::Validation,
        severity: PackageDiagnosticSeverity::Warning,
        message:  message.into(),
        paths:    vec![path.to_path_buf()],
    }
}

fn error(path: &Path, message: impl Into<String>) -> PackageDiagnostic {
    PackageDiagnostic {
        code:     PackageDiagnosticCode::Validation,
        severity: PackageDiagnosticSeverity::Error,
        message:  message.into(),
        paths:    vec![path.to_path_buf()],
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::tempdir;

    use super::{
        TilesetMigrationOperation, TilesetMigrationRequest, TilesetSource, plan_tileset_migration,
    };
    use crate::{PackageContext, ProjectKind};

    fn context(root: &std::path::Path) -> PackageContext {
        PackageContext::new(root, root, ProjectKind::Utc)
    }

    fn set_source() -> &'static str {
        "[GENERAL]\nName=demo\n\n[TERRAIN \
         TYPES]\nCount=2\n\n[TERRAIN1]\nName=stone\n\n[TERRAIN4]\nName=grass\n\n[CROSSER \
         TYPES]\nCount=1\n\n[CROSSER3]\nName=road\n\n[TILES]\nCount=1\n\n[TILE0]\nModel=old_model\\
         nWalkMesh=old_model\nTopLeft=4\n\n"
    }

    #[test]
    fn plans_native_terrain_reindex_without_blocking() {
        let root = tempdir().expect("temp root");
        let path = root.path().join("demo.set");
        fs::write(&path, set_source()).expect("SET");
        let plan = plan_tileset_migration(
            &context(root.path()),
            &TilesetMigrationRequest {
                source:    TilesetSource::Loose(path),
                operation: TilesetMigrationOperation::ReindexTerrains,
            },
        )
        .expect("plan");
        assert!(plan.is_ready());
        assert_eq!(plan.mapping.get(&1), Some(&0));
        assert_eq!(plan.mapping.get(&4), Some(&1));
        assert_eq!(plan.mutation_count(), 1);
    }

    #[test]
    fn plan_rejects_protected_set_before_staging() {
        let root = tempdir().expect("temp root");
        let path = root.path().join("demo.set");
        fs::write(&path, set_source()).expect("SET");
        let mut permissions = fs::metadata(&path).expect("metadata").permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&path, permissions).expect("read-only");
        let result = plan_tileset_migration(
            &context(root.path()),
            &TilesetMigrationRequest {
                source:    TilesetSource::Loose(path),
                operation: TilesetMigrationOperation::ReindexTerrains,
            },
        );
        assert!(result.is_err());
    }

    #[test]
    fn asset_rename_plan_updates_native_set_and_owned_file() {
        let root = tempdir().expect("temp root");
        let path = root.path().join("demo.set");
        let asset = root.path().join("old_model.mdl");
        fs::write(&path, set_source()).expect("SET");
        fs::write(&asset, b"model").expect("model");
        let plan = plan_tileset_migration(
            &context(root.path()),
            &TilesetMigrationRequest {
                source:    TilesetSource::Loose(path),
                operation: TilesetMigrationOperation::RenameAsset {
                    from: "old_model.mdl".to_string(),
                    to:   "new_model.mdl".to_string(),
                },
            },
        )
        .expect("plan");
        assert!(plan.is_ready());
        assert!(plan.mutation_count() >= 3); // SET plus delete/create of asset.
        assert!(plan.impacts.iter().any(|impact| impact.kind == "asset"));
    }

    #[test]
    fn no_op_reindex_has_no_staged_mutations() {
        let root = tempdir().expect("temp root");
        let path = root.path().join("demo.set");
        let source = set_source()
            .replace("TERRAIN1", "TERRAIN0")
            .replace("TERRAIN4", "TERRAIN1");
        fs::write(&path, source).expect("SET");
        let plan = plan_tileset_migration(
            &context(root.path()),
            &TilesetMigrationRequest {
                source:    TilesetSource::Loose(path),
                operation: TilesetMigrationOperation::ReindexTerrains,
            },
        )
        .expect("plan");
        assert!(plan.is_ready());
        assert_eq!(plan.mutation_count(), 0);
    }
}
