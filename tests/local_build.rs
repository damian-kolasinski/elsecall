#![cfg(target_os = "macos")]
//! A local build names the commit it was built from, on this member and to the fleet.
use crate::members;
use members::{TestMember, enrol};

/// The checkout's HEAD, as the build script records it.
fn head() -> String {
    let output = crate::processes::command("git")
        .args([
            "-C",
            env!("CARGO_MANIFEST_DIR"),
            "rev-parse",
            "--short=8",
            "HEAD",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn a_local_build_reports_its_commit_in_status_and_to_the_fleet() {
    let a = TestMember::start("alpha");
    let b = TestMember::start("bravo");
    enrol(&a, &b);
    let commit = head();

    assert_eq!(a.ok(&["status"])["commit"], commit.as_str());
    let bravo = a.view_of("bravo");
    assert_eq!(bravo["build"]["commit"], commit.as_str(), "{bravo}");
    assert_eq!(a.view_of("alpha")["build"]["commit"], commit.as_str());
}
