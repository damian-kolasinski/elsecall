//! Reading a directory tree without following links. Each child is resolved
//! relative to its open parent, so a tree renamed during the walk is never left,
//! and the walk stays on the volume it started on.
use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, Stat, fstat, openat, statat};
use std::{
    ffi::{CStr, OsStr},
    ops::ControlFlow,
    os::{
        fd::{BorrowedFd, OwnedFd},
        unix::ffi::OsStrExt,
    },
    path::{Path, PathBuf},
};

pub(crate) const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

/// One entry of the directory being read.
pub(crate) struct Entry<'a> {
    parent: BorrowedFd<'a>,
    name: &'a CStr,
    /// The directory it is in, relative to the root of the walk.
    directory: &'a Path,
    kind: FileType,
}
impl Entry<'_> {
    pub(crate) fn name(&self) -> &OsStr {
        OsStr::from_bytes(self.name.to_bytes())
    }
    /// Where it is, relative to the root of the walk.
    pub(crate) fn path(&self) -> PathBuf {
        self.directory.join(self.name())
    }
    /// The directory it is in, relative to the root of the walk.
    pub(crate) fn directory(&self) -> &Path {
        self.directory
    }
    pub(crate) fn kind(&self) -> FileType {
        self.kind
    }
    pub(crate) fn stat(&self) -> rustix::io::Result<Stat> {
        statat(self.parent, self.name, AtFlags::SYMLINK_NOFOLLOW)
    }
}

/// What to do after an entry.
pub(crate) enum Next {
    /// Go on, into the entry too if it is a directory.
    Descend,
    /// Go on past it.
    Skip,
    /// The entry could not be read; go on, and say so at the end.
    Unread,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Walked {
    /// Every entry on the volume was visited.
    Whole,
    /// Some could not be read. The first of them, relative to the root of the walk.
    Partly(PathBuf),
    /// The visitor ended the walk.
    Stopped,
}

/// Visits everything below `root`, parents before their children. Directories on
/// another volume than `device` are not entered.
pub(crate) fn walk(
    root: OwnedFd,
    device: u64,
    visit: &mut dyn FnMut(&Entry<'_>) -> ControlFlow<(), Next>,
) -> Walked {
    let enter = |fd: OwnedFd| -> rustix::io::Result<Option<Dir>> {
        if fstat(&fd)?.st_dev as u64 != device {
            return Ok(None);
        }
        Dir::new(fd).map(Some)
    };
    // Holds only the ancestors of the directory being read.
    let mut stack = match enter(root) {
        Ok(Some(directory)) => vec![directory],
        Ok(None) => return Walked::Whole,
        Err(_) => return Walked::Partly(PathBuf::new()),
    };
    let mut at = PathBuf::new();
    let mut unread: Option<PathBuf> = None;
    while let Some(directory) = stack.last_mut() {
        let entry = match directory.read() {
            Some(Ok(entry)) => entry,
            ended => {
                if ended.is_some() {
                    unread.get_or_insert_with(|| at.clone());
                }
                stack.pop();
                at.pop();
                continue;
            }
        };
        let name = entry.file_name();
        if matches!(name.to_bytes(), b"." | b"..") {
            continue;
        }
        let Ok(parent) = directory.fd() else {
            unread.get_or_insert_with(|| at.clone());
            continue;
        };
        let mut found = Entry {
            parent,
            name,
            directory: &at,
            kind: entry.file_type(),
        };
        if found.kind == FileType::Unknown {
            match found.stat() {
                Ok(stat) => found.kind = FileType::from_raw_mode(stat.st_mode),
                Err(_) => {
                    unread.get_or_insert_with(|| found.path());
                    continue;
                }
            }
        }
        match visit(&found) {
            ControlFlow::Break(()) => return Walked::Stopped,
            ControlFlow::Continue(Next::Skip) => continue,
            ControlFlow::Continue(Next::Unread) => {
                unread.get_or_insert_with(|| found.path());
                continue;
            }
            ControlFlow::Continue(Next::Descend) => (),
        }
        if found.kind != FileType::Directory {
            continue;
        }
        match openat(parent, name, DIRECTORY, Mode::empty()).and_then(enter) {
            Ok(Some(child)) => {
                stack.push(child);
                at.push(OsStr::from_bytes(name.to_bytes()));
            }
            Ok(None) => (),
            // Gone since it was listed: nothing there to read.
            Err(rustix::io::Errno::NOENT) => (),
            Err(_) => {
                unread.get_or_insert_with(|| found.path());
            }
        }
    }
    unread.map_or(Walked::Whole, Walked::Partly)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::BTreeSet,
        os::unix::fs::{MetadataExt, PermissionsExt},
        path::Path,
    };

    /// The files of everything a walk visits, each of them once.
    fn visit_all(root: &Path) -> (BTreeSet<u64>, Walked) {
        let fd = rustix::fs::open(root, DIRECTORY, Mode::empty()).unwrap();
        let device = std::fs::metadata(root).unwrap().dev();
        let mut seen = BTreeSet::new();
        let walked = walk(fd, device, &mut |entry| {
            let inode = entry.stat().unwrap().st_ino;
            let named = std::fs::symlink_metadata(root.join(entry.path())).unwrap();
            assert_eq!(named.ino(), inode, "{:?}", entry.path());
            assert!(seen.insert(inode));
            ControlFlow::Continue(Next::Descend)
        });
        (seen, walked)
    }
    fn files(root: &Path, paths: &[&str]) -> BTreeSet<u64> {
        paths
            .iter()
            .map(|path| std::fs::symlink_metadata(root.join(path)).unwrap().ino())
            .collect()
    }

    #[test]
    fn visits_everything_once_and_follows_no_link() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("a/b")).unwrap();
        std::fs::write(dir.path().join("a/b/deep"), "x").unwrap();
        std::fs::write(dir.path().join("a/z"), "x").unwrap();
        std::os::unix::fs::symlink(dir.path(), dir.path().join("a/link")).unwrap();
        let (seen, walked) = visit_all(dir.path());
        let all = ["a", "a/b", "a/b/deep", "a/link", "a/z"];
        assert_eq!(seen, files(dir.path(), &all));
        assert_eq!(walked, Walked::Whole);
    }

    #[test]
    fn an_unreadable_directory_makes_the_walk_partial() {
        let dir = tempfile::tempdir().unwrap();
        let closed = dir.path().join("in/closed");
        std::fs::create_dir_all(&closed).unwrap();
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
        let (seen, walked) = visit_all(dir.path());
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(seen, files(dir.path(), &["in", "in/closed"]));
        assert_eq!(walked, Walked::Partly("in/closed".into()));
    }
}
