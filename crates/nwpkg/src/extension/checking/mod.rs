//! Compiler checking, build execution, and diagnostic recovery.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    io::Cursor,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, TryLockError},
    thread,
    time::Duration,
};

use nwscript::compiler;
use nwtypes::{
    install,
    resman::prelude::{CachePolicy, ResMan, ResRef, ResType},
};
use serde::Serialize;
use tracing::instrument;

use super::LanguageResult;
use crate as nwpkg;

mod model;

pub use model::{
    CompileCommandOptions, CompileScriptOptions, CompileScriptOutcome, DEFAULT_OPTIMIZATION,
    NwScriptCheckOptions, SharedInstallResMan,
};

/// The canonical vanilla `nwscript.nss` resource shipped with the game.
///
/// Unlike ordinary NSS lookup, this reserved compiler input is always read
/// from the installation's base `ovr` resource layer. Workspace files,
/// package sources, and user override directories cannot replace it.
#[derive(Clone, Debug)]
pub struct VanillaNwscriptResource {
    install_root: PathBuf,
    bytes:        Arc<[u8]>,
}

impl VanillaNwscriptResource {
    /// Canonical game installation that owns this resource.
    #[must_use]
    pub fn install_root(&self) -> &Path {
        &self.install_root
    }

    /// Exact Windows-1252 source bytes exposed by the game resource layer.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DiagnosticFormat {
    Text,
    Json,
}

fn utf8_path(path: &Path, label: &str) -> Result<String, String> {
    path.to_str().map(str::to_string).ok_or_else(|| {
        format!(
            "{label} must be a valid UTF-8 path: {}",
            nwscript::physical_path_display(path)
        )
    })
}

fn langspec_script_name(path: Option<&Path>) -> Result<String, String> {
    let Some(path) = path else {
        return Ok(compiler::DEFAULT_LANGSPEC_SCRIPT_NAME.to_string());
    };
    path.file_stem()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .ok_or_else(|| {
            format!(
                "langspec must have a valid UTF-8 resource name: {}",
                nwscript::physical_path_display(path)
            )
        })
}

impl DiagnosticFormat {
    fn parse(value: &str) -> Result<Self, String> {
        match value.to_ascii_lowercase().as_str() {
            "text" => Ok(Self::Text),
            "json" => Ok(Self::Json),
            _ => Err(format!(
                "unsupported diagnostic format {value:?}; expected text or json"
            )),
        }
    }
}

#[derive(Serialize)]
struct JsonCompileDiagnostic<'entry> {
    kind:         &'static str,
    severity:     &'static str,
    input:        &'entry Path,
    code:         Option<i32>,
    message:      &'entry str,
    file:         Option<&'entry str>,
    start_line:   Option<usize>,
    start_column: Option<usize>,
    end_line:     Option<usize>,
    end_column:   Option<usize>,
}

#[derive(Serialize)]
struct JsonCompileSummary {
    kind:      &'static str,
    compiled:  usize,
    validated: usize,
    failed:    usize,
    simulated: bool,
}

fn parse_optimization_level(value: &str) -> Result<compiler::OptimizationLevel, String> {
    match value.to_ascii_uppercase().as_str() {
        "O0" => Ok(compiler::OptimizationLevel::O0),
        "O1" => Ok(compiler::OptimizationLevel::O1),
        "O2" => Ok(compiler::OptimizationLevel::O2),
        "O3" => Ok(compiler::OptimizationLevel::O3),
        _ => Err(format!("unsupported optimization level: {value}")),
    }
}

fn parse_graphviz_format(value: &str) -> Result<compiler::GraphvizOutputFormat, String> {
    match value.to_ascii_lowercase().as_str() {
        "dot" => Ok(compiler::GraphvizOutputFormat::Dot),
        "svg" => Ok(compiler::GraphvizOutputFormat::Svg),
        "png" => Ok(compiler::GraphvizOutputFormat::Png),
        "pdf" => Ok(compiler::GraphvizOutputFormat::Pdf),
        _ => Err(format!(
            "unsupported Graphviz format {value:?}; expected svg, png, pdf, or dot"
        )),
    }
}

fn write_stdout_line(line: &str) -> Result<(), String> {
    use std::io::Write as _;

    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    lock.write_all(line.as_bytes())
        .and_then(|()| lock.write_all(b"\n"))
        .map_err(|error| format!("failed to write compiler output: {error}"))
}

/// Parses an optimization preset or explicit optimization flag list.
pub fn parse_optimizations(
    preset: &str,
    individual: &[String],
) -> LanguageResult<compiler::OptimizationFlags> {
    if individual.is_empty() {
        return Ok(parse_optimization_level(preset)?.into());
    }

    let mut flags = compiler::OptimizationFlags::O0;
    for value in individual {
        let flag = match value.to_ascii_lowercase().replace('_', "-").as_str() {
            "remove-dead-code" | "dead-code" => compiler::OptimizationFlag::RemoveDeadCode,
            "meld-instructions" | "meld" => compiler::OptimizationFlag::MeldInstructions,
            "remove-dead-branches" | "dead-branches" => {
                compiler::OptimizationFlag::RemoveDeadBranches
            }
            _ => {
                return Err(format!(
                    "unsupported optimization flag {value:?}; expected remove-dead-code, \
                     meld-instructions, or remove-dead-branches"
                )
                .into());
            }
        };
        flags |= flag;
    }
    Ok(flags)
}

/// Compiles one NWScript source file and requires compiled artifacts.
pub fn compile_script_file(
    input: &Path,
    options: &CompileScriptOptions,
) -> LanguageResult<compiler::CompileArtifacts> {
    match compile_script_file_outcome(input, options, false, &BTreeMap::new())? {
        CompileScriptOutcome::Compiled(artifacts) => Ok(artifacts),
        CompileScriptOutcome::ValidatedInclude => Err(format!(
            "failed to compile {}: script did not define an entrypoint",
            input.display()
        )
        .into()),
    }
}

/// Compiles one executable NWScript source or fully validates an include-only
/// source without emitting an artifact.
pub fn compile_script_file_allowing_include(
    input: &Path,
    options: &CompileScriptOptions,
    allow_include_only: bool,
) -> LanguageResult<CompileScriptOutcome> {
    Ok(compile_script_file_outcome(
        input,
        options,
        allow_include_only,
        &BTreeMap::new(),
    )?)
}

/// Failure from the extended frontend while compiling one source.
///
/// Language lowering diagnostics retain their backend-compatible shape so the
/// batch checker and language service can preserve the stable extension code
/// and authored source range instead of flattening the error into a string.
#[derive(Debug)]
enum ExtendedCompileError {
    Message(String),
    Diagnostic(Box<compiler::CompilerDiagnostic>),
}

impl ExtendedCompileError {
    fn into_diagnostic(self) -> Option<compiler::CompilerDiagnostic> {
        match self {
            Self::Diagnostic(diagnostic) => Some(*diagnostic),
            Self::Message(_) => None,
        }
    }
}

impl fmt::Display for ExtendedCompileError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Message(message) => formatter.write_str(message),
            Self::Diagnostic(diagnostic) => formatter.write_str(&diagnostic.message),
        }
    }
}

impl From<String> for ExtendedCompileError {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}

fn compile_script_file_outcome(
    input: &Path,
    options: &CompileScriptOptions,
    allow_include_only: bool,
    source_overlays: &BTreeMap<PathBuf, Vec<u8>>,
) -> Result<CompileScriptOutcome, String> {
    compile_script_file_details(input, options, allow_include_only, source_overlays, false)
        .map(|(outcome, _graphviz)| outcome)
        .map_err(|error| error.to_string())
}

fn compile_script_file_details(
    input: &Path,
    options: &CompileScriptOptions,
    allow_include_only: bool,
    source_overlays: &BTreeMap<PathBuf, Vec<u8>>,
    emit_graphviz: bool,
) -> Result<(CompileScriptOutcome, Option<String>), ExtendedCompileError> {
    compile_script_file_details_with_session(
        input,
        options,
        allow_include_only,
        source_overlays,
        emit_graphviz,
        None,
    )
}

fn compile_script_file_details_with_session(
    input: &Path,
    options: &CompileScriptOptions,
    allow_include_only: bool,
    source_overlays: &BTreeMap<PathBuf, Vec<u8>>,
    emit_graphviz: bool,
    resolved_session: Option<&nwpkg::ResolvedPackageSession>,
) -> Result<(CompileScriptOutcome, Option<String>), ExtendedCompileError> {
    if !input.is_file() {
        return Err(format!("input source does not exist: {}", input.display()).into());
    }
    let input = std::fs::canonicalize(input).map_err(|error| {
        format!(
            "failed to resolve input source {}: {error}",
            input.display()
        )
    })?;
    let input = input.as_path();

    if let Some(langspec) = options.langspec.as_deref()
        && !langspec.is_file()
    {
        return Err(format!("langspec file does not exist: {}", langspec.display()).into());
    }

    let cancellation = nwscript::CancellationToken::new();
    let owned_session = if resolved_session.is_none() {
        nwpkg::ResolvedPackageSession::open(input, source_overlays, &cancellation)
            .map_err(|error| error.to_string())?
    } else {
        None
    };
    let package_session = resolved_session.or(owned_session.as_ref());
    let mut resolver = compiler::FileSystemScriptResolver::new();
    for root in script_search_roots(input, &options.include_dirs) {
        resolver.add_root(root).map_err(|error| error.to_string())?;
    }
    if let Some(session) = &package_session {
        resolver
            .add_root(session.source_root())
            .map_err(|error| error.to_string())?;
        for dependency in session.dependencies() {
            resolver
                .add_root(&dependency.source_root)
                .map_err(|error| error.to_string())?;
        }
    }
    if let Some(session) = package_session {
        // The workspace check has already resolved this immutable package
        // snapshot with the caller's overlay and dependency configuration.
        // Install the complete snapshot after its roots so the fallback sees
        // exactly the same source graph as the strict batch pass.
        for (path, contents) in session.sources() {
            resolver
                .add_shared_overlay(path, Arc::clone(contents))
                .map_err(|error| error.to_string())?;
        }
    } else {
        for (path, contents) in source_overlays {
            resolver
                .add_overlay_if_in_scope(path.clone(), contents.clone())
                .map_err(|error| error.to_string())?;
        }
    }
    let host = LanguageCompilerHost {
        resolver,
        install_resman: options.install_resman.clone(),
        overlay: None,
    };
    let langspec_script_name = langspec_script_name(options.langspec.as_deref())?;
    let input_name = utf8_path(input, "NWScript input")?;
    let driver_options = compiler::CompilerDriverOptions {
        session: compiler::CompilerSessionOptions {
            langspec_script_name,
            compile: compiler::CompileOptions {
                semantic:      compiler::SemanticOptions {
                    require_entrypoint:       !options.no_entrypoint_check,
                    allow_conditional_script: true,
                },
                optimizations: options.optimizations,
            },
            source_load: compiler::SourceLoadOptions {
                max_include_depth: options.max_include_depth,
                ..compiler::SourceLoadOptions::default()
            },
            emit_debug: options.debug,
        },
        output_alias: input
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("scriptout")
            .to_string(),
        validate_include_only: allow_include_only,
        emit_graphviz,
        ..compiler::CompilerDriverOptions::default()
    };

    let mut registry = match package_session.as_ref() {
        Some(session) => super::compiler_macros::load_dependency_macro_registry_from_session(
            session,
            &cancellation,
        )
        .map_err(|error| error.to_string())?,
        None => nwscript::extension::default_macro_registry().map_err(|error| error.to_string())?,
    };
    let (artifacts, has_entrypoint, graphviz) =
        compile_extended_source(&host, &input_name, &driver_options, &mut registry)?;
    if allow_include_only && !has_entrypoint {
        return Ok((CompileScriptOutcome::ValidatedInclude, graphviz));
    }
    Ok((CompileScriptOutcome::Compiled(artifacts), graphviz))
}

/// Compiles a generated NWScript source against explicit include roots.
pub fn compile_generated_script(
    source_name: &str,
    source: &[u8],
    include_dirs: &[PathBuf],
    options: &CompileScriptOptions,
    package_session: Option<&nwpkg::ResolvedPackageSession>,
) -> LanguageResult<compiler::CompileArtifacts> {
    let mut resolver = compiler::FileSystemScriptResolver::new();
    for root in include_dirs.iter().chain(&options.include_dirs) {
        resolver.add_root(root).map_err(|error| error.to_string())?;
    }
    if let Some(session) = package_session {
        resolver
            .add_root(session.source_root())
            .map_err(|error| error.to_string())?;
        for dependency in session.dependencies() {
            resolver
                .add_root(&dependency.source_root)
                .map_err(|error| error.to_string())?;
        }
        for (path, contents) in session.sources() {
            resolver
                .add_shared_overlay(path, Arc::clone(contents))
                .map_err(|error| error.to_string())?;
        }
    }
    let logical_name = format!("{source_name}.nss");
    let host = LanguageCompilerHost {
        resolver,
        install_resman: options.install_resman.clone(),
        overlay: Some((logical_name.clone(), source.to_vec())),
    };
    let langspec_script_name = langspec_script_name(options.langspec.as_deref())?;
    let driver_options = compiler::CompilerDriverOptions {
        session: compiler::CompilerSessionOptions {
            langspec_script_name,
            compile: compiler::CompileOptions {
                semantic:      compiler::SemanticOptions {
                    require_entrypoint:       true,
                    allow_conditional_script: true,
                },
                optimizations: options.optimizations,
            },
            source_load: compiler::SourceLoadOptions {
                max_include_depth: options.max_include_depth,
                ..compiler::SourceLoadOptions::default()
            },
            emit_debug: options.debug,
        },
        output_alias: source_name.to_string(),
        ..compiler::CompilerDriverOptions::default()
    };
    let cancellation = nwscript::CancellationToken::new();
    let mut registry = match package_session {
        Some(session) => super::compiler_macros::load_dependency_macro_registry_from_session(
            session,
            &cancellation,
        )
        .map_err(|error| error.to_string())?,
        None => nwscript::extension::default_macro_registry().map_err(|error| error.to_string())?,
    };
    compile_extended_source(&host, &logical_name, &driver_options, &mut registry)
        .map(|(artifacts, _, _)| artifacts)
        .map_err(|error| error.to_string())
        .map_err(Into::into)
}

fn expansion_compile_error<R>(
    error: super::ExpansionError,
    host: &R,
    bundle: &compiler::SourceBundle,
    logical_name: &str,
) -> ExtendedCompileError
where
    R: compiler::ScriptResolver + ?Sized,
{
    match error {
        super::ExpansionError::Extension {
            span,
            code,
            message,
        } => ExtendedCompileError::Diagnostic(Box::new(language_extension_diagnostic(
            host,
            bundle,
            logical_name,
            span,
            code,
            message,
        ))),
        error => ExtendedCompileError::Message(format!("failed to expand {logical_name}: {error}")),
    }
}

fn language_extension_diagnostic<R>(
    host: &R,
    bundle: &compiler::SourceBundle,
    logical_name: &str,
    span: compiler::Span,
    code: super::LanguageExtensionDiagnosticCode,
    message: String,
) -> compiler::CompilerDiagnostic
where
    R: compiler::ScriptResolver + ?Sized,
{
    let mut diagnostic = compiler::CompilerDiagnostic {
        code: Some(code.code()),
        message,
        file: Some(logical_name.to_string()),
        source: Some(compiler::ScriptSourceOrigin::Virtual(format!(
            "nwnrs-source:{logical_name}"
        ))),
        start_line: None,
        start_column: None,
        end_line: None,
        end_column: None,
        start_offset: None,
        end_offset: None,
        source_bytes: None,
    };
    let Some(file) = bundle.source_map.get(span.source_id) else {
        return diagnostic;
    };
    let start_offset = span.start.min(file.len());
    let end_offset = if span.is_empty() {
        span.end.saturating_add(1).min(file.len())
    } else {
        span.end.max(span.start).min(file.len())
    };
    let Some(start) = file.location(start_offset) else {
        return diagnostic;
    };
    let end = file.location(end_offset).unwrap_or(start);
    diagnostic.file = Some(file.name.clone());
    diagnostic.source = host
        .resolve_script_origin(&file.name, compiler::NW_SCRIPT_SOURCE_RES_TYPE)
        .ok()
        .flatten()
        .or_else(|| {
            Some(compiler::ScriptSourceOrigin::Virtual(format!(
                "nwnrs-source:{}",
                file.name
            )))
        });
    diagnostic.start_line = Some(start.line);
    diagnostic.start_column = Some(start.column);
    diagnostic.end_line = Some(end.line);
    diagnostic.end_column = Some(end.column);
    diagnostic.start_offset = Some(start_offset);
    diagnostic.end_offset = Some(end_offset);
    diagnostic.source_bytes = Some(file.contents.clone());
    diagnostic
}

fn compile_extended_source<R>(
    host: &R,
    logical_name: &str,
    options: &compiler::CompilerDriverOptions,
    registry: &mut super::MacroRegistry,
) -> Result<(compiler::CompileArtifacts, bool, Option<String>), ExtendedCompileError>
where
    R: compiler::ScriptResolver + ?Sized,
{
    let langspec = compiler::load_langspec(
        host,
        &options.session.langspec_script_name,
        options.session.source_load,
    )
    .map_err(|error| {
        ExtendedCompileError::Message(format!(
            "failed to load NWScript language specification: {error}"
        ))
    })?;
    let bundle = compiler::load_source_bundle(host, logical_name, options.session.source_load)
        .map_err(|error| {
            ExtendedCompileError::Message(format!("failed to load {logical_name}: {error}"))
        })?;
    let lowered =
        super::expand_source_bundle(&bundle, registry, super::MacroExpansionOptions::default())
            .map_err(|error| expansion_compile_error(error, host, &bundle, logical_name))?;
    let generated_symbols = lowered.generated_symbols;
    let script =
        compiler::parse_tokens_with_limits(lowered.tokens, Some(&langspec), bundle.resource_limits)
            .map_err(|error| {
                ExtendedCompileError::Message(format!(
                    "failed to parse expanded {logical_name}: {error}"
                ))
            })?;
    let has_entrypoint = script.items.iter().any(|item| {
        matches!(item, compiler::TopLevelItem::Function(function)
            if function.name.eq_ignore_ascii_case("main")
                || function.name.eq_ignore_ascii_case("StartingConditional"))
    });
    let mut compile_options = options.session.compile;
    if !has_entrypoint && options.validate_include_only {
        compile_options.semantic.require_entrypoint = false;
    }
    let graphviz = options
        .emit_graphviz
        .then(|| compiler::render_script_graphviz(&script, Some(&bundle.source_map)));
    let mut artifacts = compiler::compile_script_with_source_map(
        &script,
        &bundle.source_map,
        bundle.root_id,
        Some(&langspec),
        compile_options,
    )
    .map_err(|error| {
        ExtendedCompileError::Message(format!("failed to compile {logical_name}: {error}"))
    })?;
    if options.session.emit_debug {
        hide_generated_ndb_symbols(&mut artifacts, &generated_symbols)?;
    }
    if !options.session.emit_debug {
        artifacts.ndb = None;
    }
    Ok((artifacts, has_entrypoint, graphviz))
}

/// Hides generated functions and locals from debugger listings after
/// compilation. Bytecode ranges, line mappings, instructions and the vanilla
/// NDB codec stay unchanged.
fn hide_generated_ndb_symbols(
    artifacts: &mut compiler::CompileArtifacts,
    generated_symbols: &BTreeSet<String>,
) -> Result<(), String> {
    let Some(bytes) = artifacts.ndb.take() else {
        return Ok(());
    };
    let mut cursor = Cursor::new(bytes);
    let mut ndb = compiler::read_ndb(&mut cursor)
        .map_err(|error| format!("failed to read compiler NDB for language filtering: {error}"))?;
    let has_generated = ndb
        .functions
        .iter()
        .any(|function| generated_symbols.contains(&function.label))
        || ndb
            .variables
            .iter()
            .any(|variable| generated_symbols.contains(&variable.label));
    if !has_generated {
        artifacts.ndb = Some(cursor.into_inner());
        return Ok(());
    }
    ndb.functions
        .retain(|function| !generated_symbols.contains(&function.label));
    ndb.variables
        .retain(|variable| !generated_symbols.contains(&variable.label));
    let mut filtered = Vec::new();
    compiler::write_ndb(&mut filtered, &ndb)
        .map_err(|error| format!("failed to write filtered language NDB: {error}"))?;
    artifacts.ndb = Some(filtered);
    Ok(())
}

fn script_search_roots(input: &Path, include_dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(parent) = input.parent() {
        roots.push(parent.to_path_buf());
    }
    for dir in include_dirs {
        if !dir.as_os_str().is_empty() && !roots.contains(dir) {
            roots.push(dir.clone());
        }
    }
    roots
}

/// Compiler host backed by filesystem and installation resources.
pub struct LanguageCompilerHost {
    resolver:       compiler::FileSystemScriptResolver,
    install_resman: Option<SharedInstallResMan>,
    overlay:        Option<(String, Vec<u8>)>,
}

impl LanguageCompilerHost {
    /// Creates a host whose filesystem resolver is rooted at a source file.
    pub fn for_source(
        input: &Path,
        include_dirs: &[PathBuf],
        install_resman: Option<SharedInstallResMan>,
    ) -> LanguageResult<Self> {
        let mut resolver = compiler::FileSystemScriptResolver::new();
        for root in script_search_roots(input, include_dirs) {
            resolver.add_root(root).map_err(|error| error.to_string())?;
        }
        Ok(Self {
            resolver,
            install_resman,
            overlay: None,
        })
    }
}

impl compiler::ScriptResolver for LanguageCompilerHost {
    fn resolve_script_origin(
        &self,
        script_name: &str,
        res_type: ResType,
    ) -> Result<Option<compiler::ScriptSourceOrigin>, compiler::SourceError> {
        if res_type == compiler::NW_SCRIPT_SOURCE_RES_TYPE
            && let Some((name, _)) = &self.overlay
            && Path::new(script_name)
                .file_name()
                .is_some_and(|requested| requested.eq_ignore_ascii_case(name))
        {
            return Ok(Some(compiler::ScriptSourceOrigin::Virtual(format!(
                "nwnrs-memory:{name}"
            ))));
        }
        if let Some(origin) = self.resolver.resolve_script_origin(script_name, res_type)? {
            return Ok(Some(origin));
        }
        Ok(self.install_resman.as_ref().map(|_| {
            compiler::ScriptSourceOrigin::Virtual(format!(
                "nwnrs-resource:{}",
                script_name.replace('\\', "/").to_ascii_lowercase()
            ))
        }))
    }

    fn resolve_script_bytes(
        &self,
        script_name: &str,
        res_type: ResType,
    ) -> Result<Option<Vec<u8>>, compiler::SourceError> {
        self.resolve_script_bytes_with_cancellation(
            script_name,
            res_type,
            compiler::CompilerResourceLimits::default().max_source_file_bytes,
            &nwscript::CancellationToken::new(),
        )
    }

    fn resolve_script_bytes_with_cancellation(
        &self,
        script_name: &str,
        res_type: ResType,
        max_bytes: usize,
        cancellation: &nwscript::CancellationToken,
    ) -> Result<Option<Vec<u8>>, compiler::SourceError> {
        cancellation
            .check()
            .map_err(|_error| compiler::SourceError::Cancelled)?;
        if res_type == compiler::NW_SCRIPT_SOURCE_RES_TYPE
            && let Some((name, bytes)) = &self.overlay
            && Path::new(script_name)
                .file_name()
                .is_some_and(|requested| requested.eq_ignore_ascii_case(name))
        {
            if bytes.len() > max_bytes {
                return Err(compiler::SourceError::resource_limit(
                    script_name,
                    format!(
                        "source file contains {} bytes, exceeding configured maximum {max_bytes}",
                        bytes.len()
                    ),
                ));
            }
            let mut copied = Vec::new();
            copied.try_reserve_exact(bytes.len()).map_err(|error| {
                compiler::SourceError::resolver(format!(
                    "failed to reserve source overlay buffer: {error}"
                ))
            })?;
            for chunk in bytes.chunks(1024 * 1024) {
                cancellation
                    .check()
                    .map_err(|_error| compiler::SourceError::Cancelled)?;
                copied.extend_from_slice(chunk);
            }
            return Ok(Some(copied));
        }
        if let Some(bytes) = self.resolver.resolve_script_bytes_with_cancellation(
            script_name,
            res_type,
            max_bytes,
            cancellation,
        )? {
            return Ok(Some(bytes));
        }
        let Some(install_resman) = &self.install_resman else {
            return Ok(None);
        };
        let rr = match compiler_resource_ref(script_name, res_type) {
            Ok(rr) => rr,
            Err(_) => return Ok(None),
        };
        let resource = loop {
            cancellation
                .check()
                .map_err(|_error| compiler::SourceError::Cancelled)?;
            match install_resman.try_lock() {
                Ok(mut resman) => break resman.get(&rr),
                Err(TryLockError::WouldBlock) => thread::sleep(Duration::from_millis(10)),
                Err(TryLockError::Poisoned(error)) => {
                    return Err(compiler::SourceError::resolver(format!(
                        "installation resource manager lock is poisoned: {error}"
                    )));
                }
            }
        };
        let Some(resource) = resource else {
            return Ok(None);
        };
        let expected_size = resource.uncompressed_size();
        if expected_size > max_bytes {
            return Err(compiler::SourceError::resource_limit(
                script_name,
                format!(
                    "installation source declares {expected_size} bytes, exceeding configured \
                     maximum {max_bytes}"
                ),
            ));
        }
        cancellation
            .check()
            .map_err(|_error| compiler::SourceError::Cancelled)?;
        let bytes = resource
            .read_all(CachePolicy::Bypass)
            .map_err(|read_error| compiler::SourceError::resolver(read_error.to_string()))?;
        cancellation
            .check()
            .map_err(|_error| compiler::SourceError::Cancelled)?;
        if bytes.len() > max_bytes {
            return Err(compiler::SourceError::resource_limit(
                script_name,
                format!(
                    "installation source contains {} bytes, exceeding configured maximum \
                     {max_bytes}",
                    bytes.len()
                ),
            ));
        }
        Ok(Some(bytes))
    }
}

fn compiler_resource_ref(
    script_name: &str,
    res_type: ResType,
) -> Result<ResRef, nwtypes::resman::ResRefError> {
    let logical_name = Path::new(script_name)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(script_name);
    let logical_path = Path::new(logical_name);
    let expected_extension = nwtypes::resman::get_res_ext(res_type);
    let resref = if logical_path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case(&expected_extension))
    {
        logical_path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or(logical_name)
    } else {
        logical_name
    };
    ResRef::new(resref, res_type)
}

impl compiler::CompilerHost for LanguageCompilerHost {
    fn resolve_script_bytes(
        &self,
        script_name: &str,
        res_type: ResType,
    ) -> Result<Option<Vec<u8>>, compiler::SourceError> {
        compiler::ScriptResolver::resolve_script_bytes(self, script_name, res_type)
    }

    fn resolve_script_bytes_with_cancellation(
        &self,
        script_name: &str,
        res_type: ResType,
        max_bytes: usize,
        cancellation: &nwscript::CancellationToken,
    ) -> Result<Option<Vec<u8>>, compiler::SourceError> {
        compiler::ScriptResolver::resolve_script_bytes_with_cancellation(
            self,
            script_name,
            res_type,
            max_bytes,
            cancellation,
        )
    }

    fn write_file(
        &mut self,
        _file_name: &str,
        _res_type: ResType,
        _data: &[u8],
        _binary: bool,
    ) -> Result<(), compiler::CompilerHostError> {
        Ok(())
    }

    fn write_graphviz(
        &mut self,
        _file_name: &str,
        _dot: &str,
    ) -> Result<(), compiler::CompilerHostError> {
        Ok(())
    }
}

/// Builds an installation resource manager from optional root overrides.
pub fn build_install_resman(
    root: Option<&Path>,
    user: Option<&Path>,
    language: &str,
    load_ovr: bool,
) -> LanguageResult<Option<SharedInstallResMan>> {
    let explicit = root.is_some() || user.is_some() || load_ovr;
    let root_override = root
        .map(|path| utf8_path(path, "NWN installation root"))
        .transpose()?
        .unwrap_or_default();
    let user_override = user
        .map(|path| utf8_path(path, "NWN user root"))
        .transpose()?
        .unwrap_or_default();
    let root = match install::find_nwnrs_root(&root_override) {
        Ok(root) => root,
        Err(_error) if !explicit => return Ok(None),
        Err(error) => return Err(format!("failed to locate NWN installation: {error}").into()),
    };
    let user = match install::find_user_root(&user_override) {
        Ok(user) => user,
        Err(_error) if !explicit => return Ok(None),
        Err(error) => return Err(format!("failed to locate NWN user directory: {error}").into()),
    };
    let resman = match install::new_default_resman(
        &root,
        &user,
        language,
        64,
        true,
        load_ovr,
        &[],
        &[],
        &[],
        &[],
    ) {
        Ok(resman) => resman,
        Err(_error) if !explicit => return Ok(None),
        Err(error) => {
            return Err(format!(
                "failed to build install resource manager (root={}, user={}): {error}",
                root.display(),
                user.display()
            )
            .into());
        }
    };
    Ok(Some(Arc::new(Mutex::new(resman))))
}

/// Builds a script resolver backed by the configured NWN installation.
pub fn build_install_script_resolver(
    root: Option<&Path>,
    user: Option<&Path>,
    language: &str,
    load_ovr: bool,
) -> LanguageResult<Option<compiler::SharedScriptResolver>> {
    let install_resman = if root.is_none()
        && user.is_none()
        && language.eq_ignore_ascii_case("english")
        && !load_ovr
    {
        autodetected_install_resman()
    } else {
        build_install_resman(root, user, language, load_ovr)?
    };
    Ok(install_resman.map(|install_resman| {
        Arc::new(LanguageCompilerHost {
            resolver:       compiler::FileSystemScriptResolver::new(),
            install_resman: Some(install_resman),
            overlay:        None,
        }) as compiler::SharedScriptResolver
    }))
}

/// Returns the process-wide auto-detected installation resource manager.
pub fn autodetected_install_resman() -> Option<SharedInstallResMan> {
    static INSTALL_RESMAN: OnceLock<Option<SharedInstallResMan>> = OnceLock::new();
    INSTALL_RESMAN
        .get_or_init(|| build_install_resman(None, None, "english", false).unwrap_or(None))
        .clone()
}

/// Returns the process-wide canonical vanilla `nwscript.nss` resource.
///
/// NWScript treats this one script as an implicit compiler language
/// definition. It therefore bypasses project and user source precedence and
/// comes directly from the game's base `ovr` resource layer. Other game NSS
/// resources continue to use normal compiler resolution.
#[must_use]
pub fn autodetected_vanilla_nwscript_resource() -> Option<VanillaNwscriptResource> {
    static VANILLA_NWSCRIPT: OnceLock<Option<VanillaNwscriptResource>> = OnceLock::new();
    VANILLA_NWSCRIPT
        .get_or_init(|| load_vanilla_nwscript_resource().ok().flatten())
        .clone()
}

fn load_vanilla_nwscript_resource() -> LanguageResult<Option<VanillaNwscriptResource>> {
    let root = match install::find_nwnrs_root("") {
        Ok(root) => root,
        Err(_) => return Ok(None),
    };
    let user = match install::find_user_root("") {
        Ok(user) => user,
        Err(_) => return Ok(None),
    };
    load_vanilla_nwscript_resource_from(&root, &user)
}

fn load_vanilla_nwscript_resource_from(
    root: &Path,
    user: &Path,
) -> LanguageResult<Option<VanillaNwscriptResource>> {
    // This deliberately does not load KEY/BIF or user override layers. The
    // game ships its compiler language definition in the installation's base
    // `ovr` resource directory, and that exact source is authoritative.
    let mut resman =
        install::new_default_resman(root, user, "english", 0, false, true, &[], &[], &[], &[])
            .map_err(|error| {
                format!("failed to open the vanilla NWScript resource layer: {error}")
            })?;
    let resref = ResRef::new(
        compiler::DEFAULT_LANGSPEC_SCRIPT_NAME,
        compiler::NW_SCRIPT_SOURCE_RES_TYPE,
    )
    .map_err(|error| format!("failed to identify the vanilla nwscript resource: {error}"))?;
    let Some(resource) = resman.get(&resref) else {
        return Ok(None);
    };
    let bytes = resource
        .read_all(CachePolicy::Bypass)
        .map_err(|error| format!("failed to read the vanilla nwscript resource: {error}"))?;
    Ok(Some(VanillaNwscriptResource {
        install_root: root.canonicalize().unwrap_or_else(|_| root.to_path_buf()),
        bytes:        Arc::from(bytes),
    }))
}

struct CompileEnvironment {
    search_roots:      Vec<PathBuf>,
    fallback_resolver: Option<compiler::SharedScriptResolver>,
    package_sessions:  Vec<nwpkg::ResolvedPackageSession>,
}

fn package_session_for_input<'session>(
    sessions: &'session [nwpkg::ResolvedPackageSession],
    input: &Path,
) -> Option<&'session nwpkg::ResolvedPackageSession> {
    sessions.iter().find(|session| {
        session
            .sources()
            .keys()
            .any(|source| nwscript::physical_sources_equal(source, input))
    })
}

fn compile_environment(
    paths: &[PathBuf],
    include_dirs: &[PathBuf],
    overlays: &BTreeMap<PathBuf, Vec<u8>>,
    cancellation: &nwscript::CancellationToken,
    root: Option<&Path>,
    user: Option<&Path>,
    language: &str,
    load_ovr: bool,
    dependency_configuration: Option<&nwpkg::DependencyResolverConfiguration>,
) -> LanguageResult<CompileEnvironment> {
    let fallback_resolver = build_install_script_resolver(root, user, language, load_ovr)?;
    let mut search_roots = include_dirs.to_vec();
    let mut package_sessions = Vec::new();
    let mut resolved_projects = BTreeSet::new();
    for input in paths {
        cancellation.check().map_err(|error| error.to_string())?;
        let default_dependency_configuration =
            nwpkg::DependencyResolverConfiguration::from_environment();
        let dependency_configuration =
            dependency_configuration.unwrap_or(&default_dependency_configuration);
        let Some(session) =
            nwpkg::ResolvedPackageSession::open_with_workspace_overlays_and_dependency_configuration(
                input,
                overlays,
                cancellation,
                dependency_configuration,
            )?
        else {
            continue;
        };
        if !resolved_projects.insert(session.project_root().to_path_buf()) {
            continue;
        }
        for dependency in session.dependencies() {
            if !search_roots.contains(&dependency.source_root) {
                search_roots.push(dependency.source_root.clone());
            }
        }
        package_sessions.push(session);
    }
    Ok(CompileEnvironment {
        search_roots,
        fallback_resolver,
        package_sessions,
    })
}

/// Checks NWScript files through the same compiler and resource lookup used by
/// the CLI without writing NCS, NDB, or Graphviz artifacts.
///
/// # Errors
///
/// Fails when configuration, project dependency discovery, installation
/// discovery, input collection, or compiler setup fails. Normal per-script
/// compiler failures are returned in the batch report.
pub fn check_nwscript(
    options: &NwScriptCheckOptions,
) -> LanguageResult<compiler::BatchCompileReport> {
    check_nwscript_impl(options, None)
}

/// Checks NWScript inputs with cooperative cancellation across collection,
/// compilation, recovery, and generated event validation.
///
/// # Errors
///
/// Returns the same failures as [`check_nwscript`] plus `operation cancelled`.
pub fn check_nwscript_with_cancellation(
    options: &NwScriptCheckOptions,
    cancellation: &nwscript::CancellationToken,
) -> LanguageResult<compiler::BatchCompileReport> {
    check_nwscript_impl(options, Some(cancellation))
}

fn check_nwscript_impl(
    options: &NwScriptCheckOptions,
    cancellation: Option<&nwscript::CancellationToken>,
) -> LanguageResult<compiler::BatchCompileReport> {
    check_nwscript_cancellation(cancellation)?;
    if !(1..=200).contains(&options.max_include_depth) {
        return Err("maximum include depth must be between 1 and 200".into());
    }
    if !(1..=200).contains(&options.max_diagnostics_per_input) {
        return Err("maximum diagnostics per input must be between 1 and 200".into());
    }
    let optimizations = parse_optimizations(&options.optimization, &options.optimization_flags)?;
    let owned_cancellation = nwscript::CancellationToken::new();
    let effective_cancellation = cancellation.unwrap_or(&owned_cancellation);
    let environment = compile_environment(
        &options.paths,
        &options.include_dirs,
        &options.source_overlays,
        effective_cancellation,
        options.root.as_deref(),
        options.user.as_deref(),
        &options.language,
        options.load_ovr,
        Some(&nwpkg::DependencyResolverConfiguration {
            git_executable: options.git_executable.clone().unwrap_or_else(|| {
                nwpkg::DependencyResolverConfiguration::from_environment().git_executable
            }),
            cache_root:     options.package_cache.clone().unwrap_or_else(|| {
                nwpkg::DependencyResolverConfiguration::from_environment().cache_root
            }),
        }),
    )?;
    let langspec_script_name = langspec_script_name(options.langspec.as_deref())?;
    let batch_options = compiler::BatchCompileOptions {
        driver: compiler::CompilerDriverOptions {
            session: compiler::CompilerSessionOptions {
                langspec_script_name,
                source_load: compiler::SourceLoadOptions {
                    max_include_depth: options.max_include_depth,
                    ..compiler::SourceLoadOptions::default()
                },
                compile: compiler::CompileOptions {
                    semantic: compiler::SemanticOptions {
                        require_entrypoint:       !options.no_entrypoint_check,
                        allow_conditional_script: true,
                    },
                    optimizations,
                },
                emit_debug: false,
            },
            validate_include_only: !options.no_entrypoint_check,
            ..compiler::CompilerDriverOptions::default()
        },
        search_roots: environment.search_roots,
        fallback_resolver: environment.fallback_resolver,
        source_overlays: options.source_overlays.clone(),
        recurse: options.recurse,
        follow_symlinks: options.follow_symlinks,
        continue_on_error: true,
        simulate: true,
        overwrite_existing: true,
        remove_stale_debug: false,
        jobs: options.jobs,
        cancellation: cancellation.cloned(),
        ..compiler::BatchCompileOptions::default()
    };
    let mut report = compiler::compile_paths(&options.paths, &batch_options)
        .map_err(|error| error.to_string())?;
    check_nwscript_cancellation(cancellation)?;
    let extended_options = CompileScriptOptions {
        debug: false,
        no_entrypoint_check: options.no_entrypoint_check,
        langspec: options.langspec.clone(),
        include_dirs: batch_options.search_roots.clone(),
        optimizations,
        max_include_depth: options.max_include_depth,
        install_resman: build_install_resman(
            options.root.as_deref(),
            options.user.as_deref(),
            &options.language,
            options.load_ovr,
        )?,
    };
    for entry in &mut report.entries {
        if entry.status != compiler::BatchCompileStatus::Error {
            continue;
        }
        let package_session =
            package_session_for_input(&environment.package_sessions, &entry.input);
        let outcome = compile_script_file_details_with_session(
            &entry.input,
            &extended_options,
            options.no_entrypoint_check,
            &options.source_overlays,
            false,
            package_session,
        )
        .map(|(outcome, _graphviz)| outcome);
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(error) => {
                let message = error.to_string();
                if let Some(diagnostic) = error.into_diagnostic() {
                    entry.error = Some(diagnostic.message.clone());
                    entry.diagnostic = Some(diagnostic);
                    entry.additional_diagnostics.clear();
                }
                tracing::debug!(input = %entry.input.display(), %message, "extended recheck failed");
                continue;
            }
        };
        report.errors = report.errors.saturating_sub(1);
        match outcome {
            CompileScriptOutcome::Compiled(_) => {
                entry.status = compiler::BatchCompileStatus::Success;
                report.successes += 1;
            }
            CompileScriptOutcome::ValidatedInclude => {
                entry.status = compiler::BatchCompileStatus::Validated;
                report.validated += 1;
            }
        }
        entry.error = None;
        entry.diagnostic = None;
        entry.additional_diagnostics.clear();
    }
    recover_additional_diagnostics(
        &mut report,
        &batch_options,
        options.max_diagnostics_per_input,
    )?;
    for session in environment.package_sessions {
        check_nwscript_cancellation(cancellation)?;
        let project_root = session.project_root().to_path_buf();
        match super::generate_event_dispatcher_from_session_with_cancellation(
            &session,
            effective_cancellation,
        ) {
            Ok(Some(dispatcher)) => {
                if let Some(diagnostic) = check_generated_event_dispatcher(
                    &dispatcher,
                    &session,
                    &batch_options.driver,
                    &batch_options.search_roots,
                    batch_options.fallback_resolver.as_ref(),
                    session.overlays(),
                    effective_cancellation,
                ) {
                    append_project_diagnostic(&mut report, &project_root, diagnostic);
                }
            }
            Ok(None) => {}
            Err(diagnostic) => {
                append_project_diagnostic(&mut report, &project_root, *diagnostic);
            }
        }
    }
    Ok(report)
}

fn check_nwscript_cancellation(
    cancellation: Option<&nwscript::CancellationToken>,
) -> Result<(), String> {
    cancellation.map_or(Ok(()), |cancellation| {
        cancellation.check().map_err(|error| error.to_string())
    })
}

/// Removes project roots that are already transitive include dependencies of
/// another requested root.
///
/// # Errors
///
/// Fails when a root's local package dependency graph is invalid.
pub fn deduplicate_nwscript_project_roots(roots: &[PathBuf]) -> LanguageResult<Vec<PathBuf>> {
    let mut normalized = Vec::new();
    for root in roots {
        let path = root.canonicalize().unwrap_or_else(|_| root.clone());
        if !normalized.contains(&path) {
            normalized.push(path);
        }
    }
    let mut dependencies = BTreeSet::new();
    let cancellation = nwscript::CancellationToken::new();
    for root in &normalized {
        if let Some(session) =
            nwpkg::ResolvedPackageSession::open(root, &BTreeMap::new(), &cancellation)?
        {
            dependencies.extend(
                session
                    .dependencies()
                    .iter()
                    .map(|dependency| dependency.package_root.clone()),
            );
        }
    }
    Ok(normalized
        .into_iter()
        .filter(|root| !dependencies.contains(root))
        .collect())
}

/// Returns project and transitive local dependency directories whose NSS or
/// manifest changes can affect the requested inputs.
///
/// # Errors
///
/// Fails when project discovery or a local dependency graph is invalid.
pub fn nwscript_watch_roots(inputs: &[PathBuf]) -> LanguageResult<Vec<PathBuf>> {
    let mut roots = Vec::new();
    let cancellation = nwscript::CancellationToken::new();
    for input in inputs {
        if let Some(session) =
            nwpkg::ResolvedPackageSession::open(input, &BTreeMap::new(), &cancellation)?
        {
            let project_root = session.project_root().to_path_buf();
            if !roots.contains(&project_root) {
                roots.push(project_root);
            }
            for dependency in session.dependencies() {
                if !roots.contains(&dependency.package_root) {
                    roots.push(dependency.package_root.clone());
                }
            }
        }
    }
    Ok(roots)
}

fn recover_additional_diagnostics(
    report: &mut compiler::BatchCompileReport,
    batch_options: &compiler::BatchCompileOptions,
    maximum: usize,
) -> Result<(), String> {
    for entry in &mut report.entries {
        if entry.status != compiler::BatchCompileStatus::Error || !entry.input.is_file() {
            continue;
        }
        let Some(mut diagnostic) = entry.diagnostic.clone() else {
            continue;
        };
        let mut overlays = batch_options.source_overlays.clone();
        let mut seen = BTreeSet::from([diagnostic_identity(&diagnostic)]);
        let mut masked_ranges = BTreeMap::<PathBuf, Vec<(usize, usize)>>::new();

        while seen.len() < maximum {
            let Some((source_path, masked_range)) =
                mask_failed_source(&entry.input, &diagnostic, batch_options, &mut overlays)?
            else {
                break;
            };
            masked_ranges
                .entry(source_path)
                .or_default()
                .push(masked_range);

            let mut recovery_options = batch_options.clone();
            recovery_options.source_overlays.clone_from(&overlays);
            recovery_options.recurse = false;
            recovery_options.follow_symlinks = false;
            recovery_options.jobs = Some(1);
            recovery_options.continue_on_error = true;
            let recovery =
                compiler::compile_paths(std::slice::from_ref(&entry.input), &recovery_options)
                    .map_err(|error| error.to_string())?;
            let Some(next) = recovery
                .entries
                .into_iter()
                .find_map(|candidate| candidate.diagnostic)
            else {
                break;
            };
            let identity = diagnostic_identity(&next);
            if !seen.insert(identity)
                || diagnostic_overlaps_masked_source(
                    &entry.input,
                    &next,
                    batch_options,
                    &masked_ranges,
                )?
            {
                break;
            }
            entry.additional_diagnostics.push(next.clone());
            diagnostic = next;
        }
    }
    Ok(())
}

fn diagnostic_identity(
    diagnostic: &compiler::CompilerDiagnostic,
) -> (
    Option<String>,
    Option<usize>,
    Option<usize>,
    Option<i32>,
    String,
) {
    (
        diagnostic.file.clone(),
        diagnostic.start_line,
        diagnostic.start_column,
        diagnostic.code,
        diagnostic.message.clone(),
    )
}

type SourceByteRange = (usize, usize);
type MaskedSource = (PathBuf, SourceByteRange);

fn diagnostic_overlaps_masked_source(
    input: &Path,
    diagnostic: &compiler::CompilerDiagnostic,
    options: &compiler::BatchCompileOptions,
    masked: &BTreeMap<PathBuf, Vec<(usize, usize)>>,
) -> Result<bool, String> {
    let Some(path) = diagnostic_source_path(input, diagnostic, options) else {
        return Ok(false);
    };
    let Some(source) = source_contents(&path, &options.source_overlays)? else {
        return Ok(false);
    };
    let Some((start, end)) = diagnostic_byte_range(&source, diagnostic) else {
        return Ok(false);
    };
    Ok(masked.get(&path).is_some_and(|ranges| {
        ranges
            .iter()
            .any(|(masked_start, masked_end)| start < *masked_end && end > *masked_start)
    }))
}

fn mask_failed_source(
    input: &Path,
    diagnostic: &compiler::CompilerDiagnostic,
    options: &compiler::BatchCompileOptions,
    overlays: &mut BTreeMap<PathBuf, Vec<u8>>,
) -> Result<Option<MaskedSource>, String> {
    let Some(path) = diagnostic_source_path(input, diagnostic, options) else {
        return Ok(None);
    };
    let Some(mut source) = source_contents(&path, overlays)? else {
        return Ok(None);
    };
    let Some((start, end)) = diagnostic_byte_range(&source, diagnostic) else {
        return Ok(None);
    };
    if start >= end || source.get(start..end).is_none() {
        return Ok(None);
    }

    let replacement = if diagnostic.code == Some(-573) {
        b';'
    } else if diagnostic
        .message
        .to_ascii_lowercase()
        .contains("static assertion")
    {
        b'1'
    } else {
        b'0'
    };
    let mut replacement_written = false;
    for byte in source.get_mut(start..end).unwrap_or_default() {
        if matches!(*byte, b'\n' | b'\r') {
            continue;
        }
        if !replacement_written && !byte.is_ascii_whitespace() {
            *byte = replacement;
            replacement_written = true;
        } else {
            *byte = b' ';
        }
    }
    if !replacement_written {
        return Ok(None);
    }
    overlays.insert(path.clone(), source);
    Ok(Some((path, (start, end))))
}

fn diagnostic_source_path(
    input: &Path,
    diagnostic: &compiler::CompilerDiagnostic,
    options: &compiler::BatchCompileOptions,
) -> Option<PathBuf> {
    let raw = diagnostic.file.as_deref().map(PathBuf::from)?;
    if raw.is_absolute() {
        return Some(raw);
    }
    let mut candidates = Vec::new();
    if let Some(parent) = input.parent() {
        candidates.push(parent.join(&raw));
    }
    for root in &options.search_roots {
        candidates.push(root.join(&raw));
    }
    candidates.into_iter().find(|candidate| {
        candidate.is_file()
            || options
                .source_overlays
                .keys()
                .any(|overlay| nwscript::physical_sources_equal(overlay, candidate))
    })
}

fn source_contents(
    path: &Path,
    overlays: &BTreeMap<PathBuf, Vec<u8>>,
) -> Result<Option<Vec<u8>>, String> {
    if let Some(contents) = overlays.iter().find_map(|(overlay, contents)| {
        nwscript::physical_sources_equal(overlay, path).then_some(contents.clone())
    }) {
        return Ok(Some(contents));
    }
    match std::fs::read(path) {
        Ok(contents) => Ok(Some(contents)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!(
            "failed to read diagnostic source {}: {error}",
            path.display()
        )),
    }
}

fn diagnostic_byte_range(
    source: &[u8],
    diagnostic: &compiler::CompilerDiagnostic,
) -> Option<(usize, usize)> {
    let start = source_offset(source, diagnostic.start_line?, diagnostic.start_column?)?;
    let end = source_offset(
        source,
        diagnostic.end_line.unwrap_or(diagnostic.start_line?),
        diagnostic
            .end_column
            .unwrap_or(diagnostic.start_column?.saturating_add(1)),
    )?
    .max(start.saturating_add(1))
    .min(source.len());
    Some((start, end))
}

fn source_offset(source: &[u8], line: usize, column: usize) -> Option<usize> {
    if line == 0 || column == 0 {
        return None;
    }
    let mut current_line = 1_usize;
    let mut line_start = 0_usize;
    while current_line < line {
        let relative = source
            .get(line_start..)?
            .iter()
            .position(|byte| *byte == b'\n')?;
        line_start = line_start.saturating_add(relative).saturating_add(1);
        current_line += 1;
    }
    Some(
        line_start
            .saturating_add(column.saturating_sub(1))
            .min(source.len()),
    )
}

fn append_project_diagnostic(
    report: &mut compiler::BatchCompileReport,
    project_root: &Path,
    diagnostic: compiler::CompilerDiagnostic,
) {
    let duplicate = report.entries.iter().any(|entry| {
        entry.diagnostic.as_ref().is_some_and(|existing| {
            existing.file == diagnostic.file
                && existing.start_line == diagnostic.start_line
                && existing.start_column == diagnostic.start_column
                && existing.message == diagnostic.message
        })
    });
    if duplicate {
        return;
    }
    let input = project_root.join("_nwnrs_onload.nss");
    report.entries.push(compiler::BatchCompileEntry {
        input:                  input.clone(),
        status:                 compiler::BatchCompileStatus::Error,
        outputs:                Vec::new(),
        error:                  Some(format!(
            "failed to validate {}: {}",
            input.display(),
            diagnostic.message
        )),
        diagnostic:             Some(diagnostic),
        additional_diagnostics: Vec::new(),
    });
    report.errors += 1;
    report
        .entries
        .sort_by(|left, right| left.input.cmp(&right.input));
}

fn check_generated_event_dispatcher(
    dispatcher: &nwscript::extension::generation::GeneratedEventDispatcher,
    session: &nwpkg::ResolvedPackageSession,
    driver_options: &compiler::CompilerDriverOptions,
    search_roots: &[PathBuf],
    fallback: Option<&compiler::SharedScriptResolver>,
    source_overlays: &BTreeMap<PathBuf, Arc<[u8]>>,
    cancellation: &nwscript::CancellationToken,
) -> Option<compiler::CompilerDiagnostic> {
    let logical_name = format!("{}.nss", dispatcher.name);
    let mut resolver = match compiler::FileSystemScriptResolver::with_root(&dispatcher.include_root)
    {
        Ok(resolver) => resolver,
        Err(error) => {
            return Some(compiler::CompilerDiagnostic {
                code:         None,
                message:      format!("failed to configure generated dispatcher resolver: {error}"),
                file:         Some(dispatcher.include_root.display().to_string()),
                source:       Some(compiler::ScriptSourceOrigin::Physical(
                    dispatcher.include_root.clone(),
                )),
                start_line:   None,
                start_column: None,
                end_line:     None,
                end_column:   None,
                start_offset: None,
                end_offset:   None,
                source_bytes: None,
            });
        }
    };
    for root in search_roots {
        if let Err(error) = resolver.add_root(root) {
            return Some(compiler::CompilerDiagnostic {
                code:         None,
                message:      format!("failed to configure generated dispatcher resolver: {error}"),
                file:         Some(root.display().to_string()),
                source:       Some(compiler::ScriptSourceOrigin::Physical(root.clone())),
                start_line:   None,
                start_column: None,
                end_line:     None,
                end_column:   None,
                start_offset: None,
                end_offset:   None,
                source_bytes: None,
            });
        }
    }
    for (path, contents) in source_overlays {
        if let Err(error) = resolver.add_shared_overlay(path.clone(), Arc::clone(contents)) {
            return Some(compiler::CompilerDiagnostic {
                code:         None,
                message:      format!("failed to configure generated dispatcher overlay: {error}"),
                file:         Some(path.display().to_string()),
                source:       Some(compiler::ScriptSourceOrigin::Physical(path.clone())),
                start_line:   None,
                start_column: None,
                end_line:     None,
                end_column:   None,
                start_offset: None,
                end_offset:   None,
                source_bytes: None,
            });
        }
    }
    let host = GeneratedCheckHost {
        logical_name: logical_name.clone(),
        source: dispatcher.source.as_bytes().to_vec(),
        resolver,
        fallback: fallback.cloned(),
    };
    let mut options = driver_options.clone();
    options.session.compile.semantic.require_entrypoint = true;
    options.validate_include_only = false;
    options.output_alias.clone_from(&dispatcher.name);
    let mut registry = match super::compiler_macros::load_dependency_macro_registry_from_session(
        session,
        cancellation,
    ) {
        Ok(registry) => registry,
        Err(error) => {
            return Some(generated_dispatcher_diagnostic(
                &logical_name,
                format!("failed to load project language macros: {error}"),
            ));
        }
    };
    match compile_extended_source(&host, &logical_name, &options, &mut registry) {
        Ok((_artifacts, true, _graphviz)) => None,
        Ok((_artifacts, false, _graphviz)) => Some(compiler::CompilerDiagnostic {
            code:         None,
            message:      "generated event dispatcher did not define main()".to_string(),
            file:         Some(logical_name),
            source:       Some(compiler::ScriptSourceOrigin::Virtual(format!(
                "nwnrs-generated:{}",
                dispatcher.name
            ))),
            start_line:   None,
            start_column: None,
            end_line:     None,
            end_column:   None,
            start_offset: None,
            end_offset:   None,
            source_bytes: None,
        }),
        Err(error) => {
            let message = error.to_string();
            Some(
                error
                    .into_diagnostic()
                    .unwrap_or_else(|| generated_dispatcher_diagnostic(&logical_name, message)),
            )
        }
    }
}

fn generated_dispatcher_diagnostic(
    logical_name: &str,
    message: String,
) -> compiler::CompilerDiagnostic {
    compiler::CompilerDiagnostic {
        code: None,
        message,
        file: Some(logical_name.to_string()),
        source: Some(compiler::ScriptSourceOrigin::Virtual(format!(
            "nwnrs-generated:{logical_name}"
        ))),
        start_line: None,
        start_column: None,
        end_line: None,
        end_column: None,
        start_offset: None,
        end_offset: None,
        source_bytes: None,
    }
}

struct GeneratedCheckHost {
    logical_name: String,
    source:       Vec<u8>,
    resolver:     compiler::FileSystemScriptResolver,
    fallback:     Option<compiler::SharedScriptResolver>,
}

impl compiler::ScriptResolver for GeneratedCheckHost {
    fn resolve_script_origin(
        &self,
        script_name: &str,
        res_type: ResType,
    ) -> Result<Option<compiler::ScriptSourceOrigin>, compiler::SourceError> {
        if res_type == compiler::NW_SCRIPT_SOURCE_RES_TYPE
            && Path::new(script_name)
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case(&self.logical_name))
        {
            return Ok(Some(compiler::ScriptSourceOrigin::Virtual(format!(
                "nwnrs-generated:{}",
                self.logical_name
            ))));
        }
        if let Some(origin) = self.resolver.resolve_script_origin(script_name, res_type)? {
            return Ok(Some(origin));
        }
        self.fallback.as_ref().map_or(Ok(None), |fallback| {
            fallback.resolve_script_origin(script_name, res_type)
        })
    }

    fn resolve_script_bytes(
        &self,
        script_name: &str,
        res_type: ResType,
    ) -> Result<Option<Vec<u8>>, compiler::SourceError> {
        if res_type == compiler::NW_SCRIPT_SOURCE_RES_TYPE
            && Path::new(script_name)
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case(&self.logical_name))
        {
            return Ok(Some(self.source.clone()));
        }
        if let Some(source) = self.resolver.resolve_script_bytes(script_name, res_type)? {
            return Ok(Some(source));
        }
        self.fallback.as_ref().map_or(Ok(None), |fallback| {
            fallback.resolve_script_bytes(script_name, res_type)
        })
    }

    fn resolve_script_bytes_with_cancellation(
        &self,
        script_name: &str,
        res_type: ResType,
        max_bytes: usize,
        cancellation: &nwscript::CancellationToken,
    ) -> Result<Option<Vec<u8>>, compiler::SourceError> {
        cancellation
            .check()
            .map_err(|_error| compiler::SourceError::Cancelled)?;
        if res_type == compiler::NW_SCRIPT_SOURCE_RES_TYPE
            && Path::new(script_name)
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case(&self.logical_name))
        {
            if self.source.len() > max_bytes {
                return Err(compiler::SourceError::resource_limit(
                    script_name,
                    format!(
                        "generated source contains {} bytes, exceeding configured maximum \
                         {max_bytes}",
                        self.source.len()
                    ),
                ));
            }
            let mut copied = Vec::new();
            copied
                .try_reserve_exact(self.source.len())
                .map_err(|error| {
                    compiler::SourceError::resolver(format!(
                        "failed to reserve generated source buffer: {error}"
                    ))
                })?;
            for chunk in self.source.chunks(1024 * 1024) {
                cancellation
                    .check()
                    .map_err(|_error| compiler::SourceError::Cancelled)?;
                copied.extend_from_slice(chunk);
            }
            return Ok(Some(copied));
        }
        if let Some(source) = self.resolver.resolve_script_bytes_with_cancellation(
            script_name,
            res_type,
            max_bytes,
            cancellation,
        )? {
            return Ok(Some(source));
        }
        self.fallback.as_ref().map_or(Ok(None), |fallback| {
            fallback.resolve_script_bytes_with_cancellation(
                script_name,
                res_type,
                max_bytes,
                cancellation,
            )
        })
    }
}

impl compiler::CompilerHost for GeneratedCheckHost {
    fn resolve_script_bytes(
        &self,
        script_name: &str,
        res_type: ResType,
    ) -> Result<Option<Vec<u8>>, compiler::SourceError> {
        compiler::ScriptResolver::resolve_script_bytes(self, script_name, res_type)
    }

    fn resolve_script_bytes_with_cancellation(
        &self,
        script_name: &str,
        res_type: ResType,
        max_bytes: usize,
        cancellation: &nwscript::CancellationToken,
    ) -> Result<Option<Vec<u8>>, compiler::SourceError> {
        compiler::ScriptResolver::resolve_script_bytes_with_cancellation(
            self,
            script_name,
            res_type,
            max_bytes,
            cancellation,
        )
    }

    fn write_file(
        &mut self,
        _file_name: &str,
        _res_type: ResType,
        _data: &[u8],
        _binary: bool,
    ) -> Result<(), compiler::CompilerHostError> {
        Ok(())
    }
}

fn command_relative_alias(input: &Path, paths: &[PathBuf]) -> PathBuf {
    let mut best = None::<PathBuf>;
    for path in paths {
        if path.is_dir()
            && let Ok(relative) = input.strip_prefix(path)
            && best
                .as_ref()
                .is_none_or(|current| relative.components().count() < current.components().count())
        {
            best = Some(relative.to_path_buf());
        }
    }
    let mut alias = best.unwrap_or_else(|| {
        input
            .file_stem()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("scriptout"))
    });
    alias.set_extension("");
    alias
}

fn publish_language_compile(
    input: &Path,
    artifacts: &compiler::CompileArtifacts,
    graphviz: Option<&str>,
    cmd: &CompileCommandOptions,
    graphviz_format: compiler::GraphvizOutputFormat,
) -> Result<Vec<PathBuf>, String> {
    let relative_alias = command_relative_alias(input, &cmd.paths);
    let (output_directory, output_alias) = if let Some(output) = &cmd.output {
        (
            output
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from(".")),
            output
                .file_stem()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("scriptout")),
        )
    } else if let Some(directory) = &cmd.directory {
        (directory.clone(), relative_alias.clone())
    } else {
        (
            input
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from(".")),
            input
                .file_stem()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("scriptout")),
        )
    };
    let output_alias_text = output_alias.to_str().ok_or_else(|| {
        format!(
            "compiler output alias is not valid UTF-8: {}",
            output_alias.display()
        )
    })?;
    let graphviz_alias_text = relative_alias.to_str().ok_or_else(|| {
        format!(
            "Graphviz output alias is not valid UTF-8: {}",
            relative_alias.display()
        )
    })?;
    let resolver = compiler::FileSystemScriptResolver::new();
    let mut host = compiler::DirectoryCompilerHost::new(resolver, &output_directory);
    if let Some(output) = &cmd.output {
        host.set_binary_output_file(output.clone());
    }
    if let Some(directory) = &cmd.graphviz {
        host.set_graphviz_directory(directory.clone());
    }
    host.set_graphviz_output(graphviz_format, cmd.keep_graphviz_dot);
    host.set_simulate(cmd.simulate);
    host.set_overwrite_existing(cmd.force);
    if !cmd.debug && !cmd.simulate {
        let stale = cmd.output.as_ref().map_or_else(
            || output_directory.join(output_alias.with_extension("ndb")),
            |output| output.with_extension("ndb"),
        );
        host.schedule_removal(stale)
            .map_err(|error| error.to_string())?;
    }
    compiler::publish_compiled_artifacts_with_host(
        &mut host,
        output_alias_text,
        compiler::NW_SCRIPT_BINARY_RES_TYPE,
        compiler::NW_SCRIPT_DEBUG_RES_TYPE,
        artifacts,
        graphviz.map(|dot| (graphviz_alias_text, dot)),
        None,
    )
    .map_err(|error| error.to_string())?;
    Ok(host.written_paths().to_vec())
}

fn compile_report_failure(
    report: &compiler::BatchCompileReport,
    continue_on_error: bool,
) -> String {
    if !continue_on_error
        && let Some(error) = report
            .entries
            .iter()
            .find(|entry| entry.status == compiler::BatchCompileStatus::Error)
            .and_then(|entry| entry.error.clone())
    {
        return error;
    }
    format!("{} NWScript compilations failed", report.errors)
}

#[instrument(level = "info", skip_all, err, fields(path_count = cmd.paths.len()))]
/// Executes a command-line compilation using the shared compiler environment.
pub fn run_compile(cmd: CompileCommandOptions) -> LanguageResult<()> {
    if !(1..=200).contains(&cmd.max_include_depth) {
        return Err("maximum include depth must be between 1 and 200".into());
    }
    if cmd.keep_graphviz_dot && cmd.graphviz.is_none() {
        return Err("--keep-graphviz-dot requires --graphviz".into());
    }
    let diagnostic_format = DiagnosticFormat::parse(&cmd.diagnostic_format)?;
    let optimizations = parse_optimizations(&cmd.optimization, &cmd.optimization_flag)?;
    let graphviz_format = parse_graphviz_format(&cmd.graphviz_format)?;
    let environment = compile_environment(
        &cmd.paths,
        &cmd.include_dir,
        &BTreeMap::new(),
        &nwscript::CancellationToken::new(),
        cmd.root.as_deref(),
        cmd.user.as_deref(),
        &cmd.language,
        cmd.load_ovr,
        None,
    )?;
    let langspec_script_name = langspec_script_name(cmd.langspec.as_deref())?;
    let language_compile_options = CompileScriptOptions {
        debug: cmd.debug,
        no_entrypoint_check: cmd.no_entrypoint_check,
        langspec: cmd.langspec.clone(),
        include_dirs: environment.search_roots.clone(),
        optimizations,
        max_include_depth: cmd.max_include_depth,
        install_resman: build_install_resman(
            cmd.root.as_deref(),
            cmd.user.as_deref(),
            &cmd.language,
            cmd.load_ovr,
        )?,
    };
    let options = compiler::BatchCompileOptions {
        driver: compiler::CompilerDriverOptions {
            session: compiler::CompilerSessionOptions {
                langspec_script_name,
                source_load: compiler::SourceLoadOptions {
                    max_include_depth: cmd.max_include_depth,
                    ..compiler::SourceLoadOptions::default()
                },
                compile: compiler::CompileOptions {
                    semantic: compiler::SemanticOptions {
                        require_entrypoint:       !cmd.no_entrypoint_check,
                        allow_conditional_script: true,
                    },
                    optimizations,
                },
                emit_debug: cmd.debug,
            },
            emit_graphviz: cmd.graphviz.is_some(),
            validate_include_only: !cmd.no_entrypoint_check,
            ..compiler::CompilerDriverOptions::default()
        },
        search_roots: environment.search_roots,
        fallback_resolver: environment.fallback_resolver,
        source_overlays: BTreeMap::new(),
        recurse: cmd.recurse,
        follow_symlinks: cmd.follow_symlinks,
        // Language owns the final result. Collect every vanilla failure so an
        // extended source can be expanded and compiled before honoring the
        // user's stop/continue policy.
        continue_on_error: true,
        simulate: cmd.simulate,
        overwrite_existing: cmd.force,
        remove_stale_debug: true,
        jobs: cmd.jobs,
        cancellation: None,
        output_file: cmd.output.clone(),
        output_directory: cmd.directory.clone(),
        graphviz_directory: cmd.graphviz.clone(),
        graphviz_format,
        keep_graphviz_dot: cmd.keep_graphviz_dot,
    };
    let mut report =
        compiler::compile_paths(&cmd.paths, &options).map_err(|error| error.to_string())?;
    for entry in &mut report.entries {
        if entry.status != compiler::BatchCompileStatus::Error {
            continue;
        }
        let compiled = compile_script_file_details(
            &entry.input,
            &language_compile_options,
            cmd.no_entrypoint_check,
            &BTreeMap::new(),
            cmd.graphviz.is_some(),
        );
        let (outcome, graphviz) = match compiled {
            Ok(compiled) => compiled,
            Err(error) => {
                let message = error.to_string();
                if let Some(diagnostic) = error.into_diagnostic() {
                    entry.error = Some(diagnostic.message.clone());
                    entry.diagnostic = Some(diagnostic);
                    entry.additional_diagnostics.clear();
                }
                tracing::debug!(input = %entry.input.display(), %message, "language compile failed");
                continue;
            }
        };
        let outputs = match &outcome {
            CompileScriptOutcome::Compiled(artifacts) => publish_language_compile(
                &entry.input,
                artifacts,
                graphviz.as_deref(),
                &cmd,
                graphviz_format,
            )?,
            CompileScriptOutcome::ValidatedInclude => Vec::new(),
        };
        report.errors = report.errors.saturating_sub(1);
        match outcome {
            CompileScriptOutcome::Compiled(_) => {
                report.successes += 1;
                entry.status = compiler::BatchCompileStatus::Success;
            }
            CompileScriptOutcome::ValidatedInclude => {
                report.validated += 1;
                entry.status = compiler::BatchCompileStatus::Validated;
            }
        }
        entry.outputs = outputs;
        entry.error = None;
        entry.diagnostic = None;
        entry.additional_diagnostics.clear();
    }
    if diagnostic_format == DiagnosticFormat::Json {
        for entry in &report.entries {
            if entry.status != compiler::BatchCompileStatus::Error {
                continue;
            }
            let fallback_message = entry
                .error
                .as_deref()
                .unwrap_or("unknown compilation error");
            let record = entry.diagnostic.as_ref().map_or(
                JsonCompileDiagnostic {
                    kind:         "diagnostic",
                    severity:     "error",
                    input:        &entry.input,
                    code:         None,
                    message:      fallback_message,
                    file:         None,
                    start_line:   None,
                    start_column: None,
                    end_line:     None,
                    end_column:   None,
                },
                |diagnostic| JsonCompileDiagnostic {
                    kind:         "diagnostic",
                    severity:     "error",
                    input:        &entry.input,
                    code:         diagnostic.code,
                    message:      &diagnostic.message,
                    file:         diagnostic.file.as_deref(),
                    start_line:   diagnostic.start_line,
                    start_column: diagnostic.start_column,
                    end_line:     diagnostic.end_line,
                    end_column:   diagnostic.end_column,
                },
            );
            write_stdout_line(
                &serde_json::to_string(&record)
                    .map_err(|error| format!("failed to serialize compiler diagnostic: {error}"))?,
            )?;
        }
        write_stdout_line(
            &serde_json::to_string(&JsonCompileSummary {
                kind:      "summary",
                compiled:  report.successes,
                validated: report.validated,
                failed:    report.errors,
                simulated: cmd.simulate,
            })
            .map_err(|error| format!("failed to serialize compiler summary: {error}"))?,
        )?;
        return if report.errors == 0 {
            Ok(())
        } else {
            Err(compile_report_failure(&report, cmd.continue_on_error).into())
        };
    }
    for entry in &report.entries {
        match entry.status {
            compiler::BatchCompileStatus::Success => {
                let verb = if cmd.simulate {
                    "would compile"
                } else {
                    "compiled"
                };
                let outputs = entry
                    .outputs
                    .iter()
                    .map(|path| path.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
                write_stdout_line(&format!(
                    "[ok] {verb} {} -> {outputs}",
                    entry.input.display()
                ))?;
            }
            compiler::BatchCompileStatus::Validated => {
                write_stdout_line(&format!(
                    "[validated] {} is an include-only source",
                    entry.input.display()
                ))?;
            }
            compiler::BatchCompileStatus::Error => {
                write_stdout_line(&format!(
                    "[error] {}: {}",
                    entry.input.display(),
                    entry
                        .error
                        .as_deref()
                        .unwrap_or("unknown compilation error")
                ))?;
            }
        }
    }
    let mode = if cmd.simulate {
        "simulated"
    } else {
        "complete"
    };
    write_stdout_line(&format!(
        "NWScript compile {mode}: {} compiled, {} include-only sources validated, {} failed",
        report.successes, report.validated, report.errors
    ))?;
    if report.errors == 0 {
        Ok(())
    } else {
        Err(compile_report_failure(&report, cmd.continue_on_error).into())
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeMap,
        fs,
        path::PathBuf,
        time::{SystemTime, UNIX_EPOCH},
    };

    use super::{
        CompileCommandOptions as CompileCmd, CompileScriptOptions, NwScriptCheckOptions,
        check_nwscript, compile_script_file, compile_script_file_allowing_include,
        deduplicate_nwscript_project_roots, hide_generated_ndb_symbols,
        load_vanilla_nwscript_resource_from, nwscript_watch_roots, parse_graphviz_format,
        parse_optimizations, run_compile,
    };

    fn unique_test_dir(prefix: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        std::env::temp_dir().join(format!("nwnrs-{prefix}-{nanos}"))
    }

    fn minimal_langspec() -> &'static str {
        r#"
#define ENGINE_NUM_STRUCTURES 0

int TRUE = 1;
int FALSE = 0;
int LOCAL_ONLY = 7;
"#
    }

    #[test]
    fn vanilla_nwscript_comes_from_the_installation_base_resource_layer() {
        let root = unique_test_dir("vanilla-nwscript-root");
        let user = unique_test_dir("vanilla-nwscript-user");
        fs::create_dir_all(root.join("lang/en")).expect("create language root");
        fs::create_dir_all(root.join("ovr")).expect("create base resource layer");
        fs::create_dir_all(&user).expect("create user root");
        fs::write(
            root.join("ovr/nwscript.nss"),
            b"void VanillaBuiltin(int value);\r\n",
        )
        .expect("write vanilla resource");
        fs::write(
            user.join("nwscript.nss"),
            b"void UserOverrideMustNotWin();\n",
        )
        .expect("write unrelated user source");

        let resource = load_vanilla_nwscript_resource_from(&root, &user)
            .expect("load vanilla resource")
            .expect("vanilla resource exists");

        assert_eq!(resource.install_root(), root.canonicalize().unwrap());
        assert_eq!(resource.bytes(), b"void VanillaBuiltin(int value);\r\n");

        let _ = fs::remove_dir_all(root);
        let _ = fs::remove_dir_all(user);
    }

    #[test]
    fn discovered_game_install_exposes_its_vanilla_nwscript_resource() {
        if nwtypes::install::find_nwnrs_root("").is_err()
            || nwtypes::install::find_user_root("").is_err()
        {
            return;
        }

        let resource = super::load_vanilla_nwscript_resource()
            .expect("load discovered vanilla resource")
            .expect("a discovered NWN installation must provide nwscript.nss");
        let langspec = nwscript::compiler::parse_langspec_bytes("nwscript.nss", resource.bytes())
            .expect("parse discovered vanilla resource");
        assert!(!langspec.functions.is_empty());
    }

    fn compile_cmd(input: PathBuf) -> CompileCmd {
        CompileCmd {
            force:               false,
            debug:               false,
            no_entrypoint_check: false,
            langspec:            None,
            include_dir:         Vec::new(),
            optimization:        "O1".to_string(),
            optimization_flag:   Vec::new(),
            max_include_depth:   16,
            graphviz:            None,
            graphviz_format:     "svg".to_string(),
            keep_graphviz_dot:   false,
            simulate:            false,
            diagnostic_format:   "text".to_string(),
            continue_on_error:   false,
            recurse:             false,
            follow_symlinks:     false,
            jobs:                Some(1),
            output:              None,
            directory:           None,
            root:                None,
            user:                None,
            language:            "english".to_string(),
            load_ovr:            false,
            paths:               vec![input],
        }
    }

    #[test]
    fn individual_optimization_flags_override_the_preset() {
        let flags = parse_optimizations(
            "O3",
            &[
                "remove-dead-code".to_string(),
                "remove-dead-branches".to_string(),
            ],
        )
        .expect("flags should parse");

        assert_eq!(flags, nwscript::compiler::OptimizationFlags::O2);
        assert!(parse_optimizations("O1", &["unknown".to_string()]).is_err());
    }

    #[test]
    fn graphviz_formats_are_explicit_and_validated() {
        assert_eq!(
            parse_graphviz_format("SVG"),
            Ok(nwscript::compiler::GraphvizOutputFormat::Svg)
        );
        assert_eq!(
            parse_graphviz_format("png"),
            Ok(nwscript::compiler::GraphvizOutputFormat::Png)
        );
        assert!(parse_graphviz_format("jpeg").is_err());
    }

    #[test]
    fn compile_helper_produces_ncs_and_ndb_outputs() {
        let temp_dir = unique_test_dir("nwscript-compile");
        fs::create_dir_all(&temp_dir).expect("create temp dir");
        let input = temp_dir.join("test.nss");
        fs::write(temp_dir.join("nwscript.nss"), minimal_langspec()).expect("write langspec");
        fs::write(&input, "int StartingConditional() { return LOCAL_ONLY; }").expect("write input");

        let artifacts = compile_script_file(
            &input,
            &CompileScriptOptions {
                debug:               true,
                no_entrypoint_check: false,
                langspec:            None,
                include_dirs:        Vec::new(),
                optimizations:       nwscript::compiler::OptimizationFlags::O0,
                max_include_depth:   nwscript::compiler::DEFAULT_MAX_INCLUDE_DEPTH,
                install_resman:      None,
            },
        )
        .expect("compile should succeed");

        assert!(!artifacts.ncs.is_empty(), "NCS output should exist");
        assert!(artifacts.ndb.is_some(), "NDB output should exist");

        let _ = fs::remove_dir_all(temp_dir);
    }

    #[test]
    fn compile_helper_requires_entrypoint_unless_include_only_is_explicit() {
        let temp_dir = unique_test_dir("nwscript-entrypoint-boundary");
        fs::create_dir_all(&temp_dir).expect("create temp dir");
        let input = temp_dir.join("include.nss");
        fs::write(temp_dir.join("nwscript.nss"), minimal_langspec()).expect("write langspec");
        fs::write(
            &input,
            "enum State { Off, On } int helper() { return LOCAL_ONLY; }",
        )
        .expect("write include");
        let options = CompileScriptOptions {
            debug:               false,
            no_entrypoint_check: false,
            langspec:            None,
            include_dirs:        Vec::new(),
            optimizations:       nwscript::compiler::OptimizationFlags::O0,
            max_include_depth:   nwscript::compiler::DEFAULT_MAX_INCLUDE_DEPTH,
            install_resman:      None,
        };

        let error = match compile_script_file(&input, &options) {
            Err(error) => error,
            Ok(_) => panic!("ordinary compilation must reject an include-only source"),
        };
        assert!(
            error.to_string().contains("entrypoint"),
            "unexpected error: {error}"
        );

        let outcome = compile_script_file_allowing_include(&input, &options, true)
            .expect("explicit include-only validation should succeed");
        assert!(matches!(
            outcome,
            super::CompileScriptOutcome::ValidatedInclude
        ));

        let _ = fs::remove_dir_all(temp_dir);
    }

    #[test]
    fn compile_helper_resolves_include_directories() {
        let temp_dir = unique_test_dir("nwscript-compile-include");
        let include_dir = temp_dir.join("inc");
        fs::create_dir_all(&include_dir).expect("create include dir");
        let input = temp_dir.join("test.nss");
        fs::write(temp_dir.join("nwscript.nss"), minimal_langspec()).expect("write langspec");
        fs::write(
            include_dir.join("helper.nss"),
            "int helper() { return TRUE; }",
        )
        .expect("write include");
        fs::write(
            &input,
            "#include \"helper\"\nint StartingConditional() { return helper(); }",
        )
        .expect("write input");

        let artifacts = compile_script_file(
            &input,
            &CompileScriptOptions {
                debug:               false,
                no_entrypoint_check: false,
                langspec:            None,
                include_dirs:        vec![include_dir],
                optimizations:       nwscript::compiler::OptimizationFlags::O1,
                max_include_depth:   nwscript::compiler::DEFAULT_MAX_INCLUDE_DEPTH,
                install_resman:      None,
            },
        )
        .expect("compile should succeed");

        assert!(!artifacts.ncs.is_empty(), "NCS output should exist");

        let _ = fs::remove_dir_all(temp_dir);
    }

    #[test]
    fn editor_check_recovers_multiple_independent_diagnostics_in_one_file() {
        let temp_dir = unique_test_dir("nwscript-multiple-diagnostics");
        fs::create_dir_all(&temp_dir).expect("create temp dir");
        let input = temp_dir.join("test.nss");
        let langspec = temp_dir.join("nwscript.nss");
        fs::write(&langspec, minimal_langspec()).expect("write langspec");
        fs::write(
            &input,
            "void main()\n{\n    MissingOne;\n    MissingTwo;\n}\n",
        )
        .expect("write invalid source");

        let report = check_nwscript(&NwScriptCheckOptions {
            paths: vec![input],
            langspec: Some(langspec),
            ..NwScriptCheckOptions::default()
        })
        .expect("check invalid source");

        assert_eq!(report.errors, 1);
        let entry = report.entries.first().expect("failed entry");
        assert_eq!(
            entry.diagnostic.as_ref().and_then(|item| item.start_line),
            Some(3)
        );
        assert_eq!(entry.additional_diagnostics.len(), 1);
        assert_eq!(
            entry
                .additional_diagnostics
                .first()
                .and_then(|item| item.start_line),
            Some(4)
        );
        let _ = fs::remove_dir_all(temp_dir);
    }

    #[test]
    fn editor_check_compiles_unsaved_overlay_contents() {
        let temp_dir = unique_test_dir("nwscript-overlay-check");
        fs::create_dir_all(&temp_dir).expect("create temp dir");
        let input = temp_dir.join("test.nss");
        let langspec = temp_dir.join("nwscript.nss");
        fs::write(&langspec, minimal_langspec()).expect("write langspec");
        fs::write(&input, "void main() {}\n").expect("write valid disk source");

        let report = check_nwscript(&NwScriptCheckOptions {
            paths: vec![input.clone()],
            langspec: Some(langspec),
            source_overlays: BTreeMap::from([(
                input,
                b"void main() { MissingFromOverlay; }\n".to_vec(),
            )]),
            ..NwScriptCheckOptions::default()
        })
        .expect("check overlay source");

        assert_eq!(report.errors, 1);
        assert!(
            report
                .entries
                .first()
                .expect("failed entry")
                .diagnostic
                .as_ref()
                .is_some_and(|item| item.message.contains("MissingFromOverlay"))
        );
        let _ = fs::remove_dir_all(temp_dir);
    }

    #[test]
    fn editor_check_scopes_workspace_overlays_per_package() {
        let temp_dir = unique_test_dir("nwscript-multi-package-overlays");
        let left = temp_dir.join("left");
        let right = temp_dir.join("right");
        fs::create_dir_all(&left).expect("create left package");
        fs::create_dir_all(&right).expect("create right package");
        for (root, name) in [(&left, "left"), (&right, "right")] {
            fs::write(
                root.join("nwpkg.toml"),
                format!("[project]\nname = \"{name}\"\nkind = \"mod\"\n\n[source]\npath = \".\"\n"),
            )
            .expect("write package manifest");
        }
        let left_source = left.join("main.nss");
        let right_source = right.join("main.nss");
        fs::write(&left_source, "void main() {}\n").expect("write left source");
        fs::write(&right_source, "void main() {}\n").expect("write right source");
        let langspec = temp_dir.join("nwscript.nss");
        fs::write(&langspec, minimal_langspec()).expect("write langspec");

        let report = check_nwscript(&NwScriptCheckOptions {
            paths: vec![left_source.clone(), right_source.clone()],
            langspec: Some(langspec),
            include_dirs: vec![temp_dir.clone()],
            source_overlays: BTreeMap::from([
                (
                    left_source,
                    b"enum LeftState { Off, On } void main() { LeftState state = LeftState::On; }\n"
                        .to_vec(),
                ),
                (
                    right_source,
                    b"enum RightState { Off, On } void main() { RightState state = RightState::On; }\n"
                        .to_vec(),
                ),
            ]),
            ..NwScriptCheckOptions::default()
        })
        .expect("check packages with workspace-wide overlays");

        assert_eq!(report.errors, 0);
        assert_eq!(report.successes, 2);
        let _ = fs::remove_dir_all(temp_dir);
    }

    #[test]
    fn workspace_roots_deduplicate_local_include_projects_and_watch_dependencies() {
        let temp_dir = unique_test_dir("nwscript-workspace-roots");
        let app = temp_dir.join("app");
        let include = temp_dir.join("include");
        fs::create_dir_all(&app).expect("create app");
        fs::create_dir_all(&include).expect("create include");
        fs::write(
            app.join("nwpkg.toml"),
            "[project]\nname = \"app\"\nkind = \"mod\"\n\n[source]\npath = \
             \".\"\n\n[dependencies]\nshared = { path = \"../include\" }\n",
        )
        .expect("write app manifest");
        fs::write(
            include.join("nwpkg.toml"),
            "[project]\nname = \"shared\"\nkind = \"include\"\n\n[source]\npath = \".\"\n",
        )
        .expect("write include manifest");

        let deduplicated = deduplicate_nwscript_project_roots(&[app.clone(), include.clone()])
            .expect("deduplicate roots");
        assert_eq!(
            deduplicated,
            vec![app.canonicalize().expect("canonical app")]
        );
        let watched =
            nwscript_watch_roots(std::slice::from_ref(&app)).expect("resolve watch roots");
        assert!(watched.contains(&app.canonicalize().expect("canonical app")));
        assert!(watched.contains(&include.canonicalize().expect("canonical include")));
        let _ = fs::remove_dir_all(temp_dir);
    }

    #[test]
    fn compile_command_resolves_local_nwpkg_include_dependency() {
        let temp_dir = unique_test_dir("nwscript-nwpkg-include");
        let project = temp_dir.join("project");
        let include = temp_dir.join("include");
        fs::create_dir_all(&project).expect("create project dir");
        fs::create_dir_all(&include).expect("create include dir");
        fs::write(
            project.join("nwpkg.toml"),
            "[project]\nname = \"fixture\"\nkind = \"mod\"\n\n[source]\npath = \
             \".\"\n\n[dependencies]\nfixture = { path = \"../include\" }\n",
        )
        .expect("write project manifest");
        fs::write(
            include.join("nwpkg.toml"),
            "[project]\nname = \"fixture\"\nkind = \"include\"\n\n[source]\npath = \".\"\n",
        )
        .expect("write include manifest");
        fs::write(project.join("nwscript.nss"), minimal_langspec()).expect("write langspec");
        fs::write(
            include.join("fixture.nss"),
            "int FixtureValue() { return TRUE; }\n",
        )
        .expect("write dependency include");
        let input = project.join("main.nss");
        fs::write(
            &input,
            "#include \"fixture\"\nvoid main() { int nValue = FixtureValue(); }\n",
        )
        .expect("write project script");

        run_compile(compile_cmd(input)).expect("compile with local include dependency");
        assert!(project.join("main.ncs").is_file());

        let _ = fs::remove_dir_all(temp_dir);
    }

    #[test]
    fn compile_command_writes_graphviz_and_removes_stale_ndb() {
        let temp_dir = unique_test_dir("nwscript-command");
        let graphviz_dir = temp_dir.join("graphs");
        fs::create_dir_all(&temp_dir).expect("create temp dir");
        let input = temp_dir.join("test.nss");
        fs::write(temp_dir.join("nwscript.nss"), minimal_langspec()).expect("write langspec");
        fs::write(&input, "int StartingConditional() { return LOCAL_ONLY; }").expect("write input");

        let mut first = compile_cmd(input.clone());
        first.debug = true;
        first.graphviz = Some(graphviz_dir.clone());
        first.graphviz_format = "dot".to_string();
        run_compile(first).expect("debug compile should succeed");

        assert!(temp_dir.join("test.ncs").is_file());
        assert!(temp_dir.join("test.ndb").is_file());
        assert!(graphviz_dir.join("test.dot").is_file());

        let mut second = compile_cmd(input);
        second.force = true;
        run_compile(second).expect("non-debug recompile should succeed");
        assert!(!temp_dir.join("test.ndb").exists());

        let _ = fs::remove_dir_all(temp_dir);
    }

    #[test]
    fn compile_command_preserves_relative_and_absolute_output_paths() {
        let temp_dir = unique_test_dir("nwscript-exact-output");
        fs::create_dir_all(&temp_dir).expect("create temp dir");
        let input = temp_dir.join("test.nss");
        fs::write(temp_dir.join("nwscript.nss"), minimal_langspec()).expect("write langspec");
        fs::write(&input, "void main() {}").expect("write input");

        let absolute_output = temp_dir.join("absolute/artifact.custom");
        let mut absolute = compile_cmd(input.clone());
        absolute.debug = true;
        absolute.output = Some(absolute_output.clone());
        run_compile(absolute).expect("absolute output compile should succeed");
        assert!(absolute_output.is_file());
        assert!(absolute_output.with_extension("ndb").is_file());
        assert!(!absolute_output.with_extension("ncs").exists());

        let relative_root = PathBuf::from("target").join(
            temp_dir
                .file_name()
                .expect("temporary directory should have a name"),
        );
        let relative_output = relative_root.join("relative/artifact");
        let mut relative = compile_cmd(input.clone());
        relative.output = Some(relative_output.clone());
        run_compile(relative).expect("relative output compile should succeed");
        assert!(relative_output.is_file());
        assert!(!relative_output.with_extension("ncs").exists());

        let mut destructive = compile_cmd(input.clone());
        destructive.force = true;
        destructive.output = Some(input);
        let error = run_compile(destructive).expect_err("source overwrite should be rejected");
        assert!(error.message.contains("would overwrite its source file"));

        let _ = fs::remove_dir_all(relative_root);
        let _ = fs::remove_dir_all(temp_dir);
    }

    #[test]
    fn compile_command_reports_source_locations() {
        let temp_dir = unique_test_dir("nwscript-diagnostic");
        fs::create_dir_all(&temp_dir).expect("create temp dir");
        let input = temp_dir.join("broken.nss");
        fs::write(temp_dir.join("nwscript.nss"), minimal_langspec()).expect("write langspec");
        fs::write(&input, "void main() { break; }").expect("write input");

        let error = run_compile(compile_cmd(input)).expect_err("compile should fail");
        assert!(
            error.message.contains("broken.nss:1:"),
            "unexpected error: {error}"
        );
        assert!(error.message.contains("-4834"), "unexpected error: {error}");

        let _ = fs::remove_dir_all(temp_dir);
    }

    #[test]
    fn compile_command_falls_back_to_installed_langspec() {
        if nwtypes::test_support::read_resource_bytes(
            "nwscript",
            nwscript::compiler::NW_SCRIPT_SOURCE_RES_TYPE,
        )
        .is_err()
        {
            return;
        }

        let temp_dir = unique_test_dir("nwscript-install-langspec");
        fs::create_dir_all(&temp_dir).expect("create temp dir");
        let input = temp_dir.join("installed.nss");
        fs::write(&input, "int StartingConditional() { return TRUE; }").expect("write input");

        run_compile(compile_cmd(input)).expect("installed langspec should resolve");
        assert!(temp_dir.join("installed.ncs").is_file());

        let _ = fs::remove_dir_all(temp_dir);
    }

    #[test]
    fn language_ndb_hides_generated_helpers_and_temporaries() {
        let source = "enum State { Off, On } int __nwnrs_authored_function() { return 2; } int \
                      __nwnrs_authored_global = 3; int raw() { return 2; } int fallback() { \
                      return 3; } void consume(int value) {} void main() { int value = \
                      State(raw(), fallback()) + __nwnrs_authored_function() + \
                      __nwnrs_authored_global; consume(value); }";
        let mut resolver = nwscript::compiler::InMemoryScriptResolver::new();
        resolver.insert_source("main", source.as_bytes().to_vec());
        let bundle = nwscript::compiler::load_source_bundle(
            &resolver,
            "main",
            nwscript::compiler::SourceLoadOptions::default(),
        )
        .expect("load extension source");
        let mut registry =
            nwscript::extension::default_macro_registry().expect("register extension macros");
        let lowered = nwscript::extension::expand_source_bundle(
            &bundle,
            &mut registry,
            nwscript::extension::MacroExpansionOptions::default(),
        )
        .expect("lower extension source");
        let generated_symbols = lowered.generated_symbols.clone();
        let script = nwscript::compiler::parse_tokens(lowered.tokens, None).expect("strict parse");
        let source_map = bundle.source_map.clone();
        let root_id = bundle.root_id;
        let mut artifacts = nwscript::compiler::compile_script_with_source_map(
            &script,
            &source_map,
            root_id,
            None,
            nwscript::compiler::CompileOptions::default(),
        )
        .expect("strict compile");
        let raw_bytes = artifacts.ndb.clone().expect("debug metadata");
        let raw = nwscript::compiler::read_ndb(&mut std::io::Cursor::new(raw_bytes))
            .expect("read raw debug metadata");
        assert!(
            raw.functions
                .iter()
                .any(|function| function.label.starts_with("__nwnrs_"))
        );
        assert!(
            raw.variables
                .iter()
                .any(|variable| variable.label.starts_with("__nwnrs_"))
        );

        hide_generated_ndb_symbols(&mut artifacts, &generated_symbols)
            .expect("filter generated metadata");
        let filtered_bytes = artifacts.ndb.expect("filtered debug metadata");
        let filtered = nwscript::compiler::read_ndb(&mut std::io::Cursor::new(filtered_bytes))
            .expect("read filtered debug metadata");
        assert!(
            filtered
                .functions
                .iter()
                .any(|function| function.label == "__nwnrs_authored_function")
        );
        assert!(
            filtered
                .variables
                .iter()
                .any(|variable| variable.label == "__nwnrs_authored_global")
        );
        assert!(filtered.functions.iter().all(|function| {
            !function.label.starts_with("__nwnrs_") || function.label == "__nwnrs_authored_function"
        }));
        assert!(filtered.variables.iter().all(|variable| {
            !variable.label.starts_with("__nwnrs_") || variable.label == "__nwnrs_authored_global"
        }));
        assert_eq!(filtered.files, raw.files);
        assert_eq!(filtered.structs, raw.structs);
        assert_eq!(filtered.lines, raw.lines);
    }
}
