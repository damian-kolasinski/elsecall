//! Whether a worktree is stale: the rules, apart from how anything is found out.
//!
//! A worktree is stale only when nobody owns it and deleting it would lose
//! nothing, and each needs positive evidence. A check that could not tell is an
//! answer of its own ([`Answer::CannotTell`]), so it can never pass for "no", and
//! a check nobody made counts as one that could not tell.
use elsecall_contract::scheduling_model::timestamp::Timestamp;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, time::Duration};

/// How long a worktree must be untouched. No session that is done shortens it: a tool
/// also ends sessions by itself, and can leave out others that work in the same place.
pub const QUIET: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Everything asked about a worktree, cheapest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Check {
    /// Whether the folder is the worktree git lists there.
    Folder,
    KeepList,
    Lock,
    NestedCheckouts,
    T3CodeThreads,
    CodexSessions,
    ClaudeCodeSessions,
    Processes,
    ElsecallRuns,
    BorrowedObjects,
    SubmoduleWorktrees,
    Quiet,
    Operation,
    Commits,
    LeftBehind,
    PrivateRefs,
    WorkingTree,
    IgnoredFiles,
    Submodules,
    LinkedFrom,
}
impl Check {
    pub const ALL: [Check; 20] = [
        Check::Folder,
        Check::KeepList,
        Check::Lock,
        Check::NestedCheckouts,
        Check::T3CodeThreads,
        Check::CodexSessions,
        Check::ClaudeCodeSessions,
        Check::Processes,
        Check::ElsecallRuns,
        Check::BorrowedObjects,
        Check::SubmoduleWorktrees,
        Check::Quiet,
        Check::Operation,
        Check::Commits,
        Check::LeftBehind,
        Check::PrivateRefs,
        Check::WorkingTree,
        Check::IgnoredFiles,
        Check::Submodules,
        Check::LinkedFrom,
    ];
}

/// Why a check could not tell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cause {
    TimedOut,
    /// A command failed, or printed something else than expected.
    CommandFailed,
    /// A file, folder or process could not be read.
    Unreadable,
    /// More than the check is prepared to read.
    TooLarge,
    /// The tool that would know is installed but did not answer.
    NoAnswer,
    /// The repository keeps its refs and their history in another way than as files,
    /// which this does not read.
    UnsupportedRefStorage,
    /// The repository keeps no record of where its HEAD has been.
    NoReflog,
    /// The program that would answer is inside a checkout that is being looked at, so
    /// whoever can write there decides what it does. It is not run.
    ProgramInCheckout,
    /// Files are marked so that git does not report changes to them.
    HiddenFromGit,
    /// Something is there that git neither tracks nor names as untracked or ignored.
    UnknownToGit,
    /// Another volume is mounted in there, and nothing looks into it.
    OtherVolume,
    /// The folder is not the worktree git lists for it, as after it was replaced.
    NotRegistered,
    /// git's settings send it to the files of another folder than the one looked at.
    OtherWorkingTree,
    /// The repository a folder belongs to is not where the folder says: it was moved
    /// or deleted, or its volume is not mounted.
    RepositoryMissing,
    /// The folder lost the file that says which repository it belongs to.
    GitFileMissing,
    /// The check was not made.
    NotChecked,
}

/// A check that could not tell: why, and the file or folder it was about, where that
/// is not the worktree itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Doubt {
    pub cause: Cause,
    pub at: Option<String>,
}
impl Doubt {
    pub fn about(cause: Cause, at: &std::path::Path) -> Self {
        Self {
            cause,
            at: Some(at.to_string_lossy().into_owned()),
        }
    }
}
impl From<Cause> for Doubt {
    fn from(cause: Cause) -> Self {
        Self { cause, at: None }
    }
}

/// A reason somebody or something still needs the worktree.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum Need {
    KeepListed,
    Locked,
    ContainsCheckout {
        path: String,
    },
    /// Another folder, such as a copy, names the worktree's own git directory.
    UsedByCopy {
        path: String,
    },
    OpenSession {
        tool: Tool,
        sessions: usize,
    },
    ProcessUsing {
        pids: Vec<u32>,
    },
    ElsecallRunActive,
    ObjectsBorrowed {
        by: String,
    },
    /// A worktree of one of its submodules, whose repository would go with it.
    SubmoduleWorktree {
        path: String,
    },
    RecentActivity {
        activity: Activity,
        at: Timestamp,
        quiet_hours_needed: u64,
    },
    LinkedFrom {
        path: String,
    },
}

/// What deleting the worktree would lose.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum Loss {
    UncommittedChanges {
        files: usize,
    },
    UntrackedFiles {
        files: usize,
    },
    OperationInProgress {
        operation: Operation,
    },
    /// Commits that are neither on a remote-tracking ref nor in what the default
    /// branch took over. A local branch that holds them outlives the worktree.
    UnpushedCommits {
        commits: usize,
        held_by_local_branch: bool,
    },
    /// Commits no branch, tag or remote leads to, only the worktree's record of
    /// where HEAD has been, which goes with it.
    LeftBehindCommits {
        commits: usize,
    },
    /// A submodule's commits that only a tag leads to. The tag can be the remote's
    /// own: git does not say where a tag came from.
    TaggedCommits {
        commits: usize,
    },
    /// Refs only this worktree has that lead to such commits.
    PrivateRefs {
        refs: usize,
    },
    /// Tracked files with other content than git recorded, though it calls them unchanged:
    /// a filter left something out when they were added, or put a pointer in its place.
    UnrecordedContent {
        files: usize,
        examples: Vec<String>,
    },
    /// A submodule's stash lives in the worktree's own git directory.
    SubmoduleStash,
    /// A repository, or a worktree of one, among tracked files, where git passes it over.
    NestedRepository {
        path: String,
    },
    /// Ignored files that are not recognised as rebuildable and that the main
    /// checkout does not have with the same content.
    IgnoredFiles {
        files: usize,
        examples: Vec<String>,
    },
}

/// A loss, and the submodule it is in.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Lost {
    #[serde(flatten)]
    pub what: Loss,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submodule: Option<String>,
}
impl From<Loss> for Lost {
    fn from(what: Loss) -> Self {
        Self {
            what,
            submodule: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    Rebase,
    Merge,
    CherryPick,
    Revert,
    Bisect,
    /// git's own lock on the index: a command is running, or was cut short.
    IndexLocked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Activity {
    FileChange,
    /// A commit, checkout or anything else that moved HEAD.
    GitHead,
    ElsecallRun,
    Session,
}

/// A tool whose sessions own worktrees.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tool {
    T3Code,
    Codex,
    ClaudeCode,
}
impl Tool {
    pub fn check(self) -> Check {
        match self {
            Tool::T3Code => Check::T3CodeThreads,
            Tool::Codex => Check::CodexSessions,
            Tool::ClaudeCode => Check::ClaudeCodeSessions,
        }
    }
}

/// What one check established.
#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    /// Looked, and nothing speaks against deleting.
    Clear,
    Needed(Need),
    Loses(Vec<Lost>),
    CannotTell(Doubt),
}
impl Answer {
    pub fn losing(losses: Vec<Lost>) -> Self {
        if losses.is_empty() {
            Answer::Clear
        } else {
            Answer::Loses(losses)
        }
    }
}
impl<D: Into<Doubt>> From<Result<Answer, D>> for Answer {
    fn from(result: Result<Answer, D>) -> Self {
        result.unwrap_or_else(|doubt| Answer::CannotTell(doubt.into()))
    }
}

/// The answers gathered about one worktree.
#[derive(Clone, Debug, Default)]
pub struct Evidence(BTreeMap<Check, Answer>);
impl Evidence {
    pub fn record(&mut self, check: Check, answer: impl Into<Answer>) {
        self.0.insert(check, answer.into());
    }
    /// Whether the answers so far already keep the worktree, so that costlier
    /// checks cannot change the outcome.
    pub fn keeps(&self) -> bool {
        self.0
            .values()
            .any(|a| matches!(a, Answer::Needed(_) | Answer::CannotTell(_)))
    }
    pub fn not_checked(&self) -> Vec<Check> {
        Check::ALL
            .into_iter()
            .filter(|check| !self.0.contains_key(check))
            .collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Stale,
    NeedsDecision,
    Kept,
}

/// Why a worktree is not stale.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Reason {
    CannotTell(Unknown),
    Needed(Need),
    Loses(Lost),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Unknown {
    code: CannotTellCode,
    pub check: Check,
    pub cause: Cause,
    /// The file or folder that could not be read, where it is not the worktree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum CannotTellCode {
    CannotTell,
}
impl Unknown {
    pub fn new(check: Check, doubt: impl Into<Doubt>) -> Self {
        let Doubt { cause, at } = doubt.into();
        Self {
            code: CannotTellCode::CannotTell,
            check,
            cause,
            path: at,
        }
    }
}

pub fn judge(evidence: &Evidence) -> (Outcome, Vec<Reason>) {
    let mut reasons = Vec::new();
    let (mut kept, mut loses) = (evidence.keeps(), false);
    for (check, answer) in &evidence.0 {
        match answer {
            Answer::Clear => (),
            Answer::Needed(need) => reasons.push(Reason::Needed(need.clone())),
            Answer::CannotTell(doubt) => {
                reasons.push(Reason::CannotTell(Unknown::new(*check, doubt.clone())));
            }
            Answer::Loses(losses) => {
                loses = true;
                reasons.extend(losses.iter().cloned().map(Reason::Loses));
            }
        }
    }
    if !kept {
        // Nothing keeps it, so every check should have been made.
        for check in evidence.not_checked() {
            kept = true;
            reasons.push(Reason::CannotTell(Unknown::new(check, Cause::NotChecked)));
        }
    }
    let outcome = match (kept, loses) {
        (true, _) => Outcome::Kept,
        (false, true) => Outcome::NeedsDecision,
        (false, false) => Outcome::Stale,
    };
    (outcome, reasons)
}

/// Whether the worktree has been quiet long enough since `last`, the latest
/// activity found. A time in the future counts as activity now.
pub fn quiet(now: Timestamp, last: Option<(Timestamp, Activity)>) -> Answer {
    match last {
        Some((at, activity)) if now.since(at) < QUIET => Answer::Needed(Need::RecentActivity {
            activity,
            at,
            quiet_hours_needed: QUIET.as_secs() / 3600,
        }),
        _ => Answer::Clear,
    }
}

#[cfg(test)]
#[path = "judgment_tests.rs"]
mod tests;
