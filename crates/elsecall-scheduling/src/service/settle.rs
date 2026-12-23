//! The load gate as admission applies it: the latest samples' verdict, held
//! closed after a closure until the machine has stayed healthy, with work let in
//! one request at a time for a while after it reopens (see [`crate::settling`]).
use super::{Book, Scheduler};
use crate::load::{Gate, own_share};

impl Scheduler {
    /// The gate the latest samples give, before a closed gate's wait to reopen.
    pub(super) fn raw_gate(&self, book: &Book) -> Gate {
        let own = own_share(book.admission.in_use(), self.capacity.weighted_cores);
        book.load.gate(own, &self.parameters.admission)
    }

    /// Load beyond Elsecall's grants over the last minute, for placement.
    pub(super) fn outside_load(&self, book: &Book) -> Option<f64> {
        let own = own_share(book.admission.in_use(), self.capacity.weighted_cores);
        book.load.outside_utilization(own)
    }

    /// Feeds the latest samples to the gate's wait to reopen.
    pub(super) fn settle_gate(&self, book: &mut Book) {
        let own = own_share(book.admission.in_use(), self.capacity.weighted_cores);
        book.load.note_outside(own);
        let admission = &self.parameters.admission;
        let raw = book.load.gate(own, admission);
        let healthy = book.load.healthy(own, admission);
        book.settling
            .observe(raw, healthy, self.clock.now(), admission);
    }

    /// Whether one more request may start now, as the ramp after a reopening
    /// allows.
    pub(super) fn may_start(&self, book: &Book) -> bool {
        book.settling
            .may_start(self.clock.now(), &self.parameters.admission)
    }

    /// Why work with `label` waits though the latest samples admit it, as a
    /// phrase: the gate waiting to reopen, the ramp after it reopened, or
    /// memory. `None` while the samples themselves close the gate.
    pub(super) fn held_back(&self, book: &Book, label: Option<&str>) -> Option<String> {
        let raw = self.raw_gate(book);
        if !raw.admits() {
            return None;
        }
        if book.settling.settling(raw) {
            return Some(format!(
                "the load has eased, and the gate reopens once it stays below its thresholds for {} s",
                book.settling.wait(&self.parameters.admission).as_secs()
            ));
        }
        if !self.may_start(book) {
            return Some(
                "the load gate reopened recently, so work starts one request at a time".to_owned(),
            );
        }
        self.memory_wait(book, label)
    }

    /// Notes that a request started, for the ramp.
    pub(super) fn started_now(&self, book: &mut Book) {
        book.settling.started(self.clock.now());
    }
}
