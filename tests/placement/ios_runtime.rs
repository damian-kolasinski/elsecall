use super::*;
use crate::tools_plan::{bare, equipped};

#[test]
fn required_runtime_filters_both_caller_and_peers_before_scoring() {
    let empty = bare();
    let installed = equipped();
    let alpha = Machine::with_environment("alpha", 10, 4.0, "", &empty.pairs());
    let bravo = Machine::with_environment("bravo", 10, 1.0, "", &installed.pairs());
    enrol(&alpha.member, &bravo.member);
    let (_temp, repo) = repository();

    for flags in [
        vec!["--ios-runtime", "26.2"],
        vec![
            "--placeable",
            "--ios-runtime",
            "26.2",
            "--ios-runtime-build",
            "23C54",
        ],
    ] {
        let (id, member) = placed(&alpha.member, &repo, &flags);
        assert_eq!(member, "bravo");
        let record = explain(&alpha.member, &id);
        assert!(
            record["decision"]["reason"]
                .as_str()
                .unwrap()
                .contains("alpha was left out: it lacks the required iOS 26.2"),
            "{record}"
        );
    }

    let output = run(
        &alpha.member,
        &repo,
        &[
            "--ios-runtime",
            "26.2",
            "--ios-runtime-build",
            "23C55",
            "--",
            "/bin/echo",
            "executed",
        ],
    );
    assert_eq!(output.status.code(), Some(125));
    assert!(output.stdout.is_empty());
    let error = &envelope(&output)["error"];
    assert_eq!(error["code"], "runtime_unavailable");
    let id = error["run_id"].as_str().unwrap();
    let record = explain(&alpha.member, id);
    let reason = record["decision"]["reason"].as_str().unwrap();
    assert!(
        reason.contains("23C55") && reason.contains("alpha") && reason.contains("bravo"),
        "{record}"
    );

    bravo.set_utilization(0.99);
    let output = run(
        &alpha.member,
        &repo,
        &[
            "--ios-runtime",
            "26.2",
            "--hold-limit",
            "1s",
            "--",
            "/usr/bin/true",
        ],
    );
    let error = &envelope(&output)["error"];
    assert_eq!(error["code"], "fleet_busy");
    let record = explain(&alpha.member, error["run_id"].as_str().unwrap());
    assert!(
        record["decision"]["reason"]
            .as_str()
            .unwrap()
            .contains("required iOS 26.2"),
        "{record}"
    );
    bravo.set_utilization(0.0);

    // A non-master's normal local route still has to satisfy the requirement.
    let (_, member) = placed(&bravo.member, &repo, &["--ios-runtime", "26.2"]);
    assert_eq!(member, "bravo");
    assert_eq!(
        envelope(&run(
            &bravo.member,
            &repo,
            &["--ios-runtime", "18.6", "--", "/usr/bin/true"]
        ))["error"]["code"],
        "runtime_unavailable"
    );
}

#[test]
fn queued_run_refuses_to_dispatch_after_its_runtime_is_removed() {
    let tools = equipped();
    let alpha = Machine::with_environment("alpha", 10, 1.0, "", &tools.pairs());
    let (_temp, repo) = repository();
    alpha.set_utilization(0.99);
    let work = spawn(
        &alpha.member,
        &repo,
        &["--ios-runtime", "26.2", "--", "/bin/echo", "executed"],
    );
    until(
        "the runtime-checked request to queue",
        crate::processes::WAIT,
        || alpha.member.ok(&["runs", "--limit", "1"])["member"]["queued"]["interactive"] == 1,
    );
    let tools_dir = tools
        .pairs()
        .into_iter()
        .find(|(k, _)| *k == "ELSECALL_SIMCTL")
        .unwrap()
        .1;
    std::fs::write(Path::new(tools_dir).with_file_name("runtimes.json"), "{}").unwrap();
    alpha.set_utilization(0.0);
    let output = work.wait_with_output().unwrap();
    assert!(output.stdout.is_empty());
    let error = &envelope(&output)["error"];
    assert_eq!(error["code"], "runtime_unavailable");
    assert!(
        explain(&alpha.member, error["run_id"].as_str().unwrap())["decision"]["reason"]
            .as_str()
            .unwrap()
            .contains("no longer has")
    );
}

#[test]
fn a_slow_runtime_probe_does_not_consume_a_healthy_members_hold_limit() {
    let tools = equipped();
    let slow = equipped();
    let path = slow
        .pairs()
        .into_iter()
        .find(|(k, _)| *k == "ELSECALL_SIMCTL")
        .unwrap()
        .1;
    crate::tools_plan::executable(Path::new(path), "#!/bin/sh\nexec /bin/sleep 15\n");
    let alpha = Machine::with_environment(
        "alpha",
        10,
        1.0,
        "[placement]\nsync_prior_warm = '0s'\n",
        &slow.pairs(),
    );
    let bravo = Machine::with_environment("bravo", 10, 1.0, "", &tools.pairs());
    enrol(&alpha.member, &bravo.member);
    let (_temp, repo) = repository();
    placed(&alpha.member, &repo, &["--member", "bravo"]);
    let (id, name) = placed(
        &alpha.member,
        &repo,
        &["--ios-runtime", "26.2", "--hold-limit", "3s"],
    );
    assert_eq!(name, "bravo");
    let record = explain(&alpha.member, &id);
    assert!(
        record["decision"]["reason"]
            .as_str()
            .unwrap()
            .contains("alpha was left out: its inventory could not verify"),
        "{record}"
    );
}
