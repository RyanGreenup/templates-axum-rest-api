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

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use serde::Serialize;

/// Whether the server wants new traffic. A clone is a handle to the same flag.
#[derive(Clone, Debug)]
pub(crate) struct Readiness(Arc<AtomicBool>);

impl Readiness {
    /// Returns a flag that says ready.
    pub(crate) fn ready() -> Self {
        Self(Arc::new(AtomicBool::new(true)))
    }

    /// Makes `/readyz` fail from now on. There is no way back: a server that
    /// started to shut down does not take traffic again.
    pub(crate) fn withdraw(&self) {
        self.0.store(false, Ordering::Relaxed);
    }

    pub(super) fn is_ready(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// How full the API listener is at one moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ConnectionUsage {
    /// Connections that are open now.
    pub(crate) open: usize,
    /// The most connections that can be open at once.
    pub(crate) limit: usize,
}

/// What the routes read. The listener is in a higher layer, so its usage
/// comes in as a function and not as a type of that layer.
#[derive(Clone)]
struct Probes {
    readiness: Readiness,
    usage: Arc<dyn Fn() -> ConnectionUsage + Send + Sync>,
}

/// The JSON body of a probe response.
#[derive(Debug, Serialize)]
struct Health {
    status: &'static str,
}

/// Builds the router of the probe listener. `usage` is called for each
/// request to `/metrics`.
pub(crate) fn probes(
    readiness: Readiness,
    usage: impl Fn() -> ConnectionUsage + Send + Sync + 'static,
) -> Router {
    Router::new()
        .route("/livez", get(live))
        .route("/readyz", get(ready))
        .route("/metrics", get(metrics))
        .with_state(Probes {
            readiness,
            usage: Arc::new(usage),
        })
}

async fn live() -> Json<Health> {
    Json(Health { status: "ok" })
}

async fn ready(State(probes): State<Probes>) -> (StatusCode, Json<Health>) {
    if probes.readiness.is_ready() {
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
async fn metrics(State(probes): State<Probes>) -> impl IntoResponse {
    let ConnectionUsage { open, limit } = (probes.usage)();
    let body = format!(
        "# HELP axum_1_connections_open Connections open on the API listener.\n\
         # TYPE axum_1_connections_open gauge\n\
         axum_1_connections_open {open}\n\
         # HELP axum_1_connections_limit Most connections the API listener opens at once.\n\
         # TYPE axum_1_connections_limit gauge\n\
         axum_1_connections_limit {limit}\n"
    );
    (
        [(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        body,
    )
}
