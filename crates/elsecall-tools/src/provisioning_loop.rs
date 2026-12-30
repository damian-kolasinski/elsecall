//! The master's provisioning loop: every minute it reads each member's drift
//! signal ([`crate::drift`]), and plans and applies the members whose plan's
//! inputs changed, that are new, whose apply finished, that someone asked for,
//! or whose last plan could not read something ([`missed`]). A member awaiting provisioning whose plan comes out complete is marked
//! ready. See `docs/fleet-provisioning.md`, "Delivery 6".
//!
//! The loop installs nothing `tools apply` would not: it plans as `tools plan`
//! does and sends each member its plan's steps, holding back failed steps only
//! a person can unblock, and those whose retry is not due ([`decision`]).
//! Installs are admitted work on each member. Nothing is ever uninstalled, and
//! the master itself, which every member is kept in step with, is never
//! applied to.
mod backoff;
pub(crate) mod decision;
mod missed;
pub(crate) mod report;
mod service_log;
mod timing;
pub(crate) mod tracking;

use crate::{
    apply_dispatch,
    drift::{self, ApplySeen, Drift, Signal},
    install::{Applier, request::InstallStep},
    plan::document::Document,
    plan_api::{self, Planning, Reach},
};
use decision::{Act, Holds};
use elsecall_contract::{
    failure::{Failure, Result},
    scheduling_model::timestamp::Timestamp,
};
use elsecall_fleet::fleet::Fleet;
use elsecall_peers::{
    peer_client,
    roster::{MemberName, Readiness},
};
use hyper::Method;
use missed::Missed;
use serde_json::json;
use service_log::Stage;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use timing::Timing;
use tokio::{sync::Notify, time::Instant};
use tracking::{Lack, Look, Members, Planned, Ready, Trigger};

/// How long a member may take to answer its signal.
const SIGNAL_TIMEOUT: Duration = Duration::from_secs(10);
/// How often the loop looks while an apply runs, so a member is checked, and
/// marked ready, seconds after its last step rather than a minute.
const FOLLOWING_AN_APPLY: Duration = Duration::from_secs(5);

pub struct ProvisioningLoop {
    planning: Planning,
    applier: Arc<Applier>,
    drift: Arc<Drift>,
    timing: Timing,
    shared: Mutex<Shared>,
    wake: Notify,
}

#[derive(Default)]
struct Shared {
    /// The master, when this member is it.
    master: Option<MemberName>,
    members: Members,
}

impl ProvisioningLoop {
    pub fn new(planning: Planning, applier: Arc<Applier>, drift: Arc<Drift>) -> Arc<Self> {
        Arc::new(Self {
            planning,
            applier,
            drift,
            timing: timing(),
            shared: Mutex::new(Shared::default()),
            wake: Notify::new(),
        })
    }

    /// Follows the fleet until the returned task is aborted.
    pub fn start(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let following = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                following.tick().await;
                let applying = following
                    .lock()
                    .members
                    .0
                    .values()
                    .any(tracking::Tracked::applying);
                let wait = if applying {
                    following.timing.poll.min(FOLLOWING_AN_APPLY)
                } else {
                    following.timing.poll
                };
                tokio::select! {
                    () = tokio::time::sleep(wait) => {}
                    () = following.wake.notified() => {}
                }
            }
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Marks `member` due now, as `elsecall tools provision` asks.
    pub(crate) fn ask(&self, member: &str) -> Result<report::Report> {
        let fleet = self.planning.fleet()?;
        let (master, members) = master_and_members(&fleet)?;
        let name = find(member, &members)?;
        if name == master {
            return Err(Failure::new(
                "invalid_request",
                format!(
                    "{master} is the master: every member is kept in step with it, so it is never provisioned."
                ),
                format!("Run elsecall tools apply --member {master} to install its own plan."),
            ));
        }
        {
            let mut shared = self.lock();
            shared.master = Some(master);
            shared
                .members
                .follow(&members.iter().map(|m| m.name.clone()).collect::<Vec<_>>());
            if let Some(tracked) = shared.members.0.get_mut(&name) {
                tracked.ask(Instant::now());
            }
        }
        self.wake.notify_one();
        self.report(Some(member))
    }

    /// What the loop knows, from memory.
    pub(crate) fn report(&self, only: Option<&str>) -> Result<report::Report> {
        let fleet = self.planning.fleet()?;
        let (master, members) = master_and_members(&fleet)?;
        if let Some(wanted) = only {
            find(wanted, &members)?;
        }
        let roster = fleet.roster().ok();
        let shared = self.lock();
        let entries = members
            .iter()
            .filter(|reach| only.is_none_or(|only| reach.name.as_str() == only))
            .map(|reach| {
                let readiness = roster
                    .as_ref()
                    .map_or(Readiness::Ready, |roster| roster.readiness(&reach.name));
                report::MemberReport::of(
                    &reach.name,
                    reach.name == master,
                    readiness,
                    shared.members.0.get(&reach.name),
                )
            })
            .collect();
        Ok(report::Report {
            master,
            following: true,
            members: entries,
        })
    }

    async fn tick(&self) {
        let Ok(fleet) = self.planning.fleet() else {
            return self.stop_following();
        };
        let Ok(((_, this_member), reaches)) = plan_api::roster_members(&fleet) else {
            return self.stop_following();
        };
        if !this_member {
            return self.stop_following();
        }
        let signals: Vec<Result<Signal>> = futures_util::future::join_all(
            reaches.iter().map(|reach| self.signal_of(&fleet, reach)),
        )
        .await;
        let Some(Ok(master_signal)) = reaches
            .iter()
            .zip(&signals)
            .find(|(reach, _)| reach.peer.is_none())
            .map(|(_, signal)| signal.clone())
        else {
            return service_log::own_signal_unreadable();
        };
        let unreachable: Vec<MemberName> = reaches
            .iter()
            .zip(&signals)
            .filter(|(_, signal)| signal.is_err())
            .map(|(reach, _)| reach.name.clone())
            .collect();
        let now = Instant::now();
        let look = Look {
            started: now,
            unreachable: &unreachable,
        };
        let at = Timestamp::now();
        let (due, redeliveries) = {
            let mut shared = self.lock();
            shared.master = reaches
                .iter()
                .find(|reach| reach.peer.is_none())
                .map(|reach| reach.name.clone());
            shared.members.follow(
                &reaches
                    .iter()
                    .map(|reach| reach.name.clone())
                    .collect::<Vec<_>>(),
            );
            // Pins first, so every member's want sees this minute's.
            for (reach, signal) in reaches.iter().zip(&signals) {
                let tracked = shared.members.0.get_mut(&reach.name).expect("followed");
                if let Ok(signal) = signal {
                    match &mut tracked.signal {
                        Some(known) => known.pins.clone_from(&signal.pins),
                        None => tracked.signal = Some(signal.clone()),
                    }
                }
            }
            let fleet_want = shared.members.fleet(&master_signal.tools);
            let mut due = Vec::new();
            let mut redeliveries = Vec::new();
            for (reach, signal) in reaches.iter().zip(signals) {
                let tracked = shared.members.0.get_mut(&reach.name).expect("followed");
                match signal {
                    Ok(signal) => {
                        tracked.observe(signal, &fleet_want, now);
                        tracked.signal_at = Some(at);
                    }
                    Err(failure) => {
                        if tracked.lost(failure.clone()) {
                            service_log::failed(&reach.name, Stage::Signal, &failure);
                        }
                    }
                }
                // The master is what every member is kept in step with.
                if reach.peer.is_none() {
                    continue;
                }
                if let Some(trigger) = tracked.plan_now(&look, &self.timing) {
                    due.push((reach.name.clone(), trigger));
                }
                if tracked.redeliver(now) {
                    redeliveries.push(reach.name.clone());
                }
            }
            (due, redeliveries)
        };
        for name in redeliveries {
            self.make_ready(&fleet, &name).await;
        }
        if !due.is_empty() {
            self.plan(&fleet, &reaches, &due, &look).await;
        }
    }

    fn stop_following(&self) {
        let mut shared = self.lock();
        shared.master = None;
        shared.members = Members::default();
    }

    async fn signal_of(&self, fleet: &Arc<Fleet>, reach: &Reach) -> Result<Signal> {
        match &reach.peer {
            None => self.drift.signal(true).await,
            Some(peer) => peer_client::call::<Signal>(
                fleet.key(),
                peer,
                Method::GET,
                drift::PEER_ROUTE,
                None::<&()>,
                SIGNAL_TIMEOUT,
            )
            .await
            .map_err(|error| {
                let code =
                    crate::fleet_tool_inventory::unavailable_member(&reach.name, &error).code;
                Failure::new(
                    &code,
                    format!("{} could not say whether its tools changed.", reach.name),
                    format!(
                        "Check {} with elsecall fleet; the loop asks again every minute.",
                        reach.name
                    ),
                )
            }),
        }
    }

    /// Plans the due members at once, then acts on each.
    async fn plan(
        &self,
        fleet: &Arc<Fleet>,
        reaches: &[Reach],
        due: &[(MemberName, Trigger)],
        look: &Look<'_>,
    ) {
        let names: Vec<MemberName> = due.iter().map(|(name, _)| name.clone()).collect();
        let document = match plan_api::gather_for(&self.planning, Some(names.clone())).await {
            Ok((document, _)) => document,
            Err(failure) => {
                for name in &names {
                    self.failed(name, Stage::Plan, failure.clone(), look.started);
                }
                return;
            }
        };
        service_log::planned(&names);
        let acts = due.iter().filter_map(|(name, trigger)| {
            let reach = reaches.iter().find(|reach| &reach.name == name)?;
            Some(self.act(fleet, reach, &document, *trigger, look))
        });
        futures_util::future::join_all(acts).await;
    }

    async fn act(
        &self,
        fleet: &Arc<Fleet>,
        reach: &Reach,
        document: &Document,
        trigger: Trigger,
        look: &Look<'_>,
    ) {
        let started = look.started;
        let name = &reach.name;
        let Some((_, plan)) = document.members.iter().find(|(member, _)| member == name) else {
            return;
        };
        let plan = match plan {
            Ok(plan) => plan,
            Err(unavailable) => {
                let failure = Failure::new(
                    &unavailable.code,
                    unavailable.message.clone(),
                    unavailable.hint.clone(),
                );
                return self.failed(name, Stage::Plan, failure, started);
            }
        };
        let latest = match apply_dispatch::latest(fleet, &self.applier, reach).await {
            Ok(latest) => latest,
            Err(failure) => return self.failed(name, Stage::LatestApply, failure, started),
        };
        if let Some(record) = latest.as_ref().filter(|record| record.running()) {
            // Someone started one since the signal was read; checked when it ends.
            let seen = ApplySeen::of(record);
            service_log::waiting_for_apply(name);
            return self.with(name, |tracked, _| tracked.sent(seen));
        }
        let Some((privileges_ready, retry)) = self.read(name, |tracked| {
            (
                tracked
                    .signal
                    .as_ref()
                    .is_some_and(|signal| signal.privileges_ready),
                tracked.retry(trigger),
            )
        }) else {
            return;
        };
        let steps: Vec<InstallStep> = plan.steps.iter().map(InstallStep::of).collect();
        let missed = Missed::of(document, name, plan);
        let hidden: Vec<InstallStep> = latest
            .iter()
            .flat_map(|record| &record.entries)
            .map(|entry| &entry.step)
            .filter(|step| missed.may_hide(plan, step))
            .cloned()
            .collect();
        let decision = decision::decide(
            &steps,
            latest.as_ref(),
            &Holds {
                privileges_ready,
                master_xcodes: document.master_xcodes.as_deref(),
                retry,
                now: Timestamp::now(),
                hidden: &hidden,
            },
        );
        let sent = match decision.act {
            Act::Nothing => Ok(None),
            Act::Apply { steps, held } => {
                let counts = (steps.len(), held.len());
                let sent = apply_dispatch::send(fleet, &self.applier, reach, steps, held).await;
                if sent.is_ok() {
                    service_log::applied(name, counts.0, counts.1);
                }
                sent
            }
        };
        let planned = Planned {
            at: Timestamp::now(),
            steps: plan.steps.len(),
            unresolved: plan.unresolved.len(),
            missed,
            held: decision.held,
            lacks: lacks(&plan.steps),
        };
        let complete = planned.complete();
        if !complete {
            service_log::incomplete(name, &planned);
        }
        if let Err(failure) = &sent {
            service_log::failed(name, Stage::Apply, failure);
        }
        let readying = complete && awaiting(fleet, name);
        self.with(name, |tracked, timing| {
            tracked.settle(planned, look, Instant::now(), timing);
            match sent {
                Ok(apply) => {
                    if let Some(record) = apply.and_then(|apply| apply.accept()) {
                        tracked.sent(ApplySeen::of(&record));
                    }
                    // Marking it ready says whether this attempt succeeded.
                    if !readying {
                        tracked.succeeded();
                    }
                }
                Err(failure) => {
                    tracked.failed(failure, started, Instant::now(), timing);
                }
            }
        });
        if readying {
            self.make_ready(fleet, name).await;
        }
    }

    /// Marks `name` ready on every member. A refusal, as while a member is
    /// unreachable, plans it again later; a mark some member did not receive
    /// is delivered again.
    async fn make_ready(&self, fleet: &Arc<Fleet>, name: &MemberName) {
        let started = Instant::now();
        let was_awaiting = awaiting(fleet, name);
        let ready = match fleet.mark_ready(name).await {
            Ok(true) => Ok(Ready::Settled),
            Ok(false) => Err((Ready::Undelivered, undelivered(name))),
            // Already ready here: only its delivery is outstanding.
            Err(_) if !was_awaiting => Err((Ready::Undelivered, undelivered(name))),
            Err(failure) => Err((Ready::Refused, failure)),
        };
        if was_awaiting && !matches!(ready, Err((Ready::Refused, _))) {
            service_log::ready(name);
        }
        if let Err((_, failure)) = &ready {
            service_log::failed(name, Stage::Ready, failure);
        }
        self.with(name, |tracked, timing| match ready {
            Ok(settled) => tracked.readied(settled),
            Err((state, failure)) => {
                tracked.readied(state);
                tracked.failed(failure, started, Instant::now(), timing);
            }
        });
    }

    /// The members whose last plan installs something the workspace at `root`
    /// on this member pins, or the master's global config does, with what.
    /// Members never planned lack nothing here, and on any member but the
    /// master nothing is known.
    pub fn lacking(&self, root: &std::path::Path) -> elsecall_scheduling::pin_fit::Lacking {
        let Some(home) = std::env::var_os("HOME").filter(|home| !home.is_empty()) else {
            return elsecall_scheduling::pin_fit::Lacking::default();
        };
        let name = crate::plan::reported::workspace_name(root, std::path::Path::new(&home));
        let shared = self.lock();
        let Some(master) = &shared.master else {
            return elsecall_scheduling::pin_fit::Lacking::default();
        };
        let lacking = shared
            .members
            .0
            .iter()
            .filter(|(member, _)| *member != master)
            .filter_map(|(member, tracked)| {
                let mut tools: Vec<String> = tracked
                    .planned
                    .iter()
                    .flat_map(|planned| &planned.lacks)
                    .filter(|lack| {
                        lack.workspace.as_ref().is_none_or(|(holder, workspace)| {
                            holder == master && *workspace == name
                        })
                    })
                    .map(|lack| lack.tool.clone())
                    .collect();
                tools.sort();
                tools.dedup();
                (!tools.is_empty()).then(|| (member.to_string(), tools))
            })
            .collect();
        elsecall_scheduling::pin_fit::Lacking(lacking)
    }

    /// Logs why an attempt for `name` begun at `started` failed, and has it
    /// tried again later.
    fn failed(&self, name: &MemberName, stage: Stage, failure: Failure, started: Instant) {
        service_log::failed(name, stage, &failure);
        self.with(name, |tracked, timing| {
            tracked.failed(failure, started, Instant::now(), timing);
        });
    }

    fn with(&self, name: &MemberName, change: impl FnOnce(&mut tracking::Tracked, &Timing)) {
        if let Some(tracked) = self.lock().members.0.get_mut(name) {
            change(tracked, &self.timing);
        }
    }

    fn read<T>(&self, name: &MemberName, read: impl FnOnce(&tracking::Tracked) -> T) -> Option<T> {
        self.lock().members.0.get(name).map(read)
    }
}

/// What each step installs, for every workspace whose pins ask for it.
fn lacks(steps: &[crate::plan::member::Step]) -> Vec<Lack> {
    use crate::{plan::wants::Reason, tool_inventory::Manager};
    steps
        .iter()
        .flat_map(|step| {
            let tool = match step.key.manager {
                Manager::Mise => format!("{} {}", step.key.tool.as_str(), step.version.as_str()),
                Manager::Xcodes => format!("Xcode {}", step.version.as_str()),
                Manager::Simulators => format!(
                    "the {} {} runtime",
                    step.key.tool.as_str(),
                    step.version.as_str()
                ),
            };
            step.reasons.iter().map(move |reason| Lack {
                workspace: match reason {
                    Reason::Pin {
                        member,
                        workspace: Some(workspace),
                        ..
                    }
                    | Reason::DefaultRuntime {
                        member, workspace, ..
                    } => Some((member.clone(), workspace.clone())),
                    Reason::Pin {
                        workspace: None, ..
                    }
                    | Reason::Exception { .. }
                    | Reason::ExceptionRuntime { .. } => None,
                },
                tool: tool.clone(),
            })
        })
        .collect()
}

fn undelivered(name: &MemberName) -> Failure {
    Failure::new(
        "member_unavailable",
        format!("{name} is ready here, but not every member has heard yet."),
        "The loop delivers it again; elsecall fleet sync on the master does it now.",
    )
}

fn awaiting(fleet: &Fleet, name: &MemberName) -> bool {
    fleet
        .roster()
        .is_ok_and(|roster| roster.readiness(name) == Readiness::AwaitingProvisioning)
}

/// The master and every member, when this member is the master.
fn master_and_members(fleet: &Arc<Fleet>) -> Result<(MemberName, Vec<Reach>)> {
    let ((master, this_member), members) = plan_api::roster_members(fleet)?;
    if !this_member {
        return Err(Failure::new(
            "not_master",
            format!("Only the master, {master}, provisions the fleet."),
            format!(
                "Run elsecall tools provisioning on {master}, or elsecall run --member {master} -- elsecall tools provisioning."
            ),
        ));
    }
    Ok((master, members))
}

fn find(member: &str, members: &[Reach]) -> Result<MemberName> {
    members
        .iter()
        .find(|reach| reach.name.as_str() == member)
        .map(|reach| reach.name.clone())
        .ok_or_else(|| {
            let listed = members
                .iter()
                .map(|member| member.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            Failure::new(
                "invalid_request",
                format!("{member:?} is not a member of this fleet; its members are {listed}."),
                "Run elsecall fleet to list members, then retry.",
            )
        })
}

/// Production timing, unless `ELSECALL_PROVISIONING_POLL_MS` shortens the
/// minute for tests: the quiet period is then one poll, the longest deferral
/// ten, and the periodic plan a hundred.
fn timing() -> Timing {
    let Some(poll) = std::env::var("ELSECALL_PROVISIONING_POLL_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|millis| *millis > 0)
        .map(Duration::from_millis)
    else {
        return Timing::PRODUCTION;
    };
    elsecall_host::service_log!(
        "{}",
        json!({"event": "test_seam_in_use", "detail": "ELSECALL_PROVISIONING_POLL_MS sets how often the provisioning loop looks"})
    );
    Timing {
        poll,
        quiet: poll,
        longest: poll * 10,
        periodic: poll * 100,
    }
}
