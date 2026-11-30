//! The request policy that every route of the application is served behind.
//!
//! Protection of a connection, e.g. the header timeout, is separate and lives in `connections`.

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

/// Note that the limits per request are distinct from the limits of one connection.
#[derive(Clone, Copy, Debug)]
pub(super) struct RequestLimits {
    pub(super) timeout: Duration,
    /// Counted on all connections together.
    pub(super) max_in_progress: NonZeroUsize,
}

/// Wraps every route of `app`, and its fallback, in the request policy:
///
/// - A log line
/// - `500` instead of a `panic`
/// - `503` when too many requests are in progress
/// - `503` after the request timeout
/// - `Connection: close` once readiness is withdrawn
pub(super) fn protect(app: Router, readiness: Readiness, limits: RequestLimits) -> Router {
    // The first layer is the outermost, so the log line shows the status of a panic, of shed load
    // and of a timeout.
    app.layer(
        ServiceBuilder::new()
            .layer(log_each_request())
            .layer(answer_500_when_a_handler_panics())
            .layer(middleware::from_fn_with_state(
                readiness,
                close_connection_once_not_ready,
            ))
            .layer(HandleErrorLayer::new(answer_503_when_rejected))
            // The limit by itself would make a request wait for a free slot. With `load_shed` in
            // front the request fails with a fast `503`, so the load balancer / reverse proxy can
            // send the client to another replica.
            .load_shed()
            .layer(limit_requests_in_progress(limits.max_in_progress))
            // Innermost, so that the time of a request starts once it holds a slot.
            .timeout(limits.timeout),
    )
}

/// What the policy answers in place of the handler.
#[derive(Clone, Copy, Debug)]
enum Rejection {
    HandlerPanicked,
    /// The request was not started, so the client or the load balancer can send it again.
    Overloaded,
    TimedOut,
}

/// The same JSON form as the errors of the application: `{"error": "<message>"}`.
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

/// `TraceLayer` produces the output that `tracing_subscriber` will later consume and handle (e.g.
/// Open Telemetry / STDOUT). One is **not** an alternative for the other.
///
/// The default trace level is DEBUG. INFO shows one line per request without the rest of the
/// debug output.
fn log_each_request() -> TraceLayer<SharedClassifier<ServerErrorsAsFailures>> {
    TraceLayer::new_for_http()
        .make_span_with(DefaultMakeSpan::new().level(Level::INFO))
        .on_response(DefaultOnResponse::new().level(Level::INFO))
}

/// The panic hook has already printed the message and the location, so this only logs that the
/// panic was caught.
///
/// This has no effect in a build with `panic = "abort"`.
fn answer_500_when_a_handler_panics()
-> CatchPanicLayer<impl Fn(Box<dyn Any + Send>) -> Response + Clone> {
    CatchPanicLayer::custom(|_: Box<dyn Any + Send>| {
        tracing::error!("a request handler panicked");
        Rejection::HandlerPanicked.into_response()
    })
}

/// The errors below this layer come from `load_shed` and `timeout`, and from nothing else.
async fn answer_503_when_rejected(error: BoxError) -> Rejection {
    if error.is::<Overloaded>() {
        Rejection::Overloaded
    } else {
        Rejection::TimedOut
    }
}

/// The count is shared by every route and every connection. It is not a total over time, nor a
/// rate per second.
///
/// For example, with a limit of 100: if 5 routes each have 20 requests in progress, the next
/// request is over the limit.
///
/// It must be the "global" layer. A router applies a layer to each route apart, and
/// `ConcurrencyLimitLayer` would give each route its own count.
fn limit_requests_in_progress(max_in_progress: NonZeroUsize) -> GlobalConcurrencyLimitLayer {
    GlobalConcurrencyLimitLayer::new(max_in_progress.get().min(Semaphore::MAX_PERMITS))
}

/// Instructs the client to close a connection
///
/// At shutdown the server closes its idle connections and signals failure on the
/// readiness check. If the load balancer / reverse proxy sends a request on one at
/// that moment, the request is reset, and a balancer would not retry a request that
/// is not safe to repeat, such as a `POST`.
///
/// With this header the load balancer / reverse proxy closes the connection itself,
/// after a response, when no request would be in flight. Connections that have no
/// requests in the shutdown delay period won't see the header and the delay must be
/// longer than the time the load balancer / reverse proxy needs to stop using this
/// server, i.e. `Limits::shutdown_delay` > (probe interval * failure threshold +
/// deregistration time)
///
/// HTTP/2 does not need it and should use a `GOAWAY` frame indicating the last
/// request it took.
async fn close_connection_once_not_ready(
    State(readiness): State<Readiness>,
    request: Request,
    next: Next,
) -> Response {
    let is_http1 = request.version() < Version::HTTP_2;
    let mut response = next.run(request).await;
    // Read after the handler: a request that was in progress when readiness was withdrawn closes
    // its connection too.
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

    /// A router where `/held` answers only after `release` is notified.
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
