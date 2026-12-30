use super::*;

fn clear() -> Evidence {
    let mut evidence = Evidence::default();
    for check in Check::ALL {
        evidence.record(check, Answer::Clear);
    }
    evidence
}
fn with(check: Check, answer: Answer) -> Evidence {
    let mut evidence = clear();
    evidence.record(check, answer);
    evidence
}
fn needs() -> Vec<(Check, Need)> {
    let at = Timestamp::from_millis(0);
    let session = |tool| Need::OpenSession { tool, sessions: 1 };
    vec![
        (Check::KeepList, Need::KeepListed),
        (Check::Lock, Need::Locked),
        (
            Check::NestedCheckouts,
            Need::ContainsCheckout {
                path: "/a/b".into(),
            },
        ),
        (Check::T3CodeThreads, session(Tool::T3Code)),
        (Check::CodexSessions, session(Tool::Codex)),
        (Check::ClaudeCodeSessions, session(Tool::ClaudeCode)),
        (Check::Processes, Need::ProcessUsing { pids: vec![7] }),
        (Check::ElsecallRuns, Need::ElsecallRunActive),
        (
            Check::BorrowedObjects,
            Need::ObjectsBorrowed { by: "/c".into() },
        ),
        (
            Check::SubmoduleWorktrees,
            Need::SubmoduleWorktree { path: "/d".into() },
        ),
        (
            Check::Quiet,
            Need::RecentActivity {
                activity: Activity::FileChange,
                at,
                quiet_hours_needed: 168,
            },
        ),
        (Check::LinkedFrom, Need::LinkedFrom { path: "/l".into() }),
    ]
}
fn losses() -> Vec<(Check, Loss)> {
    vec![
        (Check::WorkingTree, Loss::UncommittedChanges { files: 1 }),
        (Check::WorkingTree, Loss::UntrackedFiles { files: 1 }),
        (
            Check::Operation,
            Loss::OperationInProgress {
                operation: Operation::Rebase,
            },
        ),
        (
            Check::Commits,
            Loss::UnpushedCommits {
                commits: 2,
                held_by_local_branch: true,
            },
        ),
        (Check::LeftBehind, Loss::LeftBehindCommits { commits: 1 }),
        (Check::PrivateRefs, Loss::PrivateRefs { refs: 1 }),
        (Check::Submodules, Loss::TaggedCommits { commits: 1 }),
        (Check::Submodules, Loss::SubmoduleStash),
        (
            Check::IgnoredFiles,
            Loss::IgnoredFiles {
                files: 1,
                examples: vec![".env".into()],
            },
        ),
    ]
}
fn code(reason: &Reason) -> String {
    serde_json::to_value(reason).unwrap()["code"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn stale_needs_every_check_to_be_clear() {
    assert_eq!(judge(&clear()), (Outcome::Stale, vec![]));
}

#[test]
fn every_need_keeps_the_worktree_and_is_named() {
    for (check, need) in needs() {
        let (outcome, reasons) = judge(&with(check, Answer::Needed(need.clone())));
        assert_eq!(outcome, Outcome::Kept, "{need:?}");
        assert_eq!(reasons, [Reason::Needed(need)]);
    }
}

#[test]
fn every_loss_needs_a_decision_and_is_named() {
    for (check, loss) in losses() {
        let (outcome, reasons) = judge(&with(check, Answer::losing(vec![loss.clone().into()])));
        assert_eq!(outcome, Outcome::NeedsDecision, "{loss:?}");
        assert_eq!(reasons, [Reason::Loses(loss.into())]);
    }
}

#[test]
fn every_check_that_cannot_tell_keeps_the_worktree_and_says_which() {
    for check in Check::ALL {
        for cause in [Cause::TimedOut, Cause::CommandFailed, Cause::Unreadable] {
            let (outcome, reasons) = judge(&with(check, Answer::CannotTell(cause.into())));
            assert_eq!(outcome, Outcome::Kept, "{check:?}");
            assert_eq!(reasons, [Reason::CannotTell(Unknown::new(check, cause))]);
            assert_eq!(code(&reasons[0]), "cannot_tell");
        }
    }
}

#[test]
fn a_check_that_was_never_made_counts_as_one_that_could_not_tell() {
    for check in Check::ALL {
        let mut evidence = clear();
        evidence.0.remove(&check);
        let (outcome, reasons) = judge(&evidence);
        assert_eq!(outcome, Outcome::Kept, "{check:?}");
        assert_eq!(
            reasons,
            [Reason::CannotTell(Unknown::new(check, Cause::NotChecked))]
        );
    }
    assert_eq!(judge(&Evidence::default()).0, Outcome::Kept);
}

#[test]
fn a_loss_never_outweighs_a_need_or_an_unknown_and_all_are_listed() {
    let mut evidence = clear();
    evidence.record(Check::Lock, Answer::Needed(Need::Locked));
    evidence.record(Check::Processes, Answer::CannotTell(Cause::TimedOut.into()));
    evidence.record(
        Check::WorkingTree,
        Answer::losing(vec![
            Loss::UncommittedChanges { files: 3 }.into(),
            Loss::UntrackedFiles { files: 1 }.into(),
        ]),
    );
    let (outcome, reasons) = judge(&evidence);
    assert_eq!(outcome, Outcome::Kept);
    let codes: Vec<_> = reasons.iter().map(code).collect();
    assert_eq!(
        codes,
        [
            "locked",
            "cannot_tell",
            "uncommitted_changes",
            "untracked_files"
        ]
    );
}

#[test]
fn checks_skipped_once_kept_are_listed_but_give_no_reason() {
    let mut evidence = Evidence::default();
    evidence.record(Check::Lock, Answer::Needed(Need::Locked));
    assert!(evidence.keeps());
    assert_eq!(evidence.not_checked().len(), Check::ALL.len() - 1);
    assert_eq!(judge(&evidence).1, [Reason::Needed(Need::Locked)]);
}

#[test]
fn a_failed_check_becomes_an_unknown_never_a_clear() {
    assert_eq!(
        Answer::from(Err(Cause::TimedOut)),
        Answer::CannotTell(Cause::TimedOut.into())
    );
}

#[test]
fn an_unknown_names_the_folder_it_is_about() {
    let doubt = Doubt::about(Cause::Unreadable, std::path::Path::new("/p/closed"));
    let (_, reasons) = judge(&with(Check::LinkedFrom, Answer::CannotTell(doubt)));
    assert_eq!(
        serde_json::to_value(&reasons[0]).unwrap(),
        serde_json::json!({
            "code": "cannot_tell",
            "check": "linked_from",
            "cause": "unreadable",
            "path": "/p/closed",
        })
    );
}

#[test]
fn reasons_read_back_from_the_stored_report() {
    let every = needs()
        .into_iter()
        .map(|(_, n)| Reason::Needed(n))
        .chain(losses().into_iter().map(|(_, l)| Reason::Loses(l.into())))
        .chain([
            Reason::CannotTell(Unknown::new(Check::Quiet, Cause::TimedOut)),
            Reason::Loses(Lost {
                what: Loss::SubmoduleStash,
                submodule: Some("vendor/kit".into()),
            }),
        ]);
    for reason in every {
        let text = serde_json::to_string(&reason).unwrap();
        assert_eq!(serde_json::from_str::<Reason>(&text).unwrap(), reason);
    }
}

#[test]
fn a_worktree_is_quiet_after_a_week() {
    let now = Timestamp::from_millis(1_800_000_000_000);
    let answer = |age: Duration| {
        let at = Timestamp::from_millis(now.millis() - age.as_millis() as u64);
        (at, quiet(now, Some((at, Activity::FileChange))))
    };
    let week = Duration::from_secs(7 * 24 * 60 * 60);
    assert_eq!(answer(week).1, Answer::Clear);
    let (at, almost) = answer(week - Duration::from_millis(1));
    assert_eq!(
        almost,
        Answer::Needed(Need::RecentActivity {
            activity: Activity::FileChange,
            at,
            quiet_hours_needed: 168,
        })
    );
}

#[test]
fn a_time_in_the_future_is_recent_and_no_activity_is_quiet() {
    let now = Timestamp::from_millis(1_800_000_000_000);
    let later = now.after(Duration::from_secs(60 * 60));
    let recent = quiet(now, Some((later, Activity::GitHead)));
    assert!(matches!(
        recent,
        Answer::Needed(Need::RecentActivity { .. })
    ));
    assert_eq!(quiet(now, None), Answer::Clear);
}
