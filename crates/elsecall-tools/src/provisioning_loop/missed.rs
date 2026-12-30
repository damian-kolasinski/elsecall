//! What a plan could not read: whether reading it again may help, and which
//! steps the plan may lack only because of it.
//!
//! A drift signal says what is there, not whether the plan managed to read it.
//! So a read that failed is no change the loop would notice later, and it must
//! look again by itself. A lasting failure is different: a pin file that breaks
//! a rule, or that is no readable file at all, fails the signal's own read in
//! the same way, so the signal changes when someone repairs it.
use crate::{
    install::request::InstallStep,
    pins::READ_FAILED,
    plan::{
        document::Document,
        member::MemberPlan,
        wants::{ToolKey, Unresolved},
    },
    tool_inventory::Manager,
    toolset::document::Exception,
};
use elsecall_peers::roster::MemberName;
use std::collections::BTreeMap;

/// The reads one member's plan went without. Empty when it read everything it
/// depends on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Missed(Vec<Miss>);

#[derive(Debug, Clone, PartialEq, Eq)]
struct Miss {
    source: Source,
    /// The failure's code, all of it that is logged.
    code: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Source {
    /// A tool manager on the member, or on the master when the plan depends on
    /// it. No signal reads one.
    Tools,
    /// The member's signing policy, which one of its steps needs.
    SigningPolicy,
    /// One workspace's pins.
    Pins,
    /// The master's global mise config.
    Global,
    /// All of a member's workspaces.
    Workspaces(MemberName),
}

impl Miss {
    /// Whether the read fails until someone changes what is read, which the
    /// signal then shows.
    fn lasting(&self) -> bool {
        match self.source {
            Source::Tools => false,
            Source::SigningPolicy | Source::Pins | Source::Global => self.code != READ_FAILED,
            // The member has no home folder to read, or reports too much.
            Source::Workspaces(_) => {
                matches!(
                    self.code.as_str(),
                    "pin_source_unreadable" | "pins_too_large"
                )
            }
        }
    }
}

impl Missed {
    /// What the plan of `member` in `document` went without.
    pub(crate) fn of(document: &Document, member: &MemberName, plan: &MemberPlan) -> Self {
        let mut missed = Vec::new();
        let mut miss = |source, code: &str| {
            missed.push(Miss {
                source,
                code: code.to_owned(),
            });
        };
        for (_, failure) in &plan.unread {
            miss(Source::Tools, failure.code());
        }
        // A manager the master could not read matters only to pins that need it
        // to be judged, and to Xcode steps, held while the master lacks theirs.
        for (manager, failure) in &document.warnings {
            let judges = plan.unresolved.iter().any(|pending| {
                pending.why == Unresolved::MasterUnread && pending.key.manager == *manager
            });
            let holds = *manager == Manager::Xcodes
                && plan
                    .steps
                    .iter()
                    .any(|step| step.key.manager == Manager::Xcodes);
            if judges || holds {
                miss(Source::Tools, failure.code());
            }
        }
        // Without the member's whole report, that is what was missed instead.
        if plan
            .unresolved
            .iter()
            .any(|pending| pending.why == Unresolved::SigningPolicyUnread)
        {
            for (_, code) in document
                .unread_policies
                .iter()
                .filter(|(name, _)| name == member)
            {
                miss(Source::SigningPolicy, code);
            }
        }
        if let Err(failure) = &document.global {
            miss(Source::Global, &failure.code);
        }
        for workspace in &document.workspaces {
            if let Err(failure) = &workspace.files {
                miss(Source::Pins, &failure.code);
            }
        }
        for (member, failure) in &document.unread_members {
            miss(Source::Workspaces(member.clone()), &failure.code);
        }
        Self(missed)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether another plan may read something this one could not, while
    /// `unreachable` cannot be asked.
    pub(crate) fn worth_another_look(&self, unreachable: &[MemberName]) -> bool {
        self.0.iter().any(|miss| {
            !miss.lasting()
                && !matches!(&miss.source, Source::Workspaces(member) if unreachable.contains(member))
        })
    }

    /// Whether `plan` may lack `step` only because of what it missed, rather
    /// than because the step is installed or nothing asks for it any more.
    ///
    /// Pins that lastingly fail hide nothing: such a file can stay broken for
    /// good, and would keep every failure in the fleet standing. Its repair is
    /// a change, after which its steps are planned and retried anyway.
    pub(crate) fn may_hide(&self, plan: &MemberPlan, step: &InstallStep) -> bool {
        let same = |key: &ToolKey| key.manager == step.manager && key.tool == step.tool;
        if plan
            .installed
            .iter()
            .any(|installed| same(&installed.key) && installed.version == step.version)
        {
            return false;
        }
        // An exception decides whatever the pins say.
        let excepted = plan.exceptions.iter().any(|applied| {
            applied.exception.manager == step.manager
                && applied.exception.tool == step.tool
                && match &applied.exception.exception {
                    Exception::LeaveOut => true,
                    Exception::Versions(versions) => {
                        !versions.versions().any(|version| *version == step.version)
                    }
                }
        });
        if excepted {
            return false;
        }
        let unknown = plan
            .unknown
            .iter()
            .any(|unknown| InstallStep::of(unknown) == *step);
        let unjudged = plan.unresolved.iter().any(|pending| match pending.why {
            // An Xcode nobody can resolve hides the runtime that follows from it.
            Unresolved::MasterUnread => {
                same(&pending.key)
                    || (pending.key.manager == Manager::Xcodes
                        && step.manager == Manager::Simulators
                        && step.tool.as_str() == "iOS")
            }
            Unresolved::SigningPolicyUnread => same(&pending.key),
            _ => false,
        });
        unknown
            || unjudged
            || self.0.iter().any(|miss| {
                !miss.lasting()
                    && match miss.source {
                        Source::Tools | Source::SigningPolicy => false,
                        Source::Global => step.manager == Manager::Mise,
                        Source::Pins | Source::Workspaces(_) => true,
                    }
            })
    }

    /// How many reads failed with each code.
    pub(crate) fn codes(&self) -> BTreeMap<&str, usize> {
        let mut codes = BTreeMap::new();
        for miss in &self.0 {
            *codes.entry(miss.code.as_str()).or_default() += 1;
        }
        codes
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use crate::{
        pins::InstallOptions,
        plan::{
            document::WorkspaceRead,
            member::{Applied, Installed, Pending, Step},
        },
        provisioning_loop::missed::*,
        tool_inventory::{InventoryFailure, ToolName, ToolVersion},
        toolset::document::MemberException,
    };
    use elsecall_contract::{failure::Failure, scheduling_model::timestamp::Timestamp};

    /// A plan that could not read one of the member's managers.
    pub(crate) fn a_manager() -> Missed {
        Missed(vec![Miss {
            source: Source::Tools,
            code: "tool_manager_timeout".into(),
        }])
    }

    /// A plan that could not read `member`'s workspaces.
    pub(crate) fn workspaces_of(member: &str) -> Missed {
        Missed(vec![Miss {
            source: Source::Workspaces(member.parse().unwrap()),
            code: "member_unreachable".into(),
        }])
    }

    fn bravo() -> MemberName {
        "bravo".parse().unwrap()
    }

    fn document() -> Document {
        Document {
            master: "alpha".parse().unwrap(),
            global: Ok(Vec::new()),
            workspaces: Vec::new(),
            unread_members: Vec::new(),
            unread_policies: Vec::new(),
            warnings: Vec::new(),
            members: Vec::new(),
            master_xcodes: None,
        }
    }

    fn plan() -> MemberPlan {
        MemberPlan {
            steps: Vec::new(),
            unresolved: Vec::new(),
            exceptions: Vec::new(),
            installed: Vec::new(),
            unread: Vec::new(),
            unknown: Vec::new(),
        }
    }

    fn unresolved(why: Unresolved) -> Pending {
        Pending {
            key: ToolKey {
                manager: Manager::Mise,
                tool: ToolName::new("node").unwrap(),
            },
            written: None,
            why,
            reasons: Vec::new(),
        }
    }

    fn failure(code: &str) -> Failure {
        Failure::new(code, "SECRET", "SECRET")
    }

    #[test]
    fn a_plan_that_read_everything_missed_nothing() {
        let mut plan = plan();
        assert!(Missed::of(&document(), &bravo(), &plan).is_empty());
        // A pin nothing satisfies was read: only a change can resolve it.
        plan.unresolved.push(unresolved(Unresolved::NotOnMaster));
        assert!(Missed::of(&document(), &bravo(), &plan).is_empty());
    }

    #[test]
    fn unread_tools_are_worth_another_look() {
        let mut member = plan();
        member
            .unread
            .push((Manager::Simulators, InventoryFailure::timeout("simctl")));
        let missed = Missed::of(&document(), &bravo(), &member);
        assert!(missed.worth_another_look(&[]));
        assert_eq!(
            missed.codes().into_iter().collect::<Vec<_>>(),
            [("tool_manager_timeout", 1)]
        );

        // The master's managers count once, and only when a pin needed them.
        let mut document = document();
        document
            .warnings
            .push((Manager::Mise, InventoryFailure::failed("mise")));
        assert!(Missed::of(&document, &bravo(), &plan()).is_empty());
        let mut judged = plan();
        judged.unresolved = vec![
            unresolved(Unresolved::MasterUnread),
            unresolved(Unresolved::MasterUnread),
        ];
        let missed = Missed::of(&document, &bravo(), &judged);
        assert!(missed.worth_another_look(&[]));
        assert_eq!(missed.codes()["tool_manager_failed"], 1);

        // An Xcode step is held by what the master has, so it needs that read.
        document.warnings = vec![(Manager::Xcodes, InventoryFailure::failed("xcodes"))];
        let mut holding = plan();
        holding.steps.push(step(Manager::Xcodes, "xcode", "26.2"));
        assert!(Missed::of(&document, &bravo(), &holding).worth_another_look(&[]));
    }

    /// The document when `code` kept one workspace from being read.
    fn without_pins(code: &str) -> Document {
        let mut document = document();
        document.workspaces.push(WorkspaceRead {
            member: "alpha".parse().unwrap(),
            workspace: "~/acme-ios".into(),
            last_run_at: Timestamp::now(),
            files: Err(failure(code)),
        });
        document
    }

    #[test]
    fn pins_are_read_again_unless_only_an_edit_can_help() {
        let missed = |code: &str| Missed::of(&without_pins(code), &bravo(), &plan());
        assert!(missed(READ_FAILED).worth_another_look(&[]));
        for lasting in [
            "pin_source_unreadable",
            "pin_source_invalid",
            "pins_conflict",
            "protocol_error",
        ] {
            assert!(!missed(lasting).is_empty(), "{lasting}");
            assert!(!missed(lasting).worth_another_look(&[]), "{lasting}");
        }

        // What a workspace links to outside itself stays unreadable.
        let root = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(root.path()).unwrap();
        let workspace = home.join("acme-ios");
        std::fs::create_dir(&workspace).unwrap();
        std::os::unix::fs::symlink(home.join("elsewhere.toml"), workspace.join("mise.toml"))
            .unwrap();
        let refused = crate::pins::workspace_pins(&workspace, &home).unwrap_err();
        assert!(!missed(&refused.code).is_empty());
        assert!(!missed(&refused.code).worth_another_look(&[]));
    }

    #[test]
    fn a_signing_policy_is_read_again_unless_only_an_edit_can_help() {
        let missed = |code: &str| {
            let mut document = document();
            document.unread_policies = vec![
                ("charlie".parse().unwrap(), READ_FAILED.into()),
                (bravo(), code.into()),
            ];
            let mut signed = plan();
            signed.unresolved = vec![unresolved(Unresolved::SigningPolicyUnread)];
            let missed = Missed::of(&document, &bravo(), &signed);
            assert_eq!(missed.codes().into_iter().collect::<Vec<_>>(), [(code, 1)]);
            assert!(Missed::of(&document, &bravo(), &plan()).is_empty());
            missed
        };
        assert!(missed(READ_FAILED).worth_another_look(&[]));
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join(".config/mise")).unwrap();
        std::fs::write(home.path().join(".config/mise/config.toml"), "not toml").unwrap();
        let invalid = crate::pins::packslip::fingerprints(home.path()).unwrap_err();
        for lasting in [invalid.code.as_str(), "signing_policy_unread"] {
            assert!(!missed(lasting).worth_another_look(&[]), "{lasting}");
        }
    }

    fn step(manager: Manager, tool: &str, version: &str) -> Step {
        Step {
            key: ToolKey {
                manager,
                tool: ToolName::new(tool).unwrap(),
            },
            version: ToolVersion::new(version).unwrap(),
            exact: true,
            reasons: Vec::new(),
            options: InstallOptions::default(),
        }
    }

    #[test]
    fn only_what_a_miss_concerns_may_be_hidden_by_it() {
        let node = InstallStep::of(&step(Manager::Mise, "node", "22.19.0"));
        let xcode = InstallStep::of(&step(Manager::Xcodes, "xcode", "26.2"));
        let ios = InstallStep::of(&step(Manager::Simulators, "iOS", "26.2"));
        let hidden = |document: &Document, plan: &MemberPlan| {
            let missed = Missed::of(document, &bravo(), plan);
            [&node, &xcode, &ios].map(|step| missed.may_hide(plan, step))
        };
        assert_eq!(hidden(&document(), &plan()), [false; 3], "nothing missed");

        // simctl went unread: only what is still asked of it.
        let mut unread = plan();
        unread
            .unread
            .push((Manager::Simulators, InventoryFailure::timeout("simctl")));
        assert_eq!(hidden(&document(), &unread), [false; 3]);
        unread
            .unknown
            .push(step(Manager::Simulators, "iOS", "26.2"));
        assert_eq!(hidden(&document(), &unread), [false, false, true]);

        // The master could not judge a pin.
        let mut unjudged = plan();
        unjudged.unresolved = vec![unresolved(Unresolved::MasterUnread)];
        assert_eq!(hidden(&document(), &unjudged), [true, false, false]);
        unjudged.unresolved[0].key = step(Manager::Xcodes, "xcode", "26").key;
        assert_eq!(hidden(&document(), &unjudged), [false, true, true]);
        unjudged.unresolved = vec![unresolved(Unresolved::NotOnMaster)];
        assert_eq!(hidden(&document(), &unjudged), [false; 3]);

        // Pins that may ask for anything, but not ones that stay broken.
        assert_eq!(hidden(&without_pins(READ_FAILED), &plan()), [true; 3]);
        assert_eq!(
            hidden(&without_pins("pin_source_invalid"), &plan()),
            [false; 3]
        );
        let mut away = document();
        away.unread_members
            .push(("charlie".parse().unwrap(), failure("member_unreachable")));
        assert_eq!(hidden(&away, &plan()), [true; 3]);
        let mut global = document();
        global.global = Err(failure(READ_FAILED));
        assert_eq!(hidden(&global, &plan()), [true, false, false]);

        // Installed, or left out on this member, whoever is away.
        let mut settled = plan();
        settled.installed.push(Installed {
            key: step(Manager::Mise, "node", "22.19.0").key,
            version: ToolVersion::new("22.19.0").unwrap(),
        });
        settled.exceptions.push(Applied {
            exception: MemberException {
                manager: Manager::Simulators,
                tool: ToolName::new("iOS").unwrap(),
                key: "members.bravo.simulators".into(),
                exception: Exception::LeaveOut,
            },
            pinned: Vec::new(),
        });
        assert_eq!(hidden(&away, &settled), [false, true, false]);
    }

    #[test]
    fn a_member_that_is_away_is_waited_for() {
        let charlie: MemberName = "charlie".parse().unwrap();
        let mut document = document();
        document
            .unread_members
            .push((charlie.clone(), failure("member_unreachable")));
        let missed = Missed::of(&document, &bravo(), &plan());
        assert!(!missed.worth_another_look(std::slice::from_ref(&charlie)));
        assert!(missed.worth_another_look(&[]), "once it is back");
    }
}
