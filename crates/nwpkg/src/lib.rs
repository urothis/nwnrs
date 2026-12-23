#![forbid(unsafe_code)]
#![doc = include_str!("../README.md")]

mod area;
mod dependency;
mod error;
mod faction;
mod fs;
mod kind;
mod limits;
mod lock;
mod manifest;
mod manifest_document;
mod package;
mod resource;
mod session;
mod source;
mod tileset;
mod transaction;

/// Package-aware NWScript extension integration.
pub mod extension;

pub use area::{
    AreaCreationPlan, AreaCreationRequest, AreaTransactionInverse, OwnedAreaInstanceDiscovery,
    OwnedAreaInstanceTarget, OwnedGitSource, area_companion_identity,
    discover_owned_area_instances, plan_area_companion_creation, plan_area_creation,
    read_owned_git_source, stage_area_companion_creation, stage_area_creation,
    stage_owned_area_instance_updates,
};
pub use dependency::{
    DependencyLock, DependencyOperation, DependencyOperationKind, DependencyProgressEvent,
    DependencyProgressReporter, DependencyResolverConfiguration, GitSelector, LockedDependency,
    LockedDependencySource, ResolvedIncludeDependency, clean_dependency_cache,
    clean_dependency_cache_with_cancellation, normalize_git_source, plan_dependency_operation,
    plan_dependency_operation_with_progress, read_dependency_lock, register_dependency_lock,
    resolve_dependency_operation, resolve_dependency_operation_with_progress,
    resolve_include_dependencies, resolve_include_dependencies_from_manifest,
    resolve_include_dependencies_from_manifest_with_cancellation,
    resolve_include_dependencies_from_manifest_with_configuration,
    resolve_include_dependencies_with_cancellation,
    resolve_include_dependencies_with_configuration, write_dependency_lock,
    write_initial_dependency_lock, write_registered_dependency_lock,
    write_registered_dependency_lock_with_cancellation,
};
pub use error::{NwpkgError, NwpkgErrorKind};
pub use faction::{
    FactionMigrationDiagnostic, FactionMigrationOperation, FactionMigrationPlan,
    FactionMigrationRequest, FactionMigrationTarget, FactionReference, FactionResourceRole,
    FactionResourceSource, apply_faction_migration, overlay_faction_target, plan_faction_migration,
    plan_faction_migration_with_root, stage_faction_migration,
};
pub use fs::is_project_control_file;
pub use kind::{ProjectKind, ProjectLayout};
pub use limits::PackageSourceLimits;
pub use lock::{
    ErfPackMetadata, KeyPackMetadata, ResourcePackMetadata, copy_original_key_set,
    copy_original_key_set_with_cancellation, read_erf_pack_metadata,
    read_erf_pack_metadata_with_cancellation, read_key_pack_metadata,
    read_key_pack_metadata_with_cancellation, read_resource_pack_metadata,
    read_resource_pack_metadata_with_cancellation, resolve_existing_key_bif_path,
    should_copy_original_erf, should_copy_original_erf_with_cancellation, should_copy_original_key,
    should_copy_original_key_with_cancellation, should_copy_original_resource,
    should_copy_original_resource_with_cancellation, write_erf_pack_metadata,
    write_erf_pack_metadata_with_cancellation, write_key_pack_metadata,
    write_key_pack_metadata_with_cancellation, write_new_erf_pack_metadata,
    write_new_erf_pack_metadata_with_cancellation, write_new_key_pack_metadata,
    write_new_key_pack_metadata_with_cancellation, write_new_resource_pack_metadata,
    write_new_resource_pack_metadata_with_cancellation, write_resource_pack_metadata,
    write_resource_pack_metadata_with_cancellation,
};
pub use manifest::{
    DependencySpec, GitDependency, ManifestFieldSchema, ManifestSectionSchema, ManifestValueKind,
    PathDependency, ProjectLanguage, ProjectManifest, manifest_schema,
    parse_project_manifest_bytes_with_cancellation, read_project_manifest,
    read_project_manifest_with_cancellation, write_project_manifest,
    write_project_manifest_with_language,
};
pub use manifest_document::{
    ManifestDocument, ManifestEntry, ManifestSpan, ManifestSyntaxDiagnostic, ManifestTable,
};
pub use package::{
    CreationDestination, CreationTargetPlan, PackageContext, PackageFingerprint, PackageKind,
    ResourceCreationPlan, ResourceCreationRequest, ResourceDeploymentAction,
    ResourceDeploymentPlan, ResourceDeploymentRequest, ResourceDeploymentTarget,
    SessionFingerprint, plan_creation, plan_resource_creation, plan_resource_deployment,
    stage_resource_creation, stage_resource_deployment,
};
pub use resource::{
    ArchiveAreaBundle, ArchiveResourceDescriptor, AreaBundle, AreaCompanionKind,
    AreaCompanionSelection, AreaDiscovery, CompoundResourceSuffix, ModuleIfoCandidate,
    PackageDiagnostic, PackageDiagnosticCode, PackageDiagnosticSeverity, ResourceCandidate,
    ResourceEncoding, ResourceIdentity, ResourceIdentityError, ResourceKind, ResourceLayer,
    ResourceOrigin, ResourceOwner, ResourceProvenance, discover_archive_area_bundles,
    discover_area_bundles, discover_loose_area_bundles, discover_module_ifo_candidates,
    is_module_ifo_resource, module_ifo_encoding, module_ifo_resource_name,
    resource_group_for_extension, resource_group_for_filename,
};
pub use session::{ResolvedPackageSession, find_project_root, find_project_root_with_cancellation};
pub use source::{
    PackageAreaCompanionStatus, PackageAreaRegistrationState, PackageSourceArea,
    PackageSourceAreaObjectQuery, PackageSourceCapabilities, PackageSourceCategory,
    PackageSourceDiagnostic, PackageSourceFile, PackageSourceInspection, collect_source_paths,
    inspect_package_source, query_area_objects, source_category_for_extension,
};
pub use tileset::{
    TilesetMigrationImpact, TilesetMigrationOperation, TilesetMigrationPlan,
    TilesetMigrationRequest, TilesetSource, apply_tileset_migration, plan_tileset_migration,
};
pub use transaction::{
    ArchiveEntryMutation, ContentFingerprint, ExpectedContent, InverseMetadata, InverseMutation,
    LooseMutation, PreviousContent, StagedMutation, StagedTransaction, TransactionImpact,
    TransactionReceipt,
};

/// Canonical `nwpkg.toml` filename.
pub const PROJECT_MANIFEST_FILENAME: &str = "nwpkg.toml";

/// Canonical `nwpkg.lock` filename.
pub const PACKAGE_LOCK_FILENAME: &str = "nwpkg.lock";
