//! Standard-input/standard-output entry point for the NWScript language server.

use std::io::Write as _;

fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if std::env::args()
        .skip(1)
        .any(|argument| argument == "--version")
    {
        writeln!(std::io::stdout(), "nwlsp {}", env!("CARGO_PKG_VERSION"))?;
        return Ok(());
    }
    nwlsp::server::run_stdio()
}
