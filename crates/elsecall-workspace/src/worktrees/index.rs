//! What git's index says a checkout has.
use std::{
    ffi::OsStr,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

/// The question whose answer [`Index::read`] reads.
pub(crate) const LISTING: [&str; 4] = ["ls-files", "-v", "-s", "-z"];

#[derive(Default, Debug, PartialEq, Eq)]
pub(crate) struct Index {
    pub(crate) files: Vec<PathBuf>,
    pub(crate) submodules: Vec<PathBuf>,
    /// All of it, as `git update-index -z --index-info` reads it.
    pub(crate) recorded: Vec<u8>,
    /// Files git was told not to look at.
    pub(crate) unwatched: Vec<PathBuf>,
}
impl Index {
    /// Reads `<tag> <mode> <object> <stage>\t<path>`, or `None` if it says anything else.
    pub(crate) fn read(listing: &[u8]) -> Option<Self> {
        let mut index = Index::default();
        for entry in listing.split(|b| *b == 0).filter(|e| !e.is_empty()) {
            let tab = entry.iter().position(|b| *b == b'\t')?;
            let (fields, path) = (&entry[..tab], &entry[tab + 1..]);
            let path = Path::new(OsStr::from_bytes(path)).to_owned();
            let mode = fields.split(|b| *b == b' ').nth(1)?;
            // Lowercase is "assume unchanged", S is "skip worktree".
            let tag = fields.first()?;
            index.recorded.extend(entry.get(2..)?);
            index.recorded.push(0);
            if tag.is_ascii_lowercase() || *tag == b'S' {
                index.unwatched.push(path.clone());
            }
            if mode == b"160000" {
                index.submodules.push(path);
            } else {
                index.files.push(path);
            }
        }
        Some(index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_files_submodules_and_what_git_does_not_watch() {
        let listing = b"H 100644 aaa 0\tsrc/a b\0\
            H 160000 bbb 0\tvendor/kit\0\
            h 100644 ccc 0\tassumed\0S 100644 ddd 0\tsparse\0";
        let read = Index::read(listing).unwrap();
        let paths = |paths: &[&str]| paths.iter().map(PathBuf::from).collect::<Vec<_>>();
        assert_eq!(read.files, paths(&["src/a b", "assumed", "sparse"]));
        assert_eq!(read.submodules, paths(&["vendor/kit"]));
        assert_eq!(read.unwatched, paths(&["assumed", "sparse"]));
        assert!(read.recorded.starts_with(b"100644 aaa 0\tsrc/a b\0"));
        assert!(Index::read(b"garbage\0").is_none());
    }
}
