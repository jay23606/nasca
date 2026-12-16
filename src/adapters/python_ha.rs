//! Python Home Assistant `aiohttp` adapter (primary target: home-assistant/core).
//!
//! See `docs/implementation.md`, section 4.

use std::path::Path;

use super::{AdapterDiscovery, AdapterError, FrameworkAdapter, GlobPattern};

/// Placeholder adapter for Home Assistant `HomeAssistantView` endpoints.
#[derive(Debug, Default)]
pub struct PythonHaAdapter;

impl FrameworkAdapter for PythonHaAdapter {
    fn id(&self) -> &'static str {
        "python-ha"
    }

    fn detect(&self, _repo: &Path) -> bool {
        false
    }

    fn discover(
        &self,
        _repo: &Path,
        _includes: &[GlobPattern],
    ) -> Result<AdapterDiscovery, AdapterError> {
        // T3.7 owns the `HomeAssistantView` scanner; this stub reports an
        // empty discovery.
        Ok(AdapterDiscovery::empty())
    }

    fn status_symbols(&self, _code: u16) -> &'static [&'static str] {
        &[]
    }

    fn implicit_ok_markers(&self) -> &'static [&'static str] {
        &[]
    }
}
