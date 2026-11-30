//! Ends the connections of a listener at shutdown, within a time limit.

use std::time::Duration;

use hyper_util::server::graceful::{GracefulConnection, GracefulShutdown};
use tokio::time::sleep;

/// The graceful end of the connections of one listener.
///
/// When the drain starts, each connection finishes its request in progress
/// and closes. A connection with no request in progress closes at once.
pub(super) struct Drain {
    graceful: GracefulShutdown,
}

impl Drain {
    pub(super) fn new() -> Self {
        Self {
            graceful: GracefulShutdown::new(),
        }
    }

    /// Adds one connection that hyper serves. The result runs the
    /// connection, and the drain waits for it until the result is dropped.
    pub(super) fn track<C: GracefulConnection>(
        &self,
        connection: C,
    ) -> impl Future<Output = C::Output> + use<C> {
        self.graceful.watch(connection)
    }

    /// Tells every tracked connection to end, and returns when all of them
    /// are closed or `limit` is over, whichever comes first.
    pub(super) async fn finish_within(self, limit: Duration) {
        tokio::select! {
            () = self.graceful.shutdown() => tracing::info!("all connections closed"),
            () = sleep(limit) => {
                tracing::warn!("shutdown timed out with connections open");
            }
        }
    }
}
