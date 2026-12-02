use super::*;
use crate::outputs::OutputFile;
use std::{collections::BTreeSet, path::Path, time::Duration};

fn path(text: &str) -> WorkspacePath {
    WorkspacePath::parse(text).unwrap()
}

fn file(at: &str, content: &[u8]) -> OutputFile {
    OutputFile {
        path: path(at),
        mode: 0o644,
        size: content.len() as u64,
        digest: Digest::of(content),
    }
}

fn change(output: &str) -> Changed {
    Changed {
        output: path(output),
        removed: Vec::new(),
        directories: Vec::new(),
        files: Vec::new(),
        skipped: Vec::new(),
    }
}

fn write(root: &Path, relative: &str, content: &str) {
    let file = root.join(relative);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, content).unwrap();
}

/// Every path under `root`, files with their content.
fn tree(root: &Path) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut pending = vec![root.to_owned()];
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(&directory).unwrap() {
            let entry = entry.unwrap();
            let relative = entry
                .path()
                .strip_prefix(root)
                .unwrap()
                .display()
                .to_string();
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                found.insert(format!("{relative}/"));
                pending.push(entry.path());
            } else if kind.is_symlink() {
                found.insert(format!("{relative}@"));
            } else {
                let content = std::fs::read_to_string(entry.path()).unwrap();
                found.insert(format!("{relative}={content}"));
            }
        }
    }
    found
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// A moment after everything written so far and before everything written next.
fn moment() -> SystemTime {
    std::thread::sleep(Duration::from_millis(20));
    let now = SystemTime::now();
    std::thread::sleep(Duration::from_millis(20));
    now
}

/// Returns `changes` with `contents` as what the member sends, all of it arriving.
fn return_all(
    root: &Path,
    changes: Vec<Changed>,
    since: SystemTime,
    contents: &[&[u8]],
) -> Returned {
    let confined = Confined::open(root).unwrap();
    let mut returning = Returning::prepare(&confined, changes, since);
    for (index, digest) in returning.wanted().into_iter().enumerate() {
        let content = contents
            .iter()
            .find(|c| Digest::of(c) == digest)
            .expect("only described content is wanted");
        let mut state = Receiving::default();
        returning.write(index, content, &mut state).unwrap();
        returning.complete(index, &mut state).unwrap();
    }
    returning.finish(&confined)
}

#[test]
fn a_returning_run_leaves_what_other_work_writes_in_the_same_output() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let since = moment();
    // A local run writing in the output while the placed run ran, with a bundle
    // still open for writing and a log of its own.
    write(root, "Logs/test-project/Local.log", "local, line 1");
    write(
        root,
        "Logs/test-project/results/Local.xcresult/Info.plist",
        "local",
    );
    let mut log = std::fs::OpenOptions::new()
        .append(true)
        .open(root.join("Logs/test-project/Local.log"))
        .unwrap();
    let mut placed = change("Logs/test-project");
    placed.directories = vec![path("Logs/test-project/results/Placed.xcresult")];
    placed.files = vec![
        file("Logs/test-project/Placed.log", b"placed"),
        file(
            "Logs/test-project/results/Placed.xcresult/Info.plist",
            b"placed bundle",
        ),
    ];
    let returned = return_all(root, vec![placed], since, &[b"placed", b"placed bundle"]);
    assert!(returned.shortfall.is_empty() && returned.notes.is_empty());
    // The local run carries on: its log and its bundle are where it left them.
    use std::io::Write as _;
    writeln!(log, ", line 2").unwrap();
    std::fs::write(
        root.join("Logs/test-project/results/Local.xcresult/tmp.XXXX"),
        "after",
    )
    .unwrap();
    assert_eq!(
        tree(&root.join("Logs/test-project")),
        set(&[
            "Local.log=local, line 1, line 2\n",
            "Placed.log=placed",
            "results/",
            "results/Local.xcresult/",
            "results/Local.xcresult/Info.plist=local",
            "results/Local.xcresult/tmp.XXXX=after",
            "results/Placed.xcresult/",
            "results/Placed.xcresult/Info.plist=placed bundle",
        ])
    );
    assert!(
        !tree(&root.join("Logs"))
            .iter()
            .any(|p| p.contains(".elsecall-")),
        "no areas are left behind"
    );
}

#[test]
fn removals_spare_what_changed_here_and_directories_that_still_hold_something() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(root, "out/stale.log", "old");
    write(root, "out/gone/a", "old");
    write(root, "out/shared/theirs", "old");
    write(root, "out/shared/mine", "mine");
    write(root, "kept/whole", "old");
    let since = moment();
    write(root, "out/busy.log", "being written here");
    write(root, "kept/mine", "mine");
    let mut out = change("out");
    out.removed = [
        "out/stale.log",
        "out/gone",
        "out/gone/a",
        "out/shared",
        "out/shared/theirs",
        "out/busy.log",
        "out/never-here",
    ]
    .map(path)
    .to_vec();
    // The run removed the whole output, which also holds the caller's own file.
    let mut whole = change("kept");
    whole.removed = vec![path("kept"), path("kept/whole")];
    let returned = return_all(root, vec![out, whole], since, &[]);
    assert!(returned.shortfall.is_empty());
    assert_eq!(
        tree(root),
        set(&[
            "kept/",
            "kept/mine=mine",
            "out/",
            "out/busy.log=being written here",
            "out/shared/",
            "out/shared/mine=mine",
        ])
    );
    assert_eq!(
        returned.notes,
        [
            "out/busy.log, which the run changed or removed in out, was kept: it changed here while the run ran.",
            "kept, which the run removed, was kept: it holds files of yours.",
        ]
    );
    // An output removed whole, with nothing of the caller's in it, is gone.
    write(root, "solo/a", "old");
    let since = moment();
    let mut solo = change("solo");
    solo.removed = vec![path("solo"), path("solo/a")];
    return_all(root, vec![solo], since, &[]);
    assert!(!root.join("solo").exists());
}

#[test]
fn a_file_turns_into_a_directory_and_back_and_what_is_in_the_way_stays() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(root, "out/was-file", "old");
    write(root, "out/was-directory/a", "old");
    write(root, "out/theirs-file", "mine");
    write(root, "out/theirs-directory/inside", "mine");
    let since = moment();
    let mut out = change("out");
    out.removed = ["out/was-file", "out/was-directory", "out/was-directory/a"]
        .map(path)
        .to_vec();
    out.directories = vec![path("out/was-file"), path("out/theirs-file")];
    out.files = vec![
        file("out/was-file/inside", b"new"),
        file("out/was-directory", b"now a file"),
        file("out/theirs-directory", b"a file"),
        file("out/theirs-file/x", b"x"),
    ];
    let returned = return_all(
        root,
        vec![out],
        since,
        &[b"new", b"now a file", b"a file", b"x"],
    );
    assert_eq!(
        tree(&root.join("out")),
        set(&[
            "theirs-directory/",
            "theirs-directory/inside=mine",
            "theirs-file=mine",
            "was-directory=now a file",
            "was-file/",
            "was-file/inside=new",
        ])
    );
    let mut warnings = returned.shortfall.warnings();
    warnings.sort();
    assert_eq!(
        warnings,
        [
            "out/theirs-file and 2 more were not returned: something of another kind is in their place here, and is kept."
        ]
    );
}

#[test]
fn nothing_is_written_or_removed_through_a_link() {
    let temp = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(outside.path(), "victim", "outside");
    std::fs::create_dir(root.join("out")).unwrap();
    std::os::unix::fs::symlink(outside.path(), root.join("out/link")).unwrap();
    let since = moment();
    let mut out = change("out");
    out.removed = vec![path("out/link/victim")];
    out.files = vec![file("out/link/planted", b"planted")];
    let returned = return_all(root, vec![out], since, &[b"planted"]);
    assert_eq!(tree(outside.path()), set(&["victim=outside"]));
    assert_eq!(
        returned.shortfall.entries()[0].cause,
        Cause::OutsideWorkspace
    );
}

#[test]
fn content_the_caller_already_has_is_not_asked_for() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(root, "out/same", "same");
    write(root, "out/other-mode", "mode");
    let confined = Confined::open(root).unwrap();
    let mut out = change("out");
    out.files = vec![
        file("out/same", b"same"),
        OutputFile {
            mode: 0o600,
            ..file("out/other-mode", b"mode")
        },
    ];
    let returning = Returning::prepare(&confined, vec![out], moment());
    assert!(returning.wanted().is_empty());
    let returned = returning.finish(&confined);
    assert!(returned.shortfall.is_empty());
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(root.join("out/other-mode"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    assert_eq!(
        tree(&root.join("out")),
        set(&["other-mode=mode", "same=same"])
    );
}

#[test]
fn a_blob_that_does_not_arrive_never_keeps_the_others_from_coming_back() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::write(root.join("result.txt"), "old").unwrap();
    write(root, "logs/b.txt", "old b");
    write(root, "logs/stale.txt", "old");
    let confined = Confined::open(root).unwrap();
    let mut result = change("result.txt");
    result.files = vec![file("result.txt", b"new")];
    let mut logs = change("logs");
    logs.files = vec![file("logs/a.txt", b"A"), file("logs/b.txt", b"B")];
    let mut returning = Returning::prepare(&confined, vec![result, logs], moment());
    for (index, digest) in returning.wanted().into_iter().enumerate() {
        if digest == Digest::of(b"A") {
            let mut state = Receiving::default();
            returning.write(index, b"A", &mut state).unwrap();
            returning.complete(index, &mut state).unwrap();
        } else if digest == Digest::of(b"B") {
            // Part of it arrived before the member gave up on it.
            let mut state = Receiving::default();
            returning.write(index, b"", &mut state).unwrap();
            drop(state);
            returning.fail(index, Cause::TransferError, None);
        } else {
            returning.fail(index, Cause::Unreadable, Some("EIO".into()));
        }
    }
    let returned = returning.finish(&confined);
    assert_eq!(
        tree(root),
        set(&[
            "logs/",
            "logs/a.txt=A",
            "logs/b.txt=old b",
            "logs/stale.txt=old",
            "result.txt=old",
        ]),
        "what did not arrive leaves the caller's version, and no areas are left"
    );
    let mut warnings = returned.shortfall.warnings();
    warnings.sort();
    assert_eq!(
        warnings,
        [
            "logs/b.txt was not returned: the transfer failed.",
            "result.txt was not returned: it could not be read on the member (EIO).",
        ]
    );
}

#[test]
fn an_abandoned_return_applies_nothing_and_leaves_no_areas() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(root, "out/a", "old");
    let confined = Confined::open(root).unwrap();
    let mut out = change("out");
    out.removed = vec![path("out/a")];
    out.files = vec![file("out/b", b"b")];
    let returning = Returning::prepare(&confined, vec![out], moment());
    returning.abandon();
    assert_eq!(tree(root), set(&["out/", "out/a=old"]));
}

#[test]
fn a_file_or_directory_made_here_while_the_run_ran_is_never_replaced_or_removed() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(root, "out/report", "same");
    let since = moment();
    // Made here while the run ran: a file the run also wrote, and an empty
    // directory a local run is about to write into, which the run removed.
    write(root, "out/Shared.log", "local");
    std::fs::create_dir_all(root.join("out/results")).unwrap();
    let mut out = change("out");
    // The member's copy had a directory where the run now wrote the file the
    // caller already has, unchanged.
    out.removed = ["out/report", "out/report/old", "out/results"]
        .map(path)
        .to_vec();
    out.files = vec![
        file("out/report", b"same"),
        file("out/Shared.log", b"placed"),
    ];
    let returned = return_all(root, vec![out], since, &[b"placed"]);
    assert_eq!(
        tree(&root.join("out")),
        set(&["Shared.log=local", "report=same", "results/"])
    );
    assert_eq!(
        returned.notes,
        [
            "out/Shared.log, which the run changed or removed in out, was kept: it changed here while the run ran."
        ]
    );
}
