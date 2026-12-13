//! Serve an Axum router with resource limits, probes, and graceful shutdown.
//!
//! ## Usage
//!
//! Replace the corresponding Axum calls:
//!
//! | Here                | Axum                |
//! | ------------------- | ------------------- |
//! | [`Listeners::bind`] | `TcpListener::bind` |
//! | [`serve`]           | `axum::serve`       |
//!
//! Serving an ordinary `Router` adds:
//!
//! - Connection and concurrent request limits and a request timeout, configured by [`Limits`].
//! - A JSON `500` response for a handler panic and one log line per request.
//! - `/livez`, `/readyz` and `/metrics` on a separate listener with its own port and queue.
//! - Readiness failure followed by draining during shutdown; see [`Serve::with_graceful_shutdown`].
//!
//! The separate probe listener keeps probes available when the API is overloaded.
//! Restarting an overloaded server can trigger a feedback loop.
//! [`check_ready`] is a `/readyz` client for a container image that holds only the server
//! binary.
//!
//! > [!NOTE]
//! > Do not route clients to the probe port.
//!
//! TLS is not implemented. Use a load balancer (e.g. ALB) or reverse proxy (e.g. Caddy)
//! for TLS, per-client limits and protection against slow clients.
//! Only HTTP/1 is supported. HTTP/2 and protocol upgrades such as WebSocket are not supported.
//!
//! # Examples
//!
//! ```no_run
//! # async fn example() -> Result<(), http_server::BindError> {
//! use axum::{Router, routing::get};
//! use http_server::{Limits, Listeners, SocketAddrs, serve, shutdown_signal};
//!
//! let app = Router::new().route("/", get(async || "Hello, World!"));
//!
//! let addrs = SocketAddrs {
//!     api: ([127, 0, 0, 1], 3000).into(),
//!     probes: ([127, 0, 0, 1], 3001).into(),
//! };
//! let listeners = Listeners::bind(addrs, Limits::default()).await?;
//! println!("listening on {}", listeners.local_addrs().api);
//! serve(listeners, app)
//!     .with_graceful_shutdown(shutdown_signal())
//!     .await;
//! # Ok(())
//! # }
//! ```

mod limits;
mod listeners;
mod ready_check;
mod serve;
mod shutdown_signal;

pub use crate::limits::Limits;
pub use crate::listeners::{BindError, Listeners, SocketAddrs};
pub use crate::ready_check::{ReadyError, check_ready};
pub use crate::serve::{Serve, WithGracefulShutdown, serve};
pub use crate::shutdown_signal::shutdown_signal;
