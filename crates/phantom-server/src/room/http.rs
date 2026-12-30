//! Room HTTP endpoints: `POST /room/post` shim, authenticated handoff fetch
//! `GET /api/room/ref`, and admin-only `POST /api/room/history/clear`.

use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::json;

use super::agent_api::extract_bearer;
#[allow(unused_imports)]
pub use super::agent_api::post_room as post;
use super::credentials::UserRole;
use super::{is_plain_name, peer, PruneSpec, Ref};
use crate::http::auth::{authenticated_session, is_same_origin};
use crate::AppState;

const MAX_REF_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Deserialize)]
pub struct RefQuery {
    pub peer: String,
    pub file: String,
}

fn authenticate_ref_reader(state: &AppState, headers: &HeaderMap) -> bool {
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
    if !state.peer_link.is_configured() {
        if let Some(proof) = headers.get("x-room-peer-proof").and_then(|v| v.to_str().ok()) {
            if state.credentials.verify_peer(proof).is_some() {
                return true;
            }
        }
    }
    false
}

/// `GET /api/room/ref?peer=<peer>&file=<file>`
/// Fetches a validated handoff file on demand from this server or any paired
/// peer via the Room peer link. Never reads outside `.phantom/handoff/`.
pub async fn get_ref(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<RefQuery>,
) -> Response {
    if !authenticate_ref_reader(&state, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let owner = query.peer.trim();
    let file = query.file.trim();
    if !is_plain_name(owner)
        || !is_plain_name(file)
        || file.starts_with('.')
        || phantom_protocol::path::is_secret_path(file)
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid peer or handoff file name" })),
        )
            .into_response();
    }
    match peer::resolve_ref(
        &state,
        Ref::Handoff {
            peer: owner.to_string(),
            file: file.to_string(),
        },
    )
    .await
    {
        Ok(content) if content.len() > MAX_REF_BYTES => (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({ "error": "handoff file exceeds size limit" })),
        )
            .into_response(),
        Ok(content) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            ],
            content,
        )
            .into_response(),
        Err(err) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": err })),
        )
            .into_response(),
    }
}

/// `POST /api/room/history/clear`
/// Strictly requires a same-origin Hub admin browser session. Never clears Room v2 tasks.
pub async fn clear_history(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(spec): Json<PruneSpec>,
) -> Response {
    if !is_same_origin(&headers, state.config.tls.is_some()) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(session) = authenticated_session(&state, &headers) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    if session.role != UserRole::Admin {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "admin role required to clear room history" })),
        )
            .into_response();
    }
    match state.rooms.prune_history(spec) {
        Ok(result) => (StatusCode::OK, Json(result)).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::header;

    use crate::http::auth::bearer_token;

    fn headers(value: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(header::AUTHORIZATION, value.parse().unwrap());
        h
    }

    #[test]
    fn reads_a_bearer_token() {
        assert_eq!(bearer_token(&headers("Bearer tok-a")), Some("tok-a"));
    }

    #[test]
    fn rejects_other_schemes_and_empty_tokens() {
        assert_eq!(bearer_token(&headers("Basic tok-a")), None);
        assert_eq!(bearer_token(&headers("Bearer ")), None);
        assert_eq!(bearer_token(&HeaderMap::new()), None);
    }

    #[tokio::test]
    async fn clear_history_enforces_same_origin_admin_and_prunes_selectively() {
        let (state, _dir) = super::super::agent_api::tests::test_app_state(None);
        let guest = state
            .credentials
            .create_user("guest", None, "guestpass123", UserRole::RoomOnly)
            .unwrap();
        let admin = state
            .credentials
            .create_user("admin", None, "adminpass123", UserRole::Admin)
            .unwrap();
        let _ = state.rooms.post(super::super::Participant::human("admin"), "m1".into(), vec![]);
        let _ = state.rooms.post(super::super::Participant::human("admin"), "m2".into(), vec![]);
        state.rooms.notice("system notice".into());
        assert_eq!(state.rooms.history(None).len(), 3);

        // Missing Origin -> 403
        let resp = clear_history(State(state.clone()), HeaderMap::new(), Json(PruneSpec::NoticesOnly)).await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        // Same-origin unauthenticated -> 401
        let mut same_origin = HeaderMap::new();
        same_origin.insert(header::HOST, "127.0.0.1:8099".parse().unwrap());
        same_origin.insert(header::ORIGIN, "http://127.0.0.1:8099".parse().unwrap());
        let resp = clear_history(State(state.clone()), same_origin.clone(), Json(PruneSpec::NoticesOnly)).await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

        // Non-admin member -> 403
        let member_tok = state.sessions.issue(&guest);
        let mut member_hdrs = same_origin.clone();
        member_hdrs.insert(header::COOKIE, format!("phantom-session={member_tok}").parse().unwrap());
        let resp = clear_history(State(state.clone()), member_hdrs, Json(PruneSpec::NoticesOnly)).await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        // Admin -> 200 and removes only notice
        let admin_tok = state.sessions.issue(&admin);
        let mut admin_hdrs = same_origin;
        admin_hdrs.insert(header::COOKIE, format!("phantom-session={admin_tok}").parse().unwrap());
        let resp = clear_history(State(state.clone()), admin_hdrs, Json(PruneSpec::NoticesOnly)).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(state.rooms.history(None).len(), 2);
    }

    #[tokio::test]
    async fn get_ref_enforces_auth_validation_and_returns_handoff_file() {
        let (mut state, _dir) = super::super::agent_api::tests::test_app_state(None);
        let ws = tempfile::tempdir().unwrap();
        let handoff = ws.path().join(".phantom/handoff");
        std::fs::create_dir_all(&handoff).unwrap();
        std::fs::write(handoff.join("patch.diff"), "diff --git a/x b/x\n").unwrap();
        Arc::get_mut(&mut state).unwrap().config.room.workspace = Some(ws.path().to_path_buf());

        let (_, token) = state.credentials.mint_ephemeral_agent(
            "hub",
            "agy",
            "phantom-agent-agy",
            super::super::credentials::AgentVisibility::Team,
        );

        // Unauthenticated -> 401
        let resp = get_ref(
            State(state.clone()),
            HeaderMap::new(),
            Query(RefQuery {
                peer: "hub".into(),
                file: "patch.diff".into(),
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

        // Traversal or dotfile / secret file -> 400
        let auth_hdrs = headers(&format!("Bearer {token}"));
        for (peer, file) in [
            ("../etc", "passwd"),
            ("hub", "../secret.txt"),
            ("hub", ".env"),
            ("hub", "id_rsa"),
        ] {
            let resp = get_ref(
                State(state.clone()),
                auth_hdrs.clone(),
                Query(RefQuery {
                    peer: peer.into(),
                    file: file.into(),
                }),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{peer}:{file}");
        }

        // Valid authenticated fetch -> 200 with exact content
        let resp = get_ref(
            State(state.clone()),
            auth_hdrs,
            Query(RefQuery {
                peer: "hub".into(),
                file: "patch.diff".into(),
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        assert_eq!(bytes.as_ref(), b"diff --git a/x b/x\n");
    }
}
