//! Fleet macOS updates. Only one member may be between submission and verified
//! boot. The master keeps that fact across client disconnects and its own reboot.
mod credentials;
mod dispatch;
mod fleet;
mod journal;
mod target;

use clap::Subcommand;
use dispatch::{Catalog, Submission};
use elsecall_contract::failure::{Failure, Result};
use elsecall_host::paths::Paths;
use elsecall_peers::roster::MemberName;
use fleet::{Member, Snapshot};
use journal::{Journal, Pending};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use target::Target;
use tokio::time::{Instant, sleep};

#[derive(Subcommand)]
pub(super) enum Command {
    /// List Apple's offered macOS labels, AC power and current builds in rollout order
    Plan,
    /// Report installed builds and any outstanding restart without scanning Apple
    Status,
    /// Install an exact offered label and restart. Use a helper for the whole fleet,
    /// or pipe one owner password for the named next member
    Apply {
        /// Exact Apple label from plan, including the version and build
        #[arg(long)]
        label: Target,
        /// Executable on the master that takes MEMBER and PUBLIC_KEY and emits one password line
        #[arg(long, required_unless_present = "member", conflicts_with = "member")]
        password_helper: Option<PathBuf>,
        /// Update only this next member, reading its owner password from piped stdin
        #[arg(long, required_unless_present = "password_helper")]
        member: Option<MemberName>,
        /// Maximum wait for each member to become idle or return after installation
        #[arg(long, default_value="45m",value_parser=humantime::parse_duration)]
        wait: Duration,
    },
    /// Release an outstanding request only after confirming Apple's installer has stopped
    ClearPending {
        #[arg(long)]
        member: MemberName,
        #[arg(long)]
        label: Target,
    },
}

trait Macs {
    async fn snapshot(&self) -> Result<Snapshot>;
    async fn catalog(&self, member: &Member) -> Result<Catalog>;
    async fn password(&self, member: &Member) -> Result<zeroize::Zeroizing<String>>;
    async fn install(
        &self,
        member: &Member,
        fleet: &Snapshot,
        target: &Target,
        catalog: &Catalog,
        password: &str,
    ) -> Result<Submission>;
}
struct Live<'a> {
    paths: &'a Paths,
    helper: Option<&'a Path>,
}
impl Macs for Live<'_> {
    async fn snapshot(&self) -> Result<Snapshot> {
        fleet::snapshot(self.paths).await
    }
    async fn catalog(&self, m: &Member) -> Result<Catalog> {
        dispatch::scan(m).await
    }
    async fn password(&self, m: &Member) -> Result<zeroize::Zeroizing<String>> {
        credentials::password(self.helper, m).await
    }
    async fn install(
        &self,
        m: &Member,
        fleet: &Snapshot,
        target: &Target,
        catalog: &Catalog,
        pw: &str,
    ) -> Result<Submission> {
        dispatch::install(
            m,
            fleet.epoch,
            fleet.master.as_ref().expect("master checked"),
            target,
            catalog.capacity,
            pw,
        )
        .await
    }
}

pub(super) async fn run(paths: &Paths, command: Command) -> Result<(Value, bool)> {
    let store = Journal::new(paths)?;
    let live = Live {
        paths,
        helper: None,
    };
    match command {
        Command::Plan | Command::Status => {
            let fleet = live.snapshot().await?;
            let pending = store.pending()?;
            let mut rows = Vec::new();
            for member in &fleet.members {
                let mut row = json!(member);
                if matches!(command, Command::Plan) && member.healthy() {
                    match live.catalog(member).await {
                        Ok(catalog) => row["catalog"] = json!(catalog),
                        Err(error) => row["scan_error"] = json!(error),
                    }
                }
                rows.push(row);
            }
            let verified = pending.as_ref().is_some_and(|p| {
                fleet
                    .members
                    .iter()
                    .any(|m| m.key == p.key && m.verified(&p.target))
            });
            Ok((
                json!({"members":rows,"pending":pending,"pending_verified":verified}),
                true,
            ))
        }
        Command::Apply {
            label,
            member,
            password_helper,
            wait,
        } => {
            let _guard = store.lock()?;
            let live = Live {
                paths,
                helper: password_helper.as_deref(),
            };
            Ok((
                apply(&live, &store, &label, member.as_ref(), wait).await?,
                true,
            ))
        }
        Command::ClearPending { member, label } => {
            let _guard = store.lock()?;
            live.snapshot().await?;
            let pending = store.pending()?.ok_or_else(|| {
                Failure::new(
                    "no_pending_update",
                    "There is no outstanding macOS update.",
                    "Use fleet macos-update status.",
                )
            })?;
            if pending.member != member || pending.target != label {
                return Err(conflict());
            }
            store.clear()?;
            Ok((json!({"cleared":member}), true))
        }
    }
}

fn conflict() -> Failure {
    Failure::new(
        "macos_rollout_conflict",
        "The outstanding restart belongs to another member, roster, or target.",
        "Inspect fleet macos-update status before continuing.",
    )
}

async fn apply(
    macs: &impl Macs,
    store: &Journal,
    target: &Target,
    only: Option<&MemberName>,
    wait: Duration,
) -> Result<Value> {
    let mut fleet = macs.snapshot().await?;
    let epoch = fleet.epoch;
    let mut waiting = Instant::now();
    loop {
        if fleet.epoch != epoch {
            return Err(conflict());
        }
        if let Some(p) = store.pending()? {
            let member = fleet
                .members
                .iter()
                .find(|m| m.name == p.member && m.key == p.key)
                .ok_or_else(conflict)?;
            if member.verified(&p.target) {
                store.clear()?;
                waiting = Instant::now();
            } else {
                if p.target != *target || epoch != p.epoch {
                    return Err(conflict());
                }
                if waiting.elapsed() >= wait {
                    return Err(Failure::new(
                        "macos_restart_unverified",
                        format!(
                            "{} has not returned ready on {} ({}).",
                            p.member, target.version, target.build
                        ),
                        "Check Apple Software Update, FileVault login, Tailscale and Elsecall on that Mac. Re-run apply to verify without submitting it again. Use clear-pending only after confirming installation stopped.",
                    ));
                }
                sleep(Duration::from_secs(10).min(wait.saturating_sub(waiting.elapsed()))).await;
                fleet = macs.snapshot().await?;
                continue;
            }
        }
        if let Some(name) = only {
            let chosen = fleet
                .members
                .iter()
                .find(|m| &m.name == name)
                .ok_or_else(|| {
                    Failure::new(
                        "unknown_member",
                        "The named Mac is not enrolled.",
                        "Use a member listed by fleet macos-update plan.",
                    )
                })?;
            if chosen.verified(target) {
                return Ok(json!({"state":"verified","member":name,"label":target}));
            }
        }
        let Some(next) = fleet.members.iter().find(|m| !m.verified(target)) else {
            return Ok(
                json!({"state":"complete","label":target,"members":fleet.members.iter().map(|m|&m.name).collect::<Vec<_>>()}),
            );
        };
        if only.is_some_and(|n| n != &next.name) {
            return Err(Failure::new(
                "macos_update_order",
                format!("{} is next in rollout order.", next.name),
                "Supply only that Mac's owner credential. The master updates last.",
            ));
        }
        if !next.healthy() {
            return Err(Failure::new(
                "macos_member_unavailable",
                format!("{} lacks a ready, in-sync macOS build report.", next.name),
                "Bring the member online and install matching Elsecall builds with macOS build reporting.",
            ));
        }
        if !next.idle() {
            if waiting.elapsed() >= wait {
                return Err(Failure::new(
                    "macos_member_busy",
                    format!("{} has active work or no grant report.", next.name),
                    "Retry after its grants drain.",
                ));
            }
            sleep(Duration::from_secs(10).min(wait.saturating_sub(waiting.elapsed()))).await;
            fleet = macs.snapshot().await?;
            continue;
        }
        let catalog = macs.catalog(next).await?;
        if !catalog.ac_power || !catalog.offers.contains(target) {
            return Err(Failure::new(
                "macos_update_unavailable",
                format!(
                    "{} must be on AC power and offer the exact target.",
                    next.name
                ),
                "Use fleet macos-update plan to inspect power and Apple’s labels.",
            ));
        }
        let pw = macs.password(next).await?;
        // The helper may wait for a person. Recheck the roster and every earlier
        // boot before authorizing a restart with that credential.
        let refreshed = macs.snapshot().await?;
        if refreshed.epoch != epoch
            || refreshed
                .members
                .iter()
                .find(|m| !m.verified(target))
                .map(|m| (m.key, m.healthy(), m.idle()))
                != Some((next.key, true, true))
        {
            return Err(Failure::new(
                "macos_rollout_changed",
                "The rollout order, reachability or active work changed during authorization.",
                "Run apply again to use the current fleet state.",
            ));
        }
        store.record(&Pending {
            member: next.name.clone(),
            key: next.key,
            target: target.clone(),
            epoch,
        })?;
        let result = macs.install(next, &fleet, target, &catalog, &pw).await;
        drop(pw);
        match result? {
            Submission::Refused(failure) => {
                store.clear()?;
                return Err(failure);
            }
            Submission::AwaitVerification => eprintln!(
                "elsecall: waiting for {} to return on {} ({})",
                next.name, target.version, target.build
            ),
        }
        waiting = Instant::now();
        fleet = macs.snapshot().await?;
    }
}

#[cfg(test)]
mod apple_install_tests;
#[cfg(test)]
mod tests;
