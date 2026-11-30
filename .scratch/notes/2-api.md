# Axum API MWE

This minimal working example has these limitations:

1. Requests that exceed 10 seconds receive a 408 response with an empty body.
   The timeout layer responds before `ApiError`, so the response is not JSON.
2. The registry has no pagination or size limit.
3. The address is hardcoded to `127.0.0.1:3000`. The "at most 64 characters"
   message repeats the `MAX_CHARS` value by hand.

````rust
//! A single-file users API with axum 0.8 and in-memory state.
//!
//! ```toml
//! [dependencies]
//! axum = { version = "0.8", features = ["macros"] }
//! serde = { version = "1", features = ["derive"] }
//! tokio = { version = "1", features = ["macros", "net", "rt-multi-thread", "signal"] }
//! tower-http = { version = "0.7", features = ["timeout", "trace"] }
//! tracing = "0.1"
//! tracing-subscriber = "0.3"
//! uuid = { version = "1", features = ["serde", "v7"] }
//!
//! [dev-dependencies]
//! serde_json = "1"
//! tower = { version = "0.5", features = ["util"] }
//! ```
//!
//! ```sh
//! curl -i localhost:3000/users -H 'content-type: application/json' -d '{"name":"Ada"}'
//! curl localhost:3000/users
//! ```

use std::collections::BTreeMap;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{FromRequest, FromRequestParts, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use tokio::net::TcpListener;
use tokio::signal;
use tower_http::timeout::TimeoutLayer;
use tower_http::trace::TraceLayer;
use uuid::Uuid;

// ---------------------------------------------------------------------------
// Domain. `TryFrom<String>` is the only way to build a `UserName`.
// Serde uses it to reject invalid values during deserialization.
// ---------------------------------------------------------------------------

/// A version 7 UUID sorts by creation time, so the map lists oldest users first.
/// The `serde` feature of `uuid` makes `Path<UserId>` compile.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
struct UserId(Uuid);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
struct UserName(String);

impl UserName {
    const MAX_CHARS: usize = 64;
}

impl TryFrom<String> for UserName {
    type Error = &'static str;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        if name.trim().is_empty() {
            Err("user name must not be blank")
        } else if name.chars().count() > Self::MAX_CHARS {
            Err("user name must have at most 64 characters")
        } else {
            Ok(Self(name))
        }
    }
}

impl From<UserName> for String {
    fn from(name: UserName) -> Self {
        name.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct User {
    id: UserId,
    name: UserName,
}

// ---------------------------------------------------------------------------
// State. Handlers call methods instead of accessing the lock. A database can
// replace the map later without changing handler logic.
// ---------------------------------------------------------------------------

/// Each clone points to the same map. axum clones it for each request.
///
/// A std lock works because no guard lives across an `.await`. Use
/// `tokio::sync::RwLock` only when a guard must live across an `.await`.
#[derive(Clone, Debug, Default)]
struct Users(Arc<RwLock<BTreeMap<UserId, User>>>);

impl Users {
    fn create(&self, name: UserName) -> User {
        let user = User {
            id: UserId(Uuid::now_v7()),
            name,
        };
        // Reuse a poisoned lock because a single `insert` cannot half finish.
        self.0
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(user.id, user.clone());
        user
    }

    fn list(&self) -> Vec<User> {
        let users = self.0.read().unwrap_or_else(PoisonError::into_inner);
        users.values().cloned().collect()
    }

    fn get(&self, id: UserId) -> Option<User> {
        let users = self.0.read().unwrap_or_else(PoisonError::into_inner);
        users.get(&id).cloned()
    }
}

// ---------------------------------------------------------------------------
// Errors. `ApiError` defines the status code and body for each failure.
// Clients receive errors as `{"error": "<message>"}`.
// ---------------------------------------------------------------------------

#[derive(Debug)]
enum ApiError {
    UserNotFound,
    RouteNotFound,
    MethodNotAllowed,
    Json(JsonRejection),
    Path(PathRejection),
}

impl From<JsonRejection> for ApiError {
    fn from(rejection: JsonRejection) -> Self {
        Self::Json(rejection)
    }
}

impl From<PathRejection> for ApiError {
    fn from(rejection: PathRejection) -> Self {
        Self::Path(rejection)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        #[derive(Serialize)]
        struct Body {
            error: String,
        }

        let (status, error) = match self {
            Self::UserNotFound => (StatusCode::NOT_FOUND, "user not found".into()),
            Self::RouteNotFound => (StatusCode::NOT_FOUND, "no route for this path".into()),
            Self::MethodNotAllowed => (
                StatusCode::METHOD_NOT_ALLOWED,
                "method not allowed for this path".into(),
            ),
            Self::Json(rejection) => (rejection.status(), rejection.body_text()),
            Self::Path(rejection) => (rejection.status(), rejection.body_text()),
        };
        (status, Json(Body { error })).into_response()
    }
}

/// `axum::Json` and `axum::extract::Path` reject with a plain text body.
/// These wrappers reject with `ApiError` instead. They require the `macros` feature.
#[derive(FromRequest)]
#[from_request(via(Json), rejection(ApiError))]
struct ApiJson<T>(T);

#[derive(FromRequestParts)]
#[from_request(via(axum::extract::Path), rejection(ApiError))]
struct ApiPath<T>(T);

// ---------------------------------------------------------------------------
// Handlers. Each handler translates between HTTP and a `Users` method.
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateUser {
    name: UserName,
}

/// The extractor that reads the body must be the last argument.
async fn create_user(
    State(users): State<Users>,
    ApiJson(body): ApiJson<CreateUser>,
) -> impl IntoResponse {
    let user = users.create(body.name);
    let location = format!("/users/{}", user.id.0);
    (
        StatusCode::CREATED,
        [(header::LOCATION, location)],
        Json(user),
    )
}

async fn list_users(State(users): State<Users>) -> Json<Vec<User>> {
    Json(users.list())
}

async fn get_user(
    State(users): State<Users>,
    ApiPath(id): ApiPath<UserId>,
) -> Result<Json<User>, ApiError> {
    users.get(id).map(Json).ok_or(ApiError::UserNotFound)
}

// ---------------------------------------------------------------------------
// Router. `app` takes state, so tests can build a router without a socket.
// ---------------------------------------------------------------------------

/// Limits handler duration and how long shutdown can wait.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

fn app(users: Users) -> Router {
    Router::new()
        .route("/users", get(list_users).post(create_user))
        .route("/users/{id}", get(get_user))
        .fallback(async || ApiError::RouteNotFound)
        .method_not_allowed_fallback(async || ApiError::MethodNotAllowed)
        // Each layer wraps only what precedes it, so add layers after routes.
        // The last layer added is outermost and sees each request first.
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            REQUEST_TIMEOUT,
        ))
        .layer(TraceLayer::new_for_http())
        .with_state(users)
}

// ---------------------------------------------------------------------------
// Process. `main` connects the components.
// ---------------------------------------------------------------------------

/// Resolves on Ctrl+C or, on Unix, on the `SIGTERM` sent by `docker stop` and
/// Kubernetes. A handler that cannot be installed never resolves.
async fn shutdown_signal() {
    let interrupt = async {
        if signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    let terminate = async {
        match signal::unix::signal(signal::unix::SignalKind::terminate()) {
            Ok(mut stream) => {
                stream.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = interrupt => {}
        () = terminate => {}
    }
    tracing::info!("shutdown signal received");
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    // `TraceLayer` logs at DEBUG. Send logs to stderr to keep stdout clean.
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_writer(std::io::stderr)
        .init();

    // Bind before serving to report a port-in-use error here.
    // Port 0 lets the operating system select a free port.
    let listener = TcpListener::bind("127.0.0.1:3000").await?;
    tracing::info!("listening on http://{}", listener.local_addr()?);

    // Without graceful shutdown, a signal cuts off requests in progress.
    axum::serve(listener, app(Users::default()))
        .with_graceful_shutdown(shutdown_signal())
        .await
}

// ---------------------------------------------------------------------------
// Tests. `oneshot` sends one request to the router without a socket or port.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use serde_json::{Value, json};
    use tower::ServiceExt;

    use super::*;

    async fn send(app: &Router, request: Request<Body>) -> (StatusCode, Value) {
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn get(app: &Router, uri: &str) -> (StatusCode, Value) {
        send(app, Request::get(uri).body(Body::empty()).unwrap()).await
    }

    async fn post(app: &Router, uri: &str, body: &str) -> (StatusCode, Value) {
        let request = Request::post(uri)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_owned()))
            .unwrap();
        send(app, request).await
    }

    #[tokio::test]
    async fn a_created_user_can_be_fetched_and_listed() {
        let app = app(Users::default());

        let (status, created) = post(&app, "/users", r#"{"name":"Ada"}"#).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(created["name"], "Ada");

        let uri = format!("/users/{}", created["id"].as_str().unwrap());
        assert_eq!(get(&app, &uri).await, (StatusCode::OK, created.clone()));
        assert_eq!(
            get(&app, "/users").await,
            (StatusCode::OK, json!([created]))
        );
    }

    #[tokio::test]
    async fn every_error_is_json() {
        let app = app(Users::default());
        let unknown = "/users/0198c0de-0000-7000-8000-000000000000";
        let delete = Request::delete("/users").body(Body::empty()).unwrap();

        let replies = [
            (get(&app, unknown).await, StatusCode::NOT_FOUND),
            (
                get(&app, "/users/not-a-uuid").await,
                StatusCode::BAD_REQUEST,
            ),
            (get(&app, "/nope").await, StatusCode::NOT_FOUND),
            (send(&app, delete).await, StatusCode::METHOD_NOT_ALLOWED),
            (post(&app, "/users", "{").await, StatusCode::BAD_REQUEST),
            (
                post(&app, "/users", r#"{"name":" "}"#).await,
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                post(&app, "/users", r#"{"name":"Ada","admin":true}"#).await,
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
        ];
        for ((status, body), expected) in replies {
            assert_eq!(status, expected, "{body}");
            assert!(body["error"].is_string(), "{body}");
        }
    }
}

````
