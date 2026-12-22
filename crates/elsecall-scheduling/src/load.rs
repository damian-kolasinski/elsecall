//! Whether outside load lets a member admit new work.
use crate::parameters::Admission;
use elsecall_contract::inspection::LoadSample;
use elsecall_contract::scheduling_model::capacity::Cores;
use std::collections::VecDeque;

/// Samples averaged for saturation; at one sample a second, about three seconds.
pub const WINDOW: usize = 3;

/// Samples outside load is averaged over for placement: a minute, as placed work
/// runs for minutes and outside work comes in bursts.
pub const OUTSIDE_WINDOW: usize = 60;

/// Utilization of the whole machine from which a member can be overloaded:
/// with idle CPUs, a high load average is threads waiting on disks or the
/// network, which new work does not slow. macOS counts more than running
/// threads (a member at a quarter of its CPU has read above 1).
pub const OVERLOADED_UTILIZATION: f64 = 0.9;

/// Whether a member whose CPUs are `cpu_utilization` busy, with
/// `load_per_cpu` threads running or waiting per logical CPU, is overloaded at
/// `threshold` threads per CPU: more threads want its CPUs than it has while
/// they are full, so everything on it runs slower. The one definition
/// admission and fleet reports share; each brings its own threshold.
pub fn overloaded(cpu_utilization: f64, load_per_cpu: f64, threshold: f64) -> bool {
    cpu_utilization >= OVERLOADED_UTILIZATION && load_per_cpu >= threshold
}

/// Recent samples of one member's live load.
#[derive(Debug, Default)]
pub struct LoadHistory {
    samples: VecDeque<LoadSample>,
    /// The share of the machine busy beyond Elsecall's grants, sample by sample,
    /// and the share those grants held.
    outside: VecDeque<(f64, f64)>,
    unavailable: bool,
}

pub use elsecall_contract::scheduling_model::gate::Gate;

impl LoadHistory {
    pub fn record(&mut self, sample: LoadSample) {
        if self.samples.len() == WINDOW {
            self.samples.pop_front();
        }
        self.samples.push_back(sample);
        self.unavailable = false;
    }
    pub fn record_unavailable(&mut self) {
        self.unavailable = true;
    }
    pub fn latest(&self) -> Option<&LoadSample> {
        self.samples.back().filter(|_| !self.unavailable)
    }
    /// Notes how much of the latest sample's utilization is beyond the
    /// `own_share` Elsecall's grants held when it was taken. Taken sample by
    /// sample, so what ended grants held does not read as outside load. A machine
    /// that cannot be sampled forgets what it knew.
    pub(crate) fn note_outside(&mut self, own_share: f64) {
        let Some(latest) = self.latest() else {
            self.outside.clear();
            return;
        };
        let Some(utilization) = latest.cpu_utilization else {
            return;
        };
        if self.outside.len() == OUTSIDE_WINDOW {
            self.outside.pop_front();
        }
        self.outside
            .push_back(((utilization - own_share).max(0.0), own_share));
    }
    /// Average outside utilization over the last minute, now that Elsecall's
    /// grants hold `own_share`. Work often uses more cores than it was granted,
    /// which reads as outside load while it runs. Once it has ended, samples from
    /// when grants held more count for no more than the load that is left.
    pub(crate) fn outside_utilization(&self, own_share: f64) -> Option<f64> {
        let left = (self.cpu_utilization()? - own_share).max(0.0);
        let total: f64 = self
            .outside
            .iter()
            .map(|&(outside, held)| {
                if held > own_share {
                    outside.min(left)
                } else {
                    outside
                }
            })
            .sum();
        (!self.outside.is_empty()).then(|| total / self.outside.len() as f64)
    }
    /// Average utilization over the window, ignoring samples without one.
    pub fn cpu_utilization(&self) -> Option<f64> {
        let known: Vec<f64> = self
            .samples
            .iter()
            .filter_map(|s| s.cpu_utilization)
            .collect();
        (!known.is_empty()).then(|| known.iter().sum::<f64>() / known.len() as f64)
    }
    /// Whether the latest samples show a machine healthy enough for a closed
    /// gate to count towards reopening; see [`healthy`].
    pub(crate) fn healthy(&self, own_share: f64, parameters: &Admission) -> bool {
        self.latest()
            .is_some_and(|latest| healthy(latest, self.cpu_utilization(), own_share, parameters))
    }
    /// The verdict, given the fraction of the machine's weighted cores that
    /// Elsecall's own grants hold. Utilization cannot be attributed to processes
    /// without inspecting them, so Elsecall's work is assumed to use what it was
    /// granted and the rest counts as outside load. An overloaded machine closes
    /// whoever's threads wait: grants starved by outside work use less than
    /// they hold, which would otherwise hide the outside load behind them.
    pub fn gate(&self, own_share: f64, parameters: &Admission) -> Gate {
        match self.latest() {
            None => Gate::Unknown,
            Some(latest) => gate(latest, self.cpu_utilization(), own_share, parameters),
        }
    }
}

/// How far below the saturation threshold outside utilization must stay for a
/// closed gate to count the machine as healthy.
pub(crate) const HEALTHY_UTILIZATION_MARGIN: f64 = 0.1;
/// The share of the overload threshold the load average must stay under.
pub(crate) const HEALTHY_LOAD_SHARE: f64 = 0.8;

/// Whether a member is healthy with a margin below every threshold that closes
/// its gate: memory pressure below the level that blocks, outside utilization a
/// tenth below saturation and the load average a fifth below an overload. A
/// closed gate waits for a stretch of these before it opens. Available memory
/// is left to memory admission: what macOS reports as available can stay low
/// on a healthy machine that compresses memory.
pub(crate) fn healthy(
    latest: &LoadSample,
    cpu_utilization: Option<f64>,
    own_share: f64,
    parameters: &Admission,
) -> bool {
    if parameters.memory_pressure.blocks(latest.memory_pressure) {
        return false;
    }
    let Some(cpu_utilization) = cpu_utilization else {
        return true;
    };
    if cpu_utilization - own_share >= parameters.saturated_utilization - HEALTHY_UTILIZATION_MARGIN
    {
        return false;
    }
    match (latest.load_per_cpu(), parameters.overloaded_load_per_cpu) {
        (Some(load_per_cpu), Some(threshold)) => !overloaded(
            cpu_utilization,
            load_per_cpu,
            threshold * HEALTHY_LOAD_SHARE,
        ),
        _ => true,
    }
}

/// The share of a member's weighted cores that Elsecall's grants hold.
pub fn own_share(in_use: Cores, weighted_cores: Cores) -> f64 {
    if weighted_cores.millis() == 0 {
        0.0
    } else {
        in_use.as_f64() / weighted_cores.as_f64()
    }
}

/// The gate of a member whose state was recorded: its latest sample's memory
/// pressure, the window's `utilization` and the grants in use, under
/// `parameters`. This is the verdict the member's own service reached when it
/// used `parameters`; without a latest sample it is unknown.
pub fn gate_of(
    load: Option<&LoadSample>,
    utilization: Option<f64>,
    in_use: Cores,
    weighted_cores: Cores,
    parameters: &Admission,
) -> Gate {
    match load {
        None => Gate::Unknown,
        Some(latest) => gate(
            latest,
            utilization,
            own_share(in_use, weighted_cores),
            parameters,
        ),
    }
}

/// Why a saturated gate is closed, as a phrase: `saturated by outside load
/// (95% CPU)`, or for an overload, how many threads wait for each CPU.
pub(crate) fn saturation_text(
    cpu_utilization: f64,
    outside_utilization: f64,
    load_per_cpu: Option<f64>,
) -> String {
    match load_per_cpu {
        None => format!(
            "saturated by outside load ({:.0}% CPU)",
            outside_utilization * 100.0
        ),
        Some(load_per_cpu) => format!(
            "overloaded: {load_per_cpu:.1} threads running or waiting for each CPU at {:.0}% CPU",
            cpu_utilization * 100.0
        ),
    }
}

/// [`saturation_text`] as a sentence, as placement explains a blocked start.
pub(crate) fn saturation_sentence(
    cpu_utilization: f64,
    outside_utilization: f64,
    load_per_cpu: Option<f64>,
) -> String {
    let phrase = saturation_text(cpu_utilization, outside_utilization, load_per_cpu);
    let mut chars = phrase.chars();
    match chars.next() {
        Some(first) => format!("{}{}.", first.to_uppercase(), chars.as_str()),
        None => phrase,
    }
}

/// The verdict for a member whose latest sample is `latest`, whose window
/// averages `cpu_utilization`, and whose grants hold `own_share` of it. Memory
/// pressure closes first, then outside utilization, then an overload.
pub fn gate(
    latest: &LoadSample,
    cpu_utilization: Option<f64>,
    own_share: f64,
    parameters: &Admission,
) -> Gate {
    if parameters.memory_pressure.blocks(latest.memory_pressure) {
        return Gate::MemoryPressure {
            level: latest.memory_pressure,
        };
    }
    let Some(cpu_utilization) = cpu_utilization else {
        return Gate::Open;
    };
    let outside_utilization = cpu_utilization - own_share;
    if outside_utilization >= parameters.saturated_utilization {
        return Gate::Saturated {
            cpu_utilization,
            outside_utilization,
            load_per_cpu: None,
        };
    }
    match latest.load_per_cpu() {
        Some(load_per_cpu)
            if parameters
                .overloaded_load_per_cpu
                .is_some_and(|threshold| overloaded(cpu_utilization, load_per_cpu, threshold)) =>
        {
            Gate::Saturated {
                cpu_utilization,
                // Grants can hold more than the machine measures in use.
                outside_utilization: outside_utilization.max(0.0),
                load_per_cpu: Some(load_per_cpu),
            }
        }
        _ => Gate::Open,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parameters::{BlockingPressure, Parameters};
    use elsecall_contract::inspection::{CoreCounts, MemoryPressure, ThermalState};

    fn sample(cpu: Option<f64>, memory: MemoryPressure) -> LoadSample {
        loaded(cpu, memory, None)
    }

    /// A sample of a 14-CPU member with `load` as its one-minute load average.
    fn loaded(cpu: Option<f64>, memory: MemoryPressure, load: Option<f64>) -> LoadSample {
        LoadSample {
            cores: CoreCounts {
                performance: 10,
                efficiency: 4,
            },
            cpu_utilization: cpu,
            memory_pressure: memory,
            thermal_state: ThermalState::Nominal,
            load_one_minute: load,
            memory_room: None,
        }
    }

    #[test]
    fn an_overload_closes_the_gate_however_much_elsecall_holds() {
        let defaults = Parameters::default().admission;
        let normal = MemoryPressure::Normal;
        // Grants hold two thirds of the machine and starve behind outside
        // work: utilization minus their share stays under 0.9.
        let held = 8.0 / 12.0;
        let overloaded = loaded(Some(1.0), normal, Some(28.0 * 14.0));
        assert_eq!(
            gate(&overloaded, Some(1.0), held, &defaults),
            Gate::Saturated {
                cpu_utilization: 1.0,
                outside_utilization: 1.0 - held,
                load_per_cpu: Some(28.0),
            }
        );
        let at_threshold = loaded(Some(0.9), normal, Some(5.0 * 14.0));
        assert!(!gate(&at_threshold, Some(0.9), held, &defaults).admits());
        assert_eq!(
            gate(
                &loaded(Some(1.0), normal, Some(4.9 * 14.0)),
                Some(1.0),
                held,
                &defaults
            ),
            Gate::Open,
            "a full machine with a few threads waiting per CPU is busy, not overloaded"
        );
        assert_eq!(
            gate(
                &loaded(Some(0.5), normal, Some(30.0 * 14.0)),
                Some(0.5),
                held,
                &defaults
            ),
            Gate::Open,
            "threads waiting on disks or the network leave the CPUs room"
        );
        assert_eq!(
            gate(&sample(Some(1.0), normal), Some(1.0), held, &defaults),
            Gate::Open,
            "a member that reports no load average is judged by utilization"
        );
        assert_eq!(
            gate(&overloaded, Some(0.95), 1.0, &defaults),
            Gate::Saturated {
                cpu_utilization: 0.95,
                outside_utilization: 0.0,
                load_per_cpu: Some(28.0),
            },
            "grants holding more than the machine uses leave no negative outside share"
        );
        let lenient = Admission {
            overloaded_load_per_cpu: Some(30.0),
            ..defaults.clone()
        };
        assert_eq!(gate(&overloaded, Some(1.0), held, &lenient), Gate::Open);
        assert_eq!(
            gate(&overloaded, Some(1.0), 0.0, &defaults),
            Gate::Saturated {
                cpu_utilization: 1.0,
                outside_utilization: 1.0,
                load_per_cpu: None,
            },
            "outside utilization names its own cause first"
        );
        assert_eq!(
            gate(
                &loaded(Some(1.0), MemoryPressure::Warning, Some(28.0 * 14.0)),
                Some(1.0),
                held,
                &defaults
            ),
            Gate::MemoryPressure {
                level: MemoryPressure::Warning
            }
        );
    }

    #[test]
    fn the_gate_reopens_once_the_cpus_empty_though_the_load_average_trails() {
        let defaults = Parameters::default().admission;
        let mut history = LoadHistory::default();
        for _ in 0..WINDOW {
            history.record(loaded(Some(1.0), MemoryPressure::Normal, Some(100.0)));
        }
        assert!(!history.gate(0.5, &defaults).admits());
        // The outside work ends: its CPUs empty at once, while the one-minute
        // average takes about a minute to fall below 70.
        history.record(loaded(Some(0.95), MemoryPressure::Normal, Some(99.0)));
        assert!(
            !history.gate(0.5, &defaults).admits(),
            "the window still averages above 0.9 utilization"
        );
        history.record(loaded(Some(0.2), MemoryPressure::Normal, Some(98.0)));
        assert_eq!(
            history.gate(0.5, &defaults),
            Gate::Open,
            "a window averaging under 0.9 reopens, whatever the trailing average"
        );
    }

    #[test]
    fn outside_load_is_what_grants_did_not_explain_over_the_last_minute() {
        let mut history = LoadHistory::default();
        assert_eq!(history.outside_utilization(0.0), None);
        // Half a minute of Elsecall's own work, then half a minute after it.
        for _ in 0..30 {
            history.record(sample(Some(0.75), MemoryPressure::Normal));
            history.note_outside(0.5);
        }
        for _ in 0..30 {
            history.record(sample(Some(0.25), MemoryPressure::Normal));
            history.note_outside(0.0);
        }
        assert_eq!(history.outside_utilization(0.0), Some(0.25));
        // Grants that use less than they hold hide no negative load.
        for _ in 0..OUTSIDE_WINDOW {
            history.record(sample(Some(0.25), MemoryPressure::Normal));
            history.note_outside(0.5);
        }
        assert_eq!(history.outside_utilization(0.5), Some(0.0));
        history.record_unavailable();
        history.note_outside(0.0);
        assert_eq!(history.outside_utilization(0.0), None);
    }

    #[test]
    fn work_that_used_more_than_its_grant_leaves_no_outside_load_behind() {
        let mut history = LoadHistory::default();
        for _ in 0..OUTSIDE_WINDOW {
            history.record(sample(Some(1.0), MemoryPressure::Normal));
            history.note_outside(0.25);
        }
        assert_eq!(history.outside_utilization(0.25), Some(0.75));
        for _ in 0..WINDOW {
            history.record(sample(Some(0.0), MemoryPressure::Normal));
            history.note_outside(0.0);
        }
        assert_eq!(history.outside_utilization(0.0), Some(0.0));
        // Outside load that stays after the work ends still counts.
        for _ in 0..WINDOW {
            history.record(sample(Some(0.5), MemoryPressure::Normal));
            history.note_outside(0.0);
        }
        assert!(history.outside_utilization(0.0).unwrap() > 0.45);
    }

    #[test]
    fn saturation_uses_the_window_average_and_memory_pressure_blocks_at_once() {
        let defaults = Parameters::default().admission;
        let mut history = LoadHistory::default();
        assert_eq!(history.gate(0.0, &defaults), Gate::Unknown);
        history.record(sample(None, MemoryPressure::Normal));
        assert_eq!(
            history.gate(0.0, &defaults),
            Gate::Open,
            "first sample has no utilization"
        );
        history.record(sample(Some(1.0), MemoryPressure::Normal));
        assert!(matches!(
            history.gate(0.0, &defaults),
            Gate::Saturated { .. }
        ));
        history.record(sample(Some(0.7), MemoryPressure::Normal));
        assert_eq!(
            history.gate(0.0, &defaults),
            Gate::Open,
            "average 0.85 is below 0.9"
        );
        for _ in 0..WINDOW {
            history.record(sample(Some(0.95), MemoryPressure::Normal));
        }
        assert!(!history.gate(0.0, &defaults).admits());
        assert_eq!(
            history.gate(0.1, &defaults),
            Gate::Open,
            "own work explains the rest"
        );
        history.record(sample(Some(0.0), MemoryPressure::Warning));
        assert_eq!(
            history.gate(0.0, &defaults),
            Gate::MemoryPressure {
                level: MemoryPressure::Warning
            }
        );
        let tolerant = Admission {
            saturated_utilization: 0.99,
            memory_pressure: BlockingPressure::Critical,
            ..Admission::default()
        };
        assert_eq!(
            history.gate(0.0, &tolerant),
            Gate::Open,
            "warning pressure passes when only critical blocks"
        );
        for _ in 0..WINDOW {
            history.record(sample(Some(0.95), MemoryPressure::Normal));
        }
        assert!(matches!(
            history.gate(0.0, &defaults),
            Gate::Saturated { .. }
        ));
        assert_eq!(history.gate(0.0, &tolerant), Gate::Open);
        history.record_unavailable();
        assert_eq!(history.gate(0.0, &defaults), Gate::Unknown);
        assert!(history.gate(0.0, &defaults).admits());
    }
}
