//! Runtime choice for the command the CLI parsed.
use super::Command;
use tokio::runtime::{Builder, Runtime};

pub(super) fn for_command(command: &Command) -> Runtime {
    // A one-shot local query needs only the calling thread. Keep the worker
    // pool for service and command execution, which can use block_in_place.
    let query = match command {
        Command::Status | Command::Machine | Command::Runs { .. } | Command::Explain { .. } => true,
        Command::Fleet(args) => args.is_query(),
        _ => false,
    };
    let mut builder = if query {
        Builder::new_current_thread()
    } else {
        Builder::new_multi_thread()
    };
    builder
        .enable_all()
        .build()
        .expect("start the command runtime")
}
