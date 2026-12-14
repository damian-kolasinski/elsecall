//! The parts of a workload trace a scorecard reads. It is read from the trace's
//! JSON rather than its Rust types, so a trace exported by an earlier build,
//! or one that carries fields this build does not know yet, still scores.
use elsecall_contract::scheduling_model::timestamp::Timestamp;
use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
pub struct Input {
    pub since: Timestamp,
    pub until: Timestamp,
    #[serde(default)]
    pub members: Vec<MemberInput>,
    #[serde(default)]
    pub requests: Vec<RequestInput>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct MemberInput {
    pub member: String,
    #[serde(default)]
    pub load: Vec<Minute>,
    #[serde(default)]
    pub scheduler_settings: Vec<SettingsInput>,
}

/// One minute of a member's load history.
#[derive(Clone, Debug, Deserialize)]
pub struct Minute {
    pub at: Timestamp,
    #[serde(default)]
    pub cpu_max: Option<f64>,
    #[serde(default)]
    pub load_max: Option<f64>,
    #[serde(default)]
    pub logical_cpus: Option<u32>,
    #[serde(default)]
    pub capacity: f64,
    #[serde(default)]
    pub in_use_max: f64,
    #[serde(default)]
    pub interactive_queued_max: Option<usize>,
    #[serde(default)]
    pub queued_max: usize,
    #[serde(default)]
    pub saturated_seconds: u64,
    #[serde(default)]
    pub memory_pressure_seconds: u64,
    /// The least memory available during the minute, from members that keep it.
    #[serde(default)]
    pub memory_available_min_bytes: Option<u64>,
    #[serde(default)]
    pub memory_total_bytes: Option<u64>,
    /// Seconds the gate stayed closed after its causes cleared, waiting for the
    /// machine to settle, from members that keep it.
    #[serde(default)]
    pub settling_seconds: Option<u64>,
}

/// When a member's service started with which settings; only the admission
/// keys matter here, so the rest stays untyped.
#[derive(Clone, Debug, Deserialize)]
pub struct SettingsInput {
    pub at: Timestamp,
    #[serde(default)]
    pub parameters: serde_json::Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Run,
    Lease,
}

#[derive(Clone, Debug, Deserialize)]
pub struct RequestInput {
    pub kind: Kind,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub synthetic: bool,
    #[serde(default)]
    pub deferrable: bool,
    #[serde(default)]
    pub size: f64,
    #[serde(default)]
    pub member: Option<String>,
    #[serde(default)]
    pub nested: bool,
    pub requested_at: Timestamp,
    #[serde(default)]
    pub failure: Option<String>,
    #[serde(default)]
    pub completed: bool,
    #[serde(default)]
    pub waited_ms: Option<u64>,
    #[serde(default)]
    pub run_ms: Option<u64>,
    #[serde(default)]
    pub resources: Option<Resources>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Resources {
    #[serde(default)]
    pub started_at: Option<Timestamp>,
    #[serde(default)]
    pub ended_at: Option<Timestamp>,
    #[serde(default)]
    pub cpu_ms: Option<u64>,
    #[serde(default)]
    pub peak_memory_bytes: Option<u64>,
}

impl Default for Minute {
    fn default() -> Self {
        Self {
            at: Timestamp::from_millis(0),
            cpu_max: None,
            load_max: None,
            logical_cpus: None,
            capacity: 0.0,
            in_use_max: 0.0,
            interactive_queued_max: None,
            queued_max: 0,
            saturated_seconds: 0,
            memory_pressure_seconds: 0,
            memory_available_min_bytes: None,
            memory_total_bytes: None,
            settling_seconds: None,
        }
    }
}

impl Minute {
    /// More threads want the CPUs than they can run while they are full:
    /// admission's overload rule at [`OVERLOADED_LOAD_PER_CPU`], read from the
    /// minute's peaks.
    pub fn overloaded(&self) -> bool {
        match (self.load_max, self.logical_cpus, self.cpu_max) {
            (Some(load), Some(cpus), Some(cpu)) if cpus > 0 => {
                elsecall_scheduling::load::overloaded(
                    cpu,
                    load / f64::from(cpus),
                    OVERLOADED_LOAD_PER_CPU,
                )
            }
            _ => false,
        }
    }
    pub fn memory_pressure(&self) -> bool {
        self.memory_pressure_seconds > 0
    }
    /// The gate was closed at some point in the minute.
    pub fn closed(&self) -> bool {
        self.memory_pressure_seconds > 0 || self.saturated_seconds > 0
    }
    /// Elsecall held capacity at some point in the minute.
    pub fn busy(&self) -> bool {
        self.in_use_max > 0.0
    }
    pub fn minute(&self) -> u64 {
        self.at.millis() / 60_000
    }
}

/// Threads running or waiting per logical CPU from which a full machine counts
/// as overloaded: the threshold the fleet's admission ran with when the
/// scorecard's baseline was taken, so before and after compare alike. Reports
/// count from a lower 2.0 on minute means.
pub const OVERLOADED_LOAD_PER_CPU: f64 = 2.5;

impl RequestInput {
    pub fn started_at(&self) -> Option<Timestamp> {
        self.resources.as_ref()?.started_at
    }
    pub fn ended_at(&self) -> Option<Timestamp> {
        self.resources.as_ref()?.ended_at
    }
    pub fn label(&self) -> &str {
        self.label.as_deref().unwrap_or("")
    }
}
