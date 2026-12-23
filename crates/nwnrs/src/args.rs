use std::path::PathBuf;

use argh::FromArgs;

#[derive(FromArgs)]
/// Neverwinter Nights utility CLI.
pub(crate) struct Cli {
    #[argh(subcommand)]
    pub(crate) command: Command,
}

#[derive(FromArgs)]
#[argh(subcommand)]
pub(crate) enum Command {
    #[cfg(feature = "tooling")]
    Compile(CompileCmd),
    #[cfg(feature = "tooling")]
    Convert(ConvertCmd),
    #[cfg(feature = "tooling")]
    Expand(ExpandCmd),
    #[cfg(feature = "tooling")]
    Inspect(InspectCmd),
    #[cfg(feature = "tooling")]
    Init(InitCmd),
    #[cfg(feature = "tooling")]
    New(NewCmd),
    #[cfg(feature = "tooling")]
    Pack(PackCmd),
    #[cfg(feature = "tooling")]
    Unpack(UnpackCmd),
    #[cfg(feature = "tooling")]
    Nwsync(NwsyncCmd),
    #[cfg(feature = "tooling")]
    Nwpkg(NwpkgCmd),
}

#[cfg(feature = "tooling")]
#[derive(FromArgs, Clone)]
#[argh(subcommand, name = "compile")]
/// compile NWScript files
pub(crate) struct CompileCmd {
    #[argh(switch, short = 'f')]
    /// overwrite existing NCS, NDB, and Graphviz output files
    pub(crate) force: bool,

    #[argh(switch, short = 'g')]
    /// write NDB debugger output
    pub(crate) debug: bool,

    #[argh(switch)]
    /// allow include-only sources without main/StartingConditional
    pub(crate) no_entrypoint_check: bool,

    #[argh(option)]
    /// explicit nwscript.nss path instead of normal resource lookup
    pub(crate) langspec: Option<PathBuf>,

    #[argh(option)]
    /// add an #include directory (repeatable)
    pub(crate) include_dir: Vec<PathBuf>,

    #[argh(option, default = "String::from(\"O1\")")]
    /// optimization preset: O0, O1, O2, or O3; defaults to safe O1
    pub(crate) optimization: String,

    #[argh(option)]
    /// exact optimization flag set; may repeat and overrides the preset
    pub(crate) optimization_flag: Vec<String>,

    #[argh(option, default = "16")]
    /// maximum recursive include depth from 1 through 200
    pub(crate) max_include_depth: usize,

    #[argh(option)]
    /// write Graphviz syntax-tree images into this directory
    pub(crate) graphviz: Option<PathBuf>,

    #[argh(option, default = "String::from(\"svg\")")]
    /// graphviz output format: svg, png, pdf, or dot; defaults to svg
    pub(crate) graphviz_format: String,

    #[argh(switch)]
    /// keep the DOT files used to render graphs
    pub(crate) keep_graphviz_dot: bool,

    #[argh(switch)]
    /// compile without writing output files
    pub(crate) simulate: bool,

    #[argh(option, default = "String::from(\"text\")")]
    /// diagnostic output format: text or json
    pub(crate) diagnostic_format: String,

    #[argh(switch, short = 'y')]
    /// keep compiling after an error
    pub(crate) continue_on_error: bool,

    #[argh(switch, short = 'R')]
    /// recurse into input directories
    pub(crate) recurse: bool,

    #[argh(switch)]
    /// follow symlinks while collecting input directories
    pub(crate) follow_symlinks: bool,

    #[argh(option, short = 'j')]
    /// parallel compile workers; defaults to available CPU parallelism
    pub(crate) jobs: Option<usize>,

    #[argh(option, short = 'o')]
    /// exact NCS output path, relative or absolute; only valid with one input
    pub(crate) output: Option<PathBuf>,

    #[argh(option, short = 'd')]
    /// directory for compiled NCS and NDB artifacts
    pub(crate) directory: Option<PathBuf>,

    #[argh(option)]
    /// explicit Neverwinter Nights installation root
    pub(crate) root: Option<PathBuf>,

    #[argh(option)]
    /// explicit Neverwinter Nights user directory
    pub(crate) user: Option<PathBuf>,

    #[argh(option, default = "String::from(\"english\")")]
    /// installation language used for resource lookup
    pub(crate) language: String,

    #[argh(switch)]
    /// include the installation override directory in resource lookup
    pub(crate) load_ovr: bool,

    #[argh(positional)]
    /// source files or directories to compile
    pub(crate) paths: Vec<PathBuf>,
}

#[cfg(feature = "tooling")]
#[derive(FromArgs, Clone)]
#[argh(subcommand, name = "expand")]
/// preprocess includes and print fully expanded NWScript source
pub(crate) struct ExpandCmd {
    #[argh(switch, short = 'f')]
    /// overwrite an existing --output file
    pub(crate) force: bool,

    #[argh(switch)]
    /// report each macro invocation and its immediate expansion on stderr
    pub(crate) trace_macros: bool,

    #[argh(option, short = 'o')]
    /// write expanded source to this file instead of stdout
    pub(crate) output: Option<PathBuf>,

    #[argh(option)]
    /// add an #include directory (repeatable)
    pub(crate) include_dir: Vec<PathBuf>,

    #[argh(option, default = "16")]
    /// maximum recursive include depth from 1 through 200
    pub(crate) max_include_depth: usize,

    #[argh(option)]
    /// explicit Neverwinter Nights installation root
    pub(crate) root: Option<PathBuf>,

    #[argh(option)]
    /// explicit Neverwinter Nights user directory
    pub(crate) user: Option<PathBuf>,

    #[argh(option, default = "String::from(\"english\")")]
    /// installation language used for resource lookup
    pub(crate) language: String,

    #[argh(switch)]
    /// include the installation override directory in resource lookup
    pub(crate) load_ovr: bool,

    #[argh(positional)]
    /// NWScript source file to expand
    pub(crate) input: PathBuf,
}

#[cfg(feature = "tooling")]
#[derive(FromArgs)]
#[argh(subcommand, name = "convert")]
/// convert supported NWN textures and mdl files
pub(crate) struct ConvertCmd {
    #[argh(switch, short = 'f')]
    /// overwrite existing output files
    pub(crate) force: bool,

    #[argh(option, default = "String::from(\"dxt5\")")]
    /// dds block format when OUTPUT ends in .dds: dxt1 or dxt5
    pub(crate) dds_format: String,

    #[argh(option)]
    /// install root for install-backed conversions such as utc -> obj
    pub(crate) root: Option<PathBuf>,

    #[argh(option)]
    /// user directory for install-backed conversions; defaults to autodetect
    pub(crate) user: Option<PathBuf>,

    #[argh(option, default = "String::from(\"english\")")]
    /// install language for install-backed conversions
    pub(crate) language: String,

    #[argh(switch)]
    /// include the install override directory for install-backed conversions
    pub(crate) load_ovr: bool,

    #[argh(option)]
    /// explicit animation name to snapshot for obj export
    pub(crate) animation: Option<String>,

    #[argh(option)]
    /// animation time in seconds for obj export
    pub(crate) time: Option<f32>,

    #[argh(switch)]
    /// list available animations for mdl or utc input and exit
    pub(crate) list_animations: bool,

    #[argh(switch)]
    /// embed original compiled mdl bytes in decompiled ASCII comments
    pub(crate) preserve_compiled_source: bool,

    #[argh(positional)]
    /// input file path
    pub(crate) input: PathBuf,

    #[argh(positional)]
    /// output file path when converting to a new file
    pub(crate) output: Option<PathBuf>,
}

#[cfg(feature = "tooling")]
#[derive(FromArgs)]
#[argh(subcommand, name = "inspect")]
/// inspect a single NWN resource file by extension
// This struct has 8 bool fields, exceeding clippy::pedantic's threshold of 3.
// They cannot be collapsed into enums or a state machine because argh requires
// bool fields for `#[argh(switch)]`, and each flag is an independent CLI option
// with no mutual exclusivity
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct InspectCmd {
    #[argh(switch)]
    /// for .ncs files, show internal opcode and auxiliary names
    pub(crate) internal_names: bool,

    #[argh(option, default = "15")]
    /// for .ncs files, maximum rendered string length before truncation
    pub(crate) max_string_length: usize,

    #[argh(switch)]
    /// for .ncs files, require a sibling .ndb file
    pub(crate) require_ndb: bool,

    #[argh(switch)]
    /// for .ncs files, ignore a sibling .ndb file
    pub(crate) no_ndb: bool,

    #[argh(switch)]
    /// for .ncs files, hide source lines even when debug data is available
    pub(crate) no_source_weave: bool,

    #[argh(switch)]
    /// for .ncs files, suppress per-function local offsets
    pub(crate) no_local_offsets: bool,

    #[argh(switch)]
    /// for .ncs files, omit synthetic jump labels
    pub(crate) no_labels: bool,

    #[argh(switch)]
    /// for .ncs files, suppress global offsets
    pub(crate) no_offsets: bool,

    #[argh(switch)]
    /// for .ncs files, omit nwscript.nss builtin action names
    pub(crate) no_langspec: bool,

    #[argh(option)]
    /// for .ncs files, explicit nwscript.nss path instead of installation
    /// lookup
    pub(crate) langspec: Option<PathBuf>,

    #[argh(option)]
    /// explicit Neverwinter Nights installation root for resource lookup
    pub(crate) root: Option<PathBuf>,

    #[argh(option)]
    /// explicit Neverwinter Nights user directory for resource lookup
    pub(crate) user: Option<PathBuf>,

    #[argh(option, default = "String::from(\"english\")")]
    /// installation language used for resource lookup
    pub(crate) language: String,

    #[argh(switch)]
    /// include the installation override directory in resource lookup
    pub(crate) load_ovr: bool,

    #[argh(positional)]
    /// path to the file to inspect
    pub(crate) path: PathBuf,
}

#[cfg(feature = "tooling")]
#[derive(FromArgs)]
#[argh(subcommand, name = "unpack")]
/// unpack a resource into a directory
pub(crate) struct UnpackCmd {
    #[argh(option, short = 'd', default = "PathBuf::from(\".\")")]
    /// destination directory
    pub(crate) directory: PathBuf,

    #[argh(switch, short = 'f')]
    /// overwrite existing output files
    pub(crate) force: bool,

    #[argh(option, default = "String::from(\"english\")")]
    /// language used for native resource text without embedded language
    /// metadata
    pub(crate) language: String,

    #[argh(positional)]
    /// input file to unpack
    pub(crate) input: PathBuf,
}

#[cfg(feature = "tooling")]
#[derive(FromArgs)]
#[argh(subcommand, name = "init")]
/// initialize an NWN project in an existing directory
pub(crate) struct InitCmd {
    #[argh(option)]
    /// project kind such as utc, 2da, tlk, ssf, mdl, tga, dds, plt, jui,
    /// ncs, mod, hak, nwm, erf, key, or include
    pub(crate) kind: Option<String>,

    #[argh(positional)]
    /// directory to initialize; defaults to the current directory
    pub(crate) path: Option<PathBuf>,
}

#[cfg(feature = "tooling")]
#[derive(FromArgs)]
#[argh(subcommand, name = "new")]
/// create a new NWN project directory
pub(crate) struct NewCmd {
    #[argh(option)]
    /// project kind such as utc, 2da, tlk, ssf, mdl, tga, dds, plt, jui,
    /// ncs, mod, hak, nwm, erf, key, or include
    pub(crate) kind: Option<String>,

    #[argh(positional)]
    /// directory to create
    pub(crate) path: PathBuf,
}

#[cfg(feature = "tooling")]
#[derive(FromArgs, Clone)]
#[argh(subcommand, name = "pack")]
/// pack resources into NWN binary form, including compiling NWScript source
pub(crate) struct PackCmd {
    #[argh(switch, short = 'f')]
    /// overwrite existing output files
    pub(crate) force: bool,

    #[argh(switch)]
    /// when packing .nss to .ncs, also write debugger output as a sibling .ndb
    /// file
    pub(crate) debug: bool,

    #[argh(switch)]
    /// allow include-only .nss inputs without main/StartingConditional
    pub(crate) no_entrypoint_check: bool,

    #[argh(option)]
    /// explicit nwscript.nss path for compiled .nss inputs
    pub(crate) langspec: Option<PathBuf>,

    #[argh(option)]
    /// add an #include directory for .nss files (repeatable)
    pub(crate) include_dir: Vec<PathBuf>,

    #[argh(option, default = "String::from(\"O1\")")]
    /// optimization level for compiled .nss inputs; defaults to safe O1
    pub(crate) optimization: String,

    #[argh(option)]
    /// exact NWScript optimization flag set; may repeat and overrides preset
    pub(crate) optimization_flag: Vec<String>,

    #[argh(option, short = 'j')]
    /// parallel NWScript compile workers; defaults to available CPU parallelism
    pub(crate) jobs: Option<usize>,

    #[argh(option, default = "String::from(\"V1\")")]
    /// data file version to write (V1 or E1)
    pub(crate) data_version: String,

    #[argh(option, default = "String::from(\"none\")")]
    /// compression for E1 (none, zlib, zstd)
    pub(crate) data_compression: String,

    #[argh(switch)]
    /// do not squash bif files into the same directory as the key
    pub(crate) no_squash: bool,

    #[argh(switch)]
    /// don't follow symlinks
    pub(crate) no_symlinks: bool,

    #[argh(option, short = 'e')]
    /// override archive header type when packing erf/mod/hak/nwm
    pub(crate) erf_type: Option<String>,

    #[argh(option)]
    /// package mode: explicit NWN install root override
    pub(crate) root: Option<PathBuf>,

    #[argh(option)]
    /// package mode: explicit NWN user directory override
    pub(crate) user: Option<PathBuf>,

    #[argh(option)]
    /// package mode: language root under root/lang to resolve
    pub(crate) language: Option<String>,

    #[argh(positional)]
    /// explicit pack mode: INPUT OUTPUT; package mode: `KEY_NAME` `OUTPUT_DIR`
    pub(crate) paths: Vec<PathBuf>,
}

#[cfg(feature = "tooling")]
pub(crate) struct KeyPackCmd {
    pub(crate) data_version:        String,
    pub(crate) data_compression:    String,
    pub(crate) no_squash:           bool,
    pub(crate) no_symlinks:         bool,
    pub(crate) force:               bool,
    pub(crate) debug:               bool,
    pub(crate) no_entrypoint_check: bool,
    pub(crate) langspec:            Option<PathBuf>,
    pub(crate) include_dir:         Vec<PathBuf>,
    pub(crate) optimization:        String,
    pub(crate) optimization_flag:   Vec<String>,
    pub(crate) jobs:                Option<usize>,
    pub(crate) key:                 String,
    pub(crate) source:              PathBuf,
    pub(crate) destination:         PathBuf,
}

#[cfg(feature = "tooling")]
pub(crate) struct KeyUnpackCmd {
    pub(crate) force:       bool,
    pub(crate) key:         PathBuf,
    pub(crate) destination: PathBuf,
    pub(crate) language:    nwpkg::ProjectLanguage,
}

#[cfg(feature = "tooling")]
#[derive(FromArgs)]
#[argh(subcommand, name = "nwsync")]
/// nwsync repository utilities
pub(crate) struct NwsyncCmd {
    #[argh(subcommand)]
    pub(crate) command: NwsyncCommand,
}

#[cfg(feature = "tooling")]
#[derive(FromArgs)]
#[argh(subcommand)]
pub(crate) enum NwsyncCommand {
    Print(NwsyncPrintCmd),
    Fetch(NwsyncFetchCmd),
    Prune(NwsyncPruneCmd),
    Write(NwsyncWriteCmd),
}

#[cfg(feature = "tooling")]
#[derive(FromArgs)]
#[argh(subcommand, name = "print")]
/// print manifest contents from a manifest file or nwsync repository
pub(crate) struct NwsyncPrintCmd {
    #[argh(option)]
    /// manifest sha1 to print when INPUT is a nwsync repository
    pub(crate) manifest: Option<String>,

    #[argh(positional)]
    /// manifest file or nwsync repository root
    pub(crate) input: PathBuf,
}

#[cfg(feature = "tooling")]
#[derive(FromArgs)]
#[argh(subcommand, name = "fetch")]
/// download a manifest and its resources from a remote nwsync server
pub(crate) struct NwsyncFetchCmd {
    #[argh(positional)]
    /// remote manifest URL to fetch
    pub(crate) url: String,

    #[argh(option, short = 'o')]
    /// output directory for downloaded files
    pub(crate) output: Option<PathBuf>,
}

#[cfg(feature = "tooling")]
#[derive(FromArgs)]
#[argh(subcommand, name = "prune")]
/// trim unreferenced data from nwsync repository
pub(crate) struct NwsyncPruneCmd {
    #[argh(positional)]
    /// nwsync repository root
    pub(crate) repository: PathBuf,

    #[argh(switch)]
    /// dry run - show what would be removed without actually removing
    pub(crate) dry_run: bool,
}

#[cfg(feature = "tooling")]
#[derive(FromArgs)]
#[argh(subcommand, name = "write")]
/// generate a serverside `NWSync` manifest from directory
pub(crate) struct NwsyncWriteCmd {
    #[argh(positional)]
    /// input directory containing NWN resources
    pub(crate) input: PathBuf,

    #[argh(positional)]
    /// output manifest file path
    pub(crate) output: PathBuf,

    #[argh(switch, short = 'f')]
    /// overwrite existing output file
    pub(crate) force: bool,
}

#[cfg(feature = "tooling")]
#[derive(FromArgs)]
#[argh(subcommand, name = "nwpkg")]
/// resolve and maintain nwpkg dependencies
pub(crate) struct NwpkgCmd {
    #[argh(subcommand)]
    pub(crate) command: NwpkgCommand,
}

#[cfg(feature = "tooling")]
#[derive(FromArgs)]
#[argh(subcommand)]
pub(crate) enum NwpkgCommand {
    Fetch(NwpkgFetchCmd),
    Update(NwpkgUpdateCmd),
    Clean(NwpkgCleanCmd),
}

#[cfg(feature = "tooling")]
#[derive(FromArgs)]
#[argh(subcommand, name = "fetch")]
/// fetch missing dependency pins and materialize the locked graph
pub(crate) struct NwpkgFetchCmd {
    #[argh(option)]
    /// resolve only this direct dependency and its transitive graph
    pub(crate) dependency: Option<String>,

    #[argh(option)]
    /// system Git executable; defaults to NWNRS_GIT or git
    pub(crate) git: Option<PathBuf>,

    #[argh(option)]
    /// immutable dependency cache; defaults to NWNRS_PACKAGE_CACHE or platform
    /// cache
    pub(crate) cache: Option<PathBuf>,

    #[argh(positional)]
    /// package directory; defaults to the current directory
    pub(crate) path: Option<PathBuf>,
}

#[cfg(feature = "tooling")]
#[derive(FromArgs)]
#[argh(subcommand, name = "update")]
/// preview or apply updated Git dependency pins
pub(crate) struct NwpkgUpdateCmd {
    #[argh(option)]
    /// update only this direct dependency and its transitive graph
    pub(crate) dependency: Option<String>,

    #[argh(option)]
    /// system Git executable; defaults to NWNRS_GIT or git
    pub(crate) git: Option<PathBuf>,

    #[argh(option)]
    /// immutable dependency cache; defaults to NWNRS_PACKAGE_CACHE or platform
    /// cache
    pub(crate) cache: Option<PathBuf>,

    #[argh(switch)]
    /// atomically apply the displayed update plan to nwpkg.lock
    pub(crate) apply: bool,

    #[argh(positional)]
    /// package directory; defaults to the current directory
    pub(crate) path: Option<PathBuf>,
}

#[cfg(feature = "tooling")]
#[derive(FromArgs)]
#[argh(subcommand, name = "clean")]
/// remove dependency cache entries unused by this package lock
pub(crate) struct NwpkgCleanCmd {
    #[argh(option)]
    /// immutable dependency cache; defaults to NWNRS_PACKAGE_CACHE or platform
    /// cache
    pub(crate) cache: Option<PathBuf>,

    #[argh(positional)]
    /// package directory; defaults to the current directory
    pub(crate) path: Option<PathBuf>,
}

#[cfg(all(test, feature = "tooling"))]
mod tests {
    use std::path::PathBuf;

    use argh::FromArgs;

    use super::{Cli, Command, InspectCmd, NwsyncCommand};

    #[test]
    fn parses_compile_command_with_compiler_controls() {
        let cli = Cli::from_args(
            &["nwnrs"],
            &[
                "compile",
                "-g",
                "-R",
                "-y",
                "--include-dir",
                "inc",
                "--optimization-flag",
                "remove-dead-branches",
                "--optimization-flag",
                "meld-instructions",
                "--max-include-depth",
                "32",
                "--graphviz",
                "graphs",
                "--diagnostic-format",
                "json",
                "-d",
                "build",
                "scripts",
            ],
        )
        .unwrap_or_else(|error| panic!("parse compile args: {error:?}"));

        let Command::Compile(cmd) = cli.command else {
            panic!("expected compile command");
        };
        assert!(cmd.debug);
        assert!(cmd.recurse);
        assert!(cmd.continue_on_error);
        assert_eq!(cmd.optimization, "O1");
        assert_eq!(
            cmd.optimization_flag,
            vec!["remove-dead-branches", "meld-instructions"]
        );
        assert_eq!(cmd.max_include_depth, 32);
        assert_eq!(cmd.directory, Some(PathBuf::from("build")));
        assert_eq!(cmd.graphviz, Some(PathBuf::from("graphs")));
        assert_eq!(cmd.graphviz_format, "svg");
        assert_eq!(cmd.diagnostic_format, "json");
        assert_eq!(cmd.paths, vec![PathBuf::from("scripts")]);
    }

    #[test]
    fn parses_expand_command_with_trace_and_resolution_controls() {
        let cli = Cli::from_args(
            &["nwnrs"],
            &[
                "expand",
                "--trace-macros",
                "--include-dir",
                "inc/a",
                "--include-dir",
                "inc/b",
                "--max-include-depth",
                "24",
                "--output",
                "expanded.nss",
                "script.nss",
            ],
        )
        .unwrap_or_else(|error| panic!("parse expand args: {error:?}"));

        let Command::Expand(cmd) = cli.command else {
            panic!("expected expand command");
        };
        assert!(cmd.trace_macros);
        assert_eq!(
            cmd.include_dir,
            vec![PathBuf::from("inc/a"), PathBuf::from("inc/b")]
        );
        assert_eq!(cmd.max_include_depth, 24);
        assert_eq!(cmd.output, Some(PathBuf::from("expanded.nss")));
        assert_eq!(cmd.input, PathBuf::from("script.nss"));
    }

    #[test]
    fn parses_pack_command_with_repeated_include_dirs() {
        let cli = Cli::from_args(
            &["nwnrs"],
            &[
                "pack",
                "--debug",
                "--no-entrypoint-check",
                "--include-dir",
                "inc/a",
                "--include-dir",
                "inc/b",
                "--optimization",
                "O2",
                "--optimization-flag",
                "remove-dead-code",
                "-j",
                "4",
                "scripts/test.nss",
                "out/test.ncs",
            ],
        )
        .unwrap_or_else(|error| panic!("parse pack args: {error:?}"));

        let Command::Pack(cmd) = cli.command else {
            panic!("expected pack command");
        };
        assert!(cmd.debug);
        assert!(cmd.no_entrypoint_check);
        assert_eq!(cmd.optimization, "O2");
        assert_eq!(cmd.optimization_flag, vec!["remove-dead-code"]);
        assert_eq!(cmd.jobs, Some(4));
        assert_eq!(
            cmd.include_dir,
            vec![PathBuf::from("inc/a"), PathBuf::from("inc/b")]
        );
        assert_eq!(
            cmd.paths,
            vec![
                PathBuf::from("scripts/test.nss"),
                PathBuf::from("out/test.ncs")
            ]
        );
    }

    #[test]
    fn parses_init_command_with_kind_and_path() {
        let cli = Cli::from_args(&["nwnrs"], &["init", "--kind", "utc", "project"])
            .unwrap_or_else(|error| panic!("parse init args: {error:?}"));

        let Command::Init(cmd) = cli.command else {
            panic!("expected init command");
        };
        assert_eq!(cmd.kind.as_deref(), Some("utc"));
        assert_eq!(cmd.path, Some(PathBuf::from("project")));
    }

    #[test]
    fn parses_new_command_with_kind_and_path() {
        let cli = Cli::from_args(&["nwnrs"], &["new", "--kind", "mod", "my_mod"])
            .unwrap_or_else(|error| panic!("parse new args: {error:?}"));

        let Command::New(cmd) = cli.command else {
            panic!("expected new command");
        };
        assert_eq!(cmd.kind.as_deref(), Some("mod"));
        assert_eq!(cmd.path, PathBuf::from("my_mod"));
    }

    #[test]
    fn parses_nwsync_fetch_command() {
        let cli = Cli::from_args(
            &["nwnrs"],
            &[
                "nwsync",
                "fetch",
                "https://example.invalid/manifest/abcd",
                "-o",
                "repo",
            ],
        )
        .unwrap_or_else(|error| panic!("parse nwsync args: {error:?}"));

        let Command::Nwsync(cmd) = cli.command else {
            panic!("expected nwsync command");
        };
        let NwsyncCommand::Fetch(cmd) = cmd.command else {
            panic!("expected fetch subcommand");
        };
        assert_eq!(cmd.url, "https://example.invalid/manifest/abcd");
        assert_eq!(cmd.output, Some(PathBuf::from("repo")));
    }

    #[test]
    fn parses_convert_command_for_mdl_paths() {
        let cli = Cli::from_args(
            &["nwnrs"],
            &["convert", "-f", "models/input.mdl", "models/output.mdl"],
        )
        .unwrap_or_else(|error| panic!("parse convert args: {error:?}"));

        let Command::Convert(cmd) = cli.command else {
            panic!("expected convert command");
        };
        assert!(cmd.force);
        assert_eq!(cmd.root, None);
        assert_eq!(cmd.user, None);
        assert_eq!(cmd.language, "english");
        assert!(!cmd.load_ovr);
        assert_eq!(cmd.animation, None);
        assert_eq!(cmd.time, None);
        assert!(!cmd.list_animations);
        assert!(!cmd.preserve_compiled_source);
        assert_eq!(cmd.input, PathBuf::from("models/input.mdl"));
        assert_eq!(cmd.output, Some(PathBuf::from("models/output.mdl")));
    }

    #[test]
    fn parses_convert_compiled_source_opt_in() {
        let cli = Cli::from_args(
            &["nwnrs"],
            &[
                "convert",
                "--preserve-compiled-source",
                "models/input.mdl",
                "models/output.mdl",
            ],
        )
        .unwrap_or_else(|error| panic!("parse convert args: {error:?}"));

        let Command::Convert(cmd) = cli.command else {
            panic!("expected convert command");
        };
        assert!(cmd.preserve_compiled_source);
    }

    #[test]
    fn parses_convert_command_for_animation_listing_without_output() {
        let cli = Cli::from_args(
            &["nwnrs"],
            &[
                "convert",
                "--list-animations",
                "--animation",
                "default",
                "--time",
                "0.0",
                "models/input.mdl",
            ],
        )
        .unwrap_or_else(|error| panic!("parse convert args: {error:?}"));

        let Command::Convert(cmd) = cli.command else {
            panic!("expected convert command");
        };
        assert!(cmd.list_animations);
        assert_eq!(cmd.animation.as_deref(), Some("default"));
        assert_eq!(cmd.time, Some(0.0));
        assert_eq!(cmd.input, PathBuf::from("models/input.mdl"));
        assert_eq!(cmd.output, None);
    }

    #[test]
    fn parses_inspect_command_with_ncs_disassembly_options() {
        let cli = Cli::from_args(
            &["nwnrs"],
            &[
                "inspect",
                "--internal-names",
                "--max-string-length",
                "42",
                "--require-ndb",
                "--no-source-weave",
                "--no-local-offsets",
                "--no-labels",
                "--no-offsets",
                "--no-langspec",
                "--langspec",
                "specs/custom.nss",
                "scripts/test.ncs",
            ],
        )
        .unwrap_or_else(|error| panic!("parse inspect args: {error:?}"));

        let Command::Inspect(InspectCmd {
            internal_names,
            max_string_length,
            require_ndb,
            no_ndb,
            no_source_weave,
            no_local_offsets,
            no_labels,
            no_offsets,
            no_langspec,
            langspec,
            path,
            ..
        }) = cli.command
        else {
            panic!("expected inspect command");
        };

        assert!(internal_names);
        assert_eq!(max_string_length, 42);
        assert!(require_ndb);
        assert!(!no_ndb);
        assert!(no_source_weave);
        assert!(no_local_offsets);
        assert!(no_labels);
        assert!(no_offsets);
        assert!(no_langspec);
        assert_eq!(langspec, Some(PathBuf::from("specs/custom.nss")));
        assert_eq!(path, PathBuf::from("scripts/test.ncs"));
    }

    #[test]
    fn parses_pack_command_for_generic_packing() {
        let cli = Cli::from_args(
            &["nwnrs"],
            &["pack", "--data-version", "E1", "input", "output.key"],
        )
        .unwrap_or_else(|error| panic!("parse pack args: {error:?}"));

        let Command::Pack(cmd) = cli.command else {
            panic!("expected pack command");
        };

        assert_eq!(cmd.data_version, "E1");
        assert_eq!(
            cmd.paths,
            vec![PathBuf::from("input"), PathBuf::from("output.key")]
        );
        assert_eq!(cmd.root, None);
        assert_eq!(cmd.language, None);
    }

    #[test]
    fn parses_pack_command_for_install_packaging() {
        let cli = Cli::from_args(
            &["nwnrs"],
            &[
                "pack",
                "-f",
                "--root",
                "/srv/nwn",
                "--language",
                "en",
                "--data-version",
                "E1",
                "--data-compression",
                "zstd",
                "custom_base.key",
                "fixtures/game/data",
            ],
        )
        .unwrap_or_else(|error| panic!("parse pack args: {error:?}"));

        let Command::Pack(cmd) = cli.command else {
            panic!("expected pack command");
        };

        assert!(cmd.force);
        assert_eq!(cmd.root, Some(PathBuf::from("/srv/nwn")));
        assert_eq!(cmd.language, Some("en".to_string()));
        assert_eq!(cmd.data_version, "E1");
        assert_eq!(cmd.data_compression, "zstd");
        assert_eq!(
            cmd.paths,
            vec![
                PathBuf::from("custom_base.key"),
                PathBuf::from("fixtures/game/data")
            ]
        );
    }
}
