//! How long a request that needs an iOS runtime waits for members to say
//! whether they have it: a slow answer is not a missing runtime, and a member
//! that never answers does not use up the hold limit of one that has.
use super::*;
use crate::{
    messages::MemberState,
    placed::{Members, OfferReply, PlacementOffer, Standing, Warmth, WorkspaceRef},
    quote::{CopyQuote, Quote, QuoteRequest},
};
use elsecall_contract::scheduling_model::request::IosRuntime;
use tokio::time::Instant;

const NEVER: Duration = Duration::from_secs(3600);

/// A member, and how it answers.
#[derive(Clone, Copy)]
struct Member {
    name: &'static str,
    /// How long its inventory takes, and whether it has the runtime.
    inventory: (Duration, bool),
    gate: Gate,
    quote_after: Duration,
}

/// An idle member whose inventory answers after `ms`.
fn member(name: &'static str, ms: u64, installed: bool) -> Member {
    Member {
        name,
        inventory: (Duration::from_millis(ms), installed),
        gate: Gate::Open,
        quote_after: Duration::ZERO,
    }
}

impl Member {
    fn silent(name: &'static str) -> Self {
        Self {
            inventory: (NEVER, true),
            ..member(name, 0, true)
        }
    }
    fn saturated(self) -> Self {
        let gate = Gate::Saturated {
            cpu_utilization: 0.99,
            outside_utilization: 0.99,
            load_per_cpu: None,
        };
        Self { gate, ..self }
    }
    fn state(&self) -> MemberState {
        MemberState {
            member: self.name.into(),
            capacity: Capacity::of(
                CoreCounts {
                    performance: 2,
                    efficiency: 0,
                },
                Cores::ZERO,
            ),
            in_use: Cores::ZERO,
            free: Cores::from_millis(2000),
            queued: Default::default(),
            load: None,
            gate: self.gate,
            speed: Some(1.0),
        }
    }
}

/// The caller first, then peers that have a warm copy of `/repo`.
struct Fleet(Vec<Member>);

impl Fleet {
    fn member(&self, name: &str) -> Member {
        *self.0.iter().find(|m| m.name == name).unwrap()
    }
}

impl Members for Fleet {
    fn standing(&self) -> Standing {
        Standing {
            name: Some(self.0[0].name.into()),
            master: Some(self.0[0].name.into()),
            members: self.0.iter().map(|m| m.name.into()).collect(),
            awaiting_provisioning: Vec::new(),
        }
    }
    fn offer(&self, name: &str, _: &PlacementOffer) -> BoxFuture<'static, Result<OfferReply>> {
        let state = self.member(name).state();
        Box::pin(async {
            Ok(OfferReply::Accepted {
                workload_contract: None,
                state,
                copy: "/copy".into(),
                location: "mapped".into(),
                warmth: Some(Warmth::Warm),
            })
        })
    }
    fn quote(&self, name: &str, _: &QuoteRequest) -> BoxFuture<'static, Result<Quote>> {
        let member = self.member(name);
        Box::pin(async move {
            tokio::time::sleep(member.quote_after).await;
            Ok(Quote {
                state: member.state(),
                utilization: Some(0.0),
                outside_utilization: None,
                memory_growth_bytes: None,
                holding: Vec::new(),
                waiting: Vec::new(),
                copies: vec![CopyQuote {
                    workspace: "/repo".into(),
                    warmth: Warmth::Warm,
                    busy: false,
                    unavailable: false,
                }],
                admission: None,
            })
        })
    }
    fn has_ios_runtime(
        &self,
        name: &str,
        _: bool,
        _: &IosRuntime,
    ) -> BoxFuture<'static, Result<bool>> {
        let (after, installed) = self.member(name).inventory;
        Box::pin(async move {
            tokio::time::sleep(after).await;
            Ok(installed)
        })
    }
}

/// What a request for the runtime got within `hold_ms`, how long that took, and
/// why.
async fn asked(
    hold_ms: u64,
    members: Vec<Member>,
) -> (std::result::Result<String, String>, Duration, String) {
    let home = tempfile::tempdir().unwrap();
    let (_, exits) = mpsc::unbounded_channel();
    let mut configuration = SchedulerConfiguration::default();
    // So the hold limit is all for the inventories.
    configuration.parameters.placement.sync_prior_warm = Duration::ZERO;
    let (scheduler, _tasks) = Scheduler::start_with_runtime(
        &home.path().join("records.sqlite"),
        configuration,
        Adapters {
            machine: Arc::new(MachineBoundary),
            speed: Arc::new(SpeedBoundary),
            processes: Arc::new(ProcessBoundary),
            exits,
        },
        Arc::new(Fleet(members)),
        Arc::new(SyncBoundary),
        Arc::new(LoadLog::open(&home.path().join("load.sqlite")).unwrap()),
        Runtime {
            clock: Arc::new(VirtualClock::new(Timestamp::from_millis(1_000))),
            ids: Arc::new(IdBoundary(AtomicU64::new(1))),
            driving: Driving::Controlled,
        },
    )
    .unwrap();
    scheduler.tick().unwrap();
    scheduler.observe_speed(1.0);
    let mut wanted = request(1000, hold_ms);
    wanted.placement = Placement::Placeable;
    wanted.ios_runtime = Some(IosRuntime {
        version: "26.2".into(),
        build: None,
    });
    wanted.workspace = Some(WorkspaceRef {
        root: "/repo".into(),
        common_dir: "/repo/.git".into(),
    });
    let start = Instant::now();
    let result = scheduler.request(100, wanted).await;
    let took = start.elapsed();
    let id = RunId::parse("r-000000000001").unwrap();
    let reason = scheduler
        .record(&id)
        .unwrap()
        .decision
        .map(|decision| decision.reason)
        .unwrap_or_default();
    (
        result
            .map(|grant| grant.member)
            .map_err(|failure| failure.code),
        took,
        reason,
    )
}

fn millis(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

#[tokio::test(start_paused = true)]
async fn a_busy_member_slow_to_confirm_the_runtime_is_busy_and_not_without_it() {
    let (result, took, reason) = asked(
        1_000,
        vec![
            member("caller", 10, false),
            member("peer", 400, true).saturated(),
        ],
    )
    .await;
    assert_eq!(result, Err("fleet_busy".into()), "{reason}");
    assert_eq!(took, millis(1_000));
    assert!(
        reason.contains("caller: It lacks the required iOS 26.2"),
        "{reason}"
    );
}

#[tokio::test(start_paused = true)]
async fn an_idle_member_slow_to_confirm_the_runtime_takes_the_run() {
    let (result, took, reason) = asked(
        1_000,
        vec![Member::silent("caller"), member("peer", 400, true)],
    )
    .await;
    assert_eq!(result, Ok("peer".into()), "{reason}");
    assert!(took < millis(1_000), "{took:?}");
    assert!(
        reason.contains("caller was left out: its inventory could not verify"),
        "{reason}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_member_that_confirms_just_after_a_late_first_one_is_still_considered() {
    let (result, _, reason) = asked(
        1_000,
        vec![
            member("caller", 10, false),
            member("busy", 400, true).saturated(),
            member("idle", 450, true),
        ],
    )
    .await;
    assert_eq!(result, Ok("idle".into()), "{reason}");
}

#[tokio::test(start_paused = true)]
async fn a_silent_member_takes_a_quarter_of_the_time_left_from_one_that_confirmed() {
    let (result, took, reason) = asked(
        1_000,
        vec![Member::silent("caller"), member("peer", 10, true)],
    )
    .await;
    assert_eq!(result, Ok("peer".into()), "{reason}");
    // 10 ms, a quarter of the 990 ms left, then the check before dispatch.
    assert!((millis(265)..=millis(270)).contains(&took), "{took:?}");
}

#[tokio::test(start_paused = true)]
async fn a_long_hold_limit_does_not_wait_long_for_a_silent_member() {
    let (result, took, reason) = asked(
        600_000,
        vec![Member::silent("caller"), member("peer", 10, true)],
    )
    .await;
    assert_eq!(result, Ok("peer".into()), "{reason}");
    assert_eq!(took, millis(3_010));

    let (result, took, _) = asked(
        600_000,
        vec![member("caller", 10, false), Member::silent("peer")],
    )
    .await;
    assert_eq!(result, Err("runtime_unavailable".into()));
    assert_eq!(took, millis(3_000));
}

#[tokio::test(start_paused = true)]
async fn a_late_confirmation_and_a_silent_quote_end_by_the_hold_limit() {
    let (result, took, reason) = asked(
        1_000,
        vec![
            member("caller", 10, false),
            Member {
                quote_after: NEVER,
                ..member("peer", 900, true)
            },
        ],
    )
    .await;
    assert_eq!(result, Err("fleet_busy".into()), "{reason}");
    assert_eq!(took, millis(1_000));
}

#[tokio::test(start_paused = true)]
async fn a_runtime_no_member_confirms_is_unavailable_by_the_hold_limit() {
    let (result, took, _) = asked(
        1_000,
        vec![member("caller", 10, false), Member::silent("peer")],
    )
    .await;
    assert_eq!(result, Err("runtime_unavailable".into()));
    assert_eq!(took, millis(1_000));

    // Every member said no: there is nothing to wait for.
    let (result, took, _) = asked(
        1_000,
        vec![member("caller", 10, false), member("peer", 20, false)],
    )
    .await;
    assert_eq!(result, Err("runtime_unavailable".into()));
    assert_eq!(took, millis(20));
}
