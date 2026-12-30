//! What of a worktree's history would be lost, in whole reports.
use crate::worktrees::{
    judgment::{Loss, Reason},
    report::OutsideRemotes,
    test_mac::*,
};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
};

fn push(mac: &Mac) {
    git(&mac.main, &["push", "-q", "origin", "main"]);
}
/// Takes a branch over as one commit on the default branch.
fn squash(mac: &Mac, branch: &str) {
    git(&mac.main, &["merge", "-q", "--squash", branch]);
    git(
        &mac.main,
        &["commit", "-q", "-m", &format!("{branch} (#1)")],
    );
}
fn detached(mac: &Mac, name: &str) -> PathBuf {
    let path = mac.worktree(name);
    git(&path, &["checkout", "-q", "--detach"]);
    git(&mac.main, &["branch", "-q", "-D", name]);
    path
}
fn outside(commits: usize, held_by_local_branch: bool) -> Option<OutsideRemotes> {
    Some(OutsideRemotes {
        commits,
        held_by_local_branch,
    })
}

#[test]
fn merged_and_pushed_commits_lose_nothing_and_unpushed_ones_do() {
    let mac = mac();
    let untouched = mac.worktree("untouched");
    let squashed = mac.worktree("squashed");
    commit(&squashed, "feature.txt", "a\n");
    commit(&squashed, "feature.txt", "a\nb\n");
    squash(&mac, "squashed");
    // The default branch moved on since.
    commit(&mac.main, "later.txt", "x\n");
    // Merged the same way, and its file changed again since.
    let rewritten = mac.worktree("rewritten");
    commit(&rewritten, "rewritten.txt", "a\n");
    squash(&mac, "rewritten");
    commit(&mac.main, "rewritten.txt", "something else\n");
    // Merged commit by commit, with nothing else holding them.
    let picked = detached(&mac, "picked");
    commit(&picked, "picked.txt", "a\n");
    let first = git(&picked, &["rev-parse", "HEAD"]);
    commit(&picked, "picked.txt", "b\n");
    commit(&mac.main, "between.txt", "x\n");
    git(&mac.main, &["cherry-pick", &first]);
    git(
        &mac.main,
        &["cherry-pick", &git(&picked, &["rev-parse", "HEAD"])],
    );
    commit(&mac.main, "picked.txt", "c\n");
    push(&mac);
    let pushed = mac.worktree("pushed");
    commit(&pushed, "pushed.txt", "x\n");
    git(&pushed, &["push", "-q", "origin", "pushed"]);
    let unpushed = mac.worktree("unpushed");
    commit(&unpushed, "own.txt", "mine\n");
    let alone = detached(&mac, "alone");
    commit(&alone, "own.txt", "also mine\n");

    let report = mac.report();
    for (path, reasons, commits) in [
        (&untouched, &[][..], None),
        (&pushed, &[], None),
        (&squashed, &[], outside(2, true)),
        (&rewritten, &[], outside(1, true)),
        (&picked, &[], outside(2, false)),
        (&unpushed, &["unpushed_commits"], outside(1, true)),
        (&alone, &["unpushed_commits"], outside(1, false)),
    ] {
        let name = path.display();
        assert_eq!(found(&report, path), reasons, "{name}");
        let judged = judged(&report, path);
        assert_eq!(judged.commits_outside_remotes, commits, "{name}");
    }
}

#[test]
fn a_change_that_differs_only_in_white_space_is_not_the_same() {
    let mac = mac();
    let job = |last: &str| format!("for x in items:\n    check(x)\n{last}delete(x)\n");
    let alone = detached(&mac, "alone");
    let held = mac.worktree("held");
    for path in [&alone, &held] {
        commit(path, "job.py", &job("    "));
    }
    // The same change where the lines before it differ is still the same, also of a
    // file git shows no lines of.
    let same = detached(&mac, "same");
    commit(&same, "src/deep/lib.txt", "one\ntwo\n");
    commit(&same, "picture", "\0one");
    let another = detached(&mac, "another");
    commit(&another, "drawing", "\0one\n");
    commit(&mac.main, "job.py", &job(""));
    commit(&mac.main, "drawing", "\0two\n");
    for commit in git(&same, &["rev-list", "--reverse", "main..HEAD"]).lines() {
        git(&mac.main, &["cherry-pick", commit]);
    }
    commit(&mac.main, "src/deep/lib.txt", "one\n");
    commit(&mac.main, "picture", "\0two");
    push(&mac);
    let report = mac.report();
    for path in [&alone, &held, &another] {
        let name = path.display();
        assert_eq!(found(&report, path), ["unpushed_commits"], "{name}");
    }
    assert!(found(&report, &same).is_empty());
}

#[test]
fn commits_that_cancel_out_are_not_merged() {
    let mac = mac();
    let reverted = detached(&mac, "reverted");
    commit(&reverted, "big.txt", "a week of work\n");
    git(&reverted, &["revert", "--no-edit", "HEAD"]);
    // A part of it landed; the parked part and its removal did not.
    let parked = detached(&mac, "parked");
    commit(&parked, "wanted.txt", "wanted\n");
    commit(&parked, "experiment.txt", "parked\n");
    git(&parked, &["rm", "-q", "experiment.txt"]);
    git(&parked, &["commit", "-q", "-m", "park"]);
    commit(&mac.main, "wanted.txt", "wanted\n");
    push(&mac);
    let report = mac.report();
    for path in [&reverted, &parked] {
        let lost: Vec<_> = judged(&report, path).reasons.iter().collect();
        assert!(
            matches!(lost[0], Reason::Loses(lost) if lost.what == Loss::UnpushedCommits {
                commits: 2, held_by_local_branch: false,
            }),
            "{lost:?}"
        );
    }
    // A branch still has them, so landing as a whole is enough.
    git(&parked, &["branch", "keep"]);
    let report = mac.report();
    assert_eq!(found(&report, &parked), [""; 0]);
    assert_eq!(
        judged(&report, &parked).commits_outside_remotes,
        outside(3, true)
    );
}

#[test]
fn a_submodules_new_commit_counts_also_where_its_changes_are_not_shown() {
    let mac = mac();
    let modules = "[submodule \"kit\"]\n\tpath = kit\n\turl = ../kit\n\tignore = all\n";
    let point = |at: &Path, to: &str| {
        let entry = format!("160000,{},kit", to.repeat(40));
        git(at, &["update-index", "--add", "--cacheinfo", &entry]);
    };
    let save = |at: &Path| git(at, &["commit", "-q", "-m", &format!("in {}", at.display())]);
    fs::write(mac.main.join(".gitmodules"), modules).unwrap();
    git(&mac.main, &["add", ".gitmodules"]);
    point(&mac.main, "a");
    save(&mac.main);
    push(&mac);
    let wanted = |at: &Path| {
        fs::write(at.join("wanted.txt"), "wanted\n").unwrap();
        git(at, &["add", "wanted.txt"]);
    };
    // Only the file got to the remote, not the submodule's commit made with it.
    let together = detached(&mac, "together");
    wanted(&together);
    point(&together, "b");
    save(&together);
    // It was taken back again later, which the file says nothing of.
    let parked = detached(&mac, "parked");
    wanted(&parked);
    save(&parked);
    for to in ["b", "a"] {
        point(&parked, to);
        save(&parked);
    }
    wanted(&mac.main);
    save(&mac.main);
    push(&mac);
    let report = mac.report();
    for (path, commits) in [(&together, 1), (&parked, 2)] {
        let lost: Vec<_> = judged(&report, path).reasons.iter().collect();
        assert!(
            matches!(lost[0], Reason::Loses(lost) if lost.what == Loss::UnpushedCommits {
                commits, held_by_local_branch: false,
            }),
            "{}: {lost:?}",
            path.display()
        );
    }
    // Several of them that were merged as one are found.
    let merged = detached(&mac, "merged");
    for to in ["c", "d"] {
        point(&merged, to);
        save(&merged);
    }
    point(&mac.main, "d");
    save(&mac.main);
    push(&mac);
    assert_eq!(found(&mac.report(), &merged), [""; 0]);
}

#[test]
fn commits_left_behind_count_unless_their_change_is_elsewhere() {
    let mac = mac();
    let switched = detached(&mac, "switched");
    commit(&switched, "own.txt", "mine\n");
    commit(&switched, "own.txt", "mine\ntoo\n");
    git(&switched, &["checkout", "-q", "--detach", "main"]);
    let reset = mac.worktree("reset");
    commit(&reset, "reset.txt", "mine\n");
    git(&reset, &["reset", "-q", "--hard", "main"]);
    // Kept by a branch.
    let branched = detached(&mac, "branched");
    commit(&branched, "branched.txt", "mine\n");
    git(&branched, &["branch", "own"]);
    git(&branched, &["checkout", "-q", "--detach", "main"]);
    // The same change again on a new base, and one taken over as part of a squash.
    let rebased = mac.worktree("rebased");
    commit(&rebased, "rebased.txt", "a\n");
    commit(&rebased, "rebased.txt", "a\nb\n");
    let squashed = mac.worktree("landed");
    commit(&squashed, "landed.txt", "a\n");
    commit(&squashed, "landed.txt", "b\n");
    squash(&mac, "landed");
    push(&mac);
    git(&rebased, &["rebase", "-q", "main"]);
    git(&rebased, &["push", "-q", "origin", "rebased"]);
    git(&squashed, &["reset", "-q", "--hard", "main"]);

    let report = mac.report();
    for (path, commits) in [(&switched, 2), (&reset, 1)] {
        assert_eq!(found(&report, path), ["left_behind_commits"]);
        let reasons = serde_json::to_value(&judged(&report, path).reasons).unwrap();
        assert_eq!(reasons[0]["commits"], commits);
    }
    for path in [&branched, &rebased, &squashed] {
        assert!(found(&report, path).is_empty(), "{}", path.display());
    }
}

#[test]
fn without_a_reflog_a_reset_still_says_what_it_left() {
    let mac = mac();
    git(&mac.main, &["config", "core.logAllRefUpdates", "false"]);
    let reset = mac.worktree("reset");
    commit(&reset, "own.txt", "mine\n");
    git(&reset, &["reset", "-q", "--hard", "main"]);
    let untouched = mac.worktree("untouched");
    git(&untouched, &["reset", "-q", "--hard", "main"]);
    assert!(!mac.main.join(".git/worktrees/reset/logs/HEAD").exists());
    let report = mac.report();
    assert_eq!(found(&report, &reset), ["left_behind_commits"]);
    assert!(found(&report, &untouched).is_empty());
}

#[test]
fn what_git_is_told_to_show_instead_of_the_history_does_not_count() {
    let mac = mac();
    commit(&mac.main, "a.txt", "x\n");
    commit(&mac.main, "b.txt", "x\n");
    push(&mac);
    let [replaced, grafted] = ["replaced", "grafted"].map(|name| {
        let path = mac.worktree(name);
        commit(&path, &format!("{name}.txt"), "mine\n");
        path
    });
    // Each makes one of the pushed commits look like a child of an unpushed one.
    let [tip, before] = ["main", "main~1"].map(|name| git(&mac.main, &["rev-parse", name]));
    git(
        &mac.main,
        &["replace", "--graft", &tip, &before, "replaced"],
    );
    let own = git(&grafted, &["rev-parse", "HEAD"]);
    let grafts = mac.main.join(".git/info/grafts");
    fs::create_dir_all(grafts.parent().unwrap()).unwrap();
    fs::write(&grafts, format!("{before} {own}\n")).unwrap();
    for path in [&replaced, &grafted] {
        let outside = ["rev-list", "HEAD", "--not", "--remotes"];
        assert_eq!(git(path, &outside), "", "git by itself is taken in");
    }
    let report = mac.report();
    for path in [&replaced, &grafted] {
        assert_eq!(found(&report, path), ["unpushed_commits"]);
    }
}

#[test]
fn a_merge_that_keeps_both_sides_of_a_conflict_is_not_taken_for_a_clean_one() {
    let mac = mac();
    commit(&mac.main, "list.txt", "a\nb\nc\n");
    push(&mac);
    let path = mac.worktree("one");
    commit(&path, "list.txt", "a\nc\n");
    commit(&mac.main, "list.txt", "a\nB\nc\n");
    push(&mac);
    let attributes = mac.main.join(".git/info/attributes");
    fs::create_dir_all(attributes.parent().unwrap()).unwrap();
    fs::write(&attributes, "*.txt merge=union\n").unwrap();
    // The line it took away is gone there for another reason.
    let merge = ["merge-tree", "--write-tree", "main", "one"];
    let own = git(&mac.main, &["rev-parse", "main^{tree}"]);
    assert_eq!(git(&mac.main, &merge), own, "git by itself is taken in");
    assert_eq!(found(&mac.report(), &path), ["unpushed_commits"]);
}

#[test]
fn line_ends_are_a_change_also_where_merges_are_set_up_to_pass_over_them() {
    let mac = mac();
    commit(&mac.main, "list.txt", "a\nb\nc\nd\n");
    push(&mac);
    let path = mac.worktree("one");
    commit(&path, "list.txt", "a\r\nb\r\nc\r\nd\r\n");
    commit(&mac.main, "list.txt", "a\nb\nc\nD\n");
    push(&mac);
    let info = mac.main.join(".git/info");
    fs::create_dir_all(&info).unwrap();
    fs::write(info.join("attributes"), "*.txt text\n").unwrap();
    git(&mac.main, &["config", "merge.renormalize", "true"]);
    let merge = ["merge-tree", "--write-tree", "main", "one"];
    let own = git(&mac.main, &["rev-parse", "main^{tree}"]);
    assert_eq!(git(&mac.main, &merge), own, "git by itself is taken in");
    assert_eq!(found(&mac.report(), &path), ["unpushed_commits"]);
}

#[test]
fn a_ref_only_the_worktree_has_counts_when_it_leads_to_something() {
    let mac = mac();
    let own = detached(&mac, "own");
    commit(&own, "own.txt", "mine\n");
    git(&own, &["update-ref", "refs/worktree/kept", "HEAD"]);
    git(&own, &["checkout", "-q", "--detach", "main"]);
    let nothing_new = mac.worktree("nothing-new");
    git(&nothing_new, &["update-ref", "refs/worktree/kept", "HEAD"]);
    let report = mac.report();
    assert_eq!(found(&report, &own), ["private_refs"]);
    assert!(found(&report, &nothing_new).is_empty());
}

#[test]
fn history_that_cannot_be_read_is_not_taken_for_none() {
    let mac = mac();
    let broken = detached(&mac, "broken");
    commit(&broken, "own.txt", "mine\n");
    let head = git(&broken, &["rev-parse", "HEAD"]);
    let object = mac.main.join(".git/objects").join(&head[..2]);
    fs::remove_file(object.join(&head[2..])).unwrap();
    let unborn = mac.worktree("unborn");
    git(&unborn, &["checkout", "-q", "--orphan", "new"]);
    git(&unborn, &["rm", "-r", "-f", "-q", "."]);
    let report = mac.report();
    assert_eq!(
        found(&report, &broken),
        ["cannot_tell commits command_failed"]
    );
    assert!(found(&report, &unborn).is_empty());
}

/// Everything about every file that a report could disturb.
fn state_of(root: &Path) -> BTreeMap<PathBuf, [i64; 6]> {
    let mut state = BTreeMap::new();
    let mut pending = vec![root.to_owned()];
    while let Some(path) = pending.pop() {
        let meta = fs::symlink_metadata(&path).unwrap();
        if meta.is_dir() {
            pending.extend(fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
        }
        // Reading the run records makes and removes files beside them.
        if path == root || path.to_string_lossy().contains("records.sqlite") {
            continue;
        }
        let times = [
            meta.mtime(),
            meta.mtime_nsec(),
            meta.ctime(),
            meta.ctime_nsec(),
        ];
        let [a, b, c, d] = times;
        state.insert(path, [a, b, c, d, meta.ino() as i64, meta.len() as i64]);
    }
    state
}

#[test]
fn a_report_changes_nothing_and_runs_nothing_the_repository_configures() {
    let mac = mac();
    let ran = mac.outside().join("ran");
    let trap = mac.outside().join("trap.sh");
    fs::write(
        &trap,
        format!("#!/bin/sh\necho x >> '{}'\ncat\n", ran.display()),
    )
    .unwrap();
    fs::set_permissions(&trap, fs::Permissions::from_mode(0o755)).unwrap();
    commit(
        &mac.main,
        ".gitattributes",
        "*.txt filter=trap merge=trap\n",
    );
    push(&mac);
    // Judging its commits takes trial merges, which write objects somewhere.
    let path = mac.worktree("one");
    commit(&path, "src/deep/lib.txt", "one\nbranch\n");
    commit(&mac.main, "src/deep/lib.txt", "main\none\n");
    push(&mac);
    // They are signed, which git can be told to check whenever it shows one.
    let signed = mac.outside().join("signed");
    let text = git(&path, &["cat-file", "commit", "HEAD"]).replacen(
        "\n\n",
        "\ngpgsig -----BEGIN PGP SIGNATURE-----\n \n iQ==\n -----END PGP SIGNATURE-----\n\n",
        1,
    );
    fs::write(&signed, text + "\n").unwrap();
    let signed = git(
        &path,
        &[
            "hash-object",
            "-t",
            "commit",
            "-w",
            signed.to_str().unwrap(),
        ],
    );
    git(&path, &["reset", "-q", "--hard", &signed]);
    let trap = trap.to_str().unwrap();
    for (key, value) in [
        ("filter.trap.clean", trap),
        ("filter.trap.required", "true"),
        ("merge.trap.driver", trap),
        ("core.fsmonitor", trap),
        ("log.showSignature", "true"),
        ("gpg.program", trap),
    ] {
        git(&mac.main, &["config", key, value]);
    }
    // The hooks a configuration names run without a folder of hooks.
    git(&mac.main, &["config", "hook.trap.command", trap]);
    for event in [
        "post-index-change",
        "reference-transaction",
        "post-checkout",
        "pre-auto-gc",
    ] {
        git(&mac.main, &["config", "--add", "hook.trap.event", event]);
    }
    // Its content is as recorded but its time is not, so git reads it again and would
    // like to note that in the index.
    fs::File::options()
        .write(true)
        .open(path.join("src/deep/lib.txt"))
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + DAY)
        .unwrap();
    let before = state_of(&mac.home);
    let report = mac.report();
    assert_eq!(found(&report, &path), ["unpushed_commits"]);
    assert_eq!(state_of(&mac.home), before);
    assert!(!ran.exists(), "no program of the repository's ran");

    // It does run, and the comparison does see a change, when git is just asked.
    git(&path, &["-c", "core.fsmonitor=false", "show", "HEAD"]);
    assert!(ran.exists());
    git(
        &path,
        &[
            "-c",
            "core.fsmonitor=false",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "x",
        ],
    );
    assert_ne!(state_of(&mac.home), before);
}
