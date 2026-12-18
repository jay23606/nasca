//! Wire types for the bad-draft fixture.

use serde::{Deserialize, Serialize};

/// One run as returned by the API.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSummary {
    pub id: String,
    pub run_id: u64,
    pub created_at: String,
    pub note: Option<String>,
}

/// Request body for creating a run.
#[derive(Debug, Deserialize)]
pub struct CreateRun {
    pub label: String,
}
