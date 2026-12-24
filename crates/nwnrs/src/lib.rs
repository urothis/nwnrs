#![forbid(unsafe_code)]
#![doc = include_str!("../README.md")]

#[cfg(not(feature = "tooling"))]
compile_error!("nwnrs requires the tooling feature");

mod args;
#[cfg(feature = "tooling")]
mod compile;
#[cfg(feature = "tooling")]
mod convert;
#[cfg(feature = "tooling")]
mod expand;
#[cfg(feature = "tooling")]
mod inspect;
mod logging;
#[cfg(feature = "tooling")]
mod nwpkg;
#[cfg(feature = "tooling")]
mod nwsync;
#[cfg(feature = "tooling")]
mod pack;
#[cfg(feature = "tooling")]
mod package;
#[cfg(feature = "tooling")]
mod project;
#[cfg(feature = "tooling")]
mod unpack;
#[cfg(feature = "tooling")]
mod util;

use std::process::ExitCode;

use args::{Cli, Command, NwpkgCommand, NwsyncCommand};
use tracing::{error, instrument};

#[cfg(feature = "tooling")]
const TOOLING_STACK_BYTES: usize = 64 * 1024 * 1024;

/// Runs the CLI process entrypoint and returns one process exit code.
///
/// # Examples
///
/// ```rust,no_run
/// let _entry: fn() -> std::process::ExitCode = nwnrs::main_entry;
/// ```
pub fn main_entry() -> ExitCode {
    let cli: Cli = argh::from_env();
    logging::init_tracing();
    let result = run(cli);
    match result {
        Ok(code) => code,
        Err(message) => {
            error!(error = %message, "command failed");
            ExitCode::FAILURE
        }
    }
}

#[instrument(level = "info", skip_all)]
fn run(cli: Cli) -> Result<ExitCode, String> {
    match cli.command {
        #[cfg(feature = "tooling")]
        Command::Compile(cmd) => {
            run_tooling_operation("compile", move || compile::run_compile(cmd))
                .map(|()| ExitCode::SUCCESS)
        }
        #[cfg(feature = "tooling")]
        Command::Convert(cmd) => convert::run_convert(&cmd).map(|()| ExitCode::SUCCESS),
        #[cfg(feature = "tooling")]
        Command::Expand(cmd) => run_tooling_operation("expand", move || expand::run_expand(cmd))
            .map(|()| ExitCode::SUCCESS),
        #[cfg(feature = "tooling")]
        Command::Inspect(cmd) => inspect::run_inspect(&cmd).map(|()| ExitCode::SUCCESS),
        #[cfg(feature = "tooling")]
        Command::Init(cmd) => project::run_init(cmd).map(|()| ExitCode::SUCCESS),
        #[cfg(feature = "tooling")]
        Command::New(cmd) => project::run_new(cmd).map(|()| ExitCode::SUCCESS),
        #[cfg(feature = "tooling")]
        Command::Pack(cmd) => {
            run_tooling_operation("pack", move || pack::run_pack(cmd)).map(|()| ExitCode::SUCCESS)
        }
        #[cfg(feature = "tooling")]
        Command::Unpack(cmd) => unpack::run_unpack(cmd).map(|()| ExitCode::SUCCESS),
        #[cfg(feature = "tooling")]
        Command::Nwsync(cmd) => match cmd.command {
            NwsyncCommand::Print(cmd) => nwsync::run_nwsync_print(cmd).map(|()| ExitCode::SUCCESS),
            NwsyncCommand::Fetch(cmd) => nwsync::run_nwsync_fetch(cmd).map(|()| ExitCode::SUCCESS),
            NwsyncCommand::Prune(cmd) => nwsync::run_nwsync_prune(cmd).map(|()| ExitCode::SUCCESS),
            NwsyncCommand::Write(cmd) => nwsync::run_nwsync_write(cmd).map(|()| ExitCode::SUCCESS),
        },
        #[cfg(feature = "tooling")]
        Command::Nwpkg(cmd) => match cmd.command {
            NwpkgCommand::Fetch(cmd) => nwpkg::run_fetch(cmd).map(|()| ExitCode::SUCCESS),
            NwpkgCommand::Update(cmd) => nwpkg::run_update(cmd).map(|()| ExitCode::SUCCESS),
            NwpkgCommand::Clean(cmd) => nwpkg::run_clean(cmd).map(|()| ExitCode::SUCCESS),
        },
    }
}

#[cfg(feature = "tooling")]
fn run_tooling_operation(
    name: &'static str,
    operation: impl FnOnce() -> Result<(), String> + Send + 'static,
) -> Result<(), String> {
    std::thread::Builder::new()
        .name(format!("nwnrs-{name}"))
        .stack_size(TOOLING_STACK_BYTES)
        .spawn(operation)
        .map_err(|error| format!("failed to start {name} worker: {error}"))?
        .join()
        .map_err(|_panic| format!("{name} worker panicked"))?
}

#[cfg(all(test, feature = "tooling"))]
mod tests {
    use std::path::PathBuf;

    use super::{Cli, Command, args::InspectCmd, run};

    #[test]
    fn run_propagates_subcommand_errors() {
        let cli = Cli {
            command: Command::Inspect(InspectCmd {
                internal_names:    false,
                max_string_length: 15,
                require_ndb:       false,
                no_ndb:            false,
                no_source_weave:   false,
                no_local_offsets:  false,
                no_labels:         false,
                no_offsets:        false,
                no_langspec:       false,
                langspec:          None,
                root:              None,
                user:              None,
                language:          "english".to_string(),
                load_ovr:          false,
                path:              PathBuf::from("unsupported.xyz"),
            }),
        };

        let err = run(cli).expect_err("run should fail");
        assert!(err.contains("unsupported file type"));
    }
}
