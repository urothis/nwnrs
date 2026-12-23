use std::{
    cell::RefCell,
    collections::BTreeMap,
    ffi::{CStr, CString, c_char, c_void},
    ptr,
};

use nwscript::compiler::{
    CompileError, CompilerSession, CompilerSessionError, CompilerSessionOptions,
    InMemoryScriptResolver, IncludeError, LangSpecError, OptimizationFlags, ResolvedParseError,
};
use nwtypes::{
    install::prelude::{find_nwnrs_root, find_user_root, new_default_resman},
    resman::prelude::{CachePolicy, ResRef, ResType},
};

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
}

impl Default for State {
    fn default() -> Self {
        Self {
            compiler: ptr::null_mut(),
            sources:  BTreeMap::new(),
        }
    }
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

extern "C" fn write_file(
    _filename: *const c_char,
    _res_type: u16,
    _data: *const u8,
    _size: usize,
    _binary: bool,
) -> i32 {
    0
}

extern "C" fn load_file(filename: *const c_char, res_type: u16) -> bool {
    if filename.is_null() || res_type != 2009 {
        return false;
    }
    let name = unsafe { CStr::from_ptr(filename) }
        .to_string_lossy()
        .to_ascii_lowercase();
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

fn expected_probe_code(name: &str) -> Option<i32> {
    match name {
        // These are parser-default fixtures: they must remain distinct from
        // the context-sensitive undefined-identifier cases above.
        "p52" | "p53" => Some(-566),
        "p54" => Some(-622),
        _ => None,
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let probes = [
        ("p01", "void main() { int x = MISSING; }"),
        ("p02", "void main() { int x = Missing(); }"),
        ("p03", "void main() { Missing(); }"),
        ("p04", "void main() { PrintInteger(Missing()); }"),
        ("p05", "void main() { int x; x = Missing(); }"),
        ("p06", "void helper() { PrintInteger(\"x\"); }"),
        (
            "p07",
            "void helper() { PrintInteger(\"x\"); } void later() {}",
        ),
        ("p08", "object GetMaster(); void main() {} }"),
        (
            "p09",
            "object GetMaster(object oAssociate=OBJECT_SELF); void main() {} }",
        ),
        ("p10", "void main() { Later(); } void Later() {}"),
        (
            "p11",
            "void Later(); void main() { Later(); } void Later() {}",
        ),
        ("p12", "void helper() { PrintInteger(\"x\"); }"),
        ("p13", "void helper() { int x = MISSING; }"),
        ("p14", "void main() { effect e = Missing(); }"),
        ("p15", "void main() { effect e; e = Missing(); }"),
        (
            "p16",
            "object GetMaster(object oAssociate=OBJECT_SELF); void main() {}",
        ),
        ("p17", "object GetMaster(); void main() {}"),
        ("p18", "void main() { Later(); } void Later();"),
        (
            "p19",
            "void main() { int x = FutureConstant; } const int FutureConstant = 1;",
        ),
        (
            "p20",
            "const int FutureConstant = 1; void main() { int x = FutureConstant; }",
        ),
        (
            "p21",
            "void main() { int x = FutureGlobal; } int FutureGlobal;",
        ),
        (
            "p22",
            "void main() { struct Future value; } struct Future { int x; };",
        ),
        (
            "p23",
            "void main() { int x = EarlierGlobal; } int EarlierGlobal = 1;",
        ),
        (
            "p24",
            "int EarlierGlobal = 1; void main() { int x = EarlierGlobal; }",
        ),
        ("p25", "int BrokenGlobal = MISSING;"),
        ("p26", "int BrokenGlobal = Missing();"),
        ("p27", "int BrokenGlobal = MISSING; void main() {}"),
        (
            "p28",
            "void helper(int n = FutureConstant); const int FutureConstant = 1; void main() {}",
        ),
        (
            "p29",
            "const int FutureConstant = 1; void helper(int n = FutureConstant); void main() {}",
        ),
        ("p30", "void main() { int x = PrintInteger(Missing()); }"),
        ("p31", "void main() { int x = 1 + Missing(); }"),
        ("p32", "void main() { int x = (Missing()); }"),
        ("p33", "void main() { int x = -Missing(); }"),
        (
            "p34",
            "object GetMaster(object oAssociate=OBJECT_SELF) { return OBJECT_INVALID; } void \
             main() {}",
        ),
        (
            "p35",
            "object GetMaster(object oAssociate=OBJECT_SELF); object GetMaster(object \
             oAssociate=OBJECT_SELF); void main() {}",
        ),
        ("p36", "struct Foo { int x; }; struct Foo { int y; };"),
        ("p37", "struct Missing helper();"),
        ("p38", "struct Missing main();"),
        (
            "p39",
            "void helper(int n); void helper(float n); const int Broken = MISSING; void main() {}",
        ),
        (
            "p40",
            "const int Broken = MISSING; void helper(int n); void helper(float n); void main() {}",
        ),
        (
            "p41",
            "void helper(int n); void helper(int n = 1) {} void main() { helper(); }",
        ),
        ("p42", "struct Foo { struct Missing value; };"),
        (
            "p43",
            "struct Foo { int x; }; struct Foo { int y; }; void helper(int n); void helper(float \
             n); void main() {}",
        ),
        ("p44", "struct Missing helper(); void main() {}"),
        (
            "p45",
            "struct Foo { int x; }; struct Foo { int y; }; void main() {}",
        ),
        ("p46", "void main(struct Missing value) {}"),
        (
            "p47",
            "struct Missing helper(); struct Foo { int x; }; struct Foo { int y; }; void main() {}",
        ),
        ("p48", "struct Missing helper() {} void main() {}"),
        ("p49", "void helper(struct Missing value) {} void main() {}"),
        ("p50", "void helper(struct Missing value); void main() {}"),
        (
            "p51",
            "struct Missing helper(); void main() { struct Missing value; }",
        ),
        ("p52", "void helper(int value = 1 + 2); void main() {}"),
        ("p53", "void helper(int value = Missing()); void main() {}"),
        (
            "p54",
            "void helper(int value = PrintInteger(Missing())); void main() {}",
        ),
    ];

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
    let nwscript = resman
        .demand(
            &ResRef::new("nwscript", ResType(2009))?,
            CachePolicy::Bypass,
        )?
        .read_all(CachePolicy::Bypass)?;

    let mut sources = BTreeMap::from([("nwscript".to_owned(), nwscript.clone())]);
    let mut resolver = InMemoryScriptResolver::new();
    resolver.insert_source("nwscript", nwscript);
    for (name, source) in probes {
        sources.insert(name.to_owned(), source.as_bytes().to_vec());
        resolver.insert_source(name, source.as_bytes());
    }
    STATE.with(|state| state.borrow_mut().sources = sources);
    let reference = unsafe { scriptCompApiNewCompiler(2009, 2010, 2064, write_file, load_file) };
    if reference.is_null() {
        return Err("reference compiler allocation failed".into());
    }
    STATE.with(|state| state.borrow_mut().compiler = reference);
    unsafe {
        scriptCompApiInitCompiler(
            reference,
            CString::new("nwscript")?.as_ptr(),
            false,
            16,
            ptr::null(),
            CString::new("scriptout")?.as_ptr(),
        );
        scriptCompApiSetOptimizationFlags(reference, 1);
    }

    let mut options = CompilerSessionOptions::default();
    options.emit_debug = false;
    options.compile.optimizations = OptimizationFlags::O1;
    options.compile.semantic.require_entrypoint = true;
    options.compile.semantic.allow_conditional_script = true;
    let mut rust = CompilerSession::with_options(&resolver, options);
    let mut mismatches = Vec::new();

    for (name, source) in probes {
        let cname = CString::new(name)?;
        let native = unsafe { scriptCompApiCompileFile(reference, cname.as_ptr()) };
        let native_message = if native.message.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(native.message) }
                .to_string_lossy()
                .trim()
                .to_owned()
        };
        let rust_result = rust.compile_script_name(name);
        let (rust_diagnostic, rust_message) = match rust_result {
            Ok(_) => (Some(0), String::new()),
            Err(error) => (rust_code(&error), error.to_string()),
        };
        let rust_status = rust_diagnostic.map_or_else(|| "none".into(), |code| code.to_string());
        if rust_diagnostic != Some(native.code) {
            mismatches.push(format!(
                "{name}: native code {} differs from Rust {}",
                native.code,
                rust_diagnostic.map_or_else(|| "none".to_owned(), |code| code.to_string())
            ));
        }
        if let Some(expected) = expected_probe_code(name) {
            if native.code != expected {
                mismatches.push(format!(
                    "{name}: native code {} differs from expected {expected}",
                    native.code
                ));
            }
            if rust_diagnostic != Some(expected) {
                mismatches.push(format!(
                    "{name}: Rust code {} differs from expected {expected}",
                    rust_diagnostic.map_or_else(|| "none".to_owned(), |code| code.to_string())
                ));
            }
        }
        println!("{name}: {source}");
        println!("  ref  {} {native_message}", native.code);
        println!("  rust {rust_status} {rust_message}");
    }

    unsafe { scriptCompApiDestroyCompiler(reference) };
    STATE.with(|state| state.borrow_mut().compiler = ptr::null_mut());
    if !mismatches.is_empty() {
        eprintln!("diagnostic probe failed:");
        for mismatch in mismatches {
            eprintln!("  {mismatch}");
        }
        return Err("reference/Rust diagnostic probe mismatch".into());
    }
    Ok(())
}
