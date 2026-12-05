//! The subset of the authenticated fleet view needed to order and verify reboots.
use super::target::Target;
use elsecall_contract::failure::{Failure, Result};
use elsecall_host::{client, paths::Paths};
use elsecall_peers::{
    member_key::PublicKey,
    roster::{MemberName, Readiness},
};
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Deserialize)]
pub(super) struct Snapshot {
    enrolled: bool,
    pub epoch: u64,
    pub master: Option<MemberName>,
    pub members: Vec<Member>,
}
#[derive(Deserialize, Serialize)]
pub(super) struct Member {
    pub name: MemberName,
    pub key: PublicKey,
    pub this_member: bool,
    pub reachability: Reachability,
    pub readiness: Readiness,
    pub in_sync: Option<bool>,
    pub version_skew: Option<bool>,
    pub status: Option<Status>,
}
#[derive(Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Reachability {
    Reachable,
    Unreachable,
}
#[derive(Deserialize, Serialize)]
pub(super) struct Status {
    pub machine: Option<Machine>,
    pub active_grants: Option<Grants>,
}
#[derive(Deserialize, Serialize)]
pub(super) struct Machine {
    os: String,
    pub os_version: Option<String>,
    pub os_build: Option<String>,
}
#[derive(Deserialize, Serialize)]
pub(super) struct Grants {
    pub total: usize,
}

impl Member {
    pub(super) fn healthy(&self) -> bool {
        self.reachability == Reachability::Reachable
            && self.readiness == Readiness::Ready
            && self.in_sync == Some(true)
            && self.version_skew == Some(false)
            && self
                .status
                .as_ref()
                .and_then(|s| s.machine.as_ref())
                .is_some_and(|m| m.os == "macos" && m.os_version.is_some() && m.os_build.is_some())
    }
    pub(super) fn verified(&self, target: &Target) -> bool {
        self.healthy()
            && self
                .status
                .as_ref()
                .and_then(|s| s.machine.as_ref())
                .is_some_and(|m| {
                    m.os_version.as_ref() == Some(&target.version)
                        && m.os_build.as_ref() == Some(&target.build)
                })
    }
    pub(super) fn idle(&self) -> bool {
        self.status
            .as_ref()
            .and_then(|s| s.active_grants.as_ref())
            .is_some_and(|g| g.total == 0)
    }
}

pub(super) async fn snapshot(paths: &Paths) -> Result<Snapshot> {
    let mut fleet: Snapshot =
        client::get_large_within(&paths.socket(), "/v1/fleet", Duration::from_secs(30)).await?;
    if !fleet.enrolled
        || !fleet
            .members
            .iter()
            .any(|m| m.this_member && Some(&m.name) == fleet.master.as_ref())
    {
        return Err(Failure::new(
            "not_fleet_master",
            "A macOS rollout requires the enrolled fleet master.",
            "Run the command on the master.",
        ));
    }
    fleet
        .members
        .sort_by(|a, b| (a.this_member, &a.name).cmp(&(b.this_member, &b.name)));
    Ok(fleet)
}
