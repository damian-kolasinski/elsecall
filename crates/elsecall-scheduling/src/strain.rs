//! What a member's lack of room adds to the cost of placing work on it.
//!
//! An expected completion says how soon one request ends. It leaves out what the
//! request does to its member: with few idle cores or little memory left, the next
//! build or a memory spike overloads the member and slows everything on it, while
//! another member sits idle. Placement therefore weighs a candidate's sync and run
//! by its **strain**:
//!
//! `1 + strain_weight × (short of cpu_headroom + short of memory_headroom)`
//!
//! where each shortage runs from 0, with the headroom still free once the request
//! runs there, to 1 with nothing free. Expected completions stay what they are; only
//! the choice between members sees the strain.
//!
//! Strain chooses between members that can start the request now. It is no reason
//! to queue for a roomier one: a member the request would wait for weighs at least
//! as much as the least strained that could start it now, so it wins only by
//! completing earlier.
//!
//! Outside load is averaged over a minute (see `load`), as work placed now
//! runs for minutes: a three-second lull in outside work is not room.
//!
//! Pure, and derived only from what scoring records.
use crate::{parameters::Placement, placement::Observation};
use elsecall_contract::scheduling_model::capacity::Cores;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// How much a candidate's sync and run weigh for the room it would be left with.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Strain {
    pub factor: f64,
    /// The share of its weighted cores left idle with the request running, when
    /// that is short of the headroom.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_room: Option<f64>,
    /// The share of its memory left available with the request and its running
    /// work at their expected peaks, when that is short of the headroom.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_room: Option<f64>,
}

impl Strain {
    /// The strain of running `size` on the member after `wait`; `None` when it
    /// keeps its headroom, or placement does not weigh strain.
    pub(crate) fn of(
        observation: &Observation,
        size: Cores,
        wait: Duration,
        parameters: &Placement,
    ) -> Option<Self> {
        let short = |room: Option<f64>, headroom: f64| {
            let room = thousandths(room?.clamp(0.0, 1.0));
            (room < headroom).then(|| (room, (headroom - room) / headroom))
        };
        let cpu = short(
            cpu_room(observation, size, wait, parameters),
            parameters.cpu_headroom,
        );
        let memory = short(observation.memory_left, parameters.memory_headroom);
        let shortage = cpu.map_or(0.0, |(_, s)| s) + memory.map_or(0.0, |(_, s)| s);
        let factor = thousandths(1.0 + parameters.strain_weight * shortage);
        (factor > 1.0).then_some(Self {
            factor,
            cpu_room: cpu.map(|(room, _)| room),
            memory_room: memory.map(|(room, _)| room),
        })
    }

    /// `strain` of a member the request would wait for, when another could start
    /// it now at a weight of `now`: at least that.
    pub(crate) fn waiting(strain: Option<Self>, now: f64) -> Option<Self> {
        let own = strain.map_or(1.0, |strain| strain.factor);
        if own >= now {
            return strain;
        }
        Some(Self {
            factor: now,
            cpu_room: strain.and_then(|strain| strain.cpu_room),
            memory_room: strain.and_then(|strain| strain.memory_room),
        })
    }

    /// Why it weighs, as the end of a candidate's sentence.
    pub(crate) fn text(&self) -> String {
        let percent = |share: f64| format!("{:.0}%", share * 100.0);
        let left: Vec<String> = [
            self.cpu_room
                .map(|r| format!("{} of its cores", percent(r))),
            self.memory_room
                .map(|r| format!("{} of its memory", percent(r))),
        ]
        .into_iter()
        .flatten()
        .collect();
        if left.is_empty() {
            return format!(
                ", weighed {:.1}× as another member could start it now",
                self.factor
            );
        }
        format!(
            ", weighed {:.1}× as it would leave {} free",
            self.factor,
            left.join(" and ")
        )
    }
}

/// Whole thousandths, which read back from a record as they were written.
fn thousandths(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

/// The share of the member's weighted cores left idle once the request runs.
fn cpu_room(
    observation: &Observation,
    size: Cores,
    wait: Duration,
    parameters: &Placement,
) -> Option<f64> {
    let capacity = observation.state.capacity;
    let weighted = capacity.weighted_cores.as_f64();
    if weighted <= 0.0 {
        return None;
    }
    let in_use = observation.state.in_use.as_f64();
    let outside = observation.outside.or_else(|| {
        // Not reported: what the load gate's window leaves unexplained.
        observation
            .utilization
            .map(|u| (u - in_use / weighted).max(0.0))
    })?;
    let still_running = if wait.is_zero() {
        in_use
    } else {
        observation
            .holding
            .iter()
            .filter(|held| held.holds_for(parameters) > wait)
            .map(|held| held.size.as_f64())
            .sum()
    };
    // Requests ahead start first, also when there is room for all at once.
    let ahead: f64 = observation.ahead.iter().map(|a| a.size.as_f64()).sum();
    let ours = (still_running + ahead)
        .min(capacity.capacity.as_f64() - size.as_f64())
        .max(0.0);
    Some(1.0 - outside - (ours + size.as_f64()) / weighted)
}

/// The share of a member's memory left once requests that need `needs` and
/// the `growth` its running work has yet to show are taken from what is available.
pub(crate) fn memory_left(
    room: Option<elsecall_contract::inspection::MemoryRoom>,
    growth: u64,
    needs: u64,
) -> Option<f64> {
    let room = room.filter(|room| room.total_bytes > 0)?;
    let left = room
        .available_bytes
        .saturating_sub(growth)
        .saturating_sub(needs);
    Some((left as f64 / room.total_bytes as f64).min(1.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        parameters::Parameters,
        placement::{Copy, Source, Verdict, Wanted, decide, tests::*},
    };
    use elsecall_contract::inspection::MemoryRoom;

    const GIB: u64 = 1 << 30;

    fn secs(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    /// A member whose own runs of the label take `run` seconds, with `outside` of
    /// it busy with other work and `memory` of it left with the request there.
    fn member_with(
        name: &str,
        caller: bool,
        run: u64,
        outside: f64,
        memory: Option<f64>,
    ) -> Observation {
        let copy = if caller { Copy::Caller } else { warm() };
        let mut observation = member(name, caller, 10.0, 1.0, copy);
        observation.outside = Some(outside);
        observation.memory_left = memory;
        observation.learned.warm_run = Some(crate::placement::LearnedTime {
            time: secs(run),
            source: Source::MemberRuns { samples: 5 },
        });
        observation
    }

    fn place(observations: Vec<Observation>, size: f64, parameters: &Placement) -> Verdict {
        let wanted = Wanted {
            deferrable: true,
            size: Cores::from_f64(size).unwrap(),
            hold_left: secs(3600),
            parameters,
        };
        decide(observations, Vec::new(), &wanted)
    }

    fn without_strain() -> Placement {
        Placement {
            strain_weight: 0.0,
            keep_local_margin_max: Duration::ZERO,
            ..defaults()
        }
    }

    #[test]
    fn long_memory_heavy_work_leaves_a_crowded_caller_for_an_idle_slower_member() {
        // The shape of the longest overloads: a 45-minute background job, whose
        // peak leaves the busy caller a tenth of its memory, while another
        // member with a warm copy, a little slower, does nothing.
        let fleet = || {
            vec![
                member_with("mini", true, 2700, 0.4, Some(0.1)),
                member_with("pro", false, 3000, 0.0, Some(0.6)),
            ]
        };
        let before = place(fleet(), 3.0, &without_strain());
        assert_eq!(before.winner.as_deref(), Some("mini"), "{}", before.reason);

        let now = place(fleet(), 3.0, &defaults());
        assert_eq!(now.winner.as_deref(), Some("pro"), "{}", now.reason);
        let mini = now.scored("mini").unwrap();
        // 0.3 of its cores and 0.1 of its memory left: short by 0.4 and 0.667.
        let strain = mini.estimate.strain.unwrap();
        assert_eq!(strain.cpu_room, Some(0.3));
        assert_eq!(strain.memory_room, Some(0.1));
        assert_eq!(strain.factor, 2.067);
        assert_eq!(
            mini.estimate.completion_seconds,
            Some(secs(2700)),
            "what is expected of it stays what it is"
        );
        assert!(
            mini.why.contains(
                "weighed 2.1× as it would leave 30% of its cores and 10% of its memory free"
            ),
            "{}",
            mini.why
        );
        assert_eq!(now.scored("pro").unwrap().estimate.strain, None);
        assert!(now.reason.contains("is the best place"), "{}", now.reason);
    }

    #[test]
    fn work_stays_on_a_caller_with_room_and_between_equally_crowded_members() {
        for (outside, memory) in [(0.0, 0.6), (0.6, 0.1)] {
            let verdict = place(
                vec![
                    member_with("mini", true, 60, outside, Some(memory)),
                    member_with("pro", false, 60, outside, Some(memory)),
                ],
                2.0,
                &defaults(),
            );
            assert_eq!(
                verdict.winner.as_deref(),
                Some("mini"),
                "{}",
                verdict.reason
            );
        }
    }

    #[test]
    fn strain_never_queues_work_that_could_start_now_behind_another_member() {
        // The caller has the five idle cores this needs; pro is roomier, but full
        // for five more minutes.
        let fleet = |held: u64| {
            let mut pro = member("pro", false, 0.0, 1.0, warm());
            pro.outside = Some(0.0);
            pro.holding = vec![crate::placement::Held {
                size: Cores::from_millis(10_000),
                elapsed: None,
                expectation: crate::placement::Expectation::Member {
                    remaining: secs(held),
                },
            }];
            pro.learned.warm_run = Some(crate::placement::LearnedTime {
                time: secs(600),
                source: Source::MemberRuns { samples: 5 },
            });
            vec![member_with("mini", true, 600, 0.5, None), pro]
        };
        let parameters = defaults();
        let wanted = Wanted {
            deferrable: false,
            size: Cores::from_millis(4000),
            hold_left: secs(3600),
            parameters: &parameters,
        };
        let verdict = decide(fleet(300), Vec::new(), &wanted);
        assert_eq!(
            verdict.winner.as_deref(),
            Some("mini"),
            "{}",
            verdict.reason
        );
        let pro = verdict.scored("pro").unwrap();
        assert_eq!(
            pro.estimate.strain.unwrap().factor,
            verdict
                .scored("mini")
                .unwrap()
                .estimate
                .strain
                .unwrap()
                .factor
        );
        assert!(
            pro.why
                .ends_with("weighed 1.8× as another member could start it now."),
            "{}",
            pro.why
        );
    }

    #[test]
    fn a_member_that_reports_no_memory_is_weighed_by_its_cores_alone() {
        let parameters = defaults();
        let size = Cores::from_millis(2000);
        let strain = |observation: &Observation, wait: u64| {
            Strain::of(observation, size, secs(wait), &parameters)
        };
        let unknown = member_with("pro", false, 60, 0.6, None);
        let strained = strain(&unknown, 0).unwrap();
        assert_eq!((strained.cpu_room, strained.memory_room), (Some(0.2), None));
        // Requests ahead that all fit beside it take their cores first.
        let mut offered = member_with("pro", false, 60, 0.0, None);
        assert_eq!(strain(&offered, 0), None);
        offered.ahead = vec![
            crate::placement::Ahead {
                size: Cores::from_millis(4000),
                run: None,
            };
            2
        ];
        assert_eq!(strain(&offered, 0).unwrap().cpu_room, Some(0.0));
        // An earlier version reports no minute of outside load: the gate's
        // window stands in, less what the grants hold.
        let mut earlier = member("pro", false, 6.0, 1.0, warm());
        assert_eq!(strain(&earlier, 0).unwrap().cpu_room, Some(0.4));
        earlier.utilization = None;
        assert_eq!(strain(&earlier, 0), None, "unknown load weighs nothing");
    }

    #[test]
    fn work_that_ends_before_the_request_starts_takes_no_room_from_it() {
        let parameters = defaults();
        let mut busy = member("pro", false, 2.0, 1.0, warm());
        busy.outside = Some(0.0);
        let size = Cores::from_millis(4000);
        // Its 8 cores of work end after 100 s.
        let after = Strain::of(&busy, size, secs(100), &parameters);
        assert_eq!(after, None, "6 of its 10 cores stay idle");
        let during = Strain::of(&busy, size, secs(50), &parameters).unwrap();
        assert_eq!(during.cpu_room, Some(0.0));
        assert_eq!(during.factor, 2.0);
    }

    #[test]
    fn no_weight_or_headroom_weighs_nothing() {
        let crowded = member_with("mini", true, 60, 1.0, Some(0.0));
        let size = Cores::ONE;
        let of = |parameters: &Placement| Strain::of(&crowded, size, Duration::ZERO, parameters);
        assert_eq!(of(&defaults()).unwrap().factor, 3.0);
        assert_eq!(of(&without_strain()), None);
        let headless = Placement {
            cpu_headroom: 0.0,
            memory_headroom: 0.0,
            ..defaults()
        };
        assert_eq!(of(&headless), None);
        assert_eq!(Parameters::default().placement.strain_weight, 1.0);
    }

    #[test]
    fn memory_left_counts_growth_still_to_come_and_what_the_request_needs() {
        let room = Some(MemoryRoom {
            total_bytes: 64 * GIB,
            available_bytes: 32 * GIB,
        });
        assert_eq!(memory_left(room, 0, 0), Some(0.5));
        assert_eq!(memory_left(room, 8 * GIB, 16 * GIB), Some(0.125));
        assert_eq!(memory_left(room, u64::MAX, 1), Some(0.0));
        assert_eq!(memory_left(None, 0, 0), None);
    }
}
