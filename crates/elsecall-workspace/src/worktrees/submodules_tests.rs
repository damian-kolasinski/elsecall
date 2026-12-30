//! What of a worktree's submodules would be lost, in whole reports.
use crate::worktrees::{judgment::Reason, test_mac::*};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

const KIT: &str = "vendor/kit";

/// Gives the project a submodule with a tag of its remote's.
fn with_kit() -> Mac {
    let mac = mac();
    let kit = mac.outside().join("kit");
    fs::create_dir(&kit).unwrap();
    git(&kit, &["init", "-q", "-b", "main"]);
    commit(&kit, "kit.txt", "x\n");
    // Released from a branch that is gone.
    git(&kit, &["checkout", "-q", "--detach"]);
    commit(&kit, "release.txt", "x\n");
    git(&kit, &["tag", "1.0"]);
    git(&kit, &["checkout", "-q", "main"]);
    git(
        &mac.main,
        &["submodule", "--quiet", "add", kit.to_str().unwrap(), KIT],
    );
    git(&mac.main, &["commit", "-q", "-m", "kit"]);
    git(&mac.main, &["push", "-q", "origin", "main"]);
    mac
}
impl Mac {
    /// A worktree and the submodule checked out in it.
    fn with_submodule(&self, name: &str) -> (PathBuf, PathBuf) {
        let path = self.worktree(name);
        git(&path, &["submodule", "--quiet", "update", "--init"]);
        let kit = path.join(KIT);
        (path, kit)
    }
}
/// The submodules the losses are in, once each.
fn lost_in(mac: &Mac, path: &Path) -> Vec<String> {
    let report = mac.report();
    let reasons = judged(&report, path).reasons.iter();
    let mut submodules: Vec<_> = reasons
        .map(|reason| match reason {
            Reason::Loses(lost) => lost.submodule.clone().unwrap(),
            other => panic!("{other:?}"),
        })
        .collect();
    submodules.dedup();
    submodules
}

#[test]
fn a_submodules_own_work_goes_with_the_worktree() {
    let mac = with_kit();
    let (clean, _) = mac.with_submodule("clean");
    let never = mac.worktree("never-checked-out");
    let (branched, kit) = mac.with_submodule("branched");
    commit(&kit, "own.txt", "mine\n");
    git(&kit, &["branch", "own"]);
    git(&branched, &["submodule", "--quiet", "update"]);
    let (left, kit) = mac.with_submodule("left-by-update");
    commit(&kit, "own.txt", "mine\n");
    git(&left, &["submodule", "--quiet", "update"]);
    let (tagged, kit) = mac.with_submodule("tagged");
    commit(&kit, "own.txt", "mine\n");
    git(&kit, &["tag", "wip"]);
    git(&tagged, &["submodule", "--quiet", "update"]);
    let (stashed, kit) = mac.with_submodule("stashed");
    fs::write(kit.join("kit.txt"), "y\n").unwrap();
    git(&kit, &["stash"]);
    let (edited, kit) = mac.with_submodule("edited");
    fs::write(kit.join("kit.txt"), "y\n").unwrap();
    let (left_out, kit) = mac.with_submodule("left-out");
    commit(&kit, "own.txt", "mine\n");
    git(&kit, &["branch", "own"]);
    git(
        &left_out,
        &["submodule", "--quiet", "deinit", "-f", "--all"],
    );

    let report = mac.report();
    for path in [&clean, &never] {
        assert!(found(&report, path).is_empty(), "{}", path.display());
    }
    for (path, reason) in [
        (&branched, "unpushed_commits"),
        (&left, "left_behind_commits"),
        (&tagged, "tagged_commits"),
        (&stashed, "submodule_stash"),
        (&edited, "uncommitted_changes"),
        (&left_out, "unpushed_commits"),
    ] {
        assert_eq!(found(&report, path), [reason], "{}", path.display());
    }
    assert_eq!(lost_in(&mac, &left_out), [KIT]);
}

#[test]
fn a_repository_among_a_submodules_tracked_files_is_found() {
    let mac = with_kit();
    let kit = mac.outside().join("kit");
    commit(&kit, "part/part.txt", "x\n");
    git(&mac.main.join(KIT), &["pull", "-q", "origin", "main"]);
    git(&mac.main, &["commit", "-qam", "kit with a part"]);
    git(&mac.main, &["push", "-q", "origin", "main"]);
    let (path, kit) = mac.with_submodule("one");
    assert!(found(&mac.report(), &path).is_empty());
    let part = kit.join("part");
    git(&part, &["init", "-q", "-b", "main"]);
    git(&part, &["add", "-A"]);
    git(&part, &["commit", "-q", "-m", "mine"]);
    assert_eq!(git(&path, &["status", "--porcelain", "-uall"]), "");
    assert_eq!(found(&mac.report(), &path), ["nested_repository"]);
    assert_eq!(lost_in(&mac, &path), [KIT]);
}

#[test]
fn a_submodule_cloned_in_place_can_hold_the_only_copy_of_others() {
    let mac = with_kit();
    let source = mac.outside().join("kit");
    let source = source.to_str().unwrap();
    let in_place = |name: &str| {
        let path = mac.worktree(name);
        git(&path, &["clone", "-q", "--no-tags", source, KIT]);
        let modules = path.join(KIT).join(".git/modules");
        fs::create_dir(&modules).unwrap();
        (path, modules)
    };
    let (clean, _) = in_place("clean");
    let (holder, modules) = in_place("holder");
    let kept_in = format!("--separate-git-dir={}", modules.join("part").display());
    git(
        mac.outside(),
        &["clone", "-q", "--no-tags", &kept_in, source, "part"],
    );
    let part = mac.outside().join("part");
    commit(&part, "own.txt", "mine\n");
    fs::remove_dir_all(&part).unwrap();
    let report = mac.report();
    assert!(found(&report, &clean).is_empty());
    assert_eq!(found(&report, &holder), ["unpushed_commits"]);
    assert_eq!(lost_in(&mac, &holder), ["part"]);
}

#[test]
fn a_submodule_without_a_record_of_its_head_cannot_be_told() {
    let mac = with_kit();
    let (checked_out, kit) = mac.with_submodule("checked-out");
    fs::remove_file(
        PathBuf::from(git(&kit, &["rev-parse", "--absolute-git-dir"])).join("logs/HEAD"),
    )
    .unwrap();
    let (left_out, kit) = mac.with_submodule("left-out");
    let git_dir = PathBuf::from(git(&kit, &["rev-parse", "--absolute-git-dir"]));
    git(
        &left_out,
        &["submodule", "--quiet", "deinit", "-f", "--all"],
    );
    fs::remove_file(git_dir.join("logs/HEAD")).unwrap();
    let in_place = mac.worktree("in-place");
    let kit = mac.outside().join("kit");
    git(
        &in_place,
        &[
            "clone",
            "-q",
            "--ref-format=reftable",
            kit.to_str().unwrap(),
            KIT,
        ],
    );
    let report = mac.report();
    for (path, cause) in [
        (&checked_out, "no_reflog"),
        (&left_out, "no_reflog"),
        (&in_place, "unsupported_ref_storage"),
    ] {
        let reason = format!("cannot_tell submodules {cause}");
        assert_eq!(found(&report, path), [reason], "{}", path.display());
    }
}

#[test]
fn files_where_a_submodule_would_be_checked_out_are_seen() {
    let mac = with_kit();
    let path = mac.worktree("one");
    let kit = path.join(KIT);
    fs::write(kit.join("precious.md"), "work").unwrap();
    // git itself says that nothing is there.
    assert_eq!(git(&path, &["status", "--porcelain"]), "");
    assert_eq!(found(&mac.report(), &path), ["untracked_files"]);
    assert_eq!(lost_in(&mac, &path), [KIT]);
    fs::remove_file(kit.join("precious.md")).unwrap();
    assert!(found(&mac.report(), &path).is_empty());
    fs::remove_dir(&kit).unwrap();
    fs::create_dir(&kit).unwrap();
    fs::set_permissions(&kit, fs::Permissions::from_mode(0o000)).unwrap();
    let report = mac.report();
    fs::set_permissions(&kit, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        judged(&report, &path).outcome,
        crate::worktrees::judgment::Outcome::Kept
    );
    let reasons = serde_json::to_value(&judged(&report, &path).reasons).unwrap();
    assert_eq!(reasons[0]["path"], kit.to_str().unwrap());
}
