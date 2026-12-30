//! T3 Code's threads, through its own command. An unsettled thread is open however
//! long ago it was used. One that is settled and at rest is done with, by its user or
//! by T3 Code itself, which settles a thread once its work is merged or after some idle
//! days. That only says when it was used: `thread list` leaves out archived threads and
//! side chats, which work in the same worktree as the thread they were started from, so
//! one that is done does not speak for the others.
//!
//! `thread list` wants a project, also leaves out threads that agents started as
//! subagents, and does not say where a thread works. So the projects are found by
//! asking about each repository's checkouts, and `thread show` is asked for each
//! open thread, for the subagents it waits on and for those settled of late, whose
//! last use counts as activity. Messages are never asked for.
//!
//! The command names a project for a path in one of two ways: the one whose folder
//! contains it, or else, asking git, those of the repository's other checkouts. It
//! does not say which, so the first is asked for by keeping git from it.
//!
//! A project of several repositories has all their worktrees for one thread in one
//! folder, the task's. `thread show` names only the project's folder in there, so the
//! task's is worked out from how T3 Code names it.
mod command;

use super::{Checkouts, DataFolders, SessionSource, Sessions, Unanswered, any_left};
use crate::worktrees::{
    judgment::{Cause, Tool},
    place::Place,
    together::each,
};
use command::{Git, Listed, Project, SHOWN_WITHIN, Said, T3, TIMEOUT, Worker};
use elsecall_contract::scheduling_model::timestamp::Timestamp;
use elsecall_host::cancellation::Cancellation;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::Duration,
};

/// How many threads are asked about at once.
const AT_ONCE: usize = 4;
/// A thread settled longer ago than a worktree must be quiet for cannot be why its
/// files changed since.
const SETTLED_WITHIN: Duration = Duration::from_secs(8 * 24 * 60 * 60);

pub struct T3Code {
    home: PathBuf,
    data: DataFolders,
    /// Where the command can be; the first that is there answers.
    programs: Vec<PathBuf>,
    timeout: Duration,
    shown_within: Duration,
}
impl T3Code {
    /// `program` is the one the shell finds, for a home folder without one.
    pub fn new(home: &Path, program: Option<&Path>, data: Option<&Path>) -> Self {
        Self {
            home: home.into(),
            data: DataFolders::new(home.join(".t3"), data),
            programs: std::iter::once(home.join(".t3/bin/t3"))
                .chain(program.map(Path::to_owned))
                .collect(),
            timeout: TIMEOUT,
            shown_within: SHOWN_WITHIN,
        }
    }
}

/// Where a thread works.
#[derive(Clone, Debug)]
struct Work {
    /// Its project's folder.
    folder: Place,
    /// The folder with everything made for its task, if that can be told.
    task: Option<Place>,
}
impl Work {
    /// `own` is where T3 Code makes worktrees unless it is set to another folder.
    fn at(folder: Place, own: &Place) -> Self {
        let task = match folder.path().strip_prefix(own.path()) {
            Ok(inside) => {
                let mut names = inside.components();
                let task = names.next().zip(names.next());
                let task = task.map(|(project, task)| own.path().join(project).join(task));
                // One laid out in another way says nothing about what is beside it.
                task.filter(|task| is_task(task))
            }
            Err(_) => {
                let folders: Vec<_> = folder.path().ancestors().collect();
                let mut from_the_top = folders.into_iter().rev();
                from_the_top
                    .find(|folder| is_task(folder))
                    .map(Path::to_owned)
            }
        };
        Self {
            folder,
            task: task.map(Place::known),
        }
    }
    /// In the worktree itself and no other.
    fn only(worktree: Place) -> Self {
        Self {
            task: Some(worktree.clone()),
            folder: worktree,
        }
    }
    /// Whether the worktree is around the thread's folder, or made for its task.
    fn uses(&self, worktree: &Place) -> bool {
        worktree.holds(&self.folder) || self.task.as_ref().unwrap_or(&self.folder).holds(worktree)
    }
}

/// Whether T3 Code names a task's folder like this: `<branch>-<16 hex digits>`, with
/// `-<number>` after it if that was taken.
fn is_task(folder: &Path) -> bool {
    let is_hash = |part: &str| part.len() == 16 && part.bytes().all(|b| b.is_ascii_hexdigit());
    let name = folder.file_name().and_then(|name| name.to_str());
    let Some((rest, last)) = name.and_then(|name| name.rsplit_once('-')) else {
        return false;
    };
    let is_number = !last.is_empty() && last.bytes().all(|b| b.is_ascii_digit());
    is_hash(last) || (is_number && rest.rsplit_once('-').is_some_and(|(_, hash)| is_hash(hash)))
}

/// A repository's threads.
struct Repository<'a> {
    checkouts: &'a Checkouts,
    /// Whether any project has a folder in it or around it.
    claimed: bool,
    threads: Vec<Listed>,
    /// The worktrees asked about, each with the projects whose folder it is in. One
    /// without threads may be left out.
    placed: Vec<(&'a Place, Vec<String>)>,
    /// The projects the main checkout is in.
    main_projects: BTreeSet<String>,
}

impl<'a> Repository<'a> {
    /// Asks about its checkouts until every project with a folder in one is known.
    fn read(t3: &T3, checkouts: &'a Checkouts) -> Result<Self, Cause> {
        let mut found = Self {
            checkouts,
            claimed: false,
            threads: Vec::new(),
            placed: Vec::new(),
            main_projects: BTreeSet::new(),
        };
        if let Some(main) = &checkouts.main {
            let projects = found.add(t3.projects(main, Git::Hidden)?);
            found.main_projects.extend(projects);
        }
        for worktree in &checkouts.worktrees {
            let projects = t3.projects(worktree, Git::Hidden)?;
            let in_none = projects.is_empty();
            let projects = found.add(projects);
            found.placed.push((worktree, projects));
            if in_none {
                // So it stands for those of all the others.
                found.add(t3.projects(worktree, Git::Usable)?);
                break;
            }
        }
        Ok(found)
    }

    /// Returns their IDs.
    fn add(&mut self, projects: Vec<Project>) -> Vec<String> {
        self.claimed |= !projects.is_empty();
        let mut ids = Vec::new();
        for project in projects {
            ids.extend(project.id);
            self.threads.extend(project.threads);
        }
        ids
    }

    fn has(&self, project: &str) -> bool {
        self.threads.iter().any(|t| t.project_id == project)
    }

    /// The worktrees in `project`'s own folder, or `None` if its folder cannot be
    /// found.
    fn folders_of(&mut self, t3: &T3, project: &str) -> Result<Option<Vec<&'a Place>>, Cause> {
        let main = self.checkouts.main.as_ref();
        let of_main = self.main_projects.contains(project);
        // A thread in the main checkout's own folder is no reason to keep a worktree
        // inside that.
        let apart = |worktree: &Place| !of_main || main.is_none_or(|main| !main.holds(worktree));
        // The project's folder is then around the main checkout, and so not where T3
        // Code makes worktrees.
        let own = t3.own_worktrees();
        let open: Vec<&'a Place> = self
            .checkouts
            .worktrees
            .iter()
            .filter(|worktree| apart(worktree) && !(of_main && own.holds(worktree)))
            .filter(|worktree| self.placed.iter().all(|(placed, _)| placed != worktree))
            .collect();
        let asked = each(AT_ONCE, &open, |worktree| {
            t3.projects(worktree, Git::Hidden)
        });
        for (worktree, projects) in open.into_iter().zip(asked) {
            let projects = self.add(projects?);
            self.placed.push((worktree, projects));
        }
        let folders: Vec<_> = self
            .placed
            .iter()
            .filter(|(worktree, ids)| apart(worktree) && ids.iter().any(|id| id == project))
            .map(|(worktree, _)| *worktree)
            .collect();
        Ok((of_main || !folders.is_empty()).then_some(folders))
    }
}

/// The worktrees that threads in a project's own folder can work in.
#[derive(Default)]
struct OwnFolder {
    known: Vec<Place>,
    /// All of a repository's, where the folder could not be found.
    unsure: Vec<Place>,
}

impl SessionSource for T3Code {
    fn tool(&self) -> Tool {
        Tool::T3Code
    }

    fn read(
        &self,
        repositories: &[Checkouts],
        cancellation: &Cancellation,
    ) -> Result<Option<Box<dyn Sessions>>, Cause> {
        let other = self.data.other()?;
        let usual = &self.data.usual;
        let was_used = any_left(usual, &["userdata", "worktrees"])?;
        let Some(program) = self.programs.iter().find(|program| program.is_file()) else {
            // What it leaves, without its command, is an installation that cannot answer.
            return if was_used || other.is_some() {
                Err(Cause::NoAnswer)
            } else {
                Ok(None)
            };
        };
        let usual = (was_used || other.is_none()).then_some(usual.as_path());
        let mut threads = Threads::default();
        for data in usual.into_iter().chain(other) {
            let limits = (self.timeout, self.shown_within);
            let t3 = T3::new(program, &self.home, data, limits, cancellation);
            threads.add(Threads::read(&t3, repositories)?);
        }
        Ok(Some(Box::new(threads)))
    }
}

impl Threads {
    /// Those of one data folder.
    fn read(t3: &T3, repositories: &[Checkouts]) -> Result<Self, Cause> {
        let repositories: Vec<&Checkouts> = repositories.iter().collect();
        let mut repositories = each(AT_ONCE, &repositories, |one| Repository::read(t3, one))
            .into_iter()
            .collect::<Result<Vec<_>, _>>()?;
        let mut seen = BTreeSet::new();
        let (mut open, mut settled) = (Vec::new(), Vec::new());
        for thread in repositories.iter().flat_map(|r| &r.threads) {
            if !seen.insert(thread.thread_id.clone()) {
                continue;
            }
            if thread.is_open() {
                open.push(Asking {
                    id: thread.thread_id.clone(),
                    project: Some(thread.project_id.clone()),
                });
            } else {
                settled.push(thread.clone());
            }
        }
        let own = t3.own_worktrees();
        // T3 Code makes worktrees only for its projects. One of a repository no
        // project has, as after the project was removed or moved, still has owners
        // that cannot be asked for.
        let unclaimed: Vec<Place> = repositories
            .iter()
            .filter(|repository| !repository.claimed)
            .flat_map(|repository| &repository.checkouts.worktrees)
            .filter(|worktree| own.holds(worktree))
            .cloned()
            .collect();
        let (settled, taken_up) = settled_threads(t3, &settled, &own);
        open.extend(taken_up);
        let open = open_threads(t3, open, seen, &own)?;

        let pathless = |thread: &Found| match &thread.at {
            Where::ProjectFolder => thread.project.clone(),
            _ => None,
        };
        let projects: BTreeSet<_> = open.iter().chain(&settled).filter_map(pathless).collect();
        let mut folders = BTreeMap::new();
        for project in projects {
            let mut folder = OwnFolder::default();
            for repository in repositories.iter_mut().filter(|r| r.has(&project)) {
                match repository.folders_of(t3, &project)? {
                    Some(worktrees) => folder.known.extend(worktrees.into_iter().cloned()),
                    None => folder
                        .unsure
                        .extend_from_slice(&repository.checkouts.worktrees),
                }
            }
            folders.insert(project, folder);
        }
        let mut threads = Threads::default();
        let unclaimed = unclaimed.into_iter().map(|w| (w, Cause::NoAnswer));
        threads.unknown.extend(unclaimed);
        for thread in open {
            let places = places_of(&thread, &repositories, &folders);
            threads.open.extend(places.known);
            let unsure = places.unsure.into_iter();
            threads.unknown.extend(unsure.map(|w| (w, places.cause)));
            threads.unanswered.extend(thread.unanswered(true));
        }
        for thread in settled {
            let places = places_of(&thread, &repositories, &folders);
            // One that may have worked in a worktree may have been the last there.
            let maybe = places.unsure.into_iter().map(Work::only);
            let works = places.known.into_iter().chain(maybe);
            let used = works.map(|work| (work, thread.last_used));
            threads.used.extend(used);
            threads.unanswered.extend(thread.unanswered(false));
        }
        Ok(threads)
    }
}

/// Where one thread works, as far as is known.
struct Places {
    known: Vec<Work>,
    /// Worktrees it may work in as well, and why that is not known.
    unsure: Vec<Place>,
    cause: Cause,
}

fn places_of(
    thread: &Found,
    repositories: &[Repository<'_>],
    folders: &BTreeMap<String, OwnFolder>,
) -> Places {
    let mut places = Places {
        known: Vec::new(),
        unsure: Vec::new(),
        cause: Cause::NoAnswer,
    };
    let of_project = |project: &str| -> Vec<&Repository<'_>> {
        let repositories = repositories.iter();
        repositories.filter(|r| r.has(project)).collect()
    };
    let worktrees = |repositories: Vec<&Repository<'_>>| -> Vec<Place> {
        let worktrees = repositories.iter().flat_map(|r| &r.checkouts.worktrees);
        worktrees.cloned().collect()
    };
    match &thread.at {
        Where::Folder(work) => {
            places.known.push(work.clone());
            if work.task.is_none() {
                // The worktrees of the project's other repositories can be anywhere.
                let around = repositories.iter().filter(|repository| {
                    let mut worktrees = repository.checkouts.worktrees.iter();
                    worktrees.any(|worktree| work.uses(worktree))
                });
                let around = around.flat_map(|repository| &repository.threads);
                let projects: BTreeSet<&str> = match &thread.project {
                    Some(project) => [project.as_str()].into(),
                    None => around.map(|thread| thread.project_id.as_str()).collect(),
                };
                for project in projects {
                    let several = of_project(project);
                    if several.len() > 1 {
                        places.unsure.extend(worktrees(several));
                    }
                }
            }
        }
        Where::ProjectFolder => {
            let folder = thread.project.as_ref().and_then(|p| folders.get(p));
            if let Some(folder) = folder {
                places
                    .known
                    .extend(folder.known.iter().cloned().map(Work::only));
                places.unsure.extend_from_slice(&folder.unsure);
            }
        }
        Where::Unanswered(cause) => {
            places.cause = *cause;
            if let Some(project) = &thread.project {
                places.unsure = worktrees(of_project(project));
            }
        }
    }
    places
}

struct Asking {
    id: String,
    /// `None` for a subagent, whose project nothing says.
    project: Option<String>,
}

enum Where {
    Folder(Work),
    /// The project's own folder.
    ProjectFolder,
    /// It was not shown, and why.
    Unanswered(Cause),
}

/// A thread that was asked about.
struct Found {
    id: String,
    project: Option<String>,
    at: Where,
    /// Now for an open one, and for a settled one when it was settled.
    last_used: Timestamp,
}
impl Found {
    fn unanswered(&self, open: bool) -> Option<Unanswered> {
        let Where::Unanswered(cause) = self.at else {
            return None;
        };
        Some(Unanswered {
            id: self.id.clone(),
            open,
            cause,
        })
    }
}

/// The open threads and the open subagents they wait on.
fn open_threads(
    t3: &T3,
    mut asking: Vec<Asking>,
    mut asked: BTreeSet<String>,
    own: &Place,
) -> Result<Vec<Found>, Cause> {
    let now = Timestamp::now();
    let mut open = Vec::new();
    while !asking.is_empty() {
        let shown = each(AT_ONCE, &asking, |one| t3.thread(&one.id));
        let mut next = Vec::new();
        for (one, shown) in asking.into_iter().zip(shown) {
            let mut found = Found {
                id: one.id,
                project: one.project,
                at: Where::ProjectFolder,
                last_used: now,
            };
            let thread = match shown {
                Ok(Said::Answer(thread)) => thread,
                // A subagent can be cleared away while its task is still listed.
                Ok(Said::Refused(refusal))
                    if found.project.is_none() && is_gone(&refusal, &found.id) =>
                {
                    continue;
                }
                unread => {
                    let cause = unread.err().unwrap_or(Cause::NoAnswer);
                    if found.project.is_none() {
                        // Nothing says which project a subagent is in.
                        return Err(cause);
                    }
                    found.at = Where::Unanswered(cause);
                    open.push(found);
                    continue;
                }
            };
            if found.project.is_none() && !thread.is_open() {
                continue;
            }
            for task in &thread.pending_background_tasks {
                match task.worker() {
                    Worker::Itself => (),
                    Worker::Subagent { thread: id } => {
                        if asked.insert(id.clone()) {
                            next.push(Asking { id, project: None });
                        }
                    }
                    Worker::Unnamed => open.push(Found {
                        id: task.task_id.clone(),
                        // Nothing says where, so only that it is for this project.
                        project: Some(found.project.clone().ok_or(Cause::NoAnswer)?),
                        at: Where::Unanswered(Cause::NoAnswer),
                        last_used: now,
                    }),
                }
            }
            // A subagent without a worktree works where its parent does, and as no
            // project is known for it, that is all this says.
            if let Some(path) = thread.worktree_path {
                found.at = Where::Folder(Work::at(Place::of(&path), own));
            }
            open.push(found);
        }
        asking = next;
    }
    Ok(open)
}

/// Whether T3 Code says that the thread is not there, and not merely that it could
/// not be read.
fn is_gone(refusal: &str, id: &str) -> bool {
    refusal.contains(&format!("Thread {id} is no longer available."))
}

/// The threads settled of late that are still there, and those that turn out to be
/// open.
fn settled_threads(t3: &T3, threads: &[Listed], own: &Place) -> (Vec<Found>, Vec<Asking>) {
    let now = Timestamp::now();
    let recent: Vec<_> = threads
        .iter()
        .filter(|thread| now.since(thread.done_at()) < SETTLED_WITHIN)
        .collect();
    let shown = each(AT_ONCE, &recent, |thread| t3.thread(&thread.thread_id));
    let mut taken_up = Vec::new();
    let found = recent.iter().zip(shown).filter_map(|(listed, shown)| {
        let mut found = Found {
            id: listed.thread_id.clone(),
            project: Some(listed.project_id.clone()),
            at: Where::ProjectFolder,
            last_used: listed.done_at(),
        };
        match shown {
            Ok(Said::Answer(thread)) if thread.is_open() => {
                taken_up.push(Asking {
                    id: found.id,
                    project: found.project,
                });
                return None;
            }
            Ok(Said::Answer(thread)) => {
                if let Some(path) = thread.worktree_path {
                    found.at = Where::Folder(Work::at(Place::of(&path), own));
                }
            }
            Ok(Said::Refused(refusal)) if is_gone(&refusal, &listed.thread_id) => return None,
            unread => found.at = Where::Unanswered(unread.err().unwrap_or(Cause::NoAnswer)),
        }
        Some(found)
    });
    (found.collect(), taken_up)
}

#[derive(Default)]
struct Threads {
    open: Vec<Work>,
    /// Worktrees whose threads cannot be told, and why.
    unknown: Vec<(Place, Cause)>,
    /// Where threads that are done worked, or can have, and until when.
    used: Vec<(Work, Timestamp)>,
    unanswered: Vec<Unanswered>,
}
impl Threads {
    fn add(&mut self, other: Self) {
        self.open.extend(other.open);
        self.unknown.extend(other.unknown);
        self.used.extend(other.used);
        self.unanswered.extend(other.unanswered);
    }
}
impl Sessions for Threads {
    fn open_in(&self, worktree: &Place) -> Result<usize, Cause> {
        let open = self.open.iter().filter(|work| work.uses(worktree));
        let open = open.count();
        let unknown = self.unknown.iter().find(|(place, _)| place == worktree);
        match unknown {
            Some((_, cause)) if open == 0 => Err(*cause),
            _ => Ok(open),
        }
    }

    fn last_active(&self, worktree: &Place) -> Option<Timestamp> {
        let used = self.used.iter().filter(|(work, _)| work.uses(worktree));
        used.map(|(_, at)| *at).max()
    }

    fn unanswered(&self) -> &[Unanswered] {
        &self.unanswered
    }
}

#[cfg(test)]
#[path = "t3_code_tests.rs"]
mod tests;
