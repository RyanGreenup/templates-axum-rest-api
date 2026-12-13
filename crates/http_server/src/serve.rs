//! Serve an Axum router with probes and graceful shutdown.

mod connections;
mod probes;
mod readiness;
mod request_policy;
mod shutdown;

use std::fmt;
use std::future::IntoFuture;
use std::pin::Pin;

use axum::Router;

use self::shutdown::serve_until_shut_down;
use crate::listeners::Listeners;

/// Serve `app` on the API listener and probes on the probe listener.
///
/// The server does nothing until it has a shutdown signal and is awaited.
///
/// # Examples
///
/// ```no_run
/// # async fn example() -> Result<(), http_server::BindError> {
/// use axum::{Router, routing::get};
/// use http_server::{Limits, Listeners, SocketAddrs, serve, shutdown_signal};
///
/// let app = Router::new().route("/", get(async || "Hello, World!"));
///
/// let addrs = SocketAddrs {
///     api: ([127, 0, 0, 1], 3000).into(),
///     probes: ([127, 0, 0, 1], 3001).into(),
/// };
/// let listeners = Listeners::bind(addrs, Limits::default()).await?;
/// serve(listeners, app)
///     .with_graceful_shutdown(shutdown_signal())
///     .await;
/// # Ok(())
/// # }
/// ```
///
/// Without a shutdown signal there is nothing to await:
///
/// ```compile_fail
/// # async fn example(listeners: http_server::Listeners, app: axum::Router) {
/// http_server::serve(listeners, app).await;
/// # }
/// ```
pub fn serve(listeners: Listeners, app: Router) -> Serve {
    Serve { listeners, app }
}

/// Define a server that requires a shutdown signal. See [`serve`].
#[derive(Debug)]
#[must_use = "does nothing until `with_graceful_shutdown` is called and its result is awaited"]
pub struct Serve {
    listeners: Listeners,
    app: Router,
}

impl Serve {
    /// Serve requests until `signal` resolves, then shut down
    ///
    /// Shut down involves the following four steps:
    ///
    /// 1. Fail readiness for [`Limits::shutdown_delay`] while accepting and answering API
    ///    requests. HTTP/1 responses carry `Connection: close`, so the load balancer can retire
    ///    connections gradually.
    /// 2. Close the API socket. Requests in progress finish and idle connections close.
    /// 3. Wait for API connections to close or [`Limits::shutdown_timeout`] to expire. After the
    ///    timeout, the remaining tasks run until their connections close or the runtime drops.
    /// 4. Close the probe socket and wait up to one second for probe connections to finish.
    ///    The probes stay up during the API drain, to report the server as live but not ready.
    ///
    /// Connection and accept errors are logged and do not stop the server.
    ///
    /// [`Limits::shutdown_delay`]: crate::Limits::shutdown_delay
    /// [`Limits::shutdown_timeout`]: crate::Limits::shutdown_timeout
    pub fn with_graceful_shutdown<F>(self, signal: F) -> WithGracefulShutdown<F>
    where
        F: Future<Output = ()> + Send + 'static,
    {
        WithGracefulShutdown {
            listeners: self.listeners,
            app: self.app,
            signal,
        }
    }
}

/// Define a server ready to run when awaited. See [`Serve::with_graceful_shutdown`].
#[must_use = "futures do nothing unless awaited"]
pub struct WithGracefulShutdown<F> {
    listeners: Listeners,
    app: Router,
    signal: F,
}

impl<F> fmt::Debug for WithGracefulShutdown<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WithGracefulShutdown")
            .field("listeners", &self.listeners)
            .field("app", &self.app)
            .finish_non_exhaustive()
    }
}

impl<F> IntoFuture for WithGracefulShutdown<F>
where
    F: Future<Output = ()> + Send + 'static,
{
    type Output = ();
    type IntoFuture = Pin<Box<dyn Future<Output = ()> + Send>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(serve_until_shut_down(self.listeners, self.app, self.signal))
    }
}
