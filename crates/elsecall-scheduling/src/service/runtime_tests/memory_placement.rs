//! Memory admission across members: a member whose memory a request's learned
//! charge does not fit is left out of placement, by the master's own check or
//! by the member's refusal, until patience runs out.
use super::*;
use crate::{
    messages::MemberState,
    placed::{Members, OfferReply, PlacementOffer, Standing, Warmth, WorkspaceRef},
    quote::{CopyQuote, Quote, QuoteRequest},
    record::Record,
    records::Records,
};
use elsecall_contract::inspection::MemoryRoom;

const GIB: u64 = 1 << 30;
type Offered = (PlacementOffer, oneshot::Sender<OfferReply>);

/// This member, with 16 GiB of which `available` is available.
struct Memory {
    available: u64,
}
impl MachineInspector for Memory {
    fn inspect(&self) -> Result<Machine> {
        MachineBoundary.inspect()
    }
    fn sample_load(&self) -> Result<LoadSample> {
        Ok(LoadSample {
            memory_room: Some(MemoryRoom {
                total_bytes: 16 * GIB,
                available_bytes: self.available,
            }),
            ..MachineBoundary.sample_load()?
        })
    }
}

fn state(member: &str, speed: f64) -> MemberState {
    MemberState {
        member: member.into(),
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
        gate: Gate::Open,
        speed: Some(speed),
    }
}

/// A peer with a warm copy of `/repo`, `speed` times as fast as this member,
/// whose offers the test answers.
struct Peer {
    speed: f64,
    gate: Gate,
    offers: mpsc::UnboundedSender<Offered>,
}
impl Members for Peer {
    fn standing(&self) -> Standing {
        Standing {
            name: Some("caller".into()),
            master: Some("caller".into()),
            members: vec!["caller".into(), "peer".into()],
            awaiting_provisioning: Vec::new(),
        }
    }
    fn offer(&self, _: &str, offer: &PlacementOffer) -> BoxFuture<'static, Result<OfferReply>> {
        let (answer, response) = oneshot::channel();
        self.offers.send((offer.clone(), answer)).unwrap();
        Box::pin(async { Ok(response.await.unwrap()) })
    }
    fn quote(&self, _: &str, _: &QuoteRequest) -> BoxFuture<'static, Result<Quote>> {
        let state = MemberState {
            gate: self.gate,
            ..state("peer", self.speed)
        };
        Box::pin(async {
            Ok(Quote {
                state,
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
}

/// `future`'s output, failing the test rather than hanging when it never comes.
async fn within<T>(future: impl std::future::Future<Output = T>, what: &str) -> T {
    tokio::time::timeout(Duration::from_secs(5), future)
        .await
        .unwrap_or_else(|_| panic!("no {what} within 5 s"))
}

fn now() -> Timestamp {
    Timestamp::parse_rfc3339("2026-11-10T00:00:00Z").unwrap()
}

/// Three minute-long runs of "heavy job" here, each peaking at 4 GiB.
fn heavy_history(path: &Path) {
    let records = Records::open(path).unwrap();
    for n in 0..3u64 {
        let mut record: Record = serde_json::from_value(serde_json::json!({
            "run_id": format!("r-{:012x}", 0x1000 + n), "kind": "run", "label": "heavy job",
            "placement": "placeable", "urgency": {"interactive": {"hold_limit_ms": null}},
            "size": 1.0, "calling_member": "caller", "workspace_recorded": true,
            "member": "caller", "state": "ended",
            "outcome": {"kind": "exited", "exit_code": 0},
            "requested_at": "2026-11-09T00:00:00Z", "run_ms": 60_000,
            "requested_by": {"pid": 1, "started_us": 1}, "processes": [], "reacquired": 0,
            "warnings": [], "resource_use": {"peak_memory_bytes": 4 * GIB},
        }))
        .unwrap();
        record.requested_at = Timestamp::from_millis(now().millis() - (n + 10) * 60_000);
        records.save(&record).unwrap();
    }
}

fn start(
    home: &Path,
    available: u64,
    peer_speed: f64,
    peer_gate: Gate,
) -> (Arc<Scheduler>, mpsc::UnboundedReceiver<Offered>) {
    let path = home.join("records.sqlite");
    heavy_history(&path);
    let (offers, offered) = mpsc::unbounded_channel();
    let (_, exits) = mpsc::unbounded_channel();
    let (scheduler, _tasks) = Scheduler::start_with_runtime(
        &path,
        SchedulerConfiguration::default(),
        Adapters {
            machine: Arc::new(Memory { available }),
            speed: Arc::new(SpeedBoundary),
            processes: Arc::new(ProcessBoundary),
            exits,
        },
        Arc::new(Peer {
            speed: peer_speed,
            gate: peer_gate,
            offers,
        }),
        Arc::new(SyncBoundary),
        Arc::new(LoadLog::open(&home.join("load.sqlite")).unwrap()),
        Runtime {
            clock: Arc::new(VirtualClock::new(now())),
            ids: Arc::new(IdBoundary(AtomicU64::new(1))),
            driving: Driving::Controlled,
        },
    )
    .unwrap();
    scheduler.tick().unwrap();
    scheduler.observe_speed(1.0);
    (scheduler, offered)
}

fn heavy() -> AdmissionRequest {
    let mut r = request(1000, 1_200_000);
    r.label = Some("heavy job".into());
    r.placement = Placement::Placeable;
    r.workspace = Some(WorkspaceRef {
        root: "/repo".into(),
        common_dir: "/repo/.git".into(),
    });
    r
}

fn accepted() -> OfferReply {
    OfferReply::Accepted {
        workload_contract: None,
        state: state("peer", 1.0),
        copy: "/copy".into(),
        location: "mapped".into(),
        warmth: Some(Warmth::Warm),
    }
}

fn why_left_out(scheduler: &Scheduler, id: &RunId, member: &str) -> String {
    let decision = scheduler.record(id).unwrap().decision.unwrap();
    let candidate = decision
        .candidates
        .iter()
        .find(|c| c.member == member)
        .unwrap();
    candidate.why.clone()
}

#[tokio::test(start_paused = true)]
async fn work_whose_memory_does_not_fit_the_master_goes_to_a_member_it_fits() {
    let home = tempfile::tempdir().unwrap();
    // 2 GiB available of 16: after the 0.8 GiB reserve, no room for 4 GiB.
    let (scheduler, mut offers) = start(home.path(), 2 * GIB, 1.0, Gate::Open);
    // Unmeasured work is never held for memory, however tight it is.
    let local = scheduler
        .request(100, request(1000, 600_000))
        .await
        .unwrap();
    assert_eq!(local.member, "caller");

    let heavy = tokio::spawn({
        let scheduler = scheduler.clone();
        async move { scheduler.request(101, heavy()).await }
    });
    let (offer, response) = within(offers.recv(), "an offer to the peer").await.unwrap();
    assert_eq!(offer.label.as_deref(), Some("heavy job"));
    assert!(!offer.memory_patience_spent);
    response.send(accepted()).unwrap();
    let grant = within(heavy, "the grant").await.unwrap().unwrap();
    assert_eq!(grant.member, "peer", "an idle equal peer takes it");
    let why = why_left_out(&scheduler, &grant.run_id, "caller");
    assert!(
        why.contains("Its memory does not fit") && why.contains("is free beyond"),
        "{why}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_member_that_refuses_work_for_memory_is_left_out_and_the_work_starts_elsewhere() {
    let home = tempfile::tempdir().unwrap();
    // Plenty here, but the peer is twice as fast, so it is tried first.
    let (scheduler, mut offers) = start(home.path(), 12 * GIB, 2.0, Gate::Open);
    let heavy = tokio::spawn({
        let scheduler = scheduler.clone();
        async move { scheduler.request(101, heavy()).await }
    });
    let (offer, response) = within(offers.recv(), "an offer to the peer").await.unwrap();
    response
        .send(OfferReply::Busy {
            state: state("peer", 2.0),
            report: Failure::new("fleet_busy", "Its memory does not fit.", "Retry."),
            memory: Some("it is expected to need 9.9 GiB of memory and 1.0 GiB is free".into()),
        })
        .unwrap();
    // Let the refusal land, then reconsider as the service does every second.
    within(
        async {
            while !matches!(
                scheduler.book().entries[&offer.run_id].phase,
                Phase::Placing(ref placing) if placing.refusal.is_some()
            ) {
                tokio::task::yield_now().await;
            }
        },
        "the refusal",
    )
    .await;
    scheduler.reconsider_waiting().await;
    let grant = within(heavy, "the grant").await.unwrap().unwrap();
    assert_eq!(grant.member, "caller");
    let why = why_left_out(&scheduler, &grant.run_id, "peer");
    assert!(
        why.contains("Its memory does not fit: it is expected to need 9.9 GiB"),
        "{why}"
    );
    assert!(
        offers.try_recv().is_err(),
        "the refusing member is not asked again"
    );
}

#[tokio::test(start_paused = true)]
async fn a_host_refuses_placed_work_its_memory_does_not_fit_until_the_master_runs_out_of_patience()
{
    let home = tempfile::tempdir().unwrap();
    let (host, _) = start(home.path(), 2 * GIB, 1.0, Gate::Open);
    host.request(100, request(1000, 600_000)).await.unwrap();
    let offer = |n: u64, patience_spent: bool| PlacementOffer {
        run_id: RunId::parse(&format!("r-{:012x}", 0x2000 + n)).unwrap(),
        size: Cores::ONE,
        label: Some("heavy job".into()),
        workload: None,
        workspace: Some(WorkspaceRef {
            root: "/repo".into(),
            common_dir: "/repo/.git".into(),
        }),
        start_within_ms: 10_000,
        deferred: None,
        size_basis: None,
        expected_run_ms: None,
        memory_patience_spent: patience_spent,
    };
    let reply = |offer: &PlacementOffer| {
        host.accept_placed("caller", offer, true, "/copy", "mapped", None)
            .unwrap()
    };
    match reply(&offer(1, false)) {
        OfferReply::Busy {
            memory: Some(why), ..
        } => assert!(why.starts_with("it is expected to need"), "{why}"),
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        reply(&offer(2, true)),
        OfferReply::Accepted { .. }
    ));
}

#[tokio::test(start_paused = true)]
async fn work_that_fits_no_member_waits_in_the_masters_queue_until_its_patience_runs_out() {
    let home = tempfile::tempdir().unwrap();
    let saturated = Gate::Saturated {
        cpu_utilization: 0.99,
        outside_utilization: 0.9,
        load_per_cpu: None,
    };
    let (scheduler, _offers) = start(home.path(), 2 * GIB, 1.0, saturated);
    scheduler
        .request(100, request(1000, 1_200_000))
        .await
        .unwrap();
    let heavy = tokio::spawn({
        let scheduler = scheduler.clone();
        async move { scheduler.request(101, heavy()).await }
    });
    let id = RunId::parse("r-000000000002").unwrap();
    within(
        async {
            while !matches!(
                scheduler.book().entries.get(&id).map(|e| &e.phase),
                Some(Phase::Waiting(_))
            ) {
                tokio::task::yield_now().await;
            }
        },
        "the request in this member's queue",
    )
    .await;
    scheduler.tick().unwrap();
    assert!(!heavy.is_finished(), "its memory does not fit yet");

    tokio::time::advance(crate::memory_charge::PATIENCE).await;
    scheduler.tick().unwrap();
    let grant = within(heavy, "the grant").await.unwrap().unwrap();
    assert_eq!(grant.member, "caller");
}

#[tokio::test(start_paused = true)]
async fn offers_say_when_work_has_waited_out_its_memory_patience() {
    let home = tempfile::tempdir().unwrap();
    let (scheduler, mut offers) = start(home.path(), 2 * GIB, 1.0, Gate::Open);
    scheduler
        .request(100, request(1000, 1_200_000))
        .await
        .unwrap();
    let requested = scheduler.clock.now();
    let heavy = tokio::spawn({
        let scheduler = scheduler.clone();
        async move { scheduler.request(101, heavy()).await }
    });
    let refusals = loop {
        let (offer, response) = within(offers.recv(), "an offer to the peer").await.unwrap();
        let waited = scheduler.clock.now().since(requested);
        if offer.memory_patience_spent {
            assert!(waited >= crate::memory_charge::PATIENCE, "{waited:?}");
            response.send(accepted()).unwrap();
            break waited;
        }
        assert!(waited < crate::memory_charge::PATIENCE, "{waited:?}");
        response
            .send(OfferReply::Busy {
                state: state("peer", 1.0),
                report: Failure::new("fleet_busy", "Its memory does not fit.", "Retry."),
                memory: Some("it is expected to need 9.9 GiB of memory".into()),
            })
            .unwrap();
    };
    assert!(refusals >= crate::memory_charge::PATIENCE);
    let grant = within(heavy, "the grant").await.unwrap().unwrap();
    assert_eq!(grant.member, "peer");
}

#[tokio::test(start_paused = true)]
async fn work_that_fits_but_leaves_the_caller_little_memory_goes_to_a_roomier_peer() {
    let home = tempfile::tempdir().unwrap();
    // The 4 GiB it usually needs fit the 7 GiB available here, and leave 3 of 16.
    let (scheduler, mut offers) = start(home.path(), 7 * GIB, 1.0, Gate::Open);
    let heavy = tokio::spawn({
        let scheduler = scheduler.clone();
        async move { scheduler.request(101, heavy()).await }
    });
    let (offer, response) = within(offers.recv(), "an offer to the peer").await.unwrap();
    response.send(accepted()).unwrap();
    let grant = within(heavy, "the grant").await.unwrap().unwrap();
    assert_eq!(grant.member, "peer");
    let decision = scheduler.record(&offer.run_id).unwrap().decision.unwrap();
    let caller = decision
        .candidates
        .iter()
        .find(|c| c.member == "caller")
        .unwrap();
    let strain = caller.estimate.as_ref().unwrap().strain.unwrap();
    assert_eq!(strain.memory_room, Some(0.188), "{}", caller.why);

    // What it held there comes back with its exit, for the next placement.
    let report = crate::placed::PlacedReport {
        peak_memory_bytes: Some(6 * GIB),
        ..Default::default()
    };
    scheduler.placed_report(101, &offer.run_id, report).unwrap();
    let ended = crate::messages::RunEnded::Exited {
        exit_code: 0,
        cpu_ms: None,
        run_phases: None,
        plan_observation: None,
    };
    scheduler.run_ended(101, &offer.run_id, ended).unwrap();
    let peaks = scheduler.label_peaks(Some("heavy job"));
    assert!(
        peaks
            .iter()
            .any(|p| p.member == "peer" && p.bytes == 6 * GIB && p.succeeded),
        "{peaks:?}"
    );
    // Admission here still charges only what runs here reached.
    let charge = scheduler.charge_for(16 * GIB, Some("heavy job")).unwrap();
    assert_eq!(charge.bytes, 4 * GIB + 4 * GIB / 10);
}
