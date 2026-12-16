//! Framework adapter trait and registry.
//!
//! See `docs/implementation.md`, section 4.

use std::path::Path;

pub mod python_ha;
pub mod rust_axum;

/// A glob pattern limiting which repository paths an adapter scans.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobPattern(pub String);

/// Static discovery result produced by a framework adapter.
#[derive(Debug, Default)]
pub struct AdapterDiscovery;

/// Error returned by a framework adapter.
#[derive(Debug)]
pub struct AdapterError(pub String);

/// Framework-specific deterministic scanner.
pub trait FrameworkAdapter: Send + Sync {
    /// Stable adapter identifier (e.g. `"rust-axum"`, `"python-ha"`).
    fn id(&self) -> &'static str;

    /// Cheap auto-detection on a target repository.
    fn detect(&self, repo: &Path) -> bool;

    /// Deterministically discover Phase 1.5 shared schemas and Phase 2 routes.
    fn discover(
        &self,
        repo: &Path,
        includes: &[GlobPattern],
    ) -> Result<AdapterDiscovery, AdapterError>;

    /// Framework symbol spellings accepted for HTTP status `code` — including
    /// `200` (e.g. `StatusCode::OK`, `HTTPStatus.OK`), since the rule-5 anchor
    /// check consults these symbols for every status code while
    /// `implicit_ok_markers` is only consulted for `200`.
    fn status_symbols(&self, code: u16) -> &'static [&'static str];

    /// Return-expression markers that justify an implicit 200 OK citation.
    fn implicit_ok_markers(&self) -> &'static [&'static str];
}
