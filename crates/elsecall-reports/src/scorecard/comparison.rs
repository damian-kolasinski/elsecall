//! A scorecard against a baseline: for every metric whether it moved the way
//! that means scheduling improved, and plain sentences saying so.
use crate::scorecard::metric::{Better, Metric};
use crate::scorecard::span::Span;
use crate::scorecard::{Metrics, Scorecard};
use elsecall_contract::scheduling_model::timestamp::Timestamp;
use serde::{Deserialize, Serialize};

/// Relative change below which a metric counts as unchanged.
pub const RELATIVE_THRESHOLD: f64 = 0.10;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Better,
    Worse,
    Unchanged,
    NotComparable,
    /// Describes the periods; no direction is better.
    Context,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// `fleet` or a member's name.
    pub scope: String,
    pub metric: String,
    pub title: String,
    pub baseline: Option<f64>,
    pub current: Option<f64>,
    pub change: Option<f64>,
    pub verdict: Verdict,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Comparison {
    pub baseline_window: Span,
    pub baseline_saved_at: Option<Timestamp>,
    pub better: usize,
    pub worse: usize,
    pub unchanged: usize,
    pub not_comparable: usize,
    pub metrics: Vec<Entry>,
}

pub fn verdict(metric: &Metric, baseline: Option<f64>, current: Option<f64>) -> Verdict {
    if metric.better == Better::Context {
        return Verdict::Context;
    }
    let (Some(baseline), Some(current)) = (baseline, current) else {
        return Verdict::NotComparable;
    };
    let change = current - baseline;
    let relative = if baseline == 0.0 {
        f64::INFINITY
    } else {
        change.abs() / baseline.abs()
    };
    if change.abs() < metric.unit.floor() || relative < RELATIVE_THRESHOLD {
        return Verdict::Unchanged;
    }
    match (metric.better, change < 0.0) {
        (Better::Lower, true) | (Better::Higher, false) => Verdict::Better,
        _ => Verdict::Worse,
    }
}

fn entries(scope: &str, current: &Metrics, baseline: Option<&Metrics>, out: &mut Vec<Entry>) {
    for (key, metric) in current {
        let before = baseline.and_then(|b| b.get(key)).and_then(|m| m.value);
        out.push(Entry {
            scope: scope.into(),
            metric: key.clone(),
            title: metric.title.clone(),
            baseline: before,
            current: metric.value,
            change: before.zip(metric.value).map(|(b, c)| c - b),
            verdict: verdict(metric, before, metric.value),
        });
    }
}

pub fn compare(
    current: &Scorecard,
    baseline: &Scorecard,
    saved_at: Option<Timestamp>,
) -> Comparison {
    let mut metrics = Vec::new();
    entries("fleet", &current.fleet, Some(&baseline.fleet), &mut metrics);
    for (member, values) in &current.per_member {
        entries(
            member,
            values,
            baseline.per_member.get(member),
            &mut metrics,
        );
    }
    let count = |v: Verdict| metrics.iter().filter(|e| e.verdict == v).count();
    Comparison {
        baseline_window: baseline.window.clone(),
        baseline_saved_at: saved_at,
        better: count(Verdict::Better),
        worse: count(Verdict::Worse),
        unchanged: count(Verdict::Unchanged),
        not_comparable: count(Verdict::NotComparable),
        metrics,
    }
}

/// The order sentences come in: what overload costs first, then waiting and
/// balance, then how well grants matched use.
const IMPORTANCE: &[&str] = &[
    "overload_share_of_busy",
    "memory_pressure_share_of_busy",
    "low_memory_share_of_busy",
    "flap_admissions_per_1000_starts",
    "contended_run_share",
    "slowdown_median",
    "slowdown_p90",
    "interactive_wait_p50_seconds",
    "interactive_wait_p90_seconds",
    "interactive_wait_p99_seconds",
    "fleet_busy_per_1000_requests",
    "idle_while_queued_share",
    "over_grant_run_share",
    "excess_core_hours_per_100_granted",
];

fn rank(metric: &str) -> usize {
    IMPORTANCE
        .iter()
        .position(|m| *m == metric)
        .unwrap_or(IMPORTANCE.len())
}

/// Sentences an operator reads first: the fleet's measured metrics, then any
/// member's metric that got worse.
pub fn summary(current: &Scorecard, comparison: Option<&Comparison>) -> Vec<String> {
    let Some(comparison) = comparison else {
        let mut fleet: Vec<_> = current.fleet.iter().collect();
        fleet.sort_by_key(|(key, _)| rank(key));
        return fleet
            .into_iter()
            .map(|(_, m)| m)
            .filter(|m| m.better != Better::Context)
            .filter_map(|m| {
                let value = m.value?;
                let way = if m.better == Better::Lower {
                    "lower"
                } else {
                    "higher"
                };
                Some(format!(
                    "{}: {} ({way} is better).",
                    m.title,
                    m.unit.show(value)
                ))
            })
            .collect();
    };
    let mut lines = vec![format!(
        "Against the baseline from {} to {}: {} better, {} worse, {} unchanged, {} not comparable.",
        comparison.baseline_window.since,
        comparison.baseline_window.until,
        comparison.better,
        comparison.worse,
        comparison.unchanged,
        comparison.not_comparable
    )];
    let mut ordered: Vec<_> = comparison.metrics.iter().collect();
    ordered.sort_by_key(|e| (e.scope != "fleet", rank(&e.metric)));
    for entry in ordered {
        let metric = match entry.scope.as_str() {
            "fleet" => current.fleet.get(&entry.metric),
            member if entry.verdict == Verdict::Worse => current
                .per_member
                .get(member)
                .and_then(|m| m.get(&entry.metric)),
            _ => None,
        };
        let Some(metric) = metric else { continue };
        let (Some(before), Some(after)) = (entry.baseline, entry.current) else {
            continue;
        };
        let movement = match entry.verdict {
            Verdict::Better | Verdict::Worse if after < before => "fell",
            Verdict::Better | Verdict::Worse => "rose",
            Verdict::Unchanged => "stayed about the same,",
            Verdict::NotComparable | Verdict::Context => continue,
        };
        let verdict = match entry.verdict {
            Verdict::Better => "better",
            Verdict::Worse => "worse",
            _ => "unchanged",
        };
        let place = if entry.scope == "fleet" {
            String::new()
        } else {
            format!("On {}, ", entry.scope)
        };
        let title = if place.is_empty() {
            metric.title.clone()
        } else {
            lowercase_first(&metric.title)
        };
        lines.push(format!(
            "{place}{title} {movement} from {} to {} ({verdict}).",
            metric.unit.show(before),
            metric.unit.show(after)
        ));
    }
    lines
}

fn lowercase_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_lowercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scorecard::metric::Unit;
    use crate::scorecard::span::Rule;
    use std::collections::BTreeMap;

    fn metric(better: Better, unit: Unit, value: Option<f64>) -> Metric {
        Metric::new("Overloaded share of busy time", better, unit, value)
    }

    #[test]
    fn verdicts_follow_direction_with_a_relative_threshold_and_a_floor() {
        let lower = metric(Better::Lower, Unit::Share, None);
        assert_eq!(verdict(&lower, Some(0.079), Some(0.012)), Verdict::Better);
        assert_eq!(verdict(&lower, Some(0.012), Some(0.079)), Verdict::Worse);
        // Under 10% relative change.
        assert_eq!(verdict(&lower, Some(0.50), Some(0.46)), Verdict::Unchanged);
        // Large relative change, but below the half-point floor.
        assert_eq!(
            verdict(&lower, Some(0.001), Some(0.004)),
            Verdict::Unchanged
        );
        // From zero, any change above the floor counts.
        assert_eq!(verdict(&lower, Some(0.0), Some(0.02)), Verdict::Worse);
        assert_eq!(verdict(&lower, None, Some(0.02)), Verdict::NotComparable);
        let higher = metric(Better::Higher, Unit::Ratio, None);
        assert_eq!(verdict(&higher, Some(1.0), Some(1.5)), Verdict::Better);
        let context = metric(Better::Context, Unit::Count, None);
        assert_eq!(verdict(&context, Some(1.0), Some(100.0)), Verdict::Context);
    }

    fn card(fleet: f64, member: f64) -> Scorecard {
        let m = |v| {
            BTreeMap::from([
                (
                    "overload_share_of_busy".to_string(),
                    metric(Better::Lower, Unit::Share, Some(v)),
                ),
                (
                    "runs".to_string(),
                    Metric::new("Runs started", Better::Context, Unit::Count, Some(10.0)),
                ),
            ])
        };
        Scorecard {
            window: Span::new(
                Timestamp::from_millis(0),
                Timestamp::from_millis(3_600_000),
                Rule::TraceSpan,
            ),
            members: vec!["mac-mini".into()],
            fleet: m(fleet),
            per_member: BTreeMap::from([("mac-mini".to_string(), m(member))]),
        }
    }

    #[test]
    fn the_summary_names_fleet_changes_and_members_that_got_worse() {
        let baseline = card(0.079, 0.02);
        let current = card(0.012, 0.09);
        let comparison = compare(&current, &baseline, None);
        assert_eq!((comparison.better, comparison.worse), (1, 1));
        let lines = summary(&current, Some(&comparison));
        assert!(lines[0].contains("1 better, 1 worse"), "{lines:?}");
        assert!(
            lines.contains(
                &"Overloaded share of busy time fell from 7.9% to 1.2% (better).".to_string()
            ),
            "{lines:?}"
        );
        assert!(
            lines.contains(
                &"On mac-mini, overloaded share of busy time rose from 2.0% to 9.0% (worse)."
                    .to_string()
            ),
            "{lines:?}"
        );
    }

    #[test]
    fn without_a_baseline_the_summary_states_current_values() {
        let lines = summary(&card(0.079, 0.0), None);
        assert_eq!(
            lines,
            vec!["Overloaded share of busy time: 7.9% (lower is better).".to_string()]
        );
    }
}
