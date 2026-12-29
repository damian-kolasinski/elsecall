//! Work requests: what a caller asks for, and the rules that make one valid.
use crate::failure::{Failure, Result};
use crate::scheduling_model::{capacity::Cores, settings::Settings, timestamp::Timestamp};
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A command Elsecall runs to completion.
    Run,
    /// Capacity held by a process for a section of its own work.
    Lease,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Placement {
    Pinned,
    Placeable,
    /// A placeable request that must run on the named member.
    Member(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AtDeadline {
    Start,
    Skip,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Urgency {
    /// A caller is waiting. Without a hold limit, the default applies.
    Interactive { hold_limit_ms: Option<u64> },
    Deferrable {
        deadline: Timestamp,
        at_deadline: AtDeadline,
    },
}

/// An installed iOS simulator runtime required by this run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IosRuntime {
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
}

impl IosRuntime {
    pub fn validate(&self) -> Result<()> {
        if self.version.len() > 32
            || !self.version.contains('.')
            || !self
                .version
                .split('.')
                .all(|part| !part.is_empty() && part.bytes().all(|c| c.is_ascii_digit()))
        {
            return Err(invalid(
                "An iOS simulator runtime requires a numeric version such as 18.6.",
            ));
        }
        if self.build.as_ref().is_some_and(|b| {
            b.is_empty() || b.len() > 32 || !b.bytes().all(|c| c.is_ascii_alphanumeric())
        }) {
            return Err(invalid(
                "An iOS runtime build must be 1 to 32 ASCII letters or digits.",
            ));
        }
        Ok(())
    }
}

impl std::fmt::Display for IosRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "iOS {}", self.version)?;
        if let Some(build) = &self.build {
            write!(f, " ({build})")?;
        }
        Ok(())
    }
}

/// A request as it crosses the local API.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdmissionRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ios_runtime: Option<IosRuntime>,
    pub kind: Kind,
    /// The process a lease belongs to: the requesting process or one of its
    /// ancestors. Runs belong to the requesting process and leave it empty.
    #[serde(default)]
    pub holder_pid: Option<u32>,
    #[serde(default)]
    pub size: Option<Cores>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workload: Option<crate::scheduling_model::workload_metadata::Workload>,
    pub placement: Placement,
    pub urgency: Urgency,
    /// The working tree the request was made in. The member a placeable one is
    /// placed on copies it; for others it only identifies the tree in the records.
    /// `None` outside a working tree.
    #[serde(default)]
    pub workspace: Option<WorkspaceRef>,
    /// Where the properties came from, for the record.
    #[serde(default)]
    pub settings: Option<Settings>,
}

/// A request that passed validation, with defaults applied.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkRequest {
    pub ios_runtime: Option<IosRuntime>,
    pub kind: Kind,
    pub holder_pid: Option<u32>,
    pub size: Cores,
    /// Whether the caller declared the size; otherwise it may be learned.
    pub size_declared: bool,
    pub label: Option<String>,
    pub workload: Option<crate::scheduling_model::workload_metadata::Workload>,
    pub placement: Placement,
    pub urgency: Urgency,
    pub workspace: Option<WorkspaceRef>,
    pub settings: Option<Settings>,
}

pub const DEFAULT_SIZE: Cores = Cores::ONE;
pub const MAXIMUM_HOLD_LIMIT: Duration = Duration::from_secs(24 * 60 * 60);
pub const MAXIMUM_DEADLINE: Duration = Duration::from_secs(7 * 24 * 60 * 60);
pub const MAXIMUM_MEMBER: usize = 64;

pub fn invalid(message: impl Into<String>) -> Failure {
    Failure::new(
        "invalid_request",
        message,
        "Run elsecall run --help or elsecall lease acquire --help for valid options.",
    )
}

impl AdmissionRequest {
    pub fn validate(self, now: Timestamp) -> Result<WorkRequest> {
        let size = self.size.unwrap_or(DEFAULT_SIZE);
        if size == Cores::ZERO {
            return Err(invalid("The size must be greater than zero."));
        }
        if let Some(label) = &self.label
            && (label.is_empty()
                || label.chars().count() > crate::labels::rules::label_limit(label)
                || label.chars().any(char::is_control))
        {
            return Err(invalid(format!(
                "A label must be 1 to {} characters without control characters.",
                crate::labels::rules::MAXIMUM_LABEL
            )));
        }
        match (self.kind, &self.placement, self.holder_pid) {
            (Kind::Lease, Placement::Pinned, Some(_)) | (Kind::Run, _, None) => (),
            (Kind::Lease, Placement::Pinned, None) => {
                return Err(invalid("A lease needs the process that holds it."));
            }
            (Kind::Lease, _, _) => return Err(invalid("A lease is always pinned.")),
            (Kind::Run, _, Some(_)) => {
                return Err(invalid("A run belongs to the process that requests it."));
            }
        }
        if let Placement::Member(member) = &self.placement
            && (member.is_empty()
                || member.len() > MAXIMUM_MEMBER
                || !member
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')))
        {
            return Err(invalid(
                "A member name has 1 to 64 letters, digits, dots, underscores or dashes.",
            ));
        }
        match self.urgency {
            Urgency::Interactive {
                hold_limit_ms: Some(limit),
            } if Duration::from_millis(limit) > MAXIMUM_HOLD_LIMIT => {
                return Err(invalid("The hold limit may be at most 24 hours."));
            }
            Urgency::Deferrable { deadline, .. } if deadline.since(now) > MAXIMUM_DEADLINE => {
                return Err(invalid("The deadline may be at most 7 days ahead."));
            }
            _ => (),
        }
        if self.workload.is_some() && self.kind != Kind::Run {
            return Err(invalid(
                "Workload metadata belongs to commands, not leases.",
            ));
        }
        if let Some(workspace) = &self.workspace {
            workspace.validate()?;
        }
        if let Some(settings) = &self.settings {
            settings.validate(&self.urgency)?;
        }
        if let Some(runtime) = &self.ios_runtime {
            runtime.validate()?;
            if self.placement != Placement::Placeable || self.kind != Kind::Run {
                return Err(invalid("An iOS runtime requirement needs a placeable run."));
            }
        }
        Ok(WorkRequest {
            ios_runtime: self.ios_runtime,
            kind: self.kind,
            holder_pid: self.holder_pid,
            size,
            size_declared: self.size.is_some(),
            label: self.label,
            workload: self.workload,
            placement: self.placement,
            urgency: self.urgency,
            workspace: self.workspace,
            settings: self.settings,
        })
    }
}

/// The caller's working tree, which the member copies.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceRef {
    /// The working tree's absolute root on the calling member.
    pub root: String,
    /// The repository's common git directory, which its worktrees share.
    pub common_dir: String,
}
impl WorkspaceRef {
    pub fn validate(&self) -> Result<()> {
        let absolute = |p: &str| {
            p.len() > 1
                && p.len() <= 1024
                && p.starts_with('/')
                && p[1..]
                    .split('/')
                    .all(|c| !c.is_empty() && c != "." && c != "..")
        };
        if absolute(&self.root) && absolute(&self.common_dir) {
            Ok(())
        } else {
            Err(invalid(
                "The workspace must be an absolute, normalized path of at most 1024 bytes.",
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::scheduling_model::request::*;

    fn request() -> AdmissionRequest {
        AdmissionRequest {
            ios_runtime: None,
            workload: None,
            kind: Kind::Run,
            holder_pid: None,
            size: None,
            label: Some("test FeatureModule".into()),
            placement: Placement::Pinned,
            urgency: Urgency::Interactive {
                hold_limit_ms: None,
            },
            workspace: None,
            settings: None,
        }
    }
    fn rejects(change: impl FnOnce(&mut AdmissionRequest)) -> String {
        let mut request = request();
        change(&mut request);
        let failure = request.validate(Timestamp::from_millis(0)).unwrap_err();
        assert_eq!(failure.code, "invalid_request");
        failure.message
    }

    #[test]
    fn applies_defaults() {
        let valid = request().validate(Timestamp::from_millis(0)).unwrap();
        assert_eq!(valid.size, Cores::ONE);
    }

    #[test]
    fn validates_runtime_requirements_at_the_api_boundary() {
        let runtime = IosRuntime {
            version: "26.2".into(),
            build: Some("23C54".into()),
        };
        let mut r = request();
        r.ios_runtime = Some(runtime.clone());
        assert!(r.clone().validate(Timestamp::from_millis(0)).is_err());
        r.placement = Placement::Placeable;
        assert!(r.validate(Timestamp::from_millis(0)).is_ok());
        for version in ["", "latest", ".1", "18.", "18..6", "18.6\n"] {
            assert!(
                IosRuntime {
                    version: version.into(),
                    ..runtime.clone()
                }
                .validate()
                .is_err()
            );
        }
        for build in ["", "bad/build", "two words"] {
            assert!(
                IosRuntime {
                    build: Some(build.into()),
                    ..runtime.clone()
                }
                .validate()
                .is_err()
            );
        }
    }

    #[test]
    fn rejects_contradictory_or_out_of_range_properties() {
        rejects(|r| r.size = Some(Cores::ZERO));
        rejects(|r| r.label = Some(String::new()));
        rejects(|r| r.label = Some("a\nb".into()));
        rejects(|r| r.label = Some("x".repeat(201)));
        rejects(|r| r.holder_pid = Some(1));
        rejects(|r| r.kind = Kind::Lease);
        rejects(|r| {
            r.kind = Kind::Lease;
            r.holder_pid = Some(1);
            r.placement = Placement::Placeable;
        });
        rejects(|r| r.placement = Placement::Member("../x".into()));
        rejects(|r| {
            r.urgency = Urgency::Interactive {
                hold_limit_ms: Some(MAXIMUM_HOLD_LIMIT.as_millis() as u64 + 1),
            }
        });
        rejects(|r| {
            r.urgency = Urgency::Deferrable {
                deadline: Timestamp::from_millis(0).after(MAXIMUM_DEADLINE * 2),
                at_deadline: AtDeadline::Start,
            }
        });
    }
}
