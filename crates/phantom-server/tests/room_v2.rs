//! Room v1 and Room v2 protocols share the same embedded listener and unified
//! Device Token credential store while keeping token isolation intact.
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::{
    net::TcpListener,
    process::{Child, Command},
    time::Duration,
};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, Message},
};

struct Gateway(Child);
impl Drop for Gateway {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::test]
async fn unified_device_token_and_v2_work_together() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path();
    let config = path.join("server.yaml");
    let auth = path.join("room.json");
    let addr = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let v2_only_token = "human".repeat(7);
    std::fs::write(
        &config,
        format!(
            "bind-addr: {addr}\nusername: admin\npassword: temporary-pass\nroom:\n  name: main\n"
        ),
    )
    .unwrap();
    std::fs::write(
        &auth,
        json!({
            "room_id": "main",
            "data_dir": path.join("v2"),
            "credentials": [{
                "token": v2_only_token,
                "principal": { "principal_id": "alice", "kind": "human", "scopes": ["task:write"] }
            }]
        })
        .to_string(),
    )
    .unwrap();
    let mut server = Gateway(
        Command::new(env!("CARGO_BIN_EXE_phantom-server"))
            .env_clear()
            .env("HOME", path)
            .env("XDG_CONFIG_HOME", path)
            .env("XDG_DATA_HOME", path)
            .env("PHANTOM_CONFIG", config)
            .env("PHANTOM_ROOM_V2_CONFIG", auth)
            .env("PHANTOM_AUTH_DB", path.join("auth.db"))
            .current_dir(path)
            .spawn()
            .unwrap(),
    );
    let http_client = reqwest::Client::new();
    let pair_url = format!("http://{addr}/api/room/pair");
    let ws_url = format!("ws://{addr}/room/client");

    tokio::time::timeout(Duration::from_secs(10), async {
        // Wait for HTTP listener and pair a device via username/password.
        let device_token = loop {
            if let Ok(resp) = http_client
                .post(&pair_url)
                .json(&json!({
                    "username": "admin",
                    "password": "temporary-pass",
                    "deviceName": "Test-Device"
                }))
                .send()
                .await
            {
                if resp.status().is_success() {
                    let body: Value = resp.json().await.unwrap();
                    break body["deviceToken"].as_str().unwrap().to_string();
                }
            }
            assert!(server.0.try_wait().unwrap().is_none());
            tokio::time::sleep(Duration::from_millis(25)).await;
        };

        // Device token authenticates Room v1 client WebSocket.
        let (mut v1, _) = connect_async(&ws_url).await.unwrap();
        v1.send(Message::Text(
            json!({"type": "auth", "token": device_token}).to_string().into(),
        ))
        .await
        .unwrap();
        let ready: Value =
            serde_json::from_str(v1.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
        assert_eq!(ready["type"], "ready");

        // Same Device Token AND explicit v2 credential both authenticate Room v2.
        for (tok, expected_user) in [(&device_token, "admin"), (&v2_only_token, "alice")] {
            let mut req = ws_url.as_str().into_client_request().unwrap();
            req.headers_mut()
                .insert("Sec-WebSocket-Protocol", "room.v2".parse().unwrap());
            let (mut v2, _) = connect_async(req).await.unwrap();
            v2.send(Message::Text(
                json!({"v": 2, "kind": "hello", "room_id": "main", "features": ["task.v2"], "token": tok})
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
            let hello: Value =
                serde_json::from_str(v2.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(hello["principal"]["principal_id"], expected_user);
            if tok == &device_token {
                assert_eq!(hello["principal"]["kind"], "device");
                assert_eq!(hello["principal"]["scopes"], json!(["chat", "task:write"]));
            }
        }

        // Unknown token is rejected on Room v2.
        let mut bad_req = ws_url.as_str().into_client_request().unwrap();
        bad_req
            .headers_mut()
            .insert("Sec-WebSocket-Protocol", "room.v2".parse().unwrap());
        let (mut bad_v2, _) = connect_async(bad_req).await.unwrap();
        bad_v2
            .send(Message::Text(
                json!({"v": 2, "kind": "hello", "room_id": "main", "features": ["task.v2"], "token": "bad-token-01234567890123456789"})
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
        assert!(!matches!(bad_v2.next().await, Some(Ok(Message::Text(_)))));

        // Room v1 chat post works under the paired user's identity.
        v1.send(Message::Text(
            json!({"type": "invoke", "req": 1, "cmd": "room_post", "args": {"text": "unified chat"}})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
        loop {
            let reply: Value =
                serde_json::from_str(v1.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
            if reply["type"] == "result" {
                assert_eq!(reply["ok"]["text"], "unified chat");
                assert_eq!(reply["ok"]["from"]["peer"], "admin");
                break;
            }
        }
    })
    .await
    .unwrap();
}

async fn wait_healthz(client: &reqwest::Client, child: &mut Gateway, addr: std::net::SocketAddr) {
    let url = format!("http://{addr}/healthz");
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(resp) = client.get(&url).send().await {
                if resp.status().is_success() {
                    return;
                }
            }
            assert!(
                child.0.try_wait().unwrap().is_none(),
                "phantom-server exited unexpectedly during startup"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("server failed to become healthy");
}

async fn login_cookie(
    client: &reqwest::Client,
    addr: std::net::SocketAddr,
    username: &str,
    password: &str,
) -> String {
    let resp = client
        .post(format!("http://{addr}/login"))
        .form(&[("username", username), ("password", password)])
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::SEE_OTHER);
    resp.headers()
        .get(reqwest::header::SET_COOKIE)
        .expect("Set-Cookie header")
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string()
}

async fn read_v2_kind(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    want_kind: &str,
) -> Value {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let msg = ws
                .next()
                .await
                .expect("stream ended before expected message")
                .expect("ws read error");
            if let Message::Text(text) = msg {
                let parsed: Value = serde_json::from_str(&text).unwrap();
                if parsed["kind"] == want_kind {
                    return parsed;
                }
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for room.v2 kind {want_kind:?}"))
}

#[tokio::test]
async fn peer_transparently_proxies_hub_room_v2_with_security_and_revocation() {
    let hub_dir = tempfile::tempdir().unwrap();
    let peer_dir = tempfile::tempdir().unwrap();

    let hub_addr = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let peer_addr = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();

    let hub_cfg = hub_dir.path().join("config.yaml");
    std::fs::write(
        &hub_cfg,
        format!(
            "bind-addr: {hub_addr}\nauth: password\nusername: hub-admin\npassword: hub-secret-123\nroom:\n  name: main\n  peer: hub-node\n  v2:\n    data-dir: {}\n",
            hub_dir.path().join("v2").display()
        ),
    )
    .unwrap();

    let mut hub_server = Gateway(
        Command::new(env!("CARGO_BIN_EXE_phantom-server"))
            .env_clear()
            .env("HOME", hub_dir.path())
            .env("XDG_CONFIG_HOME", hub_dir.path())
            .env("XDG_DATA_HOME", hub_dir.path())
            .env("PHANTOM_CONFIG", &hub_cfg)
            .env("PHANTOM_AUTH_DB", hub_dir.path().join("auth.db"))
            .current_dir(hub_dir.path())
            .spawn()
            .unwrap(),
    );

    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    wait_healthz(&client, &mut hub_server, hub_addr).await;

    let hub_cookie = login_cookie(&client, hub_addr, "hub-admin", "hub-secret-123").await;

    // Pair a Peer credential on the Hub and persist it as peer.json for the Peer server.
    let code_resp = client
        .post(format!("http://{hub_addr}/api/room/peer-pair-code"))
        .header("Cookie", &hub_cookie)
        .json(&json!({ "peerName": "mbp-peer" }))
        .send()
        .await
        .unwrap();
    assert_eq!(code_resp.status(), reqwest::StatusCode::OK);
    let code_body: Value = code_resp.json().await.unwrap();
    let pair_code = code_body["code"].as_str().unwrap().to_string();

    let pair_resp = client
        .post(format!("http://{hub_addr}/api/room/pair-peer"))
        .json(&json!({ "pairCode": pair_code, "peerName": "mbp-peer" }))
        .send()
        .await
        .unwrap();
    assert_eq!(pair_resp.status(), reqwest::StatusCode::OK);
    let pair_body: Value = pair_resp.json().await.unwrap();
    let peer_id = pair_body["peerId"].as_str().unwrap().to_string();
    let peer_file = peer_dir.path().join("peer.json");
    std::fs::write(
        &peer_file,
        serde_json::to_string_pretty(&json!({
            "peerId": peer_id,
            "peerName": pair_body["peerName"],
            "owner": pair_body["owner"],
            "room": pair_body["room"],
            "hubUrl": format!("http://{hub_addr}"),
            "hubWsUrl": format!("ws://{hub_addr}/room/ws"),
            "peerToken": pair_body["peerToken"],
        }))
        .unwrap(),
    )
    .unwrap();

    // Start Peer server in peer mode (local room_v2 is disabled; /room/client proxies to Hub).
    let peer_cfg = peer_dir.path().join("config.yaml");
    std::fs::write(
        &peer_cfg,
        format!(
            "bind-addr: {peer_addr}\nauth: password\nusername: peer-local\npassword: peer-secret-123\nroom:\n  name: main\n  peer: mbp-peer\n"
        ),
    )
    .unwrap();

    let mut peer_server = Gateway(
        Command::new(env!("CARGO_BIN_EXE_phantom-server"))
            .env_clear()
            .env("HOME", peer_dir.path())
            .env("XDG_CONFIG_HOME", peer_dir.path())
            .env("XDG_DATA_HOME", peer_dir.path())
            .env("PHANTOM_CONFIG", &peer_cfg)
            .env("PHANTOM_PEER_FILE", &peer_file)
            .env("PHANTOM_AUTH_DB", peer_dir.path().join("auth.db"))
            .current_dir(peer_dir.path())
            .spawn()
            .unwrap(),
    );
    wait_healthz(&client, &mut peer_server, peer_addr).await;

    // Peer /api/room/info advertises v2Enabled: true because it proxies to Hub.
    let peer_info: Value = client
        .get(format!("http://{peer_addr}/api/room/info"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(peer_info["v2Enabled"], Value::Bool(true));

    let peer_cookie = login_cookie(&client, peer_addr, "peer-local", "peer-secret-123").await;

    // 1. Connect directly to Hub Room v2 as hub-admin.
    let mut hub_req = format!("ws://{hub_addr}/room/client")
        .into_client_request()
        .unwrap();
    hub_req
        .headers_mut()
        .insert("Sec-WebSocket-Protocol", "room.v2".parse().unwrap());
    hub_req
        .headers_mut()
        .insert("Cookie", hub_cookie.parse().unwrap());
    hub_req
        .headers_mut()
        .insert("Origin", format!("http://{hub_addr}").parse().unwrap());
    let (mut hub_v2, _) = connect_async(hub_req).await.unwrap();
    hub_v2
        .send(Message::Text(
            json!({
                "v": 2,
                "kind": "hello",
                "room_id": "main",
                "features": ["task.v2", "decision.v2"],
                "token": "__session__"
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    let hub_hello = read_v2_kind(&mut hub_v2, "hello").await;
    assert_eq!(hub_hello["principal"]["principal_id"], "hub-admin");
    hub_v2
        .send(Message::Text(
            json!({"v": 2, "kind": "sync", "room_id": "main", "after": 0})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    assert_eq!(read_v2_kind(&mut hub_v2, "synced").await["after"], 0);

    // 2. Connect browser on Peer to Peer /room/client (room.v2) with same-origin cookie.
    let mut peer_req = format!("ws://{peer_addr}/room/client")
        .into_client_request()
        .unwrap();
    peer_req
        .headers_mut()
        .insert("Sec-WebSocket-Protocol", "room.v2".parse().unwrap());
    peer_req
        .headers_mut()
        .insert("Cookie", peer_cookie.parse().unwrap());
    peer_req
        .headers_mut()
        .insert("Origin", format!("http://{peer_addr}").parse().unwrap());
    let (mut peer_v2, _) = connect_async(peer_req).await.unwrap();
    peer_v2
        .send(Message::Text(
            json!({
                "v": 2,
                "kind": "hello",
                "room_id": "main",
                "features": ["task.v2", "decision.v2"],
                "token": "__session__"
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    let peer_hello = read_v2_kind(&mut peer_v2, "hello").await;
    assert_eq!(peer_hello["principal"]["principal_id"], "hub-admin");
    peer_v2
        .send(Message::Text(
            json!({"v": 2, "kind": "sync", "room_id": "main", "after": 0})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    assert_eq!(read_v2_kind(&mut peer_v2, "synced").await["after"], 0);

    // 3. Register an agent on Hub, create a Task & Decision on Hub -> Peer browser sees both live
    //    -> Only a direct Hub session can resolve the decision.
    let reg_agent = client
        .post(format!("http://{hub_addr}/api/agents/registered"))
        .header("Cookie", &hub_cookie)
        .json(&json!({ "name": "agy", "role": "Frontend", "visibility": "team" }))
        .send()
        .await
        .unwrap();
    assert_eq!(reg_agent.status(), reqwest::StatusCode::CREATED);
    let registered: Value = reg_agent.json().await.unwrap();

    hub_v2
        .send(Message::Text(
            json!({
                "kind": "command",
                "command": {
                    "v": 2,
                    "kind": "task.create",
                    "room_id": "main",
                    "task_id": "T-peer-proxy",
                    "request_id": "req-task-1",
                    "expected_version": 0,
                    "data": {
                        "workspace_id": "w",
                        "assignee": "hub-admin/agy",
                        "verifier": "hub-admin",
                        "goal": "verify peer v2 proxy",
                        "scope": ["room"],
                        "acceptance": ["tests pass"]
                    }
                }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    assert_eq!(
        read_v2_kind(&mut hub_v2, "write_response").await["result"],
        "ok"
    );
    let peer_task_event = read_v2_kind(&mut peer_v2, "event").await;
    assert_eq!(peer_task_event["event"]["kind"], "task.created");
    assert_eq!(peer_task_event["event"]["task_id"], "T-peer-proxy");

    hub_v2
        .send(Message::Text(
            json!({
                "kind": "command",
                "command": {
                    "v": 2,
                    "kind": "decision.open",
                    "room_id": "main",
                    "task_id": "T-peer-proxy",
                    "request_id": "req-dec-1",
                    "expected_version": 2,
                    "data": {
                        "decision_id": "D-peer-proxy",
                        "revision": 1,
                        "category": "scope",
                        "subject_ref": "T-peer-proxy",
                        "background": "Verify decision flow through peer proxy",
                        "choices": [
                            { "choice_id": "approve", "label": "Approve", "impact": "Proceed" },
                            { "choice_id": "reject", "label": "Reject", "impact": "Stop" }
                        ],
                        "recommended": "approve",
                        "rationale": "All checks pass",
                        "no_action": "Task stays blocked",
                        "evidence": ["ci-green"],
                        "approvers": ["hub-admin"],
                        "blocks": ["T-peer-proxy"]
                    }
                }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    assert_eq!(
        read_v2_kind(&mut hub_v2, "write_response").await["result"],
        "ok"
    );
    loop {
        let ev = read_v2_kind(&mut peer_v2, "event").await;
        if ev["event"]["kind"] == "decision.opened" {
            assert_eq!(ev["event"]["data"]["decision_id"], "D-peer-proxy");
            break;
        }
    }

    // Paired devices keep chat/task access, but cannot act for a human approver.
    let pair = client
        .post(format!("http://{hub_addr}/api/room/pair"))
        .json(&json!({
            "username": "hub-admin", "password": "hub-secret-123", "deviceName": "pilot-badge"
        }))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let mut device_req = format!("ws://{hub_addr}/room/client")
        .into_client_request()
        .unwrap();
    device_req
        .headers_mut()
        .insert("Sec-WebSocket-Protocol", "room.v2".parse().unwrap());
    let (mut device, _) = connect_async(device_req).await.unwrap();
    let hello = json!({
        "v": 2, "kind": "hello", "room_id": "main", "features": ["task.v2", "decision.v2"],
        "token": pair["deviceToken"]
    });
    device
        .send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    assert_eq!(
        read_v2_kind(&mut device, "hello").await["principal"]["kind"],
        "device"
    );
    let vote = json!({"kind":"command", "command":{
        "v":2, "room_id":"main", "task_id":"T-peer-proxy", "kind":"decision.resolve",
        "request_id":"badge-vote","data":{
            "decision_id":"D-peer-proxy","expected_revision":1,"choice_id":"approve","reason":"test"
        }
    }});
    device
        .send(Message::Text(vote.to_string().into()))
        .await
        .unwrap();
    assert_eq!(
        read_v2_kind(&mut device, "write_response").await["result"],
        "forbidden"
    );

    peer_v2.send(Message::Text(vote.to_string().into())).await.unwrap();
    assert_eq!(read_v2_kind(&mut peer_v2, "write_response").await["result"], "forbidden");
    hub_v2.send(Message::Text(vote.to_string().into())).await.unwrap();
    assert_eq!(read_v2_kind(&mut hub_v2, "write_response").await["result"], "ok");
    loop {
        let ev = read_v2_kind(&mut hub_v2, "event").await;
        if ev["event"]["kind"] == "decision.resolved" {
            assert_eq!(ev["event"]["data"]["decision_id"], "D-peer-proxy");
            assert_eq!(ev["event"]["data"]["choice_id"], "approve");
            break;
        }
    }

    // Only a designated human on the Hub may verify. A proxy sharing the
    // same username must not inherit the Hub browser's verification scope.
    for (step, action) in ["claim", "started", "submitted", "submitted"]
        .iter()
        .enumerate()
    {
        let update = json!({
            "jsonrpc": "2.0", "id": step, "method": "tools/call",
            "params": {"name":"room_update_task", "arguments":{
                "task_id":"T-peer-proxy", "action":action, "changes":["room"],
                "event_id":format!("update-{step}"), "checks":[{"command":"cargo test","exit":0}]
            }}
        });
        let mut version = 0;
        for expected in ["ok", "replay"] {
            let request = if expected == "ok" {
                client.post(format!("http://{peer_addr}/mcp/room"))
                    .header("x-room-hub", format!("http://{hub_addr}"))
            } else {
                client.post(format!("http://{hub_addr}/mcp/room"))
            };
            let response: Value = request
                .bearer_auth(registered["token"].as_str().unwrap())
                .json(&update)
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            let result = &response["result"]["structuredContent"];
            assert_eq!(result["result"], expected, "{response}");
            if expected == "replay" {
                assert_eq!(result["version"], version);
            }
            version = result["version"].as_u64().unwrap();
        }
        if step < 2 {
            continue;
        }
        let verdict = if step == 2 { "return" } else { "accept" };
        let verify = |key: &str, evidence: &str| {
            let frame = json!({
                "kind": "command",
                "command": {
                    "v": 2, "room_id": "main", "task_id": "T-peer-proxy",
                    "kind": "task.verify", "request_id": key, "expected_version": version,
                    "data": {"verdict": verdict, "reason": "reviewed patch", "evidence": [evidence]}
                }
            });
            Message::Text(frame.to_string().into())
        };
        if step == 2 {
            peer_v2.send(verify("proxy", "test")).await.unwrap();
            assert_eq!(
                read_v2_kind(&mut peer_v2, "write_response").await["result"],
                "forbidden"
            );
            hub_v2.send(verify("blank", " ")).await.unwrap();
            assert_eq!(
                read_v2_kind(&mut hub_v2, "write_response").await["result"],
                "invalid"
            );
        }
        hub_v2.send(verify(verdict, "test/report")).await.unwrap();
        assert_eq!(
            read_v2_kind(&mut hub_v2, "write_response").await["result"],
            "ok"
        );
        hub_v2.send(verify(verdict, "test/report")).await.unwrap();
        assert_eq!(
            read_v2_kind(&mut hub_v2, "write_response").await["result"],
            "replay"
        );
        let event = read_v2_kind(&mut peer_v2, "event").await;
        let mut event = event["event"].clone();
        while event["version"].as_u64().unwrap() <= version {
            event = read_v2_kind(&mut peer_v2, "event").await["event"].clone();
        }
        assert_eq!(
            event["kind"],
            if step == 2 {
                "task.returned"
            } else {
                "task.accepted"
            }
        );
        assert_eq!(event["actor_id"], "hub-admin");
    }

    // 4. Security: cross-origin CSWSH attempt on Peer MUST NOT inherit peer_token.
    let mut evil_req = format!("ws://{peer_addr}/room/client")
        .into_client_request()
        .unwrap();
    evil_req
        .headers_mut()
        .insert("Sec-WebSocket-Protocol", "room.v2".parse().unwrap());
    evil_req
        .headers_mut()
        .insert("Cookie", peer_cookie.parse().unwrap());
    evil_req
        .headers_mut()
        .insert("Origin", "http://evil.example".parse().unwrap());
    let (mut evil_v2, _) = connect_async(evil_req).await.unwrap();
    evil_v2
        .send(Message::Text(
            json!({
                "v": 2,
                "kind": "hello",
                "room_id": "main",
                "features": ["task.v2"],
                "token": "__session__"
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    assert!(!matches!(evil_v2.next().await, Some(Ok(Message::Text(_)))));

    // 5. Security: room-only user on Peer MUST NOT escalate to Peer's Hub owner via peer_token.
    let inv_resp = client
        .post(format!("http://{peer_addr}/api/invites"))
        .header("Cookie", &peer_cookie)
        .json(&json!({ "role": "room-only" }))
        .send()
        .await
        .unwrap();
    assert_eq!(inv_resp.status(), reqwest::StatusCode::CREATED);
    let inv_code = inv_resp.json::<Value>().await.unwrap()["code"]
        .as_str()
        .unwrap()
        .to_string();
    let acc_resp = client
        .post(format!("http://{peer_addr}/api/invites/accept"))
        .json(&json!({
            "code": inv_code,
            "username": "guest-ro",
            "displayName": "Guest",
            "password": "guest-password-1"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(acc_resp.status(), reqwest::StatusCode::CREATED);
    let guest_cookie = login_cookie(&client, peer_addr, "guest-ro", "guest-password-1").await;

    let mut guest_req = format!("ws://{peer_addr}/room/client")
        .into_client_request()
        .unwrap();
    guest_req
        .headers_mut()
        .insert("Sec-WebSocket-Protocol", "room.v2".parse().unwrap());
    guest_req
        .headers_mut()
        .insert("Cookie", guest_cookie.parse().unwrap());
    guest_req
        .headers_mut()
        .insert("Origin", format!("http://{peer_addr}").parse().unwrap());
    let (mut guest_v2, _) = connect_async(guest_req).await.unwrap();
    guest_v2
        .send(Message::Text(
            json!({
                "v": 2,
                "kind": "hello",
                "room_id": "main",
                "features": ["task.v2"],
                "token": "__session__"
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    assert!(!matches!(guest_v2.next().await, Some(Ok(Message::Text(_)))));

    // 6. Revoking the Peer on Hub immediately disconnects the live proxied Room v2 WebSocket.
    let query = |target: String| client.post(format!("http://{peer_addr}/mcp/room"))
        .header("x-room-hub", target)
        .bearer_auth(registered["token"].as_str().unwrap())
        .json(&json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":"room_tasks","arguments":{}}}));
    assert_eq!(query("https://wrong.invalid".into()).send().await.unwrap().status(), reqwest::StatusCode::FORBIDDEN);
    let view: Value = query(format!("http://{hub_addr}")).send().await.unwrap().json().await.unwrap();
    assert_eq!(view["result"]["structuredContent"]["tasks"][0]["stage"],"done");
    let revoke_resp = client
        .delete(format!("http://{hub_addr}/api/room/peers/{peer_id}"))
        .header("Cookie", &hub_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(revoke_resp.status(), reqwest::StatusCode::OK);

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match peer_v2.next().await {
                None | Some(Ok(Message::Close(_))) | Some(Err(_)) => break,
                Some(Ok(_)) => continue,
            }
        }
    })
    .await
    .expect("expected live proxied Room v2 socket to close on peer revocation");

    assert_eq!(query(format!("http://{hub_addr}")).send().await.unwrap().status(), reqwest::StatusCode::UNAUTHORIZED);
    // Subsequent proxy attempt with the revoked Peer token is rejected.
    let mut after_req = format!("ws://{peer_addr}/room/client")
        .into_client_request()
        .unwrap();
    after_req
        .headers_mut()
        .insert("Sec-WebSocket-Protocol", "room.v2".parse().unwrap());
    after_req
        .headers_mut()
        .insert("Cookie", peer_cookie.parse().unwrap());
    after_req
        .headers_mut()
        .insert("Origin", format!("http://{peer_addr}").parse().unwrap());
    let (mut after_v2, _) = connect_async(after_req).await.unwrap();
    after_v2
        .send(Message::Text(
            json!({
                "v": 2,
                "kind": "hello",
                "room_id": "main",
                "features": ["task.v2"],
                "token": "__session__"
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    assert!(!matches!(after_v2.next().await, Some(Ok(Message::Text(_)))));
}

#[tokio::test]
async fn rv2_06_http_telemetry_schedule_and_mcp_sharded_context_pause() {
    let hub_dir = tempfile::tempdir().unwrap();
    let hub_addr = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let hub_cfg = hub_dir.path().join("config.yaml");
    std::fs::write(
        &hub_cfg,
        format!(
            "bind-addr: {hub_addr}\nauth: password\nusername: lead\npassword: lead-secret-123\nroom:\n  name: main\n  peer: node10\n  v2:\n    data-dir: {}\n",
            hub_dir.path().join("v2").display()
        ),
    )
    .unwrap();

    let mut hub_server = Gateway(
        Command::new(env!("CARGO_BIN_EXE_phantom-server"))
            .env_clear()
            .env("HOME", hub_dir.path())
            .env("XDG_CONFIG_HOME", hub_dir.path())
            .env("XDG_DATA_HOME", hub_dir.path())
            .env("PHANTOM_CONFIG", &hub_cfg)
            .env("PHANTOM_AUTH_DB", hub_dir.path().join("auth.db"))
            .current_dir(hub_dir.path())
            .spawn()
            .unwrap(),
    );

    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    wait_healthz(&client, &mut hub_server, hub_addr).await;
    let cookie = login_cookie(&client, hub_addr, "lead", "lead-secret-123").await;

    // Register two agents: codex (exhausted) and agy (available).
    let reg = |name: &str| {
        client
            .post(format!("http://{hub_addr}/api/agents/registered"))
            .header("Cookie", &cookie)
            .json(&json!({ "name": name, "role": "dev", "visibility": "team" }))
    };
    let codex_reg: Value = reg("codex").send().await.unwrap().json().await.unwrap();
    let agy_reg: Value = reg("agy").send().await.unwrap().json().await.unwrap();
    let codex_tok = codex_reg["token"].as_str().unwrap();
    let agy_tok = agy_reg["token"].as_str().unwrap();

    // Unauthenticated telemetry read is rejected.
    assert_eq!(
        client
            .get(format!("http://{hub_addr}/api/room/telemetry"))
            .send()
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::UNAUTHORIZED
    );

    let now_iso = phantom_room::schedule::format_unix_rfc3339(
        phantom_room::schedule::now_unix_secs(),
    );
    // Anti-spoof: agy cannot post telemetry for lead/codex.
    let spoof = client
        .post(format!("http://{hub_addr}/api/room/telemetry"))
        .bearer_auth(agy_tok)
        .json(&json!({
            "principal_id": "lead/codex",
            "peer": "node10",
            "availability": "quota_exhausted",
            "quota": "exhausted",
            "source": "self_report",
            "observed_at": now_iso,
            "ttl_secs": 300
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(spoof.status(), reqwest::StatusCode::FORBIDDEN);

    // Self-reports succeed.
    assert_eq!(
        client
            .post(format!("http://{hub_addr}/api/room/telemetry"))
            .bearer_auth(codex_tok)
            .json(&json!({
                "principal_id": "lead/codex",
                "peer": "node10",
                "availability": "quota_exhausted",
                "quota": "exhausted",
                "remaining_pct": 0,
                "source": "self_report",
                "observed_at": now_iso,
                "ttl_secs": 300
            }))
            .send()
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::OK
    );
    assert_eq!(
        client
            .post(format!("http://{hub_addr}/api/room/telemetry"))
            .bearer_auth(agy_tok)
            .json(&json!({
                "principal_id": "lead/agy",
                "peer": "oraclevm",
                "availability": "online",
                "quota": "available",
                "remaining_pct": 85,
                "source": "self_report",
                "observed_at": now_iso,
                "ttl_secs": 300
            }))
            .send()
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::OK
    );

    // Create a sharded task referencing contract v1 via Hub WS.
    let mut ws_req = format!("ws://{hub_addr}/room/client")
        .into_client_request()
        .unwrap();
    ws_req
        .headers_mut()
        .insert("Sec-WebSocket-Protocol", "room.v2".parse().unwrap());
    ws_req
        .headers_mut()
        .insert("Cookie", cookie.parse().unwrap());
    ws_req
        .headers_mut()
        .insert("Origin", format!("http://{hub_addr}").parse().unwrap());
    let (mut ws, _) = connect_async(ws_req).await.unwrap();
    ws.send(Message::Text(
        json!({"v":2,"kind":"hello","room_id":"main","features":["task.v2","decision.v2"],"token":"__session__"})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let _ = read_v2_kind(&mut ws, "hello").await;
    ws.send(Message::Text(
        json!({
            "kind": "command",
            "command": {
                "v": 2, "room_id": "main", "task_id": "T-RV206", "kind": "task.create",
                "request_id": "r-create", "expected_version": 0,
                "data": {
                    "workspace_id": "w", "goal": "run sharded suite", "scope": ["crates"],
                    "acceptance": ["all shards pass"], "assignee": "lead/codex", "verifier": "lead",
                    "context_refs": [{"kind":"contract","repo":"phantom","path":"docs/contract.md","rev":"v1"}],
                    "collaboration": {
                        "mode": "sharded",
                        "shards": [{"shard_id": "core", "input_scope": "crates/phantom-room"}]
                    }
                }
            }
        })
        .to_string()
        .into(),
    ))
    .await
    .unwrap();
    assert_eq!(read_v2_kind(&mut ws, "write_response").await["result"], "ok");

    // Schedule endpoint recommends lead/agy and excludes exhausted lead/codex.
    let sched: Value = client
        .get(format!("http://{hub_addr}/api/room/schedule?task_id=T-RV206"))
        .header("Cookie", &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(sched["reassign_allowed"], true);
    assert_eq!(sched["candidates"][0]["principal_id"], "lead/agy");

    // Reassign to lead/agy -> MCP claim, started, shard_report, context.changed pause blocks submit!
    ws.send(Message::Text(
        json!({
            "kind": "command",
            "command": {
                "v": 2, "room_id": "main", "task_id": "T-RV206", "kind": "task.reassign",
                "request_id": "r-reass", "expected_version": 2,
                "data": {"assignee": "lead/agy", "reason": "codex quota exhausted"}
            }
        })
        .to_string()
        .into(),
    ))
    .await
    .unwrap();
    assert_eq!(read_v2_kind(&mut ws, "write_response").await["result"], "ok");

    for (idx, payload) in [
        json!({"task_id":"T-RV206","action":"claim"}),
        json!({"task_id":"T-RV206","action":"started","context":"oraclevm"}),
        json!({"task_id":"T-RV206","action":"shard_report","event_id":"sh-core","shard_id":"core","input":"crates/phantom-room","command":"cargo test","exit_code":0,"summary":"36 passed"}),
    ]
    .iter()
    .enumerate()
    {
        let res: Value = client
            .post(format!("http://{hub_addr}/mcp/room"))
            .bearer_auth(agy_tok)
            .json(&json!({"jsonrpc":"2.0","id":idx,"method":"tools/call","params":{"name":"room_update_task","arguments":payload}}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(res["result"]["isError"], false, "{res}");
    }

    // Trigger context.changed -> pauses T-RV206 -> MCP submit is blocked until lead resumes!
    ws.send(Message::Text(
        json!({
            "kind": "command",
            "command": {
                "v": 2, "room_id": "main", "task_id": "_context", "kind": "context.changed",
                "request_id": "r-ctx",
                "data": {
                    "reason": "contract updated",
                    "changes": [{"kind":"contract","repo":"phantom","path":"docs/contract.md","from_rev":"v1","to_rev":"v2"}]
                }
            }
        })
        .to_string()
        .into(),
    ))
    .await
    .unwrap();
    assert_eq!(read_v2_kind(&mut ws, "write_response").await["result"], "ok");

    let blocked_submit: Value = client
        .post(format!("http://{hub_addr}/mcp/room"))
        .bearer_auth(agy_tok)
        .json(&json!({"jsonrpc":"2.0","id":99,"method":"tools/call","params":{"name":"room_update_task","arguments":{"task_id":"T-RV206","action":"submitted","event_id":"sub-1","changes":["core"],"checks":["36 passed"]}}}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(blocked_submit["result"]["isError"], true);
    assert!(blocked_submit["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("blocked"));
}

#[tokio::test]
async fn peer_bridged_mcp_and_ref_fetch_end_to_end() {
    let hub_dir = tempfile::tempdir().unwrap();
    let peer_dir = tempfile::tempdir().unwrap();

    // Seed handoff files on both Hub and Peer workspaces.
    let hub_handoff = hub_dir.path().join(".phantom/handoff");
    let peer_handoff = peer_dir.path().join(".phantom/handoff");
    std::fs::create_dir_all(&hub_handoff).unwrap();
    std::fs::create_dir_all(&peer_handoff).unwrap();
    std::fs::write(hub_handoff.join("hub-spec.patch"), "hub patch content\n").unwrap();
    std::fs::write(peer_handoff.join("peer-fix.patch"), "peer patch content\n").unwrap();
    std::fs::write(
        peer_dir.path().join(".phantom/agents.yaml"),
        "agents:\n  agy:\n    cmd: \"echo hi\"\n    role: \"worker\"\n",
    )
    .unwrap();

    let hub_addr = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let peer_addr = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();

    let hub_cfg = hub_dir.path().join("config.yaml");
    std::fs::write(
        &hub_cfg,
        format!(
            "bind-addr: {hub_addr}\nauth: password\nusername: hub-admin\npassword: hub-secret-123\nroom:\n  name: main\n  peer: hub-node\n  workspace: {}\n  v2:\n    data-dir: {}\n",
            hub_dir.path().display(),
            hub_dir.path().join("v2").display()
        ),
    )
    .unwrap();

    let mut hub_server = Gateway(
        Command::new(env!("CARGO_BIN_EXE_phantom-server"))
            .env_clear()
            .env("HOME", hub_dir.path())
            .env("XDG_CONFIG_HOME", hub_dir.path())
            .env("XDG_DATA_HOME", hub_dir.path())
            .env("PHANTOM_CONFIG", &hub_cfg)
            .env("PHANTOM_AUTH_DB", hub_dir.path().join("auth.db"))
            .current_dir(hub_dir.path())
            .spawn()
            .unwrap(),
    );

    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    wait_healthz(&client, &mut hub_server, hub_addr).await;

    let hub_cookie = login_cookie(&client, hub_addr, "hub-admin", "hub-secret-123").await;

    let code_resp: Value = client
        .post(format!("http://{hub_addr}/api/room/peer-pair-code"))
        .header("Cookie", &hub_cookie)
        .json(&json!({ "peerName": "peer-box" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let pair_resp: Value = client
        .post(format!("http://{hub_addr}/api/room/pair-peer"))
        .json(&json!({ "pairCode": code_resp["code"], "peerName": "peer-box" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let peer_id = pair_resp["peerId"].as_str().unwrap().to_string();
    let peer_token = pair_resp["peerToken"].as_str().unwrap().to_string();
    let peer_file = peer_dir.path().join("peer.json");
    std::fs::write(
        &peer_file,
        serde_json::to_string_pretty(&json!({
            "peerId": peer_id,
            "peerName": "peer-box",
            "owner": pair_resp["owner"],
            "room": pair_resp["room"],
            "hubUrl": format!("http://{hub_addr}"),
            "hubWsUrl": format!("ws://{hub_addr}/room/ws"),
            "peerToken": peer_token,
        }))
        .unwrap(),
    )
    .unwrap();

    let peer_cfg = peer_dir.path().join("config.yaml");
    std::fs::write(
        &peer_cfg,
        format!(
            "bind-addr: {peer_addr}\nauth: password\nusername: peer-local\npassword: peer-secret-123\nroom:\n  name: main\n  peer: peer-box\n  workspace: {}\n",
            peer_dir.path().display()
        ),
    )
    .unwrap();
    let mut peer_server = Gateway(
        Command::new(env!("CARGO_BIN_EXE_phantom-server"))
            .env_clear()
            .env("HOME", peer_dir.path())
            .env("XDG_CONFIG_HOME", peer_dir.path())
            .env("XDG_DATA_HOME", peer_dir.path())
            .env("PHANTOM_CONFIG", &peer_cfg)
            .env("PHANTOM_PEER_FILE", &peer_file)
            .env("PHANTOM_AUTH_DB", peer_dir.path().join("auth.db"))
            .current_dir(peer_dir.path())
            .spawn()
            .unwrap(),
    );
    wait_healthz(&client, &mut peer_server, peer_addr).await;

    // Wait for peer-box to register its roster (peer-box/agy) on the Hub.
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let tel: Value = client
                .get(format!("http://{hub_addr}/api/room/telemetry"))
                .header("Cookie", &hub_cookie)
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            if tel["telemetry"]
                .as_array()
                .is_some_and(|arr| arr.iter().any(|e| e["principal_id"] == "peer-box/agy"))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("peer-box/agy should appear in Hub roster");

    // 1. Cross-peer on-demand ref fetch in BOTH directions via GET /api/room/ref.
    let hub_agent: Value = client
        .post(format!("http://{hub_addr}/api/agents/registered"))
        .header("Cookie", &hub_cookie)
        .json(&json!({"name": "hub-bot", "role": "ops", "visibility": "team"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let hub_agent_tok = hub_agent["token"].as_str().unwrap();

    let fetched_from_peer = client
        .get(format!("http://{hub_addr}/api/room/ref?peer=peer-box&file=peer-fix.patch"))
        .bearer_auth(hub_agent_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(fetched_from_peer.status(), reqwest::StatusCode::OK);
    assert_eq!(fetched_from_peer.text().await.unwrap(), "peer patch content\n");

    let peer_cookie = login_cookie(&client, peer_addr, "peer-local", "peer-secret-123").await;
    let fetched_from_hub = client
        .get(format!("http://{peer_addr}/api/room/ref?peer=hub-node&file=hub-spec.patch"))
        .header("Cookie", &peer_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(fetched_from_hub.status(), reqwest::StatusCode::OK);
    assert_eq!(fetched_from_hub.text().await.unwrap(), "hub patch content\n");

    // 1b. Exercise real `phantom-server room fetch` CLI via PHANTOM_ROOM_TOKEN_FILE.
    let cli_tok_file = hub_dir.path().join("hub-bot.token");
    std::fs::write(&cli_tok_file, format!("{hub_agent_tok}\n")).unwrap();
    let cli_out = hub_dir.path().join("fetched-peer.patch");
    let cli_fetch = Command::new(env!("CARGO_BIN_EXE_phantom-server"))
        .args(["room", "fetch", "peer-box:peer-fix.patch", "--out"])
        .arg(&cli_out)
        .env_clear()
        .env("HOME", hub_dir.path())
        .env("PHANTOM_ROOM_URL", format!("http://{hub_addr}"))
        .env("PHANTOM_ROOM_TOKEN_FILE", &cli_tok_file)
        .output()
        .unwrap();
    assert!(
        cli_fetch.status.success(),
        "room fetch CLI failed: {}",
        String::from_utf8_lossy(&cli_fetch.stderr)
    );
    assert_eq!(std::fs::read_to_string(&cli_out).unwrap(), "peer patch content\n");

    let cli_tasks = Command::new(env!("CARGO_BIN_EXE_phantom-server"))
        .args(["room", "tasks", "--all"])
        .env_clear()
        .env("HOME", hub_dir.path())
        .env("PHANTOM_ROOM_URL", format!("http://{hub_addr}"))
        .env("PHANTOM_ROOM_TOKEN_FILE", &cli_tok_file)
        .output()
        .unwrap();
    assert!(
        cli_tasks.status.success(),
        "room tasks CLI failed: {}",
        String::from_utf8_lossy(&cli_tasks.stderr)
    );

    // Unauthenticated & traversal/secret paths rejected.
    assert_eq!(
        client
            .get(format!("http://{hub_addr}/api/room/ref?peer=peer-box&file=peer-fix.patch"))
            .send()
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        client
            .get(format!("http://{hub_addr}/api/room/ref?peer=peer-box&file=.env"))
            .bearer_auth(hub_agent_tok)
            .send()
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::BAD_REQUEST
    );

    // 2. Hub human assigns Room v2 task directly to `peer-box/agy` (resolved by HubRoomAuth!).
    let mut ws_req = format!("ws://{hub_addr}/room/client")
        .into_client_request()
        .unwrap();
    ws_req.headers_mut().insert("Cookie", hub_cookie.parse().unwrap());
    ws_req.headers_mut().insert("Host", hub_addr.to_string().parse().unwrap());
    ws_req.headers_mut().insert("Origin", format!("http://{hub_addr}").parse().unwrap());
    ws_req.headers_mut().insert("Sec-WebSocket-Protocol", "room.v2".parse().unwrap());
    let (mut ws, _) = connect_async(ws_req).await.unwrap();
    ws.send(Message::Text(
        json!({"v":2,"kind":"hello","room_id":"main","features":["task.v2","decision.v2"]})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let _ = read_v2_kind(&mut ws, "hello").await;
    ws.send(Message::Text(
        json!({
            "kind": "command",
            "command": {
                "v": 2, "room_id": "main", "task_id": "T-CROSS-PEER", "kind": "task.create",
                "request_id": "req-cp-1", "expected_version": 0,
                "data": {
                    "workspace_id": "ws-1", "goal": "Cross-peer MCP lifecycle",
                    "assignee": "peer-box/agy", "verifier": "hub-admin",
                    "scope": ["crates/phantom-server"], "acceptance": ["passes"]
                }
            }
        })
        .to_string()
        .into(),
    ))
    .await
    .unwrap();
    assert_eq!(read_v2_kind(&mut ws, "write_response").await["result"], "ok");

    // 3. Peer-bridged MCP call with valid peer proof + agent name succeeds; forged header fails 401.
    let forged = client
        .post(format!("http://{hub_addr}/mcp/room"))
        .header("x-room-peer-agent", "agy")
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"room_tasks","arguments":{}}}))
        .send()
        .await
        .unwrap();
    assert_eq!(forged.status(), reqwest::StatusCode::UNAUTHORIZED);

    for (id, tool, arguments) in [
        (2, "room_tasks", json!({})),
        (3, "room_update_task", json!({"task_id":"T-CROSS-PEER","action":"claim"})),
        (4, "room_update_task", json!({"task_id":"T-CROSS-PEER","action":"started","worktree_id":"wt-peer"})),
        (5, "room_update_task", json!({"task_id":"T-CROSS-PEER","action":"submitted","event_id":"sub-cp","changes":["peer"],"checks":["ok"]})),
    ] {
        let resp: Value = client
            .post(format!("http://{hub_addr}/mcp/room"))
            .header("x-room-peer-proof", &peer_token)
            .header("x-room-peer-agent", "agy")
            .json(&json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":tool,"arguments":arguments}}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(resp["result"]["isError"], false, "{tool}: {resp}");
        if tool == "room_tasks" {
            assert_eq!(resp["result"]["structuredContent"]["agentId"], "peer-box/agy");
            assert_eq!(resp["result"]["structuredContent"]["tasks"][0]["taskId"], "T-CROSS-PEER");
        }
    }

    // Revoking peer immediately cuts off peer-bridged MCP (401).
    let revoke = client
        .delete(format!("http://{hub_addr}/api/room/peers/{peer_id}"))
        .header("Cookie", &hub_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(revoke.status(), reqwest::StatusCode::OK);
    let after_revoke = client
        .post(format!("http://{hub_addr}/mcp/room"))
        .header("x-room-peer-proof", &peer_token)
        .header("x-room-peer-agent", "agy")
        .json(&json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"room_tasks","arguments":{}}}))
        .send()
        .await
        .unwrap();
    assert_eq!(after_revoke.status(), reqwest::StatusCode::UNAUTHORIZED);
}
