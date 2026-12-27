#![cfg(target_os = "macos")]
//! Keeping a member from overload through the real CLI, service, socket and
//! process watcher: a closed gate's wait to reopen and the ramp after it, memory
//! admission, sizes raised by history, and the cores a command is told it has.
//! Only machine load is faked.
use crate::support;

use elsecall_contract::inspection::MemoryRoom;
use elsecall_contract::scheduling_model::timestamp::Timestamp;
use serde_json::Value;
use std::time::{Duration, Instant};
use support::{Fixture, in_use, queued, record};

const GIB: u64 = 1 << 30;

async fn started_at(fx: &Fixture, runs: &Value, label: &str) -> Timestamp {
    let id = record(runs, label)["run_id"].as_str().unwrap().to_owned();
    let (code, explained) = fx.cli(&["explain", &id]).await;
    assert_eq!(code, 0, "{explained}");
    let at = explained["data"]["started_at"].as_str();
    Timestamp::parse_rfc3339(at.unwrap_or_else(|| panic!("not started: {explained}"))).unwrap()
}

/// A script that takes a lease labelled NAME and holds it until $DIR/release.
fn holder(name: &str) -> String {
    format!(
        r#""$EC" lease acquire --label {name} --hold-limit 2m > "$DIR/{name}.json" || exit 9
echo {name} >> "$DIR/order"
while [ ! -f "$DIR/release" ]; do sleep 0.02; done"#
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_closed_gate_waits_to_reopen_then_lets_work_in_one_request_at_a_time() {
    let mut fx = Fixture::start_configured(
        4,
        "[admission]\nreopen_after = \"6s\"\nramp_for = \"1m\"\nramp_interval = \"3s\"\n",
    )
    .await;
    fx.set_load(|load| load.cpu_utilization = Some(0.97));
    fx.until(|r| r["member"]["gate"]["verdict"] == "saturated")
        .await;
    for name in ["first", "second"] {
        fx.script(&holder(name));
    }
    fx.until(|r| queued(r, "interactive") == 2).await;

    let calm = Instant::now();
    fx.set_load(|load| load.cpu_utilization = Some(0.1));
    fx.wait_for_load_window().await;
    let runs = fx.runs().await;
    assert_eq!(
        runs["member"]["gate"]["verdict"], "saturated",
        "a calm window alone does not reopen the gate: {runs}"
    );
    assert_eq!(queued(&runs, "interactive"), 2, "{runs}");
    let (code, busy) = fx
        .cli(&[
            "lease",
            "acquire",
            "--label",
            "impatient",
            "--hold-limit",
            "1s",
        ])
        .await;
    assert_eq!(code, 1, "{busy}");
    let message = busy["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("the member was saturated by outside load")
            && message.contains("the load has eased, and the gate reopens once"),
        "{message}"
    );
    fx.until(|r| r["member"]["gate"]["verdict"] == "open").await;
    assert!(
        calm.elapsed() >= Duration::from_secs(6),
        "the gate stayed closed while the machine proved calm: {:?}",
        calm.elapsed()
    );

    let runs = fx.until(|r| in_use(r) == 2.0).await;
    let (first, second) = (
        started_at(&fx, &runs, "first").await,
        started_at(&fx, &runs, "second").await,
    );
    let gap = Duration::from_millis(first.millis().abs_diff(second.millis()));
    assert!(
        gap >= Duration::from_secs(3),
        "the second start waited out the ramp interval: {gap:?}"
    );
    fx.touch("release");
    fx.until(|r| in_use(r) == 0.0).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_gate_that_closes_again_soon_after_reopening_waits_twice_as_long() {
    let fx =
        Fixture::start_configured(4, "[admission]\nreopen_after = \"3s\"\nramp_for = \"0s\"\n")
            .await;
    let reopen = async |fx: &Fixture| {
        fx.set_load(|load| load.cpu_utilization = Some(0.97));
        fx.until(|r| r["member"]["gate"]["verdict"] == "saturated")
            .await;
        let calm = Instant::now();
        fx.set_load(|load| load.cpu_utilization = Some(0.1));
        fx.until(|r| r["member"]["gate"]["verdict"] == "open").await;
        calm.elapsed()
    };
    let first = reopen(&fx).await;
    let second = reopen(&fx).await;
    assert!(first >= Duration::from_secs(3), "{first:?}");
    assert!(
        second >= Duration::from_secs(6),
        "a closure within minutes of reopening doubles the wait: {second:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn measured_work_waits_until_its_memory_fits_and_says_so() {
    let mut fx = Fixture::start(4).await;
    let room = |available: u64| {
        Some(MemoryRoom {
            total_bytes: 8 * GIB,
            available_bytes: available,
        })
    };
    fx.set_load(|load| load.memory_room = room(6 * GIB));
    // Longer than the five seconds between samples, so its peak is measured.
    let measured = fx.script(r#"exec "$EC" run --label squeezed -- /bin/sleep 7"#);
    assert_eq!(fx.exit_code(measured).await, 0);

    // Less available than the 0.4 GiB reserve: nothing measured fits.
    fx.set_load(|load| load.memory_room = room(GIB / 4));
    fx.wait_for_load_window().await;
    // Work nobody has measured is left to the memory-pressure gate.
    fx.script(&holder("first"));
    fx.until(|r| in_use(r) == 1.0).await;
    let (code, busy) = fx
        .cli(&[
            "lease",
            "acquire",
            "--label",
            "squeezed",
            "--hold-limit",
            "2s",
        ])
        .await;
    assert_eq!(code, 1, "{busy}");
    assert_eq!(busy["error"]["code"], "fleet_busy");
    let message = busy["error"]["message"].as_str().unwrap();
    assert!(
        message.contains(
            "of memory and 0.0 GiB is free beyond what running work and the reserve need"
        ),
        "{message}"
    );

    fx.script(&holder("squeezed"));
    fx.until(|r| queued(r, "interactive") == 1).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(queued(&fx.runs().await, "interactive"), 1, "still waits");
    fx.set_load(|load| load.memory_room = room(6 * GIB));
    fx.until(|r| in_use(r) == 2.0).await;

    fx.touch("release");
    let runs = fx.until(|r| in_use(r) == 0.0).await;
    let explain = async |label: &str| {
        let id = record(&runs, label)["run_id"].as_str().unwrap().to_owned();
        let (_, explained) = fx.cli(&["explain", &id]).await;
        explained
    };
    let squeezed = explain("squeezed").await;
    let charge = &squeezed["data"]["resource_use"]["memory_charge"];
    assert_eq!(charge["basis"]["from"], "learned", "{squeezed}");
    assert_eq!(charge["basis"]["samples"], 1, "{squeezed}");
    let first = explain("first").await;
    assert!(
        first["data"]["resource_use"]["memory_charge"].is_null(),
        "{first}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_records_the_memory_it_peaked_at() {
    let mut fx = Fixture::start(2).await;
    fx.set_load(|load| {
        load.memory_room = Some(MemoryRoom {
            total_bytes: 8 * GIB,
            available_bytes: 6 * GIB,
        })
    });
    // Longer than the five seconds between samples of what runs hold.
    let sleeper = fx.script(r#"exec "$EC" run --label sleeper -- /bin/sleep 7"#);
    assert_eq!(fx.exit_code(sleeper).await, 0);
    let runs = fx.runs().await;
    let (_, explained) = fx
        .cli(&[
            "explain",
            record(&runs, "sleeper")["run_id"].as_str().unwrap(),
        ])
        .await;
    let peak = explained["data"]["resource_use"]["peak_memory_bytes"]
        .as_u64()
        .unwrap_or_else(|| panic!("no peak recorded: {explained}"));
    assert!(peak > 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn history_raises_a_small_declared_size_and_the_command_learns_its_cores() {
    let mut fx = Fixture::start(4).await;
    // Three busy processes for a second and a half, declared as half a core:
    // well above it even on a machine the rest of the suite keeps busy. Only
    // processes their parent waited for count towards a run's CPU time.
    let burn = r#"yes >/dev/null & a=$!; yes >/dev/null & b=$!; yes >/dev/null & c=$!
sleep 1.5; kill $a $b $c; wait $a $b $c
echo "$ELSECALL_CORES" >> "$DIR/cores""#;
    std::fs::write(fx.path("burn.sh"), burn).unwrap();
    for _ in 0..4 {
        let run =
            fx.script(r#"exec "$EC" run --label burner --size 0.5 -- /bin/sh "$DIR/burn.sh""#);
        assert_eq!(fx.exit_code(run).await, 0);
    }
    let cores = std::fs::read_to_string(fx.path("cores")).unwrap();
    let cores: Vec<&str> = cores.lines().collect();
    assert_eq!(cores[..3], ["1", "1", "1"], "declared until history speaks");

    let runs = fx.runs().await;
    let latest = runs["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["label"] == "burner")
        .unwrap();
    let (_, explained) = fx
        .cli(&["explain", latest["run_id"].as_str().unwrap()])
        .await;
    let data = &explained["data"];
    let size = data["size"].as_f64().unwrap();
    assert!(size > 0.5, "raised from the declared half core: {data}");
    assert_eq!(data["size_basis"]["from"], "learned", "{data}");
    assert_eq!(data["resource_use"]["declared_size"], 0.5, "{data}");
    assert_eq!(
        cores[3],
        (size.ceil() as u64).to_string(),
        "the command is told its raised size in whole cores"
    );
}
