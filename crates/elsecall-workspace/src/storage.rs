//! Member-local storage inspection. Only the private socket can start or reschedule a scan.
mod history;
mod scan;
mod schedule;
mod transport;
use crate::housekeeping::{pass::Housekeeper, schedule::Admission};
use elsecall_contract::scheduling_model::{
    capacity::Cores,
    request::{AdmissionRequest, AtDeadline, Kind, Placement, Urgency},
    timestamp::Timestamp,
};
use elsecall_contract::storage::{Category, Report};
use elsecall_host::{paths::Paths, private_files};
use elsecall_scheduling::messages::RunEnded;
use history::{History, Sample, Size};
use schedule::{Schedule, local_hour};
use std::os::unix::fs::MetadataExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
pub use transport::routes;
pub use transport::{Args, run};

pub struct Storage {
    stop: AtomicBool,
    home: PathBuf,
    workspace: PathBuf,
    data: PathBuf,
    copies: Arc<Housekeeper>,
    admission: Arc<dyn Admission>,
    state: Mutex<State>,
}
struct State {
    schedule: Schedule,
    history: History,
    last_slot: i64,
    running: bool,
    failed: bool,
}

pub struct Lifetime(Arc<Storage>, tokio::task::AbortHandle);
impl Drop for Lifetime {
    fn drop(&mut self) {
        self.0.stop.store(true, Ordering::Relaxed);
        self.1.abort();
    }
}
impl State {
    fn finish(&mut self, now: i64, success: bool) {
        self.last_slot = self.schedule.slot(now);
        self.running = false;
        self.failed = !success;
    }
}
impl Storage {
    pub fn new(
        paths: &Paths,
        workspace: PathBuf,
        copies: Arc<Housekeeper>,
        admission: Arc<dyn Admission>,
    ) -> Arc<Self> {
        let schedule = read::<Schedule>(&paths.data.join("storage-schedule.json"))
            .filter(|s| s.valid())
            .unwrap_or_default();
        let history = read::<History>(&paths.data.join("storage-history.json")).unwrap_or_default();
        let now = local_hour(Timestamp::now());
        let last_slot = history
            .latest()
            .map(|at| schedule.slot(local_hour(at)))
            .unwrap_or_else(|| schedule.slot(now));
        Arc::new(Self {
            stop: AtomicBool::new(false),
            home: paths.home.clone(),
            workspace,
            data: paths.data.clone(),
            copies,
            admission,
            state: Mutex::new(State {
                schedule,
                history,
                last_slot,
                running: false,
                failed: false,
            }),
        })
    }
    pub fn start(self: &Arc<Self>) -> Lifetime {
        let service = self.clone();
        Lifetime(
            self.clone(),
            tokio::spawn(async move {
                loop {
                    service.trigger(false);
                    tokio::time::sleep(Duration::from_secs(60)).await;
                }
            })
            .abort_handle(),
        )
    }
    pub fn report(&self) -> Report {
        let state = self.state.lock().unwrap();
        Report {
            hour: state.schedule.hour,
            every_hours: state.schedule.every_hours,
            running: state.running,
            failed: state.failed,
            scanned_at: state.history.latest(),
            categories: state.history.estimates(),
        }
    }
    fn configure(&self, schedule: Schedule) -> std::io::Result<()> {
        let mut state = self.state.lock().unwrap();
        private_files::replace(
            &self.data.join("storage-schedule.json"),
            &serde_json::to_vec(&schedule)?,
        )?;
        state.schedule = schedule;
        state.last_slot = schedule.slot(local_hour(Timestamp::now()));
        Ok(())
    }
    fn trigger(self: &Arc<Self>, manual: bool) {
        let mut state = self.state.lock().unwrap();
        let slot = state.schedule.slot(local_hour(Timestamp::now()));
        if state.running || (!manual && state.last_slot >= slot) {
            return;
        }
        state.last_slot = slot;
        state.running = true;
        state.failed = false;
        let service = self.clone();
        tokio::spawn(async move {
            let success = service.attempt(manual).await;
            let mut state = service.state.lock().unwrap();
            state.finish(local_hour(Timestamp::now()), success);
        });
    }
    async fn attempt(self: &Arc<Self>, manual: bool) -> bool {
        let request = AdmissionRequest {
            ios_runtime: None,
            workload: None,
            kind: Kind::Run,
            holder_pid: None,
            size: Some(Cores::ONE),
            label: Some("elsecall storage scan".into()),
            placement: Placement::Pinned,
            urgency: if manual {
                Urgency::Interactive {
                    hold_limit_ms: Some(600_000),
                }
            } else {
                Urgency::Deferrable {
                    deadline: Timestamp::now().after(Duration::from_secs(1800)),
                    at_deadline: AtDeadline::Skip,
                }
            },
            workspace: None,
            settings: None,
        };
        let Ok(id) = self.admission.admit(request).await else {
            return false;
        };
        let service = self.clone();
        let success = tokio::task::spawn_blocking(move || service.collect())
            .await
            .is_ok_and(|r| r.is_ok());
        self.admission.end(
            &id,
            RunEnded::Exited {
                plan_observation: None,
                exit_code: if success { 0 } else { 1 },
                cpu_ms: None,
                run_phases: None,
            },
        );
        success
    }
    fn check_stop(&self) -> std::io::Result<()> {
        if self.stop.load(Ordering::Relaxed) {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        Ok(())
    }
    fn collect(&self) -> std::io::Result<()> {
        let (mut sizes, device) = scan::measure(&self.home, &self.workspace, &self.stop)?;
        self.check_stop()?;
        let mut copies = Size::default();
        match self.copies.listing() {
            Ok(listing) => {
                for copy in listing.copies {
                    match std::fs::symlink_metadata(copy.location) {
                        Ok(m) if m.dev() != device => continue,
                        Ok(_) if copy.size_bytes.is_some() => {
                            copies.bytes += copy.size_bytes.unwrap()
                        }
                        _ => copies.partial = true,
                    }
                }
            }
            Err(_) => copies.partial = true,
        }
        sizes.insert(Category::WorkspaceCopies, copies);
        self.check_stop()?;
        let at = Timestamp::now();
        let mut history = self.state.lock().unwrap().history.clone();
        history.record(Sample {
            day: local_hour(at).div_euclid(24),
            at,
            sizes,
        });
        private_files::replace(
            &self.data.join("storage-history.json"),
            &serde_json::to_vec(&history)?,
        )?;
        self.state.lock().unwrap().history = history;
        Ok(())
    }
}
fn read<T: serde::de::DeserializeOwned>(path: &std::path::Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn finishing_a_long_scan_consumes_crossed_slots() {
        let mut state = State {
            schedule: Schedule {
                hour: 3,
                every_hours: 1,
            },
            history: History::default(),
            last_slot: 3,
            running: true,
            failed: false,
        };
        state.finish(5, true);
        assert_eq!(state.last_slot, 5);
        assert!(!state.running);
    }
}
