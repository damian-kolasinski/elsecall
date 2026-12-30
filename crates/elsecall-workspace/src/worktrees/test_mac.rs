//! A home folder with real repositories in it, for whole reports. Only what is
//! outside git is stood in for: the processes, the run records' member, the clock.
use super::{
    judgment::{Cause, Outcome, Tool},
    keep_list::KeepList,
    place::Place,
    report::{Judged, Report},
    sessions::{Checkouts, Elsewhere, SessionSource, Sessions, Unanswered},
    survey::{Processes, RunHistory, Survey},
};
use crate::housekeeping::clock::Clock;
use elsecall_contract::scheduling_model::{request::WorkspaceRef, timestamp::Timestamp};
use elsecall_host::{cancellation::Cancellation, os_processes::open_paths::ProcessPaths};
use elsecall_scheduling::{
    record::WorkspaceIdentity, records::Records, workspace_activity::WorkspaceActivity,
};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::Duration,
};

pub(crate) const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// A home folder with a project, `acme`, whose remote is a repository beside it.
pub(crate) struct Mac {
    /// Let go of before the folder it is mounted in.
    _volume: Option<Volume>,
    _dir: tempfile::TempDir,
    pub(crate) home: PathBuf,
    pub(crate) main: PathBuf,
    pub(crate) running: Running,
    pub(crate) owner: Owner,
    /// How long after now the report is made.
    pub(crate) later: Duration,
}

/// An empty volume of 20 MB that tells names in another case apart. It is ready-made
/// because macOS now and then hangs for good while it formats a new image. Made with
/// `hdiutil create -size 20m -fs "Case-sensitive APFS" -volname small`, then
/// `hdiutil convert -format ULMO`.
const IMAGE: &[u8] = include_bytes!("case-sensitive.dmg");

/// Such a volume, until it is dropped.
pub(crate) struct Volume(PathBuf);
impl Volume {
    /// Mounts an empty one at a folder, with `options`. Its image is written to `image`,
    /// and what changes in it beside that.
    pub(crate) fn mounted(image: &Path, at: &Path, options: &[&str]) -> Self {
        fs::write(image, IMAGE).unwrap();
        let mut attach = Command::new("/usr/bin/hdiutil");
        attach.args(["attach", "-quiet", "-nobrowse"]).args(options);
        attach.arg("-shadow").arg(image.with_extension("shadow"));
        attach.arg("-mountpoint").arg(at).arg(image);
        let output = elsecall_host::child_start::output(&mut attach).unwrap();
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{said}");
        Self(at.to_owned())
    }
}
impl Drop for Volume {
    fn drop(&mut self) {
        let mut detach = Command::new("/usr/bin/hdiutil");
        detach.args(["detach", "-quiet", "-force"]).arg(&self.0);
        let _ = elsecall_host::child_start::output(&mut detach);
    }
}

/// What the stand-in for T3 Code answers.
#[derive(Clone, Default)]
pub(crate) struct Owner {
    pub(crate) open: Vec<PathBuf>,
    /// Where sessions that are done worked, and until when.
    pub(crate) used: Vec<(PathBuf, Timestamp)>,
    pub(crate) unanswered: Vec<Unanswered>,
    pub(crate) silent: bool,
}
struct Source(Tool, Owner);
impl SessionSource for Source {
    fn tool(&self) -> Tool {
        self.0
    }
    fn read(&self, _: &[Checkouts], _: &Cancellation) -> Result<Option<Box<dyn Sessions>>, Cause> {
        if self.1.silent {
            return Err(Cause::NoAnswer);
        }
        Ok(Some(Box::new(self.1.clone())))
    }
}
impl Sessions for Owner {
    fn open_in(&self, worktree: &Place) -> Result<usize, Cause> {
        let open = self.open.iter();
        Ok(open.filter(|p| worktree.holds(&Place::of(p))).count())
    }
    fn last_active(&self, worktree: &Place) -> Option<Timestamp> {
        let used = self.used.iter();
        let used = used.filter(|(p, _)| worktree.holds(&Place::of(p)));
        used.map(|(_, at)| *at).max()
    }
    fn unanswered(&self) -> &[Unanswered] {
        &self.unanswered
    }
}

struct At(Timestamp);
impl Clock for At {
    fn now(&self) -> Timestamp {
        self.0
    }
}

/// Processes by ID, with their working directory and arguments.
#[derive(Clone, Default)]
pub(crate) struct Running(pub(crate) Option<Vec<(u32, PathBuf, Vec<String>)>>);
impl Processes for Running {
    fn all(&self, _: &Cancellation) -> Result<Vec<ProcessPaths>, Cause> {
        let all = self.0.clone().ok_or(Cause::Unreadable)?;
        Ok(all
            .into_iter()
            .map(|(pid, directory, arguments)| ProcessPaths {
                pid,
                directory: Some(directory),
                started_in: None,
                paths: Vec::new(),
                arguments: arguments.into_iter().map(String::into_bytes).collect(),
            })
            .collect())
    }
}

struct Recorded(PathBuf);
impl RunHistory for Recorded {
    fn since(&self, since: Timestamp) -> Result<Vec<WorkspaceActivity>, Cause> {
        Records::open_read_only(&self.0)
            .and_then(|records| records.workspace_activity(since))
            .map_err(|_| Cause::Unreadable)
    }
}

pub(crate) fn git(directory: &Path, arguments: &[&str]) -> String {
    let output = attempt(directory, arguments);
    assert!(
        output.status.success(),
        "git {arguments:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}
pub(crate) fn attempt(directory: &Path, arguments: &[&str]) -> std::process::Output {
    let mut command = Command::new("/usr/bin/git");
    for (name, _) in std::env::vars_os() {
        if name.as_encoded_bytes().starts_with(b"GIT_") {
            command.env_remove(name);
        }
    }
    command
        .current_dir(directory)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["-c", "user.name=Me", "-c", "user.email=me@example.com"])
        .args(["-c", "protocol.file.allow=always"])
        .args(arguments);
    elsecall_host::child_start::output(&mut command).unwrap()
}
pub(crate) fn commit(directory: &Path, file: &str, content: &str) {
    let path = directory.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
    git(directory, &["add", "-A"]);
    // Two checkouts committing the same within a second would make one commit.
    let message = format!("{file} in {}", directory.display());
    git(directory, &["commit", "-q", "-m", &message]);
}

pub(crate) fn mac() -> Mac {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    mac_at(&root, None, dir)
}

/// One whose volume tells names in another case apart.
pub(crate) fn case_sensitive_mac() -> Mac {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap().join("volume");
    fs::create_dir(&root).unwrap();
    let volume = Volume::mounted(&root.with_file_name("volume.dmg"), &root, &[]);
    mac_at(&root, Some(volume), dir)
}

fn mac_at(root: &Path, volume: Option<Volume>, dir: tempfile::TempDir) -> Mac {
    let home = root.join("home");
    let main = home.join("Developer/acme");
    fs::create_dir_all(&main).unwrap();
    git(&main, &["init", "-q", "-b", "main"]);
    fs::write(main.join(".gitignore"), ".env\nnode_modules/\nscratch/\n").unwrap();
    commit(&main, "src/deep/lib.txt", "one\n");
    let remote = root.join("remote.git");
    git(root, &["init", "-q", "--bare", "remote.git"]);
    git(
        &main,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    git(&main, &["push", "-q", "origin", "main"]);
    Records::open(&home.join("records.sqlite")).unwrap();
    Mac {
        _volume: volume,
        _dir: dir,
        home,
        main,
        running: Running(Some(Vec::new())),
        owner: Owner::default(),
        later: 8 * DAY,
    }
}

impl Mac {
    /// A folder outside the home, for what is not found by looking there.
    pub(crate) fn outside(&self) -> &Path {
        self.home.parent().unwrap()
    }
    /// A new worktree on a branch of its own.
    pub(crate) fn worktree(&self, name: &str) -> PathBuf {
        let path = self.home.join(".t3/worktrees/acme").join(name);
        let at = path.to_str().unwrap();
        git(
            &self.main,
            &["worktree", "add", "-q", "-b", name, at, "main"],
        );
        path
    }
    pub(crate) fn keep_list(&self) -> KeepList {
        KeepList::new(self.home.join("private/keep.json"))
    }
    pub(crate) fn survey(&self) -> Survey {
        let owner = self.owner.clone();
        Survey {
            home: self.home.clone(),
            tools: Box::new(move |_| {
                vec![
                    Box::new(Source(Tool::T3Code, owner.clone())),
                    Box::new(Source(Tool::Codex, Owner::default())),
                    Box::new(Source(Tool::ClaudeCode, Owner::default())),
                ]
            }),
            processes: Box::new(self.running.clone()),
            runs: Box::new(Recorded(self.home.join("records.sqlite"))),
            keep: self.keep_list(),
            clock: Arc::new(At(Timestamp::now().after(self.later))),
        }
    }
    /// Records a run or lease that has not ended, made in `workspace`.
    pub(crate) fn run_in(&self, id: &str, workspace: Option<&Path>) {
        let identity = workspace.map(|workspace| {
            WorkspaceIdentity::of(
                "mac-mini",
                &WorkspaceRef {
                    root: workspace.to_str().unwrap().into(),
                    common_dir: "/".into(),
                },
            )
        });
        let record = serde_json::json!({"calling_member": "mac-mini", "workspace": identity});
        rusqlite::Connection::open(self.home.join("records.sqlite"))
            .unwrap()
            .execute(
                "INSERT INTO requests (run_id, state, requested_at, completed, record)
                 VALUES (?1, 'running', 0, 0, ?2)",
                [id, &record.to_string()],
            )
            .unwrap();
    }
    pub(crate) fn report(&self) -> Report {
        self.survey()
            .report(
                &Elsewhere::default(),
                &Cancellation::within(Duration::from_secs(600)),
            )
            .unwrap()
    }
}

pub(crate) fn judged<'a>(report: &'a Report, path: &Path) -> &'a Judged {
    let path = path.to_str().unwrap();
    report
        .worktrees
        .iter()
        .find(|judged| judged.path == path)
        .unwrap_or_else(|| panic!("{path} is not in {report:?}"))
}

/// The codes of the reasons found for a worktree; one that could not tell comes with
/// its check and cause. Without any, every check was made and it is stale.
pub(crate) fn found(report: &Report, path: &Path) -> Vec<String> {
    let judged = judged(report, path);
    let codes: Vec<_> = judged
        .reasons
        .iter()
        .map(|reason| serde_json::to_value(reason).unwrap())
        .map(|reason| {
            let text = |name: &str| reason[name].as_str().unwrap().to_owned();
            match text("code").as_str() {
                "cannot_tell" => format!("cannot_tell {} {}", text("check"), text("cause")),
                code => code.to_owned(),
            }
        })
        .collect();
    let stale = judged.outcome == Outcome::Stale;
    assert_eq!(stale, codes.is_empty(), "{judged:?}");
    assert!(!stale || judged.not_checked.is_empty());
    codes
}
