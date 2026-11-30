//! The `/users` routes.

use axum::Json;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use serde::Deserialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::domain::{User, UserId, UserName};
use super::service::Users;
use crate::http::{ApiError, ApiJson, ApiPath, ErrorBody};

/// The tag that groups the `/users` operations in the OpenAPI document.
const TAG: &str = "users";

/// The body of `POST /users`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct CreateUser {
    name: UserName,
}

/// The `/users` routes, on an empty user registry.
///
/// Each handler is registered once, and that gives both its route and its
/// OpenAPI path. A route cannot exist without its description.
pub(crate) fn routes() -> OpenApiRouter {
    OpenApiRouter::new()
        .routes(routes!(list, create))
        .routes(routes!(find))
        .with_state(Users::default())
}

/// Create a user.
#[utoipa::path(
    post,
    path = "/users",
    tag = TAG,
    operation_id = "create_user",
    request_body = CreateUser,
    responses(
        (
            status = CREATED,
            description = "The user was created.",
            body = User,
            headers(("Location" = String, description = "The path of the new user.")),
        ),
        (status = BAD_REQUEST, description = "The body is not valid JSON.", body = ErrorBody),
        (
            status = UNSUPPORTED_MEDIA_TYPE,
            description = "The content type is not `application/json`.",
            body = ErrorBody,
        ),
        (
            status = UNPROCESSABLE_ENTITY,
            description = "The JSON has an unknown field or an invalid name.",
            body = ErrorBody,
        ),
    ),
)]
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

/// List the users, oldest first.
#[utoipa::path(
    get,
    path = "/users",
    tag = TAG,
    operation_id = "list_users",
    responses((status = OK, description = "Every user, oldest first.", body = [User])),
)]
async fn list(State(users): State<Users>) -> Json<Vec<User>> {
    Json(users.list())
}

/// Return one user.
#[utoipa::path(
    get,
    path = "/users/{id}",
    tag = TAG,
    operation_id = "find_user",
    params(("id" = UserId, Path, description = "The id of the user.")),
    responses(
        (status = OK, description = "The user with that id.", body = User),
        (status = BAD_REQUEST, description = "The id is not a UUID.", body = ErrorBody),
        (status = NOT_FOUND, description = "No user has that id.", body = ErrorBody),
    ),
)]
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

    /// The routes as a plain router, without the OpenAPI document.
    fn routes() -> axum::Router {
        super::routes().into()
    }

    #[test]
    fn the_schema_of_a_name_has_the_length_limit_of_the_domain() {
        let api = serde_json::to_value(super::routes().into_openapi()).unwrap();
        assert_eq!(
            api["components"]["schemas"]["UserName"]["maxLength"],
            json!(UserName::MAX_CHARS)
        );
    }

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
