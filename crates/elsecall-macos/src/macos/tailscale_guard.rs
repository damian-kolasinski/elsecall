//! A root LaunchDaemon that brings Add Mac's `tailscaled` back when it stopped
//! working.
//!
//! launchd starts the open-source `tailscaled` at boot and never again: one that
//! crashes or hangs takes its Mac off the tailnet until someone restarts it, and
//! nobody can reach the Mac to do so. Every two minutes the guard asks the daemon
//! for its state, and restarts it only when that can help:
//!
//! - A daemon that waits for a person (a login, an admin's approval, or `tailscale
//!   up` after `tailscale down`) answers, and is left alone.
//! - So is one that somebody unloaded: the guard restarts what launchd has loaded.
//! - One that answers but is not connected may only be waiting for the internet,
//!   which it does by itself. It counts as broken only while Tailscale's own servers
//!   can be reached. One that does not answer is broken with or without a network,
//!   and with an exit node may be what keeps the Mac off it.
//! - One bad answer can be a daemon that is just starting, so it takes two in a
//!   row, and then it tries again only every 16 minutes.
//!
//! Root must never run anything an account controls, and where Homebrew owns
//! `/usr/local/bin` an account can replace what is in it. So the check runs only
//! Apple's own programs, by absolute path, and asks over the daemon's socket rather
//! than with `tailscale`; and it has launchd start `tailscaled` again only while
//! nobody but root can change the file or the directories it is in.
use elsecall_contract::failure::Result;
use elsecall_fleet::remote_mac::TailscaleGuard;

pub const LABEL: &str = "dev.elsecall.tailscale-guard";
pub const PLIST: &str = "/Library/LaunchDaemons/dev.elsecall.tailscale-guard.plist";
const INTERVAL_SECONDS: i64 = 120;

/// What the check runs and reads; a test puts fakes in their place.
struct Machine<'a> {
    launchctl: &'a str,
    curl: &'a str,
    stat: &'a str,
    /// Counts the checks in a row that found the daemon broken, since this boot.
    /// Root writes it, so it is where only root can put a file: `/var/run` also lets
    /// the `daemon` group, which could link it to another file.
    failures: &'a str,
}

const MACHINE: Machine = Machine {
    launchctl: "/bin/launchctl",
    curl: "/usr/bin/curl",
    stat: "/usr/bin/stat",
    failures: "/var/db/dev.elsecall.tailscale-guard.failures",
};

/// The check the daemon runs as root. Its log lines name no address.
fn check(machine: &Machine) -> String {
    let Machine {
        launchctl,
        curl,
        stat,
        failures,
    } = machine;
    format!(
        r#"{only_roots}
job=system/com.tailscale.tailscaled
failures='{failures}'
well() {{
  /bin/rm -f "$failures"
  exit 0
}}
'{launchctl}' print "$job" >/dev/null 2>&1 || well
state=$('{curl}' -q -s --max-time 10 --unix-socket /var/run/tailscaled.socket \
  'http://local-tailscaled.sock/localapi/v0/status?peers=false' |
  /usr/bin/tr -d ' \t\r\n' |
  /usr/bin/sed -n 's/.*"BackendState":"\([A-Za-z]*\)".*/\1/p')
case "$state" in
  Running|NeedsLogin|NeedsMachineAuth|Stopped) well ;;
  '') ;;
  *) '{curl}' -q -s --max-time 8 -o /dev/null https://login.tailscale.com || well ;;
esac
boot=$(/usr/sbin/sysctl -n kern.bootsessionuuid)
count=$(/usr/bin/sed -n "s/^$boot \([0-9][0-9]*\)\$/\1/p" "$failures" 2>/dev/null)
count=$((${{count:-0}} + 1))
echo "$boot $count" > "$failures"
[ $((count % 8)) -eq 2 ] || exit 0
if only_roots; then
  /usr/bin/logger -t elsecall-tailscale-guard "tailscaled does not work (${{state:-no answer}}): restarting it"
  '{launchctl}' kickstart -k "$job" >/dev/null 2>&1
else
  /usr/bin/logger -t elsecall-tailscale-guard "tailscaled does not work (${{state:-no answer}}), but others than root can change /usr/local/bin/tailscaled, so it is not restarted"
fi
exit 0"#,
        only_roots = only_roots(stat)
    )
}

/// A shell function that succeeds while only root can change what launchd starts.
fn only_roots(stat: &str) -> String {
    format!(
        r#"only_roots() {{
  for path in /usr/local /usr/local/bin /usr/local/bin/tailscaled; do
    case "$('{stat}' -f '%u %Sp' "$path" 2>/dev/null)" in
      '0 '[-d]????-??-?) ;;
      *) return 1 ;;
    esac
  done
}}"#
    )
}

/// The LaunchDaemon's configuration.
pub fn configuration() -> Result<Vec<u8>> {
    super::launch_daemon::periodic(LABEL, INTERVAL_SECONDS, check(&MACHINE), &[])
}

/// A root shell script that installs the guard and loads it, replacing an older
/// one. `installed` reads what it prints.
pub fn install_script() -> Result<String> {
    Ok(format!(
        "{}\nif only_roots; then echo {ONLY_ROOTS}; else echo {REPLACEABLE}; fi\n{}",
        only_roots(MACHINE.stat),
        super::launch_daemon::install_script(LABEL, PLIST, &configuration()?),
    ))
}

const ONLY_ROOTS: &str = "only-roots";
const REPLACEABLE: &str = "replaceable";

/// What `install_script`'s output says it found and did.
pub fn installed(stdout: &[u8]) -> Option<TailscaleGuard> {
    let end = stdout.iter().position(|byte| *byte == b'\n')?;
    let (daemon, installed) = stdout.split_at(end);
    Some(TailscaleGuard {
        changed: super::launch_daemon::installed(installed)?,
        can_restart: match std::str::from_utf8(daemon).ok()? {
            ONLY_ROOTS => true,
            REPLACEABLE => false,
            _ => return None,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A Mac made of fake programs that record what restarts the daemon.
    struct Mac(tempfile::TempDir);

    impl Mac {
        fn new() -> Self {
            let mac = Self(tempfile::tempdir().unwrap());
            mac.program(
                "launchctl",
                r#"case "$1" in print) [ -f "$here/loaded" ];; kickstart) echo "$*" >> "$here/restarts";; esac"#,
            );
            mac.program(
                "curl",
                r#"case "$*" in *--unix-socket*) cat "$here/answer" 2>/dev/null;; *) [ -f "$here/web" ];; esac"#,
            );
            mac.program(
                "stat",
                r#"case "$3" in */tailscaled) cat "$here/file";; *) cat "$here/directory";; esac"#,
            );
            mac.set("loaded", "");
            mac.set("web", "");
            mac.set("directory", "0 drwxr-xr-x\n");
            mac.set("file", "0 -rwxr-xr-x\n");
            mac
        }

        fn program(&self, name: &str, body: &str) {
            let path = self.0.path().join(name);
            let here = self.0.path().display();
            std::fs::write(&path, format!("#!/bin/sh\nhere='{here}'\n{body}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        fn set(&self, name: &str, text: &str) {
            std::fs::write(self.0.path().join(name), text).unwrap();
        }

        fn unset(&self, name: &str) {
            let _ = std::fs::remove_file(self.0.path().join(name));
        }

        fn answers(&self, state: &str) {
            // As the daemon prints it, over several lines.
            self.set(
                "answer",
                &format!("{{\n\t\"Version\": \"1.96\",\n\t\"BackendState\": \"{state}\",\n\t\"Self\": {{}}\n}}\n"),
            );
        }

        /// Runs the check `times`, and says how often the daemon was restarted.
        fn restarts_in(&self, times: usize) -> usize {
            self.unset("restarts");
            let path = |name: &str| self.0.path().join(name).display().to_string();
            let script = check(&Machine {
                launchctl: &path("launchctl"),
                curl: &path("curl"),
                stat: &path("stat"),
                failures: &path("failures"),
            });
            for _ in 0..times {
                let ran = std::process::Command::new("/bin/sh")
                    .args(["-c", &script])
                    .output()
                    .unwrap();
                assert!(ran.status.success(), "{ran:?}");
                assert!(ran.stderr.is_empty(), "{ran:?}");
            }
            let calls = std::fs::read_to_string(self.0.path().join("restarts")).unwrap_or_default();
            assert!(
                calls
                    .lines()
                    .all(|call| call == "kickstart -k system/com.tailscale.tailscaled"),
                "{calls}"
            );
            calls.lines().count()
        }
    }

    #[test]
    fn a_daemon_that_works_or_waits_for_a_person_is_left_alone() {
        let mac = Mac::new();
        for state in ["Running", "NeedsLogin", "NeedsMachineAuth", "Stopped"] {
            mac.answers(state);
            assert_eq!(mac.restarts_in(3), 0, "{state}");
        }
    }

    #[test]
    fn a_daemon_that_does_not_answer_is_restarted_on_the_second_check_then_every_eighth() {
        let mac = Mac::new();
        assert_eq!(mac.restarts_in(1), 0);
        assert_eq!(mac.restarts_in(1), 1);
        assert_eq!(mac.restarts_in(7), 0);
        assert_eq!(mac.restarts_in(1), 1);
        // One that hangs while it starts is broken too, and one good answer
        // starts the count over.
        mac.answers("Running");
        assert_eq!(mac.restarts_in(1), 0);
        mac.answers("Starting");
        assert_eq!(mac.restarts_in(1), 0);
        assert_eq!(mac.restarts_in(1), 1);
        // So does an unreadable count.
        mac.set("failures", "x; touch /tmp/x");
        assert_eq!(mac.restarts_in(1), 0);
        assert_eq!(mac.restarts_in(1), 1);
        // And a count from before the Mac restarted.
        mac.set("failures", "00000000-0000-0000-0000-000000000000 1\n");
        assert_eq!(mac.restarts_in(1), 0);
        assert_eq!(mac.restarts_in(1), 1);
    }

    #[test]
    fn installing_says_whether_the_guard_can_restart_the_daemon() {
        let guard = |changed, can_restart| {
            Some(TailscaleGuard {
                changed,
                can_restart,
            })
        };
        assert_eq!(installed(b"only-roots\ninstalled\n"), guard(true, true));
        assert_eq!(installed(b"replaceable\nunchanged\n"), guard(false, false));
        assert_eq!(installed(b"only-roots\n"), None);
        assert_eq!(installed(b"installed\n"), None);
    }

    #[test]
    fn an_outage_is_waited_out_by_a_daemon_that_answers() {
        let mac = Mac::new();
        mac.unset("web");
        for state in ["NoState", "Starting"] {
            mac.answers(state);
            assert_eq!(mac.restarts_in(12), 0, "{state}");
        }
        // One bad check before the outage does not add up with one after it.
        mac.set("web", "");
        assert_eq!(mac.restarts_in(1), 0);
        mac.unset("web");
        assert_eq!(mac.restarts_in(1), 0);
        mac.set("web", "");
        assert_eq!(mac.restarts_in(1), 0);
        assert_eq!(mac.restarts_in(1), 1);
        // One that is gone comes back whether or not there is a network.
        mac.unset("web");
        mac.unset("answer");
        mac.unset("failures");
        assert_eq!(mac.restarts_in(2), 1);
        mac.unset("loaded");
        assert_eq!(mac.restarts_in(12), 0, "somebody unloaded it");
    }

    #[test]
    fn a_daemon_an_account_can_replace_is_never_started() {
        let mac = Mac::new();
        for directory in [
            "501 drwxr-xr-x",
            "0 drwxrwxr-x",
            "0 drwxr-xrwx",
            "0 lrwxr-xr-x",
            "",
        ] {
            mac.set("directory", directory);
            assert_eq!(mac.restarts_in(12), 0, "{directory}");
        }
        mac.set("directory", "0 drwxr-xr-x");
        for file in ["501 -rwxr-xr-x", "0 -rwxrwxr-x", "0 lrwxr-xr-x"] {
            mac.set("file", file);
            assert_eq!(mac.restarts_in(12), 0, "{file}");
        }
        mac.set("file", "0 -rwxr-xr-x");
        assert_eq!(mac.restarts_in(8), 1);
    }

    #[test]
    fn launchd_runs_it_every_two_minutes() {
        let bytes = configuration().unwrap();
        let value = plist::Value::from_reader_xml(&bytes[..]).unwrap();
        let values = value.as_dictionary().unwrap();
        assert_eq!(values["Label"].as_string(), Some(LABEL));
        assert_eq!(values["StartInterval"].as_signed_integer(), Some(120));
        let arguments = values["ProgramArguments"].as_array().unwrap();
        assert_eq!(arguments.len(), 4);
        assert!(install_script().unwrap().contains(PLIST));
    }
}
