//! The submodules of a worktree. Their repositories are in the worktree's own git
//! directory, or in the worktree itself if they were cloned in place, and go with it.
use super::{
    discovery::{folders, git_dir},
    index::{Index, LISTING},
    judgment::{Cause, Doubt},
    place::Place,
    reading_git::{GitReader, ReadingGit},
};
use std::{
    collections::BTreeSet,
    ffi::OsStr,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

/// How deep submodules within submodules are followed.
const NESTED: usize = 5;
/// How many folders deep a submodule's name and its own submodules are followed.
const DEPTH: usize = 16;

/// A checkout of a worktree: its own, or a submodule's at any depth.
pub(crate) struct CheckedOut {
    pub(crate) root: PathBuf,
    pub(crate) git_dir: PathBuf,
    pub(crate) git: ReadingGit,
    pub(crate) index: Index,
}

/// The worktree at `root`, where `git` is, followed by the submodules checked out in it,
/// and in those. `own` is the worktree's own git directory.
pub(crate) fn checked_out(
    reader: &GitReader,
    git: &ReadingGit,
    root: &Path,
    own: &Path,
) -> Result<Vec<CheckedOut>, Doubt> {
    let mut found = Vec::new();
    let mut pending = vec![(root.to_owned(), own.to_owned(), git.clone(), 0)];
    while let Some((folder, own, git, depth)) = pending.pop() {
        let about = |cause| Doubt::about(cause, &folder);
        let listing = git.long_output(&LISTING).map_err(about)?;
        let index = Index::read(&listing).ok_or_else(|| about(Cause::CommandFailed))?;
        for path in &index.submodules {
            let root = folder.join(path);
            let doubt = |cause| Doubt::about(cause, &root);
            let Some(git_dir) = git_dir(&root).map_err(doubt)? else {
                continue;
            };
            if depth == NESTED {
                return Err(Doubt::about(Cause::TooLarge, &root));
            }
            let git = reader.open_checkout(&root).map_err(doubt)?;
            pending.push((root, git_dir, git, depth + 1));
        }
        found.push(CheckedOut {
            root: folder,
            git_dir: own,
            git,
            index,
        });
    }
    // The worktree is in front of what is in it.
    found.sort_by(|a, b| a.root.cmp(&b.root));
    Ok(found)
}

/// The git directories of submodules in a git directory, whose names may have
/// slashes, and of the submodules inside those.
pub(crate) fn module_dirs(git_dir: &Path) -> Result<Vec<PathBuf>, Doubt> {
    let mut found = Vec::new();
    let mut pending = vec![(git_dir.join("modules"), 0)];
    while let Some((folder, depth)) = pending.pop() {
        if depth > DEPTH {
            return Err(Doubt::about(Cause::TooLarge, &folder));
        }
        let unread = |_| Doubt::about(Cause::Unreadable, &folder);
        for path in folders(&folder).map_err(unread)? {
            if path.join("HEAD").is_file() && path.join("objects").is_dir() {
                pending.push((path.join("modules"), depth + 1));
                found.push(path);
            } else {
                pending.push((path, depth + 1));
            }
        }
    }
    found.sort();
    Ok(found)
}

/// The first worktree of any of its submodules' repositories: of those in `own`, the
/// worktree's git directory, and of those `checked_out` in it, wherever they are.
pub(crate) fn worktree_of_module(
    own: &Path,
    checked_out: &[PathBuf],
) -> Result<Option<PathBuf>, Doubt> {
    let mut modules: BTreeSet<_> = module_dirs(own)?.into_iter().collect();
    for root in checked_out {
        // One cloned in place has those of its own submodules there too.
        if let Some(cloned) = git_dir(root).map_err(|cause| Doubt::about(cause, root))? {
            modules.extend(module_dirs(&cloned)?);
            modules.insert(cloned);
        }
    }
    for module in modules {
        let entries = module.join("worktrees");
        let unread = |_| Doubt::about(Cause::Unreadable, &entries);
        // Also one whose folder is out of reach for now.
        if let Some(entry) = folders(&entries).map_err(unread)?.into_iter().next() {
            let named = std::fs::read(entry.join("gitdir"))
                .map_err(|_| Doubt::about(Cause::Unreadable, &entry))?;
            let link = entry.join(OsStr::from_bytes(named.trim_ascii_end()));
            let link = Place::of(&link).path().to_owned();
            return Ok(Some(link.parent().map(Path::to_owned).unwrap_or(link)));
        }
    }
    Ok(None)
}
