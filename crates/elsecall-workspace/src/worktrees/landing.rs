//! Whether commits that no remote has are in another branch all the same: taken over
//! one by one, or as one squashed commit, whose originals stay on no remote once
//! their branch is deleted there.
use super::{
    judgment::Cause,
    reading_git::{GitReader, ReadingGit},
};
use std::{
    collections::BTreeSet,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

/// How many of a branch's commits are tried as the squash merge of one.
const LANDINGS: usize = 40;
/// A commit that changes more files than this is only compared with the branch as
/// it is now.
const CHANGED_FILES: usize = 1_000;

/// `.gitmodules` can have git say nothing of a submodule's other commit, but it is a
/// change as any other.
const SUBMODULES_TOO: &str = "--ignore-submodules=none";

/// One repository's history, with a private place to try merges in.
pub(crate) struct Landing<'a> {
    git: &'a ReadingGit,
    trial: ReadingGit,
    _scratch: Scratch,
}
impl<'a> Landing<'a> {
    pub(crate) fn in_repository(
        reader: &GitReader,
        git: &'a ReadingGit,
        common: &Path,
    ) -> Result<Self, Cause> {
        let scratch = Scratch::new().map_err(|_| Cause::Unreadable)?;
        Ok(Self {
            git,
            trial: reader.trial(common, &scratch.0)?,
            _scratch: scratch,
        })
    }

    /// Whether everything `tip` changed since it left one of `targets` got there.
    pub(crate) fn landed(&self, targets: &[String], tip: &str) -> Result<bool, Cause> {
        for target in targets {
            if self.landed_files(target, tip)?.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Which of `commits`, all of them in `tip`'s history, cannot be found again in
    /// any of `targets`: neither the same change, nor part of a squashed one. A commit
    /// that changed files of which the squashed one says nothing, as when a later one
    /// took the change back, is not part of it.
    pub(crate) fn unaccounted(
        &self,
        targets: &[String],
        tip: &str,
        commits: &BTreeSet<String>,
    ) -> Result<BTreeSet<String>, Cause> {
        let mut left = commits.clone();
        for target in targets {
            left = self.without_same(target, tip, left)?;
            if left.is_empty() {
                break;
            }
            let Some(files) = self.landed_files(target, tip)? else {
                continue;
            };
            let mut outside = BTreeSet::new();
            for commit in left {
                if !self.changed_by(&commit)?.is_subset(&files) {
                    outside.insert(commit);
                }
            }
            left = outside;
        }
        // A merge that settled nothing by itself only joins what is judged alone.
        let mut lost = BTreeSet::new();
        for commit in left {
            let parents = format!("{commit}^@");
            let merge = self.git.text(&["rev-parse", &parents])?.lines().count() > 1;
            if !merge || !self.changed_by(&commit)?.is_empty() {
                lost.insert(commit);
            }
        }
        Ok(lost)
    }

    /// Which of `commits`, all of them in `tip`'s history, are not in `target`'s and
    /// made another change than any commit there. git's own comparison ignores white
    /// space, in which a program's meaning can lie, so what it finds is compared again.
    fn without_same(
        &self,
        target: &str,
        tip: &str,
        commits: BTreeSet<String>,
    ) -> Result<BTreeSet<String>, Cause> {
        let range = format!("{target}...{tip}");
        // Each commit that only one side has, and whether the other has one like it.
        let only = |side: &str| -> Result<Vec<(bool, String)>, Cause> {
            let listed = self
                .git
                .long_text(&["rev-list", "--cherry-mark", side, &range])?;
            let marked = listed.lines().map(|line| match line.strip_prefix('=') {
                Some(commit) => (true, commit.to_owned()),
                None => (false, line.trim_start_matches('+').to_owned()),
            });
            Ok(marked.collect())
        };
        let mut left = BTreeSet::new();
        let mut alike = Vec::new();
        for (is_alike, commit) in only("--right-only")? {
            if commits.contains(&commit) {
                if is_alike {
                    alike.push(commit.clone());
                }
                left.insert(commit);
            }
        }
        if alike.is_empty() {
            return Ok(left);
        }
        let mut theirs = BTreeSet::new();
        for (is_alike, commit) in only("--left-only")? {
            if is_alike {
                theirs.extend(self.change(&commit)?);
            }
        }
        for commit in alike {
            if self.change(&commit)?.is_some_and(|c| theirs.contains(&c)) {
                left.remove(&commit);
            }
        }
        Ok(left)
    }

    /// Everything a commit took away and put in its place, or `None` if that is too
    /// much to compare.
    fn change(&self, commit: &str) -> Result<Option<Vec<u8>>, Cause> {
        let patch = self.git.output(&[
            "diff-tree",
            SUBMODULES_TOO,
            "--root",
            "--no-commit-id",
            "--patch",
            "--unified=0",
            "--full-index",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            commit,
        ]);
        match patch {
            Ok(patch) => Ok(Some(without_positions(&patch))),
            Err(Cause::TooLarge) => Ok(None),
            Err(cause) => Err(cause),
        }
    }

    fn changed_by(&self, commit: &str) -> Result<BTreeSet<String>, Cause> {
        self.files(&[
            "diff-tree",
            SUBMODULES_TOO,
            "--root",
            "-r",
            "-z",
            "-c",
            "--no-commit-id",
            "--name-only",
            commit,
        ])
    }

    fn files(&self, question: &[&str]) -> Result<BTreeSet<String>, Cause> {
        let files = self.git.text(question)?;
        let files = files.split('\0').filter(|path| !path.is_empty());
        Ok(files.map(str::to_owned).collect())
    }

    /// The files `tip` changed since it left `target`, if merging it there changes
    /// nothing, or would have changed nothing soon after `tip` was made. The second
    /// finds a squash merge whose files `target` has changed again since. A `tip` that
    /// changes nothing overall shows nothing, however many commits it took.
    fn landed_files(&self, target: &str, tip: &str) -> Result<Option<BTreeSet<String>>, Cause> {
        let Some(base) = self.git.question(&["merge-base", target, tip])? else {
            // Unrelated histories.
            return Ok(None);
        };
        let base = String::from_utf8(base).map_err(|_| Cause::CommandFailed)?;
        let base = base.trim();
        let files = self.files(&[
            "diff-tree",
            SUBMODULES_TOO,
            "-r",
            "-z",
            "--name-only",
            base,
            tip,
        ])?;
        if files.is_empty() {
            return Ok(None);
        }
        if self.changes_nothing(target, tip)? {
            return Ok(Some(files));
        }
        for landing in self.landings(base, target, tip, &files)? {
            if self.changes_nothing(&landing, tip)? {
                return Ok(Some(files));
            }
        }
        Ok(None)
    }

    /// Whether merging `tip` into `target` gives `target`'s own files.
    fn changes_nothing(&self, target: &str, tip: &str) -> Result<bool, Cause> {
        // Exit status 1 is a conflict: a merge that would change something.
        let Some(merged) =
            self.trial
                .question(&["merge-tree", "--write-tree", "--no-messages", target, tip])?
        else {
            return Ok(false);
        };
        let current = self
            .trial
            .text(&["rev-parse", &format!("{target}^{{tree}}")])?;
        Ok(merged.trim_ascii() == current.trim().as_bytes())
    }

    /// The commits of `target` that could be the squash merge of `tip`: made after it
    /// and touching a file it changed, oldest first, up to a limit.
    fn landings(
        &self,
        base: &str,
        target: &str,
        tip: &str,
        files: &BTreeSet<String>,
    ) -> Result<Vec<String>, Cause> {
        if files.len() > CHANGED_FILES {
            return Ok(Vec::new());
        }
        // Not `git show`, which can be configured to check signatures.
        let made = self
            .git
            .text(&["rev-list", "--max-count=1", "--timestamp", tip])?;
        let made: u64 = made
            .split(' ')
            .next()
            .and_then(|seconds| seconds.parse().ok())
            .ok_or(Cause::CommandFailed)?;
        let (range, since) = (format!("{base}..{target}"), format!("--since={made}"));
        let mut query = vec![
            "--literal-pathspecs",
            "rev-list",
            "--first-parent",
            &since,
            &range,
            "--",
        ];
        query.extend(files.iter().map(String::as_str));
        let landings = self.git.long_text(&query)?;
        let mut landings: Vec<_> = landings.lines().map(str::to_owned).collect();
        landings.reverse();
        landings.truncate(LANDINGS);
        Ok(landings)
    }
}

/// A patch without what depends on where it was applied: line numbers and the names of
/// the whole files' content. A binary file's change is known by nothing else, so its
/// names stay.
fn without_positions(patch: &[u8]) -> Vec<u8> {
    let mut plain = Vec::with_capacity(patch.len());
    let mut names: &[u8] = &[];
    // Every line of content begins with a sign, so none can pass for one of these.
    for line in patch.split_inclusive(|b| *b == b'\n') {
        if line.starts_with(b"index ") {
            names = line;
        } else if line.starts_with(b"@@ ") {
            plain.extend(b"@@\n");
        } else {
            if line.starts_with(b"Binary files ") {
                plain.extend(names);
            }
            plain.extend(line);
        }
    }
    plain
}

/// The default branch as each remote has it: what its HEAD names, else its `main`
/// or `master`. Without any remote, the local one.
pub(crate) fn default_branches(git: &ReadingGit) -> Result<Vec<String>, Cause> {
    let listed = git.text(&[
        "for-each-ref",
        "--format=%(refname) %(symref)",
        "refs/remotes",
    ])?;
    Ok(match choose(&listed) {
        Some(branches) => branches,
        None => {
            let local = git.text(&[
                "for-each-ref",
                "--format=%(refname)",
                "refs/heads/main",
                "refs/heads/master",
            ])?;
            local.lines().take(1).map(str::to_owned).collect()
        }
    })
}

fn choose(listed: &str) -> Option<Vec<String>> {
    let refs: Vec<(&str, &str)> = listed
        .lines()
        .map(|line| line.split_once(' ').unwrap_or((line, "")))
        .collect();
    if refs.is_empty() {
        return None;
    }
    let has = |name: &str| refs.iter().any(|(r, _)| *r == name);
    let mut remotes: Vec<&str> = refs
        .iter()
        .filter_map(|(name, _)| name.strip_prefix("refs/remotes/")?.split('/').next())
        .collect();
    remotes.sort();
    remotes.dedup();
    let mut branches = Vec::new();
    for remote in remotes {
        let named = refs
            .iter()
            .find(|(name, _)| *name == format!("refs/remotes/{remote}/HEAD"))
            .map(|(_, target)| (*target).to_owned())
            .filter(|target| has(target));
        branches.extend(named.or_else(|| {
            ["main", "master"]
                .iter()
                .map(|branch| format!("refs/remotes/{remote}/{branch}"))
                .find(|branch| has(branch))
        }));
    }
    Some(branches)
}

const SCRATCH: &str = "elsecall-trial-merge-";

/// A private folder for the objects a trial merge makes, removed with them.
struct Scratch(PathBuf);
impl Scratch {
    fn new() -> std::io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "{SCRATCH}{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Removes what a service that was killed during a scan left in `folder`.
pub(crate) fn clear_abandoned(folder: &Path) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let owner = name
            .to_str()
            .and_then(|name| name.strip_prefix(SCRATCH)?.split('-').next())
            .and_then(|pid| pid.parse::<libc::pid_t>().ok())
            .filter(|pid| *pid > 0);
        let Some(pid) = owner else { continue };
        // SAFETY: signal 0 only asks whether the process is there.
        let gone = unsafe { libc::kill(pid, 0) } != 0
            && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
        if gone {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_branch_is_what_each_remote_says_it_is() {
        let listed = "refs/remotes/hub/fix \n\
                      refs/remotes/hub/main \n\
                      refs/remotes/origin/HEAD refs/remotes/origin/develop\n\
                      refs/remotes/origin/develop \n\
                      refs/remotes/origin/main \n\
                      refs/remotes/other/topic \n";
        assert_eq!(
            choose(listed).unwrap(),
            ["refs/remotes/hub/main", "refs/remotes/origin/develop"]
        );
        assert_eq!(choose(""), None);
        assert_eq!(choose("refs/remotes/other/topic \n"), Some(vec![]));
    }

    #[test]
    fn only_folders_of_processes_that_are_gone_are_cleared() {
        let folder = tempfile::tempdir().unwrap();
        let mut ended = std::process::Command::new("/usr/bin/true");
        let mut ended = elsecall_host::child_start::spawn(&mut ended).unwrap();
        ended.wait().unwrap();
        let named = |rest: String| folder.path().join(format!("{SCRATCH}{rest}"));
        let (gone, own) = (
            named(format!("{}-0", ended.id())),
            named(format!("{}-0", std::process::id())),
        );
        let other = folder.path().join("somebody-else");
        for path in [&gone, &own, &other] {
            std::fs::create_dir_all(path.join("info")).unwrap();
        }
        clear_abandoned(folder.path());
        assert!(!gone.exists() && own.exists() && other.exists());
    }
}
