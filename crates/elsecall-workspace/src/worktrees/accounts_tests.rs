//! That everything in a worktree has to be explained, in whole reports.
use crate::worktrees::{
    accounts::{Found, settle},
    contents::Status,
    index::Index,
    inventory::Noted,
    judgment::{Cause, Outcome},
    test_mac::*,
};
use elsecall_host::cancellation::Cancellation;
use std::{fs, path::Path, process::Command, time::Duration};

/// What the report names as the place of the only reason.
fn place(mac: &Mac, path: &Path) -> serde_json::Value {
    let report = mac.report();
    let reasons = serde_json::to_value(&judged(&report, path).reasons).unwrap();
    assert_eq!(reasons.as_array().unwrap().len(), 1, "{reasons}");
    reasons[0]["path"].clone()
}

#[test]
fn a_repository_git_passes_over_among_tracked_files_needs_a_decision() {
    let mac = mac();
    // Its files are those of the worktree, so git finds nothing changed.
    let nested = mac.worktree("nested");
    let deep = nested.join("src/deep");
    git(&deep, &["init", "-q", "-b", "main"]);
    git(&deep, &["add", "-A"]);
    git(&deep, &["commit", "-q", "-m", "mine"]);
    // A worktree of a repository nothing else leads to.
    let linked = mac.worktree("linked");
    let other = mac.outside().join("other");
    fs::create_dir(&other).unwrap();
    git(&other, &["init", "-q", "-b", "main"]);
    commit(&other, "lib.txt", "one\n");
    let aside = mac.outside().join("aside");
    git(
        &other,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "aside",
            aside.to_str().unwrap(),
        ],
    );
    fs::rename(aside.join(".git"), linked.join("src/deep/.git")).unwrap();
    for path in [&nested, &linked] {
        let ignored = ["status", "--porcelain", "--ignored", "-uall"];
        assert_eq!(git(path, &ignored), "", "{}", path.display());
    }

    let report = mac.report();
    for path in [&nested, &linked] {
        assert_eq!(found(&report, path), ["nested_repository"]);
        assert_eq!(judged(&report, path).outcome, Outcome::NeedsDecision);
        let git = path.join("src/deep/.git");
        assert_eq!(place(&mac, path), git.to_str().unwrap());
    }
}

#[test]
fn what_git_passes_over_without_a_word_keeps_the_worktree() {
    let mac = mac();
    let loose = mac.worktree("loose");
    fs::create_dir(loose.join("src/.git")).unwrap();
    fs::write(loose.join("src/.git/note.md"), "mine").unwrap();
    // It has no HEAD any more, and the folder has nothing else.
    let damaged = mac.worktree("damaged");
    fs::create_dir_all(damaged.join("old/.git/objects/12")).unwrap();
    fs::write(damaged.join("old/.git/objects/12/34"), "mine").unwrap();
    // The volume in it is empty, and cannot be written to.
    let mounted = mac.worktree("mounted");
    let disk = mounted.join("src/disk");
    fs::create_dir(&disk).unwrap();
    let image = mac.outside().join("disk.dmg");
    let _volume = Volume::mounted(&image, &disk, &["-readonly"]);

    let report = mac.report();
    for (path, cause, what) in [
        (&loose, "unknown_to_git", "src/.git"),
        (&damaged, "unknown_to_git", "old/.git"),
        (&mounted, "other_volume", "src/disk"),
    ] {
        let reason = format!("cannot_tell working_tree {cause}");
        assert_eq!(found(&report, path), [reason], "{}", path.display());
        assert_eq!(place(&mac, path), path.join(what).to_str().unwrap());
    }
}

#[test]
fn a_change_git_was_set_up_to_overlook_is_found() {
    let mac = mac();
    git(&mac.main, &["config", "core.trustctime", "false"]);
    git(&mac.main, &["config", "core.checkStat", "minimal"]);
    let path = mac.worktree("one");
    let file = path.join("src/deep/lib.txt");
    let written = fs::metadata(&file).unwrap().modified().unwrap();
    // git looks again at a file as new as the index, whatever its settings.
    let index = fs::File::options()
        .write(true)
        .open(mac.main.join(".git/worktrees/one/index"));
    index.unwrap().set_modified(written + DAY).unwrap();
    // What gives the change away is counted in seconds.
    std::thread::sleep(Duration::from_millis(1100));
    fs::write(&file, "two\n").unwrap();
    let file = fs::File::options().write(true).open(&file).unwrap();
    file.set_modified(written).unwrap();
    assert_eq!(git(&path, &["status", "--porcelain"]), "");
    assert_eq!(found(&mac.report(), &path), ["uncommitted_changes"]);
}

#[test]
fn a_file_git_takes_for_another_keeps_the_worktree() {
    let mac = case_sensitive_mac();
    commit(&mac.main, "Notes.md", "theirs\n");
    git(&mac.main, &["push", "-q", "origin", "main"]);
    // As when the repository was made on a volume that does not tell them apart.
    git(&mac.main, &["config", "core.ignorecase", "true"]);
    let path = mac.worktree("one");
    assert!(found(&mac.report(), &path).is_empty());
    fs::write(path.join("notes.md"), "mine\n").unwrap();
    assert_eq!(git(&path, &["status", "--porcelain", "-uall"]), "");
    assert_eq!(
        found(&mac.report(), &path),
        ["cannot_tell working_tree unknown_to_git"]
    );
    assert_eq!(place(&mac, &path), path.join("notes.md").to_str().unwrap());
}

#[test]
fn a_tracked_folder_is_not_taken_for_a_tools_when_its_name_is_spelled_otherwise() {
    let mac = mac();
    fs::write(mac.main.join(".gitignore"), "*.cfg\n").unwrap();
    commit(&mac.main, "package.json", "{}\n");
    commit(&mac.main, "Build/a.js", "one\n");
    git(&mac.main, &["push", "-q", "origin", "main"]);
    let path = mac.worktree("one");
    fs::rename(path.join("Build"), path.join("between")).unwrap();
    fs::rename(path.join("between"), path.join("build")).unwrap();
    assert!(found(&mac.report(), &path).is_empty());
    fs::write(path.join("build/local.cfg"), "mine\n").unwrap();
    assert_eq!(found(&mac.report(), &path), ["ignored_files"]);
}

#[test]
fn accounting_ends_when_the_scan_does() {
    let root = tempfile::tempdir().unwrap();
    let (index, noted) = (Index::default(), Noted::default());
    let found = Found {
        root: root.path(),
        main: None,
        index: &index,
        noted: &noted,
    };
    let status = Status {
        ignored: vec!["gone".into()],
        ..Default::default()
    };
    let work = Cancellation::within(Duration::ZERO);
    assert_eq!(settle(&found, &status, &work).err(), Some(Cause::TimedOut));
}

#[test]
fn ordinary_files_leave_nothing_to_explain() {
    let mac = mac();
    let (composed, decomposed) = ("caf\u{e9}", "cafe\u{301}");
    commit(&mac.main, &format!("{composed}/{composed}.txt"), "one\n");
    commit(&mac.main, "Readme.md", "one\n");
    git(&mac.main, &["push", "-q", "origin", "main"]);
    let path = mac.worktree("one");
    // The volume keeps names as they were written, and git writes composed letters.
    let rename = |from: &str, to: &str| {
        fs::rename(path.join(from), path.join("between")).unwrap();
        fs::rename(path.join("between"), path.join(to)).unwrap();
    };
    rename(
        &format!("{composed}/{composed}.txt"),
        &format!("{composed}/{decomposed}.txt"),
    );
    rename(composed, decomposed);
    rename("Readme.md", "README.md");
    let write = |file: &str, content: &str| {
        let file = path.join(file);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, content).unwrap();
    };
    // Ignored files in a folder of that name, the same as in the main checkout.
    write(&format!("{decomposed}/node_modules/x.js"), "x");
    write(&format!("{decomposed}/.env"), "KEY=same");
    fs::write(mac.main.join(composed).join(".env"), "KEY=same").unwrap();
    // It ignores itself.
    write(".venv/.gitignore", "*\n");
    write(".venv/pyvenv.cfg", "x");
    write(".venv/lib/python3/site.py", "x");
    fs::create_dir_all(path.join("empty/folder")).unwrap();
    let pipe = path.join("src/pipe");
    let made = Command::new("/usr/bin/mkfifo").arg(&pipe).status();
    assert!(made.unwrap().success());

    let names: Vec<_> = fs::read_dir(&path)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert!(names.contains(&decomposed.to_owned()), "{names:?}");
    assert!(names.contains(&"README.md".to_owned()), "{names:?}");
    assert_eq!(found(&mac.report(), &path), [""; 0]);
    // Beside them, a file of its own is still found.
    write(&format!("{decomposed}/scratch/{decomposed}.md"), "mine");
    assert_eq!(found(&mac.report(), &path), ["ignored_files"]);
}
