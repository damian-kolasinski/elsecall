//! Gathers the evidence about every worktree on this Mac and has it judged.
//!
//! What is asked once for the whole Mac comes first, then each worktree's own
//! checks. Nothing here writes to a worktree or its repository.
use super::{
    discovery::{self, Discovered, Folder, Repository, Worktree},
    judgment::{Answer, Cause, Check, Doubt, Evidence, Need, QUIET, judge},
    keep_list::{self, KeepList},
    modules,
    place::{Place, mentioned, spelled},
    reading_git::GitReader,
    report::{Judged, Missing, Report, Unread},
};
use crate::housekeeping::clock::Clock;
use elsecall_contract::scheduling_model::timestamp::Timestamp;
use elsecall_host::{cancellation::Cancellation, os_processes::open_paths::ProcessPaths};
use elsecall_scheduling::workspace_activity::WorkspaceActivity;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

/// How many processes using a worktree a report names.
const PIDS: usize = 5;

/// What the processes of this Mac use: a port onto the operating system.
pub trait Processes: Send + Sync {
    fn all(&self, cancellation: &Cancellation) -> Result<Vec<ProcessPaths>, Cause>;
}

/// Which working trees Elsecall's runs and leases used: a port onto the request
/// records.
pub trait RunHistory: Send + Sync {
    fn since(&self, since: Timestamp) -> Result<Vec<WorkspaceActivity>, Cause>;
}

pub struct Survey {
    pub home: PathBuf,
    pub processes: Box<dyn Processes>,
    pub runs: Box<dyn RunHistory>,
    pub keep: KeepList,
    pub clock: Arc<dyn Clock>,
}

/// The scan was called off before it finished.
#[derive(Debug)]
pub struct Stopped;

/// What was asked once for all worktrees.
struct Surroundings {
    git: GitReader,
    keep: Result<Vec<PathBuf>, Cause>,
    processes: Result<Vec<Process>, Cause>,
    runs: Result<Vec<WorkspaceActivity>, Cause>,
    /// Every main checkout and worktree on this Mac.
    checkouts: Vec<Place>,
}

struct Process {
    pid: u32,
    /// Every place it uses or was told about.
    uses: Vec<Place>,
    arguments: Vec<Vec<u8>>,
}
impl Process {
    fn of(process: ProcessPaths) -> Self {
        let mut uses: Vec<_> = process
            .arguments
            .iter()
            .flat_map(|argument| mentioned(argument))
            .collect();
        // It can have been told of a file before it moved on, so both folders count.
        let started_in = process.started_in.map(|folder| Place::of(&folder));
        let working_in = process.directory.map(Place::known);
        for directory in started_in.into_iter().chain(working_in) {
            uses.extend(
                process
                    .arguments
                    .iter()
                    .filter(|a| a.contains(&b'/') && !a.starts_with(b"/") && !a.starts_with(b"-"))
                    .map(|a| Place::of(&directory.path().join(path_of(a)))),
            );
            uses.push(directory);
        }
        uses.extend(process.paths.into_iter().map(Place::known));
        uses.sort();
        uses.dedup();
        Self {
            pid: process.pid,
            uses,
            arguments: process.arguments,
        }
    }
    fn uses(&self, worktree: &Worktree) -> bool {
        self.uses.iter().any(|used| worktree.place.holds(used))
            || self
                .arguments
                .iter()
                .any(|a| spelled(a, &worktree.path) || spelled(a, worktree.place.path()))
    }
}

fn path_of(bytes: &[u8]) -> &Path {
    use std::os::unix::ffi::OsStrExt;
    Path::new(std::ffi::OsStr::from_bytes(bytes))
}

/// A worktree and what has been found out about it so far.
struct Examined<'a> {
    repository: &'a Repository,
    worktree: &'a Worktree,
    evidence: Evidence,
}

impl Survey {
    pub fn report(&self, cancellation: &Cancellation) -> Result<Report, Stopped> {
        let started_at = Timestamp::now();
        let git = GitReader::new(&self.home, cancellation);
        let found = discovery::discover(&git, &self.home);
        let surroundings = self.look_around(&found, &git);
        let examined: Vec<_> = found
            .repositories
            .iter()
            .flat_map(|repository| {
                repository
                    .worktrees
                    .iter()
                    .filter(|worktree| worktree.folder == Folder::There)
                    .map(move |worktree| (repository, worktree))
            })
            .map(|(repository, worktree)| surroundings.examine(repository, worktree))
            .collect();
        if cancellation.is_called_off() {
            return Err(Stopped);
        }
        Ok(self.write_up(started_at, &found, examined))
    }

    fn look_around(&self, found: &Discovered, git: &GitReader) -> Surroundings {
        let now = self.clock.now();
        Surroundings {
            git: git.clone(),
            keep: self.keep.read(),
            processes: self
                .processes
                .all(git.cancellation())
                .map(|all| all.into_iter().map(Process::of).collect()),
            runs: self.runs.since(Timestamp::from_millis(
                now.millis().saturating_sub(QUIET.as_millis() as u64),
            )),
            checkouts: found
                .repositories
                .iter()
                .flat_map(|repository| {
                    let main = repository.main.as_deref().map(Place::of);
                    main.into_iter().chain(
                        repository
                            .worktrees
                            .iter()
                            .filter(|worktree| worktree.folder != Folder::Gone)
                            .map(|worktree| worktree.place.clone()),
                    )
                })
                .collect(),
        }
    }

    fn write_up(
        &self,
        started_at: Timestamp,
        found: &Discovered,
        examined: Vec<Examined<'_>>,
    ) -> Report {
        let worktrees = examined
            .into_iter()
            .map(|one| {
                let (outcome, reasons) = judge(&one.evidence);
                Judged {
                    path: text(&one.worktree.path),
                    repository: text(name_of(one.repository)),
                    branch: one.worktree.branch.clone(),
                    outcome,
                    reasons,
                    not_checked: one.evidence.not_checked(),
                }
            })
            .collect();
        let missing = found
            .repositories
            .iter()
            .flat_map(|repository| {
                repository
                    .worktrees
                    .iter()
                    .filter(|worktree| worktree.folder == Folder::Gone)
                    .map(|worktree| Missing {
                        path: text(&worktree.path),
                        repository: text(name_of(repository)),
                        locked: worktree.locked,
                    })
            })
            .collect();
        Report {
            started_at,
            finished_at: Timestamp::now(),
            outcomes: Default::default(),
            reasons: Default::default(),
            worktrees,
            missing,
            leftover_folders: found.leftovers.iter().map(|path| text(path)).collect(),
            unresolved_folders: unread(&found.unresolved),
            unread_repositories: unread(&found.unread),
            unread_folders: unread(&found.unread_folders),
            searched: discovery::searched(&self.home)
                .iter()
                .map(|path| text(path))
                .collect(),
        }
        .summed_up()
    }
}

fn unread(places: &[(PathBuf, Cause)]) -> Vec<Unread> {
    places
        .iter()
        .map(|(path, cause)| Unread {
            path: text(path),
            cause: *cause,
        })
        .collect()
}

fn name_of(repository: &Repository) -> &Path {
    repository.main.as_deref().unwrap_or(&repository.common)
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

impl Surroundings {
    fn examine<'a>(&self, repository: &'a Repository, worktree: &'a Worktree) -> Examined<'a> {
        let mut one = Examined {
            repository,
            worktree,
            evidence: Evidence::default(),
        };
        let git_dir = discovery::registered(&repository.common, &worktree.path);
        let submodules = match git_dir {
            Ok(_) => modules::checked_out(&self.git, &worktree.path),
            // Something else is there, which says nothing about this worktree.
            Err(_) => Ok(Vec::new()),
        };
        one.evidence
            .record(Check::Folder, git_dir.map(|_| Answer::Clear));
        self.ask_who_needs_it(&mut one, &submodules);
        one
    }

    /// The checks that read no files of the worktree.
    fn ask_who_needs_it(&self, one: &mut Examined<'_>, submodules: &Result<Vec<PathBuf>, Doubt>) {
        let worktree = one.worktree;
        let place = &worktree.place;
        let evidence = &mut one.evidence;
        evidence.record(
            Check::KeepList,
            self.keep.as_ref().map_err(|cause| *cause).map(|list| {
                if keep_list::holds(list, place) {
                    Answer::Needed(Need::KeepListed)
                } else {
                    Answer::Clear
                }
            }),
        );
        evidence.record(
            Check::Lock,
            if worktree.locked {
                Answer::Needed(Need::Locked)
            } else {
                Answer::Clear
            },
        );
        let inside = self
            .checkouts
            .iter()
            .find(|other| *other != place && place.holds(other));
        evidence.record(
            Check::NestedCheckouts,
            match inside {
                Some(inside) => Answer::Needed(Need::ContainsCheckout {
                    path: text(inside.path()),
                }),
                None => Answer::Clear,
            },
        );
        evidence.record(
            Check::Processes,
            self.processes.as_ref().map_err(|cause| *cause).map(|all| {
                let pids: Vec<u32> = all
                    .iter()
                    .filter(|process| process.uses(worktree))
                    .map(|process| process.pid)
                    .take(PIDS)
                    .collect();
                if pids.is_empty() {
                    Answer::Clear
                } else {
                    Answer::Needed(Need::ProcessUsing { pids })
                }
            }),
        );
        evidence.record(
            Check::ElsecallRuns,
            self.runs_of(worktree, submodules).map(|mut runs| {
                if runs.any(|run| run.active) {
                    Answer::Needed(Need::ElsecallRunActive)
                } else {
                    Answer::Clear
                }
            }),
        );
    }

    /// The runs and leases of a worktree and its submodules, each of which may have
    /// been recorded by either of its names.
    fn runs_of(
        &self,
        worktree: &Worktree,
        submodules: &Result<Vec<PathBuf>, Doubt>,
    ) -> Result<impl Iterator<Item = &WorkspaceActivity>, Doubt> {
        let runs = self.runs.as_ref().map_err(|cause| *cause)?;
        let submodules = submodules.as_ref().map_err(Doubt::clone)?;
        let names: Vec<_> = std::iter::once(&worktree.path)
            .chain(submodules)
            .flat_map(|root| [text(root), text(Place::of(root).path())])
            .collect();
        Ok(runs
            .iter()
            .filter(move |run| names.iter().any(|name| run.is_of(name))))
    }
}

#[cfg(test)]
#[path = "survey_tests.rs"]
mod tests;
