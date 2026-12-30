//! Which repositories on this Mac have worktrees, and which worktrees those are.
//!
//! git's own registry in each repository is the source: it lists every worktree
//! wherever it is. Repositories are found from the folders T3 Code and Codex make
//! worktrees in, and by looking for checkouts under `~/Developer`.
use super::{
    judgment::{Cause, Doubt},
    place::Place,
    reading_git::{GitReader, ReadingGit},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    io,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

/// Where tools make worktrees: `<root>/<group>/<worktree>`.
const TOOL_ROOTS: [&str; 2] = [".t3/worktrees", ".codex/worktrees"];
const PROJECTS: &str = "Developer";
/// How deep under `~/Developer` a checkout is looked for.
const DEPTH: usize = 5;
/// Folders that hold many others and never a project of their own.
const SKIPPED: [&str; 4] = ["node_modules", ".build", "target", "DerivedData"];

#[derive(Clone, Debug)]
pub(crate) struct Repository {
    /// The git directory every worktree of the repository shares.
    pub(crate) common: PathBuf,
    /// The main checkout; `None` for a bare repository.
    pub(crate) main: Option<PathBuf>,
    pub(crate) worktrees: Vec<Worktree>,
    /// Whether refs and their history are files, as they are unless asked otherwise.
    /// Only looked up for a repository with worktrees.
    pub(crate) refs_in_files: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Worktree {
    /// As git lists it.
    pub(crate) path: PathBuf,
    pub(crate) place: Place,
    pub(crate) branch: Option<String>,
    pub(crate) locked: bool,
    pub(crate) folder: Folder,
}

/// What is where git lists a worktree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Folder {
    There,
    /// Nothing: only git's entry is left.
    Gone,
    /// A folder without the `.git` file that makes it the worktree. It can hold
    /// everything it did before, but git cannot say what.
    Unlinked,
}
impl Folder {
    fn at(path: &Path) -> Self {
        let missing = |path: &Path| matches!(path.symlink_metadata(), Err(e) if e.kind() == io::ErrorKind::NotFound);
        if missing(path) {
            Folder::Gone
        } else if missing(&path.join(".git")) {
            Folder::Unlinked
        } else {
            Folder::There
        }
    }
}

#[derive(Default)]
pub(crate) struct Discovered {
    /// Every repository found, with or without worktrees.
    pub(crate) repositories: Vec<Repository>,
    /// Repositories whose worktrees could not be listed.
    pub(crate) unread: Vec<(PathBuf, Cause)>,
    /// Folders that could not be looked into, so what they hold is not known.
    pub(crate) unread_folders: Vec<(PathBuf, Cause)>,
    /// Folders where a tool makes worktrees that belong to no repository and hold no
    /// worktree of one.
    pub(crate) leftovers: Vec<PathBuf>,
    /// Folders that say they belong to a repository which is not there, or does not
    /// list them, and those that no longer say. They may hold work, but git cannot say what.
    pub(crate) unresolved: Vec<(PathBuf, Cause)>,
    pub(crate) copies: Vec<Copied>,
}

/// A folder that no repository lists but that names a worktree's own git directory, as
/// one copied from that worktree does. It is no checkout any more without that.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Copied {
    pub(crate) folder: PathBuf,
    pub(crate) git_dir: PathBuf,
}
impl Discovered {
    /// The first place that could not be read, so that repositories may be missing.
    pub(crate) fn gap(&self) -> Option<Doubt> {
        let mut unread = self.unread.iter().chain(&self.unread_folders);
        unread
            .next()
            .map(|(path, cause)| Doubt::about(*cause, path))
    }
}

pub(crate) fn searched(home: &Path) -> Vec<PathBuf> {
    TOOL_ROOTS
        .iter()
        .chain([&PROJECTS])
        .map(|relative| home.join(relative))
        .collect()
}

pub(crate) fn discover(git: &GitReader, home: &Path) -> Discovered {
    let mut looking = Looking {
        git,
        found: Discovered::default(),
        checkouts: Vec::new(),
    };
    for root in TOOL_ROOTS {
        for group in looking.folders(&home.join(root)) {
            if looking.is_checkout(&group) {
                continue;
            }
            for worktree in looking.folders(&group) {
                if !looking.is_checkout(&worktree) {
                    // The worktrees of a task on several repositories are in one
                    // folder, where they are in the project.
                    looking.projects(&worktree, DEPTH);
                    looking.found.leftovers.push(worktree);
                }
            }
        }
    }
    looking.projects(&home.join(PROJECTS), DEPTH);
    looking.list()
}

struct Looking<'a> {
    git: &'a GitReader,
    found: Discovered,
    /// Every checkout come across, and the git directory its repository shares.
    checkouts: Vec<(PathBuf, PathBuf)>,
}
impl Looking<'_> {
    fn projects(&mut self, folder: &Path, depth: usize) {
        for child in self.folders(folder) {
            if !self.is_checkout(&child)
                && depth > 1
                && !SKIPPED.iter().any(|name| child.ends_with(name))
            {
                self.projects(&child, depth - 1);
            }
        }
    }

    fn folders(&mut self, folder: &Path) -> Vec<PathBuf> {
        let read = if self.git.cancellation().is_over() {
            Err(Cause::TimedOut)
        } else {
            folders(folder).map_err(|_| Cause::Unreadable)
        };
        read.unwrap_or_else(|cause| {
            self.found.unread_folders.push((folder.to_owned(), cause));
            Vec::new()
        })
    }

    /// Whether `folder` is a checkout, and so holds no others worth looking for.
    fn is_checkout(&mut self, folder: &Path) -> bool {
        match common_dir(folder) {
            Ok(Some(common)) => self.checkouts.push((folder.to_owned(), common)),
            Ok(None) => return false,
            Err(Cause::RepositoryMissing) => self
                .found
                .unresolved
                .push((folder.to_owned(), Cause::RepositoryMissing)),
            Err(cause) => self.found.unread_folders.push((folder.to_owned(), cause)),
        }
        true
    }

    fn list(mut self) -> Discovered {
        let commons: BTreeSet<_> = self.checkouts.iter().map(|(_, common)| common).collect();
        for common in commons {
            match list(self.git, common) {
                Ok(repository) => self.found.repositories.push(repository),
                Err(cause) => self.found.unread.push((common.clone(), cause)),
            }
        }
        let listed: BTreeSet<Place> = self
            .found
            .repositories
            .iter()
            .flat_map(|repository| {
                let main = repository.main.as_deref().map(Place::of);
                main.into_iter()
                    .chain(repository.worktrees.iter().map(|w| w.place.clone()))
            })
            .collect();
        for (folder, common) in &self.checkouts {
            let known = self.found.unread.iter().all(|(unread, _)| unread != common);
            if known && !listed.contains(&Place::of(folder)) {
                if let Ok(Some(git_dir)) = git_dir(folder) {
                    self.found.copies.push(Copied {
                        folder: folder.clone(),
                        git_dir,
                    });
                }
                self.found
                    .unresolved
                    .push((folder.clone(), Cause::NotRegistered));
            }
        }
        for worktree in self.found.repositories.iter().flat_map(|r| &r.worktrees) {
            if worktree.folder == Folder::Unlinked {
                self.found
                    .unresolved
                    .push((worktree.path.clone(), Cause::GitFileMissing));
            }
        }
        let held: Vec<_> = self
            .found
            .repositories
            .iter()
            .flat_map(|repository| &repository.worktrees)
            .filter(|worktree| worktree.folder != Folder::Gone)
            .map(|worktree| worktree.place.clone())
            .chain(
                self.found
                    .unresolved
                    .iter()
                    .map(|(path, _)| Place::of(path)),
            )
            .collect();
        self.found.leftovers.retain(|folder| {
            let folder = Place::of(folder);
            !held.iter().any(|worktree| folder.holds(worktree))
        });
        self.found
    }
}

/// The folders directly in `folder`, not links to them. None if it is not there, but a
/// link to one that is not there is out of reach, as when its volume is not mounted.
pub(crate) fn folders(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) && !folder.is_symlink() =>
        {
            return Ok(Vec::new());
        }
        Err(e) => return Err(e),
    };
    let mut folders = Vec::new();
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            folders.push(entry.path());
        }
    }
    folders.sort();
    Ok(folders)
}

/// The git directory of a checkout: `.git` itself, or what its `.git` file names.
/// `None` if this is no checkout.
pub(crate) fn git_dir(checkout: &Path) -> Result<Option<PathBuf>, Cause> {
    let link = checkout.join(".git");
    let kind = match std::fs::symlink_metadata(&link) {
        Ok(meta) => meta.file_type(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Cause::Unreadable),
    };
    let target = if kind.is_file() {
        let text = std::fs::read(&link).map_err(|_| Cause::Unreadable)?;
        let target = text.strip_prefix(b"gitdir: ").ok_or(Cause::Unreadable)?;
        checkout.join(OsStr::from_bytes(target.trim_ascii_end()))
    } else {
        link
    };
    target.canonicalize().map(Some).map_err(gone)
}

fn gone(error: io::Error) -> Cause {
    match error.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => Cause::RepositoryMissing,
        _ => Cause::Unreadable,
    }
}

/// The git directory all worktrees of this checkout's repository share.
fn common_dir(checkout: &Path) -> Result<Option<PathBuf>, Cause> {
    let Some(git_dir) = git_dir(checkout)? else {
        return Ok(None);
    };
    let shared = shared(&git_dir)?;
    if shared.join("HEAD").exists() {
        Ok(Some(shared))
    } else {
        Err(Cause::RepositoryMissing)
    }
}

fn shared(git_dir: &Path) -> Result<PathBuf, Cause> {
    match std::fs::read(git_dir.join("commondir")) {
        Ok(text) => git_dir
            .join(OsStr::from_bytes(text.trim_ascii_end()))
            .canonicalize()
            .map_err(gone),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(git_dir.to_owned()),
        Err(_) => Err(Cause::Unreadable),
    }
}

/// The worktree's own git directory, if the folder and the entry the repository has
/// for it name each other. A folder put in its place, such as a clone, holds other
/// work than the entry says.
pub(crate) fn registered(common: &Path, worktree: &Path) -> Result<PathBuf, Cause> {
    let git_dir = git_dir(worktree)?.ok_or(Cause::NotRegistered)?;
    let entry = std::fs::read(git_dir.join("gitdir")).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => Cause::NotRegistered,
        _ => Cause::Unreadable,
    })?;
    let named = git_dir.join(OsStr::from_bytes(entry.trim_ascii_end()));
    let agree = git_dir.parent() == Some(&common.join("worktrees"))
        && shared(&git_dir)? == common
        && Place::of(&named) == Place::of(&worktree.join(".git"));
    agree.then_some(git_dir).ok_or(Cause::NotRegistered)
}

fn list(git: &GitReader, common: &Path) -> Result<Repository, Cause> {
    let none = Repository {
        common: common.to_owned(),
        main: common
            .ends_with(".git")
            .then(|| common.parent().expect("a .git folder has a parent").into()),
        worktrees: Vec::new(),
        refs_in_files: true,
    };
    // Most repositories have none, so git is asked only about the others.
    match std::fs::read_dir(common.join("worktrees")) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(none),
        Err(_) => return Err(Cause::Unreadable),
        Ok(mut entries) => {
            if entries.next().is_none() {
                return Ok(none);
            }
        }
    }
    let git = git.open(common)?;
    let listing = git.output(&["worktree", "list", "--porcelain", "-z"])?;
    let repository = parse(common, &listing).ok_or(Cause::CommandFailed)?;
    Ok(Repository {
        refs_in_files: refs_in_files(&git)?,
        ..repository
    })
}

pub(crate) fn refs_in_files(git: &ReadingGit) -> Result<bool, Cause> {
    let storage = [
        "config",
        "--default",
        "files",
        "--get",
        "extensions.refStorage",
    ];
    Ok(git
        .output(&storage)?
        .trim_ascii()
        .eq_ignore_ascii_case(b"files"))
}

/// Reads `git worktree list --porcelain -z`. The first entry is the main checkout.
fn parse(common: &Path, listing: &[u8]) -> Option<Repository> {
    let mut entries: Vec<BTreeMap<&[u8], &[u8]>> = vec![BTreeMap::new()];
    for line in listing.split(|b| *b == 0) {
        if line.is_empty() {
            entries.push(BTreeMap::new());
            continue;
        }
        let split = line.iter().position(|b| *b == b' ').unwrap_or(line.len());
        let (name, value) = line.split_at(split);
        entries
            .last_mut()
            .expect("never empty")
            .insert(name, value.trim_ascii_start());
    }
    let mut entries = entries.into_iter().filter(|entry| !entry.is_empty());
    let path = |entry: &BTreeMap<&[u8], &[u8]>| {
        entry
            .get(b"worktree".as_slice())
            .map(|path| PathBuf::from(OsStr::from_bytes(path)))
    };
    let first = entries.next()?;
    let main = path(&first)?;
    let main = (!first.contains_key(b"bare".as_slice())).then_some(main);
    let mut worktrees = Vec::new();
    for entry in entries {
        let text = |name: &[u8]| {
            entry
                .get(name)
                .and_then(|value| std::str::from_utf8(value).ok())
        };
        let path = path(&entry)?;
        worktrees.push(Worktree {
            branch: text(b"branch").map(|b| b.trim_start_matches("refs/heads/").to_owned()),
            locked: entry.contains_key(b"locked".as_slice()),
            folder: Folder::at(&path),
            place: Place::of(&path),
            path,
        });
    }
    Some(Repository {
        common: common.to_owned(),
        main,
        worktrees,
        refs_in_files: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_gits_listing_and_leaves_out_the_main_checkout() {
        let head = "a".repeat(40);
        let listing = format!(
            "worktree /p/acme\0HEAD {head}\0branch refs/heads/main\0\0\
             worktree /p/one two\0HEAD {head}\0branch refs/heads/fix/a\0locked in use\0\0\
             worktree /gone\0HEAD {zero}\0detached\0prunable gitdir file points to non-existent location\0\0",
            zero = "0".repeat(40),
        );
        let read = parse(Path::new("/p/acme/.git"), listing.as_bytes()).unwrap();
        assert_eq!(read.main.as_deref(), Some(Path::new("/p/acme")));
        assert_eq!(read.worktrees.len(), 2);
        assert_eq!(read.worktrees[0].path, Path::new("/p/one two"));
        assert_eq!(read.worktrees[0].branch.as_deref(), Some("fix/a"));
        assert!(read.worktrees[0].locked);
        assert_eq!(read.worktrees[1].branch, None);
        assert_eq!(read.worktrees[1].folder, Folder::Gone);
    }

    #[test]
    fn a_bare_repository_has_no_main_checkout() {
        let read = parse(Path::new("/p/acme.git"), b"worktree /p/acme.git\0bare\0\0").unwrap();
        assert_eq!(read.main, None);
        assert!(parse(Path::new("/p"), b"").is_none());
    }
}
