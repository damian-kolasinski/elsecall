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
    fs::File,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    time::Duration,
};

const GIT: &str = "/usr/bin/git";
/// For commands that read refs, configuration or a bounded piece of history.
const SHORT: Duration = Duration::from_secs(30);
/// For commands that compare long histories or read every file.
const LONG: Duration = Duration::from_secs(120);

/// Configuration that keeps git from running programs, writing on its own or taking a
/// change for none.
const QUIET: [(&str, &str); 17] = [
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
    // git's own driver keeps both sides of a conflict, so a merge that settles nothing
    // passes for one that changes nothing. One that fails is a conflict.
    ("merge.union.driver", "false"),
    // Other line ends are a change too.
    ("merge.renormalize", "false"),
    // Settings can have git overlook a file that changed but kept its size and its
    // modification time.
    ("core.trustctime", "true"),
    ("core.checkStat", "default"),
    // With this, git marks what it adds to an index as not to be looked at.
    ("core.ignoreStat", "false"),
    // An index written elsewhere is not to leave a part of it in the repository.
    ("core.splitIndex", "false"),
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

    /// git on a git directory whose working tree may be gone, as a submodule's.
    pub(crate) fn open_git_dir(&self, git_dir: &Path) -> Result<ReadingGit, Cause> {
        let repository = vec![
            ("GIT_DIR".into(), git_dir.into()),
            ("GIT_WORK_TREE".into(), git_dir.into()),
        ];
        ReadingGit::with(self, git_dir, repository)
    }

    /// git on the repository at `common`, run in `scratch`, where new objects and
    /// temporary files go instead: git makes some in the folder it runs in. For an
    /// object the repository has already, git only renews the time of its file.
    pub(crate) fn trial(&self, common: &Path, scratch: &Path) -> Result<ReadingGit, Cause> {
        let objects = quoted(&common.join("objects"));
        let repository = vec![
            ("GIT_DIR".into(), common.into()),
            ("GIT_WORK_TREE".into(), scratch.into()),
            ("GIT_OBJECT_DIRECTORY".into(), scratch.into()),
            ("GIT_ALTERNATE_OBJECT_DIRECTORIES".into(), objects),
        ];
        ReadingGit::with(self, scratch, repository)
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
            // History as it is, not as somebody told git to show it.
            ("GIT_NO_REPLACE_OBJECTS", "1"),
            ("GIT_GRAFT_FILE", "/dev/null"),
            ("LC_ALL", "C"),
        ] {
            git.environment.push((name.into(), value.into()));
        }
        let quiet = QUIET.map(|(key, value)| (key.to_owned(), value));
        let plain = git.clone();
        git.configure(&quiet);
        // Hooks, filters and merge drivers are named by the repository, so ask for them.
        // An empty filter is none; a merge driver that fails is a conflict.
        let drivers = git.answer(
            &[
                "config",
                "--null",
                "--name-only",
                "--get-regexp",
                r"^(hook\..*\.command|filter\..*\.(clean|smudge|process|required)|merge\..*\.driver)$",
            ],
            None,
            SHORT,
        )?;
        // It finds at least the one named above.
        if !drivers.status.success() {
            return Err(Cause::CommandFailed);
        }
        let mut settings = quiet.to_vec();
        for key in drivers.stdout.split(|b| *b == 0).filter(|k| !k.is_empty()) {
            let key = std::str::from_utf8(key).map_err(|_| Cause::CommandFailed)?;
            settings.push(if let Some(hook) = key.strip_suffix(".command") {
                (format!("{hook}.enabled"), "false")
            } else if key.ends_with(".required") || key.ends_with(".driver") {
                (key.to_owned(), "false")
            } else {
                (key.to_owned(), "")
            });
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

    /// The same, with the index at `index` instead of the checkout's own.
    pub(crate) fn with_index(&self, index: &Path) -> Self {
        let mut git = self.clone();
        git.environment
            .push(("GIT_INDEX_FILE".into(), index.into()));
        git
    }

    fn answer(
        &self,
        arguments: &[&str],
        input: Option<File>,
        timeout: Duration,
    ) -> Result<Explained, Cause> {
        command_capture::run_cancellable(
            Program {
                program: Path::new(GIT),
                arguments,
                directory: &self.directory,
                timeout,
                remove_env: &self.removed,
            },
            &self.environment,
            input,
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
        self.yes_or_no(arguments, None, SHORT)?
            .ok_or(Cause::CommandFailed)
    }

    pub(crate) fn long_output(&self, arguments: &[&str]) -> Result<Vec<u8>, Cause> {
        self.long_question(arguments)?.ok_or(Cause::CommandFailed)
    }

    /// What git prints after reading `input`.
    pub(crate) fn reading(&self, arguments: &[&str], input: File) -> Result<Vec<u8>, Cause> {
        self.yes_or_no(arguments, Some(input), LONG)?
            .ok_or(Cause::CommandFailed)
    }

    pub(crate) fn cancellation(&self) -> &Cancellation {
        &self.cancellation
    }

    pub(crate) fn text(&self, arguments: &[&str]) -> Result<String, Cause> {
        String::from_utf8(self.output(arguments)?).map_err(|_| Cause::CommandFailed)
    }

    pub(crate) fn long_text(&self, arguments: &[&str]) -> Result<String, Cause> {
        String::from_utf8(self.long_output(arguments)?).map_err(|_| Cause::CommandFailed)
    }

    /// For commands that say "no" with exit status 1: what git prints, or `None`.
    pub(crate) fn question(&self, arguments: &[&str]) -> Result<Option<Vec<u8>>, Cause> {
        self.yes_or_no(arguments, None, SHORT)
    }

    pub(crate) fn long_question(&self, arguments: &[&str]) -> Result<Option<Vec<u8>>, Cause> {
        self.yes_or_no(arguments, None, LONG)
    }

    fn yes_or_no(
        &self,
        arguments: &[&str],
        input: Option<File>,
        timeout: Duration,
    ) -> Result<Option<Vec<u8>>, Cause> {
        let answer = self.answer(arguments, input, timeout)?;
        match answer.status.code() {
            Some(0) => Ok(Some(answer.stdout)),
            Some(1) => Ok(None),
            _ => Err(Cause::CommandFailed),
        }
    }
}

/// A path as git reads it in a list of object folders, where `:` separates them.
fn quoted(path: &Path) -> OsString {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    let mut quoted = vec![b'"'];
    for byte in path.as_os_str().as_bytes() {
        if matches!(byte, b'"' | b'\\') {
            quoted.push(b'\\');
        }
        quoted.push(*byte);
    }
    quoted.push(b'"');
    OsString::from_vec(quoted)
}
