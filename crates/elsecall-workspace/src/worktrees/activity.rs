//! When a worktree was last worked in, from what it records itself.
//!
//! The index's own times say nothing: any `git status` can rewrite it. Nor does
//! the top folder's, which misses edits further down. So every file counts.
use super::judgment::{Activity, Cause, Doubt};
use crate::tree_walk::{DIRECTORY, Entry, Next, Walked, walk};
use elsecall_contract::scheduling_model::timestamp::Timestamp;
use elsecall_host::cancellation::Cancellation;
use rustix::fs::{FileType, Mode, Stat, fstat, open};
use std::{
    io::{self, Read, Seek, SeekFrom},
    ops::ControlFlow,
    path::Path,
};

pub(crate) type Latest = Option<(Timestamp, Activity)>;

pub(crate) fn later(one: Latest, other: Latest) -> Latest {
    match (one, other) {
        (Some(a), Some(b)) => Some(if b.0 > a.0 { b } else { a }),
        (one, other) => one.or(other),
    }
}

/// When HEAD last moved: the time in the last line of the worktree's reflog. The
/// file's own time will not do, since expiring old entries rewrites it.
pub(crate) fn head_moved(git_dir: &Path) -> Result<Latest, Cause> {
    let read = || -> io::Result<Option<Vec<u8>>> {
        let mut file = match std::fs::File::open(git_dir.join("logs/HEAD")) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let length = file.metadata()?.len();
        file.seek(SeekFrom::Start(length.saturating_sub(64 * 1024)))?;
        let mut tail = Vec::new();
        file.read_to_end(&mut tail)?;
        Ok(Some(tail))
    };
    let at = match read().map_err(|_| Cause::Unreadable)? {
        Some(tail) if !tail.trim_ascii().is_empty() => {
            Some(last_entry(&tail).ok_or(Cause::Unreadable)?)
        }
        // Reflogs can be turned off. A commit then leaves HEAD alone but rewrites one
        // of the others; the index can also change for less, which only makes this
        // later than it was.
        _ => {
            let mut newest = None;
            for file in ["HEAD", "index", "COMMIT_EDITMSG", "ORIG_HEAD"] {
                match std::fs::metadata(git_dir.join(file)).and_then(|meta| meta.modified()) {
                    Ok(at) => newest = newest.max(Some(Timestamp::from(at))),
                    Err(e) if e.kind() == io::ErrorKind::NotFound && file != "HEAD" => (),
                    Err(_) => return Err(Cause::Unreadable),
                }
            }
            newest
        }
    };
    Ok(at.map(|at| (at, Activity::GitHead)))
}

/// `<old> <new> <name> <<email>> <seconds> <zone>\t<message>`
fn last_entry(log: &[u8]) -> Option<Timestamp> {
    let line = log.trim_ascii_end().rsplit(|b| *b == b'\n').next()?;
    let who = line.split(|b| *b == b'\t').next()?;
    let seconds = who.rsplit(|b| *b == b' ').nth(1)?;
    let seconds: u64 = std::str::from_utf8(seconds).ok()?.parse().ok()?;
    Some(Timestamp::from_millis(seconds.checked_mul(1000)?))
}

pub(crate) struct Files {
    pub(crate) latest: Latest,
    /// Blocks allocated to everything below, or `None` if the walk ended early.
    pub(crate) allocated_bytes: Option<u64>,
}

/// The latest change to any file or folder below `root`. Ends at the first one
/// after `recent`, which already settles the question. `note` gets every entry before
/// that, with the volume `root` is on.
pub(crate) fn files(
    root: &Path,
    recent: Timestamp,
    work: &Cancellation,
    note: &mut dyn FnMut(&Entry<'_>, &Stat, u64),
) -> Result<Files, Doubt> {
    let fd = open(root, DIRECTORY, Mode::empty()).map_err(|_| Cause::Unreadable)?;
    let own = fstat(&fd).map_err(|_| Cause::Unreadable)?;
    let mut latest = changed(&own);
    let mut bytes = blocks(&own);
    let device = own.st_dev as u64;
    let mut late = false;
    let walked = if latest > recent {
        Walked::Stopped
    } else {
        walk(fd, device, &mut |entry| {
            if work.is_over() {
                late = true;
                return ControlFlow::Break(());
            }
            let stat = match entry.stat() {
                Ok(stat) => stat,
                Err(rustix::io::Errno::NOENT) => return ControlFlow::Continue(Next::Skip),
                Err(_) => return ControlFlow::Continue(Next::Unread),
            };
            bytes = bytes.saturating_add(blocks(&stat));
            // Finder writes these when somebody only looks at a folder.
            if entry.kind() != FileType::RegularFile || entry.name() != ".DS_Store" {
                latest = latest.max(changed(&stat));
            }
            if latest > recent {
                return ControlFlow::Break(());
            }
            note(entry, &stat, device);
            ControlFlow::Continue(Next::Descend)
        })
    };
    match walked {
        _ if late => Err(Cause::TimedOut.into()),
        Walked::Partly(at) => Err(Doubt::about(Cause::Unreadable, &root.join(at))),
        walked => Ok(Files {
            latest: Some((latest, Activity::FileChange)),
            allocated_bytes: (walked == Walked::Whole).then_some(bytes),
        }),
    }
}

fn blocks(stat: &Stat) -> u64 {
    (stat.st_blocks as u64).saturating_mul(512)
}

/// When the content was written or the file appeared here, whichever is later: a
/// copy can keep the time of its original. Attribute changes do not count, since
/// making a hard link elsewhere is one.
fn changed(stat: &Stat) -> Timestamp {
    let at = |seconds: i64, nanos: i64| {
        Timestamp::from_millis(seconds.max(0) as u64 * 1000 + nanos.max(0) as u64 / 1_000_000)
    };
    at(stat.st_mtime, stat.st_mtime_nsec).max(at(stat.st_birthtime, stat.st_birthtime_nsec))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        os::unix::fs::PermissionsExt,
        time::{Duration, SystemTime},
    };

    const DAY: Duration = Duration::from_secs(24 * 60 * 60);

    #[test]
    fn reads_when_head_last_moved() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("logs")).unwrap();
        let (zero, one) = ("0".repeat(40), "a".repeat(40));
        std::fs::write(
            dir.path().join("logs/HEAD"),
            format!(
                "{zero} {one} Me Too <me@example.com> 1700000000 +0100\tcheckout: x\n\
                 {one} {one} Me Too <me@example.com> 1700000100 -0500\tcommit: 1 2 3\n"
            ),
        )
        .unwrap();
        assert_eq!(
            head_moved(dir.path()).unwrap(),
            Some((Timestamp::from_millis(1_700_000_100_000), Activity::GitHead))
        );
        std::fs::write(dir.path().join("logs/HEAD"), "damaged").unwrap();
        assert_eq!(head_moved(dir.path()).unwrap_err(), Cause::Unreadable);
        // Without a log, whatever a commit rewrites says when.
        std::fs::remove_file(dir.path().join("logs/HEAD")).unwrap();
        assert_eq!(head_moved(dir.path()).unwrap_err(), Cause::Unreadable);
        std::fs::write(dir.path().join("HEAD"), "ref: refs/heads/x").unwrap();
        let index = std::fs::File::create(dir.path().join("index")).unwrap();
        let later = SystemTime::now() + DAY;
        index.set_modified(later).unwrap();
        let moved = head_moved(dir.path()).unwrap().unwrap();
        assert_eq!(moved.0, Timestamp::from(later));
    }

    /// Everything a test writes has just appeared, so it is recent by itself; the
    /// walk is asked as if a day had passed.
    fn look(root: &Path, recent: Timestamp) -> Files {
        files(root, recent, &Cancellation::default(), &mut |_, _, _| ()).unwrap()
    }

    #[test]
    fn a_change_deep_down_counts_and_ends_the_walk() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("a/b/c")).unwrap();
        std::fs::write(dir.path().join("a/b/c/deep"), vec![1; 100_000]).unwrap();
        let tomorrow = Timestamp::now().after(DAY);
        let quiet = look(dir.path(), tomorrow);
        assert!(quiet.latest.unwrap().0 < tomorrow);
        assert!(quiet.allocated_bytes.unwrap() >= 100_000);

        let later = SystemTime::now() + 2 * DAY;
        std::fs::File::options()
            .write(true)
            .open(dir.path().join("a/b/c/deep"))
            .unwrap()
            .set_modified(later)
            .unwrap();
        let edited = look(dir.path(), tomorrow);
        assert_eq!(edited.latest.unwrap().0, Timestamp::from(later));
        assert_eq!(edited.allocated_bytes, None, "no size from half a walk");
    }

    #[test]
    fn a_walk_that_cannot_finish_is_no_answer() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("file"), "x").unwrap();
        let tomorrow = Timestamp::now().after(DAY);
        let files = |root: &Path, work: &_| files(root, tomorrow, work, &mut |_, _, _| ());
        let late = files(dir.path(), &Cancellation::within(Duration::ZERO));
        assert_eq!(late.err(), Some(Cause::TimedOut.into()));
        let work = Cancellation::default();
        let gone = files(&dir.path().join("gone"), &work);
        assert_eq!(gone.err(), Some(Cause::Unreadable.into()));
        let closed = dir.path().join("closed");
        std::fs::create_dir(&closed).unwrap();
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
        let partly = files(dir.path(), &work);
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            partly.err(),
            Some(Doubt::about(Cause::Unreadable, &closed)),
            "names the folder"
        );
    }
}
