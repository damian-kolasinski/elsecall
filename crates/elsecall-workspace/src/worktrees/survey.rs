//! Gathers the evidence about every worktree on this Mac and has it judged.
//!
//! What is asked once for the whole Mac comes first, then each worktree's own
//! checks. Nothing here writes to a worktree or its repository.
use super::{
    activity::{self, Latest},
    commits::Commits,
    contents::{self, Checkout},
    discovery::{self, Copied, Discovered, Folder, Repository, Worktree},
    inventory::{Inventory, Noted},
    judgment::{
        Activity, Answer, Cause, Check, Doubt, Evidence, Loss, Need, QUIET, Tool, judge, quiet,
    },
    keep_list::{self, KeepList},
    modules::{self, CheckedOut},
    neighbours::{self, Borrowing, Search},
    place::{Place, mentioned, spelled},
    reading_git::{GitReader, ReadingGit},
    report::{
        AskedTool, Judged, LastActivity, Missing, OutsideRemotes, Report, Treated,
        UnansweredSession, Unread,
    },
    sessions::{Checkouts, Elsewhere, SessionSource, Sessions},
    submodules::{self, Outer},
    together::each,
};
use crate::{housekeeping::clock::Clock, tree_walk::Entry};
use elsecall_contract::scheduling_model::timestamp::Timestamp;
use elsecall_host::{cancellation::Cancellation, os_processes::open_paths::ProcessPaths};
use elsecall_scheduling::workspace_activity::WorkspaceActivity;
use rustix::fs::Stat;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

/// How many worktrees are looked at together; the scan is admitted for as many
/// cores.
pub(crate) const WORKERS: usize = 4;
/// The longest the walk through one worktree's files may take.
const WALK: Duration = Duration::from_secs(120);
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

/// The tools whose sessions this account's worktrees can belong to, where they are
/// for whoever asked for the scan.
pub type Tools = Box<dyn Fn(&Elsewhere) -> Vec<Box<dyn SessionSource>> + Send + Sync>;

pub struct Survey {
    pub home: PathBuf,
    pub tools: Tools,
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
    now: Timestamp,
    work: Cancellation,
    keep: Result<Vec<PathBuf>, Cause>,
    processes: Result<Vec<Process>, Cause>,
    sessions: Vec<Asked>,
    runs: Result<Vec<WorkspaceActivity>, Cause>,
    borrowings: Search<Vec<Borrowing>>,
    /// Every main checkout and worktree on this Mac.
    checkouts: Vec<Place>,
    copies: Vec<Copied>,
}

/// A tool and what it said of its sessions.
struct Asked {
    tool: Tool,
    /// `None` if it is not installed.
    sessions: Result<Option<Box<dyn Sessions>>, Cause>,
}
impl Asked {
    /// What it answered, if it is installed and did.
    fn answer(&self) -> Option<&dyn Sessions> {
        self.sessions.as_ref().ok()?.as_deref()
    }
    fn treated(&self) -> AskedTool {
        AskedTool {
            tool: self.tool,
            treated: match &self.sessions {
                Ok(Some(_)) => Treated::Asked,
                Ok(None) => Treated::NotInstalled,
                Err(cause) => Treated::DidNotAnswer { cause: *cause },
            },
        }
    }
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
    /// The folders of the submodules checked out in it.
    submodules: Result<Vec<PathBuf>, Doubt>,
    evidence: Evidence,
    latest: Latest,
    allocated_bytes: Option<u64>,
    outside_remotes: Option<OutsideRemotes>,
}

impl Survey {
    pub fn report(
        &self,
        elsewhere: &Elsewhere,
        cancellation: &Cancellation,
    ) -> Result<Report, Stopped> {
        let started_at = Timestamp::now();
        let git = GitReader::new(&self.home, cancellation);
        let found = discovery::discover(&git, &self.home);
        let surroundings = self.look_around(&found, elsewhere, &git);
        let candidates: Vec<_> = found
            .repositories
            .iter()
            .flat_map(|repository| {
                repository
                    .worktrees
                    .iter()
                    .filter(|worktree| worktree.folder == Folder::There)
                    .map(move |worktree| (repository, worktree))
            })
            .collect();
        let mut examined = each(WORKERS, &candidates, |(repository, worktree)| {
            surroundings.examine(repository, worktree)
        });
        surroundings.look_for_links(&self.home, &found, &mut examined);
        if cancellation.is_called_off() {
            return Err(Stopped);
        }
        Ok(self.write_up(started_at, &found, &surroundings, examined))
    }

    fn look_around(
        &self,
        found: &Discovered,
        elsewhere: &Elsewhere,
        git: &GitReader,
    ) -> Surroundings {
        let cancellation = git.cancellation();
        let now = self.clock.now();
        // Asked before any tool is, so that the scan's own commands are never taken
        // for somebody's.
        let processes = self.processes.all(cancellation);
        let with_worktrees: Vec<_> = found
            .repositories
            .iter()
            .map(|repository| Checkouts {
                main: repository.main.as_deref().map(Place::of),
                worktrees: repository
                    .worktrees
                    .iter()
                    .filter(|worktree| worktree.folder != Folder::Gone)
                    .map(|worktree| worktree.place.clone())
                    .collect(),
            })
            .filter(|repository| !repository.worktrees.is_empty())
            .collect();
        let checkouts: Vec<_> = found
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
            .collect();
        let refused = elsewhere.programs_in(&checkouts);
        let tools = (self.tools)(elsewhere);
        let mut borrowings =
            neighbours::borrowings(found.repositories.iter().map(|r| r.common.as_path()));
        borrowings.gap = borrowings.gap.or_else(|| found.gap());
        Surroundings {
            git: git.clone(),
            now,
            work: cancellation.clone(),
            keep: self.keep.read(),
            processes: processes.map(|all| all.into_iter().map(Process::of).collect()),
            sessions: each(tools.len(), &tools, |source| Asked {
                tool: source.tool(),
                sessions: if refused.contains(&source.tool()) {
                    Err(Cause::ProgramInCheckout)
                } else {
                    source.read(&with_worktrees, cancellation)
                },
            }),
            borrowings,
            runs: self.runs.since(Timestamp::from_millis(
                now.millis().saturating_sub(QUIET.as_millis() as u64),
            )),
            checkouts,
            copies: found.copies.clone(),
        }
    }

    fn write_up(
        &self,
        started_at: Timestamp,
        found: &Discovered,
        surroundings: &Surroundings,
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
                    last_activity: one
                        .latest
                        .map(|(at, activity)| LastActivity { at, activity }),
                    commits_outside_remotes: one.outside_remotes,
                    allocated_bytes_may_be_shared: one.allocated_bytes,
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
            tools: surroundings.sessions.iter().map(Asked::treated).collect(),
            unanswered_sessions: surroundings.unanswered(),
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
    fn unanswered(&self) -> Vec<UnansweredSession> {
        let answered = self.sessions.iter();
        answered
            .filter_map(|asked| Some((asked.tool, asked.answer()?)))
            .flat_map(|(tool, sessions)| {
                let unanswered = sessions.unanswered().iter();
                unanswered.map(move |session| UnansweredSession {
                    tool,
                    session: session.id.clone(),
                    open: session.open,
                    cause: session.cause,
                })
            })
            .collect()
    }

    fn examine<'a>(&self, repository: &'a Repository, worktree: &'a Worktree) -> Examined<'a> {
        let mut one = Examined {
            repository,
            worktree,
            submodules: Ok(Vec::new()),
            evidence: Evidence::default(),
            latest: None,
            allocated_bytes: None,
            outside_remotes: None,
        };
        let opened = discovery::registered(&repository.common, &worktree.path)
            .and_then(|git_dir| Ok((git_dir, self.git.open_checkout(&worktree.path)?)));
        one.evidence.record(
            Check::Folder,
            opened.as_ref().map_err(|cause| *cause).map(|(git_dir, _)| {
                let mut copies = self.copies.iter();
                match copies.find(|copy| copy.git_dir == *git_dir) {
                    Some(copy) => Answer::Needed(Need::UsedByCopy {
                        path: text(&copy.folder),
                    }),
                    None => Answer::Clear,
                }
            }),
        );
        let checkouts = opened
            .as_ref()
            .ok()
            .map(|(git_dir, git)| modules::checked_out(&self.git, git, &worktree.path, git_dir));
        if let Some(checkouts) = &checkouts {
            // The worktree itself comes first.
            let submodules = checkouts.as_ref().map(|all| all.iter().skip(1));
            let submodules = submodules.map(|all| all.map(|one| one.root.clone()).collect());
            one.submodules = submodules.map_err(Doubt::clone);
        }
        self.ask_who_needs_it(&mut one);
        // What the folder holds says nothing about another worktree git lists there.
        let Ok((git_dir, git)) = opened else {
            return one;
        };
        self.ask_what_depends_on_it(&mut one, &git_dir);
        self.look_at_its_records(&mut one, &git_dir);
        // Without them, a check above could not tell.
        let Some(Ok(checkouts)) = &checkouts else {
            return one;
        };
        let mut noted = Vec::new();
        if !one.evidence.keeps() {
            noted = self.look_for_changes(&mut one, checkouts);
        }
        if !one.evidence.keeps() {
            self.look_at_its_commits(&mut one, &git, &git_dir);
        }
        if !one.evidence.keeps() {
            self.look_at_its_files(&mut one, &git_dir, checkouts, &noted);
        }
        one
    }

    /// The checks that read no files of the worktree.
    fn ask_who_needs_it(&self, one: &mut Examined<'_>) {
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
        for Asked { tool, sessions } in &self.sessions {
            let open = sessions
                .as_ref()
                .map_err(|cause| *cause)
                .and_then(|sessions| sessions.as_ref().map_or(Ok(0), |s| s.open_in(place)));
            evidence.record(
                tool.check(),
                open.map(|sessions| match sessions {
                    0 => Answer::Clear,
                    sessions => Answer::Needed(Need::OpenSession {
                        tool: *tool,
                        sessions,
                    }),
                }),
            );
        }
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
            self.runs_of(worktree, &one.submodules).map(|mut runs| {
                if runs.any(|run| run.active) {
                    Answer::Needed(Need::ElsecallRunActive)
                } else {
                    Answer::Clear
                }
            }),
        );
    }

    fn ask_what_depends_on_it(&self, one: &mut Examined<'_>, git_dir: &Path) {
        let place = &one.worktree.place;
        let own = Place::of(git_dir);
        let lender = self.borrowings.found.iter().find(|borrowing| {
            (place.holds(&borrowing.from) || own.holds(&borrowing.from))
                && !own.holds(&borrowing.by)
        });
        one.evidence.record(
            Check::BorrowedObjects,
            match (lender, &self.borrowings.gap) {
                (Some(borrowing), _) => Answer::Needed(Need::ObjectsBorrowed {
                    by: text(borrowing.by.path()),
                }),
                (None, Some(gap)) => Answer::CannotTell(gap.clone()),
                (None, None) => Answer::Clear,
            },
        );
        one.evidence.record(
            Check::SubmoduleWorktrees,
            one.submodules
                .as_ref()
                .map_err(Doubt::clone)
                .and_then(|checked_out| modules::worktree_of_module(git_dir, checked_out))
                .map(|worktree| match worktree {
                    Some(path) => Answer::Needed(Need::SubmoduleWorktree { path: text(&path) }),
                    None => Answer::Clear,
                }),
        );
    }

    /// What is known of its last use without reading its files.
    fn look_at_its_records(&self, one: &mut Examined<'_>, git_dir: &Path) {
        if !one.repository.refs_in_files {
            let doubt = Doubt::about(Cause::UnsupportedRefStorage, &one.repository.common);
            one.evidence.record(Check::Quiet, Answer::CannotTell(doubt));
            return;
        }
        let mut latest = match activity::head_moved(git_dir) {
            Ok(latest) => latest,
            Err(cause) => {
                let doubt = Doubt::about(cause, git_dir);
                one.evidence.record(Check::Quiet, Answer::CannotTell(doubt));
                return;
            }
        };
        // Those that did not answer have already kept the worktree.
        for run in self
            .runs_of(one.worktree, &one.submodules)
            .into_iter()
            .flatten()
        {
            latest = activity::later(latest, Some((run.last_at, Activity::ElsecallRun)));
        }
        for sessions in self.sessions.iter().filter_map(Asked::answer) {
            let last = sessions.last_active(&one.worktree.place);
            latest = activity::later(latest, last.map(|at| (at, Activity::Session)));
        }
        one.latest = latest;
        let answer = quiet(self.now, latest);
        // Quiet so far is no answer yet: files may have changed since.
        if answer != Answer::Clear {
            one.evidence.record(Check::Quiet, answer);
        }
    }

    /// Walks through its files once, and returns what the walk came across in each
    /// checkout that its index does not have.
    fn look_for_changes(&self, one: &mut Examined<'_>, checkouts: &[CheckedOut]) -> Vec<Noted> {
        // One file that changed too recently is enough, so stop there.
        let recent =
            Timestamp::from_millis(self.now.millis().saturating_sub(QUIET.as_millis() as u64));
        let work = self.work.step(WALK);
        let indexes = checkouts.iter().map(|one| (one.root.as_path(), &one.index));
        let mut inventory = Inventory::new(&one.worktree.path, indexes);
        let mut note =
            |entry: &Entry<'_>, stat: &Stat, device: u64| inventory.note(entry, stat, device);
        let answer = activity::files(&one.worktree.path, recent, &work, &mut note).map(|files| {
            one.allocated_bytes = files.allocated_bytes;
            one.latest = activity::later(one.latest, files.latest);
            quiet(self.now, one.latest)
        });
        one.evidence.record(Check::Quiet, answer);
        inventory.noted()
    }

    fn look_at_its_commits(&self, one: &mut Examined<'_>, git: &ReadingGit, git_dir: &Path) {
        let read = |one: &mut Examined<'_>| -> Result<(), Cause> {
            let commits = Commits::of(&self.git, git, &one.repository.common)?;
            let head = commits.head().map(|(answer, outside)| {
                one.outside_remotes = outside;
                answer
            });
            let evidence = &mut one.evidence;
            evidence.record(Check::Commits, head);
            evidence.record(Check::LeftBehind, commits.left_behind(git_dir));
            evidence.record(Check::PrivateRefs, commits.private_refs());
            Ok(())
        };
        if let Err(cause) = read(one) {
            one.evidence.record(Check::Commits, Err(cause));
        }
    }

    fn look_at_its_files(
        &self,
        one: &mut Examined<'_>,
        git_dir: &Path,
        checkouts: &[CheckedOut],
        noted: &[Noted],
    ) {
        one.evidence.record(
            Check::Operation,
            contents::operation(git_dir).map(|operation| {
                let lost = operation.map(|operation| Loss::OperationInProgress { operation });
                Answer::losing(lost.into_iter().map(Into::into).collect())
            }),
        );
        let main = one.repository.main.as_deref();
        let worktree = checkouts.first().zip(noted.first());
        let files = worktree.ok_or(Cause::NotChecked).and_then(|(of, noted)| {
            let lasting = Some(one.repository.common.as_path());
            contents::files(&Checkout {
                of,
                main,
                noted,
                lasting,
            })
        });
        let files = match files {
            Ok(files) => files,
            Err(cause) => return one.evidence.record(Check::WorkingTree, Err(cause)),
        };
        let outer = Outer {
            checkouts,
            noted,
            main,
            git_dir,
            common: &one.repository.common,
        };
        let evidence = &mut one.evidence;
        let submodules = submodules::losses(&self.git, &outer);
        evidence.record(Check::Submodules, submodules.map(Answer::losing));
        evidence.record(Check::WorkingTree, files.working_tree);
        evidence.record(Check::IgnoredFiles, files.ignored);
    }

    /// Looks once for links into every worktree that nothing keeps so far.
    fn look_for_links(&self, home: &Path, found: &Discovered, examined: &mut [Examined<'_>]) {
        let mut left: Vec<_> = examined
            .iter_mut()
            .filter(|one| !one.evidence.keeps())
            .collect();
        let places: Vec<_> = left.iter().map(|one| one.worktree.place.clone()).collect();
        let links = neighbours::links_into(&places, &self.checkouts, home, WORKERS, &self.work);
        let gap = links.gap.or_else(|| found.gap());
        for (one, link) in left.iter_mut().zip(links.found) {
            let answer = match (link, &gap) {
                (Some(link), _) => Answer::Needed(Need::LinkedFrom { path: text(&link) }),
                (None, Some(gap)) => Answer::CannotTell(gap.clone()),
                (None, None) => Answer::Clear,
            };
            one.evidence.record(Check::LinkedFrom, answer);
        }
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
