//! What each running request's processes hold in memory, sampled every few
//! seconds, so its record keeps the peak and memory admission learns from it.
//!
//! A request's processes are its holders and all their descendants. Their
//! memory is added up, unlike rusage's largest-process peak, because a build
//! holds many compilers at once. Simulators and daemons that launchd adopts are
//! not descendants; machine-wide available memory accounts for them.
use crate::outside_pressure::sampling::{ProcessSampler, ProcessUse};
use crate::service::Scheduler;
use elsecall_contract::scheduling_model::run_id::RunId;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

/// How often running requests' processes are sampled.
pub(crate) const EVERY: Duration = Duration::from_secs(5);

/// The memory `roots` and all their descendants hold together: each process's
/// physical footprint where readable, else its resident size.
pub(crate) fn held(processes: &[ProcessUse], roots: &[u32]) -> u64 {
    let mut children: HashMap<u32, Vec<&ProcessUse>> = HashMap::new();
    let mut by_pid: HashMap<u32, &ProcessUse> = HashMap::new();
    for process in processes {
        children.entry(process.parent).or_default().push(process);
        by_pid.insert(process.pid, process);
    }
    let mut seen = HashSet::new();
    let mut stack: Vec<&ProcessUse> = roots
        .iter()
        .filter_map(|pid| by_pid.get(pid).copied())
        .collect();
    let mut total = 0u64;
    while let Some(process) = stack.pop() {
        if !seen.insert(process.pid) {
            continue;
        }
        let memory = process.memory;
        total = total.saturating_add(memory.footprint_bytes.unwrap_or(memory.resident_bytes));
        if let Some(kids) = children.get(&process.pid) {
            stack.extend(kids.iter().copied().filter(|kid| kid.pid != process.pid));
        }
    }
    total
}

/// Samples running requests' processes every [`EVERY`] while any run, and
/// reports what each holds to `scheduler`. Sampling failures skip a round.
pub async fn follow(scheduler: Arc<Scheduler>, sampler: Arc<dyn ProcessSampler>) {
    loop {
        tokio::time::sleep(EVERY).await;
        let roots = scheduler.memory_roots();
        if roots.is_empty() {
            continue;
        }
        let sampler = sampler.clone();
        let Ok(Ok(processes)) = tokio::task::spawn_blocking(move || sampler.sample()).await else {
            continue;
        };
        let measured: Vec<(RunId, u64)> = roots
            .into_iter()
            .map(|(id, pids)| {
                let bytes = held(&processes, &pids);
                (id, bytes)
            })
            .collect();
        scheduler.observe_memory(&measured);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outside_pressure::sampling::{Memory, Owner};
    use elsecall_contract::scheduling_model::timestamp::Timestamp;

    fn process(pid: u32, parent: u32, resident: u64, footprint: Option<u64>) -> ProcessUse {
        ProcessUse {
            pid,
            parent,
            started: Timestamp::from_millis(0),
            name: format!("p{pid}"),
            owner: Owner::ThisUser,
            memory: Memory {
                resident_bytes: resident,
                footprint_bytes: footprint,
            },
            cpu_time: Duration::ZERO,
        }
    }

    #[test]
    fn a_tree_holds_the_sum_of_its_processes_preferring_footprints() {
        let processes = [
            process(1, 0, 1000, None),
            process(10, 1, 100, Some(150)),
            process(11, 10, 200, None),
            process(12, 10, 300, Some(50)),
            process(20, 1, 999, None),
        ];
        assert_eq!(held(&processes, &[10]), 150 + 200 + 50);
        assert_eq!(held(&processes, &[11, 12]), 250);
        assert_eq!(held(&processes, &[99]), 0, "an exited root holds nothing");
        // Overlapping roots count each process once.
        assert_eq!(held(&processes, &[10, 11]), 400);
    }
}
