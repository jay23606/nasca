//! A tiny axum users API used by `nasca demo`.

use axum::{
    Json, Router,
    extract::Path,
    http::StatusCode,
    routing::{get, post},
};

mod models;

use models::{CreateUser, User};

/// Build the demo router.
pub fn build() -> Router {
    Router::new()
        .route("/users", post(create_user))
        .route("/users/{id}", get(get_user))
}

/// Create a user and return it.
async fn create_user(Json(body): Json<CreateUser>) -> (StatusCode, Json<User>) {
    let user = User {
        id: 1,
        name: body.name,
        email: body.email,
    };
    (StatusCode::CREATED, Json::<User>(user))
}

/// Fetch one user by id.
async fn get_user(Path(id): Path<u64>) -> Result<Json<User>, StatusCode> {
    if id == 0 {
        return Err(StatusCode::NOT_FOUND);
    }
    Ok(Json(User {
        id,
        name: "ada".to_owned(),
        email: "ada@example.com".to_owned(),
    }))
}
