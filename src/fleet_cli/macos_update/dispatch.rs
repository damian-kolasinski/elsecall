//! Apple's updater, reached through the same authenticated admission and stream
//! as an ordinary named-member run. There is no privileged network endpoint.
use super::{
    fleet::Member,
    target::{Target, offers},
};
use elsecall_contract::{
    failure::{Failure, Result},
    scheduling_model::capacity::Cores,
};
use elsecall_peers::roster::MemberName;
use serde::Serialize;
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
};

const SCAN: &str = r#"
set -eu
test "$ELSECALL_MEMBER" = "$1" && test "$ELSECALL_ADMISSION" = granted || exit 70
"$HOME/Library/Application Support/Elsecall/elsecall" runs --limit 1 | /usr/bin/jq -er '.data.member.capacity.capacity'
/usr/bin/pmset -g batt | /usr/bin/head -1
LC_ALL=C /usr/sbin/softwareupdate --list --product-types macOS
"#;

#[derive(Serialize)]
pub(super) struct Catalog {
    pub capacity: Cores,
    pub ac_power: bool,
    pub offers: Vec<Target>,
}
fn run(member: &Member, size: Cores, script: &str) -> Result<Command> {
    let exe = std::env::current_exe().map_err(|e| Failure::io("Locate Elsecall", e))?;
    let mut cmd = Command::new(exe);
    cmd.current_dir("/").env("ELSECALL", "on").args([
        "run",
        "--isolated-workload",
        "--interactive",
        "--when-unavailable",
        "fail",
        "--hold-limit",
        "30s",
        "--label",
        "macOS update",
        "--size",
        &size.to_string(),
    ]);
    if member.this_member {
        cmd.arg("--pinned");
    } else {
        cmd.args([
            "--member",
            member.name.as_str(),
            "--require-peer-key",
            &member.key.to_string(),
        ]);
    }
    cmd.args([
        "--",
        "/bin/sh",
        "-c",
        script,
        "macos-update",
        member.name.as_str(),
    ])
    .stderr(Stdio::null())
    .kill_on_drop(true);
    Ok(cmd)
}

pub(super) async fn scan(member: &Member) -> Result<Catalog> {
    let failed = || {
        Failure::new(
            "macos_scan_failed",
            format!(
                "Could not read the macOS update catalog on {}.",
                member.name
            ),
            "Check reachability, admission and Apple Software Update, then retry.",
        )
    };
    let mut child = run(member, Cores::from_millis(1), SCAN)?
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| Failure::io("Start the macOS update scan", e))?;
    let mut output = String::new();
    tokio::time::timeout(Duration::from_secs(300), async {
        child
            .stdout
            .take()
            .expect("piped")
            .take(256 * 1024 + 1)
            .read_to_string(&mut output)
            .await
            .map_err(|_| failed())?;
        if output.len() > 256 * 1024 || !child.wait().await.map_err(|_| failed())?.success() {
            return Err(failed());
        }
        Ok(())
    })
    .await
    .map_err(|_| failed())??;
    let mut lines = output.lines();
    let capacity = lines
        .next()
        .and_then(Cores::parse)
        .filter(|c| *c > Cores::ZERO)
        .ok_or_else(failed)?;
    let ac_power = lines.next().ok_or_else(failed)?.contains("'AC Power'");
    Ok(Catalog {
        capacity,
        ac_power,
        offers: offers(&output),
    })
}

pub(super) enum Submission {
    AwaitVerification,
    Refused(Failure),
}

pub(super) async fn install(
    member: &Member,
    epoch: u64,
    master: &MemberName,
    target: &Target,
    capacity: Cores,
    password: &str,
) -> Result<Submission> {
    let mut child = run(member, capacity, include_str!("apple_install.sh"))?
        .args([
            &target.label,
            &capacity.to_string(),
            &epoch.to_string(),
            master.as_str(),
            &member.key.to_string(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .map_err(|e| Failure::io("Start the macOS install request", e))?;
    let mut input = child.stdin.take().expect("piped");
    // Early refusal may close the pipe. The exit code identifies that case.
    let _ = input.write_all(password.as_bytes()).await;
    let _ = input.write_all(b"\n").await;
    drop(input);
    let status = child
        .wait()
        .await
        .map_err(|e| Failure::io("Wait for the macOS install request", e))?;
    let hint = match status.code() {
        Some(70 | 72) => "Fleet membership or available capacity changed. Run the plan again.",
        Some(71) => "Connect the Mac to AC power and retry.",
        Some(74) => {
            return Err(Failure::new(
                "macos_update_failed",
                format!("Apple's installer reported failure on {}.", member.name),
                "Inspect Software Update on the member. Use clear-pending only after confirming the installation stopped, then retry with the volume owner's credential.",
            ));
        }
        Some(73) => "Supply the administrator volume owner's login password.",
        // A protocol disconnect can happen after Apple commits to reboot. The
        // pending journal is retained even on an indeterminate Apple error.
        _ => return Ok(Submission::AwaitVerification),
    };
    Ok(Submission::Refused(Failure::new(
        "macos_install_refused",
        format!("{} declined the request before installation.", member.name),
        hint,
    )))
}
