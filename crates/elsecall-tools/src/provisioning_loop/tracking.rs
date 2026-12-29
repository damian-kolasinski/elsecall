//! What the loop remembers about each member between minutes, and when a member
//! is due to be planned. Pure: the loop feeds it what it read and the time.
//!
//! A member's **want** is what its plan depends on: every member's pins (each
//! member's last known, so one that sleeps keeps its pins counting), the
//! master's tools, which resolve every pin, and the member's own tools. A
//! changed want waits until it has stayed the same for the quiet period, and
//! at most the longest deferral, before the member is due.
use crate::{
    drift::{ApplySeen, Signal},
    install::request::HeldStep,
    provisioning_loop::{backoff::Backoff, decision, missed::Missed, timing::Timing},
};
use elsecall_contract::{failure::Failure, scheduling_model::timestamp::Timestamp};
use elsecall_fleet::provisioning_model::ApplyState;
use elsecall_peers::roster::MemberName;
use std::collections::BTreeMap;
use tokio::time::Instant;

/// One look at the fleet: when it began, and the members it could not ask.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Look<'a> {
    pub(crate) started: Instant,
    pub(crate) unreachable: &'a [MemberName],
}

/// Why a member is planned now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Trigger {
    /// Someone asked: `elsecall tools provision`.
    Asked,
    /// What its plan depends on changed, or it is new.
    Changed,
    /// Its latest apply finished.
    Finished,
    /// The last plan or apply failed, marking it ready was refused, or the
    /// last plan could not read something it depends on.
    Again,
    /// It was not planned for six hours.
    Periodic,
}

/// What the last plan said about a member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Planned {
    pub(crate) at: Timestamp,
    pub(crate) steps: usize,
    pub(crate) unresolved: usize,
    /// What could not be read: its tools, or pins. The plan may lack steps.
    pub(crate) missed: Missed,
    pub(crate) held: Vec<HeldStep>,
    /// What its steps install, and for which workspace: placement by pins
    /// keeps that workspace's work elsewhere meanwhile.
    pub(crate) lacks: Vec<Lack>,
}

/// One version a member lacks, and the workspace whose pins ask for it, as
/// the member holding it names it; none when it counts for every workspace
/// (the master's global config, or an exception).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Lack {
    pub(crate) workspace: Option<(MemberName, String)>,
    pub(crate) tool: String,
}

impl Planned {
    /// Everything the fleet's pins ask of it is installed, as far as anyone
    /// can tell: what makes a member awaiting provisioning ready.
    pub(crate) fn complete(&self) -> bool {
        self.steps == 0 && self.unresolved == 0 && self.missed.is_empty()
    }
}

/// Where marking a member ready stands.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Ready {
    /// Nothing to do.
    #[default]
    Settled,
    /// Refused, as while a member is unreachable: planned again, then tried.
    Refused,
    /// Recorded here, but not every member received it: delivered again.
    Undelivered,
}

#[derive(Debug, Default)]
pub(crate) struct Tracked {
    pub(crate) signal: Option<Signal>,
    pub(crate) signal_at: Option<Timestamp>,
    /// Why its signal could not be read at the last look.
    pub(crate) unreachable: Option<Failure>,
    /// The want last seen, and since when it has been the same.
    want: Option<String>,
    want_since: Option<Instant>,
    /// When a change not yet planned was first seen.
    pending_since: Option<Instant>,
    /// The want it was last planned at.
    settled: Option<String>,
    /// The want when its latest apply was first seen finished.
    baseline: Option<String>,
    apply: Option<ApplySeen>,
    finished: bool,
    /// When someone asked for it, until a plan begun after that settles it.
    asked_at: Option<Instant>,
    planned_instant: Option<Instant>,
    pub(crate) planned: Option<Planned>,
    /// Why the last plan or apply for it went wrong.
    pub(crate) error: Option<Failure>,
    /// The wait after that, which only an ask overrides.
    failures: Backoff,
    /// The wait after a plan that missed something. A change or a finished
    /// apply is planned meanwhile, as after any other plan.
    looks: Backoff,
    pub(crate) ready: Ready,
}

impl Tracked {
    /// Takes in this minute's signal, with `fleet`, what every member's plan
    /// depends on: all pins and the master's tools.
    pub(crate) fn observe(&mut self, signal: Signal, fleet: &str, now: Instant) {
        let want = format!("{fleet}:{}", signal.tools);
        if self.want.as_ref() != Some(&want) {
            self.want = Some(want.clone());
            self.want_since = Some(now);
        }
        if self.settled.as_ref() != Some(&want) {
            self.pending_since.get_or_insert(now);
        } else {
            self.pending_since = None;
        }
        let previous = self.apply;
        self.apply = signal.apply;
        if let Some(apply) = signal.apply
            && apply.state == ApplyState::Finished
            && previous.is_some_and(|seen| {
                seen.started_at != apply.started_at || seen.state == ApplyState::Running
            })
        {
            self.finished = true;
            self.baseline = Some(want);
        }
        self.signal = Some(signal);
        self.unreachable = None;
    }

    /// Its signal could not be read; whether that is news since the last look.
    pub(crate) fn lost(&mut self, failure: Failure) -> bool {
        self.unreachable.replace(failure).is_none()
    }

    /// The loop started an apply there itself, so its end is news even if
    /// it ends before the next look.
    pub(crate) fn sent(&mut self, apply: ApplySeen) {
        self.apply = Some(apply);
    }

    pub(crate) fn ask(&mut self, now: Instant) {
        self.asked_at = Some(now);
    }

    pub(crate) fn applying(&self) -> bool {
        self.unreachable.is_none()
            && self
                .apply
                .is_some_and(|apply| apply.state == ApplyState::Running)
    }

    /// Why this look plans the member, if it does. A ready mark to deliver
    /// again is apart from it ([`Self::redeliver`]): neither waits for the other.
    pub(crate) fn plan_now(&self, look: &Look, timing: &Timing) -> Option<Trigger> {
        self.due(look.started, timing)
            .or_else(|| self.look_again(look).then_some(Trigger::Again))
    }

    /// Why the member is due now by itself.
    fn due(&self, now: Instant, timing: &Timing) -> Option<Trigger> {
        if !self.plannable() {
            return None;
        }
        if self.asked_at.is_some() {
            return Some(Trigger::Asked);
        }
        if self.failures.waiting(now) {
            return None;
        }
        if self.finished {
            return Some(Trigger::Finished);
        }
        if let (Some(pending), Some(since)) = (self.pending_since, self.want_since)
            && (now.duration_since(since) >= timing.quiet
                || now.duration_since(pending) >= timing.longest)
        {
            return Some(Trigger::Changed);
        }
        // A mark only some members received is delivered again, unplanned.
        if self.ready == Ready::Refused
            || (self.error.is_some() && self.ready != Ready::Undelivered)
        {
            return Some(Trigger::Again);
        }
        self.planned_instant
            .is_some_and(|at| now.duration_since(at) >= timing.periodic)
            .then_some(Trigger::Periodic)
    }

    fn plannable(&self) -> bool {
        self.unreachable.is_none() && self.signal.is_some() && !self.applying()
    }

    /// Whether the last plan missed something that another may read, and it is
    /// time to try. The signal cannot say so: it did not change, and without
    /// this the member would wait for the periodic plan, hours away.
    fn look_again(&self, look: &Look) -> bool {
        self.plannable()
            && !self.failures.waiting(look.started)
            && !self.looks.waiting(look.started)
            && self
                .planned
                .as_ref()
                .is_some_and(|planned| planned.missed.worth_another_look(look.unreachable))
    }

    /// Whether a ready mark is due to be delivered again, outside any plan.
    pub(crate) fn redeliver(&self, now: Instant) -> bool {
        self.ready == Ready::Undelivered && !self.failures.waiting(now)
    }

    /// Whether failures retrying can fix are retried in this plan: someone
    /// asked, or something changed since the apply that failed them.
    pub(crate) fn retry(&self, trigger: Trigger) -> bool {
        trigger == Trigger::Asked || self.baseline.is_none() || self.baseline != self.want
    }

    /// Records the plan `look` began and that was made for it `now`. Whether it
    /// was acted on, the caller says next: [`Self::succeeded`] or
    /// [`Self::failed`].
    pub(crate) fn settle(&mut self, planned: Planned, look: &Look, now: Instant, timing: &Timing) {
        // Only looks that could have helped count: what waits for an edit or
        // for a member's return has not been tried in vain.
        if planned.missed.worth_another_look(look.unreachable) {
            self.looks.lengthen(now, timing);
        } else {
            self.looks = Backoff::default();
        }
        self.settled = self.want.clone();
        self.pending_since = None;
        self.finished = false;
        self.attempted(look.started);
        self.planned_instant = Some(look.started);
        self.planned = Some(planned);
        if self.ready == Ready::Refused {
            self.ready = Ready::Settled;
        }
    }

    /// An ask made before the attempt begun at `started` is answered by it,
    /// whether it succeeded or not.
    fn attempted(&mut self, started: Instant) {
        if self.asked_at.is_some_and(|asked| asked <= started) {
            self.asked_at = None;
        }
    }

    /// The plan was acted on: no failure stands, and the next one waits for
    /// a reason again.
    pub(crate) fn succeeded(&mut self) {
        self.error = None;
        self.failures = Backoff::default();
    }

    /// A plan, apply or ready mark begun at `started` failed: tried again
    /// after a wait that starts at a poll and doubles each time in a row, up
    /// to the longest.
    pub(crate) fn failed(
        &mut self,
        failure: Failure,
        started: Instant,
        now: Instant,
        timing: &Timing,
    ) {
        self.attempted(started);
        self.error = Some(failure);
        self.failures.lengthen(now, timing);
    }

    /// How marking it ready went.
    pub(crate) fn readied(&mut self, ready: Ready) {
        self.ready = ready;
        if ready == Ready::Settled {
            self.succeeded();
        }
    }

    /// Its state, as `tools provisioning` names it.
    pub(crate) fn state(&self) -> &'static str {
        if self.unreachable.is_some() {
            return "unreachable";
        }
        if self.applying() {
            return "applying";
        }
        if self.pending_since.is_some() || self.asked_at.is_some() || self.finished {
            return "waiting";
        }
        let Some(planned) = &self.planned else {
            return "unknown";
        };
        if planned
            .held
            .iter()
            .any(|held| decision::for_person(&held.code))
        {
            return "needs_person";
        }
        if planned.complete() && self.error.is_none() && self.ready == Ready::Settled {
            "in_step"
        } else {
            "behind"
        }
    }
}

/// Every member the loop follows, by name.
#[derive(Debug, Default)]
pub(crate) struct Members(pub(crate) BTreeMap<MemberName, Tracked>);

impl Members {
    /// Keeps only `names`, the roster's members, adding new ones.
    pub(crate) fn follow(&mut self, names: &[MemberName]) {
        self.0.retain(|name, _| names.contains(name));
        for name in names {
            self.0.entry(name.clone()).or_default();
        }
    }

    /// What every member's plan depends on: each member's last known pins,
    /// by name, and the master's tools.
    pub(crate) fn fleet(&self, master_tools: &str) -> String {
        let mut fleet = String::from(master_tools);
        for (name, tracked) in &self.0 {
            let pins = tracked.signal.as_ref().map_or("", |signal| &signal.pins);
            fleet.push_str(&format!(";{name}={pins}"));
        }
        fleet
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        drift::*,
        provisioning_loop::{missed, tracking::*},
    };
    use std::time::Duration;

    /// A look that reached every member.
    fn look(started: Instant) -> Look<'static> {
        Look {
            started,
            unreachable: &[],
        }
    }

    const TIMING: Timing = Timing {
        poll: Duration::from_secs(60),
        quiet: Duration::from_secs(60),
        longest: Duration::from_secs(600),
        periodic: Duration::from_secs(6 * 3600),
    };

    fn signal(tools: &str, apply: Option<(ApplyState, &str)>) -> Signal {
        Signal {
            pins: String::new(),
            tools: tools.into(),
            privileges_ready: false,
            apply: apply.map(|(state, at)| ApplySeen {
                state,
                started_at: Timestamp::parse_rfc3339(at).unwrap(),
            }),
        }
    }

    fn planned() -> Planned {
        Planned {
            at: Timestamp::now(),
            steps: 0,
            unresolved: 0,
            missed: Missed::default(),
            held: Vec::new(),
            lacks: Vec::new(),
        }
    }

    #[test]
    fn a_change_waits_until_it_settles() {
        let start = Instant::now();
        let mut member = Tracked::default();
        member.observe(signal("a", None), "m", start);
        assert_eq!(member.state(), "waiting", "new members are planned too");
        assert_eq!(member.due(start, &TIMING), None);
        let minute = start + Duration::from_secs(60);
        member.observe(signal("a", None), "m", minute);
        assert_eq!(member.due(minute, &TIMING), Some(Trigger::Changed));
        member.settle(planned(), &look(minute), minute, &TIMING);
        assert_eq!(member.state(), "in_step");
        assert_eq!(member.due(minute, &TIMING), None, "nothing changed");

        // A change that keeps changing waits at most ten minutes.
        let mut at = minute;
        for step in 0..=10 {
            at += Duration::from_secs(60);
            member.observe(signal(&format!("b{step}"), None), "m", at);
        }
        assert_eq!(member.due(at, &TIMING), Some(Trigger::Changed));
        member.settle(planned(), &look(at), at, &TIMING);

        // The fleet's change is every member's.
        at += Duration::from_secs(60);
        member.observe(signal("b10", None), "m2", at);
        assert_eq!(member.state(), "waiting");
        let later = at + TIMING.periodic + Duration::from_secs(60);
        member.observe(signal("b10", None), "m2", later);
        member.settle(planned(), &look(later), later, &TIMING);
        assert_eq!(
            member.due(later + TIMING.periodic, &TIMING),
            Some(Trigger::Periodic)
        );
    }

    #[test]
    fn every_members_pins_count_for_every_member() {
        let mut members = Members::default();
        let alpha: MemberName = "alpha".parse().unwrap();
        let bravo: MemberName = "bravo".parse().unwrap();
        members.follow(&[alpha.clone(), bravo.clone()]);
        let start = Instant::now();
        let with_pins = |pins: &str| Signal {
            pins: pins.into(),
            ..signal("t", None)
        };
        members
            .0
            .get_mut(&bravo)
            .unwrap()
            .observe(with_pins("p1"), "", start);
        let before = members.fleet("m");
        members
            .0
            .get_mut(&bravo)
            .unwrap()
            .observe(with_pins("p2"), "", start);
        assert_ne!(members.fleet("m"), before, "a pin changed on bravo");
        let changed = members.fleet("m");
        members
            .0
            .get_mut(&bravo)
            .unwrap()
            .lost(Failure::new("x", "x", "x"));
        assert_eq!(
            members.fleet("m"),
            changed,
            "an unreachable member's pins still count as last seen"
        );
        assert!(members.fleet("m").contains("bravo=p2"));
    }

    #[test]
    fn a_finished_apply_is_checked_and_failures_wait_for_a_change() {
        let start = Instant::now();
        let mut member = Tracked::default();
        member.observe(signal("a", None), "m", start);
        member.settle(planned(), &look(start), start, &TIMING);
        member.sent(ApplySeen {
            state: ApplyState::Running,
            started_at: Timestamp::parse_rfc3339("2026-11-20T09:00:00Z").unwrap(),
        });
        assert_eq!(member.state(), "applying");
        assert_eq!(member.due(start, &TIMING), None, "never while it applies");
        // It finished before the next look: still news.
        let finished = signal("b", Some((ApplyState::Finished, "2026-11-20T09:00:00Z")));
        let minute = start + Duration::from_secs(60);
        member.observe(finished.clone(), "m", minute);
        assert_eq!(member.due(minute, &TIMING), Some(Trigger::Finished));
        assert!(
            !member.retry(Trigger::Finished),
            "what it changed itself is no reason to retry"
        );
        assert!(member.retry(Trigger::Asked));
        member.settle(planned(), &look(minute), minute, &TIMING);
        member.observe(finished.clone(), "m", minute + Duration::from_secs(60));
        assert_eq!(member.due(minute + Duration::from_secs(60), &TIMING), None);
        let changed = signal("c", Some((ApplyState::Finished, "2026-11-20T09:00:00Z")));
        member.observe(changed, "m", minute + Duration::from_secs(120));
        assert!(member.retry(Trigger::Changed), "something changed since");

        // A member re-added without its record is no longer applying.
        member.sent(ApplySeen {
            state: ApplyState::Running,
            started_at: Timestamp::now(),
        });
        member.observe(signal("c", None), "m", minute + Duration::from_secs(180));
        assert!(!member.applying());
    }

    #[test]
    fn failures_back_off_and_asking_overrides_them() {
        let start = Instant::now();
        let mut member = Tracked::default();
        member.observe(signal("a", None), "m", start);
        let fail = |member: &mut Tracked| {
            member.failed(Failure::new("x", "x", "x"), start, start, &TIMING);
        };
        fail(&mut member);
        assert_eq!(member.due(start + Duration::from_secs(59), &TIMING), None);
        assert_eq!(
            member.due(start + Duration::from_secs(60), &TIMING),
            Some(Trigger::Changed),
            "a minute after the first failure"
        );
        // A plan that settles and then fails to apply keeps doubling.
        member.settle(planned(), &look(start), start, &TIMING);
        fail(&mut member);
        assert_eq!(member.due(start + Duration::from_secs(119), &TIMING), None);
        assert_eq!(
            member.due(start + Duration::from_secs(120), &TIMING),
            Some(Trigger::Again)
        );
        for _ in 0..4 {
            fail(&mut member);
        }
        assert_eq!(
            member.due(start + Duration::from_secs(599), &TIMING),
            None,
            "at most ten minutes"
        );
        assert_eq!(
            member.due(start + Duration::from_secs(600), &TIMING),
            Some(Trigger::Again)
        );
        member.ask(start + Duration::from_secs(1));
        assert_eq!(member.due(start, &TIMING), Some(Trigger::Asked));
        // An ask that fails is answered, and waits like any failure.
        member.failed(
            Failure::new("x", "x", "x"),
            start + Duration::from_secs(2),
            start,
            &TIMING,
        );
        assert_eq!(member.due(start, &TIMING), None);
        member.succeeded();
        member.readied(Ready::Undelivered);
        member.failed(Failure::new("x", "x", "x"), start, start, &TIMING);
        assert_eq!(
            member.due(start + Duration::from_secs(3600), &TIMING),
            None,
            "an undelivered mark is delivered again, not planned"
        );
        assert!(member.redeliver(start + Duration::from_secs(3600)));
    }

    #[test]
    fn an_ask_during_a_plan_is_kept_for_the_next() {
        let start = Instant::now();
        let mut member = Tracked::default();
        member.observe(signal("a", None), "m", start);
        member.ask(start + Duration::from_secs(1));
        member.settle(planned(), &look(start), start, &TIMING);
        assert_eq!(member.due(start, &TIMING), Some(Trigger::Asked));
        member.settle(
            planned(),
            &look(start + Duration::from_secs(2)),
            start + Duration::from_secs(2),
            &TIMING,
        );
        assert_eq!(member.due(start, &TIMING), None);
    }

    #[test]
    fn an_apply_finished_before_the_loop_started_is_not_news() {
        let start = Instant::now();
        let mut member = Tracked::default();
        let finished = signal("a", Some((ApplyState::Finished, "2026-11-20T09:00:00Z")));
        member.observe(finished, "m", start);
        assert!(!member.finished);
        assert!(member.retry(Trigger::Changed), "a restart is a change");
    }

    #[test]
    fn a_plan_that_missed_something_is_made_again_though_nothing_changed() {
        let missing = |missed| Planned {
            missed,
            ..planned()
        };
        let minutes = |count: u64| Duration::from_secs(60 * count);
        let start = Instant::now();
        let mut member = Tracked::default();
        member.observe(signal("a", None), "m", start);
        assert!(planned().complete());
        assert!(!missing(missed::tests::a_manager()).complete());

        // A minute later, then after two, up to ten: never six hours.
        let mut at = start;
        for wait in [1, 2, 4, 8, 10, 10] {
            member.settle(missing(missed::tests::a_manager()), &look(at), at, &TIMING);
            member.succeeded();
            assert_eq!(member.state(), "behind");
            let early = at + minutes(wait) - Duration::from_secs(1);
            assert_eq!(member.due(early, &TIMING), None);
            assert!(!member.look_again(&look(early)), "{wait} minutes");
            at += minutes(wait);
            assert!(member.look_again(&look(at)), "{wait} minutes");
        }

        // The wait keeps back neither a change nor an ask.
        member.settle(missing(missed::tests::a_manager()), &look(at), at, &TIMING);
        member.succeeded();
        member.observe(signal("b", None), "m", at);
        member.observe(signal("b", None), "m", at + minutes(1));
        assert!(!member.look_again(&look(at + minutes(1))));
        assert_eq!(member.due(at + minutes(1), &TIMING), Some(Trigger::Changed));
        member.ask(at);
        assert_eq!(member.due(at, &TIMING), Some(Trigger::Asked));

        // Reading everything ends it, and the next miss waits a minute again.
        at += minutes(1);
        member.settle(planned(), &look(at), at, &TIMING);
        assert!(!member.look_again(&look(at + minutes(60))));
        member.settle(missing(missed::tests::a_manager()), &look(at), at, &TIMING);
        assert!(member.look_again(&look(at + minutes(1))));
        member.lost(Failure::new("x", "x", "x"));
        assert!(
            !member.look_again(&look(at + minutes(1))),
            "not while it cannot be asked itself"
        );
    }

    #[test]
    fn a_plan_that_missed_an_absent_member_waits_for_its_return() {
        let start = Instant::now();
        let away = ["charlie".parse::<MemberName>().unwrap()];
        let asleep = |started| Look {
            started,
            unreachable: &away,
        };
        let without_charlie = || Planned {
            missed: missed::tests::workspaces_of("charlie"),
            ..planned()
        };
        let mut member = Tracked::default();
        member.observe(signal("a", None), "m", start);
        for _ in 0..5 {
            member.settle(without_charlie(), &asleep(start), start, &TIMING);
        }
        let hour = start + Duration::from_secs(3600);
        assert!(!member.look_again(&asleep(hour)), "it sleeps");
        assert!(member.look_again(&look(start)), "back, and at once");

        // Waiting for it was no failed look: the first that is waits a minute.
        member.settle(without_charlie(), &look(start), start, &TIMING);
        let minute = start + Duration::from_secs(60);
        assert!(!member.look_again(&look(minute - Duration::from_secs(1))));
        assert!(member.look_again(&look(minute)));
    }

    #[test]
    fn an_undelivered_mark_and_another_look_do_not_wait_for_each_other() {
        let start = Instant::now();
        let mut member = Tracked::default();
        member.observe(signal("a", None), "m", start);
        let unread = Planned {
            missed: missed::tests::a_manager(),
            ..planned()
        };
        member.settle(unread.clone(), &look(start), start, &TIMING);
        member.readied(Ready::Undelivered);
        member.failed(Failure::new("x", "x", "x"), start, start, &TIMING);
        assert_eq!(member.plan_now(&look(start), &TIMING), None);
        assert!(!member.redeliver(start));

        let minute = start + Duration::from_secs(60);
        assert_eq!(
            member.plan_now(&look(minute), &TIMING),
            Some(Trigger::Again)
        );
        assert!(member.redeliver(minute), "in the same look");

        // Planned again to no avail, the mark is still delivered meanwhile.
        member.settle(unread, &look(minute), minute, &TIMING);
        member.succeeded();
        let next = minute + Duration::from_secs(60);
        assert_eq!(member.plan_now(&look(next), &TIMING), None);
        assert!(member.redeliver(next));
    }

    #[test]
    fn a_lost_signal_is_news_once() {
        let mut member = Tracked::default();
        let failure = || Failure::new("x", "x", "x");
        assert!(member.lost(failure()));
        assert!(!member.lost(failure()));
        member.observe(signal("a", None), "m", Instant::now());
        assert!(member.lost(failure()));
    }
}
