//! The stand-in for `axum::serve`.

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

/// Serves `app` on the API listener and the probes on the probe listener, like `axum::serve`.
///
/// The result does nothing until it is given a shutdown signal and awaited. A server that
/// cannot shut down gracefully does not compile.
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

/// A server that waits for its shutdown signal. See [`serve`].
#[derive(Debug)]
#[must_use = "does nothing until `with_graceful_shutdown` is called and its result is awaited"]
pub struct Serve {
    listeners: Listeners,
    app: Router,
}

impl Serve {
    /// Serves requests until `signal` resolves, then shuts down in four steps:
    ///
    /// 1. The readiness probe indicates failure for a duration of [`Limits::shutdown_delay`].
    ///
    ///    - The API still accepts and answers, which allows the load balancer to stop routing before a client is refused.
    ///    - Each HTTP/1 response has `Connection: close`
    ///      - This allows the balancer to give up its connections one by one and not in the middle of a request.
    /// 2. The API socket closes.
    ///
    ///    Requests in progress finish, and idle connections close.
    /// 3. Every API connection is closed, or [`Limits::shutdown_timeout`] is over.
    ///
    ///    This cannot kill the tasks, they'll keep running until the runtime is dropped.
    /// 4. The probe socket closes, and the server waits up to one second for
    ///    existing probe connections to finish.
    ///
    ///    The probes answer up until here, so the orchestrator (e.g. load balancer /
    ///    reverse proxy) knows there is a live server that is not ready during the
    ///    drain.
    ///
    /// An error on one connection or on an accept is logged and does not stop the server.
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

/// A server that is ready to run. Await it. See [`Serve::with_graceful_shutdown`].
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
