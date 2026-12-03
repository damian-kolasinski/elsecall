//! What outside load lets admission do: the verdict it applies to new work,
//! which the load log records every minute.
use crate::inspection::MemoryPressure;
use serde::{Deserialize, Serialize};

/// The verdict admission applies to new, non-nested work.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum Gate {
    Open,
    /// The latest sample could not be read; admission falls back to capacity alone.
    Unknown,
    /// The machine's CPUs cannot take more: outside load fills them, or, with
    /// `load_per_cpu`, more threads wait for them than they can run, whoever's
    /// they are. An overload stays a saturation on the wire, so a build that
    /// predates it still reads a closed gate.
    Saturated {
        /// Measured utilization of the whole machine.
        cpu_utilization: f64,
        /// The part attributed to work Elsecall did not start.
        outside_utilization: f64,
        /// Set when the machine is overloaded: the one-minute load average per
        /// logical CPU that closed the gate. Absent when outside utilization
        /// closed it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        load_per_cpu: Option<f64>,
    },
    MemoryPressure {
        level: MemoryPressure,
    },
}
impl Gate {
    pub fn admits(self) -> bool {
        matches!(self, Gate::Open | Gate::Unknown)
    }
}
