//! Whether a closed gate may open again, and how fast work starts once it has.
//!
//! A machine that has just stopped being overloaded is often overloaded again a
//! minute later: on the busiest member a third of the gate's reopenings closed
//! again within three minutes, and work started in those gaps failed and slowed
//! more than other work. So a closed gate opens only after the machine has stayed
//! healthy for a while, waits twice as long each time it closed again soon after
//! opening, and for a while after opening lets local work in one request at a
//! time, so each start shows its cost before the next.
//!
//! Pure: samples and time are the caller's.
use crate::parameters::Admission;
use elsecall_contract::scheduling_model::{gate::Gate, timestamp::Timestamp};
use std::time::Duration;

/// A closure this soon after the gate reopened counts as flapping and doubles
/// the wait before the next reopening.
pub(crate) const FLAP_WINDOW: Duration = Duration::from_secs(3 * 60);
/// Once the gate has stayed open this long, the wait returns to `reopen_after`.
pub(crate) const CALM: Duration = Duration::from_secs(10 * 60);
const MOST_DOUBLINGS: u32 = 8;

/// The gate's memory of its recent closures.
#[derive(Debug, Default)]
pub(crate) struct Settling {
    /// Set while the gate waits to reopen.
    closed: Option<Closed>,
    reopened_at: Option<Timestamp>,
    doublings: u32,
    last_start: Option<Timestamp>,
}

#[derive(Debug, Clone, Copy)]
struct Closed {
    /// What closed the gate last, which it reports while it waits.
    reason: Gate,
    healthy_since: Option<Timestamp>,
    /// Since when the samples have stopped closing the gate, healthy or not.
    open_since: Option<Timestamp>,
}

impl Settling {
    /// Takes one observation: the gate the latest samples give, and whether the
    /// machine is healthy with a margin below every threshold.
    pub(crate) fn observe(
        &mut self,
        raw: Gate,
        healthy: bool,
        now: Timestamp,
        parameters: &Admission,
    ) {
        if self.closed.is_none() && self.reopened_at.is_some_and(|at| now.since(at) >= CALM) {
            self.doublings = 0;
        }
        match raw {
            // Without a sample admission falls back to capacity alone, as it
            // always has; a broken sampler must not keep the gate shut.
            Gate::Unknown => self.reopen(now),
            Gate::Open => {
                let wait = self.wait(parameters);
                let Some(closed) = &mut self.closed else {
                    return;
                };
                if wait.is_zero() {
                    return self.reopen(now);
                }
                // A machine whose samples no longer close the gate but never
                // look healthy with a margin, such as one Elsecall's own work
                // keeps busy, reopens after the longest wait instead of never.
                let open_since = *closed.open_since.get_or_insert(now);
                let ceiling = parameters.reopen_after_max.max(parameters.reopen_after);
                if now.since(open_since) >= ceiling {
                    return self.reopen(now);
                }
                if !healthy {
                    closed.healthy_since = None;
                    return;
                }
                let since = *closed.healthy_since.get_or_insert(now);
                if now.since(since) >= wait {
                    self.reopen(now);
                }
            }
            Gate::Saturated { .. } | Gate::MemoryPressure { .. } => match &mut self.closed {
                Some(closed) => {
                    closed.reason = raw;
                    closed.healthy_since = None;
                    closed.open_since = None;
                }
                None => {
                    if self
                        .reopened_at
                        .is_some_and(|at| now.since(at) <= FLAP_WINDOW)
                    {
                        self.doublings = (self.doublings + 1).min(MOST_DOUBLINGS);
                    }
                    self.closed = Some(Closed {
                        reason: raw,
                        healthy_since: None,
                        open_since: None,
                    });
                }
            },
        }
    }

    fn reopen(&mut self, now: Timestamp) {
        if self.closed.take().is_some() {
            self.reopened_at = Some(now);
        }
    }

    /// How long the machine must stay healthy before the gate reopens now.
    pub(crate) fn wait(&self, parameters: &Admission) -> Duration {
        let ceiling = parameters.reopen_after_max.max(parameters.reopen_after);
        parameters
            .reopen_after
            .saturating_mul(1 << self.doublings)
            .min(ceiling)
    }

    /// The gate admission goes by: the latest samples' when they close it,
    /// otherwise, while it waits to reopen, the reason it closed.
    pub(crate) fn gate(&self, raw: Gate) -> Gate {
        match (raw, self.closed) {
            (Gate::Open, Some(closed)) => closed.reason,
            _ => raw,
        }
    }

    /// Whether the gate is closed only because it waits to reopen.
    pub(crate) fn settling(&self, raw: Gate) -> bool {
        raw == Gate::Open && self.closed.is_some()
    }

    /// Whether local work may start one more request at `now`: always, unless
    /// the gate reopened within `ramp_for` and a request started within
    /// `ramp_interval`.
    pub(crate) fn may_start(&self, now: Timestamp, parameters: &Admission) -> bool {
        let Some(reopened) = self.reopened_at else {
            return true;
        };
        if now.since(reopened) >= parameters.ramp_for {
            return true;
        }
        self.last_start
            .is_none_or(|last| last < reopened || now.since(last) >= parameters.ramp_interval)
    }

    /// Notes that a request started at `now`.
    pub(crate) fn started(&mut self, now: Timestamp) {
        self.last_start = Some(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use elsecall_contract::inspection::MemoryPressure;

    fn at(seconds: u64) -> Timestamp {
        Timestamp::from_millis(1_000_000 + seconds * 1000)
    }
    fn saturated() -> Gate {
        Gate::Saturated {
            cpu_utilization: 1.0,
            outside_utilization: 0.95,
            load_per_cpu: None,
        }
    }
    fn parameters() -> Admission {
        Admission::default()
    }
    /// Observes `gate` with `healthy` every second from `from` up to `to`.
    fn run(s: &mut Settling, gate: Gate, healthy: bool, from: u64, to: u64) {
        for second in from..to {
            s.observe(gate, healthy, at(second), &parameters());
        }
    }

    #[test]
    fn a_closed_gate_reopens_only_after_a_healthy_stretch() {
        let mut s = Settling::default();
        run(&mut s, saturated(), false, 0, 5);
        assert_eq!(s.gate(Gate::Open), saturated(), "it reports why it closed");
        assert!(s.settling(Gate::Open));
        // Open but not yet healthy: the stretch has not begun.
        run(&mut s, Gate::Open, false, 5, 60);
        assert!(s.settling(Gate::Open));
        run(&mut s, Gate::Open, true, 60, 89);
        assert!(s.settling(Gate::Open), "29 healthy seconds are not 30");
        run(&mut s, Gate::Open, true, 89, 91);
        assert_eq!(s.gate(Gate::Open), Gate::Open);
        assert!(!s.settling(Gate::Open));
    }

    #[test]
    fn a_gate_whose_samples_stop_closing_it_reopens_after_the_longest_wait_even_unhealthy() {
        let mut s = Settling::default();
        run(&mut s, saturated(), false, 0, 1);
        // Open but never healthy, as when Elsecall's own builds keep it busy.
        run(&mut s, Gate::Open, false, 1, 480);
        assert!(s.settling(Gate::Open), "479 s are not the 8 min ceiling");
        run(&mut s, Gate::Open, false, 480, 482);
        assert!(!s.settling(Gate::Open));
    }

    #[test]
    fn an_unhealthy_sample_restarts_the_stretch_and_a_new_closure_updates_the_reason() {
        let mut s = Settling::default();
        run(&mut s, saturated(), false, 0, 1);
        run(&mut s, Gate::Open, true, 1, 20);
        run(&mut s, Gate::Open, false, 20, 21);
        run(&mut s, Gate::Open, true, 21, 50);
        assert!(s.settling(Gate::Open), "the stretch began again at 21 s");
        let pressure = Gate::MemoryPressure {
            level: MemoryPressure::Warning,
        };
        run(&mut s, pressure, false, 50, 51);
        assert_eq!(s.gate(Gate::Open), pressure);
        run(&mut s, Gate::Open, true, 51, 82);
        assert_eq!(s.gate(Gate::Open), Gate::Open);
    }

    #[test]
    fn closing_soon_after_reopening_doubles_the_wait_up_to_its_ceiling_and_calm_resets_it() {
        let mut s = Settling::default();
        let p = parameters();
        assert_eq!(s.wait(&p), Duration::from_secs(30));
        let mut t = 0;
        let mut waits = Vec::new();
        for _ in 0..6 {
            run(&mut s, saturated(), false, t, t + 1);
            waits.push(s.wait(&p).as_secs());
            let wait = s.wait(&p).as_secs();
            run(&mut s, Gate::Open, true, t + 1, t + 2 + wait);
            assert!(!s.settling(Gate::Open));
            t += 2 + wait + 60; // closes again a minute after reopening
        }
        assert_eq!(waits, vec![30, 60, 120, 240, 480, 480]);
        // Ten calm minutes later the wait is back to its base.
        run(&mut s, Gate::Open, true, t, t + 601);
        run(&mut s, saturated(), false, t + 601, t + 602);
        assert_eq!(s.wait(&p), Duration::from_secs(30));
    }

    #[test]
    fn zero_reopens_at_once_and_unknown_never_keeps_the_gate_shut() {
        let mut s = Settling::default();
        let immediate = Admission {
            reopen_after: Duration::ZERO,
            ..Admission::default()
        };
        s.observe(saturated(), false, at(0), &immediate);
        s.observe(Gate::Open, false, at(1), &immediate);
        assert!(!s.settling(Gate::Open));

        let mut s = Settling::default();
        run(&mut s, saturated(), false, 0, 1);
        run(&mut s, Gate::Unknown, false, 1, 2);
        assert_eq!(s.gate(Gate::Unknown), Gate::Unknown);
        assert!(!s.settling(Gate::Open));
    }

    #[test]
    fn after_reopening_work_starts_one_request_per_interval_for_the_ramp() {
        let mut s = Settling::default();
        let p = parameters();
        assert!(
            s.may_start(at(0), &p),
            "a gate that never closed has no ramp"
        );
        s.started(at(0));
        assert!(s.may_start(at(1), &p));
        run(&mut s, saturated(), false, 0, 1);
        run(&mut s, Gate::Open, true, 1, 32); // reopens at 31 s
        assert!(s.may_start(at(31), &p), "the first start after reopening");
        s.started(at(31));
        assert!(!s.may_start(at(35), &p));
        assert!(s.may_start(at(41), &p));
        s.started(at(41));
        assert!(!s.may_start(at(50), &p));
        assert!(s.may_start(at(91), &p), "the ramp lasts a minute");
        let no_ramp = Admission {
            ramp_for: Duration::ZERO,
            ..Admission::default()
        };
        assert!(s.may_start(at(42), &no_ramp));
    }
}
