//! What needs a worktree, and what its files would lose, in whole reports.
use super::*;
use crate::worktrees::{judgment::Outcome, sessions::Unanswered, test_mac::*};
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
    let report = survey
        .report(&Elsewhere::default(), &Cancellation::default())
        .unwrap();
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

/// Gives the project a submodule.
fn with_kit() -> Mac {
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
    git(&mac.main, &["push", "-q", "origin", "main"]);
    mac
}
/// A worktree with the submodule checked out.
fn with_its_kit(mac: &Mac, name: &str) -> PathBuf {
    let path = mac.worktree(name);
    git(&path, &["submodule", "--quiet", "update", "--init"]);
    path
}

#[test]
fn a_run_in_a_submodule_uses_the_worktree() {
    let mac = with_kit();
    let [free, used] = ["free", "used"].map(|name| with_its_kit(&mac, name));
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
fn a_checkout_whose_settings_name_another_folder_is_not_judged_by_that_ones_files() {
    let mac = with_kit();
    git(&mac.main, &["config", "extensions.worktreeConfig", "true"]);
    let [free, sent] = ["free", "sent"].map(|name| mac.worktree(name));
    let elsewhere = [
        "config",
        "--worktree",
        "core.worktree",
        free.to_str().unwrap(),
    ];
    git(&sent, &elsewhere);
    // Moved by hand, which git repairs only for the worktree itself: its submodule still
    // names the old place, where there is another one now.
    let old = with_its_kit(&mac, "old");
    let moved = old.with_file_name("moved");
    fs::rename(&old, &moved).unwrap();
    git(&mac.main, &["worktree", "repair", moved.to_str().unwrap()]);
    let at = old.to_str().unwrap();
    git(
        &mac.main,
        &["worktree", "add", "-q", "--detach", at, "main"],
    );
    git(&old, &["submodule", "--quiet", "update", "--init"]);

    let report = mac.report();
    let other = |check: &str| format!("cannot_tell {check} other_working_tree");
    assert_eq!(found(&report, &sent), [other("folder")]);
    assert_eq!(
        found(&report, &moved),
        [other("elsecall_runs"), other("submodule_worktrees")]
    );
    let reasons = serde_json::to_value(&judged(&report, &moved).reasons).unwrap();
    assert_eq!(
        reasons[0]["path"],
        moved.join("vendor/kit").to_str().unwrap()
    );
    for path in [&free, &old] {
        assert!(found(&report, path).is_empty(), "{}", path.display());
    }
}

#[test]
fn a_copy_keeps_the_worktree_it_was_made_from() {
    let mac = mac();
    let [free, original] = ["free", "original"].map(|name| mac.worktree(name));
    let copy = mac.home.join("Developer/copy");
    let mut copying = std::process::Command::new("/bin/cp");
    copying.args([Path::new("-R"), &original, &copy]);
    let copied = elsecall_host::child_start::output(&mut copying).unwrap();
    assert!(copied.status.success());
    // It works only as long as git has the original's entry.
    assert_eq!(git(&copy, &["branch", "--show-current"]), "original");
    let report = mac.report();
    assert_eq!(found(&report, &original), ["used_by_copy"]);
    let reasons = serde_json::to_value(&judged(&report, &original).reasons).unwrap();
    assert_eq!(reasons[0]["path"], copy.to_str().unwrap());
    assert!(found(&report, &free).is_empty());
}

#[test]
fn a_folder_for_worktrees_on_a_volume_that_is_not_mounted_is_out_of_reach() {
    let mac = mac();
    let one = mac.worktree("one");
    let codex = mac.home.join(".codex");
    fs::create_dir(&codex).unwrap();
    symlink("/not/there", codex.join("worktrees")).unwrap();
    let report = mac.report();
    assert_eq!(report.unread_folders.len(), 1);
    assert_eq!(
        found(&report, &one),
        ["cannot_tell borrowed_objects unreadable"]
    );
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
    assert!(mac.survey().report(&Elsewhere::default(), &scan).is_err());
    let late = mac
        .survey()
        .report(
            &Elsewhere::default(),
            &Cancellation::within(Default::default()),
        )
        .unwrap();
    assert!(late.worktrees.is_empty() && !late.unread_folders.is_empty());
}

#[test]
fn an_open_session_or_one_that_cannot_be_asked_about_keeps_a_worktree() {
    let mut mac = mac();
    let (open, other) = (mac.worktree("open"), mac.worktree("other"));
    mac.owner.open = vec![open.join("src")];
    let report = mac.report();
    assert_eq!(found(&report, &open), ["open_session"]);
    assert!(found(&report, &other).is_empty());
    mac.owner.silent = true;
    assert_eq!(
        found(&mac.report(), &other),
        ["cannot_tell t3_code_threads no_answer"]
    );
}

#[test]
fn a_session_that_is_not_shown_is_listed_for_whoever_reads_the_report() {
    let mut mac = mac();
    let one = mac.worktree("one");
    mac.owner.unanswered = vec![Unanswered {
        id: "t-1".into(),
        open: true,
        cause: Cause::TimedOut,
    }];
    let report = mac.report();
    assert!(found(&report, &one).is_empty());
    let sessions = serde_json::json!([
        {"tool": "t3_code", "session": "t-1", "open": true, "cause": "timed_out"}
    ]);
    let listed = |value: serde_json::Value| value["unanswered_sessions"].clone();
    assert_eq!(listed(serde_json::to_value(&report).unwrap()), sessions);
    // Without them a summary would read as if there were none.
    let summary = serde_json::to_value(report.summary()).unwrap();
    assert_eq!(listed(summary), sessions);
}

#[test]
fn a_program_in_a_checkout_is_not_asked() {
    let mac = mac();
    let one = mac.worktree("one");
    let bin = mac.outside().join("bin");
    for folder in [
        &bin,
        &mac.main.join("node_modules"),
        &one.join("node_modules"),
    ] {
        fs::create_dir_all(folder).unwrap();
        fs::write(folder.join("tool"), "").unwrap();
    }
    symlink(one.join("node_modules/tool"), bin.join("into")).unwrap();
    symlink(bin.join("tool"), mac.main.join("node_modules/out")).unwrap();
    let report = |t3: PathBuf| {
        let elsewhere = Elsewhere {
            t3: Some(t3),
            ..Default::default()
        };
        let report = mac.survey().report(&elsewhere, &Cancellation::default());
        found(&report.unwrap(), &one)
    };
    assert!(report(bin.join("tool")).is_empty());
    for inside in [
        mac.main.join("node_modules/tool"),
        one.join("node_modules/tool"),
        bin.join("into"),
        mac.main.join("node_modules/out"),
    ] {
        assert_eq!(
            report(inside.clone()),
            ["cannot_tell t3_code_threads program_in_checkout"],
            "{}",
            inside.display()
        );
    }
}

#[test]
fn history_kept_in_another_way_than_files_cannot_be_told() {
    let mac = mac();
    let other = mac.home.join("Developer/other");
    let at = other.to_str().unwrap();
    git(
        &mac.home,
        &["init", "-q", "-b", "main", "--ref-format=reftable", at],
    );
    commit(&other, "a", "x");
    let one = mac.home.join(".t3/worktrees/other/one");
    git(
        &other,
        &["worktree", "add", "-q", "--detach", one.to_str().unwrap()],
    );
    assert_eq!(
        found(&mac.report(), &one),
        ["cannot_tell quiet unsupported_ref_storage"]
    );
}

#[test]
fn a_worktree_must_be_quiet_for_a_week_also_when_its_session_is_done() {
    let mut mac = mac();
    let done = mac.worktree("done");
    let nobodys = mac.worktree("nobodys");
    // It went on for a day after the last change to a file.
    mac.owner.used = vec![(done.clone(), Timestamp::now().after(DAY))];
    let recent = &["recent_activity"][..];
    for (hours, done_reasons, other_reasons) in [
        (6 * 24, recent, recent),
        (7 * 24 + 1, recent, &[][..]),
        (8 * 24 + 1, &[], &[]),
    ] {
        mac.later = Duration::from_secs(hours * 60 * 60);
        let report = mac.report();
        assert_eq!(found(&report, &done), done_reasons, "{hours}");
        assert_eq!(found(&report, &nobodys), other_reasons, "{hours}");
    }
    let report = mac.report();
    let quiet = judged(&report, &nobodys);
    assert!(quiet.allocated_bytes_may_be_shared > Some(0) && quiet.last_activity.is_some());
    // A run that ended says when the worktree was used, although no file changed.
    mac.run_in("r-1", Some(&done));
    let ended = Timestamp::now().after(mac.later).millis();
    rusqlite::Connection::open(mac.home.join("records.sqlite"))
        .unwrap()
        .execute(
            "UPDATE requests SET state = 'ended', completed = 1, requested_at = ?1",
            [ended as i64],
        )
        .unwrap();
    assert_eq!(found(&mac.report(), &done), ["recent_activity"]);
}

#[test]
fn what_depends_on_a_worktree_keeps_it() {
    let mac = mac();
    let linked = mac.worktree("linked");
    fs::create_dir_all(linked.join("node_modules")).unwrap();
    symlink(linked.join("node_modules"), mac.main.join("node_modules")).unwrap();
    symlink(&linked, mac.home.join("Developer/current")).unwrap();

    // A submodule keeps its objects in the worktree's own git directory.
    let library = mac.outside().join("library");
    git(mac.outside(), &["init", "-q", "-b", "main", "library"]);
    commit(&library, "lib.txt", "x");
    git(
        &mac.main,
        &[
            "submodule",
            "add",
            "-q",
            library.to_str().unwrap(),
            "library",
        ],
    );
    git(&mac.main, &["commit", "-q", "-m", "library"]);
    git(&mac.main, &["push", "-q", "origin", "main"]);
    let with_submodule = |name: &str| {
        let worktree = mac.worktree(name);
        git(&worktree, &["submodule", "update", "-q", "--init"]);
        worktree
    };
    let lender = with_submodule("lender");
    let borrower = mac.home.join("Developer/borrower");
    git(
        &lender.join("library"),
        &["clone", "-q", "--shared", ".", borrower.to_str().unwrap()],
    );
    let outer = with_submodule("outer");
    let inner = mac.home.join(".t3/worktrees/library/inner");
    git(
        &outer.join("library"),
        &["worktree", "add", "-q", "--detach", inner.to_str().unwrap()],
    );
    // One cloned in place has its repository in the worktree itself.
    let in_place = mac.worktree("in-place");
    let own = in_place.join("library");
    git(
        &in_place,
        &["clone", "-q", library.to_str().unwrap(), "library"],
    );
    assert!(own.join(".git").is_dir());
    let far = mac.outside().join("far");
    git(
        &own,
        &["worktree", "add", "-q", "--detach", far.to_str().unwrap()],
    );
    // And there can be one in there that is not checked out now.
    let nested = mac.worktree("nested");
    let own = nested.join("library");
    git(
        &nested,
        &["clone", "-q", library.to_str().unwrap(), "library"],
    );
    let beside = mac.outside().join("beside");
    let kept_in = format!(
        "--separate-git-dir={}",
        own.join(".git/modules/x").display()
    );
    fs::create_dir(own.join(".git/modules")).unwrap();
    git(
        mac.outside(),
        &["clone", "-q", &kept_in, library.to_str().unwrap(), "beside"],
    );
    let further = mac.outside().join("further");
    git(
        &beside,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            further.to_str().unwrap(),
        ],
    );
    let free = with_submodule("free");
    let report = mac.report();
    for (path, reason) in [
        (&linked, "linked_from"),
        (&lender, "objects_borrowed"),
        (&outer, "submodule_worktree"),
        (&in_place, "submodule_worktree"),
        (&nested, "submodule_worktree"),
    ] {
        assert_eq!(found(&report, path), [reason], "{}", path.display());
    }
    assert!(found(&report, &free).is_empty());
    let named = serde_json::to_value(&judged(&report, &outer).reasons).unwrap();
    assert_eq!(named[0]["path"], inner.to_str().unwrap());
}

#[test]
fn a_folder_nobody_could_look_into_is_named_wherever_it_matters() {
    let mac = mac();
    let one = mac.worktree("one");
    let closed = mac.home.join("Developer/closed");
    fs::create_dir(&closed).unwrap();
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
    let report = mac.report();
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        found(&report, &one),
        ["cannot_tell borrowed_objects unreadable"]
    );
    let reason = serde_json::to_value(&judged(&report, &one).reasons[0]).unwrap();
    assert_eq!(reason["path"], closed.to_str().unwrap());
}

#[test]
fn files_that_are_nowhere_else_need_a_decision() {
    let mac = mac();
    fs::write(mac.main.join(".env"), "KEY=alpha").unwrap();
    let same = mac.worktree("same");
    fs::write(same.join(".env"), "KEY=alpha").unwrap();
    fs::create_dir(same.join("node_modules")).unwrap();
    fs::write(same.join("node_modules/x.js"), "x").unwrap();
    let differs = mac.worktree("differs");
    fs::write(differs.join(".env"), "KEY=omega").unwrap();
    let edited = mac.worktree("edited");
    fs::write(edited.join("src/deep/lib.txt"), "one\ntwo\n").unwrap();
    let untracked = mac.worktree("untracked");
    fs::write(untracked.join("src/deep/note.md"), "x").unwrap();
    let repository = mac.worktree("repository");
    let library = repository.join("node_modules/library");
    fs::create_dir_all(&library).unwrap();
    git(&library, &["init", "-q", "-b", "main"]);
    commit(&library, "own.txt", "mine");
    let bisecting = mac.worktree("bisecting");
    git(&bisecting, &["bisect", "start"]);

    let report = mac.report();
    assert!(found(&report, &same).is_empty());
    for (path, reason) in [
        (&differs, "ignored_files"),
        (&edited, "uncommitted_changes"),
        (&untracked, "untracked_files"),
        (&bisecting, "operation_in_progress"),
    ] {
        assert_eq!(found(&report, path), [reason], "{}", path.display());
        assert_eq!(judged(&report, path).outcome, Outcome::NeedsDecision);
    }
    let own = serde_json::to_value(&judged(&report, &repository).reasons).unwrap();
    assert_eq!(
        own[0]["examples"],
        serde_json::json!(["node_modules/library/.git"])
    );
    // Named, but never shown.
    let text = serde_json::to_string(&report).unwrap();
    assert!(text.contains(".env"));
    assert!(!text.contains("omega") && !text.contains("alpha"));
}

#[test]
fn files_git_does_not_answer_for_keep_the_worktree() {
    let mac = mac();
    let path = mac.worktree("one");
    let file = "src/deep/lib.txt";
    git(&path, &["update-index", "--assume-unchanged", file]);
    let hidden = ["cannot_tell working_tree hidden_from_git"];
    assert_eq!(found(&mac.report(), &path), hidden);
    git(&path, &["update-index", "--no-assume-unchanged", file]);
    let index = mac.main.join(".git/worktrees/one/index");
    let intact = fs::read(&index).unwrap();
    fs::write(&index, "damaged").unwrap();
    assert_eq!(
        found(&mac.report(), &path),
        // Nor for which submodules it has, with runs and worktrees of their own.
        [
            "cannot_tell elsecall_runs command_failed",
            "cannot_tell submodule_worktrees command_failed"
        ]
    );
    fs::write(&index, intact).unwrap();
    assert!(found(&mac.report(), &path).is_empty());
}
