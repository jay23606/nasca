//! Shared service layer backing both the CLI and the stdio MCP server.
//!
//! See `docs/implementation.md`, sections 2 and 7.

use std::path::{Path, PathBuf};

/// Shared application service over `.nasca/state.db`.
#[derive(Debug, Default)]
pub struct App {
    repo_root: Option<PathBuf>,
}

impl App {
    /// Create an `App` rooted at `repo_root`.
    pub fn new(repo_root: impl Into<PathBuf>) -> Self {
        Self {
            repo_root: Some(repo_root.into()),
        }
    }

    /// Return the repository root this app was initialized with, if any.
    pub fn repo_root(&self) -> Option<&Path> {
        self.repo_root.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_tracks_repo_root() {
        let app = App::new("/tmp/repo");
        assert_eq!(app.repo_root(), Some(Path::new("/tmp/repo")));
    }
}
