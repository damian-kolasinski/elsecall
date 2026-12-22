//! Memory admission on this member: what running work holds and is expected to
//! need, whether waiting work fits, and the peak each run reached for its record.
use super::{Book, Phase, Scheduler};
use crate::memory_charge::{self, Running};
use crate::record::{MemoryCharge, Record, ResourceUse};
use elsecall_contract::scheduling_model::{request::Kind, run_id::RunId, timestamp::Timestamp};
use std::{
    collections::{BTreeSet, HashMap},
    time::Duration,
};

/// Records read for a label's measured peaks.
const PEAK_RECORDS_READ: u32 = 200;
/// The longest placement trusts a member's refusal for memory. It asks again
/// sooner once work the member held when it refused has ended there.
const MEMORY_REFUSAL_TRUSTED: Duration = Duration::from_secs(120);

/// A member's refusal of a request for memory, as placement remembers it.
#[derive(Debug, Clone)]
pub(super) struct MemoryRefusal {
    at: Timestamp,
    why: String,
    /// The work the member's latest quote said it held when it refused.
    holding: BTreeSet<RunId>,
}

/// What memory admission knows of each request it has charged or measured.
#[derive(Debug, Default)]
pub(super) struct MemoryBook {
    runs: HashMap<RunId, RunMemory>,
}

#[derive(Debug, Default, Clone, Copy)]
struct RunMemory {
    /// Whether the charge was looked up, so a label with no measured peaks
    /// does not read the history again at every scoring.
    looked_up: bool,
    charge: Option<MemoryCharge>,
    holds: Option<u64>,
    peak: Option<u64>,
}

impl MemoryBook {
    /// Forgets `id` as another member takes it: its charge was this member's.
    pub(super) fn forget(&mut self, id: &RunId) {
        self.runs.remove(id);
    }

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

    /// The memory `id` is expected to need, looked up once this member's
    /// memory is known, and kept.
    pub(super) fn memory_charge(&self, book: &mut Book, id: &RunId) -> Option<MemoryCharge> {
        if let Some(memory) = book.memory.runs.get(id)
            && memory.looked_up
        {
            return memory.charge;
        }
        let total = book.load.latest()?.memory_room?.total_bytes;
        let record = &book.entries.get(id)?.record;
        let charge = self.charge_for(total, record.label.as_deref());
        let memory = book.memory.runs.entry(id.clone()).or_default();
        memory.looked_up = true;
        memory.charge = charge;
        charge
    }

    /// The charge of work with `label` on a member with `total` bytes, learned
    /// from the peaks its runs here reached. `None` while the label has no
    /// measured peaks: a guess from its size alone held work back for many
    /// times what it needed, so work nobody has measured is left to the
    /// memory-pressure gate.
    fn charge_for(&self, total: u64, label: Option<&str>) -> Option<MemoryCharge> {
        let learned = self.learned_charge(label)?;
        Some(memory_charge::capped(learned, total))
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
    /// members holds none of this member's memory. Work with no charge noted
    /// (unmeasured, or started before this service did) is already counted in
    /// the memory the machine reports in use, so this never reads the history.
    fn running_memory(&self, book: &Book) -> Vec<Running> {
        book.entries
            .iter()
            .filter(|(_, e)| {
                e.record.nested_in.is_none()
                    && !e.is_remote()
                    && matches!(e.phase, Phase::Active { .. })
            })
            .map(|(id, _)| {
                let memory = book.memory.runs.get(id);
                Running {
                    charge: memory.and_then(|m| m.charge),
                    holds: memory.and_then(|m| m.holds),
                }
            })
            .collect()
    }

    /// What running work here is expected to add to the memory it holds now.
    pub(super) fn memory_growth(&self, book: &Book) -> u64 {
        self.running_memory(book)
            .iter()
            .map(Running::growth)
            .fold(0, u64::saturating_add)
    }

    /// The share of a member's memory left once waiting work `id` and the
    /// `growth` of what runs there are at their peaks. The charge is the one
    /// learned here: what the label needs differs little between members, and
    /// work nobody has measured counts for nothing.
    pub(super) fn memory_left(
        &self,
        book: &Book,
        id: &RunId,
        room: Option<elsecall_contract::inspection::MemoryRoom>,
        growth: u64,
    ) -> Option<f64> {
        let charge = book.memory.runs.get(id).and_then(|memory| memory.charge);
        crate::strain::memory_left(room, growth, charge.map_or(0, |charge| charge.bytes))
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
        )
    }

    /// Whether waiting work `id` fits the memory this member has now. Work
    /// that has waited [`memory_charge::PATIENCE`] for memory starts anyway, so
    /// a charge long-running work never frees cannot hold the queue for hours;
    /// the memory-pressure gate still guards the machine.
    pub(super) fn memory_fits(&self, book: &mut Book, id: &RunId) -> bool {
        self.patience_spent(book, id)
            || self
                .memory_charge(book, id)
                .is_none_or(|charge| self.memory_shortfall(book, charge).is_none())
    }

    /// Whether `id` has waited out [`memory_charge::PATIENCE`].
    pub(super) fn patience_spent(&self, book: &Book, id: &RunId) -> bool {
        book.entries.get(id).is_some_and(|entry| {
            self.clock.now().since(entry.record.requested_at) >= memory_charge::PATIENCE
        })
    }

    /// Why waiting work `id` does not fit this member's memory now, for
    /// placement, which then looks for a member it fits. Reads only the charge
    /// [`Scheduler::memory_charge`] noted before scoring, never the history.
    pub(super) fn memory_hold(&self, book: &Book, id: &RunId) -> Option<String> {
        if self.patience_spent(book, id) {
            return None;
        }
        let charge = book.memory.runs.get(id)?.charge?;
        let free = self.memory_shortfall(book, charge)?;
        Some(memory_sentence(&memory_phrase(charge, free)))
    }

    /// Why `member` last refused `id` for memory, while that answer stands:
    /// `id` has not waited out its patience, nothing the member held then has
    /// ended there, and [`MEMORY_REFUSAL_TRUSTED`] has not passed. Until then a
    /// quote that looks free would only bring the same refusal again.
    pub(super) fn memory_refused(&self, book: &Book, id: &RunId, member: &str) -> Option<String> {
        if self.patience_spent(book, id) {
            return None;
        }
        let refusal = book
            .entries
            .get(id)?
            .auto
            .as_ref()?
            .memory_refused
            .get(member)?;
        let nothing_ended = refusal.holding.is_subset(&holding(book, member));
        (nothing_ended && self.clock.now().since(refusal.at) < MEMORY_REFUSAL_TRUSTED)
            .then(|| refusal.why.clone())
    }

    /// Notes that `member` refused placeable request `id` because its memory,
    /// as `phrase` says, does not fit there.
    pub(super) fn refused_for_memory(
        &self,
        book: &mut Book,
        id: &RunId,
        member: &str,
        phrase: &str,
    ) {
        let refusal = MemoryRefusal {
            at: self.clock.now(),
            why: memory_sentence(phrase),
            holding: holding(book, member),
        };
        if let Some(auto) = book.entries.get_mut(id).and_then(|e| e.auto.as_mut()) {
            auto.memory_refused.insert(member.to_owned(), refusal);
        }
    }

    /// Why work with `label` waits for memory, as a phrase, or `None` when it
    /// fits; its charge is learned as for local work.
    pub(super) fn memory_wait(&self, book: &Book, label: Option<&str>) -> Option<String> {
        let total = book.load.latest()?.memory_room?.total_bytes;
        let charge = self.charge_for(total, label)?;
        let free = self.memory_shortfall(book, charge)?;
        Some(memory_phrase(charge, free))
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

/// The work `member`'s latest quote says it holds.
fn holding(book: &Book, member: &str) -> BTreeSet<RunId> {
    match book.quotes.answer(member) {
        Some(Ok(quote)) => quote.holding.iter().map(|h| h.run_id.clone()).collect(),
        _ => BTreeSet::new(),
    }
}

/// Why work waits for memory, as a phrase.
fn memory_phrase(charge: MemoryCharge, free: u64) -> String {
    format!(
        "it is expected to need {} of memory and {} is free beyond what running work and the reserve need",
        gib(charge.bytes),
        gib(free)
    )
}

/// Placement's reason a member is left out for memory, from its phrase.
fn memory_sentence(phrase: &str) -> String {
    format!("Its memory does not fit: {phrase}.")
}

fn gib(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / f64::from(1u32 << 30))
}
