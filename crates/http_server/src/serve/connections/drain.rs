//! Ends the connections of a listener at shutdown, within a time limit.

use std::time::Duration;

use hyper_util::server::graceful::{GracefulConnection, GracefulShutdown};
use tokio::time::sleep;

/// Tracks the open connections of one listener so that shutdown can close
/// them and wait for them.
///
/// When the drain starts, each connection finishes its request in progress and
/// closes. A connection that doesn't have any requests in progress will close
/// immediately.
pub(super) struct Drain {
    graceful: GracefulShutdown,
}

impl Drain {
    pub(super) fn new() -> Self {
        Self {
            graceful: GracefulShutdown::new(),
        }
    }

    /// Takes the connection, so that only the tracked future can be run.
    ///
    /// The drain considers the connection as open until the result is dropped.
    pub(super) fn track<C: GracefulConnection>(
        &self,
        connection: C,
    ) -> impl Future<Output = C::Output> + use<C> {
        self.graceful.watch(connection)
    }

    /// Tells tracked connections to end, and returns when all of them are closed or
    /// `limit` is over, whichever comes first.
    ///
    /// Connections still open when the limit ends keep running, the drain does not own the
    /// connection tasks.
    pub(super) async fn finish_within(self, limit: Duration) {
        tokio::select! {
            () = self.graceful.shutdown() => tracing::info!("all connections closed"),
            () = sleep(limit) => {
                tracing::warn!("shutdown timed out with connections open");
            }
        }
    }
}
