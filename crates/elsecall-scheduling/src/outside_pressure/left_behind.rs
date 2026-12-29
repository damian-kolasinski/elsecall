//! Processes granted work left behind that still spin. Pure.
//!
//! What a granted run starts can outlive it: a build server or a VM, which the
//! grants after it use too, or a stray nobody waits for any more. While grants come
//! one after another, both keep a core busy. They differ once no grant holds this
//! member's capacity: a build server has nothing left to do and rests, a stray spins
//! on. So a process left behind warns when it spins as any outside process would, and
//! did so through rounds without a grant too.
//!
//! Only spinning is judged. A server that rests still holds its memory, for the next
//! grant to find it warm, so its memory says nothing about whether it is in use.
//!
//! Which it is stays decided until the process shows otherwise. Rounds are kept for
//! hours only, so deciding afresh from them each time would forget what they told.
use crate::outside_pressure::{
    trend::{Identity, Round, SPIN_FLOOR, SPIN_STEADY, Seen, spinning},
    warning::{Concern, Warning},
};
use elsecall_contract::scheduling_model::timestamp::Timestamp;
use std::collections::BTreeMap;

/// It takes this many rounds without a grant to tell a stray. One or two may be the
/// end of what a cancelled run asked a build server for.
const GRANT_FREE_ROUNDS: usize = 3;

/// What rounds without a grant told about a process left behind. It is kept, as such
/// rounds can be further apart than rounds are kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    Stray(LatestRest),
    /// A build server after all: it rested, for the second time in the round at `at`.
    /// Nothing up to then tells about it any more.
    Rested {
        at: Timestamp,
    },
}

/// Verdicts on the processes left behind that have one.
pub(crate) type Verdicts = BTreeMap<Identity, Verdict>;

/// Whether a process rested in one of the latest two rounds without a grant.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LatestRest {
    /// It did, and spun in this many since.
    pub(crate) spun_since: Option<u32>,
}
impl LatestRest {
    /// What it is after one more such round. `None` once the process rested in two of
    /// three in a row, as a build server does; one alone may be a squeeze.
    fn after(self, spun: bool) -> Option<Self> {
        let spun_since = match (spun, self.spun_since) {
            (false, Some(_)) => return None,
            (false, None) => Some(0),
            (true, Some(0)) => Some(1),
            (true, _) => None,
        };
        Some(Self { spun_since })
    }
}

/// What the last of some rounds says about the processes left behind.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Judged {
    /// One for each stray that spins.
    pub(crate) warnings: Vec<Warning>,
    pub(crate) verdicts: Verdicts,
}

/// Judges the processes left behind as of the last of `rounds`, which are in time
/// order, given the `verdicts` as of the round before. A stray stays one without further
/// rounds free of grants, as a busy member may not have any for long, until it rests.
pub(crate) fn judge(rounds: &[Round], mut verdicts: Verdicts) -> Judged {
    let Some(last) = rounds.last() else {
        return Judged::default();
    };
    if last.grant_free {
        for (process, verdict) in &mut verdicts {
            if let Verdict::Stray(rest) = verdict {
                *verdict = match rest.after(spun(last, *process)) {
                    Some(rest) => Verdict::Stray(rest),
                    None => Verdict::Rested { at: last.at },
                };
            }
        }
    }
    let mut warnings = Vec::new();
    for process in &last.left_behind {
        let identity = process.identity();
        let track: Vec<_> = rounds.iter().map(|round| find(round, identity)).collect();
        let Some((cpu_cores, since)) = spinning(rounds, &track, process.started) else {
            continue;
        };
        let unjudged_since = match verdicts.get(&identity) {
            Some(Verdict::Stray(_)) => None,
            Some(Verdict::Rested { at }) => Some(since.max(*at)),
            None => Some(since),
        };
        if let Some(from) = unjudged_since {
            let Some(rest) = tell(rounds, identity, from) else {
                continue;
            };
            verdicts.insert(identity, Verdict::Stray(rest));
        }
        warnings.push(Warning {
            concern: Concern::Spinning { cpu_cores },
            process: process.name.clone(),
            pid: process.pid,
            started: process.started,
            owner: process.owner,
            since: since.max(process.started),
            observed_at: last.at,
        });
    }
    Judged { warnings, verdicts }
}

/// Whether the rounds without a grant after `from` tell that `process`, which spins, is
/// a stray. What it did before it rested tells nothing.
fn tell(rounds: &[Round], process: Identity, from: Timestamp) -> Option<LatestRest> {
    let (mut rest, mut total, mut busy) = (LatestRest::default(), 0, 0);
    for round in rounds.iter().filter(|r| r.grant_free && r.at > from) {
        let spun = spun(round, process);
        match rest.after(spun) {
            Some(after) => {
                rest = after;
                total += 1;
                busy += usize::from(spun);
            }
            None => (rest, total, busy) = (LatestRest::default(), 0, 0),
        }
    }
    (total >= GRANT_FREE_ROUNDS && busy as f64 >= SPIN_STEADY * total as f64).then_some(rest)
}

/// `process` as `round` saw it, if it was left behind and busy enough to keep.
fn find(round: &Round, process: Identity) -> Option<&Seen> {
    round.left_behind.iter().find(|s| s.identity() == process)
}

fn spun(round: &Round, process: Identity) -> bool {
    find(round, process).is_some_and(|s| s.cpu_cores >= SPIN_FLOOR)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outside_pressure::{
        sampling::Owner,
        trend::{INTERVAL, KEPT},
    };

    /// Takes `count` rounds one after another, as the watcher does: only the latest
    /// are kept, and the verdicts so far are carried along. One process left behind
    /// spins, except in the rounds `rests` says; `free` says which had no grant.
    /// Returns the rounds that warned.
    fn warned(
        count: usize,
        free: impl Fn(usize) -> bool,
        rests: impl Fn(usize) -> bool,
    ) -> Vec<usize> {
        let kept = (KEPT.as_secs() / INTERVAL.as_secs()) as usize;
        let rounds: Vec<Round> = (0..count)
            .map(|i| Round {
                at: Timestamp::from_millis(
                    1_794_000_000_000 + i as u64 * INTERVAL.as_millis() as u64,
                ),
                seen: vec![],
                left_behind: (!rests(i))
                    .then(|| Seen {
                        pid: 960,
                        started: Timestamp::from_millis(0),
                        name: "java".into(),
                        owner: Owner::ThisUser,
                        cpu_cores: 1.0,
                        memory_bytes: 0,
                    })
                    .into_iter()
                    .collect(),
                grant_free: free(i),
                copies: vec![],
            })
            .collect();
        let mut verdicts = Verdicts::new();
        (0..count)
            .filter(|&i| {
                let judged = judge(
                    &rounds[(i + 1).saturating_sub(kept + 1)..=i],
                    std::mem::take(&mut verdicts),
                );
                verdicts = judged.verdicts;
                !judged.warnings.is_empty()
            })
            .collect()
    }

    /// Whether a round is in one of `ranges`, each from its first to before its second.
    fn within(ranges: &[(usize, usize)]) -> impl Fn(usize) -> bool + use<> {
        let ranges = ranges.to_vec();
        move |i| ranges.iter().any(|(from, to)| (*from..*to).contains(&i))
    }

    #[test]
    fn three_rounds_without_a_grant_tell_a_stray() {
        assert!(warned(300, |_| false, |_| false).is_empty());
        assert!(warned(100, |i| i == 20 || i == 50, |_| false).is_empty());
        // Once told, it stays a stray long after those rounds are forgotten.
        let warned = warned(400, within(&[(20, 23)]), |_| false);
        assert!(warned[0] < 73);
        assert_eq!(warned, (warned[0]..400).collect::<Vec<_>>());
    }

    #[test]
    fn a_build_server_rests_without_a_grant_and_never_warns() {
        // An hour of work, then a round to rest in: busy enough to count as spinning.
        let free = |i: usize| i % 13 == 12;
        assert!(warned(400, free, free).is_empty());
        // It rests in one of the four it has: not told either way.
        assert!(warned(73, within(&[(30, 34)]), |i| i == 31).is_empty());
    }

    #[test]
    fn a_stray_squeezed_in_one_round_is_a_stray_all_the_same() {
        let free = |i: usize| i % 15 == 5;
        let squeezed = warned(300, free, |i| i == 155);
        assert_eq!(
            squeezed,
            (squeezed[0]..300).filter(|i| *i != 155).collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_build_server_warned_about_by_mistake_is_cleared_for_good_once_it_rests() {
        // It worked without a grant for a while, for a cancelled run or an editor, for
        // half an hour or for hours; warned; and rested when grants next paused.
        for busy in [(10, 16), (20, 50)] {
            let free = within(&[busy, (80, 83)]);
            let warned = warned(400, free, within(&[(80, 83)]));
            assert!(warned.contains(&79), "{busy:?}");
            assert_eq!(warned.last(), Some(&79), "{busy:?}");
        }
        // The rounds that told are forgotten before those it rested in, or the first of
        // these before the second, 13 hours later.
        for rests in [vec![(180, 182)], vec![(180, 181), (336, 337)]] {
            let mut free = rests.clone();
            free.push((20, 23));
            let warned = warned(600, within(&free), within(&rests));
            let cleared = rests.last().unwrap().0;
            assert_eq!(warned.last(), Some(&(cleared - 1)), "{rests:?}");
        }
    }

    #[test]
    fn a_build_server_that_hangs_after_it_rested_warns_on_fresh_evidence() {
        let free = within(&[(10, 16), (80, 83), (200, 203)]);
        let warned = warned(300, free, within(&[(80, 83)]));
        assert!(!warned.contains(&201));
        assert!((202..300).all(|i| warned.contains(&i)));
        // The same when the first round it rested in is forgotten by then: the second
        // still counts for nothing.
        let rests = within(&[(180, 181), (336, 337)]);
        let warned = self::warned(500, within(&[(20, 23), (180, 181), (336, 340)]), rests);
        assert!(!warned.contains(&338));
        assert!((339..500).all(|i| warned.contains(&i)));
    }
}
