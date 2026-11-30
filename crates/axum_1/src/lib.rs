//! The `axum-1` application: an HTTP API that keeps a registry of users.
//!
//! API:
//!
//! - `GET /users`: return a JSON list of users, oldest first.
//! - `POST /users`: create a user.
//! - `GET /users/{id}`: return one user.
//!
//! [`app`] returns that API as a plain axum `Router`, as in the axum examples. How it is served
//! is not decided here: the `cli` crate hands the router to `http_server::serve`, which adds the
//! limits, the probes and the graceful shutdown.
//!
//! Each feature is a module that exposes only its routes, and holds its own `domain`, `service`
//! and `adapter` layers. `http` holds what the features share.
//!
//! # Examples
//!
//! ```
//! let app: axum::Router = axum_1::app();
//! ```

mod http;
#[cfg(test)]
mod test_support;
mod users;

use axum::Router;

/// The whole API, with an empty user registry.
pub fn app() -> Router {
    Router::new()
        .merge(users::routes())
        .fallback(http::route_not_found)
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::{Method, Request, StatusCode};
    use serde_json::json;

    use super::*;
    use crate::test_support::{get_path, send};

    #[tokio::test]
    async fn the_app_serves_the_users() {
        let reply = get_path(&app(), "/users").await;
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
            .uri("/users")
            .body(Body::empty())
            .unwrap();
        let reply = send(&app(), request).await;
        assert_eq!(reply.status, StatusCode::METHOD_NOT_ALLOWED);
    }
}
