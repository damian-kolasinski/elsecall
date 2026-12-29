//! What this member's own grants hold and held, for telling Elsecall's work from
//! what else runs here.
use super::{Entry, Phase, Scheduler};
use crate::load::Gate;
use elsecall_contract::scheduling_model::timestamp::Timestamp;
use std::{collections::VecDeque, ops::RangeInclusive};

/// Ended grants are remembered as this many separate spans of time. Whoever
/// follows them asks every few minutes, and overlapping grants share a span.
const SPANS: usize = 128;

/// This member's gate, and the grants behind the work it runs.
#[derive(Clone, Debug, PartialEq)]
pub struct OwnLoad {
    pub at: Timestamp,
    pub gate: Gate,
    /// The processes holding active grants.
    pub holders: Vec<u32>,
    /// When the earliest active grant started; `None` without active grants.
    pub granted_since: Option<Timestamp>,
    /// When grants that held this member's own capacity, and have ended since the
    /// service started, were active. The latest is last.
    pub ended_grants: Vec<RangeInclusive<Timestamp>>,
    /// When a grant last held this member's own capacity: `at`, while one does.
    /// `None` when none has since the service started. A run placed with another
    /// member holds nothing here.
    pub last_local_grant: Option<Timestamp>,
}

/// Active grants that have ended since the service started.
#[derive(Default)]
pub(super) struct EndedGrants {
    spans: VecDeque<RangeInclusive<Timestamp>>,
    local: Option<Timestamp>,
}
impl EndedGrants {
    /// Records that `entry`, an active grant, ends at `now`.
    pub(super) fn ended(&mut self, entry: &Entry, now: Timestamp) {
        if entry.is_remote() {
            return;
        }
        self.local = Some(now);
        if let Some(started) = entry.record.started_at {
            self.span(started, now);
        }
    }

    fn span(&mut self, mut started: Timestamp, mut ended: Timestamp) {
        while let Some(latest) = self.spans.back()
            && *latest.end() >= started
        {
            started = started.min(*latest.start());
            // The clock may have gone back.
            ended = ended.max(*latest.end());
            self.spans.pop_back();
        }
        self.spans.push_back(started..=ended);
        if self.spans.len() > SPANS {
            self.spans.pop_front();
        }
    }
}

impl Scheduler {
    /// The gate now, and the processes holding active grants on this member
    /// with the earliest grant's start, read together.
    pub fn own_load(&self) -> OwnLoad {
        let book = self.book();
        let active: Vec<&Entry> = book
            .entries
            .values()
            .filter(|entry| matches!(entry.phase, Phase::Active { .. }))
            .collect();
        let at = self.clock.now();
        OwnLoad {
            at,
            gate: self.raw_gate(&book),
            holders: active
                .iter()
                .flat_map(|entry| entry.processes())
                .map(|holder| holder.pid)
                .collect(),
            granted_since: active
                .iter()
                .filter_map(|entry| entry.record.started_at)
                .min(),
            ended_grants: book.ended_grants.spans.iter().cloned().collect(),
            last_local_grant: if active.iter().any(|entry| !entry.is_remote()) {
                Some(at)
            } else {
                book.ended_grants.local
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_grants_share_a_span_and_the_oldest_spans_go_first() {
        let at = Timestamp::from_millis;
        let mut ended = EndedGrants::default();
        ended.span(at(10), at(20));
        ended.span(at(30), at(40));
        ended.span(at(50), at(60));
        assert_eq!(ended.spans.len(), 3);
        // One that ran beside the last two.
        ended.span(at(35), at(70));
        assert_eq!(ended.spans, [at(10)..=at(20), at(30)..=at(70)]);
        // The clock went back.
        ended.span(at(55), at(60));
        assert_eq!(ended.spans, [at(10)..=at(20), at(30)..=at(70)]);
        for n in 0..SPANS as u64 {
            ended.span(at(100 + 10 * n), at(105 + 10 * n));
        }
        assert_eq!(ended.spans.len(), SPANS);
        assert_eq!(ended.spans[0], at(100)..=at(105));
    }
}
