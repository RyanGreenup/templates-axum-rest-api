//! A tighter stand-in for `axum::serve` that ensures the server is well-behaved.
//!
//! This re-exposes a familiar API but ensures the server stays within it's resource bounds.
//!
//! ## Usage
//!
//! Change in spelling for the most part:
//!
//! | Here                | Axum                |
//! | ------------------- | ------------------- |
//! | [`Listeners::bind`] | `TcpListener::bind` |
//! | [`serve`]           | `axum::serve`       |
//!
//! The application is still an ordinary `Router`. Serving it here adds, with no code in the application:                                                                |
//!
//! - A cap on the amount of and timeout on each, all set by [`Limits`]:
//!   - Open connections
//!   - The requests in progress
//! - a JSON `500` for a handler that panics
//! - One log line per request,
//! - Probes
//!   - `/livez`, `/readyz` and `/metrics`
//!     - On a second listener with a port and queue of its own
//!       - This ensures an overloaded API does not prevent the probes from communicating its status,
//!         - Also restarting a server that's under high load is a great way to
//!         trigger a feedback loop
//! - A shutdown that fails the readiness probe first and then drains, see
//! [`Serve::with_graceful_shutdown`].
//!
//! [`check_ready`] is the client side of `/readyz`, for a health check in a
//! container image that only has the server binary.
//!
//! > [!NOTE]
//! > Do not route clients to the probe port.
//!
//! This is built from stock hyper, hyper-util and tokio parts.
//!
//! It does not implement TLS: it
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
