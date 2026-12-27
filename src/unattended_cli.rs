//! Keeping this Mac available with no one at it: `elsecall service unattended`,
//! which changes the settings that would take it out of the fleet, through sudo,
//! and the reading of those settings that the service and doctor report.
use elsecall_contract::failure::{Failure, Result};
use elsecall_fleet::unattended::{Gap, Unattended, described, latest::Read};
use elsecall_host::paths::Paths;
use elsecall_lifecycle::installation::{self, ServiceManager};
use elsecall_macos::macos::{
    boot_start::BootStart, launch_agent::LaunchAgent, sudo, unattended as settings,
};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc};

/// This Mac's settings, with what starts the installation at `paths`.
pub fn read(paths: &Paths, manager: &dyn ServiceManager) -> Result<Unattended> {
    settings::read(settings::service_start(
        installation::session(paths, manager),
        crate::boot_start_cli::state(paths),
    ))
}

/// How the service reads its member's settings. A service that stands in for a
/// member on a shared machine, as tests start several, does not have the
/// machine's: it reports what the file in `ELSECALL_UNATTENDED=file:PATH` says, or
/// nothing.
pub fn reader(paths: &Paths) -> Result<Option<Read>> {
    let scripted = std::env::var("ELSECALL_UNATTENDED")
        .ok()
        .and_then(|value| value.strip_prefix("file:").map(PathBuf::from));
    if let Some(file) = scripted {
        return Ok(Some(Arc::new(move || {
            std::fs::read(&file)
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .ok_or_else(|| {
                    Failure::new(
                        "unattended_unreadable",
                        "The file ELSECALL_UNATTENDED names has no settings to read.",
                        "Write them as JSON, as members[].status.unattended shows them.",
                    )
                })
        })));
    }
    if elsecall_peers::tailnet::Configured::from_env().is_some()
        || elsecall_macos::process_service::requested()?
    {
        return Ok(None);
    }
    let paths = paths.clone();
    Ok(Some(Arc::new(move || read(&paths, &LaunchAgent))))
}

/// What doctor suggests while `settings` have gaps.
pub fn next_step(settings: &Unattended) -> Option<String> {
    let gaps = settings.gaps();
    (!gaps.is_empty()).then(|| {
        format!(
            "This Mac {}, so it can leave the fleet with no one there to bring it back: run elsecall service unattended here once (it asks for an administrator's password).",
            described(&gaps)
        )
    })
}

/// Closes every gap in this Mac's settings, through sudo unless there is none.
/// sudo asks on a terminal; a program pipes the password in on standard input.
pub fn run(paths: &Paths, manager: &dyn ServiceManager) -> Result<Value> {
    let gaps = read(paths, manager)?.gaps();
    if !gaps.is_empty() {
        let mut script = String::from("set -e\n");
        if let Some(power) = settings::power_script(&gaps) {
            script.push_str(&power);
            script.push('\n');
        }
        if gaps.contains(&Gap::ServiceStaysDownAfterRestart) {
            script.push_str(&BootStart::for_this_account(&paths.agent)?.install_script()?);
        }
        sudo::run(
            &script,
            crate::piped_password::administrator(
                "sudo asks for an administrator's password to keep this Mac available with no one at it.",
            )?,
        )?;
    }
    let now = read(paths, manager)?;
    let left = now.gaps();
    if !left.is_empty() {
        return Err(Failure::new(
            "unattended_setup_incomplete",
            format!("This Mac still {}.", described(&left)),
            "A management profile may hold these settings: check System Settings › Energy, then run elsecall service unattended again.",
        )
        .with_details(json!({ "unattended": now, "gaps": left })));
    }
    Ok(json!({ "changed": gaps, "unattended": now }))
}
