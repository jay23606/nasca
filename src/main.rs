//! Entry point for the `nasca` binary.
//!
//! Both the CLI and stdio MCP surfaces delegate to [`nasca::app::App`]
//! (see `docs/implementation.md`, section 7).

fn main() {
    if let Err(err) = nasca::cli::run() {
        eprintln!("nasca: {err}");
        std::process::exit(1);
    }
}
