//! `GET /room/client` - a device or agent that wants the room and nothing else.
//!
//! Supports Room v2 (`Sec-WebSocket-Protocol: room.v2`) with same-origin
//! session Cookie preauth (CSWSH-protected) or explicit Device/Agent/static
//! tokens, and Room v1 with first-frame auth (`__session__` for same-origin
//! Cookie, Device Token, Agent Token, or legacy static `client-tokens`).
//!
//! Active Room v1 connections are tracked by auth token hash and principal so
//! revoking a device or agent immediately terminates its open WebSocket.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::Value;
use subtle::ConstantTimeEq;
use tokio::sync::watch;

use super::peer_link::{build_peer_tls_connector, hub_v2_client_ws_url, PeerLinkConfig};
use super::{peer, Participant, Ref};
use crate::http::auth::{authenticated_session, is_same_origin, SessionInfo};
use crate::AppState;

const AUTH_TIMEOUT: Duration = Duration::from_secs(5);
const POST_BUDGET: u32 = 60;
const KEEPALIVE_EVERY: Duration = Duration::from_secs(20);
const CLIENT_IDLE: Duration = Duration::from_secs(60);
const ROOM_V2_MAX_FRAME: usize = 256 * 1024;
const V2_PROXY_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

struct ActiveV1Client {
    auth_id: Option<String>,
    principal_id: String,
    shutdown: watch::Sender<bool>,
}

/// Tracks active Room v1 client WebSockets so credential revocation kicks them
/// immediately.
#[derive(Default)]
pub struct ActiveRoomClients {
    next_id: AtomicU64,
    active: Mutex<HashMap<u64, ActiveV1Client>>,
}

impl ActiveRoomClients {
    #[cfg(test)]
    pub(crate) fn register_for_test(
        &self,
        auth_id: Option<String>,
        principal_id: String,
    ) -> (u64, watch::Receiver<bool>) {
        self.register(auth_id, principal_id)
    }

    fn register(&self, auth_id: Option<String>, principal_id: String) -> (u64, watch::Receiver<bool>) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = watch::channel(false);
        self.active.lock().expect("room clients poisoned").insert(
            id,
            ActiveV1Client {
                auth_id,
                principal_id,
                shutdown: tx,
            },
        );
        (id, rx)
    }

    fn unregister(&self, id: u64) {
        self.active.lock().expect("room clients poisoned").remove(&id);
    }

    pub fn disconnect_by_auth_id(&self, auth_id: &str) -> usize {
        let mut senders = Vec::new();
        {
            let mut active = self.active.lock().expect("room clients poisoned");
            let ids: Vec<u64> = active
                .iter()
                .filter_map(|(&id, c)| {
                    c.auth_id
                        .as_deref()
                        .is_some_and(|h| bool::from(h.as_bytes().ct_eq(auth_id.as_bytes())))
                        .then_some(id)
                })
                .collect();
            for id in ids {
                if let Some(c) = active.remove(&id) {
                    senders.push(c.shutdown);
                }
            }
        }
        let count = senders.len();
        for tx in senders {
            let _ = tx.send(true);
        }
        count
    }

    pub fn disconnect_principal(&self, principal_id: &str) -> usize {
        let mut senders = Vec::new();
        {
            let mut active = self.active.lock().expect("room clients poisoned");
            let ids: Vec<u64> = active
                .iter()
                .filter_map(|(&id, c)| (c.principal_id == principal_id).then_some(id))
                .collect();
            for id in ids {
                if let Some(c) = active.remove(&id) {
                    senders.push(c.shutdown);
                }
            }
        }
        let count = senders.len();
        for tx in senders {
            let _ = tx.send(true);
        }
        count
    }
}

struct V1ClientGuard<'a> {
    registry: &'a ActiveRoomClients,
    id: u64,
}

impl Drop for V1ClientGuard<'_> {
    fn drop(&mut self) {
        self.registry.unregister(self.id);
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ClientFrame {
    Auth { token: String },
    Invoke {
        req: u64,
        cmd: String,
        #[serde(default)]
        args: Value,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PostArgs {
    text: String,
    #[serde(default)]
    refs: Vec<Ref>,
    #[serde(default)]
    attach: Vec<super::attach::Attachment>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PeekArgs {
    target: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HistoryArgs {
    #[serde(default)]
    since: Option<u64>,
    #[serde(default)]
    before: Option<u64>,
    #[serde(default)]
    limit: Option<usize>,
}

struct ClientIdentity {
    label: String,
    participant: Participant,
    auth_id: Option<String>,
    principal_id: String,
}

fn fallback_page() -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; \
                 connect-src 'self'; img-src 'self' data:; base-uri 'none'; \
                 form-action 'none'; frame-ancestors 'none'",
            ),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        include_str!("page.html"),
    )
        .into_response()
}

/// `GET /room` - serves the React Room UI (`room.html`) for authenticated
/// browser sessions when available, and falls back to the self-contained
/// `page.html` for unauthenticated Device Token access or headless tests.
pub async fn page(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if authenticated_session(&state, &headers).is_some() {
        let room_html = state.config.web_root.join("room.html");
        if let Ok(html) = tokio::fs::read_to_string(&room_html).await {
            return (
                [
                    (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                    (header::REFERRER_POLICY, "no-referrer"),
                ],
                html,
            )
                .into_response();
        }
    }
    fallback_page()
}

/// Builds a Room v2 human `Principal` from a browser session cookie only when
/// `Origin` matches `Host` (CSWSH protection).
fn cookie_preauth_principal(
    state: &AppState,
    headers: &HeaderMap,
) -> Option<phantom_room::Principal> {
    if !is_same_origin(headers, state.config.tls.is_some()) {
        return None;
    }
    let session = authenticated_session(state, headers)?;
    Some(phantom_room::Principal {
        principal_id: session.username,
        kind: phantom_room::Kind::Human,
        scopes: vec![
            phantom_room::Scope::Chat,
            phantom_room::Scope::Write,
            phantom_room::Scope::Verify,
            phantom_room::Scope::Approve,
        ],
    })
}

/// Builds a Room v2 human `AuthIdentity` from a Hub-verified Peer Bearer token
/// so a Peer server can transparently proxy its authenticated browser users to
/// the Hub without letting a Peer spoof another Hub user.
fn peer_preauth_identity(
    state: &AppState,
    headers: &HeaderMap,
) -> Option<phantom_room::AuthIdentity> {
    let token = headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")?
        .trim();
    let verified = state.credentials.verify_peer(token)?;
    Some(phantom_room::AuthIdentity {
        principal: phantom_room::Principal {
            principal_id: verified.owner,
            kind: phantom_room::Kind::Human,
            scopes: vec![
                phantom_room::Scope::Chat,
                phantom_room::Scope::Write,
            ],
        },
        auth_id: Some(verified.token_hash),
        features: Vec::new(),
    })
}

/// Only same-origin browser sessions with workspace access on the Peer may
/// authenticate upstream with the Peer's own `peer_token`.
fn peer_proxy_human_session(state: &AppState, headers: &HeaderMap) -> Option<SessionInfo> {
    if !is_same_origin(headers, state.config.tls.is_some()) {
        return None;
    }
    let session = authenticated_session(state, headers)?;
    session.role.can_access_workspace().then_some(session)
}

fn is_sendable_close_code(code: u16) -> bool {
    code == 1000
        || (1001..=1003).contains(&code)
        || (1007..=1014).contains(&code)
        || (3000..=4999).contains(&code)
}

fn axum_to_tungstenite_msg(
    msg: Message,
) -> Option<tokio_tungstenite::tungstenite::Message> {
    use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
    use tokio_tungstenite::tungstenite::protocol::CloseFrame as TCloseFrame;
    use tokio_tungstenite::tungstenite::Message as TMessage;

    match msg {
        Message::Text(text) => Some(TMessage::Text(text.as_str().into())),
        Message::Binary(bytes) => Some(TMessage::Binary(bytes)),
        Message::Ping(bytes) => Some(TMessage::Ping(bytes)),
        Message::Pong(bytes) => Some(TMessage::Pong(bytes)),
        Message::Close(Some(frame)) if is_sendable_close_code(frame.code) => {
            Some(TMessage::Close(Some(TCloseFrame {
                code: CloseCode::from(frame.code),
                reason: frame.reason.as_str().into(),
            })))
        }
        Message::Close(_) => Some(TMessage::Close(None)),
    }
}

fn tungstenite_to_axum_msg(
    msg: tokio_tungstenite::tungstenite::Message,
) -> Option<Message> {
    use tokio_tungstenite::tungstenite::Message as TMessage;

    match msg {
        TMessage::Text(text) => Some(Message::Text(text.as_str().into())),
        TMessage::Binary(bytes) => Some(Message::Binary(bytes)),
        TMessage::Ping(bytes) => Some(Message::Ping(bytes)),
        TMessage::Pong(bytes) => Some(Message::Pong(bytes)),
        TMessage::Close(Some(frame)) => {
            let code = u16::from(frame.code);
            if is_sendable_close_code(code) {
                Some(Message::Close(Some(CloseFrame {
                    code,
                    reason: frame.reason.as_str().into(),
                })))
            } else {
                Some(Message::Close(None))
            }
        }
        TMessage::Close(None) => Some(Message::Close(None)),
        TMessage::Frame(_) => None,
    }
}

fn map_upstream_ws_error(err: &tokio_tungstenite::tungstenite::Error) -> StatusCode {
    match err {
        tokio_tungstenite::tungstenite::Error::Http(resp) => match resp.status().as_u16() {
            404 => StatusCode::NOT_FOUND,
            401 | 403 => StatusCode::UNAUTHORIZED,
            _ => StatusCode::BAD_GATEWAY,
        },
        _ => StatusCode::BAD_GATEWAY,
    }
}

async fn proxy_room_v2_to_hub(
    ws: WebSocketUpgrade,
    state: Arc<AppState>,
    headers: HeaderMap,
    peer_cfg: PeerLinkConfig,
    mut cancel_rx: watch::Receiver<bool>,
) -> Response {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

    let Some(permit) = state.peer_link.try_acquire_v2_proxy() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let upstream_url = match hub_v2_client_ws_url(&peer_cfg) {
        Ok(url) => url,
        Err(err) => {
            log::warn!("room.v2 proxy bad hub URL: {err}");
            return StatusCode::BAD_GATEWAY.into_response();
        }
    };
    let mut request = match upstream_url.as_str().into_client_request() {
        Ok(req) => req,
        Err(err) => {
            log::warn!("room.v2 proxy request build failed: {err}");
            return StatusCode::BAD_GATEWAY.into_response();
        }
    };
    request.headers_mut().insert(
        header::SEC_WEBSOCKET_PROTOCOL,
        header::HeaderValue::from_static("room.v2"),
    );

    let local_session = peer_proxy_human_session(&state, &headers);
    if local_session.is_some() {
        let Ok(auth_value) = format!("Bearer {}", peer_cfg.peer_token).parse() else {
            return StatusCode::BAD_GATEWAY.into_response();
        };
        request
            .headers_mut()
            .insert(header::AUTHORIZATION, auth_value);
    }

    let ca_path = peer_cfg
        .ca_path
        .as_deref()
        .or(state.config.room.ca.as_deref());
    let connector = match build_peer_tls_connector(ca_path) {
        Ok(c) => c,
        Err(err) => {
            log::warn!("room.v2 proxy TLS init failed: {err}");
            return StatusCode::BAD_GATEWAY.into_response();
        }
    };
    let ws_config = WebSocketConfig::default()
        .max_message_size(Some(ROOM_V2_MAX_FRAME))
        .max_frame_size(Some(ROOM_V2_MAX_FRAME));

    let dial = tokio_tungstenite::connect_async_tls_with_config(
        request,
        Some(ws_config),
        false,
        connector,
    );
    let connect_res = tokio::select! {
        changed = cancel_rx.changed() => {
            if changed.is_ok() && *cancel_rx.borrow() {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            return StatusCode::BAD_GATEWAY.into_response();
        }
        res = tokio::time::timeout(V2_PROXY_CONNECT_TIMEOUT, dial) => res,
    };
    let (upstream_ws, upstream_resp) = match connect_res {
        Ok(Ok(pair)) => pair,
        Ok(Err(err)) => {
            log::warn!("room.v2 proxy upstream connect failed ({upstream_url}): {err}");
            return map_upstream_ws_error(&err).into_response();
        }
        Err(_) => {
            log::warn!("room.v2 proxy upstream connect timed out ({upstream_url})");
            return StatusCode::GATEWAY_TIMEOUT.into_response();
        }
    };
    let negotiated_v2 = upstream_resp
        .headers()
        .get(header::SEC_WEBSOCKET_PROTOCOL)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|p| p.eq_ignore_ascii_case("room.v2"));
    if !negotiated_v2 {
        log::warn!("room.v2 proxy upstream did not negotiate room.v2 ({upstream_url})");
        return StatusCode::NOT_FOUND.into_response();
    }

    let local_principal_id = local_session.map(|s| s.username);
    ws.protocols(["room.v2"])
        .max_message_size(ROOM_V2_MAX_FRAME)
        .max_frame_size(ROOM_V2_MAX_FRAME)
        .on_upgrade(move |client_ws| async move {
            let _permit = permit;
            relay_room_v2_ws(
                client_ws,
                upstream_ws,
                state,
                local_principal_id,
                cancel_rx,
            )
            .await;
        })
}

async fn wait_optional_shutdown(rx: &mut Option<watch::Receiver<bool>>) {
    match rx {
        Some(shutdown) => {
            let _ = shutdown.wait_for(|&revoked| revoked).await;
        }
        None => std::future::pending::<()>().await,
    }
}

async fn relay_room_v2_ws(
    client_ws: WebSocket,
    upstream_ws: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    state: Arc<AppState>,
    local_principal_id: Option<String>,
    mut cancel_rx: watch::Receiver<bool>,
) {
    use tokio_tungstenite::tungstenite::Message as TMessage;

    let (mut client_tx, mut client_rx) = client_ws.split();
    let (mut upstream_tx, mut upstream_rx) = upstream_ws.split();

    let local_reg = local_principal_id
        .map(|principal| state.room_clients.register(None, principal));
    let _local_guard = local_reg.as_ref().map(|(id, _)| V1ClientGuard {
        registry: &state.room_clients,
        id: *id,
    });
    let mut local_shutdown = local_reg.map(|(_, rx)| rx);

    loop {
        if *cancel_rx.borrow() {
            break;
        }
        tokio::select! {
            biased;
            changed = cancel_rx.changed() => {
                if changed.is_err() || *cancel_rx.borrow() {
                    break;
                }
            }
            () = wait_optional_shutdown(&mut local_shutdown) => {
                break;
            }
            from_client = client_rx.next() => {
                let Some(Ok(msg)) = from_client else { break };
                let is_close = matches!(msg, Message::Close(_));
                if let Some(tmsg) = axum_to_tungstenite_msg(msg) {
                    if upstream_tx.send(tmsg).await.is_err() {
                        break;
                    }
                }
                if is_close {
                    break;
                }
            }
            from_upstream = upstream_rx.next() => {
                let Some(Ok(msg)) = from_upstream else { break };
                let is_close = matches!(msg, TMessage::Close(_));
                if let Some(amsg) = tungstenite_to_axum_msg(msg) {
                    if client_tx.send(amsg).await.is_err() {
                        break;
                    }
                }
                if is_close {
                    break;
                }
            }
        }
    }

    let _ = client_tx.send(Message::Close(None)).await;
    let _ = upstream_tx.send(TMessage::Close(None)).await;
}

pub async fn handler(
    ws: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if phantom_room::requested(&ws) {
        if let Some((peer_cfg, cancel_rx)) = state.peer_link.current_link() {
            return proxy_room_v2_to_hub(ws, state, headers, peer_cfg, cancel_rx).await;
        }
        return match &state.room_v2 {
            Some(service) => {
                let preauth = cookie_preauth_principal(&state, &headers)
                    .map(phantom_room::AuthIdentity::from)
                    .or_else(|| peer_preauth_identity(&state, &headers));
                service.upgrade_authenticated_identity(ws, preauth)
            }
            None => StatusCode::NOT_FOUND.into_response(),
        };
    }
    let session_preauth = if is_same_origin(&headers, state.config.tls.is_some()) {
        authenticated_session(&state, &headers)
    } else {
        None
    };
    ws.on_upgrade(move |socket| serve(socket, state, session_preauth))
}

async fn serve(socket: WebSocket, state: Arc<AppState>, session_preauth: Option<SessionInfo>) {
    let (mut sink, mut stream) = socket.split();

    let Some(identity) = authenticate(&mut stream, &state, session_preauth).await else {
        let _ = sink.send(Message::Close(None)).await;
        return;
    };
    log::info!("room client {:?} connected", identity.label);

    let (conn_id, mut shutdown_rx) = state
        .room_clients
        .register(identity.auth_id.clone(), identity.principal_id.clone());
    let _guard = V1ClientGuard {
        registry: &state.room_clients,
        id: conn_id,
    };

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Option<String>>();
    let writer = tokio::spawn(async move {
        let mut beat = tokio::time::interval(KEEPALIVE_EVERY);
        beat.tick().await;
        loop {
            let frames = tokio::select! {
                item = rx.recv() => match item {
                    Some(Some(text)) => vec![Message::Text(text.into())],
                    Some(None) => {
                        let _ = sink.send(Message::Close(None)).await;
                        return;
                    }
                    None => break,
                },
                _ = beat.tick() => vec![
                    Message::Ping(Default::default()),
                    Message::Text(r#"{"type":"keepalive"}"#.into()),
                ],
            };
            for frame in frames {
                if sink.send(frame).await.is_err() {
                    return;
                }
            }
        }
    });
    let _ = tx.send(Some(json_line(&serde_json::json!({ "type": "ready" }))));

    let feed = tokio::spawn(room_feed(state.rooms.clone(), tx.clone()));
    let mut budget = peer::Budget::new(POST_BUDGET);

    loop {
        let next = tokio::select! {
            changed = shutdown_rx.changed() => {
                if changed.is_ok() && *shutdown_rx.borrow() {
                    log::info!("room client {:?} revoked; closing socket", identity.label);
                    let _ = tx.send(None);
                    break;
                }
                continue;
            }
            frame = tokio::time::timeout(CLIENT_IDLE, stream.next()) => frame,
        };

        let text = match next {
            Ok(Some(Ok(Message::Text(text)))) => text,
            Ok(Some(Ok(Message::Close(_)) | Err(_)) | None) => break,
            Ok(Some(Ok(_))) => continue,
            Err(_) => {
                log::info!("room client {:?} went silent; dropping it", identity.label);
                break;
            }
        };
        let Ok(ClientFrame::Invoke { req, cmd, args }) = serde_json::from_str(&text) else {
            log::debug!("room client {:?} sent a frame that is not an invoke", identity.label);
            continue;
        };
        let result = dispatch(&state, &identity, &cmd, args, &mut budget).await;
        let reply = match result {
            Ok(value) => serde_json::json!({ "type": "result", "req": req, "ok": value }),
            Err(e) => {
                log::debug!("room client {:?}: {cmd} failed: {e}", identity.label);
                serde_json::json!({ "type": "result", "req": req, "err": e })
            }
        };
        if tx.send(Some(json_line(&reply))).is_err() {
            break;
        }
    }

    feed.abort();
    tokio::time::sleep(Duration::from_millis(20)).await;
    writer.abort();
    log::info!("room client {:?} disconnected", identity.label);
}

async fn authenticate(
    stream: &mut futures_util::stream::SplitStream<WebSocket>,
    state: &Arc<AppState>,
    session_preauth: Option<SessionInfo>,
) -> Option<ClientIdentity> {
    let first = tokio::time::timeout(AUTH_TIMEOUT, stream.next())
        .await
        .ok()??;
    let Ok(Message::Text(text)) = first else {
        return None;
    };
    let Ok(ClientFrame::Auth { token }) = serde_json::from_str::<ClientFrame>(&text) else {
        return None;
    };
    let trimmed = token.trim();
    if trimmed.is_empty() || trimmed == "__session__" {
        let sess = session_preauth?;
        return Some(ClientIdentity {
            label: format!("session:{}", sess.username),
            participant: Participant::human(&sess.username),
            auth_id: None,
            principal_id: sess.username,
        });
    }
    if let Some(dev) = state.credentials.verify_device(trimmed) {
        return Some(ClientIdentity {
            label: format!("device:{}:{}", dev.username, dev.device_name),
            participant: Participant::human(&dev.username),
            auth_id: Some(dev.token_hash),
            principal_id: dev.username,
        });
    }
    if let Some(agent) = state.credentials.verify_agent_token(trimmed) {
        return Some(ClientIdentity {
            label: format!("agent:{}", agent.agent_id),
            participant: Participant::agent(&agent.owner, &agent.name),
            auth_id: Some(agent.token_hash),
            principal_id: agent.agent_id,
        });
    }
    None
}

async fn dispatch(
    state: &Arc<AppState>,
    identity: &ClientIdentity,
    cmd: &str,
    args: Value,
    budget: &mut peer::Budget,
) -> Result<Value, String> {
    match cmd {
        "room_post" => {
            if !budget.allow() {
                return Err("too many messages; slow down".into());
            }
            let a: PostArgs =
                serde_json::from_value(args).map_err(|e| format!("bad arguments: {e}"))?;
            let local_peer = state.rooms.local_peer();
            let mut refs = a.refs;
            refs.extend(super::attach::store(
                state.config.room.workspace.as_deref(),
                &local_peer,
                a.attach,
            )?);
            let from = identity.participant.clone();
            let online = state.online_room_agents();
            match state.rooms.post_with_online(from, a.text, refs, &online) {
                Ok(Some(msg)) => {
                    peer::fanout(state, &msg);
                    Ok(serde_json::json!(msg))
                }
                Ok(None) => Ok(Value::Null),
                Err(e) => Err(e.to_string()),
            }
        }
        "room_history" => {
            let a: HistoryArgs =
                serde_json::from_value(args).map_err(|e| format!("bad arguments: {e}"))?;
            let (messages, has_more) = state.rooms.history_page(a.since, a.before, a.limit);
            Ok(serde_json::json!({
                "room": state.rooms.title(),
                "localPeer": state.rooms.local_peer(),
                "epoch": state.rooms.epoch(),
                "messages": messages,
                "hasMore": has_more,
            }))
        }
        "room_roster" => {
            let agents: Vec<Value> = peer::local_roster(state)
                .await
                .into_iter()
                .map(|a| serde_json::json!(a))
                .collect();
            Ok(super::commands::roster_entries_with_credentials(
                &state.rooms,
                &state.agents,
                &agents,
                Some(&state.credentials),
            ))
        }
        "room_peek" => {
            let a: PeekArgs =
                serde_json::from_value(args).map_err(|e| format!("bad arguments: {e}"))?;
            let (peer, agent) = super::parse_target(&a.target, &state.rooms.local_peer())
                .ok_or_else(|| format!("{:?} is not an agent", a.target))?;
            peer::peek(state, &peer, &agent, false)
                .await
                .map(Value::String)
        }
        other => Err(format!("unknown command: {other}")),
    }
}

async fn room_feed(
    rooms: Arc<super::Rooms>,
    tx: tokio::sync::mpsc::UnboundedSender<Option<String>>,
) {
    use tokio::sync::broadcast::error::RecvError;

    let mut rx = rooms.subscribe();
    loop {
        let payload = match rx.recv().await {
            Ok(msg) => {
                serde_json::json!({ "kind": "message", "message": msg, "epoch": rooms.epoch() })
            }
            Err(RecvError::Lagged(n)) => serde_json::json!({ "kind": "lagged", "missed": n }),
            Err(RecvError::Closed) => break,
        };
        let frame = serde_json::json!({
            "type": "event",
            "event": "room:event",
            "payload": payload,
        });
        if tx.send(Some(json_line(&frame))).is_err() {
            break;
        }
    }
}

fn json_line(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "{}".into())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_room_page_talks_to_the_client_endpoint_and_locks_itself_down() {
        let resp = super::fallback_page();
        let csp = resp.headers()[axum::http::header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap();
        assert!(csp.contains("connect-src 'self'") && csp.contains("frame-ancestors 'none'"));
        let page = include_str!("page.html");
        assert!(page.contains("/room/client"));
        assert!(!page.contains("innerHTML") && !page.contains("insertAdjacentHTML"));
    }

    #[test]
    fn active_room_clients_disconnects_by_auth_id() {
        let clients = super::ActiveRoomClients::default();
        let (_id1, rx1) = clients.register(Some("hash-a".into()), "sam".into());
        let (_id2, rx2) = clients.register(Some("hash-b".into()), "alice".into());
        assert_eq!(clients.disconnect_by_auth_id("hash-a"), 1);
        assert!(*rx1.borrow());
        assert!(!*rx2.borrow());
    }

    #[test]
    fn cookie_preauth_enforces_same_origin_cswsh_check() {
        let tmp = tempfile::tempdir().unwrap();
        let config = crate::config::Config {
            addr: "127.0.0.1:8099".parse().unwrap(),
            auth: crate::config::Auth::Password {
                username: Some("sam".into()),
                password: "secret".into(),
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
                    data_dir: tmp.path().join("v2"),
                    credentials: Vec::new(),
                },
                ..Default::default()
            },
        };
        let credentials = std::sync::Arc::new(
            crate::room::credentials::CredentialsStore::open_in_memory().unwrap(),
        );
        let sam = credentials
            .seed_initial_admin("sam", "secret")
            .unwrap()
            .unwrap();
        let sessions = crate::http::auth::Sessions::default();
        let cookie_tok = sessions.issue(&sam);
        let agents =
            crate::runtime::rmux_pty::AgentTracker::with_credentials(credentials.clone());
        let rooms = std::sync::Arc::new(crate::room::Rooms::new(&config.room));
        let room_rmux = std::sync::Arc::new(crate::runtime::rmux_pty::RmuxState::with_auth(
            agents.clone(),
            rooms.clone(),
            credentials.clone(),
            config.room.post_url.clone(),
            None,
            None,
        ));
        let state = crate::AppState {
            file_index: Default::default(),
            pty_stream: phantom_core::pty::stream::Hub::new(),
            registry: std::sync::Arc::new(phantom_core::workspace::WorkspaceRegistry::default()),
            secrets: std::sync::Arc::new(phantom_core::secrets::SecretsStore::new(
                tmp.path().join("secrets.json"),
            )),
            history: std::sync::Arc::new(phantom_core::history::HistoryState::default()),
            lsp: std::sync::Arc::new(phantom_core::lsp::LspState::default()),
            config,
            sessions,
            credentials,
            room_clients: std::sync::Arc::new(super::ActiveRoomClients::default()),
            agents,
            rooms,
            peer_link: std::sync::Arc::new(crate::room::peer_link::PeerLinkManager::default()),
            room_v2: None,
            room_rmux,
        };

        // Same-origin Cookie succeeds.
        let mut ok_headers = axum::http::HeaderMap::new();
        ok_headers.insert(
            axum::http::header::COOKIE,
            format!("phantom-session={cookie_tok}").parse().unwrap(),
        );
        ok_headers.insert(axum::http::header::HOST, "127.0.0.1:8099".parse().unwrap());
        ok_headers.insert(
            axum::http::header::ORIGIN,
            "http://127.0.0.1:8099".parse().unwrap(),
        );
        let principal = super::cookie_preauth_principal(&state, &ok_headers).expect("same origin");
        assert_eq!(principal.principal_id, "sam");
        assert_eq!(principal.kind, phantom_room::Kind::Human);
        assert!(principal.scopes.contains(&phantom_room::Scope::Approve));

        // Cross-origin CSWSH attempt is rejected.
        let mut evil_headers = ok_headers.clone();
        evil_headers.insert(
            axum::http::header::ORIGIN,
            "http://evil.example".parse().unwrap(),
        );
        assert!(super::cookie_preauth_principal(&state, &evil_headers).is_none());

        // Missing Origin is rejected.
        let mut no_origin = ok_headers;
        no_origin.remove(axum::http::header::ORIGIN);
        assert!(super::cookie_preauth_principal(&state, &no_origin).is_none());
    }
}
