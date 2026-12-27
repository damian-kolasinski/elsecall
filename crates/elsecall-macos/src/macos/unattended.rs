//! This Mac's settings for running with no one at it, read without administrator
//! rights: `pmset`, `fdesetup`, the installed service's session and boot
//! starter, and Tailscale. And the root script that changes the ones
//! `elsecall service unattended` is for.
use super::{boot_start, tailscale};
use elsecall_contract::failure::{Failure, Result};
use elsecall_fleet::unattended::{Gap, ServiceStart, Unattended};
use elsecall_host::command_capture::{self, Program};
use elsecall_lifecycle::installation::Session;
use std::{path::Path, time::Duration};

const PMSET: &str = "/usr/bin/pmset";
/// Prints what [`power`] reads: every power source's settings, then the settings in
/// use, which alone name a sleep turned off altogether.
pub(crate) const READ_POWER: &str = "/usr/bin/pmset -g custom && /usr/bin/pmset -g";

/// What `pmset` says about AC power on a desktop Mac.
#[derive(Debug, Default, PartialEq, Eq)]
struct Power {
    sleeps_after_minutes: Option<u32>,
    restarts_after_power_loss: Option<bool>,
}

/// Reads this Mac's settings. `starts` is what starts the installed service.
/// Settings that cannot be read fail, rather than pass for ones in order.
pub fn read(starts: Option<ServiceStart>) -> Result<Unattended> {
    let power = output("/bin/sh", &["-c", READ_POWER])
        .and_then(|text| power(&text))
        .ok_or_else(|| {
            Failure::new(
                "power_settings_unreadable",
                "macOS did not say this Mac's power settings.",
                "Run pmset -g custom to see what it answers, then try again.",
            )
        })?;
    Ok(Unattended {
        sleeps_after_minutes: power.sleeps_after_minutes,
        restarts_after_power_loss: power.restarts_after_power_loss,
        service_starts: starts,
        restart_needs_password: output("/usr/bin/fdesetup", &["status"])
            .and_then(|text| locked_by_filevault(&text)),
        tailscale_key_expires_at: tailscale::key_expiry(),
    })
}

/// What starts a service in `session` after a restart, given its boot starter's
/// state; `None` without an installation.
pub fn service_start(
    session: Option<Session>,
    starter: Option<boot_start::State>,
) -> Option<ServiceStart> {
    Some(match session? {
        Session::Desktop => ServiceStart::Login,
        Session::Background => match starter? {
            boot_start::State::Installed => ServiceStart::Boot,
            boot_start::State::Outdated | boot_start::State::Missing => ServiceStart::Manual,
            // Another installation's starter is not this one's to replace.
            boot_start::State::Foreign => return None,
        },
    })
}

/// The gaps in the power settings that [`READ_POWER`] printed; none it does not say.
pub(crate) fn power_gaps(printed: &str) -> Vec<Gap> {
    let power = power(printed).unwrap_or_default();
    Unattended {
        sleeps_after_minutes: power.sleeps_after_minutes,
        restarts_after_power_loss: power.restarts_after_power_loss,
        ..Default::default()
    }
    .gaps()
}

fn output(program: &str, arguments: &[&str]) -> Option<String> {
    let captured = command_capture::run(Program {
        program: Path::new(program),
        arguments,
        directory: Path::new("/"),
        timeout: Duration::from_secs(5),
        remove_env: &[],
    })
    .ok()?;
    captured
        .status
        .success()
        .then(|| String::from_utf8_lossy(&captured.stdout).into_owned())
}

/// Reads the AC section. A Mac with a battery section is a laptop, whose sleep is
/// its owner's and which has no restart setting. `None` without either.
fn power(printed: &str) -> Option<Power> {
    let mut section = "";
    let mut power = None;
    let mut never_sleeps = false;
    for line in printed.lines() {
        if let Some(name) = line.strip_suffix(':').filter(|_| !line.starts_with(' ')) {
            if name == "Battery Power" {
                return Some(Power::default());
            }
            section = name;
            if section == "AC Power" {
                power = Some(Power::default());
            }
            continue;
        }
        let mut words = line.split_whitespace();
        let (Some(name), Some(value)) = (words.next(), words.next()) else {
            continue;
        };
        never_sleeps |= name == "SleepDisabled" && value == "1";
        let Some(power) = power.as_mut().filter(|_| section == "AC Power") else {
            continue;
        };
        match name {
            "sleep" => power.sleeps_after_minutes = value.parse().ok(),
            "autorestart" => power.restarts_after_power_loss = Some(value != "0"),
            _ => (),
        }
    }
    if let Some(power) = power.as_mut().filter(|_| never_sleeps) {
        power.sleeps_after_minutes = Some(0);
    }
    power
}

fn locked_by_filevault(status: &str) -> Option<bool> {
    if status.contains("FileVault is On") {
        Some(true)
    } else if status.contains("FileVault is Off") {
        Some(false)
    } else {
        None
    }
}

/// The root shell commands that close `gaps`' power settings; `None` when they
/// need none. They only turn the settings on that `gaps` name, on AC power.
pub fn power_script(gaps: &[Gap]) -> Option<String> {
    let mut settings = String::new();
    if gaps.contains(&Gap::SleepsWhenIdle) {
        settings.push_str(" sleep 0");
    }
    if gaps.contains(&Gap::StaysOffAfterPowerLoss) {
        settings.push_str(" autorestart 1");
    }
    (!settings.is_empty()).then(|| format!("{PMSET} -c{settings}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DESKTOP: &str = "AC Power:\n Sleep On Power Button 1\n autorestartatconnect 0\n womp                 1\n networkoversleep     0\n sleep                1\n autorestart          0\n disksleep            10\n displaysleep         10\n";

    #[test]
    fn a_desktops_ac_settings_are_read_by_exact_name() {
        assert_eq!(
            power(DESKTOP),
            Some(Power {
                sleeps_after_minutes: Some(1),
                restarts_after_power_loss: Some(false),
            })
        );
        assert_eq!(
            power("AC Power:\n sleep                0\n autorestart          1\n"),
            Some(Power {
                sleeps_after_minutes: Some(0),
                restarts_after_power_loss: Some(true),
            })
        );
        // A UPS adds its own section, which says nothing about AC power.
        assert_eq!(
            power("UPS Power:\n sleep                5\nAC Power:\n sleep                0\n"),
            Some(Power {
                sleeps_after_minutes: Some(0),
                restarts_after_power_loss: None,
            })
        );
        // `pmset disablesleep 1` leaves the idle minutes as they were.
        let disabled = format!(
            "{DESKTOP}System-wide power settings:\n SleepDisabled\t\t1\nCurrently in use:\n sleep                1\n"
        );
        assert_eq!(power(&disabled).unwrap().sleeps_after_minutes, Some(0));
        assert_eq!(power("unexpected output"), None);
    }

    #[test]
    fn a_laptops_sleep_is_its_owners() {
        let laptop =
            "Battery Power:\n sleep                1\nAC Power:\n sleep                1\n";
        assert_eq!(power(laptop), Some(Power::default()));
    }

    #[test]
    fn only_open_gaps_are_changed() {
        assert_eq!(
            power_script(&[Gap::SleepsWhenIdle, Gap::StaysOffAfterPowerLoss]).unwrap(),
            "/usr/bin/pmset -c sleep 0 autorestart 1"
        );
        assert_eq!(
            power_script(&[Gap::StaysOffAfterPowerLoss]).unwrap(),
            "/usr/bin/pmset -c autorestart 1"
        );
        assert_eq!(power_script(&[Gap::ServiceStaysDownAfterRestart]), None);
    }

    #[test]
    fn a_background_service_without_its_starter_stays_down() {
        use boot_start::State;
        let background = Some(Session::Background);
        for (starter, starts) in [
            (State::Installed, ServiceStart::Boot),
            (State::Outdated, ServiceStart::Manual),
            (State::Missing, ServiceStart::Manual),
        ] {
            assert_eq!(service_start(background, Some(starter)), Some(starts));
        }
        assert_eq!(
            service_start(Some(Session::Desktop), Some(State::Missing)),
            Some(ServiceStart::Login)
        );
        assert_eq!(service_start(background, Some(State::Foreign)), None);
        assert_eq!(service_start(None, None), None);
    }

    #[test]
    fn this_mac_reads() {
        assert!(read(None).unwrap().restart_needs_password.is_some());
    }
}
