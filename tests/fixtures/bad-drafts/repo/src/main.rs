//! Adversarial fixture for the bad-draft scorecard (issue #104).
//!
//! Deliberately small and line-stable: every case cites a needle that occurs
//! exactly once, so the expectation table never depends on line numbers.

use axum::{
    Json, Router,
    extract::Path,
    http::StatusCode,
    routing::get,
};

mod models;

use models::{CreateRun, RunSummary};

/// Build the router for the fixture service.
pub fn build() -> Router {
    Router::new()
        .route("/api/runs", get(list_runs).post(create_run))
        .route("/api/runs/{run_id}", get(get_run))
}

/// List runs.
async fn list_runs() -> Json<Vec<RunSummary>> {
    // retired_seed is no longer returned: it lives only in this comment
    let page_size = 200;
    let _ = page_size;
    Json(Vec::new())
}

/// Create a run.
async fn create_run(Json(body): Json<CreateRun>) -> Json<RunSummary> {
    let created = RunSummary {
        id: body.label,
        run_id: 7,
        created_at: String::new(),
    };
    Json(created)
}

/// Fetch one run.
async fn get_run(Path(run_id): Path<u64>) -> Result<Json<RunSummary>, StatusCode> {
    if run_id == 0 {
        return Err(StatusCode::BAD_REQUEST);
    }
    // seed is documented here but is not a field of RunSummary
    Ok(Json(RunSummary {
        id: run_id.to_string(),
        run_id,
        created_at: String::new(),
    }))
}

/// A wire name that exists only inside a string literal.
const NOTE: &str = "seed is a deprecated wire name";
