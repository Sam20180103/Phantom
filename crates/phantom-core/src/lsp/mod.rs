//! Transport-agnostic Language Server Protocol process host.
//!
//! Manages language server process lifecycles, Content-Length JSON-RPC framing,
//! login-shell PATH resolution, workspace root discovery, and steady-state RSS
//! policing. Output and exit events leave through [`LspEventSink`].

pub mod env;
pub mod framing;
pub mod rss;
pub mod session;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, RwLock, Weak};

use crate::workspace::{authorize_spawn_cwd, WorkspaceEnv, WorkspaceRegistry};
use session::SessionMap;

pub use env::{resolve_binary, server_env_overlay};
pub use framing::{encode_frame, FrameDecoder, FramingError};
pub use rss::rss_bytes;
pub use session::{LspEventSink, LspExit, LspSession};

#[derive(Debug, Clone)]
pub struct SpawnLsp {
    pub command: String,
    pub args: Vec<String>,
    pub env: Option<HashMap<String, String>>,
    pub root: String,
    pub max_rss_mb: Option<u64>,
    pub workspace: Option<WorkspaceEnv>,
}

/// Validated, authorized spawn request ready to run on a blocking thread.
pub struct PreparedLspSpawn {
    id: u32,
    command: String,
    args: Vec<String>,
    extra_env: HashMap<String, String>,
    root: PathBuf,
    max_rss_mb: Option<u64>,
    sessions: Weak<SessionMap>,
}

impl PreparedLspSpawn {
    pub fn id(&self) -> u32 {
        self.id
    }

    pub fn spawn(self, sink: Arc<dyn LspEventSink>) -> Result<SpawnedLsp, String> {
        let binary = env::resolve_binary(&self.command)
            .ok_or_else(|| format!("lsp: binary not found: {}", self.command))?;
        let spawn_log = format!("cmd={} root={}", self.command, self.root.display());
        let session = session::spawn(
            self.id,
            &binary,
            &self.args,
            &self.extra_env,
            &self.root,
            self.max_rss_mb,
            self.sessions,
            sink,
        )?;
        Ok(SpawnedLsp {
            id: self.id,
            session,
            spawn_log,
            registered: false,
        })
    }
}

/// Newly spawned server awaiting registration in [`LspState`].
/// Dropping before registration kills the child so cancelled async spawns never leak.
pub struct SpawnedLsp {
    id: u32,
    session: Arc<LspSession>,
    spawn_log: String,
    registered: bool,
}

impl Drop for SpawnedLsp {
    fn drop(&mut self) {
        if !self.registered {
            self.session.kill();
        }
    }
}

pub struct LspState {
    sessions: Arc<SessionMap>,
    next_id: AtomicU32,
}

impl Default for LspState {
    fn default() -> Self {
        Self {
            sessions: Arc::new(RwLock::new(HashMap::new())),
            next_id: AtomicU32::new(1),
        }
    }
}

impl Drop for LspState {
    fn drop(&mut self) {
        self.kill_all();
    }
}

impl LspState {
    pub fn prepare_spawn(
        &self,
        registry: &WorkspaceRegistry,
        opts: SpawnLsp,
    ) -> Result<PreparedLspSpawn, String> {
        let workspace = WorkspaceEnv::from_option(opts.workspace);
        if workspace.is_wsl() {
            return Err("lsp: WSL workspaces are not supported yet".into());
        }
        let root = authorize_spawn_cwd(registry, Some(opts.root.as_str()), &workspace)?
            .ok_or("lsp: workspace root is required")?;
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        Ok(PreparedLspSpawn {
            id,
            command: opts.command,
            args: opts.args,
            extra_env: opts.env.unwrap_or_default(),
            root,
            max_rss_mb: opts.max_rss_mb,
            sessions: Arc::downgrade(&self.sessions),
        })
    }

    pub fn register(&self, mut spawned: SpawnedLsp) -> u32 {
        let id = spawned.id;
        let session = spawned.session.clone();
        spawned.registered = true;
        self.sessions
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, session.clone());
        // The server can die before this insert; the waiter's reap then ran
        // with the id absent. Re-check so a dead session is not stranded.
        if session.is_exited() {
            self.take(id);
        }
        log::info!("lsp spawned id={id} {}", spawned.spawn_log);
        id
    }

    pub fn spawn(
        &self,
        registry: &WorkspaceRegistry,
        opts: SpawnLsp,
        sink: Arc<dyn LspEventSink>,
    ) -> Result<u32, String> {
        let prepared = self.prepare_spawn(registry, opts)?;
        let spawned = prepared.spawn(sink)?;
        Ok(self.register(spawned))
    }

    pub fn get(&self, id: u32) -> Option<Arc<LspSession>> {
        self.sessions
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .cloned()
    }

    pub fn contains(&self, id: u32) -> bool {
        self.sessions
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&id)
    }

    pub fn take(&self, id: u32) -> Option<Arc<LspSession>> {
        self.sessions
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id)
    }

    pub fn send(&self, id: u32, message: &str) -> Result<(), String> {
        let session = self
            .get(id)
            .ok_or_else(|| format!("lsp_send: unknown id={id}"))?;
        session.write_message(message)
    }

    pub fn kill(&self, id: u32) -> bool {
        if let Some(session) = self.take(id) {
            session.kill();
            log::info!("lsp killed id={id}");
            true
        } else {
            false
        }
    }

    pub fn kill_all(&self) -> usize {
        let drained: Vec<Arc<LspSession>> = self
            .sessions
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .map(|(_, s)| s)
            .collect();
        let count = drained.len();
        for session in drained {
            session.kill();
        }
        count
    }
}

pub fn lsp_host_pid() -> u32 {
    std::process::id()
}

pub fn lsp_detect(command: &str) -> Option<String> {
    env::resolve_binary(command).map(|p| p.to_string_lossy().into_owned())
}

// Stops below the home directory: a stray ~/package.json must not make a
// server index the entire home dir.
pub fn lsp_resolve_root(path: &str, markers: &[String]) -> Option<String> {
    let home = dirs::home_dir();
    let start = PathBuf::from(path);
    let mut dir = if start.is_dir() {
        start.as_path()
    } else {
        start.parent()?
    };
    loop {
        if home.as_deref() == Some(dir) {
            return None;
        }
        if markers.iter().any(|m| dir.join(m).exists()) {
            return Some(dir.to_string_lossy().into_owned());
        }
        dir = dir.parent()?;
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    struct ChannelSink {
        messages: mpsc::Sender<(u32, String)>,
        exits: mpsc::Sender<(u32, LspExit)>,
    }

    impl LspEventSink for ChannelSink {
        fn on_message(&self, id: u32, message: String) -> bool {
            self.messages.send((id, message)).is_ok()
        }

        fn on_exit(&self, id: u32, exit: LspExit) {
            let _ = self.exits.send((id, exit));
        }
    }

    #[test]
    fn resolve_root_finds_nearest_marker() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join("proj");
        let nested = root.join("src").join("deep");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(root.join("Cargo.toml"), "").unwrap();
        std::fs::write(nested.join("main.rs"), "").unwrap();

        let found = lsp_resolve_root(
            nested.join("main.rs").to_str().unwrap(),
            &["Cargo.toml".to_string()],
        );
        assert_eq!(found, Some(root.to_string_lossy().into_owned()));
    }

    #[test]
    fn resolve_root_returns_none_without_marker() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let nested = tmp.path().join("a").join("b");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("f.rs"), "").unwrap();

        let found = lsp_resolve_root(
            nested.join("f.rs").to_str().unwrap(),
            &["Cargo.toml".to_string()],
        );
        assert_eq!(found, None);
    }

    #[test]
    fn resolve_root_stops_at_home() {
        let home = dirs::home_dir().expect("home");
        let found = lsp_resolve_root(
            home.join("somefile.ts").to_str().unwrap(),
            &["nonexistent-marker-xyz".to_string()],
        );
        assert_eq!(found, None);
    }

    #[test]
    fn spawn_rejects_unauthorized_root_and_wsl() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let registry = WorkspaceRegistry::default();
        let state = LspState::default();
        let (msg_tx, _) = mpsc::channel();
        let (exit_tx, _) = mpsc::channel();
        let sink: Arc<dyn LspEventSink> = Arc::new(ChannelSink {
            messages: msg_tx,
            exits: exit_tx,
        });

        let err = state
            .spawn(
                &registry,
                SpawnLsp {
                    command: "cat".into(),
                    args: vec![],
                    env: None,
                    root: tmp.path().to_string_lossy().into_owned(),
                    max_rss_mb: None,
                    workspace: None,
                },
                sink.clone(),
            )
            .unwrap_err();
        assert!(err.contains("outside"), "unexpected error: {err}");

        let wsl_err = state
            .spawn(
                &registry,
                SpawnLsp {
                    command: "cat".into(),
                    args: vec![],
                    env: None,
                    root: tmp.path().to_string_lossy().into_owned(),
                    max_rss_mb: None,
                    workspace: Some(WorkspaceEnv::Wsl {
                        distro: "Ubuntu".into(),
                    }),
                },
                sink,
            )
            .unwrap_err();
        assert!(wsl_err.contains("WSL"), "unexpected error: {wsl_err}");
    }

    #[test]
    fn spawn_roundtrips_framed_messages_and_reaps_on_kill() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let registry = WorkspaceRegistry::default();
        registry.authorize(tmp.path()).unwrap();
        let state = LspState::default();
        let (msg_tx, msg_rx) = mpsc::channel();
        let (exit_tx, exit_rx) = mpsc::channel();
        let sink: Arc<dyn LspEventSink> = Arc::new(ChannelSink {
            messages: msg_tx,
            exits: exit_tx,
        });

        let id = state
            .spawn(
                &registry,
                SpawnLsp {
                    command: "cat".into(),
                    args: vec![],
                    env: None,
                    root: tmp.path().to_string_lossy().into_owned(),
                    max_rss_mb: None,
                    workspace: None,
                },
                sink,
            )
            .expect("spawn cat");
        assert!(state.contains(id));

        let payload = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
        state.send(id, payload).expect("send");
        let (got_id, got_msg) = msg_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("echoed message");
        assert_eq!(got_id, id);
        assert_eq!(got_msg, payload);

        assert!(state.kill(id));
        assert!(!state.contains(id));
        let (exit_id, _exit) = exit_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("exit event");
        assert_eq!(exit_id, id);
    }

    #[test]
    fn natural_exit_reaps_session_and_captures_stderr_tail() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let registry = WorkspaceRegistry::default();
        registry.authorize(tmp.path()).unwrap();
        let state = LspState::default();
        let (msg_tx, _) = mpsc::channel();
        let (exit_tx, exit_rx) = mpsc::channel();
        let sink: Arc<dyn LspEventSink> = Arc::new(ChannelSink {
            messages: msg_tx,
            exits: exit_tx,
        });

        let id = state
            .spawn(
                &registry,
                SpawnLsp {
                    command: "sh".into(),
                    args: vec!["-c".into(), "echo boom >&2; exit 42".into()],
                    env: None,
                    root: tmp.path().to_string_lossy().into_owned(),
                    max_rss_mb: None,
                    workspace: None,
                },
                sink,
            )
            .expect("spawn sh");

        let (exit_id, exit) = exit_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("exit event");
        assert_eq!(exit_id, id);
        assert_eq!(exit.code, Some(42));
        assert!(exit.stderr_tail.contains("boom"), "stderr: {}", exit.stderr_tail);
        assert!(!state.contains(id), "exited session must be reaped");
    }
}
