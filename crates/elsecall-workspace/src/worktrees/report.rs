//! What a scan found, as `elsecall worktrees` prints it and as it is kept until the
//! next one. It names folders and branches, so it stays on the Mac it describes.
use super::{
    judgment::{Activity, Cause, Check, Need, Outcome, Reason, Tool, Unknown},
    keep_list,
    place::Place,
};
use elsecall_contract::scheduling_model::timestamp::Timestamp;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Report {
    pub started_at: Timestamp,
    pub finished_at: Timestamp,
    pub outcomes: Outcomes,
    /// How many worktrees each reason applies to.
    pub reasons: BTreeMap<String, usize>,
    pub worktrees: Vec<Judged>,
    /// Entries git still has for worktrees whose folder is gone.
    pub missing: Vec<Missing>,
    /// How each tool whose sessions own worktrees was treated.
    #[serde(default)]
    pub tools: Vec<AskedTool>,
    /// Sessions a tool lists but does not show, so where they work is not known. Only
    /// the worktrees their project is known to have are kept because of them.
    #[serde(default)]
    pub unanswered_sessions: Vec<UnansweredSession>,
    /// Folders where a tool makes worktrees that belong to no repository.
    pub leftover_folders: Vec<String>,
    /// Folders that say they belong to a repository which is not there or does not
    /// list them, so what they hold is not known.
    pub unresolved_folders: Vec<Unread>,
    /// Repositories whose worktrees could not be listed, so none was judged.
    pub unread_repositories: Vec<Unread>,
    /// Folders that could not be looked into; worktrees in them may be missing here.
    pub unread_folders: Vec<Unread>,
    /// Where repositories were looked for.
    pub searched: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcomes {
    pub stale: usize,
    pub needs_decision: usize,
    pub kept: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Judged {
    pub path: String,
    /// The repository's main checkout, or its git directory if it is bare.
    pub repository: String,
    /// `None` for a detached HEAD.
    pub branch: Option<String>,
    pub outcome: Outcome,
    pub reasons: Vec<Reason>,
    /// Checks left out because the reasons above already keep the worktree.
    pub not_checked: Vec<Check>,
    /// The latest use found by the checks that were made.
    #[serde(default)]
    pub last_activity: Option<LastActivity>,
    /// Commits checked out here that no remote has, whether or not the default
    /// branch took them over.
    #[serde(default)]
    pub commits_outside_remotes: Option<OutsideRemotes>,
    /// Blocks its files use. Clones can share them, so deleting may free less.
    #[serde(default)]
    pub allocated_bytes_may_be_shared: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutsideRemotes {
    pub commits: usize,
    /// A local branch leads to them, which outlives the worktree.
    pub held_by_local_branch: bool,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct LastActivity {
    pub at: Timestamp,
    pub activity: Activity,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Missing {
    pub path: String,
    pub repository: String,
    pub locked: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AskedTool {
    pub tool: Tool,
    #[serde(flatten)]
    pub treated: Treated,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "treated", rename_all = "snake_case")]
pub enum Treated {
    Asked,
    /// Neither the tool nor anything it leaves was found, so it owns nothing.
    NotInstalled,
    /// So it can own anything, and every worktree is kept.
    DidNotAnswer {
        cause: Cause,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UnansweredSession {
    pub tool: Tool,
    /// The tool's own ID for it.
    pub session: String,
    /// An open one may be at work in any worktree on this Mac.
    pub open: bool,
    pub cause: Cause,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Unread {
    pub path: String,
    pub cause: Cause,
}

/// A report without its lists. It has no field for one that is left out, so that
/// none can pass for an empty one.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct Summary {
    pub started_at: Timestamp,
    pub finished_at: Timestamp,
    pub outcomes: Outcomes,
    pub reasons: BTreeMap<String, usize>,
    /// Both in full: they say how far the counts can be relied on.
    pub tools: Vec<AskedTool>,
    pub unanswered_sessions: Vec<UnansweredSession>,
    /// How many entries the report lists apart from the worktrees it judged.
    pub apart: Apart,
    pub searched: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct Apart {
    pub missing: usize,
    pub leftover_folders: usize,
    pub unresolved_folders: usize,
    pub unread_repositories: usize,
    pub unread_folders: usize,
}

impl Report {
    /// The report with the keep list as it is now, which can have changed since the
    /// scan. Taking a worktree off the list calls for a new scan, since the costlier
    /// checks were left out for it.
    pub(crate) fn keeping(mut self, list: &Result<Vec<PathBuf>, Cause>) -> Self {
        for judged in &mut self.worktrees {
            let place = Place::of(Path::new(&judged.path));
            let reason = match list {
                Ok(list) if !keep_list::holds(list, &place) => continue,
                Ok(_) => Reason::Needed(Need::KeepListed),
                Err(cause) => Reason::CannotTell(Unknown::new(Check::KeepList, *cause)),
            };
            if !judged.reasons.contains(&reason) {
                judged.outcome = Outcome::Kept;
                judged.reasons.insert(0, reason);
            }
        }
        self.summed_up()
    }

    pub(crate) fn summary(self) -> Summary {
        Summary {
            started_at: self.started_at,
            finished_at: self.finished_at,
            outcomes: self.outcomes,
            reasons: self.reasons,
            tools: self.tools,
            unanswered_sessions: self.unanswered_sessions,
            apart: Apart {
                missing: self.missing.len(),
                leftover_folders: self.leftover_folders.len(),
                unresolved_folders: self.unresolved_folders.len(),
                unread_repositories: self.unread_repositories.len(),
                unread_folders: self.unread_folders.len(),
            },
            searched: self.searched,
        }
    }

    /// Counts what `worktrees` says, and puts what can go first.
    pub(crate) fn summed_up(mut self) -> Self {
        self.outcomes = Outcomes::default();
        self.reasons = BTreeMap::new();
        for judged in &self.worktrees {
            match judged.outcome {
                Outcome::Stale => self.outcomes.stale += 1,
                Outcome::NeedsDecision => self.outcomes.needs_decision += 1,
                Outcome::Kept => self.outcomes.kept += 1,
            }
            let mut codes: Vec<String> = judged
                .reasons
                .iter()
                .filter_map(|reason| {
                    let value = serde_json::to_value(reason).ok()?;
                    Some(value.get("code")?.as_str()?.to_owned())
                })
                .collect();
            codes.sort();
            codes.dedup();
            for code in codes {
                *self.reasons.entry(code).or_default() += 1;
            }
        }
        self.worktrees
            .sort_by(|a, b| (a.outcome, &a.path).cmp(&(b.outcome, &b.path)));
        self
    }
}
