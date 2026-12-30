//! External agent registration API and unified `POST /room/post` endpoint.
//!
//! Pure request validation, URL derivation, and mention formatting helpers sit
//! at the top; thin Axum handlers below delegate persistence to
//! `CredentialsStore` and broadcasting to `Rooms`.

use std::path::Path as FsPath;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::credentials::{AgentVisibility, RegisteredAgentRecord};
use super::{peer, Participant, Ref, Refused};
use crate::AppState;

/// Public JSON representation of a registered external agent.
/// Never includes plaintext tokens or token hashes.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AgentSummary {
    pub id: String,
    pub owner: String,
    pub agent_id: String,
    pub name: String,
    pub role: String,
    pub visibility: AgentVisibility,
    pub mode: String,
    pub created_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<i64>,
}

impl From<RegisteredAgentRecord> for AgentSummary {
    fn from(r: RegisteredAgentRecord) -> Self {
        Self {
            id: r.id,
            owner: r.owner,
            agent_id: r.agent_id,
            name: r.name,
            role: r.role,
            visibility: r.visibility,
            mode: r.mode,
            created_at: r.created_at,
            last_seen_at: r.last_seen_at,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateRegisteredBody {
    pub name: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub visibility: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RegisterCodeBody {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub visibility: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisterWithCodeBody {
    pub code: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub visibility: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct PostRoomBody {
    pub text: String,
    #[serde(default)]
    pub to: Option<String>,
    #[serde(default)]
    pub refs: Vec<Ref>,
    /// Files in this machine's `.phantom/handoff/` to attach.
    #[serde(default)]
    pub handoffs: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct PostRoomResponse {
    pub seq: Option<u64>,
    pub from: String,
}

// --------------------------------------------------------------- pure helpers

/// Extracts a bearer token from the `Authorization` header.
pub(crate) fn extract_bearer(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = raw.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let trimmed = token.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

/// Parses an optional visibility string (`"team"` or `"private"`), defaulting to `Team`.
pub(crate) fn parse_visibility(raw: Option<&str>) -> Result<AgentVisibility, String> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(AgentVisibility::Team),
        Some(val) => AgentVisibility::parse(val)
            .ok_or_else(|| "visibility must be \"team\" or \"private\"".to_string()),
    }
}

/// Parses an optional visibility override, preserving `None` when omitted.
pub(crate) fn parse_optional_visibility(
    raw: Option<&str>,
) -> Result<Option<AgentVisibility>, String> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(val) => AgentVisibility::parse(val)
            .map(Some)
            .ok_or_else(|| "visibility must be \"team\" or \"private\"".to_string()),
    }
}

/// Prepends an `@target` mention when `to` is supplied and not already present.
pub(crate) fn format_room_post_text(text: &str, to: Option<&str>) -> String {
    let body = text.trim();
    let Some(target) = to
        .map(str::trim)
        .map(|s| s.trim_start_matches('@'))
        .filter(|s| !s.is_empty())
    else {
        return body.to_string();
    };
    let mention = format!("@{target}");
    let already_mentioned = body.split_whitespace().any(|word| {
        let stripped = word.trim_end_matches(|c: char| !c.is_alphanumeric() && c != '_' && c != '/' && c != '-');
        stripped == mention
    });
    if already_mentioned || body.is_empty() {
        if body.is_empty() {
            String::new()
        } else {
            body.to_string()
        }
    } else {
        format!("{mention} {body}")
    }
}

/// Derives the server's external base URL from the request `Host` header when
/// valid, falling back to the configured `post_url`.
pub(crate) fn derive_base_url(
    headers: &HeaderMap,
    fallback_post_url: &str,
    has_tls: bool,
) -> String {
    let scheme = if has_tls { "https" } else { "http" };
    if let Some(host) = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|h| is_safe_host_header(h))
    {
        return format!("{scheme}://{host}");
    }
    fallback_post_url.trim_end_matches('/').to_string()
}

fn is_safe_host_header(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 255
        && !host
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '/' | '\\' | '?' | '#' | '@'))
}

fn clean_opt(value: Option<String>) -> Option<String> {
    value.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn has_server_ca(state: &AppState) -> bool {
    state.config.room.ca.as_deref().is_some_and(FsPath::is_file)
}

fn json_error(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(json!({ "error": msg.into() }))).into_response()
}

// ------------------------------------------------------------------ handlers

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpsertManagedAgentBody {
    pub name: String,
    pub cmd: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub visibility: Option<String>,
}

fn resolve_managed_workspace(state: &AppState) -> Result<std::path::PathBuf, String> {
    if let Some(ws) = state.config.room.workspace.clone() {
        return Ok(ws);
    }
    std::env::current_dir().map_err(|e| format!("resolve server workspace: {e}"))
}

/// `GET /api/agents/managed`
/// Requires workspace access (admin/member session cookie).
pub async fn list_managed(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if crate::http::auth::check_workspace_access(&state, &headers).is_err() {
        return json_error(StatusCode::UNAUTHORIZED, "workspace authentication required");
    }
    let root = match resolve_managed_workspace(&state) {
        Ok(r) => r,
        Err(e) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    let mut agents = match crate::agents::registry::load(&root) {
        Ok(list) => list,
        Err(e) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    let live: std::collections::HashSet<String> = state
        .room_rmux
        .list()
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|s| s.name)
        .collect();
    for a in &mut agents {
        a.running = live.contains(&format!("phantom-agent-{}", a.name));
    }
    (
        StatusCode::OK,
        Json(json!({
            "workspace": phantom_core::path::to_canon(&root),
            "agents": agents,
        })),
    )
        .into_response()
}

/// `POST /api/agents/managed`
/// Creates or updates a managed agent in `<workspace>/.phantom/agents.yaml`.
pub async fn upsert_managed(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<UpsertManagedAgentBody>,
) -> Response {
    if crate::http::auth::check_workspace_access(&state, &headers).is_err() {
        return json_error(StatusCode::UNAUTHORIZED, "workspace authentication required");
    }
    let root = match resolve_managed_workspace(&state) {
        Ok(r) => r,
        Err(e) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    let visibility = match body.visibility.as_deref().map(str::trim) {
        None | Some("") | Some("team") => crate::agents::registry::AgentVisibility::Team,
        Some("private") => crate::agents::registry::AgentVisibility::Private,
        Some(_) => return json_error(StatusCode::BAD_REQUEST, "visibility must be \"team\" or \"private\""),
    };
    match crate::agents::registry::upsert_agent(
        &root,
        &body.name,
        &body.cmd,
        &body.role,
        body.cwd.as_deref(),
        visibility,
    ) {
        Ok(agent) => (
            StatusCode::OK,
            Json(json!({
                "workspace": phantom_core::path::to_canon(&root),
                "agent": agent,
            })),
        )
            .into_response(),
        Err(e) => json_error(StatusCode::BAD_REQUEST, e),
    }
}

/// `DELETE /api/agents/managed/{name}`
/// Stops any live session and removes the managed agent from `.phantom/agents.yaml`.
pub async fn delete_managed(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Response {
    if crate::http::auth::check_workspace_access(&state, &headers).is_err() {
        return json_error(StatusCode::UNAUTHORIZED, "workspace authentication required");
    }
    let root = match resolve_managed_workspace(&state) {
        Ok(r) => r,
        Err(e) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    let session = format!("phantom-agent-{}", name.trim());
    let _ = state.room_rmux.kill_session(&session).await;
    match crate::agents::registry::remove_agent(&root, &name) {
        Ok(true) => (StatusCode::OK, Json(json!({ "ok": true }))).into_response(),
        Ok(false) => json_error(StatusCode::NOT_FOUND, "managed agent not found"),
        Err(e) => json_error(StatusCode::BAD_REQUEST, e),
    }
}

/// `POST /api/agents/registered`
/// Requires a human session Cookie or Device Token (never an Agent Token).
pub async fn create_registered(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<CreateRegisteredBody>,
) -> Response {
    let Some(actor) = crate::http::auth::authenticated_actor(&state, &headers) else {
        return json_error(StatusCode::UNAUTHORIZED, "unauthorized");
    };
    let visibility = match parse_visibility(body.visibility.as_deref()) {
        Ok(v) => v,
        Err(e) => return json_error(StatusCode::BAD_REQUEST, e),
    };
    let (record, token) = match state.credentials.create_registered_agent(
        &actor.user_id,
        &body.name,
        &body.role,
        visibility,
    ) {
        Ok(created) => created,
        Err(e) => return json_error(StatusCode::BAD_REQUEST, e),
    };

    let base = derive_base_url(
        &headers,
        &state.config.room.post_url,
        state.config.tls.is_some(),
    );
    let summary = AgentSummary::from(record);
    (
        StatusCode::CREATED,
        Json(json!({
            "agent": summary,
            "token": token,
            "mcpUrl": format!("{base}/mcp/room"),
            "postUrl": format!("{base}/room/post"),
            "hasCa": has_server_ca(&state),
        })),
    )
        .into_response()
}

/// `GET /api/agents/registered`
/// Requires a human session Cookie or Device Token. Filters other users'
/// `private` agents unless the caller is an admin.
pub async fn list_registered(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    let Some(actor) = crate::http::auth::authenticated_actor(&state, &headers) else {
        return json_error(StatusCode::UNAUTHORIZED, "unauthorized");
    };
    match state
        .credentials
        .list_registered_agents(&actor.user_id, actor.role.is_admin())
    {
        Ok(records) => {
            let agents: Vec<AgentSummary> = records.into_iter().map(AgentSummary::from).collect();
            (StatusCode::OK, Json(json!({ "agents": agents }))).into_response()
        }
        Err(e) => json_error(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

/// `DELETE /api/agents/registered/{id}`
/// Owner or admin only. Revokes the agent in SQLite and kicks any active WS.
pub async fn delete_registered(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let Some(actor) = crate::http::auth::authenticated_actor(&state, &headers) else {
        return json_error(StatusCode::UNAUTHORIZED, "unauthorized");
    };
    match state
        .credentials
        .revoke_registered_agent(&id, &actor.user_id, actor.role.is_admin())
    {
        Ok(Some((token_hash, agent_id))) => {
            state
                .disconnect_revoked_credential(&token_hash, Some(&agent_id))
                .await;
            (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
        }
        Ok(None) => json_error(StatusCode::NOT_FOUND, "agent not found"),
        Err(e) if e == "forbidden" => json_error(StatusCode::FORBIDDEN, "forbidden"),
        Err(e) => json_error(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

/// `POST /api/agents/register-code`
/// Generates a 10-minute single-use code for headless external agent registration.
pub async fn create_register_code(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<RegisterCodeBody>,
) -> Response {
    let Some(actor) = crate::http::auth::authenticated_actor(&state, &headers) else {
        return json_error(StatusCode::UNAUTHORIZED, "unauthorized");
    };
    let visibility = match parse_optional_visibility(body.visibility.as_deref()) {
        Ok(v) => v,
        Err(e) => return json_error(StatusCode::BAD_REQUEST, e),
    };
    let (code, expires_at) = state.credentials.create_agent_register_code(
        &actor.user_id,
        &actor.username,
        clean_opt(body.name),
        clean_opt(body.role),
        visibility,
    );
    (
        StatusCode::OK,
        Json(json!({
            "code": code,
            "expiresAt": expires_at,
        })),
    )
        .into_response()
}

/// `POST /api/agents/register`
/// Unauthenticated, rate-limited endpoint that exchanges a one-time register
/// code for a registered external Agent Token.
pub async fn register_with_code(
    State(state): State<Arc<AppState>>,
    crate::http::auth::OptionalConnectInfo(connect_info): crate::http::auth::OptionalConnectInfo,
    headers: HeaderMap,
    Json(body): Json<RegisterWithCodeBody>,
) -> Response {
    let ip = crate::http::auth::extract_client_ip(connect_info.as_ref());
    if !state.credentials.check_rate_limit("agent-register", &ip) {
        return json_error(
            StatusCode::TOO_MANY_REQUESTS,
            "too many registration attempts; try again later",
        );
    }
    let body_vis = match parse_optional_visibility(body.visibility.as_deref()) {
        Ok(v) => v,
        Err(e) => return json_error(StatusCode::BAD_REQUEST, e),
    };
    let Some(entry) = state.credentials.consume_agent_register_code(&body.code) else {
        return json_error(StatusCode::UNAUTHORIZED, "invalid or expired register code");
    };
    let Some(name) = clean_opt(body.name).or(entry.name) else {
        return json_error(StatusCode::BAD_REQUEST, "agent name is required");
    };
    let role = clean_opt(body.role).or(entry.role).unwrap_or_default();
    let visibility = body_vis.or(entry.visibility).unwrap_or(AgentVisibility::Team);

    let (record, token) = match state.credentials.create_registered_agent(
        &entry.owner_user_id,
        &name,
        &role,
        visibility,
    ) {
        Ok(created) => created,
        Err(e) => return json_error(StatusCode::BAD_REQUEST, e),
    };

    let base = derive_base_url(
        &headers,
        &state.config.room.post_url,
        state.config.tls.is_some(),
    );
    let summary = AgentSummary::from(record);
    (
        StatusCode::CREATED,
        Json(json!({
            "agent": summary,
            "token": token,
            "mcpUrl": format!("{base}/mcp/room"),
            "postUrl": format!("{base}/room/post"),
            "hasCa": has_server_ca(&state),
        })),
    )
        .into_response()
}

/// `POST /room/post`
/// Accepts:
/// 1. Registered or ephemeral Agent Token (`Authorization: Bearer <token>`)
/// 2. Human Device Token (`Authorization: Bearer <device-token>`)
/// 3. Authenticated browser session Cookie (when no Bearer header is sent)
///
/// Revoked or invalid tokens always return `401 Unauthorized` immediately.
pub async fn post_room(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<PostRoomBody>,
) -> Result<Json<PostRoomResponse>, (StatusCode, String)> {
    let unauthorized = || (StatusCode::UNAUTHORIZED, String::new());

    let from = if let Some(token) = extract_bearer(&headers) {
        if let Some(agent) = state.credentials.verify_agent_token(token) {
            if !agent.scopes.iter().any(|s| s == "room:post") {
                return Err((StatusCode::FORBIDDEN, "missing room:post scope".into()));
            }
            Participant::agent(&agent.owner, &agent.name)
        } else if let Some(device) = state.credentials.verify_device(token) {
            Participant::human(&device.username)
        } else {
            return Err(unauthorized());
        }
    } else if let Some(actor) = crate::http::auth::authenticated_actor(&state, &headers) {
        Participant::human(&actor.username)
    } else {
        return Err(unauthorized());
    };

    let bad_request = |why: String| (StatusCode::BAD_REQUEST, why);
    let local_peer = state.rooms.local_peer();
    let mut refs = body.refs;
    for file in body.handoffs {
        let root = state.config.room.workspace.as_deref().ok_or_else(|| {
            bad_request("this machine shares no files; set room.workspace".into())
        })?;
        crate::runtime::session::read_handoff_file(root, &file).map_err(bad_request)?;
        refs.push(Ref::Handoff {
            peer: local_peer.clone(),
            file,
        });
    }

    let text = format_room_post_text(&body.text, body.to.as_deref());
    let display = from.display();
    let online = state.online_room_agents();
    let seq = match state.rooms.post_with_online(from, text, refs, &online) {
        Ok(Some(msg)) => {
            peer::fanout(&state, &msg);
            Some(msg.seq)
        }
        Ok(None) => None,
        Err(e @ Refused::Invalid(_)) => return Err(bad_request(e.to_string())),
        Err(e @ Refused::HubUnreachable) => {
            return Err((StatusCode::SERVICE_UNAVAILABLE, e.to_string()))
        }
    };

    Ok(Json(PostRoomResponse { seq, from: display }))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use axum::body::to_bytes;
    use axum::extract::ConnectInfo;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    pub(crate) struct TestGuard {
        _dir: tempfile::TempDir,
        log_path: std::path::PathBuf,
    }

    impl Drop for TestGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.log_path);
        }
    }

    pub(crate) fn test_app_state(
        room_v2: Option<Arc<phantom_room::Service>>,
    ) -> (Arc<AppState>, TestGuard) {
        let dir = tempfile::tempdir().unwrap();
        let mut rng = [0u8; 6];
        getrandom::fill(&mut rng).unwrap();
        let suffix: String = rng.iter().map(|b| format!("{b:02x}")).collect();
        let room_name = match &room_v2 {
            Some(svc) => svc.room().to_string(),
            None => format!("test-room-{suffix}"),
        };
        let log_path = dirs::data_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("phantom/rooms")
            .join(format!("{room_name}.jsonl"));
        let room_cfg = crate::config::Room {
            name: room_name,
            peer: "hub".into(),
            post_url: "https://127.0.0.1:8099".into(),
            ..Default::default()
        };
        let config = crate::config::Config {
            addr: SocketAddr::from(([127, 0, 0, 1], 8099)),
            auth: crate::config::Auth::Password {
                username: Some("sam".into()),
                password: "secret-password".into(),
            },
            tls: None,
            web_root: dir.path().to_path_buf(),
            pty_backend: crate::config::PtyBackend::Local,
            vnc_target: None,
            room: room_cfg,
        };
        let credentials = Arc::new(
            crate::room::credentials::CredentialsStore::open_in_memory().unwrap(),
        );
        let agents = crate::runtime::rmux_pty::AgentTracker::with_credentials(credentials.clone());
        let rooms = Arc::new(crate::room::Rooms::new(&config.room));
        let room_rmux = Arc::new(crate::runtime::rmux_pty::RmuxState::with_auth(
            agents.clone(),
            rooms.clone(),
            credentials.clone(),
            config.room.post_url.clone(),
            config.room.ca.clone(),
            None,
        ));
        let state = Arc::new(AppState {
            file_index: Default::default(),
            pty_stream: phantom_core::pty::stream::Hub::new(),
            registry: Arc::new(phantom_core::workspace::WorkspaceRegistry::default()),
            secrets: Arc::new(phantom_core::secrets::SecretsStore::new(
                dir.path().join("secrets.json"),
            )),
            history: Arc::new(phantom_core::history::HistoryState::default()),
            lsp: Arc::new(phantom_core::lsp::LspState::default()),
            config,
            sessions: crate::http::auth::Sessions::default(),
            credentials,
            room_clients: Arc::new(crate::room::client::ActiveRoomClients::default()),
            agents,
            rooms,
            peer_link: Arc::new(crate::room::peer_link::PeerLinkManager::default()),
            room_v2,
            room_rmux,
        });
        (state, TestGuard { _dir: dir, log_path })
    }

    pub(crate) async fn response_json(resp: Response) -> (StatusCode, serde_json::Value) {
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        let val = if bytes.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        (status, val)
    }

    pub(crate) fn cookie_headers(token: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(
            header::COOKIE,
            format!("{}={token}", crate::http::auth::COOKIE_NAME)
                .parse()
                .unwrap(),
        );
        h.insert(header::HOST, "100.64.0.16:8099".parse().unwrap());
        h
    }

    pub(crate) fn bearer_headers(token: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(
            header::AUTHORIZATION,
            format!("Bearer {token}").parse().unwrap(),
        );
        h.insert(header::HOST, "100.64.0.16:8099".parse().unwrap());
        h
    }

    #[test]
    fn bearer_extraction_handles_case_and_rejects_other_schemes() {
        let mut h = HeaderMap::new();
        h.insert(header::AUTHORIZATION, "Bearer tok-123".parse().unwrap());
        assert_eq!(extract_bearer(&h), Some("tok-123"));

        h.insert(header::AUTHORIZATION, "bearer  tok-456 ".parse().unwrap());
        assert_eq!(extract_bearer(&h), Some("tok-456"));

        h.insert(header::AUTHORIZATION, "Basic abc".parse().unwrap());
        assert_eq!(extract_bearer(&h), None);

        h.insert(header::AUTHORIZATION, "Bearer   ".parse().unwrap());
        assert_eq!(extract_bearer(&h), None);
    }

    #[test]
    fn format_room_post_text_prepends_mention_once() {
        assert_eq!(
            format_room_post_text("API ready", Some("alice/frontend")),
            "@alice/frontend API ready"
        );
        assert_eq!(
            format_room_post_text("API ready", Some("@alice/frontend")),
            "@alice/frontend API ready"
        );
        assert_eq!(
            format_room_post_text("Hey @alice/frontend, API ready", Some("alice/frontend")),
            "Hey @alice/frontend, API ready"
        );
        assert_eq!(format_room_post_text("  hello  ", None), "hello");
    }

    #[test]
    fn derive_base_url_prefers_valid_host_header_and_rejects_injection() {
        let mut h = HeaderMap::new();
        h.insert(header::HOST, "100.64.0.16:8099".parse().unwrap());
        assert_eq!(
            derive_base_url(&h, "https://0.0.0.0:8099", true),
            "https://100.64.0.16:8099"
        );
        assert_eq!(
            derive_base_url(&h, "http://0.0.0.0:8099", false),
            "http://100.64.0.16:8099"
        );

        let mut bad = HeaderMap::new();
        bad.insert(header::HOST, "evil.com/path".parse().unwrap());
        assert_eq!(
            derive_base_url(&bad, "https://127.0.0.1:8099/", true),
            "https://127.0.0.1:8099"
        );
    }

    #[test]
    fn visibility_parsing_defaults_to_team_and_rejects_unknown() {
        assert_eq!(parse_visibility(None).unwrap(), AgentVisibility::Team);
        assert_eq!(parse_visibility(Some("  ")).unwrap(), AgentVisibility::Team);
        assert_eq!(parse_visibility(Some("team")).unwrap(), AgentVisibility::Team);
        assert_eq!(
            parse_visibility(Some("private")).unwrap(),
            AgentVisibility::Private
        );
        assert!(parse_visibility(Some("public")).is_err());
    }

    #[tokio::test]
    async fn registered_agents_crud_visibility_room_post_and_revocation() {
        let (state, _dir) = test_app_state(None);
        let sam = state
            .credentials
            .create_user("sam", Some("Sam"), "pass1234", crate::room::credentials::UserRole::Admin)
            .unwrap();
        let alice = state
            .credentials
            .create_user(
                "alice",
                Some("Alice"),
                "pass1234",
                crate::room::credentials::UserRole::RoomOnly,
            )
            .unwrap();

        let sam_cookie = state.sessions.issue(&sam);
        let (_dev, alice_device_token) = state
            .credentials
            .create_device(&alice.id, "Alice-MacBook")
            .unwrap();

        // Sam creates a team agent (via session cookie) and a private agent.
        let (st, team_body) = response_json(
            create_registered(
                State(state.clone()),
                cookie_headers(&sam_cookie),
                Json(CreateRegisteredBody {
                    name: "claude".into(),
                    role: "backend".into(),
                    visibility: Some("team".into()),
                }),
            )
            .await,
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        assert_eq!(team_body["agent"]["owner"], "sam");
        assert_eq!(team_body["agent"]["agentId"], "sam/claude");
        assert_eq!(team_body["mcpUrl"], "http://100.64.0.16:8099/mcp/room");
        assert_eq!(team_body["postUrl"], "http://100.64.0.16:8099/room/post");
        let sam_agent_id = team_body["agent"]["id"].as_str().unwrap().to_string();
        let sam_agent_token = team_body["token"].as_str().unwrap().to_string();

        let (st, priv_body) = response_json(
            create_registered(
                State(state.clone()),
                cookie_headers(&sam_cookie),
                Json(CreateRegisteredBody {
                    name: "secretbot".into(),
                    role: "private-helper".into(),
                    visibility: Some("private".into()),
                }),
            )
            .await,
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        assert_eq!(priv_body["agent"]["visibility"], "private");

        // Agent tokens must NOT access management APIs.
        let (st, _) = response_json(
            list_registered(State(state.clone()), bearer_headers(&sam_agent_token)).await,
        )
        .await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);

        // Alice (room-only, Device Token) sees team agents, NOT Sam's private agent.
        let (st, alice_list) = response_json(
            list_registered(State(state.clone()), bearer_headers(&alice_device_token)).await,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let names: Vec<&str> = alice_list["agents"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, vec!["claude"]);

        // Admin Sam sees both team and private agents.
        let (st, sam_list) = response_json(
            list_registered(State(state.clone()), cookie_headers(&sam_cookie)).await,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(sam_list["agents"].as_array().unwrap().len(), 2);

        // Alice cannot revoke Sam's agent (403 Forbidden).
        let (st, _) = response_json(
            delete_registered(
                State(state.clone()),
                bearer_headers(&alice_device_token),
                Path(sam_agent_id.clone()),
            )
            .await,
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);

        // Registered agent posts via POST /room/post under `<owner>/<name>` and updates lastSeenAt.
        let post_resp = post_room(
            State(state.clone()),
            bearer_headers(&sam_agent_token),
            Json(PostRoomBody {
                text: "backend ready".into(),
                to: Some("alice/ui".into()),
                refs: vec![],
                handoffs: vec![],
            }),
        )
        .await
        .unwrap();
        assert_eq!(post_resp.0.from, "sam/claude");
        assert!(post_resp.0.seq.is_some());

        let (_, after_post) = response_json(
            list_registered(State(state.clone()), cookie_headers(&sam_cookie)).await,
        )
        .await;
        let claude_entry = after_post["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["id"] == sam_agent_id)
            .unwrap();
        assert!(claude_entry["lastSeenAt"].is_i64());

        // Ephemeral managed agent also posts via POST /room/post, then fails after session revoke.
        let (_eph, eph_token) = state.credentials.mint_ephemeral_agent(
            "sam",
            "codex",
            "phantom-agent-codex",
            AgentVisibility::Team,
        );
        let eph_post = post_room(
            State(state.clone()),
            bearer_headers(&eph_token),
            Json(PostRoomBody {
                text: "ephemeral hello".into(),
                to: None,
                refs: vec![],
                handoffs: vec![],
            }),
        )
        .await
        .unwrap();
        assert_eq!(eph_post.0.from, "sam/codex");

        state.credentials.revoke_ephemeral_by_session("phantom-agent-codex");
        let eph_err = post_room(
            State(state.clone()),
            bearer_headers(&eph_token),
            Json(PostRoomBody {
                text: "should fail".into(),
                to: None,
                refs: vec![],
                handoffs: vec![],
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(eph_err.0, StatusCode::UNAUTHORIZED);

        // Owner revokes registered agent -> immediately 401 on POST /room/post.
        let (st, del_body) = response_json(
            delete_registered(
                State(state.clone()),
                cookie_headers(&sam_cookie),
                Path(sam_agent_id),
            )
            .await,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(del_body["ok"], true);

        let revoked_err = post_room(
            State(state.clone()),
            bearer_headers(&sam_agent_token),
            Json(PostRoomBody {
                text: "after revoke".into(),
                to: None,
                refs: vec![],
                handoffs: vec![],
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(revoked_err.0, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn register_code_exchange_is_single_use_and_rate_limited() {
        let (state, _dir) = test_app_state(None);
        let sam = state
            .credentials
            .create_user("sam", Some("Sam"), "pass1234", crate::room::credentials::UserRole::Admin)
            .unwrap();
        let sam_cookie = state.sessions.issue(&sam);

        let (st, code_body) = response_json(
            create_register_code(
                State(state.clone()),
                cookie_headers(&sam_cookie),
                Json(RegisterCodeBody {
                    name: Some("cursor".into()),
                    role: Some("frontend".into()),
                    visibility: Some("team".into()),
                }),
            )
            .await,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let code = code_body["code"].as_str().unwrap().to_string();
        assert!(code_body["expiresAt"].is_i64());

        let ip = Some(ConnectInfo(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5)),
            42000,
        )));
        let (st, reg_body) = response_json(
            register_with_code(
                State(state.clone()),
                crate::http::auth::OptionalConnectInfo(ip),
                HeaderMap::new(),
                Json(RegisterWithCodeBody {
                    code: code.clone(),
                    name: None,
                    role: None,
                    visibility: None,
                }),
            )
            .await,
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        assert_eq!(reg_body["agent"]["agentId"], "sam/cursor");
        assert!(reg_body["token"].as_str().unwrap().len() >= 32);

        // Replay of the same one-time code fails with 401.
        let (st, _) = response_json(
            register_with_code(
                State(state.clone()),
                crate::http::auth::OptionalConnectInfo(ip),
                HeaderMap::new(),
                Json(RegisterWithCodeBody {
                    code: code.clone(),
                    name: None,
                    role: None,
                    visibility: None,
                }),
            )
            .await,
        )
        .await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);

        // Exhaust remaining attempts in the 5/min/IP window -> 6th returns 429.
        for _ in 0..3 {
            let (st, _) = response_json(
                register_with_code(
                    State(state.clone()),
                    crate::http::auth::OptionalConnectInfo(ip),
                    HeaderMap::new(),
                    Json(RegisterWithCodeBody {
                        code: "wrong-code".into(),
                        name: None,
                        role: None,
                        visibility: None,
                    }),
                )
                .await,
            )
            .await;
            assert_eq!(st, StatusCode::UNAUTHORIZED);
        }
        let (st, _) = response_json(
            register_with_code(
                State(state.clone()),
                crate::http::auth::OptionalConnectInfo(ip),
                HeaderMap::new(),
                Json(RegisterWithCodeBody {
                    code: "wrong-code".into(),
                    name: None,
                    role: None,
                    visibility: None,
                }),
            )
            .await,
        )
        .await;
        assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);
    }
}
