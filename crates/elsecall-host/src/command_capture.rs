//! Run one external program and keep its stdout, with a deadline.
//!
//! Stdin is closed, unless [`run_cancellable`] is given a file for it. Stderr is discarded, unless [`run_cancellable`] keeps it for a
//! caller that must know why a program refused. Neither stream is logged. The child
//! leads its own process group. That group is killed when the run finishes or
//! the deadline passes, including after the leader has already been reaped: a
//! grandchild can still hold the group and the stdout pipe. `wait` is called
//! only when the leader has not already been reaped.
//!
//! Stdout is read only until the original deadline. After the leader exits, a
//! pipe that is still open at that deadline — a grandchild backgrounded onto
//! stdout is the usual reason — makes `run` return [`CaptureFailure::TimedOut`].
//! Bytes written so far are discarded, and the reader is not joined past the
//! deadline. The program path must be absolute. A relative path is refused
//! before the command is started, so it is never resolved through `PATH`.
//! Stderr is waited for only briefly once the program and its group have ended: a
//! helper that left the group can hold it open for as long as it runs.
//! `remove_env` names variables the caller wants removed from the child.
use crate::cancellation::Cancellation;
use std::{
    ffi::OsString,
    fs::File,
    io::Read,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

/// How much stdout is kept. Anything larger is refused rather than buffered.
pub const OUTPUT_LIMIT: u64 = 8 * 1024 * 1024;

pub struct Program<'a> {
    pub program: &'a Path,
    pub arguments: &'a [&'a str],
    pub directory: &'a Path,
    pub timeout: Duration,
    pub remove_env: &'a [OsString],
}

#[derive(Debug)]
pub struct Captured {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
}

/// What a program run by [`run_cancellable`] printed and how it ended.
#[derive(Debug)]
pub struct Explained {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    /// The start of its stderr.
    pub explanation: Vec<u8>,
}

/// How often a wait looks whether the work was called off.
const LOOK: Duration = Duration::from_millis(25);

/// The first wait for a program to end. Each further one is twice as long, up to
/// [`LOOK`], so one that takes a few milliseconds is not waited for much longer.
const FIRST_LOOK: Duration = Duration::from_millis(1);

/// How long the rest of stderr may take to arrive after everything that was started
/// has been ended.
const LAST_WORDS: Duration = Duration::from_millis(500);

/// How much stderr [`run_cancellable`] keeps.
const EXPLANATION_LIMIT: u64 = 64 * 1024;

#[derive(Debug)]
pub enum CaptureFailure {
    Start(std::io::Error),
    TimedOut,
    TooLarge,
}

pub fn run(program: Program<'_>) -> Result<Captured, CaptureFailure> {
    run_with_env(program, &[])
}

pub fn run_with_env(
    program: Program<'_>,
    environment: &[(OsString, OsString)],
) -> Result<Captured, CaptureFailure> {
    capture(program, environment, None, Stdio::null(), None).map(|explained| Captured {
        status: explained.status,
        stdout: explained.stdout,
    })
}

/// Runs a command that is set up already, for its stdout, and ends it with all it
/// started after `limit`.
pub fn within(mut command: Command, limit: Duration) -> Result<Captured, CaptureFailure> {
    command.stdin(Stdio::null()).stderr(Stdio::null());
    supervise(command, limit, None).map(|explained| Captured {
        status: explained.status,
        stdout: explained.stdout,
    })
}

/// As [`run_with_env`], for one step of longer work: ends at the work's deadline if
/// that comes first, and at once, with [`CaptureFailure::TimedOut`], when the work is
/// called off. The program reads `input`, if there is one.
pub fn run_cancellable(
    program: Program<'_>,
    environment: &[(OsString, OsString)],
    input: Option<File>,
    cancellation: &Cancellation,
) -> Result<Explained, CaptureFailure> {
    if cancellation.is_over() {
        return Err(CaptureFailure::TimedOut);
    }
    capture(
        program,
        environment,
        input,
        Stdio::piped(),
        Some(cancellation),
    )
}

fn capture(
    program: Program<'_>,
    environment: &[(OsString, OsString)],
    input: Option<File>,
    stderr: Stdio,
    cancellation: Option<&Cancellation>,
) -> Result<Explained, CaptureFailure> {
    if !program.program.is_absolute() {
        return Err(CaptureFailure::Start(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "program path is not absolute",
        )));
    }
    let mut command = Command::new(program.program);
    command
        .args(program.arguments)
        .current_dir(program.directory)
        .stdin(input.map_or_else(Stdio::null, Stdio::from))
        .stderr(stderr);
    for name in program.remove_env {
        command.env_remove(name);
    }
    command.envs(environment.iter().cloned());
    supervise(command, program.timeout, cancellation)
}

fn supervise(
    mut command: Command,
    timeout: Duration,
    cancellation: Option<&Cancellation>,
) -> Result<Explained, CaptureFailure> {
    command.stdout(Stdio::piped()).process_group(0);
    let mut child = crate::child_start::spawn(&mut command).map_err(CaptureFailure::Start)?;
    let pgid = libc::pid_t::try_from(child.id()).ok();
    let mut stdout = child.stdout.take().expect("piped stdout");
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = (&mut stdout).take(OUTPUT_LIMIT + 1).read_to_end(&mut bytes);
        let _ = sender.send(bytes);
    });
    let explanation = child.stderr.take().map(|mut stderr| {
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = (&mut stderr)
                .take(EXPLANATION_LIMIT)
                .read_to_end(&mut bytes);
            let _ = sender.send(bytes);
            // Keep reading, so a talkative program is not stopped by a full pipe.
            let _ = std::io::copy(&mut stderr, &mut std::io::sink());
        });
        receiver
    });
    let limit = cancellation
        .and_then(Cancellation::left)
        .map_or(timeout, |left| left.min(timeout));
    let deadline = Instant::now() + limit;
    let called_off = || cancellation.is_some_and(Cancellation::is_called_off);
    let receive = |receiver: mpsc::Receiver<Vec<u8>>, deadline: Instant| {
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match receiver.recv_timeout(LOOK.min(left)) {
                Ok(bytes) => break Some(bytes),
                Err(mpsc::RecvTimeoutError::Timeout) if !left.is_zero() && !called_off() => (),
                Err(_) => break None,
            }
        }
    };
    let mut pause = FIRST_LOOK;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() || called_off() {
                    break None;
                }
                std::thread::sleep(pause.min(left));
                pause = (pause * 2).min(LOOK);
            }
            Err(error) => {
                finish(pgid, &mut child, false);
                return Err(CaptureFailure::Start(error));
            }
        }
    };
    let reaped = status.is_some();
    let stdout = status.and_then(|_| receive(receiver, deadline));
    finish(pgid, &mut child, reaped);
    let (Some(status), Some(stdout)) = (status, stdout) else {
        return Err(CaptureFailure::TimedOut);
    };
    if stdout.len() as u64 > OUTPUT_LIMIT {
        return Err(CaptureFailure::TooLarge);
    }
    let last_words = deadline.min(Instant::now() + LAST_WORDS);
    Ok(Explained {
        status,
        stdout,
        explanation: explanation
            .and_then(|explanation| receive(explanation, last_words))
            .unwrap_or_default(),
    })
}

/// An explicit path from the environment, when the variable is set and not empty.
///
/// Honoured in every build, the same way `ELSECALL_MACHINE_LOAD` is: these are
/// not debug-only seams.
pub fn path_override(name: &str) -> Option<PathBuf> {
    let value = std::env::var_os(name)?;
    if value.is_empty() {
        None
    } else {
        Some(PathBuf::from(value))
    }
}

pub enum OverridePath {
    Unset,
    Absolute(PathBuf),
    NotAbsolute,
}

pub fn classify(value: Option<PathBuf>) -> OverridePath {
    match value {
        None => OverridePath::Unset,
        Some(path) if path.is_absolute() => OverridePath::Absolute(path),
        Some(_) => OverridePath::NotAbsolute,
    }
}

pub enum Located {
    Found(PathBuf),
    Missing,
    NotAbsolute,
}

/// An absolute override that names a file, otherwise the first absolute
/// candidate that is a file. An absolute override that is not a file hides the
/// candidates. A non-absolute override is [`Located::NotAbsolute`] and also
/// hides them.
pub fn locate(override_path: Option<PathBuf>, candidates: &[PathBuf]) -> Located {
    match classify(override_path) {
        OverridePath::NotAbsolute => Located::NotAbsolute,
        OverridePath::Absolute(path) => {
            if path.is_file() {
                Located::Found(path)
            } else {
                Located::Missing
            }
        }
        OverridePath::Unset => candidates
            .iter()
            .find(|path| path.is_absolute() && path.is_file())
            .cloned()
            .map(Located::Found)
            .unwrap_or(Located::Missing),
    }
}

fn finish(pgid: Option<libc::pid_t>, child: &mut Child, reaped: bool) {
    if let Some(pgid) = pgid.filter(|pgid| *pgid > 1) {
        // SAFETY: a negative pid names the process group. The child leads that
        // group, and the id remains the right target after the leader is reaped.
        unsafe { libc::kill(-pgid, libc::SIGKILL) };
    }
    if !reaped {
        let _ = child.wait();
    }
}

#[cfg(test)]
mod tests {
    use crate::command_capture::*;
    use std::{fs, os::unix::fs::PermissionsExt, time::Instant};

    fn write_script(directory: &Path, name: &str, body: &str) -> PathBuf {
        let path = directory.join(name);
        fs::write(&path, body).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn capture(
        program: &Path,
        directory: &Path,
        timeout: Duration,
    ) -> Result<Captured, CaptureFailure> {
        run(Program {
            program,
            arguments: &[],
            directory,
            timeout,
            remove_env: &[],
        })
    }

    #[test]
    fn a_missing_override_hides_a_real_program_and_a_relative_one_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let real = write_script(dir.path(), "mise", "#!/bin/sh\n");
        let missing = dir.path().join("missing");
        assert!(matches!(
            locate(Some(missing.clone()), std::slice::from_ref(&real)),
            Located::Missing
        ));
        assert!(matches!(
            locate(Some(real.clone()), std::slice::from_ref(&missing)),
            Located::Found(path) if path == real
        ));
        assert!(matches!(
            locate(None, &[missing, real.clone()]),
            Located::Found(path) if path == real
        ));
        assert!(matches!(
            locate(Some(PathBuf::from("mise")), std::slice::from_ref(&real)),
            Located::NotAbsolute
        ));
        assert!(matches!(
            classify(Some(PathBuf::from("/opt/homebrew/bin/mise"))),
            OverridePath::Absolute(_)
        ));
        assert!(matches!(classify(None), OverridePath::Unset));
    }

    #[test]
    fn a_relative_program_is_not_searched_on_path() {
        let error = capture(Path::new("true"), Path::new("/"), Duration::from_secs(1)).unwrap_err();
        assert!(matches!(error, CaptureFailure::Start(_)));
    }

    #[test]
    fn captures_stdout_and_stops_a_program_that_overruns_its_deadline() {
        let dir = tempfile::tempdir().unwrap();
        let speaker = write_script(dir.path(), "speak.sh", "#!/bin/sh\nprintf 'hello'\n");
        // An allowance, not an expectation: capture returns when the program ends,
        // which on a loaded machine can take seconds.
        let captured = capture(&speaker, dir.path(), Duration::from_secs(60)).unwrap();
        assert!(captured.status.success());
        assert_eq!(captured.stdout, b"hello");

        let sleeper = write_script(dir.path(), "sleep.sh", "#!/bin/sh\nsleep 30\n");
        let started = Instant::now();
        let error = capture(&sleeper, dir.path(), Duration::from_millis(200)).unwrap_err();
        assert!(matches!(error, CaptureFailure::TimedOut));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn an_explained_run_keeps_what_the_program_said_on_stderr() {
        let dir = tempfile::tempdir().unwrap();
        let refuses = write_script(
            dir.path(),
            "refuse.sh",
            "#!/bin/sh\nprintf 'half'\necho 'no such project' >&2\nexit 3\n",
        );
        let explained = run_cancellable(
            Program {
                program: &refuses,
                arguments: &[],
                directory: dir.path(),
                timeout: Duration::from_secs(60),
                remove_env: &[],
            },
            &[],
            None,
            &Cancellation::within(Duration::from_secs(60)),
        )
        .unwrap();
        assert_eq!(explained.status.code(), Some(3));
        assert_eq!(explained.stdout, b"half");
        assert_eq!(explained.explanation, b"no such project\n");
    }

    #[test]
    fn work_that_is_called_off_ends_the_program_and_what_it_started() {
        let dir = tempfile::tempdir().unwrap();
        // One hangs itself; the other leaves a process behind that holds its output.
        for (name, body) in [
            ("hang", "sleep 300 & echo $! > pid; wait"),
            ("leave", "sleep 300 & echo $! > pid"),
        ] {
            let program = write_script(dir.path(), name, &format!("#!/bin/sh\n{body}\n"));
            let _ = fs::remove_file(dir.path().join("pid"));
            let work = Cancellation::within(Duration::from_secs(600));
            let error = std::thread::scope(|scope| {
                scope.spawn(|| {
                    while fs::read_to_string(dir.path().join("pid"))
                        .unwrap_or_default()
                        .is_empty()
                    {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    work.call_off();
                });
                run_cancellable(
                    Program {
                        program: &program,
                        arguments: &[],
                        directory: dir.path(),
                        timeout: Duration::from_secs(600),
                        remove_env: &[],
                    },
                    &[],
                    None,
                    &work,
                )
                .unwrap_err()
            });
            assert!(matches!(error, CaptureFailure::TimedOut), "{name}");
            let pid: libc::pid_t = fs::read_to_string(dir.path().join("pid"))
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(60);
            // SAFETY: signal 0 only asks whether the process exists.
            while unsafe { libc::kill(pid, 0) } == 0 {
                assert!(Instant::now() < deadline, "{name} left its child running");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    #[test]
    fn a_helper_that_left_the_group_with_stderr_delays_no_complete_answer() {
        let dir = tempfile::tempdir().unwrap();
        let pid = dir.path().join("helper.pid");
        let script = format!(
            "#!/bin/sh\nprintf 'hello'\n/usr/bin/perl -e 'use POSIX; exit if fork; \
             POSIX::setsid(); open(F, \">\", \"{}\"); print F $$; close F; \
             close STDOUT; sleep 60'\nwhile [ ! -s '{}' ]; do sleep 0.01; done\n",
            pid.display(),
            pid.display()
        );
        let detaches = write_script(dir.path(), "detaches.sh", &script);
        let started = Instant::now();
        let answer = run_cancellable(
            Program {
                program: &detaches,
                arguments: &[],
                directory: dir.path(),
                timeout: Duration::from_secs(50),
                remove_env: &[],
            },
            &[],
            None,
            &Cancellation::default(),
        );
        let took = started.elapsed();
        let helper = fs::read_to_string(&pid).unwrap().parse().unwrap();
        // SAFETY: ends the helper this test started.
        let ended = unsafe { libc::kill(helper, libc::SIGKILL) };
        assert_eq!(answer.unwrap().stdout, b"hello");
        assert_eq!(ended, 0, "the helper was not holding stderr any more");
        assert!(took < Duration::from_secs(40), "{took:?}");
    }

    #[test]
    fn a_command_set_up_by_its_caller_ends_in_time() {
        let mut slow = Command::new("/bin/sleep");
        slow.arg("30");
        let started = Instant::now();
        let error = within(slow, Duration::from_millis(200)).unwrap_err();
        assert!(matches!(error, CaptureFailure::TimedOut));
        assert!(started.elapsed() < Duration::from_secs(20));
    }

    #[test]
    fn stdout_is_kept_when_the_pipe_closes_before_the_deadline() {
        let dir = tempfile::tempdir().unwrap();
        let brief = write_script(
            dir.path(),
            "brief.sh",
            "#!/bin/sh\nprintf 'hello\\n' >/dev/stdout &\nexit 0\n",
        );
        // Capture returns once the pipe closes; the deadline is only an allowance.
        let captured = capture(&brief, dir.path(), Duration::from_secs(60)).unwrap();
        assert!(captured.status.success());
        assert_eq!(captured.stdout, b"hello\n");
    }

    #[test]
    fn a_grandchild_holding_stdout_times_out_within_the_deadline() {
        let dir = tempfile::tempdir().unwrap();
        let hold = write_script(
            dir.path(),
            "hold.sh",
            "#!/bin/sh\nprintf 'hello\\n'\nsleep 30 >/dev/stdout &\nexit 0\n",
        );
        let started = Instant::now();
        let error = capture(&hold, dir.path(), Duration::from_millis(400)).unwrap_err();
        assert!(matches!(error, CaptureFailure::TimedOut));
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
