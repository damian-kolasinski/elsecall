//! Samples the machine's processes every [`trend::INTERVAL`], keeps the outside
//! candidates of each round, and raises and ends early warnings as the trends
//! say. It runs whether or not the gate is open: the point is to warn before an
//! outside process closes it.
use crate::outside_pressure::{
    attribution::{self, OwnWork},
    copies,
    detector::GateSource,
    left_behind,
    sampling::{ProcessSampler, Snapshot, Usage, usage_between},
    trend::{self, CANDIDATE_CORES, Round, Seen},
    trend_store::TrendStore,
    warning::{Warning, WarningEpisode},
};
use elsecall_contract::failure::Result;
use elsecall_contract::scheduling_model::timestamp::Timestamp;
use serde::Serialize;
use std::{
    collections::HashSet,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

/// How often rounds and warnings past retention are deleted while running.
const PRUNE_INTERVAL: Duration = Duration::from_secs(60 * 60);

/// A warning that holds again within this long of ending continues.
const LAPSE: Duration = Duration::from_secs(60 * 60);

/// Where other modules read this member's early warnings.
pub trait WarningReport: Send + Sync {
    /// Warnings that hold now, the longest-standing first.
    fn warnings(&self) -> Vec<Warning>;
    /// Warnings that held at some time from `since` to before `until`, oldest
    /// first.
    fn between(&self, since: Timestamp, until: Timestamp) -> Result<Vec<WarningEpisode>>;
}

pub struct Watcher {
    sampler: Arc<dyn ProcessSampler>,
    store: TrendStore,
    physical_memory: u64,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// The latest round, once this run has taken one.
    last: Option<Sampled>,
    pruned: Option<Timestamp>,
}

/// One round's sample and the warnings that hold as of it. Warnings exist only
/// beside the sample that listed their processes, so a start shows none until
/// it has sampled, and none outlives its process, a reboot or a failed round.
struct Sampled {
    /// The baseline for the next round's CPU rates.
    snapshot: Snapshot,
    /// About processes `snapshot` lists, the longest-standing first.
    warnings: Vec<Warning>,
}

fn log(event: &str, detail: impl Serialize) {
    elsecall_host::service_log!("{}", serde_json::json!({"event": event, "detail": detail}));
}

fn seen(usage: &Usage) -> Seen {
    let process = &usage.process;
    Seen {
        pid: process.pid,
        started: process.started,
        name: process.name.clone(),
        owner: process.owner,
        cpu_cores: usage.cpu_cores,
        memory_bytes: process.memory.held(),
    }
}

/// A round that comes later than this after the one before says nothing about how a
/// process does without a grant: the machine may have slept in between, and then even a
/// spinner was idle for most of the time. Rounds are otherwise on time to the second.
const LATE: Duration = Duration::from_secs(trend::INTERVAL.as_secs() * 3 / 2);

/// Whether the round at `at` shows how processes do without a grant: none held this
/// member's capacity since the round at `previous`. A round that is late, or before
/// which the clock went back, cannot tell.
fn grant_free(previous: Timestamp, at: Timestamp, last_local_grant: Option<Timestamp>) -> bool {
    previous < at
        && at.since(previous) <= LATE
        && last_local_grant.is_none_or(|last| last <= previous)
}

impl Watcher {
    /// `physical_memory` is the machine's, in bytes: memory concerns are
    /// shares of it.
    pub fn open(
        path: &Path,
        sampler: Arc<dyn ProcessSampler>,
        physical_memory: u64,
    ) -> Result<Self> {
        Ok(Self {
            sampler,
            store: TrendStore::open(path)?,
            physical_memory,
            state: Mutex::new(State::default()),
        })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Takes one round at `at`. The first round after a start only sets the
    /// baseline for CPU rates, since rates since a process started would count
    /// a day-old daemon's whole life, and resumes the warnings the previous run
    /// left open whose processes still run. Rounds must not overlap: each
    /// reads the last round and replaces it, as [`follow`] takes them.
    pub fn watch(&self, at: Timestamp, own: &OwnWork) {
        let snapshot = match self.sampler.sample() {
            Ok(processes) => Snapshot { at, processes },
            Err(error) => {
                // Without samples nothing is known to hold any more.
                if let Some(last) = &mut self.state().last {
                    last.warnings.clear();
                }
                return log("outside_processes_sample_failed", &error.code);
            }
        };
        let usage = self.state().last.as_ref().map(|last| {
            (
                last.snapshot.at,
                usage_between(Some(&last.snapshot), &snapshot),
            )
        });
        let warnings = match usage {
            None => self.resume(at, &snapshot),
            Some((previous, usage)) => {
                let judged = self.judge(previous, at, &usage, own);
                self.prune_when_due(at);
                judged
            }
        }
        .unwrap_or_else(|error| {
            log("outside_processes_record_failed", &error.code);
            Vec::new()
        });
        self.state().last = Some(Sampled { snapshot, warnings });
    }

    /// The warnings the previous run left open that still name a process in
    /// `snapshot`, by PID and start time, and held within [`LAPSE`] of `at`,
    /// until the next round judges them. The rest ended at the last round that
    /// saw them: after a reboot, that is all of them.
    fn resume(&self, at: Timestamp, snapshot: &Snapshot) -> Result<Vec<Warning>> {
        let running: HashSet<_> = snapshot
            .processes
            .iter()
            .map(|process| (process.pid, process.started))
            .collect();
        let (held, gone): (Vec<_>, Vec<_>) =
            self.store
                .open_warnings()?
                .into_iter()
                .partition(|warning| {
                    running.contains(&(warning.pid, warning.started))
                        && at.since(warning.observed_at) <= LAPSE
                });
        for warning in &gone {
            self.end(warning)?;
        }
        Ok(held)
    }

    fn end(&self, warning: &Warning) -> Result<()> {
        log(
            "outside_process_warning_cleared",
            serde_json::json!({
                "concern": warning.concern.kind(),
                "process": &warning.process,
                "pid": warning.pid,
                "until": warning.observed_at,
            }),
        );
        self.store.end(warning)
    }

    /// Records the candidates of the round at `at`, which measures from the one at
    /// `previous`, and raises, keeps and ends warnings. A process that was ever
    /// Elsecall's own work is never outside for its life: build daemons, compiler
    /// servers and VMs a grant started serve the grants after it too, outside its
    /// time. Once it is no active grant's, [`left_behind`] tells them from strays.
    fn judge(
        &self,
        previous: Timestamp,
        at: Timestamp,
        usage: &[Usage],
        own: &OwnWork,
    ) -> Result<Vec<Warning>> {
        let identity = |u: &Usage| (u.process.pid, u.process.started);
        let mut own_once = attribution::own_processes(usage, own);
        // A grant can come and go between two rounds.
        own_once.extend(attribution::started_under_ended_grants(usage, own));
        let remembered = self.store.remember_own(
            &usage
                .iter()
                .filter(|u| own_once.contains(&u.process.pid))
                .map(identity)
                .collect::<Vec<_>>(),
            &usage.iter().map(identity).collect(),
        )?;
        let (left_behind, outside): (Vec<_>, Vec<_>) = attribution::outside(usage, own)
            .into_iter()
            .partition(|u| remembered.contains(&identity(u)));
        let round = Round {
            at,
            seen: outside
                .into_iter()
                .map(seen)
                .filter(Seen::candidate)
                .collect(),
            left_behind: left_behind
                .into_iter()
                .filter(|u| u.cpu_cores >= CANDIDATE_CORES)
                .map(seen)
                .collect(),
            grant_free: grant_free(previous, at, own.last_local_grant),
            copies: copies::old_copies(usage, &own.roots),
        };
        self.store.record(&round)?;
        let kept_since =
            Timestamp::from_millis(at.millis().saturating_sub(trend::KEPT.as_millis() as u64));
        // Rounds after `at`, left by a clock that has since gone back, would
        // judge processes this round did not see.
        let rounds = self.store.rounds(kept_since, at)?;
        let open = self.store.open_warnings()?;
        // A concern that lapsed for a round or two, as growth through a garbage
        // collection, continues its episode instead of starting another.
        let lapsed = self.store.between(
            Timestamp::from_millis(at.millis().saturating_sub(LAPSE.as_millis() as u64)),
            at,
        )?;
        let mut found = trend::concerns(&rounds, self.physical_memory);
        let mut verdicts = self.store.verdicts()?;
        verdicts.retain(|process, _| remembered.contains(process));
        let judged = left_behind::judge(&rounds, verdicts);
        self.store.keep_verdicts(&judged.verdicts)?;
        found.extend(judged.warnings);
        found.extend(copies::concerns(&rounds, self.physical_memory));
        let mut current = Vec::new();
        for mut warning in found {
            let continued = open
                .iter()
                .find(|earlier| earlier.same(&warning))
                .or_else(|| {
                    lapsed
                        .iter()
                        .map(|episode| &episode.warning)
                        .find(|earlier| earlier.same(&warning))
                });
            match continued {
                Some(earlier) if warning.names_the_process_of(earlier) => {
                    warning.since = earlier.since;
                }
                // The oldest copy quit. A warning never predates its process.
                Some(earlier) => {
                    warning.since = earlier.since.max(warning.started);
                    self.store.superseded(earlier)?;
                }
                None => log(
                    "outside_process_warning",
                    serde_json::json!({
                        "concern": warning.concern.kind(),
                        "process": &warning.process,
                        "pid": warning.pid,
                        "since": warning.since,
                    }),
                ),
            }
            self.store.raise(&warning)?;
            current.push(warning);
        }
        for earlier in open.iter().filter(|o| !current.iter().any(|w| w.same(o))) {
            self.end(earlier)?;
        }
        current.sort_by_key(|w| w.since);
        Ok(current)
    }

    fn prune_when_due(&self, at: Timestamp) {
        let due = {
            let mut state = self.state();
            let due = state.pruned.is_none_or(|p| at.since(p) >= PRUNE_INTERVAL);
            if due {
                state.pruned = Some(at);
            }
            due
        };
        if due && let Err(error) = self.store.prune(at) {
            log("outside_processes_prune_failed", &error.code);
        }
    }
}

impl WarningReport for Watcher {
    fn warnings(&self) -> Vec<Warning> {
        self.state()
            .last
            .as_ref()
            .map(|last| last.warnings.clone())
            .unwrap_or_default()
    }

    fn between(&self, since: Timestamp, until: Timestamp) -> Result<Vec<WarningEpisode>> {
        self.store.between(since, until)
    }
}

/// Takes a round every [`trend::INTERVAL`], with Elsecall's own work as
/// `source` sees it then, until the task is dropped.
pub async fn follow(watcher: Arc<Watcher>, source: Arc<dyn GateSource>) {
    let mut ticks = tokio::time::interval(trend::INTERVAL);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticks.tick().await;
        let observation = source.observe();
        let watcher = watcher.clone();
        // Sampling spawns ps; keep it off the runtime's workers.
        if tokio::task::spawn_blocking(move || watcher.watch(observation.at, &observation.own))
            .await
            .is_err()
        {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_round_is_grant_free_when_no_grant_held_capacity_since_the_one_before() {
        let at = |seconds: u64| Timestamp::from_millis(seconds * 1000);
        assert!(grant_free(at(1_000), at(1_300), None));
        assert!(grant_free(at(1_000), at(1_300), Some(at(1_000))));
        assert!(!grant_free(at(1_000), at(1_300), Some(at(1_001))));
        assert!(!grant_free(at(1_000), at(1_300), Some(at(1_300))));
        // The clock went back, and a grant came and went after it did.
        assert!(!grant_free(at(1_000), at(700), Some(at(600))));
        // Twenty minutes asleep and five awake: a spinner looks idle.
        assert!(!grant_free(at(1_000), at(2_500), None));
    }
}
