#![cfg(target_os = "macos")]
//! Unlocking a member that restarted with FileVault on: the flow with real member
//! services and a stand-in for the locked Mac, then the SSH adapter against a real
//! OpenSSH server that greets as a locked Mac's does.
use crate::members;
use elsecall_contract::failure::Result;
use elsecall_fleet::unlock::{Answer, Attempt, LockedMac, Missed, Outcome, Request, unlock};
use elsecall_host::paths::Paths;
use elsecall_macos::openssh_mac::unlock::OpensshLockedMac;
use members::{TestMember, enrol, free_port};
use std::{
    path::Path,
    process::{Child, Stdio},
    time::Duration,
};
use zeroize::Zeroizing;

const KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIexample";

fn request(wait: Duration) -> Request {
    Request {
        member: "bravo".parse().unwrap(),
        account: "me".into(),
        host: None,
        wait,
    }
}

/// A Mac that starts its Elsecall once a password arrives.
struct Locked<'a> {
    member: &'a mut TestMember,
    answer: Answer,
    offers: Vec<(String, Vec<String>)>,
}
impl LockedMac for Locked<'_> {
    async fn unlock(&mut self, host: &str, account: &str, host_keys: &[String]) -> Result<Attempt> {
        assert_eq!(account, "me");
        self.offers.push((host.into(), host_keys.into()));
        if self.answer == Answer::Unlocked {
            self.member.restart();
        }
        Ok(Attempt::Offered(self.answer))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_member_is_unlocked_where_it_last_was_and_waited_for() {
    let mut a = TestMember::start("alpha");
    let mut b = TestMember::start("bravo");
    let mut c = TestMember::start("charlie");
    enrol(&a, &b);
    enrol(&a, &c);
    let socket = Paths::for_home(a.home()).unwrap().socket();
    assert_eq!(
        a.view_of("bravo")["last_reached"],
        serde_json::Value::Null,
        "it is reachable"
    );
    let record = Paths::for_home(a.home()).unwrap().members_last_reached();
    let text = std::fs::read_to_string(&record).unwrap();
    assert!(!text.contains("alpha"), "not itself");

    // What the members of this test report depends on the Mac it runs on, so the
    // record gets known details while alpha is down.
    a.stop();
    let mut known: serde_json::Value = serde_json::from_str(&text).unwrap();
    let bravo = &mut known["bravo"];
    bravo["lan_addresses"] = serde_json::json!(["10.0.0.7"]);
    bravo["ssh_host_keys"] = serde_json::json!([KEY]);
    known["charlie"]["ssh_host_keys"] = serde_json::json!([]);
    std::fs::write(&record, known.to_string()).unwrap();
    b.stop();
    c.stop();
    a.restart();

    let gone = a.view_of("bravo");
    assert_eq!(gone["reachability"], "unreachable");
    assert_eq!(
        gone["last_reached"]["ssh_host_keys"],
        serde_json::json!([KEY])
    );

    // A Mac that never proved who it is gets no password.
    let mut mac = Locked {
        member: &mut c,
        answer: Answer::Unlocked,
        offers: Vec::new(),
    };
    let mut charlie = request(Duration::from_secs(1));
    charlie.member = "charlie".parse().unwrap();
    charlie.host = Some("10.0.0.8".into());
    let refused = unlock(&mut mac, &socket, &charlie, |_| ()).await;
    assert_eq!(refused.unwrap_err().code, "member_host_key_unknown");
    assert!(mac.offers.is_empty());

    // A running Mac whose Elsecall does not answer is not called locked.
    let mut mac = Locked {
        member: &mut b,
        answer: Answer::NotLocked,
        offers: Vec::new(),
    };
    let wait = request(Duration::from_secs(1));
    let refused = unlock(&mut mac, &socket, &wait, |_| ()).await;
    assert_eq!(refused.unwrap_err().code, "member_not_locked");

    // A refused password ends it at once.
    mac.answer = Answer::Refused { locked: true };
    let refused = unlock(&mut mac, &socket, &wait, |_| ()).await;
    assert_eq!(refused.unwrap_err().code, "ssh_password_refused");

    mac.answer = Answer::Unlocked;
    mac.offers.clear();
    let wait = request(crate::processes::WAIT);
    let report = unlock(&mut mac, &socket, &wait, |_| ()).await.unwrap();
    assert_eq!(report.outcome, Outcome::Unlocked);
    assert_eq!(report.host.as_deref(), Some("10.0.0.7"));
    assert_eq!(mac.offers, [("10.0.0.7".into(), vec![KEY.to_owned()])]);

    // Bravo's own host keys, whatever this Mac has, are not the ones on record, which
    // stay until the operator has them forgotten.
    let stored = || {
        let text = std::fs::read_to_string(&record).unwrap();
        serde_json::from_str::<serde_json::Value>(&text).unwrap()["bravo"]["ssh_host_keys"].clone()
    };
    assert_eq!(stored(), serde_json::json!([KEY]));
    let own_keys = &a.view_of("bravo")["status"]["machine"]["ssh_host_keys"];
    let flagged = &a.view_of("bravo")["last_reached"]["reports_other_host_keys"];
    assert_eq!(flagged == true, own_keys != &serde_json::json!([]));
    let forgotten = a.ok(&["fleet", "forget-host-keys", "bravo"]);
    assert_eq!(forgotten["forgotten"], true);
    assert_eq!(a.view_of("bravo")["last_reached"], serde_json::Value::Null);
    assert_eq!(&stored(), own_keys);

    // It answers now, so nothing is tried again.
    let report = unlock(&mut mac, &socket, &wait, |_| ()).await.unwrap();
    assert_eq!(report.outcome, Outcome::AlreadyReachable);
    assert_eq!(mac.offers.len(), 1);
    let mut own = request(Duration::from_secs(1));
    own.member = "alpha".parse().unwrap();
    let refused = unlock(&mut mac, &socket, &own, |_| ()).await;
    assert_eq!(refused.unwrap_err().code, "cannot_unlock_self");
}

/// The greeting macOS's own server shows while the data volume is locked.
const BANNER: &str = "This system is locked. To unlock it, use a local\naccount name and password. Once successfully\nunlocked, you will be able to connect normally.\n";

/// How a server signs accounts in. `Pam` is what macOS sets up: both password
/// methods, so one ssh run could offer the password twice.
#[derive(Clone, Copy)]
enum SignIn {
    Pam,
    PasswordOnly,
    KeysOnly,
}

/// An OpenSSH server of this user on loopback. Without root it accepts no password.
struct Server {
    directory: tempfile::TempDir,
    process: Child,
    port: u16,
}
impl Server {
    fn start(sign_in: SignIn, greeting: Option<&str>) -> Self {
        let directory = tempfile::Builder::new()
            .prefix("ec-sshd-")
            .tempdir_in("/tmp")
            .unwrap();
        let at = |name: &str| directory.path().join(name).display().to_string();
        host_key(Path::new(&at("key")));
        let port = free_port();
        let (pam, interactive, password) = match sign_in {
            SignIn::Pam => ("yes", "yes", "yes"),
            SignIn::PasswordOnly => ("no", "no", "yes"),
            SignIn::KeysOnly => ("no", "no", "no"),
        };
        let mut configuration = format!(
            "Port {port}\nListenAddress 127.0.0.1\nHostKey {}\nPidFile none\nUsePAM {pam}\nKbdInteractiveAuthentication {interactive}\nPasswordAuthentication {password}\n",
            at("key")
        );
        if let Some(greeting) = greeting {
            std::fs::write(at("greeting"), greeting).unwrap();
            configuration.push_str(&format!("Banner {}\n", at("greeting")));
        }
        std::fs::write(at("configuration"), configuration).unwrap();
        let log = std::fs::File::create(at("log")).unwrap();
        let process = std::process::Command::new("/usr/sbin/sshd")
            .args(["-D", "-e", "-f", &at("configuration")])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap();
        let server = Self {
            directory,
            process,
            port,
        };
        let deadline = std::time::Instant::now() + crate::processes::WAIT;
        while !server.log().contains("Server listening") {
            assert!(std::time::Instant::now() < deadline, "{}", server.log());
            std::thread::sleep(Duration::from_millis(20));
        }
        server
    }

    fn key(&self) -> String {
        public(&self.directory.path().join("key"))
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.directory.path().join("log")).unwrap()
    }

    /// The passwords it was given, all of them wrong to it.
    fn passwords(&self) -> usize {
        self.log().matches("Failed ").count()
    }

    fn stop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

fn host_key(path: &Path) {
    let made = std::process::Command::new("/usr/bin/ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C", "", "-f"])
        .arg(path)
        .status()
        .unwrap();
    assert!(made.success());
}

fn public(key: &Path) -> String {
    let text = std::fs::read_to_string(key.with_extension("pub")).unwrap();
    text.trim().to_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_password_reaches_only_a_mac_with_a_known_host_key_and_once() {
    let offer = async |server: &Server, keys: &[String]| {
        OpensshLockedMac::at_port(
            Zeroizing::new("wrong".into()),
            env!("CARGO_BIN_EXE_elsecall").into(),
            server.port,
        )
        // No Mac has this account, so no real one is locked out by the test.
        .unlock("127.0.0.1", "ec-no-such-account", keys)
        .await
        .unwrap()
    };
    let mut locked = Server::start(SignIn::Pam, Some(BANNER));
    let other = tempfile::tempdir().unwrap();
    host_key(&other.path().join("other"));
    let other = public(&other.path().join("other"));

    // Another machine at the address, a key that is not one, or no key at all.
    for keys in [
        vec![other.clone()],
        vec![format!("{}\n* {}", other, locked.key())],
        Vec::new(),
    ] {
        assert_eq!(
            offer(&locked, &keys).await,
            Attempt::Missed(Missed::AnotherMac)
        );
    }
    assert_eq!(locked.passwords(), 0, "{}", locked.log());

    // The Mac itself is given the password once, whichever ways it takes one.
    let refused = Attempt::Offered(Answer::Refused { locked: true });
    assert_eq!(
        offer(&locked, &[other.clone(), locked.key()]).await,
        refused
    );
    assert_eq!(locked.passwords(), 1, "{}", locked.log());

    let running = Server::start(SignIn::PasswordOnly, None);
    let refused = Attempt::Offered(Answer::Refused { locked: false });
    assert_eq!(offer(&running, &[running.key()]).await, refused);
    assert_eq!(running.passwords(), 1, "{}", running.log());

    let keys_only = Server::start(SignIn::KeysOnly, None);
    assert_eq!(
        offer(&keys_only, &[keys_only.key()]).await,
        Attempt::Missed(Missed::TakesNoPassword)
    );

    locked.stop();
    assert_eq!(
        offer(&locked, &[other]).await,
        Attempt::Missed(Missed::Nobody)
    );
}
