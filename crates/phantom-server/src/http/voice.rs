//! Reverse proxy from `phantom-server` (behind `require_auth`) to the local
//! `phantom-jev` voice sidecar (`127.0.0.1:8101` by default).

use std::sync::OnceLock;
use std::time::Duration;

use axum::body::Bytes;
use axum::http::header::{HeaderMap, HeaderValue, CONTENT_TYPE};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

pub const MAX_AUDIO_BYTES: usize = 8 * 1024 * 1024;

fn sidecar_base() -> String {
    std::env::var("PHANTOM_JEV_URL")
        .unwrap_or_else(|_| "http://127.0.0.1:8101".to_string())
        .trim_end_matches('/')
        .to_string()
}

fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .expect("reqwest client")
    })
}

async fn forward(
    method: reqwest::Method,
    path: &str,
    content_type: Option<&HeaderValue>,
    body: Option<Bytes>,
) -> Response {
    let url = format!("{}{}", sidecar_base(), path);
    let mut req = client().request(method, &url);
    if let Some(ct) = content_type {
        if let Ok(s) = ct.to_str() {
            req = req.header("Content-Type", s);
        }
    }
    if let Some(b) = body {
        req = req.body(b);
    }

    match req.send().await {
        Ok(resp) => {
            let status = StatusCode::from_u16(resp.status().as_u16())
                .unwrap_or(StatusCode::BAD_GATEWAY);
            let ct = resp
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("application/json; charset=utf-8")
                .to_string();
            let bytes = resp.bytes().await.unwrap_or_default();
            (
                status,
                [(
                    CONTENT_TYPE,
                    HeaderValue::from_str(&ct)
                        .unwrap_or_else(|_| HeaderValue::from_static("application/json")),
                )],
                bytes,
            )
                .into_response()
        }
        Err(err) => {
            log::warn!("voice sidecar proxy {path} failed: {err}");
            let payload = serde_json::json!({
                "error": "voice sidecar unavailable",
                "detail": err.to_string(),
            });
            (StatusCode::SERVICE_UNAVAILABLE, axum::Json(payload)).into_response()
        }
    }
}

pub async fn health() -> Response {
    forward(reqwest::Method::GET, "/v1/voice/health", None, None).await
}

pub async fn act(headers: HeaderMap, body: Bytes) -> Response {
    forward(
        reqwest::Method::POST,
        "/v1/voice/act",
        headers.get(CONTENT_TYPE),
        Some(body),
    )
    .await
}

pub async fn feedback(headers: HeaderMap, body: Bytes) -> Response {
    forward(
        reqwest::Method::POST,
        "/v1/voice/feedback",
        headers.get(CONTENT_TYPE),
        Some(body),
    )
    .await
}
