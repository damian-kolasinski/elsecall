//! Giving up on work that takes many steps: somebody called it off, or its time is
//! up. Every step looks, so the whole ends soon after either.
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// Shared by the steps of one piece of work and whoever may call it off.
#[derive(Clone, Debug, Default)]
pub struct Cancellation {
    called_off: Arc<AtomicBool>,
    /// `None` for work that may take as long as it needs.
    deadline: Option<Instant>,
}
impl Cancellation {
    /// Work that may take `limit` from now.
    pub fn within(limit: Duration) -> Self {
        Self {
            called_off: Arc::default(),
            deadline: Some(Instant::now() + limit),
        }
    }
    /// One step of this work, which may take `limit` from now and no longer than the
    /// work itself.
    pub fn step(&self, limit: Duration) -> Self {
        let limit = Instant::now() + limit;
        Self {
            called_off: self.called_off.clone(),
            deadline: Some(self.deadline.map_or(limit, |deadline| deadline.min(limit))),
        }
    }
    pub fn call_off(&self) {
        self.called_off.store(true, Ordering::Relaxed);
    }
    pub fn is_called_off(&self) -> bool {
        self.called_off.load(Ordering::Relaxed)
    }
    /// Whether to stop, for either reason.
    pub fn is_over(&self) -> bool {
        self.is_called_off() || self.left().is_some_and(|left| left.is_zero())
    }
    /// The time left before the deadline, if there is one.
    pub fn left(&self) -> Option<Duration> {
        self.deadline
            .map(|deadline| deadline.saturating_duration_since(Instant::now()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ends_when_called_off_or_when_the_time_is_up() {
        let work = Cancellation::within(Duration::from_secs(600));
        let step = work.clone();
        assert!(!step.is_over());
        work.call_off();
        assert!(step.is_over() && step.is_called_off());
        let late = Cancellation::within(Duration::ZERO);
        assert!(late.is_over() && !late.is_called_off());
        assert!(late.step(Duration::from_secs(600)).is_over());
        let work = Cancellation::default();
        let (short, long) = (
            work.step(Duration::ZERO),
            work.step(Duration::from_secs(600)),
        );
        assert!(short.is_over() && !long.is_over() && !work.is_over());
        work.call_off();
        assert!(long.is_called_off());
    }
}
