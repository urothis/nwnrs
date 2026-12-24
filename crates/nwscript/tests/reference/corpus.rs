use std::{
    cell::RefCell,
    collections::BTreeMap,
    ffi::{CStr, CString, c_char, c_void},
    fmt::Write as _,
    path::PathBuf,
    ptr,
};

use nwscript::compiler::{
    CompileError, CompilerSession, CompilerSessionError, CompilerSessionOptions,
    InMemoryScriptResolver, IncludeError, LangSpecError, OptimizationFlags, ResolvedParseError,
};
use nwtypes::{
    checksums::sha256_digest,
    install::prelude::{find_nwnrs_root, find_user_root, new_default_resman},
    resman::prelude::{CachePolicy, ResType},
};

const NSS: ResType = ResType(2009);
const NCS: u16 = 2010;
const NDB: u16 = 2064;

#[repr(C)]
struct NativeCompileResult {
    code:    i32,
    message: *const c_char,
}

unsafe extern "C" {
    fn scriptCompApiNewCompiler(
        src: i32,
        bin: i32,
        dbg: i32,
        writer: extern "C" fn(*const c_char, u16, *const u8, usize, bool) -> i32,
        loader: extern "C" fn(*const c_char, u16) -> bool,
    ) -> *mut c_void;
    fn scriptCompApiInitCompiler(
        instance: *mut c_void,
        lang: *const c_char,
        write_debug: bool,
        max_include_depth: i32,
        graphviz_out: *const c_char,
        output_alias: *const c_char,
    );
    fn scriptCompApiCompileFile(
        instance: *mut c_void,
        filename: *const c_char,
    ) -> NativeCompileResult;
    fn scriptCompApiDeliverFile(instance: *mut c_void, data: *const c_char, size: usize);
    fn scriptCompApiSetOptimizationFlags(instance: *mut c_void, flags: u32);
    fn scriptCompApiDestroyCompiler(instance: *mut c_void);
}

struct State {
    compiler: *mut c_void,
    sources:  BTreeMap<String, Vec<u8>>,
    debug:    Option<Vec<u8>>,
    output:   Option<Vec<u8>>,
}

struct InputRecord {
    sha256: String,
    origin: String,
}

impl Default for State {
    fn default() -> Self {
        Self {
            compiler: ptr::null_mut(),
            sources:  BTreeMap::new(),
            debug:    None,
            output:   None,
        }
    }
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

extern "C" fn write_file(
    _filename: *const c_char,
    res_type: u16,
    data: *const u8,
    size: usize,
    _binary: bool,
) -> i32 {
    if !matches!(res_type, NCS | NDB) || (data.is_null() && size != 0) {
        return 1;
    }
    let bytes = if size == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(data, size) }.to_vec()
    };
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        if res_type == NCS {
            state.output = Some(bytes);
        } else {
            state.debug = Some(bytes);
        }
    });
    0
}

extern "C" fn load_file(filename: *const c_char, res_type: u16) -> bool {
    if filename.is_null() || res_type != NSS.0 {
        return false;
    }
    let mut name = unsafe { CStr::from_ptr(filename) }
        .to_string_lossy()
        .to_ascii_lowercase();
    if let Some(stripped) = name.strip_suffix(".nss") {
        name = stripped.to_owned();
    }
    STATE.with(|state| {
        let state = state.borrow();
        let Some(bytes) = state.sources.get(&name) else {
            return false;
        };
        unsafe {
            scriptCompApiDeliverFile(state.compiler, bytes.as_ptr().cast(), bytes.len());
        }
        true
    })
}

fn rust_code(error: &CompilerSessionError) -> Option<i32> {
    fn source(error: &nwscript::compiler::SourceError) -> Option<i32> {
        error.code().map(|code| code.code())
    }
    fn include(error: &IncludeError) -> Option<i32> {
        match error {
            IncludeError::Cancelled(_) => None,
            IncludeError::Source(error) => source(error),
            IncludeError::Lex(error) => Some(error.code.code()),
        }
    }
    match error {
        CompilerSessionError::Cancelled(_) => None,
        CompilerSessionError::Source(error) => source(error),
        CompilerSessionError::Include(error) => include(error),
        CompilerSessionError::LangSpec(error) => match error {
            LangSpecError::Cancelled(_) => None,
            LangSpecError::Source(error) => source(error),
            LangSpecError::Lex(error) => Some(error.code.code()),
            LangSpecError::Parse {
                code, ..
            } => Some(code.code()),
        },
        CompilerSessionError::Compile(error) => match error {
            CompileError::Parse(ResolvedParseError::Parse(error)) => Some(error.code.code()),
            CompileError::Parse(ResolvedParseError::Include(error)) => include(error),
            CompileError::Semantic(error) => Some(error.code.code()),
            CompileError::Hir(_) => None,
            CompileError::Codegen(error) => error.code.map(|code| code.code()),
        },
    }
}

fn field(value: &str) -> String {
    value.replace(['\t', '\r', '\n'], " ")
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let output_dir = std::env::args_os()
        .nth(1)
        .map_or_else(|| PathBuf::from("audit-output"), PathBuf::from);
    std::fs::create_dir_all(&output_dir)?;

    let level = std::env::var("NWNRS_AUDIT_LEVEL").unwrap_or_else(|_| "O1".into());
    let flags = match level.as_str() {
        "O0" => OptimizationFlags::O0,
        "O1" => OptimizationFlags::O1,
        "O2" => OptimizationFlags::O2,
        "O3" => OptimizationFlags::O3,
        _ => return Err("NWNRS_AUDIT_LEVEL must be O0, O1, O2 or O3".into()),
    };
    let debug = match std::env::var("NWNRS_AUDIT_DEBUG").as_deref() {
        Ok("1") => true,
        Ok("0") | Err(std::env::VarError::NotPresent) => false,
        _ => return Err("NWNRS_AUDIT_DEBUG must be 0 or 1".into()),
    };
    let root = find_nwnrs_root("")?;
    let user = find_user_root("")?;
    let keys = [
        "nwn_base".to_owned(),
        "nwn_base_loc".to_owned(),
        "nwn_retail".to_owned(),
        "nwn_retail_loc".to_owned(),
    ];
    let mut resman =
        new_default_resman(root, user, "english", 0, true, false, &keys, &[], &[], &[])?;

    let mut names = resman
        .contents()
        .into_iter()
        .filter(|rr| rr.res_type() == NSS)
        .map(|rr| rr.res_ref().to_ascii_lowercase())
        .collect::<Vec<_>>();
    names.sort();
    names.dedup();
    if names.len() != 4_144 || !names.iter().any(|name| name == "nwscript") {
        return Err(format!(
            "unexpected corpus: {} effective NSS resources; nwscript present={}",
            names.len(),
            names.iter().any(|name| name == "nwscript")
        )
        .into());
    }

    let mut sources = BTreeMap::new();
    let mut inputs = BTreeMap::new();
    let mut corpus_manifest = String::new();
    let mut resolver = InMemoryScriptResolver::new();
    for name in &names {
        let rr = nwtypes::resman::ResRef::new(name, NSS)?;
        let resource = resman.demand(&rr, CachePolicy::Bypass)?;
        let bytes = resource.read_all(CachePolicy::Bypass)?;
        let input_sha256 = sha256_digest(&bytes).to_string();
        let origin = resource.origin().to_string();
        writeln!(&mut corpus_manifest, "{name}\t{input_sha256}")?;
        inputs.insert(
            name.clone(),
            InputRecord {
                sha256: input_sha256,
                origin,
            },
        );
        resolver.insert_source(name, bytes.clone());
        sources.insert(name.clone(), bytes);
    }
    let corpus_manifest_sha256 = sha256_digest(corpus_manifest.as_bytes()).to_string();
    STATE.with(|state| state.borrow_mut().sources = sources);

    let reference =
        unsafe { scriptCompApiNewCompiler(2009, NCS.into(), NDB.into(), write_file, load_file) };
    if reference.is_null() {
        return Err("reference compiler allocation failed".into());
    }
    STATE.with(|state| state.borrow_mut().compiler = reference);
    unsafe {
        scriptCompApiInitCompiler(
            reference,
            CString::new("nwscript")?.as_ptr(),
            debug,
            16,
            ptr::null(),
            CString::new("scriptout")?.as_ptr(),
        );
        scriptCompApiSetOptimizationFlags(reference, flags.bits().into());
    }

    let mut options = CompilerSessionOptions::default();
    options.emit_debug = debug;
    options.compile.optimizations = flags;
    options.compile.semantic.require_entrypoint = true;
    options.compile.semantic.allow_conditional_script = true;
    let mut rust = CompilerSession::with_options(&resolver, options);

    let mut rows = String::from(concat!(
        "name\tinput_sha256\tsource_origin\treference_status\treference_code\treference_len\t",
        "reference_sha256\t",
        "rust_status\trust_code\trust_len\trust_sha256\tmatch\tfirst_difference\t",
        "reference_message\trust_message\tndb_match\tndb_first_difference\n",
    ));
    let mut reference_success = 0usize;
    let mut rust_success = 0usize;
    let mut both_success = 0usize;
    let mut exact = 0usize;
    let mut debug_mismatches = 0usize;
    let mut byte_mismatches = 0usize;
    let mut classification_mismatches = 0usize;
    let mut both_failed = 0usize;
    let mut matching_codes = 0usize;
    let mut differing_codes = 0usize;
    let mut harness_failures = 0usize;
    let mut mismatches = Vec::new();

    for (index, name) in names.iter().enumerate() {
        STATE.with(|state| {
            let mut state = state.borrow_mut();
            state.output = None;
            state.debug = None;
        });
        let native =
            unsafe { scriptCompApiCompileFile(reference, CString::new(name.as_str())?.as_ptr()) };
        let native_message = if native.message.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(native.message) }
                .to_string_lossy()
                .trim()
                .to_owned()
        };
        let native_output = STATE.with(|state| state.borrow_mut().output.take());
        let native_debug = STATE.with(|state| state.borrow_mut().debug.take());
        let native_ok = native.code == 0;
        if native_ok {
            reference_success += 1;
            if native_output.is_none() {
                harness_failures += 1;
            }
        }

        let rust_result = rust.compile_script_name(name);
        let (rust_output, rust_debug, rust_error, rust_message) = match rust_result {
            Ok(artifacts) => {
                rust_success += 1;
                (Some(artifacts.ncs), artifacts.ndb, None, String::new())
            }
            Err(error) => (None, None, rust_code(&error), error.to_string()),
        };
        let rust_ok = rust_output.is_some();

        let (is_match, first_difference) = match (&native_output, &rust_output) {
            (Some(native), Some(current)) => {
                both_success += 1;
                if native == current {
                    exact += 1;
                    (true, None)
                } else {
                    byte_mismatches += 1;
                    let first = native
                        .iter()
                        .zip(current)
                        .position(|(left, right)| left != right)
                        .unwrap_or_else(|| native.len().min(current.len()));
                    mismatches.push(format!("{name}: byte mismatch at {first}"));
                    (false, Some(first))
                }
            }
            (None, None) if !native_ok && !rust_ok => {
                both_failed += 1;
                if Some(native.code) == rust_error {
                    matching_codes += 1;
                    (true, None)
                } else {
                    differing_codes += 1;
                    mismatches.push(format!(
                        "{name}: rejection-code mismatch, reference {}, Rust {}",
                        native.code,
                        rust_error.map_or_else(|| "none".to_owned(), |code| code.to_string())
                    ));
                    (false, None)
                }
            }
            _ => {
                classification_mismatches += 1;
                mismatches.push(format!(
                    "{name}: classification mismatch, reference {}, Rust {}",
                    if native_ok { "success" } else { "failure" },
                    if rust_ok { "success" } else { "failure" },
                ));
                (false, None)
            }
        };

        let mut debug_match = "";
        let mut debug_offset = String::new();
        if debug && native_ok && rust_ok {
            if let (Some(left), Some(right)) = (&native_debug, &rust_debug) {
                if left == right {
                    debug_match = "true";
                } else {
                    let offset = left
                        .iter()
                        .zip(right)
                        .position(|(a, b)| a != b)
                        .unwrap_or(left.len().min(right.len()));
                    debug_offset = offset.to_string();
                    mismatches.push(format!("{name}: NDB byte mismatch at {offset}"));
                }
            } else {
                mismatches.push(format!("{name}: missing NDB output"));
            }
            if debug_match.is_empty() {
                debug_match = "false";
                debug_mismatches += 1;
            }
        }
        let native_len = native_output.as_ref().map(Vec::len);
        let rust_len = rust_output.as_ref().map(Vec::len);
        let native_hash = native_output.as_ref().map(sha256_digest);
        let rust_hash = rust_output.as_ref().map(sha256_digest);
        let input = inputs
            .get(name)
            .ok_or_else(|| format!("missing input record for {name}"))?;
        write!(
            rows,
            "{name}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{is_match}\t{}\t{}\t{}",
            input.sha256,
            field(&input.origin),
            if native_ok { "success" } else { "failure" },
            if native_ok {
                String::new()
            } else {
                native.code.to_string()
            },
            native_len.map_or_else(String::new, |value| value.to_string()),
            native_hash.map_or_else(String::new, |value| value.to_string()),
            if rust_ok { "success" } else { "failure" },
            rust_error.map_or_else(String::new, |value| value.to_string()),
            rust_len.map_or_else(String::new, |value| value.to_string()),
            rust_hash.map_or_else(String::new, |value| value.to_string()),
            first_difference.map_or_else(String::new, |value| value.to_string()),
            field(&native_message),
            field(&rust_message),
        )?;
        writeln!(rows, "\t{debug_match}\t{debug_offset}")?;

        if (index + 1) % 100 == 0 || index + 1 == names.len() {
            eprintln!("audited {}/{}", index + 1, names.len());
        }
    }

    unsafe { scriptCompApiDestroyCompiler(reference) };
    STATE.with(|state| state.borrow_mut().compiler = ptr::null_mut());

    let mut summary = String::from("# Exhaustive NWScript compiler parity audit\n\n");
    writeln!(
        summary,
        "- Optimization level: {level}, debug enabled: {debug}"
    )?;
    writeln!(summary, "- Total effective NSS resources: {}", names.len())?;
    writeln!(
        summary,
        "- Corpus manifest SHA-256: {corpus_manifest_sha256}"
    )?;
    writeln!(
        summary,
        "- Reference successes / failures: {reference_success} / {}",
        names.len() - reference_success
    )?;
    writeln!(
        summary,
        "- Rust successes / failures: {rust_success} / {}",
        names.len() - rust_success
    )?;
    if debug {
        writeln!(
            summary,
            "- Exact NDB byte matches: {}",
            both_success - debug_mismatches
        )?;
        writeln!(summary, "- NDB byte mismatches: {debug_mismatches}")?;
    }
    writeln!(summary, "- Both succeeded: {both_success}")?;
    writeln!(summary, "- Exact NCS byte matches: {exact}")?;
    writeln!(summary, "- NCS byte mismatches: {byte_mismatches}")?;
    writeln!(
        summary,
        "- Success/failure classification mismatches: {classification_mismatches}"
    )?;
    writeln!(summary, "- Both failed: {both_failed}")?;
    writeln!(summary, "- Matching rejection codes: {matching_codes}")?;
    writeln!(summary, "- Mismatching rejection codes: {differing_codes}")?;
    writeln!(summary, "- Harness failures: {harness_failures}")?;
    if !mismatches.is_empty() {
        summary.push_str("\n## Mismatches\n\n");
        for mismatch in mismatches {
            writeln!(summary, "- {mismatch}")?;
        }
    }

    std::fs::write(output_dir.join("corpus-manifest.tsv"), corpus_manifest)?;
    std::fs::write(output_dir.join("results.tsv"), rows)?;
    std::fs::write(output_dir.join("summary.md"), &summary)?;
    print!("{summary}");
    if debug_mismatches != 0
        || byte_mismatches != 0
        || classification_mismatches != 0
        || differing_codes != 0
        || harness_failures != 0
    {
        return Err(format!(
            "parity audit failed: NDB mismatches={debug_mismatches}, NCS \
             mismatches={byte_mismatches}, classification mismatches={classification_mismatches}, \
             rejection-code mismatches={differing_codes}, harness failures={harness_failures}"
        )
        .into());
    }
    Ok(())
}
