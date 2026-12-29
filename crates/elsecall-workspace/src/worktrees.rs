//! Which git worktrees on this Mac nobody needs any more. It only reports: nothing
//! here deletes, moves or changes a worktree, and there is no option to.
//!
//! [`judgment`] holds the rules, [`survey`] gathers what they need.
mod accounts;
#[cfg(test)]
mod accounts_tests;
mod activity;
mod commits;
mod contents;
mod discovery;
mod index;
mod inventory;
pub mod judgment;
pub mod keep_list;
mod landing;
mod large_files;
mod modules;
mod neighbours;
mod place;
mod reading_git;
mod rebuildable;
mod recorded;
mod report;
mod scratch;
pub mod sessions;
mod submodules;
pub mod survey;
#[cfg(test)]
mod test_mac;
mod together;
mod transport;

use crate::housekeeping::schedule::Admission;
use elsecall_contract::{
    failure::Failure,
    scheduling_model::{
        capacity::Cores,
        request::{AdmissionRequest, Kind, Placement, Urgency},
        timestamp::Timestamp,
    },
};
use elsecall_host::{cancellation::Cancellation, private_files};
use elsecall_scheduling::messages::RunEnded;
use keep_list::Unchanged;
use report::{Report, Summary};
use serde::{Deserialize, Serialize};
use sessions::Elsewhere;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use survey::Survey;
pub use transport::{Args, routes, run};

/// How long a scan waits for room before it gives up.
const HOLD_LIMIT_MS: u64 = 600_000;
/// The longest a scan may take. Checks not made by then could not tell, so the
/// worktrees they are about are kept.
const SCAN_LIMIT: Duration = Duration::from_secs(20 * 60);
/// The cores a scan is admitted for, where the member has them.
const CORES: u32 = survey::WORKERS as u32;

/// What `elsecall worktrees` answers, with the whole report or only its summary.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Status<R = Report> {
    /// A scan is waiting for room or under way.
    pub running: bool,
    /// Why the last scan ended without a report, or could not save it.
    pub error: Option<Failure>,
    pub scanned_at: Option<Timestamp>,
    /// The worktrees and folders the operator always keeps; `None` if the list
    /// cannot be read.
    pub kept: Option<Vec<PathBuf>>,
    pub report: Option<R>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_step: Option<String>,
}
impl Status {
    fn summary(self) -> Status<Summary> {
        Status {
            running: self.running,
            error: self.error,
            scanned_at: self.scanned_at,
            kept: self.kept,
            report: self.report.map(Report::summary),
            next_step: self.next_step,
        }
    }
}

/// This member's capacity, which a request must fit in.
pub type Capacity = Box<dyn Fn() -> Cores + Send + Sync>;

/// Scans on request, one at a time, and keeps the latest report.
pub struct Worktrees {
    survey: Survey,
    admission: Arc<dyn Admission>,
    capacity: Capacity,
    files: Files,
    /// Called off when the service ends.
    service: Cancellation,
    state: Mutex<State>,
}
struct State {
    /// The scan waiting for room or under way.
    scan: Option<Cancellation>,
    error: Option<Failure>,
    report: Option<Report>,
}

/// Where the latest report is kept across restarts.
struct Files {
    directory: PathBuf,
}
impl Files {
    fn report(&self) -> PathBuf {
        self.directory.join("report.json")
    }
    /// There from when a scan is asked for until its report is saved. A service that
    /// starts and finds it knows that the report beside it is not the latest scan's,
    /// however that ended: stopped, refused by an update, or without room.
    fn scanning(&self) -> PathBuf {
        self.directory.join("scanning")
    }
    fn save(&self, path: &Path, bytes: &[u8]) -> Result<(), Failure> {
        private_files::directory(&self.directory)?;
        private_files::replace(path, bytes).map_err(|e| Failure::io("Save the worktree report", e))
    }
}

/// Calls everything off when the service ends in any way.
pub struct Lifetime(Arc<Worktrees>);
impl Drop for Lifetime {
    fn drop(&mut self) {
        self.0.call_off();
    }
}

impl Worktrees {
    /// `directory` is private to the report and its keep list.
    pub fn new(
        survey: Survey,
        admission: Arc<dyn Admission>,
        capacity: Capacity,
        directory: PathBuf,
    ) -> Arc<Self> {
        let files = Files { directory };
        let report = std::fs::read(files.report())
            .ok()
            .and_then(|text| serde_json::from_slice(&text).ok());
        let error = files
            .scanning()
            .exists()
            .then(|| incomplete("The last scan ended without a saved report."));
        Arc::new(Self {
            survey,
            admission,
            capacity,
            files,
            service: Cancellation::default(),
            state: Mutex::new(State {
                scan: None,
                error,
                report,
            }),
        })
    }

    pub fn lifetime(self: &Arc<Self>) -> Lifetime {
        Lifetime(self.clone())
    }

    fn call_off(&self) {
        self.service.call_off();
        if let Some(scan) = &self.state().scan {
            scan.call_off();
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().expect("no panic while held")
    }

    fn status(&self) -> Status {
        let state = self.state();
        let (running, error) = (state.scan.is_some(), state.error.clone());
        let report = state.report.clone();
        drop(state);
        let kept = self.survey.keep.read();
        Status {
            running,
            error,
            scanned_at: report.as_ref().map(|report| report.finished_at),
            next_step: match (&report, running) {
                (_, true) => {
                    Some("Run elsecall worktrees --summary until running is false.".into())
                }
                (None, false) => Some("Run elsecall worktrees scan.".into()),
                (Some(_), false) => None,
            },
            report: report.map(|report| report.keeping(&kept)),
            kept: kept.ok(),
        }
    }

    fn keep(&self, path: &Path) -> Result<Vec<PathBuf>, Unchanged> {
        // The state's lock also orders changes to the list.
        let _state = self.state();
        self.survey.keep.add(path)
    }

    fn take_off(&self, path: &Path) -> Result<Vec<PathBuf>, Unchanged> {
        let _state = self.state();
        self.survey.keep.take_off(path)
    }

    /// `elsewhere` is ignored when it joins a scan somebody else asked for.
    fn scan(self: &Arc<Self>, elsewhere: Elsewhere) {
        let mut state = self.state();
        if state.scan.is_some() || self.service.is_called_off() {
            return;
        }
        let waiting = Cancellation::default();
        state.scan = Some(waiting);
        state.error = None;
        // Without this note a scan that comes to nothing only goes unmentioned after
        // the next start.
        let _ = self.files.save(&self.files.scanning(), b"");
        drop(state);
        let worktrees = self.clone();
        tokio::spawn(async move {
            let scanned = worktrees.admitted_scan(elsewhere).await;
            let mut state = worktrees.state();
            state.scan = None;
            if matches!(scanned, Ok((_, Ok(())))) {
                let _ = private_files::remove_file(&worktrees.files.scanning());
            }
            match scanned {
                Ok((report, saved)) => {
                    state.report = Some(report);
                    state.error = saved.err();
                }
                Err(failure) => state.error = Some(failure),
            }
        });
    }

    /// The report, and whether it was saved.
    async fn admitted_scan(
        self: &Arc<Self>,
        elsewhere: Elsewhere,
    ) -> Result<(Report, Result<(), Failure>), Failure> {
        let id = self
            .admission
            .admit(AdmissionRequest {
                ios_runtime: None,
                workload: None,
                kind: Kind::Run,
                holder_pid: None,
                size: Some(Cores::from_millis(1000 * CORES).min((self.capacity)())),
                label: Some("elsecall worktree scan".into()),
                placement: Placement::Pinned,
                urgency: Urgency::Interactive {
                    hold_limit_ms: Some(HOLD_LIMIT_MS),
                },
                workspace: None,
                settings: None,
            })
            .await?;
        let scan = Cancellation::within(SCAN_LIMIT);
        self.state().scan = Some(scan.clone());
        if self.service.is_called_off() {
            scan.call_off();
        }
        let worktrees = self.clone();
        let scanned = tokio::task::spawn_blocking(move || worktrees.scan_now(&elsewhere, &scan))
            .await
            .unwrap_or_else(|_| Err(incomplete("The scan ended unexpectedly.")));
        self.admission.end(
            &id,
            RunEnded::Exited {
                plan_observation: None,
                exit_code: i32::from(scanned.is_err()),
                cpu_ms: None,
                run_phases: None,
            },
        );
        scanned
    }

    fn scan_now(
        &self,
        elsewhere: &Elsewhere,
        scan: &Cancellation,
    ) -> Result<(Report, Result<(), Failure>), Failure> {
        scratch::clear_abandoned(&std::env::temp_dir());
        let report = self
            .survey
            .report(elsewhere, scan)
            .map_err(|_| incomplete("The service stopped during the scan."))?;
        let text = serde_json::to_vec(&report).expect("a report serializes");
        let saved = self.files.save(&self.files.report(), &text);
        Ok((report, saved))
    }
}

fn incomplete(message: &str) -> Failure {
    Failure::new(
        "worktree_scan_incomplete",
        message,
        "Run elsecall worktrees scan again; if it keeps failing, run elsecall doctor.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use elsecall_contract::{failure::Result, scheduling_model::run_id::RunId};
    use futures_util::future::BoxFuture;

    /// Admission while an update holds it.
    struct Updating;
    impl Admission for Updating {
        fn admit(&self, _: AdmissionRequest) -> BoxFuture<'_, Result<RunId>> {
            Box::pin(async { Err(Failure::new("update_in_progress", "m", "h")) })
        }
        fn end(&self, _: &RunId, _: RunEnded) {}
    }

    #[tokio::test]
    async fn a_scan_an_update_refused_is_still_known_after_the_restart() {
        let mac = test_mac::mac();
        let service = || {
            let capacity = Box::new(|| Cores::from_millis(4000));
            let directory = mac.home.join("private/worktrees");
            Worktrees::new(mac.survey(), Arc::new(Updating), capacity, directory)
        };
        let error = |service: &Arc<Worktrees>| service.status().error.map(|error| error.code);
        let first = service();
        assert_eq!(error(&first), None);
        first.scan(Elsewhere::default());
        while first.status().running {
            tokio::task::yield_now().await;
        }
        assert_eq!(error(&first).as_deref(), Some("update_in_progress"));
        let updated = service();
        assert_eq!(error(&updated).as_deref(), Some("worktree_scan_incomplete"));
    }
}
