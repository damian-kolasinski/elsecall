//! The worktrees the operator said to keep, in a private file on this Mac. A folder
//! on the list keeps every worktree inside it.
use super::{judgment::Cause, place::Place};
use elsecall_contract::failure::Failure;
use elsecall_host::private_files;
use std::{
    io,
    path::{Path, PathBuf},
};

pub struct KeepList {
    file: PathBuf,
}

/// Why the list was not changed.
#[derive(Debug)]
pub(crate) enum Unchanged {
    /// The folder to take off is not on it, but `kept_by`, a folder around it, may be.
    NotListed {
        kept_by: Option<PathBuf>,
    },
    /// A list that cannot be read is never overwritten.
    Unreadable,
    Failed(Failure),
}

impl KeepList {
    pub fn new(file: PathBuf) -> Self {
        Self { file }
    }

    pub(crate) fn read(&self) -> Result<Vec<PathBuf>, Cause> {
        match std::fs::read(&self.file) {
            Ok(text) => serde_json::from_slice(&text).map_err(|_| Cause::Unreadable),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(_) => Err(Cause::Unreadable),
        }
    }

    pub(crate) fn add(&self, folder: &Path) -> Result<Vec<PathBuf>, Unchanged> {
        let mut list = self.read().map_err(|_| Unchanged::Unreadable)?;
        let place = Place::of(folder);
        if !list.iter().any(|kept| Place::of(kept) == place) {
            list.push(folder.to_owned());
            list.sort();
            self.write(&list)?;
        }
        Ok(list)
    }

    pub(crate) fn take_off(&self, folder: &Path) -> Result<Vec<PathBuf>, Unchanged> {
        let mut list = self.read().map_err(|_| Unchanged::Unreadable)?;
        let place = Place::of(folder);
        let listed = list.len();
        list.retain(|kept| Place::of(kept) != place);
        if list.len() == listed {
            return Err(Unchanged::NotListed {
                kept_by: list.into_iter().find(|kept| Place::of(kept).holds(&place)),
            });
        }
        self.write(&list)?;
        Ok(list)
    }

    fn write(&self, list: &[PathBuf]) -> Result<(), Unchanged> {
        let text = serde_json::to_vec(list).expect("paths of a readable list serialize");
        private_files::directory(self.file.parent().expect("a file has a folder"))
            .and_then(|()| {
                private_files::replace(&self.file, &text)
                    .map_err(|e| Failure::io("Save the keep list", e))
            })
            .map_err(Unchanged::Failed)
    }
}

pub(crate) fn holds(list: &[PathBuf], worktree: &Place) -> bool {
    list.iter().any(|kept| Place::of(kept).holds(worktree))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kept_folder_keeps_what_is_inside_until_it_is_taken_off() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("acme");
        std::fs::create_dir(&folder).unwrap();
        std::os::unix::fs::symlink(&folder, dir.path().join("alias")).unwrap();
        let list = KeepList::new(dir.path().join("private/keep.json"));
        assert_eq!(list.read(), Ok(vec![]));
        list.add(&folder).unwrap();
        let kept = list.add(&dir.path().join("alias")).unwrap();
        assert_eq!(kept, [folder.as_path()], "the same folder once");
        assert!(holds(&kept, &Place::of(&dir.path().join("alias/one"))));
        assert!(!holds(&kept, &Place::of(&dir.path().join("acme-2"))));
        let inside = list.take_off(&folder.join("one")).unwrap_err();
        assert!(
            matches!(&inside, Unchanged::NotListed { kept_by: Some(by) } if *by == folder),
            "{inside:?}"
        );
        let other = list.take_off(&dir.path().join("other")).unwrap_err();
        assert!(matches!(other, Unchanged::NotListed { kept_by: None }));
        assert!(list.take_off(&dir.path().join("alias")).unwrap().is_empty());
        std::fs::write(dir.path().join("private/keep.json"), "damaged").unwrap();
        assert_eq!(list.read(), Err(Cause::Unreadable));
        assert!(matches!(list.add(&folder), Err(Unchanged::Unreadable)));
    }
}
