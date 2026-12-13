//! Limit and count a listener's open connections.
//!
//! Each open connection occupies a place. Connections over the cap wait in the
//! socket queue until a place is free.

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Define shared capacity for a listener's open connections.
///
/// Clones refer to the same places, so a caller can retain one to report capacity.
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

    /// Return the number of occupied places.
    ///
    /// > [!NOTE]
    /// > The accept loop reserves a [`Vacancy`] before a connection arrives.
    /// > Subtracting free permits from `limit` can therefore overcount by one.
    pub(in crate::serve) fn open(&self) -> usize {
        self.open.load(Ordering::Relaxed)
    }

    /// Reserve a place for the next connection.
    ///
    /// The semaphore is never closed, so this returns `None` only in theory.
    pub(super) async fn next_vacancy(&self) -> Option<Vacancy> {
        let permit = self.free.clone().acquire_owned().await.ok()?;
        Some(Vacancy {
            permit,
            open: self.open.clone(),
        })
    }
}

/// Define a free place reserved for the next connection.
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

/// Define the place occupied by one open connection.
///
/// Dropping the place frees it, including when the connection task panics.
pub(super) struct Place {
    _permit: OwnedSemaphorePermit,
    open: Arc<AtomicUsize>,
}

impl Drop for Place {
    fn drop(&mut self) {
        self.open.fetch_sub(1, Ordering::Relaxed);
    }
}
