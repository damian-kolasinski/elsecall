//! git, asked only questions that change nothing: no index refresh, no objects or
//! refs written, no hooks, file-system monitor, filters, merge drivers or network,
//! and a deadline on every command.
//!
//! The account's own configuration still applies, because its global ignore rules
//! decide which files are ignored; what could run a program is overridden.
use super::{judgment::Cause, place::Place};
use elsecall_host::{
    cancellation::Cancellation,
    command_capture::{self, CaptureFailure, Explained, Program},
};
use std::{
    ffi::{OsStr, OsString},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    time::Duration,
};

const GIT: &str = "/usr/bin/git";
/// For commands that read refs, configuration or a bounded piece of history.
const SHORT: Duration = Duration::from_secs(30);

/// Configuration that keeps git from running programs or writing on its own.
const QUIET: [(&str, &str); 11] = [
    ("core.fsmonitor", "false"),
    ("core.hooksPath", "/dev/null"),
    ("core.sshCommand", "false"),
    ("protocol.allow", "never"),
    ("credential.helper", ""),
    ("gc.auto", "0"),
    ("maintenance.auto", "false"),
    // Checking a signature runs the program the repository names for it.
    ("log.showSignature", "false"),
    ("gpg.program", "false"),
    ("gpg.ssh.program", "false"),
    ("gpg.x509.program", "false"),
];

/// Opens repositories for one scan, as the account whose home folder this is.
#[derive(Clone)]
pub(crate) struct GitReader {
    home: PathBuf,
    cancellation: Cancellation,
}
impl GitReader {
    pub(crate) fn new(home: &Path, cancellation: &Cancellation) -> Self {
        Self {
            home: home.to_owned(),
            cancellation: cancellation.clone(),
        }
    }
    pub(crate) fn cancellation(&self) -> &Cancellation {
        &self.cancellation
    }

    /// git in a working tree or a git directory.
    pub(crate) fn open(&self, directory: &Path) -> Result<ReadingGit, Cause> {
        ReadingGit::with(self, directory, Vec::new())
    }

    /// git in the checkout at `folder`. Its settings can name another folder's files, as
    /// those of a submodule do after its worktree was moved by hand; git would then
    /// answer for those.
    pub(crate) fn open_checkout(&self, folder: &Path) -> Result<ReadingGit, Cause> {
        let git = self.open(folder)?;
        let named = git.output(&["rev-parse", "--show-toplevel"])?;
        let named = named.strip_suffix(b"\n").ok_or(Cause::CommandFailed)?;
        let named = Path::new(OsStr::from_bytes(named));
        if Place::of(named) == Place::of(folder) {
            Ok(git)
        } else {
            Err(Cause::OtherWorkingTree)
        }
    }
}

#[derive(Clone)]
pub(crate) struct ReadingGit {
    cancellation: Cancellation,
    directory: PathBuf,
    removed: Vec<OsString>,
    environment: Vec<(OsString, OsString)>,
}

impl ReadingGit {
    fn with(
        reader: &GitReader,
        directory: &Path,
        repository: Vec<(OsString, OsString)>,
    ) -> Result<Self, Cause> {
        let mut git = Self {
            cancellation: reader.cancellation.clone(),
            directory: directory.to_owned(),
            removed: std::env::vars_os()
                .map(|(name, _)| name)
                .filter(|name| name.as_encoded_bytes().starts_with(b"GIT_"))
                .collect(),
            environment: repository,
        };
        // Its global ignore rules, not those of whoever runs the service.
        let config = reader.home.join(".config");
        git.environment
            .push(("HOME".into(), reader.home.clone().into()));
        git.environment
            .push(("XDG_CONFIG_HOME".into(), config.into()));
        for (name, value) in [
            ("GIT_OPTIONAL_LOCKS", "0"),
            ("GIT_ALLOW_PROTOCOL", ""),
            ("GIT_TERMINAL_PROMPT", "0"),
            ("GIT_NO_LAZY_FETCH", "1"),
            ("LC_ALL", "C"),
        ] {
            git.environment.push((name.into(), value.into()));
        }
        let quiet = QUIET.map(|(key, value)| (key.to_owned(), value));
        let plain = git.clone();
        git.configure(&quiet);
        // Filters and merge drivers are named by the repository, so ask for them.
        // An empty filter is none; a merge driver that fails is a conflict.
        let drivers = git.answer(
            &[
                "config",
                "--null",
                "--name-only",
                "--get-regexp",
                r"^(filter\..*\.(clean|smudge|process|required)|merge\..*\.driver)$",
            ],
            SHORT,
        )?;
        match drivers.status.code() {
            Some(0) => (),
            // None are configured.
            Some(1) => return Ok(git),
            _ => return Err(Cause::CommandFailed),
        }
        let mut settings = quiet.to_vec();
        for key in drivers.stdout.split(|b| *b == 0).filter(|k| !k.is_empty()) {
            let key = std::str::from_utf8(key).map_err(|_| Cause::CommandFailed)?;
            let value = if key.ends_with(".required") || key.ends_with(".driver") {
                "false"
            } else {
                ""
            };
            settings.push((key.to_owned(), value));
        }
        git = plain;
        git.configure(&settings);
        Ok(git)
    }

    fn configure(&mut self, settings: &[(String, &str)]) {
        self.environment
            .push(("GIT_CONFIG_COUNT".into(), settings.len().to_string().into()));
        for (i, (key, value)) in settings.iter().enumerate() {
            self.environment
                .push((format!("GIT_CONFIG_KEY_{i}").into(), key.into()));
            self.environment
                .push((format!("GIT_CONFIG_VALUE_{i}").into(), value.into()));
        }
    }

    fn answer(&self, arguments: &[&str], timeout: Duration) -> Result<Explained, Cause> {
        command_capture::run_cancellable(
            Program {
                program: Path::new(GIT),
                arguments,
                directory: &self.directory,
                timeout,
                remove_env: &self.removed,
            },
            &self.environment,
            &self.cancellation,
        )
        .map_err(|failure| match failure {
            CaptureFailure::TimedOut => Cause::TimedOut,
            CaptureFailure::TooLarge => Cause::TooLarge,
            CaptureFailure::Start(_) => Cause::CommandFailed,
        })
    }

    /// What git prints, if it succeeds.
    pub(crate) fn output(&self, arguments: &[&str]) -> Result<Vec<u8>, Cause> {
        let answer = self.answer(arguments, SHORT)?;
        if answer.status.success() {
            Ok(answer.stdout)
        } else {
            Err(Cause::CommandFailed)
        }
    }
}
