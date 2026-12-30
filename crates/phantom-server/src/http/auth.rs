//! Multi-user authentication, session cookies, pairing, device management,
//! user administration, and invite flows.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::{ConnectInfo, Form, FromRequestParts, Path as AxumPath, Query, Request, State};
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::Json;
use base64::Engine as _;
use serde::{Deserialize, Serialize};

use crate::config::Auth;
use crate::room::credentials::{now_ms, random_token_hex, UserRecord, UserRole};
use crate::AppState;

pub const COOKIE_NAME: &str = "phantom-session";

#[derive(Debug, Clone)]
pub struct SessionInfo {
    pub user_id: String,
    pub username: String,
    pub display_name: String,
    pub role: UserRole,
    pub created_at: i64,
}

#[derive(Debug, Clone)]
pub struct AuthenticatedActor {
    pub user_id: String,
    pub username: String,
    pub display_name: String,
    pub role: UserRole,
    pub auth_type: &'static str,
    pub device_id: Option<String>,
}

#[derive(Default)]
pub struct Sessions {
    tokens: Mutex<HashMap<String, SessionInfo>>,
}

impl Sessions {
    pub fn issue(&self, user: &UserRecord) -> String {
        let token = random_token_hex(32);
        let info = SessionInfo {
            user_id: user.id.clone(),
            username: user.username.clone(),
            display_name: user.display_name.clone(),
            role: user.role,
            created_at: now_ms(),
        };
        self.tokens
            .lock()
            .expect("sessions poisoned")
            .insert(token.clone(), info);
        token
    }

    pub fn get(&self, token: &str) -> Option<SessionInfo> {
        self.tokens
            .lock()
            .expect("sessions poisoned")
            .get(token)
            .cloned()
    }

    pub fn is_valid(&self, token: &str) -> bool {
        self.tokens
            .lock()
            .expect("sessions poisoned")
            .contains_key(token)
    }

    pub fn revoke(&self, token: &str) {
        self.tokens
            .lock()
            .expect("sessions poisoned")
            .remove(token);
    }

    pub fn revoke_user(&self, user_id: &str) {
        self.tokens
            .lock()
            .expect("sessions poisoned")
            .retain(|_, info| info.user_id != user_id);
    }
}

/// Finds a cookie across every `Cookie` header (HTTP/2 may split cookies across
/// multiple header fields).
pub fn cookie_value<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v)
}

pub fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
        .map(str::trim)
        .filter(|t| !t.is_empty())
}

/// Axum 0.8 extractor for an optional `ConnectInfo<SocketAddr>`, falling back
/// cleanly when requests are invoked directly in unit tests without a socket.
pub struct OptionalConnectInfo(pub Option<ConnectInfo<SocketAddr>>);

impl<S: Send + Sync> FromRequestParts<S> for OptionalConnectInfo {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(Self(parts.extensions.get::<ConnectInfo<SocketAddr>>().cloned()))
    }
}

pub fn extract_client_ip(connect_info: Option<&ConnectInfo<SocketAddr>>) -> String {
    connect_info
        .map(|info| info.0.ip().to_string())
        .unwrap_or_else(|| "127.0.0.1".to_string())
}

pub fn request_base_url(state: &AppState, headers: &HeaderMap) -> String {
    let scheme = if state.config.tls.is_some() {
        "https"
    } else {
        "http"
    };
    if let Some(host) = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|h| !h.is_empty())
    {
        return format!("{scheme}://{host}");
    }
    state.config.room.post_url.clone()
}

// Hyper exposes HTTP/2 :authority in the URI, not necessarily as a Host header.
// Normalize before extracting headers. Never derive the host from Origin or proxy headers.
fn normalize_h2_host(req: &mut Request) -> Result<(), StatusCode> {
    if req.version() != axum::http::Version::HTTP_2 {
        return Ok(());
    }
    let authority = req.uri().authority().ok_or(StatusCode::BAD_REQUEST)?.as_str();
    if authority.contains('@') {
        return Err(StatusCode::BAD_REQUEST);
    }
    let mut hosts = req.headers().get_all(header::HOST).iter();
    if let Some(host) = hosts.next() {
        if hosts.next().is_some() || !host.as_bytes().eq_ignore_ascii_case(authority.as_bytes()) {
            return Err(StatusCode::BAD_REQUEST);
        }
    } else {
        let host = authority.parse().map_err(|_| StatusCode::BAD_REQUEST)?;
        req.headers_mut().insert(header::HOST, host);
    }
    Ok(())
}

pub async fn normalize_authority(mut req: Request, next: Next) -> Result<Response, StatusCode> {
    normalize_h2_host(&mut req)?;
    Ok(next.run(req).await)
}

/// Checks whether the `Origin` header strictly matches the request's `Host`
/// header to prevent cross-site WebSocket hijacking (CSWSH) on cookie-preauth
/// WebSocket upgrades.
pub fn is_same_origin(headers: &HeaderMap, tls_enabled: bool) -> bool {
    let Some(origin) = headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
    else {
        return false;
    };
    let Some(host_header) = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
    else {
        return false;
    };
    let Some((scheme, origin_authority)) = origin.split_once("://") else {
        return false;
    };
    let default_port = match scheme {
        "https" => 443u16,
        "http" if !tls_enabled => 80u16,
        _ => return false,
    };
    if origin_authority.is_empty()
        || origin_authority.contains(['/', '?', '#', '@'])
        || host_header.is_empty()
        || host_header.contains(['/', '?', '#', '@'])
    {
        return false;
    }
    let Some((orig_host, orig_port)) = split_authority(origin_authority, default_port) else {
        return false;
    };
    let Some((req_host, req_port)) = split_authority(host_header, default_port) else {
        return false;
    };
    orig_host.eq_ignore_ascii_case(req_host) && orig_port == req_port
}

fn split_authority(authority: &str, default_port: u16) -> Option<(&str, u16)> {
    if let Some(rest) = authority.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        if host.is_empty() {
            return None;
        }
        if after.is_empty() {
            return Some((host, default_port));
        }
        let port = after.strip_prefix(':')?.parse::<u16>().ok()?;
        return Some((host, port));
    }
    match authority.rsplit_once(':') {
        Some((host, port_str)) if !host.is_empty() => {
            let port = port_str.parse::<u16>().ok()?;
            Some((host, port))
        }
        Some(_) => None,
        None => Some((authority, default_port)),
    }
}

/// Resolves an authenticated browser session from the `phantom-session` cookie
/// (or synthesizes a local admin session when `auth: none`). Always refreshes
/// role and disabled status from SQLite when the user exists in `auth.db`.
pub fn authenticated_session(state: &AppState, headers: &HeaderMap) -> Option<SessionInfo> {
    match &state.config.auth {
        Auth::None => {
            if let Ok(users) = state.credentials.list_users() {
                if let Some(admin) = users.into_iter().find(|u| !u.disabled) {
                    return Some(SessionInfo {
                        user_id: admin.id,
                        username: admin.username,
                        display_name: admin.display_name,
                        role: admin.role,
                        created_at: admin.created_at,
                    });
                }
            }
            Some(SessionInfo {
                user_id: "local".to_string(),
                username: state.config.room.peer.clone(),
                display_name: state.config.room.peer.clone(),
                role: UserRole::Admin,
                created_at: 0,
            })
        }
        Auth::Password { .. } => {
            let token = cookie_value(headers, COOKIE_NAME)?;
            let sess = state.sessions.get(token)?;
            let user = state.credentials.get_user_by_id(&sess.user_id).ok()??;
            if user.disabled {
                return None;
            }
            Some(SessionInfo {
                user_id: user.id,
                username: user.username,
                display_name: user.display_name,
                role: user.role,
                created_at: sess.created_at,
            })
        }
    }
}

/// Resolves an authenticated human actor from either a browser session cookie
/// OR a paired Device Token (`Authorization: Bearer <device-token>`).
/// Never accepts an Agent Token.
pub fn authenticated_actor(state: &AppState, headers: &HeaderMap) -> Option<AuthenticatedActor> {
    if let Some(sess) = authenticated_session(state, headers) {
        let auth_type = if state.config.auth == Auth::None {
            "none"
        } else {
            "session"
        };
        return Some(AuthenticatedActor {
            user_id: sess.user_id,
            username: sess.username,
            display_name: sess.display_name,
            role: sess.role,
            auth_type,
            device_id: None,
        });
    }
    let token = bearer_token(headers)?;
    let dev = state.credentials.verify_device(token)?;
    Some(AuthenticatedActor {
        user_id: dev.user_id,
        username: dev.username,
        display_name: dev.display_name,
        role: dev.role,
        auth_type: "device",
        device_id: Some(dev.device_id),
    })
}

/// Enforces that a request comes from a valid browser session whose role is
/// permitted to access workspace resources (`/ws`, `/files`, `/blob`, VNC).
/// Device Tokens, Agent Tokens, and `room-only` sessions are rejected.
pub fn check_workspace_access(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<SessionInfo, StatusCode> {
    let Some(sess) = authenticated_session(state, headers) else {
        return Err(StatusCode::UNAUTHORIZED);
    };
    if !sess.role.can_access_workspace() {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(sess)
}

/// Gate for protected routes (app shell, `/ws`, `/files`, etc.).
/// Accepts only browser session cookies, never Device Tokens or Agent Tokens.
pub async fn require_auth(
    State(state): State<Arc<AppState>>,
    request: Request<Body>,
    next: Next,
) -> Response {
    if let Some(sess) = authenticated_session(&state, request.headers()) {
        if !sess.role.can_access_workspace() && request.method() == axum::http::Method::GET {
            let path = request.uri().path();
            if path == "/" || path == "/index.html" || path == "/settings.html" {
                return Redirect::to("/room").into_response();
            }
        }
        return next.run(request).await;
    }

    let cookie_header = request.headers().get(header::COOKIE).is_some();
    let has_session = cookie_value(request.headers(), COOKIE_NAME).is_some();
    log::info!(
        "auth rejected {} {} (Cookie header: {}, {COOKIE_NAME}: {})",
        request.method(),
        request.uri().path(),
        if cookie_header { "present" } else { "absent" },
        if has_session {
            "present but unknown"
        } else {
            "absent"
        },
    );

    let wants_html = request
        .headers()
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .map(|a| a.contains("text/html"))
        .unwrap_or(false);

    if wants_html {
        Redirect::to("/login").into_response()
    } else {
        StatusCode::UNAUTHORIZED.into_response()
    }
}

/// Secondary gate for workspace-privileged routes (`/ws`, `/files`, `/blob`,
/// VNC) that rejects `room-only` accounts with `403 Forbidden`.
pub async fn require_workspace_role(
    State(state): State<Arc<AppState>>,
    request: Request<Body>,
    next: Next,
) -> Response {
    match check_workspace_access(&state, request.headers()) {
        Ok(_) => next.run(request).await,
        Err(StatusCode::FORBIDDEN) => (
            StatusCode::FORBIDDEN,
            "room-only accounts cannot access workspace terminals or files",
        )
            .into_response(),
        Err(status) => status.into_response(),
    }
}

fn session_cookie_header(token: &str, tls_enabled: bool) -> String {
    let secure = if tls_enabled { "; Secure" } else { "" };
    format!("{COOKIE_NAME}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age=2592000{secure}")
}

#[derive(Deserialize)]
pub struct LoginForm {
    #[serde(default)]
    username: String,
    password: String,
}

fn clear_session_cookie_header(tls_enabled: bool) -> String {
    let secure = if tls_enabled { "; Secure" } else { "" };
    format!("{COOKIE_NAME}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0{secure}")
}

/// `POST /api/auth/logout` - revokes the current browser session cookie.
pub async fn auth_logout(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if let Some(token) = cookie_value(&headers, COOKIE_NAME) {
        state.sessions.revoke(token);
    }
    let cookie = clear_session_cookie_header(state.config.tls.is_some());
    (
        StatusCode::OK,
        [(header::SET_COOKIE, cookie)],
        Json(serde_json::json!({ "ok": true })),
    )
        .into_response()
}

pub async fn login_page() -> Html<&'static str> {
    Html(LOGIN_HTML)
}

pub async fn login_submit(
    State(state): State<Arc<AppState>>,
    Form(form): Form<LoginForm>,
) -> Response {
    if state.config.auth == Auth::None {
        return Redirect::to("/").into_response();
    }

    let username = form.username.trim();
    let user_opt = match state
        .credentials
        .authenticate_user((!username.is_empty()).then_some(username), &form.password)
    {
        Ok(u) => u,
        Err(e) => {
            log::error!("login query failed: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "authentication error").into_response();
        }
    };

    let Some(user) = user_opt else {
        log::warn!("failed login attempt for user {:?}", username);
        return (StatusCode::UNAUTHORIZED, Html(LOGIN_HTML_FAILED)).into_response();
    };

    let token = state.sessions.issue(&user);
    let cookie = session_cookie_header(&token, state.config.tls.is_some());
    let location = if user.role.can_access_workspace() {
        "/"
    } else {
        "/room"
    };

    log::info!("login succeeded for user {:?}", user.username);
    (
        StatusCode::SEE_OTHER,
        [
            (header::SET_COOKIE, cookie),
            (header::LOCATION, location.into()),
        ],
    )
        .into_response()
}

// ------------------------------------------------------------------ Room APIs

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomInfoResponse {
    pub room: String,
    pub peer: String,
    pub v2_enabled: bool,
    pub has_ca: bool,
}

pub async fn room_info(State(state): State<Arc<AppState>>) -> Json<RoomInfoResponse> {
    let has_ca = state
        .config
        .room
        .ca
        .as_deref()
        .is_some_and(Path::is_file);
    Json(RoomInfoResponse {
        room: state.rooms.title(),
        peer: state.rooms.local_peer(),
        v2_enabled: state.room_v2.is_some() || state.peer_link.is_configured(),
        has_ca,
    })
}

pub async fn room_ca_pem(State(state): State<Arc<AppState>>) -> Response {
    let Some(path) = state.config.room.ca.as_deref() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match tokio::fs::read_to_string(path).await {
        Ok(pem) => (
            [
                (header::CONTENT_TYPE, "application/x-pem-file"),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=\"phantom-ca.pem\"",
                ),
            ],
            pem,
        )
            .into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthMeResponse {
    pub authenticated: bool,
    pub user_id: Option<String>,
    pub username: Option<String>,
    pub display_name: Option<String>,
    pub role: Option<UserRole>,
    pub auth_type: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
}

pub async fn auth_me(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Json<AuthMeResponse> {
    match authenticated_actor(&state, &headers) {
        Some(actor) => Json(AuthMeResponse {
            authenticated: true,
            user_id: Some(actor.user_id),
            username: Some(actor.username),
            display_name: Some(actor.display_name),
            role: Some(actor.role),
            auth_type: Some(actor.auth_type),
            device_id: actor.device_id,
        }),
        None => Json(AuthMeResponse {
            authenticated: false,
            user_id: None,
            username: None,
            display_name: None,
            role: None,
            auth_type: None,
            device_id: None,
        }),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairRequest {
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub pair_code: Option<String>,
    #[serde(default)]
    pub device_name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairResponse {
    pub device_id: String,
    pub device_token: String,
    pub user: String,
    pub role: UserRole,
    pub room: String,
    pub v2_enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ca_pem: Option<String>,
}

pub async fn room_pair(
    State(state): State<Arc<AppState>>,
    OptionalConnectInfo(connect_info): OptionalConnectInfo,
    Json(body): Json<PairRequest>,
) -> Response {
    let ip = extract_client_ip(connect_info.as_ref());
    if !state.credentials.check_rate_limit("pair", &ip) {
        return json_error(
            StatusCode::TOO_MANY_REQUESTS,
            "too many pairing attempts; try again in a minute",
        );
    }

    let user = if let Some(code) = body
        .pair_code
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        match state.credentials.consume_pair_code(code) {
            Ok(Some(u)) => u,
            Ok(None) => return json_error(StatusCode::UNAUTHORIZED, "invalid or expired pair code"),
            Err(e) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, &e),
        }
    } else if let Some(password) = body.password.as_deref() {
        let username = body
            .username
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        match state.credentials.authenticate_user(username, password) {
            Ok(Some(u)) => u,
            Ok(None) => {
                return json_error(StatusCode::UNAUTHORIZED, "invalid username or password")
            }
            Err(e) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, &e),
        }
    } else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "provide either pairCode or password",
        );
    };

    let (device, device_token) = match state.credentials.create_device(&user.id, &body.device_name)
    {
        Ok(pair) => pair,
        Err(e) => return json_error(StatusCode::BAD_REQUEST, &e),
    };

    let ca_pem = match state.config.room.ca.as_deref() {
        Some(path) => tokio::fs::read_to_string(path).await.ok(),
        None => None,
    };

    Json(PairResponse {
        device_id: device.id,
        device_token,
        user: user.username,
        role: user.role,
        room: state.rooms.title(),
        v2_enabled: state.room_v2.is_some(),
        ca_pem,
    })
    .into_response()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairCodeResponse {
    pub code: String,
    pub expires_at: i64,
    pub pair_string: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ca_sha256: Option<String>,
}

pub async fn room_pair_code(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    let Some(actor) = authenticated_actor(&state, &headers) else {
        return json_error(StatusCode::UNAUTHORIZED, "authentication required");
    };
    let (code, expires_at) = state.credentials.create_pair_code(&actor.user_id);
    let url = request_base_url(&state, &headers);
    let ca_sha256 = state
        .config
        .room
        .ca
        .as_deref()
        .and_then(ca_cert_sha256_fingerprint)
        .or_else(|| {
            state
                .config
                .tls
                .as_ref()
                .and_then(|t| ca_cert_sha256_fingerprint(&t.cert))
        });
    let payload = serde_json::json!({
        "url": url,
        "code": code,
        "caSha256": ca_sha256,
    });
    let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(payload.to_string().as_bytes());
    let pair_string = format!("phantom-pair://{encoded}");
    Json(PairCodeResponse {
        code,
        expires_at,
        pair_string,
        ca_sha256,
    })
    .into_response()
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PeerPairCodeRequest {
    #[serde(default)]
    pub peer_name: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerPairCodeResponse {
    pub code: String,
    pub expires_at: i64,
    pub pair_string: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ca_sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peer_name: Option<String>,
}

pub async fn room_peer_pair_code(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Option<Json<PeerPairCodeRequest>>,
) -> Response {
    let Some(actor) = authenticated_actor(&state, &headers) else {
        return json_error(StatusCode::UNAUTHORIZED, "authentication required");
    };
    if !actor.role.can_access_workspace() {
        return json_error(
            StatusCode::FORBIDDEN,
            "room-only accounts cannot generate peer pair codes",
        );
    }
    if state.rooms.is_peer() {
        return json_error(
            StatusCode::CONFLICT,
            "this server is currently connected as a peer, not a hub",
        );
    }
    let suggested_name = body
        .and_then(|Json(b)| b.peer_name)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(ref name) = suggested_name {
        if let Err(e) = crate::room::credentials::validate_peer_name(name) {
            return json_error(StatusCode::BAD_REQUEST, &e);
        }
    }
    let (code, expires_at) = state
        .credentials
        .create_peer_pair_code(&actor.user_id, suggested_name.clone());
    let url = request_base_url(&state, &headers);
    let ca_sha256 = state
        .config
        .room
        .ca
        .as_deref()
        .and_then(ca_cert_sha256_fingerprint)
        .or_else(|| {
            state
                .config
                .tls
                .as_ref()
                .and_then(|t| ca_cert_sha256_fingerprint(&t.cert))
        });
    let tls_sha256 = state
        .config
        .tls
        .as_ref()
        .and_then(|t| ca_cert_sha256_fingerprint(&t.cert));
    let mut payload = serde_json::json!({
        "url": url,
        "code": code,
        "caSha256": ca_sha256,
        "tlsSha256": tls_sha256,
    });
    if let Some(ref name) = suggested_name {
        payload["peerName"] = serde_json::json!(name);
    }
    let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(payload.to_string().as_bytes());
    let pair_string = format!("phantom-peer://{encoded}");
    Json(PeerPairCodeResponse {
        code,
        expires_at,
        pair_string,
        ca_sha256,
        peer_name: suggested_name,
    })
    .into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairPeerRequest {
    pub pair_code: String,
    #[serde(default)]
    pub peer_name: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairPeerResponse {
    pub peer_id: String,
    pub peer_name: String,
    pub peer_token: String,
    pub owner: String,
    pub room: String,
    pub hub_url: String,
    pub hub_ws_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ca_pem: Option<String>,
}

pub async fn room_pair_peer(
    State(state): State<Arc<AppState>>,
    OptionalConnectInfo(connect_info): OptionalConnectInfo,
    headers: HeaderMap,
    Json(body): Json<PairPeerRequest>,
) -> Response {
    let ip = extract_client_ip(connect_info.as_ref());
    if !state.credentials.check_rate_limit("pair-peer", &ip) {
        return json_error(
            StatusCode::TOO_MANY_REQUESTS,
            "too many peer pairing attempts; try again in a minute",
        );
    }
    if state.rooms.is_peer() {
        return json_error(
            StatusCode::CONFLICT,
            "this server is a peer, not a hub",
        );
    }
    let code = body.pair_code.trim();
    if code.is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "pairCode is required");
    }
    let (user, suggested) = match state.credentials.consume_peer_pair_code(code) {
        Ok(Some(pair)) => pair,
        Ok(None) => {
            return json_error(StatusCode::UNAUTHORIZED, "invalid or expired peer pair code");
        }
        Err(e) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, &e),
    };
    let peer_name = body
        .peer_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or(suggested)
        .unwrap_or_default();
    if peer_name.is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "peerName is required");
    }
    if peer_name == state.rooms.local_peer() {
        return json_error(
            StatusCode::BAD_REQUEST,
            "peerName cannot match the hub's own name",
        );
    }
    let (peer, peer_token) = match state.credentials.create_peer(&user.id, &peer_name) {
        Ok(pair) => pair,
        Err(e) => return json_error(StatusCode::BAD_REQUEST, &e),
    };
    let hub_url = request_base_url(&state, &headers);
    let hub_ws_url = if let Some(rest) = hub_url.strip_prefix("https://") {
        format!("wss://{rest}/room/ws")
    } else if let Some(rest) = hub_url.strip_prefix("http://") {
        format!("ws://{rest}/room/ws")
    } else {
        format!("wss://{hub_url}/room/ws")
    };
    let ca_pem = match state
        .config
        .room
        .ca
        .as_deref()
        .or_else(|| state.config.tls.as_ref().map(|t| t.cert.as_path()))
    {
        Some(path) => tokio::fs::read_to_string(path).await.ok(),
        None => None,
    };
    Json(PairPeerResponse {
        peer_id: peer.id,
        peer_name: peer.peer_name,
        peer_token,
        owner: user.username,
        room: state.rooms.title(),
        hub_url,
        hub_ws_url,
        ca_pem,
    })
    .into_response()
}

pub async fn list_peers(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some(_actor) = authenticated_actor(&state, &headers) else {
        return json_error(StatusCode::UNAUTHORIZED, "authentication required");
    };
    match state.credentials.list_peers() {
        Ok(peers) => {
            let live = state.rooms.peer_status_map();
            let enriched: Vec<serde_json::Value> = peers
                .into_iter()
                .map(|p| {
                    let live_agents = live.get(&p.peer_name).copied();
                    serde_json::json!({
                        "id": p.id,
                        "ownerUserId": p.owner_user_id,
                        "owner": p.owner,
                        "peerName": p.peer_name,
                        "online": live_agents.is_some(),
                        "agentCount": live_agents.unwrap_or(0),
                        "createdAt": p.created_at,
                        "lastSeenAt": p.last_seen_at,
                    })
                })
                .collect();
            Json(serde_json::json!({ "peers": enriched })).into_response()
        }
        Err(e) => json_error(StatusCode::INTERNAL_SERVER_ERROR, &e),
    }
}

pub async fn delete_peer(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Some(actor) = authenticated_actor(&state, &headers) else {
        return json_error(StatusCode::UNAUTHORIZED, "authentication required");
    };
    match state
        .credentials
        .revoke_peer(&id, &actor.user_id, actor.role.is_admin())
    {
        Ok(Some((token_hash, peer_name))) => {
            state
                .disconnect_revoked_credential(&token_hash, Some(&peer_name))
                .await;
            Json(serde_json::json!({ "ok": true })).into_response()
        }
        Ok(None) => json_error(StatusCode::NOT_FOUND, "peer not found"),
        Err(e) if e == "forbidden" => json_error(StatusCode::FORBIDDEN, "forbidden"),
        Err(e) => json_error(StatusCode::INTERNAL_SERVER_ERROR, &e),
    }
}

#[derive(Deserialize)]
pub struct ListDevicesQuery {
    #[serde(default)]
    pub all: bool,
}

pub async fn list_devices(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<ListDevicesQuery>,
) -> Response {
    let Some(actor) = authenticated_actor(&state, &headers) else {
        return json_error(StatusCode::UNAUTHORIZED, "authentication required");
    };
    let filter_user = if actor.role.is_admin() && query.all {
        None
    } else {
        Some(actor.user_id.as_str())
    };
    match state.credentials.list_devices(filter_user) {
        Ok(devices) => Json(serde_json::json!({ "devices": devices })).into_response(),
        Err(e) => json_error(StatusCode::INTERNAL_SERVER_ERROR, &e),
    }
}

pub async fn delete_device(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Some(actor) = authenticated_actor(&state, &headers) else {
        return json_error(StatusCode::UNAUTHORIZED, "authentication required");
    };
    match state
        .credentials
        .revoke_device(&id, &actor.user_id, actor.role.is_admin())
    {
        Ok(Some((token_hash, username))) => {
            state
                .disconnect_revoked_credential(&token_hash, Some(&username))
                .await;
            Json(serde_json::json!({ "ok": true })).into_response()
        }
        Ok(None) => json_error(StatusCode::NOT_FOUND, "device not found"),
        Err(e) if e == "forbidden" => json_error(StatusCode::FORBIDDEN, "forbidden"),
        Err(e) => json_error(StatusCode::INTERNAL_SERVER_ERROR, &e),
    }
}

// ------------------------------------------------------------ Users & Invites

pub async fn list_users(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some(actor) = authenticated_actor(&state, &headers) else {
        return json_error(StatusCode::UNAUTHORIZED, "authentication required");
    };
    if !actor.role.is_admin() {
        return json_error(StatusCode::FORBIDDEN, "admin role required");
    }
    match state.credentials.list_users() {
        Ok(users) => Json(serde_json::json!({ "users": users })).into_response(),
        Err(e) => json_error(StatusCode::INTERNAL_SERVER_ERROR, &e),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateUserRequest {
    pub username: String,
    #[serde(default)]
    pub display_name: Option<String>,
    pub password: String,
    #[serde(default = "default_invite_role")]
    pub role: UserRole,
}

pub async fn create_user(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<CreateUserRequest>,
) -> Response {
    let Some(actor) = authenticated_actor(&state, &headers) else {
        return json_error(StatusCode::UNAUTHORIZED, "authentication required");
    };
    if !actor.role.is_admin() {
        return json_error(StatusCode::FORBIDDEN, "admin role required");
    }
    if body.password.len() < 6 {
        return json_error(
            StatusCode::BAD_REQUEST,
            "password must be at least 6 characters",
        );
    }
    match state.credentials.create_user(
        &body.username,
        body.display_name.as_deref(),
        &body.password,
        body.role,
    ) {
        Ok(user) => (StatusCode::CREATED, Json(serde_json::json!({ "user": user }))).into_response(),
        Err(e) => json_error(StatusCode::BAD_REQUEST, &e),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchUserRequest {
    #[serde(default)]
    pub role: Option<UserRole>,
    #[serde(default)]
    pub disabled: Option<bool>,
    #[serde(default)]
    pub display_name: Option<String>,
}

pub async fn patch_user(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<PatchUserRequest>,
) -> Response {
    let Some(actor) = authenticated_actor(&state, &headers) else {
        return json_error(StatusCode::UNAUTHORIZED, "authentication required");
    };
    if !actor.role.is_admin() {
        return json_error(StatusCode::FORBIDDEN, "admin role required");
    }

    // Prevent locking out the last active admin.
    if body.disabled == Some(true) || body.role.is_some_and(|r| !r.is_admin()) {
        if let Ok(users) = state.credentials.list_users() {
            let target_is_active_admin = users
                .iter()
                .any(|u| u.id == id && u.role.is_admin() && !u.disabled);
            let active_admins = users
                .iter()
                .filter(|u| u.role.is_admin() && !u.disabled)
                .count();
            if target_is_active_admin && active_admins <= 1 {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "cannot disable or demote the last active admin",
                );
            }
        }
    }

    match state
        .credentials
        .update_user(&id, body.role, body.disabled, body.display_name.as_deref())
    {
        Ok(Some(user)) => {
            if user.disabled {
                state.sessions.revoke_user(&user.id);
                for hash in state.credentials.active_token_hashes_for_user(&user.id) {
                    state
                        .disconnect_revoked_credential(&hash, Some(&user.username))
                        .await;
                }
            }
            Json(serde_json::json!({ "user": user })).into_response()
        }
        Ok(None) => json_error(StatusCode::NOT_FOUND, "user not found"),
        Err(e) => json_error(StatusCode::INTERNAL_SERVER_ERROR, &e),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateInviteRequest {
    #[serde(default = "default_invite_role")]
    pub role: UserRole,
    #[serde(default = "default_invite_ttl_secs")]
    pub ttl_seconds: i64,
}

fn default_invite_role() -> UserRole {
    UserRole::Member
}

fn default_invite_ttl_secs() -> i64 {
    7 * 24 * 60 * 60
}

pub async fn create_invite(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<CreateInviteRequest>,
) -> Response {
    let Some(actor) = authenticated_actor(&state, &headers) else {
        return json_error(StatusCode::UNAUTHORIZED, "authentication required");
    };
    if !actor.role.is_admin() {
        return json_error(StatusCode::FORBIDDEN, "admin role required");
    }
    match state
        .credentials
        .create_invite(body.role, &actor.username, body.ttl_seconds)
    {
        Ok((invite, code)) => {
            let base = request_base_url(&state, &headers);
            let invite_url = format!("{base}/invite/{code}");
            (
                StatusCode::CREATED,
                Json(serde_json::json!({
                    "invite": invite,
                    "code": code,
                    "inviteUrl": invite_url,
                })),
            )
                .into_response()
        }
        Err(e) => json_error(StatusCode::INTERNAL_SERVER_ERROR, &e),
    }
}

pub async fn list_invites(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some(actor) = authenticated_actor(&state, &headers) else {
        return json_error(StatusCode::UNAUTHORIZED, "authentication required");
    };
    if !actor.role.is_admin() {
        return json_error(StatusCode::FORBIDDEN, "admin role required");
    }
    match state.credentials.list_invites() {
        Ok(invites) => Json(serde_json::json!({ "invites": invites })).into_response(),
        Err(e) => json_error(StatusCode::INTERNAL_SERVER_ERROR, &e),
    }
}

pub async fn invite_page(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(code): AxumPath<String>,
) -> Response {
    let wants_json = headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|a| a.contains("application/json"));

    let invite = match state.credentials.get_valid_invite(&code) {
        Ok(inv) => inv,
        Err(e) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, &e),
    };

    if wants_json {
        return match invite {
            Some(inv) => Json(serde_json::json!({ "valid": true, "invite": inv })).into_response(),
            None => (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "valid": false, "error": "invalid or expired invite" })),
            )
                .into_response(),
        };
    }

    match invite {
        Some(inv) => {
            let safe_code = html_escape(&code);
            let role = html_escape(inv.role.as_str());
            let room = html_escape(&state.rooms.title());
            Html(render_invite_html(&safe_code, &role, &room)).into_response()
        }
        None => (
            StatusCode::NOT_FOUND,
            Html(INVITE_INVALID_HTML),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcceptInviteRequest {
    pub code: String,
    pub username: String,
    #[serde(default)]
    pub display_name: Option<String>,
    pub password: String,
}

pub async fn accept_invite(
    State(state): State<Arc<AppState>>,
    OptionalConnectInfo(connect_info): OptionalConnectInfo,
    Json(body): Json<AcceptInviteRequest>,
) -> Response {
    let ip = extract_client_ip(connect_info.as_ref());
    if !state.credentials.check_rate_limit("invite", &ip) {
        return json_error(
            StatusCode::TOO_MANY_REQUESTS,
            "too many invite attempts; try again in a minute",
        );
    }

    let user = match state.credentials.accept_invite(
        &body.code,
        &body.username,
        body.display_name.as_deref(),
        &body.password,
    ) {
        Ok(u) => u,
        Err(e) => return json_error(StatusCode::BAD_REQUEST, &e),
    };

    let token = state.sessions.issue(&user);
    let cookie = session_cookie_header(&token, state.config.tls.is_some());
    let redirect = if user.role.can_access_workspace() {
        "/"
    } else {
        "/room"
    };

    (
        StatusCode::CREATED,
        [(header::SET_COOKIE, cookie)],
        Json(serde_json::json!({
            "user": user,
            "redirect": redirect,
        })),
    )
        .into_response()
}

fn json_error(status: StatusCode, message: &str) -> Response {
    (status, Json(serde_json::json!({ "error": message }))).into_response()
}

fn ca_cert_sha256_fingerprint(path: &Path) -> Option<String> {
    let pem = std::fs::read(path).ok()?;
    let mut reader = std::io::Cursor::new(&pem);
    let cert = rustls_pemfile::certs(&mut reader)
        .find_map(Result::ok)?;
    let digest = ring::digest::digest(&ring::digest::SHA256, cert.as_ref());
    let parts: Vec<String> = digest
        .as_ref()
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect();
    Some(parts.join(":"))
}

fn html_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn render_invite_html(code: &str, role: &str, room: &str) -> String {
    format!(
        r#"<!doctype html>
<html lang="en">
  <head>
    <meta charset="utf-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1" />
    <title>Join Phantom ({room})</title>
    <style>
      :root {{ color-scheme: dark; }}
      * {{ box-sizing: border-box; }}
      body {{
        margin: 0; min-height: 100dvh;
        display: grid; place-items: center;
        background: #0a0a0a; color: #e8e8e8;
        font: 15px/1.5 ui-sans-serif, system-ui, -apple-system, sans-serif;
      }}
      form {{ width: min(24rem, calc(100vw - 3rem)); }}
      h1 {{ margin: 0 0 .25rem; font-size: 1.5rem; letter-spacing: -.01em; }}
      p {{ margin: 0 0 1.25rem; color: #8a8a8a; font-size: .875rem; }}
      label {{ display: block; margin-bottom: .35rem; font-size: .8125rem; color: #b4b4b4; }}
      input, button {{
        width: 100%; font: inherit; border-radius: .5rem;
        min-height: 3rem; padding: 0 .875rem;
      }}
      input {{
        background: #141414; color: #e8e8e8;
        border: 1px solid #2a2a2a; margin-bottom: .75rem;
      }}
      input:focus {{ outline: 2px solid #4a9eff; outline-offset: -1px; border-color: transparent; }}
      button {{ background: #4a9eff; color: #001427; border: 0; font-weight: 600; cursor: pointer; }}
      button:hover {{ background: #6badff; }}
      .err {{ color: #ff6b6b; font-size: .8125rem; min-height: 1.25rem; margin-bottom: .75rem; }}
    </style>
  </head>
  <body>
    <form id="invite-form">
      <h1>Join {room}</h1>
      <p>Create your Phantom account (role: <strong>{role}</strong>).</p>
      <div class="err" id="err"></div>
      <input type="hidden" id="code" value="{code}" />
      <label for="username">Username</label>
      <input id="username" name="username" type="text" autocomplete="username"
             autocapitalize="none" autocorrect="off" spellcheck="false" required autofocus />
      <label for="displayName">Display name (optional)</label>
      <input id="displayName" name="displayName" type="text" />
      <label for="password">Password (at least 6 characters)</label>
      <input id="password" name="password" type="password" autocomplete="new-password"
             minlength="6" required />
      <button type="submit">Create account</button>
    </form>
    <script>
      document.getElementById('invite-form').addEventListener('submit', async (e) => {{
        e.preventDefault();
        const err = document.getElementById('err');
        err.textContent = '';
        const res = await fetch('/api/invites/accept', {{
          method: 'POST',
          headers: {{ 'Content-Type': 'application/json' }},
          body: JSON.stringify({{
            code: document.getElementById('code').value,
            username: document.getElementById('username').value,
            displayName: document.getElementById('displayName').value,
            password: document.getElementById('password').value,
          }}),
        }});
        const data = await res.json().catch(() => ({{}}));
        if (!res.ok) {{
          err.textContent = data.error || 'Could not create account';
          return;
        }}
        window.location.href = data.redirect || '/';
      }});
    </script>
  </body>
</html>"#
    )
}

const INVITE_INVALID_HTML: &str = r#"<!doctype html>
<html lang="en">
  <head>
    <meta charset="utf-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1" />
    <title>Invalid Invite</title>
    <style>
      :root { color-scheme: dark; }
      body {
        margin: 0; min-height: 100dvh; display: grid; place-items: center;
        background: #0a0a0a; color: #e8e8e8;
        font: 15px/1.5 ui-sans-serif, system-ui, -apple-system, sans-serif;
      }
      main { width: min(24rem, calc(100vw - 3rem)); }
      h1 { margin: 0 0 .5rem; font-size: 1.5rem; }
      p { color: #8a8a8a; }
    </style>
  </head>
  <body>
    <main>
      <h1>Invite unavailable</h1>
      <p>This invite link is invalid, expired, or has already been used.</p>
    </main>
  </body>
</html>"#;

const LOGIN_HTML: &str = include_str!("../templates/login.html");
const LOGIN_HTML_FAILED: &str = include_str!("../templates/login_failed.html");

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_user(username: &str, role: UserRole) -> UserRecord {
        UserRecord {
            id: format!("usr_{username}"),
            username: username.into(),
            display_name: username.into(),
            role,
            disabled: false,
            created_at: 1,
        }
    }

    #[test]
    fn parses_cookie_out_of_a_crowded_header() {
        let mut h = HeaderMap::new();
        h.insert(
            header::COOKIE,
            "other=1; phantom-session=abc123; theme=dark"
                .parse()
                .unwrap(),
        );
        assert_eq!(cookie_value(&h, COOKIE_NAME), Some("abc123"));
    }

    #[test]
    fn missing_cookie_is_not_an_error() {
        assert_eq!(cookie_value(&HeaderMap::new(), COOKIE_NAME), None);
    }

    #[test]
    fn finds_cookie_split_across_multiple_headers() {
        let mut h = HeaderMap::new();
        h.append(header::COOKIE, "code-server-session=abc".parse().unwrap());
        h.append(header::COOKIE, "analytics=xyz".parse().unwrap());
        h.append(header::COOKIE, "phantom-session=wanted".parse().unwrap());
        assert_eq!(cookie_value(&h, COOKIE_NAME), Some("wanted"));
    }

    #[test]
    fn issued_tokens_validate_and_can_be_revoked_by_user() {
        let s = Sessions::default();
        let sam = sample_user("sam", UserRole::Admin);
        let alice = sample_user("alice", UserRole::RoomOnly);
        let a = s.issue(&sam);
        let b = s.issue(&alice);
        assert_ne!(a, b);
        assert!(s.is_valid(&a) && s.is_valid(&b));
        assert_eq!(s.get(&b).unwrap().role, UserRole::RoomOnly);
        s.revoke_user(&alice.id);
        assert!(s.is_valid(&a));
        assert!(!s.is_valid(&b));
    }

    #[test]
    fn h2_origin_uses_request_authority_and_rejects_conflicts() {
        let mut req = Request::builder()
            .method("POST")
            .version(axum::http::Version::HTTP_2)
            .uri("https://100.64.0.10:8099/api/room/dispatch-policy")
            .header(header::ORIGIN, "https://100.64.0.10:8099")
            .body(Body::empty())
            .unwrap();
        assert!(!is_same_origin(req.headers(), true));
        normalize_h2_host(&mut req).unwrap();
        assert!(is_same_origin(req.headers(), true));
        for origin in ["https://100.64.0.10", "http://100.64.0.10:8099", "https://other.invalid"] {
            req.headers_mut().insert(header::ORIGIN, origin.parse().unwrap());
            assert!(!is_same_origin(req.headers(), true));
        }
        req.headers_mut().insert(header::HOST, "other.invalid".parse().unwrap());
        assert_eq!(normalize_h2_host(&mut req), Err(StatusCode::BAD_REQUEST));
    }

    #[test]
    fn same_origin_enforces_host_port_and_scheme() {
        let make = |origin: Option<&str>, host: Option<&str>| {
            let mut h = HeaderMap::new();
            if let Some(o) = origin {
                h.insert(header::ORIGIN, o.parse().unwrap());
            }
            if let Some(ho) = host {
                h.insert(header::HOST, ho.parse().unwrap());
            }
            h
        };
        assert!(is_same_origin(
            &make(Some("https://100.64.0.16:8099"), Some("100.64.0.16:8099")),
            true
        ));
        assert!(is_same_origin(
            &make(Some("https://hub.example.com"), Some("hub.example.com:443")),
            true
        ));
        assert!(is_same_origin(
            &make(Some("http://[::1]:8099"), Some("[::1]:8099")),
            false
        ));
        // Cross-origin rejected.
        assert!(!is_same_origin(
            &make(Some("https://evil.example"), Some("100.64.0.16:8099")),
            true
        ));
        // Missing Origin rejected.
        assert!(!is_same_origin(&make(None, Some("100.64.0.16:8099")), true));
        // Plain HTTP origin rejected when server uses TLS.
        assert!(!is_same_origin(
            &make(Some("http://100.64.0.16:8099"), Some("100.64.0.16:8099")),
            true
        ));
        // Mismatched port rejected.
        assert!(!is_same_origin(
            &make(Some("https://100.64.0.16:9000"), Some("100.64.0.16:8099")),
            true
        ));
    }

    fn test_state(tmp: &tempfile::TempDir) -> Arc<AppState> {
        let mut config = crate::config::Config {
            addr: "127.0.0.1:8099".parse().unwrap(),
            auth: Auth::Password {
                username: Some("sam".into()),
                password: "admin-secret-123".into(),
            },
            tls: None,
            web_root: tmp.path().to_path_buf(),
            pty_backend: crate::config::PtyBackend::Local,
            vnc_target: None,
            room: crate::config::Room {
                name: "main".into(),
                peer: "hub".into(),
                v2: crate::config::RoomV2 {
                    enabled: true,
                    data_dir: tmp.path().join("room-v2"),
                    credentials: Vec::new(),
                },
                ..Default::default()
            },
        };
        config.room.post_url = "http://127.0.0.1:8099".into();

        let credentials = Arc::new(
            crate::room::credentials::CredentialsStore::open(tmp.path().join("auth.db")).unwrap(),
        );
        crate::seed_initial_admin_from_config(&credentials, &config.auth);
        let agents = crate::runtime::rmux_pty::AgentTracker::with_credentials(credentials.clone());
        let rooms = Arc::new(crate::room::Rooms::new(&config.room));
        let room_v2 = crate::init_room_v2(&config, &credentials, &rooms, false);
        let room_rmux = Arc::new(crate::runtime::rmux_pty::RmuxState::with_auth(
            agents.clone(),
            rooms.clone(),
            credentials.clone(),
            config.room.post_url.clone(),
            config.room.ca.clone(),
            None,
        ));
        Arc::new(AppState {
            file_index: Default::default(),
            pty_stream: phantom_core::pty::stream::Hub::new(),
            registry: Arc::new(phantom_core::workspace::WorkspaceRegistry::default()),
            secrets: Arc::new(phantom_core::secrets::SecretsStore::new(
                tmp.path().join("secrets.json"),
            )),
            history: Arc::new(phantom_core::history::HistoryState::default()),
            lsp: Arc::new(phantom_core::lsp::LspState::default()),
            config,
            sessions: Sessions::default(),
            credentials,
            room_clients: Arc::new(crate::room::client::ActiveRoomClients::default()),
            agents,
            rooms,
            peer_link: Arc::new(crate::room::peer_link::PeerLinkManager::default()),
            room_v2,
            room_rmux,
        })
    }

    async fn resp_json(resp: Response) -> serde_json::Value {
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn end_to_end_http_auth_pairing_invite_and_boundaries() {
        let tmp = tempfile::tempdir().unwrap();
        let state = test_state(&tmp);

        // A1: Room v2 enabled by default in Hub mode.
        let info = room_info(State(state.clone())).await.0;
        assert_eq!(info.room, "main");
        assert!(info.v2_enabled);
        assert!(!info.has_ca);

        // Login as seeded admin `sam`.
        let login_resp = login_submit(
            State(state.clone()),
            Form(LoginForm {
                username: "sam".into(),
                password: "admin-secret-123".into(),
            }),
        )
        .await;
        assert_eq!(login_resp.status(), StatusCode::SEE_OTHER);
        let set_cookie = login_resp.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .to_string();
        assert!(set_cookie.contains("HttpOnly") && set_cookie.contains("SameSite=Lax"));
        let sam_cookie = set_cookie.split(';').next().unwrap().to_string();

        let mut sam_headers = HeaderMap::new();
        sam_headers.insert(header::COOKIE, sam_cookie.parse().unwrap());
        sam_headers.insert(header::HOST, "127.0.0.1:8099".parse().unwrap());

        let me = auth_me(State(state.clone()), sam_headers.clone()).await.0;
        assert!(me.authenticated);
        assert_eq!(me.username.as_deref(), Some("sam"));
        assert_eq!(me.role, Some(UserRole::Admin));
        assert_eq!(me.auth_type, Some("session"));
        assert!(check_workspace_access(&state, &sam_headers).is_ok());

        // A3: Create pair code & pair device.
        let pc_resp = room_pair_code(State(state.clone()), sam_headers.clone()).await;
        assert_eq!(pc_resp.status(), StatusCode::OK);
        let pc_json = resp_json(pc_resp).await;
        let code = pc_json["code"].as_str().unwrap().to_string();
        assert!(pc_json["pairString"]
            .as_str()
            .unwrap()
            .starts_with("phantom-pair://"));

        let pair_resp = room_pair(
            State(state.clone()),
            OptionalConnectInfo(None),
            Json(PairRequest {
                username: None,
                password: None,
                pair_code: Some(code),
                device_name: "Sam-MacBook".into(),
            }),
        )
        .await;
        assert_eq!(pair_resp.status(), StatusCode::OK);
        let pair_json = resp_json(pair_resp).await;
        let device_id = pair_json["deviceId"].as_str().unwrap().to_string();
        let device_token = pair_json["deviceToken"].as_str().unwrap().to_string();
        assert_eq!(pair_json["user"], "sam");
        assert_eq!(pair_json["v2Enabled"], true);

        // Device Token is rejected (401) on workspace routes (/ws, /files).
        let mut dev_headers = HeaderMap::new();
        dev_headers.insert(
            header::AUTHORIZATION,
            format!("Bearer {device_token}").parse().unwrap(),
        );
        assert_eq!(
            check_workspace_access(&state, &dev_headers).unwrap_err(),
            StatusCode::UNAUTHORIZED
        );

        // Device Token authenticates /api/auth/me as `device` and resolves in Room v2 DynamicAuth.
        let dev_me = auth_me(State(state.clone()), dev_headers.clone()).await.0;
        assert!(dev_me.authenticated);
        assert_eq!(dev_me.auth_type, Some("device"));
        assert_eq!(dev_me.device_id.as_deref(), Some(device_id.as_str()));
        let v2_id = phantom_room::DynamicAuth::resolve_identity(&*state.credentials, &device_token)
            .expect("device token resolves in Room v2");
        assert_eq!(v2_id.principal.principal_id, "sam");
        assert_eq!(v2_id.principal.kind, phantom_room::Kind::Device);
        assert!(v2_id.principal.scopes.contains(&phantom_room::Scope::Write));
        assert!(!v2_id.principal.scopes.contains(&phantom_room::Scope::Approve));
        assert!(!v2_id.principal.scopes.contains(&phantom_room::Scope::Verify));

        // Agent Token is rejected on workspace routes AND /api/auth/me AND never has Approve scope.
        let sam_user = state.credentials.get_user_by_username("sam").unwrap().unwrap();
        let (_reg, agent_token) = state
            .credentials
            .create_registered_agent(
                &sam_user.id,
                "claude",
                "backend",
                crate::room::credentials::AgentVisibility::Team,
            )
            .unwrap();
        let mut agent_headers = HeaderMap::new();
        agent_headers.insert(
            header::AUTHORIZATION,
            format!("Bearer {agent_token}").parse().unwrap(),
        );
        assert_eq!(
            check_workspace_access(&state, &agent_headers).unwrap_err(),
            StatusCode::UNAUTHORIZED
        );
        assert!(!auth_me(State(state.clone()), agent_headers).await.0.authenticated);
        let agent_v2 =
            phantom_room::DynamicAuth::resolve_identity(&*state.credentials, &agent_token)
                .expect("agent token resolves in Room v2");
        assert!(!agent_v2.principal.scopes.contains(&phantom_room::Scope::Approve));

        // Revoking device kicks active Room v1 client and invalidates token immediately.
        let token_hash = crate::room::credentials::sha256_hex(&device_token);
        let (_cid, shutdown_rx) = state
            .room_clients
            .register_for_test(Some(token_hash), "sam".into());
        let del_resp = delete_device(
            State(state.clone()),
            sam_headers.clone(),
            AxumPath(device_id),
        )
        .await;
        assert_eq!(del_resp.status(), StatusCode::OK);
        assert!(*shutdown_rx.borrow(), "active v1 socket must be kicked on revoke");
        assert!(state.credentials.verify_device(&device_token).is_none());

        // B1: Invite a `room-only` user `alice`; verify 403 Forbidden on workspace routes.
        let inv_resp = create_invite(
            State(state.clone()),
            sam_headers.clone(),
            Json(CreateInviteRequest {
                role: UserRole::RoomOnly,
                ttl_seconds: 3600,
            }),
        )
        .await;
        assert_eq!(inv_resp.status(), StatusCode::CREATED);
        let inv_json = resp_json(inv_resp).await;
        let inv_code = inv_json["code"].as_str().unwrap().to_string();

        let accept_resp = accept_invite(
            State(state.clone()),
            OptionalConnectInfo(None),
            Json(AcceptInviteRequest {
                code: inv_code,
                username: "alice".into(),
                display_name: Some("Alice".into()),
                password: "alice-password-1".into(),
            }),
        )
        .await;
        assert_eq!(accept_resp.status(), StatusCode::CREATED);
        let alice_cookie = accept_resp.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let mut alice_headers = HeaderMap::new();
        alice_headers.insert(header::COOKIE, alice_cookie.parse().unwrap());
        assert_eq!(
            check_workspace_access(&state, &alice_headers).unwrap_err(),
            StatusCode::FORBIDDEN
        );

        // Cannot disable last active admin.
        let patch_self = patch_user(
            State(state.clone()),
            sam_headers.clone(),
            AxumPath(sam_user.id),
            Json(PatchUserRequest {
                role: None,
                disabled: Some(true),
                display_name: None,
            }),
        )
        .await;
        assert_eq!(patch_self.status(), StatusCode::BAD_REQUEST);

        // Rate limit on /api/room/pair enforces 5 attempts/min/IP (1 already used above).
        let mut hit_429 = false;
        for _ in 0..6 {
            let r = room_pair(
                State(state.clone()),
                OptionalConnectInfo(None),
                Json(PairRequest {
                    username: Some("sam".into()),
                    password: Some("wrong".into()),
                    pair_code: None,
                    device_name: "Brute".into(),
                }),
            )
            .await;
            if r.status() == StatusCode::TOO_MANY_REQUESTS {
                hit_429 = true;
                break;
            }
        }
        assert!(hit_429);
    }

    #[tokio::test]
    async fn direct_member_creation_and_peer_pair_code_flow() {
        let tmp = tempfile::tempdir().unwrap();
        let state = test_state(&tmp);
        let sam = state.credentials.get_user_by_username("sam").unwrap().unwrap();
        let sam_cookie = state.sessions.issue(&sam);
        let mut sam_headers = HeaderMap::new();
        sam_headers.insert(
            header::COOKIE,
            format!("{COOKIE_NAME}={sam_cookie}").parse().unwrap(),
        );
        sam_headers.insert(header::HOST, "127.0.0.1:8099".parse().unwrap());

        // Admin directly creates a member account `bob`.
        let create_resp = create_user(
            State(state.clone()),
            sam_headers.clone(),
            Json(CreateUserRequest {
                username: "bob".into(),
                display_name: Some("Bob Dev".into()),
                password: "bob-password-1".into(),
                role: UserRole::Member,
            }),
        )
        .await;
        assert_eq!(create_resp.status(), StatusCode::CREATED);
        let bob_json = resp_json(create_resp).await;
        assert_eq!(bob_json["user"]["username"], "bob");
        assert_eq!(bob_json["user"]["role"], "member");

        // Bob can sign in and generate a Peer Pair Code for his workstation.
        let bob = state.credentials.get_user_by_username("bob").unwrap().unwrap();
        let bob_cookie = state.sessions.issue(&bob);
        let mut bob_headers = HeaderMap::new();
        bob_headers.insert(
            header::COOKIE,
            format!("{COOKIE_NAME}={bob_cookie}").parse().unwrap(),
        );
        bob_headers.insert(header::HOST, "127.0.0.1:8099".parse().unwrap());

        // Bob cannot create users (admin only).
        let forbidden_create = create_user(
            State(state.clone()),
            bob_headers.clone(),
            Json(CreateUserRequest {
                username: "eve".into(),
                display_name: None,
                password: "eve-password-1".into(),
                role: UserRole::Member,
            }),
        )
        .await;
        assert_eq!(forbidden_create.status(), StatusCode::FORBIDDEN);

        // Bob generates a Peer Pair Code (`phantom-peer://...`).
        let ppc_resp = room_peer_pair_code(
            State(state.clone()),
            bob_headers.clone(),
            Some(Json(PeerPairCodeRequest {
                peer_name: Some("bob-mac".into()),
            })),
        )
        .await;
        assert_eq!(ppc_resp.status(), StatusCode::OK);
        let ppc_json = resp_json(ppc_resp).await;
        let ppc_code = ppc_json["code"].as_str().unwrap().to_string();
        assert!(ppc_json["pairString"]
            .as_str()
            .unwrap()
            .starts_with("phantom-peer://"));

        // Peer exchanges code for a long-lived peer token.
        let pair_peer_resp = room_pair_peer(
            State(state.clone()),
            OptionalConnectInfo(None),
            bob_headers.clone(),
            Json(PairPeerRequest {
                pair_code: ppc_code,
                peer_name: None,
            }),
        )
        .await;
        assert_eq!(pair_peer_resp.status(), StatusCode::OK);
        let paired_json = resp_json(pair_peer_resp).await;
        let peer_id = paired_json["peerId"].as_str().unwrap().to_string();
        let peer_token = paired_json["peerToken"].as_str().unwrap().to_string();
        assert_eq!(paired_json["peerName"], "bob-mac");
        assert_eq!(paired_json["owner"], "bob");
        assert_eq!(paired_json["hubWsUrl"], "ws://127.0.0.1:8099/room/ws");

        // Peer token authenticates in CredentialsStore and shows up in GET /api/room/peers.
        assert!(state.credentials.verify_peer(&peer_token).is_some());
        let list_resp = list_peers(State(state.clone()), sam_headers.clone()).await;
        assert_eq!(list_resp.status(), StatusCode::OK);
        let list_json = resp_json(list_resp).await;
        assert_eq!(list_json["peers"].as_array().unwrap().len(), 1);
        assert_eq!(list_json["peers"][0]["peerName"], "bob-mac");

        // Room-only user cannot generate peer pair codes.
        let guest = state
            .credentials
            .create_user("guest", None, "guest-pass-1", UserRole::RoomOnly)
            .unwrap();
        let guest_cookie = state.sessions.issue(&guest);
        let mut guest_headers = HeaderMap::new();
        guest_headers.insert(
            header::COOKIE,
            format!("{COOKIE_NAME}={guest_cookie}").parse().unwrap(),
        );
        let guest_ppc = room_peer_pair_code(State(state.clone()), guest_headers, None).await;
        assert_eq!(guest_ppc.status(), StatusCode::FORBIDDEN);

        // Revoking peer disconnects and invalidates token.
        let del = delete_peer(
            State(state.clone()),
            bob_headers,
            AxumPath(peer_id),
        )
        .await;
        assert_eq!(del.status(), StatusCode::OK);
        assert!(state.credentials.verify_peer(&peer_token).is_none());
    }
}
