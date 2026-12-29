//! What is on disk in a worktree that no index in it has.
//!
//! git only answers for what it looks at, and says nothing of what it passes over: a
//! repository inside a folder with tracked files, a name it takes for another. So the
//! walk through the files, which visits every entry anyway, notes each one that is not
//! in the index of the checkout it is in. All of those have to be explained later.
use super::{index::Index, rebuildable::Filled};
use crate::tree_walk::Entry;
use rustix::fs::{FileType, Stat};
use std::{
    cell::OnceCell,
    collections::{HashMap, HashSet},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

/// The most entries noted. Dependencies and build output count as one for each folder.
const MOST: usize = 200_000;

/// Something no index has.
#[derive(Debug)]
pub(crate) struct Loose {
    /// Relative to the checkout it is in, byte for byte as on disk.
    pub(crate) path: PathBuf,
    /// The file's own number on its volume, by whatever name it is reached.
    pub(crate) file: u64,
    pub(crate) what: What,
}
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum What {
    File,
    Link,
    /// With nothing tracked in it. What it holds is noted by itself.
    Folder,
    /// A folder a tool fills, noted as a whole, and the first thing in it that no tool
    /// would have put there.
    Filled {
        foreign: Option<PathBuf>,
    },
    /// A `.git` that is not the checkout's own. What it holds is not noted.
    Git,
    /// Where another volume is mounted, which the walk does not enter.
    OtherVolume,
}

/// What was noted in one checkout.
#[derive(Default)]
pub(crate) struct Noted {
    pub(crate) loose: Vec<Loose>,
    /// There was more than is noted.
    pub(crate) cut_short: bool,
}

/// One checkout's index, for looking up what the walk comes across.
struct Shelf<'a> {
    /// Where the checkout is in the worktree.
    root: PathBuf,
    files: HashSet<&'a Path>,
    /// Folders with something tracked in them, and submodules.
    folders: HashSet<&'a Path>,
    /// Those folders by their number on the volume, once it matters how one is spelled.
    numbers: OnceCell<HashSet<u64>>,
    noted: Noted,
}
impl Shelf<'_> {
    /// Whether the folder with this number has something tracked in it, by a name that is
    /// spelled in another way than on disk. `whole` is the worktree.
    fn tracks_in(&self, whole: &Path, number: u64) -> bool {
        let numbers = self.numbers.get_or_init(|| {
            let checkout = whole.join(&self.root);
            let folders = self.folders.iter();
            let folders = folders.filter_map(|f| std::fs::symlink_metadata(checkout.join(f)).ok());
            folders.map(|meta| meta.ino()).collect()
        });
        numbers.contains(&number)
    }
}

pub(crate) struct Inventory<'a> {
    root: &'a Path,
    /// The worktree itself first, then its submodules at any depth.
    shelves: Vec<Shelf<'a>>,
    roots: HashMap<PathBuf, usize>,
    /// The folder being read, and the shelf it belongs to.
    at: (PathBuf, usize),
    within: Option<Within>,
    left: usize,
}
/// A folder whose entries are not noted one by one.
struct Within {
    folder: PathBuf,
    /// How a tool fills it, and where that is noted; `None` for a git directory.
    filled: Option<(Filled, usize, usize)>,
}

impl<'a> Inventory<'a> {
    /// `checkouts` has the worktree at `root` first and then the submodules checked out
    /// in it, each with its folder.
    pub(crate) fn new(
        root: &'a Path,
        checkouts: impl IntoIterator<Item = (&'a Path, &'a Index)>,
    ) -> Self {
        let mut shelves = Vec::new();
        let mut roots = HashMap::new();
        for (folder, index) in checkouts {
            let inside = folder.strip_prefix(root).unwrap_or(folder).to_owned();
            let mut folders = HashSet::new();
            let submodules = index.submodules.iter().map(PathBuf::as_path);
            let above = index.files.iter().filter_map(|file| file.parent());
            for folder in above.chain(submodules) {
                // Those above a folder that is there already are too.
                for folder in folder.ancestors() {
                    if !folders.insert(folder) {
                        break;
                    }
                }
            }
            roots.insert(inside.clone(), shelves.len());
            shelves.push(Shelf {
                root: inside,
                files: index.files.iter().map(PathBuf::as_path).collect(),
                folders,
                numbers: OnceCell::new(),
                noted: Noted::default(),
            });
        }
        Self {
            root,
            shelves,
            roots,
            at: (PathBuf::new(), 0),
            within: None,
            left: MOST,
        }
    }

    /// Takes one entry of a walk through the whole worktree on `device`, parents before
    /// their children.
    pub(crate) fn note(&mut self, entry: &Entry<'_>, stat: &Stat, device: u64) {
        let elsewhere = entry.kind() == FileType::Directory && stat.st_dev as u64 != device;
        if let Some(within) = &self.within {
            if entry.directory().starts_with(&within.folder) {
                let Some((filled, shelf, at)) = within.filled else {
                    return;
                };
                let Shelf { root, noted, .. } = &mut self.shelves[shelf];
                if let What::Filled { foreign } = &mut noted.loose[at].what
                    && foreign.is_none()
                    && (elsewhere || filled.would_not_hold(self.root, entry))
                {
                    let path = entry.path();
                    *foreign = Some(path.strip_prefix(root).unwrap_or(&path).to_owned());
                }
                return;
            }
            self.within = None;
        }
        if self.at.0 != entry.directory() {
            let mut above = entry.directory().ancestors();
            let shelf = above.find_map(|folder| self.roots.get(folder).copied());
            self.at = (entry.directory().to_owned(), shelf.unwrap_or(0));
        }
        let at = self.at.1;
        let shelf = &mut self.shelves[at];
        let whole = entry.path();
        let path = whole.strip_prefix(&shelf.root).unwrap_or(&whole);
        let is_folder = entry.kind() == FileType::Directory;
        let mut filled = None;
        let what = match entry.kind() {
            _ if path == Path::new(".git") => {
                if is_folder {
                    self.within = Some(Within {
                        folder: whole,
                        filled: None,
                    });
                }
                return;
            }
            _ if entry.name().eq_ignore_ascii_case(".git") => What::Git,
            _ if elsewhere => What::OtherVolume,
            FileType::Directory if shelf.folders.contains(path) => return,
            FileType::Directory => {
                // Nothing else depends on what is tracked in it.
                filled = Filled::of(&self.root.join(&whole))
                    .filter(|_| !shelf.tracks_in(self.root, stat.st_ino));
                match filled {
                    Some(_) => What::Filled { foreign: None },
                    None => What::Folder,
                }
            }
            FileType::RegularFile | FileType::Symlink if shelf.files.contains(path) => return,
            FileType::RegularFile => What::File,
            FileType::Symlink => What::Link,
            // Sockets, pipes and devices hold nothing.
            _ => return,
        };
        let Some(left) = self.left.checked_sub(1) else {
            shelf.noted.cut_short = true;
            return;
        };
        self.left = left;
        if is_folder && (filled.is_some() || what == What::Git) {
            self.within = Some(Within {
                folder: whole.clone(),
                filled: filled.map(|filled| (filled, at, shelf.noted.loose.len())),
            });
        }
        shelf.noted.loose.push(Loose {
            path: path.to_owned(),
            file: stat.st_ino,
            what,
        });
    }

    /// What was noted in each checkout, in the order those were given.
    pub(crate) fn noted(self) -> Vec<Noted> {
        self.shelves.into_iter().map(|shelf| shelf.noted).collect()
    }
}
