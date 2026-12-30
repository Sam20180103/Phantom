//! Authenticated WebSocket-to-TCP bridge for a loopback VNC server.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::AppState;

const PROBE_TIMEOUT: Duration = Duration::from_millis(500);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const TCP_READ_BUF: usize = 32 * 1024;

#[derive(Debug, Serialize)]
pub struct VncStatus {
    pub enabled: bool,
    pub target: Option<String>,
    pub reachable: bool,
    pub platform: &'static str,
    pub compositor: Option<&'static str>,
}

fn detect_compositor() -> Option<&'static str> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
        return Some("hyprland");
    }
    if std::env::var_os("SWAYSOCK").is_some() {
        return Some("sway");
    }
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        return Some("wayland");
    }
    if let Ok(os_release) = std::fs::read_to_string("/etc/os-release") {
        if os_release.to_ascii_lowercase().contains("omarchy") {
            return Some("hyprland");
        }
    }
    None
}

async fn probe_reachable(target: SocketAddr) -> bool {
    tokio::time::timeout(PROBE_TIMEOUT, TcpStream::connect(target))
        .await
        .ok()
        .and_then(Result::ok)
        .is_some()
}

pub async fn status(State(state): State<Arc<AppState>>) -> Json<VncStatus> {
    let target = state.config.vnc_target;
    let reachable = match target {
        Some(addr) => probe_reachable(addr).await,
        None => false,
    };
    Json(VncStatus {
        enabled: target.is_some(),
        target: target.map(|a| a.to_string()),
        reachable,
        platform: std::env::consts::OS,
        compositor: detect_compositor(),
    })
}

pub async fn ws_handler(
    ws: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
) -> Response {
    let Some(target) = state.config.vnc_target else {
        return (StatusCode::SERVICE_UNAVAILABLE, "VNC proxy is disabled").into_response();
    };
    let stream = match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(target)).await {
        Ok(Ok(stream)) => stream,
        Ok(Err(e)) => {
            log::debug!("vnc connect to {target} failed: {e}");
            return (
                StatusCode::BAD_GATEWAY,
                format!("VNC server at {target} is not reachable: {e}"),
            )
                .into_response();
        }
        Err(_) => {
            return (
                StatusCode::GATEWAY_TIMEOUT,
                format!("timed out connecting to VNC server at {target}"),
            )
                .into_response();
        }
    };
    let _ = stream.set_nodelay(true);
    // noVNC requests the "binary" WebSocket subprotocol during handshake.
    ws.protocols(["binary"])
        .on_upgrade(move |socket| bridge(socket, stream))
}

async fn bridge(socket: WebSocket, tcp: TcpStream) {
    let (mut ws_sink, mut ws_stream) = socket.split();
    let (mut tcp_read, mut tcp_write) = tcp.into_split();

    let ws_to_tcp = async {
        while let Some(item) = ws_stream.next().await {
            match item {
                Ok(Message::Binary(data)) => {
                    if tcp_write.write_all(&data).await.is_err() {
                        break;
                    }
                }
                Ok(Message::Close(_)) | Err(_) => break,
                Ok(Message::Ping(_) | Message::Pong(_) | Message::Text(_)) => {}
            }
        }
        let _ = tcp_write.shutdown().await;
    };

    let tcp_to_ws = async {
        let mut buf = vec![0u8; TCP_READ_BUF];
        loop {
            match tcp_read.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if ws_sink
                        .send(Message::Binary(buf[..n].to_vec().into()))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            }
        }
        let _ = ws_sink.send(Message::Close(None)).await;
    };

    tokio::select! {
        _ = ws_to_tcp => {}
        _ = tcp_to_ws => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn probe_detects_listening_and_closed_loopback_ports() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        assert!(probe_reachable(addr).await);
        drop(listener);
        assert!(!probe_reachable(addr).await);
    }
}
