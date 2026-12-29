#![cfg(target_os = "macos")]
//! Enrolment, removal and authentication between real member services.
use crate::{members, tools_plan::bare};
use elsecall_fleet::fleet::PeerStatus;
use elsecall_peers::peer_client;
use elsecall_peers::{member_key::MemberKey, peer_auth, roster::Member};
use hyper::Method;
use members::{TestMember, enrol, enrol_awaiting};
use std::time::Duration;

fn names(view: &serde_json::Value) -> Vec<String> {
    let mut names: Vec<String> = view["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["name"].as_str().unwrap().to_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn enrolment_and_removal_take_a_step_on_each_machine() {
    let a = TestMember::start("alpha");
    let b = TestMember::start("bravo");
    let c = TestMember::start("charlie");

    // A machine that has joined nothing is the master of a fleet of one.
    let solo = a.fleet();
    assert_eq!(
        (solo["enrolled"].as_bool(), solo["master"].as_str()),
        (Some(false), Some("alpha"))
    );
    assert_eq!(a.view_of("alpha")["reachability"], "reachable");

    // Enrolling records the member on the sponsor; joining records the fleet on it.
    let report = a.ok(&["fleet", "enroll", &b.code()]);
    assert_eq!(report["members"], serde_json::json!(["alpha", "bravo"]));
    assert!(
        report["next_step"]
            .as_str()
            .unwrap()
            .starts_with("On bravo, run: elsecall fleet join ")
    );
    assert_eq!(
        b.fleet()["enrolled"],
        false,
        "nothing changes on bravo until it joins"
    );
    let code = report["next_step"]
        .as_str()
        .unwrap()
        .rsplit(' ')
        .next()
        .unwrap()
        .to_owned();
    b.ok(&["fleet", "join", &code]);

    for member in [&a, &b] {
        let view = member.fleet();
        assert_eq!(view["master"], "alpha", "this Mac starts as master");
        assert_eq!(names(&view), ["alpha", "bravo"]);
        for other in ["alpha", "bravo"] {
            let entry = member.view_of(other);
            assert_eq!(entry["reachability"], "reachable", "{entry}");
            assert_eq!(entry["in_sync"], true);
            assert_eq!(entry["status"]["machine"]["os"], "macos");
        }
    }
    assert_eq!(b.view_of("alpha")["role"], "master");
    assert_eq!(b.view_of("bravo")["role"], "member");

    // A third member, enrolled from a non-master member, reaches every roster.
    enrol(&b, &c);
    for member in [&a, &b, &c] {
        assert_eq!(names(&member.fleet()), ["alpha", "bravo", "charlie"]);
    }
    // Enrolling again re-delivers the same roster without a new epoch.
    let again = a.ok(&["fleet", "enroll", &c.code()]);
    assert_eq!(again["epoch"], 2);
    assert!(again["complete"].as_bool().unwrap());

    // Removing charlie updates every remaining member; charlie then gets nothing.
    assert_eq!(a.fails(&["fleet", "remove", "alpha"]), "cannot_remove_self");
    assert_eq!(b.fails(&["fleet", "remove", "alpha"]), "member_is_master");
    assert_eq!(a.fails(&["fleet", "remove", "nobody"]), "not_a_member");
    let removed = a.ok(&["fleet", "remove", "charlie"]);
    assert_eq!(
        removed["next_step"],
        "On charlie, run: elsecall fleet leave"
    );
    assert_eq!(removed["deliveries"][0]["outcome"], "updated");
    for member in [&a, &b] {
        assert_eq!(names(&member.fleet()), ["alpha", "bravo"]);
    }
    for other in ["alpha", "bravo"] {
        let entry = c.view_of(other);
        assert_eq!(entry["reachability"], "unreachable");
        assert_eq!(entry["error"]["code"], "member_rejected", "{entry}");
    }
    let left = c.ok(&["fleet", "leave"]);
    assert_eq!(left["status"], "solo");
    assert_eq!(names(&c.fleet()), ["charlie"]);

    // Membership survives a restart.
    let mut b = b;
    b.restart();
    assert_eq!(b.view_of("alpha")["reachability"], "reachable");
}

#[test]
fn joining_requires_enrolment_on_the_other_side() {
    let a = TestMember::start("alpha");
    let b = TestMember::start("bravo");
    assert_eq!(b.fails(&["fleet", "join", &a.code()]), "member_rejected");
    assert_eq!(b.fails(&["fleet", "join", &b.code()]), "cannot_join_self");
    assert_eq!(
        a.fails(&["fleet", "enroll", &a.code()]),
        "cannot_enrol_self"
    );
    assert_eq!(
        a.fails(&["fleet", "enroll", "elsecall-member-v1.garbage"]),
        "invalid_member_code"
    );
    // A different machine reusing an enrolled member's name is refused.
    enrol(&a, &b);
    let impostor = TestMember::start("bravo");
    assert_eq!(
        a.fails(&["fleet", "enroll", &impostor.code()]),
        "member_conflict"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tailnet_requests_need_an_enrolled_unforged_unreplayed_signature() {
    let a = TestMember::start("alpha");
    let b = TestMember::start("bravo");
    let outsider = TestMember::start("delta");
    enrol(&a, &b);
    let alpha: Member = a.as_member();
    let status = |key: MemberKey| {
        let alpha = alpha.clone();
        async move {
            peer_client::call::<PeerStatus>(
                &key,
                &alpha,
                Method::GET,
                "/peer/v1/status",
                None::<&()>,
                Duration::from_secs(2),
            )
            .await
        }
    };

    // An enrolled member's signed request is answered with a verified response.
    let answer = status(b.key()).await.unwrap();
    assert_eq!(
        (answer.member.as_str(), answer.roster.master().name.as_str()),
        ("alpha", "alpha")
    );
    assert_eq!(answer.machine.unwrap()["os"], "macos");

    // Unenrolled and freshly generated keys get nothing.
    assert_eq!(
        status(outsider.key()).await.unwrap_err().code,
        "member_rejected"
    );
    assert_eq!(
        status(MemberKey::generate().unwrap())
            .await
            .unwrap_err()
            .code,
        "member_rejected"
    );

    // Unsigned requests and unknown routes get an empty 401, never data or errors.
    let (code, body) =
        a.raw("GET /peer/v1/status HTTP/1.1\r\nHost: a\r\nConnection: close\r\n\r\n");
    assert_eq!((code, body.as_str()), (401, ""));
    let (code, body) =
        a.raw("GET /peer/v1/roster/secret HTTP/1.1\r\nHost: a\r\nConnection: close\r\n\r\n");
    assert_eq!((code, body.as_str()), (401, ""));
    // A request without a proof is refused before its body is sent.
    let (code, _) = a.raw(
        "PUT /peer/v1/roster HTTP/1.1\r\nHost: a\r\nContent-Length: 60000\r\nConnection: close\r\n\r\n",
    );
    assert_eq!(code, 401);

    // A forged request claims bravo's enrolled key but is signed by another key.
    let bravo = b.key().public();
    let rogue = MemberKey::generate().unwrap();
    let signed = |key: &MemberKey, nonce: [u8; 16]| {
        peer_auth::Request {
            recipient: &alpha.key,
            method: "GET",
            path: "/peer/v1/status",
            body: b"",
        }
        .sign(key, peer_auth::now(), nonce)
    };
    let to_http = |proof: &peer_auth::RequestProof| {
        let headers: String = proof
            .headers()
            .iter()
            .map(|(n, v)| format!("{n}: {v}\r\n"))
            .collect();
        format!("GET /peer/v1/status HTTP/1.1\r\nHost: a\r\n{headers}Connection: close\r\n\r\n")
    };
    let mut forged = signed(&rogue, [1; 16]);
    forged.sender = bravo;
    assert_eq!(a.raw(&to_http(&forged)).0, 401);

    // A genuine request works once; replaying it, or redirecting it to another
    // member, gets nothing.
    let genuine = signed(&b.key(), [2; 16]);
    let (code, body) = a.raw(&to_http(&genuine));
    assert_eq!(code, 200, "{body}");
    assert_eq!(a.raw(&to_http(&genuine)).0, 401, "replayed");
    let (code, _) = b.raw(&to_http(&signed(&a.key(), [3; 16])));
    assert_eq!(code, 401, "signed for alpha, sent to bravo");

    // A removed member's key stops working at once.
    a.ok(&["fleet", "remove", "bravo"]);
    assert_eq!(status(b.key()).await.unwrap_err().code, "member_rejected");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_not_signed_by_the_enrolled_key_are_rejected() {
    // Something else answers at an enrolled member's address with valid-looking data.
    // Its loopback endpoint is valid only once this process lets loopback stand in
    // for the tailnet, which no other test may be relied on to have done first.
    elsecall_peers::tailnet::allow_loopback_members();
    let impostor = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = impostor.local_addr().unwrap().port();
    let app = axum::Router::new().fallback(|| async {
        axum::Json(serde_json::json!({"schema_version": 1, "data": {"outcome": "accepted"}}))
    });
    tokio::spawn(async move { axum::serve(impostor, app).await });
    let claimed = Member::new(
        "echo".parse().unwrap(),
        MemberKey::generate().unwrap().public(),
        vec![([127, 0, 0, 1], port).into()],
    )
    .unwrap();
    let a = TestMember::start("alpha");
    let b = TestMember::start("bravo");
    let code = elsecall_peers::member_code::encode(&claimed);
    assert_eq!(b.fails(&["fleet", "join", &code]), "member_unverified");
    // Enrolling it succeeds locally, but the fleet view never trusts its answers.
    a.ok(&["fleet", "enroll", &code]);
    let view = a.view_of("echo");
    assert_eq!(view["reachability"], "unreachable");
    assert_eq!(view["error"]["code"], "member_unverified");
}

#[test]
fn changes_refuse_unreachable_members_unless_forced_and_fleet_shows_them_down() {
    let a = TestMember::start("alpha");
    let b = TestMember::start("bravo");
    let c = TestMember::start("charlie");
    let mut d = TestMember::start("delta");
    enrol(&a, &b);
    enrol(&a, &d);
    d.stop();

    let down = a.view_of("delta");
    assert_eq!(down["reachability"], "unreachable");
    assert_eq!(down["error"]["code"], "member_unavailable");
    assert_eq!(a.view_of("bravo")["reachability"], "reachable");

    // Enrolling charlie while delta is down is refused and changes nothing.
    assert_eq!(
        a.fails(&["fleet", "enroll", &c.code()]),
        "member_unavailable"
    );
    assert_eq!(names(&b.fleet()), ["alpha", "bravo", "delta"]);
    // Forced, the reachable members record it; delta keeps its old roster.
    let output = a.run(&["fleet", "enroll", "--force", &c.code()]);
    assert_eq!(
        output.status.code(),
        Some(1),
        "an incomplete change exits 1"
    );
    let report = members::json(&output)["data"].clone();
    assert_eq!(report["complete"], false);
    let failed: Vec<_> = report["deliveries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["outcome"] == "failed")
        .map(|d| d["member"].clone())
        .collect();
    assert_eq!(failed, ["delta"]);
    assert_eq!(names(&b.fleet()), ["alpha", "bravo", "charlie", "delta"]);

    assert!(
        report["next_step"]
            .as_str()
            .unwrap()
            .contains("elsecall fleet sync")
    );

    // Once delta is back, syncing brings it up to date.
    c.ok(&["fleet", "join", &a.code()]);
    d.restart();
    assert_eq!(a.view_of("delta")["in_sync"], false);
    let synced = a.ok(&["fleet", "sync"]);
    assert_eq!(synced["complete"], true);
    assert_eq!(a.view_of("delta")["in_sync"], true);
    assert_eq!(names(&d.fleet()), ["alpha", "bravo", "charlie", "delta"]);
}

#[test]
fn a_forced_removal_is_completed_by_sync_and_the_removed_member_loses_trust() {
    let a = TestMember::start("alpha");
    let mut b = TestMember::start("bravo");
    let x = TestMember::start("xray");
    enrol(&a, &b);
    enrol(&a, &x);
    b.stop();
    let output = a.run(&["fleet", "remove", "--force", "xray"]);
    assert_eq!(output.status.code(), Some(1));
    b.restart();
    // bravo missed the removal and still trusts xray.
    assert_eq!(b.view_of("xray")["reachability"], "reachable");
    assert_eq!(a.view_of("bravo")["in_sync"], false);
    // Syncing from the stale member would resurrect xray, so it is refused.
    assert_eq!(b.fails(&["fleet", "sync"]), "stale_roster");
    assert_eq!(names(&a.fleet()), ["alpha", "bravo"]);
    // Syncing from alpha completes the removal everywhere.
    assert_eq!(a.ok(&["fleet", "sync"])["complete"], true);
    assert_eq!(names(&b.fleet()), ["alpha", "bravo"]);
    for other in ["alpha", "bravo"] {
        assert_eq!(x.view_of(other)["error"]["code"], "member_rejected");
    }
}

#[test]
fn sync_resolves_independent_changes_in_favour_of_the_syncing_member() {
    let a = TestMember::start("alpha");
    let b = TestMember::start("bravo");
    let mut c = TestMember::start("charlie");
    let d = TestMember::start("delta");
    let e = TestMember::start("echo");
    enrol(&a, &b);
    enrol(&a, &c);
    // While partitioned, alpha enrols delta and charlie enrols echo at the same epoch.
    c.stop();
    a.run(&["fleet", "enroll", "--force", &d.code()]);
    d.ok(&["fleet", "join", &a.code()]);
    c.restart();
    let mut a_side = a;
    a_side.stop();
    let mut b_side = b;
    b_side.stop();
    c.run(&["fleet", "enroll", "--force", &e.code()]);
    a_side.restart();
    b_side.restart();
    let conflict = a_side.view_of("charlie");
    assert_eq!(conflict["in_sync"], false, "same epoch, different members");
    assert_eq!(
        conflict["status"]["roster"]["epoch"],
        a_side.fleet()["epoch"]
    );
    // Delivering alpha's roster again cannot win; syncing re-issues it above both.
    let synced = a_side.ok(&["fleet", "sync"]);
    assert_eq!(synced["complete"], true);
    for member in [&a_side, &b_side, &c] {
        assert_eq!(
            names(&member.fleet()),
            ["alpha", "bravo", "charlie", "delta"]
        );
    }
}

#[test]
fn broken_fleet_state_keeps_the_local_service_and_explains_the_repair() {
    let a = TestMember::start("alpha");
    let mut b = TestMember::start("bravo");
    enrol(&a, &b);
    let paths = elsecall_host::paths::Paths::for_home(b.home.path()).unwrap();
    // The key changes after enrolment: the roster no longer lists this member.
    std::fs::remove_file(paths.member_key()).unwrap();
    b.restart_without_fleet();
    assert!(b.run(&["status"]).status.success());
    assert!(b.run(&["machine"]).status.success());
    assert_eq!(b.fails(&["fleet"]), "invalid_fleet_state");
    assert_eq!(b.fails(&["fleet", "leave"]), "invalid_fleet_state");
    // Following the hint makes it a solo member with a new identity.
    std::fs::remove_file(paths.fleet_membership()).unwrap();
    b.restart();
    assert_eq!(b.fleet()["enrolled"], false);
    assert_eq!(a.view_of("bravo")["error"]["code"], "member_rejected");
}

#[test]
fn re_enrolling_a_member_with_new_endpoints_reaches_it_there() {
    let a = TestMember::start("alpha");
    let mut b = TestMember::start("bravo");
    enrol(&a, &b);
    // bravo's tailnet address changed: it now listens elsewhere.
    b.port = members::free_port();
    b.restart();
    assert_eq!(a.view_of("bravo")["reachability"], "unreachable");
    let report = a.ok(&["fleet", "enroll", &b.code()]);
    assert_eq!(report["complete"], true);
    assert_eq!(a.view_of("bravo")["in_sync"], true);
    assert_eq!(b.view_of("alpha")["in_sync"], true);
}

#[test]
fn enrolling_again_before_the_member_joined_repeats_the_join_step() {
    let a = TestMember::start("alpha");
    let b = TestMember::start("bravo");
    let first = a.ok(&["fleet", "enroll", &b.code()]);
    // The join code was lost: enrolling again works and prints it again, although
    // bravo, not having joined, refuses alpha's requests.
    let again = a.ok(&["fleet", "enroll", &b.code()]);
    assert_eq!(again["next_step"], first["next_step"]);
    assert_eq!(again["complete"], true);
    assert_eq!(again["deliveries"][0]["outcome"], "awaiting_join");
    let code = again["next_step"]
        .as_str()
        .unwrap()
        .rsplit(' ')
        .next()
        .unwrap()
        .to_owned();
    b.ok(&["fleet", "join", &code]);
    assert_eq!(a.view_of("bravo")["in_sync"], true);
}

/// Each member reads its own settings; every member lists what they call for, and
/// an item clears once the settings change.
#[test]
fn settings_that_take_a_member_away_need_attention_until_they_change() {
    let directory = tempfile::tempdir().unwrap();
    let settings = directory.path().join("unattended.json");
    std::fs::write(
        &settings,
        r#"{"sleeps_after_minutes":1,"restarts_after_power_loss":false,"service_starts":"boot",
            "tailscale_key_expires_at":"2020-01-01T00:00:00Z"}"#,
    )
    .unwrap();
    let a = TestMember::start("alpha");
    let b = TestMember::start_with(
        "bravo",
        "",
        &[(
            "ELSECALL_UNATTENDED",
            &format!("file:{}", settings.display()),
        )],
    );
    // On its own, it is in no fleet it could leave.
    let deadline = std::time::Instant::now() + crate::processes::WAIT;
    loop {
        let alone = b.fleet();
        if alone["members"][0]["status"]["unattended"]["sleeps_after_minutes"] == 1 {
            assert_eq!(alone["attention"], serde_json::json!([]));
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{alone}");
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    enrol(&a, &b);
    let ids = |member: &TestMember| -> Vec<String> {
        member.fleet()["attention"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["id"].as_str().unwrap().to_owned())
            .collect()
    };
    for member in [&a, &b] {
        assert_eq!(
            ids(member),
            ["unattended_setup:bravo", "tailscale_key_expiry:bravo"]
        );
    }
    let item = a.fleet()["attention"][0].clone();
    assert_eq!(
        item["actions"][0]["command"],
        serde_json::json!(["elsecall", "service", "unattended"])
    );
    assert_eq!(item["actions"][0]["run_on"], "bravo");

    std::fs::write(
        &settings,
        r#"{"sleeps_after_minutes":0,"restarts_after_power_loss":true,"service_starts":"boot"}"#,
    )
    .unwrap();
    let deadline = std::time::Instant::now() + crate::processes::WAIT;
    while !ids(&a).is_empty() {
        assert!(std::time::Instant::now() < deadline, "{}", a.fleet());
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}

#[test]
fn a_member_awaiting_provisioning_needs_attention_until_marked_ready() {
    // The master plans bravo here, which runs both members' tool managers. This
    // machine's own simctl can take longer than the plan waits for it, and the
    // plan is then rightly not complete.
    let (a_tools, b_tools) = (bare(), bare());
    let a = TestMember::start_with("alpha", "", &a_tools.pairs());
    let b = TestMember::start_with("bravo", "", &b_tools.pairs());
    enrol_awaiting(&a, &b);
    // Every member lists it, with the action to run on the master.
    for member in [&a, &b] {
        let attention = member.fleet()["attention"].clone();
        let items = attention.as_array().unwrap();
        assert_eq!(items.len(), 1, "{attention}");
        let item = &items[0];
        assert_eq!(item["id"], "awaiting_provisioning:bravo");
        assert_eq!(item["member"], "bravo");
        assert_eq!(item["category"], "awaiting_provisioning");
        assert_eq!(item["code"], "member_awaiting_provisioning");
        assert_eq!(item["since"], serde_json::Value::Null);
        assert!(
            item["hint"].as_str().unwrap().contains("on alpha"),
            "{item}"
        );
        let action = &item["actions"][0];
        assert_eq!(
            action["command"],
            serde_json::json!(["elsecall", "tools", "provision", "bravo"])
        );
        assert_eq!(action["run_on"], "alpha");
        assert_eq!(action["person_only"], false);
    }
    // Its identity holds across reads while the condition lasts.
    assert_eq!(
        a.fleet()["attention"][0]["id"],
        "awaiting_provisioning:bravo"
    );

    // The action resolves it, and the item clears everywhere.
    let command = a.fleet()["attention"][0]["actions"][0]["command"].clone();
    let words: Vec<&str> = command
        .as_array()
        .unwrap()
        .iter()
        .skip(1)
        .map(|word| word.as_str().unwrap())
        .collect();
    a.ok(&words);
    // The master plans it at once: nothing is pinned, so it is ready.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(90);
    for member in [&a, &b] {
        while member.fleet()["attention"] != serde_json::json!([]) {
            assert!(
                std::time::Instant::now() < deadline,
                "{}",
                member.fleet()["attention"]
            );
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
    }
}

#[test]
fn a_member_awaits_provisioning_on_every_member_until_marked_ready() {
    let a = TestMember::start("alpha");
    let b = TestMember::start("bravo");
    enrol_awaiting(&a, &b);
    for member in [&a, &b] {
        assert_eq!(
            member.view_of("bravo")["readiness"],
            "awaiting_provisioning"
        );
        assert_eq!(member.view_of("alpha")["readiness"], "ready");
        assert_eq!(member.view_of("bravo")["in_sync"], true);
    }
    // It can be controlled, but cannot hold the master role while it waits.
    assert_eq!(
        a.fails(&["fleet", "move-master", "bravo"]),
        "member_awaiting_provisioning"
    );
    // Enrolling it again, as a repeated Add Mac does, keeps it waiting.
    a.ok(&["fleet", "enroll", &b.code()]);
    assert_eq!(a.view_of("bravo")["readiness"], "awaiting_provisioning");

    let ready = a.ok(&["fleet", "ready", "bravo"]);
    assert_eq!(ready["complete"], true, "{ready}");
    for member in [&a, &b] {
        assert_eq!(member.view_of("bravo")["readiness"], "ready");
        assert_eq!(member.view_of("bravo")["in_sync"], true);
    }
    // Marking it again changes nothing; an unknown member is refused.
    assert_eq!(a.ok(&["fleet", "ready", "bravo"])["epoch"], ready["epoch"]);
    assert_eq!(a.fails(&["fleet", "ready", "zulu"]), "not_a_member");
}
