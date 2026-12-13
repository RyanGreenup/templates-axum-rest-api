//! Provide an HTTP API for a user registry.
//!
//! API:
//!
//! - `GET /v1/users`: return one page of users, oldest first.
//! - `POST /v1/users`: create a user.
//! - `GET /v1/users/{id}`: return one user.
//! - `GET /openapi.json`: return the OpenAPI document for these routes.
//!
//! [`app`] returns a plain axum `Router`. The `cli` crate passes it to
//! `http_server::serve`, which adds limits, probes, and graceful shutdown.
//!
//! Each feature exposes an `OpenApiRouter` with its routes and descriptions.
//! Features have `domain`, `service`, and `adapter` layers. `http` contains
//! shared HTTP logic, and `openapi` serves the combined document. [^252f10c]
//!
//! [^252f10c]:
//!     A later version can derive the OpenAPI document from handler types, as Aide does.
//!     It can read types from the router for a simpler, more robust implementation.
//!     `crates/axum_openapi_spec_generator` is a work in progress for that.
//!     Nothing uses it yet.
//!
//! # Examples
//!
//! ```
//! let app: axum::Router = axum_skeleton::app();
//! ```

mod http;
mod openapi;
#[cfg(test)]
mod test_support;
mod users;

use axum::Router;
use utoipa_axum::router::OpenApiRouter;

/// Build the API with an empty user registry.
pub fn app() -> Router {
    let (routes, document) = OpenApiRouter::with_openapi(openapi::base())
        .merge(users::routes())
        .split_for_parts();
    routes
        .merge(openapi::route(document))
        .fallback(http::route_not_found)
        // Without this, axum answers a wrong method with an empty body.
        .method_not_allowed_fallback(http::method_not_allowed)
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::{Method, Request, StatusCode, header};
    use serde_json::json;

    use super::*;
    use crate::test_support::{get_path, send};

    #[tokio::test]
    async fn the_app_serves_the_users() {
        let reply = get_path(&app(), "/v1/users").await;
        assert_eq!(reply.status, StatusCode::OK);
    }

    #[tokio::test]
    async fn an_unknown_route_is_not_found_as_json() {
        let reply = get_path(&app(), "/nope").await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND);
        assert_eq!(reply.body, json!({ "error": "no route for this path" }));
    }

    #[tokio::test]
    async fn a_wrong_method_is_not_allowed() {
        let request = Request::builder()
            .method(Method::DELETE)
            .uri("/v1/users")
            .body(Body::empty())
            .unwrap();
        let reply = send(&app(), request).await;
        assert_eq!(reply.status, StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(
            reply.body,
            json!({ "error": "method not allowed for this path" })
        );
        assert_eq!(reply.headers[header::CONTENT_TYPE], "application/json");
        // The fallback replaces the body only: axum still lists the methods of the path.
        assert_eq!(reply.headers[header::ALLOW], "GET,HEAD,POST");
    }

    #[tokio::test]
    async fn the_openapi_document_describes_every_route() {
        let reply = get_path(&app(), openapi::PATH).await;
        assert_eq!(reply.status, StatusCode::OK);
        assert!(reply.body["openapi"].is_string());
        assert_eq!(reply.body["info"]["title"], "axum-skeleton");
        assert!(reply.body["info"]["license"].is_null());

        let paths = &reply.body["paths"];
        assert_eq!(paths["/v1/users"]["get"]["operationId"], "list_users");
        assert_eq!(paths["/v1/users"]["post"]["operationId"], "create_user");
        assert_eq!(paths["/v1/users/{id}"]["get"]["operationId"], "find_user");
        assert_eq!(paths.as_object().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn the_openapi_document_holds_the_schemas_that_the_routes_name() {
        let reply = get_path(&app(), openapi::PATH).await;
        let schemas = &reply.body["components"]["schemas"];
        for name in [
            "CreateUser",
            "ErrorBody",
            "User",
            "UserId",
            "UserList",
            "UserName",
        ] {
            assert!(schemas[name].is_object(), "no schema for {name}");
        }
        assert_eq!(schemas["UserId"]["format"], "uuid");
        assert_eq!(
            reply.body["paths"]["/v1/users"]["post"]["responses"]["201"]["content"]["application/json"]
                ["schema"]["$ref"],
            "#/components/schemas/User"
        );
    }
}
