use crate::members::{TestMember, enrol};
use std::{
    fs,
    time::{Duration, Instant},
};

#[test]
fn scans_are_local_persistent_and_visible_to_the_fleet() {
    let master = TestMember::start("mac-mini");
    let mut member = TestMember::start("macbook-pro");
    enrol(&master, &member);
    let status = member.ok(&["storage"]);
    assert_eq!(status["hour"], 3);
    assert_eq!(status["every_hours"], 24);
    assert_eq!(
        member.fails(&["storage", "schedule", "--every-hours", "5"]),
        "invalid_schedule"
    );
    let schedule = member.ok(&["storage", "schedule", "--every-hours", "6", "--hour", "1"]);
    assert_eq!(schedule["every_hours"], 6);
    let root = member.home().join(".t3/worktrees");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("private-file"), vec![42u8; 65536]).unwrap();
    fs::write(member.home().join("outside"), vec![7u8; 1048576]).unwrap();
    std::os::unix::fs::symlink(member.home(), root.join("link")).unwrap();
    let before = member.ok(&["storage"])["scanned_at"].clone();
    member.ok(&["storage", "scan"]);
    let deadline = Instant::now() + Duration::from_secs(30);
    let report = loop {
        let r = member.ok(&["storage"]);
        assert_eq!(r["failed"], false, "{r}");
        if r["running"] == false && r["scanned_at"] != before {
            break r;
        }
        assert!(Instant::now() < deadline, "{r}");
        std::thread::sleep(Duration::from_millis(100));
    };
    let worktrees = report["categories"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["category"] == "worktrees")
        .unwrap();
    assert!((65536..1048576).contains(&worktrees["bytes"].as_u64().unwrap()));
    assert!(!report.to_string().contains("private-file"));
    assert_eq!(
        master.view_of("macbook-pro")["status"]["copies"]["storage"],
        report
    );
    member.stop();
    member.restart();
    assert_eq!(member.ok(&["storage"]), report);
}

#[test]
fn overdue_storage_scan_runs_after_restart_without_a_manual_request() {
    let mut member = TestMember::start("mac-mini");
    member.stop();
    let previous = "2024-01-01T00:00:00.000Z";
    fs::write(
        member.data().join("storage-history.json"),
        serde_json::json!([{"at":previous,"day":19723,"sizes":{}}]).to_string(),
    )
    .unwrap();
    member.restart();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let report = member.ok(&["storage"]);
        assert_eq!(report["failed"], false, "{report}");
        if report["scanned_at"].is_string() && report["scanned_at"] != previous {
            assert!(report["categories"].as_array().unwrap().len() >= 3);
            break;
        }
        assert!(Instant::now() < deadline, "{report}");
        std::thread::sleep(Duration::from_millis(100));
    }
}
