//! What a member's minutes of load say: overload, memory pressure, admissions
//! into a flapping gate and memory headroom, per busy minute so that less
//! work never reads as improvement.
use crate::scorecard::input::Minute;
use crate::scorecard::metric::{Better, Metric, Unit, rate, share};
use crate::scorecard::span::Span;
use elsecall_contract::scheduling_model::timestamp::Timestamp;
use std::collections::{BTreeMap, HashMap};

/// Minutes of one member, looked up by minute since the epoch.
pub(crate) struct Minutes<'a> {
    by_minute: HashMap<u64, &'a Minute>,
}

impl<'a> Minutes<'a> {
    pub(crate) fn of(rows: &'a [Minute]) -> Self {
        Self {
            by_minute: rows.iter().map(|m| (m.minute(), m)).collect(),
        }
    }
    pub(crate) fn get(&self, minute: u64) -> Option<&'a Minute> {
        self.by_minute.get(&minute).copied()
    }
    fn closed(&self, minute: u64) -> bool {
        self.get(minute).is_some_and(Minute::closed)
    }
    /// Admitted in an open minute between two closures: the gate had just
    /// reopened and closed again within three minutes.
    pub(crate) fn flapping_at(&self, at: Timestamp) -> bool {
        let k = at.millis() / 60_000;
        !self.closed(k)
            && (self.closed(k.wrapping_sub(1)) || self.closed(k.wrapping_sub(2)))
            && (1..=3).any(|j| self.closed(k + j))
    }
    /// Of the minutes from `start` to `end`, how many there are, how many were
    /// overloaded and how many under memory pressure.
    pub(crate) fn conditions(&self, start: Timestamp, end: Timestamp) -> Conditions {
        let mut conditions = Conditions::default();
        for k in start.millis() / 60_000..=end.millis() / 60_000 {
            if let Some(m) = self.get(k) {
                conditions.minutes += 1;
                conditions.overloaded += u64::from(m.overloaded());
                conditions.pressure += u64::from(m.memory_pressure());
            }
        }
        conditions
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Conditions {
    pub(crate) minutes: u64,
    pub(crate) overloaded: u64,
    pub(crate) pressure: u64,
}

impl Conditions {
    pub(crate) fn calm(self) -> bool {
        self.minutes > 0 && self.overloaded == 0 && self.pressure == 0
    }
    /// Overloaded or under memory pressure for at least a quarter of the run.
    pub(crate) fn contended(self) -> bool {
        self.minutes > 0 && (self.overloaded.max(self.pressure)) * 4 >= self.minutes
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct LoadCounts {
    pub(crate) sampled_minutes: u64,
    pub(crate) busy_minutes: u64,
    /// Minutes Elsecall held or queued work: when a gate waiting to reopen
    /// could delay anything.
    pub(crate) demand_minutes: u64,
    pub(crate) overloaded_minutes: u64,
    pub(crate) overloaded_busy: u64,
    pub(crate) overloaded_full: u64,
    pub(crate) overloaded_idle: u64,
    pub(crate) pressure_busy: u64,
    pub(crate) pressure_idle: u64,
    pub(crate) starts: u64,
    pub(crate) flap_starts: u64,
    pub(crate) headroom_minutes: u64,
    pub(crate) low_memory_busy: u64,
    pub(crate) settling_seconds: Option<u64>,
}

/// Minimum available memory, as a share of the total, below which a minute
/// counts as short of memory: where mbx stops counting a sample as healthy.
pub(crate) const LOW_MEMORY_SHARE: f64 = 0.10;

impl LoadCounts {
    /// Counts the minutes of `rows` inside `span`, and admissions at `starts`.
    pub(crate) fn of(
        minutes: &Minutes<'_>,
        rows: &[Minute],
        span: &Span,
        starts: &[Timestamp],
    ) -> Self {
        let mut c = LoadCounts::default();
        for m in rows.iter().filter(|m| span.contains(m.at)) {
            c.sampled_minutes += 1;
            let busy = m.busy();
            c.busy_minutes += u64::from(busy);
            let demand = busy || m.queued_max > 0;
            c.demand_minutes += u64::from(demand);
            if m.overloaded() {
                c.overloaded_minutes += 1;
                if busy {
                    c.overloaded_busy += 1;
                    c.overloaded_full += u64::from(m.capacity > 0.0 && m.in_use_max >= m.capacity);
                } else {
                    c.overloaded_idle += 1;
                }
            }
            if m.memory_pressure() {
                if busy {
                    c.pressure_busy += 1;
                } else {
                    c.pressure_idle += 1;
                }
            }
            if let (Some(available), Some(total)) =
                (m.memory_available_min_bytes, m.memory_total_bytes)
                && busy
                && total > 0
            {
                c.headroom_minutes += 1;
                c.low_memory_busy +=
                    u64::from((available as f64) < LOW_MEMORY_SHARE * total as f64);
            }
            if let Some(seconds) = m.settling_seconds.filter(|_| demand) {
                *c.settling_seconds.get_or_insert(0) += seconds;
            }
        }
        for at in starts.iter().filter(|at| span.contains(**at)) {
            c.starts += 1;
            c.flap_starts += u64::from(minutes.flapping_at(*at));
        }
        c
    }

    pub(crate) fn add(&mut self, o: &LoadCounts) {
        self.sampled_minutes += o.sampled_minutes;
        self.busy_minutes += o.busy_minutes;
        self.demand_minutes += o.demand_minutes;
        self.overloaded_minutes += o.overloaded_minutes;
        self.overloaded_busy += o.overloaded_busy;
        self.overloaded_full += o.overloaded_full;
        self.overloaded_idle += o.overloaded_idle;
        self.pressure_busy += o.pressure_busy;
        self.pressure_idle += o.pressure_idle;
        self.starts += o.starts;
        self.flap_starts += o.flap_starts;
        self.headroom_minutes += o.headroom_minutes;
        self.low_memory_busy += o.low_memory_busy;
        if let Some(seconds) = o.settling_seconds {
            *self.settling_seconds.get_or_insert(0) += seconds;
        }
    }

    pub(crate) fn metrics(&self, out: &mut BTreeMap<String, Metric>) {
        let busy = self.busy_minutes;
        out.insert(
            "overload_share_of_busy".into(),
            Metric::new(
                "Overloaded share of busy time",
                Better::Lower,
                Unit::Share,
                share(self.overloaded_busy, busy),
            )
            .with("overloaded_busy_minutes", self.overloaded_busy)
            .with("busy_minutes", busy)
            .with("at_full_grants_minutes", self.overloaded_full)
            .with("without_elsecall_work_minutes", self.overloaded_idle),
        );
        out.insert(
            "memory_pressure_share_of_busy".into(),
            Metric::new(
                "Memory-pressure share of busy time",
                Better::Lower,
                Unit::Share,
                share(self.pressure_busy, busy),
            )
            .with("pressure_busy_minutes", self.pressure_busy)
            .with("busy_minutes", busy),
        );
        out.insert(
            "memory_pressure_outside_minutes".into(),
            Metric::new(
                "Memory-pressure minutes without Elsecall work (outside cause)",
                Better::Context,
                Unit::Count,
                Some(self.pressure_idle as f64),
            ),
        );
        out.insert(
            "flap_admissions_per_1000_starts".into(),
            Metric::new(
                "Admissions into a flapping gate",
                Better::Lower,
                Unit::PerThousand,
                rate(self.flap_starts as f64, self.starts as f64, 1000.0),
            )
            .with("flap_starts", self.flap_starts)
            .with("starts", self.starts),
        );
        out.insert(
            "low_memory_share_of_busy".into(),
            Metric::new(
                "Busy time with under 10% of memory available",
                Better::Lower,
                Unit::Share,
                share(self.low_memory_busy, self.headroom_minutes),
            )
            .with("low_memory_busy_minutes", self.low_memory_busy)
            .with("measured_busy_minutes", self.headroom_minutes),
        );
        out.insert(
            "settling_seconds_per_demand_hour".into(),
            Metric::new(
                "Seconds an hour the gate waited for the machine to settle while work was held or queued",
                Better::Context,
                Unit::SecondsPerHour,
                self.settling_seconds
                    .and_then(|s| rate(s as f64, self.demand_minutes as f64, 60.0)),
            ),
        );
        out.insert(
            "busy_minutes".into(),
            Metric::new(
                "Minutes Elsecall held work",
                Better::Context,
                Unit::Count,
                Some(busy as f64),
            )
            .with("sampled_minutes", self.sampled_minutes),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scorecard::span::Rule;

    fn minute(k: u64) -> Minute {
        Minute {
            at: Timestamp::from_millis(k * 60_000),
            capacity: 4.0,
            logical_cpus: Some(4),
            load_max: Some(1.0),
            cpu_max: Some(0.3),
            ..Minute::default()
        }
    }

    fn span(minutes: u64) -> Span {
        Span::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(minutes * 60_000),
            Rule::TraceSpan,
        )
    }

    #[test]
    fn overload_counts_busy_minutes_and_skips_minutes_without_load_figures() {
        let mut rows: Vec<Minute> = (0..10).map(minute).collect();
        for m in &mut rows[0..4] {
            m.in_use_max = 2.0;
        }
        rows[1].load_max = Some(12.0);
        rows[1].cpu_max = Some(0.95);
        rows[2].load_max = Some(12.0);
        rows[2].cpu_max = Some(0.95);
        rows[2].in_use_max = 4.0;
        rows[3].load_max = None;
        rows[3].cpu_max = Some(1.0);
        rows[5].load_max = Some(12.0);
        rows[5].cpu_max = Some(1.0);
        let minutes = Minutes::of(&rows);
        let c = LoadCounts::of(&minutes, &rows, &span(10), &[]);
        assert_eq!(
            (
                c.busy_minutes,
                c.overloaded_busy,
                c.overloaded_full,
                c.overloaded_idle
            ),
            (4, 2, 1, 1)
        );
        let mut out = BTreeMap::new();
        c.metrics(&mut out);
        assert_eq!(out["overload_share_of_busy"].value, Some(0.5));
    }

    #[test]
    fn memory_pressure_is_split_between_own_and_outside_minutes() {
        let mut rows: Vec<Minute> = (0..4).map(minute).collect();
        rows[0].in_use_max = 1.0;
        rows[0].memory_pressure_seconds = 10;
        rows[1].in_use_max = 1.0;
        rows[2].memory_pressure_seconds = 60;
        let c = LoadCounts::of(&Minutes::of(&rows), &rows, &span(4), &[]);
        assert_eq!((c.pressure_busy, c.pressure_idle), (1, 1));
        let mut out = BTreeMap::new();
        c.metrics(&mut out);
        assert_eq!(out["memory_pressure_share_of_busy"].value, Some(0.5));
        assert_eq!(out["memory_pressure_outside_minutes"].value, Some(1.0));
    }

    #[test]
    fn an_admission_between_two_closures_is_a_flap_admission() {
        let mut rows: Vec<Minute> = (0..12).map(minute).collect();
        rows[2].saturated_seconds = 5;
        rows[5].memory_pressure_seconds = 5;
        let minutes = Minutes::of(&rows);
        let at = |k: u64, s: u64| Timestamp::from_millis(k * 60_000 + s * 1000);
        // Minute 3: closed at 2, closed again at 5. Minute 9: nothing near.
        // Minute 4: closed at 2 and 5, so it flaps too. Minute 5 is closed.
        let starts = [at(3, 10), at(4, 0), at(5, 1), at(9, 0)];
        let c = LoadCounts::of(&minutes, &rows, &span(12), &starts);
        assert_eq!((c.starts, c.flap_starts), (4, 2));
    }

    #[test]
    fn a_window_without_busy_minutes_has_no_shares() {
        let rows: Vec<Minute> = (0..5).map(minute).collect();
        let c = LoadCounts::of(&Minutes::of(&rows), &rows, &span(5), &[]);
        let mut out = BTreeMap::new();
        c.metrics(&mut out);
        assert_eq!(out["overload_share_of_busy"].value, None);
        assert_eq!(out["flap_admissions_per_1000_starts"].value, None);
        assert_eq!(out["low_memory_share_of_busy"].value, None);
        assert_eq!(out["settling_seconds_per_demand_hour"].value, None);
        assert_eq!(out["busy_minutes"].value, Some(0.0));
    }

    #[test]
    fn low_memory_minutes_count_only_where_memory_was_measured() {
        let mut rows: Vec<Minute> = (0..3).map(minute).collect();
        for m in &mut rows {
            m.in_use_max = 1.0;
        }
        rows[0].memory_total_bytes = Some(100);
        rows[0].memory_available_min_bytes = Some(5);
        rows[1].memory_total_bytes = Some(100);
        rows[1].memory_available_min_bytes = Some(50);
        rows[1].settling_seconds = Some(30);
        let c = LoadCounts::of(&Minutes::of(&rows), &rows, &span(3), &[]);
        assert_eq!((c.headroom_minutes, c.low_memory_busy), (2, 1));
        let mut out = BTreeMap::new();
        c.metrics(&mut out);
        assert_eq!(out["low_memory_share_of_busy"].value, Some(0.5));
        assert_eq!(out["settling_seconds_per_demand_hour"].value, Some(600.0));
    }

    #[test]
    fn contended_means_a_quarter_of_the_run() {
        let c = Conditions {
            minutes: 8,
            overloaded: 2,
            pressure: 0,
        };
        assert!(c.contended() && !c.calm());
        assert!(
            Conditions {
                minutes: 8,
                overloaded: 1,
                pressure: 0
            }
            .contended()
            .eq(&false)
        );
        assert!(
            Conditions {
                minutes: 3,
                overloaded: 0,
                pressure: 0
            }
            .calm()
        );
    }
}
