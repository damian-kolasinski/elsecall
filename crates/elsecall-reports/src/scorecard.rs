//! How well the fleet kept its machines from overload and spread its work over
//! a period, as numbers that can be compared with an earlier period.
mod balance;
pub mod baseline;
pub mod comparison;
pub mod input;
mod load_metrics;
pub mod metric;
mod run_metrics;
pub mod span;

use crate::scorecard::input::Input;
use crate::scorecard::load_metrics::{LoadCounts, Minutes};
use crate::scorecard::metric::Metric;
use crate::scorecard::run_metrics::RunCounts;
use crate::scorecard::span::Span;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub type Metrics = BTreeMap<String, Metric>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Scorecard {
    pub window: Span,
    pub members: Vec<String>,
    pub fleet: Metrics,
    pub per_member: BTreeMap<String, Metrics>,
}

/// Scores `input` over `span`. Synthetic rehearsal work is left out.
pub fn score(input: &Input, span: Span) -> Scorecard {
    let requests: Vec<_> = input.requests.iter().filter(|r| !r.synthetic).collect();
    let mut fleet_load = LoadCounts::default();
    let mut fleet_runs = RunCounts::default();
    let mut per_member = BTreeMap::new();
    for member in &input.members {
        let minutes = Minutes::of(&member.load);
        let ran_here: Vec<_> = requests
            .iter()
            .copied()
            .filter(|r| r.member.as_deref() == Some(member.member.as_str()))
            .collect();
        let starts: Vec<_> = ran_here
            .iter()
            .filter(|r| !r.nested)
            .filter_map(|r| r.started_at())
            .collect();
        let load = LoadCounts::of(&minutes, &member.load, &span, &starts);
        let runs = RunCounts::of(&ran_here, &minutes, &span);
        let mut metrics = Metrics::new();
        load.metrics(&mut metrics);
        runs.metrics(&mut metrics);
        fleet_load.add(&load);
        fleet_runs.add(&runs);
        per_member.insert(member.member.clone(), metrics);
    }
    let mut fleet = Metrics::new();
    fleet_load.metrics(&mut fleet);
    fleet_runs.metrics(&mut fleet);
    run_metrics::fleet_busy(&requests, &span, &mut fleet);
    balance::idle_while_queued(&input.members, &span, &mut fleet);
    Scorecard {
        window: span,
        members: input.members.iter().map(|m| m.member.clone()).collect(),
        fleet,
        per_member,
    }
}
