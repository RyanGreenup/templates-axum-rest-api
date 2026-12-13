//! The `/v1/users` routes.

use axum::Json;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::domain::{PageSize, User, UserId, UserName};
use super::service::{RegistryFull, Users};
use crate::http::{ApiError, ApiJson, ApiPath, ApiQuery, ErrorBody, MAX_BODY_BYTES};

/// The tag that groups the `/v1/users` operations in the OpenAPI document.
const TAG: &str = "users";

/// The body of `POST /v1/users`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct CreateUser {
    name: UserName,
}

/// Define the query for `GET /v1/users`.
///
/// The `params` of [`list`] describe its fields.
/// Proxies can add parameters, so this query ignores unknown parameters.
/// For example, the Kubernetes API server adds `timeout` to forwarded requests.
#[derive(Debug, Deserialize)]
struct ListUsers {
    limit: Option<PageSize>,
    after: Option<UserId>,
}

/// Define the body of the `GET /v1/users` response.
///
/// An object permits later fields without breaking clients.
#[derive(Debug, Serialize, ToSchema)]
// Keep the internal doc comment out of the public schema description.
#[schema(description = "One page of the users of the registry.")]
struct UserList {
    /// The users of the page, oldest first.
    users: Vec<User>,
    /// The value of `after` that returns the next page. `null` on the last page.
    // The field is always in the body. Without this an `Option` is not required.
    #[schema(required = true)]
    next: Option<UserId>,
}

impl From<RegistryFull> for ApiError {
    fn from(RegistryFull: RegistryFull) -> Self {
        Self::InsufficientStorage(RegistryFull::MESSAGE)
    }
}

/// Build the `/v1/users` routes with an empty registry.
pub(crate) fn routes() -> OpenApiRouter {
    routes_on(Users::default())
}

/// Build the `/v1/users` routes with the given registry.
///
/// Each handler registration supplies both its route and its OpenAPI path.
fn routes_on(users: Users) -> OpenApiRouter {
    OpenApiRouter::new()
        .routes(routes!(list, create))
        .routes(routes!(find))
        .with_state(users)
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
}

/// Create a user.
#[utoipa::path(
    post,
    path = "/v1/users",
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
            status = PAYLOAD_TOO_LARGE,
            // The macro cannot read `MAX_BODY_BYTES`. A test keeps the two numbers equal.
            description = "The body is larger than 4 KiB.",
            body = ErrorBody,
        ),
        (
            status = UNSUPPORTED_MEDIA_TYPE,
            description = "The content type is not `application/json`.",
            body = ErrorBody,
        ),
        (
            status = UNPROCESSABLE_ENTITY,
            description = "The JSON is not a valid body: a field is missing or unknown, \
                or the name has the wrong type or is invalid.",
            body = ErrorBody,
        ),
        (
            status = INSUFFICIENT_STORAGE,
            description = "The registry is full.",
            body = ErrorBody,
        ),
    ),
)]
async fn create(
    State(users): State<Users>,
    ApiJson(body): ApiJson<CreateUser>,
) -> Result<impl IntoResponse, ApiError> {
    let user = users.create(body.name)?;
    let location = format!("/v1/users/{}", user.id);
    Ok((
        StatusCode::CREATED,
        [(header::LOCATION, location)],
        Json(user),
    ))
}

/// List the users, oldest first, one page at a time.
///
/// Until `next` is `null`, repeat the request with `after` set to the previous `next`.
#[utoipa::path(
    get,
    path = "/v1/users",
    tag = TAG,
    operation_id = "list_users",
    params(
        (
            // Inline: nothing else names `PageSize`, so a reference would point at no schema.
            "limit" = inline(Option<PageSize>),
            Query,
            description = "The largest number of users to return. Without it, the maximum.",
        ),
        (
            "after" = Option<UserId>,
            Query,
            description = "Return the users created after the user with this id. \
                Without it, start at the oldest user.",
        ),
    ),
    responses(
        (status = OK, description = "One page of users, oldest first.", body = UserList),
        (
            status = BAD_REQUEST,
            description = "The query is invalid: `limit` is out of range or `after` is \
                not a UUID.",
            body = ErrorBody,
        ),
    ),
)]
async fn list(State(users): State<Users>, ApiQuery(query): ApiQuery<ListUsers>) -> Json<UserList> {
    let page = users.page(query.after, query.limit.unwrap_or_default());
    Json(UserList {
        users: page.users,
        next: page.next,
    })
}

/// Return one user.
#[utoipa::path(
    get,
    path = "/v1/users/{id}",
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
    users
        .get(id)
        .map(Json)
        .ok_or(ApiError::NotFound("user not found"))
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::Request;
    use proptest::prelude::*;
    use serde_json::json;

    use super::*;
    use crate::test_support::{Reply, get_path, post_json, send, text_with_edge_cases};

    /// Run the future of one property test case to completion.
    fn block_on<F: Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(future)
    }

    /// Generate query strings with recognized and unrecognized parameters.
    fn list_query() -> impl Strategy<Value = String> {
        let parameter = prop_oneof![
            "limit=[0-9a-z-]{0,6}",
            "after=[0-9a-f-]{0,40}",
            "[a-z%+._-]{0,8}(=[a-z0-9%+._-]{0,8})?",
        ];
        proptest::collection::vec(parameter, 0..4).prop_map(|parameters| parameters.join("&"))
    }

    // No request gets a `5xx`, and the server stores an accepted name as sent.
    proptest! {
        #[test]
        fn a_name_is_refused_or_comes_back_as_it_was_sent(
            name in text_with_edge_cases(UserName::MAX_CHARS + 8),
        ) {
            block_on(async {
                let routes = routes();
                let body = json!({ "name": name }).to_string();
                let created = post_json(&routes, "/v1/users", &body).await;
                if created.status == StatusCode::UNPROCESSABLE_ENTITY {
                    return Ok(());
                }
                prop_assert_eq!(created.status, StatusCode::CREATED);
                prop_assert_eq!(&created.body["name"], &json!(name));

                let location = created.headers[header::LOCATION].to_str().unwrap();
                let fetched = get_path(&routes, location).await;
                prop_assert_eq!(fetched.status, StatusCode::OK);
                prop_assert_eq!(fetched.body, created.body);
                Ok(())
            })?;
        }

        #[test]
        fn no_body_is_a_server_error(body in proptest::collection::vec(any::<u8>(), 0..256)) {
            let request = Request::post("/v1/users")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body))
                .unwrap();
            let reply = block_on(send(&routes(), request));
            prop_assert!(
                reply.status == StatusCode::CREATED || reply.status.is_client_error(),
                "{}",
                reply.status
            );
            prop_assert!(reply.status == StatusCode::CREATED || reply.body["error"].is_string());
        }

        #[test]
        fn no_list_query_is_a_server_error(query in list_query()) {
            let reply = block_on(get_path(&routes(), &format!("/v1/users?{query}")));
            prop_assert!(
                reply.status == StatusCode::OK || reply.status == StatusCode::BAD_REQUEST,
                "{}",
                reply.status
            );
        }
    }

    /// Build the routes without the OpenAPI document.
    fn routes() -> axum::Router {
        super::routes().into()
    }

    #[tokio::test]
    async fn a_full_registry_refuses_a_new_user() {
        let routes: axum::Router = routes_on(Users::with_limit(1)).into();
        let first = post_json(&routes, "/v1/users", r#"{"name":"Ada"}"#).await;
        assert_eq!(first.status, StatusCode::CREATED);

        let second = post_json(&routes, "/v1/users", r#"{"name":"Grace"}"#).await;
        assert_eq!(second.status, StatusCode::INSUFFICIENT_STORAGE);
        assert_eq!(second.body, json!({ "error": "the user registry is full" }));
    }

    #[tokio::test]
    async fn a_body_over_the_size_limit_is_too_large() {
        let body_of = |bytes: usize| {
            let rest = r#"{"name":""}"#.len();
            json!({ "name": "x".repeat(bytes - rest) }).to_string()
        };

        // A body of exactly the limit is read. Its name is then too long.
        let largest = body_of(MAX_BODY_BYTES);
        assert_eq!(largest.len(), MAX_BODY_BYTES);
        let read = post_json(&routes(), "/v1/users", &largest).await;
        assert_eq!(read.status, StatusCode::UNPROCESSABLE_ENTITY);

        let refused = post_json(&routes(), "/v1/users", &body_of(MAX_BODY_BYTES + 1)).await;
        assert_eq!(refused.status, StatusCode::PAYLOAD_TOO_LARGE);
        assert!(refused.body["error"].is_string());
    }

    #[test]
    fn the_description_of_a_too_large_body_names_the_limit() {
        const KIB: usize = 1024;
        let api = serde_json::to_value(super::routes().into_openapi()).unwrap();
        let description = api["paths"]["/v1/users"]["post"]["responses"]["413"]["description"]
            .as_str()
            .unwrap();
        // A limit that is not a whole number of KiB needs another description.
        assert_eq!(MAX_BODY_BYTES % KIB, 0);
        let limit = format!("larger than {} KiB.", MAX_BODY_BYTES / KIB);
        assert!(description.contains(&limit), "{description}");
    }

    #[tokio::test]
    async fn white_space_around_a_name_is_unprocessable() {
        let reply = post_json(&routes(), "/v1/users", r#"{"name":"  Ada  "}"#).await;
        assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
        let message = reply.body["error"].as_str().unwrap();
        assert!(
            message.contains("must not start or end with white space"),
            "{message}"
        );
    }

    #[tokio::test]
    async fn a_control_character_in_a_name_is_unprocessable() {
        let reply = post_json(&routes(), "/v1/users", r#"{"name":"Ada\u0000"}"#).await;
        assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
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
        let reply = get_path(&routes(), "/v1/users").await;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.body, json!({ "users": [], "next": null }));
    }

    #[test]
    fn the_schema_of_a_page_size_has_the_maximum_of_the_domain() {
        let api = serde_json::to_value(super::routes().into_openapi()).unwrap();
        let limit = &api["paths"]["/v1/users"]["get"]["parameters"][0];
        assert_eq!(limit["name"], "limit");
        assert_eq!(limit["schema"]["minimum"], json!(1));
        assert_eq!(limit["schema"]["maximum"], json!(PageSize::MAX.get()));
    }

    #[test]
    fn the_largest_valid_body_is_under_the_size_limit() {
        // The longest encoding of a character is a pair of `\u` escapes.
        let name = r"\ud83d\ude00".repeat(UserName::MAX_CHARS);
        let body = format!(r#"{{"name":"{name}"}}"#);
        assert!(serde_json::from_str::<CreateUser>(&body).is_ok());
        assert!(body.len() < MAX_BODY_BYTES, "{}", body.len());
    }

    /// Return user names in response order.
    fn names_of(reply: &Reply) -> Vec<String> {
        reply.body["users"]
            .as_array()
            .unwrap()
            .iter()
            .map(|user| user["name"].as_str().unwrap().to_owned())
            .collect()
    }

    #[tokio::test]
    async fn the_list_is_read_one_page_at_a_time() {
        let routes = routes();
        for name in ["Ada", "Grace", "Edsger"] {
            post_json(&routes, "/v1/users", &json!({ "name": name }).to_string()).await;
        }

        let first = get_path(&routes, "/v1/users?limit=2").await;
        assert_eq!(first.status, StatusCode::OK);
        assert_eq!(names_of(&first), ["Ada", "Grace"]);
        assert_eq!(first.body["next"], first.body["users"][1]["id"]);

        let next = first.body["next"].as_str().unwrap();
        let last = get_path(&routes, &format!("/v1/users?limit=2&after={next}")).await;
        assert_eq!(names_of(&last), ["Edsger"]);
        assert!(last.body["next"].is_null());
    }

    #[tokio::test]
    async fn a_list_without_a_limit_has_at_most_the_largest_page() {
        let routes = routes();
        for _ in 0..=PageSize::MAX.get() {
            post_json(&routes, "/v1/users", r#"{"name":"Ada"}"#).await;
        }
        let reply = get_path(&routes, "/v1/users").await;
        assert_eq!(
            reply.body["users"].as_array().unwrap().len(),
            PageSize::MAX.get()
        );
        assert!(reply.body["next"].is_string());
    }

    #[tokio::test]
    async fn an_unknown_list_parameter_is_ignored() {
        let reply = get_path(&routes(), "/v1/users?timeout=30s").await;
        assert_eq!(reply.status, StatusCode::OK);
    }

    #[tokio::test]
    async fn an_invalid_list_query_is_a_bad_request() {
        let too_many = PageSize::MAX.get() + 1;
        for query in [
            "limit=0".to_owned(),
            format!("limit={too_many}"),
            "limit=many".to_owned(),
            "after=not-a-uuid".to_owned(),
        ] {
            let reply = get_path(&routes(), &format!("/v1/users?{query}")).await;
            assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{query}");
            assert!(reply.body["error"].is_string(), "{query}");
        }
    }

    #[tokio::test]
    async fn create_returns_the_user_and_its_location() {
        let routes = routes();
        let created = post_json(&routes, "/v1/users", r#"{"name":"Ada"}"#).await;
        assert_eq!(created.status, StatusCode::CREATED);
        assert_eq!(created.body["name"], "Ada");

        let location = created.headers[header::LOCATION].to_str().unwrap();
        assert_eq!(
            location,
            format!("/v1/users/{}", created.body["id"].as_str().unwrap())
        );

        let fetched = get_path(&routes, location).await;
        assert_eq!(fetched.status, StatusCode::OK);
        assert_eq!(fetched.body, created.body);
    }

    #[tokio::test]
    async fn list_returns_the_users_oldest_first() {
        let routes = routes();
        for name in ["Ada", "Grace", "Edsger"] {
            post_json(&routes, "/v1/users", &json!({ "name": name }).to_string()).await;
        }
        let reply = get_path(&routes, "/v1/users").await;
        assert_eq!(names_of(&reply), ["Ada", "Grace", "Edsger"]);
    }

    #[tokio::test]
    async fn an_unknown_user_is_not_found() {
        let reply = get_path(&routes(), "/v1/users/0198c0de-0000-7000-8000-000000000000").await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND);
        assert_eq!(reply.body, json!({ "error": "user not found" }));
    }

    #[tokio::test]
    async fn a_malformed_id_is_a_bad_request() {
        let reply = get_path(&routes(), "/v1/users/not-a-uuid").await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
        assert!(reply.body["error"].is_string());
    }

    #[tokio::test]
    async fn an_invalid_name_is_unprocessable() {
        let reply = post_json(&routes(), "/v1/users", r#"{"name":"  "}"#).await;
        assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
        let message = reply.body["error"].as_str().unwrap();
        assert!(message.contains("user name must not be blank"), "{message}");
    }

    #[tokio::test]
    async fn an_unknown_field_is_unprocessable() {
        let reply = post_json(&routes(), "/v1/users", r#"{"name":"Ada","admin":true}"#).await;
        assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(reply.body["error"].is_string());
    }

    #[tokio::test]
    async fn malformed_json_is_a_bad_request() {
        let reply = post_json(&routes(), "/v1/users", "{").await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
        assert!(reply.body["error"].is_string());
    }

    #[tokio::test]
    async fn a_body_without_a_json_content_type_is_unsupported() {
        let request = Request::post("/v1/users")
            .body(Body::from(r#"{"name":"Ada"}"#))
            .unwrap();
        let reply = send(&routes(), request).await;
        assert_eq!(reply.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert!(reply.body["error"].is_string());
    }
}
