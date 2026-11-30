//! Fails at bind, and not under load, when the process cannot hold its connections open.

use std::num::NonZeroUsize;

use super::BindError;

/// Fails if the process cannot hold `max_connections` API connections open, plus the connections
/// of the probe listener.
#[cfg(unix)]
pub(super) fn ensure_descriptors_for(max_connections: NonZeroUsize) -> Result<(), BindError> {
    use rustix::process::{Resource, getrlimit};

    use crate::limits::PROBE_LIMITS;

    /// A buffer for e.g. the standard streams, the listening sockets and those of the `async`
    /// runtime.
    ///
    /// If a process also opens files or outbound connections it will need more, this is just a
    /// reasonable estimate not a concrete number.
    const RESERVED_DESCRIPTORS: u64 = 16;

    // The soft limit, same as `ulimit -Sn` in the shell that launched this. `None` is no limit.
    let Some(available) = getrlimit(Resource::Nofile).current else {
        return Ok(());
    };
    let max_connections = max_connections.get();
    let probe_connections = u64::try_from(PROBE_LIMITS.max_connections.get()).unwrap_or(u64::MAX);
    let needed = u64::try_from(max_connections)
        .unwrap_or(u64::MAX)
        .saturating_add(probe_connections)
        .saturating_add(RESERVED_DESCRIPTORS);

    if needed > available {
        return Err(BindError::DescriptorLimit {
            max_connections,
            needed,
            available,
        });
    }
    Ok(())
}

/// Other systems have no limit that this can read.
#[cfg(not(unix))]
pub(super) fn ensure_descriptors_for(_max_connections: NonZeroUsize) -> Result<(), BindError> {
    Ok(())
}
