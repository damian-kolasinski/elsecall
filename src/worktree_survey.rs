//! What the worktree report asks on this member: the operating system's processes
//! and this member's own request records.
use elsecall_contract::scheduling_model::timestamp::Timestamp;
use elsecall_host::{
    cancellation::Cancellation,
    os_processes::open_paths::{self, ProcessPaths},
    paths::Paths,
};
use elsecall_scheduling::{
    records::Records, service::Scheduler, workspace_activity::WorkspaceActivity,
};
use elsecall_workspace::{
    housekeeping::clock,
    worktrees::{
        Worktrees,
        judgment::Cause,
        keep_list::KeepList,
        survey::{Processes, RunHistory, Survey},
    },
};
use std::{path::PathBuf, sync::Arc};

pub(crate) fn worktrees(paths: &Paths, scheduler: &Arc<Scheduler>) -> Arc<Worktrees> {
    let directory = paths.data.join("worktrees");
    let survey = Survey {
        home: paths.home.clone(),
        processes: Box::new(ThisMac),
        runs: Box::new(RequestRecords(paths.records())),
        keep: KeepList::new(directory.join("keep.json")),
        clock: clock::from_environment(),
    };
    let capacity = scheduler.clone();
    Worktrees::new(
        survey,
        Arc::new(scheduler.clone()),
        Box::new(move || capacity.member_state().capacity.capacity),
        directory,
    )
}

/// The operating system's own answer.
struct ThisMac;
impl Processes for ThisMac {
    fn all(&self, cancellation: &Cancellation) -> Result<Vec<ProcessPaths>, Cause> {
        open_paths::all(cancellation).map_err(|_| Cause::Unreadable)
    }
}

/// This member's request records.
struct RequestRecords(PathBuf);
impl RunHistory for RequestRecords {
    fn since(&self, since: Timestamp) -> Result<Vec<WorkspaceActivity>, Cause> {
        Records::open_read_only(&self.0)
            .and_then(|records| records.workspace_activity(since))
            .map_err(|_| Cause::Unreadable)
    }
}
