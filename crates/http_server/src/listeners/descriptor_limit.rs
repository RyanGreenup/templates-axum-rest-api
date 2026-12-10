//! Checks File descriptors so it fails fast
//!
//! Without this it would fail under load when the process cannot hold connections
//! due to insufficient file descriptors. This ensures it fails at bind time.

use std::num::NonZeroUsize;

use super::BindError;

/// Fails if the process cannot hold enough API connectsions open
///
/// This will fail if `max_connections` API connections plus the connections of the
/// probe listener don't fit within the file descriptor limit.
///
/// A process has a soft limit, which is in force, and a hard limit, up to which it may raise the
/// soft one.
///
/// ```sh
/// # Soft
/// ulimit -S -n
///
/// # Hard
/// ulimit -H -n
/// ```
///
///
/// A container runtime often starts a process with a soft limit of 1024 and a much
/// higher hard limit, nothing in a pod specification can change it, this raises the
/// soft limit all the way up and then fails if that's insufficient.
///
/// The soft limit is left as is when it is high enough. A raised limit is inherited
/// by a child process, and this server doesn't start any.
#[cfg(unix)]
pub(super) fn ensure_descriptors_for(max_connections: NonZeroUsize) -> Result<(), BindError> {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

    use crate::limits::PROBE_LIMITS;

    /// A buffer for additional descriptors
    ///
    /// A buffer for e.g. the standard streams, the listening sockets and the `async`
    /// runtime.
    ///
    /// If a process also opens files or outbound connections it will need more, this is
    /// just a reasonable estimate not a concrete number.
    const RESERVED_DESCRIPTORS: u64 = 16;

    let max_connections = max_connections.get();
    let probe_connections = u64::try_from(PROBE_LIMITS.max_connections.get()).unwrap_or(u64::MAX);
    let needed = u64::try_from(max_connections)
        .unwrap_or(u64::MAX)
        .saturating_add(probe_connections)
        .saturating_add(RESERVED_DESCRIPTORS);

    // `current` is the soft limit, literally the same as `ulimit -Sn` in the shell that launched
    // this, and `maximum` is the hard one, `ulimit -Hn`. `None` is no limit.
    let limit = getrlimit(Resource::Nofile);
    let Some(soft) = limit.current else {
        return Ok(());
    };
    if needed <= soft {
        return Ok(());
    }
    let too_low = |available| BindError::DescriptorLimit {
        max_connections,
        needed,
        available,
    };
    if let Some(hard) = limit.maximum
        && needed > hard
    {
        return Err(too_low(hard));
    }
    let raised = Rlimit {
        current: limit.maximum,
        maximum: limit.maximum,
    };
    // A process can always raise its soft limit up to its hard limit. If the operating system
    // refuses all the same, the soft limit is the one that holds.
    setrlimit(Resource::Nofile, raised).map_err(|_| too_low(soft))?;
    tracing::info!(
        from = soft,
        needed,
        "raised the soft limit on open files to the hard limit, to hold the connection limit"
    );
    Ok(())
}

/// Other systems have no limit that this can read.
#[cfg(not(unix))]
pub(super) fn ensure_descriptors_for(_max_connections: NonZeroUsize) -> Result<(), BindError> {
    Ok(())
}
