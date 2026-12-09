//! A stand-in for `axum::serve` that keeps the server inside its resources.
//!
//! [`Listeners::bind`] takes the place of `TcpListener::bind`, and [`serve`] takes the place of
//! `axum::serve`. The application stays a plain `Router`. Serving it here adds, with no code in
//! the application:
//!
//! - a cap on the open connections and on the requests in progress, and a timeout on each
//!   request, all set by [`Limits`],
//! - a JSON `500` for a handler that panics, and one log line per request,
//! - `/livez`, `/readyz` and `/metrics` on a second listener with a port and queue of its own, so
//!   that an overloaded API does not prevent the probes from communicating its status,
//! - a shutdown that fails the readiness probe first and then drains, see
//!   [`Serve::with_graceful_shutdown`].
//!
//! [`check_ready`] is the client side of `/readyz`, for a health check in a container image that
//! holds only the server binary.
//!
//! > [!NOTE]
//! > Do not route clients to the probe port.
//!
//! This is built from stock hyper, hyper-util and tokio parts. It does not implement TLS: it
//! expects a load balancer (e.g. ALB) or reverse proxy (e.g. Caddy) in front, which is where one
//! should implement TLS, limits per client and some defence against slow clients.
//!
//! Each connection is HTTP/1. HTTP/2 is not supported, and neither are protocol upgrades such as
//! WebSocket.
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
