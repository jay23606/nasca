//! Evidence grades and merge rules mirroring `formal/NascaProofs/Evidence.lean`.
//!
//! See `docs/implementation.md`, section 3.

/// Evidence grade attached to an OpenAPI element.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Evidence {
    /// Drafted description with no direct code citation.
    #[default]
    Inferred,
    /// Backed by a verified `file:line` citation.
    Cited,
    /// Derived deterministically by an adapter from static source.
    Static,
    /// Confirmed by live probing (`n >= 1`).
    Observed(u32),
}
