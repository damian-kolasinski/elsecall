//! The master's provisioning loop through real member services: a new member,
//! a changed pin and a tool removed by hand are each installed without a
//! command, the member becomes ready by itself, and a step only a person can
//! unblock is held, not retried. Fake tool managers sit at the system boundary.
#![cfg(target_os = "macos")]
use crate::{
    members::{TestMember, enrol_awaiting},
    tools_plan::{bare, equipped, executable, known_to_gatekeeper, utf8, workspace, write},
};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// How often the master's loop looks in this test.
const POLL: &str = "300";

/// A mise that installs into a state file the way mise fills its installs
/// folder, lists what it installed, and logs every install.
struct Mise {
    _root: tempfile::TempDir,
    executable: PathBuf,
    state: PathBuf,
    log: PathBuf,
}

fn installing_mise(home: &Path) -> Mise {
    let root = tempfile::Builder::new()
        .prefix("ec-loop-")
        .tempdir_in("/tmp")
        .unwrap();
    let state = root.path().join("installed");
    let log = root.path().join("installs.log");
    let installs = home.join(".local/share/mise/installs");
    let executable_path = root.path().join("mise");
    executable(
        &executable_path,
        &format!(
            r#"#!/bin/sh
case "${{0##*/}}" in mise) ;; *) exit 1 ;; esac
case "$1" in
  --version) echo 2026.10.11 ;;
  ls)
    if [ "$2" = --global ] || [ ! -s '{state}' ]; then echo '{{}}'; exit 0; fi
    awk 'BEGIN {{ printf "{{" }} {{ if (n++) printf ","; printf "\"%s\":[{{\"version\":\"%s\",\"installed\":true,\"active\":false}}]", $1, $2 }} END {{ print "}}" }}' '{state}' ;;
  install)
    echo "$2" >> '{log}'
    tool=${{2%%@*}}; tool=${{tool%%[*}}; version=${{2##*@}}
    mkdir -p '{installs}'/"$tool"/"$version"
    echo "$tool $version" >> '{state}' ;;
  *) exit 2 ;;
esac
"#,
            state = utf8(&state),
            log = utf8(&log),
            installs = utf8(&installs),
        ),
    );
    Mise {
        _root: root,
        executable: executable_path,
        state,
        log,
    }
}

impl Mise {
    fn installs(&self) -> Vec<String> {
        fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

fn wait_for(what: &str, limit: Duration, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + limit;
    while !done() {
        assert!(Instant::now() < deadline, "{what} did not happen in time");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn provisioning(master: &TestMember, member: &str) -> Value {
    master.ok(&["tools", "provisioning", "--member", member])["members"][0].clone()
}

fn latest_apply(master: &TestMember, member: &str) -> Value {
    master.ok(&["tools", "applied", "--member", member])["members"][0]["apply"].clone()
}

fn step<'a>(apply: &'a Value, tool: &str) -> &'a Value {
    apply["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|step| step["tool"] == tool)
        .unwrap_or_else(|| panic!("no {tool} step: {apply}"))
}

#[test]
fn the_master_keeps_a_new_member_in_step_by_itself() {
    let master_tools = equipped();
    let mut master_env = master_tools.pairs();
    master_env.push(("ELSECALL_PROVISIONING_POLL_MS", POLL));
    let alpha = TestMember::start_with("alpha", "", &master_env);
    let mut bare_tools = bare();
    let home = tempfile::Builder::new()
        .prefix("ec-loop-home-")
        .tempdir_in("/tmp")
        .unwrap();
    let mise = installing_mise(home.path());
    for (key, value) in &mut bare_tools.env {
        if key == "ELSECALL_MISE" {
            *value = utf8(&mise.executable);
        }
    }
    let mut bravo_env = bare_tools.pairs();
    let installs_home = utf8(&home.path().join(".local/share"));
    bravo_env.push(("XDG_DATA_HOME", &installs_home));
    let bravo = TestMember::start_with("bravo", "", &bravo_env);
    let pins = workspace(
        &alpha,
        "acme-ios",
        &[("mise.toml", "[tools]\nbun = \"1.3.5\"\n")],
    );

    // A new member: planned, installed and marked ready with no command.
    enrol_awaiting(&alpha, &bravo);
    assert_eq!(alpha.view_of("bravo")["readiness"], "awaiting_provisioning");
    wait_for("bravo becoming ready", Duration::from_secs(60), || {
        alpha.view_of("bravo")["readiness"] == "ready"
    });
    assert_eq!(mise.installs(), ["bun@1.3.5"]);
    assert_eq!(bravo.view_of("bravo")["readiness"], "ready");
    let entry = provisioning(&alpha, "bravo");
    assert_eq!(entry["state"], "in_step", "{entry}");
    assert_eq!(entry["plan"]["steps"], 0, "{entry}");
    assert_eq!(bravo.fails(&["tools", "provisioning"]), "not_master");

    // A pin changes in a workspace runs started in.
    write(
        &pins.join("mise.toml"),
        "[tools]\nbun = \"1.3.5\"\nnode = \"22.19.0\"\n",
    );
    wait_for("node being installed", Duration::from_secs(60), || {
        mise.installs().contains(&"node@22.19.0".to_owned())
    });

    // A tool removed by hand comes back.
    wait_for("the loop settling", Duration::from_secs(30), || {
        provisioning(&alpha, "bravo")["state"] == "in_step"
    });
    let kept: String = fs::read_to_string(&mise.state)
        .unwrap()
        .lines()
        .filter(|line| !line.starts_with("bun "))
        .map(|line| format!("{line}\n"))
        .collect();
    fs::write(&mise.state, kept).unwrap();
    fs::remove_dir_all(home.path().join(".local/share/mise/installs/bun")).unwrap();
    wait_for("bun being installed again", Duration::from_secs(60), || {
        mise.installs()
            .iter()
            .filter(|line| *line == "bun@1.3.5")
            .count()
            == 2
    });

    // Xcode needs privileges only a person installs: the step is held, its
    // item stands, and the loop does not retry it on its own.
    write(&pins.join(".xcode-version"), "26.2\n");
    wait_for("the Xcode step failing", Duration::from_secs(60), || {
        provisioning(&alpha, "bravo")["state"] == "needs_person"
    });
    let failed = latest_apply(&alpha, "bravo");
    let xcode = step(&failed, "xcode").clone();
    assert_eq!(xcode["code"], "xcode_privileges_missing", "{failed}");
    let runtime = step(&failed, "iOS").clone();
    assert_eq!(runtime["code"], "xcode_missing", "{failed}");
    let entry = provisioning(&alpha, "bravo");
    assert_eq!(
        entry["held"][0]["code"], "xcode_privileges_missing",
        "{entry}"
    );
    std::thread::sleep(Duration::from_secs(3));
    let later = latest_apply(&alpha, "bravo");
    assert_eq!(
        later["started_at"], failed["started_at"],
        "nothing changed, so nothing was sent again"
    );
    assert!(
        alpha.fleet()["attention"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == "provisioning_step_failed:bravo:xcodes:xcode@26.2"),
        "the item stands"
    );

    // Asking retries what retrying can fix and still holds what needs a person.
    let asked = alpha.ok(&["tools", "provision", "bravo"]);
    assert_eq!(asked["members"][0]["member"], "bravo", "{asked}");
    wait_for("the asked apply", Duration::from_secs(30), || {
        let apply = latest_apply(&alpha, "bravo");
        apply["started_at"] != failed["started_at"] && !apply["finished_at"].is_null()
    });
    let asked = latest_apply(&alpha, "bravo");
    assert_eq!(step(&asked, "xcode")["at"], xcode["at"], "held: {asked}");
    assert_ne!(step(&asked, "iOS")["at"], runtime["at"], "retried: {asked}");
    assert_eq!(alpha.view_of("bravo")["readiness"], "ready", "ready stays");
    let master = alpha.run(&["tools", "provision", "alpha"]);
    assert_eq!(
        master.status.code(),
        Some(2),
        "the master is what members are kept in step with"
    );
    assert_eq!(provisioning(&alpha, "alpha")["state"], "master");
}

/// The events `member`'s service logged under `name`.
fn logged(member: &TestMember, name: &str) -> Vec<Value> {
    member
        .log()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|event| event["event"] == name)
        .collect()
}

/// A simctl without runtimes that can be made to fail and to work again, which
/// changes nothing a drift signal covers, as a slow or broken read does not.
struct Simctl {
    _root: tempfile::TempDir,
    executable: PathBuf,
    failing: PathBuf,
}

impl Simctl {
    fn new() -> Self {
        let root = tempfile::Builder::new()
            .prefix("ec-loop-")
            .tempdir_in("/tmp")
            .unwrap();
        let failing = root.path().join("failing");
        let path = root.path().join("bin/simctl");
        executable(
            &path,
            &format!(
                "#!/bin/sh\n[ -e '{}' ] && exit 1\ncase \"$*\" in\n  --version) echo 'PROJECT:CoreSimulator-1051.17.7' ;;\n  'runtime list -j') echo '{{}}' ;;\n  *) exit 2 ;;\nesac\n",
                utf8(&failing)
            ),
        );
        known_to_gatekeeper(&path, "--version");
        Self {
            _root: root,
            executable: path,
            failing,
        }
    }

    fn on_a_bare_mac(&self) -> crate::tools_plan::Managers {
        let mut tools = bare();
        for (key, value) in &mut tools.env {
            if key == "ELSECALL_SIMCTL" {
                *value = utf8(&self.executable);
            }
        }
        tools
    }

    fn fail(&self) {
        write(&self.failing, "");
    }

    fn work(&self) {
        fs::remove_file(&self.failing).unwrap();
    }
}

#[test]
fn a_failed_step_a_plan_cannot_see_stays_failed_and_is_not_run_again() {
    let master_tools = equipped();
    let mut master_env = master_tools.pairs();
    master_env.push(("ELSECALL_PROVISIONING_POLL_MS", POLL));
    let alpha = TestMember::start_with("alpha", "", &master_env);
    let simctl = Simctl::new();
    let bravo_tools = simctl.on_a_bare_mac();
    let bravo = TestMember::start_with("bravo", "", &bravo_tools.pairs());
    workspace(&alpha, "acme-ios", &[(".xcode-version", "26.2\n")]);
    enrol_awaiting(&alpha, &bravo);

    // Xcode waits for a person's privileges, and the runtime failed without it.
    wait_for("both steps failing", Duration::from_secs(60), || {
        provisioning(&alpha, "bravo")["held"]
            .as_array()
            .is_some_and(|held| held.len() == 2)
    });
    let failed = latest_apply(&alpha, "bravo");
    assert_eq!(step(&failed, "iOS")["code"], "xcode_missing", "{failed}");

    // Asked to plan while simctl fails, the loop cannot tell about the runtime.
    simctl.fail();
    alpha.ok(&["tools", "provision", "bravo"]);
    let unread = |event: &Value| event["unread"]["tool_manager_failed"] == 1;
    wait_for("a plan without simctl", Duration::from_secs(60), || {
        logged(&alpha, "provisioning_incomplete").iter().any(unread)
    });
    simctl.work();
    wait_for("a plan with simctl again", Duration::from_secs(60), || {
        !unread(logged(&alpha, "provisioning_incomplete").last().unwrap())
            && provisioning(&alpha, "bravo")["plan"]["steps"] == 2
    });

    // The plan lists it again: still the same failure, held, never sent.
    let entry = provisioning(&alpha, "bravo");
    assert_eq!(entry["held"].as_array().unwrap().len(), 2, "{entry}");
    assert_eq!(entry["state"], "needs_person", "{entry}");
    assert_eq!(latest_apply(&alpha, "bravo"), failed);
}

#[test]
fn a_member_whose_tools_went_unread_is_planned_again_until_they_are_read() {
    let master_tools = equipped();
    let mut master_env = master_tools.pairs();
    // The periodic plan comes after a hundred looks, later than this waits, so
    // only looking again by itself can make bravo ready.
    master_env.push(("ELSECALL_PROVISIONING_POLL_MS", "1000"));
    let alpha = TestMember::start_with("alpha", "", &master_env);

    let simctl = Simctl::new();
    simctl.fail();
    let bravo_tools = simctl.on_a_bare_mac();
    let mut bravo = TestMember::start_with("bravo", "", &bravo_tools.pairs());
    enrol_awaiting(&alpha, &bravo);

    // Nothing is pinned, but bravo cannot be told complete, and the log says why.
    wait_for(
        "a plan without bravo's simctl",
        Duration::from_secs(60),
        || !logged(&alpha, "provisioning_incomplete").is_empty(),
    );
    let incomplete = logged(&alpha, "provisioning_incomplete")[0].clone();
    assert_eq!(
        incomplete,
        serde_json::json!({
            "event": "provisioning_incomplete", "member": "bravo", "steps": 0,
            "held": 0, "unresolved": 0, "unread": {"tool_manager_failed": 1}
        })
    );
    wait_for("bravo being behind", Duration::from_secs(30), || {
        provisioning(&alpha, "bravo")["state"] == "behind"
    });
    assert_eq!(alpha.view_of("bravo")["readiness"], "awaiting_provisioning");

    // It reads again, and nothing else changed.
    simctl.work();
    wait_for("bravo becoming ready", Duration::from_secs(60), || {
        alpha.view_of("bravo")["readiness"] == "ready"
    });
    // Members see it ready a moment before it is logged.
    wait_for("the log saying so", Duration::from_secs(30), || {
        !logged(&alpha, "provisioning_ready").is_empty()
    });
    assert_eq!(logged(&alpha, "provisioning_ready").len(), 1);

    // A member that cannot be asked is logged once, not at every look. A look
    // between enrolling and joining may have logged it before.
    let before = logged(&alpha, "provisioning_failed").len();
    bravo.stop();
    wait_for("bravo being missed", Duration::from_secs(60), || {
        provisioning(&alpha, "bravo")["state"] == "unreachable"
    });
    std::thread::sleep(Duration::from_secs(3));
    let failed = logged(&alpha, "provisioning_failed").split_off(before);
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(failed[0]["stage"], "signal", "{failed:?}");
    assert_eq!(failed[0]["code"], "member_unreachable", "{failed:?}");
}

#[test]
fn a_pin_changed_on_any_member_reaches_every_member() {
    let master_tools = equipped();
    let mut master_env = master_tools.pairs();
    master_env.push(("ELSECALL_PROVISIONING_POLL_MS", POLL));
    let alpha = TestMember::start_with("alpha", "", &master_env);
    let start_installing = |name: &'static str| {
        let home = tempfile::Builder::new()
            .prefix("ec-loop-home-")
            .tempdir_in("/tmp")
            .unwrap();
        let mise = installing_mise(home.path());
        let mut tools = bare();
        for (key, value) in &mut tools.env {
            if key == "ELSECALL_MISE" {
                *value = utf8(&mise.executable);
            }
        }
        tools.env.push((
            "XDG_DATA_HOME".into(),
            utf8(&home.path().join(".local/share")),
        ));
        let member = TestMember::start_with(name, "", &tools.pairs());
        (member, mise, tools, home)
    };
    let (bravo, _bravo_mise, _bravo_tools, _bravo_home) = start_installing("bravo");
    let (charlie, charlie_mise, _charlie_tools, _charlie_home) = start_installing("charlie");
    enrol_awaiting(&alpha, &bravo);
    enrol_awaiting(&alpha, &charlie);
    wait_for("both ready", Duration::from_secs(60), || {
        alpha.view_of("bravo")["readiness"] == "ready"
            && alpha.view_of("charlie")["readiness"] == "ready"
    });
    assert!(charlie_mise.installs().is_empty(), "nothing was pinned");

    // A run starts on bravo in a workspace that pins bun: charlie gets it too.
    workspace(
        &bravo,
        "acme-ios",
        &[("mise.toml", "[tools]\nbun = \"1.3.14\"\n")],
    );
    wait_for("charlie installing bun", Duration::from_secs(60), || {
        charlie_mise.installs().contains(&"bun@1.3.14".to_owned())
    });
}

#[test]
fn signed_release_and_signer_drift_heal_without_a_provision_command() {
    const TOOL: &str = "packslip:github.com/acme/tool";
    const ISSUER: &str = "https://token.actions.githubusercontent.com";
    let identity = |version: &str, workflow: &str| {
        format!("https://github.com/acme/tool/.github/workflows/{workflow}@refs/tags/v{version}")
    };
    let config = |version: &str, workflow: &str| {
        format!(
            "[tools]\n\"{TOOL}\" = {{ version = \"{version}\", identity = \"{}\", issuer = \"{ISSUER}\" }}\n",
            identity(version, workflow)
        )
    };
    let managers = equipped();
    let mut env = managers.pairs();
    env.push(("ELSECALL_PROVISIONING_POLL_MS", POLL));
    let master = TestMember::start_with("alpha", "", &env);
    let fixtures = tempfile::tempdir().unwrap();
    let listing = fixtures.path().join("ls.json");
    let installed =
        format!(r#"{{"{TOOL}":[{{"version":"2.0.0","installed":true,"active":true}}]}}"#);
    write(&listing, &installed);
    let master_mise = Path::new(
        env.iter()
            .find(|(key, _)| *key == "ELSECALL_MISE")
            .unwrap()
            .1,
    );
    for name in ["ls.json", "ls-global.json"] {
        write(&master_mise.with_file_name(name), &installed);
    }
    let global = ".config/mise/config.toml";
    let approved = config("2.0.0", "release.yml");
    write(&master.home().join(global), &approved);
    let allow = format!("managed_packslip = [\"{TOOL}\"]\n");
    let policy = master.data().join("fleet-tools.toml");
    write(&policy, &allow);
    let source = fixtures.path().join("approved.toml");
    write(&source, &approved);
    let log = fixtures.path().join("use.log");
    let mise = fixtures.path().join("mise");
    let spec = format!(
        "{TOOL}[identity={},issuer={ISSUER}]@2.0.0",
        identity("2.0.0", "release.yml")
    );
    executable(
        &mise,
        &format!(
            r#"#!/bin/sh
set -eu
case "$1" in
  --version) echo 2026.10.11 ;;
  ls) if [ -e "$HOME/installed" ]; then cat '{listing}'; else echo '{{}}'; fi ;;
  use)
    [ "$#" = 6 ] && [ "$2 $3 $4" = '--pin --force --path' ] && [ "$5" = "$HOME/{global}" ] && [ "$6" = '{spec}' ] || exit 2
    cp '{source}' "$5"
    touch "$HOME/installed"
    echo use >> '{log}' ;;
  *) exit 2 ;;
esac
"#,
            listing = listing.display(),
            source = source.display(),
            log = log.display()
        ),
    );
    let member_managers = bare();
    let mut env = member_managers.pairs();
    env.retain(|(key, _)| *key != "ELSECALL_MISE");
    let program = utf8(&mise);
    env.push(("ELSECALL_MISE", &program));
    let member = TestMember::start_with("bravo", "", &env);
    let member_file = member.home().join(global);
    write(&member_file, &config("1.0.0", "release.yml"));
    enrol_awaiting(&master, &member);
    wait_for(
        "signed installation and readiness",
        Duration::from_secs(60),
        || master.view_of("bravo")["readiness"] == "ready",
    );
    assert_eq!(fs::read_to_string(&member_file).unwrap(), approved);
    let calls = || fs::read_to_string(&log).unwrap_or_default().lines().count();
    assert_eq!(calls(), 1);

    // A ready Mac already has the right version. An explicit exception keeps
    // its local workflow until the operator removes that exception.
    write(
        &policy,
        &format!("{allow}\n[members.bravo.mise.tools.\"{TOOL}\"]\n"),
    );
    let alternate = config("2.0.0", "other.yml");
    write(&member_file, &alternate);
    let excepted = master.ok(&["tools", "plan", "--member", "bravo"]);
    assert!(
        excepted["members"][0]["steps"]
            .as_array()
            .unwrap()
            .is_empty(),
        "{excepted}"
    );
    assert_eq!(fs::read_to_string(&member_file).unwrap(), alternate);
    let local = alternate.replace(" }", ", postinstall = 'exit 1' }");
    write(&member_file, &local);
    write(&policy, &allow);
    let blocked = master.ok(&["tools", "plan", "--member", "bravo"]);
    assert!(
        blocked["members"][0]["unresolved"][0]["hint"]
            .as_str()
            .unwrap()
            .contains("additional local mise settings"),
        "{blocked}"
    );
    assert_eq!(calls(), 1);
    write(&member_file, &alternate);
    wait_for("signer-only drift to heal", Duration::from_secs(60), || {
        calls() == 2
    });
    wait_for(
        "the repaired member to converge",
        Duration::from_secs(30),
        || provisioning(&master, "bravo")["state"] == "in_step",
    );
    assert_eq!(fs::read_to_string(member_file).unwrap(), approved);
    assert_eq!(calls(), 2);
}
