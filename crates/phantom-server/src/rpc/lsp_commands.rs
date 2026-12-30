//! WebSocket RPC dispatch and per-connection lifecycle scope for `phantom_core::lsp`.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use phantom_core::lsp::{self, LspEventSink, LspExit, LspState, SpawnLsp};
use phantom_core::workspace::{WorkspaceEnv, WorkspaceRegistry};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::mpsc;

use crate::runtime::session::Outbound;

const LSP_MESSAGE_EVENT: &str = "lsp:message";
const LSP_EXIT_EVENT: &str = "lsp:exit";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DetectArgs {
    command: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResolveRootArgs {
    path: String,
    markers: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SpawnArgs {
    command: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: Option<HashMap<String, String>>,
    root: String,
    #[serde(default)]
    max_rss_mb: Option<u64>,
    #[serde(default)]
    workspace: Option<WorkspaceEnv>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SendArgs {
    id: u32,
    message: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct KillArgs {
    id: u32,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LspExitPayload {
    id: u32,
    #[serde(flatten)]
    exit: LspExit,
}

/// Tracks LSP sessions spawned by a single WebSocket connection so disconnect
/// cleans up only that client's servers and clients cannot interfere with each
/// other's sessions.
pub struct LspScope {
    state: Arc<LspState>,
    tx: mpsc::UnboundedSender<Outbound>,
    owned: Arc<Mutex<HashSet<u32>>>,
    closed: AtomicBool,
}

impl LspScope {
    pub fn new(state: Arc<LspState>, tx: mpsc::UnboundedSender<Outbound>) -> Self {
        Self {
            state,
            tx,
            owned: Arc::new(Mutex::new(HashSet::new())),
            closed: AtomicBool::new(false),
        }
    }

    pub fn kill_all(&self) -> usize {
        self.closed.store(true, Ordering::Release);
        let ids: Vec<u32> = self
            .owned
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .collect();
        let mut killed = 0;
        for id in ids {
            if self.state.kill(id) {
                killed += 1;
            }
        }
        killed
    }

    fn owns(&self, id: u32) -> bool {
        self.owned
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&id)
    }

    fn take_owned(&self, id: u32) -> bool {
        self.owned
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id)
    }
}

impl Drop for LspScope {
    fn drop(&mut self) {
        self.kill_all();
    }
}

struct WsLspSink {
    tx: mpsc::UnboundedSender<Outbound>,
    owned: Arc<Mutex<HashSet<u32>>>,
}

impl WsLspSink {
    fn emit(&self, event: &str, payload: Value) -> bool {
        let frame = serde_json::json!({
            "type": "event",
            "event": event,
            "payload": payload,
        });
        match serde_json::to_string(&frame) {
            Ok(text) => self.tx.send(Outbound::Text(text)).is_ok(),
            Err(e) => {
                log::error!("serializing {event} failed: {e}");
                false
            }
        }
    }
}

impl LspEventSink for WsLspSink {
    fn on_message(&self, id: u32, message: String) -> bool {
        self.emit(
            LSP_MESSAGE_EVENT,
            serde_json::json!({ "id": id, "message": message }),
        )
    }

    fn on_exit(&self, id: u32, exit: LspExit) {
        self.owned
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
        let payload = serde_json::to_value(LspExitPayload { id, exit })
            .unwrap_or_else(|_| serde_json::json!({ "id": id }));
        let _ = self.emit(LSP_EXIT_EVENT, payload);
    }
}

pub async fn dispatch(
    cmd: &str,
    args: Value,
    scope: &Arc<LspScope>,
    registry: &WorkspaceRegistry,
) -> Option<Result<Value, String>> {
    Some(match cmd {
        "lsp_host_pid" => Ok(serde_json::json!(lsp::lsp_host_pid())),
        "lsp_detect" => match parse::<DetectArgs>(args) {
            Ok(a) => match tokio::task::spawn_blocking(move || lsp::lsp_detect(&a.command)).await {
                Ok(path) => Ok(serde_json::json!(path)),
                Err(e) => Err(e.to_string()),
            },
            Err(e) => Err(e),
        },
        "lsp_resolve_root" => match parse::<ResolveRootArgs>(args) {
            Ok(a) => match tokio::task::spawn_blocking(move || {
                lsp::lsp_resolve_root(&a.path, &a.markers)
            })
            .await
            {
                Ok(root) => Ok(serde_json::json!(root)),
                Err(e) => Err(e.to_string()),
            },
            Err(e) => Err(e),
        },
        "lsp_spawn" => match parse::<SpawnArgs>(args) {
            Ok(a) => spawn(scope, registry, a).await.map(|id| serde_json::json!(id)),
            Err(e) => Err(e),
        },
        "lsp_send" => match parse::<SendArgs>(args) {
            Ok(a) => send(scope, a).await.map(|()| Value::Null),
            Err(e) => Err(e),
        },
        "lsp_kill" => match parse::<KillArgs>(args) {
            Ok(a) => {
                if scope.take_owned(a.id) {
                    scope.state.kill(a.id);
                }
                Ok(Value::Null)
            }
            Err(e) => Err(e),
        },
        _ => return None,
    })
}

async fn spawn(
    scope: &Arc<LspScope>,
    registry: &WorkspaceRegistry,
    args: SpawnArgs,
) -> Result<u32, String> {
    if scope.closed.load(Ordering::Acquire) {
        return Err("lsp: connection closed".into());
    }
    let prepared = scope.state.prepare_spawn(
        registry,
        SpawnLsp {
            command: args.command,
            args: args.args,
            env: args.env,
            root: args.root,
            max_rss_mb: args.max_rss_mb,
            workspace: args.workspace,
        },
    )?;
    let id = prepared.id();
    {
        let mut owned = scope.owned.lock().unwrap_or_else(|e| e.into_inner());
        if scope.closed.load(Ordering::Acquire) {
            return Err("lsp: connection closed".into());
        }
        owned.insert(id);
    }

    let sink: Arc<dyn LspEventSink> = Arc::new(WsLspSink {
        tx: scope.tx.clone(),
        owned: scope.owned.clone(),
    });
    let spawned = match tokio::task::spawn_blocking(move || prepared.spawn(sink)).await {
        Ok(Ok(spawned)) => spawned,
        Ok(Err(e)) => {
            scope.take_owned(id);
            return Err(e);
        }
        Err(e) => {
            scope.take_owned(id);
            return Err(e.to_string());
        }
    };

    if scope.closed.load(Ordering::Acquire) {
        scope.take_owned(id);
        drop(spawned);
        return Err("lsp: connection closed".into());
    }

    let registered_id = scope.state.register(spawned);
    if scope.closed.load(Ordering::Acquire) {
        scope.take_owned(registered_id);
        scope.state.kill(registered_id);
        return Err("lsp: connection closed".into());
    }
    if !scope.state.contains(registered_id) {
        scope.take_owned(registered_id);
    }
    Ok(registered_id)
}

async fn send(scope: &Arc<LspScope>, args: SendArgs) -> Result<(), String> {
    if !scope.owns(args.id) {
        return Err(format!("lsp_send: unknown id={}", args.id));
    }
    let session = scope
        .state
        .get(args.id)
        .ok_or_else(|| format!("lsp_send: unknown id={}", args.id))?;
    let message = args.message;
    tokio::task::spawn_blocking(move || session.write_message(&message))
        .await
        .map_err(|e| e.to_string())?
}

fn parse<T: serde::de::DeserializeOwned>(args: Value) -> Result<T, String> {
    serde_json::from_value(args).map_err(|e| format!("bad arguments: {e}"))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::Duration;

    async fn next_event(rx: &mut mpsc::UnboundedReceiver<Outbound>) -> Value {
        let out = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("timed out waiting for event")
            .expect("channel closed");
        match out {
            Outbound::Text(text) => serde_json::from_str(&text).expect("valid json"),
            _ => panic!("expected text frame"),
        }
    }

    #[test]
    fn spawn_args_parse_camel_case_fields() {
        let parsed: SpawnArgs = parse(serde_json::json!({
            "command": "rust-analyzer",
            "args": ["--log-file", "/tmp/ra.log"],
            "env": { "RUST_LOG": "info" },
            "root": "/workspace",
            "maxRssMb": 2048,
            "onMessage": {},
            "onExit": {},
        }))
        .expect("camelCase spawn args parse");
        assert_eq!(parsed.command, "rust-analyzer");
        assert_eq!(parsed.args, vec!["--log-file", "/tmp/ra.log"]);
        assert_eq!(parsed.max_rss_mb, Some(2048));
        assert_eq!(parsed.env.unwrap().get("RUST_LOG").map(String::as_str), Some("info"));
    }

    #[tokio::test]
    async fn dispatch_handles_host_pid_detect_and_resolve_root() {
        let state = Arc::new(LspState::default());
        let (tx, _rx) = mpsc::unbounded_channel();
        let scope = Arc::new(LspScope::new(state, tx));
        let registry = WorkspaceRegistry::default();

        let pid = dispatch("lsp_host_pid", serde_json::json!({}), &scope, &registry)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(pid, serde_json::json!(std::process::id()));

        let detected = dispatch(
            "lsp_detect",
            serde_json::json!({ "command": "sh" }),
            &scope,
            &registry,
        )
        .await
        .unwrap()
        .unwrap();
        assert!(detected.as_str().is_some());

        let tmp = tempfile::tempdir().unwrap();
        let nested = tmp.path().join("pkg").join("src");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(tmp.path().join("pkg").join("Cargo.toml"), "").unwrap();
        std::fs::write(nested.join("lib.rs"), "").unwrap();

        let root = dispatch(
            "lsp_resolve_root",
            serde_json::json!({
                "path": nested.join("lib.rs").to_string_lossy(),
                "markers": ["Cargo.toml"],
            }),
            &scope,
            &registry,
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            root.as_str(),
            Some(tmp.path().join("pkg").to_string_lossy().as_ref())
        );

        assert!(dispatch("not_an_lsp_cmd", serde_json::json!({}), &scope, &registry)
            .await
            .is_none());
    }

    #[tokio::test]
    async fn spawn_send_emit_and_isolate_across_connections() {
        let tmp = tempfile::tempdir().unwrap();
        let registry = WorkspaceRegistry::default();
        registry.authorize(tmp.path()).unwrap();

        let shared_state = Arc::new(LspState::default());
        let (tx_a, mut rx_a) = mpsc::unbounded_channel();
        let (tx_b, _rx_b) = mpsc::unbounded_channel();
        let scope_a = Arc::new(LspScope::new(shared_state.clone(), tx_a));
        let scope_b = Arc::new(LspScope::new(shared_state.clone(), tx_b));

        let id = dispatch(
            "lsp_spawn",
            serde_json::json!({
                "command": "cat",
                "args": [],
                "root": tmp.path().to_string_lossy(),
            }),
            &scope_a,
            &registry,
        )
        .await
        .unwrap()
        .unwrap()
        .as_u64()
        .unwrap() as u32;

        // Connection B must not be able to write to or kill connection A's session.
        let cross_send = dispatch(
            "lsp_send",
            serde_json::json!({ "id": id, "message": "{}" }),
            &scope_b,
            &registry,
        )
        .await
        .unwrap();
        assert!(cross_send.is_err());

        dispatch(
            "lsp_kill",
            serde_json::json!({ "id": id }),
            &scope_b,
            &registry,
        )
        .await
        .unwrap()
        .unwrap();
        assert!(shared_state.contains(id));

        // Connection A round-trips a JSON-RPC payload and receives lsp:message.
        let payload = r#"{"jsonrpc":"2.0","id":7,"method":"ping"}"#;
        dispatch(
            "lsp_send",
            serde_json::json!({ "id": id, "message": payload }),
            &scope_a,
            &registry,
        )
        .await
        .unwrap()
        .unwrap();

        let msg_ev = next_event(&mut rx_a).await;
        assert_eq!(msg_ev["type"], "event");
        assert_eq!(msg_ev["event"], LSP_MESSAGE_EVENT);
        assert_eq!(msg_ev["payload"]["id"], id);
        assert_eq!(msg_ev["payload"]["message"], payload);

        // Closing connection A kills its session and emits lsp:exit.
        assert_eq!(scope_a.kill_all(), 1);
        assert!(!shared_state.contains(id));

        let exit_ev = next_event(&mut rx_a).await;
        assert_eq!(exit_ev["type"], "event");
        assert_eq!(exit_ev["event"], LSP_EXIT_EVENT);
        assert_eq!(exit_ev["payload"]["id"], id);
    }
}
