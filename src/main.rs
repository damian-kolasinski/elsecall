use clap::{Parser, Subcommand};
use elsecall::{fleet_cli, peer_listener};
use elsecall_contract::api;
use elsecall_contract::failure::{Failure, Result};
use elsecall_contract::inspection::{Health, Inspection, Machine};
use elsecall_fleet::inbound_firewall::{Inbound, InboundFirewall};
use elsecall_host::client;
use elsecall_host::os_processes::processes::MacProcesses;
use elsecall_host::{local_access, paths::Paths};
use elsecall_lifecycle::install_window;
use elsecall_lifecycle::installation::{self, ServiceManager};
use elsecall_macos::macos::{
    application_firewall::ApplicationFirewall, launch_agent::LaunchAgent, machine::MacMachine,
    tailscale::TailscaleCli, window_launcher::MacWindowLauncher,
};
use elsecall_runs::admission_cli::{self, LeaseCommand};
use elsecall_scheduling as scheduling;
use serde::Serialize;
use std::{process::ExitCode, sync::Arc, time::Duration};

mod command_runtime;

#[derive(Parser)]
#[command(
    version,
    about = "Inspect this machine and admit work onto it through the local Elsecall service",
    after_help = "Commands return one JSON document. Errors exit 1; invalid arguments exit 2. Help, version and skill show are text."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Install or update the CLI and background service for this user
    Install {
        /// Where the service runs. Updates keep the current session; new installations
        /// use the desktop session if there is one, else the background session.
        #[arg(long, value_enum)]
        session: Option<SessionArg>,
        /// Also open the fleet window and wait until it is ready; exits 1 if it cannot
        #[arg(long)]
        open: bool,
    },
    /// Stop the service, remove Elsecall-owned installation files and the window, and
    /// Elsecall's request in mise's global configuration
    Uninstall {
        /// Uninstall even though this machine is enrolled in a fleet (deletes its member key)
        #[arg(long)]
        force: bool,
        /// Keep Elsecall's request in mise's global configuration, which the installer added
        #[arg(long)]
        keep_mise: bool,
    },
    /// Open the fleet window installed with this CLI release
    Ui,
    /// Check for and install signed Elsecall releases
    Update(elsecall_lifecycle::release_update_cli::UpdateArgs),
    #[command(hide = true)]
    UpdateHelper {
        #[arg(long)]
        id: String,
    },
    /// Import repository workload rules into personal global configuration
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Check whether the local API is ready
    Status,
    /// Read basic machine facts, memory and load averages
    Machine,
    /// Report installed tools, or show and edit the fleet's desired versions
    Tools(elsecall_tools::tools_cli::ToolsArgs),
    /// Diagnose installation and API connectivity (works while the service is down)
    Doctor,
    /// Show every fleet member's reachability, role and machine state, or change membership
    Fleet(fleet_cli::FleetArgs),
    /// Mirror declared configuration and secret files from the master to every
    /// member: status, plan, enable, disable, push and history
    #[command(
        after_help = "Output names files and shows short keyed fingerprints only, never their content. See https://github.com/damian-kolasinski/elsecall/blob/main/docs/reference.md#configuration-sync for the rules."
    )]
    Sync(elsecall_sync::config_sync_cli::SyncArgs),
    /// Manage the installed background service
    Service {
        #[command(subcommand)]
        command: ServiceCommand,
    },
    /// Run the local service in the foreground for diagnosis
    Serve,
    /// Run a command once this machine has room, passing its input, output,
    /// signals and exit code through; Elsecall's own failures exit 125
    #[command(
        after_help = "Prints nothing of its own unless Elsecall fails; then the last stderr line is the JSON error envelope. Use --status-file to tell the command's own exit 125 from Elsecall's."
    )]
    Run(elsecall_runs::passthrough::RunArgs),
    /// Hold capacity on this machine for a section of a script's own work
    Lease {
        #[command(subcommand)]
        command: LeaseCommand,
    },
    /// Record terminal observations from an admitted workload wrapper
    Workload(elsecall::workload_observation_cli::WorkloadArgs),
    /// List recent runs and leases, with this machine's capacity and load
    Runs {
        /// How many records to list, newest first
        #[arg(long, default_value_t = 50)]
        limit: u32,
    },
    /// Show one run or lease record with its admission decision in full
    Explain {
        /// The run or lease ID, such as r-3f9a0c41d2b7
        run_id: String,
    },
    /// Show local disk scan results, start a scan or set the schedule
    Storage(elsecall_workspace::storage::Args),
    /// Report git worktrees nobody needs any more, or start a scan; never deletes
    Worktrees(elsecall_workspace::worktrees::Args),
    /// List the copies of other members' workspaces kept on this machine, their
    /// object stores and recent removals, or run housekeeping now
    Copies(elsecall_workspace::copies_cli::CopiesArgs),
    /// Score this member's recorded placement decisions again under changed
    /// parameters, to see which would flip before changing config.toml
    Replay(elsecall_tuning::replay_cli::ReplayArgs),
    /// Installs a build the master distributed; the service starts this itself
    #[command(hide = true)]
    UpgradeHelper {
        #[arg(long)]
        id: String,
    },
    /// How the fleet did over a period: load and balance per member, queue waits,
    /// fleet_busy, the placement mix, estimate accuracy and the most notable findings
    #[command(
        after_help = "Asks every member for its requests and load history over the member channel; a member that cannot answer is named and the rest of the report stands. See https://github.com/damian-kolasinski/elsecall/blob/main/docs/reference.md#fleet-reports for metric definitions."
    )]
    Report(elsecall_reports::report_cli::ReportArgs),
    /// Whether scheduling improved: overload, memory pressure, slowdown, waits and balance against a saved baseline
    Scorecard(elsecall::scorecard_cli::ScorecardArgs),
    /// Export a versioned workload trace and empirical resource models
    Trace(elsecall_tuning::trace_cli::TraceArgs),
    /// Replay workload traces through the real scheduler on a virtual fleet
    Simulate(elsecall::simulate_cli::SimulateArgs),
    /// Replay a workload as bounded synthetic work on the enrolled fleet
    Rehearse(elsecall::rehearse_cli::RehearseArgs),

    /// Search scheduling settings offline and print proposals only
    Tune(elsecall_tuning::tune_cli::TuneArgs),
    /// Print the agent guide matching this build, or install it as a skill for the
    /// coding agents on this machine
    Skill(elsecall_lifecycle::agent_skill::cli::SkillArgs),
}
#[derive(Subcommand)]
enum ConfigCommand {
    /// Import legacy .elsecall.toml files, retaining sources and backing up existing global settings
    Migrate {
        #[arg(required = true, value_name = "PATH")]
        sources: Vec<std::path::PathBuf>,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum SessionArg {
    /// Start at desktop login, stop at logout
    Desktop,
    /// Run without a desktop login and across ssh disconnects; starting at boot
    /// also needs `elsecall service start-at-boot` once
    Background,
}

#[derive(Subcommand)]
enum ServiceCommand {
    /// Stop and start the installed service, then wait until it is ready
    Restart,
    /// Have launchd start a background-session service at boot, before anyone logs
    /// in; installs a root LaunchDaemon once, so it needs an administrator's password
    #[command(
        after_help = "sudo asks on a terminal; a program pipes the password in on standard input. Add Mac does this for the Macs it adds."
    )]
    StartAtBoot,
    /// Keep this Mac available with no one at it: a desktop Mac no longer sleeps
    /// when idle and starts again after a power cut, and a background-session
    /// service starts at boot; needs an administrator's password when something
    /// has to change
    #[command(
        after_help = "sudo asks on a terminal; a program pipes the password in on standard input. A laptop's sleep settings stay as they are."
    )]
    Unattended,
}

fn main() -> ExitCode {
    elsecall_contract::build_identity::record_commit(option_env!("ELSECALL_COMMIT"));
    // As OpenSSH's askpass program, for `fleet add`; it gets the prompt as its
    // only argument, so this comes before any parsing.
    if let Some(socket) = std::env::var_os(elsecall_fleet::askpass::SOCKET_VARIABLE) {
        return ExitCode::from(elsecall_fleet::askpass::answer(std::path::Path::new(
            &socket,
        )));
    }
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) if error.use_stderr() => {
            let arguments: Vec<_> = std::env::args_os().skip(1).take(2).collect();
            if arguments.first().is_some_and(|command| command == "run") {
                return elsecall_runs::passthrough::usage_failure();
            }
            // Do not echo argument values: callers may accidentally pass secrets.
            let failure = if arguments == ["lease", "acquire"] {
                // A run ID file named among the options must not keep a stale ID.
                let all: Vec<_> = std::env::args_os().collect();
                if let Some(path) =
                    elsecall_runs::passthrough::option_argument(&all, "acquire", "--run-id-file")
                {
                    let _ = elsecall_host::run_id_file::RunIdFile::at(path).record(None);
                }
                let failure = Failure::new(
                    "invalid_arguments",
                    "Invalid lease acquire options.",
                    "Run elsecall lease acquire --help for valid options, then rerun the corrected command.",
                );
                elsecall_contract::guidance::write(&elsecall_contract::guidance::failure_line(
                    &failure,
                ));
                failure
            } else {
                Failure::new(
                    "invalid_arguments",
                    "Invalid command or arguments.",
                    "Run elsecall --help for supported commands.",
                )
            };
            print_error(failure);
            return ExitCode::from(2);
        }
        Err(error) => {
            let _ = error.print();
            return ExitCode::SUCCESS;
        }
    };
    // Reading or installing the bundled guide is synchronous.
    if let Command::Skill(args) = cli.command {
        return match elsecall_lifecycle::agent_skill::cli::run(args) {
            Ok(elsecall_lifecycle::agent_skill::cli::Printed::Text(text)) => {
                print!("{text}");
                ExitCode::SUCCESS
            }
            Ok(elsecall_lifecycle::agent_skill::cli::Printed::Json(data, complete)) => {
                output(data);
                if complete {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::FAILURE
                }
            }
            Err(error) => fail(error),
        };
    }
    command_runtime::for_command(&cli.command).block_on(dispatch(cli))
}

async fn dispatch(cli: Cli) -> ExitCode {
    let cli = match cli.command {
        Command::Tune(mut args) => {
            if let Some(elsecall_tuning::tune_cli::TuneCommand::Preflight(preflight)) =
                args.command.take()
            {
                return match elsecall_tuning::tuning_preflight_cli::run(preflight).await {
                    Ok(data) => {
                        let passed = data["passed"] == true;
                        output(data);
                        if passed {
                            ExitCode::SUCCESS
                        } else {
                            ExitCode::FAILURE
                        }
                    }
                    Err(error) => fail(error),
                };
            }
            return match tokio::task::spawn_blocking(move || elsecall_tuning::tune_cli::run(args))
                .await
            {
                Ok(Ok(data)) => {
                    output(elsecall_tuning::tune_cli::current_trust(data).await);
                    ExitCode::SUCCESS
                }
                Ok(Err(error)) => fail(error),
                Err(_) => fail(Failure::new(
                    "tuning_failed",
                    "The tuning task failed.",
                    "Check the trace and retry.",
                )),
            };
        }
        Command::Simulate(args) => {
            return match tokio::task::spawn_blocking(move || elsecall::simulate_cli::run(args))
                .await
            {
                Ok(Ok(data)) => {
                    output(data);
                    ExitCode::SUCCESS
                }
                Ok(Err(error)) => fail(error),
                Err(_) => fail(Failure::new(
                    "simulation_failed",
                    "The simulation task failed.",
                    "Check the trace and retry.",
                )),
            };
        }
        // Run passes the command's output through rather than printing JSON.
        Command::Run(args) => return elsecall_runs::passthrough::main(args).await,
        // Leases check the platform and user themselves, so ELSECALL=off needs neither.
        Command::Lease { command } => {
            let acquire = matches!(command, LeaseCommand::Acquire { .. });
            return match admission_cli::lease(command).await {
                Ok(data) => {
                    output(data);
                    ExitCode::SUCCESS
                }
                Err(error) => {
                    if acquire {
                        elsecall_contract::guidance::write(
                            &elsecall_contract::guidance::failure_line(&error),
                        );
                    }
                    fail(error)
                }
            };
        }
        command => Cli { command },
    };
    match run(cli).await {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => fail(error),
    }
}

/// Prints a failure and exits 2 for an invalid request, 1 otherwise.
fn fail(error: Failure) -> ExitCode {
    let code = if error.code == "invalid_request" {
        2
    } else {
        1
    };
    print_error(error);
    ExitCode::from(code)
}

fn output<T: Serialize>(data: T) {
    println!(
        "{}",
        serde_json::to_string(&api::Response::new(data)).expect("serializable response")
    );
}
fn print_error(error: Failure) {
    if elsecall_host::service_log::active() {
        elsecall_host::service_log!(
            "{}",
            serde_json::json!({"event":"service_failed", "code":error.code})
        );
    }
    println!(
        "{}",
        serde_json::to_string(&api::ErrorResponse::new(error)).expect("serializable failure")
    );
}

async fn run(cli: Cli) -> Result<bool> {
    if !cfg!(target_os = "macos") {
        return Err(Failure::new(
            "unsupported_platform",
            "This version supports macOS only.",
            "Linux support is planned; no files have been changed.",
        ));
    }
    local_access::require_user()?;
    let paths = Paths::current()?;
    if matches!(
        &cli.command,
        Command::Serve | Command::UpgradeHelper { .. } | Command::UpdateHelper { .. }
    ) {
        elsecall_host::service_log::initialize(&paths, || {
            elsecall_sync::service_configuration::load(&paths, None).map(|c| c.logs)
        })?;
    }
    let manager: Box<dyn ServiceManager> = if elsecall_macos::process_service::requested()? {
        Box::new(elsecall_macos::process_service::ProcessService::new(
            paths.clone(),
        ))
    } else {
        Box::new(LaunchAgent)
    };
    let manager = &*manager;
    match cli.command {
        Command::Config {
            command: ConfigCommand::Migrate { sources },
        } => {
            output(elsecall_workload_config::workload_migration::migrate(
                &paths, &sources,
            )?);
        }
        Command::Install { session, open } => {
            let source =
                std::env::current_exe().map_err(|e| Failure::io("Find current executable", e))?;
            let session = session.map(|session| match session {
                SessionArg::Desktop => installation::Session::Desktop,
                SessionArg::Background => installation::Session::Background,
            });
            let (installed, window) = install_window::install(
                &paths,
                &source,
                manager,
                session,
                &MacWindowLauncher,
                open,
                wait_ready(&paths),
            )
            .await?;
            let complete = !open || window.opened();
            // Other members can reach the service only if the firewall lets them.
            let mut data = serde_json::to_value(installed).expect("serializable installation");
            data["member_listener_firewall"] =
                serde_json::to_value(ApplicationFirewall.inbound(&paths.executable()))
                    .expect("serializable firewall state");
            data["window"] = serde_json::to_value(window).expect("serializable window state");
            let boot_start = elsecall::boot_start_cli::state(&paths);
            data["boot_start"] = serde_json::to_value(boot_start).expect("serializable state");
            if elsecall::boot_start_cli::missing(installation::session(&paths, manager), boot_start)
            {
                data["next_step"] = elsecall::boot_start_cli::NEXT_STEP.into();
            }
            // Agents learn the installed build from its skill (docs/reference.md#agent-skill).
            data["agent_skill"] = elsecall_lifecycle::agent_skill::set_up_found(&paths.home);
            output(data);
            return Ok(complete);
        }
        Command::Uninstall { force, keep_mise } => {
            let uninstalled = elsecall::uninstall::uninstall(
                &paths,
                manager,
                &elsecall_lifecycle::release_update::helper::production_selection(&paths),
                force,
                if keep_mise {
                    elsecall_lifecycle::installation::cli_request::Request::Keep
                } else {
                    elsecall_lifecycle::installation::cli_request::Request::Remove
                },
            )?;
            let mut complete = uninstalled.complete();
            let mut data = serde_json::to_value(uninstalled).expect("serializable uninstall");
            let (skills, removed) = elsecall_lifecycle::agent_skill::remove_all(&paths);
            complete &= removed;
            data["agent_skill"] = skills;
            if let Some(kept) = elsecall::boot_start_cli::kept(&paths) {
                data["boot_start_kept"] = kept;
            }
            output(data);
            return Ok(complete);
        }
        Command::Ui => {
            let launched = client::post_within::<serde_json::Value>(
                &paths.socket(),
                "/v1/ui/update",
                serde_json::json!({}),
                Duration::from_secs(30),
            )
            .await?;
            output(launched);
        }
        Command::Update(args) => {
            let (data, complete) =
                elsecall_lifecycle::release_update_cli::run(&paths, args).await?;
            output(data);
            return Ok(complete);
        }
        Command::UpdateHelper { id } => {
            let id = elsecall_lifecycle::release_update::JobId::try_from(id)?;
            elsecall_lifecycle::release_update::helper::run(
                &paths,
                &id,
                &*elsecall_lifecycle::release_update::helper::production_download(&paths)?,
                &elsecall_lifecycle::release_update::helper::production_selection(&paths),
                manager,
                &elsecall_macos::macos::window_launcher::MacWindowLauncher,
            )
            .await?;
        }
        Command::Status => output(client::get::<Health>(&paths.socket(), "/v1/health").await?),
        Command::Machine => output(client::get::<Machine>(&paths.socket(), "/v1/machine").await?),
        Command::Tools(args) => {
            output(elsecall_tools::tools_cli::run(&paths, args, &elsecall::root_shell::Sudo).await?)
        }
        Command::Doctor => {
            let configuration = elsecall_sync::service_configuration::load(&paths, None);
            let log_settings = configuration
                .as_ref()
                .map(|c| c.logs.clone())
                .unwrap_or_default();
            let state = elsecall::state_sizes::inspect(&paths, &log_settings);
            let health = client::get::<Health>(&paths.socket(), "/v1/health").await;
            let loaded = manager.loaded();
            let installed = installation::installed(&paths);
            let launch_agent_current = installation::launch_agent_current(&paths, manager);
            let session = installation::session(&paths, manager);
            let boot_start = elsecall::boot_start_cli::state(&paths);
            let unattended = elsecall::unattended_cli::read(&paths, manager);
            // Fleet problems make doctor unhealthy only for an enrolled member; on a solo
            // machine they are reported for information.
            let membership =
                client::get::<serde_json::Value>(&paths.socket(), "/v1/fleet/identity").await;
            let enrolled = paths.fleet_membership().exists();
            let firewall = ApplicationFirewall.inbound(&paths.executable());
            let reachable =
                !enrolled || (!matches!(firewall, Inbound::Blocked { .. }) && membership.is_ok());
            let healthy = matches!(installed, Ok(true))
                && matches!(loaded, Ok(true))
                && health.is_ok()
                && reachable;
            // Version skew is a fleet condition, not this machine's health: it is
            // flagged with its repair, and doctor's verdict stays about this machine.
            let fleet = if enrolled && health.is_ok() {
                Some(
                    client::get::<elsecall_fleet::fleet_view::FleetBuilds>(
                        &paths.socket(),
                        "/v1/fleet/builds",
                    )
                    .await,
                )
            } else {
                None
            };
            let (fleet_builds, version_skew, mut blocked, mut warnings, fleet_error) = match fleet {
                Some(Ok(builds)) => (
                    Some(builds.members),
                    builds.version_skew,
                    builds.blocked,
                    builds.outside_warnings,
                    None,
                ),
                Some(Err(error)) => (None, None, Vec::new(), Vec::new(), Some(error)),
                None => (None, None, Vec::new(), Vec::new(), None),
            };
            // This member's own report covers a member outside any fleet, and one
            // whose fleet view failed.
            let this_member = if health.is_ok() {
                Some(
                    client::get::<elsecall::outside_pressure_api::ThisMember>(
                        &paths.socket(),
                        elsecall::outside_pressure_api::PATH,
                    )
                    .await,
                )
            } else {
                None
            };
            let outside_pressure_error = match this_member {
                Some(Ok(this)) => {
                    if !warnings.iter().any(|w| w.member == this.member) {
                        warnings.extend(this.warnings.into_iter().map(|warning| {
                            elsecall_fleet::fleet_view::MemberWarning {
                                member: this.member.clone(),
                                warning,
                            }
                        }));
                    }
                    if let Some(own) = this.blocked
                        && !blocked.iter().any(|b| b.member == this.member)
                    {
                        blocked.push(elsecall_fleet::fleet_view::BlockedMember {
                            member: this.member,
                            blocked: own,
                        });
                    }
                    None
                }
                // A service that predates the report has no such route.
                Some(Err(error)) if error.code == "not_found" => None,
                Some(Err(error)) => Some(error),
                None => None,
            };
            // The longest-blocked member first, and the longest-standing warning.
            blocked.sort_by_key(|b| b.blocked.since);
            warnings.sort_by_key(|w| w.warning.since);
            let service_configurations = if health.is_ok() {
                elsecall_host::client::post_large::<serde_json::Value, _>(
                    &paths.socket(),
                    "/v1/sync",
                    &serde_json::json!({}),
                )
                .await
                .ok()
            } else {
                None
            };
            let next_step = if !healthy {
                if !reachable {
                    "Other members cannot reach this member: follow member_identity_error.hint, or run the commands in member_listener_firewall.commands (they need administrator rights)."
                } else {
                    "Run elsecall install to repair or start the service; inspect the service log if startup fails."
                }
                .to_owned()
            } else if version_skew.is_some() {
                "Members run different builds, so work between them is refused: follow version_skew.hint.".to_owned()
            } else if launch_agent_current == Some(false) {
                "The LaunchAgent predates this build (a fleet upgrade installs through the build it replaces): run elsecall install here to apply it; it restarts the service.".to_owned()
            } else if let Some(first) = blocked.first() {
                elsecall_scheduling::outside_pressure::remedy::next_step(
                    &first.member,
                    &first.blocked,
                    elsecall_contract::scheduling_model::timestamp::Timestamp::now(),
                )
            } else if service_configurations
                .as_ref()
                .and_then(|s| s["members"].as_array())
                .is_some_and(|members| {
                    members.iter().any(|m| {
                        m["sync"]["service"]["current"] == false
                            || !m["sync"]["service"]["rejection"].is_null()
                    })
                })
            {
                "Service configuration needs attention: follow configuration_sync.next_step and each member's service state.".to_owned()
            } else if elsecall::boot_start_cli::missing(session, boot_start) {
                // After the remedies an agent can act on: this one needs an
                // administrator, and the service runs until the next restart.
                elsecall::boot_start_cli::NEXT_STEP.to_owned()
            } else if let Some(step) = unattended
                .as_ref()
                .ok()
                .and_then(elsecall::unattended_cli::next_step)
                .filter(|_| enrolled)
            {
                step
            } else if let Some(first) = warnings.first() {
                elsecall_scheduling::outside_pressure::remedy::warning_step(
                    &first.member,
                    &first.warning,
                    elsecall_contract::scheduling_model::timestamp::Timestamp::now(),
                )
            } else {
                "No action needed.".to_owned()
            };
            output(serde_json::json!({
                "healthy": healthy,
                "state": state,
                "configuration_error": configuration.err().map(|error| serde_json::json!({"code":error.code, "hint":error.hint})),
                "installation_present": installed.as_ref().ok(),
                "installation_error": installed.err(),
                "launch_agent_loaded": loaded.as_ref().ok(),
                "session": session,
                "launch_agent_current": launch_agent_current,
                "boot_start": boot_start,
                "unattended": unattended.as_ref().ok(),
                "unattended_error": unattended.err(),
                "launch_agent_error": loaded.err(),
                "service": health.as_ref().ok(),
                "service_error": health.err(),
                "fleet_enrolled": enrolled,
                "member_identity": membership.as_ref().ok(),
                "member_identity_error": membership.as_ref().err(),
                "member_listener_firewall": firewall,
                "fleet_builds": fleet_builds,
                "fleet_error": fleet_error,
                "version_skew": version_skew,
                "outside_pressure": blocked,
                "outside_pressure_error": outside_pressure_error,
                "outside_warnings": warnings,
                "configuration_sync": service_configurations,
                "paths": {"executable": paths.bin, "launch_agent": paths.agent, "socket": paths.socket(), "log": paths.log()},
                "next_step": next_step,
                "agent_skill": elsecall_lifecycle::agent_skill::health(&paths.home),
            }));
            return Ok(healthy);
        }
        Command::Service {
            command: ServiceCommand::Restart,
        } => {
            // Held until the restarted service answers, so requests meanwhile wait for it.
            let _restarting = installation::restart(&paths, manager)?;
            output(wait_ready(&paths).await?);
        }
        Command::Service {
            command: ServiceCommand::StartAtBoot,
        } => output(elsecall::boot_start_cli::run(&paths, manager)?),
        Command::Service {
            command: ServiceCommand::Unattended,
        } => output(elsecall::unattended_cli::run(&paths, manager)?),
        Command::Serve => {
            elsecall_macos::macos::open_files::raise_service_limit();
            // After an upgrade, the stubs an older build wrote point at this one.
            elsecall_lifecycle::agent_skill::refresh_if_installed(&paths);
            let machine: Arc<dyn elsecall_contract::inspection::MachineInspector> =
                if let Some(file) = elsecall_host::machine_script::load_file() {
                    Arc::new(elsecall_host::machine_script::ScriptedLoad {
                        machine: MacMachine::default(),
                        file,
                    })
                } else if elsecall_contract::idle_load::requested() {
                    Arc::new(elsecall_contract::idle_load::IdleLoad(MacMachine::default()))
                } else {
                    Arc::new(MacMachine::default())
                };
            let speed: Arc<dyn elsecall_contract::scheduling_model::speed::SpeedMeter> =
                match elsecall_host::machine_script::speed() {
                    Some(fixed) => Arc::new(fixed),
                    None => Arc::new(elsecall_macos::macos::core_benchmark::CoreBenchmark),
                };
            let (processes, exits) = MacProcesses::start()?;
            let unattended = elsecall::unattended_cli::reader(&paths)?;
            elsecall::server::serve(
                paths,
                Arc::new(Inspection::new(machine.clone())),
                scheduling::service::Adapters {
                    machine,
                    speed,
                    processes,
                    exits,
                },
                Arc::new(elsecall_macos::macos::process_sampler::MacProcessSampler),
                peer_listener::Settings::from_environment(Arc::new(TailscaleCli))?,
                unattended,
            )
            .await?;
        }
        Command::Fleet(args) => {
            let (data, complete) = fleet_cli::run(&paths, args).await?;
            output(data);
            return Ok(complete);
        }
        Command::Sync(args) => {
            let (data, complete) = elsecall_sync::config_sync_cli::run(&paths, args).await?;
            output(data);
            return Ok(complete);
        }
        Command::Run(_) | Command::Lease { .. } => {
            unreachable!("run and lease are dispatched before other commands")
        }
        Command::Workload(args) => {
            output(elsecall::workload_observation_cli::run(args, &paths).await?)
        }
        Command::Runs { limit } => output(admission_cli::runs(&paths, limit).await?),
        Command::Explain { run_id } => output(admission_cli::explain(&paths, &run_id).await?),
        Command::Report(args) => output(elsecall_reports::report_cli::run(&paths, args).await?),
        Command::Trace(args) => output(elsecall_tuning::trace_cli::run(&paths, args).await?),
        Command::Scorecard(args) => output(elsecall::scorecard_cli::run(&paths, args).await?),
        Command::Rehearse(args) => {
            let result = elsecall::rehearse_cli::run(&paths, args).await?;
            let complete =
                result["cleanup_complete"] == true && result["rehearsal_error"].is_null();
            output(result);
            return Ok(complete);
        }

        Command::Tune(_) => unreachable!("handled before platform and service checks"),
        Command::Simulate(_) => unreachable!("handled before platform and service checks"),
        Command::Skill(_) => unreachable!("handled before platform and service checks"),
        Command::Storage(args) => output(elsecall_workspace::storage::run(&paths, args).await?),
        Command::Worktrees(args) => output(elsecall_workspace::worktrees::run(&paths, args).await?),
        Command::Copies(args) => {
            let (data, clean) = elsecall_workspace::copies_cli::run(&paths, args).await?;
            output(data);
            return Ok(clean);
        }
        Command::Replay(args) => output(elsecall_tuning::replay_cli::run(&paths, args).await?),
        Command::UpgradeHelper { id } => {
            let id = serde_json::from_value(serde_json::Value::String(id)).map_err(|_| {
                Failure::new(
                    "invalid_request",
                    "The upgrade ID is invalid.",
                    "The service starts this helper itself; run elsecall fleet upgrade on the master.",
                )
            })?;
            let phase =
                elsecall_lifecycle::fleet_upgrade::helper::run(&paths, manager, &id).await?;
            output(phase);
        }
    }
    Ok(true)
}

async fn wait_ready(paths: &Paths) -> Result<Health> {
    let ready = async {
        loop {
            if let Ok(health) = client::get::<Health>(&paths.socket(), "/v1/health").await
                && health.version == elsecall_contract::build_identity::VERSION
            {
                return health;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(8), ready).await.map_err(|_| Failure::new(
        "startup_failed",
        "The installation is present but the service did not become ready within eight seconds.",
        "Run elsecall doctor and inspect its log path, then run elsecall service restart. Run elsecall uninstall to remove this installation.",
    ))
}
