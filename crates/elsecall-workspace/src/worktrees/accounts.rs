//! Whether everything on disk that no index has is explained: by git, which names it as
//! untracked or ignored, or by a tool that fills the folder it is in. What nothing
//! explains keeps the worktree.
use super::{
    contents::Status,
    index::Index,
    inventory::{Loose, Noted, What},
    judgment::{Cause, Doubt},
    rebuildable::is_own_file,
};
use elsecall_host::cancellation::Cancellation;
use std::{
    collections::{HashMap, HashSet},
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

/// The most files in one ignored folder compared with the main checkout. One with more
/// is not recognised.
const COMPARED: usize = 5_000;

/// A checkout as it is on disk and in its index.
pub(crate) struct Found<'a> {
    pub(crate) root: &'a Path,
    /// The same folder in the main checkout, whose ignored files are compared.
    pub(crate) main: Option<&'a Path>,
    pub(crate) index: &'a Index,
    pub(crate) noted: &'a Noted,
}

#[derive(Default, Debug)]
pub(crate) struct Accounts {
    /// The first thing in each ignored path that nothing else has or can make.
    pub(crate) own: Vec<PathBuf>,
    /// The `.git` of each repository in here that git does not mention.
    pub(crate) repositories: Vec<PathBuf>,
    /// The first thing that nothing explains.
    pub(crate) unexplained: Option<Doubt>,
}

/// What of an ignored path has been looked at.
struct Ignored {
    own: Option<PathBuf>,
    left: usize,
}

pub(crate) fn settle(
    found: &Found<'_>,
    status: &Status,
    work: &Cancellation,
) -> Result<Accounts, Cause> {
    let names = Names::of(found);
    let mut accounts = Accounts::default();
    let mut ignored: HashMap<&Path, Ignored> = HashMap::new();
    for path in &status.ignored {
        if work.is_over() {
            return Err(Cause::TimedOut);
        }
        if let Some(loose) = names.find(path) {
            let new = Ignored {
                own: None,
                left: COMPARED,
            };
            ignored.insert(&loose.path, new);
        } else if !names.in_filled(path) && is_own_file(found.root, found.main, path) {
            // It has come since, or is gone, or cannot be read.
            accounts.own.push(path.clone());
        }
    }
    let untracked: HashSet<&Path> = status.untracked.iter().map(PathBuf::as_path).collect();
    let submodules: HashSet<&Path> = found.index.submodules.iter().map(|p| p.as_path()).collect();
    let mut left = Vec::new();
    let mut unexplained = Vec::new();
    for loose in &found.noted.loose {
        if work.is_over() {
            return Err(Cause::TimedOut);
        }
        let path = loose.path.as_path();
        if let Some(folder) = path.ancestors().find(|above| ignored.contains_key(above)) {
            let ignored = ignored.get_mut(folder).expect("just found");
            if ignored.own.is_none() {
                ignored.own = ignored.own_in(found, loose);
            }
        } else if !covers(&untracked, path)
            // Those not checked out are looked at with the submodules.
            && !path.parent().is_some_and(|folder| covers(&submodules, folder))
        {
            left.push(loose);
        }
    }
    // In the order the walk came to them.
    let mut own: Vec<_> = ignored.into_values().filter_map(|one| one.own).collect();
    own.sort();
    accounts.own.extend(own);
    if !left.is_empty() {
        let named: HashSet<&Path> = status.ignored.iter().map(PathBuf::as_path).collect();
        let elsewise = names.other_spellings(&status.untracked);
        for loose in left {
            if let Some(alone) = elsewise.unexplained(loose) {
                if covers(&named, alone) {
                    accounts.own.push(alone.to_owned());
                } else if covers(&untracked, alone) {
                    // Reported with the untracked files.
                } else if is_repository(&found.root.join(alone)) {
                    accounts.repositories.push(alone.to_owned());
                } else {
                    let cause = match loose.what {
                        What::OtherVolume => Cause::OtherVolume,
                        _ => Cause::UnknownToGit,
                    };
                    unexplained.push((alone, cause));
                }
            }
        }
    }
    // What is beside a repository's `.git` is that one's to explain.
    let theirs = accounts.repositories.iter().filter_map(|git| git.parent());
    let theirs: HashSet<&Path> = theirs.filter(|folder| *folder != Path::new("")).collect();
    unexplained.retain(|(path, _)| !covers(&theirs, path));
    accounts.unexplained = match unexplained.first() {
        Some((path, cause)) => Some(Doubt::about(*cause, &found.root.join(path))),
        None => found
            .noted
            .cut_short
            .then(|| Doubt::about(Cause::TooLarge, found.root)),
    };
    Ok(accounts)
}

fn covers(paths: &HashSet<&Path>, path: &Path) -> bool {
    path.ancestors().any(|above| paths.contains(above))
}

impl Ignored {
    fn own_in(&mut self, found: &Found<'_>, loose: &Loose) -> Option<PathBuf> {
        let is_own = match &loose.what {
            // A link holds no content of its own.
            What::Folder | What::Link => false,
            What::Filled { foreign } => return foreign.clone(),
            What::Git | What::OtherVolume => true,
            What::File => match self.left.checked_sub(1) {
                None => true,
                Some(left) => {
                    self.left = left;
                    is_own_file(found.root, found.main, &loose.path)
                }
            },
        };
        is_own.then(|| loose.path.clone())
    }
}

/// Finds what was noted by the names git uses, which can be spelled in another way than
/// on disk: with composed letters, or in another case. The volume knows whether two
/// names lead to one file, so it is asked instead of comparing them.
struct Names<'a> {
    found: &'a Found<'a>,
    paths: HashMap<&'a Path, &'a Loose>,
    files: HashMap<u64, &'a Loose>,
}
impl<'a> Names<'a> {
    fn of(found: &'a Found<'a>) -> Self {
        let loose = found.noted.loose.iter();
        Self {
            found,
            paths: loose
                .clone()
                .map(|loose| (loose.path.as_path(), loose))
                .collect(),
            // Of several names for one file, the first the walk came to.
            files: loose.rev().map(|loose| (loose.file, loose)).collect(),
        }
    }

    fn find(&self, path: &Path) -> Option<&'a Loose> {
        self.paths.get(path).copied().or_else(|| {
            if self.in_filled(path) {
                return None;
            }
            self.files.get(&self.file(path)?).copied()
        })
    }

    fn file(&self, path: &Path) -> Option<u64> {
        let meta = std::fs::symlink_metadata(self.found.root.join(path));
        meta.ok().map(|meta| meta.ino())
    }

    fn in_filled(&self, path: &Path) -> bool {
        let mut above = path.ancestors();
        above.any(|above| {
            let loose = self.paths.get(above);
            loose.is_some_and(|loose| matches!(loose.what, What::Filled { .. }))
        })
    }

    fn other_spellings(&self, untracked: &[PathBuf]) -> Spelled<'a> {
        let tracked = self.found.index.files.iter();
        let untracked = untracked.iter().filter_map(|path| self.find(path));
        Spelled {
            tracked: tracked.filter_map(|path| self.file(path)).collect(),
            untracked: untracked.map(|loose| loose.path.as_path()).collect(),
        }
    }
}

struct Spelled<'a> {
    /// The files that tracked names lead to.
    tracked: HashSet<u64>,
    /// Untracked paths as they are on disk.
    untracked: HashSet<&'a Path>,
}
impl Spelled<'_> {
    /// What of this is not one of those.
    fn unexplained<'a>(&self, loose: &'a Loose) -> Option<&'a Path> {
        let path = match &loose.what {
            What::Folder => return None,
            What::Filled { foreign } => foreign.as_deref()?,
            What::File | What::Link if self.tracked.contains(&loose.file) => return None,
            _ => &loose.path,
        };
        (!covers(&self.untracked, path)).then_some(path)
    }
}

/// Whether a `.git` belongs to a repository or a worktree of one, or what names a bare
/// one does. Anything else of that name is not known.
fn is_repository(git: &Path) -> bool {
    if git.ends_with("HEAD") {
        return git.with_file_name("objects").is_dir();
    }
    match std::fs::metadata(git) {
        Ok(meta) if meta.is_dir() => git.join("HEAD").symlink_metadata().is_ok(),
        Ok(_) => {
            let mut start = [0; 8];
            let read = std::fs::File::open(git).and_then(|mut file| file.read_exact(&mut start));
            read.is_ok() && start == *b"gitdir: "
        }
        Err(_) => false,
    }
}
