//! Rust `axum` + `serde` adapter (primary target: Kindread).
//!
//! See `docs/implementation.md`, section 4.

use std::path::Path;

use super::{AdapterDiscovery, AdapterError, FrameworkAdapter, GlobPattern};

/// Placeholder adapter for `axum` repositories.
#[derive(Debug, Default)]
pub struct RustAxumAdapter;

impl FrameworkAdapter for RustAxumAdapter {
    fn id(&self) -> &'static str {
        "rust-axum"
    }

    fn detect(&self, _repo: &Path) -> bool {
        false
    }

    fn discover(
        &self,
        _repo: &Path,
        _includes: &[GlobPattern],
    ) -> Result<AdapterDiscovery, AdapterError> {
        // T3.6 owns the balanced-token `.route(...)` / serde-derive scanner;
        // this stub reports an empty discovery.
        Ok(AdapterDiscovery::empty())
    }

    fn status_symbols(&self, _code: u16) -> &'static [&'static str] {
        &[]
    }

    fn implicit_ok_markers(&self) -> &'static [&'static str] {
        &[]
    }
}
