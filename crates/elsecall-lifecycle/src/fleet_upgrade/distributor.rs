//! Where this master distributes a build to the rest of the fleet from, so that
//! `elsecall fleet upgrade` and the fleet half of a release update never distribute
//! at the same time.
use super::master::{self, MemberUpgrade, Outcome, UpgradeReport, UpgradeRequest};
use crate::release_update::{FleetDistribution, FleetOutcome, MemberOutcome};
use elsecall_contract::failure::{Failure, Result};
use elsecall_fleet::fleet::Fleet;
use std::{future::Future, path::PathBuf, pin::Pin, sync::Arc};

pub struct Distributor {
    fleet: Arc<Fleet>,
    /// The master's installed executable, distributed unless another is named.
    installed: PathBuf,
    running: tokio::sync::Mutex<()>,
}

impl Distributor {
    pub fn new(fleet: Arc<Fleet>, installed: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            fleet,
            installed,
            running: tokio::sync::Mutex::new(()),
        })
    }

    pub async fn distribute(&self, request: UpgradeRequest) -> Result<UpgradeReport> {
        let Ok(_running) = self.running.try_lock() else {
            return Err(Failure::new(
                "upgrade_in_progress",
                "This master is already distributing its build to the fleet.",
                "Wait for it to finish; elsecall fleet then shows each member's build, and elsecall fleet upgrade reaches any left behind.",
            ));
        };
        master::upgrade(&self.fleet, self.installed.clone(), request).await
    }
}

impl FleetDistribution for Distributor {
    fn leads_others(&self) -> bool {
        self.fleet.roster().is_ok_and(|roster| {
            roster.master().key == self.fleet.public_key() && roster.members().len() > 1
        })
    }

    fn distribute(
        &self,
        wait_seconds: u64,
    ) -> Pin<Box<dyn Future<Output = Result<FleetOutcome>> + Send + '_>> {
        Box::pin(async move {
            let report = Distributor::distribute(
                self,
                UpgradeRequest {
                    member: None,
                    wait_seconds,
                    executable: None,
                },
            )
            .await?;
            Ok(FleetOutcome {
                complete: report.complete,
                members: report.members.iter().map(member_outcome).collect(),
            })
        })
    }
}

/// A member's outcome as the release update records it: the name, reason and next
/// step `elsecall fleet upgrade` reports, so `elsecall update status` says why a
/// member stayed behind.
fn member_outcome(member: &MemberUpgrade) -> MemberOutcome {
    let (error, hint) = match &member.outcome {
        Outcome::Upgraded { .. } | Outcome::AlreadyCurrent { .. } => (None, None),
        Outcome::Deferred { hint, .. } => (None, Some(hint.clone())),
        Outcome::RolledBack { error, .. }
        | Outcome::RollbackFailed { error, .. }
        | Outcome::Refused { error }
        | Outcome::Interrupted { error }
        | Outcome::Unreachable { error }
        | Outcome::Unknown { error, .. } => (Some(error.clone()), None),
    };
    let moved = member
        .moved_to_background
        .as_ref()
        .and_then(|moved| moved.next_step.clone());
    MemberOutcome {
        name: member.name.to_string(),
        outcome: outcome_name(&member.outcome),
        error,
        next_step: moved.or(hint),
    }
}

/// The outcome's name as `elsecall fleet upgrade` reports it, such as `deferred`.
fn outcome_name(outcome: &Outcome) -> String {
    serde_json::to_value(outcome)
        .ok()
        .and_then(|value| value.get("outcome")?.as_str().map(str::to_owned))
        .unwrap_or_else(|| "unknown".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outcomes_are_named_as_the_fleet_upgrade_report_names_them() {
        let unreachable = Outcome::Unreachable {
            error: Failure::new("member_unavailable", "gone", "check"),
        };
        assert_eq!(outcome_name(&unreachable), "unreachable");
    }

    #[test]
    fn a_member_left_behind_keeps_its_reason_and_next_step() {
        let member = |outcome| MemberUpgrade {
            name: "macbook-pro".parse().unwrap(),
            upgrade_id: None,
            outcome,
            moved_to_background: None,
        };
        let interrupted = member_outcome(&member(Outcome::Interrupted {
            error: Failure::new("desktop_unavailable", "signed out", "move it"),
        }));
        assert_eq!(interrupted.outcome, "interrupted");
        let error = interrupted.error.unwrap();
        assert_eq!(
            (error.code.as_str(), error.hint.as_str()),
            ("desktop_unavailable", "move it")
        );

        let deferred = member_outcome(&member(Outcome::Deferred {
            from: build(),
            in_flight: Vec::new(),
            hint: "Run it again later.".into(),
        }));
        assert!(deferred.error.is_none());
        assert_eq!(deferred.next_step.as_deref(), Some("Run it again later."));

        let mut moved = member(Outcome::Upgraded {
            from: build(),
            running: build(),
        });
        moved.moved_to_background = Some(super::super::session_guidance::moved(
            &moved.name,
            super::super::journal::MovedToBackground {
                starts_at_boot: false,
            },
        ));
        let moved = member_outcome(&moved);
        assert!(moved.error.is_none());
        assert!(moved.next_step.unwrap().contains("start-at-boot"));
    }

    #[test]
    fn records_from_older_builds_have_no_reason() {
        let old: MemberOutcome =
            serde_json::from_str(r#"{"name":"macbook-pro","outcome":"interrupted"}"#).unwrap();
        assert!(old.error.is_none() && old.next_step.is_none());
        let upgraded = MemberOutcome {
            name: "mac-mini".into(),
            outcome: "upgraded".into(),
            error: None,
            next_step: None,
        };
        assert_eq!(
            serde_json::to_value(upgraded).unwrap(),
            serde_json::json!({"name":"mac-mini","outcome":"upgraded"})
        );
    }

    fn build() -> elsecall_contract::build_identity::Build {
        elsecall_contract::build_identity::Build {
            version: "0.7.0".into(),
            build: "0123456789abcdef".parse().unwrap(),
            commit: None,
        }
    }
}
