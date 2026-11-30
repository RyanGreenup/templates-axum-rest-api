//! The cap on the connections of a listener, and the count of those open.

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// The connection places of one listener, and a count of those in use.
///
/// A clone is a handle to the same places. The caller keeps one to report how
/// close the listener is to its cap: a server at the cap is full, and a
/// server below it that answers late is slow, and the two need other fixes.
#[derive(Clone, Debug)]
pub(in crate::serve) struct Places {
    limit: usize,
    free: Arc<Semaphore>,
    open: Arc<AtomicUsize>,
}

impl Places {
    pub(in crate::serve) fn new(max_connections: NonZeroUsize) -> Self {
        let limit = max_connections.get().min(Semaphore::MAX_PERMITS);
        Self {
            limit,
            free: Arc::new(Semaphore::new(limit)),
            open: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub(in crate::serve) fn limit(&self) -> usize {
        self.limit
    }

    /// This is not `limit` less the free permits. The accept loop holds a
    /// vacancy before it has a connection, so that number is one too high
    /// whenever the listener is not full.
    pub(in crate::serve) fn open(&self) -> usize {
        self.open.load(Ordering::Relaxed)
    }

    /// The semaphore is never closed, so this returns `None` only in theory.
    pub(super) async fn next_vacancy(&self) -> Option<Vacancy> {
        let permit = self.free.clone().acquire_owned().await.ok()?;
        Some(Vacancy {
            permit,
            open: self.open.clone(),
        })
    }
}

/// A free place that is reserved for the next connection.
pub(super) struct Vacancy {
    permit: OwnedSemaphorePermit,
    open: Arc<AtomicUsize>,
}

impl Vacancy {
    pub(super) fn occupy(self) -> Place {
        self.open.fetch_add(1, Ordering::Relaxed);
        Place {
            _permit: self.permit,
            open: self.open,
        }
    }
}

/// The place of one open connection. Dropping it frees the place, also when
/// the task of the connection panics.
pub(super) struct Place {
    _permit: OwnedSemaphorePermit,
    open: Arc<AtomicUsize>,
}

impl Drop for Place {
    fn drop(&mut self) {
        self.open.fetch_sub(1, Ordering::Relaxed);
    }
}
