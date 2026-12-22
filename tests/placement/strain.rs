use super::*;

/// Half of alpha is busy with work Elsecall did not start. It still has the idle
/// cores the run needs, so it completes first there, but would be left with a tenth
/// of them; bravo, a little slower, does nothing. The run goes to bravo.
#[test]
fn work_leaves_a_half_busy_caller_for_an_idle_slower_member() {
    let alpha = Machine::start("alpha", 10, 0.0, 1.0);
    alpha.set_utilization(0.5);
    let bravo = Machine::start("bravo", 10, 0.0, 0.95);
    enrol(&alpha.member, &bravo.member);
    let (_temp, repo) = repository();
    placed(&alpha.member, &repo, &["--member", "bravo"]);

    // Outside load counts as it averages over a minute, so the first runs may
    // still stay.
    let mut last = None;
    until("work to leave the caller", crate::processes::WAIT, || {
        let (id, member) = placed(&alpha.member, &repo, &["--placeable", "--size", "4"]);
        let left = member == "bravo";
        last = Some(id);
        left
    });
    let record = explain(&alpha.member, &last.unwrap());
    let here = candidate(&record, "alpha");
    assert_eq!(
        here["estimate"]["completion_seconds"], 60.0,
        "strain changes the choice, not what is expected: {record}"
    );
    let strain = &here["estimate"]["strain"];
    assert!(strain["factor"].as_f64().unwrap() > 1.2, "{strain}");
    assert!(strain["cpu_room"].as_f64().unwrap() < 0.4, "{strain}");
    assert_eq!(strain["memory_room"], Value::Null, "no memory was reported");
    assert!(
        here["why"].as_str().unwrap().contains("of its cores free"),
        "{here}"
    );
    let there = &candidate(&record, "bravo")["estimate"];
    assert!(there["completion_seconds"].as_f64().unwrap() > 60.0);
    assert!(
        record["decision"]["reason"]
            .as_str()
            .unwrap()
            .starts_with("bravo is the best place"),
        "{record}"
    );
    // Every scoring reproduces from what it recorded, and without strain the
    // same run stays.
    let replay = alpha.member.ok(&["replay"]);
    assert_eq!(replay["decisions"]["flipped"], 0, "{replay}");
    assert_eq!(
        replay["decisions"]["replayed"], replay["decisions"]["placement"],
        "{replay}"
    );
    let without = alpha.member.ok(&["replay", "--set", "strain_weight=0"]);
    assert!(
        without["decisions"]["flipped"].as_u64().unwrap() >= 1,
        "{without}"
    );
}
