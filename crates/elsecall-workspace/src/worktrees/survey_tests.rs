//! What needs a worktree without a look into its files.
use super::*;
use crate::worktrees::{judgment::Outcome, test_mac::*};
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
};

#[test]
fn whatever_uses_or_holds_a_worktree_keeps_it() {
    let mut mac = mac();
    let free = mac.worktree("free");
    let locked = mac.worktree("locked");
    git(&mac.main, &["worktree", "lock", locked.to_str().unwrap()]);
    let outer = mac.worktree("outer");
    let inner = outer.join("node_modules/inner");
    git(
        &mac.main,
        &["worktree", "add", "-q", "--detach", inner.to_str().unwrap()],
    );
    let listed = mac.worktree("listed");
    mac.keep_list().add(&listed).unwrap();
    let inside = mac.worktree("inside");
    let named = mac.worktree("named");
    let aliased = mac.worktree("aliased");
    symlink(&aliased, mac.home.join("alias")).unwrap();
    let beside = mac.worktree("beside");
    let arguments = |all: &[&str]| all.iter().map(|a| (*a).to_owned()).collect();
    mac.running = Running(Some(vec![
        (71, inside.join("src"), arguments(&["sh"])),
        (
            72,
            "/".into(),
            arguments(&["vim", &format!("{}/a", named.display())]),
        ),
        (
            73,
            "/".into(),
            arguments(&["vim", &format!("{}/alias/a", mac.home.display())]),
        ),
        (
            74,
            named.parent().unwrap().into(),
            arguments(&["vim", "./beside/new"]),
        ),
    ]));
    let run = mac.worktree("run");
    mac.run_in("r-1", Some(&run));
    // A lease from before leases recorded their folder says nothing about others.
    mac.run_in("r-2", None);

    let report = mac.report();
    for (path, reason) in [
        (&locked, "locked"),
        (&outer, "contains_checkout"),
        (&listed, "keep_listed"),
        (&inside, "process_using"),
        (&named, "process_using"),
        (&aliased, "process_using"),
        (&beside, "process_using"),
        (&run, "elsecall_run_active"),
    ] {
        assert_eq!(found(&report, path), [reason], "{}", path.display());
        assert_eq!(judged(&report, path).outcome, Outcome::Kept);
    }
    assert!(found(&report, &free).is_empty());
    assert!(
        report
            .worktrees
            .iter()
            .all(|judged| judged.path != mac.main.to_str().unwrap()),
        "the main checkout is never judged"
    );
}

/// A process that was started in a folder and then left it.
struct MovedOn(PathBuf);
impl Processes for MovedOn {
    fn all(&self, _: &Cancellation) -> Result<Vec<ProcessPaths>, Cause> {
        Ok(vec![ProcessPaths {
            pid: 71,
            directory: Some("/".into()),
            started_in: Some(self.0.clone()),
            paths: Vec::new(),
            arguments: vec![b"node".into(), b"./../named/server.js".into()],
        }])
    }
}

#[test]
fn a_process_that_moved_on_still_uses_where_it_was_started() {
    let mac = mac();
    let [started, named, free] = ["started", "named", "free"].map(|name| mac.worktree(name));
    let mut survey = mac.survey();
    survey.processes = Box::new(MovedOn(started.clone()));
    let report = survey.report(&Cancellation::default()).unwrap();
    for path in [&started, &named] {
        assert_eq!(
            found(&report, path),
            ["process_using"],
            "{}",
            path.display()
        );
    }
    assert!(found(&report, &free).is_empty());
}

#[test]
fn a_run_in_a_submodule_uses_the_worktree() {
    let mac = mac();
    let kit = mac.outside().join("kit");
    fs::create_dir(&kit).unwrap();
    git(&kit, &["init", "-q", "-b", "main"]);
    commit(&kit, "kit.txt", "x\n");
    let kit = kit.to_str().unwrap();
    git(
        &mac.main,
        &["submodule", "--quiet", "add", kit, "vendor/kit"],
    );
    git(&mac.main, &["commit", "-q", "-m", "kit"]);
    let [free, used] = ["free", "used"].map(|name| mac.worktree(name));
    for path in [&free, &used] {
        git(path, &["submodule", "--quiet", "update", "--init"]);
    }
    mac.run_in("r-1", Some(&used.join("vendor/kit")));
    let report = mac.report();
    assert_eq!(found(&report, &used), ["elsecall_run_active"]);
    assert!(found(&report, &free).is_empty());
}

#[test]
fn a_home_reached_through_a_link_hides_no_owner() {
    let mut mac = mac();
    let path = mac.worktree("one");
    let other = mac.outside().join("other-home");
    symlink(&mac.home, &other).unwrap();
    let through = other.join(".t3/worktrees/acme/one");
    mac.running = Running(Some(vec![(
        71,
        "/".into(),
        vec![through.display().to_string()],
    )]));
    assert_eq!(found(&mac.report(), &path), ["process_using"]);
    mac.running = Running(Some(Vec::new()));
    mac.keep_list().add(&other.join(".t3/worktrees")).unwrap();
    assert_eq!(found(&mac.report(), &path), ["keep_listed"]);
}

#[test]
fn a_check_that_fails_is_named() {
    let mut mac = mac();
    let path = mac.worktree("one");
    mac.running = Running(None);
    assert_eq!(
        found(&mac.report(), &path),
        ["cannot_tell processes unreadable"]
    );
    mac.running = Running(Some(Vec::new()));
    fs::create_dir_all(mac.home.join("private")).unwrap();
    fs::write(mac.home.join("private/keep.json"), "damaged").unwrap();
    assert_eq!(
        found(&mac.report(), &path),
        ["cannot_tell keep_list unreadable"]
    );
    fs::remove_file(mac.home.join("private/keep.json")).unwrap();
    fs::write(mac.home.join("records.sqlite"), "damaged").unwrap();
    assert_eq!(
        found(&mac.report(), &path),
        ["cannot_tell elsecall_runs unreadable"]
    );
}

#[test]
fn a_folder_put_in_a_worktrees_place_is_not_judged_as_that_worktree() {
    let mac = mac();
    let remote = mac.outside().join("remote.git");
    let cloned = mac.worktree("cloned");
    fs::remove_dir_all(&cloned).unwrap();
    git(
        &mac.home,
        &[
            "clone",
            "-q",
            "-b",
            "main",
            remote.to_str().unwrap(),
            cloned.to_str().unwrap(),
        ],
    );
    // Another worktree's folder moved here, without telling git.
    let (moved, from) = (mac.worktree("moved"), mac.worktree("from"));
    fs::remove_dir_all(&moved).unwrap();
    fs::rename(&from, &moved).unwrap();
    let report = mac.report();
    for path in [&cloned, &moved] {
        assert_eq!(
            found(&report, path),
            ["cannot_tell folder not_registered"],
            "{}",
            path.display()
        );
    }
}

#[test]
fn what_git_cannot_place_is_listed_apart_with_its_cause() {
    let mac = mac();
    let gone = mac.worktree("gone");
    fs::remove_dir_all(&gone).unwrap();
    let group = mac.home.join(".t3/worktrees/acme");
    let leftover = group.join("leftover");
    fs::create_dir_all(leftover.join("build")).unwrap();
    // Moved by hand, so git still has it where it was.
    let moved = group.join("moved-away");
    fs::rename(mac.worktree("moved"), &moved).unwrap();
    // Its repository is out of reach, as on a volume that is not mounted.
    let other = mac.home.join("Developer/other");
    git(
        &mac.home,
        &["init", "-q", "-b", "main", other.to_str().unwrap()],
    );
    commit(&other, "a", "x");
    let stranded = group.join("stranded");
    git(
        &other,
        &["worktree", "add", "-q", stranded.to_str().unwrap()],
    );
    fs::rename(&other, mac.outside().join("unmounted")).unwrap();
    let unlinked = mac.worktree("unlinked");
    fs::remove_file(unlinked.join(".git")).unwrap();
    // One folder for a task on two repositories, the second of which is only known
    // from here.
    let far = mac.outside().join("far");
    git(
        &mac.home,
        &["init", "-q", "-b", "main", far.to_str().unwrap()],
    );
    commit(&far, "a", "x");
    let task = group.join("task");
    let [app, lib] = ["app", "libs/kit"].map(|name| task.join(name));
    for (repository, at) in [(&mac.main, &app), (&far, &lib)] {
        git(
            repository,
            &["worktree", "add", "-q", "--detach", at.to_str().unwrap()],
        );
    }
    let closed = mac.home.join(".t3/worktrees/closed");
    fs::create_dir(&closed).unwrap();
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();

    let report = mac.report();
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o700)).unwrap();
    let missing: Vec<_> = report.missing.iter().map(|m| m.path.as_str()).collect();
    assert_eq!(missing.len(), 2);
    assert!(missing.contains(&gone.to_str().unwrap()));
    assert_eq!(report.leftover_folders, [leftover.to_str().unwrap()]);
    let of = |unread: &[Unread]| -> Vec<_> {
        unread
            .iter()
            .map(|u| (PathBuf::from(&u.path), u.cause))
            .collect()
    };
    assert_eq!(
        of(&report.unresolved_folders),
        [
            (stranded, Cause::RepositoryMissing),
            (moved, Cause::NotRegistered),
            (unlinked, Cause::GitFileMissing)
        ]
    );
    assert_eq!(of(&report.unread_folders), [(closed, Cause::Unreadable)]);
    let judged: Vec<_> = report
        .worktrees
        .iter()
        .map(|w| Path::new(&w.path))
        .collect();
    assert_eq!(judged, [&app, &lib]);
    assert!(report.unread_repositories.is_empty());
}

#[test]
fn a_scan_that_is_called_off_reports_nothing_and_a_late_one_knows_nothing() {
    let mac = mac();
    mac.worktree("one");
    let scan = Cancellation::default();
    scan.call_off();
    assert!(mac.survey().report(&scan).is_err());
    let late = mac
        .survey()
        .report(&Cancellation::within(Default::default()))
        .unwrap();
    assert!(late.worktrees.is_empty() && !late.unread_folders.is_empty());
}
