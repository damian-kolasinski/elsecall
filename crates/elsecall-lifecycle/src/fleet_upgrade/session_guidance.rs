//! What the master tells the operator about a member's service session after an
//! upgrade. The member's own guidance speaks to someone at that member; the
//! operator runs `fleet upgrade` on the master, so this says what to run where.
use crate::fleet_upgrade::journal::MovedToBackground;
use elsecall_contract::failure::Failure;
use elsecall_peers::roster::MemberName;
use serde::Serialize;

/// A member whose service the upgrade moved out of a desktop session no one was
/// signed in to, into the background session.
#[derive(Debug, Serialize)]
pub struct BackgroundMove {
    pub starts_at_boot: bool,
    /// What the member still needs, from the master; absent when nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_step: Option<String>,
}

pub fn moved(member: &MemberName, moved: MovedToBackground) -> BackgroundMove {
    BackgroundMove {
        starts_at_boot: moved.starts_at_boot,
        next_step: (!moved.starts_at_boot).then(|| {
            format!(
                "{member} now runs in the background session, which needs no sign-in, but its boot starter is missing or out of date: after a restart the service may stay down, even after a desktop login, until someone restarts it. Run Add Mac for {member} again from this Mac, or ~/.local/bin/elsecall service start-at-boot in an ssh -t session on {member}; either asks for an administrator's password there."
            )
        }),
    }
}

/// `error` as the master reports it for `member`. A member on a build from before
/// upgrades moved sessions refuses with `desktop_unavailable` and a hint for
/// someone at that member; this gives the operator the steps from the master.
pub fn from_master(member: &MemberName, error: Failure) -> Failure {
    if error.code != "desktop_unavailable" {
        return error;
    }
    Failure::new(
        "desktop_unavailable",
        format!(
            "{member}'s service runs in the desktop session, and no one is signed in to it there, so its build could not restart it; nothing changed."
        ),
        format!(
            "Move it to the background session, which needs no sign-in: in an ssh -t session on {member}, run ~/.local/bin/elsecall install --session background, then ~/.local/bin/elsecall service start-at-boot, which asks for an administrator's password. Then run elsecall fleet upgrade --member {member} again."
        ),
    )
    .with_details(serde_json::json!({ "member_error": error }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member() -> MemberName {
        "macbook-pro".parse().unwrap()
    }

    #[test]
    fn a_desktop_refusal_says_what_to_run_on_the_member() {
        let refusal = Failure::new(
            "desktop_unavailable",
            "The service runs in the desktop session, but this account has no desktop login now.",
            "Run install from the desktop session, or pass --session background to run without one.",
        );
        let error = from_master(&member(), refusal);
        assert_eq!(error.code, "desktop_unavailable");
        assert!(error.message.starts_with("macbook-pro's service"));
        assert!(error.hint.contains("ssh -t session on macbook-pro"));
        assert!(error.hint.contains("install --session background"));
        assert!(error.hint.contains("fleet upgrade --member macbook-pro"));
        let details = serde_json::to_value(&error).unwrap()["details"].clone();
        assert_eq!(details["member_error"]["code"], "desktop_unavailable");

        let other = Failure::new("operation_in_progress", "m", "h");
        assert_eq!(from_master(&member(), other).hint, "h");
    }

    #[test]
    fn a_move_without_a_boot_starter_names_the_repair() {
        let bare = moved(
            &member(),
            MovedToBackground {
                starts_at_boot: false,
            },
        );
        let step = bare.next_step.unwrap();
        assert!(step.contains("Add Mac for macbook-pro"), "{step}");
        assert!(step.contains("service start-at-boot"), "{step}");
        let started = moved(
            &member(),
            MovedToBackground {
                starts_at_boot: true,
            },
        );
        assert!(started.next_step.is_none());
    }
}
