//! Thin Tauri command adapter over `phantom_core::lsp`.

use std::collections::HashMap;
use std::sync::Arc;

use phantom_core::lsp::{self, LspEventSink, SpawnLsp};
pub use phantom_core::lsp::{LspExit, LspState};
use phantom_core::workspace::{WorkspaceEnv, WorkspaceRegistry};
use tauri::ipc::{Channel, Response};

struct TauriLspSink {
    on_message: Channel<Response>,
    on_exit: Channel<LspExit>,
}

impl LspEventSink for TauriLspSink {
    fn on_message(&self, _id: u32, message: String) -> bool {
        self.on_message
            .send(Response::new(message.into_bytes()))
            .is_ok()
    }

    fn on_exit(&self, id: u32, exit: LspExit) {
        if self.on_exit.send(exit).is_err() {
            log::debug!("lsp id={id} exit send failed (channel closed)");
        }
    }
}

#[tauri::command]
pub fn lsp_host_pid() -> u32 {
    lsp::lsp_host_pid()
}

#[tauri::command]
pub async fn lsp_detect(command: String) -> Option<String> {
    tauri::async_runtime::spawn_blocking(move || lsp::lsp_detect(&command))
        .await
        .ok()
        .flatten()
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn lsp_spawn(
    state: tauri::State<'_, LspState>,
    registry: tauri::State<'_, WorkspaceRegistry>,
    command: String,
    args: Vec<String>,
    env: Option<HashMap<String, String>>,
    root: String,
    max_rss_mb: Option<u64>,
    workspace: Option<WorkspaceEnv>,
    on_message: Channel<Response>,
    on_exit: Channel<LspExit>,
) -> Result<u32, String> {
    let prepared = state.prepare_spawn(
        &registry,
        SpawnLsp {
            command,
            args,
            env,
            root,
            max_rss_mb,
            workspace,
        },
    )?;
    let sink: Arc<dyn LspEventSink> = Arc::new(TauriLspSink {
        on_message,
        on_exit,
    });
    let spawned = tauri::async_runtime::spawn_blocking(move || prepared.spawn(sink))
        .await
        .map_err(|e| e.to_string())??;
    Ok(state.register(spawned))
}

#[tauri::command]
pub async fn lsp_resolve_root(path: String, markers: Vec<String>) -> Option<String> {
    tauri::async_runtime::spawn_blocking(move || lsp::lsp_resolve_root(&path, &markers))
        .await
        .ok()
        .flatten()
}

// Async so a stalled server with a full stdin pipe blocks a worker
// thread, never the main thread.
#[tauri::command]
pub async fn lsp_send(
    state: tauri::State<'_, LspState>,
    id: u32,
    message: String,
) -> Result<(), String> {
    let session = state
        .get(id)
        .ok_or_else(|| format!("lsp_send: unknown id={id}"))?;
    tauri::async_runtime::spawn_blocking(move || session.write_message(&message))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn lsp_kill(state: tauri::State<'_, LspState>, id: u32) {
    state.kill(id);
}
