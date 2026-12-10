//! Whether the server wants new traffic.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// A handle to withdraw readiness
///
/// This is the only handle that can withdraw readiness. Withdrawing consumes it, so there is no way back [^252f10c]: a server that started to shut down does not
/// take traffic again.
///
/// [^252f10c]:
///     This is just the type system reflecting reality, if a pod goes unhealthy, the
///     orchestrator could reboot immediately and there's not much we could do about it
///     on this side. So don't change this in the hope we can change the fundamentals
///     Signal Processing.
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

/// A read-only view of the switch.
///
/// A clone is a view the same switch, it's `Arc`.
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
