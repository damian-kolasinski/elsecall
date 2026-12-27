//! What this member remembers about reaching the others once they are gone.
//!
//! A Mac that restarted with FileVault on is off the tailnet until someone unlocks
//! it, and answers only on its local network. By then nobody can ask it for its
//! address or its SSH host keys, so every member keeps what the others last said
//! over the authenticated channel.
//!
//! The first SSH host keys a member reports stay until the operator has them
//! forgotten. Its service has no more rights than
//! its account, so whoever takes that over could otherwise report a key of their own
//! and be sent the password of whoever unlocks the Mac next.
use crate::fleet::{Fleet, MachineState, PeerStatus};
use crate::lan_address::is_lan;
use elsecall_contract::{
    failure::{Failure, Result},
    scheduling_model::timestamp::Timestamp,
};
use elsecall_host::private_files;
use elsecall_peers::roster::MemberName;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    net::IpAddr,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

/// How often a member asks the others when nothing else does: a laptop that moved
/// to another network is found at its new address after at most this long.
const EVERY: Duration = Duration::from_secs(30 * 60);
/// After a start, so the tailnet and the other members' services are up.
const FIRST: Duration = Duration::from_secs(60);
/// How stale the file may get while only the time changes.
const WRITE_EVERY: Duration = Duration::from_secs(60 * 60);

/// A member as it last described itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastReached {
    pub at: Timestamp,
    /// Its Bonjour name, without `.local`.
    pub local_host_name: Option<String>,
    pub lan_addresses: Vec<IpAddr>,
    /// The SSH host keys it first reported, as OpenSSH writes them (`ssh-ed25519
    /// AAAA…`); empty while it reported none, because Remote Login was never on.
    pub ssh_host_keys: Vec<String>,
    /// It reports none of those keys any more, but others: macOS was installed anew
    /// there, or its account is no longer its owner's.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reports_other_host_keys: bool,
}

impl LastReached {
    fn from_machine(machine: &MachineState, at: Timestamp) -> Self {
        fn field<T: serde::de::DeserializeOwned>(machine: &MachineState, name: &str) -> Option<T> {
            serde_json::from_value(machine.get(name)?.clone()).ok()
        }
        Self {
            at,
            local_host_name: field(machine, "local_host_name"),
            lan_addresses: field::<Vec<IpAddr>>(machine, "lan_addresses")
                .unwrap_or_default()
                .into_iter()
                .filter(|address| is_lan(*address))
                .collect(),
            ssh_host_keys: field(machine, "ssh_host_keys").unwrap_or_default(),
            reports_other_host_keys: false,
        }
    }

    /// These details over what was known before: the first host keys stay, and so do
    /// addresses while it reports none.
    fn over(mut self, known: Self) -> Self {
        if !known.ssh_host_keys.is_empty() {
            let reported = &self.ssh_host_keys;
            self.reports_other_host_keys = !reported.is_empty()
                && !reported.iter().any(|key| known.ssh_host_keys.contains(key));
            self.ssh_host_keys = known.ssh_host_keys;
        }
        if self.lan_addresses.is_empty() {
            self.lan_addresses = known.lan_addresses;
        }
        self.local_host_name = self.local_host_name.or(known.local_host_name);
        self
    }

    fn says_the_same_as(&self, other: &Self) -> bool {
        Self {
            at: self.at,
            ..other.clone()
        } == *self
    }
}

/// By name, and for good: any member can hand out a roster that drops another or
/// gives its name to a new member key, which must not make this one accept new host
/// keys for that name. Only the operator does, with `forget`.
type Members = BTreeMap<MemberName, LastReached>;

/// More names than a fleet ever has; past them new ones are not remembered.
const MOST: usize = 256;

/// The record in Elsecall's state directory. It only helps to find a member again,
/// so one that cannot be read or written is started over, not reported.
pub(crate) struct Store {
    path: PathBuf,
    members: Mutex<Kept>,
}

struct Kept {
    members: Members,
    /// When the file last took all of it; `None` while it lacks something.
    written: Option<Timestamp>,
}

impl Store {
    pub(crate) fn open(path: PathBuf) -> Self {
        let members: Members = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self {
            path,
            members: Mutex::new(Kept {
                members,
                written: None,
            }),
        }
    }

    pub(crate) fn of(&self, member: &MemberName) -> Option<LastReached> {
        self.kept().members.get(member).cloned()
    }

    /// Forgets everything about `member`, so the host keys it reports next are
    /// remembered. Whether there was anything.
    pub(crate) fn forget(&self, member: &MemberName) -> Result<bool> {
        let mut kept = self.kept();
        let Some(known) = kept.members.remove(member) else {
            return Ok(false);
        };
        if let Err(error) = self.write(&kept.members) {
            kept.members.insert(member.clone(), known);
            return Err(Failure::io("Forget how the member was reached", error));
        }
        Ok(true)
    }

    /// Records what the members that were asked at `asked` answered.
    pub(crate) fn record<'a>(
        &self,
        answered: impl Iterator<Item = (&'a MemberName, &'a PeerStatus)>,
        asked: Timestamp,
    ) {
        let reached = answered.filter_map(|(name, status)| {
            let machine = status.machine.as_ref()?;
            Some((name.clone(), LastReached::from_machine(machine, asked)))
        });
        self.keep(reached, Timestamp::now());
    }

    fn keep(&self, reached: impl Iterator<Item = (MemberName, LastReached)>, now: Timestamp) {
        let mut kept = self.kept();
        let mut news = false;
        for (name, details) in reached {
            let room = kept.members.len() < MOST;
            match kept.members.get_mut(&name) {
                // Two views of the fleet can overlap; the later one asked wins. A
                // time still to come is from before the clock was set back.
                Some(known) if known.at > details.at && known.at <= now => (),
                Some(known) => {
                    let details = details.over(known.clone());
                    news |= !known.says_the_same_as(&details);
                    *known = details;
                }
                None if room => {
                    news = true;
                    kept.members.insert(name, details);
                }
                None => (),
            }
        }
        if news {
            kept.written = None;
        }
        let due = kept
            .written
            .is_none_or(|written| now.since(written) >= WRITE_EVERY);
        if due && self.write(&kept.members).is_ok() {
            kept.written = Some(now);
        }
    }

    fn write(&self, members: &Members) -> std::io::Result<()> {
        let bytes = serde_json::to_vec_pretty(members).expect("serializable details");
        private_files::replace_synced(&self.path, &bytes)
    }

    fn kept(&self) -> std::sync::MutexGuard<'_, Kept> {
        self.members.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Forgets how `member` was last reached, so the SSH host keys it reports next are
/// the ones `fleet unlock` trusts. For the operator on this Mac alone.
pub(crate) fn forget_host_keys(fleet: &Fleet, member: &MemberName) -> Result<serde_json::Value> {
    let forgotten = match fleet.last_reached() {
        Some(store) => store.forget(member)?,
        None => false,
    };
    Ok(serde_json::json!({ "member": member, "forgotten": forgotten }))
}

/// Keeps in `path` how the other members were last reached. It asks them now and
/// then, so there is an answer even where nobody looks at the fleet. Runs until the
/// returned task is aborted.
pub fn follow(fleet: Arc<Fleet>, path: PathBuf) -> tokio::task::AbortHandle {
    fleet.remember_in(Store::open(path));
    tokio::spawn(async move {
        tokio::time::sleep(FIRST).await;
        loop {
            crate::fleet_view::look(&fleet).await;
            tokio::time::sleep(EVERY).await;
        }
    })
    .abort_handle()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(minutes: u64) -> Timestamp {
        Timestamp::from_millis(1_800_000_000_000).after(Duration::from_secs(minutes * 60))
    }

    fn mini() -> MemberName {
        "mac-mini".parse().unwrap()
    }

    fn details(address: &str, now: Timestamp) -> LastReached {
        LastReached {
            at: now,
            local_host_name: Some("Mac-mini".into()),
            lan_addresses: vec![address.parse().unwrap()],
            ssh_host_keys: vec!["ssh-ed25519 AAAA".into()],
            reports_other_host_keys: false,
        }
    }

    /// `mac-mini` answers from `address` when asked at `minutes`.
    fn answers(address: &str, minutes: u64) -> impl Iterator<Item = (MemberName, LastReached)> {
        [(mini(), details(address, at(minutes)))].into_iter()
    }

    #[test]
    fn details_outlive_the_service_until_the_operator_forgets_them() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("last-reached.json");
        let file = || Store::open(path.clone()).of(&mini());
        let store = Store::open(path.clone());
        assert_eq!(store.of(&mini()), None);
        store.keep(answers("10.0.0.7", 0), at(0));
        // A member that does not answer, or left the roster, keeps what it last said.
        store.keep(std::iter::empty(), at(1));
        assert_eq!(file(), Some(details("10.0.0.7", at(0))));

        // Only the time changed: memory has it, the file follows within the hour.
        store.keep(answers("10.0.0.7", 5), at(5));
        assert_eq!(store.of(&mini()).unwrap().at, at(5));
        assert_eq!(file().unwrap().at, at(0));
        store.keep(answers("10.0.0.7", 70), at(70));
        assert_eq!(file().unwrap().at, at(70));
        // A new address is written at once.
        store.keep(answers("10.0.0.9", 71), at(71));
        assert_eq!(file(), Some(details("10.0.0.9", at(71))));
        // An answer to an earlier question, which took longer, changes nothing.
        store.keep(answers("10.0.0.7", 70), at(72));
        assert_eq!(store.of(&mini()), Some(details("10.0.0.9", at(71))));
        // One from after the clock was set back does.
        store.keep(answers("10.0.0.7", 30), at(30));
        assert_eq!(store.of(&mini()), Some(details("10.0.0.7", at(30))));

        assert!(store.forget(&mini()).unwrap());
        assert!(!store.forget(&mini()).unwrap());
        assert_eq!((store.of(&mini()), file()), (None, None));

        // A damaged file is started over.
        std::fs::write(&path, "{").unwrap();
        assert_eq!(file(), None);
    }

    #[test]
    fn a_write_that_failed_is_made_up_for_at_the_next_look() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("later/last-reached.json");
        let store = Store::open(path.clone());
        store.keep(answers("10.0.0.7", 0), at(0));
        assert!(!path.exists());
        assert!(store.forget(&mini()).is_err());
        assert!(store.of(&mini()).is_some(), "the file still would have it");
        std::fs::create_dir(path.parent().unwrap()).unwrap();
        store.keep(answers("10.0.0.7", 1), at(1));
        assert!(Store::open(path).of(&mini()).is_some());
    }

    #[test]
    fn the_first_host_keys_stay_whatever_the_member_says_later() {
        let known = details("10.0.0.7", at(0));
        let says = |keys: &[&str], addresses: &[&str]| LastReached {
            at: at(1),
            local_host_name: None,
            lan_addresses: addresses.iter().map(|a| a.parse().unwrap()).collect(),
            ssh_host_keys: keys.iter().map(|key| (*key).to_owned()).collect(),
            reports_other_host_keys: false,
        };
        // Another key, more keys, or none, as from an older build.
        for (keys, others) in [
            (&["ssh-ed25519 BBBB"][..], true),
            (&["ssh-ed25519 AAAA", "ssh-rsa BBBB"], false),
            (&[], false),
        ] {
            let now = says(keys, &["10.0.0.9"]).over(known.clone());
            assert_eq!(now.ssh_host_keys, ["ssh-ed25519 AAAA"]);
            assert_eq!(now.reports_other_host_keys, others, "{keys:?}");
            assert_eq!(now.lan_addresses, says(&[], &["10.0.0.9"]).lan_addresses);
            assert_eq!(now.at, at(1));
            // It goes away once the member reports a known key again.
            let again = says(&["ssh-ed25519 AAAA"], &[]).over(now);
            assert!(!again.reports_other_host_keys);
        }
        // One that is on no local network now is still looked for where it was.
        let away = says(&[], &[]).over(known.clone());
        assert_eq!(away.lan_addresses, known.lan_addresses);
        // Remote Login turned on later.
        let first = says(&["ssh-ed25519 BBBB"], &[]).over(says(&[], &[]));
        assert_eq!(first.ssh_host_keys, ["ssh-ed25519 BBBB"]);
        assert!(!first.reports_other_host_keys);
    }

    #[test]
    fn a_member_from_before_the_host_keys_were_reported_has_none() {
        let machine = serde_json::json!({
            "hostname": "Mac-mini.local",
            "lan_addresses": ["192.168.1.20", "127.0.0.1", "100.64.0.7"],
        });
        let known = LastReached::from_machine(machine.as_object().unwrap(), at(0));
        assert_eq!(known.lan_addresses.len(), 1);
        assert_eq!(known.local_host_name, None);
        assert!(known.ssh_host_keys.is_empty());
    }
}
