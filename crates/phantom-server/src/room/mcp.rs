//! Remote MCP (Model Context Protocol) server for external agents.
//!
//! Exposes `POST /mcp/room` (JSON-RPC 2.0 over Streamable HTTP) and
//! `GET /mcp/room` (capability/SSE check), authenticated strictly via
//! `Authorization: Bearer <agent-token>`.
//!
//! Security boundary:
//! - Only `room_post`, `room_history`, `room_tasks`, `room_update_task`, and
//!   `room_propose_decision` are generally available. Bootstrap dispatch is opt-in.
//! - Agents NEVER receive `decision:approve`, `decision.resolve`, PTY, shell,
//!   or filesystem access.
//! - Invalid or revoked tokens always fail immediately with HTTP `401`.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use phantom_room::{Kind, Principal, Scope};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::agent_api::{extract_bearer, format_room_post_text};
use super::credentials::{validate_agent_name, AgentVisibility, VerifiedAgent, AGENT_SCOPES};
use super::{peer, Participant, Refused};
use crate::AppState;

pub const DEFAULT_PROTOCOL_VERSION: &str = "2025-03-26";
const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];
const DEFAULT_HISTORY_LIMIT: usize = 20;
const MAX_HISTORY_LIMIT: usize = 200;
const MAX_SYNC_PAGES: usize = 64;

#[derive(Debug, Deserialize)]
struct JsonRpcRequest {
    jsonrpc: String,
    #[serde(default)]
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProjectedTask {
    pub task_id: String,
    pub version: u64,
    pub stage: String,
    pub delivery: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivery_id: Option<String>,
    pub attempt: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub creator: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assignee: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verifier: Option<String>,
    #[serde(default)]
    pub source_messages: Vec<Value>,
    #[serde(default)]
    pub scope: Vec<Value>,
    #[serde(default)]
    pub acceptance: Vec<Value>,
    #[serde(default)]
    pub paused: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pause_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collaboration: Option<Value>,
    #[serde(default)]
    pub shard_reports: BTreeMap<String, Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arbitration: Option<Value>,
    pub decisions: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TaskUpdateAction {
    Claim,
    PeerStored,
    Acked,
    Started,
    Submitted,
    ArtifactVerified,
    ArtifactFailed,
    ShardReport,
}

impl TaskUpdateAction {
    fn required_scope(self) -> &'static str {
        match self {
            Self::Claim | Self::PeerStored | Self::Acked => "task:claim",
            Self::Started
            | Self::Submitted
            | Self::ArtifactVerified
            | Self::ArtifactFailed
            | Self::ShardReport => "task:update",
        }
    }

    fn receipt_kind(self) -> &'static str {
        match self {
            Self::Claim | Self::Acked => "acked",
            Self::PeerStored => "peer_stored",
            Self::Started => "started",
            Self::Submitted => "submitted",
            Self::ArtifactVerified => "artifact_verified",
            Self::ArtifactFailed => "artifact_failed",
            Self::ShardReport => "shard.report",
        }
    }
}

// --------------------------------------------------------------- pure helpers

pub(crate) fn negotiate_protocol_version(requested: Option<&str>) -> &'static str {
    if let Some(req) = requested {
        if let Some(&matched) = SUPPORTED_PROTOCOL_VERSIONS.iter().find(|&&v| v == req) {
            return matched;
        }
    }
    DEFAULT_PROTOCOL_VERSION
}

/// Validates a `room_update_task` action against the strict agent allowlist and
/// the caller's scopes. Explicitly forbids decision approval actions.
pub(crate) fn validate_task_update_action(
    raw_action: &str,
    scopes: &[String],
) -> Result<TaskUpdateAction, String> {
    let normalized = raw_action.trim().to_ascii_lowercase();
    if matches!(
        normalized.as_str(),
        "approve" | "decision:approve" | "decision.resolve" | "resolve" | "decision_resolve"
    ) {
        return Err("agents are not permitted to approve or resolve decisions".into());
    }
    let action = match normalized.as_str() {
        "claim" => TaskUpdateAction::Claim,
        "peer_stored" => TaskUpdateAction::PeerStored,
        "ack" | "acked" => TaskUpdateAction::Acked,
        "start" | "started" => TaskUpdateAction::Started,
        "submit" | "submitted" => TaskUpdateAction::Submitted,
        "artifact_verified" => TaskUpdateAction::ArtifactVerified,
        "artifact_failed" => TaskUpdateAction::ArtifactFailed,
        "shard_report" | "shard.report" => TaskUpdateAction::ShardReport,
        other => {
            return Err(format!(
                "unsupported task action {other:?}; expected claim, peer_stored, acked, started, submitted, artifact_verified, artifact_failed, or shard_report"
            ))
        }
    };
    let needed = action.required_scope();
    if !scopes.iter().any(|s| s == needed) {
        return Err(format!("missing required agent scope {needed:?}"));
    }
    Ok(action)
}

/// Folds Room v2 event envelopes into a per-task projection summary.
pub(crate) fn project_tasks(events: &[Value]) -> Vec<ProjectedTask> {
    let mut map: BTreeMap<String, ProjectedTask> = BTreeMap::new();
    for ev in events {
        let Some(task_id) = ev.get("task_id").and_then(Value::as_str) else {
            continue;
        };
        let entry = map
            .entry(task_id.to_string())
            .or_insert_with(|| ProjectedTask {
                task_id: task_id.to_string(),
                version: 0,
                stage: "open".to_string(),
                delivery: String::new(),
                delivery_id: None,
                attempt: 0,
                creator: None,
                assignee: None,
                goal: None,
                workspace_id: None,
                verifier: None,
                source_messages: Vec::new(),
                scope: Vec::new(),
                acceptance: Vec::new(),
                paused: false,
                pause_reason: None,
                collaboration: None,
                shard_reports: BTreeMap::new(),
                arbitration: None,
                decisions: BTreeMap::new(),
            });
        if let Some(v) = ev.get("version").and_then(Value::as_u64) {
            if v > entry.version {
                entry.version = v;
            }
        }
        if let Some(did) = ev.get("delivery_id").and_then(Value::as_str) {
            entry.delivery_id = Some(did.to_string());
        }
        if let Some(att) = ev.get("attempt").and_then(Value::as_u64) {
            entry.attempt = att;
        }
        let kind = ev.get("kind").and_then(Value::as_str).unwrap_or_default();
        let data = ev.get("data").unwrap_or(&Value::Null);
        if matches!(kind, "task.created" | "task.message_linked") {
            if let Some(src) = data.get("source_message") {
                entry.source_messages.push(src.clone());
            }
        }
        match kind {
            "task.created" => {
                entry.scope = data["scope"].as_array().cloned().unwrap_or_default();
                entry.acceptance = data["acceptance"].as_array().cloned().unwrap_or_default();
                entry.stage = "open".to_string();
                entry.creator = ev
                    .get("actor_id")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                entry.assignee = data
                    .get("assignee")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                entry.goal = data
                    .get("goal")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                entry.workspace_id = data
                    .get("workspace_id")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                entry.verifier = data
                    .get("verifier")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                entry.collaboration = data.get("collaboration").cloned();
            }
            "task.paused" => {
                entry.paused = true;
                entry.pause_reason = data
                    .get("reason")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
            }
            "task.resumed" => {
                entry.paused = false;
                entry.pause_reason = None;
            }
            "shard.reported" => {
                if let Some(sid) = data.get("shard_id").and_then(Value::as_str) {
                    entry.shard_reports.insert(sid.to_string(), data.clone());
                }
            }
            "collaboration.revealed" => {
                if let Some(obj) = entry.collaboration.as_mut().and_then(Value::as_object_mut) {
                    obj.insert("revealed".into(), json!(true));
                }
            }
            "collaboration.arbitrated" => {
                entry.arbitration = Some(data.clone());
            }
            "task.reassigned" => {
                if let Some(a) = data.get("assignee").and_then(Value::as_str) {
                    entry.assignee = Some(a.to_string());
                }
            }
            "task.verifier_set" => {
                if let Some(v) = data.get("verifier").and_then(Value::as_str) {
                    entry.verifier = Some(v.to_string());
                }
            }
            "task.cancelled" => entry.stage = "cancelled".to_string(),
            "task.accepted" => entry.stage = "done".to_string(),
            "task.returned" => entry.stage = "in_progress".to_string(),
            "registered" | "peer_stored" | "injected" | "unknown" | "acked" => {
                entry.delivery = kind.to_string();
            }
            "started" => {
                entry.stage = "in_progress".to_string();
            }
            "submitted" => {
                entry.stage = "in_review".to_string();
            }
            "decision.opened" | "decision.revised" => {
                if let Some(did) = data.get("decision_id").and_then(Value::as_str) {
                    let mut card = data.clone();
                    if let Some(obj) = card.as_object_mut() {
                        obj.insert("status".into(), json!("pending"));
                    }
                    entry.decisions.insert(did.to_string(), card);
                }
            }
            "decision.resolved" => {
                if let Some(did) = data.get("decision_id").and_then(Value::as_str) {
                    let card = entry
                        .decisions
                        .entry(did.to_string())
                        .or_insert_with(|| json!({ "decision_id": did }));
                    if let Some(obj) = card.as_object_mut() {
                        obj.insert("status".into(), json!("resolved"));
                        if let Some(choice) = data.get("choice_id") {
                            obj.insert("choice_id".into(), choice.clone());
                        }
                    }
                }
            }
            _ => {}
        }
    }
    map.into_values().collect()
}

/// Canonical MCP tool catalog exposed by `/mcp/room`.
/// Never exposes `decision:approve`, PTY, shell, or filesystem tools.
pub(crate) fn tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "room_post",
            "description": "Post a message to Phantom Room v1 chat under this agent's identity.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text": { "type": "string", "description": "Message text to post in the room." },
                    "to": { "type": "string", "description": "Optional target participant to @mention (e.g. alice/frontend)." }
                },
                "required": ["text"]
            }
        }),
        json!({
            "name": "room_history",
            "description": "Read recent messages from Phantom Room v1 chat.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "description": "Maximum number of recent messages to return (default 20)." },
                    "since": { "type": "integer", "minimum": 0, "description": "Return messages with seq greater than this value." }
                }
            }
        }),
        json!({
            "name": "room_tasks",
            "description": "List Room v2 tasks visible to this agent, including projected stage, delivery state, and pending dispatches.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "after": { "type": "integer", "minimum": 0, "description": "Optional event sequence watermark (default 0)." }
                }
            }
        }),
        json!({
            "name": "room_update_task",
            "description": "Claim or update progress on a Room v2 task assigned to this agent (claim, peer_stored, acked, started, submitted). Cannot approve decisions.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": { "type": "string", "description": "Room v2 task ID." },
                    "action": {
                        "type": "string",
                        "enum": ["claim", "peer_stored", "acked", "started", "submitted", "artifact_verified", "artifact_failed", "shard_report"],
                        "description": "Task lifecycle receipt action."
                    },
                    "delivery_id": { "type": "string", "description": "Optional delivery ID (auto-resolved if omitted)." },
                    "event_id": { "type": "string", "minLength": 1, "maxLength": 128, "description": "Stable key for a submission or artifact report. Reuse on retry and change for each new report." },
                    "attempt": { "type": "integer", "minimum": 1, "description": "Optional attempt number (auto-resolved if omitted)." },
                    "context": { "type": "string", "description": "Execution context description for started." },
                    "worktree_id": { "type": "string", "description": "Optional worktree identifier for started." },
                    "evidence": { "type": "string", "description": "Required proof of receipt when acknowledging unknown delivery." },
                    "baseline": { "type": "string", "description": "Optional baseline identifier for acked/started." },
                    "changes": { "type": "array", "items": { "type": "string" }, "description": "Summary of changes for submitted." },
                    "artifacts": { "type": "array", "items": { "type": "object" }, "description": "Produced artifacts for submitted." },
                    "checks": { "type": "array", "items": { "type": "object" }, "description": "Verification checks for submitted." },
                    "gaps": { "type": "array", "items": { "type": "string" }, "description": "Known gaps for submitted." },
                    "ref": { "type": "string", "description": "Artifact ref for artifact_verified/artifact_failed." },
                    "sha256": { "type": "string", "description": "Artifact SHA-256 digest for artifact_verified." },
                    "bytes": { "type": "integer", "description": "Artifact byte size for artifact_verified." },
                    "reason": { "type": "string", "description": "Failure reason for artifact_failed." },
                    "shard_id": { "type": "string", "description": "Shard ID for shard_report." },
                    "input": { "type": "string", "description": "Shard input scope for shard_report." },
                    "command": { "type": "string", "description": "Executed command for shard_report." },
                    "exit_code": { "type": "integer", "description": "Command exit code for shard_report." },
                    "summary": { "type": "string", "description": "Report summary for shard_report." }
                },
                "required": ["task_id", "action"]
            }
        }),
        json!({
            "name": "room_propose_decision",
            "description": "Propose a Room v2 decision card for human approval on a task owned by this agent. Agents cannot approve decisions.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": { "type": "string", "description": "Task ID blocked by this decision." },
                    "decision_id": { "type": "string", "description": "Unique decision ID (auto-generated if omitted)." },
                    "category": {
                        "type": "string",
                        "enum": ["scope", "prototype", "policy", "first_run", "final_acceptance"],
                        "description": "Decision category (default scope)."
                    },
                    "subject_ref": { "type": "string", "description": "Reference to what the decision is about (defaults to task_id)." },
                    "background": { "type": "string", "description": "Context explaining why a human decision is needed." },
                    "choices": {
                        "type": "array",
                        "minItems": 2,
                        "items": {
                            "type": "object",
                            "properties": {
                                "choice_id": { "type": "string" },
                                "label": { "type": "string" },
                                "impact": { "type": "string" }
                            },
                            "required": ["choice_id", "label", "impact"]
                        }
                    },
                    "recommended": { "type": "string", "description": "Recommended choice_id from choices." },
                    "rationale": { "type": "string", "description": "Why the recommended choice is preferred." },
                    "no_action": { "type": "string", "description": "Impact of taking no action." },
                    "evidence": { "type": "array", "items": { "type": "string" }, "description": "Supporting evidence links or notes." },
                    "approvers": { "type": "array", "items": { "type": "string" }, "description": "Human approver usernames (defaults to agent owner)." },
                    "expected_version": { "type": "integer", "minimum": 1, "description": "Expected task version (auto-resolved if omitted)." },
                    "revision": { "type": "integer", "minimum": 1, "description": "Decision revision (1 opens a new card, >1 revises)." }
                },
                "required": ["task_id", "background", "choices", "recommended", "rationale"]
            }
        }),
    ]
}

fn rpc_ok(id: Value, result: Value) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result,
        })),
    )
        .into_response()
}

fn rpc_err(id: Value, code: i64, message: impl Into<String>) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": code,
                "message": message.into(),
            }
        })),
    )
        .into_response()
}

fn tool_ok(id: Value, payload: Value) -> Response {
    let text = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string());
    rpc_ok(
        id,
        json!({
            "content": [{ "type": "text", "text": text }],
            "structuredContent": payload,
            "isError": false,
        }),
    )
}

fn tool_err(id: Value, message: impl Into<String>) -> Response {
    rpc_ok(
        id,
        json!({
            "content": [{ "type": "text", "text": message.into() }],
            "isError": true,
        }),
    )
}

fn random_id(prefix: &str) -> String {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).expect("system RNG unavailable");
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("{prefix}_{hex}")
}

/// Authenticates an agent bearer token for `/mcp/room`.
/// Device Tokens and browser Cookies are strictly rejected here.
fn authenticate_agent(state: &AppState, headers: &HeaderMap) -> Option<VerifiedAgent> {
    let token = extract_bearer(headers)?;
    state.credentials.verify_agent_token(token)
}

/// Builds the Room v2 `Principal` for an external/managed agent.
/// When Hub terminal auto-injection (`PHANTOM_ROOM_V2_TERMINAL=1`) is enabled,
/// local ephemeral terminals stay `Kind::Agent` so injection receipts remain
/// mandatory before acknowledgement. When terminal auto-injection is disabled,
/// explicit MCP/CLI calls operate in pull mode (`Kind::ExternalBot`).
fn agent_v2_principal_with_inbox(
    agent: &VerifiedAgent,
    allow_write: bool,
    terminal_inbox: bool,
) -> Principal {
    let scopes = if allow_write {
        vec![Scope::Write]
    } else {
        vec![]
    };
    Principal {
        principal_id: agent.agent_id.clone(),
        kind: if agent.is_ephemeral && terminal_inbox {
            Kind::Agent
        } else {
            Kind::ExternalBot
        },
        scopes,
    }
}

fn agent_v2_principal(agent: &VerifiedAgent, allow_write: bool) -> Principal {
    agent_v2_principal_with_inbox(agent, allow_write, super::inbox::enabled())
}

pub(crate) async fn load_agent_tasks(
    service: &Arc<phantom_room::Service>,
    principal: &Principal,
    after: u64,
) -> Result<(Vec<ProjectedTask>, Vec<Value>, u64), String> {
    let mut events = Vec::new();
    let mut cursor = after;
    for _ in 0..MAX_SYNC_PAGES {
        let (batch, next) = service
            .sync_events(principal, cursor)
            .await
            .map_err(|e| format!("room v2 sync failed: {e}"))?;
        events.extend(batch);
        if next == cursor {
            break;
        }
        cursor = next;
    }
    let pending = service
        .pending_jobs(principal)
        .await
        .map_err(|e| format!("room v2 pending lookup failed: {e}"))?;
    Ok((project_tasks(&events), pending, cursor))
}

// ------------------------------------------------------------------ handlers

/// Authenticates a Hub-only peer-bridged managed agent request carrying
/// `x-room-peer-proof` + `x-room-peer-agent`. Rejects any spoofed or revoked
/// peer header immediately with 401.
fn authenticate_peer_bridged_agent(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<Option<VerifiedAgent>, StatusCode> {
    let Some(raw_agent) = headers.get("x-room-peer-agent") else {
        return Ok(None);
    };
    if state.peer_link.is_configured() {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let proof = headers
        .get("x-room-peer-proof")
        .and_then(|v| v.to_str().ok())
        .ok_or(StatusCode::UNAUTHORIZED)?;
    let peer = state
        .credentials
        .verify_peer(proof)
        .ok_or(StatusCode::UNAUTHORIZED)?;
    let raw_name = raw_agent.to_str().map_err(|_| StatusCode::UNAUTHORIZED)?;
    let name = validate_agent_name(raw_name).map_err(|_| StatusCode::UNAUTHORIZED)?;
    Ok(Some(VerifiedAgent {
        id: format!("peer:{}:{name}", peer.peer_id),
        owner: peer.owner,
        agent_id: format!("{}/{name}", peer.peer_name),
        name,
        role: "peer-managed".to_string(),
        visibility: AgentVisibility::Team,
        scopes: AGENT_SCOPES.iter().map(|s| (*s).to_string()).collect(),
        is_ephemeral: false,
        token_hash: peer.token_hash,
    }))
}

/// `GET /mcp/room`
/// Streamable HTTP / SSE capability check. Requires a valid non-revoked Agent Token.
pub async fn handle_get(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some(agent) = authenticate_agent(&state, &headers) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let wants_sse = headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|a| a.contains("text/event-stream"));
    let peer_bridged = state.peer_link.is_configured() && agent.is_ephemeral;
    let agent_id = if peer_bridged {
        format!("{}/{}", state.rooms.local_peer(), agent.name)
    } else {
        agent.agent_id.clone()
    };
    let info = json!({
        "protocol": "mcp",
        "protocolVersion": DEFAULT_PROTOCOL_VERSION,
        "room": state.rooms.title(),
        "agentId": agent_id,
        "v2Enabled": state.room_v2.is_some() || peer_bridged,
        "tools": agent_tools(&state, &agent)
            .into_iter()
            .filter_map(|t| t.get("name").and_then(Value::as_str).map(ToOwned::to_owned))
            .collect::<Vec<_>>(),
    });
    if wants_sse {
        let body = format!("event: ready\ndata: {info}\n\n");
        (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "text/event-stream; charset=utf-8"),
                (header::CACHE_CONTROL, "no-cache"),
            ],
            body,
        )
            .into_response()
    } else {
        (StatusCode::OK, Json(info)).into_response()
    }
}

// Explicit origin binding prevents forwarding a local Agent Token after re-pairing.
async fn proxy_mcp(state: &AppState, headers: &HeaderMap, body: Bytes) -> Result<Response, StatusCode> {
    let (cfg, mut cancel) = state.peer_link.current_link().ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let _permit = state.peer_link.try_acquire_v2_proxy().ok_or(StatusCode::TOO_MANY_REQUESTS)?;
    let token = extract_bearer(headers).ok_or(StatusCode::UNAUTHORIZED)?;
    let base = cfg.hub_url.trim_end_matches('/');
    let url = reqwest::Url::parse(base).map_err(|_| StatusCode::BAD_GATEWAY)?;
    if headers["x-room-hub"].to_str().ok() != Some(base)
        || headers.contains_key("x-room-peer-proof")
        || headers.contains_key("x-room-peer-agent")
        || url.path() != "/" || url.query().is_some() || url.fragment().is_some()
        || !url.username().is_empty() || url.password().is_some()
        || !(url.scheme() == "https" || url.scheme() == "http" && url.host_str() == Some("127.0.0.1"))
    {
        return Err(StatusCode::FORBIDDEN);
    }
    let request: Value = serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    match request["method"].as_str() {
        Some("initialize" | "notifications/initialized" | "tools/list" | "ping") => (),
        Some("tools/call") if matches!(request["params"]["name"].as_str(),
            Some("room_tasks" | "room_update_task" | "room_propose_decision")) => (),
        _ => return Err(StatusCode::FORBIDDEN),
    }
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(15));
    let bad = |_| StatusCode::BAD_GATEWAY;
    if let Some(path) = cfg.ca_path.as_deref().or(state.config.room.ca.as_deref()) {
        let pem = tokio::fs::read(path).await.map_err(|_| StatusCode::BAD_GATEWAY)?;
        builder = builder.add_root_certificate(reqwest::Certificate::from_pem(&pem).map_err(bad)?);
    }
    let mut proof = axum::http::HeaderValue::from_str(&cfg.peer_token).map_err(|_| StatusCode::BAD_GATEWAY)?;
    proof.set_sensitive(true);
    let send = async {
        let mut response = builder.build().map_err(bad)?
            .post(format!("{base}/mcp/room"))
            .bearer_auth(token)
            .header("x-room-peer-proof", proof)
            .header(header::CONTENT_TYPE, "application/json")
            .body(body).send().await.map_err(bad)?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(bad)? {
            if bytes.len() + chunk.len() > 8 * 1024 * 1024 {
                return Err(StatusCode::BAD_GATEWAY);
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok((response.status(), [(header::CONTENT_TYPE, "application/json")], bytes).into_response())
    };
    tokio::select! {
        result = send => result,
        _ = cancel.changed() => Err(StatusCode::SERVICE_UNAVAILABLE),
    }
}

// Forwards a local managed agent's MCP call from a paired Peer to the Hub,
// proving Peer identity with `x-room-peer-proof` and binding the verified
// local agent name in `x-room-peer-agent`. Never leaks the local agent token.
async fn proxy_local_agent_mcp(
    state: &AppState,
    agent: &VerifiedAgent,
    body: Bytes,
) -> Result<Response, StatusCode> {
    let (cfg, mut cancel) = state
        .peer_link
        .current_link()
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let _permit = state
        .peer_link
        .try_acquire_v2_proxy()
        .ok_or(StatusCode::TOO_MANY_REQUESTS)?;
    let base = cfg.hub_url.trim_end_matches('/');
    let url = reqwest::Url::parse(base).map_err(|_| StatusCode::BAD_GATEWAY)?;
    if url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || !(url.scheme() == "https"
            || (url.scheme() == "http" && url.host_str() == Some("127.0.0.1")))
    {
        return Err(StatusCode::BAD_GATEWAY);
    }
    let request: Value = serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    match request["method"].as_str() {
        Some("initialize" | "notifications/initialized" | "tools/list" | "ping") => (),
        Some("tools/call")
            if matches!(
                request["params"]["name"].as_str(),
                Some(
                    "room_post"
                        | "room_history"
                        | "room_tasks"
                        | "room_update_task"
                        | "room_propose_decision"
                )
            ) => {}
        _ => return Err(StatusCode::FORBIDDEN),
    }
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(15));
    let bad = |_| StatusCode::BAD_GATEWAY;
    if let Some(path) = cfg.ca_path.as_deref().or(state.config.room.ca.as_deref()) {
        let pem = tokio::fs::read(path).await.map_err(|_| StatusCode::BAD_GATEWAY)?;
        builder = builder.add_root_certificate(reqwest::Certificate::from_pem(&pem).map_err(bad)?);
    }
    let mut proof =
        axum::http::HeaderValue::from_str(&cfg.peer_token).map_err(|_| StatusCode::BAD_GATEWAY)?;
    proof.set_sensitive(true);
    let peer_agent =
        axum::http::HeaderValue::from_str(&agent.name).map_err(|_| StatusCode::BAD_REQUEST)?;
    let send = async {
        let mut response = builder
            .build()
            .map_err(bad)?
            .post(format!("{base}/mcp/room"))
            .header("x-room-peer-proof", proof)
            .header("x-room-peer-agent", peer_agent)
            .header(header::CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .await
            .map_err(bad)?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(bad)? {
            if bytes.len() + chunk.len() > 8 * 1024 * 1024 {
                return Err(StatusCode::BAD_GATEWAY);
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok((
            response.status(),
            [(header::CONTENT_TYPE, "application/json")],
            bytes,
        )
            .into_response())
    };
    tokio::select! {
        result = send => result,
        _ = cancel.changed() => Err(StatusCode::SERVICE_UNAVAILABLE),
    }
}

/// `POST /mcp/room`
/// JSON-RPC 2.0 MCP endpoint. Requires a valid non-revoked Agent Token or a
/// Hub-verified paired Peer bridge header.
pub async fn handle_post(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if headers.contains_key("x-room-hub") {
        return proxy_mcp(&state, &headers, body).await.into_response();
    }
    let agent = match authenticate_peer_bridged_agent(&state, &headers) {
        Ok(Some(bridged)) => bridged,
        Err(status) => return status.into_response(),
        Ok(None) => {
            if let Some(proof) = headers.get("x-room-peer-proof") {
                if state.peer_link.is_configured()
                    || proof
                        .to_str()
                        .ok()
                        .and_then(|t| state.credentials.verify_peer(t))
                        .is_none()
                {
                    return StatusCode::UNAUTHORIZED.into_response();
                }
            }
            let Some(local_agent) = authenticate_agent(&state, &headers) else {
                return StatusCode::UNAUTHORIZED.into_response();
            };
            if state.peer_link.is_configured() && local_agent.is_ephemeral {
                return proxy_local_agent_mcp(&state, &local_agent, body)
                    .await
                    .into_response();
            }
            local_agent
        }
    };
    let req: JsonRpcRequest = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(e) => return rpc_err(Value::Null, -32700, format!("parse error: {e}")),
    };
    if req.jsonrpc != "2.0" {
        return rpc_err(
            req.id.unwrap_or(Value::Null),
            -32600,
            "invalid request: jsonrpc must be \"2.0\"",
        );
    }

    match req.method.as_str() {
        "notifications/initialized" => match req.id {
            Some(id) => rpc_ok(id, json!({})),
            None => StatusCode::ACCEPTED.into_response(),
        },
        "initialize" => {
            let id = req.id.unwrap_or(Value::Null);
            let requested_version = req
                .params
                .as_ref()
                .and_then(|p| p.get("protocolVersion"))
                .and_then(Value::as_str);
            let version = negotiate_protocol_version(requested_version);
            rpc_ok(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": {
                        "tools": { "listChanged": false }
                    },
                    "serverInfo": {
                        "name": "phantom-room",
                        "version": env!("CARGO_PKG_VERSION"),
                    },
                    "instructions": format!(
                        "Connected to Phantom Room {:?} as {}. Call tools/list to discover authorized operations.",
                        state.rooms.title(),
                        agent.agent_id
                    )
                }),
            )
        }
        "ping" => rpc_ok(req.id.unwrap_or(Value::Null), json!({})),
        "tools/list" => rpc_ok(
            req.id.unwrap_or(Value::Null),
            json!({ "tools": agent_tools(&state, &agent) }),
        ),
        "tools/call" => {
            let id = req.id.unwrap_or(Value::Null);
            let params = req.params.unwrap_or(Value::Null);
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return rpc_err(id, -32602, "missing tool name");
            };
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            dispatch_tool(&state, &agent, id, name, args).await
        }
        other if other.starts_with("notifications/") && req.id.is_none() => {
            StatusCode::ACCEPTED.into_response()
        }
        other => rpc_err(
            req.id.unwrap_or(Value::Null),
            -32601,
            format!("method not found: {other}"),
        ),
    }
}

async fn dispatch_tool(
    state: &Arc<AppState>,
    agent: &VerifiedAgent,
    id: Value,
    name: &str,
    args: Value,
) -> Response {
    match name {
        "room_post" => tool_room_post(state, agent, id, args),
        "room_history" => tool_room_history(state, id, args),
        "room_roster" => tool_room_roster(state, agent, id, args).await,
        "room_dispatch_task" => tool_room_dispatch_task(state, agent, id, args).await,
        "room_manage_task" => tool_room_manage_task(state, agent, id, args).await,
        "room_tasks" => tool_room_tasks(state, agent, id, args).await,
        "room_update_task" => tool_room_update_task(state, agent, id, args).await,
        "room_propose_decision" => tool_room_propose_decision(state, agent, id, args).await,
        other => rpc_err(id, -32601, format!("unknown tool: {other}")),
    }
}

fn tool_room_post(
    state: &Arc<AppState>,
    agent: &VerifiedAgent,
    id: Value,
    args: Value,
) -> Response {
    if !agent.scopes.iter().any(|s| s == "room:post") {
        return tool_err(id, "missing required agent scope \"room:post\"");
    }
    let Some(raw_text) = args.get("text").and_then(Value::as_str) else {
        return rpc_err(id, -32602, "room_post requires string argument \"text\"");
    };
    let to = args.get("to").and_then(Value::as_str);
    let text = format_room_post_text(raw_text, to);
    let from = match agent.agent_id.split_once('/') {
        Some((peer_or_owner, name)) => Participant::agent(peer_or_owner, name),
        None => Participant::agent(&agent.owner, &agent.name),
    };
    let display = from.display();
    let online = state.online_room_agents();
    match state
        .rooms
        .post_with_online(from, text.clone(), Vec::new(), &online)
    {
        Ok(Some(msg)) => {
            peer::fanout(state, &msg);
            tool_ok(
                id,
                json!({
                    "seq": msg.seq,
                    "from": display,
                    "text": msg.text,
                }),
            )
        }
        Ok(None) => tool_ok(
            id,
            json!({
                "seq": Value::Null,
                "from": display,
                "text": text,
            }),
        ),
        Err(Refused::Invalid(why)) => tool_err(id, why),
        Err(Refused::HubUnreachable) => tool_err(id, "not connected to room hub"),
    }
}

fn tool_room_history(state: &Arc<AppState>, id: Value, args: Value) -> Response {
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(1, MAX_HISTORY_LIMIT))
        .unwrap_or(DEFAULT_HISTORY_LIMIT);
    let since = args.get("since").and_then(Value::as_u64);
    let mut messages = state.rooms.history(since);
    if messages.len() > limit {
        let start = messages.len() - limit;
        messages = messages.split_off(start);
    }
    tool_ok(
        id,
        json!({
            "room": state.rooms.title(),
            "count": messages.len(),
            "messages": messages,
        }),
    )
}

fn bootstrap_grant<'a>(
    state: &'a AppState,
    agent: &VerifiedAgent,
) -> Option<&'a crate::config::BootstrapDispatch> {
    let grant = super::dispatch::bound_grant(state)?;
    (!agent.is_ephemeral
        && grant.registration_id == agent.id
        && super::dispatch::active(state, grant, "automatic"))
    .then_some(grant)
}

fn agent_tools(state: &AppState, agent: &VerifiedAgent) -> Vec<Value> {
    let mut tools = tool_definitions();
    if let Some(grant) = bootstrap_grant(state, agent) {
        tools.push(json!({
            "name": "room_dispatch_task",
            "description": "Dispatch one approved task by ID. Repeat the same ID to retry safely.",
            "inputSchema": {
                "type":"object", "additionalProperties":false, "required":["task_id"],
                "properties":{"task_id":{"type":"string","enum":grant.tasks.keys().collect::<Vec<_>>()}}
            }
        }));
        return tools;
    }
    if let Ok(policy) = super::dispatch::can_agent_dispatch(state, agent) {
        if matches!(
            policy.effective_mode,
            phantom_room::DispatchMode::Batch | phantom_room::DispatchMode::Automatic
        ) {
            tools.push(json!({
                "name": "room_roster",
                "description": "Inspect live executors across Hub and paired peers (availability, quota, role, active tasks), current dispatch mode, and optional schedule recommendation.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "task_id": { "type": "string", "description": "Optional task ID to compute schedule recommendation for." }
                    }
                }
            }));
            tools.push(json!({
                "name": "room_dispatch_task",
                "description": "Create and dispatch a Room v2 task (Automatic mode) or stage a proposed task for Hub admin batch confirmation (Batch Confirm mode). Pass assignee=\"auto\" to pick the top healthy executor.",
                "inputSchema": {
                    "type": "object",
                    "required": ["goal", "assignee", "scope", "acceptance"],
                    "properties": {
                        "task_id": { "type": "string", "description": "Optional stable task ID (auto-generated if omitted)." },
                        "goal": { "type": "string", "description": "Concrete task objective." },
                        "assignee": { "type": "string", "description": "Target executor (<peer>/<agent>, <owner>/<agent>, or \"auto\")." },
                        "scope": { "type": "array", "items": { "type": "string" }, "minItems": 1, "description": "Allowed files/modules in scope." },
                        "acceptance": { "type": "array", "items": { "type": "string" }, "minItems": 1, "description": "Verifiable acceptance criteria." },
                        "verifier": { "type": "string", "description": "Optional verifier principal (defaults to Hub admin owner)." },
                        "reason": { "type": "string", "description": "Why this executor was chosen." },
                        "depends_on": { "type": "array", "items": { "type": "string" } },
                        "forbidden": { "type": "array", "items": { "type": "string" } },
                        "artifacts": { "type": "array", "items": { "type": "object" } },
                        "request_id": { "type": "string" },
                        "notify": { "type": "boolean", "description": "Notify assignee in Room chat (default true)." }
                    }
                }
            }));
            tools.push(json!({
                "name": "room_manage_task",
                "description": "Track recovery and routine verification on project tasks: retry stalled delivery, reassign (or cancel+reopen with force_reopen=true), cancel, or verify (accept/return with evidence in Automatic mode). Never approves human decisions.",
                "inputSchema": {
                    "type": "object",
                    "required": ["task_id", "action"],
                    "properties": {
                        "task_id": { "type": "string" },
                        "action": { "type": "string", "enum": ["retry", "reassign", "cancel", "verify"] },
                        "assignee": { "type": "string", "description": "Target executor for reassign (omit or \"auto\" for schedule recommendation)." },
                        "reason": { "type": "string", "description": "Required for reassign, cancel, and verify(return)." },
                        "force_reopen": { "type": "boolean", "description": "Cancel a stalled/in-progress task and create a replacement task on the new executor." },
                        "verdict": { "type": "string", "enum": ["accept", "return"], "description": "Required for verify." },
                        "evidence": { "type": "array", "items": { "type": "string" }, "description": "Required verification evidence for verify." }
                    }
                }
            }));
        }
    }
    tools
}

async fn tool_room_roster(
    state: &Arc<AppState>,
    agent: &VerifiedAgent,
    id: Value,
    args: Value,
) -> Response {
    let task_id = args
        .get("task_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match super::dispatch::list_executors_with_telemetry(state, &agent.owner, task_id).await {
        Ok(payload) => tool_ok(id, payload),
        Err(err) => tool_err(id, err),
    }
}

async fn tool_room_dispatch_task(
    state: &Arc<AppState>,
    agent: &VerifiedAgent,
    id: Value,
    args: Value,
) -> Response {
    if state.config.room.bootstrap_dispatch.is_some() {
        return bootstrap_dispatch(state, agent, id, args).await;
    }
    if let Err(err) = super::dispatch::can_agent_dispatch(state, agent) {
        return tool_err(id, err);
    }
    let spec: super::dispatch::DynamicTaskSpec = match serde_json::from_value(args) {
        Ok(spec) => spec,
        Err(err) => return rpc_err(id, -32602, format!("invalid room_dispatch_task arguments: {err}")),
    };
    match super::dispatch::dispatch_or_stage_task(
        state,
        &agent_v2_principal(agent, true),
        &agent.owner,
        spec,
    )
    .await
    {
        Ok(resp) => tool_ok(id, resp),
        Err(err) => tool_err(id, err),
    }
}

async fn tool_room_manage_task(
    state: &Arc<AppState>,
    agent: &VerifiedAgent,
    id: Value,
    args: Value,
) -> Response {
    if let Err(err) = super::dispatch::can_agent_dispatch(state, agent) {
        return tool_err(id, err);
    }
    let Some(task_id) = args
        .get("task_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
    else {
        return rpc_err(id, -32602, "room_manage_task requires string argument \"task_id\"");
    };
    let Some(action_raw) = args.get("action").and_then(Value::as_str) else {
        return rpc_err(id, -32602, "room_manage_task requires string argument \"action\"");
    };
    let normalized = action_raw.trim().to_ascii_lowercase();
    if matches!(
        normalized.as_str(),
        "approve" | "decision:approve" | "decision.resolve" | "resolve"
    ) {
        return tool_err(id, "agents are not permitted to approve or resolve human decisions");
    }
    let action = match normalized.as_str() {
        "retry" => super::dispatch::TaskManageAction::Retry { task_id },
        "reassign" => {
            let reason = args
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let assignee = args
                .get("assignee")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let force_reopen = args
                .get("force_reopen")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            super::dispatch::TaskManageAction::Reassign {
                task_id,
                assignee,
                reason,
                force_reopen,
            }
        }
        "cancel" => {
            let reason = args
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            super::dispatch::TaskManageAction::Cancel { task_id, reason }
        }
        "verify" => {
            let verdict = args
                .get("verdict")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let evidence: Vec<String> = args
                .get("evidence")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            let reason = args
                .get("reason")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            super::dispatch::TaskManageAction::Verify {
                task_id,
                verdict,
                evidence,
                reason,
            }
        }
        other => {
            return rpc_err(
                id,
                -32602,
                format!("unsupported action {other:?}; expected retry, reassign, cancel, or verify"),
            );
        }
    };
    match super::dispatch::manage_dispatched_task(
        state,
        &agent_v2_principal(agent, true),
        &agent.owner,
        action,
    )
    .await
    {
        Ok(resp) => tool_ok(id, resp),
        Err(err) => tool_err(id, err),
    }
}

async fn bootstrap_dispatch(
    state: &Arc<AppState>,
    agent: &VerifiedAgent,
    id: Value,
    args: Value,
) -> Response {
    let _guard = state.credentials.dispatch_lock.lock().await;
    let Some(grant) = bootstrap_grant(state, agent) else {
        return tool_err(id, "no active bootstrap grant");
    };
    let Some(task_id) = args["task_id"].as_str().filter(|_| args.as_object().is_some_and(|a| a.len() == 1)) else {
        return rpc_err(id, -32602, "only task_id is accepted");
    };
    match super::dispatch::create(
        state,
        grant,
        &agent_v2_principal(agent, true),
        &agent.owner,
        task_id,
    )
    .await
    {
        Ok(resp) => tool_ok(id, resp),
        Err(err) => tool_err(id, err),
    }
}

async fn tool_room_tasks(
    state: &Arc<AppState>,
    agent: &VerifiedAgent,
    id: Value,
    args: Value,
) -> Response {
    let Some(service) = &state.room_v2 else {
        return tool_err(id, "Room v2 is not enabled on this server");
    };
    let after = args.get("after").and_then(Value::as_u64).unwrap_or(0);
    let principal = agent_v2_principal(agent, false);
    match load_agent_tasks(service, &principal, after).await {
        Ok((mut tasks, pending, mut watermark)) => {
            if let Ok(policy) = super::dispatch::can_agent_dispatch(state, agent) {
                if matches!(
                    policy.effective_mode,
                    phantom_room::DispatchMode::Batch | phantom_room::DispatchMode::Automatic
                ) {
                    let admin_reader = super::dispatch::human_admin_principal(&agent.owner);
                    if let Ok((proj_tasks, _, proj_watermark)) =
                        load_agent_tasks(service, &admin_reader, after).await
                    {
                        watermark = watermark.max(proj_watermark);
                        let mut by_id: BTreeMap<String, ProjectedTask> = tasks
                            .into_iter()
                            .map(|t| (t.task_id.clone(), t))
                            .collect();
                        for pt in proj_tasks {
                            if pt.workspace_id.as_deref() == Some(policy.ctx.project_id.as_str())
                                && !by_id.contains_key(&pt.task_id)
                            {
                                let is_blind_reviewer = pt
                                    .collaboration
                                    .as_ref()
                                    .is_some_and(|c| {
                                        c.get("mode").and_then(Value::as_str)
                                            == Some("blind_review")
                                            && c.get("revealed").and_then(Value::as_bool)
                                                != Some(true)
                                            && c.get("reviewers")
                                                .and_then(Value::as_array)
                                                .is_some_and(|r| {
                                                    r.iter().any(|x| x == &agent.agent_id)
                                                })
                                    });
                                if !is_blind_reviewer {
                                    by_id.insert(pt.task_id.clone(), pt);
                                }
                            }
                        }
                        tasks = by_id.into_values().collect();
                    }
                }
            }
            tool_ok(
                id,
                json!({
                    "room": service.room(),
                    "agentId": agent.agent_id,
                    "tasks": tasks,
                    "pending": pending,
                    "watermark": watermark,
                }),
            )
        }
        Err(e) => tool_err(id, e),
    }
}

async fn tool_room_update_task(
    state: &Arc<AppState>,
    agent: &VerifiedAgent,
    id: Value,
    args: Value,
) -> Response {
    let Some(service) = &state.room_v2 else {
        return tool_err(id, "Room v2 is not enabled on this server");
    };
    let Some(task_id) = args
        .get("task_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return rpc_err(
            id,
            -32602,
            "room_update_task requires string argument \"task_id\"",
        );
    };
    let Some(raw_action) = args.get("action").and_then(Value::as_str) else {
        return rpc_err(
            id,
            -32602,
            "room_update_task requires string argument \"action\"",
        );
    };
    let action = match validate_task_update_action(raw_action, &agent.scopes) {
        Ok(a) => a,
        Err(e) => return tool_err(id, e),
    };

    let principal = agent_v2_principal(agent, false);
    let (tasks, pending, _) = match load_agent_tasks(service, &principal, 0).await {
        Ok(data) => data,
        Err(e) => return tool_err(id, e),
    };
    let projected = tasks.iter().find(|t| t.task_id == task_id);
    let pending_job = pending
        .iter()
        .find(|p| p.get("task_id").and_then(Value::as_str) == Some(task_id));

    let delivery_id = args
        .get("delivery_id")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .or_else(|| {
            pending_job
                .and_then(|p| p.get("delivery_id"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
        })
        .or_else(|| projected.and_then(|t| t.delivery_id.clone()));
    let attempt = args
        .get("attempt")
        .and_then(Value::as_u64)
        .or_else(|| pending_job.and_then(|p| p.get("attempt")).and_then(Value::as_u64))
        .or_else(|| projected.map(|t| t.attempt).filter(|&n| n > 0));

    let (Some(delivery_id), Some(attempt)) = (delivery_id, attempt) else {
        return tool_err(
            id,
            format!("task {task_id:?} not found or not assigned to {}", agent.agent_id),
        );
    };

    // A delivery has one storage confirmation, acceptance and start. Submissions
    // and artifact reports can repeat, so clients identify each logical report.
    let report_id = match args.get("event_id") {
        None => None,
        Some(Value::String(key)) if !key.trim().is_empty() && key.len() <= 128 => Some(key),
        Some(_) => return rpc_err(id, -32602, "event_id must be a non-empty string up to 128 bytes"),
    };
    let event_id = |kind: &str| match kind {
        "peer_stored" | "acked" | "started" => format!("mcp:{delivery_id}:{kind}"),
        _ => match report_id {
            Some(key) => format!("mcp:{delivery_id}:report:{key}"),
            None => random_id("mcp"),
        },
    };

    // For ergonomic `claim`, step through `peer_stored` first when the task is
    // still in `registered` delivery state (unless Hub terminal inbox owns it).
    let terminal_inbox = agent.is_ephemeral && super::inbox::enabled();
    if terminal_inbox && action == TaskUpdateAction::PeerStored {
        return tool_err(id, "terminal storage is confirmed by the receiver");
    }
    if !terminal_inbox && action == TaskUpdateAction::Claim
        && projected.is_some_and(|t| t.delivery == "registered")
    {
        let store_receipt = json!({
            "v": 2,
            "room_id": service.room(),
            "task_id": task_id,
            "kind": "peer_stored",
            "event_id": event_id("peer_stored"),
            "attempt": attempt,
            "delivery_id": delivery_id,
            "recipient": agent.agent_id,
            "data": {},
        });
        match service.apply_write(&principal, store_receipt, true).await {
            Ok(resp) if matches!(resp["result"].as_str(), Some("ok" | "replay")) => {}
            Ok(resp) => return tool_err(id, format!("claim step peer_stored failed: {resp}")),
            Err(e) => return tool_err(id, format!("claim step peer_stored failed: {e}")),
        }
    }

    let data = match action {
        TaskUpdateAction::PeerStored => json!({}),
        TaskUpdateAction::Claim | TaskUpdateAction::Acked => {
            let mut d = serde_json::Map::new();
            if let Some(proof) = args.get("evidence").and_then(Value::as_str) {
                d.insert("evidence".into(), json!(proof));
            }
            if let Some(b) = args.get("baseline").and_then(Value::as_str) {
                d.insert("baseline".into(), json!(b));
            }
            Value::Object(d)
        }
        TaskUpdateAction::Started => {
            let mut d = serde_json::Map::new();
            if let Some(wt) = args.get("worktree_id").and_then(Value::as_str) {
                d.insert("worktree_id".into(), json!(wt));
            }
            let ctx = args
                .get("context")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("mcp");
            if !d.contains_key("worktree_id") || args.get("context").is_some() {
                d.insert("context".into(), json!(ctx));
            }
            if let Some(b) = args.get("baseline").and_then(Value::as_str) {
                d.insert("baseline".into(), json!(b));
            }
            Value::Object(d)
        }
        TaskUpdateAction::Submitted => json!({
            "changes": args.get("changes").and_then(Value::as_array).cloned().unwrap_or_default(),
            "artifacts": args.get("artifacts").and_then(Value::as_array).cloned().unwrap_or_default(),
            "checks": args.get("checks").and_then(Value::as_array).cloned().unwrap_or_default(),
            "gaps": args.get("gaps").and_then(Value::as_array).cloned().unwrap_or_default(),
        }),
        TaskUpdateAction::ArtifactVerified => json!({
            "ref": args.get("ref").cloned().unwrap_or(Value::Null),
            "sha256": args.get("sha256").cloned().unwrap_or(Value::Null),
            "bytes": args.get("bytes").cloned().unwrap_or(Value::Null),
        }),
        TaskUpdateAction::ArtifactFailed => json!({
            "ref": args.get("ref").cloned().unwrap_or(Value::Null),
            "reason": args.get("reason").cloned().unwrap_or_else(|| json!("verification failed")),
        }),
        TaskUpdateAction::ShardReport => json!({
            "shard_id": args.get("shard_id").cloned().unwrap_or(Value::Null),
            "input": args.get("input").cloned().unwrap_or(Value::Null),
            "command": args.get("command").cloned().unwrap_or(Value::Null),
            "exit_code": args.get("exit_code").cloned().unwrap_or(Value::Null),
            "summary": args.get("summary").cloned().unwrap_or(Value::Null),
        }),
    };

    let receipt = json!({
        "v": 2,
        "room_id": service.room(),
        "task_id": task_id,
        "kind": action.receipt_kind(),
        "event_id": event_id(action.receipt_kind()),
        "attempt": attempt,
        "delivery_id": delivery_id,
        "recipient": agent.agent_id,
        "data": data,
    });

    match service.apply_write(&principal, receipt, true).await {
        Ok(resp) => {
            let ok = matches!(resp["result"].as_str(), Some("ok" | "replay"));
            if ok {
                tool_ok(id, resp)
            } else {
                tool_err(id, format!("room v2 rejected update: {resp}"))
            }
        }
        Err(e) => tool_err(id, format!("room v2 update failed: {e}")),
    }
}

async fn tool_room_propose_decision(
    state: &Arc<AppState>,
    agent: &VerifiedAgent,
    id: Value,
    args: Value,
) -> Response {
    let Some(service) = &state.room_v2 else {
        return tool_err(id, "Room v2 is not enabled on this server");
    };
    if !agent.scopes.iter().any(|s| s == "decision:propose") {
        return tool_err(id, "missing required agent scope \"decision:propose\"");
    }
    if agent.scopes.iter().any(|s| s == "decision:approve") {
        return tool_err(id, "agent principal must never carry decision:approve");
    }

    let Some(task_id) = args
        .get("task_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return rpc_err(
            id,
            -32602,
            "room_propose_decision requires string argument \"task_id\"",
        );
    };
    let Some(background) = args
        .get("background")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return rpc_err(
            id,
            -32602,
            "room_propose_decision requires string argument \"background\"",
        );
    };
    let Some(choices) = args
        .get("choices")
        .and_then(Value::as_array)
        .filter(|a| a.len() >= 2)
    else {
        return rpc_err(
            id,
            -32602,
            "room_propose_decision requires array \"choices\" with at least 2 entries",
        );
    };
    let Some(recommended) = args
        .get("recommended")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return rpc_err(
            id,
            -32602,
            "room_propose_decision requires string argument \"recommended\"",
        );
    };
    let Some(rationale) = args
        .get("rationale")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return rpc_err(
            id,
            -32602,
            "room_propose_decision requires string argument \"rationale\"",
        );
    };

    // Agents propose decisions with `Scope::Write` and NEVER `Scope::Approve`.
    let principal = agent_v2_principal(agent, true);
    let expected_version = match args.get("expected_version").and_then(Value::as_u64) {
        Some(v) => v,
        None => {
            let (tasks, _, _) = match load_agent_tasks(service, &principal, 0).await {
                Ok(data) => data,
                Err(e) => return tool_err(id, e),
            };
            match tasks.iter().find(|t| t.task_id == task_id) {
                Some(t) if t.version > 0 => t.version,
                _ => {
                    return tool_err(
                        id,
                        format!("task {task_id:?} not found or not visible to {}", agent.agent_id),
                    )
                }
            }
        }
    };

    let decision_id = args
        .get("decision_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| random_id("dec"));
    let category = args
        .get("category")
        .and_then(Value::as_str)
        .unwrap_or("scope");
    let subject_ref = args
        .get("subject_ref")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(task_id);
    let no_action = args
        .get("no_action")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("task remains blocked until a human resolves this decision");
    let evidence = args
        .get("evidence")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .cloned()
        .unwrap_or_else(|| vec![json!(format!("proposed by {}", agent.agent_id))]);
    let approvers = args
        .get("approvers")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .cloned()
        .unwrap_or_else(|| vec![json!(agent.owner)]);
    let revision = args.get("revision").and_then(Value::as_u64).unwrap_or(1);
    let cmd_kind = if revision > 1 {
        "decision.revise"
    } else {
        "decision.open"
    };

    let command = json!({
        "v": 2,
        "room_id": service.room(),
        "task_id": task_id,
        "kind": cmd_kind,
        "request_id": random_id("req"),
        "expected_version": expected_version,
        "data": {
            "decision_id": decision_id,
            "revision": revision,
            "category": category,
            "subject_ref": subject_ref,
            "background": background,
            "choices": choices,
            "recommended": recommended,
            "rationale": rationale,
            "no_action": no_action,
            "evidence": evidence,
            "approvers": approvers,
            "blocks": [task_id],
        }
    });

    match service.apply_write(&principal, command, false).await {
        Ok(resp) => {
            let ok = matches!(resp["result"].as_str(), Some("ok" | "replay"));
            if ok {
                tool_ok(
                    id,
                    json!({
                        "decision_id": decision_id,
                        "response": resp,
                    }),
                )
            } else {
                tool_err(id, format!("room v2 rejected decision proposal: {resp}"))
            }
        }
        Err(e) => tool_err(id, format!("room v2 decision proposal failed: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::room::credentials::{AgentVisibility, AGENT_SCOPES};

    #[tokio::test]
    async fn bootstrap_template_dispatches_each_task_once_in_isolated_hub() {
        use super::super::agent_api::tests::test_app_state;
        use super::super::credentials::{now_ms, HubRoomAuth, UserRole};
        let template: Value = serde_yaml::from_str(include_str!("../../../../docs/room-v21-bootstrap.yaml")).unwrap();
        let mut grant: crate::config::BootstrapDispatch =
            serde_json::from_value(template["room"]["bootstrap-dispatch"].clone()).unwrap();
        assert_eq!(grant.expires_at_ms, 0);
        let (mut state, _guard) = test_app_state(None);
        let dir = tempfile::tempdir().unwrap();
        let owner = state.credentials.create_user("fixture", None, "fixture-pass", UserRole::Admin).unwrap();
        let (lead, token) = state.credentials.create_registered_agent(
            &owner.id, "lead", "test", AgentVisibility::Team,
        ).unwrap();
        let mut recipients = BTreeMap::new();
        for task in grant.tasks.values_mut() {
            let name = task.assignee.split_once('/').unwrap().0.to_owned();
            if name == "node10" {
                let (_, token) = state.credentials.mint_ephemeral_agent(
                    "fixture", "agy", "ui-session", AgentVisibility::Team,
                );
                task.assignee = format!("{}/agy", state.rooms.local_peer());
                recipients.insert(name.to_owned(), state.credentials.verify_agent_token(&token).unwrap());
                continue;
            }
            let mock = recipients.entry(name.to_owned()).or_insert_with(|| {
                let (_, token) = state.credentials.create_registered_agent(
                    &owner.id, &name, "fixture", AgentVisibility::Team,
                ).unwrap();
                state.credentials.verify_agent_token(&token).unwrap()
            });
            task.assignee = mock.agent_id.clone();
        }
        let auth = HubRoomAuth::new(state.credentials.clone(), state.rooms.clone());
        let svc = phantom_room::Service::open(
            state.rooms.name.clone(), dir.path().join("db"), vec![], Some(Arc::new(auth)),
        ).unwrap();
        grant.room = svc.room().to_owned();
        grant.workspace = dir.path().to_owned();
        grant.registration_id = lead.id;
        grant.starts_at_ms = now_ms();
        grant.expires_at_ms = grant.starts_at_ms + 60_000;
        let app = Arc::get_mut(&mut state).unwrap();
        app.room_v2 = Some(svc.clone());
        app.config.room.workspace = Some(grant.workspace.clone());
        app.config.room.bootstrap_dispatch = Some(grant.clone());
        for task in grant.tasks.keys() {
            for expected in ["ok", "replay"] {
                let (_, body) = mcp_call(&state, &token, json!({
                    "jsonrpc":"2.0","method":"tools/call","id":1,
                    "params":{"name":"room_dispatch_task","arguments":{"task_id":task}}
                })).await;
                assert_eq!(body["result"]["structuredContent"]["result"], expected, "{body}");
            }
        }
        let mut count = 0;
        for worker in recipients.values() {
            let pending = svc.pending_jobs(&agent_v2_principal(worker, false)).await.unwrap();
            for job in &pending {
                let approved = &grant.tasks[job["task_id"].as_str().unwrap()].assignee;
                if worker.is_ephemeral {
                    assert_eq!(approved, &format!("{}/agy", state.rooms.local_peer()));
                    assert_eq!(job["recipient"], "fixture/agy");
                } else {
                    assert_eq!(approved, &worker.agent_id);
                }
            }
            count += pending.len();
        }
        assert_eq!(count, grant.tasks.len());
    }

    #[tokio::test]
    async fn bootstrap_dispatch_is_scoped_expiring_and_idempotent() {
        use super::super::agent_api::tests::{response_json, test_app_state};
        use super::super::credentials::{now_ms, HubRoomAuth, UserRole};
        let (mut state, _guard) = test_app_state(None);
        let dir = tempfile::tempdir().unwrap();
        let owner = state.credentials.create_user("alice", None, "fixture-pass", UserRole::Admin).unwrap();
        let register = |name| {
            let (_, token) = state.credentials.create_registered_agent(
                &owner.id, name, "test", AgentVisibility::Team,
            ).unwrap();
            state.credentials.verify_agent_token(&token).unwrap()
        };
        let lead = register("lead");
        let worker = register("worker");
        let auth = HubRoomAuth::new(state.credentials.clone(), state.rooms.clone());
        let svc = phantom_room::Service::open(
            state.rooms.name.clone(), dir.path().join("db"), vec![], Some(Arc::new(auth)),
        ).unwrap();
        Arc::get_mut(&mut state).unwrap().room_v2 = Some(svc.clone());
        assert_eq!(agent_tools(&state, &lead).len(), 5);
        let mut grant: crate::config::BootstrapDispatch = serde_json::from_value(json!({
            "registration-id":lead.id, "room":svc.room(), "workspace":dir.path(),
            "starts-at-ms":now_ms()-1000,"expires-at-ms":now_ms()+60000,
            "tasks":{"RV21-TEST":{"assignee":worker.agent_id,"goal":"Test dispatch",
                "scope":["src/test"],"acceptance":["Run checks"]}}
        })).unwrap();
        Arc::get_mut(&mut state).unwrap().config.room.bootstrap_dispatch = Some(grant.clone());
        assert!(bootstrap_grant(&state, &lead).is_none());
        Arc::get_mut(&mut state).unwrap().config.room.workspace = Some(dir.path().to_owned());
        assert_eq!(agent_tools(&state, &lead).len(), 6);
        assert_eq!(agent_tools(&state, &worker).len(), 5);
        let args = json!({"task_id":"RV21-TEST"});
        for (actor, request) in [
            (&worker, args.clone()),
            (&lead, json!({"task_id":"unlisted"})),
            (&lead, json!({"task_id":"RV21-TEST","assignee":"other"})),
            (&lead, json!({"task_id":"RV21-TEST","verifier":lead.agent_id})),
        ] {
            let resp = dispatch_tool(&state, actor, json!(1), "room_dispatch_task", request).await;
            let (_, body) = response_json(resp).await;
            assert!(body["error"].is_object() || body["result"]["isError"] == true);
        }
        let recipient = agent_v2_principal(&worker, false);
        assert!(svc.pending_jobs(&recipient).await.unwrap().is_empty());
        for expected in ["ok","replay"] {
            let resp = dispatch_tool(&state, &lead, json!(1), "room_dispatch_task", args.clone()).await;
            let (_, body) = response_json(resp).await;
            assert_eq!(body["result"]["structuredContent"]["result"], expected, "{body}");
        }
        assert_eq!(svc.pending_jobs(&recipient).await.unwrap().len(), 1);
        let (tasks, _, _) = load_agent_tasks(&svc, &recipient, 0).await.unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].verifier.as_deref(), Some("alice"));
        assert_eq!(tasks[0].creator.as_deref(), Some(lead.agent_id.as_str()));
        grant.expires_at_ms = now_ms();
        Arc::get_mut(&mut state).unwrap().config.room.bootstrap_dispatch = Some(grant);
        assert!(bootstrap_grant(&state, &lead).is_none());
    }

    #[test]
    fn tool_catalog_exposes_only_five_safe_room_tools() {
        let tools = tool_definitions();
        let names: Vec<&str> = tools
            .iter()
            .filter_map(|t| t.get("name").and_then(Value::as_str))
            .collect();
        assert_eq!(
            names,
            vec![
                "room_post",
                "room_history",
                "room_tasks",
                "room_update_task",
                "room_propose_decision",
            ]
        );
        for forbidden in ["decision_approve", "room_approve_decision", "pty_open", "shell_exec", "fs_read"] {
            assert!(!names.contains(&forbidden), "forbidden tool exposed: {forbidden}");
        }
    }

    #[test]
    fn validate_task_update_action_enforces_scopes_and_forbids_approval() {
        let full_agent: Vec<String> = AGENT_SCOPES.iter().map(|s| (*s).to_string()).collect();
        assert_eq!(
            validate_task_update_action("claim", &full_agent).unwrap(),
            TaskUpdateAction::Claim
        );
        assert_eq!(
            validate_task_update_action("started", &full_agent).unwrap(),
            TaskUpdateAction::Started
        );
        assert_eq!(
            validate_task_update_action("submitted", &full_agent).unwrap(),
            TaskUpdateAction::Submitted
        );

        for forbidden in ["approve", "decision:approve", "decision.resolve", "resolve"] {
            let err = validate_task_update_action(forbidden, &full_agent).unwrap_err();
            assert!(err.contains("not permitted"), "{forbidden}: {err}");
        }

        let claim_only = vec!["task:claim".to_string()];
        assert!(validate_task_update_action("claim", &claim_only).is_ok());
        assert!(validate_task_update_action("started", &claim_only).is_err());

        let update_only = vec!["task:update".to_string()];
        assert!(validate_task_update_action("claim", &update_only).is_err());
        assert!(validate_task_update_action("submitted", &update_only).is_ok());
    }

    #[test]
    fn project_tasks_folds_lifecycle_and_decision_events() {
        let events = vec![
            json!({
                "task_id": "T1",
                "version": 1,
                "kind": "task.created",
                "actor_id": "sam",
                "data": { "goal": "Ship B3", "assignee": "sam/claude", "workspace_id": "w1" }
            }),
            json!({
                "task_id": "T1",
                "version": 2,
                "kind": "registered",
                "delivery_id": "d1",
                "attempt": 1,
                "data": {}
            }),
            json!({
                "task_id": "T1",
                "version": 3,
                "kind": "acked",
                "delivery_id": "d1",
                "attempt": 1,
                "data": {}
            }),
            json!({
                "task_id": "T1",
                "version": 4,
                "kind": "started",
                "delivery_id": "d1",
                "attempt": 1,
                "data": { "context": "mcp" }
            }),
            json!({
                "task_id": "T1",
                "version": 5,
                "kind": "decision.opened",
                "data": { "decision_id": "D1", "revision": 1, "recommended": "a" }
            }),
        ];
        let tasks = project_tasks(&events);
        assert_eq!(tasks.len(), 1);
        let t = &tasks[0];
        assert_eq!(t.task_id, "T1");
        assert_eq!(t.version, 5);
        assert_eq!(t.stage, "in_progress");
        assert_eq!(t.delivery, "acked");
        assert_eq!(t.delivery_id.as_deref(), Some("d1"));
        assert_eq!(t.attempt, 1);
        assert_eq!(t.assignee.as_deref(), Some("sam/claude"));
        assert_eq!(t.decisions["D1"]["status"], "pending");
    }

    #[test]
    fn agent_v2_principal_never_grants_approve_scope() {
        let agent = VerifiedAgent {
            id: "agt_1".into(),
            owner: "sam".into(),
            agent_id: "sam/claude".into(),
            name: "claude".into(),
            role: "backend".into(),
            visibility: AgentVisibility::Team,
            scopes: AGENT_SCOPES.iter().map(|s| (*s).to_string()).collect(),
            is_ephemeral: false,
            token_hash: "hash".into(),
        };
        let p = agent_v2_principal_with_inbox(&agent, true, false);
        assert_eq!(p.kind, Kind::ExternalBot);
        assert!(!p.scopes.contains(&Scope::Approve));
        let eph = VerifiedAgent { is_ephemeral: true, ..agent };
        let p_inbox = agent_v2_principal_with_inbox(&eph, true, true);
        assert_eq!(p_inbox.kind, Kind::Agent);
        assert!(!p_inbox.scopes.contains(&Scope::Approve));
        let p_pull = agent_v2_principal_with_inbox(&eph, true, false);
        assert_eq!(p_pull.kind, Kind::ExternalBot);
        assert!(!p_pull.scopes.contains(&Scope::Approve));
    }

    #[tokio::test]
    async fn local_ephemeral_agent_can_claim_start_submit_when_terminal_inbox_is_off() {
        let dir = tempfile::tempdir().unwrap();
        let (mut state, _guard) = super::super::agent_api::tests::test_app_state(None);
        let _admin = state
            .credentials
            .create_user(
                "admin",
                Some("Admin"),
                "pass1234",
                crate::room::credentials::UserRole::Admin,
            )
            .unwrap();
        let (eph, eph_token) = state.credentials.mint_ephemeral_agent(
            "hub",
            "agy",
            "phantom-agent-agy",
            AgentVisibility::Team,
        );
        assert_eq!(eph.agent_id, "hub/agy");

        let hub_auth: Arc<dyn phantom_room::DynamicAuth> = Arc::new(
            super::super::credentials::HubRoomAuth::new(
                state.credentials.clone(),
                state.rooms.clone(),
            ),
        );
        let service = phantom_room::Service::open(
            state.rooms.name.clone(),
            dir.path().join("v2"),
            Vec::new(),
            Some(hub_auth),
        )
        .unwrap();
        Arc::get_mut(&mut state).unwrap().room_v2 = Some(service.clone());

        let human = Principal {
            principal_id: "admin".into(),
            kind: Kind::Human,
            scopes: vec![Scope::Chat, Scope::Write, Scope::Verify, Scope::Approve],
        };
        let created = service
            .apply_write(
                &human,
                json!({
                    "v": 2,
                    "room_id": service.room(),
                    "task_id": "T-LOCAL-EPH",
                    "kind": "task.create",
                    "request_id": "req-local-eph",
                    "expected_version": 0,
                    "data": {
                        "workspace_id": "ws-1",
                        "goal": "Hub managed agent pull-mode claim",
                        "assignee": "hub/agy",
                        "verifier": "admin",
                        "scope": ["crates/phantom-server"],
                        "acceptance": ["passes"]
                    }
                }),
                false,
            )
            .await
            .unwrap();
        assert_eq!(created["result"], "ok", "{created}");

        for (id, action, extra) in [
            (1, "claim", json!({})),
            (2, "started", json!({"context": "local-cli"})),
            (
                3,
                "submitted",
                json!({"event_id": "sub-local", "changes": ["mcp.rs"], "checks": ["ok"]}),
            ),
        ] {
            let mut arguments = extra.as_object().unwrap().clone();
            arguments.insert("task_id".into(), json!("T-LOCAL-EPH"));
            arguments.insert("action".into(), json!(action));
            let (st, val) = mcp_call(
                &state,
                &eph_token,
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "method": "tools/call",
                    "params": {
                        "name": "room_update_task",
                        "arguments": Value::Object(arguments)
                    }
                }),
            )
            .await;
            assert_eq!(st, StatusCode::OK);
            assert_eq!(val["result"]["isError"], false, "{action}: {val}");
        }
    }

    async fn mcp_call(state: &Arc<AppState>, token: &str, payload: Value) -> (StatusCode, Value) {
        let resp = handle_post(
            State(state.clone()),
            super::super::agent_api::tests::bearer_headers(token),
            Bytes::from(payload.to_string()),
        )
        .await;
        super::super::agent_api::tests::response_json(resp).await
    }

    #[tokio::test]
    async fn mcp_initialize_tools_post_history_and_revocation() {
        let (state, _dir) = super::super::agent_api::tests::test_app_state(None);
        let sam = state
            .credentials
            .create_user(
                "sam",
                Some("Sam"),
                "pass1234",
                crate::room::credentials::UserRole::Admin,
            )
            .unwrap();
        let (_dev, device_token) = state
            .credentials
            .create_device(&sam.id, "Sam-Mac")
            .unwrap();
        let (agent_rec, agent_token) = state
            .credentials
            .create_registered_agent(&sam.id, "claude", "backend", AgentVisibility::Team)
            .unwrap();

        let msg = state.rooms.post(Participant::human("hub"), "@sam/claude status".into(), vec![]).unwrap().unwrap();
        peer::fanout(&state, &msg);
        assert_eq!(state.rooms.history(None).last().unwrap().seq, msg.seq);
        let msg = state.rooms.post(Participant::human("hub"), "@sam/claude @sam/missing".into(), vec![]).unwrap().unwrap();
        peer::fanout(&state, &msg);
        assert!(state.rooms.history(None).last().unwrap().text.contains("not in the room"));

        // Missing auth -> 401 on GET and POST.
        let resp = handle_get(State(state.clone()), HeaderMap::new()).await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        let resp = handle_post(
            State(state.clone()),
            HeaderMap::new(),
            Bytes::from(json!({"jsonrpc":"2.0","id":1,"method":"ping"}).to_string()),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

        // Device Token is strictly rejected on /mcp/room (agent tokens only).
        let (st, _) = mcp_call(
            &state,
            &device_token,
            json!({"jsonrpc":"2.0","id":1,"method":"ping"}),
        )
        .await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);

        // GET /mcp/room supports both JSON and SSE capability check.
        let (st, info) = super::super::agent_api::tests::response_json(
            handle_get(
                State(state.clone()),
                super::super::agent_api::tests::bearer_headers(&agent_token),
            )
            .await,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(info["agentId"], "sam/claude");

        let mut sse_headers = super::super::agent_api::tests::bearer_headers(&agent_token);
        sse_headers.insert(header::ACCEPT, "text/event-stream".parse().unwrap());
        let sse_resp = handle_get(State(state.clone()), sse_headers).await;
        assert_eq!(sse_resp.status(), StatusCode::OK);
        assert!(sse_resp.headers()[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .contains("text/event-stream"));

        // initialize + notifications/initialized + ping + tools/list.
        let (st, init) = mcp_call(
            &state,
            &agent_token,
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "protocolVersion": "2025-03-26" }
            }),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(init["result"]["serverInfo"]["name"], "phantom-room");

        let notif_resp = handle_post(
            State(state.clone()),
            super::super::agent_api::tests::bearer_headers(&agent_token),
            Bytes::from(json!({"jsonrpc":"2.0","method":"notifications/initialized"}).to_string()),
        )
        .await;
        assert_eq!(notif_resp.status(), StatusCode::ACCEPTED);

        let (st, ping) = mcp_call(
            &state,
            &agent_token,
            json!({"jsonrpc":"2.0","id":2,"method":"ping"}),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(ping["result"], json!({}));

        let (st, list) = mcp_call(
            &state,
            &agent_token,
            json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 5);

        // tools/call room_post + room_history.
        let (st, posted) = mcp_call(
            &state,
            &agent_token,
            json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "room_post",
                    "arguments": { "text": "finished migration", "to": "alice/ui" }
                }
            }),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(posted["result"]["isError"], false);
        assert_eq!(posted["result"]["structuredContent"]["from"], "sam/claude");
        assert_eq!(
            posted["result"]["structuredContent"]["text"],
            "@alice/ui finished migration"
        );

        let (st, hist) = mcp_call(
            &state,
            &agent_token,
            json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": {
                    "name": "room_history",
                    "arguments": { "limit": 5 }
                }
            }),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let msgs = hist["result"]["structuredContent"]["messages"]
            .as_array()
            .unwrap();
        assert!(msgs.iter().any(|m| {
            m["from"]["peer"] == "sam"
                && m["from"]["agent"] == "claude"
                && m["text"] == "@alice/ui finished migration"
        }));

        // Unknown / forbidden tool fails cleanly.
        let (st, bad) = mcp_call(
            &state,
            &agent_token,
            json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": { "name": "decision_approve", "arguments": {} }
            }),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(bad["error"]["code"], -32601);

        // Revoking the agent immediately causes HTTP 401 on /mcp/room.
        state
            .credentials
            .revoke_registered_agent(&agent_rec.id, &sam.id, true)
            .unwrap();
        let (st, _) = mcp_call(
            &state,
            &agent_token,
            json!({"jsonrpc":"2.0","id":7,"method":"ping"}),
        )
        .await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn mcp_room_v2_tasks_claim_update_and_propose_decision() {
        let v2_dir = tempfile::tempdir().unwrap();
        let service = phantom_room::Service::open(
            "mcp-v2-test".into(),
            v2_dir.path().to_path_buf(),
            vec![],
            None,
        )
        .unwrap();
        let (state, _dir) = super::super::agent_api::tests::test_app_state(Some(service.clone()));

        let sam = state
            .credentials
            .create_user(
                "sam",
                Some("Sam"),
                "pass1234",
                crate::room::credentials::UserRole::Admin,
            )
            .unwrap();
        let (_rec, agent_token) = state
            .credentials
            .create_registered_agent(&sam.id, "claude", "backend", AgentVisibility::Team)
            .unwrap();

        // Human Sam creates a Room v2 task assigned to `sam/claude`.
        let human_sam = Principal {
            principal_id: "sam".into(),
            kind: Kind::Human,
            scopes: vec![Scope::Write, Scope::Approve],
        };
        let create_resp = service
            .apply_write(
                &human_sam,
                json!({
                    "v": 2,
                    "room_id": "mcp-v2-test",
                    "task_id": "T100",
                    "kind": "task.create",
                    "request_id": "req-create-1",
                    "expected_version": 0,
                    "data": {
                        "workspace_id": "ws-1",
                        "goal": "Implement MCP endpoint",
                        "scope": ["crates/phantom-server/src/room/mcp.rs"],
                        "acceptance": ["All MCP tests pass"],
                        "assignee": "sam/claude"
                    }
                }),
                false,
            )
            .await
            .unwrap();
        assert_eq!(create_resp["result"], "ok");

        // 1. Agent lists tasks via `room_tasks`.
        let (st, tasks_resp) = mcp_call(
            &state,
            &agent_token,
            json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "tools/call",
                "params": { "name": "room_tasks", "arguments": {} }
            }),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(tasks_resp["result"]["isError"], false);
        let tasks = tasks_resp["result"]["structuredContent"]["tasks"]
            .as_array()
            .unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0]["taskId"], "T100");
        assert_eq!(tasks[0]["stage"], "open");
        assert_eq!(tasks[0]["delivery"], "registered");

        // 2. Agent CANNOT approve decisions via `room_update_task`.
        let (st, forbid) = mcp_call(
            &state,
            &agent_token,
            json!({
                "jsonrpc": "2.0",
                "id": 11,
                "method": "tools/call",
                "params": {
                    "name": "room_update_task",
                    "arguments": { "task_id": "T100", "action": "decision.resolve" }
                }
            }),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(forbid["result"]["isError"], true);

        // 3. Agent claims and starts the task via `room_update_task`.
        let (st, claimed) = mcp_call(
            &state,
            &agent_token,
            json!({
                "jsonrpc": "2.0",
                "id": 12,
                "method": "tools/call",
                "params": {
                    "name": "room_update_task",
                    "arguments": { "task_id": "T100", "action": "claim" }
                }
            }),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(claimed["result"]["isError"], false, "{claimed}");
        assert_eq!(claimed["result"]["structuredContent"]["result"], "ok");

        let (st, started) = mcp_call(
            &state,
            &agent_token,
            json!({
                "jsonrpc": "2.0",
                "id": 13,
                "method": "tools/call",
                "params": {
                    "name": "room_update_task",
                    "arguments": {
                        "task_id": "T100",
                        "action": "started",
                        "context": "working on branch feat/mcp"
                    }
                }
            }),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(started["result"]["isError"], false, "{started}");

        // A disconnected caller can retry the same delivery without advancing it twice.
        for (action, context, expected) in [
            ("claim", "", "replay"),
            ("started", "working on branch feat/mcp", "replay"),
            ("started", "different worktree", "idempotency_conflict"),
        ] {
            let (_, retried) = mcp_call(&state, &agent_token, json!({
                "jsonrpc":"2.0", "id": 99, "method":"tools/call",
                "params":{"name":"room_update_task","arguments":{
                    "task_id":"T100", "action":action, "context":context
                }}
            })).await;
            let result = &retried["result"];
            if expected == "replay" {
                assert_eq!(result["structuredContent"]["result"], expected, "{result}");
            } else {
                assert!(result["content"][0]["text"].as_str().unwrap().contains(expected));
            }
        }
        assert_eq!(service.sync_events(&human_sam, 0).await.unwrap().0.len(), 5);

        // 4. Agent proposes a decision via `room_propose_decision`.
        let (st, dec) = mcp_call(
            &state,
            &agent_token,
            json!({
                "jsonrpc": "2.0",
                "id": 14,
                "method": "tools/call",
                "params": {
                    "name": "room_propose_decision",
                    "arguments": {
                        "task_id": "T100",
                        "decision_id": "DEC-1",
                        "category": "scope",
                        "background": "Choose rate limit window",
                        "choices": [
                            { "choice_id": "a", "label": "5/min", "impact": "Stricter" },
                            { "choice_id": "b", "label": "10/min", "impact": "More lenient" }
                        ],
                        "recommended": "a",
                        "rationale": "Matches pairing endpoint policy"
                    }
                }
            }),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(dec["result"]["isError"], false, "{dec}");
        assert_eq!(dec["result"]["structuredContent"]["decision_id"], "DEC-1");
        assert_eq!(
            dec["result"]["structuredContent"]["response"]["result"],
            "ok"
        );

        // 5. Projected task state now reflects `in_progress` + pending decision `DEC-1`.
        let (_, after) = mcp_call(
            &state,
            &agent_token,
            json!({
                "jsonrpc": "2.0",
                "id": 15,
                "method": "tools/call",
                "params": { "name": "room_tasks", "arguments": {} }
            }),
        )
        .await;
        let t = &after["result"]["structuredContent"]["tasks"][0];
        assert_eq!(t["stage"], "in_progress");
        assert_eq!(t["decisions"]["DEC-1"]["status"], "pending");
    }

    #[tokio::test]
    async fn peer_bridged_mcp_authenticates_peer_agent_and_blocks_forged_headers() {
        let dir = tempfile::tempdir().unwrap();
        let (mut state, _guard) = super::super::agent_api::tests::test_app_state(None);
        let admin = state
            .credentials
            .create_user(
                "admin",
                Some("Admin"),
                "pass1234",
                crate::room::credentials::UserRole::Admin,
            )
            .unwrap();
        let (peer_rec, peer_token) = state
            .credentials
            .create_peer(&admin.id, "oraclevm")
            .unwrap();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let (shutdown, _srx) = tokio::sync::watch::channel(false);
        state.rooms.attach_peer(
            "oraclevm",
            tx,
            Some(peer_rec.id.clone()),
            shutdown,
            vec![super::super::RemoteAgent {
                name: "agy".into(),
                role: "worker".into(),
                running: true,
                state: None,
            }],
        );
        let hub_auth: Arc<dyn phantom_room::DynamicAuth> = Arc::new(
            super::super::credentials::HubRoomAuth::new(
                state.credentials.clone(),
                state.rooms.clone(),
            ),
        );
        let service = phantom_room::Service::open(
            state.rooms.name.clone(),
            dir.path().join("v2"),
            Vec::new(),
            Some(hub_auth),
        )
        .unwrap();
        Arc::get_mut(&mut state).unwrap().room_v2 = Some(service.clone());

        // Assign a Room v2 task directly to `oraclevm/agy`.
        let human = Principal {
            principal_id: "admin".into(),
            kind: Kind::Human,
            scopes: vec![Scope::Chat, Scope::Write, Scope::Verify, Scope::Approve],
        };
        let created = service
            .apply_write(
                &human,
                json!({
                    "v": 2,
                    "room_id": service.room(),
                    "task_id": "T-PEER-1",
                    "kind": "task.create",
                    "request_id": "req-peer-1",
                    "expected_version": 0,
                    "data": {
                        "workspace_id": "ws-1",
                        "goal": "Fix preflight on oraclevm",
                        "assignee": "oraclevm/agy",
                        "verifier": "admin",
                        "scope": ["scripts/integration/"],
                        "acceptance": ["check-room-preflight passes"]
                    }
                }),
                false,
            )
            .await
            .unwrap();
        assert_eq!(created["result"], "ok", "{created}");

        // 1. Forged x-room-peer-agent without proof -> 401.
        let mut forged = HeaderMap::new();
        forged.insert("x-room-peer-agent", "agy".parse().unwrap());
        let resp = handle_post(
            State(state.clone()),
            forged,
            Bytes::from(
                json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"room_tasks","arguments":{}}})
                    .to_string(),
            ),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

        // 2. Valid peer proof + agent name -> canonical `oraclevm/agy` can list, claim, start, submit, and post.
        let mut bridged_hdrs = HeaderMap::new();
        bridged_hdrs.insert("x-room-peer-proof", peer_token.parse().unwrap());
        bridged_hdrs.insert("x-room-peer-agent", "agy".parse().unwrap());

        for (id, name, arguments) in [
            (2, "room_tasks", json!({})),
            (3, "room_update_task", json!({"task_id":"T-PEER-1","action":"claim"})),
            (4, "room_update_task", json!({"task_id":"T-PEER-1","action":"started","worktree_id":"wt-oracle"})),
            (5, "room_update_task", json!({"task_id":"T-PEER-1","action":"submitted","event_id":"sub-1","changes":["room-preflight.mjs"],"checks":["check-room-preflight ok"]})),
            (6, "room_post", json!({"text":"done on oraclevm"})),
        ] {
            let resp = handle_post(
                State(state.clone()),
                bridged_hdrs.clone(),
                Bytes::from(
                    json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":arguments}})
                        .to_string(),
                ),
            )
            .await;
            let (st, val) = super::super::agent_api::tests::response_json(resp).await;
            assert_eq!(st, StatusCode::OK);
            assert_eq!(val["result"]["isError"], false, "{name}: {val}");
            if name == "room_tasks" {
                assert_eq!(val["result"]["structuredContent"]["agentId"], "oraclevm/agy");
                assert_eq!(val["result"]["structuredContent"]["tasks"][0]["taskId"], "T-PEER-1");
            }
            if name == "room_post" {
                assert_eq!(val["result"]["structuredContent"]["from"], "oraclevm/agy");
            }
        }

        // 3. Peer-bridged agent can NEVER approve decisions.
        let resp = handle_post(
            State(state.clone()),
            bridged_hdrs.clone(),
            Bytes::from(
                json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"room_update_task","arguments":{"task_id":"T-PEER-1","action":"approve"}}})
                    .to_string(),
            ),
        )
        .await;
        let (_, val) = super::super::agent_api::tests::response_json(resp).await;
        assert_eq!(val["result"]["isError"], true);

        // 4. Revoking the peer immediately blocks bridged MCP with 401.
        state
            .credentials
            .revoke_peer(&peer_rec.id, &admin.id, true)
            .unwrap();
        let resp = handle_post(
            State(state.clone()),
            bridged_hdrs,
            Bytes::from(
                json!({"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"room_tasks","arguments":{}}})
                    .to_string(),
            ),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn project_policy_mcp_closed_loop_dispatches_recovers_verifies_and_stops_on_manual() {
        use super::super::agent_api::tests::test_app_state;
        use super::super::credentials::{HubRoomAuth, UserRole};

        let (mut state, _guard) = test_app_state(None);
        let dir = tempfile::tempdir().unwrap();
        let admin = state
            .credentials
            .create_user("admin", None, "adminpass123", UserRole::Admin)
            .unwrap();
        let member = state
            .credentials
            .create_user("bob", None, "bobpass1234", UserRole::Member)
            .unwrap();
        let (_, lead_token) = state
            .credentials
            .create_registered_agent(&admin.id, "codex", "coordinator", AgentVisibility::Team)
            .unwrap();
        let (_, worker_a_token) = state
            .credentials
            .create_registered_agent(&admin.id, "worker-a", "backend", AgentVisibility::Team)
            .unwrap();
        let (_, worker_b_token) = state
            .credentials
            .create_registered_agent(&admin.id, "worker-b", "frontend", AgentVisibility::Team)
            .unwrap();
        let (_, bob_token) = state
            .credentials
            .create_registered_agent(&member.id, "bob-bot", "member", AgentVisibility::Team)
            .unwrap();
        let auth = HubRoomAuth::new(state.credentials.clone(), state.rooms.clone());
        let svc = phantom_room::Service::open(
            state.rooms.name.clone(),
            dir.path().join("db"),
            vec![],
            Some(Arc::new(auth)),
        )
        .unwrap();
        let app = Arc::get_mut(&mut state).unwrap();
        app.room_v2 = Some(svc.clone());
        app.config.room.workspace = Some(dir.path().to_path_buf());

        let mut admin_hdrs = HeaderMap::new();
        admin_hdrs.insert("host", "localhost".parse().unwrap());
        admin_hdrs.insert("origin", "http://localhost".parse().unwrap());
        admin_hdrs.insert(
            "cookie",
            format!("phantom-session={}", state.sessions.issue(&admin))
                .parse()
                .unwrap(),
        );

        // 1. Default mode is Manual: tools/list has only 5 base tools and dispatch is denied.
        let (_, list_manual) = mcp_call(
            &state,
            &lead_token,
            json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
        )
        .await;
        assert_eq!(list_manual["result"]["tools"].as_array().unwrap().len(), 5);
        let (_, denied) = mcp_call(
            &state,
            &lead_token,
            json!({
                "jsonrpc":"2.0","id":2,"method":"tools/call",
                "params":{"name":"room_dispatch_task","arguments":{
                    "task_id":"T-MAN-1","goal":"blocked","assignee":"admin/worker-a",
                    "scope":["src"],"acceptance":["ok"]
                }}
            }),
        )
        .await;
        assert_eq!(denied["result"]["isError"], true);

        // 2. Hub admin switches directly to Automatic (no secondary grant!).
        let p0 = super::super::dispatch::get_policy(State(state.clone()), admin_hdrs.clone())
            .await
            .unwrap()
            .0;
        let _ = super::super::dispatch::update_policy(
            State(state.clone()),
            admin_hdrs.clone(),
            Json(
                serde_json::from_value(json!({
                    "action": "mode",
                    "project_id": p0["project_id"],
                    "grant_revision": p0["grant_revision"],
                    "mode": "automatic"
                }))
                .unwrap(),
            ),
        )
        .await
        .unwrap();

        // tools/list immediately exposes room_roster, room_dispatch_task, room_manage_task to admin coordinator
        let (_, list_auto) = mcp_call(
            &state,
            &lead_token,
            json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}),
        )
        .await;
        let tool_names: Vec<&str> = list_auto["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert!(tool_names.contains(&"room_roster"));
        assert!(tool_names.contains(&"room_dispatch_task"));
        assert!(tool_names.contains(&"room_manage_task"));

        // Non-admin member's agent is still denied dispatch.
        let (_, bob_denied) = mcp_call(
            &state,
            &bob_token,
            json!({
                "jsonrpc":"2.0","id":4,"method":"tools/call",
                "params":{"name":"room_dispatch_task","arguments":{
                    "task_id":"T-BOB","goal":"sneak","assignee":"admin/worker-a",
                    "scope":["src"],"acceptance":["ok"]
                }}
            }),
        )
        .await;
        assert_eq!(bob_denied["result"]["isError"], true);

        // 3. Coordinator dispatches T-LOOP-1 to admin/worker-a.
        let (_, created) = mcp_call(
            &state,
            &lead_token,
            json!({
                "jsonrpc":"2.0","id":5,"method":"tools/call",
                "params":{"name":"room_dispatch_task","arguments":{
                    "task_id":"T-LOOP-1","goal":"Build feature","assignee":"admin/worker-a",
                    "scope":["src/feat.rs"],"acceptance":["unit test passes"],"reason":"backend owner"
                }}
            }),
        )
        .await;
        assert_eq!(created["result"]["isError"], false, "{created}");
        assert_eq!(created["result"]["structuredContent"]["result"], "ok");

        // 4. Worker A claims and starts, then stalls; coordinator recovers via force_reopen to worker-b.
        for (act, extra) in [
            ("claim", json!({})),
            ("started", json!({"context":"started work"})),
        ] {
            let mut a = extra.as_object().unwrap().clone();
            a.insert("task_id".into(), json!("T-LOOP-1"));
            a.insert("action".into(), json!(act));
            let (_, r) = mcp_call(
                &state,
                &worker_a_token,
                json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"room_update_task","arguments":a}}),
            )
            .await;
            assert_eq!(r["result"]["isError"], false, "{act}: {r}");
        }
        let (_, recovered) = mcp_call(
            &state,
            &lead_token,
            json!({
                "jsonrpc":"2.0","id":7,"method":"tools/call",
                "params":{"name":"room_manage_task","arguments":{
                    "task_id":"T-LOOP-1","action":"reassign","assignee":"admin/worker-b",
                    "reason":"worker-a quota exhausted","force_reopen":true
                }}
            }),
        )
        .await;
        assert_eq!(recovered["result"]["isError"], false, "{recovered}");
        assert_eq!(recovered["result"]["structuredContent"]["result"], "reopened");
        let new_task_id = recovered["result"]["structuredContent"]["task_id"]
            .as_str()
            .unwrap()
            .to_string();

        // 5. Worker B completes and submits the recovered task.
        for (act, extra) in [
            ("claim", json!({})),
            ("started", json!({"context":"recovered"})),
            ("submitted", json!({"event_id":"s1","changes":["feat.rs"],"checks":["cargo test ok"]})),
        ] {
            let mut a = extra.as_object().unwrap().clone();
            a.insert("task_id".into(), json!(&new_task_id));
            a.insert("action".into(), json!(act));
            let (_, r) = mcp_call(
                &state,
                &worker_b_token,
                json!({"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"room_update_task","arguments":a}}),
            )
            .await;
            assert_eq!(r["result"]["isError"], false, "{act}: {r}");
        }

        // 6. Proposing a high-risk decision blocks automatic verification until human resolves it;
        //    agents can NEVER approve decisions via room_manage_task.
        let (_, approve_denied) = mcp_call(
            &state,
            &lead_token,
            json!({
                "jsonrpc":"2.0","id":9,"method":"tools/call",
                "params":{"name":"room_manage_task","arguments":{"task_id":&new_task_id,"action":"approve"}}
            }),
        )
        .await;
        assert_eq!(approve_denied["result"]["isError"], true);

        // 7. Routine verification without blocking decisions succeeds in Automatic mode.
        let (_, verified) = mcp_call(
            &state,
            &lead_token,
            json!({
                "jsonrpc":"2.0","id":10,"method":"tools/call",
                "params":{"name":"room_manage_task","arguments":{
                    "task_id":&new_task_id,"action":"verify","verdict":"accept",
                    "evidence":["checked feat.rs and tests"]
                }}
            }),
        )
        .await;
        assert_eq!(verified["result"]["isError"], false, "{verified}");
        assert_eq!(verified["result"]["structuredContent"]["verdict"], "accept");

        // 8. Switching back to Manual immediately hides dispatch tools and stops new dispatches.
        let p1 = super::super::dispatch::get_policy(State(state.clone()), admin_hdrs.clone())
            .await
            .unwrap()
            .0;
        let _ = super::super::dispatch::update_policy(
            State(state.clone()),
            admin_hdrs,
            Json(
                serde_json::from_value(json!({
                    "action": "mode",
                    "project_id": p1["project_id"],
                    "grant_revision": p1["grant_revision"],
                    "mode": "manual"
                }))
                .unwrap(),
            ),
        )
        .await
        .unwrap();
        let (_, list_stopped) = mcp_call(
            &state,
            &lead_token,
            json!({"jsonrpc":"2.0","id":11,"method":"tools/list"}),
        )
        .await;
        assert_eq!(list_stopped["result"]["tools"].as_array().unwrap().len(), 5);
        let (_, stopped_dispatch) = mcp_call(
            &state,
            &lead_token,
            json!({
                "jsonrpc":"2.0","id":12,"method":"tools/call",
                "params":{"name":"room_dispatch_task","arguments":{
                    "task_id":"T-AFTER-MANUAL","goal":"should fail","assignee":"admin/worker-a",
                    "scope":["src"],"acceptance":["ok"]
                }}
            }),
        )
        .await;
        assert_eq!(stopped_dispatch["result"]["isError"], true);
    }
}
