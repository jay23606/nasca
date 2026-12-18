//! Wire types for the run service.

use serde::{Deserialize, Serialize};

/// One simulation run as returned by the API.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSummary {
    pub id: String,
    pub seed: u64,
    pub created_at: String,
    pub tags: Vec<String>,
}

/// Request body for creating a run.
#[derive(Debug, Deserialize)]
pub struct CreateRun {
    pub name: String,
    pub seed: u64,
}

/// Query string for listing runs.
#[derive(Debug, Deserialize)]
pub struct ListParams {
    pub limit: Option<u32>,
    pub cursor: Option<String>,
}

/// Error envelope returned for failed lookups.
#[derive(Debug, Serialize)]
pub struct ErrorBody {
    pub message: String,
}
