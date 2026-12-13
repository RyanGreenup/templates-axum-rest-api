//! Check file descriptor limits at bind time to avoid failures under load.

use std::num::NonZeroUsize;

use super::BindError;

/// Check that the process can hold API and probe connections.
///
/// Determines whether the `ulimit` is sufficient for the `max_connections` the
/// server is configured to support.
///
/// Inspect the OS soft and hard limits with:
///
/// ```sh
/// # Soft
/// ulimit -S -n
///
/// # Hard
/// ulimit -H -n
/// ```
///
/// Calling this function will check there are sufficient descriptors and if not
/// attempt to double the required connections atleast up to [`MIN_RAISE`] but below
/// the hard limit (`ulimit -H`), failing that it will return an error.
///
/// If the hard limit is too low, returns an error without raising the soft limit.
///
/// If the operating system refuses, return an error.
#[cfg(unix)]
pub(super) fn ensure_descriptors_for(max_connections: NonZeroUsize) -> Result<(), BindError> {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

    use crate::limits::PROBE_LIMITS;

    /// Descriptors for the standard streams, the listening sockets and the async runtime.
    ///
    /// Applications that open files or outbound connections can need more.
    const RESERVED_DESCRIPTORS: u64 = 16;

    let max_connections = max_connections.get();
    let probe_connections = u64::try_from(PROBE_LIMITS.max_connections.get()).unwrap_or(u64::MAX);
    let needed = u64::try_from(max_connections)
        .unwrap_or(u64::MAX)
        .saturating_add(probe_connections)
        .saturating_add(RESERVED_DESCRIPTORS);

    // `current` is the soft limit (`ulimit -Sn`); `maximum` is the hard limit (`ulimit -Hn`).
    // `None` means no limit.
    let limit = getrlimit(Resource::Nofile);
    let (from, to) = match plan(needed, limit.current, limit.maximum) {
        Plan::Enough => return Ok(()),
        Plan::TooLow { available } => {
            return Err(BindError::DescriptorLimit {
                max_connections,
                needed,
                available,
            });
        }
        Plan::Raise { from, to } => (from, to),
    };
    let mut refused = None;
    for soft in attempts(to, needed) {
        let raised = Rlimit {
            current: Some(soft),
            maximum: limit.maximum,
        };
        match setrlimit(Resource::Nofile, raised) {
            Ok(()) => {
                tracing::info!(
                    from,
                    to = soft,
                    needed,
                    "raised the soft limit on open files to hold the connection limit"
                );
                return Ok(());
            }
            Err(error) => refused = Some(error),
        }
    }
    Err(BindError::DescriptorRaiseRefused {
        max_connections,
        needed,
        soft: from,
        source: refused.map_or_else(|| std::io::Error::other("no raise was tried"), Into::into),
    })
}

/// The smallest soft limit that a raise aims for, a common soft limit on servers.
#[cfg(unix)]
const MIN_RAISE: u64 = 65_536;

/// What the soft limit on open files needs, for a process that needs `needed` descriptors.
#[cfg(unix)]
#[derive(Debug, PartialEq, Eq)]
enum Plan {
    /// The soft limit already holds the connections.
    Enough,
    /// Raise the soft limit from `from`, to `to` if the system allows it.
    Raise { from: u64, to: u64 },
    /// The process can open only `available` descriptors, and nothing can raise that.
    TooLow { available: u64 },
}

/// Decide what the soft limit needs. `None` means no limit.
#[cfg(unix)]
fn plan(needed: u64, soft: Option<u64>, hard: Option<u64>) -> Plan {
    match (soft, hard) {
        (None, _) => Plan::Enough,
        (Some(soft), _) if needed <= soft => Plan::Enough,
        (_, Some(hard)) if needed > hard => Plan::TooLow { available: hard },
        // `needed` saturated, and a request for it would be a request for no limit.
        (Some(from), _) if needed == u64::MAX => Plan::TooLow { available: from },
        (Some(from), hard) => {
            let wanted = needed.saturating_mul(2).max(MIN_RAISE);
            Plan::Raise {
                from,
                to: hard.map_or(wanted, |hard| wanted.min(hard)),
            }
        }
    }
}

/// The soft limits to try, from `to` down to `needed`, halving each time.
#[cfg(unix)]
fn attempts(to: u64, needed: u64) -> Vec<u64> {
    let mut soft_limits = vec![];
    let mut next = to;
    while next > needed {
        soft_limits.push(next);
        next /= 2;
    }
    soft_limits.push(needed);
    soft_limits
}

/// Skip the descriptor limit check on non-Unix systems.
#[cfg(not(unix))]
pub(super) fn ensure_descriptors_for(_max_connections: NonZeroUsize) -> Result<(), BindError> {
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn raise(from: u64, to: u64) -> Plan {
        Plan::Raise { from, to }
    }

    #[test]
    fn a_soft_limit_that_holds_the_connections_is_enough() {
        assert_eq!(plan(1048, Some(1048), Some(4096)), Plan::Enough);
        assert_eq!(plan(1048, None, None), Plan::Enough);
    }

    #[test]
    fn a_raise_leaves_room_above_the_need() {
        assert_eq!(
            plan(1048, Some(1024), Some(524_288)),
            raise(1024, MIN_RAISE)
        );
        assert_eq!(plan(40_000, Some(1024), Some(524_288)), raise(1024, 80_000));
    }

    #[test]
    fn a_raise_aims_for_the_same_room_under_an_unlimited_hard_limit() {
        // The defaults of macOS. The raise must ask for a number and not for no limit.
        assert_eq!(plan(1048, Some(256), None), raise(256, MIN_RAISE));
    }

    #[test]
    fn a_raise_stays_far_below_a_huge_hard_limit() {
        // `LimitNOFILE=infinity` in a container, which child processes would inherit.
        assert_eq!(
            plan(1048, Some(1024), Some(1 << 30)),
            raise(1024, MIN_RAISE)
        );
    }

    #[test]
    fn a_raise_stops_at_the_hard_limit() {
        assert_eq!(plan(1048, Some(1024), Some(4096)), raise(1024, 4096));
    }

    #[test]
    fn a_low_hard_limit_is_too_low() {
        assert_eq!(
            plan(1048, Some(256), Some(1024)),
            Plan::TooLow { available: 1024 }
        );
    }

    #[test]
    fn a_need_too_large_to_count_is_too_low_and_not_a_request_for_no_limit() {
        assert_eq!(
            plan(u64::MAX, Some(256), None),
            Plan::TooLow { available: 256 }
        );
    }

    #[test]
    fn a_refused_raise_halves_down_to_the_need() {
        // macOS caps the soft limit at 10240, so the fourth try succeeds there.
        assert_eq!(
            attempts(MIN_RAISE, 1048),
            [65_536, 32_768, 16_384, 8192, 4096, 2048, 1048]
        );
    }

    #[test]
    fn a_raise_to_the_need_is_tried_once() {
        assert_eq!(attempts(1048, 1048), [1048]);
    }
}
