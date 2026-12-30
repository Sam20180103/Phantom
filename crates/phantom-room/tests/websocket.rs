use axum::{
    extract::ws::WebSocketUpgrade,
    routing::get,
    Router,
};
use futures_util::{SinkExt, StreamExt};
use phantom_room::{AuthIdentity, Credential, DynamicAuth, Kind, Principal, Scope, Service};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader},
    net::Ipv4Addr,
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, Message},
    MaybeTlsStream, WebSocketStream,
};

type Ws = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct TestDynamicAuth {
    tokens: Mutex<HashMap<String, AuthIdentity>>,
    principals: Mutex<HashMap<String, AuthIdentity>>,
}

impl TestDynamicAuth {
    fn new() -> Self {
        Self {
            tokens: Mutex::new(HashMap::new()),
            principals: Mutex::new(HashMap::new()),
        }
    }

    fn insert(&self, token: &str, identity: AuthIdentity) {
        self.principals
            .lock()
            .unwrap()
            .insert(identity.principal.principal_id.clone(), identity.clone());
        self.tokens
            .lock()
            .unwrap()
            .insert(token.to_owned(), identity);
    }

    fn revoke_token(&self, token: &str) {
        self.tokens.lock().unwrap().remove(token);
    }
}

impl DynamicAuth for TestDynamicAuth {
    fn resolve_token(&self, token: &str) -> Option<Principal> {
        self.tokens
            .lock()
            .unwrap()
            .get(token)
            .map(|id| id.principal.clone())
    }

    fn resolve_identity(&self, token: &str) -> Option<AuthIdentity> {
        self.tokens.lock().unwrap().get(token).cloned()
    }

    fn lookup_principal(&self, principal_id: &str) -> Option<AuthIdentity> {
        self.principals.lock().unwrap().get(principal_id).cloned()
    }
}

async fn send(ws: &mut Ws, v: Value) {
    ws.send(Message::Text(v.to_string().into())).await.unwrap()
}

async fn next(ws: &mut Ws, kind: &str) -> Value {
    let msg = tokio::time::timeout(Duration::from_secs(3), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let v: Value = serde_json::from_str(msg.to_text().unwrap()).unwrap();
    assert_eq!(v["kind"], kind, "{v}");
    v
}

async fn expect_closed(ws: &mut Ws) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(!remaining.is_zero(), "timed out waiting for socket close");
        match tokio::time::timeout(remaining, ws.next()).await {
            Ok(None) | Ok(Some(Ok(Message::Close(_)))) | Ok(Some(Err(_))) => return,
            Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => continue,
            Ok(Some(Ok(other))) => panic!("expected socket close, got {other:?}"),
            Err(_) => panic!("timed out waiting for socket close"),
        }
    }
}

async fn open_ws(addr: &str, path: &str) -> Ws {
    let mut req = format!("ws://{addr}{path}").into_client_request().unwrap();
    req.headers_mut()
        .insert("Sec-WebSocket-Protocol", "room.v2".parse().unwrap());
    let (ws, resp) = connect_async(req).await.unwrap();
    assert_eq!(resp.headers()["sec-websocket-protocol"], "room.v2");
    ws
}

async fn connect(addr: &str, path: &str, id: &str) -> Ws {
    let mut ws = open_ws(addr, &format!("/room/{path}")).await;
    send(
        &mut ws,
        json!({"v":2,"room_id":"main","kind":"hello","features":["task.v2","decision.v2"],"token":id.repeat(10)}),
    )
    .await;
    ws
}

async fn spawn_router(app: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (addr, handle)
}

fn human(id: &str) -> Principal {
    Principal {
        principal_id: id.into(),
        kind: Kind::Human,
        scopes: vec![Scope::Write, Scope::Approve],
    }
}

#[tokio::test]
async fn standalone_client_and_peer() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.json");
    let cred = |id: &str, kind: &str| json!({"token":id.repeat(10),"principal":{"principal_id":id,"kind":kind,"scopes":["task:write"]},"features":["task.v2"]});
    std::fs::write(&config,json!({"room_id":"main","data_dir":dir.path(),"credentials":[cred("alice","human"),cred("bot","external_bot")]}).to_string()).unwrap();
    let mut child = Server(
        Command::new(env!("CARGO_BIN_EXE_phantom-roomd"))
            .env("PHANTOM_ROOM_V2_CONFIG", config)
            .env("PHANTOM_ROOM_PORT", "0")
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut line = String::new();
    BufReader::new(child.0.stderr.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let addr = line
        .trim()
        .strip_prefix("phantom-roomd listening on ")
        .expect(&line);
    let mut bad = connect(addr, "client", "wrong").await;
    assert!(!matches!(bad.next().await, Some(Ok(Message::Text(_)))));
    let mut user = connect(addr, "client", "alice").await;
    let mut bot = connect(addr, "ws", "bot").await;
    for ws in [&mut user, &mut bot] {
        let h = next(ws, "hello").await;
        assert!(h.get("token").is_none());
        send(ws, json!({"v":2,"kind":"sync","room_id":"main","after":0})).await;
        assert_eq!(next(ws, "synced").await["after"], 0);
    }
    let cmd = json!({"kind":"command","command":{"v":2,"kind":"task.create","task_id":"T","request_id":"req","expected_version":0,"room_id":"main","data":{"workspace_id":"w","assignee":"bot","goal":"review","scope":["ui"],"acceptance":["test"]}}});
    send(&mut user, cmd.clone()).await;
    assert_eq!(next(&mut user, "write_response").await["result"], "ok");
    for ws in [&mut bot, &mut user] {
        for k in ["task.created", "registered"] {
            assert_eq!(next(ws, "event").await["event"]["kind"], k);
        }
        assert_eq!(next(ws, "synced").await["after"], 2);
    }
    let job = next(&mut bot, "dispatch").await;
    send(&mut user, cmd).await;
    assert_eq!(next(&mut user, "write_response").await["result"], "replay");
    send(&mut bot,json!({"kind":"receipt","receipt":{"v":2,"room_id":"main","task_id":"T","event_id":"e1","kind":"peer_stored","delivery_id":job["delivery_id"],"recipient":"bot","attempt":1,"data":{}}})).await;
    assert_eq!(next(&mut bot, "write_response").await["result"], "ok");
    assert_eq!(
        next(&mut user, "event").await["event"]["kind"],
        "peer_stored"
    );
}

#[tokio::test]
async fn preauth_cookie_explicit_override_and_dynamic_resolution() {
    let dir = tempfile::tempdir().unwrap();
    let dynamic = Arc::new(TestDynamicAuth::new());
    let device_token = "devtoken".repeat(4);
    let static_token = "statictk".repeat(4);
    let shared_token = "sharedtk".repeat(4);

    dynamic.insert(
        &device_token,
        AuthIdentity {
            principal: human("dyn-alice"),
            auth_id: Some("hash-device-alice".into()),
            features: vec!["task.v2".into(), "decision.v2".into()],
        },
    );
    dynamic.insert(
        &shared_token,
        AuthIdentity {
            principal: human("dyn-priority"),
            auth_id: Some("hash-shared".into()),
            features: vec!["task.v2".into()],
        },
    );

    let static_creds = vec![
        Credential {
            token: static_token.clone(),
            principal: human("static-bob"),
            features: vec!["task.v2".into()],
        },
        Credential {
            token: shared_token.clone(),
            principal: human("static-shadowed"),
            features: vec!["task.v2".into()],
        },
    ];

    let svc = Service::open(
        "main".into(),
        dir.path().to_path_buf(),
        static_creds,
        Some(dynamic.clone()),
    )
    .unwrap();

    let svc_preauth = svc.clone();
    let svc_unauth = svc.clone();
    let app = Router::new()
        .route(
            "/preauth",
            get(move |ws: WebSocketUpgrade| async move {
                svc_preauth.upgrade_authenticated(ws, Some(human("cookie-sam")))
            }),
        )
        .route(
            "/unauth",
            get(move |ws: WebSocketUpgrade| async move { svc_unauth.upgrade(ws, false) }),
        );
    let (addr, server_task) = spawn_router(app).await;

    // Preauth with empty token authenticates directly as cookie-sam.
    let mut ws_empty = open_ws(&addr, "/preauth").await;
    send(
        &mut ws_empty,
        json!({"v":2,"room_id":"main","kind":"hello","features":["task.v2","decision.v2"],"token":""}),
    )
    .await;
    let h = next(&mut ws_empty, "hello").await;
    assert_eq!(h["principal"]["principal_id"], "cookie-sam");

    // Preauth with "__session__" authenticates directly as cookie-sam.
    let mut ws_session = open_ws(&addr, "/preauth").await;
    send(
        &mut ws_session,
        json!({"v":2,"room_id":"main","kind":"hello","features":["task.v2"],"token":"__session__"}),
    )
    .await;
    let h = next(&mut ws_session, "hello").await;
    assert_eq!(h["principal"]["principal_id"], "cookie-sam");

    // Unauthenticated route rejects empty and "__session__" tokens.
    let mut ws_rejected_empty = open_ws(&addr, "/unauth").await;
    send(
        &mut ws_rejected_empty,
        json!({"v":2,"room_id":"main","kind":"hello","features":["task.v2"],"token":""}),
    )
    .await;
    expect_closed(&mut ws_rejected_empty).await;

    let mut ws_rejected_sentinel = open_ws(&addr, "/unauth").await;
    send(
        &mut ws_rejected_sentinel,
        json!({"v":2,"room_id":"main","kind":"hello","features":["task.v2"],"token":"__session__"}),
    )
    .await;
    expect_closed(&mut ws_rejected_sentinel).await;

    // Explicit dynamic token overrides preauth.
    let mut ws_override_dyn = open_ws(&addr, "/preauth").await;
    send(
        &mut ws_override_dyn,
        json!({"v":2,"room_id":"main","kind":"hello","features":["task.v2"],"token":device_token}),
    )
    .await;
    let h = next(&mut ws_override_dyn, "hello").await;
    assert_eq!(h["principal"]["principal_id"], "dyn-alice");

    // Explicit static token overrides preauth when dynamic resolver does not match.
    let mut ws_override_static = open_ws(&addr, "/preauth").await;
    send(
        &mut ws_override_static,
        json!({"v":2,"room_id":"main","kind":"hello","features":["task.v2"],"token":static_token}),
    )
    .await;
    let h = next(&mut ws_override_static, "hello").await;
    assert_eq!(h["principal"]["principal_id"], "static-bob");

    // Dynamic auth takes precedence over static credentials on collision.
    let mut ws_priority = open_ws(&addr, "/unauth").await;
    send(
        &mut ws_priority,
        json!({"v":2,"room_id":"main","kind":"hello","features":["task.v2"],"token":shared_token}),
    )
    .await;
    let h = next(&mut ws_priority, "hello").await;
    assert_eq!(h["principal"]["principal_id"], "dyn-priority");

    // Explicit invalid token on preauth route MUST NOT fall back to preauth.
    let mut ws_bad_override = open_ws(&addr, "/preauth").await;
    send(
        &mut ws_bad_override,
        json!({"v":2,"room_id":"main","kind":"hello","features":["task.v2"],"token":"not-a-valid-token"}),
    )
    .await;
    expect_closed(&mut ws_bad_override).await;

    server_task.abort();
}

#[tokio::test]
async fn immediate_disconnect_on_revoke_by_auth_id_and_principal() {
    let dir = tempfile::tempdir().unwrap();
    let dynamic = Arc::new(TestDynamicAuth::new());
    let dev1_token = "device1_".repeat(4);
    let dev2_token = "device2_".repeat(4);
    let agent_token = "agenttk_".repeat(4);

    dynamic.insert(
        &dev1_token,
        AuthIdentity {
            principal: human("sam"),
            auth_id: Some("hash-dev-1".into()),
            features: vec!["task.v2".into(), "decision.v2".into()],
        },
    );
    dynamic.insert(
        &dev2_token,
        AuthIdentity {
            principal: human("sam"),
            auth_id: Some("hash-dev-2".into()),
            features: vec!["task.v2".into(), "decision.v2".into()],
        },
    );
    dynamic.insert(
        &agent_token,
        AuthIdentity {
            principal: Principal {
                principal_id: "sam/claude".into(),
                kind: Kind::ExternalBot,
                scopes: vec![],
            },
            auth_id: Some("hash-agent-1".into()),
            features: vec!["task.v2".into()],
        },
    );

    let svc = Service::open(
        "main".into(),
        dir.path().to_path_buf(),
        vec![],
        Some(dynamic.clone()),
    )
    .unwrap();

    let svc_preauth = svc.clone();
    let svc_client = svc.clone();
    let app = Router::new()
        .route(
            "/cookie",
            get(move |ws: WebSocketUpgrade| async move {
                svc_preauth.upgrade_authenticated(ws, Some(human("sam")))
            }),
        )
        .route(
            "/client",
            get(move |ws: WebSocketUpgrade| async move { svc_client.upgrade(ws, false) }),
        );
    let (addr, server_task) = spawn_router(app).await;

    let mut ws_dev1 = open_ws(&addr, "/client").await;
    send(
        &mut ws_dev1,
        json!({"v":2,"room_id":"main","kind":"hello","features":["task.v2"],"token":dev1_token}),
    )
    .await;
    assert_eq!(next(&mut ws_dev1, "hello").await["principal"]["principal_id"], "sam");

    let mut ws_dev2 = open_ws(&addr, "/client").await;
    send(
        &mut ws_dev2,
        json!({"v":2,"room_id":"main","kind":"hello","features":["task.v2"],"token":dev2_token}),
    )
    .await;
    assert_eq!(next(&mut ws_dev2, "hello").await["principal"]["principal_id"], "sam");

    let mut ws_cookie = open_ws(&addr, "/cookie").await;
    send(
        &mut ws_cookie,
        json!({"v":2,"room_id":"main","kind":"hello","features":["task.v2"],"token":""}),
    )
    .await;
    assert_eq!(next(&mut ws_cookie, "hello").await["principal"]["principal_id"], "sam");

    let mut ws_agent = open_ws(&addr, "/client").await;
    send(
        &mut ws_agent,
        json!({"v":2,"room_id":"main","kind":"hello","features":["task.v2"],"token":agent_token}),
    )
    .await;
    assert_eq!(
        next(&mut ws_agent, "hello").await["principal"]["principal_id"],
        "sam/claude"
    );
    assert_eq!(svc.active_connections(), 4);

    // Revoking device 1 disconnects ONLY device 1; device 2 and cookie stay live.
    dynamic.revoke_token(&dev1_token);
    assert_eq!(svc.disconnect_by_auth_id("hash-dev-1").await, 1);
    expect_closed(&mut ws_dev1).await;

    send(
        &mut ws_dev2,
        json!({"v":2,"kind":"sync","room_id":"main","after":0}),
    )
    .await;
    assert_eq!(next(&mut ws_dev2, "synced").await["after"], 0);

    // Reconnecting with revoked device 1 token is rejected.
    let mut ws_dev1_retry = open_ws(&addr, "/client").await;
    send(
        &mut ws_dev1_retry,
        json!({"v":2,"room_id":"main","kind":"hello","features":["task.v2"],"token":dev1_token}),
    )
    .await;
    expect_closed(&mut ws_dev1_retry).await;

    // Disconnecting principal "sam" disconnects both remaining "sam" sessions (dev2 + cookie)
    // while leaving agent "sam/claude" connected.
    assert_eq!(svc.disconnect_principal("sam").await, 2);
    expect_closed(&mut ws_dev2).await;
    expect_closed(&mut ws_cookie).await;

    send(
        &mut ws_agent,
        json!({"v":2,"kind":"sync","room_id":"main","after":0}),
    )
    .await;
    assert_eq!(next(&mut ws_agent, "synced").await["after"], 0);

    // Revoking agent by auth_id disconnects it immediately.
    dynamic.revoke_token(&agent_token);
    assert_eq!(svc.disconnect_by_auth_id("hash-agent-1").await, 1);
    expect_closed(&mut ws_agent).await;
    assert_eq!(svc.active_connections(), 0);

    server_task.abort();
}

#[tokio::test]
async fn programmatic_helpers_notify_live_ws_and_enforce_auth() {
    let dir = tempfile::tempdir().unwrap();
    let dynamic = Arc::new(TestDynamicAuth::new());
    let sam = human("sam");
    let bot = Principal {
        principal_id: "sam/claude".into(),
        kind: Kind::ExternalBot,
        scopes: vec![],
    };
    dynamic.insert(
        &"bot_tok_".repeat(4),
        AuthIdentity {
            principal: bot.clone(),
            auth_id: Some("agent-1".into()),
            features: vec!["task.v2".into()],
        },
    );

    let svc = Service::open(
        "main".into(),
        dir.path().to_path_buf(),
        vec![],
        Some(dynamic),
    )
    .unwrap();

    let svc_route = svc.clone();
    let sam_route = sam.clone();
    let app = Router::new().route(
        "/client",
        get(move |ws: WebSocketUpgrade| async move {
            svc_route.upgrade_authenticated(ws, Some(sam_route))
        }),
    );
    let (addr, server_task) = spawn_router(app).await;

    let mut ws = open_ws(&addr, "/client").await;
    send(
        &mut ws,
        json!({"v":2,"room_id":"main","kind":"hello","features":["task.v2","decision.v2"],"token":"__session__"}),
    )
    .await;
    let _ = next(&mut ws, "hello").await;
    send(&mut ws, json!({"v":2,"kind":"sync","room_id":"main","after":0})).await;
    assert_eq!(next(&mut ws, "synced").await["after"], 0);

    // Programmatic write creates a task and triggers live refresh on connected WS client.
    let create = json!({
        "v": 2,
        "room_id": "main",
        "task_id": "T-mcp",
        "kind": "task.create",
        "request_id": "req-1",
        "expected_version": 0,
        "data": {
            "workspace_id": "w",
            "assignee": "sam/claude",
            "goal": "ship mcp",
            "scope": ["mcp"],
            "acceptance": ["tests pass"]
        }
    });
    let resp = svc.apply_write(&sam, create, false).await.unwrap();
    assert_eq!(resp["result"], "ok");

    assert_eq!(next(&mut ws, "event").await["event"]["kind"], "task.created");
    assert_eq!(next(&mut ws, "event").await["event"]["kind"], "registered");
    assert_eq!(next(&mut ws, "synced").await["after"], 2);

    let (events, watermark) = svc.sync_events(&bot, 0).await.unwrap();
    assert_eq!(watermark, 2);
    assert_eq!(events.len(), 2);

    let pending = svc.pending_jobs(&bot).await.unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0]["task_id"], "T-mcp");

    // Agent cannot resolve decisions even via programmatic helper.
    let bad_resolve = json!({
        "v": 2,
        "room_id": "main",
        "task_id": "T-mcp",
        "kind": "decision.resolve",
        "request_id": "req-bad",
        "data": {
            "decision_id": "d1",
            "expected_revision": 1,
            "choice_id": "approve",
            "reason": "self-approve"
        }
    });
    let resp = svc.apply_write(&bot, bad_resolve, false).await.unwrap();
    assert_eq!(resp["result"], "forbidden");

    server_task.abort();
}

#[tokio::test]
async fn websocket_rv2_06_telemetry_context_pause_and_collaboration() {
    let dir = tempfile::tempdir().unwrap();
    let dynamic = Arc::new(TestDynamicAuth::new());
    let alice = Principal {
        principal_id: "alice".into(),
        kind: Kind::Human,
        scopes: vec![Scope::Write, Scope::Verify, Scope::Approve],
    };
    let bob = Principal {
        principal_id: "bob".into(),
        kind: Kind::Human,
        scopes: vec![Scope::Verify, Scope::Approve],
    };
    let bot_a = Principal {
        principal_id: "node10/codex".into(),
        kind: Kind::ExternalBot,
        scopes: vec![],
    };
    let bot_b = Principal {
        principal_id: "oraclevm/agy".into(),
        kind: Kind::ExternalBot,
        scopes: vec![],
    };
    let tok_a = "bota_tok".repeat(4);
    let tok_b = "botb_tok".repeat(4);
    let tok_bob = "bob_tok_".repeat(4);
    for (tok, p, aid) in [
        (&tok_a, &bot_a, "a1"),
        (&tok_b, &bot_b, "a2"),
        (&tok_bob, &bob, "u-bob"),
    ] {
        dynamic.insert(
            tok,
            AuthIdentity {
                principal: p.clone(),
                auth_id: Some(aid.into()),
                features: vec!["task.v2".into(), "decision.v2".into()],
            },
        );
    }

    let svc = Service::open(
        "main".into(),
        dir.path().to_path_buf(),
        vec![],
        Some(dynamic.clone()),
    )
    .unwrap();
    let svc_a = svc.clone();
    let svc_c = svc.clone();
    let alice_route = alice.clone();
    let app = Router::new()
        .route(
            "/alice",
            get(move |ws: WebSocketUpgrade| async move {
                svc_a.upgrade_authenticated(ws, Some(alice_route))
            }),
        )
        .route(
            "/client",
            get(move |ws: WebSocketUpgrade| async move { svc_c.upgrade(ws, false) }),
        );
    let (addr, server_task) = spawn_router(app).await;

    let mut ws_alice = open_ws(&addr, "/alice").await;
    send(
        &mut ws_alice,
        json!({"v":2,"room_id":"main","kind":"hello","features":["task.v2","decision.v2"],"token":"__session__"}),
    )
    .await;
    let _ = next(&mut ws_alice, "hello").await;
    send(&mut ws_alice, json!({"v":2,"kind":"sync","room_id":"main","after":0})).await;
    let _ = next(&mut ws_alice, "synced").await;

    let mut ws_b = open_ws(&addr, "/client").await;
    send(
        &mut ws_b,
        json!({"v":2,"room_id":"main","kind":"hello","features":["task.v2","decision.v2"],"token":tok_b}),
    )
    .await;
    let _ = next(&mut ws_b, "hello").await;

    // 1. Live telemetry report over WS & cross-node schedule recommendation.
    let now_iso = phantom_room::schedule::format_unix_rfc3339(
        phantom_room::schedule::now_unix_secs(),
    );
    send(
        &mut ws_b,
        json!({
            "kind": "telemetry.report",
            "request_id": "tel-1",
            "report": {
                "principal_id": "oraclevm/agy",
                "peer": "oraclevm",
                "availability": "online",
                "quota": "available",
                "remaining_pct": 92,
                "source": "self_report",
                "observed_at": now_iso,
                "ttl_secs": 300
            }
        }),
    )
    .await;
    let tel_resp = next(&mut ws_b, "telemetry_response").await;
    assert_eq!(tel_resp["result"], "ok");
    assert_eq!(tel_resp["telemetry"]["quota"], "available");

    // 2. Create task referencing prototype v1, then fire context.changed -> live task.paused broadcast.
    send(
        &mut ws_alice,
        json!({
            "kind": "command",
            "command": {
                "v": 2, "room_id": "main", "task_id": "T-CTX", "kind": "task.create",
                "request_id": "req-ctx-create", "expected_version": 0,
                "data": {
                    "workspace_id": "w", "goal": "build ui", "scope": ["ui"], "acceptance": ["tests"],
                    "assignee": "node10/codex", "verifier": "bob",
                    "context_refs": [{"kind":"prototype","repo":"phantom","path":"docs/proto.html","rev":"v1"}]
                }
            }
        }),
    )
    .await;
    assert_eq!(next(&mut ws_alice, "write_response").await["result"], "ok");
    let _ = next(&mut ws_alice, "event").await;
    let _ = next(&mut ws_alice, "event").await;
    let _ = next(&mut ws_alice, "synced").await;

    send(
        &mut ws_alice,
        json!({"kind": "schedule.recommend", "request_id": "sch-1", "task_id": "T-CTX"}),
    )
    .await;
    let rec = next(&mut ws_alice, "schedule_recommendation").await;
    assert_eq!(rec["result"], "ok");
    assert_eq!(rec["recommendation"]["reassign_allowed"], true);
    // A fresh quota report alone cannot grant task execution.
    assert_eq!(rec["recommendation"]["candidates"], json!([]));
    assert_eq!(rec["recommendation"]["excluded"][0]["reason"], "offline_or_unauthorized");
    let mut worker = dynamic.resolve_identity(&tok_b).unwrap();
    worker.principal.scopes.push(Scope::Write);
    dynamic.insert(&tok_b, worker);
    send(
        &mut ws_alice,
        json!({"kind": "schedule.recommend", "request_id": "sch-2", "task_id": "T-CTX"}),
    )
    .await;
    let rec = next(&mut ws_alice, "schedule_recommendation").await;
    assert_eq!(rec["recommendation"]["candidates"][0]["principal_id"], "oraclevm/agy");

    send(
        &mut ws_alice,
        json!({
            "kind": "command",
            "command": {
                "v": 2, "room_id": "main", "task_id": "_context", "kind": "context.changed",
                "request_id": "req-ctx-change",
                "data": {
                    "reason": "proto v2 landed",
                    "changes": [{"kind":"prototype","repo":"phantom","path":"docs/proto.html","from_rev":"v1","to_rev":"v2"}]
                }
            }
        }),
    )
    .await;
    let ctx_resp = next(&mut ws_alice, "write_response").await;
    assert_eq!(ctx_resp["result"], "ok");
    assert_eq!(ctx_resp["paused_tasks"], json!(["T-CTX"]));
    let paused_ev = next(&mut ws_alice, "event").await;
    assert_eq!(paused_ev["event"]["kind"], "task.paused");
    assert_eq!(paused_ev["event"]["task_id"], "T-CTX");
    let _ = next(&mut ws_alice, "synced").await;
    send(
        &mut ws_alice,
        json!({"kind":"command","command":{
            "v":2,"room_id":"main","task_id":"T-CTX","kind":"task.resume",
            "expected_version":paused_ev["event"]["version"],"request_id":"resume-v2",
            "data":{"reason":"reviewed"}
        }}),
    )
    .await;
    assert_eq!(next(&mut ws_alice, "write_response").await["result"], "ok");
    let resumed = next(&mut ws_alice, "event").await;
    assert_eq!(resumed["event"]["data"]["context_refs"][0]["rev"], "v2");

    server_task.abort();
}
