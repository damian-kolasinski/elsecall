//! Codex's sessions, from its index of threads and its writer locks.
//!
//! Codex has no command that lists sessions, so this reads its index, a SQLite file
//! named `state_<version>.sqlite`, of which an update can leave more than one: only each thread's ID, folder, times and whether
//! it is pinned or archived, never titles or messages. While a Codex process has a
//! thread loaded it holds a lock on `thread-writer-locks/<thread>.lock`.
//!
//! Hardly any thread is ever archived, so a thread that merely could be resumed is
//! not open. Open is one that is loaded or pinned; the last use of the others counts
//! as activity in the worktree. Sessions Codex keeps no record of, which it cannot
//! resume either, cannot be seen here.
use super::{Checkouts, DataFolders, SessionSource, Sessions, any_left, within_reach};
use crate::worktrees::{
    judgment::{Cause, Tool},
    place::Place,
};
use elsecall_contract::scheduling_model::timestamp::Timestamp;
use elsecall_host::cancellation::Cancellation;
use rusqlite::{Connection, OpenFlags};
use std::{
    collections::BTreeSet,
    io,
    os::fd::AsRawFd,
    path::{Path, PathBuf},
    time::Duration,
};

pub struct Codex {
    data: DataFolders,
}
impl Codex {
    pub fn new(home: &Path, data: Option<&Path>) -> Self {
        Self {
            data: DataFolders::new(home.join(".codex"), data),
        }
    }
}

struct Thread {
    directory: Place,
    open: bool,
    updated_at: Timestamp,
}

impl SessionSource for Codex {
    fn tool(&self) -> Tool {
        Tool::Codex
    }

    fn read(&self, _: &[Checkouts], _: &Cancellation) -> Result<Option<Box<dyn Sessions>>, Cause> {
        let other = self.data.other()?;
        let usual = self.data.usual.as_path();
        let usual = within_reach(usual)?.then_some(usual);
        if usual.is_none() && other.is_none() {
            return Ok(None);
        }
        let mut all = Vec::new();
        for data in usual.into_iter().chain(other) {
            let indexes = indexes(data).map_err(|_| Cause::Unreadable)?;
            if indexes.is_empty() {
                // Settings of a Codex that was never used, or sessions this cannot read.
                if any_left(data, &["sessions", "archived_sessions", "worktrees"])? {
                    return Err(Cause::NoAnswer);
                }
                continue;
            }
            let loaded = loaded(&data.join("thread-writer-locks"))?;
            // Nothing says which of several is in use, so a thread counts in each.
            for index in indexes {
                all.extend(threads(&index, &loaded).map_err(|_| Cause::NoAnswer)?);
            }
        }
        Ok(Some(Box::new(Threads(all))))
    }
}

fn indexes(data: &Path) -> io::Result<Vec<PathBuf>> {
    let mut indexes = Vec::new();
    for entry in std::fs::read_dir(data)? {
        let entry = entry?;
        let name = entry.file_name();
        let version = name
            .to_str()
            .and_then(|name| name.strip_prefix("state_")?.strip_suffix(".sqlite"));
        if version.is_some_and(|version| version.parse::<u32>().is_ok()) {
            indexes.push(entry.path());
        }
    }
    Ok(indexes)
}

fn threads(index: &Path, loaded: &BTreeSet<String>) -> rusqlite::Result<Vec<Thread>> {
    let connection = Connection::open_with_flags(
        index,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    connection.busy_timeout(Duration::from_secs(5))?;
    let mut statement =
        connection.prepare("SELECT id, cwd, archived, is_pinned, updated_at FROM threads")?;
    statement
        .query_map([], |row| {
            let (id, archived, pinned): (String, bool, bool) =
                (row.get(0)?, row.get(2)?, row.get(3)?);
            let seconds: i64 = row.get(4)?;
            let updated_at = u64::try_from(seconds)
                .ok()
                .and_then(|seconds| seconds.checked_mul(1000))
                .ok_or(rusqlite::Error::IntegralValueOutOfRange(4, seconds))?;
            Ok(Thread {
                directory: Place::of(Path::new(&row.get::<_, String>(1)?)),
                open: loaded.contains(&id) || (pinned && !archived),
                updated_at: Timestamp::from_millis(updated_at),
            })
        })?
        .collect()
}

/// The threads whose lock a process holds. Asks who would be in the way of a lock
/// without taking it, so Codex is never disturbed.
fn loaded(locks: &Path) -> Result<BTreeSet<String>, Cause> {
    let mut loaded = BTreeSet::new();
    for entry in std::fs::read_dir(locks).map_err(|_| Cause::NoAnswer)? {
        let path = entry.map_err(|_| Cause::Unreadable)?.path();
        let Some(id) = path
            .file_name()
            .and_then(|name| name.to_str()?.strip_suffix(".lock"))
        else {
            continue;
        };
        let file = match std::fs::File::open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return Err(Cause::Unreadable),
        };
        if locked(&file).map_err(|_| Cause::Unreadable)? {
            loaded.insert(id.to_owned());
        }
    }
    Ok(loaded)
}

fn locked(file: &std::fs::File) -> io::Result<bool> {
    let mut query = libc::flock {
        l_start: 0,
        l_len: 0,
        l_pid: 0,
        l_type: libc::F_WRLCK,
        l_whence: libc::SEEK_SET as libc::c_short,
    };
    // SAFETY: F_GETLK only fills the structure it is given.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETLK, &mut query) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(query.l_type != libc::F_UNLCK)
}

struct Threads(Vec<Thread>);
impl Threads {
    fn at<'a>(&'a self, worktree: &'a Place) -> impl Iterator<Item = &'a Thread> {
        self.0
            .iter()
            .filter(move |thread| worktree.holds(&thread.directory))
    }
}
impl Sessions for Threads {
    fn open_in(&self, worktree: &Place) -> Result<usize, Cause> {
        Ok(self.at(worktree).filter(|thread| thread.open).count())
    }
    fn last_active(&self, worktree: &Place) -> Option<Timestamp> {
        self.at(worktree).map(|thread| thread.updated_at).max()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(path: &str) -> Place {
        Place::known(path.into())
    }
    fn read(codex: &Codex) -> Result<Box<dyn Sessions>, Cause> {
        let sessions = codex.read(&[], &Cancellation::default())?;
        Ok(sessions.expect("installed"))
    }

    /// A data folder whose index has these threads.
    fn data(folder: &Path, rows: &str) {
        std::fs::create_dir_all(folder.join("thread-writer-locks")).unwrap();
        Connection::open(folder.join("state_12.sqlite"))
            .unwrap()
            .execute_batch(&format!(
                "CREATE TABLE threads (id TEXT, cwd TEXT, title TEXT, archived INTEGER,
                     is_pinned INTEGER, updated_at INTEGER);
                 INSERT INTO threads VALUES {rows};"
            ))
            .unwrap();
    }

    #[test]
    fn a_loaded_or_pinned_thread_is_open_and_the_others_only_say_when() {
        let dir = tempfile::tempdir().unwrap();
        data(
            &dir.path().join(".codex"),
            "('old', '/w/acme/src', 't', 0, 0, 100), ('held', '/w/held', 't', 0, 0, 50),
             ('pin', '/w/pinned', 't', 0, 1, 50), ('gone', '/w/done', 't', 1, 1, 70)",
        );
        let other = dir.path().join("work-codex");
        data(&other, "('pin', '/w/elsewhere', 't', 0, 1, 50)");
        let locks = dir.path().join(".codex/thread-writer-locks");
        for id in ["old", "held"] {
            std::fs::write(locks.join(format!("{id}.lock")), "").unwrap();
        }
        let held = std::fs::File::open(locks.join("held.lock")).unwrap();
        held.lock().unwrap();
        let sessions = read(&Codex::new(dir.path(), Some(&other))).unwrap();
        for (path, open) in [
            ("/w/acme", 0),
            ("/w/held", 1),
            ("/w/pinned", 1),
            ("/w/done", 0),
            ("/w/elsewhere", 1),
        ] {
            assert_eq!(sessions.open_in(&at(path)), Ok(open), "{path}");
        }
        assert_eq!(
            sessions.last_active(&at("/w/acme")),
            Some(Timestamp::from_millis(100_000))
        );
        // An archived one was used like any other.
        assert!(sessions.last_active(&at("/w/done")).is_some());
        assert_eq!(sessions.last_active(&at("/w/unknown")), None);
    }

    #[test]
    fn every_index_counts_and_one_it_cannot_read_is_no_answer() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join(".codex");
        data(&home, "('pin', '/w/pinned', 't', 0, 1, 50)");
        std::fs::rename(home.join("state_12.sqlite"), home.join("state_9.sqlite")).unwrap();
        // The newer one has other threads.
        data(&home, "('new', '/w/new', 't', 0, 0, 60)");
        let codex = Codex::new(dir.path(), None);
        let sessions = read(&codex).unwrap();
        assert_eq!(sessions.open_in(&at("/w/pinned")), Ok(1));
        assert!(sessions.last_active(&at("/w/new")).is_some());
        std::fs::write(home.join("state_13.sqlite"), "").unwrap();
        assert_eq!(read(&codex).err(), Some(Cause::NoAnswer));
    }

    #[test]
    fn worktrees_or_a_folder_the_shell_names_show_that_codex_is_used() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join(".codex");
        // Settings alone are of a Codex that did nothing yet.
        std::fs::create_dir(&home).unwrap();
        let codex = Codex::new(dir.path(), None);
        assert!(read(&codex).is_ok());
        std::fs::create_dir(home.join("worktrees")).unwrap();
        assert_eq!(read(&codex).err(), Some(Cause::NoAnswer));

        // As on a volume that is not mounted.
        let dir = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink("/not/there", dir.path().join(".codex")).unwrap();
        let codex = Codex::new(dir.path(), None);
        assert_eq!(read(&codex).err(), Some(Cause::Unreadable));

        let dir = tempfile::tempdir().unwrap();
        for named in ["work-codex", ".codex"] {
            let named = dir.path().join(named);
            let codex = Codex::new(dir.path(), Some(&named));
            assert_eq!(read(&codex).err(), Some(Cause::Unreadable), "{named:?}");
        }
    }

    #[test]
    fn an_index_it_cannot_read_is_no_answer_and_no_codex_owns_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let codex = Codex::new(dir.path(), None);
        let nothing = codex.read(&[], &Cancellation::default());
        assert!(nothing.unwrap().is_none());
        let home = dir.path().join(".codex");
        std::fs::create_dir_all(home.join("sessions")).unwrap();
        assert_eq!(read(&codex).err(), Some(Cause::NoAnswer));
        std::fs::create_dir(home.join("thread-writer-locks")).unwrap();
        Connection::open(home.join("state_5.sqlite"))
            .unwrap()
            .execute_batch("CREATE TABLE threads (id TEXT, folder TEXT)")
            .unwrap();
        assert_eq!(read(&codex).err(), Some(Cause::NoAnswer));
        // A time that is none.
        for seconds in ["-1", "9223372036854775807"] {
            let dir = tempfile::tempdir().unwrap();
            let row = format!("('a', '/w/a', 't', 0, 0, {seconds})");
            data(&dir.path().join(".codex"), &row);
            assert_eq!(
                read(&Codex::new(dir.path(), None)).err(),
                Some(Cause::NoAnswer)
            );
        }
    }
}
