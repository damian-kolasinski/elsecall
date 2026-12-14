//! How much memory work is expected to need, and whether that fits a member now.
//!
//! **Charge.** A label's charge is an upper bound on its next peak, from the
//! peaks of its latest [`WINDOW`] measured runs: the larger of their highest peak
//! and a one-sided 95% bound in log space, `exp(mean + t·s·√(1 + 1/n))`, whose
//! spread `s` is shrunk towards [`PRIOR_SPREAD`] with [`PRIOR_DEGREES`] degrees of
//! freedom so a label measured once is not trusted to repeat exactly. Without
//! history the charge is one share per core of the request's size: the member's
//! memory budget, [`BUDGET_SHARE`] of its memory, divided by its weighted cores.
//!
//! **Fit.** A request fits when its charge fits the memory the member has
//! available now, less the reserve and less what running work is expected to add
//! before its peak. Measured available memory already counts what running work,
//! its simulators and outside processes hold; what running work has yet to grow
//! by is its charge minus what its processes hold now. That growth is counted
//! for a learned charge for the whole run, and for a share only for
//! [`SHARE_SETTLES_AFTER`], by when a run's processes have shown what they take.
//! A request always fits a member running no other admitted work, so a charge
//! larger than the member never keeps work out for good.
//!
//! Pure: samples and history are the caller's.
use crate::record::{MemoryBasis, MemoryCharge};
use elsecall_contract::inspection::MemoryRoom;
use elsecall_contract::scheduling_model::{capacity::Cores, timestamp::Timestamp};
use std::time::Duration;

/// Measured peaks a charge is learned from, newest first.
pub(crate) const WINDOW: usize = 16;
/// The log-space spread a label's peaks are assumed to have before it has many.
pub(crate) const PRIOR_SPREAD: f64 = 0.3;
pub(crate) const PRIOR_DEGREES: f64 = 4.0;
/// The share of a member's memory work may be charged against per share.
pub(crate) const BUDGET_SHARE: f64 = 0.85;
/// How long a share counts as growth still to come.
pub(crate) const SHARE_SETTLES_AFTER: Duration = Duration::from_secs(60);
/// How long work waits for its memory to fit before it starts anyway.
pub(crate) const PATIENCE: Duration = Duration::from_secs(10 * 60);

/// One-sided 95% Student-t quantiles for 4 to 20 degrees of freedom.
const T95: [f64; 17] = [
    2.132, 2.015, 1.943, 1.895, 1.860, 1.833, 1.812, 1.796, 1.782, 1.771, 1.761, 1.753, 1.746,
    1.740, 1.734, 1.729, 1.725,
];

fn t95(degrees: f64) -> f64 {
    let index = (degrees.round() as usize).saturating_sub(4);
    T95.get(index).copied().unwrap_or(1.645)
}

/// The charge learned from `peaks`, newest first; `None` without any.
pub(crate) fn learned(peaks: &[u64]) -> Option<MemoryCharge> {
    let peaks: Vec<u64> = peaks
        .iter()
        .copied()
        .filter(|p| *p > 0)
        .take(WINDOW)
        .collect();
    let highest = *peaks.iter().max()?;
    let n = peaks.len() as f64;
    let logs: Vec<f64> = peaks.iter().map(|p| (*p as f64).ln()).collect();
    let mean = logs.iter().sum::<f64>() / n;
    let squares = logs.iter().map(|l| (l - mean).powi(2)).sum::<f64>();
    let variance = (PRIOR_DEGREES * PRIOR_SPREAD.powi(2) + squares) / (PRIOR_DEGREES + n - 1.0);
    let degrees = PRIOR_DEGREES + n - 1.0;
    let bound = (mean + t95(degrees) * variance.sqrt() * (1.0 + 1.0 / n).sqrt()).exp();
    Some(MemoryCharge {
        bytes: (bound.min(u64::MAX as f64) as u64).max(highest),
        basis: MemoryBasis::Learned {
            samples: peaks.len(),
        },
    })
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

/// The charge of work without history: `size` shares of the member's memory.
pub(crate) fn share(total_bytes: u64, weighted_cores: Cores, size: Cores) -> MemoryCharge {
    let per_core = if weighted_cores.millis() == 0 {
        0.0
    } else {
        total_bytes as f64 * BUDGET_SHARE / weighted_cores.as_f64()
    };
    MemoryCharge {
        bytes: (per_core * size.as_f64()) as u64,
        basis: MemoryBasis::Share,
    }
}

/// Running work as memory admission sees it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Running {
    pub(crate) charge: MemoryCharge,
    pub(crate) started: Timestamp,
    /// What its processes hold now; `None` before the first sample.
    pub(crate) holds: Option<u64>,
}

impl Running {
    /// What it is expected to add to the memory it holds now before its peak.
    pub(crate) fn growth(&self, now: Timestamp) -> u64 {
        let counted = match self.charge.basis {
            MemoryBasis::Learned { .. } => true,
            MemoryBasis::Share => now.since(self.started) < SHARE_SETTLES_AFTER,
        };
        if counted {
            self.charge.bytes.saturating_sub(self.holds.unwrap_or(0))
        } else {
            0
        }
    }
}

/// Memory still free for a new request: available memory less the reserve and
/// less the growth `running` work has yet to show. `None` when unknown.
pub(crate) fn free(
    room: Option<MemoryRoom>,
    reserve_share: f64,
    running: &[Running],
    now: Timestamp,
) -> Option<u64> {
    let room = room?;
    let reserve = (room.total_bytes as f64 * reserve_share) as u64;
    let growth: u64 = running.iter().map(|r| r.growth(now)).sum();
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
    now: Timestamp,
) -> Option<u64> {
    if running.is_empty() {
        return None;
    }
    let free = free(room, reserve_share, running, now)?;
    (charge.bytes > free).then_some(free)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1 << 30;

    fn at(seconds: u64) -> Timestamp {
        Timestamp::from_millis(1_000_000 + seconds * 1000)
    }

    #[test]
    fn a_learned_charge_covers_the_highest_peak_and_tightens_with_consistent_history() {
        assert_eq!(learned(&[]), None);
        let once = learned(&[2 * GIB]).unwrap();
        assert_eq!(once.basis, MemoryBasis::Learned { samples: 1 });
        let ratio = once.bytes as f64 / (2 * GIB) as f64;
        assert!(
            (2.0..3.0).contains(&ratio),
            "one sample is not trusted: {ratio}"
        );
        let steady = learned(&[2 * GIB; 16]).unwrap();
        let ratio = steady.bytes as f64 / (2 * GIB) as f64;
        assert!((1.1..1.4).contains(&ratio), "16 equal samples: {ratio}");
        let spiky = learned(&[GIB, GIB, GIB, 8 * GIB]).unwrap();
        assert!(spiky.bytes >= 8 * GIB, "never below the highest peak");
        // Only the newest WINDOW peaks count.
        let mut history = vec![GIB; 16];
        history.push(64 * GIB);
        assert!(learned(&history).unwrap().bytes < 2 * GIB);
    }

    #[test]
    fn a_share_is_the_budget_per_weighted_core_times_the_size() {
        let charge = share(
            24 * GIB,
            Cores::from_millis(10_000),
            Cores::from_millis(2_000),
        );
        assert_eq!(charge.basis, MemoryBasis::Share);
        assert_eq!(charge.bytes, (24.0 * GIB as f64 * 0.85 / 10.0 * 2.0) as u64);
        assert_eq!(share(GIB, Cores::ZERO, Cores::from_millis(1000)).bytes, 0);
    }

    #[test]
    fn growth_counts_a_learned_charge_for_the_whole_run_and_a_share_for_a_minute() {
        let learned = Running {
            charge: MemoryCharge {
                bytes: 6 * GIB,
                basis: MemoryBasis::Learned { samples: 5 },
            },
            started: at(0),
            holds: Some(2 * GIB),
        };
        assert_eq!(learned.growth(at(3600)), 4 * GIB);
        let grown = Running {
            holds: Some(7 * GIB),
            ..learned
        };
        assert_eq!(grown.growth(at(10)), 0);
        let share = Running {
            charge: MemoryCharge {
                bytes: 4 * GIB,
                basis: MemoryBasis::Share,
            },
            started: at(0),
            holds: None,
        };
        assert_eq!(share.growth(at(59)), 4 * GIB);
        assert_eq!(share.growth(at(60)), 0);
    }

    #[test]
    fn work_fits_available_memory_beyond_the_reserve_and_growth_still_to_come() {
        let room = Some(MemoryRoom {
            total_bytes: 24 * GIB,
            available_bytes: 10 * GIB,
        });
        let charge = |gib: u64| MemoryCharge {
            bytes: gib * GIB,
            basis: MemoryBasis::Share,
        };
        let running = [Running {
            charge: charge(4),
            started: at(0),
            holds: Some(GIB),
        }];
        // 10 GiB available, 1.2 GiB reserve, 3 GiB growth to come: 5.8 GiB free.
        assert_eq!(shortfall(charge(5), room, 0.05, &running, at(10)), None);
        assert!(shortfall(charge(6), room, 0.05, &running, at(10)).is_some());
        // Once the running share settled, its growth no longer counts.
        assert_eq!(shortfall(charge(8), room, 0.05, &running, at(70)), None);
        // Nothing running: anything fits, so no charge keeps work out for good.
        assert_eq!(shortfall(charge(100), room, 0.05, &[], at(10)), None);
        // Unknown memory never blocks.
        assert_eq!(shortfall(charge(100), None, 0.05, &running, at(10)), None);
    }
}
