//! What a worktree's folder and its own git directory hold that nothing else does.
use super::{
    accounts::{Found, settle},
    inventory::Noted,
    judgment::{Answer, Cause, Doubt, Loss, Lost, Operation},
    modules::CheckedOut,
    recorded::{Differing, differing},
};
use std::{
    collections::HashSet,
    ffi::OsStr,
    io,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

/// How many files or repositories of one kind a report names.
const EXAMPLES: usize = 5;

/// A working tree to look at: a worktree's, or a submodule's inside it.
pub(crate) struct Checkout<'a> {
    pub(crate) of: &'a CheckedOut,
    /// The same folder in the main checkout, whose ignored files are compared.
    pub(crate) main: Option<&'a Path>,
    /// What the walk came across in it that its index does not have.
    pub(crate) noted: &'a Noted,
    /// The git directory that stays when the worktree goes, and what Git LFS keeps in it.
    pub(crate) lasting: Option<&'a Path>,
}

/// The rebase, merge or the like that `git_dir` is in the middle of.
pub(crate) fn operation(git_dir: &Path) -> Result<Option<Operation>, Cause> {
    for (name, operation) in [
        ("rebase-merge", Operation::Rebase),
        ("rebase-apply", Operation::Rebase),
        ("MERGE_HEAD", Operation::Merge),
        ("CHERRY_PICK_HEAD", Operation::CherryPick),
        ("REVERT_HEAD", Operation::Revert),
        // Several picks or reverts, stopped between two of them.
        ("sequencer", Operation::CherryPick),
        ("BISECT_LOG", Operation::Bisect),
        ("index.lock", Operation::IndexLocked),
    ] {
        if exists(&git_dir.join(name))? {
            return Ok(Some(operation));
        }
    }
    Ok(None)
}

fn exists(path: &Path) -> Result<bool, Cause> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(Cause::Unreadable),
    }
}

/// What git's status says of a working tree. A path can be a folder, for all of it.
#[derive(Default, Debug, PartialEq, Eq)]
pub(crate) struct Status {
    pub(crate) changed: Vec<Changed>,
    pub(crate) untracked: Vec<PathBuf>,
    pub(crate) ignored: Vec<PathBuf>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Changed {
    path: PathBuf,
    /// Nothing but the file's content is another than in the index.
    only_content: bool,
}

/// Reads `git status --porcelain=v2 -z`.
fn status(listing: &[u8]) -> Option<Status> {
    let mut status = Status::default();
    let mut entries = listing.split(|b| *b == 0).filter(|e| !e.is_empty());
    let path = |entry: &[u8]| Some(OsStr::from_bytes(entry.get(2..)?).into());
    // The path comes last, after this many other fields.
    let changed = |entry: &[u8], fields: usize| {
        let path = entry.splitn(fields + 1, |b| *b == b' ').nth(fields)?;
        Some(Changed {
            path: OsStr::from_bytes(path).into(),
            only_content: entry.starts_with(b"1 .M "),
        })
    };
    while let Some(entry) = entries.next() {
        match entry.first()? {
            b'1' => status.changed.push(changed(entry, 8)?),
            b'u' => status.changed.push(changed(entry, 10)?),
            b'2' => {
                status.changed.push(changed(entry, 9)?);
                // A rename's old name follows as an entry of its own.
                entries.next()?;
            }
            b'?' => status.untracked.push(path(entry)?),
            b'!' => status.ignored.push(path(entry)?),
            b'#' => (),
            _ => return None,
        }
    }
    Some(status)
}

/// What a look at the files found.
pub(crate) struct Files {
    pub(crate) working_tree: Answer,
    pub(crate) ignored: Answer,
}

pub(crate) fn files(checkout: &Checkout<'_>) -> Result<Files, Cause> {
    let CheckedOut {
        root, git, index, ..
    } = checkout.of;
    let listing = git.long_output(&[
        "status",
        "--porcelain=v2",
        "-z",
        "--untracked-files=all",
        "--ignored=matching",
        // Submodules' own files are looked at one by one.
        "--ignore-submodules=dirty",
        "--no-renames",
    ])?;
    let status = status(&listing).ok_or(Cause::CommandFailed)?;
    let found = Found {
        root,
        main: checkout.main,
        index,
        noted: checkout.noted,
    };
    let accounts = settle(&found, &status, git.cancellation())?;
    let Differing { harmless, own } = differing(checkout)?;
    let mut changed = status.changed;
    changed.retain(|one| !(one.only_content && harmless.contains(&one.path)));
    // git says so itself, whatever else it does not mention.
    let known: HashSet<_> = changed.iter().map(|one| &one.path).collect();
    let mut unrecorded = own;
    unrecorded.retain(|path| !known.contains(path));
    // A sparse checkout leaves such files out; one that is here may differ.
    let mut hidden = None;
    for path in &index.unwatched {
        let path = root.join(path);
        if exists(&path)? {
            hidden = Some(Doubt::about(Cause::HiddenFromGit, &path));
            break;
        }
    }
    let working_tree = match hidden.or(accounts.unexplained) {
        Some(doubt) => Answer::CannotTell(doubt),
        None => {
            let (changed, untracked) = (changed.len(), status.untracked.len());
            let mut losses = Vec::new();
            if changed > 0 {
                losses.push(Loss::UncommittedChanges { files: changed });
            }
            if untracked > 0 {
                losses.push(Loss::UntrackedFiles { files: untracked });
            }
            if !unrecorded.is_empty() {
                losses.push(Loss::UnrecordedContent {
                    files: unrecorded.len(),
                    examples: examples(&unrecorded),
                });
            }
            let repositories = accounts.repositories.iter().take(EXAMPLES);
            losses.extend(repositories.map(|path| Loss::NestedRepository {
                path: root.join(path).to_string_lossy().into_owned(),
            }));
            Answer::losing(losses.into_iter().map(Lost::from).collect())
        }
    };
    let own = accounts.own;
    let ignored = if own.is_empty() {
        Answer::Clear
    } else {
        let lost = Loss::IgnoredFiles {
            files: own.len(),
            examples: examples(&own),
        };
        Answer::losing(vec![lost.into()])
    };
    Ok(Files {
        working_tree,
        ignored,
    })
}

fn examples(paths: &[PathBuf]) -> Vec<String> {
    let paths = paths.iter().take(EXAMPLES);
    paths
        .map(|path| path.to_string_lossy().into_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_every_kind_of_status_entry() {
        let listing = b"1 .M N... 100644 100644 100644 a a src/a b.rs\0\
            2 R. N... 100644 100644 100644 a a R100 new\0old\0\
            u UU N... 100644 100644 100644 100644 a a a both\0\
            ? note.md\0! .env\0! node_modules/\0";
        let read = status(listing).unwrap();
        let changed = read
            .changed
            .iter()
            .map(|one| (one.path.to_str(), one.only_content));
        assert_eq!(
            changed.collect::<Vec<_>>(),
            [
                (Some("src/a b.rs"), true),
                (Some("new"), false),
                (Some("both"), false)
            ]
        );
        assert_eq!(read.untracked, [Path::new("note.md")]);
        assert_eq!(
            read.ignored,
            [Path::new(".env"), Path::new("node_modules/")]
        );
        assert_eq!(status(b"").unwrap(), Status::default());
        assert!(
            status(b"x what\0").is_none(),
            "an unknown entry is no answer"
        );
    }
}
