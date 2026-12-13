//! Guard application routes with a request policy.
//!
//! `connections` protects each connection, for example with the header timeout.

use std::any::Any;
use std::num::NonZeroUsize;
use std::time::Duration;

use axum::error_handling::HandleErrorLayer;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, Version, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::{BoxError, Json, Router};
use serde::Serialize;
use tokio::sync::Semaphore;
use tower::ServiceBuilder;
use tower::limit::GlobalConcurrencyLimitLayer;
use tower::load_shed::error::Overloaded;
use tower_http::catch_panic::CatchPanicLayer;
use tower_http::classify::{ServerErrorsAsFailures, SharedClassifier};
use tower_http::trace::{DefaultMakeSpan, DefaultOnResponse, TraceLayer};
use tracing::Level;

use super::readiness::Readiness;

/// Define request limits separately from `ConnectionTimeouts`.
#[derive(Clone, Copy, Debug)]
pub(super) struct RequestLimits {
    pub(super) timeout: Duration,
    /// Counts requests on all connections together.
    pub(super) max_in_progress: NonZeroUsize,
}

/// Apply the request policy to every route of `app` and its fallback.
///
/// - Log each request.
/// - Return `500` for a panic.
/// - Return `503` when too many requests are in progress or a request times out.
/// - Add `Connection: close` to HTTP/1 responses after readiness is withdrawn.
pub(super) fn protect(app: Router, readiness: Readiness, limits: RequestLimits) -> Router {
    // The outermost layer logs the status of panics, shed load, and timeouts.
    app.layer(
        ServiceBuilder::new()
            .layer(log_each_request())
            .layer(answer_500_when_a_handler_panics())
            .layer(middleware::from_fn_with_state(
                readiness,
                close_connection_once_not_ready,
            ))
            .layer(HandleErrorLayer::new(answer_503_when_rejected))
            // Without `load_shed`, requests wait for a slot. A fast `503` lets
            // the load balancer or reverse proxy send the client to another replica.
            .load_shed()
            .layer(limit_requests_in_progress(limits.max_in_progress))
            // Start the timeout after the request holds a slot.
            .timeout(limits.timeout),
    )
}

/// Describe why the policy rejected a request.
#[derive(Clone, Copy, Debug)]
enum Rejection {
    HandlerPanicked,
    /// The request never started, so the client or the load balancer can send it again.
    Overloaded,
    TimedOut,
}

/// Describe an error body in the application's JSON form: `{"error": "<message>"}`.
#[derive(Debug, Serialize)]
struct ErrorBody {
    error: &'static str,
}

impl IntoResponse for Rejection {
    fn into_response(self) -> Response {
        let (status, error) = match self {
            // The client gets no detail.
            Self::HandlerPanicked => (StatusCode::INTERNAL_SERVER_ERROR, "internal server error"),
            Self::Overloaded => (StatusCode::SERVICE_UNAVAILABLE, "server is at capacity"),
            // Not 504 or 408: this server is not a gateway, and the client was not the slow side.
            Self::TimedOut => (StatusCode::SERVICE_UNAVAILABLE, "request timed out"),
        };
        (status, Json(ErrorBody { error })).into_response()
    }
}

/// Log each request at INFO.
///
/// `TraceLayer` emits events. A `tracing_subscriber` sends them to a destination
/// such as OpenTelemetry or stdout.
fn log_each_request() -> TraceLayer<SharedClassifier<ServerErrorsAsFailures>> {
    TraceLayer::new_for_http()
        .make_span_with(DefaultMakeSpan::new().level(Level::INFO))
        .on_response(DefaultOnResponse::new().level(Level::INFO))
}

/// Return `500` when a handler panics.
///
/// The panic hook reports the message and location. This layer logs that it caught
/// the panic.
///
/// A build with `panic = "abort"` exits before this layer can respond.
fn answer_500_when_a_handler_panics()
-> CatchPanicLayer<impl Fn(Box<dyn Any + Send>) -> Response + Clone> {
    CatchPanicLayer::custom(|_: Box<dyn Any + Send>| {
        tracing::error!("a request handler panicked");
        Rejection::HandlerPanicked.into_response()
    })
}

/// Convert an error from the inner layers into a rejection.
///
/// Only `load_shed` and `timeout` raise errors there. An error other than
/// `Overloaded` is a timeout.
async fn answer_503_when_rejected(error: BoxError) -> Rejection {
    if error.is::<Overloaded>() {
        Rejection::Overloaded
    } else {
        Rejection::TimedOut
    }
}

/// Limit requests in progress across all routes and connections.
///
/// The limit counts concurrent requests across all routes, not the total or rate.
/// For example, five routes with 20 requests each exhaust a limit of 100.
///
/// The global layer shares one count. A router applies `ConcurrencyLimitLayer`
/// separately to each route.
fn limit_requests_in_progress(max_in_progress: NonZeroUsize) -> GlobalConcurrencyLimitLayer {
    GlobalConcurrencyLimitLayer::new(max_in_progress.get().min(Semaphore::MAX_PERMITS))
}

/// Tell HTTP/1 clients to close connections after readiness is withdrawn.
///
/// At shutdown, the server closes idle connections. A request that arrives on one as it
/// closes gets a reset, and a balancer should not retry an unsafe request like `POST`.
///
/// The header asks the load balancer or reverse proxy to close the connection
/// after the response, when no request is in flight.
///
/// A connection that carries no request during the shutdown delay never gets the
/// header, so the delay must outlast the balancer's removal time:
///
/// ```text
/// Limits::shutdown_delay > probe interval * failure threshold + deregistration time
/// ```
///
/// HTTP/2 forbids this header. It uses a `GOAWAY` frame to identify the last
/// request the server accepted.
async fn close_connection_once_not_ready(
    State(readiness): State<Readiness>,
    request: Request,
    next: Next,
) -> Response {
    let is_http1 = request.version() < Version::HTTP_2;
    let mut response = next.run(request).await;
    // Read after the handler so requests in progress during withdrawal also close.
    if is_http1 && !readiness.is_ready() {
        response
            .headers_mut()
            .insert(header::CONNECTION, HeaderValue::from_static("close"));
    }
    response
}

#[cfg(test)]
mod tests {
    use std::future::pending;
    use std::sync::Arc;

    use axum::body::{Body, to_bytes};
    use axum::http::HeaderMap;
    use axum::routing::get;
    use serde_json::{Value, json};
    use tokio::sync::Notify;
    use tower::ServiceExt;

    use super::super::readiness::ReadinessSwitch;
    use super::*;

    /// What a test needs from a response. A body that is not JSON reads as `Value::Null`.
    struct Reply {
        status: StatusCode,
        headers: HeaderMap,
        body: Value,
    }

    async fn send(app: &Router, request: Request) -> Reply {
        let response = app.clone().oneshot(request).await.unwrap();
        let (parts, body) = response.into_parts();
        let bytes = to_bytes(body, usize::MAX).await.unwrap();
        Reply {
            status: parts.status,
            headers: parts.headers,
            body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        }
    }

    async fn get_path(app: &Router, uri: &str) -> Reply {
        send(app, Request::get(uri).body(Body::empty()).unwrap()).await
    }

    /// Limits that no test reaches unless it overrides one.
    const ROOMY: RequestLimits = RequestLimits {
        timeout: Duration::from_mins(1),
        max_in_progress: NonZeroUsize::new(64).unwrap(),
    };

    fn always_ready() -> Readiness {
        ReadinessSwitch::ready().readiness()
    }

    fn hello() -> Router {
        Router::new().route("/", get(async || "hello"))
    }

    /// A router whose `/held` notifies `started`, then answers only after a notification on
    /// `release`.
    fn held(started: &Arc<Notify>, release: &Arc<Notify>) -> Router {
        type Signals = (Arc<Notify>, Arc<Notify>);
        Router::new()
            .route("/", get(async || "hello"))
            .route(
                "/held",
                get(async |State((started, release)): State<Signals>| {
                    started.notify_one();
                    release.notified().await;
                    "finished"
                }),
            )
            .with_state((started.clone(), release.clone()))
    }

    #[tokio::test]
    async fn a_request_over_the_limit_is_refused_at_once() {
        let (started, release) = Default::default();
        let limits = RequestLimits {
            max_in_progress: NonZeroUsize::MIN,
            ..ROOMY
        };
        let app = protect(held(&started, &release), always_ready(), limits);
        let in_progress = tokio::spawn({
            let app = app.clone();
            async move { get_path(&app, "/held").await.status }
        });
        started.notified().await;

        // No wait for the slot, and the count is one for all routes.
        let shed = get_path(&app, "/").await;
        assert_eq!(shed.status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(shed.body, json!({ "error": "server is at capacity" }));

        release.notify_one();
        assert_eq!(in_progress.await.unwrap(), StatusCode::OK);
        // The slot is free again.
        assert_eq!(get_path(&app, "/").await.status, StatusCode::OK);
    }

    #[tokio::test]
    async fn a_request_that_times_out_gives_its_slot_back() {
        let limits = RequestLimits {
            timeout: Duration::from_millis(10),
            max_in_progress: NonZeroUsize::MIN,
        };
        let app = protect(
            hello().route("/stuck", get(pending::<()>)),
            always_ready(),
            limits,
        );
        let timed_out = get_path(&app, "/stuck").await;
        assert_eq!(timed_out.body, json!({ "error": "request timed out" }));
        assert_eq!(get_path(&app, "/").await.status, StatusCode::OK);
    }

    #[tokio::test]
    async fn a_handler_that_is_too_slow_is_unavailable() {
        let limits = RequestLimits {
            timeout: Duration::from_millis(10),
            ..ROOMY
        };
        let app = protect(
            Router::new().route("/", get(pending::<()>)),
            always_ready(),
            limits,
        );
        let reply = get_path(&app, "/").await;
        assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(reply.body, json!({ "error": "request timed out" }));
    }

    #[tokio::test]
    async fn a_panic_in_a_handler_is_an_internal_error() {
        async fn panics() {
            panic!("deliberate panic in a test");
        }
        let app = protect(Router::new().route("/", get(panics)), always_ready(), ROOMY);
        let reply = get_path(&app, "/").await;
        assert_eq!(reply.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(reply.body, json!({ "error": "internal server error" }));

        // The router still answers.
        assert_eq!(
            get_path(&app, "/").await.status,
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    #[tokio::test]
    async fn responses_close_http1_connections_once_readiness_is_withdrawn() {
        let switch = ReadinessSwitch::ready();
        let app = protect(hello(), switch.readiness(), ROOMY);
        let before = get_path(&app, "/").await;
        assert!(!before.headers.contains_key(header::CONNECTION));

        switch.withdraw();
        let after = get_path(&app, "/").await;
        assert_eq!(after.status, StatusCode::OK);
        assert_eq!(after.headers[header::CONNECTION], "close");
        // Errors close the connection too.
        let not_found = get_path(&app, "/nope").await;
        assert_eq!(not_found.status, StatusCode::NOT_FOUND);
        assert_eq!(not_found.headers[header::CONNECTION], "close");

        // HTTP/2 forbids the header, and ends a connection with GOAWAY.
        let over_http2 = Request::get("/")
            .version(Version::HTTP_2)
            .body(Body::empty())
            .unwrap();
        let reply = send(&app, over_http2).await;
        assert_eq!(reply.status, StatusCode::OK);
        assert!(!reply.headers.contains_key(header::CONNECTION));
    }
}
