//! Whether a member keeps itself available with no one at it: it does not sleep
//! when idle, comes back after a power cut or a restart, and stays on the
//! tailnet. The member reads its own settings and reports them with its status;
//! the fleet view derives what needs attention from them (`docs/fleet-attention.md`).
//!
//! Only a desktop Mac is expected to stay awake. A laptop sleeps by design, and
//! one kept open for the fleet is set up by Add Mac's lid-closed option.
pub mod latest;

use crate::fleet_attention::elsecall;
use elsecall_contract::attention::{Action, Category, Item};
use elsecall_contract::scheduling_model::timestamp::Timestamp;
use elsecall_peers::roster::MemberName;
use serde::{Deserialize, Deserializer, Serialize};
use std::time::Duration;

/// How long before a Tailscale key expires it needs attention.
const KEY_NOTICE: Duration = Duration::from_secs(30 * DAY);
const DAY: u64 = 24 * 60 * 60;

/// Where a member can turn off its key's expiry; the only way that lasts.
const TAILSCALE_ADMIN: &str = "https://login.tailscale.com/admin/machines";

/// A member's settings for running with no one at it. A field is null when it
/// does not apply to the machine or could not be read.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unattended {
    /// Idle minutes after which a desktop Mac sleeps on AC power, 0 for never;
    /// null for a laptop.
    #[serde(default)]
    pub sleeps_after_minutes: Option<u32>,
    /// Whether the machine starts again by itself once power returns; null for
    /// one without the setting, such as a laptop.
    #[serde(default)]
    pub restarts_after_power_loss: Option<bool>,
    /// What starts the service after a restart.
    #[serde(default, deserialize_with = "known")]
    pub service_starts: Option<ServiceStart>,
    /// Whether a restart waits for a password before anything else runs, as
    /// FileVault makes it.
    #[serde(default)]
    pub restart_needs_password: Option<bool>,
    /// When the machine's Tailscale key expires and it drops off the tailnet;
    /// null when it never does, or Tailscale does not say.
    #[serde(default)]
    pub tailscale_key_expires_at: Option<Timestamp>,
}

/// What starts the service after a restart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceStart {
    /// The machine does, before anyone logs in.
    Boot,
    /// The account's desktop login does.
    Login,
    /// Nothing: it stays down until someone starts it.
    Manual,
}

/// A value a newer build added reads as unknown.
fn known<'de, D: Deserializer<'de>>(d: D) -> Result<Option<ServiceStart>, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(d)?;
    Ok(value.and_then(|v| serde_json::from_value(v).ok()))
}

/// Another member's report; one this build cannot read is no report.
pub fn lenient<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Unattended>, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(d)?;
    Ok(value.and_then(|v| serde_json::from_value(v).ok()))
}

/// Where the fleet learns this member's settings.
pub trait UnattendedReport: Send + Sync {
    /// The latest reading, or none before the first.
    fn unattended(&self) -> Option<Unattended>;
}

/// One setting that takes a member away with no one there to bring it back, and
/// that `elsecall service unattended` changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Gap {
    SleepsWhenIdle,
    StaysOffAfterPowerLoss,
    ServiceStaysDownAfterRestart,
}

impl Gap {
    fn says(self) -> &'static str {
        match self {
            Gap::SleepsWhenIdle => "sleeps when idle",
            Gap::StaysOffAfterPowerLoss => "stays off after a power cut",
            Gap::ServiceStaysDownAfterRestart => "does not start Elsecall after a restart",
        }
    }
}

impl Unattended {
    pub fn gaps(&self) -> Vec<Gap> {
        [
            (
                self.sleeps_after_minutes.is_some_and(|minutes| minutes > 0),
                Gap::SleepsWhenIdle,
            ),
            (
                self.restarts_after_power_loss == Some(false),
                Gap::StaysOffAfterPowerLoss,
            ),
            (
                self.service_starts == Some(ServiceStart::Manual),
                Gap::ServiceStaysDownAfterRestart,
            ),
        ]
        .into_iter()
        .filter_map(|(open, gap)| open.then_some(gap))
        .collect()
    }
}

/// What `gaps` say, as one phrase: "sleeps when idle and stays off after a power cut".
pub fn described(gaps: &[Gap]) -> String {
    let says: Vec<&str> = gaps.iter().map(|gap| gap.says()).collect();
    match says.as_slice() {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

/// What `member`'s settings call for at `now`: at most one item for the settings
/// one command changes, and one for a Tailscale key about to expire.
pub(crate) fn items(member: &MemberName, settings: &Unattended, now: Timestamp) -> Vec<Item> {
    let gaps = settings.gaps();
    let setup = (!gaps.is_empty()).then(|| setup(member, &gaps));
    let key = settings
        .tailscale_key_expires_at
        .filter(|at| *at <= now.after(KEY_NOTICE))
        .map(|at| key_expiry(member, at, now));
    setup.into_iter().chain(key).collect()
}

fn setup(member: &MemberName, gaps: &[Gap]) -> Item {
    let category = Category::UnattendedSetup;
    Item {
        id: Item::id(category, member.as_str(), None),
        member: member.to_string(),
        category,
        subject: None,
        code: "unattended_setup_incomplete".into(),
        message: format!(
            "{member} {}, so it can leave the fleet with no one there to bring it back.",
            described(gaps)
        ),
        hint: format!(
            "Run elsecall service unattended on {member}: it changes these settings, and asks for an administrator's password."
        ),
        since: None,
        actions: vec![Action {
            summary: format!("Set {member} up to stay available with no one at it."),
            command: elsecall(&["service", "unattended"]),
            run_on: member.to_string(),
            person_only: true,
        }],
    }
}

fn key_expiry(member: &MemberName, at: Timestamp, now: Timestamp) -> Item {
    let category = Category::TailscaleKeyExpiry;
    let date = at.to_string();
    let date = date.split('T').next().unwrap_or_default();
    let left = match at.since(now).as_secs() / DAY {
        0 => "within a day".to_owned(),
        1 => "in 1 day".to_owned(),
        days => format!("in {days} days"),
    };
    Item {
        id: Item::id(category, member.as_str(), None),
        member: member.to_string(),
        category,
        subject: None,
        code: "tailscale_key_expiring".into(),
        message: format!(
            "{member}'s Tailscale key expires {left}, on {date}: from then on no other member can reach it."
        ),
        hint: format!(
            "In Tailscale's admin console, {TAILSCALE_ADMIN}, a person opens {member}'s menu and chooses Disable key expiry."
        ),
        since: None,
        // Only Tailscale's console can do it; no elsecall command does.
        actions: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name() -> MemberName {
        "mac-mini".parse().unwrap()
    }

    fn midnight() -> Timestamp {
        Timestamp::parse_rfc3339("2026-12-27T00:00:00Z").unwrap()
    }

    #[test]
    fn one_item_names_every_setting_the_command_changes() {
        let settings = Unattended {
            sleeps_after_minutes: Some(1),
            restarts_after_power_loss: Some(false),
            service_starts: Some(ServiceStart::Manual),
            ..Default::default()
        };
        let items = items(&name(), &settings, midnight());
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, "unattended_setup:mac-mini");
        assert_eq!(
            items[0].message,
            "mac-mini sleeps when idle, stays off after a power cut and does not start Elsecall after a restart, so it can leave the fleet with no one there to bring it back."
        );
        assert_eq!(
            items[0].actions[0].command,
            ["elsecall", "service", "unattended"]
        );
        assert_eq!(items[0].actions[0].run_on, "mac-mini");
        assert!(items[0].actions[0].person_only);
    }

    #[test]
    fn settings_that_do_not_apply_or_no_command_changes_need_nothing() {
        // A laptop with FileVault, whose service starts at the desktop login.
        let laptop = Unattended {
            service_starts: Some(ServiceStart::Login),
            restart_needs_password: Some(true),
            ..Default::default()
        };
        assert!(items(&name(), &laptop, midnight()).is_empty());
        let ready = Unattended {
            sleeps_after_minutes: Some(0),
            restarts_after_power_loss: Some(true),
            service_starts: Some(ServiceStart::Boot),
            tailscale_key_expires_at: Some(midnight().after(Duration::from_secs(31 * DAY))),
            ..Default::default()
        };
        assert!(items(&name(), &ready, midnight()).is_empty());
    }

    #[test]
    fn a_key_needs_attention_in_its_last_thirty_days() {
        let at = |days| Unattended {
            tailscale_key_expires_at: Some(midnight().after(Duration::from_secs(days * DAY))),
            ..Default::default()
        };
        let soon = items(&name(), &at(30), midnight());
        assert_eq!(soon[0].id, "tailscale_key_expiry:mac-mini");
        assert_eq!(
            soon[0].message,
            "mac-mini's Tailscale key expires in 30 days, on 2027-01-26: from then on no other member can reach it."
        );
        assert!(soon[0].hint.contains("Disable key expiry"));
        assert!(soon[0].actions.is_empty());
        assert!(
            items(&name(), &at(1), midnight())[0]
                .message
                .contains("in 1 day,")
        );
        assert!(
            items(&name(), &at(0), midnight())[0]
                .message
                .contains("within a day")
        );
    }

    #[test]
    fn a_newer_members_report_reads_as_far_as_this_build_knows_it() {
        #[derive(Deserialize)]
        struct Status {
            #[serde(default, deserialize_with = "lenient")]
            unattended: Option<Unattended>,
        }
        let read = |json: &str| serde_json::from_str::<Status>(json).unwrap().unattended;
        let newer =
            read(r#"{"unattended":{"sleeps_after_minutes":0,"service_starts":"wake","extra":1}}"#)
                .unwrap();
        assert_eq!(newer.sleeps_after_minutes, Some(0));
        assert_eq!(newer.service_starts, None);
        assert_eq!(read(r#"{"unattended":"later"}"#), None);
        assert_eq!(read("{}"), None);
    }
}
