//! The fleet as this member sees it: every member's reachability, role and state,
//! each fetched from that member over the authenticated channel.
use crate::fleet::{Fleet, PeerStatus};
use elsecall_contract::build_identity::{Build, BuildId};
use elsecall_contract::failure::Failure;
use elsecall_peers::peer_client;
use elsecall_peers::{
    member_key::PublicKey,
    membership_store::Membership,
    roster::{MemberName, Readiness},
};
pub use elsecall_scheduling::tool_history::{PinExclusions, RECORD_LIMIT as TOOL_HISTORY_LIMIT};
use hyper::Method;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::net::SocketAddr;

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Master,
    Member,
}

#[derive(Debug, Serialize)]
#[serde(tag = "reachability", rename_all = "snake_case")]
pub enum Reach {
    Reachable {
        /// Whether the member records exactly this member's roster.
        in_sync: bool,
        status: Box<PeerStatus>,
    },
    Unreachable {
        error: Failure,
    },
}

#[derive(Debug, Serialize)]
pub struct MemberView {
    pub name: MemberName,
    pub key: PublicKey,
    pub endpoints: Vec<SocketAddr>,
    pub role: Role,
    /// Whether placement may give the member work, as the roster records it.
    pub readiness: Readiness,
    pub this_member: bool,
    #[serde(flatten)]
    pub reach: Reach,
    /// The latest run placed between this member and that one, with its
    /// consistency warnings; absent when there was none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latest_placed_run: Option<PlacedRunSummary>,
    /// Decisions in this caller's recent history that excluded this member for missing pins.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pin_exclusions: Option<PinExclusions>,
    /// The member's configuration sync state against the master's; its details
    /// are `status.config_sync`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_sync: Option<crate::config_sync_model::status::SyncState>,
    /// The member's version and build, as it reports them; null when unreachable
    /// or when its build predates build IDs.
    pub build: Option<Build>,
    /// Whether the member runs another build than the master; null when unknown.
    pub version_skew: Option<bool>,
    /// Set while outside pressure holds the member's admission gate closed: why,
    /// since when, and the outside processes behind it. Null when it admits, when
    /// unreachable, and for members whose build predates the report.
    pub blocked: Option<elsecall_scheduling::outside_pressure::Blocked>,
    /// Outside processes that have spun or grown for hours, the
    /// longest-standing first. A warning, not a block: the member still admits
    /// work. Empty when there are none, when unreachable, and for members whose
    /// build predates them.
    pub outside_warnings: Vec<elsecall_scheduling::outside_pressure::Warning>,
    /// Where an unreachable member was when this one last reached it, and its SSH
    /// host keys, for `elsecall fleet unlock`. A reachable member has it only while
    /// it reports other host keys than those.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_reached: Option<crate::last_reached::LastReached>,
}

/// Members that run another build than the master, and the repair.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VersionSkew {
    pub master_build: Option<BuildId>,
    pub members: Vec<MemberName>,
    /// Work between members on different builds is refused with this code.
    pub refused_with: String,
    pub hint: String,
}

/// A recent placed run between two members, as this member recorded it.
#[derive(Debug, Clone, Serialize)]
pub struct PlacedRunSummary {
    pub run_id: String,
    pub started_at: Option<elsecall_contract::scheduling_model::timestamp::Timestamp>,
    pub warnings: Vec<String>,
}

/// A run this member placed that failed for lack of a tool nothing pins, and
/// the file to pin it in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnpinnedTool {
    pub standing: elsecall_scheduling::missing_tool::Standing,
    /// Relative to the run's workspace, or `~/…` for the global mise config.
    pub pin_in: String,
}

/// Tool evidence after checking whether a failed run's tool has since been pinned.
pub struct PlacementTools {
    pub unpinned: Vec<UnpinnedTool>,
    pub exclusions: BTreeMap<String, PinExclusions>,
}

/// Where the fleet view learns about placed runs.
pub trait PlacedRuns: Send + Sync {
    fn latest_with(&self, member: &str) -> Option<PlacedRunSummary>;
    fn tool_history(&self) -> PlacementTools;
}

#[derive(Debug, Serialize)]
pub struct FleetView {
    pub enrolled: bool,
    pub epoch: u64,
    pub master: Option<MemberName>,
    pub members: Vec<MemberView>,
    /// Present while reachable members run different builds.
    pub version_skew: Option<VersionSkew>,
    /// Why a machine that has not joined a fleet has no roster, so is not even the
    /// master of its own fleet of one: `tailnet_unavailable` until Tailscale is
    /// running and logged in, or `member_listener_unavailable` when it is but the
    /// member listener could not bind its port. Absent whenever there is a roster.
    pub roster_error: Option<Failure>,
    /// What needs an agent or a person, derived from the members above:
    /// `docs/fleet-attention.md`. Empty when nothing does.
    pub attention: Vec<elsecall_contract::attention::Item>,
}

/// Each member's build and the fleet's skew, and the members outside pressure
/// blocks, as `doctor` reports them.
#[derive(Debug, Serialize, Deserialize)]
pub struct FleetBuilds {
    pub members: Vec<MemberBuild>,
    pub version_skew: Option<VersionSkew>,
    /// Absent from services that predate the report; an entry this build
    /// cannot read is dropped.
    #[serde(
        default,
        deserialize_with = "elsecall_scheduling::outside_pressure::blocked::lenient_list"
    )]
    pub blocked: Vec<BlockedMember>,
    /// Early warnings per member; absent from services that predate them, and
    /// an entry this build cannot read is dropped.
    #[serde(
        default,
        deserialize_with = "elsecall_scheduling::outside_pressure::blocked::lenient_list"
    )]
    pub outside_warnings: Vec<MemberWarning>,
}

/// A member whose admission gate outside pressure holds closed.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BlockedMember {
    pub member: String,
    #[serde(flatten)]
    pub blocked: elsecall_scheduling::outside_pressure::Blocked,
}

/// An early warning about an outside process on a member.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MemberWarning {
    pub member: String,
    #[serde(flatten)]
    pub warning: elsecall_scheduling::outside_pressure::Warning,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct MemberBuild {
    pub name: MemberName,
    pub build: Option<Build>,
    pub version_skew: Option<bool>,
}

impl FleetView {
    pub fn builds(self) -> FleetBuilds {
        FleetBuilds {
            blocked: self
                .members
                .iter()
                .filter_map(|member| {
                    Some(BlockedMember {
                        member: member.name.to_string(),
                        blocked: member.blocked.clone()?,
                    })
                })
                .collect(),
            outside_warnings: self
                .members
                .iter()
                .flat_map(|member| {
                    member.outside_warnings.iter().map(|warning| MemberWarning {
                        member: member.name.to_string(),
                        warning: warning.clone(),
                    })
                })
                .collect(),
            members: self
                .members
                .into_iter()
                .map(|member| MemberBuild {
                    name: member.name,
                    build: member.build,
                    version_skew: member.version_skew,
                })
                .collect(),
            version_skew: self.version_skew,
        }
    }
}

/// Compares each reachable member's build with the master's.
fn flag_skew(view: &mut FleetView) {
    let builds: Vec<Option<Build>> = view
        .members
        .iter()
        .map(|member| match &member.reach {
            Reach::Reachable { status, .. } => Some(status.build.clone().map(|build| Build {
                version: status.version.clone(),
                build,
                commit: status.commit.clone(),
            })),
            Reach::Unreachable { .. } => None,
        })
        .map(Option::flatten)
        .collect();
    let master = view
        .members
        .iter()
        .zip(&builds)
        .find(|(m, _)| matches!(m.role, Role::Master))
        .and_then(|(m, b)| match m.reach {
            Reach::Reachable { .. } => Some(b.as_ref().map(|b| b.build.clone())),
            Reach::Unreachable { .. } => None,
        });
    let mut skewed = Vec::new();
    for (member, build) in view.members.iter_mut().zip(builds) {
        member.version_skew = match (&member.reach, &master) {
            (Reach::Reachable { .. }, Some(master)) => {
                let differs = build.as_ref().map(|b| &b.build) != master.as_ref();
                if differs {
                    skewed.push(member.name.clone());
                }
                Some(differs)
            }
            _ => None,
        };
        member.build = build;
    }
    if !skewed.is_empty() {
        let master_name = view.master.clone();
        view.version_skew = Some(VersionSkew {
            master_build: master.flatten(),
            members: skewed,
            refused_with: "version_skew".into(),
            hint: match master_name {
                Some(name) => format!(
                    "Run elsecall fleet upgrade on {name} so every member runs its build. Until then placement, configuration sync, workspace checks, reports and tool inventories between different builds are refused."
                ),
                None => "Run elsecall fleet upgrade on the master.".into(),
            },
        });
    }
}

pub async fn view(fleet: &Fleet, placed: &dyn PlacedRuns) -> FleetView {
    let mut view = members(fleet).await;
    for member in &mut view.members {
        if !member.this_member {
            member.latest_placed_run = placed.latest_with(member.name.as_str());
        }
    }
    let master_sync = view
        .members
        .iter()
        .find(|m| matches!(m.role, Role::Master))
        .and_then(|m| match &m.reach {
            Reach::Reachable { status, .. } => status.config_sync.clone(),
            Reach::Unreachable { .. } => None,
        });
    for member in &mut view.members {
        if let Reach::Reachable { status, .. } = &mut member.reach {
            if let Some(summary) = &mut status.config_sync {
                summary.service_against(master_sync.as_ref());
            }
            member.config_sync = status
                .config_sync
                .as_ref()
                .map(|summary| summary.state_against(master_sync.as_ref()));
            member.blocked = status.blocked.clone();
            member.outside_warnings = status.outside_warnings.clone();
        }
    }
    flag_skew(&mut view);
    view.attention = crate::fleet_attention::items(
        &view.members,
        view.master.as_ref(),
        elsecall_contract::scheduling_model::timestamp::Timestamp::now(),
    );
    if let Some(own) = view.members.iter().find(|m| m.this_member) {
        let own = own.name.clone();
        let mut tools = placed.tool_history();
        for member in &mut view.members {
            member.pin_exclusions = tools.exclusions.remove(member.name.as_str());
        }
        let names: Vec<&MemberName> = view.members.iter().map(|m| &m.name).collect();
        let unpinned: Vec<_> = tools
            .unpinned
            .into_iter()
            .filter(|tool| {
                names
                    .iter()
                    .any(|name| name.as_str() == tool.standing.member)
            })
            .collect();
        view.attention
            .extend(crate::fleet_attention::missing_tool_pins(&unpinned, &own));
    }
    view
}

/// Asks every member for its state, only so this one remembers how to reach them.
pub(crate) async fn look(fleet: &Fleet) {
    if matches!(fleet.membership(), Membership::Enrolled(_)) {
        members(fleet).await;
    }
}

async fn members(fleet: &Fleet) -> FleetView {
    let enrolled = matches!(fleet.membership(), Membership::Enrolled(_));
    let roster = match fleet.roster() {
        Ok(roster) => roster,
        // Without a tailnet presence a solo member cannot even reach itself.
        Err(error) => return without_roster(enrolled, fleet.presence(), fleet.public_key(), error),
    };
    let asked = elsecall_contract::scheduling_model::timestamp::Timestamp::now();
    let statuses = peer_client::call_each::<PeerStatus>(
        fleet.key(),
        roster.members(),
        Method::GET,
        "/peer/v1/status",
        None::<&()>,
    )
    .await;
    let last_reached = fleet.last_reached();
    if let Some(store) = last_reached {
        let answered = roster
            .members()
            .iter()
            .zip(&statuses)
            .filter(|(member, _)| member.key != fleet.public_key())
            .filter_map(|(member, status)| Some((&member.name, status.as_ref().ok()?)));
        store.record(answered, asked);
    }
    let members = roster
        .members()
        .iter()
        .zip(statuses)
        .map(|(member, status)| MemberView {
            name: member.name.clone(),
            key: member.key,
            endpoints: member.endpoints.clone(),
            role: if member.name == roster.master().name {
                Role::Master
            } else {
                Role::Member
            },
            readiness: roster.readiness(&member.name),
            this_member: member.key == fleet.public_key(),
            last_reached: last_reached
                .filter(|_| member.key != fleet.public_key())
                .and_then(|store| store.of(&member.name))
                .filter(|known| status.is_err() || known.reports_other_host_keys),
            reach: match status {
                Ok(status) => Reach::Reachable {
                    in_sync: status.roster == roster,
                    status: Box::new(status),
                },
                Err(error) => Reach::Unreachable { error },
            },
            latest_placed_run: None,
            pin_exclusions: None,
            config_sync: None,
            build: None,
            version_skew: None,
            blocked: None,
            outside_warnings: Vec::new(),
        })
        .collect();
    FleetView {
        enrolled,
        epoch: roster.epoch(),
        master: Some(roster.master().name.clone()),
        members,
        version_skew: None,
        roster_error: None,
        attention: Vec::new(),
    }
}

/// The fleet as a member without a roster sees it: only itself, if it knows its
/// name, unreachable, and why it has no roster.
fn without_roster(
    enrolled: bool,
    presence: Option<(MemberName, Vec<SocketAddr>)>,
    key: elsecall_peers::member_key::PublicKey,
    error: Failure,
) -> FleetView {
    FleetView {
        enrolled,
        epoch: 0,
        master: None,
        version_skew: None,
        members: presence
            .into_iter()
            .map(|(name, endpoints)| MemberView {
                name,
                key,
                endpoints,
                role: Role::Master,
                readiness: Readiness::Ready,
                this_member: true,
                reach: Reach::Unreachable {
                    error: error.clone(),
                },
                latest_placed_run: None,
                pin_exclusions: None,
                config_sync: None,
                build: None,
                version_skew: None,
                blocked: None,
                outside_warnings: Vec::new(),
                last_reached: None,
            })
            .collect(),
        roster_error: Some(error),
        attention: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use crate::fleet_view::*;
    use elsecall_contract::scheduling_model::timestamp::Timestamp;
    use elsecall_scheduling::outside_pressure::{
        sampling::Owner,
        warning::{Concern, Warning},
    };
    use serde_json::json;

    fn fseventsd() -> Warning {
        Warning {
            concern: Concern::Spinning { cpu_cores: 1.0 },
            process: "fseventsd".into(),
            pid: 412,
            started: Timestamp::parse_rfc3339("2026-09-09T08:00:00Z").unwrap(),
            owner: Owner::Root,
            since: Timestamp::parse_rfc3339("2026-11-08T21:00:00Z").unwrap(),
            observed_at: Timestamp::parse_rfc3339("2026-11-09T03:05:00Z").unwrap(),
        }
    }

    fn member(name: &str, warnings: Vec<Warning>) -> MemberView {
        MemberView {
            name: name.parse().unwrap(),
            key: elsecall_peers::member_key::MemberKey::generate()
                .unwrap()
                .public(),
            endpoints: Vec::new(),
            role: Role::Member,
            readiness: Readiness::Ready,
            this_member: false,
            reach: Reach::Unreachable {
                error: Failure::new("member_unavailable", "gone", "check"),
            },
            latest_placed_run: None,
            pin_exclusions: None,
            config_sync: None,
            build: None,
            version_skew: None,
            blocked: None,
            outside_warnings: warnings,
            last_reached: None,
        }
    }

    #[test]
    fn a_member_without_a_roster_says_why_and_lists_no_one() {
        let key = elsecall_peers::member_key::MemberKey::generate()
            .unwrap()
            .public();
        let error = elsecall_peers::tailnet::unavailable("Tailscale is not installed");
        let rendered = serde_json::to_value(without_roster(false, None, key, error)).unwrap();
        assert_eq!(rendered["members"], json!([]));
        assert_eq!(rendered["master"], json!(null));
        assert_eq!(rendered["roster_error"]["code"], "tailnet_unavailable");
        assert!(
            rendered["roster_error"]["hint"]
                .as_str()
                .unwrap()
                .contains("Tailscale is running")
        );
    }

    #[test]
    fn members_and_doctor_show_outside_warnings_per_member() {
        let view = FleetView {
            enrolled: true,
            epoch: 3,
            master: Some("mac-mini".parse().unwrap()),
            members: vec![
                member("mac-mini", vec![]),
                member("macbook-pro", vec![fseventsd()]),
            ],
            version_skew: None,
            roster_error: None,
            attention: Vec::new(),
        };
        let rendered = serde_json::to_value(&view).unwrap();
        assert_eq!(rendered["members"][0]["outside_warnings"], json!([]));
        assert_eq!(
            rendered["members"][1]["outside_warnings"],
            json!([{
                "concern": "spinning", "cpu_cores": 1.0, "process": "fseventsd", "pid": 412,
                "started": "2026-09-09T08:00:00.000Z", "owner": "root",
                "since": "2026-11-08T21:00:00.000Z", "observed_at": "2026-11-09T03:05:00.000Z"
            }])
        );
        let builds = serde_json::to_value(view.builds()).unwrap();
        assert_eq!(
            builds["outside_warnings"],
            json!([{
                "member": "macbook-pro",
                "concern": "spinning", "cpu_cores": 1.0, "process": "fseventsd", "pid": 412,
                "started": "2026-09-09T08:00:00.000Z", "owner": "root",
                "since": "2026-11-08T21:00:00.000Z", "observed_at": "2026-11-09T03:05:00.000Z"
            }])
        );
    }

    #[test]
    fn doctor_reads_services_that_predate_or_postdate_warnings() {
        let earlier: FleetBuilds =
            serde_json::from_value(json!({"members": [], "version_skew": null})).unwrap();
        assert!(earlier.outside_warnings.is_empty());
        let mut known = serde_json::to_value(MemberWarning {
            member: "macbook-pro".into(),
            warning: fseventsd(),
        })
        .unwrap();
        let mut later = known.clone();
        later["concern"] = json!("disk_thrashing");
        let mixed: FleetBuilds = serde_json::from_value(json!({
            "members": [], "version_skew": null, "outside_warnings": [known.take(), later]
        }))
        .unwrap();
        assert_eq!(
            mixed.outside_warnings.len(),
            1,
            "a later concern is dropped"
        );
        assert_eq!(mixed.outside_warnings[0].warning, fseventsd());
    }
}
