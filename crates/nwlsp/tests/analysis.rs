//! Public, protocol-neutral acceptance tests for the nwlsp analysis host.
//!
//! These tests intentionally exercise the same APIs a client adapter uses:
//! changes enter through [`Change`], projects are discovered by the host, and
//! all semantic facts are read from immutable [`Analysis`] snapshots.

// These are integration-test assertions and fixture setup, not production
// error handling. Keep the workspace's production safety lints enabled for
// the library while permitting the tests to fail loudly with useful context.
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic)]

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    thread,
};

use nwlsp::{
    AnalysisHost, Change,
    analysis::{RootContextId, semantic_query_stats},
    project::{ProjectId, ProjectKind},
    vfs::FileOrigin,
};

fn semantic_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(Mutex::default)
        .lock()
        .expect("semantic test lock")
}

fn apply_disk_files(host: &mut AnalysisHost, files: &[(PathBuf, Vec<u8>)]) {
    let mut change = Change::new();
    for (path, bytes) in files {
        change.set_disk_file(path.clone(), bytes.clone());
    }
    host.apply_change(change).expect("disk transaction");
}

fn context_for_root(snapshot: &nwlsp::Analysis, path: &Path) -> RootContextId {
    let file_id = snapshot
        .vfs()
        .file_for_path(path)
        .unwrap_or_else(|| panic!("missing VFS file {}", path.display()))
        .id();
    snapshot
        .root_contexts()
        .find(|context| {
            snapshot
                .projects()
                .project(context.project_id())
                .is_some_and(|project| {
                    project
                        .compilation_roots()
                        .iter()
                        .any(|root| root.root_file() == file_id)
                })
        })
        .unwrap_or_else(|| panic!("missing root context for {}", path.display()))
}

fn package_id(snapshot: &nwlsp::Analysis, root: &Path) -> ProjectId {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    snapshot
        .projects()
        .projects()
        .find(|project| project.root() == root.as_path())
        .map(|project| project.id())
        .unwrap_or_else(|| panic!("missing package {}", root.display()))
}

#[cfg(unix)]
#[test]
fn shared_include_is_retained_in_two_contexts() {
    use std::os::unix::fs::symlink;

    let _guard = semantic_lock();
    let directory = tempfile::tempdir().expect("temporary directory");
    let first = directory.path().join("first");
    let second = directory.path().join("second");
    let common = directory.path().join("common").join("shared.nss");
    fs::create_dir_all(first.parent().expect("first parent")).expect("create root");
    fs::create_dir_all(&first).expect("first directory");
    fs::create_dir_all(&second).expect("second directory");
    fs::create_dir_all(common.parent().expect("common parent")).expect("common directory");
    fs::write(&common, b"void shared() {}\n").expect("shared source");
    let first_shared = first.join("shared.nss");
    let second_shared = second.join("shared.nss");
    symlink(&common, &first_shared).expect("first shared link");
    symlink(&common, &second_shared).expect("second shared link");
    let first_main = first.join("main_one.nss");
    let second_main = second.join("main_two.nss");
    fs::write(&first_main, b"#include \"shared.nss\"\nvoid one() {}\n").expect("first source");
    fs::write(&second_main, b"#include \"shared.nss\"\nvoid two() {}\n").expect("second source");

    let mut host = AnalysisHost::new();
    apply_disk_files(
        &mut host,
        &[
            (
                first_main.clone(),
                fs::read(&first_main).expect("first bytes"),
            ),
            (
                second_main.clone(),
                fs::read(&second_main).expect("second bytes"),
            ),
        ],
    );
    let snapshot = host.analysis();
    let shared_id = snapshot
        .vfs()
        .file_for_path(&common)
        .expect("canonical shared file")
        .id();
    let contexts = snapshot
        .semantic_contexts_for_file(shared_id)
        .expect("shared semantic contexts");
    assert_eq!(contexts.len(), 2, "one result per flattened root");
    assert_ne!(contexts[0].context, contexts[1].context);
    assert!(contexts.iter().any(|context| {
        context
            .index
            .definitions
            .iter()
            .any(|definition| definition.name == "one")
    }));
    assert!(contexts.iter().any(|context| {
        context
            .index
            .definitions
            .iter()
            .any(|definition| definition.name == "two")
    }));
}

#[test]
fn package_dependency_overlay_refreshes_authority_snapshot() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let app = directory.path().join("app");
    let dependency = directory.path().join("dependency");
    fs::create_dir_all(&app).expect("app directory");
    fs::create_dir_all(&dependency).expect("dependency directory");
    let app_manifest = app.join("nwpkg.toml");
    let dependency_manifest = dependency.join("nwpkg.toml");
    fs::write(
        &app_manifest,
        "[project]\nname = \"app\"\nkind = \"mod\"\n\n[source]\npath = \
         \".\"\n\n[dependencies]\ndependency = { path = \"../dependency\" }\n",
    )
    .expect("app manifest");
    fs::write(
        &dependency_manifest,
        "[project]\nname = \"dependency\"\nkind = \"include\"\n\n[source]\npath = \".\"\n",
    )
    .expect("dependency manifest");
    let app_main = app.join("main.nss");
    let dependency_header = dependency.join("dependency.nss");
    let dependency_macros = dependency.join("compiler_extensions.nss");
    fs::write(&app_main, b"#include \"dependency.nss\"\nvoid main() {}\n").expect("app source");
    fs::write(&dependency_header, b"int dependency_value;\n").expect("dependency source");
    fs::write(
        &dependency_macros,
        b"macro_rules! dep_value { {} => { const int DEP_VALUE = 1; } }\n",
    )
    .expect("dependency macro source");

    let mut host = AnalysisHost::new();
    apply_disk_files(
        &mut host,
        &[
            (
                app_manifest.clone(),
                fs::read(&app_manifest).expect("app manifest bytes"),
            ),
            (
                dependency_manifest.clone(),
                fs::read(&dependency_manifest).expect("dependency manifest bytes"),
            ),
            (app_main.clone(), fs::read(&app_main).expect("app bytes")),
            (
                dependency_header.clone(),
                fs::read(&dependency_header).expect("dependency bytes"),
            ),
            (
                dependency_macros.clone(),
                fs::read(&dependency_macros).expect("macro bytes"),
            ),
        ],
    );
    let before = host.analysis();
    let app_id = package_id(&before, &app);
    let before_fingerprint = before
        .project_fingerprint(app_id)
        .expect("package fingerprint")
        .expect("project input");
    let before_snapshot = before
        .projects()
        .project(app_id)
        .and_then(|project| project.package())
        .expect("package authority")
        .dependency_macro_snapshot()
        .clone();
    assert_eq!(before_snapshot.candidates().len(), 1);

    let mut overlay = Change::new();
    overlay.set_overlay(
        dependency_macros.clone(),
        1,
        b"macro_rules! dep_value { {} => { const int DEP_VALUE = 2; } }\n".to_vec(),
    );
    host.apply_change(overlay).expect("dependency overlay");
    let after = host.analysis();
    let after_id = package_id(&after, &app);
    assert_eq!(after_id, app_id);
    assert_ne!(
        after
            .project_fingerprint(after_id)
            .expect("project fingerprint"),
        Some(before_fingerprint),
        "dependent package must refresh when its dependency changes"
    );
    let dependency_file = after
        .vfs()
        .file_for_path(&dependency_macros)
        .expect("dependency macro overlay");
    assert_eq!(dependency_file.origin(), FileOrigin::Overlay);
    let after_snapshot = after
        .projects()
        .project(after_id)
        .and_then(|project| project.package())
        .expect("refreshed package authority")
        .dependency_macro_snapshot();
    assert_eq!(after_snapshot.candidates().len(), 1);
    assert!(
        after_snapshot.candidates()[0]
            .bundle
            .source_map
            .iter()
            .any(|source| source.bytes().contains(&b'2'))
    );
    assert_ne!(&before_snapshot, after_snapshot);
}

#[test]
fn nested_include_dependencies_flatten_in_order_and_refresh_dependents() {
    let _guard = semantic_lock();
    let directory = tempfile::tempdir().expect("temporary directory");
    let app = directory.path().join("app");
    let middle = directory.path().join("middle");
    let leaf = directory.path().join("leaf");
    for root in [&app, &middle, &leaf] {
        fs::create_dir_all(root).expect("package directory");
    }
    fs::write(
        app.join("nwpkg.toml"),
        "[project]\nname = \"app\"\nkind = \"mod\"\n\n[source]\npath = \
         \".\"\n\n[dependencies]\nmiddle = { path = \"../middle\" }\n",
    )
    .expect("app manifest");
    fs::write(
        middle.join("nwpkg.toml"),
        "[project]\nname = \"middle\"\nkind = \"include\"\n\n[source]\npath = \
         \".\"\n\n[dependencies]\nleaf = { path = \"../leaf\" }\n",
    )
    .expect("middle manifest");
    fs::write(
        leaf.join("nwpkg.toml"),
        "[project]\nname = \"leaf\"\nkind = \"include\"\n\n[source]\npath = \".\"\n",
    )
    .expect("leaf manifest");
    let app_source = app.join("main.nss");
    let middle_source = middle.join("middle.nss");
    let leaf_source = leaf.join("leaf.nss");
    fs::write(&app_source, b"#include \"middle.nss\"\nvoid main() {}\n").expect("app source");
    fs::write(
        &middle_source,
        b"#include \"leaf.nss\"\nint middle_value;\n",
    )
    .expect("middle source");
    fs::write(&leaf_source, b"int leaf_value;\n").expect("leaf source");

    let mut host = AnalysisHost::new();
    apply_disk_files(
        &mut host,
        &[
            (
                app.join("nwpkg.toml"),
                fs::read(app.join("nwpkg.toml")).expect("app bytes"),
            ),
            (
                middle.join("nwpkg.toml"),
                fs::read(middle.join("nwpkg.toml")).expect("middle bytes"),
            ),
            (
                leaf.join("nwpkg.toml"),
                fs::read(leaf.join("nwpkg.toml")).expect("leaf bytes"),
            ),
            (
                app_source.clone(),
                fs::read(&app_source).expect("app source bytes"),
            ),
            (
                middle_source.clone(),
                fs::read(&middle_source).expect("middle source bytes"),
            ),
            (
                leaf_source.clone(),
                fs::read(&leaf_source).expect("leaf source bytes"),
            ),
        ],
    );
    let before = host.analysis();
    let app_id = package_id(&before, &app);
    let app_project = before.projects().project(app_id).expect("app project");
    let package = app_project.package().expect("app package authority");
    assert_eq!(
        package
            .dependency_source_roots()
            .iter()
            .map(|root| root.file_name().and_then(|name| name.to_str()))
            .collect::<Vec<_>>(),
        vec![Some("leaf"), Some("middle")]
    );
    let app_file_id = before
        .vfs()
        .file_for_path(&app_source)
        .expect("app VFS file")
        .id();
    let middle_file_id = before
        .vfs()
        .file_for_path(&middle_source)
        .expect("middle VFS file")
        .id();
    let leaf_file_id = before
        .vfs()
        .file_for_path(&leaf_source)
        .expect("leaf VFS file")
        .id();
    let root = app_project
        .compilation_roots()
        .iter()
        .find(|root| root.root_file() == app_file_id)
        .expect("app compilation root");
    assert!(root.files().contains(&app_file_id));
    assert!(root.files().contains(&middle_file_id));
    assert!(root.files().contains(&leaf_file_id));
    assert_eq!(root.edges().len(), 2);
    assert_eq!(root.unresolved_includes().len(), 0);
    let before_fingerprint = before
        .project_fingerprint(app_id)
        .expect("app fingerprint")
        .expect("app project input");

    let mut edit = Change::new();
    edit.set_overlay(
        leaf_source.clone(),
        1,
        b"int leaf_value_changed;\n".to_vec(),
    );
    host.apply_change(edit).expect("leaf overlay refresh");
    let after = host.analysis();
    let after_app_id = package_id(&after, &app);
    assert_eq!(after_app_id, app_id);
    assert_ne!(
        after
            .project_fingerprint(after_app_id)
            .expect("updated app fingerprint"),
        Some(before_fingerprint),
        "transitive dependency source changes must refresh dependent package authority"
    );
    assert_eq!(
        after
            .vfs()
            .file_for_path(&leaf_source)
            .expect("leaf overlay file")
            .bytes(),
        b"int leaf_value_changed;\n"
    );
    let refreshed_root = after
        .projects()
        .project(after_app_id)
        .expect("updated app project")
        .compilation_roots()
        .iter()
        .find(|root| root.root_file() == app_file_id)
        .expect("updated app root");
    assert_eq!(refreshed_root.edges().len(), 2);
    assert!(refreshed_root.unresolved_includes().is_empty());
}

#[test]
fn unresolved_include_diagnostic_preserves_exact_span() {
    let _guard = semantic_lock();
    let directory = tempfile::tempdir().expect("temporary directory");
    let path = directory.path().join("main.nss");
    let bytes = b"#include \"missing.nss\"\nvoid main() {}\n".to_vec();
    let mut host = AnalysisHost::new();
    let mut change = Change::new();
    change.set_overlay(path.clone(), 1, bytes.clone());
    host.apply_change(change).expect("source overlay");
    let snapshot = host.analysis();
    let context = context_for_root(&snapshot, &path);
    let diagnostics = snapshot
        .root_diagnostics(context)
        .expect("root diagnostics")
        .expect("root context");
    let diagnostic = diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code == "include.not-found")
        .expect("unresolved include diagnostic");
    let span = diagnostic.span.expect("include diagnostic span");
    assert_eq!(
        span.file_id,
        Some(snapshot.vfs().file_for_path(&path).unwrap().id().raw())
    );
    assert_eq!(&bytes[span.start..span.end], b"\"missing.nss\"");
}

#[test]
fn event_snapshot_captures_local_schema_without_runtime_dependency() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let manifest = directory.path().join("nwpkg.toml");
    let source = directory.path().join("events.nss");
    fs::write(
        &manifest,
        "[project]\nname = \"events\"\nkind = \"mod\"\n\n[source]\npath = \".\"\n",
    )
    .expect("event manifest");
    let event_source =
        b"nwnrs::event! { ability::change { before NwnrsAbilityChangeBeforeEvent { object creature; } } }\n";
    fs::write(&source, event_source).expect("event source");
    let mut host = AnalysisHost::new();
    apply_disk_files(
        &mut host,
        &[
            (
                manifest.clone(),
                fs::read(&manifest).expect("manifest bytes"),
            ),
            (source.clone(), event_source.to_vec()),
        ],
    );
    let snapshot = host.analysis();
    let project_id = package_id(&snapshot, directory.path());
    let event = snapshot
        .event_snapshot(project_id)
        .expect("event query")
        .expect("event project");
    assert!(event.definitions().is_empty());
    assert!(
        event
            .schemas()
            .iter()
            .any(|schema| schema.subject == "ability_change")
    );
}

#[test]
fn detached_project_isolated_and_builtin_unavailability_is_explicit() {
    let _guard = semantic_lock();
    let directory = tempfile::tempdir().expect("temporary directory");
    let path = directory.path().join("main.nss");
    let shared = directory.path().join("shared.nss");
    let unreachable = directory.path().join("unreachable.nss");
    fs::write(&path, b"#include \"shared.nss\"\nvoid main() {}\n").expect("main source");
    fs::write(&shared, b"int shared_value;\n").expect("shared source");
    fs::write(&unreachable, b"int unreachable_value;\n").expect("unreachable source");
    let mut host = AnalysisHost::new();
    apply_disk_files(
        &mut host,
        &[
            (path.clone(), fs::read(&path).expect("main bytes")),
            (shared.clone(), fs::read(&shared).expect("shared bytes")),
            (
                unreachable.clone(),
                fs::read(&unreachable).expect("unreachable bytes"),
            ),
        ],
    );
    let snapshot = host.analysis();
    let project = snapshot
        .projects()
        .project_for_path(&path)
        .expect("detached project");
    assert_eq!(project.kind(), ProjectKind::Detached);
    assert!(
        project
            .files()
            .contains(&snapshot.vfs().file_for_path(&shared).unwrap().id())
    );
    assert!(
        !project
            .files()
            .contains(&snapshot.vfs().file_for_path(&unreachable).unwrap().id())
    );
    match project.builtin_status() {
        nwlsp::project::BuiltinStatus::Unavailable => {
            let context = context_for_root(&snapshot, &path);
            let diagnostics = snapshot
                .root_diagnostics(context)
                .expect("root diagnostics")
                .expect("root context");
            assert!(
                diagnostics
                    .iter()
                    .any(|diagnostic| diagnostic.code == "environment.game-builtins-unavailable")
            );
        }
        nwlsp::project::BuiltinStatus::Available {
            source, ..
        } => {
            let builtin = snapshot
                .vfs()
                .file_for_path(source)
                .expect("builtin VFS file");
            assert!(project.files().contains(&builtin.id()));
        }
    }
}

#[test]
fn detached_include_closure_is_transitive_and_does_not_leak_siblings() {
    let _guard = semantic_lock();
    let directory = tempfile::tempdir().expect("temporary directory");
    let source = directory.path().join("main.nss");
    let nested = directory.path().join("nested");
    fs::create_dir_all(&nested).expect("nested directory");
    let first = nested.join("first.nss");
    let second = nested.join("second.nss");
    let sibling = directory.path().join("second.nss");
    fs::write(&source, b"#include \"nested/first.nss\"\nvoid main() {}\n").expect("detached root");
    fs::write(&first, b"#include \"second.nss\"\nint first_value;\n").expect("first include");
    fs::write(&second, b"int second_value;\n").expect("transitive include");
    fs::write(&sibling, b"int sibling_value;\n").expect("unreachable sibling");

    let mut host = AnalysisHost::new();
    apply_disk_files(
        &mut host,
        &[
            (source.clone(), fs::read(&source).expect("source bytes")),
            (first.clone(), fs::read(&first).expect("first bytes")),
            (second.clone(), fs::read(&second).expect("second bytes")),
            (sibling.clone(), fs::read(&sibling).expect("sibling bytes")),
        ],
    );
    let snapshot = host.analysis();
    let project = snapshot
        .projects()
        .project_for_path(&source)
        .expect("detached project");
    assert_eq!(project.kind(), ProjectKind::Detached);
    let source_ids = [source, first, second]
        .into_iter()
        .map(|path| {
            snapshot
                .vfs()
                .file_for_path(&path)
                .expect("source VFS file")
                .id()
        })
        .collect::<Vec<_>>();
    assert!(
        source_ids
            .iter()
            .all(|file_id| project.files().contains(file_id))
    );
    let sibling_id = snapshot
        .vfs()
        .file_for_path(&sibling)
        .expect("sibling VFS file")
        .id();
    assert!(!project.files().contains(&sibling_id));
    let root = project.compilation_roots().first().expect("detached root");
    assert!(
        source_ids
            .iter()
            .all(|file_id| root.files().contains(file_id))
    );
    assert_eq!(root.edges().len(), 2);
    assert!(root.unresolved_includes().is_empty());
}

#[test]
fn rapid_versioned_edits_ignore_stale_overlay() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let path = directory.path().join("rapid.nss");
    let mut host = AnalysisHost::new();
    let mut first = Change::new();
    first.set_overlay(path.clone(), 1, b"int one;\n".to_vec());
    host.apply_change(first).expect("version one");
    let mut second = Change::new();
    second.set_overlay(path.clone(), 3, b"int three;\n".to_vec());
    host.apply_change(second).expect("version three");
    let mut stale = Change::new();
    stale.set_overlay(path.clone(), 2, b"int stale;\n".to_vec());
    host.apply_change(stale).expect("stale version is harmless");
    let snapshot = host.analysis();
    let file = snapshot.vfs().file_for_path(&path).expect("rapid source");
    assert_eq!(file.client_version(), Some(3));
    assert_eq!(file.bytes(), b"int three;\n");
}

#[test]
fn overlay_only_manifest_transactionally_rehomes_detached_source() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let source = directory.path().join("main.nss");
    let manifest = directory.path().join("nwpkg.toml");
    fs::write(&source, b"void main() {}\n").expect("source file");

    let mut host = AnalysisHost::new();
    apply_disk_files(
        &mut host,
        &[(source.clone(), fs::read(&source).expect("source bytes"))],
    );
    let detached = host.analysis();
    let file_id = detached
        .vfs()
        .file_for_path(&source)
        .expect("detached source")
        .id();
    assert!(
        detached
            .projects()
            .projects()
            .any(|project| project.kind() == ProjectKind::Detached)
    );

    let mut appear = Change::new();
    appear.set_overlay(
        manifest.clone(),
        1,
        b"[project]\nname = \"overlay-package\"\nkind = \"mod\"\n\n[source]\npath = \".\"\n"
            .to_vec(),
    );
    host.apply_change(appear)
        .expect("overlay manifest appearance transaction");
    let package = host.analysis();
    assert_eq!(
        package
            .vfs()
            .file_for_path(&source)
            .expect("package source")
            .id(),
        file_id,
        "ownership transition must preserve physical source identity"
    );
    let controlling = package
        .projects()
        .projects()
        .filter(|project| project.files().contains(&file_id))
        .collect::<Vec<_>>();
    assert_eq!(controlling.len(), 1);
    assert_eq!(controlling[0].kind(), ProjectKind::Package);

    let mut disappear = Change::new();
    disappear.close_overlay(manifest, 1);
    host.apply_change(disappear)
        .expect("overlay manifest disappearance transaction");
    let detached_again = host.analysis();
    let controlling = detached_again
        .projects()
        .projects()
        .filter(|project| project.files().contains(&file_id))
        .collect::<Vec<_>>();
    assert_eq!(controlling.len(), 1);
    assert_eq!(controlling[0].kind(), ProjectKind::Detached);
}

#[test]
fn package_resolution_failures_are_diagnostic_and_transactional() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let root = directory.path().join("package");
    fs::create_dir_all(&root).expect("package directory");
    let root = root.canonicalize().expect("canonical package directory");
    let manifest = root.join("nwpkg.toml");
    let source = root.join("main.nss");
    let valid_manifest =
        b"[project]\nname = \"package\"\nkind = \"mod\"\n\n[source]\npath = \".\"\n";
    let missing_dependency = b"[project]\nname = \"package\"\nkind = \"mod\"\n\n[source]\npath = \".\"\n\n[dependencies]\nmissing = { git = \"https://example.invalid/missing.git\" }\n";
    fs::write(&manifest, missing_dependency).expect("initial manifest");
    fs::write(&source, b"void main() {}\n").expect("source");

    let mut host = AnalysisHost::new();
    apply_disk_files(
        &mut host,
        &[
            (manifest.clone(), missing_dependency.to_vec()),
            (source.clone(), fs::read(&source).expect("source bytes")),
        ],
    );
    let failed = host.analysis();
    let source_id = failed
        .vfs()
        .file_for_path(&source)
        .expect("source file")
        .id();
    let diagnostics = failed.diagnostics_for_file(source_id).expect("diagnostics");
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "package.dependency-cache-missing")
    );
    assert!(failed.projects().projects().next().is_none());

    let mut recover = Change::new();
    fs::write(&manifest, valid_manifest).expect("valid manifest");
    recover.set_disk_file(manifest.clone(), valid_manifest.to_vec());
    host.apply_change(recover).expect("recover package");
    let recovered = host.analysis();
    let package = recovered
        .projects()
        .projects()
        .find(|project| project.root() == root.as_path())
        .expect("recovered package");
    assert_eq!(package.kind(), ProjectKind::Package);
    let recovered_diagnostics = recovered
        .diagnostics_for_file(source_id)
        .expect("recovered diagnostics");
    assert!(
        !recovered_diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code.starts_with("package."))
    );

    let mut fail_refresh = Change::new();
    fs::write(&manifest, missing_dependency).expect("missing dependency manifest");
    fail_refresh.set_disk_file(manifest.clone(), missing_dependency.to_vec());
    host.apply_change(fail_refresh)
        .expect("nonfatal failed refresh");
    let stale_graph = host.analysis();
    assert!(
        stale_graph
            .projects()
            .projects()
            .any(|project| project.root() == root.as_path()
                && project.kind() == ProjectKind::Package)
    );
    let stale_diagnostics = stale_graph
        .diagnostics_for_file(source_id)
        .expect("stale graph diagnostics");
    assert!(
        stale_diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "package.dependency-cache-missing")
    );

    let mut recover_again = Change::new();
    fs::write(&manifest, valid_manifest).expect("valid manifest again");
    recover_again.set_disk_file(manifest, valid_manifest.to_vec());
    host.apply_change(recover_again)
        .expect("recover failed refresh");
    let final_snapshot = host.analysis();
    assert!(
        !final_snapshot
            .diagnostics_for_file(source_id)
            .expect("final diagnostics")
            .iter()
            .any(|diagnostic| diagnostic.code.starts_with("package."))
    );
}

#[test]
fn concurrent_snapshot_reads_are_safe() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let path = directory.path().join("concurrent.nss");
    let mut host = AnalysisHost::new();
    let mut change = Change::new();
    change.set_overlay(path.clone(), 1, b"int value;\n".to_vec());
    host.apply_change(change).expect("source");
    let snapshot = Arc::new(host.analysis());
    let file_id = snapshot.vfs().file_for_path(&path).expect("file").id();
    let mut readers = Vec::new();
    for _ in 0..8 {
        let snapshot = Arc::clone(&snapshot);
        readers.push(thread::spawn(move || {
            assert_eq!(
                snapshot.file(file_id).expect("snapshot file").bytes(),
                b"int value;\n"
            );
            assert!(
                snapshot
                    .source_fingerprint(file_id)
                    .expect("source fingerprint")
                    .is_some()
            );
        }));
    }
    for reader in readers {
        reader.join().expect("reader thread");
    }
}

#[test]
fn single_file_edit_does_not_reanalyze_unrelated_root() {
    let _guard = semantic_lock();
    let directory = tempfile::tempdir().expect("temporary directory");
    let first = directory.path().join("first.nss");
    let second = directory.path().join("second.nss");
    let mut host = AnalysisHost::new();
    let mut initial = Change::new();
    initial.set_overlay(first.clone(), 1, b"void first() {}\n".to_vec());
    initial.set_overlay(second.clone(), 1, b"void second() {}\n".to_vec());
    host.apply_change(initial).expect("initial sources");
    let snapshot = host.analysis();
    let second_context = context_for_root(&snapshot, &second);
    snapshot
        .semantic_context(second_context)
        .expect("second semantic context")
        .expect("second root");
    let before = semantic_query_stats();
    drop(snapshot);

    let mut edit = Change::new();
    edit.set_overlay(first, 2, b"void changed_first() {}\n".to_vec());
    host.apply_change(edit).expect("first edit");
    let current = host.analysis();
    let current_second_context = context_for_root(&current, &second);
    current
        .semantic_context(current_second_context)
        .expect("unchanged second context")
        .expect("second root");
    let after = semantic_query_stats();
    assert_eq!(after.contexts, before.contexts);
}
