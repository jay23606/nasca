//! A small axum run service: path/query parameters, JSON bodies, several
//! status codes, and a bearer-token middleware.

use axum::{
    Json, Router,
    extract::{Path, Query, Request, State},
    http::StatusCode,
    middleware::{self, Next},
    response::Response,
    routing::get,
};
use models::{CreateRun, ErrorBody, ListParams, RunSummary};

mod models;

/// Shared application state.
#[derive(Clone, Default)]
pub struct AppState {
    pub runs: u64,
}

/// Build the router for the run service.
pub fn build() -> Router {
    Router::new()
        .route("/api/runs", get(list_runs).post(create_run))
        .route("/api/runs/:id", get(get_run).delete(delete_run))
        .route_layer(middleware::from_fn(require_bearer))
        .with_state(AppState::default())
}

/// Reject requests without an `Authorization` header.
async fn require_bearer(request: Request, next: Next) -> Result<Response, StatusCode> {
    if request.headers().contains_key("authorization") {
        Ok(next.run(request).await)
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

/// List runs, optionally paged.
async fn list_runs(
    Query(ListParams { limit, cursor }): Query<ListParams>,
) -> Json<Vec<RunSummary>> {
    let _ = (limit, cursor);
    Json(Vec::new())
}

/// Create a run and return it.
async fn create_run(
    State(state): State<AppState>,
    Json(body): Json<CreateRun>,
) -> (StatusCode, Json<RunSummary>) {
    let summary = RunSummary {
        id: body.name,
        seed: body.seed + state.runs,
        created_at: String::new(),
        tags: Vec::new(),
    };
    (StatusCode::CREATED, Json(summary))
}

/// Fetch one run by id.
async fn get_run(
    Path(id): Path<String>,
) -> Result<Json<RunSummary>, (StatusCode, Json<ErrorBody>)> {
    if id.is_empty() {
        return Err((
            StatusCode::NOT_FOUND,
            Json(ErrorBody {
                message: "run not found".to_owned(),
            }),
        ));
    }
    Ok(Json(RunSummary {
        id,
        seed: 1,
        created_at: String::new(),
        tags: Vec::new(),
    }))
}

/// Delete one run by id.
async fn delete_run(Path(id): Path<String>) -> StatusCode {
    let _ = id;
    StatusCode::NO_CONTENT
}
