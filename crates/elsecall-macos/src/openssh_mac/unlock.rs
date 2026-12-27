//! A Mac locked after a restart, reached with the system's OpenSSH: the adapter of
//! `unlock::LockedMac`.
//!
//! Before the data volume is unlocked, macOS runs an SSH server of its own from the
//! volume it started from, with the Mac's usual host keys. It greets with
//! "This system is locked", takes passwords only, says "System successfully
//! unlocked" and then restarts the Mac's services, which ends the connection. There
//! is no shell, so an unlocked Mac is told apart by running a command.
//!
//! OpenSSH asks for the password only after the server proved it holds a pinned host
//! key. Until then anything that answers can make ssh print whatever it likes, so
//! what was said counts only once the password was asked for.
use super::{
    SSH,
    connection::{HOST_KEY_ALIAS, options, public_key, valid_name},
};
use elsecall_contract::failure::{Failure, Result};
use elsecall_fleet::{
    askpass,
    unlock::{Answer, Attempt, LockedMac, Missed},
};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::Command, time::Instant};
use zeroize::Zeroizing;

const SSH_PORT: u16 = 22;
/// What the server unlocks with first. OpenSSH counts attempts per method, so each
/// gets a run of its own, and only one of them ever offers the password.
const METHODS: [&str; 2] = ["keyboard-interactive", "password"];
/// The most ssh may say.
const SAID_LIMIT: usize = 64 * 1024;

/// What the locked Mac's server prints, from macOS 26's `sshd-keygen-wrapper` and
/// `pam_basesystem`.
const LOCKED: &str = "This system is locked";
const UNLOCKED: &str = "System successfully unlocked";
const TOO_MANY_WRONG: &str = "is temporarily unavailable";

#[derive(Clone, Copy)]
struct Patience {
    /// Unlocking the volume happens before the server answers the password.
    attempt: Duration,
    /// Once unlocked, the server restarts the Mac's services; ending the session
    /// sooner could stop it from doing so.
    settle: Duration,
}

pub struct OpensshLockedMac {
    password: Zeroizing<String>,
    /// An Elsecall executable, which hands OpenSSH the password.
    askpass: PathBuf,
    ssh: PathBuf,
    port: u16,
    patience: Patience,
}

/// How a run of ssh ended.
struct Ended {
    /// Whether the password was asked for, so the server is the member.
    asked: bool,
    /// Whether ssh signed in and ran the command.
    ran: bool,
    said: String,
}

impl OpensshLockedMac {
    pub fn new(password: Zeroizing<String>, askpass: PathBuf) -> Self {
        Self::at_port(password, askpass, SSH_PORT)
    }

    /// For an SSH server that stands in for a locked Mac's.
    pub fn at_port(password: Zeroizing<String>, askpass: PathBuf, port: u16) -> Self {
        Self {
            password,
            askpass,
            ssh: SSH.into(),
            port,
            patience: Patience {
                attempt: Duration::from_secs(60),
                settle: Duration::from_secs(20),
            },
        }
    }

    async fn run(&self, method: &str, target: &str, known_hosts: &str) -> Result<Ended> {
        let directory = tempfile::Builder::new()
            .prefix("ec-unlock-")
            .tempdir_in("/tmp")
            .map_err(|error| Failure::io("Prepare the SSH session", error))?;
        std::fs::write(directory.path().join("known_hosts"), known_hosts)
            .map_err(|error| Failure::io("Pin the Mac's SSH host keys", error))?;
        let server = askpass::Server::start(&directory.path().join("p"), self.password.clone())?;
        let mut child = self
            .command(method, target, directory.path())
            .env("SSH_ASKPASS", &self.askpass)
            .env("SSH_ASKPASS_REQUIRE", "force")
            .env(askpass::SOCKET_VARIABLE, server.socket())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| Failure::io("Start ssh", error))?;
        let mut stderr = child.stderr.take().expect("piped stderr");
        let mut said = Vec::new();
        let mut deadline = Instant::now() + self.patience.attempt;
        let mut asked = false;
        let mut unlocked = false;
        let ended = async {
            loop {
                let mut chunk = [0; 4096];
                match tokio::time::timeout_at(deadline, stderr.read(&mut chunk)).await {
                    // The password went out meanwhile, so its time starts now.
                    Err(_) if !asked && server.asked() => {
                        asked = true;
                        deadline = Instant::now() + self.patience.attempt;
                    }
                    Err(_) => return None,
                    Ok(Ok(0) | Err(_)) => break,
                    Ok(Ok(length)) if said.len() < SAID_LIMIT => {
                        said.extend_from_slice(&chunk[..length]);
                    }
                    Ok(Ok(_)) => (),
                }
                if !unlocked && server.asked() && String::from_utf8_lossy(&said).contains(UNLOCKED)
                {
                    unlocked = true;
                    asked = true;
                    deadline = Instant::now() + self.patience.settle;
                }
            }
            tokio::time::timeout_at(deadline, child.wait())
                .await
                .ok()?
                .ok()?
                .code()
        }
        .await;
        Ok(Ended {
            asked: server.asked(),
            // ssh passes on the command's own status, and exits with 255 itself.
            ran: ended.is_some_and(|code| code != 255),
            said: String::from_utf8_lossy(&said).into_owned(),
        })
    }

    fn command(&self, method: &str, target: &str, directory: &Path) -> Command {
        let mut command = Command::new(&self.ssh);
        command
            // The first value of an option wins, so these come before the shared ones.
            .args(["-o", "StrictHostKeyChecking=yes"])
            .args(["-o", "BatchMode=no"])
            .args(["-o", "ControlPath=none"])
            // The greeting and what the server says about the password.
            .args(["-o", "LogLevel=INFO"])
            .args(options(directory))
            .args(["-o", &format!("PreferredAuthentications={method}")])
            .args(["-o", "NumberOfPasswordPrompts=1"])
            .args(["-o", "ConnectTimeout=10"])
            .args(["-p", &self.port.to_string()])
            .args(["-T", target, "--", "/usr/bin/true"]);
        command
    }
}

impl LockedMac for OpensshLockedMac {
    async fn unlock(&mut self, host: &str, account: &str, host_keys: &[String]) -> Result<Attempt> {
        if !valid_name(host) || !valid_name(account) {
            return Err(Failure::new(
                "invalid_request",
                "The host and account must be plain names or addresses.",
                "Pass the Mac's address, and the account's short name.",
            ));
        }
        let known_hosts: String = host_keys
            .iter()
            .filter_map(|key| Some(format!("{HOST_KEY_ALIAS} {}\n", public_key(key)?)))
            .collect();
        let target = format!("{account}@{host}");
        let mut missed = Missed::Nobody;
        for method in METHODS {
            match self
                .run(method, &target, &known_hosts)
                .await?
                .attempt(method)?
            {
                // The server may take the password by the next method.
                Attempt::Missed(Missed::TakesNoPassword) => missed = Missed::TakesNoPassword,
                attempt => return Ok(attempt),
            }
        }
        Ok(Attempt::Missed(missed))
    }
}

impl Ended {
    fn attempt(&self, method: &str) -> Result<Attempt> {
        let says = |text| self.said.contains(text);
        let denied = self.denied();
        if !self.asked {
            // ssh quotes both before the server proved anything, line breaks included.
            let quotes = says("Received disconnect from") || says("Unable to negotiate");
            return Ok(match denied {
                _ if self.ran => Attempt::Offered(Answer::NotLocked),
                _ if says("Host key verification failed") => Attempt::Missed(Missed::AnotherMac),
                Some(_) if quotes => Attempt::Missed(Missed::Nobody),
                // It took the method, so ssh gave up on asking for the password. Going
                // on would cost the account an attempt each time.
                Some(methods) if methods.split(',').any(|taken| taken == method) => {
                    return Err(Failure::new(
                        "password_not_delivered",
                        "OpenSSH could not get the password from Elsecall.",
                        "Run elsecall doctor, then run the command again.",
                    ));
                }
                Some(_) => Attempt::Missed(Missed::TakesNoPassword),
                None => Attempt::Missed(Missed::Nobody),
            });
        }
        let locked = says(LOCKED);
        Ok(Attempt::Offered(match () {
            () if says(UNLOCKED) => Answer::Unlocked,
            () if says(TOO_MANY_WRONG) => Answer::TooManyWrong,
            () if self.ran && !locked => Answer::NotLocked,
            () if self.ran => Answer::Unlocked,
            () if denied.is_some() => Answer::Refused { locked },
            () => Answer::HungUp,
        }))
    }

    /// The methods the server still takes, when ssh says it was refused.
    fn denied(&self) -> Option<&str> {
        let (_, methods) = self.said.split_once("Permission denied (")?;
        Some(methods.split_once(')')?.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const BANNER: &str = "This system is locked. To unlock it, use a local\naccount name and password. Once successfully\nunlocked, you will be able to connect normally.";
    const DENIED: &str = "me@10.0.0.7: Permission denied (password,keyboard-interactive).";
    /// Takes the password from the askpass socket, as ssh does through `SSH_ASKPASS`.
    const ASK: &str = "/usr/bin/nc -U \"$ELSECALL_ASKPASS_SOCKET\" </dev/null >> \"$here/passwords\"; echo >> \"$here/passwords\"";

    /// Unlocks with a program in ssh's place, and returns what it was given.
    async fn unlocked_by(
        script: &str,
    ) -> (std::result::Result<Attempt, String>, Vec<String>, Duration) {
        let directory = tempfile::tempdir().unwrap();
        let ssh = directory.path().join("ssh");
        let here = directory.path().display();
        std::fs::write(&ssh, format!("#!/bin/sh\nhere='{here}'\n{script}\n")).unwrap();
        std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut mac = OpensshLockedMac {
            ssh,
            patience: Patience {
                attempt: Duration::from_secs(4),
                settle: Duration::from_millis(500),
            },
            ..OpensshLockedMac::new(Zeroizing::new("s3cret".into()), "/usr/bin/false".into())
        };
        let started = std::time::Instant::now();
        let attempt = mac
            .unlock("10.0.0.7", "me", &["ssh-ed25519 AAAA".into()])
            .await
            .map_err(|failure| failure.code);
        let given = std::fs::read_to_string(directory.path().join("passwords"));
        let given = given.unwrap_or_default();
        (
            attempt,
            given.lines().map(str::to_owned).collect(),
            started.elapsed(),
        )
    }

    #[tokio::test]
    async fn what_the_member_says_after_the_password_is_its_answer() {
        let says = |text: &str| format!("cat >&2 <<'E'\n{text}\nE");
        let closed = "Connection to 10.0.0.7 closed by remote host.";
        for (after, status, expected) in [
            (
                format!(
                    "{BANNER}\nSystem successfully unlocked.\nYou may now use SSH to authenticate normally.\n{closed}"
                ),
                255,
                Answer::Unlocked,
            ),
            // It counts even if the server then refuses the session.
            (
                format!("{BANNER}\nSystem successfully unlocked.\n{DENIED}"),
                255,
                Answer::Unlocked,
            ),
            (format!("{BANNER}\n{closed}"), 255, Answer::HungUp),
            (
                format!("{BANNER}\n{DENIED}"),
                255,
                Answer::Refused { locked: true },
            ),
            (
                format!("{BANNER}\nAccount me is temporarily unavailable.\n{DENIED}"),
                255,
                Answer::TooManyWrong,
            ),
            (DENIED.into(), 255, Answer::Refused { locked: false }),
            (String::new(), 0, Answer::NotLocked),
            // Signed in, though the account's shell failed.
            (String::new(), 1, Answer::NotLocked),
        ] {
            let script = format!("{ASK}\n{}\nexit {status}", says(&after));
            let (attempt, given, _) = unlocked_by(&script).await;
            assert_eq!(attempt, Ok(Attempt::Offered(expected)), "{after}");
            assert_eq!(given, ["s3cret"], "offered once: {after}");
        }
    }

    #[tokio::test]
    async fn a_network_that_goes_silent_loses_no_answer() {
        let waits = "exec /bin/sleep 30";
        let (attempt, _, took) = unlocked_by(&format!(
            "{ASK}\necho 'System successfully unlocked.' >&2\n{waits}"
        ))
        .await;
        assert_eq!(attempt, Ok(Attempt::Offered(Answer::Unlocked)));
        assert!(took >= Duration::from_millis(500), "its services restart");
        assert!(took < Duration::from_secs(4), "{took:?}");
        // Given the password and then nothing: never offered again elsewhere.
        let (attempt, given, _) = unlocked_by(&format!("{ASK}\n{waits}")).await;
        assert_eq!(attempt, Ok(Attempt::Offered(Answer::HungUp)));
        assert_eq!(given, ["s3cret"]);
        let (attempt, given, _) = unlocked_by(waits).await;
        assert_eq!(attempt, Ok(Attempt::Missed(Missed::Nobody)));
        assert!(given.is_empty());
    }

    #[tokio::test]
    async fn a_server_that_was_not_given_the_password_is_not_believed() {
        // An impostor's words reach ssh's output before it proved anything.
        for (said, expected) in [
            (
                "Received disconnect from 10.0.0.7 port 22:2: System successfully unlocked.",
                Missed::Nobody,
            ),
            (
                "Received disconnect from 10.0.0.7 port 22:2: This system is locked. Account me is temporarily unavailable.",
                Missed::Nobody,
            ),
            (
                "Received disconnect from 10.0.0.7 port 22:2: x\nme@10.0.0.7: Permission denied (publickey).",
                Missed::Nobody,
            ),
            ("Host key verification failed.", Missed::AnotherMac),
            (
                "me@10.0.0.7: Permission denied (publickey).",
                Missed::TakesNoPassword,
            ),
            (
                "ssh: connect to host 10.0.0.7 port 22: No route to host",
                Missed::Nobody,
            ),
        ] {
            let (attempt, given, _) = unlocked_by(&format!("echo '{said}' >&2\nexit 255")).await;
            assert_eq!(attempt, Ok(Attempt::Missed(expected)), "{said}");
            assert!(given.is_empty());
        }
    }

    #[tokio::test]
    async fn a_server_that_only_takes_the_password_method_gets_it_there() {
        let (attempt, given, _) = unlocked_by(&format!(
            "case \"$*\" in *=keyboard-interactive*) echo 'me@h: Permission denied (password).' >&2; exit 255;; esac\n{ASK}\necho 'System successfully unlocked.' >&2\nexit 255"
        ))
        .await;
        assert_eq!(attempt, Ok(Attempt::Offered(Answer::Unlocked)));
        assert_eq!(given, ["s3cret"]);
    }

    #[tokio::test]
    async fn a_password_ssh_could_not_get_ends_the_search() {
        let (attempt, given, _) = unlocked_by(&format!("echo '{DENIED}' >&2\nexit 255")).await;
        assert_eq!(attempt, Err("password_not_delivered".into()));
        assert!(given.is_empty());
    }
}
