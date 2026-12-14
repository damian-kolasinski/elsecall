//! Whether the fleet's work went where there was room: minutes in which one
//! member had interactive work queued while another sat empty with its gate
//! open.
use crate::scorecard::input::{MemberInput, Minute};
use crate::scorecard::metric::{Better, Metric, Unit, share};
use crate::scorecard::span::Span;
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub(crate) fn idle_while_queued(
    members: &[MemberInput],
    span: &Span,
    out: &mut BTreeMap<String, Metric>,
) {
    let mut by_minute: HashMap<u64, Vec<(usize, &Minute)>> = HashMap::new();
    for (i, member) in members.iter().enumerate() {
        for m in member.load.iter().filter(|m| span.contains(m.at)) {
            by_minute.entry(m.minute()).or_default().push((i, m));
        }
    }
    let mut queued_minutes = 0u64;
    let mut idle_minutes = 0u64;
    let mut idle_members = BTreeSet::new();
    for minute in by_minute.values() {
        let queued: Vec<usize> = minute
            .iter()
            .filter(|(_, m)| m.interactive_queued_max.unwrap_or(m.queued_max) > 0)
            .map(|(i, _)| *i)
            .collect();
        if queued.is_empty() {
            continue;
        }
        queued_minutes += 1;
        let idle: Vec<usize> = minute
            .iter()
            .filter(|(i, m)| !m.busy() && !m.closed() && queued.iter().any(|q| q != i))
            .map(|(i, _)| *i)
            .collect();
        if !idle.is_empty() {
            idle_minutes += 1;
            idle_members.extend(idle.into_iter().map(|i| members[i].member.clone()));
        }
    }
    out.insert(
        "idle_while_queued_share".into(),
        Metric::new(
            "Minutes with interactive work queued while another member sat empty",
            Better::Lower,
            Unit::Share,
            share(idle_minutes, queued_minutes),
        )
        .with("idle_while_queued_minutes", idle_minutes)
        .with("queued_minutes", queued_minutes)
        .with(
            "idle_members",
            serde_json::Value::from(idle_members.into_iter().collect::<Vec<_>>()),
        ),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scorecard::span::Rule;
    use elsecall_contract::scheduling_model::timestamp::Timestamp;

    fn member(name: &str, rows: Vec<(u64, f64, usize, u64)>) -> MemberInput {
        MemberInput {
            member: name.into(),
            load: rows
                .into_iter()
                .map(|(k, in_use, queued, saturated)| Minute {
                    at: Timestamp::from_millis(k * 60_000),
                    in_use_max: in_use,
                    interactive_queued_max: Some(queued),
                    saturated_seconds: saturated,
                    capacity: 4.0,
                    ..Minute::default()
                })
                .collect(),
            scheduler_settings: Vec::new(),
        }
    }

    #[test]
    fn an_empty_open_member_beside_a_queue_counts_and_a_closed_one_does_not() {
        let members = vec![
            member(
                "mac-mini",
                vec![
                    (0, 4.0, 2, 0),
                    (1, 4.0, 1, 0),
                    (2, 4.0, 1, 0),
                    (3, 4.0, 0, 0),
                ],
            ),
            member(
                "macbook-pro",
                vec![
                    (0, 0.0, 0, 0),
                    (1, 0.0, 0, 30),
                    (2, 1.0, 0, 0),
                    (3, 0.0, 0, 0),
                ],
            ),
        ];
        let span = Span::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(4 * 60_000),
            Rule::TraceSpan,
        );
        let mut out = BTreeMap::new();
        idle_while_queued(&members, &span, &mut out);
        let metric = &out["idle_while_queued_share"];
        assert_eq!(metric.value, Some(1.0 / 3.0));
        assert_eq!(
            metric.detail["idle_members"],
            serde_json::json!(["macbook-pro"])
        );
    }

    #[test]
    fn without_a_queue_there_is_nothing_to_measure() {
        let members = vec![member("mac-mini", vec![(0, 0.0, 0, 0)])];
        let span = Span::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(60_000),
            Rule::TraceSpan,
        );
        let mut out = BTreeMap::new();
        idle_while_queued(&members, &span, &mut out);
        assert_eq!(out["idle_while_queued_share"].value, None);
    }
}
