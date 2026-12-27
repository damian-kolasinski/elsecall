//! Keeping this member awake while it has work.
//!
//! A Mac that idles to sleep during a run ends it: a caller that sleeps goes
//! silent, so the member stops the command and nothing it made comes back, and a
//! member that sleeps does the same to the work placed on it. So from a request's
//! arrival to its end, on the member that asked and on the one that runs it, idle
//! sleep is held off through the [`SleepBlocker`] port. Closing a laptop's lid or
//! choosing Sleep still puts the Mac to sleep.
use crate::service::Scheduler;
use elsecall_contract::failure::Result;
use std::{any::Any, sync::Arc, time::Duration};
use tokio::{task::JoinHandle, time::Instant};

/// How often the scheduler is asked whether it has work.
const EVERY: Duration = Duration::from_secs(1);

/// How long the hold outlasts the last request. Results are still on their way
/// back, and work often comes in a row: the Mac may have been idle for hours, so
/// it could sleep the moment the hold ends.
const LINGER: Duration = Duration::from_secs(60);

/// Whom this machine stays awake for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Work {
    /// Its own callers.
    Local,
    /// Another member, whose run is here. It can arrive while the machine is only
    /// briefly up for the network or maintenance, so this work keeps it up then too.
    Hosted,
}

/// Holds off this machine's idle sleep.
pub trait SleepBlocker: Send + Sync {
    /// Holds idle sleep off for `work` until the returned hold is dropped.
    fn hold(&self, work: Work) -> Result<Hold>;
}

/// A hold on idle sleep, which ends when dropped.
pub type Hold = Box<dyn Any + Send>;

/// The task that keeps this machine awake, stopped when dropped.
pub struct KeepAwake(JoinHandle<()>);

impl KeepAwake {
    /// Holds idle sleep off while `scheduler` has work. A hold that cannot be
    /// taken is logged once and tried again while work lasts: work runs without it.
    pub fn start(scheduler: Arc<Scheduler>, blocker: Arc<dyn SleepBlocker>) -> Self {
        Self(tokio::spawn(follow(scheduler, blocker)))
    }

    /// Stops and returns once nothing is held. A process that replaces itself
    /// must wait for this: the operating system would keep the hold for its
    /// successor, which could never end it.
    pub async fn release(mut self) {
        self.0.abort();
        let _ = (&mut self.0).await;
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn follow(scheduler: Arc<Scheduler>, blocker: Arc<dyn SleepBlocker>) {
    let mut held: Option<(Work, Hold)> = None;
    let mut last_work = None;
    let mut last_hosted = None;
    let mut failing = false;
    loop {
        let work = scheduler.work();
        let now = Instant::now();
        if work.is_some() {
            last_work = Some(now);
        }
        if work == Some(Work::Hosted) {
            last_hosted = Some(now);
        }
        let recent = |at: Option<Instant>| at.is_some_and(|at| now - at < LINGER);
        let wanted = if recent(last_hosted) {
            Some(Work::Hosted)
        } else {
            recent(last_work).then_some(Work::Local)
        };
        match wanted {
            None => held = None,
            Some(work) if held.as_ref().is_none_or(|(held, _)| *held != work) => {
                match blocker.hold(work) {
                    // The new hold is in place before the old one ends.
                    Ok(hold) => {
                        held = Some((work, hold));
                        failing = false;
                    }
                    Err(error) => {
                        if !std::mem::replace(&mut failing, true) {
                            elsecall_host::service_log!(
                                "{}",
                                serde_json::json!({"event":"keep_awake_failed", "code":error.code, "detail":error.message})
                            );
                        }
                    }
                }
            }
            Some(_) => (),
        }
        tokio::time::sleep(EVERY).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        clock::VirtualClock,
        load_log::LoadLog,
        messages::RunEnded,
        parameters::SchedulerConfiguration,
        placed::Alone,
        pre_run_sync::{PreRunSync, Synced},
        service::{Adapters, Driving, Runtime},
    };
    use elsecall_contract::{
        failure::Failure,
        inspection::{
            CoreCounts, LoadSample, Machine, MachineInspector, MemoryPressure, ThermalState,
        },
        scheduling_model::{
            request::AdmissionRequest, run_id::RandomRunIds, speed::SpeedMeter,
            timestamp::Timestamp,
        },
    };
    use elsecall_host::processes::{ProcessIdentity, ProcessInfo, ProcessTable};
    use futures_util::future::BoxFuture;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// A small Mac, which starts nothing while `overloaded`.
    #[derive(Default)]
    struct Host {
        overloaded: AtomicBool,
    }
    impl MachineInspector for Host {
        fn inspect(&self) -> Result<Machine> {
            Err(Failure::new("unavailable", "Not inspected here.", ""))
        }
        fn sample_load(&self) -> Result<LoadSample> {
            Ok(LoadSample {
                cores: CoreCounts {
                    performance: 2,
                    efficiency: 0,
                },
                cpu_utilization: Some(0.0),
                memory_pressure: if self.overloaded.load(Ordering::SeqCst) {
                    MemoryPressure::Critical
                } else {
                    MemoryPressure::Normal
                },
                thermal_state: ThermalState::Nominal,
                load_one_minute: None,
                memory_room: None,
            })
        }
    }
    impl SpeedMeter for Host {
        fn measure(&self) -> Result<f64> {
            Ok(1.0)
        }
    }
    impl ProcessTable for Host {
        fn describe(&self, pid: u32) -> Option<ProcessInfo> {
            Some(ProcessInfo {
                identity: ProcessIdentity { pid, started_us: 1 },
                parent: 0,
            })
        }
        fn watch(&self, _: ProcessIdentity) -> bool {
            true
        }
        fn kill_group(&self, _: ProcessIdentity, _: u32) -> bool {
            false
        }
    }
    impl PreRunSync for Host {
        fn bring_up_to_date(&self, _: &str) -> BoxFuture<'static, Result<Synced>> {
            Box::pin(async { Ok(Synced::NothingSynced) })
        }
    }

    /// Counts the holds alive, and refuses new ones while `refusing`.
    #[derive(Default)]
    struct Power {
        held: Arc<AtomicUsize>,
        refusing: AtomicBool,
    }
    struct Counted(Arc<AtomicUsize>);
    impl Drop for Counted {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }
    impl SleepBlocker for Power {
        fn hold(&self, _: Work) -> Result<Hold> {
            if self.refusing.load(Ordering::SeqCst) {
                return Err(Failure::new("keep_awake_failed", "Refused.", ""));
            }
            self.held.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(Counted(self.held.clone())))
        }
    }
    impl Power {
        fn held(&self) -> usize {
            self.held.load(Ordering::SeqCst)
        }
    }

    fn request() -> AdmissionRequest {
        serde_json::from_value(serde_json::json!({
            "kind": "run", "size": 2.0, "placement": "pinned",
            "urgency": {"interactive": {"hold_limit_ms": 600_000}},
        }))
        .unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn the_machine_stays_awake_from_a_request_to_a_minute_past_the_last_one() {
        let home = tempfile::tempdir().unwrap();
        let (_, exits) = tokio::sync::mpsc::unbounded_channel();
        let host = Arc::new(Host::default());
        let (scheduler, _tasks) = Scheduler::start_with_runtime(
            &home.path().join("records.sqlite"),
            SchedulerConfiguration::default(),
            Adapters {
                machine: host.clone(),
                speed: host.clone(),
                processes: host.clone(),
                exits,
            },
            Arc::new(Alone),
            host.clone(),
            Arc::new(LoadLog::open(&home.path().join("load.sqlite")).unwrap()),
            Runtime {
                clock: Arc::new(VirtualClock::new(Timestamp::from_millis(1_000))),
                ids: Arc::new(RandomRunIds),
                driving: Driving::Controlled,
            },
        )
        .unwrap();
        scheduler.tick().unwrap();
        let power = Arc::new(Power::default());
        let following = KeepAwake::start(scheduler.clone(), power.clone());
        let pass = |seconds| tokio::time::sleep(Duration::from_secs(seconds));
        pass(5).await;
        assert_eq!(power.held(), 0, "an idle machine may sleep");

        // A refusal is tried again while the work lasts.
        power.refusing.store(true, Ordering::SeqCst);
        let running = scheduler.request(100, request()).await.unwrap();
        pass(5).await;
        assert_eq!(power.held(), 0);
        power.refusing.store(false, Ordering::SeqCst);
        pass(2).await;
        assert_eq!(power.held(), 1);

        // It lasts as long as the work, once.
        pass(3_600).await;
        assert_eq!(power.held(), 1);
        let ended = RunEnded::Exited {
            exit_code: 0,
            cpu_ms: None,
            run_phases: None,
            plan_observation: None,
        };
        scheduler.run_ended(100, &running.run_id, ended).unwrap();
        pass(50).await;
        assert_eq!(power.held(), 1, "results are still on their way back");
        pass(15).await;
        assert_eq!(power.held(), 0);

        // Work that only waits holds it too, until its hold limit gives up.
        host.overloaded.store(true, Ordering::SeqCst);
        scheduler.tick().unwrap();
        let waiting = tokio::spawn({
            let scheduler = scheduler.clone();
            async move { scheduler.request(101, request()).await }
        });
        pass(500).await;
        assert_eq!(power.held(), 1);
        assert_eq!(waiting.await.unwrap().unwrap_err().code, "fleet_busy");
        pass(5).await;
        assert_eq!(power.held(), 1);
        following.release().await;
        assert_eq!(power.held(), 0, "nothing is left to a successor");
    }
}
