#![cfg(target_os = "macos")]
//! The real CLI scores exported traces, saves a baseline in its data directory
//! and compares later periods with it, without contacting any service.
use serde_json::{Value, json};
use std::{fs, path::Path, process::Output};

const MINUTE: u64 = 60_000;
/// 2026-11-02T00:00:00Z.
const T0: u64 = 1_793_577_600_000;

fn at(minute: u64, second: u64) -> String {
    let t = std::time::UNIX_EPOCH
        + std::time::Duration::from_millis(T0 + minute * MINUTE + second * 1000);
    humantime::format_rfc3339_millis(t).to_string()
}

/// One member's hour: busy throughout, overloaded in `overloaded` minutes and
/// closed by saturation in `closed` minutes.
fn load(overloaded: &[u64], closed: &[u64]) -> Vec<Value> {
    (0..60)
        .map(|k| {
            json!({
                "at": at(k, 0), "seconds": 60, "cpu_mean": 0.5,
                "cpu_max": if overloaded.contains(&k) { 1.0 } else { 0.5 },
                "outside_mean": 0.1,
                "load_mean": 2.0,
                "load_max": if overloaded.contains(&k) { 40.0 } else { 4.0 },
                "logical_cpus": 8, "weighted_cores": 8.0, "capacity": 8.0,
                "in_use_mean": 4.0, "in_use_max": 4.0, "queued_max": 0,
                "interactive_queued_max": 0, "busy_seconds": 60,
                "saturated_seconds": if closed.contains(&k) { 10 } else { 0 },
                "saturated_busy_seconds": 0, "memory_pressure_seconds": 0,
                "worst_memory_pressure": "normal", "worst_thermal_state": "nominal",
                "speed_min": 1.0, "speed_max": 1.0
            })
        })
        .collect()
}

fn request(id: u32, member: &str, label: &str, start: u64, run_seconds: u64) -> Value {
    json!({
        "run_id": format!("r-{id:012x}"), "kind": "run", "label": label,
        "synthetic": false, "internal": false, "placement": "pinned",
        "deferrable": false, "size": 2.0, "calling_member": member,
        "member": member, "nested": false, "requested_at": at(start, 0),
        "unfinished": false, "verdict": "started", "failure": null,
        "completed": true, "waited_ms": 500, "run_ms": run_seconds * 1000,
        "resources": {
            "started_at": at(start, 1), "ended_at": at(start + run_seconds / 60, 1 + run_seconds % 60),
            "cpu_ms": run_seconds * 1000, "size_basis": {"from": "declared"}
        },
        "urgency": {"interactive": {"hold_limit_ms": null}},
        "outcome": {"kind": "exited", "exit_code": 0}
    })
}

/// A trace of one hour on two members. `overloaded` minutes of mac-mini are
/// overloaded; `settings` adds the new admission settings at its start.
fn trace(overloaded: &[u64], closed: &[u64], settings: bool) -> Value {
    let admission = if settings {
        json!({"saturated_utilization": 0.9, "reopen_after": "30s"})
    } else {
        json!({"saturated_utilization": 0.9})
    };
    let settings =
        json!([{"at": at(0, 0), "capacity": {}, "parameters": {"admission": admission}}]);
    let mut requests = Vec::new();
    for (i, start) in [0u64, 10, 20, 30, 40, 50].into_iter().enumerate() {
        requests.push(request(
            i as u32 + 1,
            "mac-mini",
            "acme test Checkout",
            start,
            120,
        ));
        requests.push(request(
            i as u32 + 100,
            "macbook-pro",
            "acme build",
            start,
            120,
        ));
    }
    json!({
        "trace_version": 1, "incomplete": false,
        "since": at(0, 0), "until": at(60, 0), "master": "mac-mini",
        "members": [
            {"member": "mac-mini", "load": load(overloaded, closed), "errors": [], "scheduler_settings": settings},
            {"member": "macbook-pro", "load": load(&[], &[]), "errors": [], "scheduler_settings": settings},
        ],
        "requests": requests, "leftovers": [], "demand": [], "contention": [], "limits": []
    })
}

fn scorecard(home: &Path, args: &[&str]) -> Output {
    crate::processes::command(env!("CARGO_BIN_EXE_elsecall"))
        .env("HOME", home)
        .arg("scorecard")
        .args(args)
        .output()
        .unwrap()
}

fn data(output: &Output) -> Value {
    assert!(output.status.success(), "{output:?}");
    let document: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(document["schema_version"], 1);
    document["data"].clone()
}

#[test]
fn a_saved_baseline_is_compared_with_the_period_after_the_new_settings() {
    let home = tempfile::Builder::new()
        .prefix("ec-score-")
        .tempdir_in("/tmp")
        .unwrap();
    let before = home.path().join("before.json");
    let after = home.path().join("after.json");
    // Overloaded for 20 minutes, with a run started between two closures.
    fs::write(
        &before,
        trace(&(10..30).collect::<Vec<_>>(), &[19, 22], false).to_string(),
    )
    .unwrap();
    fs::write(
        &after,
        json!({"schema_version": 1, "data": trace(&[], &[], true)}).to_string(),
    )
    .unwrap();
    let before_path = before.to_str().unwrap();
    let after_path = after.to_str().unwrap();

    let saved = data(&scorecard(
        home.path(),
        &["--trace", before_path, "--save-baseline"],
    ));
    let baseline = home
        .path()
        .join("Library/Application Support/Elsecall/scorecard-baseline.json");
    assert_eq!(saved["baseline_saved"], baseline.to_str().unwrap());
    assert!(baseline.exists());
    assert_eq!(saved["comparison"], Value::Null);
    assert_eq!(saved["window"]["rule"], "trace_span");
    let overload = &saved["per_member"]["mac-mini"]["overload_share_of_busy"];
    assert_eq!(overload["value"], 20.0 / 60.0);
    assert_eq!(overload["better"], "lower");
    assert_eq!(
        saved["per_member"]["mac-mini"]["flap_admissions_per_1000_starts"]["detail"]["flap_starts"],
        1
    );
    assert!(saved["summary"].as_array().unwrap().iter().any(|line| {
        line.as_str()
            .unwrap()
            .starts_with("Overloaded share of busy time: 16.7%")
    }));

    let compared = data(&scorecard(home.path(), &["--trace", after_path]));
    assert_eq!(compared["window"]["rule"], "deployment");
    assert_eq!(compared["baseline"], baseline.to_str().unwrap());
    let entries = compared["comparison"]["metrics"].as_array().unwrap();
    let fleet_overload = entries
        .iter()
        .find(|e| e["scope"] == "fleet" && e["metric"] == "overload_share_of_busy")
        .unwrap();
    assert_eq!(fleet_overload["verdict"], "better");
    assert_eq!(fleet_overload["current"], 0.0);
    let runs = entries
        .iter()
        .find(|e| e["scope"] == "fleet" && e["metric"] == "runs")
        .unwrap();
    assert_eq!(runs["verdict"], "context");
    let summary: Vec<_> = compared["summary"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap())
        .collect();
    assert!(
        summary[0].starts_with("Against the baseline from"),
        "{summary:?}"
    );
    assert!(
        summary.contains(&"Overloaded share of busy time fell from 16.7% to 0.0% (better)."),
        "{summary:?}"
    );

    let alone = data(&scorecard(
        home.path(),
        &["--trace", after_path, "--no-compare"],
    ));
    assert_eq!(alone["comparison"], Value::Null);

    let missing = scorecard(
        home.path(),
        &[
            "--trace",
            after_path,
            "--baseline",
            "/tmp/ec-no-such-baseline.json",
        ],
    );
    assert_eq!(missing.status.code(), Some(2), "{missing:?}");

    let since = data(&scorecard(
        home.path(),
        &["--trace", before_path, "--since", "30m", "--no-compare"],
    ));
    assert_eq!(since["window"]["rule"], "since");
    assert_eq!(
        since["per_member"]["mac-mini"]["busy_minutes"]["value"],
        30.0
    );
}
