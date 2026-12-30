//! Claude Code's sessions, through `claude agents --json`, which lists those that
//! are running or waiting in the background.
//!
//! It has no notion of a session being done, so the last use of an ended one counts
//! as activity in the worktree. That is the time of the newest file in the folder
//! where Claude Code keeps the sessions started there, named after the path; the
//! files themselves, which are conversations, are never opened.
use super::{
    CLAUDE_CONFIG_DIR, Checkouts, DataFolders, SessionSource, Sessions, any_left, ask, within_reach,
};
use crate::worktrees::{
    judgment::{Cause, Tool},
    place::Place,
};
use elsecall_contract::scheduling_model::timestamp::Timestamp;
use elsecall_host::cancellation::Cancellation;
use serde::Deserialize;
use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};

const TIMEOUT: Duration = Duration::from_secs(30);
/// Claude Code shortens the names of longer paths, ending them in a hash.
const LONGEST_NAME: usize = 200;

pub struct ClaudeCode {
    home: PathBuf,
    /// Where the command can be; the first that is there answers.
    programs: Vec<PathBuf>,
    data: DataFolders,
}
impl ClaudeCode {
    /// `program` is the one the shell finds. Without it only the place its installer
    /// uses in the home folder is looked at, so that nothing outside is run unasked.
    pub fn new(home: &Path, program: Option<&Path>, data: Option<&Path>) -> Self {
        Self {
            home: home.into(),
            programs: program
                .map(Path::to_owned)
                .into_iter()
                .chain([home.join(".local/bin/claude")])
                .collect(),
            data: DataFolders::new(home.join(".claude"), data),
        }
    }
}

#[derive(Deserialize)]
struct Agent {
    cwd: PathBuf,
}

impl SessionSource for ClaudeCode {
    fn tool(&self) -> Tool {
        Tool::ClaudeCode
    }

    fn read(
        &self,
        repositories: &[Checkouts],
        cancellation: &Cancellation,
    ) -> Result<Option<Box<dyn Sessions>>, Cause> {
        let other = self.data.other()?;
        let usual = self.data.usual.as_path();
        let was_used = any_left(usual, &["projects"])?;
        let Some(program) = self.programs.iter().find(|program| program.is_file()) else {
            // What it leaves, without the program, is an installation that cannot answer.
            return if other.is_some() || was_used || repositories.iter().any(has_its_worktrees) {
                Err(Cause::NoAnswer)
            } else {
                Ok(None)
            };
        };
        let mut agents = Agents::default();
        for data in std::iter::once(usual).chain(other) {
            let mut environment = vec![("DISABLE_AUTOUPDATER".into(), "1".into())];
            if data != usual {
                environment.push((CLAUDE_CONFIG_DIR.into(), data.into()));
            }
            let answer = ask(
                program,
                &["agents", "--json"],
                &self.home,
                &environment,
                TIMEOUT,
                cancellation,
            )?;
            if !answer.status.success() {
                return Err(Cause::NoAnswer);
            }
            let open: Vec<Agent> =
                serde_json::from_slice(&answer.stdout).map_err(|_| Cause::NoAnswer)?;
            agents
                .open
                .extend(open.iter().map(|agent| Place::of(&agent.cwd)));
            agents.used.extend(used(&data.join("projects"))?);
        }
        Ok(Some(Box::new(agents)))
    }
}

/// Whether the repository has the folder in a checkout where Claude Code makes
/// worktrees, or one of those.
fn has_its_worktrees(repository: &Checkouts) -> bool {
    const FOLDER: &str = ".claude/worktrees";
    let mut worktrees = repository.worktrees.iter();
    worktrees.any(|worktree| worktree.path().ancestors().any(|at| at.ends_with(FOLDER)))
        || repository
            .main
            .iter()
            .chain(&repository.worktrees)
            .any(|checkout| checkout.path().join(FOLDER).symlink_metadata().is_ok())
}

/// Every folder of past sessions, with the time of the newest file in it.
fn used(projects: &Path) -> Result<Vec<(String, Timestamp)>, Cause> {
    if !within_reach(projects)? {
        return Ok(Vec::new());
    }
    let entries = std::fs::read_dir(projects).map_err(|_| Cause::Unreadable)?;
    let mut used = Vec::new();
    for entry in entries {
        let read = || -> io::Result<Option<(String, Timestamp)>> {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                return Ok(None);
            }
            let mut newest = None;
            for session in std::fs::read_dir(entry.path())? {
                newest = newest.max(Some(Timestamp::from(session?.metadata()?.modified()?)));
            }
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            Ok(newest.map(|newest| (name, newest)))
        };
        used.extend(read().map_err(|_| Cause::Unreadable)?);
    }
    Ok(used)
}

/// The name Claude Code gives a folder's sessions: the path with everything but
/// letters and digits replaced. In lower case here, since one folder can be named in
/// either. Different paths can share a name, which only ever makes a worktree look
/// more recently used.
fn name_of(folder: &Path) -> String {
    folder
        .to_string_lossy()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect()
}

#[derive(Default)]
struct Agents {
    open: Vec<Place>,
    used: Vec<(String, Timestamp)>,
}
impl Sessions for Agents {
    fn open_in(&self, worktree: &Place) -> Result<usize, Cause> {
        let open = self.open.iter().filter(|folder| worktree.holds(folder));
        Ok(open.count())
    }
    fn last_active(&self, worktree: &Place) -> Option<Timestamp> {
        let mut name = name_of(worktree.path());
        let shortened = name.len() > LONGEST_NAME;
        name.truncate(LONGEST_NAME);
        let used = self.used.iter().filter(|(used, _)| {
            used.strip_prefix(&name)
                // The worktree itself, or a folder inside it.
                .is_some_and(|rest| shortened || rest.is_empty() || rest.starts_with('-'))
        });
        used.map(|(_, at)| *at).max()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    fn program(home: &Path, script: &str) -> PathBuf {
        let program = home.join("claude");
        fs::write(&program, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        program
    }
    fn read(claude: &ClaudeCode) -> Result<Box<dyn Sessions>, Cause> {
        let sessions = claude.read(&[], &Cancellation::default())?;
        Ok(sessions.expect("installed"))
    }
    fn at(path: &str) -> Place {
        Place::known(path.into())
    }

    #[test]
    fn running_sessions_are_open_and_past_ones_say_when_in_either_data_folder() {
        let dir = tempfile::tempdir().unwrap();
        let program = program(
            dir.path(),
            r#"[ "$*" = "agents --json" ] || exit 1
if [ -n "$CLAUDE_CONFIG_DIR" ]; then echo '[{"cwd":"/w/other"}]'
else echo '[{"cwd":"/w/fix.one/src","kind":"background"}]'; fi"#,
        );
        let other = dir.path().join("work-claude");
        for past in [
            dir.path().join(".claude/projects/-w-Fix-two-app"),
            other.join("projects/-w-fix-four"),
        ] {
            fs::create_dir_all(&past).unwrap();
            fs::write(past.join("session.jsonl"), "private").unwrap();
        }
        let claude = ClaudeCode::new(dir.path(), Some(&program), Some(&other));
        let sessions = read(&claude).unwrap();
        assert_eq!(sessions.open_in(&at("/w/fix.one")), Ok(1));
        assert_eq!(sessions.open_in(&at("/w/other")), Ok(1));
        assert_eq!(sessions.open_in(&at("/w/fix.two")), Ok(0));
        let last = |path: &str| sessions.last_active(&at(path));
        assert!(last("/w/fix.two").is_some(), "a session in a folder inside");
        assert!(last("/w/fix.four").is_some());
        assert_eq!(last("/w/fix.tw"), None);
        assert_eq!(last("/w/fix.one"), None);
    }

    #[test]
    fn a_long_path_is_found_by_the_part_that_is_kept() {
        let long = format!("/w/{}", "a".repeat(300));
        let kept: String = name_of(Path::new(&long)).chars().take(200).collect();
        let last = Timestamp::from_millis(5);
        let agents = Agents {
            open: Vec::new(),
            used: vec![(format!("{kept}-x1y2"), last)],
        };
        assert_eq!(agents.last_active(&at(&long)), Some(last));
    }

    #[test]
    fn a_program_that_fails_or_is_missing_is_no_answer_unless_never_used() {
        let dir = tempfile::tempdir().unwrap();
        for script in ["exit 1", "echo 'not json'", "echo '[{}]'"] {
            let program = program(dir.path(), script);
            let claude = ClaudeCode::new(dir.path(), Some(&program), None);
            assert_eq!(read(&claude).err(), Some(Cause::NoAnswer), "{script}");
        }
        let missing = ClaudeCode::new(dir.path(), None, None);
        let nothing = missing.read(&[], &Cancellation::default());
        assert!(nothing.unwrap().is_none());
        fs::create_dir_all(dir.path().join(".claude/projects")).unwrap();
        assert_eq!(read(&missing).err(), Some(Cause::NoAnswer));
        // On a volume that is not mounted, all of it or only its sessions.
        for away in [".claude", ".claude/projects"] {
            let dir = tempfile::tempdir().unwrap();
            let link = dir.path().join(away);
            fs::create_dir_all(link.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink("/not/there", link).unwrap();
            let program = program(dir.path(), "echo '[]'");
            for program in [None, Some(program.as_path())] {
                let claude = ClaudeCode::new(dir.path(), program, None);
                assert_eq!(read(&claude).err(), Some(Cause::Unreadable), "{away}");
            }
        }
    }

    #[test]
    fn without_its_program_its_worktrees_and_a_named_folder_show_that_it_is_used() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("acme");
        let outcome = |claude: ClaudeCode, worktree: &str| {
            let repository = Checkouts {
                main: Some(Place::known(main.clone())),
                worktrees: vec![at(worktree)],
            };
            let sessions = claude.read(&[repository], &Cancellation::default());
            sessions.map(|sessions| sessions.is_some())
        };
        let claude = |named: Option<&Path>| ClaudeCode::new(dir.path(), None, named);
        assert_eq!(outcome(claude(None), "/w/one"), Ok(false));
        let its_own = "/w/acme/.claude/worktrees/one";
        assert_eq!(outcome(claude(None), its_own), Err(Cause::NoAnswer));
        fs::create_dir_all(main.join(".claude/worktrees")).unwrap();
        assert_eq!(outcome(claude(None), "/w/one"), Err(Cause::NoAnswer));

        // One the shell names has to be there, also for a program that would answer.
        let named = dir.path().join("work-claude");
        let program = program(dir.path(), "echo '[]'");
        let found = || ClaudeCode::new(dir.path(), Some(&program), Some(&named));
        assert_eq!(outcome(found(), "/w/one"), Err(Cause::Unreadable));
        fs::create_dir(&named).unwrap();
        assert_eq!(outcome(found(), "/w/one"), Ok(true));
    }
}
