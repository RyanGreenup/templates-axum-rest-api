//! The routes that a load balancer, an orchestrator and a metrics scraper
//! call. They are a router of their own, for a listener of their own.
//!
//! - `GET /livez` says that the process answers. A failure means: restart it.
//! - `GET /readyz` says that the process wants traffic. A failure means: stop
//!   routing to it, and leave it alone.
//! - `GET /metrics` says how full the API listener is, in the text format
//!   that Prometheus reads.
//!
//! Liveness and readiness are separate so that a server that drains before
//! shutdown is taken out of rotation and not restarted.
//!
//! These routes must not share a listener with the API. A probe that waits
//! behind the connection cap of the API fails when the server is busy, and
//! the orchestrator then restarts a healthy process at the worst moment.

use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use serde::Serialize;

use super::connections::Places;
use super::readiness::Readiness;

#[derive(Clone)]
struct Observed {
    readiness: Readiness,
    api_places: Places,
}

#[derive(Debug, Serialize)]
struct Health {
    status: &'static str,
}

pub(super) fn router(readiness: Readiness, api_places: Places) -> Router {
    Router::new()
        .route("/livez", get(live))
        .route("/readyz", get(ready))
        .route("/metrics", get(metrics))
        .with_state(Observed {
            readiness,
            api_places,
        })
}

async fn live() -> Json<Health> {
    Json(Health { status: "ok" })
}

async fn ready(State(observed): State<Observed>) -> (StatusCode, Json<Health>) {
    if observed.readiness.is_ready() {
        (StatusCode::OK, Json(Health { status: "ready" }))
    } else {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(Health {
                status: "shutting down",
            }),
        )
    }
}

/// Two gauges need no metrics library. When `open` stays at `limit` the cap
/// is the bottleneck. When requests are slow and `open` is far below `limit`,
/// the handlers are.
async fn metrics(State(observed): State<Observed>) -> impl IntoResponse {
    let open = observed.api_places.open();
    let limit = observed.api_places.limit();
    let body = format!(
        "# HELP http_server_connections_open Connections open on the API listener.\n\
         # TYPE http_server_connections_open gauge\n\
         http_server_connections_open {open}\n\
         # HELP http_server_connections_limit Most connections the API listener opens at once.\n\
         # TYPE http_server_connections_limit gauge\n\
         http_server_connections_limit {limit}\n"
    );
    (
        [(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        body,
    )
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;

    use axum::body::{Body, to_bytes};
    use axum::http::{HeaderMap, Request};
    use serde_json::{Value, json};
    use tower::ServiceExt;

    use super::super::readiness::ReadinessSwitch;
    use super::*;

    async fn get_path(probes: &Router, path: &str) -> (StatusCode, HeaderMap, String) {
        let request = Request::get(path).body(Body::empty()).unwrap();
        let response = probes.clone().oneshot(request).await.unwrap();
        let (parts, body) = response.into_parts();
        let bytes = to_bytes(body, usize::MAX).await.unwrap();
        let text = String::from_utf8(bytes.to_vec()).unwrap();
        (parts.status, parts.headers, text)
    }

    async fn get_json(probes: &Router, path: &str) -> (StatusCode, Value) {
        let (status, _, text) = get_path(probes, path).await;
        (status, serde_json::from_str(&text).unwrap())
    }

    fn eight_places() -> Places {
        Places::new(NonZeroUsize::new(8).unwrap())
    }

    #[tokio::test]
    async fn the_liveness_probe_answers() {
        let probes = router(ReadinessSwitch::ready().readiness(), eight_places());
        let (status, body) = get_json(&probes, "/livez").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!({ "status": "ok" }));
    }

    #[tokio::test]
    async fn the_readiness_probe_fails_after_readiness_is_withdrawn() {
        let switch = ReadinessSwitch::ready();
        let probes = router(switch.readiness(), eight_places());
        let (status, body) = get_json(&probes, "/readyz").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!({ "status": "ready" }));

        switch.withdraw();
        let (status, body) = get_json(&probes, "/readyz").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body, json!({ "status": "shutting down" }));

        // Not ready is not dead.
        let (status, _) = get_json(&probes, "/livez").await;
        assert_eq!(status, StatusCode::OK);
    }

    /// That the count follows the connections is a test of `serve`.
    #[tokio::test]
    async fn the_metrics_report_the_places_of_the_api() {
        let probes = router(ReadinessSwitch::ready().readiness(), eight_places());
        let (_, headers, text) = get_path(&probes, "/metrics").await;
        let content_type = headers[header::CONTENT_TYPE].to_str().unwrap();
        assert!(content_type.starts_with("text/plain"), "{content_type}");
        assert!(
            text.contains("\nhttp_server_connections_open 0\n"),
            "{text}"
        );
        assert!(
            text.ends_with("\nhttp_server_connections_limit 8\n"),
            "{text}"
        );
    }
}
