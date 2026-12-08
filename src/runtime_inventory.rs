//! The runtime check used at admission and before dispatch. Peers answer the
//! enrolled master through the authenticated placement channel.
use axum::{
    Json,
    body::Bytes,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use elsecall_contract::{api, failure::Result, scheduling_model::request::IosRuntime};
use elsecall_fleet::fleet::{Fleet, PlacementAuthority};
use elsecall_peers::peer_client;
use elsecall_scheduling::placed::not_in_fleet;
use elsecall_tools::simulator_runtimes;
use std::sync::Arc;

pub(crate) const ROUTE: &str = "/peer/v1/placements/ios-runtime";

pub(crate) async fn probe(_: PlacementAuthority, body: Bytes) -> Response {
    let Ok(runtime) = serde_json::from_slice::<IosRuntime>(&body) else {
        return elsecall_api_response::failure(
            StatusCode::BAD_REQUEST,
            elsecall_contract::scheduling_model::request::invalid(
                "Invalid simulator runtime requirement.",
            ),
        );
    };
    if let Err(failure) = runtime.validate() {
        return elsecall_api_response::failure(StatusCode::BAD_REQUEST, failure);
    }
    match simulator_runtimes::has_ios_runtime(&runtime).await {
        Ok(matches) => Json(api::Response::new(matches)).into_response(),
        Err(error) => elsecall_api_response::failure(StatusCode::SERVICE_UNAVAILABLE, error),
    }
}

pub(crate) async fn check(
    fleet: Option<Arc<Fleet>>,
    member: String,
    local: bool,
    required: IosRuntime,
) -> Result<bool> {
    if local {
        return simulator_runtimes::has_ios_runtime(&required).await;
    }
    let fleet = fleet.ok_or_else(|| not_in_fleet(&member))?;
    let roster = fleet.roster()?;
    let peer = roster
        .members()
        .iter()
        .find(|peer| peer.name.as_str() == member)
        .ok_or_else(|| not_in_fleet(&member))?;
    peer_client::call(
        fleet.key(),
        peer,
        hyper::Method::POST,
        ROUTE,
        Some(&required),
        peer_client::PEER_TIMEOUT,
    )
    .await
}
