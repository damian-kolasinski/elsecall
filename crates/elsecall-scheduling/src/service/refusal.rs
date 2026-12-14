//! Why work could not start on this member, as the `fleet_busy` its caller
//! gets: the gate, what holds the cores, and what else holds the work back.
use super::{Book, Scheduler};
use crate::busy::{self, Situation};
use elsecall_contract::failure::Failure;
use elsecall_contract::scheduling_model::{capacity::Cores, run_id::RunId};
use std::time::Duration;

impl Scheduler {
    /// Why a request of `size` cannot start here now, as `fleet_busy`.
    pub(super) fn situation(
        &self,
        book: &Book,
        label: Option<&str>,
        size: Cores,
        hold_limit: Duration,
        others_waiting: usize,
    ) -> Failure {
        busy::fleet_busy(Situation {
            now: self.clock.now(),
            hold_limit,
            size,
            free: book.admission.free(),
            capacity: self.capacity.capacity,
            waiting: others_waiting,
            gate: self.gate(book),
            held_back: self.held_back(book, label, size),
            holding: self.holding(book),
        })
    }

    pub(super) fn busy(&self, book: &Book, id: &RunId) -> Failure {
        let entry = &book.entries[id];
        let queued = book.admission.queued();
        self.situation(
            book,
            entry.record.label.as_deref(),
            entry.record.size,
            entry
                .record
                .hold_limit
                .map_or(Duration::ZERO, |limit| limit.seconds),
            // Other requests still waiting, besides this one.
            (queued.interactive + queued.deferrable).saturating_sub(1),
        )
    }
}
