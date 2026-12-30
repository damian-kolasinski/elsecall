//! `elsecall worktrees` and the local routes behind it.
use super::{Status, Worktrees, judgment::Outcome, keep_list::Unchanged, sessions::Elsewhere};
use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use elsecall_contract::{
    api,
    failure::{Failure, Result},
};
use elsecall_host::{client, paths::Paths};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(clap::Args)]
#[command(
    args_conflicts_with_subcommands = true,
    after_help = "Only reports: no command here deletes, moves or changes a worktree.\n\nOutcomes: stale (nobody owns it and deleting it would lose nothing), needs_decision (nobody owns it, but it holds what its reasons name) and kept (somebody or something needs it, or a check could not tell). This version does not look at everything a deletion could lose, so it never reports stale.\n\nThe report names folders and branches and stays on this Mac."
)]
pub struct Args {
    #[command(subcommand)]
    command: Option<Command>,
    /// List only worktrees with this outcome; the counts stay complete
    #[arg(long, value_enum)]
    outcome: Option<Wanted>,
    /// Counts in place of the lists, as while waiting for a scan
    #[arg(long, conflicts_with = "outcome")]
    summary: bool,
}
#[derive(Clone, Copy, clap::ValueEnum)]
enum Wanted {
    Stale,
    NeedsDecision,
    Kept,
}
#[derive(clap::Subcommand)]
enum Command {
    /// Start a scan on this Mac, or join the one already pending. Check progress with elsecall worktrees --summary
    Scan,
    /// Always keep a worktree, or every worktree in a folder. Without a path, list what is kept
    Keep { path: Option<PathBuf> },
    /// Take a path off the keep list
    Unkeep { path: PathBuf },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Folder {
    path: PathBuf,
}

pub async fn run(paths: &Paths, args: Args) -> Result<serde_json::Value> {
    let socket = paths.socket();
    let status = async || client::get_large::<Status>(&socket, "/v1/worktrees").await;
    match args.command {
        None => {
            let mut status = status().await?;
            if args.summary {
                return Ok(serde_json::to_value(status.summary()).expect("a summary serializes"));
            }
            if let (Some(report), Some(wanted)) = (&mut status.report, args.outcome) {
                let wanted = match wanted {
                    Wanted::Stale => Outcome::Stale,
                    Wanted::NeedsDecision => Outcome::NeedsDecision,
                    Wanted::Kept => Outcome::Kept,
                };
                report.worktrees.retain(|judged| judged.outcome == wanted);
            }
            Ok(serde_json::to_value(status).expect("a status serializes"))
        }
        Some(Command::Scan) => {
            post_to(
                &socket,
                "/v1/worktrees/scan",
                &Elsewhere::from_environment(),
            )
            .await
        }
        Some(Command::Keep { path: None }) => {
            let kept = status().await?.kept.ok_or_else(unreadable)?;
            Ok(serde_json::json!({ "kept": kept }))
        }
        Some(Command::Keep { path: Some(path) }) => {
            let path = path.canonicalize().map_err(|_| not_a_folder(&path))?;
            post_to(&socket, "/v1/worktrees/keep", &Folder { path }).await
        }
        Some(Command::Unkeep { path }) => {
            // A path that is gone can still be taken off the list.
            let path = path
                .canonicalize()
                .or_else(|_| std::path::absolute(&path))
                .map_err(|e| Failure::io("Resolve the path", e))?;
            post_to(&socket, "/v1/worktrees/unkeep", &Folder { path }).await
        }
    }
}

async fn post_to<T: DeserializeOwned>(
    socket: &Path,
    route: &str,
    body: &impl Serialize,
) -> Result<T> {
    client::post(socket, route, body, client::Wait::Bounded).await
}

fn not_a_folder(path: &Path) -> Failure {
    Failure::new(
        "invalid_worktree",
        format!("{} is not a folder on this Mac.", path.display()),
        "Pass the path of a worktree from elsecall worktrees, or a folder that holds some.",
    )
}

fn unreadable() -> Failure {
    Failure::new(
        "keep_list_unreadable",
        "The list of worktrees to keep cannot be read, so every worktree is kept.",
        "Run elsecall doctor to find Elsecall's state directory, then repair or remove worktrees/keep.json in it.",
    )
}

pub fn routes(worktrees: Arc<Worktrees>) -> Router {
    Router::new()
        .route("/v1/worktrees", get(status))
        .route("/v1/worktrees/scan", post(scan))
        .route("/v1/worktrees/keep", post(keep))
        .route("/v1/worktrees/unkeep", post(unkeep))
        .with_state(worktrees)
}

async fn status(State(worktrees): State<Arc<Worktrees>>) -> Response {
    Json(api::Response::new(worktrees.status())).into_response()
}

async fn scan(
    State(worktrees): State<Arc<Worktrees>>,
    Json(elsewhere): Json<Elsewhere>,
) -> Response {
    if !elsewhere.is_absolute() {
        let failure = Failure::new(
            "invalid_tool_path",
            "The place of a tool or its data is not an absolute path.",
            "Run elsecall worktrees scan, which finds them.",
        );
        return refused(StatusCode::BAD_REQUEST, failure);
    }
    worktrees.scan(elsewhere);
    // Only that it is running: the last report can be large.
    let status = Status {
        report: None,
        ..worktrees.status()
    };
    Json(api::Response::new(status)).into_response()
}

async fn keep(State(worktrees): State<Arc<Worktrees>>, Json(asked): Json<Folder>) -> Response {
    if !asked.path.is_dir() {
        return refused(StatusCode::BAD_REQUEST, not_a_folder(&asked.path));
    }
    match worktrees.keep(&asked.path) {
        Ok(kept) => list(&kept),
        Err(unchanged) => not_changed(&asked.path, unchanged),
    }
}

async fn unkeep(State(worktrees): State<Arc<Worktrees>>, Json(asked): Json<Folder>) -> Response {
    match worktrees.take_off(&asked.path) {
        Ok(kept) => list(&kept),
        Err(unchanged) => not_changed(&asked.path, unchanged),
    }
}

fn not_changed(asked: &Path, unchanged: Unchanged) -> Response {
    match unchanged {
        Unchanged::Failed(failure) => refused(StatusCode::INTERNAL_SERVER_ERROR, failure),
        Unchanged::Unreadable => refused(StatusCode::INTERNAL_SERVER_ERROR, unreadable()),
        Unchanged::NotListed { kept_by } => {
            let hint = match kept_by {
                Some(folder) => format!(
                    "It is kept because {} is on the list, with everything inside. Unkeep that folder instead.",
                    folder.display()
                ),
                None => "Run elsecall worktrees keep to see the list.".into(),
            };
            let message = format!("{} is not on the keep list.", asked.display());
            refused(
                StatusCode::NOT_FOUND,
                Failure::new("worktree_not_kept", message, hint),
            )
        }
    }
}

fn list(kept: &[PathBuf]) -> Response {
    Json(api::Response::new(serde_json::json!({ "kept": kept }))).into_response()
}

fn refused(status: StatusCode, failure: Failure) -> Response {
    (status, Json(api::ErrorResponse::new(failure))).into_response()
}
