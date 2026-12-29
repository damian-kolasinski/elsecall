//! What the submodules of a worktree hold that nothing else does. Their commits,
//! branches and stashes are in the worktree's own git directory and go with it.
use super::{
    commits::{Commits, checked_out},
    contents::{self, Checkout, Files, operation},
    discovery::refs_in_files,
    inventory::Noted,
    judgment::{Answer, Cause, Doubt, Loss, Lost},
    modules::{CheckedOut, module_dirs},
    reading_git::{GitReader, ReadingGit},
};
use std::{
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
};

/// Every ref but the tags and the stash, which are told apart.
const OTHER_REFS: [&str; 3] = ["--exclude=refs/tags/*", "--exclude=refs/stash", "--all"];

/// The worktree whose submodules these are.
pub(crate) struct Outer<'a> {
    /// It and the submodules checked out in it, and what the walk noted in each.
    pub(crate) checkouts: &'a [CheckedOut],
    pub(crate) noted: &'a [Noted],
    pub(crate) main: Option<&'a Path>,
    /// Its own git directory.
    pub(crate) git_dir: &'a Path,
    /// The git directory it shares with the main checkout.
    pub(crate) common: &'a Path,
}

pub(crate) fn losses(reader: &GitReader, outer: &Outer<'_>) -> Result<Vec<Lost>, Doubt> {
    let mut looking = Looking {
        reader,
        outer,
        looked_at: BTreeSet::new(),
        losses: Vec::new(),
    };
    let [worktree, submodules @ ..] = outer.checkouts else {
        return Err(Cause::NotChecked.into());
    };
    for checkout in outer.checkouts {
        looking.look_where_none_is(&worktree.root, checkout)?;
    }
    // The worktree's own notes come first.
    for (submodule, noted) in submodules.iter().zip(outer.noted.iter().skip(1)) {
        looking.look_into(&worktree.root, submodule, noted)?;
    }
    // Those not checked out now, as on a branch without them, keep their history: in
    // the worktree's git directory, and in that of a submodule cloned in place.
    let cloned = looking.looked_at.iter();
    let cloned = cloned.filter(|git_dir| !git_dir.starts_with(outer.git_dir));
    let mut modules = Vec::new();
    for holder in cloned.map(PathBuf::as_path).chain([outer.git_dir]) {
        let inside = module_dirs(holder)?.into_iter();
        modules.extend(inside.map(|module| (holder.join("modules"), module)));
    }
    for (holder, module) in modules {
        let real = module.canonicalize().unwrap_or_else(|_| module.clone());
        if looking.looked_at.contains(&real) {
            continue;
        }
        let name = module.strip_prefix(holder).unwrap_or(&module).to_owned();
        let git = reader.open_git_dir(&module)?;
        let history = looking.history(&git, &module);
        let found = history.map_err(|cause| Doubt::about(cause, &module))?;
        looking.lost(&name, found);
    }
    Ok(looking.losses)
}

struct Looking<'a> {
    reader: &'a GitReader,
    outer: &'a Outer<'a>,
    looked_at: BTreeSet<PathBuf>,
    losses: Vec<Lost>,
}
impl Looking<'_> {
    fn lost(&mut self, submodule: &Path, what: Vec<Loss>) {
        self.losses.extend(what.into_iter().map(|what| Lost {
            what,
            submodule: Some(submodule.to_string_lossy().into_owned()),
        }));
    }

    /// The submodules `checkout` lists that are not checked out. git says nothing of
    /// files left where one would be.
    fn look_where_none_is(&mut self, worktree: &Path, checkout: &CheckedOut) -> Result<(), Doubt> {
        for submodule in &checkout.index.submodules {
            let root = checkout.root.join(submodule);
            let mut there = self.outer.checkouts.iter();
            if there.all(|checkout| checkout.root != root) {
                let files = entries(&root).map_err(|_| Doubt::about(Cause::Unreadable, &root))?;
                if files > 0 {
                    let path = root.strip_prefix(worktree).unwrap_or(&root).to_owned();
                    self.lost(&path, vec![Loss::UntrackedFiles { files }]);
                }
            }
        }
        Ok(())
    }

    fn look_into(
        &mut self,
        worktree: &Path,
        submodule: &CheckedOut,
        noted: &Noted,
    ) -> Result<(), Doubt> {
        let CheckedOut { root, git_dir, .. } = submodule;
        let path = root.strip_prefix(worktree).unwrap_or(root);
        let main = self.outer.main.map(|main| main.join(path));
        let history = self.history(&submodule.git, git_dir);
        let mut found = history.map_err(|cause| Doubt::about(cause, root))?;
        if let Some(operation) = operation(git_dir)? {
            found.push(Loss::OperationInProgress { operation });
        }
        let Files {
            working_tree,
            ignored,
        } = contents::files(&Checkout {
            of: submodule,
            main: main.as_deref(),
            noted,
            lasting: self.shared(git_dir).as_deref(),
        })?;
        for answer in [working_tree, ignored] {
            match answer {
                Answer::Loses(lost) => found.extend(lost.into_iter().map(|lost| lost.what)),
                Answer::CannotTell(doubt) => return Err(doubt),
                Answer::Clear | Answer::Needed(_) => (),
            }
        }
        self.lost(path, found);
        self.looked_at.insert(git_dir.clone());
        Ok(())
    }

    /// What a submodule's repository has that no remote does. All of it goes, its
    /// local branches and tags too. Unlike the worktree's own, commits that nothing
    /// leads to any more are only in there as well, so without a record of them nothing
    /// says whether there are any.
    fn history(&self, git: &ReadingGit, git_dir: &Path) -> Result<Vec<Loss>, Cause> {
        let count = |arguments: &[&str]| -> Result<usize, Cause> {
            Ok(git.long_text(arguments)?.lines().count())
        };
        let mut losses = Vec::new();
        if !refs_in_files(git)? {
            return Err(Cause::UnsupportedRefStorage);
        }
        let head = checked_out(git)?;
        if head.is_some() && !git_dir.join("logs/HEAD").is_file() {
            return Err(Cause::NoReflog);
        }
        let mut question = vec!["rev-list"];
        question.extend(OTHER_REFS);
        question.extend(head.as_deref());
        question.extend(["--not", "--remotes"]);
        let commits = count(&question)?;
        if commits > 0 {
            losses.push(Loss::UnpushedCommits {
                commits,
                held_by_local_branch: false,
            });
        }
        let tags = self.own_tags(git, git_dir)?;
        if !tags.is_empty() {
            let mut question = vec!["rev-list"];
            question.extend(tags.iter().map(String::as_str));
            question.push("--not");
            question.extend(OTHER_REFS);
            question.extend(head.as_deref());
            let commits = count(&question)?;
            if commits > 0 {
                losses.push(Loss::TaggedCommits { commits });
            }
        }
        if let Answer::Loses(lost) = Commits::of(self.reader, git, git_dir)?.left_behind(git_dir)? {
            losses.extend(lost.into_iter().map(|lost| lost.what));
        }
        if git
            .question(&["rev-parse", "--verify", "--quiet", "refs/stash"])?
            .is_some()
        {
            losses.push(Loss::SubmoduleStash);
        }
        Ok(losses)
    }

    /// Where the main checkout has the same submodule's repository.
    fn shared(&self, git_dir: &Path) -> Option<PathBuf> {
        let module = git_dir.strip_prefix(self.outer.git_dir).ok()?;
        let shared = self.outer.common.join(module);
        shared.join("HEAD").is_file().then_some(shared)
    }

    /// What this repository tags and the main checkout's submodule does not. A tag
    /// both have came from the remote, or outlives the worktree there.
    fn own_tags(&self, git: &ReadingGit, git_dir: &Path) -> Result<Vec<String>, Cause> {
        let tags = |git: &ReadingGit| -> Result<BTreeSet<String>, Cause> {
            let listed = git.long_text(&["for-each-ref", "--format=%(objectname)", "refs/tags"])?;
            Ok(listed.lines().map(str::to_owned).collect())
        };
        let mut own = tags(git)?;
        if own.is_empty() {
            return Ok(Vec::new());
        }
        if let Some(shared) = self.shared(git_dir) {
            let shared = tags(&self.reader.open_git_dir(&shared)?)?;
            own.retain(|tag| !shared.contains(tag));
        }
        Ok(own.into_iter().collect())
    }
}

/// How many entries a folder has; none if it is not there. Finder writes a file into
/// every folder somebody looks at.
fn entries(folder: &Path) -> io::Result<usize> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    let mut count = 0;
    for entry in entries {
        count += usize::from(entry?.file_name() != ".DS_Store");
    }
    Ok(count)
}

#[cfg(test)]
#[path = "submodules_tests.rs"]
mod tests;
