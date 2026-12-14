//! Memory admission on this member: what running work holds and is expected to
//! need, whether waiting work fits, and the peak each run reached for its record.
use super::{Book, Phase, Scheduler};
use crate::memory_charge::{self, Running};
use crate::record::{MemoryCharge, Record, ResourceUse};
use elsecall_contract::scheduling_model::{
    capacity::Cores, request::Kind, run_id::RunId, timestamp::Timestamp,
};
use std::collections::HashMap;

/// Records read for a label's measured peaks.
const PEAK_RECORDS_READ: u32 = 200;

/// What memory admission knows of each request it has charged or measured.
#[derive(Debug, Default)]
pub(super) struct MemoryBook {
    runs: HashMap<RunId, RunMemory>,
}

#[derive(Debug, Default, Clone, Copy)]
struct RunMemory {
    charge: Option<MemoryCharge>,
    holds: Option<u64>,
    peak: Option<u64>,
}

impl MemoryBook {
    /// Moves what was learned of `id` into its record as it ends.
    pub(super) fn settle(&mut self, id: &RunId, record: &mut Record) {
        let Some(memory) = self.runs.remove(id) else {
            return;
        };
        if memory.charge.is_none() && memory.peak.is_none() {
            return;
        }
        let use_ = record.resource_use.get_or_insert_with(ResourceUse::default);
        use_.memory_charge = use_.memory_charge.or(memory.charge);
        use_.peak_memory_bytes = memory.peak;
    }
}

impl Scheduler {
    /// Running work that holds capacity here, with the processes whose
    /// descendants are its own: what [`crate::run_memory::follow`] samples.
    pub(crate) fn memory_roots(&self) -> Vec<(RunId, Vec<u32>)> {
        let book = self.book();
        book.entries
            .iter()
            .filter(|(_, entry)| entry.record.nested_in.is_none() && !entry.is_remote())
            .filter_map(|(id, entry)| match &entry.phase {
                Phase::Active { holders } if !holders.is_empty() => {
                    Some((id.clone(), holders.iter().map(|h| h.pid).collect()))
                }
                _ => None,
            })
            .collect()
    }

    /// Takes one sample of what each running request's processes hold.
    pub(crate) fn observe_memory(&self, held: &[(RunId, u64)]) {
        let mut book = self.book();
        for (id, bytes) in held {
            if !book.entries.contains_key(id) {
                continue;
            }
            let memory = book.memory.runs.entry(id.clone()).or_default();
            memory.holds = Some(*bytes);
            memory.peak = Some(memory.peak.map_or(*bytes, |peak| peak.max(*bytes)));
        }
    }

    /// The memory `id` is expected to need, learned once and kept.
    pub(super) fn memory_charge(&self, book: &mut Book, id: &RunId) -> Option<MemoryCharge> {
        if let Some(charge) = book.memory.runs.get(id).and_then(|m| m.charge) {
            return Some(charge);
        }
        let record = &book.entries.get(id)?.record;
        let charge = self.charge_for(book, record.label.as_deref(), record.size)?;
        book.memory.runs.entry(id.clone()).or_default().charge = Some(charge);
        Some(charge)
    }

    /// The charge of work of `size` with `label`: learned from the label's
    /// peaks, else a share. `None` while this member's memory is unknown.
    fn charge_for(&self, book: &Book, label: Option<&str>, size: Cores) -> Option<MemoryCharge> {
        let total = book.load.latest()?.memory_room?.total_bytes;
        Some(match self.learned_charge(label) {
            Some(learned) => memory_charge::capped(learned, total),
            None => memory_charge::share(total, self.capacity.weighted_cores, size),
        })
    }

    /// The label's charge from the peaks its runs on this member reached.
    fn learned_charge(&self, label: Option<&str>) -> Option<MemoryCharge> {
        let label = label?;
        let trust = &self.parameters.estimates;
        let now = self.clock.now();
        let since = Timestamp::from_millis(
            now.millis()
                .saturating_sub(trust.recency.as_millis() as u64),
        );
        let own = self.name();
        let mut records = self
            .records
            .history(label, since, PEAK_RECORDS_READ)
            .map_err(|error| super::log("memory_history_unavailable", &error))
            .ok()?;
        records.sort_by_key(|r| std::cmp::Reverse(r.requested_at));
        let peaks: Vec<u64> = records
            .iter()
            .filter(|r| r.kind == Kind::Run && r.member.as_deref() == Some(own.as_str()))
            .filter_map(|r| r.resource_use.as_ref()?.peak_memory_bytes)
            .collect();
        memory_charge::learned(&peaks)
    }

    /// Running work here as memory admission weighs it: work placed on other
    /// members holds none of this member's memory. Work that started before
    /// this service did, or while memory was unknown, has no charge noted and
    /// is weighed by its share, so this never reads the history.
    fn running_memory(&self, book: &Book) -> Vec<Running> {
        let total = book
            .load
            .latest()
            .and_then(|l| l.memory_room)
            .map(|room| room.total_bytes);
        book.entries
            .iter()
            .filter(|(_, e)| {
                e.record.nested_in.is_none()
                    && !e.is_remote()
                    && matches!(e.phase, Phase::Active { .. })
            })
            .filter_map(|(id, e)| {
                let memory = book.memory.runs.get(id);
                let charge = memory.and_then(|m| m.charge).or_else(|| {
                    Some(memory_charge::share(
                        total?,
                        self.capacity.weighted_cores,
                        e.record.size,
                    ))
                })?;
                Some(Running {
                    charge,
                    started: e.record.started_at?,
                    holds: memory.and_then(|m| m.holds),
                })
            })
            .collect()
    }

    /// The memory free for new work when work charged `charge` does not fit
    /// now; `None` when it fits, memory admission is off or memory is unknown.
    fn memory_shortfall(&self, book: &Book, charge: MemoryCharge) -> Option<u64> {
        let admission = &self.parameters.admission;
        if !admission.memory_admission {
            return None;
        }
        memory_charge::shortfall(
            charge,
            book.load.latest().and_then(|l| l.memory_room),
            admission.memory_reserve,
            &self.running_memory(book),
            self.clock.now(),
        )
    }

    /// Whether waiting work `id` fits the memory this member has now. Work
    /// that has waited [`memory_charge::PATIENCE`] for memory starts anyway, so
    /// a charge long-running work never frees cannot hold the queue for hours;
    /// the memory-pressure gate still guards the machine.
    pub(super) fn memory_fits(&self, book: &mut Book, id: &RunId) -> bool {
        let waited = self.clock.now().since(book.entries[id].record.requested_at);
        waited >= memory_charge::PATIENCE
            || self
                .memory_charge(book, id)
                .is_none_or(|charge| self.memory_shortfall(book, charge).is_none())
    }

    /// Whether a placed run of `size` with `label` fits this member's memory
    /// now; its charge is learned as for local work.
    pub(super) fn offer_fits_memory(&self, book: &Book, label: Option<&str>, size: Cores) -> bool {
        self.memory_wait(book, label, size).is_none()
    }

    /// Why work of `size` with `label` waits for memory, as a phrase, or
    /// `None` when it fits.
    pub(super) fn memory_wait(
        &self,
        book: &Book,
        label: Option<&str>,
        size: Cores,
    ) -> Option<String> {
        let charge = self.charge_for(book, label, size)?;
        let free = self.memory_shortfall(book, charge)?;
        Some(format!(
            "it is expected to need {} of memory and {} is free beyond what running work and the reserve need",
            gib(charge.bytes),
            gib(free)
        ))
    }

    /// Notes the charge `id` started with, for its record and later growth.
    pub(super) fn charge_started(&self, book: &mut Book, id: &RunId) {
        if let Some(charge) = self.memory_charge(book, id)
            && let Some(entry) = book.entries.get_mut(id)
        {
            entry
                .record
                .resource_use
                .get_or_insert_with(ResourceUse::default)
                .memory_charge = Some(charge);
        }
    }
}

fn gib(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / f64::from(1u32 << 30))
}
