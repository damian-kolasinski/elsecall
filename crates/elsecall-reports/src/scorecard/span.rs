//! Which period a scorecard measures, and why that one.
use crate::scorecard::input::Input;
use elsecall_contract::scheduling_model::timestamp::Timestamp;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// An admission setting that builds with the settling gate record; its first
/// appearance on a member is when that member began running such a build.
pub const DEPLOYMENT_KEY: &str = "reopen_after";
pub const DEFAULT_PERIOD: Duration = Duration::from_secs(7 * 24 * 3600);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rule {
    /// The caller's `--since`.
    Since,
    /// Since every member that reports settings began running a build that
    /// records the settling admission settings.
    Deployment,
    /// No member runs such a build yet: the last seven days.
    LastSevenDays,
    /// A trace file read whole.
    TraceSpan,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Span {
    pub since: Timestamp,
    pub until: Timestamp,
    pub rule: Rule,
    /// Members running the new settings, with when they began.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deployed: Vec<Deployed>,
    /// Members whose recorded settings never had them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Deployed {
    pub member: String,
    pub since: Timestamp,
}

impl Span {
    pub fn new(since: Timestamp, until: Timestamp, rule: Rule) -> Self {
        Self {
            since,
            until,
            rule,
            deployed: Vec::new(),
            pending: Vec::new(),
        }
    }
    pub fn contains(&self, at: Timestamp) -> bool {
        self.since <= at && at < self.until
    }
    pub fn hours(&self) -> f64 {
        self.until.since(self.since).as_secs_f64() / 3600.0
    }
}

/// The span since the latest member began running the new settings, or `None`
/// while no member does.
pub fn deployment(input: &Input, until: Timestamp) -> Option<Span> {
    let mut deployed = Vec::new();
    let mut pending = Vec::new();
    for member in &input.members {
        let first = member
            .scheduler_settings
            .iter()
            .filter(|s| s.parameters["admission"].get(DEPLOYMENT_KEY).is_some())
            .map(|s| s.at)
            .min();
        match first {
            Some(since) => deployed.push(Deployed {
                member: member.member.clone(),
                since,
            }),
            None if !member.scheduler_settings.is_empty() => pending.push(member.member.clone()),
            None => {}
        }
    }
    let since = deployed.iter().map(|d| d.since).max()?.max(input.since);
    Some(Span {
        since,
        until: until.max(since),
        rule: Rule::Deployment,
        deployed,
        pending,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scorecard::input::{MemberInput, SettingsInput};
    use serde_json::json;

    fn member(name: &str, settings: &[(u64, bool)]) -> MemberInput {
        MemberInput {
            member: name.into(),
            load: Vec::new(),
            scheduler_settings: settings
                .iter()
                .map(|(at, new)| SettingsInput {
                    at: Timestamp::from_millis(*at),
                    parameters: if *new {
                        json!({"admission": {"reopen_after": "30s"}})
                    } else {
                        json!({"admission": {"saturated_utilization": 0.9}})
                    },
                })
                .collect(),
        }
    }

    fn input(members: Vec<MemberInput>) -> Input {
        Input {
            since: Timestamp::from_millis(0),
            until: Timestamp::from_millis(10_000),
            members,
            requests: Vec::new(),
        }
    }

    #[test]
    fn the_window_starts_when_the_last_member_began_running_the_new_settings() {
        let span = deployment(
            &input(vec![
                member("mac-mini", &[(100, false), (500, true), (900, true)]),
                member("macbook-pro", &[(200, false), (700, true)]),
                member("old", &[(300, false)]),
                member("silent", &[]),
            ]),
            Timestamp::from_millis(10_000),
        )
        .unwrap();
        assert_eq!(span.since, Timestamp::from_millis(700));
        assert_eq!(span.rule, Rule::Deployment);
        assert_eq!(span.deployed.len(), 2);
        assert_eq!(span.pending, vec!["old".to_string()]);
    }

    #[test]
    fn without_the_new_settings_there_is_no_deployment() {
        assert!(
            deployment(
                &input(vec![member("mac-mini", &[(100, false)])]),
                Timestamp::from_millis(10_000)
            )
            .is_none()
        );
    }
}
