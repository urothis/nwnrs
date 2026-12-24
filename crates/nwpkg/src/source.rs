//! Discovers package resources and pairs ARE, GIT and GIC files. Use the
//! returned records for package kind and ownership. A filename alone cannot
//! establish either.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    hash::{Hash, Hasher},
    io::Cursor,
    path::{Path, PathBuf},
};

use nwscript::utils::CancellationToken;
use nwtypes::{
    encoding::NwnTextContext,
    gff::{gff_root_from_json_bytes, parse_module_info_root, read_gff_root},
};
use serde::{Deserialize, Serialize};

use crate::{
    AreaBundle, AreaCompanionKind, NwpkgError, NwpkgErrorKind, PackageContext, PackageDiagnostic,
    PackageDiagnosticCode, PackageDiagnosticSeverity, ProjectKind, ProjectLayout, ResourceEncoding,
    ResourceIdentity, SessionFingerprint, discover_area_bundles, is_project_control_file,
    read_project_manifest,
};

/// A semantic source section. These names describe resource families, not UI
/// labels; consumers may choose their own localized presentation strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
pub enum PackageSourceCategory {
    /// Module metadata and archive declarations.
    Module,
    /// Player-character records.
    Characters,
    /// Journal, faction, and palette records.
    Journals,
    /// Conversation records.
    Dialogs,
    /// Script source and bytecode.
    Scripts,
    /// GUI/JUI resources.
    Ui,
    /// Blueprint records.
    Blueprints,
    /// Plot manager and plot template records.
    Plots,
    /// Textual SET tileset definitions.
    Tilesets,
    /// Resources not assigned to a more specific section.
    Other,
    /// Legacy alias for script/code consumers.
    Code,
}

impl PackageSourceCategory {
    /// Returns the stable wire spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Module => "module",
            Self::Characters => "characters",
            Self::Journals => "journals",
            Self::Dialogs => "dialogs",
            Self::Scripts => "scripts",
            Self::Ui => "ui",
            Self::Blueprints => "blueprints",
            Self::Plots => "plots",
            Self::Tilesets => "tilesets",
            Self::Other => "other",
            Self::Code => "code",
        }
    }
}

/// Classifies a resource extension into the package's semantic navigation
/// category. This is the shared native policy used for both loose source
/// discovery and archive dashboards.
#[must_use]
pub fn source_category_for_extension(extension: &str) -> PackageSourceCategory {
    match extension
        .trim_start_matches('.')
        .to_ascii_lowercase()
        .as_str()
    {
        "ifo" | "mod" => PackageSourceCategory::Module,
        "are" | "git" | "gic" => PackageSourceCategory::Module,
        "bic" => PackageSourceCategory::Characters,
        "jrl" | "fac" | "itp" => PackageSourceCategory::Journals,
        "dlg" => PackageSourceCategory::Dialogs,
        "nss" | "ncs" | "lua" | "ndb" => PackageSourceCategory::Scripts,
        "gui" | "jui" => PackageSourceCategory::Ui,
        "utc" | "utd" | "ute" | "uti" | "utm" | "utp" | "uts" | "utt" | "utw" | "utg" => {
            PackageSourceCategory::Blueprints
        }
        "ptm" | "ptt" => PackageSourceCategory::Plots,
        "set" => PackageSourceCategory::Tilesets,
        _ => PackageSourceCategory::Other,
    }
}

/// Source file with a native compound identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageSourceFile {
    /// Absolute physical path.
    pub path:               PathBuf,
    /// Path relative to the inspected source root.
    pub relative_path:      String,
    /// Canonical resource extension, or the physical extension for an
    /// unregistered source file.
    pub kind:               String,
    /// Source encoding selected by the native compound suffix parser.
    pub encoding:           ResourceEncoding,
    /// Authored ResRef when the filename has a valid NWN identity.
    pub res_ref:            Option<String>,
    /// Canonical compound extension (`utc` or `utc.json`) when recognized.
    pub compound_extension: Option<String>,
}

/// A structured source-inspection diagnostic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageSourceDiagnostic {
    /// Stable diagnostic code.
    pub code:      String,
    /// Diagnostic severity.
    pub severity:  String,
    /// Human-readable message.
    pub message:   String,
    /// Primary physical path, when one exists.
    pub path:      Option<PathBuf>,
    /// Related area bundle, when applicable.
    pub bundle_id: Option<String>,
    /// Related authored ResRef, when applicable.
    pub resref:    Option<String>,
}

/// Native package capability policy used by source editors.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageSourceCapabilities {
    /// Original manifest project kind.
    pub effective_kind:         String,
    /// Native source/archive layout.
    pub layout:                 String,
    /// Physical source shape (`directory` or `file`).
    pub source_layout:          String,
    /// Whether module metadata is required.
    pub module_metadata_policy: String,
    /// Source of area registration metadata.
    pub area_registration:      String,
    /// Whether area creation is supported by this package topology.
    pub can_create_areas:       bool,
}

/// Explicit module-area registration state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PackageAreaRegistrationState {
    /// Area is declared once or more in the module IFO.
    Declared,
    /// A physical area exists but is not declared by the module IFO.
    Undeclared,
    /// Module metadata is absent, malformed, or ambiguous.
    Unknown,
    /// Package topology does not use module registration.
    NotApplicable,
}

impl PackageAreaRegistrationState {
    /// Stable wire spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Declared => "declared",
            Self::Undeclared => "undeclared",
            Self::Unknown => "unknown",
            Self::NotApplicable => "notApplicable",
        }
    }

    /// Compatibility boolean for older clients.
    #[must_use]
    pub const fn is_declared(self) -> bool {
        matches!(self, Self::Declared)
    }
}

/// Native status of a paired ARE/GIT/GIC group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PackageAreaCompanionStatus {
    /// All required area resources are present exactly once.
    Complete,
    /// ARE and GIT are present but optional GIC is absent.
    CompleteWithoutGic,
    /// ARE exists while GIT is absent.
    Partial,
    /// GIT/GIC exist without ARE.
    Orphan,
    /// No physical companion exists; only a module declaration exists.
    Missing,
    /// At least one companion has multiple candidates.
    Conflict,
}

impl PackageAreaCompanionStatus {
    /// Stable wire spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Complete => "complete",
            // The optional GIC does not make an ARE/GIT bundle incomplete in
            // the legacy sidebar contract; preserve that stable spelling.
            Self::CompleteWithoutGic => "complete",
            Self::Partial => "partial",
            Self::Orphan => "orphan",
            Self::Missing => "missing",
            Self::Conflict => "conflict",
        }
    }
}

/// Area bundle projected for package navigation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageSourceArea {
    /// Identifies a resource by source directory and case-insensitive ResRef.
    pub stable_id:          String,
    /// Physical directory containing the candidates.
    pub directory:          PathBuf,
    /// Authored ResRef spelling.
    pub resref:             String,
    /// Explicit module registration state.
    pub registration_state: PackageAreaRegistrationState,
    /// Every candidate, retaining binary/JSON ambiguity.
    pub candidates:         Vec<PackageSourceFile>,
    /// Missing companion names (`ARE`, `GIT`, `GIC`).
    pub missing:            Vec<String>,
    /// Conflicting companion names.
    pub conflicts:          Vec<String>,
    /// Number of candidates per companion kind.
    pub are_count:          u32,
    /// Number of GIT candidates.
    pub git_count:          u32,
    /// Number of GIC candidates.
    pub gic_count:          u32,
    /// Known object count when no GIT exists. Existing GIT objects are lazy and
    /// are queried through [`query_area_objects`].
    pub object_count:       Option<u32>,
    /// Native companion status.
    pub companion_status:   PackageAreaCompanionStatus,
    /// Area-local diagnostics.
    pub diagnostics:        Vec<PackageSourceDiagnostic>,
}

/// Complete package-source discovery result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageSourceInspection {
    /// Canonical physical source path (file or directory).
    pub source_path:            PathBuf,
    /// Native package capability policy.
    pub capabilities:           PackageSourceCapabilities,
    /// Stable source identity for cache/session ownership.
    pub source_bundle_id:       String,
    /// Native package topology.
    pub package_kind:           String,
    /// Native source/archive layout.
    pub layout:                 String,
    /// Native default creation encoding.
    pub default_encoding:       ResourceEncoding,
    /// Unambiguous module IFO encoding, if applicable.
    pub module_encoding:        Option<ResourceEncoding>,
    /// Every module IFO candidate path.
    pub module_candidate_paths: Vec<PathBuf>,
    /// Every module-area ResRef when module metadata is valid.
    pub module_area_resrefs:    Option<Vec<String>>,
    /// Stable package/session fingerprint.
    pub fingerprint:            String,
    /// Composite area bundles.
    pub areas:                  Vec<PackageSourceArea>,
    /// Module IFO source candidates.
    pub module_candidates:      Vec<PackageSourceFile>,
    /// Categorized semantic resources.
    pub module:                 Vec<PackageSourceFile>,
    /// Categorized semantic resources.
    pub characters:             Vec<PackageSourceFile>,
    /// Categorized semantic resources.
    pub journals:               Vec<PackageSourceFile>,
    /// Categorized semantic resources.
    pub dialogs:                Vec<PackageSourceFile>,
    /// Categorized semantic resources.
    pub scripts:                Vec<PackageSourceFile>,
    /// Categorized semantic resources.
    pub ui:                     Vec<PackageSourceFile>,
    /// Categorized semantic resources.
    pub blueprints:             Vec<PackageSourceFile>,
    /// Categorized plot manager/template resources.
    pub plots:                  Vec<PackageSourceFile>,
    /// Categorized SET tileset definitions.
    pub tilesets:               Vec<PackageSourceFile>,
    /// Categorized semantic resources.
    pub other:                  Vec<PackageSourceFile>,
    /// Legacy code alias containing the script/code subset.
    pub code:                   Vec<PackageSourceFile>,
    /// Traversal warnings that are not source-identity diagnostics.
    pub warnings:               Vec<String>,
    /// Structured inspection diagnostics.
    pub diagnostics:            Vec<PackageSourceDiagnostic>,
}

/// Lazy input for area object inspection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageSourceAreaObjectQuery {
    /// Stable area bundle identity.
    pub bundle_id:      String,
    /// The one selected GIT source, if available.
    pub git_source:     Option<PackageSourceFile>,
    /// All GIT candidates, retained so callers can report an explicit
    /// ambiguity without selecting one.
    pub git_candidates: Vec<PackageSourceFile>,
    /// Diagnostics preventing or qualifying object inspection.
    pub diagnostics:    Vec<PackageSourceDiagnostic>,
}

/// Inspect a package manifest and return native source topology.
pub fn inspect_package_source(
    manifest_path: impl AsRef<Path>,
    cancellation: &CancellationToken,
) -> Result<PackageSourceInspection, NwpkgError> {
    let manifest_path = manifest_path.as_ref();
    check_cancelled(cancellation)?;
    let root = manifest_path.parent().ok_or_else(|| {
        NwpkgError::at(
            NwpkgErrorKind::Validation,
            manifest_path,
            "package manifest has no parent directory",
        )
    })?;
    let manifest = read_project_manifest(manifest_path)?.ok_or_else(|| {
        NwpkgError::at(
            NwpkgErrorKind::Validation,
            manifest_path,
            format!("{} is not an nwnrs package", manifest_path.display()),
        )
    })?;
    let context = PackageContext::from_manifest(root, &manifest)?;
    let layout = manifest.project.kind.layout();
    let source_path = canonicalize_source(&context, layout)?;
    let source_is_file = matches!(layout, ProjectLayout::Resource);
    let source_root = if source_is_file {
        source_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| source_path.clone())
    } else {
        source_path.clone()
    };
    let (paths, warnings) = collect_source_files(&source_path, layout, cancellation)?;
    check_cancelled(cancellation)?;

    let area_discovery = if source_is_file {
        crate::AreaDiscovery {
            bundles:     Vec::new(),
            diagnostics: Vec::new(),
        }
    } else {
        discover_area_bundles(&source_path)?
    };
    let area_candidate_paths = area_discovery
        .bundles
        .iter()
        .flat_map(|bundle| bundle.companions.values())
        .flat_map(|candidates| candidates.iter())
        .map(|candidate| candidate.path.clone())
        .collect::<BTreeSet<_>>();

    let mut module = Vec::new();
    let mut characters = Vec::new();
    let mut journals = Vec::new();
    let mut dialogs = Vec::new();
    let mut scripts = Vec::new();
    let mut ui = Vec::new();
    let mut blueprints = Vec::new();
    let mut plots = Vec::new();
    let mut tilesets = Vec::new();
    let mut other = Vec::new();
    let mut code = Vec::new();
    let mut diagnostics = Vec::new();
    for path in paths {
        check_cancelled(cancellation)?;
        if area_candidate_paths.contains(&path) || is_project_control_file(&path) {
            continue;
        }
        let file = package_source_file(&source_root, &path);
        let extension = file.kind.to_ascii_lowercase();
        let invalid_identity = file.res_ref.is_none()
            && matches!(
                extension.as_str(),
                "are"
                    | "bic"
                    | "utc"
                    | "utd"
                    | "ute"
                    | "uti"
                    | "utm"
                    | "utp"
                    | "uts"
                    | "utt"
                    | "utw"
                    | "git"
                    | "gic"
                    | "ifo"
                    | "jrl"
                    | "jui"
                    | "dlg"
                    | "fac"
                    | "gff"
                    | "itp"
                    | "gui"
                    | "ptm"
                    | "ptt"
            );
        if invalid_identity {
            diagnostics.push(source_diagnostic(
                "source-invalid-resource-name",
                "warning",
                format!(
                    "resource filename {} has no valid NWN identity",
                    path.display()
                ),
                Some(path.clone()),
                None,
                None,
            ));
        }
        let category = source_category_for_extension(&extension);
        if matches!(category, PackageSourceCategory::Scripts)
            && !(extension == "nss"
                && path
                    .file_name()
                    .and_then(|value| value.to_str())
                    .is_some_and(|name| name.eq_ignore_ascii_case("nwscript.nss")))
        {
            code.push(file.clone());
        }
        match category {
            PackageSourceCategory::Module => module.push(file),
            PackageSourceCategory::Characters => characters.push(file),
            PackageSourceCategory::Journals => journals.push(file),
            PackageSourceCategory::Dialogs => dialogs.push(file),
            PackageSourceCategory::Scripts => {
                if !(extension == "nss"
                    && path
                        .file_name()
                        .and_then(|value| value.to_str())
                        .is_some_and(|name| name.eq_ignore_ascii_case("nwscript.nss")))
                {
                    scripts.push(file);
                }
            }
            PackageSourceCategory::Ui => ui.push(file),
            PackageSourceCategory::Blueprints => blueprints.push(file),
            PackageSourceCategory::Plots => plots.push(file),
            PackageSourceCategory::Tilesets => tilesets.push(file),
            PackageSourceCategory::Other | PackageSourceCategory::Code => other.push(file),
        }
    }

    let module_ifos = context.module_candidates.clone();
    let module_candidates = module_ifos
        .iter()
        .map(|path| package_source_file(&source_root, path))
        .collect::<Vec<_>>();
    let module_area_resrefs = module_area_resrefs(
        &context,
        &module_ifos,
        &manifest,
        cancellation,
        &mut diagnostics,
    )?;
    let registration_order = module_area_resrefs
        .iter()
        .flatten()
        .enumerate()
        .map(|(index, resref)| (resref.to_ascii_lowercase(), index))
        .collect::<BTreeMap<_, _>>();
    let registration_counts = module_area_resrefs.iter().flatten().fold(
        BTreeMap::<String, usize>::new(),
        |mut counts, resref| {
            *counts.entry(resref.to_ascii_lowercase()).or_default() += 1;
            counts
        },
    );
    if package_kind_has_module_metadata(&context)
        && let Some(resrefs) = &module_area_resrefs
    {
        for resref in resrefs {
            if registration_counts
                .get(&resref.to_ascii_lowercase())
                .copied()
                .unwrap_or_default()
                > 1
            {
                diagnostics.push(source_diagnostic(
                    "module-area-duplicate",
                    "warning",
                    format!("module IFO declares area {resref} more than once"),
                    None,
                    None,
                    Some(resref.clone()),
                ));
            }
        }
    }

    let mut areas = area_discovery
        .bundles
        .into_iter()
        .map(|bundle| {
            let key = bundle.res_ref.to_ascii_lowercase();
            let state = if !package_kind_has_module_metadata(&context) {
                PackageAreaRegistrationState::NotApplicable
            } else if module_area_resrefs.is_none() {
                PackageAreaRegistrationState::Unknown
            } else if registration_counts.contains_key(&key) {
                PackageAreaRegistrationState::Declared
            } else {
                PackageAreaRegistrationState::Undeclared
            };
            package_source_area(bundle, &source_root, state)
        })
        .collect::<Vec<_>>();
    if let Some(resrefs) = &module_area_resrefs {
        let existing = areas
            .iter()
            .filter(|area| area.registration_state.is_declared())
            .map(|area| area.resref.to_ascii_lowercase())
            .collect::<BTreeSet<_>>();
        for resref in resrefs {
            if existing.contains(&resref.to_ascii_lowercase()) {
                continue;
            }
            let bundle = AreaBundle {
                stable_id:        format!(
                    "area:{}::{}",
                    normalized_path(&source_path.join("areas")),
                    resref.to_ascii_lowercase()
                ),
                source_directory: source_path.join("areas"),
                res_ref:          resref.clone(),
                companions:       BTreeMap::new(),
                diagnostics:      Vec::new(),
            };
            areas.push(package_source_area(
                bundle,
                &source_root,
                PackageAreaRegistrationState::Declared,
            ));
        }
    }
    for area in &areas {
        diagnostics.extend(area.diagnostics.clone());
    }
    // Discovery-wide diagnostics are useful to package consumers even when a
    // caller chooses not to display the individual area rows.
    for diagnostic in &area_discovery.diagnostics {
        let mapped = map_package_diagnostic(diagnostic, None, None);
        if !diagnostics.contains(&mapped) {
            diagnostics.push(mapped);
        }
    }

    sort_source_files(&mut module);
    sort_source_files(&mut characters);
    sort_source_files(&mut journals);
    sort_source_files(&mut dialogs);
    sort_source_files(&mut scripts);
    sort_source_files(&mut ui);
    sort_source_files(&mut blueprints);
    sort_source_files(&mut plots);
    sort_source_files(&mut tilesets);
    sort_source_files(&mut other);
    sort_source_files(&mut code);
    let source_bundle_id = format!(
        "source:{}::{}",
        normalized_path(&context.project_root),
        normalized_path(&context.source_root)
    );
    let package_fingerprint = context.fingerprint()?;
    let fingerprint =
        SessionFingerprint::from_source_fingerprints(package_fingerprint, &BTreeMap::new())
            .cache_key();
    areas.sort_by(|left, right| {
        let left_key = left.resref.to_ascii_lowercase();
        let right_key = right.resref.to_ascii_lowercase();
        match (
            registration_order.get(&left_key),
            registration_order.get(&right_key),
        ) {
            (Some(left), Some(right)) => left.cmp(right),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => normalized_path(&left.directory)
                .cmp(&normalized_path(&right.directory))
                .then_with(|| left_key.cmp(&right_key)),
        }
    });
    let capabilities = package_source_capabilities(&context);
    Ok(PackageSourceInspection {
        source_path,
        capabilities,
        source_bundle_id,
        package_kind: context.package_kind.as_str().to_string(),
        layout: project_layout_name(layout).to_string(),
        default_encoding: context.default_encoding,
        module_encoding: context.module_encoding,
        module_candidate_paths: module_ifos,
        module_area_resrefs,
        fingerprint,
        areas,
        module_candidates,
        module,
        characters,
        journals,
        dialogs,
        scripts,
        ui,
        blueprints,
        plots,
        tilesets,
        other,
        code,
        warnings,
        diagnostics,
    })
}

/// Collect all regular files below a package source directory in stable native
/// order. This is separate from semantic inspection so resource loaders can use
/// the same cycle-safe traversal without re-creating path walking in an editor
/// adapter.
pub fn collect_source_paths(
    root: impl AsRef<Path>,
    cancellation: &CancellationToken,
) -> Result<Vec<PathBuf>, NwpkgError> {
    let root = root.as_ref();
    if !root.is_dir() {
        return Err(NwpkgError::at(
            NwpkgErrorKind::Validation,
            root,
            "source path is not a directory",
        ));
    }
    let mut visited = BTreeSet::new();
    let mut paths = Vec::new();
    let mut _warnings = Vec::new();
    collect_source_files_recursive(root, &mut visited, &mut paths, &mut _warnings, cancellation)?;
    paths.sort_by(|left, right| {
        normalized_path(left)
            .cmp(&normalized_path(right))
            .then_with(|| left.cmp(right))
    });
    Ok(paths)
}

/// Return the native lazy GIT source for one area bundle.
pub fn query_area_objects(
    manifest_path: impl AsRef<Path>,
    bundle_id: &str,
    cancellation: &CancellationToken,
) -> Result<PackageSourceAreaObjectQuery, NwpkgError> {
    let inspection = inspect_package_source(manifest_path, cancellation)?;
    let area = inspection
        .areas
        .into_iter()
        .find(|area| {
            stable_view_area_id(&area.stable_id) == bundle_id || area.stable_id == bundle_id
        })
        .ok_or_else(|| {
            NwpkgError::new(
                NwpkgErrorKind::NotFound,
                format!("area bundle {bundle_id} was not found in package source"),
            )
        })?;
    let git_files = area
        .candidates
        .iter()
        .filter(|file| file.kind.eq_ignore_ascii_case("git"))
        .cloned()
        .collect::<Vec<_>>();
    let mut diagnostics = area.diagnostics;
    let git_source = match git_files.as_slice() {
        [] => None,
        [file] => Some(file.clone()),
        candidates => {
            diagnostics.push(source_diagnostic(
                "area-git-ambiguous",
                "error",
                format!(
                    "area {} has {} GIT candidates; choose one explicitly",
                    area.resref,
                    candidates.len()
                ),
                None,
                Some(stable_view_area_id(&area.stable_id)),
                Some(area.resref),
            ));
            None
        }
    };
    Ok(PackageSourceAreaObjectQuery {
        bundle_id: stable_view_area_id(&area.stable_id),
        git_source,
        git_candidates: git_files,
        diagnostics,
    })
}

fn canonicalize_source(
    context: &PackageContext,
    layout: ProjectLayout,
) -> Result<PathBuf, NwpkgError> {
    let source = &context.source_root;
    fs::canonicalize(source)
        .map_err(|error| {
            NwpkgError::at(
                NwpkgErrorKind::Io,
                source,
                format!("failed to resolve {}: {error}", source.display()),
            )
        })
        .and_then(|path| {
            let expected_file = matches!(layout, ProjectLayout::Resource);
            let is_file = path.is_file();
            if expected_file != is_file {
                return Err(NwpkgError::at(
                    NwpkgErrorKind::Validation,
                    &path,
                    format!(
                        "{} package source must be a {}",
                        context.project_kind,
                        if expected_file { "file" } else { "directory" }
                    ),
                ));
            }
            Ok(path)
        })
}

fn collect_source_files(
    source: &Path,
    layout: ProjectLayout,
    cancellation: &CancellationToken,
) -> Result<(Vec<PathBuf>, Vec<String>), NwpkgError> {
    if matches!(layout, ProjectLayout::Resource) {
        return Ok((vec![source.to_path_buf()], Vec::new()));
    }
    let mut visited = BTreeSet::new();
    let mut paths = Vec::new();
    let mut warnings = Vec::new();
    collect_source_files_recursive(
        source,
        &mut visited,
        &mut paths,
        &mut warnings,
        cancellation,
    )?;
    paths.sort_by(|left, right| {
        normalized_path(left)
            .cmp(&normalized_path(right))
            .then_with(|| left.cmp(right))
    });
    Ok((paths, warnings))
}

fn collect_source_files_recursive(
    directory: &Path,
    visited: &mut BTreeSet<PathBuf>,
    paths: &mut Vec<PathBuf>,
    warnings: &mut Vec<String>,
    cancellation: &CancellationToken,
) -> Result<(), NwpkgError> {
    check_cancelled(cancellation)?;
    let canonical = fs::canonicalize(directory).map_err(|error| {
        NwpkgError::at(
            NwpkgErrorKind::Io,
            directory,
            format!("failed to resolve {}: {error}", directory.display()),
        )
    })?;
    if !visited.insert(canonical) {
        return Ok(());
    }
    let mut entries = Vec::new();
    for entry in fs::read_dir(directory).map_err(|error| {
        NwpkgError::at(
            NwpkgErrorKind::Io,
            directory,
            format!("failed to read {}: {error}", directory.display()),
        )
    })? {
        check_cancelled(cancellation)?;
        match entry {
            Ok(entry) => entries.push(entry),
            Err(error) => warnings.push(format!(
                "failed to read an entry in {}: {error}",
                directory.display()
            )),
        }
    }
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        check_cancelled(cancellation)?;
        let path = entry.path();
        let metadata = match fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) => {
                warnings.push(format!("failed to inspect {}: {error}", path.display()));
                continue;
            }
        };
        if metadata.is_dir() {
            if path
                .file_name()
                .and_then(|value| value.to_str())
                .is_some_and(|name| name == ".git" || name == ".svn")
            {
                continue;
            }
            collect_source_files_recursive(&path, visited, paths, warnings, cancellation)?;
        } else if metadata.is_file() {
            paths.push(path);
        }
    }
    Ok(())
}

fn package_source_file(source_root: &Path, path: &Path) -> PackageSourceFile {
    let identity = ResourceIdentity::from_path(path).ok();
    let (kind, encoding, compound_extension) = if let Some(identity) = &identity {
        (
            identity.kind.extension().to_string(),
            identity.encoding,
            Some(identity.compound_extension()),
        )
    } else {
        let name = path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or_default();
        let (name, encoding) = name
            .rsplit_once('.')
            .filter(|(_, ext)| ext.eq_ignore_ascii_case("json"))
            .map_or((name, ResourceEncoding::Binary), |(stem, _)| {
                (stem, ResourceEncoding::Json)
            });
        (
            Path::new(name)
                .extension()
                .and_then(|extension| extension.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase(),
            encoding,
            None,
        )
    };
    PackageSourceFile {
        path: path.to_path_buf(),
        relative_path: source_relative_path(source_root, path),
        kind,
        encoding,
        res_ref: identity.as_ref().map(|identity| identity.res_ref.clone()),
        compound_extension,
    }
}

fn package_source_area(
    bundle: AreaBundle,
    source_root: &Path,
    registration_state: PackageAreaRegistrationState,
) -> PackageSourceArea {
    let stable_id = stable_view_area_id(&bundle.stable_id);
    let mut candidates = bundle
        .companions
        .values()
        .flat_map(|items| items.iter())
        .map(|candidate| package_source_file(source_root, &candidate.path))
        .collect::<Vec<_>>();
    candidates.sort_by(|left, right| {
        area_component_order(&left.kind)
            .cmp(&area_component_order(&right.kind))
            .then_with(|| source_file_order(left, right))
    });
    let are_count = count_kind(&candidates, "are");
    let git_count = count_kind(&candidates, "git");
    let gic_count = count_kind(&candidates, "gic");
    let missing = ["are", "git", "gic"]
        .into_iter()
        .filter(|kind| count_kind(&candidates, kind) == 0)
        .map(str::to_ascii_uppercase)
        .collect::<Vec<_>>();
    let conflicts = ["are", "git", "gic"]
        .into_iter()
        .filter(|kind| count_kind(&candidates, kind) > 1)
        .map(str::to_ascii_uppercase)
        .collect::<Vec<_>>();
    let mut diagnostics = bundle
        .diagnostics
        .iter()
        .map(|diagnostic| {
            map_package_diagnostic(diagnostic, Some(&stable_id), Some(&bundle.res_ref))
        })
        .collect::<Vec<_>>();
    if are_count == 0
        && !diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "area-are-missing")
    {
        diagnostics.push(source_diagnostic(
            "area-are-missing",
            if matches!(registration_state, PackageAreaRegistrationState::Declared) {
                "warning"
            } else {
                "info"
            },
            format!("area {} has no ARE companion", bundle.res_ref),
            None,
            Some(stable_id.clone()),
            Some(bundle.res_ref.clone()),
        ));
    }
    if git_count == 0
        && !diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "area-git-missing")
    {
        diagnostics.push(source_diagnostic(
            "area-git-missing",
            if are_count > 0 { "info" } else { "warning" },
            format!(
                "area {} has no GIT companion; object groups are unavailable until one is created",
                bundle.res_ref
            ),
            None,
            Some(stable_id.clone()),
            Some(bundle.res_ref.clone()),
        ));
    }
    if matches!(registration_state, PackageAreaRegistrationState::Undeclared) {
        diagnostics.push(source_diagnostic(
            "area-unregistered",
            "info",
            format!("area {} is not declared by the module IFO", bundle.res_ref),
            None,
            Some(stable_id.clone()),
            Some(bundle.res_ref.clone()),
        ));
    }
    let companion_status = if !conflicts.is_empty() {
        PackageAreaCompanionStatus::Conflict
    } else if are_count == 0 && git_count == 0 && gic_count == 0 {
        PackageAreaCompanionStatus::Missing
    } else if are_count == 0 {
        PackageAreaCompanionStatus::Orphan
    } else if git_count == 0 {
        PackageAreaCompanionStatus::Partial
    } else if gic_count == 0 {
        PackageAreaCompanionStatus::CompleteWithoutGic
    } else {
        PackageAreaCompanionStatus::Complete
    };
    PackageSourceArea {
        stable_id,
        directory: bundle.source_directory,
        resref: bundle.res_ref,
        registration_state,
        candidates,
        missing,
        conflicts,
        are_count,
        git_count,
        gic_count,
        object_count: (git_count == 0).then_some(0),
        companion_status,
        diagnostics,
    }
}

fn module_area_resrefs(
    context: &PackageContext,
    candidates: &[PathBuf],
    manifest: &crate::ProjectManifest,
    cancellation: &CancellationToken,
    diagnostics: &mut Vec<PackageSourceDiagnostic>,
) -> Result<Option<Vec<String>>, NwpkgError> {
    if !package_kind_has_module_metadata(context) {
        return Ok(Some(Vec::new()));
    }
    match candidates {
        [] => {
            diagnostics.push(source_diagnostic(
                "module-ifo-missing",
                "info",
                "module.ifo or module.ifo.json was not found",
                None,
                None,
                None,
            ));
            Ok(None)
        }
        [path] => match read_module_area_resrefs(
            path,
            NwnTextContext::for_language_id(manifest.project.language.id()),
            cancellation,
        ) {
            Ok(resrefs) => Ok(Some(resrefs)),
            Err(error) => {
                diagnostics.push(source_diagnostic(
                    "module-ifo-invalid",
                    "error",
                    error,
                    Some(path.clone()),
                    None,
                    None,
                ));
                Ok(None)
            }
        },
        paths => {
            diagnostics.push(source_diagnostic(
                "module-ifo-ambiguous",
                "error",
                format!(
                    "multiple module IFO candidates found; choose one explicitly: {}",
                    paths
                        .iter()
                        .map(|path| path.display().to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                None,
                None,
                None,
            ));
            Ok(None)
        }
    }
}

fn read_module_area_resrefs(
    path: &Path,
    text_context: NwnTextContext,
    cancellation: &CancellationToken,
) -> Result<Vec<String>, String> {
    check_cancelled(cancellation).map_err(|error| error.to_string())?;
    let bytes =
        fs::read(path).map_err(|error| format!("failed to read {}: {error}", path.display()))?;
    check_cancelled(cancellation).map_err(|error| error.to_string())?;
    let is_json = path
        .file_name()
        .and_then(|value| value.to_str())
        .is_some_and(|name| name.to_ascii_lowercase().ends_with(".json"));
    let root = if is_json {
        gff_root_from_json_bytes(bytes)
    } else {
        read_gff_root(&mut Cursor::new(bytes), text_context)
    }
    .map_err(|error| format!("failed to parse {}: {error}", path.display()))?;
    parse_module_info_root(&root)
        .map(|info| info.areas)
        .map_err(|error| format!("failed to inspect {}: {error}", path.display()))
}

fn package_source_capabilities(context: &PackageContext) -> PackageSourceCapabilities {
    let layout = context.project_kind.layout();
    let module_metadata = package_kind_has_module_metadata(context);
    PackageSourceCapabilities {
        effective_kind:         context.project_kind.to_string(),
        layout:                 project_layout_name(layout).to_string(),
        source_layout:          if matches!(layout, ProjectLayout::Resource) {
            "file".to_string()
        } else {
            "directory".to_string()
        },
        module_metadata_policy: if module_metadata {
            "required".to_string()
        } else {
            "notApplicable".to_string()
        },
        area_registration:      if module_metadata {
            "moduleIfo".to_string()
        } else {
            "notApplicable".to_string()
        },
        can_create_areas:       module_metadata,
    }
}

fn package_kind_has_module_metadata(context: &PackageContext) -> bool {
    matches!(context.project_kind, ProjectKind::Mod | ProjectKind::Nwm)
}

fn project_layout_name(layout: ProjectLayout) -> &'static str {
    match layout {
        ProjectLayout::Include => "include",
        ProjectLayout::Resource => "resource",
        ProjectLayout::Erf => "erf",
        ProjectLayout::Key => "key",
    }
}

fn source_diagnostic(
    code: impl Into<String>,
    severity: impl Into<String>,
    message: impl Into<String>,
    path: Option<PathBuf>,
    bundle_id: Option<String>,
    resref: Option<String>,
) -> PackageSourceDiagnostic {
    PackageSourceDiagnostic {
        code: code.into(),
        severity: severity.into(),
        message: message.into(),
        path,
        bundle_id,
        resref,
    }
}

fn map_package_diagnostic(
    diagnostic: &PackageDiagnostic,
    bundle_id: Option<&str>,
    resref: Option<&str>,
) -> PackageSourceDiagnostic {
    let (code, default_severity) = match diagnostic.code {
        PackageDiagnosticCode::MissingArea
        | PackageDiagnosticCode::MissingCompanion(AreaCompanionKind::Are) => {
            ("area-are-missing", "info")
        }
        PackageDiagnosticCode::MissingCompanion(AreaCompanionKind::Git) => {
            ("area-git-missing", "info")
        }
        PackageDiagnosticCode::MissingCompanion(AreaCompanionKind::Gic) => {
            ("area-gic-missing", "info")
        }
        PackageDiagnosticCode::AmbiguousCompanion(_) => ("area-companion-ambiguous", "error"),
        PackageDiagnosticCode::CrossDirectoryMatch => ("area-cross-directory-collision", "warning"),
        PackageDiagnosticCode::InvalidResourceName => ("area-invalid-resource-name", "error"),
        PackageDiagnosticCode::UnsupportedResourceExtension => {
            ("area-unsupported-resource-extension", "warning")
        }
        PackageDiagnosticCode::CreationCollision => ("area-creation-collision", "error"),
        PackageDiagnosticCode::ReadOnlyResource => ("area-read-only", "error"),
        PackageDiagnosticCode::Validation => ("area-validation", "warning"),
    };
    let severity = match diagnostic.severity {
        PackageDiagnosticSeverity::Info => "info",
        PackageDiagnosticSeverity::Warning => "warning",
        PackageDiagnosticSeverity::Error => "error",
    };
    source_diagnostic(
        code,
        if severity == "info" && default_severity != "info" {
            default_severity
        } else {
            severity
        },
        diagnostic.message.clone(),
        diagnostic.paths.first().cloned(),
        bundle_id.map(str::to_string),
        resref.map(str::to_string),
    )
}

fn source_relative_path(source_root: &Path, path: &Path) -> String {
    path.strip_prefix(source_root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn normalized_path(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase()
}

fn stable_view_area_id(stable_id: &str) -> String {
    // Preserve the long-standing adapter-facing `area-<hash>` shape while
    // keeping the package identity opaque and deterministic.  The package
    // layer's readable `area:<directory>::<resref>` identity remains accepted
    // by query_area_objects for callers that persisted the native value.
    if stable_id.starts_with("area-") {
        return stable_id.to_string();
    }
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    stable_id.hash(&mut hasher);
    format!("area-{hash:016x}", hash = hasher.finish())
}

fn area_component_order(kind: &str) -> usize {
    match kind {
        "are" => 0,
        "git" => 1,
        "gic" => 2,
        _ => 3,
    }
}

fn count_kind(files: &[PackageSourceFile], kind: &str) -> u32 {
    u32::try_from(
        files
            .iter()
            .filter(|file| file.kind.eq_ignore_ascii_case(kind))
            .count(),
    )
    .unwrap_or(u32::MAX)
}

fn source_file_order(left: &PackageSourceFile, right: &PackageSourceFile) -> std::cmp::Ordering {
    left.relative_path
        .to_ascii_lowercase()
        .cmp(&right.relative_path.to_ascii_lowercase())
        .then(left.relative_path.cmp(&right.relative_path))
}

fn sort_source_files(files: &mut [PackageSourceFile]) {
    files.sort_by(source_file_order);
}

fn check_cancelled(cancellation: &CancellationToken) -> Result<(), NwpkgError> {
    cancellation
        .check()
        .map_err(|error| NwpkgError::new(NwpkgErrorKind::Cancelled, error.to_string()))
}

#[cfg(test)]
mod tests {
    use std::{fs, str::FromStr};

    use nwscript::utils::CancellationToken;
    use tempfile::tempdir;

    use super::{
        PackageAreaCompanionStatus, PackageAreaRegistrationState, PackageSourceCategory,
        inspect_package_source, source_category_for_extension,
    };
    use crate::{PROJECT_MANIFEST_FILENAME, ProjectKind};

    fn package(kind: &str, source: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let root = tempdir().expect("temp root");
        fs::create_dir_all(root.path().join(source)).expect("source");
        fs::write(
            root.path().join(PROJECT_MANIFEST_FILENAME),
            format!(
                "[project]\nname = \"test\"\nkind = \"{kind}\"\n\n[source]\npath = \"{source}\"\n"
            ),
        )
        .expect("manifest");
        let manifest = root.path().join(PROJECT_MANIFEST_FILENAME);
        (root, manifest)
    }

    #[test]
    fn semantic_source_categories_are_one_native_policy() {
        assert_eq!(
            source_category_for_extension("utc"),
            PackageSourceCategory::Blueprints
        );
        assert_eq!(
            source_category_for_extension("ptt"),
            PackageSourceCategory::Plots
        );
        assert_eq!(
            source_category_for_extension("set"),
            PackageSourceCategory::Tilesets
        );
        assert_eq!(
            source_category_for_extension("lua"),
            PackageSourceCategory::Scripts
        );
    }

    #[test]
    fn include_does_not_require_module_ifo() {
        let (_root, manifest) = package("include", "source");
        fs::write(
            manifest.parent().unwrap().join("source/orphan.are"),
            b"not a valid gff",
        )
        .expect("area");
        let inspection = inspect_package_source(&manifest, &CancellationToken::new()).unwrap();
        assert_eq!(inspection.package_kind, "include");
        assert_eq!(inspection.module_area_resrefs, Some(Vec::new()));
        assert!(
            inspection
                .diagnostics
                .iter()
                .all(|diagnostic| !diagnostic.code.starts_with("module-ifo"))
        );
    }

    #[test]
    fn module_alias_and_duplicate_ifo_are_native_diagnostics() {
        let (_root, manifest) = package("module", "source");
        let source = manifest.parent().unwrap().join("source");
        fs::write(source.join("module.ifo"), b"one").expect("ifo");
        fs::write(source.join("module.ifo.json"), b"two").expect("json ifo");
        let inspection = inspect_package_source(&manifest, &CancellationToken::new()).unwrap();
        assert_eq!(inspection.capabilities.module_metadata_policy, "required");
        assert_eq!(inspection.module_candidate_paths.len(), 2);
        assert!(
            inspection
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == "module-ifo-ambiguous")
        );
        assert_eq!(ProjectKind::from_str("module").unwrap(), ProjectKind::Mod);
    }

    #[test]
    fn areas_do_not_cross_pair_directories_or_binary_json_candidates() {
        let (_root, manifest) = package("include", "source");
        let source = manifest.parent().unwrap().join("source");
        fs::create_dir_all(source.join("one")).expect("one");
        fs::create_dir_all(source.join("two")).expect("two");
        for path in [
            source.join("one/a.are"),
            source.join("one/a.git"),
            source.join("two/a.gic"),
        ] {
            fs::write(path, b"data").expect("companion");
        }
        fs::write(source.join("one/a.are.json"), b"{}").expect("json candidate");
        let inspection = inspect_package_source(&manifest, &CancellationToken::new()).unwrap();
        assert_eq!(inspection.areas.len(), 2);
        let one = inspection
            .areas
            .iter()
            .find(|area| area.directory.ends_with("one"))
            .unwrap();
        let two = inspection
            .areas
            .iter()
            .find(|area| area.directory.ends_with("two"))
            .unwrap();
        assert_eq!(one.are_count, 2);
        assert_eq!(one.companion_status, PackageAreaCompanionStatus::Conflict);
        assert_eq!(two.are_count, 0);
        assert_eq!(
            two.registration_state,
            PackageAreaRegistrationState::NotApplicable
        );
        assert!(
            inspection
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == "area-cross-directory-collision")
        );
    }

    #[test]
    fn control_files_are_not_source_resources() {
        let (_root, manifest) = package("include", "source");
        let source = manifest.parent().unwrap().join("source");
        fs::write(source.join("nwpkg.toml"), b"nested control").expect("control");
        fs::write(source.join("nwpkg.lock"), b"nested lock").expect("lock");
        fs::write(source.join("script.nss"), b"void main() {}\n").expect("script");
        let inspection = inspect_package_source(&manifest, &CancellationToken::new()).unwrap();
        assert!(
            inspection
                .scripts
                .iter()
                .all(|file| !file.relative_path.contains("nwpkg"))
        );
    }
}
