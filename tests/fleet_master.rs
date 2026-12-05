#![cfg(target_os = "macos")]
//! The master role between real member services: who holds placement authority, and
//! moving the role.
use crate::members;
use members::{TestMember, enrol};

fn master_seen_by(member: &TestMember) -> String {
    member.fleet()["master"].as_str().unwrap().to_owned()
}

#[test]
fn only_the_recorded_master_holds_placement_authority() {
    let a = TestMember::start("alpha");
    let b = TestMember::start("bravo");
    let c = TestMember::start("charlie");
    let outsider = TestMember::start("delta");
    enrol(&a, &b);
    enrol(&a, &c);

    let accepted = a.ok(&["fleet", "check-authority", "bravo"]);
    assert_eq!(accepted["member"], "bravo");
    assert_eq!(accepted["accepted_from"], "alpha");
    a.ok(&["fleet", "check-authority", "alpha"]);
    a.ok(&["fleet", "check-authority", "charlie"]);

    // Enrolled members that are not master are authenticated but not authorized.
    assert_eq!(
        b.fails(&["fleet", "check-authority", "charlie"]),
        "not_master"
    );
    assert_eq!(
        c.fails(&["fleet", "check-authority", "alpha"]),
        "not_master"
    );
    assert_eq!(
        a.fails(&["fleet", "check-authority", "nobody"]),
        "not_a_member"
    );
    // An unenrolled machine that knows alpha's code still gets nothing.
    outsider.ok(&["fleet", "enroll", &a.code()]);
    assert_eq!(
        outsider.fails(&["fleet", "check-authority", "alpha"]),
        "member_rejected"
    );

    // The master cannot simply walk away from the fleet.
    assert_eq!(a.fails(&["fleet", "leave"]), "member_is_master");
}

#[test]
fn moving_the_master_updates_every_member_and_refuses_unreachable_unless_forced() {
    let a = TestMember::start("alpha");
    let b = TestMember::start("bravo");
    let mut c = TestMember::start("charlie");
    enrol(&a, &b);
    enrol(&a, &c);

    // An explicit move updates every member, and authority follows it.
    let moved = a.ok(&["fleet", "move-master", "bravo"]);
    assert_eq!(
        (moved["master"].as_str(), moved["complete"].as_bool()),
        (Some("bravo"), Some(true))
    );
    for member in [&a, &b, &c] {
        assert_eq!(master_seen_by(member), "bravo");
    }
    assert_eq!(
        a.fails(&["fleet", "check-authority", "charlie"]),
        "not_master"
    );
    b.ok(&["fleet", "check-authority", "charlie"]);
    assert_eq!(b.view_of("bravo")["role"], "master");
    assert_eq!(a.fails(&["fleet", "move-master", "nobody"]), "not_a_member");

    // With charlie down, the move is refused and nothing changes.
    c.stop();
    assert_eq!(
        b.fails(&["fleet", "move-master", "alpha"]),
        "member_unavailable"
    );
    for member in [&a, &b] {
        assert_eq!(master_seen_by(member), "bravo");
    }

    // Forced, the reachable members move; charlie keeps trusting the old master.
    let forced = b.run(&["fleet", "move-master", "--force", "alpha"]);
    assert_eq!(
        forced.status.code(),
        Some(1),
        "incomplete: charlie missed it"
    );
    assert_eq!(members::json(&forced)["data"]["master"], "alpha");
    c.restart();
    assert_eq!(master_seen_by(&a), "alpha");
    assert_eq!(master_seen_by(&c), "bravo");
    let stale = a.view_of("charlie");
    assert_eq!(stale["in_sync"], false);
    assert_eq!(stale["status"]["roster"]["master"], "bravo");
    assert_eq!(
        a.fails(&["fleet", "check-authority", "charlie"]),
        "not_master"
    );
    b.ok(&["fleet", "check-authority", "charlie"]);

    // Repeating the move once charlie is back brings it up to date.
    let repeated = a.ok(&["fleet", "move-master", "alpha"]);
    assert_eq!(repeated["complete"], true);
    assert_eq!(master_seen_by(&c), "alpha");
    a.ok(&["fleet", "check-authority", "charlie"]);
    assert_eq!(
        b.fails(&["fleet", "check-authority", "charlie"]),
        "not_master"
    );
}

#[test]
fn any_enrolled_member_may_move_the_role_but_only_the_master_holds_authority() {
    let a = TestMember::start("alpha");
    let b = TestMember::start("bravo");
    enrol(&a, &b);
    // The operator can move the role from a member that is not master, e.g. when the
    // master is gone; authority follows the recorded master, not who ran the command.
    b.ok(&["fleet", "move-master", "bravo"]);
    assert_eq!(master_seen_by(&a), "bravo");
    assert_eq!(
        a.fails(&["fleet", "check-authority", "bravo"]),
        "not_master"
    );
    b.ok(&["fleet", "check-authority", "alpha"]);
}

#[test]
fn macos_rollout_reports_master_last_and_accepts_a_verified_fleet_without_credentials() {
    let master = TestMember::start("alpha");
    let worker = TestMember::start("bravo");
    enrol(&master, &worker);
    let status = master.ok(&["fleet", "macos-update", "status"]);
    assert_eq!(status["members"][0]["name"], "bravo");
    assert_eq!(status["members"][1]["name"], "alpha");
    assert_eq!(
        worker.fails(&["fleet", "macos-update", "status"]),
        "not_fleet_master"
    );
    let machine = master.ok(&["machine"]);
    let label = format!(
        "macOS {}-{}",
        machine["os_version"].as_str().unwrap(),
        machine["os_build"].as_str().unwrap()
    );
    assert_eq!(
        master.ok(&[
            "fleet",
            "macos-update",
            "apply",
            "--label",
            &label,
            "--password-helper",
            "/no-such-helper"
        ])["state"],
        "complete"
    );

    // A real encrypted run verifies the requested key before executing its command.
    let key = status["members"][0]["key"].as_str().unwrap();
    let out = master.run(&[
        "run",
        "--member",
        "bravo",
        "--require-peer-key",
        key,
        "--",
        "/usr/bin/true",
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn macos_reboot_hold_checks_outgoing_placements_and_releases_with_its_run() {
    use std::{
        io::{BufRead, BufReader},
        process::Stdio,
    };
    let master = TestMember::start("alpha");
    let worker = TestMember::start("bravo");
    enrol(&master, &worker);
    let mut placed = crate::processes::command(env!("CARGO_BIN_EXE_elsecall"))
        .env("HOME", master.home())
        .current_dir(master.home())
        .args([
            "run",
            "--member",
            "bravo",
            "--",
            "/bin/sh",
            "-c",
            "echo ready; cat >/dev/null",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut started = String::new();
    BufReader::new(placed.stdout.take().unwrap())
        .read_line(&mut started)
        .unwrap();
    assert_eq!(started.trim(), "ready");
    let hold = r#"/usr/bin/curl -fsS --noproxy '*' --unix-socket "$HOME/Library/Application Support/Elsecall/service.sock" -X POST "http://localhost/v1/runs/$ELSECALL_RUN_ID/reboot-hold""#;
    let capacity = master.ok(&["runs", "--limit", "1"])["member"]["capacity"]["capacity"]
        .as_f64()
        .unwrap()
        .to_string();
    let request = [
        "run", "--pinned", "--size", &capacity, "--", "/bin/sh", "-c", hold,
    ];
    assert!(
        !master.run(&request).status.success(),
        "reboot would kill the outbound placement"
    );
    drop(placed.stdin.take());
    assert!(placed.wait().unwrap().success());
    assert!(
        !master
            .run(&[
                "run", "--pinned", "--size", "0.001", "--", "/bin/sh", "-c", hold
            ])
            .status
            .success(),
        "a fractional grant cannot close admission"
    );
    assert!(
        master.run(&request).status.success(),
        "only the installer run is active"
    );
    assert!(
        master
            .run(&["run", "--member", "bravo", "--", "/usr/bin/true"])
            .status
            .success(),
        "grant exit releases the reboot hold"
    );
}
