//! Drain a listener's connections at shutdown within a time limit.

use std::time::Duration;

use hyper_util::server::graceful::{GracefulConnection, GracefulShutdown};
use tokio::time::sleep;

/// Track a listener's connections for graceful shutdown.
///
/// During draining, each connection finishes its request in progress and closes.
/// Idle connections close immediately.
pub(super) struct Drain {
    graceful: GracefulShutdown,
}

impl Drain {
    pub(super) fn new() -> Self {
        Self {
            graceful: GracefulShutdown::new(),
        }
    }

    /// Track a connection for draining.
    ///
    /// The returned future owns the connection. The drain counts it as open until
    /// the future is dropped.
    pub(super) fn track<C: GracefulConnection>(
        &self,
        connection: C,
    ) -> impl Future<Output = C::Output> + use<C> {
        self.graceful.watch(connection)
    }

    /// Signal tracked connections to close and wait up to `limit`.
    ///
    /// If the limit expires, open connections keep running because the drain does not
    /// own their tasks.
    pub(super) async fn finish_within(self, limit: Duration) {
        tokio::select! {
            () = self.graceful.shutdown() => tracing::info!("all connections closed"),
            () = sleep(limit) => {
                tracing::warn!("shutdown timed out with connections open");
            }
        }
    }
}
