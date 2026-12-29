//! What the loop writes to the service log: members, counts and failure codes,
//! never a path, a version, or a failure's own text.
use crate::provisioning_loop::tracking::Planned;
use elsecall_contract::failure::Failure;
use elsecall_peers::roster::MemberName;
use serde_json::json;

/// What the loop was doing for a member when it failed.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Stage {
    /// Reading its drift signal: it is not planned until that can be read.
    Signal,
    /// Planning, which for one member includes reading its tools.
    Plan,
    /// Asking for its latest apply.
    LatestApply,
    /// Sending it its steps.
    Apply,
    /// Marking it ready on every member.
    Ready,
}

impl Stage {
    fn name(self) -> &'static str {
        match self {
            Self::Signal => "signal",
            Self::Plan => "plan",
            Self::LatestApply => "latest_apply",
            Self::Apply => "apply",
            Self::Ready => "ready",
        }
    }
}

pub(crate) fn own_signal_unreadable() {
    elsecall_host::service_log!(
        "{}",
        json!({"event": "provisioning_unavailable", "detail": "own drift signal unreadable"})
    );
}

pub(crate) fn planned(members: &[MemberName]) {
    elsecall_host::service_log!(
        "{}",
        json!({"event": "provisioning_planned",
               "members": members.iter().map(MemberName::as_str).collect::<Vec<_>>()})
    );
}

pub(crate) fn applied(member: &MemberName, steps: usize, held: usize) {
    elsecall_host::service_log!(
        "{}",
        json!({"event": "provisioning_applied", "member": member.as_str(),
               "steps": steps, "held": held})
    );
}

/// An apply already runs there, so the plan waits for its end.
pub(crate) fn waiting_for_apply(member: &MemberName) {
    elsecall_host::service_log!(
        "{}",
        json!({"event": "provisioning_waiting", "member": member.as_str(),
               "code": "apply_in_progress"})
    );
}

/// The plan was made, but the member is not in step with the pins yet, as far
/// as anyone can tell: what is left, and what could not be read, by code.
pub(crate) fn incomplete(member: &MemberName, planned: &Planned) {
    elsecall_host::service_log!(
        "{}",
        json!({"event": "provisioning_incomplete", "member": member.as_str(),
               "steps": planned.steps, "held": planned.held.len(),
               "unresolved": planned.unresolved, "unread": planned.missed.codes()})
    );
}

pub(crate) fn ready(member: &MemberName) {
    elsecall_host::service_log!(
        "{}",
        json!({"event": "provisioning_ready", "member": member.as_str()})
    );
}

pub(crate) fn failed(member: &MemberName, stage: Stage, failure: &Failure) {
    elsecall_host::service_log!(
        "{}",
        json!({"event": "provisioning_failed", "member": member.as_str(),
               "stage": stage.name(), "code": failure.code})
    );
}
