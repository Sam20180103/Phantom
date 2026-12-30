//! End-to-end integration tests for Phases A1, A2, A3, and B1:
//! - A1: Hub mode enables embedded Room v2 by default without PHANTOM_ROOM_V2_CONFIG.
//! - A2: Browser session Cookie preauth for Room v2 + CSWSH Origin enforcement.
//! - A3: Device pairing, pair-code, rate limiting, Device Token in v1 + v2,
//!   Device Token denied on /ws & /files, immediate WS kick on revoke.
//! - B1: Multi-user invite flow, room-only role denied on /ws & /files, real
//!   usernames in Room v1 & v2.

use std::net::TcpListener;
use std::process::{Child, Command};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;

struct Gateway(Child);
impl Drop for Gateway {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

async fn spawn_hub(tmp: &tempfile::TempDir) -> (Gateway, std::net::SocketAddr) {
    let path = tmp.path();
    let config = path.join("config.yaml");
    let auth_db = path.join("auth.db");
    let v2_dir = path.join("room-v2");
    let addr = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    // Deliberately omit PHANTOM_ROOM_V2_CONFIG and room.v2.enabled to verify A1 default.
    std::fs::write(
        &config,
        format!(
            "bind-addr: {addr}\nauth: password\nusername: sam\npassword: admin-secret-123\nroom:\n  name: main\n  peer: test-hub\n  v2:\n    data-dir: {}\n",
            v2_dir.display()
        ),
    )
    .unwrap();

    let mut child = Gateway(
        Command::new(env!("CARGO_BIN_EXE_phantom-server"))
            .env_clear()
            .env("HOME", path)
            .env("XDG_CONFIG_HOME", path)
            .env("XDG_DATA_HOME", path)
            .env("PHANTOM_CONFIG", &config)
            .env("PHANTOM_AUTH_DB", &auth_db)
            .current_dir(path)
            .spawn()
            .unwrap(),
    );

    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let health_url = format!("http://{addr}/healthz");
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(resp) = client.get(&health_url).send().await {
                if resp.status().is_success() {
                    return;
                }
            }
            assert!(
                child.0.try_wait().unwrap().is_none(),
                "phantom-server exited unexpectedly during startup"
            );
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("server failed to become healthy");

    (child, addr)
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
    let set_cookie = resp
        .headers()
        .get(reqwest::header::SET_COOKIE)
        .expect("Set-Cookie header")
        .to_str()
        .unwrap()
        .to_string();
    assert!(set_cookie.contains("HttpOnly"));
    assert!(set_cookie.contains("SameSite=Lax"));
    set_cookie
        .split(';')
        .next()
        .expect("cookie pair")
        .to_string()
}

#[tokio::test]
async fn a1_a2_a3_b1_end_to_end_auth_and_isolation() {
    let tmp = tempfile::tempdir().unwrap();
    let (_server, addr) = spawn_hub(&tmp).await;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    // A1: GET /api/room/info reports v2Enabled: true by default without PHANTOM_ROOM_V2_CONFIG.
    let info: Value = client
        .get(format!("http://{addr}/api/room/info"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(info["room"], "main");
    assert_eq!(info["peer"], "test-hub");
    assert_eq!(info["v2Enabled"], true);
    assert_eq!(info["hasCa"], false);

    // Login as seeded admin `sam`.
    let sam_cookie = login_cookie(&client, addr, "sam", "admin-secret-123").await;

    // GET /api/auth/me reports authenticated session.
    let me: Value = client
        .get(format!("http://{addr}/api/auth/me"))
        .header("Cookie", &sam_cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(me["authenticated"], true);
    assert_eq!(me["username"], "sam");
    assert_eq!(me["role"], "admin");
    assert_eq!(me["authType"], "session");

    // A2: Same-origin Cookie preauth succeeds on Room v2 with empty token.
    let ws_url = format!("ws://{addr}/room/client");
    {
        let mut req = ws_url.as_str().into_client_request().unwrap();
        req.headers_mut()
            .insert("Sec-WebSocket-Protocol", "room.v2".parse().unwrap());
        req.headers_mut()
            .insert("Cookie", sam_cookie.parse().unwrap());
        req.headers_mut()
            .insert("Origin", format!("http://{addr}").parse().unwrap());
        let (mut v2, _) = connect_async(req).await.unwrap();
        v2.send(Message::Text(
            json!({"v":2,"kind":"hello","room_id":"main","features":["task.v2"],"token":""})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
        let reply: Value =
            serde_json::from_str(v2.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
        assert_eq!(reply["kind"], "hello");
        assert_eq!(reply["principal"]["principal_id"], "sam");
        assert_eq!(reply["principal"]["kind"], "human");
    }

    // A2 CSWSH: Cross-origin Origin header MUST be rejected for Cookie preauth.
    {
        let mut req = ws_url.as_str().into_client_request().unwrap();
        req.headers_mut()
            .insert("Sec-WebSocket-Protocol", "room.v2".parse().unwrap());
        req.headers_mut()
            .insert("Cookie", sam_cookie.parse().unwrap());
        req.headers_mut()
            .insert("Origin", "http://evil.example".parse().unwrap());
        let (mut v2, _) = connect_async(req).await.unwrap();
        v2.send(Message::Text(
            json!({"v":2,"kind":"hello","room_id":"main","features":["task.v2"],"token":""})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
        let next = tokio::time::timeout(Duration::from_secs(3), v2.next())
            .await
            .unwrap();
        assert!(
            !matches!(next, Some(Ok(Message::Text(ref t))) if t.contains("\"principal\"")),
            "cross-origin cookie preauth must be rejected"
        );
    }

    // A3: Generate a one-time pair code and pair a desktop device.
    let pair_code_resp: Value = client
        .post(format!("http://{addr}/api/room/pair-code"))
        .header("Cookie", &sam_cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let code = pair_code_resp["code"].as_str().unwrap();
    assert!(pair_code_resp["pairString"]
        .as_str()
        .unwrap()
        .starts_with("phantom-pair://"));

    let pair_resp: Value = client
        .post(format!("http://{addr}/api/room/pair"))
        .json(&json!({
            "pairCode": code,
            "deviceName": "Sam-MacBook"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let device_id = pair_resp["deviceId"].as_str().unwrap().to_string();
    let device_token = pair_resp["deviceToken"].as_str().unwrap().to_string();
    assert_eq!(pair_resp["user"], "sam");
    assert_eq!(pair_resp["role"], "admin");
    assert_eq!(pair_resp["v2Enabled"], true);

    // A3 Security redline: Device Token MUST be rejected (401) on /ws and /files.
    let ws_denied = client
        .get(format!("http://{addr}/ws"))
        .header("Authorization", format!("Bearer {device_token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(ws_denied.status(), reqwest::StatusCode::UNAUTHORIZED);

    let files_denied = client
        .get(format!("http://{addr}/files?path=/etc/hosts"))
        .header("Authorization", format!("Bearer {device_token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(files_denied.status(), reqwest::StatusCode::UNAUTHORIZED);

    // A3: Single Device Token authenticates BOTH Room v1 (as sam) and Room v2 (as sam).
    let (mut v1_ws, _) = connect_async(&ws_url).await.unwrap();
    v1_ws
        .send(Message::Text(
            json!({"type":"auth","token":device_token}).to_string().into(),
        ))
        .await
        .unwrap();
    let ready: Value =
        serde_json::from_str(v1_ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
    assert_eq!(ready["type"], "ready");

    v1_ws
        .send(Message::Text(
            json!({"type":"invoke","req":1,"cmd":"room_post","args":{"text":"hello from device"}})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    loop {
        let frame: Value =
            serde_json::from_str(v1_ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
        if frame["type"] == "result" {
            assert_eq!(frame["ok"]["from"]["peer"], "sam");
            assert!(frame["ok"]["from"]["agent"].is_null());
            break;
        }
    }

    let mut v2_req = ws_url.as_str().into_client_request().unwrap();
    v2_req
        .headers_mut()
        .insert("Sec-WebSocket-Protocol", "room.v2".parse().unwrap());
    let (mut v2_ws, _) = connect_async(v2_req).await.unwrap();
    v2_ws
        .send(Message::Text(
            json!({"v":2,"kind":"hello","room_id":"main","features":["task.v2"],"token":device_token})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    let hello_ok: Value =
        serde_json::from_str(v2_ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
    assert_eq!(hello_ok["kind"], "hello");
    assert_eq!(hello_ok["principal"]["principal_id"], "sam");

    // A3: Revoking the device immediately kicks BOTH active Room v1 and Room v2 WebSockets.
    let del_resp = client
        .delete(format!("http://{addr}/api/room/devices/{device_id}"))
        .header("Cookie", &sam_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(del_resp.status(), reqwest::StatusCode::OK);

    let v1_closed = tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(msg) = v1_ws.next().await {
            if matches!(msg, Ok(Message::Close(_)) | Err(_)) {
                return true;
            }
        }
        true
    })
    .await
    .expect("v1 websocket should close immediately on device revoke");
    assert!(v1_closed);

    let v2_closed = tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(msg) = v2_ws.next().await {
            if matches!(msg, Ok(Message::Close(_)) | Err(_)) {
                return true;
            }
        }
        true
    })
    .await
    .expect("v2 websocket should close immediately on device revoke");
    assert!(v2_closed);

    // B1: Admin creates a `room-only` invite; Alice accepts it; Alice is denied on /ws & /files
    // with 403 Forbidden, while allowed in Room as real user `alice`.
    let inv_resp: Value = client
        .post(format!("http://{addr}/api/invites"))
        .header("Cookie", &sam_cookie)
        .json(&json!({ "role": "room-only" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let inv_code = inv_resp["code"].as_str().unwrap();

    // GET /invite/{code} supports JSON and HTML.
    let inv_json: Value = client
        .get(format!("http://{addr}/invite/{inv_code}"))
        .header("Accept", "application/json")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(inv_json["valid"], true);
    assert_eq!(inv_json["invite"]["role"], "room-only");

    let inv_html = client
        .get(format!("http://{addr}/invite/{inv_code}"))
        .header("Accept", "text/html")
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(inv_html.contains("Create account"));

    let accept_resp = client
        .post(format!("http://{addr}/api/invites/accept"))
        .json(&json!({
            "code": inv_code,
            "username": "alice",
            "displayName": "Alice",
            "password": "alice-password-1"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(accept_resp.status(), reqwest::StatusCode::CREATED);

    let alice_cookie = login_cookie(&client, addr, "alice", "alice-password-1").await;

    // B1 Security redline: room-only user MUST receive 403 Forbidden on /ws and /files.
    let alice_ws = client
        .get(format!("http://{addr}/ws"))
        .header("Cookie", &alice_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(alice_ws.status(), reqwest::StatusCode::FORBIDDEN);

    let alice_files = client
        .get(format!("http://{addr}/files?path=/etc/hosts"))
        .header("Cookie", &alice_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(alice_files.status(), reqwest::StatusCode::FORBIDDEN);

    // B1: room-only user hitting `/` redirects to `/room`, and `/room` serves
    // the React `room.html` when authenticated (falling back to `page.html` when unauthenticated).
    let dist_dir = tmp.path().join("dist");
    std::fs::create_dir_all(&dist_dir).unwrap();
    std::fs::write(
        dist_dir.join("room.html"),
        "<!doctype html><div id=\"room-root\"></div>",
    )
    .unwrap();

    let alice_root = client
        .get(format!("http://{addr}/"))
        .header("Cookie", &alice_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(alice_root.status(), reqwest::StatusCode::SEE_OTHER);
    assert_eq!(
        alice_root
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/room")
    );

    let alice_room_page = client
        .get(format!("http://{addr}/room"))
        .header("Cookie", &alice_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(alice_room_page.status(), reqwest::StatusCode::OK);
    assert!(alice_room_page.text().await.unwrap().contains("room-root"));

    let unauth_room_page = client
        .get(format!("http://{addr}/room"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth_room_page.status(), reqwest::StatusCode::OK);
    assert!(unauth_room_page.text().await.unwrap().contains("Join the room"));

    // B1: Alice connects to Room v2 via same-origin Cookie preauth as `alice`.
    let mut alice_v2_req = ws_url.as_str().into_client_request().unwrap();
    alice_v2_req
        .headers_mut()
        .insert("Sec-WebSocket-Protocol", "room.v2".parse().unwrap());
    alice_v2_req
        .headers_mut()
        .insert("Cookie", alice_cookie.parse().unwrap());
    alice_v2_req
        .headers_mut()
        .insert("Origin", format!("http://{addr}").parse().unwrap());
    let (mut alice_v2, _) = connect_async(alice_v2_req).await.unwrap();
    alice_v2
        .send(Message::Text(
            json!({"v":2,"kind":"hello","room_id":"main","features":["task.v2"],"token":"__session__"})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    let alice_hello: Value =
        serde_json::from_str(alice_v2.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
    assert_eq!(alice_hello["kind"], "hello");
    assert_eq!(alice_hello["principal"]["principal_id"], "alice");

    // B1: POST /api/auth/logout revokes alice's session cookie.
    let logout_resp = client
        .post(format!("http://{addr}/api/auth/logout"))
        .header("Cookie", &alice_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(logout_resp.status(), reqwest::StatusCode::OK);
    let me_after: Value = client
        .get(format!("http://{addr}/api/auth/me"))
        .header("Cookie", &alice_cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(me_after["authenticated"], false);

    // A3 Rate limiting: 5 attempts per minute per IP on /api/room/pair (we already made 1 above).
    let mut saw_429 = false;
    for _ in 0..6 {
        let r = client
            .post(format!("http://{addr}/api/room/pair"))
            .json(&json!({
                "username": "sam",
                "password": "wrong-password",
                "deviceName": "Brute"
            }))
            .send()
            .await
            .unwrap();
        if r.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
            saw_429 = true;
            break;
        }
    }
    assert!(saw_429, "expected 429 Too Many Requests on /api/room/pair rate limit");
}

#[cfg(unix)]
#[tokio::test]
async fn ws_managed_agents_and_local_detect_work_in_local_pty_mode() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let local_bin = tmp.path().join(".local/bin");
    std::fs::create_dir_all(&local_bin).unwrap();
    let agy_bin = local_bin.join("agy");
    std::fs::write(&agy_bin, "#!/bin/sh\nexit 0\n").unwrap();
    let mut perms = std::fs::metadata(&agy_bin).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&agy_bin, perms).unwrap();

    let (_server, addr) = spawn_hub(&tmp).await;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let cookie = login_cookie(&client, addr, "sam", "admin-secret-123").await;

    let mut req = format!("ws://{addr}/ws").into_client_request().unwrap();
    req.headers_mut()
        .insert("Cookie", cookie.parse().unwrap());
    req.headers_mut()
        .insert("Origin", format!("http://{addr}").parse().unwrap());
    let (mut ws, _) = connect_async(req).await.unwrap();

    async fn ws_invoke(
        ws: &mut tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        id: u64,
        cmd: &str,
        args: Value,
    ) -> Value {
        ws.send(Message::Text(
            json!({ "type": "invoke", "req": id, "cmd": cmd, "args": args })
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
        loop {
            let msg = ws.next().await.unwrap().unwrap();
            if let Message::Text(text) = msg {
                let parsed: Value = serde_json::from_str(&text).unwrap();
                if parsed["type"] == "result" && parsed["req"] == id {
                    return parsed;
                }
            }
        }
    }

    let detect = ws_invoke(&mut ws, 1, "agent_detect_local", json!({})).await;
    let tools = detect["ok"].as_array().expect("detected tool list");
    let agy = tools
        .iter()
        .find(|t| t["id"] == "agy")
        .expect("agy tool entry");
    assert_eq!(agy["installed"], Value::Bool(true));
    let expected_bin = phantom_core::path::to_canon(&agy_bin);
    assert_eq!(agy["binaryPath"].as_str(), Some(expected_bin.as_str()));

    let root = tmp.path().to_string_lossy().to_string();
    let auth = ws_invoke(&mut ws, 2, "workspace_authorize", json!({ "path": root })).await;
    assert!(auth["ok"].is_string(), "workspace_authorize failed: {auth}");

    let upserted = ws_invoke(
        &mut ws,
        3,
        "agent_upsert",
        json!({
            "cwd": root,
            "name": "agy",
            "cmd": "agy",
            "role": "Frontend",
            "visibility": "team"
        }),
    )
    .await;
    assert_eq!(upserted["ok"]["name"], "agy");
    assert_eq!(upserted["ok"]["cmd"], "agy");

    let listed = ws_invoke(&mut ws, 4, "agent_list", json!({ "cwd": root })).await;
    let items = listed["ok"].as_array().expect("agent_list array");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["name"], "agy");
    assert_eq!(items[0]["running"], Value::Bool(false));

    let ensure = ws_invoke(
        &mut ws,
        5,
        "agent_ensure",
        json!({ "name": "agy", "cols": 80, "rows": 24, "cwd": root }),
    )
    .await;
    let ensure_err = ensure["err"].as_str().expect("local backend error");
    assert!(
        ensure_err.contains("pty-backend: rmux"),
        "expected actionable rmux hint, got: {ensure_err}"
    );

    let removed = ws_invoke(
        &mut ws,
        6,
        "agent_remove",
        json!({ "cwd": root, "name": "agy" }),
    )
    .await;
    assert_eq!(removed["ok"]["removed"], Value::Bool(true));

    let after = ws_invoke(&mut ws, 7, "agent_list", json!({ "cwd": root })).await;
    assert_eq!(after["ok"].as_array().unwrap().len(), 0);
}
