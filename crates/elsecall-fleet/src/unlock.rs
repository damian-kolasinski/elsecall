//! Unlocking a member that restarted with FileVault on, from another Mac on its
//! network.
//!
//! Until an account's password unlocks its data volume, such a Mac runs none of its
//! own services: no Tailscale, no Elsecall. From macOS 26, on Apple silicon and with
//! Remote Login on, its SSH server already runs, and a password it accepts unlocks
//! the volume. The member is reached where it last said it was, and the password goes
//! only to a Mac that proves it holds one of the SSH host keys the member reported.
use crate::last_reached::LastReached;
use elsecall_contract::failure::{Failure, Result};
use elsecall_host::client;
use elsecall_peers::roster::MemberName;
use serde::{Deserialize, Serialize};
use std::{path::Path, time::Duration};

const SERVICE_TIMEOUT: Duration = Duration::from_secs(15);
/// How often the member is asked for while it starts.
const ASK_EVERY: Duration = Duration::from_secs(3);
/// How long a Mac that is already unlocked gets: it may just be starting.
const ALREADY_UNLOCKED: Duration = Duration::from_secs(60);

/// What became of the password at one host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attempt {
    /// The Mac proved it is the member and was given the password.
    Offered(Answer),
    /// The password never left this Mac.
    Missed(Missed),
}

/// What the member did with the password.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Unlocked,
    /// It hung up without a word, as it may when its services restart sooner than it
    /// can answer.
    HungUp,
    /// It was not locked.
    NotLocked,
    Refused {
        locked: bool,
    },
    /// Too many passwords were wrong lately, so it takes none for now.
    TooManyWrong,
}

/// Why the password was not offered, the one that explains most last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Missed {
    /// Nothing answered.
    Nobody,
    /// What answered does not hold the member's host key.
    AnotherMac,
    /// Its SSH server takes no passwords, which a locked Mac's always does.
    TakesNoPassword,
}

/// A Mac that may be locked, reached at an address on the local network.
///
/// Used through generics within one task, never as a trait object.
#[allow(async_fn_in_trait)]
pub trait LockedMac {
    /// Offers the password for `account` to the Mac at `host` once, and only if it
    /// proves that it holds one of `host_keys`.
    async fn unlock(&mut self, host: &str, account: &str, host_keys: &[String]) -> Result<Attempt>;
}

/// What the operator asked for.
pub struct Request {
    pub member: MemberName,
    /// An account whose password unlocks FileVault there.
    pub account: String,
    /// Where to reach it, instead of where it last was.
    pub host: Option<String>,
    /// How long it may take to answer as a member again.
    pub wait: Duration,
}

/// What the operator hears meanwhile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Trying { host: String },
    Answered { answer: Answer },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// It answered as a member before anything was tried.
    AlreadyReachable,
    /// The password unlocked it, and it answers as a member again.
    Unlocked,
    /// It was not locked; it only had to start, and answers as a member again.
    NotLocked,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub member: MemberName,
    pub outcome: Outcome,
    /// Where it was reached; absent when nothing was tried.
    pub host: Option<String>,
}

#[derive(Deserialize)]
struct View {
    members: Vec<Viewed>,
}
#[derive(Deserialize)]
struct Viewed {
    name: String,
    reachability: String,
    this_member: bool,
    #[serde(default)]
    last_reached: Option<LastReached>,
}

impl Viewed {
    fn reachable(&self) -> bool {
        self.reachability == "reachable"
    }
}

/// Unlocks the member through the service at `socket`, which knows where it was,
/// and waits until it answers as a member again.
pub async fn unlock(
    mac: &mut impl LockedMac,
    socket: &Path,
    request: &Request,
    mut progress: impl FnMut(Event),
) -> Result<Report> {
    let name = &request.member;
    let member = viewed(socket, name).await?;
    if member.this_member {
        return Err(Failure::new(
            "cannot_unlock_self",
            "This Mac runs the command, so it is not locked.",
            "Name another member; elsecall fleet lists them.",
        ));
    }
    let report = |outcome, host| Report {
        member: name.clone(),
        outcome,
        host,
    };
    if member.reachable() {
        return Ok(report(Outcome::AlreadyReachable, None));
    }
    let known = member.last_reached.ok_or_else(|| never_reached(name))?;
    if known.ssh_host_keys.is_empty() {
        return Err(no_host_keys(name));
    }
    let hosts = match &request.host {
        Some(host) => vec![host.clone()],
        None => hosts(&known),
    };
    let (host, answer) = offer(mac, &hosts, &known, request, &mut progress).await?;
    progress(Event::Answered { answer });
    let (outcome, wait) = match answer {
        Answer::Unlocked | Answer::HungUp => (Outcome::Unlocked, request.wait),
        Answer::NotLocked => (Outcome::NotLocked, request.wait.min(ALREADY_UNLOCKED)),
        Answer::Refused { locked } => {
            return Err(refused(name, &host, &request.account, locked));
        }
        Answer::TooManyWrong => return Err(too_many_wrong(name, &request.account)),
    };
    if !returns(socket, name, wait).await {
        return Err(still_gone(name, &host, answer, wait));
    }
    Ok(report(outcome, Some(host)))
}

/// Tries each host in turn until the member itself was given the password.
async fn offer(
    mac: &mut impl LockedMac,
    hosts: &[String],
    known: &LastReached,
    request: &Request,
    progress: &mut impl FnMut(Event),
) -> Result<(String, Answer)> {
    let mut best = Missed::Nobody;
    for host in hosts {
        progress(Event::Trying { host: host.clone() });
        match mac
            .unlock(host, &request.account, &known.ssh_host_keys)
            .await?
        {
            Attempt::Offered(answer) => return Ok((host.clone(), answer)),
            // An address can belong to another Mac by now; the next may be right.
            Attempt::Missed(why) => best = best.max(why),
        }
    }
    Err(missed(&request.member, hosts, best))
}

/// Where to look for it: its addresses, IPv4 first, then its Bonjour name, which
/// finds it when its router gave it another address.
fn hosts(known: &LastReached) -> Vec<String> {
    let mut addresses = known.lan_addresses.clone();
    addresses.sort_by_key(|address| address.is_ipv6());
    addresses
        .iter()
        .map(ToString::to_string)
        .chain(
            known
                .local_host_name
                .as_ref()
                .map(|name| format!("{name}.local")),
        )
        .collect()
}

async fn viewed(socket: &Path, name: &MemberName) -> Result<Viewed> {
    let view: View = client::get_large_within(socket, "/v1/fleet", SERVICE_TIMEOUT).await?;
    view.members
        .into_iter()
        .find(|member| member.name == name.as_str())
        .ok_or_else(|| {
            Failure::new(
                "not_a_member",
                format!("{name} is not a member of this fleet."),
                "elsecall fleet lists the members.",
            )
        })
}

/// Whether the member answers within `wait`. The local service may miss a beat
/// while the network changes; only the deadline ends the wait.
async fn returns(socket: &Path, name: &MemberName, wait: Duration) -> bool {
    tokio::time::timeout(wait, async {
        while !viewed(socket, name)
            .await
            .is_ok_and(|member| member.reachable())
        {
            tokio::time::sleep(ASK_EVERY).await;
        }
    })
    .await
    .is_ok()
}

fn never_reached(name: &MemberName) -> Failure {
    Failure::new(
        "member_never_reached",
        format!("This Mac has not reached {name} yet, so it does not know its SSH host key."),
        format!(
            "Run this on another member, or unlock {name} at its keyboard; every member remembers the others once it has reached them."
        ),
    )
}

fn no_host_keys(name: &MemberName) -> Failure {
    Failure::new(
        "member_host_key_unknown",
        format!(
            "{name} reported no SSH host key when it was last reached: Remote Login was never on there, or it ran an older Elsecall. The password is not sent to a Mac that cannot prove it is {name}."
        ),
        format!(
            "Unlock {name} at its keyboard, then turn on Remote Login there (System Settings > General > Sharing) for the next time."
        ),
    )
}

fn refused(name: &MemberName, host: &str, account: &str, locked: bool) -> Failure {
    let state = if locked { "locked" } else { "not locked" };
    Failure::new(
        "ssh_password_refused",
        format!("{name}, at {host}, is {state} and refused the password for {account}."),
        "Check the account's short name and password; only an account that may unlock FileVault there can do this. Wrong passwords add up until macOS refuses the account for a while.",
    )
}

fn too_many_wrong(name: &MemberName, account: &str) -> Failure {
    Failure::new(
        "account_temporarily_locked",
        format!("{name} takes no password for {account} for now: too many were wrong."),
        "Wait a few minutes, then run the command again with the right password.",
    )
}

fn missed(name: &MemberName, hosts: &[String], why: Missed) -> Failure {
    let at = hosts.join(", ");
    match why {
        Missed::Nobody => not_answering(name, hosts),
        Missed::AnotherMac => Failure::new(
            "host_key_changed",
            format!(
                "What answers SSH at {at} does not hold the host key {name} first reported, so it was not given the password."
            ),
            format!(
                "Another machine may have its address now: pass the right one with --host. If the keys of {name} really changed, unlock it at its keyboard, then run elsecall fleet forget-host-keys {name} here to trust the new ones."
            ),
        ),
        Missed::TakesNoPassword => Failure::new(
            "member_takes_no_password",
            format!(
                "What answers SSH at {at} takes no passwords, so it was not given one. A locked Mac always takes them, so {name} is probably running."
            ),
            "Sign in to it with your SSH key, or at its screen, and check Tailscale and elsecall service status there.",
        ),
    }
}

fn not_answering(name: &MemberName, hosts: &[String]) -> Failure {
    let tried = if hosts.is_empty() {
        "it reported no address on a local network".to_owned()
    } else {
        format!("nothing answered SSH at {}", hosts.join(", "))
    };
    Failure::new(
        "member_not_answering",
        format!("{name} could not be found: {tried}."),
        "Check that it is switched on and that this Mac is on the same local network, or pass its address with --host. A Mac answers while locked only with Remote Login on, Apple silicon and macOS 26 or later, and most reliably over Ethernet. If macOS Local Network privacy blocks this process, run the command from Terminal or over SSH.",
    )
}

/// The member was given the password, but does not answer as a member.
fn still_gone(name: &MemberName, host: &str, answer: Answer, wait: Duration) -> Failure {
    let waited = wait.as_secs();
    let after = format!(
        "Its service starts by itself only if it runs in the background session and starts at boot; otherwise someone has to sign in there. Look again with elsecall fleet, or sign in with ssh to {host}."
    );
    match answer {
        Answer::NotLocked => Failure::new(
            "member_not_locked",
            format!(
                "{name} is running and not locked, but Elsecall there does not answer this Mac."
            ),
            format!("Tailscale or Elsecall is not running there. {after}"),
        ),
        Answer::HungUp => Failure::new(
            "member_unlock_unconfirmed",
            format!(
                "{name} hung up after the password without saying whether it is unlocked, and did not answer as a member within {waited} s."
            ),
            format!("Look again with elsecall fleet in a few minutes. {after}"),
        ),
        _ => Failure::new(
            "member_unlocked_not_back",
            format!("{name} is unlocked, but did not answer as a member within {waited} s."),
            after,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use elsecall_contract::scheduling_model::timestamp::Timestamp;

    fn known() -> LastReached {
        LastReached {
            at: Timestamp::from_millis(0),
            local_host_name: Some("Mac-mini".into()),
            lan_addresses: ["fdf1::7", "10.0.0.7", "192.168.1.7"]
                .map(|address| address.parse().unwrap())
                .into(),
            ssh_host_keys: vec!["ssh-ed25519 AAAA".into()],
            reports_other_host_keys: false,
        }
    }

    fn request() -> Request {
        Request {
            member: "mac-mini".parse().unwrap(),
            account: "me".into(),
            host: None,
            wait: Duration::from_secs(1),
        }
    }

    /// Answers each host in turn.
    struct Answers(Vec<Attempt>);
    impl LockedMac for Answers {
        async fn unlock(&mut self, _: &str, _: &str, keys: &[String]) -> Result<Attempt> {
            assert_eq!(keys, known().ssh_host_keys);
            Ok(self.0.remove(0))
        }
    }

    /// Where the search ended, and how many hosts it tried.
    async fn offered(
        attempts: &[Attempt],
    ) -> (std::result::Result<(String, Answer), String>, usize) {
        let mut mac = Answers(attempts.to_vec());
        let known = known();
        let result = offer(&mut mac, &hosts(&known), &known, &request(), &mut |_| ()).await;
        (
            result.map_err(|failure| failure.code),
            attempts.len() - mac.0.len(),
        )
    }

    #[test]
    fn it_is_looked_for_at_its_addresses_then_by_name() {
        assert_eq!(
            hosts(&known()),
            ["10.0.0.7", "192.168.1.7", "fdf1::7", "Mac-mini.local"]
        );
    }

    #[tokio::test]
    async fn the_search_ends_where_the_password_went() {
        use Attempt::{Missed as No, Offered};
        use Missed::*;
        for answer in [
            Answer::Unlocked,
            Answer::HungUp,
            Answer::NotLocked,
            Answer::Refused { locked: true },
            Answer::TooManyWrong,
        ] {
            assert_eq!(
                offered(&[No(Nobody), No(AnotherMac), Offered(answer), No(Nobody)]).await,
                (Ok(("fdf1::7".into(), answer)), 3),
                "never offered twice"
            );
        }
        for (attempts, code) in [
            ([Nobody; 4], "member_not_answering"),
            ([Nobody, AnotherMac, Nobody, Nobody], "host_key_changed"),
            (
                [AnotherMac, TakesNoPassword, AnotherMac, Nobody],
                "member_takes_no_password",
            ),
        ] {
            assert_eq!(offered(&attempts.map(No)).await, (Err(code.into()), 4));
        }
    }
}
