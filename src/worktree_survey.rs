//! What the worktree report asks on this member: the installed tools' sessions, the
//! operating system's processes and this member's own request records.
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
        sessions::{
            Elsewhere, SessionSource, claude_code::ClaudeCode, codex::Codex, t3_code::T3Code,
        },
        survey::{Processes, RunHistory, Survey},
    },
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

pub(crate) fn worktrees(paths: &Paths, scheduler: &Arc<Scheduler>) -> Arc<Worktrees> {
    let directory = paths.data.join("worktrees");
    let home = paths.home.clone();
    let survey = Survey {
        home: home.clone(),
        tools: Box::new(move |elsewhere| tools(&home, elsewhere)),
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

fn tools(home: &Path, elsewhere: &Elsewhere) -> Vec<Box<dyn SessionSource>> {
    let Elsewhere {
        t3,
        claude,
        t3_data,
        claude_data,
        codex_data,
    } = elsewhere;
    vec![
        Box::new(T3Code::new(home, t3.as_deref(), t3_data.as_deref())),
        Box::new(Codex::new(home, codex_data.as_deref())),
        Box::new(ClaudeCode::new(
            home,
            claude.as_deref(),
            claude_data.as_deref(),
        )),
    ]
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
