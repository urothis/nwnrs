use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use nwscript::{
    CancellationToken, canonicalize_with_missing_suffix,
    compiler::{
        FileSystemScriptResolver, SourceBundle, SourceLoadOptions,
        load_source_bundle_with_cancellation,
    },
    extension::{
        ExpansionError, MacroRegistry, NwTokenStream, collect_declarative_macros_with_cancellation,
        collect_nwscript_macros_with_cancellation,
    },
};

use crate::{NwpkgError, NwpkgErrorKind, ResolvedPackageSession};

/// Dependency-owned source selected by the package macro authority.
///
/// The snapshot is lossless and immutable. Consumers such as nwlsp can retain
/// it as a Salsa input without repeating candidate discovery or consulting a
/// mutable filesystem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencyMacroSource {
    /// Canonical package/session path.
    pub path:  PathBuf,
    /// Exact source bytes from the resolved session, including overlays.
    pub bytes: Vec<u8>,
}

/// A dependency macro source and the `preprocessed_tokens` used to register it.
/// The snapshot includes source bytes, names, IDs and include edges. Clients
/// can rebuild the registry without reopening files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencyMacroCandidate {
    /// Canonical physical path selected as the candidate root.
    pub path:                PathBuf,
    /// Exact bundle used for include and object-define preprocessing.
    pub bundle:              SourceBundle,
    /// The resulting token stream, including its final EOF token.
    pub preprocessed_tokens: Vec<nwscript::compiler::Token>,
}

/// Macro sources in registration order. Skips files already processed through
/// an earlier include. Distinct sources that export the same path stay in the
/// snapshot so [`dependency_macro_registry_from_snapshot`] can report the
/// conflict.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DependencyMacroSnapshot {
    candidates: Vec<DependencyMacroCandidate>,
}

impl DependencyMacroSnapshot {
    /// Returns the effective candidates in deterministic collection order.
    #[must_use]
    pub fn candidates(&self) -> &[DependencyMacroCandidate] {
        &self.candidates
    }

    /// Returns `true` when no dependency macro source was selected.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.candidates.is_empty()
    }
}

/// Returns the deterministically ordered dependency macro source snapshot.
///
/// Candidate selection is kept here beside registry loading so package
/// clients do not duplicate the authoritative dependency and marker policy.
/// This function does not preprocess or execute macros.
pub fn dependency_macro_sources_from_session(
    session: &ResolvedPackageSession,
    cancellation: &CancellationToken,
) -> Result<Vec<DependencyMacroSource>, NwpkgError> {
    select_dependency_macro_sources(session, cancellation)
}

/// Collects dependency macros from the session's source snapshot. Expands
/// includes and object defines and skips duplicate sources. The result can
/// outlive the session.
pub fn dependency_macro_snapshot_from_session(
    session: &ResolvedPackageSession,
    cancellation: &CancellationToken,
) -> Result<DependencyMacroSnapshot, NwpkgError> {
    check_macro_cancellation(cancellation)?;
    let resolver = dependency_macro_resolver(session)?;
    let candidates = select_dependency_macro_sources(session, cancellation)?;
    let mut processed = HashSet::new();
    let mut snapshot = DependencyMacroSnapshot::default();

    for candidate in candidates {
        cancellation
            .check()
            .map_err(|error| NwpkgError::new(NwpkgErrorKind::Cancelled, error.to_string()))?;
        let path = candidate.path;
        let canonical = canonicalize_with_missing_suffix(&path).map_err(|error| {
            NwpkgError::at(
                NwpkgErrorKind::Io,
                &path,
                format!("failed to resolve compiler macro source path: {error}"),
            )
        })?;
        if processed.contains(&canonical) {
            continue;
        }
        let source_name = canonical.to_str().ok_or_else(|| {
            NwpkgError::at(
                NwpkgErrorKind::Validation,
                &canonical,
                "compiler macro source path is not UTF-8",
            )
        })?;
        let bundle = load_source_bundle_with_cancellation(
            &resolver,
            source_name,
            SourceLoadOptions::default(),
            cancellation,
        )
        .map_err(|error| {
            let kind = if cancellation.is_cancelled() {
                NwpkgErrorKind::Cancelled
            } else {
                NwpkgErrorKind::Validation
            };
            NwpkgError::at(
                kind,
                &canonical,
                format!("failed to load compiler macro source: {error}"),
            )
        })?;
        mark_bundle_sources_processed(&resolver, &bundle, &mut processed)?;
        let preprocessed_tokens =
            nwscript::extension::expand_source_defines_with_cancellation(&bundle, cancellation)
                .map_err(|error| {
                    NwpkgError::at(
                        if cancellation.is_cancelled() {
                            NwpkgErrorKind::Cancelled
                        } else {
                            NwpkgErrorKind::Validation
                        },
                        &canonical,
                        format_macro_error(&canonical, &bundle, &error),
                    )
                })?;
        snapshot.candidates.push(DependencyMacroCandidate {
            path: canonical,
            bundle,
            preprocessed_tokens,
        });
    }

    Ok(snapshot)
}

/// Registers `proc_macro!` and `macro_rules!` exports from direct and
/// transitive include dependencies. The loader identifies macros by syntax and
/// expands includes and object defines before registration.
///
/// # Errors
///
/// Returns an error if dependency resolution, reading or preprocessing fails, a
/// macro is invalid, or two packages export the same path.
pub fn load_dependency_macro_registry(input: &Path) -> Result<MacroRegistry, NwpkgError> {
    let cancellation = CancellationToken::new();
    let session = ResolvedPackageSession::open(input, &Default::default(), &cancellation)?
        .ok_or_else(|| {
            NwpkgError::at(NwpkgErrorKind::NotFound, input, "no owning nwpkg project")
        })?;
    load_dependency_macro_registry_from_session(&session, &cancellation)
}

/// Loads dependency-provided macros from an already resolved package session.
///
/// # Errors
///
/// Returns a package, source, cancellation, or macro-definition diagnostic.
pub fn load_dependency_macro_registry_from_session(
    session: &ResolvedPackageSession,
    cancellation: &CancellationToken,
) -> Result<MacroRegistry, NwpkgError> {
    let snapshot = dependency_macro_snapshot_from_session(session, cancellation)?;
    dependency_macro_registry_from_snapshot(&snapshot, cancellation)
}

/// Rebuilds the registry from `snapshot` without reading files or reopening the
/// session. `nwscript` registers builtins. This step adds dependency macros
/// using the same checks as the session loader.
pub fn dependency_macro_registry_from_snapshot(
    snapshot: &DependencyMacroSnapshot,
    cancellation: &CancellationToken,
) -> Result<MacroRegistry, NwpkgError> {
    check_macro_cancellation(cancellation)?;
    let mut registry = nwscript::extension::default_macro_registry().map_err(|error| {
        NwpkgError::new(
            NwpkgErrorKind::Validation,
            format!("failed to register built-in compiler macros: {error}"),
        )
    })?;

    for candidate in snapshot.candidates() {
        cancellation
            .check()
            .map_err(|error| NwpkgError::new(NwpkgErrorKind::Cancelled, error.to_string()))?;
        collect_preprocessed_macro_tokens(
            &candidate.path,
            &candidate.bundle,
            &candidate.preprocessed_tokens,
            &mut registry,
            cancellation,
        )?;
    }
    Ok(registry)
}

fn select_dependency_macro_sources(
    session: &ResolvedPackageSession,
    cancellation: &CancellationToken,
) -> Result<Vec<DependencyMacroSource>, NwpkgError> {
    check_macro_cancellation(cancellation)?;
    let mut candidates = Vec::new();
    for (path, bytes) in session.sources() {
        cancellation
            .check()
            .map_err(|error| NwpkgError::new(NwpkgErrorKind::Cancelled, error.to_string()))?;
        let belongs_to_dependency = session
            .dependencies()
            .iter()
            .any(|dependency| path.starts_with(&dependency.source_root));
        let is_nss = path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("nss"));
        if belongs_to_dependency && is_nss && contains_macro_definition_marker(bytes) {
            candidates.push(DependencyMacroSource {
                path:  path.clone(),
                bytes: bytes.to_vec(),
            });
        }
    }
    candidates.sort_by(|left, right| {
        left.path
            .to_string_lossy()
            .to_ascii_lowercase()
            .cmp(&right.path.to_string_lossy().to_ascii_lowercase())
            .then_with(|| left.path.cmp(&right.path))
    });
    candidates.dedup_by(|left, right| left.path == right.path);
    Ok(candidates)
}

fn check_macro_cancellation(cancellation: &CancellationToken) -> Result<(), NwpkgError> {
    cancellation
        .check()
        .map_err(|error| NwpkgError::new(NwpkgErrorKind::Cancelled, error.to_string()))
}

fn dependency_macro_resolver(
    session: &ResolvedPackageSession,
) -> Result<FileSystemScriptResolver, NwpkgError> {
    let mut resolver = FileSystemScriptResolver::new();
    for dependency in session.dependencies() {
        resolver
            .add_root(&dependency.source_root)
            .map_err(|error| {
                NwpkgError::at(
                    NwpkgErrorKind::Validation,
                    &dependency.source_root,
                    error.to_string(),
                )
            })?;
    }
    for (path, contents) in session.sources() {
        resolver
            .add_shared_overlay_if_in_scope(path, std::sync::Arc::clone(contents))
            .map_err(|error| NwpkgError::at(NwpkgErrorKind::Validation, path, error.to_string()))?;
    }
    Ok(resolver)
}

fn contains_macro_definition_marker(bytes: &[u8]) -> bool {
    [b"proc_macro".as_slice(), b"macro_rules".as_slice()]
        .iter()
        .any(|marker| bytes.windows(marker.len()).any(|window| window == *marker))
}

fn mark_bundle_sources_processed(
    resolver: &FileSystemScriptResolver,
    bundle: &SourceBundle,
    processed: &mut HashSet<PathBuf>,
) -> Result<(), NwpkgError> {
    for source in bundle.source_map.iter() {
        let path = Path::new(&source.name);
        let resolved = if path.is_absolute() {
            Some(path.to_path_buf())
        } else {
            resolver
                .resolve_script_path(&source.name)
                .map_err(|error| {
                    NwpkgError::at(NwpkgErrorKind::Validation, path, error.to_string())
                })?
        };
        if let Some(path) = resolved {
            let canonical = canonicalize_with_missing_suffix(&path).map_err(|error| {
                NwpkgError::at(
                    NwpkgErrorKind::Io,
                    &path,
                    format!("failed to resolve compiler macro source: {error}"),
                )
            })?;
            processed.insert(canonical);
        }
    }
    Ok(())
}

fn collect_preprocessed_macro_tokens(
    path: &Path,
    bundle: &SourceBundle,
    preprocessed_tokens: &[nwscript::compiler::Token],
    registry: &mut MacroRegistry,
    cancellation: &CancellationToken,
) -> Result<(), NwpkgError> {
    let mut stream = NwTokenStream::from_tokens_with_limits_and_cancellation(
        preprocessed_tokens,
        bundle.resource_limits,
        Some(cancellation),
    )
    .map_err(|error| {
        NwpkgError::at(
            if cancellation.is_cancelled() {
                NwpkgErrorKind::Cancelled
            } else {
                NwpkgErrorKind::Validation
            },
            path,
            format_macro_error(path, bundle, &ExpansionError::Macro(error.into())),
        )
    })?;
    collect_nwscript_macros_with_cancellation(&mut stream, registry, cancellation).map_err(
        |error| {
            NwpkgError::at(
                if cancellation.is_cancelled() {
                    NwpkgErrorKind::Cancelled
                } else {
                    NwpkgErrorKind::Validation
                },
                path,
                format_macro_error(path, bundle, &ExpansionError::Macro(error)),
            )
        },
    )?;
    collect_declarative_macros_with_cancellation(&mut stream, registry, cancellation).map_err(
        |error| {
            NwpkgError::at(
                if cancellation.is_cancelled() {
                    NwpkgErrorKind::Cancelled
                } else {
                    NwpkgErrorKind::Validation
                },
                path,
                format_macro_error(path, bundle, &ExpansionError::Macro(error)),
            )
        },
    )?;
    Ok(())
}

fn format_macro_error(path: &Path, bundle: &SourceBundle, error: &ExpansionError) -> String {
    let location = match error {
        ExpansionError::Include(nwscript::compiler::IncludeError::Lex(error)) => Some(error.span),
        ExpansionError::Macro(error) => error.span,
        ExpansionError::Include(
            nwscript::compiler::IncludeError::Cancelled(_)
            | nwscript::compiler::IncludeError::Source(_),
        ) => None,
        ExpansionError::Extension {
            span, ..
        } => Some(*span),
    }
    .and_then(|span| {
        let source = bundle.source_map.get(span.source_id)?;
        let location = source.location(span.start)?;
        Some(format!(
            "{}:{}:{}",
            source.name, location.line, location.column
        ))
    });
    match location {
        Some(location) => format!("failed to load compiler macros at {location}: {error}"),
        None => format!(
            "failed to load compiler macros from {}: {error}",
            path.display()
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeMap,
        fs,
        path::{Path, PathBuf},
        time::{SystemTime, UNIX_EPOCH},
    };

    use nwscript::{
        CancellationToken,
        compiler::{SourceId, Span, lex_text},
        extension::{
            MacroExpansionOptions, NwTokenStream, expand_registered_macro, render_nwscript_tokens,
        },
    };

    use super::{
        dependency_macro_registry_from_snapshot, dependency_macro_snapshot_from_session,
        load_dependency_macro_registry,
    };
    use crate::ResolvedPackageSession;

    fn test_root(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock before unix epoch")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("nwnrs-package-macros-{name}-{nonce}"));
        fs::create_dir_all(&root).expect("create macro test root");
        root
    }

    fn write_manifest(root: &Path, name: &str, kind: &str, dependencies: &str) {
        fs::write(
            root.join("nwpkg.toml"),
            format!(
                "[project]\nname = {name:?}\nkind = {kind:?}\n\n[source]\npath = \
                 \".\"\n{dependencies}"
            ),
        )
        .expect("write macro fixture manifest");
    }

    #[test]
    fn event_family_is_not_a_registered_language_macro() {
        let registry = nwscript::extension::default_macro_registry()
            .expect("register built-in language macros");
        let error = expand_registered_macro(
            &registry,
            "nwnrs::event_family",
            NwTokenStream::new(),
            Span::new(SourceId::new(0), 0, 0),
            MacroExpansionOptions::default(),
        )
        .expect_err("event_family must not remain available");
        assert!(error.to_string().contains("unknown macro"));
    }

    #[test]
    fn discovers_arbitrarily_named_package_macros_after_include_preprocessing() {
        let root = test_root("discovery");
        let module = root.join("module");
        let facade = root.join("facade");
        let include = root.join("include");
        fs::create_dir_all(&module).expect("create module");
        fs::create_dir_all(&facade).expect("create facade include");
        fs::create_dir_all(&include).expect("create include");
        write_manifest(
            &module,
            "module",
            "mod",
            "\n[dependencies]\nfacade = { path = \"../facade\" }\n",
        );
        write_manifest(
            &facade,
            "facade",
            "include",
            "\n[dependencies]\nmacros = { path = \"../include\" }\n",
        );
        write_manifest(&include, "macros", "include", "");
        fs::write(include.join("macro_config.nss"), "#define EXPORTED emit\n")
            .expect("write macro config");
        fs::write(
            include.join("compiler_extensions.nss"),
            r#"
                #include "macro_config"

                proc_macro! fixture::EXPORTED {
                    tokenstream emit(tokenstream input) {
                        return quote! { int GeneratedValue() { return 7; } };
                    }
                }

                macro_rules! package_identity {
                    {$value:ident} => { $value };
                }
            "#,
        )
        .expect("write compiler extensions");

        let registry = load_dependency_macro_registry(&module).expect("load package macros");
        let generated = expand_registered_macro(
            &registry,
            "fixture::emit",
            NwTokenStream::new(),
            Span::new(SourceId::new(0), 0, 0),
            MacroExpansionOptions::default(),
        )
        .expect("expand procedural package macro");
        assert!(render_nwscript_tokens(&generated).contains("GeneratedValue"));

        let tokens =
            lex_text(SourceId::new(0), "package_value").expect("lex declarative macro input");
        let input = NwTokenStream::from_tokens(&tokens).expect("balance declarative macro input");
        let generated = expand_registered_macro(
            &registry,
            "package_identity",
            input,
            Span::new(SourceId::new(0), 0, 0),
            MacroExpansionOptions::default(),
        )
        .expect("expand declarative package macro");
        assert_eq!(render_nwscript_tokens(&generated), "package_value");

        fs::remove_dir_all(root).expect("remove macro test root");
    }

    #[test]
    fn package_session_indexes_unsaved_dependency_macro_sources() {
        let root = test_root("overlay-dependency");
        let module = root.join("module");
        let include = root.join("include");
        fs::create_dir_all(&module).expect("create module");
        fs::create_dir_all(&include).expect("create include");
        write_manifest(
            &module,
            "module",
            "mod",
            "\n[dependencies]\nmacros = { path = \"../include\" }\n",
        );
        write_manifest(&include, "macros", "include", "");

        let overlay_path = include.join("unsaved_macros.nss");
        let overlays = BTreeMap::from([(
            overlay_path,
            br#"macro_rules! overlay_value { {} => { const int OVERLAY_VALUE = 7; } }"#.to_vec(),
        )]);
        let cancellation = CancellationToken::new();
        let session = ResolvedPackageSession::open(&module, &overlays, &cancellation)
            .expect("open package session")
            .expect("package exists");
        let macro_registry =
            super::load_dependency_macro_registry_from_session(&session, &cancellation)
                .expect("load session macros");
        let expanded = expand_registered_macro(
            &macro_registry,
            "overlay_value",
            NwTokenStream::new(),
            Span::new(SourceId::new(0), 0, 0),
            MacroExpansionOptions::default(),
        )
        .expect("expand unsaved dependency macro");

        assert!(
            render_nwscript_tokens(&expanded).contains("OVERLAY_VALUE"),
            "unsaved dependency macro output should be available"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn snapshot_contains_preprocessed_tokens_and_rebuilds_without_filesystem() {
        let root = test_root("snapshot");
        let module = root.join("module");
        let include = root.join("include");
        fs::create_dir_all(&module).expect("create module");
        fs::create_dir_all(&include).expect("create include");
        write_manifest(
            &module,
            "module",
            "mod",
            "\n[dependencies]\nmacros = { path = \"../include\" }\n",
        );
        write_manifest(&include, "macros", "include", "");
        fs::write(include.join("macro_config.nss"), "#define EXPORTED emit\n")
            .expect("write macro config");
        fs::write(
            include.join("compiler_extensions.nss"),
            r#"
                #include "macro_config"
                proc_macro! fixture::EXPORTED {
                    tokenstream emit(tokenstream input) {
                        return quote! { int SnapshotValue() { return 7; } };
                    }
                }
            "#,
        )
        .expect("write macro source");

        let cancellation = CancellationToken::new();
        let session = ResolvedPackageSession::open(&module, &BTreeMap::new(), &cancellation)
            .expect("open package session")
            .expect("package exists");
        let snapshot = dependency_macro_snapshot_from_session(&session, &cancellation)
            .expect("build dependency macro snapshot");
        assert_eq!(snapshot.candidates().len(), 1);
        let candidate = snapshot
            .candidates()
            .first()
            .expect("dependency macro candidate should exist");
        assert_eq!(candidate.bundle.source_map.len(), 2);
        assert!(
            candidate
                .preprocessed_tokens
                .iter()
                .any(|token| token.text == "emit")
        );
        assert!(
            candidate
                .preprocessed_tokens
                .iter()
                .all(|token| token.text != "EXPORTED")
        );

        // All data needed by collection is in the snapshot. Removing the
        // package after snapshot construction must not affect reconstruction.
        fs::remove_dir_all(&root).expect("remove package after snapshot");
        let registry = dependency_macro_registry_from_snapshot(&snapshot, &cancellation)
            .expect("rebuild registry from immutable snapshot");
        let generated = expand_registered_macro(
            &registry,
            "fixture::emit",
            NwTokenStream::new(),
            Span::new(SourceId::new(0), 0, 0),
            MacroExpansionOptions::default(),
        )
        .expect("expand snapshot macro");
        assert!(render_nwscript_tokens(&generated).contains("SnapshotValue"));
    }

    #[test]
    fn snapshot_is_cancellable_before_candidate_discovery() {
        let root = test_root("snapshot-cancelled");
        let module = root.join("module");
        fs::create_dir_all(&module).expect("create module");
        write_manifest(&module, "module", "mod", "");
        let cancellation = CancellationToken::new();
        cancellation.cancel();
        let session =
            ResolvedPackageSession::open(&module, &BTreeMap::new(), &CancellationToken::new())
                .expect("open package session")
                .expect("package exists");
        let error = dependency_macro_snapshot_from_session(&session, &cancellation)
            .expect_err("cancelled snapshot must fail");
        assert_eq!(error.kind(), crate::NwpkgErrorKind::Cancelled);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn rejects_duplicate_macro_paths_across_packages() {
        let root = test_root("duplicate");
        let module = root.join("module");
        let left = root.join("left");
        let right = root.join("right");
        for path in [&module, &left, &right] {
            fs::create_dir_all(path).expect("create package");
        }
        write_manifest(
            &module,
            "module",
            "mod",
            "\n[dependencies]\nleft = { path = \"../left\" }\nright = { path = \"../right\" }\n",
        );
        write_manifest(&left, "left", "include", "");
        write_manifest(&right, "right", "include", "");
        let definition = |entry: &str| {
            format!(
                "proc_macro! shared::duplicate {{ tokenstream duplicate(tokenstream input) {{ \
                 return quote! {{ int {entry}; }}; }} }}"
            )
        };
        fs::write(left.join("left_extensions.nss"), definition("Left")).expect("write left macro");
        fs::write(right.join("right_extensions.nss"), definition("Right"))
            .expect("write right macro");

        let error = match load_dependency_macro_registry(&module) {
            Ok(_registry) => panic!("duplicate macro must be rejected"),
            Err(error) => error,
        };
        assert!(
            error
                .to_string()
                .contains("macro `shared::duplicate` is already defined")
        );

        fs::remove_dir_all(root).expect("remove macro test root");
    }
}
