//! What was wrong on this member when a run it had placed elsewhere lost its
//! connection. A member that sleeps, or is so loaded that nothing on it gets a
//! turn, goes silent on every connection it holds; the other side then drops the
//! run, though nothing was wrong there. Such a loss must not count against the
//! member that ran it (`loss_history`).
//!
//! The evidence is this member's own load sampling, once a second: a gap in it
//! means the service did not run for that long. It is measured on the wall
//! clock, as the monotonic one stands still while a Mac sleeps.
use elsecall_contract::{inspection::LoadSample, scheduling_model::timestamp::Timestamp};
use serde::{Deserialize, Deserializer, Serialize};
use std::time::Duration;

/// A gap between samples from which this member counts as having stalled: half
/// the silence that loses a connection, as other processes, such as the one that
/// holds the connection, can have waited longer than the sampler.
const STALL: Duration = Duration::from_secs(5);

/// How long after a stall a lost connection is still put down to it: the other
/// side gives up after ten seconds of silence, and the network can take as long
/// to come back and say so.
const AFTERMATH: Duration = Duration::from_secs(30);

/// Threads running or waiting for each logical CPU, averaged over a minute, from
/// which the process that holds a connection can miss its turn for seconds. Far
/// above what builds cause: a Mac at three does its work slowly, and keeps its
/// connections.
const SWAMPED_LOAD_PER_CPU: f64 = 10.0;

/// What was wrong on the calling member when a placed run lost its connection.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CallerTrouble {
    /// It slept, or its service did not get to run, for this long.
    Stalled { for_ms: u64 },
    /// This many threads ran or waited for each of its CPUs.
    Swamped { load_per_cpu: f64 },
}

impl CallerTrouble {
    /// The trouble as a sentence, for the run's record.
    pub(crate) fn warning(self, member: &str) -> String {
        let trouble = match self {
            Self::Stalled { for_ms } => format!(
                "slept or stood still for {} s",
                Duration::from_millis(for_ms).as_secs()
            ),
            Self::Swamped { load_per_cpu } => {
                format!("had {load_per_cpu:.0} threads running or waiting for each CPU")
            }
        };
        format!(
            "This Mac {trouble} around when the connection was lost, so the loss does not count against {member}."
        )
    }
}

/// A trouble a later build recorded reads as none, never as a reason the record
/// cannot be read.
pub(crate) fn lenient<'de, D: Deserializer<'de>>(d: D) -> Result<Option<CallerTrouble>, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(d)?;
    Ok(value.and_then(|value| serde_json::from_value(value).ok()))
}

/// When this member last sampled its load, and its last stall.
#[derive(Debug, Default)]
pub(crate) struct SamplingRhythm {
    last: Option<Timestamp>,
    stall: Option<(Timestamp, Duration)>,
}

impl SamplingRhythm {
    /// Notes that the sampler ran at `now`.
    pub(crate) fn sampled(&mut self, now: Timestamp) {
        self.stall = self.stall_until(now);
        self.last = Some(now);
    }

    /// What was wrong here for a connection lost at `now`, with the latest load.
    pub(crate) fn trouble(
        &self,
        now: Timestamp,
        load: Option<&LoadSample>,
    ) -> Option<CallerTrouble> {
        if let Some((ended, length)) = self.stall_until(now)
            && now.since(ended) <= AFTERMATH
        {
            return Some(CallerTrouble::Stalled {
                for_ms: length.as_millis() as u64,
            });
        }
        load.and_then(LoadSample::load_per_cpu)
            .filter(|load| *load >= SWAMPED_LOAD_PER_CPU)
            .map(|load_per_cpu| CallerTrouble::Swamped { load_per_cpu })
    }

    /// The latest stall, which may have ended just now: after a sleep, a lost
    /// connection can be reported before the sampler runs again.
    fn stall_until(&self, now: Timestamp) -> Option<(Timestamp, Duration)> {
        self.last
            .map(|last| (now, now.since(last)))
            .filter(|(_, gap)| *gap >= STALL)
            // One that ended later than now was measured by a clock since set back.
            .or(self.stall.filter(|(ended, _)| *ended <= now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(ms: u64) -> Timestamp {
        Timestamp::from_millis(1_794_268_800_000 + ms)
    }

    fn sampled(times: &[u64]) -> SamplingRhythm {
        let mut rhythm = SamplingRhythm::default();
        for ms in times {
            rhythm.sampled(at(*ms));
        }
        rhythm
    }

    #[test]
    fn a_loss_soon_after_a_gap_in_sampling_is_this_members() {
        let stalled = Some(CallerTrouble::Stalled { for_ms: 60_000 });
        // Asleep from 1 s to 61 s, then sampling each second until `until`.
        let slept = |until: u64| {
            let after: Vec<u64> = (61_000..=until).step_by(1_000).collect();
            sampled(&[&[0, 1_000], after.as_slice()].concat())
        };
        assert_eq!(slept(62_000).trouble(at(62_500), None), stalled);
        assert_eq!(slept(91_000).trouble(at(91_000), None), stalled);
        assert_eq!(slept(91_000).trouble(at(91_001), None), None);
        // Reported on waking, before the sampler ran again.
        assert_eq!(sampled(&[0, 1_000]).trouble(at(61_000), None), stalled);
    }

    #[test]
    fn a_member_that_samples_on_time_has_no_trouble() {
        assert_eq!(sampled(&[]).trouble(at(0), None), None);
        assert_eq!(
            sampled(&[0, 1_000, 5_900]).trouble(at(6_000), None),
            None,
            "a late sample is no stall"
        );
        // A clock set back is no gap.
        assert_eq!(sampled(&[60_000]).trouble(at(0), None), None);
        // Nor does one set forward and then back excuse losses until it catches up.
        assert_eq!(
            sampled(&[0, 3_600_000, 1_000]).trouble(at(1_500), None),
            None
        );
    }

    #[test]
    fn only_a_swamped_member_is_excused_by_its_load() {
        let load = |one_minute: f64| -> LoadSample {
            serde_json::from_value(serde_json::json!({
                "cores": {"performance": 10, "efficiency": 4}, "cpu_utilization": 1.0,
                "memory_pressure": "normal", "thermal_state": "nominal",
                "load_one_minute": one_minute,
            }))
            .unwrap()
        };
        let rhythm = sampled(&[0]);
        assert_eq!(rhythm.trouble(at(500), Some(&load(42.0))), None);
        assert_eq!(
            rhythm.trouble(at(500), Some(&load(280.0))),
            Some(CallerTrouble::Swamped { load_per_cpu: 20.0 })
        );
    }

    #[test]
    fn a_trouble_a_later_build_adds_reads_as_none() {
        #[derive(Deserialize)]
        struct Placed {
            #[serde(default, deserialize_with = "lenient")]
            lost_while: Option<CallerTrouble>,
        }
        let read = |json: &str| serde_json::from_str::<Placed>(json).unwrap().lost_while;
        assert_eq!(
            read(r#"{"lost_while":{"kind":"stalled","for_ms":9000}}"#),
            Some(CallerTrouble::Stalled { for_ms: 9000 })
        );
        assert_eq!(read(r#"{"lost_while":{"kind":"unplugged"}}"#), None);
        assert_eq!(read("{}"), None);
    }
}
