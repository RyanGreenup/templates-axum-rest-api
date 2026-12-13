//! Track whether the server wants new traffic.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Define the handle that can withdraw readiness.
///
/// Withdrawing consumes the only switch, so the server cannot become ready
/// again after shutdown starts [^252f10c].
///
/// [^252f10c]:
///     Shutdown cannot be reversed. The load balancer stops routing to the
///     server, and the process exits after connections drain.
#[derive(Debug)]
pub(super) struct ReadinessSwitch(Readiness);

impl ReadinessSwitch {
    pub(super) fn ready() -> Self {
        Self(Readiness(Arc::new(AtomicBool::new(true))))
    }

    pub(super) fn readiness(&self) -> Readiness {
        self.0.clone()
    }

    pub(super) fn withdraw(self) {
        self.0.0.store(false, Ordering::Relaxed);
    }
}

/// Describe a read-only view of readiness.
///
/// Clones share the same switch.
#[derive(Clone, Debug)]
pub(super) struct Readiness(Arc<AtomicBool>);

impl Readiness {
    pub(super) fn is_ready(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_view_sees_the_withdrawal() {
        let switch = ReadinessSwitch::ready();
        let (first, second) = (switch.readiness(), switch.readiness());
        assert!(first.is_ready() && second.is_ready());

        switch.withdraw();
        assert!(!first.is_ready() && !second.is_ready());
    }

    #[test]
    fn dropping_the_switch_does_not_withdraw() {
        let readiness = ReadinessSwitch::ready().readiness();
        assert!(readiness.is_ready());
    }
}
