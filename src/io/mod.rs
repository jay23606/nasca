//! I/O boundary: storage, citation checks, OpenAPI emission, probing, and
//! the external Vimanam CLI.
//!
//! See `docs/implementation.md`, sections 2, 5, 6, 8, and 9.

pub mod citation_reader;
pub(crate) mod go_lex;
pub(crate) mod js_lex;
pub mod openapi_emit;
pub mod pointer;
pub mod probe_plan;
pub mod probe_runner;
pub mod program_path;
pub mod sha256;
pub mod store;
pub mod vimanam;
