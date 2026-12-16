//! Entry point for the `nasca` binary.
//!
//! Both the CLI and stdio MCP surfaces delegate to [`nasca::app::App`]
//! (see `docs/implementation.md`, section 7).

fn main() -> std::process::ExitCode {
    let code = nasca::cli::run();
    std::process::ExitCode::from(u8::try_from(code).unwrap_or(1))
}
