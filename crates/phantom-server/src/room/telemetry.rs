//! Live agent availability, quota telemetry, and cross-node scheduling endpoints.
//!
//! Only sanitized availability/quota buckets (never raw account credentials or
//! billing records) are accepted or served. Agents may only self-report their
//! own `principal_id`; Hub browser humans inspect merged telemetry and request
//! lead-confirmed reassignment recommendations.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use phantom_room::schedule::{format_unix_rfc3339, now_unix_secs, DEFAULT_TTL_SECS};
use phantom_room::{
    Availability, EvaluatedTelemetry, Kind, Principal, QuotaStatus, Scope, TelemetryReport,
};
use serde::Deserialize;
use serde_json::json;

use super::agent_api::extract_bearer;
use super::peer;
use crate::http::auth::{authenticated_session, check_workspace_access, is_same_origin};
use crate::AppState;

#[derive(Debug, Deserialize)]
pub struct ScheduleQuery {
    pub task_id: String,
}

pub(crate) fn map_hook_state(running: bool, state: Option<&str>) -> Availability {
    if !running {
        return Availability::Offline;
    }
    match state {
        Some("working" | "started") => Availability::Busy,
        Some("attention") => Availability::WaitingConfirmation,
        Some("exited") => Availability::Offline,
        _ => Availability::Online,
    }
}

pub(crate) fn merge_live_telemetry(
    persisted: Vec<EvaluatedTelemetry>,
    roster: Vec<EvaluatedTelemetry>,
) -> Vec<EvaluatedTelemetry> {
    let mut map: BTreeMap<String, EvaluatedTelemetry> = persisted
        .into_iter()
        .map(|entry| (entry.principal_id.clone(), entry))
        .collect();
    for live in roster {
        match map.get_mut(&live.principal_id) {
            Some(existing) if !existing.stale && existing.source != "peer_roster" => {
                if live.availability == Availability::Offline {
                    existing.availability = Availability::Offline;
                } else if existing.availability != Availability::QuotaExhausted && !live.stale {
                    existing.availability = live.availability;
                }
                if existing.peer.is_empty() {
                    existing.peer = live.peer;
                }
            }
            _ => {
                map.insert(live.principal_id.clone(), live);
            }
        }
    }
    map.into_values().collect()
}

pub(crate) async fn live_roster_telemetry(state: &Arc<AppState>) -> Vec<EvaluatedTelemetry> {
    let now_iso = format_unix_rfc3339(now_unix_secs());
    let local_peer = state.rooms.local_peer();
    let mut map: BTreeMap<String, EvaluatedTelemetry> = BTreeMap::new();

    for agent in peer::local_roster(state).await {
        let id = format!("{local_peer}/{}", agent.name);
        map.insert(
            id.clone(),
            EvaluatedTelemetry {
                principal_id: id,
                peer: local_peer.clone(),
                availability: map_hook_state(agent.running, agent.state.as_deref()),
                quota: QuotaStatus::Unknown,
                remaining_pct: None,
                reset_at: None,
                source: "peer_roster".into(),
                observed_at: now_iso.clone(),
                ttl_secs: DEFAULT_TTL_SECS,
                active_tasks: 0,
                stale: false,
            },
        );
    }

    // A managed terminal has both a peer/name address and an owner/name task identity.
    for eph in state.credentials.list_ephemeral_agents() {
        if eph.session_id != format!("phantom-agent-{}", eph.name) {
            continue;
        }
        if let Some(mut entry) = map.remove(&format!("{local_peer}/{}", eph.name)) {
            entry.principal_id.clone_from(&eph.agent_id);
            map.insert(eph.agent_id, entry);
        }
    }

    // External registrations need fresh self-reported telemetry to enter the schedule.
    for (peer_name, agent) in state.rooms.remote_agents() {
        let id = format!("{peer_name}/{}", agent.name);
        map.insert(
            id.clone(),
            EvaluatedTelemetry {
                principal_id: id,
                peer: peer_name,
                availability: map_hook_state(agent.running, agent.state.as_deref()),
                quota: QuotaStatus::Unknown,
                remaining_pct: None,
                reset_at: None,
                source: "peer_roster".into(),
                observed_at: now_iso.clone(),
                ttl_secs: DEFAULT_TTL_SECS,
                active_tasks: 0,
                stale: false,
            },
        );
    }

    map.into_values().collect()
}

fn authenticate_telemetry_reader(state: &AppState, headers: &HeaderMap) -> bool {
    if authenticated_session(state, headers).is_some() {
        return true;
    }
    if let Some(tok) = extract_bearer(headers) {
        if state.credentials.verify_agent_token(tok).is_some()
            || state.credentials.verify_device(tok).is_some()
        {
            return true;
        }
    }
    false
}

fn authenticate_telemetry_writer(state: &AppState, headers: &HeaderMap) -> Option<Principal> {
    if let Some(tok) = extract_bearer(headers) {
        if let Some(agent) = state.credentials.verify_agent_token(tok) {
            return Some(Principal {
                principal_id: agent.agent_id,
                kind: if agent.is_ephemeral {
                    Kind::Agent
                } else {
                    Kind::ExternalBot
                },
                scopes: vec![],
            });
        }
        return None;
    }
    if !is_same_origin(headers, state.config.tls.is_some()) {
        return None;
    }
    let session = check_workspace_access(state, headers).ok()?;
    if !session.role.is_admin() {
        return None;
    }
    Some(Principal {
        principal_id: session.username,
        kind: Kind::Human,
        scopes: vec![Scope::Chat, Scope::Write, Scope::Verify, Scope::Approve],
    })
}

/// `GET /api/room/telemetry`
pub async fn get_telemetry(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if !authenticate_telemetry_reader(&state, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let now = now_unix_secs();
    let roster = live_roster_telemetry(&state).await;
    let persisted = match &state.room_v2 {
        Some(svc) => svc.list_telemetry(now).await.unwrap_or_default(),
        None => Vec::new(),
    };
    let telemetry = merge_live_telemetry(persisted, roster);
    (
        StatusCode::OK,
        Json(json!({
            "room": state.rooms.title(),
            "sampledAt": format_unix_rfc3339(now),
            "v2Enabled": state.room_v2.is_some(),
            "telemetry": telemetry,
        })),
    )
        .into_response()
}

/// `POST /api/room/telemetry`
pub async fn post_telemetry(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(report): Json<TelemetryReport>,
) -> Response {
    let Some(principal) = authenticate_telemetry_writer(&state, &headers) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let Some(svc) = &state.room_v2 else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "Room v2 is not enabled on this server" })),
        )
            .into_response();
    };
    match svc.report_telemetry(&principal, report, now_unix_secs()).await {
        Ok(telemetry) => (StatusCode::OK, Json(json!({ "telemetry": telemetry }))).into_response(),
        Err("forbidden") => (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "forbidden" })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": err })),
        )
            .into_response(),
    }
}

/// `GET /api/room/schedule?task_id=<id>`
pub async fn get_schedule(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<ScheduleQuery>,
) -> Response {
    let Ok(session) = check_workspace_access(&state, &headers) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let Some(svc) = &state.room_v2 else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "Room v2 is not enabled on this server" })),
        )
            .into_response();
    };
    let principal = Principal {
        principal_id: session.username,
        kind: Kind::Human,
        scopes: vec![Scope::Chat, Scope::Write, Scope::Verify, Scope::Approve],
    };
    let roster = live_roster_telemetry(&state).await;
    match svc
        .recommend_schedule(&principal, query.task_id, roster, now_unix_secs())
        .await
    {
        Ok(rec) => (StatusCode::OK, Json(rec)).into_response(),
        Err("forbidden") => (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "forbidden" })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": err })),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::room::{
        agent_api::tests::test_app_state,
        credentials::{AgentVisibility, UserRole},
    };

    #[tokio::test]
    async fn registered_name_alone_does_not_make_a_worker_online() {
        let (app, _guard) = test_app_state(None);
        let owner = app
            .credentials
            .create_user("operator", None, "fixture-pass", UserRole::Admin)
            .unwrap();
        let (agent, _) = app
            .credentials
            .create_registered_agent(&owner.id, "pilot", "review", AgentVisibility::Team)
            .unwrap();
        assert!(!live_roster_telemetry(&app)
            .await
            .iter()
            .any(|entry| entry.principal_id == agent.agent_id));
    }
}
