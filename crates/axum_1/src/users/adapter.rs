//! The `/users` routes.

use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;

use super::domain::{User, UserId, UserName};
use super::service::Users;
use crate::http::{ApiError, ApiJson, ApiPath};

/// The body of `POST /users`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateUser {
    name: UserName,
}

/// The `/users` routes, on an empty user registry.
pub(crate) fn routes() -> Router {
    Router::new()
        .route("/users", get(list).post(create))
        .route("/users/{id}", get(find))
        .with_state(Users::default())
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

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::Request;
    use serde_json::json;

    use super::*;
    use crate::test_support::{get_path, post_json, send};

    #[tokio::test]
    async fn a_new_registry_lists_no_users() {
        let reply = get_path(&routes(), "/users").await;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.body, json!([]));
    }

    #[tokio::test]
    async fn create_returns_the_user_and_its_location() {
        let routes = routes();
        let created = post_json(&routes, "/users", r#"{"name":"Ada"}"#).await;
        assert_eq!(created.status, StatusCode::CREATED);
        assert_eq!(created.body["name"], "Ada");

        let location = created.headers[header::LOCATION].to_str().unwrap();
        assert_eq!(
            location,
            format!("/users/{}", created.body["id"].as_str().unwrap())
        );

        let fetched = get_path(&routes, location).await;
        assert_eq!(fetched.status, StatusCode::OK);
        assert_eq!(fetched.body, created.body);
    }

    #[tokio::test]
    async fn list_returns_the_users_oldest_first() {
        let routes = routes();
        for name in ["Ada", "Grace", "Edsger"] {
            post_json(&routes, "/users", &json!({ "name": name }).to_string()).await;
        }
        let reply = get_path(&routes, "/users").await;
        let names: Vec<&str> = reply
            .body
            .as_array()
            .unwrap()
            .iter()
            .map(|user| user["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["Ada", "Grace", "Edsger"]);
    }

    #[tokio::test]
    async fn an_unknown_user_is_not_found() {
        let reply = get_path(&routes(), "/users/0198c0de-0000-7000-8000-000000000000").await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND);
        assert_eq!(reply.body, json!({ "error": "user not found" }));
    }

    #[tokio::test]
    async fn a_malformed_id_is_a_bad_request() {
        let reply = get_path(&routes(), "/users/not-a-uuid").await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
        assert!(reply.body["error"].is_string());
    }

    #[tokio::test]
    async fn an_invalid_name_is_unprocessable() {
        let reply = post_json(&routes(), "/users", r#"{"name":"  "}"#).await;
        assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
        let message = reply.body["error"].as_str().unwrap();
        assert!(message.contains("user name must not be blank"), "{message}");
    }

    #[tokio::test]
    async fn an_unknown_field_is_unprocessable() {
        let reply = post_json(&routes(), "/users", r#"{"name":"Ada","admin":true}"#).await;
        assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(reply.body["error"].is_string());
    }

    #[tokio::test]
    async fn malformed_json_is_a_bad_request() {
        let reply = post_json(&routes(), "/users", "{").await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
        assert!(reply.body["error"].is_string());
    }

    #[tokio::test]
    async fn a_body_without_a_json_content_type_is_unsupported() {
        let request = Request::post("/users")
            .body(Body::from(r#"{"name":"Ada"}"#))
            .unwrap();
        let reply = send(&routes(), request).await;
        assert_eq!(reply.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert!(reply.body["error"].is_string());
    }
}
