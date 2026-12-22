//! How much memory work is expected to need, and whether that fits a member now.
//!
//! **Charge.** Allow 10% above the highest of the label's latest [`WINDOW`]
//! measured peaks on this member, subject to [`BUDGET_SHARE`]. In a replay of
//! 109 runs with history this covered 99 peaks, down from 106 with the former
//! 95% prediction bound. Summing each excess charge times the run's duration
//! gave 56,236 GiB-seconds, down from 159,992. The memory-pressure gate still
//! guards the member, including for labels with no measured peaks and no charge.
//!
//! **Fit.** A request fits when its charge fits the memory the member has
//! available now, less the reserve and less what running work is expected to add
//! before its peak. Measured available memory already counts what running work,
//! its simulators and outside processes hold; what charged running work has yet
//! to grow by is its charge minus what its processes hold now, and running work
//! without a charge adds nothing beyond what it holds. A request always fits a
//! member running no other admitted work, so a charge larger than the member
//! never keeps work out for good.
//!
//! **Need.** The charge is the worst case, as admission must hold. Placement
//! weighs members by the median of the label's peaks on every member instead: one spike on a large
//! member would otherwise keep a label off a smaller one that runs it well.
//!
//! Pure: samples and history are the caller's.
use crate::record::{MemoryBasis, MemoryCharge};
use elsecall_contract::inspection::MemoryRoom;
use std::time::Duration;

/// Measured peaks a charge is learned from, newest first.
pub(crate) const WINDOW: usize = 16;
/// The most of a member's memory one request may be charged.
pub(crate) const BUDGET_SHARE: f64 = 0.85;
/// How long work waits for its memory to fit before it starts anyway.
pub(crate) const PATIENCE: Duration = Duration::from_secs(10 * 60);

/// The charge learned from `peaks`, newest first; `None` without any.
pub(crate) fn learned(peaks: &[u64]) -> Option<MemoryCharge> {
    let mut highest = 0;
    let mut samples = 0;
    for peak in peaks.iter().copied().filter(|p| *p > 0).take(WINDOW) {
        highest = highest.max(peak);
        samples += 1;
    }
    (samples > 0).then_some(MemoryCharge {
        bytes: highest.saturating_add(highest / 10),
        basis: MemoryBasis::Learned { samples },
    })
}

/// What work with these `peaks`, newest first, usually needs: the median of the
/// latest [`WINDOW`], the higher of the middle two. `None` without any.
pub(crate) fn typical(peaks: &[u64]) -> Option<u64> {
    let mut latest: Vec<u64> = peaks
        .iter()
        .copied()
        .filter(|p| *p > 0)
        .take(WINDOW)
        .collect();
    latest.sort_unstable();
    latest.get(latest.len() / 2).copied()
}

/// A learned charge no larger than the share of memory work may take:
/// process-tree footprints can add up to more than the machine has, and a
/// charge that never fits could only start on an otherwise idle member.
pub(crate) fn capped(charge: MemoryCharge, total_bytes: u64) -> MemoryCharge {
    MemoryCharge {
        bytes: charge.bytes.min((total_bytes as f64 * BUDGET_SHARE) as u64),
        ..charge
    }
}

/// Running work as memory admission sees it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Running {
    /// `None` for work whose label had no measured peaks when it started.
    pub(crate) charge: Option<MemoryCharge>,
    /// What its processes hold now; `None` before the first sample.
    pub(crate) holds: Option<u64>,
}

impl Running {
    /// What it is expected to add to the memory it holds now before its peak.
    pub(crate) fn growth(&self) -> u64 {
        self.charge.map_or(0, |charge| {
            charge.bytes.saturating_sub(self.holds.unwrap_or(0))
        })
    }
}

/// Memory still free for a new request: available memory less the reserve and
/// less the growth `running` work has yet to show. `None` when unknown.
pub(crate) fn free(
    room: Option<MemoryRoom>,
    reserve_share: f64,
    running: &[Running],
) -> Option<u64> {
    let room = room?;
    let reserve = (room.total_bytes as f64 * reserve_share) as u64;
    let growth: u64 = running.iter().map(Running::growth).sum();
    Some(
        room.available_bytes
            .saturating_sub(reserve)
            .saturating_sub(growth),
    )
}

/// The memory free for new work when work charged `charge` does not fit now,
/// `None` when it fits; see the module documentation.
pub(crate) fn shortfall(
    charge: MemoryCharge,
    room: Option<MemoryRoom>,
    reserve_share: f64,
    running: &[Running],
) -> Option<u64> {
    if running.is_empty() {
        return None;
    }
    let free = free(room, reserve_share, running)?;
    (charge.bytes > free).then_some(free)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1 << 30;

    #[test]
    fn each_history_length_gets_ten_percent_above_the_highest_peak() {
        assert_eq!(learned(&[]), None);
        assert_eq!(learned(&[0, 0]), None);
        for samples in [1, 2, WINDOW] {
            let charge = learned(&vec![5 * GIB; samples]).unwrap();
            assert_eq!(charge.basis, MemoryBasis::Learned { samples });
            assert_eq!(charge.bytes, 5 * GIB + GIB / 2);
        }
    }

    #[test]
    fn a_spike_counts_until_it_leaves_the_window_of_measured_peaks() {
        let mut history = vec![GIB; WINDOW - 1];
        history.extend([0, 10 * GIB]);
        let charge = learned(&history).unwrap();
        assert_eq!(charge.basis, MemoryBasis::Learned { samples: WINDOW });
        assert_eq!(charge.bytes, 11 * GIB);
        history.insert(0, GIB);
        assert_eq!(learned(&history).unwrap().bytes, GIB + GIB / 10);
    }

    #[test]
    fn one_spike_raises_the_charge_but_not_what_the_label_usually_needs() {
        assert_eq!(typical(&[]), None);
        assert_eq!(typical(&[0]), None);
        assert_eq!(typical(&[3 * GIB]), Some(3 * GIB));
        assert_eq!(typical(&[8 * GIB, 0, 4 * GIB]), Some(8 * GIB));
        // The peaks of a long background job, one of them a full nightly run.
        let peaks = [26, 9, 10, 14, 9, 10, 8].map(|gib| gib * GIB);
        assert_eq!(typical(&peaks), Some(10 * GIB));
        assert!(learned(&peaks).unwrap().bytes > 28 * GIB);
        // Only the latest count.
        let mut history = vec![GIB; WINDOW];
        history.extend([20 * GIB; WINDOW]);
        assert_eq!(typical(&history), Some(GIB));
    }

    #[test]
    fn even_an_extreme_peak_keeps_its_charge_until_the_budget_caps_it() {
        let charge = learned(&[u64::MAX]).unwrap();
        assert_eq!(charge.bytes, u64::MAX);
        let capped = capped(charge, 20 * GIB);
        assert_eq!(capped.bytes, 17 * GIB);
        assert_eq!(capped.basis, charge.basis);
    }

    #[test]
    fn growth_is_a_charge_less_what_the_run_holds_and_nothing_without_a_charge() {
        let learned = Running {
            charge: Some(MemoryCharge {
                bytes: 6 * GIB,
                basis: MemoryBasis::Learned { samples: 5 },
            }),
            holds: Some(2 * GIB),
        };
        assert_eq!(learned.growth(), 4 * GIB);
        let grown = Running {
            holds: Some(7 * GIB),
            ..learned
        };
        assert_eq!(grown.growth(), 0);
        let uncharged = Running {
            charge: None,
            holds: None,
        };
        assert_eq!(uncharged.growth(), 0);
    }

    #[test]
    fn work_fits_available_memory_beyond_the_reserve_and_growth_still_to_come() {
        let room = Some(MemoryRoom {
            total_bytes: 24 * GIB,
            available_bytes: 10 * GIB,
        });
        let charge = |gib: u64| MemoryCharge {
            bytes: gib * GIB,
            basis: MemoryBasis::Learned { samples: 3 },
        };
        let running = [Running {
            charge: Some(charge(4)),
            holds: Some(GIB),
        }];
        // 10 GiB available, 1.2 GiB reserve, 3 GiB growth to come: 5.8 GiB free.
        assert_eq!(shortfall(charge(5), room, 0.05, &running), None);
        assert!(shortfall(charge(6), room, 0.05, &running).is_some());
        // Running work without a charge adds nothing beyond what it holds, but
        // still counts as running: the member is not idle.
        let uncharged = [Running {
            charge: None,
            holds: Some(GIB),
        }];
        assert_eq!(shortfall(charge(8), room, 0.05, &uncharged), None);
        assert!(shortfall(charge(9), room, 0.05, &uncharged).is_some());
        // Nothing running: anything fits, so no charge keeps work out for good.
        assert_eq!(shortfall(charge(100), room, 0.05, &[]), None);
        // Unknown memory never blocks.
        assert_eq!(shortfall(charge(100), None, 0.05, &running), None);
    }
}
