//! The HTTP interface: the router, its extractors and its error responses.
//!
//! Every response has a JSON body. An error has the form `{"error": "<message>"}`.

mod error;
mod extract;
mod health;
mod users;

use std::any::Any;
use std::num::NonZeroUsize;
use std::time::Duration;

use axum::error_handling::HandleErrorLayer;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, Version, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::{BoxError, Router};
use tokio::sync::Semaphore;
use tower::ServiceBuilder;
use tower::limit::GlobalConcurrencyLimitLayer;
use tower::load_shed::error::Overloaded;
use tower_http::catch_panic::CatchPanicLayer;
use tower_http::trace::{DefaultMakeSpan, DefaultOnResponse, TraceLayer};
use tracing::Level;

use self::error::ApiError;
pub(crate) use self::health::{ConnectionUsage, Readiness, probes};
use crate::service::Users;

/// The limits that apply to one request, as opposed to one connection.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RequestLimits {
    /// Time a handler has to answer. After it the client gets `503`.
    pub(crate) timeout: Duration,
    /// Requests in progress at once, on all connections together. A request
    /// over this gets `503` at once.
    pub(crate) in_progress: NonZeroUsize,
}

/// Builds the router of the API listener, which serves the given registry.
///
/// The probes are not here. They are the router that [`probes`] builds, for a
/// listener that the load of the API cannot fill.
pub(crate) fn router(registry: Users, readiness: Readiness, limits: RequestLimits) -> Router {
    let routes = Router::new()
        .merge(users::routes())
        .fallback(route_not_found)
        .with_state(registry);
    protect(routes, readiness, limits)
}

/// Wraps every route in the protection that applies to one request: a log
/// line, a `500` in place of a panic, a `503` at once when too many requests
/// are in progress, and a `503` after the request timeout.
///
/// Protection for one connection, such as the header timeout, is the job of
/// the listener in `app`.
fn protect(routes: Router, readiness: Readiness, limits: RequestLimits) -> Router {
    // The default trace level is DEBUG. INFO shows one line per request
    // without the rest of the debug output.
    let trace = TraceLayer::new_for_http()
        .make_span_with(DefaultMakeSpan::new().level(Level::INFO))
        .on_response(DefaultOnResponse::new().level(Level::INFO));
    // The panic hook has already printed the message and the location. This
    // has no effect in a build with `panic = "abort"`.
    let catch_panic = CatchPanicLayer::custom(|_: Box<dyn Any + Send>| {
        tracing::error!("a request handler panicked");
        ApiError::Internal.into_response()
    });
    // The layers below this one fail with an error, and a router cannot.
    // Two errors reach this handler: the shed load and the elapsed timeout.
    let rejected = HandleErrorLayer::new(async |error: BoxError| {
        if error.is::<Overloaded>() {
            ApiError::Overloaded
        } else {
            ApiError::RequestTimedOut
        }
    });
    // "Global" is one count for the whole router. The layer without that
    // word in its name counts each route apart, because a router applies a
    // layer to each route.
    let in_progress =
        GlobalConcurrencyLimitLayer::new(limits.in_progress.get().min(Semaphore::MAX_PERMITS));

    // The first layer is the outermost, so the log line shows the status of
    // a panic, of shed load and of a timeout.
    routes.layer(
        ServiceBuilder::new()
            .layer(trace)
            .layer(catch_panic)
            .layer(middleware::from_fn_with_state(
                readiness,
                close_when_draining,
            ))
            .layer(rejected)
            // The limit alone would make a request over it wait for a free
            // slot. With `load_shed` in front the request fails at once: a
            // fast `503` that the balancer can retry on another server, in
            // place of work that is accepted and cannot finish in time.
            .load_shed()
            .layer(in_progress)
            // Innermost, so that a request holds its slot only while its
            // handler runs, and a handler that hangs gives the slot back.
            .timeout(limits.timeout),
    )
}

/// Tells the client to close an HTTP/1 connection once readiness is withdrawn.
///
/// At shutdown the server closes its idle connections. If the load balancer
/// sends a request on one at that moment, the request is reset, and a
/// balancer does not retry a request that is not safe to repeat, such as a
/// `POST`. With this header the balancer closes the connection itself, after
/// a response, when no request can be on its way. Connections that carry no
/// request in the whole shutdown delay never see the header: for those the
/// delay must outlast the time the balancer needs to stop using this server.
///
/// HTTP/2 does not need it and forbids the header. There the server ends a
/// connection with a `GOAWAY` frame that names the last request it took.
async fn close_when_draining(
    State(readiness): State<Readiness>,
    request: Request,
    next: Next,
) -> Response {
    let http1 = request.version() < Version::HTTP_2;
    let mut response = next.run(request).await;
    // Read after the handler: a request that was in progress when readiness
    // was withdrawn closes its connection too.
    if http1 && !readiness.is_ready() {
        response
            .headers_mut()
            .insert(header::CONNECTION, HeaderValue::from_static("close"));
    }
    response
}

async fn route_not_found() -> ApiError {
    ApiError::RouteNotFound
}

#[cfg(test)]
mod tests {
    use axum::body::{Body, to_bytes};
    use axum::http::{HeaderMap, Method, Request, StatusCode, header};
    use serde_json::{Value, json};
    use tower::ServiceExt;

    use super::*;

    /// What a test needs from a response. An empty body reads as `Value::Null`.
    struct Reply {
        status: StatusCode,
        headers: HeaderMap,
        body: Value,
    }

    async fn send(app: &Router, request: Request<Body>) -> Reply {
        let response = app.clone().oneshot(request).await.unwrap();
        let (parts, body) = response.into_parts();
        let bytes = to_bytes(body, usize::MAX).await.unwrap();
        Reply {
            status: parts.status,
            headers: parts.headers,
            body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        }
    }

    async fn get(app: &Router, uri: &str) -> Reply {
        send(app, Request::get(uri).body(Body::empty()).unwrap()).await
    }

    async fn post_json(app: &Router, uri: &str, body: &str) -> Reply {
        let request = Request::post(uri)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_owned()))
            .unwrap();
        send(app, request).await
    }

    /// Limits that no test reaches unless it overrides one.
    const ROOMY: RequestLimits = RequestLimits {
        timeout: Duration::from_mins(1),
        in_progress: NonZeroUsize::new(64).unwrap(),
    };

    fn app() -> Router {
        router(Users::default(), Readiness::ready(), ROOMY)
    }

    /// A router where `/held` answers only after `release` is notified.
    fn held(
        started: &std::sync::Arc<tokio::sync::Notify>,
        release: &std::sync::Arc<tokio::sync::Notify>,
    ) -> Router {
        type Signals = (
            std::sync::Arc<tokio::sync::Notify>,
            std::sync::Arc<tokio::sync::Notify>,
        );
        Router::new()
            .route(
                "/held",
                axum::routing::get(async |State((started, release)): State<Signals>| {
                    started.notify_one();
                    release.notified().await;
                    "finished"
                }),
            )
            .route("/", axum::routing::get(async || "hello"))
            .with_state((started.clone(), release.clone()))
    }

    #[tokio::test]
    async fn a_request_over_the_limit_is_refused_at_once() {
        let (started, release) = Default::default();
        let limits = RequestLimits {
            in_progress: NonZeroUsize::MIN,
            ..ROOMY
        };
        let app = protect(held(&started, &release), Readiness::ready(), limits);
        let in_progress = tokio::spawn({
            let app = app.clone();
            async move { get(&app, "/held").await.status }
        });
        started.notified().await;

        // No wait for the slot, and the count is one for all routes.
        let shed = get(&app, "/").await;
        assert_eq!(shed.status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(shed.body, json!({ "error": "server is at capacity" }));

        release.notify_one();
        assert_eq!(in_progress.await.unwrap(), StatusCode::OK);
        // The slot is free again.
        assert_eq!(get(&app, "/").await.status, StatusCode::OK);
    }

    #[tokio::test]
    async fn a_request_that_times_out_gives_its_slot_back() {
        let limits = RequestLimits {
            timeout: Duration::from_millis(10),
            in_progress: NonZeroUsize::MIN,
        };
        let routes = Router::new()
            .route("/stuck", axum::routing::get(std::future::pending::<()>))
            .route("/", axum::routing::get(async || "hello"));
        let app = protect(routes, Readiness::ready(), limits);
        let timed_out = get(&app, "/stuck").await;
        assert_eq!(timed_out.body, json!({ "error": "request timed out" }));
        assert_eq!(get(&app, "/").await.status, StatusCode::OK);
    }

    #[tokio::test]
    async fn responses_close_http1_connections_once_readiness_is_withdrawn() {
        let readiness = Readiness::ready();
        let app = router(Users::default(), readiness.clone(), ROOMY);
        let before = get(&app, "/users").await;
        assert!(!before.headers.contains_key(header::CONNECTION));

        readiness.withdraw();
        let after = get(&app, "/users").await;
        assert_eq!(after.status, StatusCode::OK);
        assert_eq!(after.headers[header::CONNECTION], "close");
        // Errors close the connection too.
        let not_found = get(&app, "/nope").await;
        assert_eq!(not_found.headers[header::CONNECTION], "close");

        // HTTP/2 forbids the header, and ends a connection with GOAWAY.
        let over_http2 = Request::get("/users")
            .version(Version::HTTP_2)
            .body(Body::empty())
            .unwrap();
        let reply = send(&app, over_http2).await;
        assert_eq!(reply.status, StatusCode::OK);
        assert!(!reply.headers.contains_key(header::CONNECTION));
    }

    /// The usage that the probe router reports in these tests.
    const USAGE: ConnectionUsage = ConnectionUsage { open: 3, limit: 8 };

    #[tokio::test]
    async fn the_liveness_probe_answers() {
        let probes = probes(Readiness::ready(), || USAGE);
        let reply = get(&probes, "/livez").await;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.body, json!({ "status": "ok" }));
    }

    #[tokio::test]
    async fn the_readiness_probe_fails_after_readiness_is_withdrawn() {
        let readiness = Readiness::ready();
        let probes = probes(readiness.clone(), || USAGE);
        let before = get(&probes, "/readyz").await;
        assert_eq!(before.status, StatusCode::OK);
        assert_eq!(before.body, json!({ "status": "ready" }));

        readiness.withdraw();
        let after = get(&probes, "/readyz").await;
        assert_eq!(after.status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(after.body, json!({ "status": "shutting down" }));

        // Not ready is not dead.
        assert_eq!(get(&probes, "/livez").await.status, StatusCode::OK);
    }

    #[tokio::test]
    async fn the_metrics_report_the_usage_of_the_moment() {
        let open = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(3));
        let probes = probes(Readiness::ready(), {
            let open = open.clone();
            move || ConnectionUsage {
                open: open.load(std::sync::atomic::Ordering::Relaxed),
                limit: 8,
            }
        });
        let scrape = async || {
            let request = Request::get("/metrics").body(Body::empty()).unwrap();
            let response = probes.clone().oneshot(request).await.unwrap();
            let content_type = response.headers()[header::CONTENT_TYPE].clone();
            let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            (content_type, String::from_utf8(bytes.to_vec()).unwrap())
        };

        let (content_type, text) = scrape().await;
        assert!(content_type.to_str().unwrap().starts_with("text/plain"));
        assert!(text.contains("\naxum_1_connections_open 3\n"), "{text}");
        assert!(text.ends_with("\naxum_1_connections_limit 8\n"), "{text}");

        open.store(8, std::sync::atomic::Ordering::Relaxed);
        let (_, text) = scrape().await;
        assert!(text.contains("\naxum_1_connections_open 8\n"), "{text}");
    }

    #[tokio::test]
    async fn the_api_router_has_no_probe_routes() {
        for path in ["/livez", "/readyz", "/metrics"] {
            let reply = get(&app(), path).await;
            assert_eq!(reply.status, StatusCode::NOT_FOUND, "{path}");
        }
    }

    #[tokio::test]
    async fn a_panic_in_a_handler_is_an_internal_error() {
        async fn panics() {
            panic!("deliberate panic in a test");
        }
        let app = protect(
            Router::new().route("/", axum::routing::get(panics)),
            Readiness::ready(),
            ROOMY,
        );
        let reply = get(&app, "/").await;
        assert_eq!(reply.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(reply.body, json!({ "error": "internal server error" }));

        // The router still answers.
        assert_eq!(
            get(&app, "/").await.status,
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    #[tokio::test]
    async fn a_handler_that_is_too_slow_is_unavailable() {
        let limits = RequestLimits {
            timeout: Duration::from_millis(10),
            ..ROOMY
        };
        let app = protect(
            Router::new().route("/", axum::routing::get(std::future::pending::<()>)),
            Readiness::ready(),
            limits,
        );
        let reply = get(&app, "/").await;
        assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(reply.body, json!({ "error": "request timed out" }));
    }

    #[tokio::test]
    async fn a_new_registry_lists_no_users() {
        let reply = get(&app(), "/users").await;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.body, json!([]));
    }

    #[tokio::test]
    async fn create_returns_the_user_and_its_location() {
        let app = app();
        let created = post_json(&app, "/users", r#"{"name":"Ada"}"#).await;
        assert_eq!(created.status, StatusCode::CREATED);
        assert_eq!(created.body["name"], "Ada");

        let location = created.headers[header::LOCATION].to_str().unwrap();
        assert_eq!(
            location,
            format!("/users/{}", created.body["id"].as_str().unwrap())
        );

        let fetched = get(&app, location).await;
        assert_eq!(fetched.status, StatusCode::OK);
        assert_eq!(fetched.body, created.body);
    }

    #[tokio::test]
    async fn list_returns_the_users_oldest_first() {
        let app = app();
        for name in ["Ada", "Grace", "Edsger"] {
            post_json(&app, "/users", &json!({ "name": name }).to_string()).await;
        }
        let reply = get(&app, "/users").await;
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
        let reply = get(&app(), "/users/0198c0de-0000-7000-8000-000000000000").await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND);
        assert_eq!(reply.body, json!({ "error": "user not found" }));
    }

    #[tokio::test]
    async fn a_malformed_id_is_a_bad_request() {
        let reply = get(&app(), "/users/not-a-uuid").await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
        assert!(reply.body["error"].is_string());
    }

    #[tokio::test]
    async fn an_invalid_name_is_unprocessable() {
        let reply = post_json(&app(), "/users", r#"{"name":"  "}"#).await;
        assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
        let message = reply.body["error"].as_str().unwrap();
        assert!(message.contains("user name must not be blank"), "{message}");
    }

    #[tokio::test]
    async fn an_unknown_field_is_unprocessable() {
        let reply = post_json(&app(), "/users", r#"{"name":"Ada","admin":true}"#).await;
        assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(reply.body["error"].is_string());
    }

    #[tokio::test]
    async fn malformed_json_is_a_bad_request() {
        let reply = post_json(&app(), "/users", "{").await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
        assert!(reply.body["error"].is_string());
    }

    #[tokio::test]
    async fn a_body_without_a_json_content_type_is_unsupported() {
        let request = Request::post("/users")
            .body(Body::from(r#"{"name":"Ada"}"#))
            .unwrap();
        let reply = send(&app(), request).await;
        assert_eq!(reply.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert!(reply.body["error"].is_string());
    }

    #[tokio::test]
    async fn an_unknown_route_is_not_found_as_json() {
        let reply = get(&app(), "/nope").await;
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
