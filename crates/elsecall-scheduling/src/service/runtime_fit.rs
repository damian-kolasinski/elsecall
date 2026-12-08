//! Admission-time inventory for one runtime-constrained run. Keep the same set
//! of verified members when quotes change or configuration sync is retried.
use super::{Route, Scheduler};
use crate::messages::Grant;
use crate::placement;
use elsecall_contract::{
    failure::{Failure, Result},
    scheduling_model::request::IosRuntime,
};
use futures_util::future::join_all;
use std::collections::BTreeMap;
use std::time::Duration;

const PROBE_WINDOW: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Availability {
    Installed,
    Missing,
    Unverified,
}

#[derive(Clone)]
pub(super) struct RuntimeFit {
    required: IosRuntime,
    members: BTreeMap<String, Availability>,
}

impl RuntimeFit {
    pub(super) async fn read(
        scheduler: &Scheduler,
        required: &IosRuntime,
        fleet: bool,
        budget: Duration,
    ) -> Self {
        let own = scheduler.name();
        let standing = scheduler.members.standing();
        let names = std::iter::once(&own).chain(standing.placeable_others(&own).filter(|_| fleet));
        let own_name = &own;
        let members = join_all(names.map(|member| async move {
            let result = match tokio::time::timeout(
                budget,
                scheduler
                    .members
                    .has_ios_runtime(member, member == own_name, required),
            )
            .await
            {
                Ok(Ok(true)) => Availability::Installed,
                Ok(Ok(false)) => Availability::Missing,
                _ => Availability::Unverified,
            };
            (member.clone(), result)
        }))
        .await
        .into_iter()
        .collect();
        Self {
            required: required.clone(),
            members,
        }
    }

    pub(super) fn accepts(&self, member: &str) -> bool {
        self.members.get(member) == Some(&Availability::Installed)
    }

    pub(super) fn explain(&self, reason: &mut String) {
        for (member, why) in self.exclusions() {
            *reason += &placement::left_out(member, &why);
        }
    }

    pub(super) fn exclusion(&self, member: &str) -> Option<String> {
        match self.members.get(member) {
            Some(Availability::Installed) => None,
            Some(Availability::Missing) => Some(format!(
                "It lacks the required {} simulator runtime.",
                self.required
            )),
            _ => Some(format!(
                "Its inventory could not verify the required {} simulator runtime.",
                self.required
            )),
        }
    }

    pub(super) fn exclusions(&self) -> impl Iterator<Item = (&str, String)> {
        self.members
            .keys()
            .filter_map(|m| Some((m.as_str(), self.exclusion(m)?)))
    }

    fn unavailable(&self) -> Failure {
        let mut why = format!(
            "No eligible member reported the required {} simulator runtime.",
            self.required
        );
        self.explain(&mut why);
        Failure::new(
            "runtime_unavailable",
            why,
            "Check installed simulator versions and builds with elsecall tools inventory --fleet.",
        )
    }
}

impl Scheduler {
    pub(super) async fn verify_runtime_grant(
        &self,
        grant: &Grant,
        required: &IosRuntime,
    ) -> Result<()> {
        let local = grant.placed.is_none();
        let reply = tokio::time::timeout(
            PROBE_WINDOW,
            self.members.has_ios_runtime(&grant.member, local, required),
        )
        .await;
        let reason = match reply {
            Ok(Ok(true)) => return Ok(()),
            Ok(Ok(false)) => format!(
                "{} no longer has the required {required} simulator runtime.",
                grant.member
            ),
            _ => format!(
                "{} could not confirm the required {required} simulator runtime before dispatch.",
                grant.member
            ),
        };
        let failure = Failure::new(
            "runtime_unavailable",
            reason,
            "Check elsecall tools inventory --fleet and retry.",
        )
        .for_run(&grant.run_id);
        let mut book = self.book();
        if let Some(entry) = book.entries.get_mut(&grant.run_id)
            && let Some(decision) = &mut entry.record.decision
        {
            decision.reason.push(' ');
            decision.reason.push_str(&failure.message);
        }
        self.end(
            &mut book,
            &grant.run_id,
            crate::record::Outcome::Failed {
                code: failure.code.clone(),
            },
        );
        Err(failure)
    }

    pub(super) async fn runtime_route(
        &self,
        route: Result<Route>,
        required: Option<&IosRuntime>,
        nested: bool,
        remaining: Duration,
    ) -> (Result<Route>, Option<RuntimeFit>) {
        let Some(required) = required else {
            return (route, None);
        };
        let fleet = matches!(route, Ok(Route::Auto)) && !nested;
        // A slow inventory must leave time for quotes, sync and the offer to
        // a member that already confirmed the runtime.
        let budget = (remaining / 4).min(PROBE_WINDOW);
        let fit = RuntimeFit::read(self, required, fleet, budget).await;
        if !fit
            .members
            .values()
            .any(|answer| *answer == Availability::Installed)
        {
            return (Err(fit.unavailable()), None);
        }
        (route, Some(fit))
    }
}
