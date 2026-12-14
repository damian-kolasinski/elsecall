//! What the requests that ran on a member say: how long interactive work
//! waited, how much contention slowed runs, and whether grants matched use.
use crate::reporting::statistics::{nearest_rank, sorted};
use crate::scorecard::input::{Kind, RequestInput};
use crate::scorecard::load_metrics::Minutes;
use crate::scorecard::metric::{Better, Metric, Unit, rate, share};
use crate::scorecard::span::Span;
use std::collections::{BTreeMap, HashMap};

/// Runs shorter than this are dominated by start-up; slowdown leaves them out.
const SLOWDOWN_MINIMUM_MS: u64 = 10_000;
/// Calm runs of a label needed before its median stands for an unhindered run.
const CALM_SAMPLES: usize = 3;
/// Runs shorter than this say little about the cores they keep busy.
const FIDELITY_MINIMUM_MS: u64 = 5_000;
/// Busy cores above this multiple of the grant count as running over it.
const OVER_GRANT: f64 = 1.5;

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct RunCounts {
    pub(crate) runs: u64,
    pub(crate) leases: u64,
    pub(crate) granted_core_seconds: f64,
    pub(crate) waits: Vec<f64>,
    pub(crate) long_runs: u64,
    pub(crate) contended: u64,
    pub(crate) slowdowns: Vec<f64>,
    pub(crate) fidelity_runs: u64,
    pub(crate) over_grant: u64,
    pub(crate) excess_core_seconds: f64,
    pub(crate) measured_core_seconds: f64,
    pub(crate) peak_memory: Vec<f64>,
}

impl RunCounts {
    /// Counts `requests`, all of which ran on the member whose minutes these are.
    pub(crate) fn of(requests: &[&RequestInput], minutes: &Minutes<'_>, span: &Span) -> Self {
        let mut c = RunCounts::default();
        let mut long = Vec::new();
        for r in requests {
            if !r.nested
                && r.started_at().is_some()
                && r.requested_at >= span.since
                && r.requested_at < span.until
                && !r.deferrable
                && let Some(ms) = r.waited_ms
            {
                c.waits.push(ms as f64 / 1000.0);
            }
            let Some(start) = r.started_at().filter(|at| span.contains(*at)) else {
                continue;
            };
            if !r.nested {
                match r.kind {
                    Kind::Run => c.runs += 1,
                    Kind::Lease => c.leases += 1,
                }
                c.granted_core_seconds += r.size * r.run_ms.unwrap_or(0) as f64 / 1000.0;
            }
            if let Some(bytes) = r.resources.as_ref().and_then(|res| res.peak_memory_bytes) {
                c.peak_memory.push(bytes as f64);
            }
            if r.kind != Kind::Run {
                continue;
            }
            let run_ms = r.run_ms.unwrap_or(0);
            if let (true, Some(cpu_ms)) = (
                r.completed && run_ms >= FIDELITY_MINIMUM_MS && r.size > 0.0,
                r.resources.as_ref().and_then(|res| res.cpu_ms),
            ) {
                let seconds = run_ms as f64 / 1000.0;
                let busy = cpu_ms as f64 / run_ms as f64;
                c.fidelity_runs += 1;
                c.over_grant += u64::from(busy > OVER_GRANT * r.size);
                c.excess_core_seconds += (busy - r.size).max(0.0) * seconds;
                c.measured_core_seconds += r.size * seconds;
            }
            if let Some(end) = r.ended_at().filter(|_| run_ms >= SLOWDOWN_MINIMUM_MS) {
                let conditions = minutes.conditions(start, end);
                if conditions.minutes > 0 {
                    long.push((r.label(), run_ms as f64, conditions));
                }
            }
        }
        let mut calm: HashMap<&str, Vec<f64>> = HashMap::new();
        for (label, run, conditions) in &long {
            if conditions.calm() {
                calm.entry(label).or_default().push(*run);
            }
        }
        let medians: HashMap<&str, f64> = calm
            .into_iter()
            .filter(|(_, runs)| runs.len() >= CALM_SAMPLES)
            .filter_map(|(label, runs)| Some((label, crate::workload::demand::median(runs)?)))
            .collect();
        for (label, run, conditions) in &long {
            c.long_runs += 1;
            c.contended += u64::from(conditions.contended());
            if let Some(median) = medians.get(label).filter(|m| **m > 0.0) {
                c.slowdowns.push(run / median);
            }
        }
        c
    }

    pub(crate) fn add(&mut self, o: &RunCounts) {
        self.runs += o.runs;
        self.leases += o.leases;
        self.granted_core_seconds += o.granted_core_seconds;
        self.waits.extend_from_slice(&o.waits);
        self.long_runs += o.long_runs;
        self.contended += o.contended;
        self.slowdowns.extend_from_slice(&o.slowdowns);
        self.fidelity_runs += o.fidelity_runs;
        self.over_grant += o.over_grant;
        self.excess_core_seconds += o.excess_core_seconds;
        self.measured_core_seconds += o.measured_core_seconds;
        self.peak_memory.extend_from_slice(&o.peak_memory);
    }

    pub(crate) fn metrics(&self, out: &mut BTreeMap<String, Metric>) {
        let waits = sorted(self.waits.clone());
        for (key, title, q) in [
            (
                "interactive_wait_p50_seconds",
                "Median interactive wait",
                0.5,
            ),
            (
                "interactive_wait_p90_seconds",
                "90th-percentile interactive wait",
                0.9,
            ),
            (
                "interactive_wait_p99_seconds",
                "99th-percentile interactive wait",
                0.99,
            ),
        ] {
            out.insert(
                key.into(),
                Metric::new(title, Better::Lower, Unit::Seconds, nearest_rank(&waits, q))
                    .with("waits", waits.len()),
            );
        }
        let slowdowns = sorted(self.slowdowns.clone());
        for (key, title, q) in [
            (
                "slowdown_median",
                "Median run time against calm runs of the same label",
                0.5,
            ),
            (
                "slowdown_p90",
                "90th-percentile run time against calm runs of the same label",
                0.9,
            ),
        ] {
            out.insert(
                key.into(),
                Metric::new(
                    title,
                    Better::Lower,
                    Unit::Ratio,
                    nearest_rank(&slowdowns, q),
                )
                .with("runs_compared", slowdowns.len()),
            );
        }
        out.insert(
            "contended_run_share".into(),
            Metric::new(
                "Runs overloaded or under memory pressure for a quarter of their time",
                Better::Lower,
                Unit::Share,
                share(self.contended, self.long_runs),
            )
            .with("contended_runs", self.contended)
            .with("runs", self.long_runs),
        );
        out.insert(
            "over_grant_run_share".into(),
            Metric::new(
                "Runs keeping more than 1.5× their granted cores busy",
                Better::Lower,
                Unit::Share,
                share(self.over_grant, self.fidelity_runs),
            )
            .with("over_grant_runs", self.over_grant)
            .with("runs", self.fidelity_runs),
        );
        out.insert(
            "excess_core_hours_per_100_granted".into(),
            Metric::new(
                "Core-hours used beyond grants, per 100 granted",
                Better::Lower,
                Unit::PerHundred,
                rate(self.excess_core_seconds, self.measured_core_seconds, 100.0),
            )
            .with("excess_core_hours", self.excess_core_seconds / 3600.0)
            .with("granted_core_hours", self.measured_core_seconds / 3600.0),
        );
        out.insert(
            "peak_memory_median_bytes".into(),
            Metric::new(
                "Median peak memory of a run",
                Better::Context,
                Unit::Bytes,
                crate::workload::demand::median(self.peak_memory.clone()),
            )
            .with("runs", self.peak_memory.len()),
        );
        out.insert(
            "runs".into(),
            Metric::new(
                "Runs started",
                Better::Context,
                Unit::Count,
                Some(self.runs as f64),
            ),
        );
        out.insert(
            "leases".into(),
            Metric::new(
                "Leases started",
                Better::Context,
                Unit::Count,
                Some(self.leases as f64),
            ),
        );
        out.insert(
            "granted_core_hours".into(),
            Metric::new(
                "Core-hours granted",
                Better::Context,
                Unit::CoreHours,
                Some(self.granted_core_seconds / 3600.0),
            ),
        );
    }
}

/// Fleet-wide refusals: requests that failed `fleet_busy` per 1000 requests
/// made in the span.
pub(crate) fn fleet_busy(
    requests: &[&RequestInput],
    span: &Span,
    out: &mut BTreeMap<String, Metric>,
) {
    let made: Vec<_> = requests
        .iter()
        .filter(|r| r.requested_at >= span.since && r.requested_at < span.until)
        .collect();
    let busy = made
        .iter()
        .filter(|r| r.failure.as_deref() == Some("fleet_busy"))
        .count();
    out.insert(
        "fleet_busy_per_1000_requests".into(),
        Metric::new(
            "Requests refused as fleet_busy",
            Better::Lower,
            Unit::PerThousand,
            rate(busy as f64, made.len() as f64, 1000.0),
        )
        .with("fleet_busy", busy)
        .with("requests", made.len()),
    );
    out.insert(
        "requests".into(),
        Metric::new(
            "Requests made",
            Better::Context,
            Unit::Count,
            Some(made.len() as f64),
        ),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scorecard::input::{Minute, Resources};
    use crate::scorecard::span::Rule;
    use elsecall_contract::scheduling_model::timestamp::Timestamp;

    const MIN: u64 = 60_000;

    fn run(label: &str, start_min: u64, run_ms: u64) -> RequestInput {
        RequestInput {
            kind: Kind::Run,
            label: Some(label.into()),
            synthetic: false,
            deferrable: false,
            size: 2.0,
            member: Some("mac-mini".into()),
            nested: false,
            requested_at: Timestamp::from_millis(start_min * MIN),
            failure: None,
            completed: true,
            waited_ms: Some(1000),
            run_ms: Some(run_ms),
            resources: Some(Resources {
                started_at: Some(Timestamp::from_millis(start_min * MIN + 1000)),
                ended_at: Some(Timestamp::from_millis(start_min * MIN + 1000 + run_ms)),
                cpu_ms: None,
                peak_memory_bytes: None,
            }),
        }
    }

    fn minutes(n: u64, overloaded: &[u64]) -> Vec<Minute> {
        (0..n)
            .map(|k| Minute {
                at: Timestamp::from_millis(k * MIN),
                capacity: 4.0,
                in_use_max: 2.0,
                logical_cpus: Some(4),
                load_max: Some(if overloaded.contains(&k) { 20.0 } else { 1.0 }),
                cpu_max: Some(if overloaded.contains(&k) { 1.0 } else { 0.4 }),
                ..Minute::default()
            })
            .collect()
    }

    fn span(n: u64) -> Span {
        Span::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(n * MIN),
            Rule::TraceSpan,
        )
    }

    #[test]
    fn slowdown_compares_runs_with_calm_runs_of_the_same_label() {
        let rows = minutes(40, &[30, 31]);
        let m = Minutes::of(&rows);
        let requests = [
            run("acme test Checkout", 0, 30_000),
            run("acme test Checkout", 5, 30_000),
            run("acme test Checkout", 10, 30_000),
            run("acme test Checkout", 30, 60_000),
            // Too few calm runs to compare.
            run("acme build", 20, 30_000),
            run("acme build", 31, 30_000),
            // Too short.
            run("acme test Checkout", 15, 5_000),
        ];
        let refs: Vec<_> = requests.iter().collect();
        let c = RunCounts::of(&refs, &m, &span(40));
        assert_eq!(sorted(c.slowdowns.clone()), vec![1.0, 1.0, 1.0, 2.0]);
        assert_eq!((c.long_runs, c.contended), (6, 2));
        assert_eq!(c.runs, 7);
    }

    #[test]
    fn waits_are_interactive_non_nested_and_grant_fidelity_counts_busy_cores() {
        let rows = minutes(10, &[]);
        let m = Minutes::of(&rows);
        let mut over = run("acme build", 0, 10_000);
        over.resources.as_mut().unwrap().cpu_ms = Some(40_000); // 4 busy cores on 2
        let mut fits = run("acme build", 1, 10_000);
        fits.resources.as_mut().unwrap().cpu_ms = Some(20_000);
        let mut deferrable = run("acme warm", 2, 10_000);
        deferrable.deferrable = true;
        deferrable.waited_ms = Some(900_000);
        let mut nested = run("acme inner", 3, 10_000);
        nested.nested = true;
        nested.waited_ms = Some(0);
        let requests = [over, fits, deferrable, nested];
        let refs: Vec<_> = requests.iter().collect();
        let c = RunCounts::of(&refs, &m, &span(10));
        assert_eq!(c.waits, vec![1.0, 1.0]);
        assert_eq!((c.fidelity_runs, c.over_grant), (2, 1));
        let mut out = BTreeMap::new();
        c.metrics(&mut out);
        assert_eq!(out["over_grant_run_share"].value, Some(0.5));
        // 2 excess cores for 10 s against 2 × 2 cores for 10 s each.
        assert_eq!(out["excess_core_hours_per_100_granted"].value, Some(50.0));
    }

    #[test]
    fn fleet_busy_is_per_thousand_requests_made_in_the_span() {
        let mut busy = run("acme test", 1, 0);
        busy.failure = Some("fleet_busy".into());
        busy.resources = None;
        let ok = run("acme test", 2, 1000);
        let late = run("acme test", 50, 1000);
        let requests = [busy, ok, late];
        let refs: Vec<_> = requests.iter().collect();
        let mut out = BTreeMap::new();
        fleet_busy(&refs, &span(10), &mut out);
        assert_eq!(out["fleet_busy_per_1000_requests"].value, Some(500.0));
        assert_eq!(out["requests"].value, Some(2.0));
    }
}
