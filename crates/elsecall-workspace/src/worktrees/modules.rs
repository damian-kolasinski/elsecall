//! The submodules of a worktree.
use super::{
    discovery::git_dir,
    judgment::{Cause, Doubt},
    reading_git::GitReader,
};
use std::{
    ffi::OsStr,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

/// How deep submodules within submodules are followed.
const NESTED: usize = 5;

/// The folders of the submodules checked out in `checkout`, and in those.
pub(crate) fn checked_out(reader: &GitReader, checkout: &Path) -> Result<Vec<PathBuf>, Doubt> {
    let mut found = Vec::new();
    let mut pending = vec![(checkout.to_owned(), 0)];
    while let Some((folder, depth)) = pending.pop() {
        let about = |cause| Doubt::about(cause, &folder);
        let listing = reader
            .open(&folder)
            .and_then(|git| git.output(&["ls-files", "-s", "-z"]))
            .map_err(about)?;
        for path in listed(&listing).ok_or_else(|| about(Cause::CommandFailed))? {
            let root = folder.join(path);
            if git_dir(&root)
                .map_err(|cause| Doubt::about(cause, &root))?
                .is_none()
            {
                continue;
            }
            if depth == NESTED {
                return Err(Doubt::about(Cause::TooLarge, &root));
            }
            pending.push((root.clone(), depth + 1));
            found.push(root);
        }
    }
    found.sort();
    Ok(found)
}

/// The submodules in `git ls-files -s -z`: `<mode> <object> <stage>\t<path>`.
fn listed(listing: &[u8]) -> Option<Vec<&Path>> {
    listing
        .split(|b| *b == 0)
        .filter(|entry| entry.starts_with(b"160000 "))
        .map(|entry| {
            let tab = entry.iter().position(|b| *b == b'\t')?;
            Some(Path::new(OsStr::from_bytes(&entry[tab + 1..])))
        })
        .collect()
}
