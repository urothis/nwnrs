use std::{
    cell::RefCell,
    collections::BTreeMap,
    ffi::{CStr, CString, c_char, c_void},
    ptr,
};

use nwscript::{
    compiler::{
        CompilerSession, CompilerSessionOptions, InMemoryScriptResolver, OptimizationFlags,
        SourceLoadOptions, load_source_bundle,
    },
    extension::{MacroExpansionOptions, default_macro_registry, expand_source_bundle},
};
use nwtypes::{
    install::prelude::{find_nwnrs_root, find_user_root, new_default_resman},
    resman::prelude::{CachePolicy, ResRef, ResType},
};

const NSS: ResType = ResType(2009);
const NCS: u16 = 2010;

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
    output:   Option<Vec<u8>>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            compiler: ptr::null_mut(),
            sources:  BTreeMap::new(),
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
    if res_type != NCS || (data.is_null() && size != 0) {
        return 1;
    }
    let bytes = if size == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(data, size) }.to_vec()
    };
    STATE.with(|state| state.borrow_mut().output = Some(bytes));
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

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let fixtures = [
        (
            "extension_match",
            "enum State { Off, On } type Level = State; static_assert(1); int choose(Level value) \
             { return match value { State::Off => 4, _ => 9 }; } void main() { int result = \
             choose(State::On); }",
        ),
        (
            "extension_float",
            "enum Ratio : float { Low = 0.5f, High = 1.5f } float choose(Ratio value) { return \
             float(value); } void main() { float result = choose(Ratio::High); }",
        ),
        (
            "extension_string_switch",
            "enum Name : string { A = \"a\", B = \"b\" } int choose(Name value) { switch (value) \
             { case Name::A: return 1; default: return 2; } return 0; } void main() { int result \
             = choose(Name::B); }",
        ),
    ];

    let root = find_nwnrs_root("")?;
    let user = find_user_root("")?;
    let mut resman = new_default_resman(
        root,
        user,
        "english",
        0,
        true,
        false,
        &[
            "nwn_base".to_owned(),
            "nwn_base_loc".to_owned(),
            "nwn_retail".to_owned(),
            "nwn_retail_loc".to_owned(),
        ],
        &[],
        &[],
        &[],
    )?;
    let nwscript = resman
        .demand(&ResRef::new("nwscript", NSS)?, CachePolicy::Bypass)?
        .read_all(CachePolicy::Bypass)?;

    let mut lowered_sources = BTreeMap::from([("nwscript".to_owned(), nwscript)]);
    for (name, authored) in fixtures {
        let mut authored_resolver = InMemoryScriptResolver::new();
        authored_resolver.insert_source(name, authored);
        let bundle = load_source_bundle(&authored_resolver, name, SourceLoadOptions::default())?;
        let mut registry = default_macro_registry()?;
        let lowered =
            expand_source_bundle(&bundle, &mut registry, MacroExpansionOptions::default())?;
        lowered_sources.insert(name.to_owned(), lowered.formatted_source);
    }

    let mut rust_resolver = InMemoryScriptResolver::new();
    for (name, source) in &lowered_sources {
        rust_resolver.insert_source(name, source.clone());
    }
    let mut options = CompilerSessionOptions::default();
    options.emit_debug = false;
    options.compile.optimizations = OptimizationFlags::O1;
    options.compile.semantic.require_entrypoint = true;
    let mut rust = CompilerSession::with_options(&rust_resolver, options);

    STATE.with(|state| state.borrow_mut().sources = lowered_sources);
    let reference = unsafe { scriptCompApiNewCompiler(2009, 2010, 2064, write_file, load_file) };
    if reference.is_null() {
        return Err("reference compiler allocation failed".into());
    }
    STATE.with(|state| state.borrow_mut().compiler = reference);
    let langspec = CString::new("nwscript")?;
    let empty = CString::new("")?;
    unsafe {
        scriptCompApiInitCompiler(
            reference,
            langspec.as_ptr(),
            false,
            32,
            empty.as_ptr(),
            empty.as_ptr(),
        );
        scriptCompApiSetOptimizationFlags(reference, 0x1);
    }

    let result = (|| -> Result<(), Box<dyn std::error::Error>> {
        for (name, _) in fixtures {
            STATE.with(|state| state.borrow_mut().output = None);
            let native =
                unsafe { scriptCompApiCompileFile(reference, CString::new(name)?.as_ptr()) };
            if native.code != 0 {
                let message = if native.message.is_null() {
                    String::new()
                } else {
                    unsafe { CStr::from_ptr(native.message) }
                        .to_string_lossy()
                        .into_owned()
                };
                return Err(format!(
                    "{name}: reference rejected lowered source {}: {message}",
                    native.code
                )
                .into());
            }
            let native_ncs = STATE
                .with(|state| state.borrow_mut().output.take())
                .ok_or_else(|| format!("{name}: reference emitted no NCS"))?;
            let rust_ncs = rust.compile_script_name(name)?.ncs;
            if native_ncs != rust_ncs {
                return Err(format!("{name}: lowered NCS bytes differ").into());
            }
            println!("{name}: exact NCS match ({} bytes)", rust_ncs.len());
        }
        Ok(())
    })();
    unsafe { scriptCompApiDestroyCompiler(reference) };
    result
}
