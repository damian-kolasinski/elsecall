//! How long the loop waits before it tries something that went wrong again.
use crate::provisioning_loop::timing::Timing;
use tokio::time::Instant;

/// Attempts gone wrong in a row, and when the next may start: a poll after the
/// first, twice as long after each one more, up to the longest wait.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Backoff {
    in_a_row: u32,
    until: Option<Instant>,
}

impl Backoff {
    pub(crate) fn lengthen(&mut self, now: Instant, timing: &Timing) {
        let wait = timing
            .poll
            .saturating_mul(1 << self.in_a_row.min(16))
            .min(timing.longest);
        self.in_a_row = self.in_a_row.saturating_add(1);
        self.until = Some(now + wait);
    }

    pub(crate) fn waiting(&self, now: Instant) -> bool {
        self.until.is_some_and(|until| now < until)
    }
}
