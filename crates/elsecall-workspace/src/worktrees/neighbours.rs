//! What elsewhere on this Mac depends on a worktree: repositories that borrow its
//! objects, links that lead into it, and launch agents that name it.
use super::{
    discovery::{folders, searched},
    judgment::{Cause, Doubt},
    modules::module_dirs,
    place::{Place, mentioned, normalized, spelled},
    together::each,
};
use crate::tree_walk::{DIRECTORY, Next, Walked, walk};
use elsecall_host::cancellation::Cancellation;
use rustix::fs::{FileType, Mode, fstat, open};
use std::{
    ffi::OsStr,
    io,
    ops::ControlFlow,
    os::unix::ffi::OsStrExt,
    path::{Component, Path, PathBuf},
};

/// What was found, and the first thing that kept the search from being complete.
/// What was found counts even so.
#[derive(Debug)]
pub(crate) struct Search<T> {
    pub(crate) found: T,
    pub(crate) gap: Option<Doubt>,
}
impl<T> Search<T> {
    fn missed(&mut self, gap: Doubt) {
        self.gap.get_or_insert(gap);
    }
}

/// A repository and a folder it reads objects from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Borrowing {
    pub(crate) by: Place,
    pub(crate) from: Place,
}

/// The object folders the repositories of `commons`, and their submodules', borrow
/// from.
pub(crate) fn borrowings<'a>(commons: impl Iterator<Item = &'a Path>) -> Search<Vec<Borrowing>> {
    let mut search = Search {
        found: Vec::new(),
        gap: None,
    };
    for common in commons {
        let mut repositories = vec![common.to_owned()];
        let entries = common.join("worktrees");
        let own = folders(&entries).unwrap_or_else(|_| {
            search.missed(Doubt::about(Cause::Unreadable, &entries));
            Vec::new()
        });
        for git_dir in std::iter::once(common.to_owned()).chain(own) {
            match module_dirs(&git_dir) {
                Ok(modules) => repositories.extend(modules),
                Err(doubt) => search.missed(doubt),
            }
        }
        for by in repositories {
            let objects = by.join("objects");
            let list = objects.join("info/alternates");
            let text = match std::fs::read(&list) {
                Ok(text) => text,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(_) => {
                    search.missed(Doubt::about(Cause::Unreadable, &list));
                    continue;
                }
            };
            for line in text.split(|b| *b == b'\n') {
                if !line.is_empty() && !line.starts_with(b"#") {
                    search.found.push(Borrowing {
                        by: Place::of(&by),
                        from: Place::of(&objects.join(OsStr::from_bytes(line))),
                    });
                }
            }
        }
    }
    search
}

/// Folders in the home folder where links to a project's tools and agents' skills
/// are kept.
const HOME_LINKS: [&str; 7] = [
    ".local/bin",
    "bin",
    ".config",
    ".agents",
    ".claude/skills",
    ".codex/skills",
    LAUNCH_AGENTS,
];
const LAUNCH_AGENTS: &str = "Library/LaunchAgents";
/// A launch agent larger than this is not one.
const LARGEST_AGENT: u64 = 1 << 20;

/// The first thing found that leads into each of `worktrees`: from `checkouts`, the
/// checkouts on this Mac; from everywhere else in the folders those are looked for
/// in; and from the home folder and the usual places for links there. Only names are
/// read, not files.
pub(crate) fn links_into(
    worktrees: &[Place],
    checkouts: &[Place],
    home: &Path,
    at_once: usize,
    work: &Cancellation,
) -> Search<Vec<Option<PathBuf>>> {
    let mut search = Search {
        found: vec![None; worktrees.len()],
        gap: None,
    };
    if worktrees.is_empty() {
        return search;
    }
    let mut places: Vec<Place> = checkouts.to_vec();
    let usual = HOME_LINKS.iter().map(|relative| home.join(relative));
    for folder in searched(home).into_iter().chain(usual) {
        // It can be a link itself, and what it leads to has links too.
        leads(&folder, worktrees, &mut search.found);
        places.push(Place::of(&folder));
    }
    places.sort();
    places.dedup();
    let walks = each(at_once, &places, |folder| {
        // A folder inside another is searched once, by itself.
        let apart: Vec<_> = places
            .iter()
            .filter(|other| *other != folder && folder.holds(other))
            .collect();
        links_from(folder, &apart, worktrees, work)
    });
    for walk in walks {
        for (found, link) in search.found.iter_mut().zip(walk.found) {
            *found = found.take().or(link);
        }
        if let Some(gap) = walk.gap {
            search.missed(gap);
        }
    }
    if let Err(doubt) = home_links(home, worktrees, &mut search.found)
        .and_then(|()| launch_agents(&home.join(LAUNCH_AGENTS), worktrees, &mut search.found))
    {
        search.missed(doubt);
    }
    search
}

/// Notes `link` for every worktree it leads into from outside.
fn leads(link: &Path, worktrees: &[Place], found: &mut [Option<PathBuf>]) {
    let (Some(folder), Some(name)) = (link.parent(), link.file_name()) else {
        return;
    };
    let target = Place::of(link);
    let own = Place::known(Place::of(folder).path().join(name));
    for (worktree, found) in worktrees.iter().zip(found) {
        if found.is_none() && worktree.holds(&target) && !worktree.holds(&own) {
            *found = Some(link.to_owned());
        }
    }
}

/// Whether a link in `folder`, a real place, stays in it by name alone. Whatever it
/// then passes through is in the folder too, and looked at by itself.
fn stays_in(folder: &Path, link: &Path, target: &Path) -> bool {
    let mut parts = target
        .components()
        .skip_while(|p| *p == Component::ParentDir);
    parts.all(|part| part != Component::ParentDir)
        && normalized(&link.parent().expect("in a folder").join(target)).starts_with(folder)
}

fn links_from(
    folder: &Place,
    apart: &[&Place],
    worktrees: &[Place],
    work: &Cancellation,
) -> Search<Vec<Option<PathBuf>>> {
    let mut search = Search {
        found: vec![None; worktrees.len()],
        gap: None,
    };
    let root = folder.path();
    let opened = open(root, DIRECTORY, Mode::empty())
        .and_then(|fd| fstat(&fd).map(|stat| (fd, stat.st_dev as u64)));
    let (fd, device) = match opened {
        Ok(opened) => opened,
        Err(rustix::io::Errno::NOENT | rustix::io::Errno::NOTDIR) => return search,
        Err(_) => {
            search.missed(Doubt::about(Cause::Unreadable, root));
            return search;
        }
    };
    let found = &mut search.found;
    let walked = walk(fd, device, &mut |entry| {
        if work.is_over() {
            return ControlFlow::Break(());
        }
        if entry.kind() != FileType::Symlink {
            let elsewhere = entry.kind() == FileType::Directory
                && !apart.is_empty()
                && apart.contains(&&Place::known(root.join(entry.path())));
            return ControlFlow::Continue(if elsewhere { Next::Skip } else { Next::Descend });
        }
        let link = root.join(entry.path());
        let target = match std::fs::read_link(&link) {
            Ok(target) => target,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return ControlFlow::Continue(Next::Skip);
            }
            Err(_) => return ControlFlow::Continue(Next::Unread),
        };
        if !apart.is_empty() || !stays_in(root, &link, &target) {
            leads(&link, worktrees, found);
        }
        ControlFlow::Continue(Next::Skip)
    });
    match walked {
        Walked::Whole => (),
        Walked::Partly(at) => {
            search.missed(Doubt::about(Cause::Unreadable, &root.join(at)));
        }
        Walked::Stopped => search.missed(Doubt::about(Cause::TimedOut, root)),
    }
    search
}

/// Links directly in the home folder, which is not searched as a whole.
fn home_links(
    home: &Path,
    worktrees: &[Place],
    found: &mut [Option<PathBuf>],
) -> Result<(), Doubt> {
    let unread = |_| Doubt::about(Cause::Unreadable, home);
    for entry in std::fs::read_dir(home).map_err(unread)? {
        let entry = entry.map_err(unread)?;
        if entry.file_type().map_err(unread)?.is_symlink() {
            leads(&entry.path(), worktrees, found);
        }
    }
    Ok(())
}

fn launch_agents(
    folder: &Path,
    worktrees: &[Place],
    found: &mut [Option<PathBuf>],
) -> Result<(), Doubt> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(Doubt::about(Cause::Unreadable, folder)),
    };
    for entry in entries {
        let path = entry
            .map_err(|_| Doubt::about(Cause::Unreadable, folder))?
            .path();
        // Follows links: the agent runs whatever its file says.
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if !meta.is_file() || meta.len() > LARGEST_AGENT {
            continue;
        }
        let text = std::fs::read(&path).map_err(|_| Doubt::about(Cause::Unreadable, &path))?;
        let mentioned = mentioned(&text);
        for (worktree, found) in worktrees.iter().zip(found.iter_mut()) {
            if found.is_none()
                && (mentioned.iter().any(|place| worktree.holds(place))
                    || spelled(&text, worktree.path()))
            {
                *found = Some(path.clone());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
        time::Duration,
    };

    struct Mac {
        _dir: tempfile::TempDir,
        root: PathBuf,
        worktrees: Vec<Place>,
        checkouts: Vec<Place>,
    }
    /// Worktrees outside the home folder, and a checkout in it.
    fn mac(names: &[&str]) -> Mac {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for name in names {
            fs::create_dir_all(root.join(name).join("node_modules")).unwrap();
        }
        fs::create_dir_all(root.join("home/Developer/acme/deep")).unwrap();
        let worktrees: Vec<_> = names.iter().map(|n| Place::of(&root.join(n))).collect();
        let mut checkouts = worktrees.clone();
        checkouts.push(Place::of(&root.join("home/Developer/acme")));
        Mac {
            _dir: dir,
            root,
            worktrees,
            checkouts,
        }
    }
    impl Mac {
        fn links(&self, work: &Cancellation) -> Search<Vec<Option<PathBuf>>> {
            let home = self.root.join("home");
            links_into(&self.worktrees, &self.checkouts, &home, 2, work)
        }
        fn link(&self, target: impl AsRef<Path>, at: &str) -> PathBuf {
            let at = self.root.join(at);
            fs::create_dir_all(at.parent().unwrap()).unwrap();
            symlink(target, &at).unwrap();
            at
        }
    }

    #[test]
    fn finds_links_from_every_searched_place_through_any_number_of_them() {
        let names = [
            "linked",
            "relative",
            "agent",
            "current",
            "home-link",
            "chained",
            "bin",
            "alone",
        ];
        let mac = mac(&names);
        let at = |name: &str| mac.root.join(name);
        // A link inside a worktree to itself is its own business.
        mac.link("node_modules", "alone/modules");
        let mut expected = vec![
            mac.link(
                at("linked/node_modules"),
                "home/Developer/acme/node_modules",
            ),
            mac.link("../../../../relative", "home/Developer/acme/deep/up"),
        ];
        let agent = at("home").join(LAUNCH_AGENTS).join("job.plist");
        fs::create_dir_all(agent.parent().unwrap()).unwrap();
        fs::write(
            &agent,
            format!("<string>{}/run.sh</string>", at("agent").display()),
        )
        .unwrap();
        expected.push(agent);
        expected.push(mac.link(at("current"), "home/Developer/current"));
        expected.push(mac.link(at("home-link/a"), "home/.tool"));
        // Leads to a link, which nothing else here searches for, into the worktree.
        mac.link(at("chained"), "elsewhere/hop");
        expected.push(mac.link(at("elsewhere/hop/x"), "home/.config/tool/chain"));
        // The usual folder for links is one itself.
        fs::create_dir_all(at("home/.local")).unwrap();
        expected.push(mac.link(at("bin"), "home/.local/bin"));
        let search = mac.links(&Cancellation::default());
        for (i, name) in names.iter().enumerate() {
            assert_eq!(search.found[i].as_ref(), expected.get(i), "{name}");
        }
        assert_eq!(search.gap, None);
    }

    #[test]
    fn a_folder_it_cannot_read_is_named_and_hides_nothing_that_was_found() {
        let mac = mac(&["linked", "alone"]);
        let link = mac.link(mac.root.join("linked"), "home/Developer/acme/deep/link");
        let closed = mac.root.join("home/Developer/acme/closed");
        fs::create_dir(&closed).unwrap();
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
        let search = mac.links(&Cancellation::default());
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(search.found, [Some(link), None]);
        assert_eq!(search.gap, Some(Doubt::about(Cause::Unreadable, &closed)));
        let late = mac.links(&Cancellation::within(Duration::ZERO));
        assert_eq!(late.gap.unwrap().cause, Cause::TimedOut);
    }
}
