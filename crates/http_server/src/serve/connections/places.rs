//! The cap on the connections of a listener,
//!
//! These are the places in line that are available for a connection to wait in line.

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// The slots in line for connections of a listener
///
/// A clone of this is a handle to the same places. The caller keeps a copy so it
/// can report how close it is to capacity.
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

    /// The number of connections that are open right now.
    ///
    /// This counts occupied places only.
    ///
    ///
    /// > [!NOTE]
    /// > This value shouldn't otherwise be derived from the free permits as the accept
    /// > loop takes a permit for its [`Vacancy`] before a connection arrives, so
    /// > `limit` subtract free permits could be over by one while the loop holds a spot
    /// > and exact while it's waiting.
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

/// The place of one open connection.
///
///
/// Dropping it frees the place, the place is also freed when the task of the connection panics.
pub(super) struct Place {
    _permit: OwnedSemaphorePermit,
    open: Arc<AtomicUsize>,
}

impl Drop for Place {
    fn drop(&mut self) {
        self.open.fetch_sub(1, Ordering::Relaxed);
    }
}
