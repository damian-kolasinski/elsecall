//! What a worktree has of its own in git: the commit it has checked out, those it
//! had checked out before, and refs nobody else has.
use super::{
    judgment::{Answer, Cause, Loss},
    landing::{Landing, default_branches},
    reading_git::{GitReader, ReadingGit},
    report::OutsideRemotes,
};
use std::{collections::BTreeSet, io, path::Path};

/// How many lines of work a worktree left behind are looked for elsewhere, each of
/// which takes some trial merges. The commits of others count as lost.
const LEFT_BEHIND: usize = 40;
/// How many commits one command is asked about.
const AT_ONCE: usize = 4_000;

/// A worktree's git, and the commit it has checked out now.
pub(crate) struct Commits<'a> {
    git: &'a ReadingGit,
    /// `None` before the first commit.
    head: Option<String>,
    landing: Landing<'a>,
    /// Where work lands.
    branches: Vec<String>,
}

impl<'a> Commits<'a> {
    pub(crate) fn of(
        reader: &GitReader,
        git: &'a ReadingGit,
        common: &Path,
    ) -> Result<Self, Cause> {
        Ok(Self {
            git,
            head: checked_out(git)?,
            landing: Landing::in_repository(reader, git, common)?,
            branches: default_branches(git)?,
        })
    }

    /// Whether the commit checked out is safe elsewhere: on a remote-tracking ref, or
    /// in the default branch. The second is told of whole branches, so commits that
    /// nothing leads to once the worktree is gone are each looked for. Commits on no
    /// remote are reported either way.
    pub(crate) fn head(&self) -> Result<(Answer, Option<OutsideRemotes>), Cause> {
        let Some(head) = &self.head else {
            return Ok((Answer::Clear, None));
        };
        let commits = self.lines(&["rev-list", head, "--not", "--remotes"])?;
        if commits.is_empty() {
            return Ok((Answer::Clear, None));
        }
        let held_by = |refs: &str| -> Result<bool, Cause> {
            let holding = self.git.output(&[
                "for-each-ref",
                "--count=1",
                "--contains",
                head,
                "--format=%(refname)",
                refs,
            ])?;
            Ok(!holding.is_empty())
        };
        let held_by_local_branch = held_by("refs/heads")?;
        let outside = OutsideRemotes {
            commits: commits.len(),
            held_by_local_branch,
        };
        let held = held_by_local_branch || held_by("refs/tags")?;
        let lost = if held && self.landing.landed(&self.branches, head)? {
            0
        } else {
            let unaccounted = self.landing.unaccounted(&self.branches, head, &commits)?;
            match unaccounted.len() {
                0 => 0,
                _ if held => commits.len(),
                some => some,
            }
        };
        let answer = Answer::losing(match lost {
            0 => Vec::new(),
            commits => vec![
                Loss::UnpushedCommits {
                    commits,
                    held_by_local_branch,
                }
                .into(),
            ],
        });
        Ok((answer, Some(outside)))
    }

    /// Commits only the worktree's record of where HEAD has been leads to, which goes
    /// with it. Those whose change is in what is checked out now or in the default
    /// branch, as after a rebase, lose nothing.
    pub(crate) fn left_behind(&self, git_dir: &Path) -> Result<Answer, Cause> {
        let been = visited(git_dir)?;
        let mut commits = BTreeSet::new();
        let mut parents = BTreeSet::new();
        for been in been.chunks(AT_ONCE) {
            let mut question = vec!["rev-list", "--ignore-missing", "--parents"];
            question.extend(been.iter().map(String::as_str));
            question.extend(["--not", "--all"]);
            question.extend(self.head.as_deref());
            for line in self.git.long_text(&question)?.lines() {
                let mut line = line.split(' ').map(str::to_owned);
                commits.extend(line.next());
                parents.extend(line);
            }
        }
        let targets: Vec<_> = self.head.iter().chain(&self.branches).cloned().collect();
        let tips: Vec<_> = commits.difference(&parents).cloned().collect();
        let mut lost = commits;
        for tip in tips.iter().take(LEFT_BEHIND) {
            let history = self.lines(&["rev-list", tip, "--not", "--all"])?;
            let own: BTreeSet<_> = lost.intersection(&history).cloned().collect();
            let unaccounted = self.landing.unaccounted(&targets, tip, &own)?;
            lost.retain(|commit| !own.contains(commit) || unaccounted.contains(commit));
        }
        Ok(Answer::losing(match lost.len() {
            0 => Vec::new(),
            commits => vec![Loss::LeftBehindCommits { commits }.into()],
        }))
    }

    /// Refs that exist only in this worktree, such as a bisection's, and go with it.
    /// Those that lead to nothing new lose nothing.
    pub(crate) fn private_refs(&self) -> Result<Answer, Cause> {
        let refs = self.lines(&[
            "for-each-ref",
            "--format=%(objectname)",
            "refs/worktree",
            "refs/bisect",
            "refs/rewritten",
        ])?;
        let mut leading = 0;
        for object in &refs {
            let mut question = vec!["rev-list", object];
            question.extend(["--not", "--remotes", "--branches", "--tags"]);
            // What HEAD reaches is judged with HEAD.
            question.extend(self.head.as_deref());
            let commits = self.lines(&question)?;
            let lost = self.landing.unaccounted(&self.branches, object, &commits)?;
            leading += usize::from(!lost.is_empty());
        }
        Ok(Answer::losing(match leading {
            0 => Vec::new(),
            refs => vec![Loss::PrivateRefs { refs }.into()],
        }))
    }

    fn lines(&self, question: &[&str]) -> Result<BTreeSet<String>, Cause> {
        let answer = self.git.long_text(question)?;
        Ok(answer.lines().map(str::to_owned).collect())
    }
}

/// The commit checked out now, or `None` before the first one.
pub(crate) fn checked_out(git: &ReadingGit) -> Result<Option<String>, Cause> {
    let resolved = |name: &str| -> Result<Option<String>, Cause> {
        let answer = git.question(&["rev-parse", "--verify", "--quiet", name])?;
        answer
            .map(|hash| String::from_utf8(hash.trim_ascii().to_vec()))
            .transpose()
            .map_err(|_| Cause::CommandFailed)
    };
    match resolved("HEAD")? {
        None => Ok(None),
        // It names a commit, so that must be there.
        Some(_) => resolved("HEAD^{commit}")?
            .map(Some)
            .ok_or(Cause::CommandFailed),
    }
}

/// Every commit the reflog of HEAD in a git directory names, and the one a reset, merge
/// or rebase left last. git can be told to keep no reflog: then only that one leads to
/// anything a worktree left behind.
pub(crate) fn visited(git_dir: &Path) -> Result<Vec<String>, Cause> {
    let read = |name: &str| match std::fs::read(git_dir.join(name)) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(_) => Err(Cause::Unreadable),
    };
    let mut visited = BTreeSet::new();
    let mut add = |hash: &[u8]| {
        let hash = std::str::from_utf8(hash).ok();
        let hash = hash.filter(|h| h.len() >= 40 && h.bytes().all(|b| b.is_ascii_hexdigit()));
        let hash = hash.ok_or(Cause::Unreadable)?;
        // All zeros before the first commit.
        if hash.bytes().any(|b| b != b'0') {
            visited.insert(hash.to_owned());
        }
        Ok(())
    };
    let log = read("logs/HEAD")?;
    for line in log.split(|b| *b == b'\n').filter(|line| !line.is_empty()) {
        let mut hashes = line.split(|b| *b == b' ');
        for _ in 0..2 {
            add(hashes.next().unwrap_or_default())?;
        }
    }
    let left_last = read("ORIG_HEAD")?;
    if !left_last.is_empty() {
        add(left_last.trim_ascii_end())?;
    }
    Ok(visited.into_iter().collect())
}

#[cfg(test)]
#[path = "commits_tests.rs"]
mod tests;
