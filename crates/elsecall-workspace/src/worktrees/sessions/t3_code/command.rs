//! The `t3` command: what is asked of it, and what it says.
use crate::worktrees::{
    judgment::Cause,
    place::Place,
    sessions::{T3CODE_HOME, ask},
};
use elsecall_contract::scheduling_model::timestamp::Timestamp;
use elsecall_host::cancellation::Cancellation;
use serde::{Deserialize, de::DeserializeOwned};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

/// Listing a project of several hundred threads takes seconds.
pub(super) const TIMEOUT: Duration = Duration::from_secs(60);
/// Showing one takes well under a second, but T3 Code never finishes showing some
/// whose last run failed or was interrupted.
pub(super) const SHOWN_WITHIN: Duration = Duration::from_secs(10);
/// How many threads may stay without an answer before it counts as hanging itself.
const UNANSWERED: usize = 8;
/// How often a project is listed at most for one question.
const LISTINGS: usize = 5;

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Listed {
    pub(super) thread_id: String,
    pub(super) project_id: String,
    settled: bool,
    status: String,
    /// Null while it is not settled. When T3 Code settled it by itself, this is when
    /// it was last active.
    #[serde(default)]
    settled_at: Option<Timestamp>,
    /// Moves without anybody using the thread, also after it is settled.
    updated_at: Timestamp,
    #[serde(default)]
    pending_background_tasks: Vec<Task>,
}
impl Listed {
    pub(super) fn is_open(&self) -> bool {
        is_open(self.settled, &self.status, &self.pending_background_tasks)
    }
    /// Until when a settled thread can have been used.
    pub(super) fn done_at(&self) -> Timestamp {
        self.settled_at.unwrap_or(self.updated_at)
    }
}

#[derive(Deserialize)]
pub(super) struct Shown {
    thread: Thread,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Thread {
    settled: bool,
    status: String,
    /// Null for a thread that works in the project's own folder; the field itself
    /// must be there.
    #[serde(deserialize_with = "Option::deserialize")]
    pub(super) worktree_path: Option<PathBuf>,
    #[serde(default)]
    pub(super) pending_background_tasks: Vec<Task>,
}
impl Thread {
    pub(super) fn is_open(&self) -> bool {
        is_open(self.settled, &self.status, &self.pending_background_tasks)
    }
}

/// Something a thread waits on.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Task {
    pub(super) task_id: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    child_thread_id: Option<String>,
}
/// Who works on a task.
pub(super) enum Worker {
    /// The thread itself, where it works.
    Itself,
    Subagent {
        thread: String,
    },
    /// Somebody who can be anywhere.
    Unnamed,
}
impl Task {
    pub(super) fn worker(&self) -> Worker {
        match (&self.child_thread_id, self.kind.as_str()) {
            (Some(thread), _) => Worker::Subagent {
                thread: thread.clone(),
            },
            (None, "command" | "monitor") => Worker::Itself,
            (None, _) => Worker::Unnamed,
        }
    }
}

/// Settled alone does not say that a thread is done: it can be at work again.
fn is_open(settled: bool, status: &str, waits_on: &[Task]) -> bool {
    !settled || !at_rest(status) || !waits_on.is_empty()
}

/// Whether nothing is running or waiting in a thread with this status. A status
/// this does not know counts as running.
pub(super) fn at_rest(status: &str) -> bool {
    matches!(
        status,
        "idle" | "completed" | "failed" | "cancelled" | "interrupted" | "rolled_back"
    )
}

pub(super) enum Said<T> {
    Answer(T),
    /// It refused, and why.
    Refused(String),
}
/// Whether the command may ask git which repository a path belongs to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Git {
    Usable,
    Hidden,
}
/// A project a path stands for, with its threads. One without threads is not always
/// named.
pub(super) struct Project {
    pub(super) id: Option<String>,
    pub(super) threads: Vec<Listed>,
}

/// The command, asked about one data folder. Each has a server of its own.
pub(super) struct T3 {
    program: PathBuf,
    home: PathBuf,
    data: PathBuf,
    timeout: Duration,
    shown_within: Duration,
    cancellation: Cancellation,
    /// The threads each project was seen to have.
    seen: Mutex<BTreeMap<String, BTreeSet<String>>>,
    /// Threads it did not show in time.
    unanswered: AtomicUsize,
    /// Once it hangs, every other question would wait as long.
    silent: AtomicBool,
}

impl T3 {
    pub(super) fn new(
        program: &Path,
        home: &Path,
        data: &Path,
        (timeout, shown_within): (Duration, Duration),
        cancellation: &Cancellation,
    ) -> Self {
        Self {
            program: program.into(),
            home: home.into(),
            data: data.into(),
            timeout,
            shown_within,
            cancellation: cancellation.clone(),
            seen: Mutex::default(),
            unanswered: AtomicUsize::new(0),
            silent: AtomicBool::new(false),
        }
    }

    /// Where T3 Code makes worktrees, unless it is set to another folder.
    pub(super) fn own_worktrees(&self) -> Place {
        Place::of(&self.data.join("worktrees"))
    }

    fn ask<T: DeserializeOwned>(
        &self,
        arguments: &[&str],
        git: Git,
        timeout: Duration,
    ) -> Result<Said<T>, Cause> {
        if self.silent.load(Ordering::Relaxed) {
            return Err(Cause::TimedOut);
        }
        let mut environment = vec![(T3CODE_HOME.into(), self.data.clone().into())];
        if git == Git::Hidden {
            // Its own folder stays, for an interpreter that is beside it.
            let beside = self.program.parent().unwrap_or(Path::new("/"));
            environment.push(("PATH".into(), beside.into()));
        }
        let answer = ask(
            &self.program,
            arguments,
            &self.home,
            &environment,
            timeout,
            &self.cancellation,
        )?;
        if !answer.status.success() {
            return Ok(Said::Refused(
                String::from_utf8_lossy(&answer.explanation).into_owned(),
            ));
        }
        serde_json::from_slice(&answer.stdout)
            .map(Said::Answer)
            .map_err(|_| Cause::NoAnswer)
    }

    /// Lists until a listing has nothing new. The command reads a long list in pages,
    /// the latest used first, so a thread that is used meanwhile moves from a page
    /// still to come to one already read, and is in neither.
    fn list(&self, project: &str, git: Git) -> Result<Said<Vec<Listed>>, Cause> {
        let question = ["thread", "list", "--project", project, "--json"];
        let mut threads = BTreeMap::new();
        for listing in 0..LISTINGS {
            let said = self.ask(&question, git, self.timeout);
            let said = said.inspect_err(|cause| {
                if *cause == Cause::TimedOut {
                    self.silent.store(true, Ordering::Relaxed);
                }
            });
            let listed: Vec<Listed> = match said? {
                Said::Answer(listed) => listed,
                Said::Refused(refusal) if listing == 0 => return Ok(Said::Refused(refusal)),
                Said::Refused(_) => return Err(Cause::NoAnswer),
            };
            let complete = self.has_nothing_new(project, &listed);
            threads.extend(listed.into_iter().map(|t| (t.thread_id.clone(), t)));
            if complete {
                return Ok(Said::Answer(threads.into_values().collect()));
            }
        }
        Err(Cause::NoAnswer)
    }

    /// Whether the project was listed before, by whichever path, with all of these.
    fn has_nothing_new(&self, question: &str, listed: &[Listed]) -> bool {
        let project = listed.first().map_or(question, |first| &first.project_id);
        let mut seen = self.seen.lock().expect("no panic while held");
        let is_first = !seen.contains_key(project);
        let known = seen.entry(project.to_owned()).or_default();
        let before = known.len();
        known.extend(listed.iter().map(|thread| thread.thread_id.clone()));
        !is_first && known.len() == before
    }

    pub(super) fn projects(&self, checkout: &Place, git: Git) -> Result<Vec<Project>, Cause> {
        // A path that is not UTF-8 cannot be asked about.
        let path = checkout.path().to_str().ok_or(Cause::NoAnswer)?;
        let refusal = match self.list(path, git)? {
            Said::Answer(threads) => {
                let id = threads.first().map(|thread| thread.project_id.clone());
                return Ok(vec![Project { id, threads }]);
            }
            Said::Refused(refusal) => refusal,
        };
        if refusal.contains("No T3 Code project matches") {
            return Ok(Vec::new());
        }
        let projects = named(&refusal).ok_or(Cause::NoAnswer)?;
        let listed = projects
            .into_iter()
            .map(|id| match self.list(&id, Git::Usable)? {
                Said::Answer(threads) => Ok(Project {
                    id: Some(id),
                    threads,
                }),
                Said::Refused(_) => Err(Cause::NoAnswer),
            });
        listed.collect()
    }

    pub(super) fn thread(&self, id: &str) -> Result<Said<Thread>, Cause> {
        let shown = self
            .ask::<Shown>(
                &["thread", "show", id, "--json", "--messages", "0"],
                Git::Usable,
                self.shown_within,
            )
            .inspect_err(|cause| {
                if *cause == Cause::TimedOut
                    && self.unanswered.fetch_add(1, Ordering::Relaxed) + 1 >= UNANSWERED
                {
                    self.silent.store(true, Ordering::Relaxed);
                }
            })?;
        Ok(match shown {
            Said::Answer(shown) => Said::Answer(shown.thread),
            Said::Refused(refusal) => Said::Refused(refusal),
        })
    }
}

/// The IDs in "… several projects: Title (ID), Title (ID). Pass a project id
/// instead.", or `None` if any of them cannot be made out.
pub(super) fn named(refusal: &str) -> Option<BTreeSet<String>> {
    let (_, projects) = refusal.split_once("several projects: ")?;
    let (projects, _) = projects.rsplit_once("). Pass a project id instead.")?;
    let ids = projects.split("), ").map(|project| {
        let (_, id) = project.rsplit_once('(')?;
        is_id(id).then(|| id.to_owned())
    });
    ids.collect()
}

/// Whether this is a project's ID: a UUID, which can have a prefix, as `mcp:<UUID>`.
fn is_id(text: &str) -> bool {
    let (prefix, uuid) = text.rsplit_once(':').unwrap_or(("t3", text));
    let mut letters = prefix.bytes();
    letters.next().is_some_and(|b| b.is_ascii_alphabetic())
        && letters.all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && uuid.len() == 36
        && uuid.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}
