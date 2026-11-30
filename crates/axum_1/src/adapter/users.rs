//! The `/users` routes.

use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;

use super::error::ApiError;
use super::extract::{ApiJson, ApiPath};
use crate::domain::{User, UserId, UserName};
use crate::service::Users;

/// The body of `POST /users`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateUser {
    name: UserName,
}

pub(super) fn routes() -> Router<Users> {
    Router::new()
        .route("/users", get(list).post(create))
        .route("/users/{id}", get(find))
}

async fn create(
    State(users): State<Users>,
    ApiJson(body): ApiJson<CreateUser>,
) -> impl IntoResponse {
    let user = users.create(body.name);
    let location = format!("/users/{}", user.id);
    (
        StatusCode::CREATED,
        [(header::LOCATION, location)],
        Json(user),
    )
}

async fn list(State(users): State<Users>) -> Json<Vec<User>> {
    Json(users.list())
}

async fn find(
    State(users): State<Users>,
    ApiPath(id): ApiPath<UserId>,
) -> Result<Json<User>, ApiError> {
    users.get(id).map(Json).ok_or(ApiError::UserNotFound)
}
