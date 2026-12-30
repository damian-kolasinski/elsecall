//! Who owns a worktree: a port onto the tools whose sessions work in them.
//!
//! Defined by what the report has to know. A tool that is not installed owns
//! nothing; one that is installed but cannot be read fails to answer, which is
//! never taken for "owns nothing".
pub mod claude_code;
pub mod codex;
pub mod t3_code;

use super::{
    judgment::{Cause, Tool},
    place::Place,
};
use elsecall_contract::scheduling_model::timestamp::Timestamp;
use elsecall_host::{
    cancellation::Cancellation,
    command_capture::{self, CaptureFailure, Explained, Program},
};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    io,
    path::{Path, PathBuf},
    time::Duration,
};

pub trait SessionSource: Send + Sync {
    fn tool(&self) -> Tool;
    /// Reads the tool's sessions once for a whole report. `repositories` has those
    /// with worktrees. `None` if the tool is not installed, and so owns nothing.
    fn read(
        &self,
        repositories: &[Checkouts],
        cancellation: &Cancellation,
    ) -> Result<Option<Box<dyn Sessions>>, Cause>;
}

/// One repository's checkouts.
#[derive(Clone, Debug)]
pub struct Checkouts {
    /// The main checkout, if it has one.
    pub main: Option<Place>,
    pub worktrees: Vec<Place>,
}

/// What a tool's sessions say about worktrees.
pub trait Sessions: Send + Sync {
    /// How many sessions in the worktree are still open.
    fn open_in(&self, worktree: &Place) -> Result<usize, Cause>;
    /// When a session last worked in it, where the tool records that.
    fn last_active(&self, _worktree: &Place) -> Option<Timestamp> {
        None
    }
    /// The sessions the tool lists but does not show.
    fn unanswered(&self) -> &[Unanswered] {
        &[]
    }
}

/// A session that may work anywhere, as the tool did not say where.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unanswered {
    pub id: String,
    pub open: bool,
    pub cause: Cause,
}

/// Where the account that asked for a scan has its tools and their data, as its
/// shell says. The service does not have the shell's environment.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Elsewhere {
    pub t3: Option<PathBuf>,
    pub claude: Option<PathBuf>,
    /// `T3CODE_HOME`
    pub t3_data: Option<PathBuf>,
    /// `CLAUDE_CONFIG_DIR`
    pub claude_data: Option<PathBuf>,
    /// `CODEX_HOME`
    pub codex_data: Option<PathBuf>,
}
impl Elsewhere {
    pub(crate) fn from_environment() -> Self {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let program = |name: &str| {
            std::env::split_paths(&path)
                .map(|folder| folder.join(name))
                .find(|program| program.is_absolute() && program.is_file())
        };
        let folder = |name: &str| {
            let value = std::env::var_os(name).filter(|value| !value.is_empty())?;
            // T3 Code also takes a blank one for none.
            let blank = value.to_str().is_some_and(|value| value.trim().is_empty());
            if blank && name == T3CODE_HOME {
                return None;
            }
            std::path::absolute(value).ok()
        };
        Self {
            t3: program("t3"),
            claude: program("claude"),
            t3_data: folder(T3CODE_HOME),
            claude_data: folder(CLAUDE_CONFIG_DIR),
            codex_data: folder("CODEX_HOME"),
        }
    }
    /// The tools whose program is in one of `checkouts`, by its own path or by where
    /// that leads.
    pub(crate) fn programs_in(&self, checkouts: &[Place]) -> Vec<Tool> {
        [(Tool::T3Code, &self.t3), (Tool::ClaudeCode, &self.claude)]
            .into_iter()
            .filter(|(_, program)| {
                let Some(program) = program else { return false };
                let places = [Some(program.as_path()), program.parent()];
                let mut places = places.into_iter().flatten().map(Place::of);
                places.any(|place| checkouts.iter().any(|checkout| checkout.holds(&place)))
            })
            .map(|(tool, _)| tool)
            .collect()
    }
    pub(crate) fn is_absolute(&self) -> bool {
        let programs = [&self.t3, &self.claude];
        let data = [&self.t3_data, &self.claude_data, &self.codex_data];
        let mut paths = programs.into_iter().chain(data).flatten();
        paths.all(|path| path.is_absolute())
    }
}

/// Where a tool keeps its data: its usual folder and the one the caller's shell names,
/// each with sessions of its own.
struct DataFolders {
    usual: PathBuf,
    named: Option<PathBuf>,
}
impl DataFolders {
    fn new(usual: PathBuf, named: Option<&Path>) -> Self {
        Self {
            usual,
            named: named.map(Path::to_owned),
        }
    }
    /// The one the shell names, unless that is the usual one. It has to be there: a
    /// shell that names a folder has the tool, whose sessions are then out of reach.
    fn other(&self) -> Result<Option<&Path>, Cause> {
        match &self.named {
            Some(named) if !within_reach(named)? => Err(Cause::Unreadable),
            Some(named) if *named != self.usual => Ok(Some(named)),
            _ => Ok(None),
        }
    }
}

/// Whether a folder is there. One that is but cannot be read is no answer, as a link
/// to a volume that is not mounted: whatever left it has sessions out of reach.
fn within_reach(folder: &Path) -> Result<bool, Cause> {
    match std::fs::symlink_metadata(folder) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(Cause::Unreadable),
        Ok(_) => match std::fs::read_dir(folder) {
            Ok(_) => Ok(true),
            Err(_) => Err(Cause::Unreadable),
        },
    }
}

/// Whether any of what a tool leaves in its data folder is there.
fn any_left(data: &Path, left: &[&str]) -> Result<bool, Cause> {
    if within_reach(data)? {
        for left in left {
            if within_reach(&data.join(left))? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

const T3CODE_HOME: &str = "T3CODE_HOME";
/// Named in the environment only for a question about another folder than the usual.
const CLAUDE_CONFIG_DIR: &str = "CLAUDE_CONFIG_DIR";

/// Runs a tool's own command for one answer.
fn ask(
    program: &Path,
    arguments: &[&str],
    home: &Path,
    environment: &[(OsString, OsString)],
    timeout: Duration,
    cancellation: &Cancellation,
) -> Result<Explained, Cause> {
    command_capture::run_cancellable(
        Program {
            program,
            arguments,
            directory: home,
            timeout,
            remove_env: &[CLAUDE_CONFIG_DIR.into()],
        },
        environment,
        None,
        cancellation,
    )
    .map_err(|failure| match failure {
        CaptureFailure::TimedOut => Cause::TimedOut,
        CaptureFailure::TooLarge => Cause::TooLarge,
        CaptureFailure::Start(_) => Cause::NoAnswer,
    })
}
