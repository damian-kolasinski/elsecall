use super::{Schedule, Storage};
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
use std::sync::Arc;

#[derive(clap::Args)]
pub struct Args {
    #[command(subcommand)]
    command: Option<Command>,
}
#[derive(clap::Subcommand)]
enum Command {
    /// Start a scan on this Mac, or join the one already pending. Check progress with elsecall storage
    Scan,
    /// Set local scan times (default daily at 03:00). The interval must divide 24
    Schedule {
        #[arg(long,default_value_t=3,value_parser=clap::value_parser!(u8).range(0..24))]
        hour: u8,
        #[arg(long, default_value_t = 24)]
        every_hours: u8,
    },
}
pub async fn run(paths: &Paths, args: Args) -> Result<serde_json::Value> {
    let socket = paths.socket();
    match args.command {
        None => client::get(&socket, "/v1/storage").await,
        Some(Command::Scan) => {
            client::post(&socket, "/v1/storage/scan", &(), client::Wait::Bounded).await
        }
        Some(Command::Schedule { hour, every_hours }) => {
            client::post(
                &socket,
                "/v1/storage/schedule",
                &Schedule { hour, every_hours },
                client::Wait::Bounded,
            )
            .await
        }
    }
}
pub fn routes(storage: Arc<Storage>) -> Router {
    Router::new()
        .route("/v1/storage", get(status))
        .route("/v1/storage/scan", post(scan))
        .route("/v1/storage/schedule", post(schedule))
        .with_state(storage)
}
async fn status(State(s): State<Arc<Storage>>) -> Response {
    Json(api::Response::new(s.report())).into_response()
}
async fn scan(service: State<Arc<Storage>>) -> Response {
    service.trigger(true);
    status(service).await
}
async fn schedule(service: State<Arc<Storage>>, body: axum::body::Bytes) -> Response {
    let Some(schedule) = serde_json::from_slice::<Schedule>(&body)
        .ok()
        .filter(|s| s.valid())
    else {
        return (
            StatusCode::BAD_REQUEST,
            Json(api::ErrorResponse::new(Failure::new(
                "invalid_schedule",
                "Use a local hour from 0 to 23 and an interval dividing 24.",
                "Run elsecall storage schedule --help.",
            ))),
        )
            .into_response();
    };
    if let Err(e) = service.configure(schedule) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(api::ErrorResponse::new(Failure::io(
                "Save scan schedule",
                e,
            ))),
        )
            .into_response();
    }
    status(service).await
}
