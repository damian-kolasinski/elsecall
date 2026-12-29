//! `elsecall worktrees` on an isolated service whose home holds one project.
use crate::members::{TestMember, enrol};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

fn git(directory: &Path, arguments: &[&str]) {
    let output = crate::processes::command("/usr/bin/git")
        .current_dir(directory)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["-c", "user.name=Me", "-c", "user.email=me@example.com"])
        .args(arguments)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {arguments:?}: {output:?}");
}

/// A project with a first commit in the member's home.
struct Project {
    home: PathBuf,
    main: PathBuf,
}
impl Project {
    fn in_home_of(member: &TestMember) -> Self {
        let home = member.home().canonicalize().unwrap();
        let main = home.join("Developer/acme");
        fs::create_dir_all(&main).unwrap();
        git(&main, &["init", "-q", "-b", "main"]);
        fs::write(main.join("lib.txt"), "one\n").unwrap();
        git(&main, &["add", "-A"]);
        git(&main, &["commit", "-q", "-m", "first"]);
        Self { home, main }
    }
    fn worktree(&self, name: &str) -> PathBuf {
        let path = self.home.join(".t3/worktrees/acme").join(name);
        let at = path.to_str().unwrap();
        git(&self.main, &["worktree", "add", "-q", "-b", name, at]);
        path
    }
}

/// Waits for a scan that was asked for, and returns the whole status after it.
fn scanned(member: &TestMember) -> Value {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let summary = member.ok(&["worktrees", "--summary"]);
        if summary["running"] == false {
            return member.ok(&["worktrees"]);
        }
        assert!(Instant::now() < deadline, "{summary}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn scan(member: &TestMember) -> Value {
    let started = member.ok(&["worktrees", "scan"]);
    assert_eq!(started["report"], Value::Null);
    assert_eq!(started["running"], true);
    let status = scanned(member);
    assert_eq!(status["error"], Value::Null, "{status}");
    status
}

fn judged<'a>(status: &'a Value, path: &Path) -> &'a Value {
    status["report"]["worktrees"]
        .as_array()
        .unwrap()
        .iter()
        .find(|judged| judged["path"] == path.to_str().unwrap())
        .unwrap_or_else(|| panic!("{} is not in {status}", path.display()))
}

fn codes(judged: &Value) -> Vec<&str> {
    let reasons = judged["reasons"].as_array().unwrap().iter();
    reasons
        .filter(|reason| reason["cause"] != "not_checked")
        .map(|reason| reason["code"].as_str().unwrap())
        .collect()
}

#[test]
fn worktrees_are_reported_on_their_own_mac_and_left_alone() {
    let master = TestMember::start("mac-mini");
    let mut member = TestMember::start("macbook-pro");
    enrol(&master, &member);
    let project = Project::in_home_of(&member);
    let (free, used) = (project.worktree("free"), project.worktree("used"));
    fs::create_dir(free.with_file_name("left-over")).unwrap();
    let mut process = crate::processes::command("/bin/sleep")
        .arg("300")
        .current_dir(&used)
        .spawn()
        .unwrap();

    let first = member.ok(&["worktrees"]);
    assert_eq!(first["report"], Value::Null);
    assert_eq!(first["next_step"], "Run elsecall worktrees scan.");
    let status = scan(&member);
    let _ = process.kill();
    let _ = process.wait();
    assert_eq!(codes(judged(&status, &used)), ["process_using"]);
    assert!(codes(judged(&status, &free)).is_empty());
    // Checks that were not made keep it.
    assert_eq!(
        status["report"]["outcomes"],
        json!({"stale": 0, "needs_decision": 0, "kept": 2})
    );
    let only = member.ok(&["worktrees", "--outcome", "stale"]);
    assert_eq!(only["report"]["worktrees"], json!([]));
    assert_eq!(only["report"]["outcomes"], status["report"]["outcomes"]);
    // What a summary leaves out it counts, and never shows as an empty list.
    let summary = member.ok(&["worktrees", "--summary"]);
    let (short, whole) = (&summary["report"], &status["report"]);
    assert_eq!(short["reasons"], whole["reasons"]);
    assert_eq!(
        short["apart"],
        json!({"missing": 0, "leftover_folders": 1, "unresolved_folders": 0,
               "unread_repositories": 0, "unread_folders": 0})
    );
    for (name, list) in short["apart"].as_object().unwrap() {
        assert_eq!(whole[name].as_array().unwrap().len(), *list, "{name}");
        assert_eq!(short.get(name), None);
    }
    assert_eq!(short.get("worktrees"), None);
    for refused in [&["scan"][..], &["keep", "."]] {
        let arguments = [&["worktrees", "--outcome", "stale"], refused].concat();
        assert!(!member.run(&arguments).status.success(), "{arguments:?}");
    }

    // Nothing of it leaves the Mac or reaches the log.
    let view = master.view_of("macbook-pro").to_string();
    assert!(!view.contains("acme"), "{view}");
    assert!(!member.log().contains("acme"), "{}", member.log());

    member.stop();
    member.restart();
    assert_eq!(member.ok(&["worktrees"]), status, "kept across a restart");
    assert!(free.join("lib.txt").is_file() && used.join("lib.txt").is_file());
}

#[test]
fn the_keep_list_counts_from_the_next_answer_on() {
    let member = TestMember::start("mac-mini");
    let project = Project::in_home_of(&member);
    let free = project.worktree("free");
    scan(&member);
    assert_eq!(member.ok(&["worktrees", "keep"]), json!({"kept": []}));
    let group = free.parent().unwrap();
    let (folder, inside) = (group.to_str().unwrap(), free.to_str().unwrap());
    let kept = json!({"kept": [folder]});
    assert_eq!(member.ok(&["worktrees", "keep", folder]), kept);
    assert_eq!(member.ok(&["worktrees", "keep"]), kept);
    let status = member.ok(&["worktrees"]);
    assert_eq!(codes(judged(&status, &free)), ["keep_listed"]);
    assert_eq!(status["report"]["reasons"]["keep_listed"], 1);

    let refused = member.run(&["worktrees", "unkeep", inside]);
    let said = String::from_utf8_lossy(&refused.stdout) + String::from_utf8_lossy(&refused.stderr);
    assert!(!refused.status.success() && said.contains("worktree_not_kept"));
    assert!(
        said.contains(&format!("because {folder} is on the list")),
        "{said}"
    );
    assert_eq!(
        member.fails(&["worktrees", "unkeep", "/nowhere/acme"]),
        "worktree_not_kept"
    );
    assert_eq!(
        member.fails(&["worktrees", "keep", "/nowhere/acme"]),
        "invalid_worktree"
    );
    assert_eq!(
        member.ok(&["worktrees", "unkeep", folder]),
        json!({"kept": []})
    );
    let status = member.ok(&["worktrees"]);
    assert!(codes(judged(&status, &free)).is_empty(), "{status}");

    fs::write(member.data().join("worktrees/keep.json"), "damaged").unwrap();
    assert_eq!(member.fails(&["worktrees", "keep"]), "keep_list_unreadable");
    assert_eq!(
        member.fails(&["worktrees", "keep", folder]),
        "keep_list_unreadable"
    );
    let status = member.ok(&["worktrees"]);
    assert_eq!(status["kept"], Value::Null);
    assert_eq!(codes(judged(&status, &free)), ["cannot_tell"]);
}

#[test]
fn a_scan_still_waiting_for_room_when_the_service_stops_is_not_forgotten() {
    let mut mac = crate::placement::Machine::start("mac-mini", 10, 0.0, 1.0);
    mac.set_utilization(0.97);
    for how in ["killed", "told to stop"] {
        let waiting = mac.member.ok(&["worktrees", "scan"]);
        assert_eq!(waiting["running"], true);
        assert_eq!(waiting["error"], Value::Null, "{how}");
        if how == "killed" {
            mac.member.stop();
        } else {
            // The scan's request is then refused while the service still runs.
            assert!(mac.member.terminate_within(crate::processes::WAIT));
        }
        mac.member.restart();
        let status = mac.member.ok(&["worktrees"]);
        assert_eq!(status["error"]["code"], "worktree_scan_incomplete", "{how}");
        assert_eq!(status["running"], false);
    }
}

#[test]
fn a_scan_cut_short_or_not_saved_says_so() {
    let mut member = TestMember::start("mac-mini");
    let project = Project::in_home_of(&member);
    let free = project.worktree("free");
    let before = scan(&member);
    let state = member.data().join("worktrees");
    member.stop();
    fs::write(state.join("scanning"), "").unwrap();
    member.restart();
    let status = member.ok(&["worktrees"]);
    assert_eq!(status["error"]["code"], "worktree_scan_incomplete");
    assert_eq!(status["report"], before["report"]);

    // A folder in the report's place cannot be replaced by it.
    fs::remove_file(state.join("report.json")).unwrap();
    fs::create_dir_all(state.join("report.json/full")).unwrap();
    member.ok(&["worktrees", "scan"]);
    let status = scanned(&member);
    assert!(status["error"]["code"].is_string(), "{status}");
    assert_ne!(status["scanned_at"], before["scanned_at"]);
    assert_eq!(judged(&status, &free)["outcome"], "kept");
    // Nor is that forgotten, until a report is saved.
    member.stop();
    member.restart();
    let status = member.ok(&["worktrees"]);
    assert_eq!(status["error"]["code"], "worktree_scan_incomplete");
    fs::remove_dir_all(state.join("report.json")).unwrap();
    assert_eq!(scan(&member)["error"], Value::Null);
    assert!(!state.join("scanning").exists());
}
