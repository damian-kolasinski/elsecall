//! Local inspection, admission, installation and fleet membership, with platform and
//! transport adapters.
pub mod add_mac_cli;
pub mod boot_start_cli;
mod fleet_callers;
pub mod fleet_cli;
mod fleet_copies;
pub mod nearby_cli;
pub mod outside_pressure_api;
pub mod peer_api;
pub mod peer_listener;
mod piped_password;
mod placement_config_sync;
mod placement_pins;
pub mod root_shell;
mod run_workspace_pins;
mod runtime_inventory;
pub mod server;
pub mod ui_app;
pub mod unattended_cli;
pub mod uninstall;
mod unlock_cli;
mod workspace_check_api;
mod worktree_survey;

pub mod state_sizes;

pub mod simulate_cli;

pub mod rehearse_cli;

pub mod rehearsal_compare;
pub mod scorecard_cli;
pub mod workload_observation_cli;
