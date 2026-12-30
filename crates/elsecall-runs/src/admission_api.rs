//! The local HTTP interface of admission, a driving adapter of the scheduler.
use crate::run_workspaces::RunWorkspaces;
use axum::{
    Extension, Json, Router,
    body::Bytes,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use elsecall_contract::api;
use elsecall_contract::failure::Result;
use elsecall_contract::scheduling_model::timestamp::Timestamp;
use elsecall_contract::scheduling_model::{request, run_id::RunId};
use elsecall_host::local_access::LocalCaller;
use elsecall_scheduling::service::{OnHandover, Scheduler};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::sync::Arc;

pub const MAXIMUM_LISTED: u32 = 500;

/// The admissions route as a caller that asks the next service again, when a
/// service handover ends its request before the decision, calls it. Services that
/// predate the parameter ignore it. A request without it is treated as one whose
/// caller would fail at a handover, so an update waits for it while it queues.
pub const ADMISSIONS_ASKING_AGAIN: &str = "/v1/admissions?on_handover=ask_again";

#[derive(Deserialize)]
struct Admitting {
    /// `ask_again`; any other value is a caller this service does not know to.
    on_handover: Option<String>,
}
impl Admitting {
    fn on_handover(&self) -> OnHandover {
        match self.on_handover.as_deref() {
            Some("ask_again") => OnHandover::AsksAgain,
            _ => OnHandover::Fails,
        }
    }
}

/// `workspaces` learns the root of every run admitted from a working tree.
pub fn routes(scheduler: Arc<Scheduler>, workspaces: Arc<RunWorkspaces>) -> Router {
    Router::new()
        .route("/v1/admissions", post(admit))
        .route("/v1/runs", get(runs))
        .route("/v1/runs/{id}", get(record))
        .route("/v1/runs/{id}/command", post(command_started))
        .route("/v1/runs/{id}/reboot-hold", post(reboot_hold))
        .route("/v1/runs/{id}/end", post(run_ended))
        .route("/v1/runs/{id}/observation", post(observation))
        .route("/v1/runs/{id}/placed", post(placed_report))
        .route("/v1/leases/release", post(release))
        .layer(Extension(workspaces))
        .with_state(scheduler)
}

fn respond<T: Serialize>(result: Result<T>) -> Response {
    match result {
        Ok(data) => Json(api::Response::new(data)).into_response(),
        Err(failure) => {
            let status = match failure.code.as_str() {
                "invalid_request" => StatusCode::BAD_REQUEST,
                "not_found" => StatusCode::NOT_FOUND,
                "fleet_busy"
                | "request_too_large"
                | "deadline_skipped"
                | "member_unavailable"
                | "runtime_unavailable"
                | "runtime_unverified"
                | "config_sync_failed"
                | "cancelled" => StatusCode::CONFLICT,
                _ => StatusCode::INTERNAL_SERVER_ERROR,
            };
            (status, Json(api::ErrorResponse::new(failure))).into_response()
        }
    }
}

/// Request bodies are validated here, at the boundary, as untrusted input.
fn parse<T: DeserializeOwned>(body: &Bytes) -> Result<T> {
    serde_json::from_slice(body).map_err(|_| request::invalid("The request body is not valid."))
}
fn run_id(text: &str) -> Result<RunId> {
    RunId::parse(text).ok_or_else(|| request::invalid("Run IDs look like r-3f9a0c41d2b7."))
}
fn peer(peer: &LocalCaller) -> Result<u32> {
    peer.pid
        .ok_or_else(|| request::invalid("The requesting process could not be identified."))
}

async fn admit(
    State(scheduler): State<Arc<Scheduler>>,
    Extension(caller): Extension<LocalCaller>,
    Extension(workspaces): Extension<Arc<RunWorkspaces>>,
    Query(admitting): Query<Admitting>,
    body: Bytes,
) -> Response {
    let result = async {
        let request: request::AdmissionRequest = parse(&body)?;
        // A lease holds capacity for work that is not a run, so its working tree says
        // nothing about which tools runs need.
        let root = request
            .workspace
            .as_ref()
            .filter(|_| request.kind == request::Kind::Run)
            .filter(|_| !elsecall_contract::labels::rules::synthetic(request.label.as_deref()))
            .map(|workspace| std::path::PathBuf::from(&workspace.root));
        let grant = scheduler
            .request_on_handover(peer(&caller)?, request, admitting.on_handover())
            .await?;
        if let Some(root) = root {
            // Only remembers where runs started, for planning tools; the run
            // goes ahead whatever happens to the record.
            tokio::task::spawn_blocking(move || {
                if workspaces.record(&root, Timestamp::now()).is_err() {
                    elsecall_host::service_log!("{{\"event\":\"run_workspaces_unwritten\"}}");
                }
            });
        }
        Ok(grant)
    };
    respond(result.await)
}

#[derive(Deserialize)]
struct Listing {
    limit: Option<u32>,
}
async fn runs(State(scheduler): State<Arc<Scheduler>>, Query(listing): Query<Listing>) -> Response {
    respond(scheduler.runs(listing.limit.unwrap_or(50).clamp(1, MAXIMUM_LISTED)))
}
async fn record(State(scheduler): State<Arc<Scheduler>>, Path(id): Path<String>) -> Response {
    respond(run_id(&id).and_then(|id| scheduler.record(&id)))
}
async fn reboot_hold(
    State(scheduler): State<Arc<Scheduler>>,
    Extension(caller): Extension<LocalCaller>,
    Path(id): Path<String>,
) -> Response {
    respond((|| {
        scheduler.hold_for_reboot(peer(&caller)?, &run_id(&id)?)
    })())
}

async fn command_started(
    State(scheduler): State<Arc<Scheduler>>,
    Extension(caller): Extension<LocalCaller>,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    respond((|| {
        scheduler.command_started(peer(&caller)?, &run_id(&id)?, parse(&body)?)
    })())
}
async fn run_ended(
    State(scheduler): State<Arc<Scheduler>>,
    Extension(caller): Extension<LocalCaller>,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    respond((|| {
        scheduler.run_ended(peer(&caller)?, &run_id(&id)?, parse(&body)?)
    })())
}
async fn placed_report(
    State(scheduler): State<Arc<Scheduler>>,
    Extension(caller): Extension<LocalCaller>,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    respond((|| {
        scheduler.placed_report(peer(&caller)?, &run_id(&id)?, parse(&body)?)
    })())
}

async fn release(
    State(scheduler): State<Arc<Scheduler>>,
    Extension(caller): Extension<LocalCaller>,
    body: Bytes,
) -> Response {
    respond((|| scheduler.release(peer(&caller)?, parse(&body)?))())
}

async fn observation(
    State(scheduler): State<Arc<Scheduler>>,
    Extension(caller): Extension<LocalCaller>,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    respond((|| {
        if body.len() > elsecall_contract::scheduling_model::workload_metadata::MAXIMUM_JSON_BYTES {
            return Err(request::invalid("Workload observation is too large."));
        }
        scheduler.observe_workload(peer(&caller)?, &run_id(&id)?, parse(&body)?)
    })())
}
