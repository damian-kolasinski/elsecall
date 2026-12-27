//! Old copies of the same thing that add up: several process families with one
//! name, each up for a day or more, that together hold much of the machine's
//! memory. No single process of theirs stands out, so nothing else would warn.
//! Pure.
//!
//! A family is a process launchd started, or adopted, with everything below it: an
//! app with its helpers, or a simulator with the hundred processes it boots. An app
//! has one family however many helpers it starts, so several old ones of a name are
//! usually what earlier work left running. The exception is Apple's own services,
//! which launchd runs on an app's behalf, one for each Safari tab for example: they
//! end with the app and are nobody's to quit, so they are left out. Measured on two
//! Macs in use, only simulators came anywhere near the threshold; no other name with
//! several old families held 3% of the memory.
//!
//! Only this user's families count. Another user's memory reads as resident sizes,
//! which count shared pages once per process, so hundreds of small ones would add up
//! to more than they hold.
//!
//! Who started them does not matter, unlike for the other concerns: what a granted
//! run left behind a day ago serves no run any more, and is just as much in the way.
//! Only families with a process of Elsecall's own that runs now are left out.
use crate::outside_pressure::{
    attribution::SYSTEM,
    sampling::{Owner, Usage},
    trend::{Round, streak_start, window},
    warning::{Concern, Warning},
};
use elsecall_contract::scheduling_model::timestamp::Timestamp;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    time::Duration,
};

/// How long a family has run before it counts as old: work someone still has going
/// is usually from today.
const OLD: Duration = Duration::from_secs(24 * 60 * 60);

/// Old copies warn when at least this many…
const COPIES: u32 = 2;
/// …together held at least this share of the machine's memory…
pub const SHARE: f64 = 0.15;
/// …in the last round and at least this share of this window's: one that caught a
/// family between two processes does not start the hour over.
const STEADY: f64 = 0.9;
pub const FOR: Duration = Duration::from_secs(60 * 60);

/// What the names of the services macOS runs for apps start with.
const APPLE_SERVICE: &str = "com.apple.";

/// Rounds keep only copies that hold this much together.
const CANDIDATE_BYTES: u64 = 1 << 30;

/// This user's old families of one name, as one round saw them.
#[derive(Clone, Debug, PartialEq)]
pub struct OldCopies {
    pub name: String,
    pub copies: u32,
    /// What all their processes hold.
    pub memory_bytes: u64,
    /// The first process of the oldest.
    pub pid: u32,
    pub started: Timestamp,
}

/// The old copies in `usage` worth keeping in a round. `own_roots` are the service
/// and the holders of active grants.
pub(crate) fn old_copies(usage: &[Usage], own_roots: &[u32]) -> Vec<OldCopies> {
    let by_pid: HashMap<u32, &Usage> = usage.iter().map(|u| (u.process.pid, u)).collect();
    let first_of = |pid: u32| {
        let mut first = pid;
        // A PID reused between two reads of the table could close a circle.
        for _ in 0..by_pid.len() {
            match by_pid.get(&first).map(|u| u.process.parent) {
                Some(parent) if !SYSTEM.contains(&parent) && by_pid.contains_key(&parent) => {
                    first = parent;
                }
                _ => break,
            }
        }
        first
    };
    let own: HashSet<u32> = own_roots.iter().map(|root| first_of(*root)).collect();
    let mut held: HashMap<u32, u64> = HashMap::new();
    for u in usage.iter().filter(|u| !SYSTEM.contains(&u.process.pid)) {
        let bytes = held.entry(first_of(u.process.pid)).or_default();
        *bytes = bytes.saturating_add(u.process.memory.held());
    }
    let mut groups: BTreeMap<&str, OldCopies> = BTreeMap::new();
    for (pid, bytes) in held {
        let first = by_pid[&pid];
        let process = &first.process;
        if own.contains(&pid)
            || first.uptime < OLD
            || process.owner != Owner::ThisUser
            || process.name.starts_with(APPLE_SERVICE)
        {
            continue;
        }
        let group = groups.entry(&process.name).or_insert_with(|| OldCopies {
            name: process.name.clone(),
            copies: 0,
            memory_bytes: 0,
            pid,
            started: process.started,
        });
        group.copies += 1;
        group.memory_bytes = group.memory_bytes.saturating_add(bytes);
        if (process.started, pid) < (group.started, group.pid) {
            (group.started, group.pid) = (process.started, pid);
        }
    }
    groups
        .into_values()
        .filter(|g| g.copies >= COPIES && g.memory_bytes >= CANDIDATE_BYTES)
        .collect()
}

/// A warning for each name whose old copies held too much over the window that ends
/// with the last of `rounds`.
pub(crate) fn concerns(rounds: &[Round], physical_memory: u64) -> Vec<Warning> {
    let (Some(last), Some(first)) = (rounds.last(), window(rounds, FOR, None)) else {
        return Vec::new();
    };
    last.copies
        .iter()
        .filter_map(|now| {
            let large = |round: &Round| {
                round.copies.iter().any(|c| {
                    c.name == now.name && c.memory_bytes as f64 >= SHARE * physical_memory as f64
                })
            };
            let judged = &rounds[first..];
            let steady = judged.iter().filter(|r| large(r)).count() as f64;
            if physical_memory == 0 || !large(last) || steady < STEADY * judged.len() as f64 {
                return None;
            }
            let earlier = rounds[..first]
                .iter()
                .rev()
                .take_while(|r| large(r))
                .count();
            Some(Warning {
                concern: Concern::OldCopies {
                    copies: now.copies,
                    memory_bytes: now.memory_bytes,
                    share_of_memory: (now.memory_bytes as f64 / physical_memory as f64 * 100.0)
                        .round()
                        / 100.0,
                },
                process: now.name.clone(),
                pid: now.pid,
                started: now.started,
                owner: Owner::ThisUser,
                since: streak_start(rounds, first - earlier).max(now.started),
                observed_at: last.at,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outside_pressure::sampling::{Memory, ProcessUse};

    const GIB: u64 = 1 << 30;
    const DAY: u64 = 24 * 60 * 60;

    fn process(pid: u32, parent: u32, name: &str, up: u64, gib: u64) -> Usage {
        Usage {
            process: ProcessUse {
                pid,
                parent,
                started: Timestamp::from_millis((100 * DAY - up) * 1000),
                name: name.into(),
                owner: Owner::ThisUser,
                memory: Memory {
                    resident_bytes: gib * GIB / 2,
                    footprint_bytes: Some(gib * GIB),
                },
                cpu_time: Duration::ZERO,
            },
            cpu_cores: 0.0,
            uptime: Duration::from_secs(up),
        }
    }

    fn others(mut usage: Usage) -> Usage {
        usage.process.owner = Owner::OtherUser;
        usage
    }

    #[test]
    fn old_families_of_one_name_are_added_up_with_everything_below_them() {
        let table = [
            process(1, 0, "launchd", 50 * DAY, 9),
            process(10, 1, "simulator", 9 * DAY, 1),
            process(11, 10, "backboardd", 9 * DAY, 2),
            process(12, 11, "app", 3600, 3),
            process(20, 1, "simulator", 2 * DAY, 4),
            // Booted today: someone is probably using it.
            process(30, 1, "simulator", DAY - 1, 8),
            // One family, however large and however many helpers it has.
            process(40, 1, "browser", 9 * DAY, 9),
            process(41, 40, "browser", 9 * DAY, 9),
            // Two old ones, next to nothing between them.
            process(50, 1, "helper", 9 * DAY, 0),
            process(51, 1, "helper", 9 * DAY, 0),
            // Safari's tabs, which launchd runs for it.
            process(60, 1, "com.apple.WebKit.WebContent", 4 * DAY, 9),
            process(61, 1, "com.apple.WebKit.WebContent", 4 * DAY, 9),
            // Another user's, whose memory cannot be told.
            others(process(70, 1, "simulator", 9 * DAY, 9)),
            others(process(71, 1, "simulator", 9 * DAY, 9)),
        ];
        assert_eq!(
            old_copies(&table, &[]),
            [OldCopies {
                name: "simulator".into(),
                copies: 2,
                memory_bytes: 10 * GIB,
                pid: 10,
                started: Timestamp::from_millis(91 * DAY * 1000),
            }]
        );
        // One that hosts work Elsecall runs now is in use, whatever its age.
        assert_eq!(old_copies(&table, &[12]), []);
    }
}
