//! Peer-side pairing state (`peer.json`), TLS-pinned pair-code exchange,
//! hot runtime PeerLinkManager (join/leave without restarting), and CLI commands.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::Engine as _;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, Error as RustlsError, RootCertStore, SignatureScheme};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::AppState;

pub const PEER_PAIR_PREFIX: &str = "phantom-peer://";
const PAIR_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_V2_PROXY_CONNECTIONS: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerPairPayload {
    pub url: String,
    pub code: String,
    #[serde(default)]
    pub ca_sha256: Option<String>,
    #[serde(default)]
    pub tls_sha256: Option<String>,
    #[serde(default)]
    pub peer_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerLinkConfig {
    pub peer_id: String,
    pub peer_name: String,
    pub owner: String,
    pub room: String,
    pub hub_url: String,
    pub hub_ws_url: String,
    pub peer_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ca_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerLinkStatus {
    pub mode: &'static str,
    pub connected: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peer_id: Option<String>,
    pub peer_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hub_url: Option<String>,
    pub room: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PairPeerApiResponse {
    peer_id: String,
    peer_name: String,
    peer_token: String,
    owner: String,
    room: String,
    hub_url: String,
    hub_ws_url: String,
    #[serde(default)]
    ca_pem: Option<String>,
}

#[derive(Default)]
struct ManagerInner {
    config: Option<PeerLinkConfig>,
    connected: bool,
    last_error: Option<String>,
    cancel: Option<watch::Sender<bool>>,
}

pub struct PeerLinkManager {
    inner: Mutex<ManagerInner>,
    v2_proxy_slots: Arc<tokio::sync::Semaphore>,
}

impl Default for PeerLinkManager {
    fn default() -> Self {
        Self {
            inner: Mutex::new(ManagerInner::default()),
            v2_proxy_slots: Arc::new(tokio::sync::Semaphore::new(MAX_V2_PROXY_CONNECTIONS)),
        }
    }
}

impl PeerLinkManager {
    pub fn start_if_paired(&self, state: Arc<AppState>) -> bool {
        let Some(cfg) = load_saved_peer_config() else {
            return false;
        };
        log::info!(
            "loaded saved peer link {:?} -> {} (room #{})",
            cfg.peer_name,
            cfg.hub_url,
            cfg.room
        );
        self.activate_link(state, cfg);
        true
    }

    pub fn is_configured(&self) -> bool {
        self.inner.lock().expect("peer manager poisoned").config.is_some()
    }

    pub fn current_link(&self) -> Option<(PeerLinkConfig, watch::Receiver<bool>)> {
        let inner = self.inner.lock().expect("peer manager poisoned");
        let cfg = inner.config.clone()?;
        let cancel_rx = inner.cancel.as_ref()?.subscribe();
        Some((cfg, cancel_rx))
    }

    pub fn try_acquire_v2_proxy(&self) -> Option<tokio::sync::OwnedSemaphorePermit> {
        Arc::clone(&self.v2_proxy_slots).try_acquire_owned().ok()
    }

    pub fn set_connected(&self, connected: bool, error: Option<String>) {
        let mut inner = self.inner.lock().expect("peer manager poisoned");
        inner.connected = connected;
        inner.last_error = error;
    }

    fn activate_link(&self, state: Arc<AppState>, cfg: PeerLinkConfig) {
        let (cancel_tx, cancel_rx) = watch::channel(false);
        {
            let mut inner = self.inner.lock().expect("peer manager poisoned");
            if let Some(prev) = inner.cancel.take() {
                let _ = prev.send(true);
            }
            inner.config = Some(cfg.clone());
            inner.connected = false;
            inner.last_error = None;
            inner.cancel = Some(cancel_tx);
        }
        state.rooms.enter_peer_mode(&cfg.peer_name);
        tokio::spawn(super::peer::run_link_loop(state, cfg, cancel_rx));
    }

    pub async fn join_live(
        &self,
        state: Arc<AppState>,
        pair_string: &str,
        peer_name: Option<&str>,
    ) -> Result<PeerLinkStatus, String> {
        let cfg = pair_with_hub(pair_string, peer_name).await?;
        save_peer_config(&cfg)?;
        self.activate_link(state.clone(), cfg);
        Ok(self.status(&state))
    }

    pub fn leave_live(&self, state: &Arc<AppState>) -> Result<PeerLinkStatus, String> {
        {
            let mut inner = self.inner.lock().expect("peer manager poisoned");
            if let Some(cancel) = inner.cancel.take() {
                let _ = cancel.send(true);
            }
            inner.config = None;
            inner.connected = false;
            inner.last_error = None;
        }
        delete_saved_peer_config()?;
        state.rooms.enter_hub_mode(&state.config.room.peer);
        Ok(self.status(state))
    }

    pub fn status(&self, state: &AppState) -> PeerLinkStatus {
        let inner = self.inner.lock().expect("peer manager poisoned");
        match &inner.config {
            Some(cfg) => PeerLinkStatus {
                mode: "peer",
                connected: inner.connected,
                peer_id: Some(cfg.peer_id.clone()),
                peer_name: cfg.peer_name.clone(),
                owner: Some(cfg.owner.clone()),
                hub_url: Some(cfg.hub_url.clone()),
                room: state.rooms.title(),
                last_error: inner.last_error.clone(),
            },
            None => PeerLinkStatus {
                mode: "hub",
                connected: true,
                peer_id: None,
                peer_name: state.rooms.local_peer(),
                owner: None,
                hub_url: None,
                room: state.rooms.title(),
                last_error: None,
            },
        }
    }
}

// ------------------------------------------------------------------ pure core

pub fn parse_peer_pair_string(raw: &str) -> Result<PeerPairPayload, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("peer pair code is empty".into());
    }
    let encoded = trimmed
        .strip_prefix(PEER_PAIR_PREFIX)
        .ok_or_else(|| format!("peer pair string must start with {PEER_PAIR_PREFIX}"))?
        .trim();
    if encoded.is_empty() {
        return Err("peer pair string payload is empty".into());
    }
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(encoded)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(encoded))
        .map_err(|_| "invalid base64url encoding in peer pair string".to_string())?;
    let mut payload: PeerPairPayload = serde_json::from_slice(&decoded)
        .map_err(|e| format!("invalid peer pair payload: {e}"))?;
    payload.url = normalize_http_base(&payload.url)?;
    payload.code = payload.code.trim().to_string();
    if payload.code.is_empty() {
        return Err("peer pair string is missing code".into());
    }
    payload.ca_sha256 = payload
        .ca_sha256
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    payload.tls_sha256 = payload
        .tls_sha256
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    payload.peer_name = payload
        .peer_name
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    Ok(payload)
}

pub fn hub_v2_client_ws_url(cfg: &PeerLinkConfig) -> Result<String, String> {
    let ws = cfg.hub_ws_url.trim().trim_end_matches('/');
    if let Some(base) = ws.strip_suffix("/room/ws") {
        return Ok(format!("{base}/room/client"));
    }
    let base = cfg.hub_url.trim().trim_end_matches('/');
    if let Some(rest) = base.strip_prefix("https://") {
        return Ok(format!("wss://{rest}/room/client"));
    }
    if let Some(rest) = base.strip_prefix("http://") {
        return Ok(format!("ws://{rest}/room/client"));
    }
    Err(format!("unsupported hub URL scheme: {base}"))
}

pub fn normalize_http_base(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("hub URL is empty".into());
    }
    let candidate = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };
    if !(candidate.starts_with("https://") || candidate.starts_with("http://")) {
        return Err("hub URL must use http:// or https://".into());
    }
    if candidate.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("hub URL contains invalid whitespace or control characters".into());
    }
    Ok(candidate)
}

pub fn default_peer_name() -> String {
    let raw = std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .ok()
        .or_else(|| {
            std::fs::read_to_string("/etc/hostname")
                .ok()
                .map(|s| s.trim().to_string())
        })
        .unwrap_or_else(|| "phantom-peer".to_string());
    let sanitized: String = raw
        .trim()
        .split('.')
        .next()
        .unwrap_or("phantom-peer")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .take(40)
        .collect();
    if sanitized.is_empty()
        || sanitized.eq_ignore_ascii_case("local")
        || !sanitized
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
    {
        "phantom-peer".to_string()
    } else {
        sanitized
    }
}

pub fn peer_config_path() -> PathBuf {
    if let Some(override_path) = std::env::var_os("PHANTOM_PEER_FILE") {
        return PathBuf::from(override_path);
    }
    dirs::config_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("phantom")
        .join("peer.json")
}

pub fn trusted_ca_path_for_url(hub_url: &str) -> PathBuf {
    let authority = hub_url
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(hub_url)
        .split('/')
        .next()
        .unwrap_or("hub");
    let sanitized: String = authority
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .take(120)
        .collect();
    let file = if sanitized.is_empty() {
        "hub.pem".to_string()
    } else {
        format!("{sanitized}.pem")
    };
    dirs::config_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("phantom")
        .join("trusted-cas")
        .join(file)
}

pub fn load_saved_peer_config() -> Option<PeerLinkConfig> {
    let path = peer_config_path();
    let raw = std::fs::read_to_string(&path).ok()?;
    match serde_json::from_str::<PeerLinkConfig>(&raw) {
        Ok(cfg) => Some(cfg),
        Err(e) => {
            log::error!("ignoring malformed peer config {}: {e}", path.display());
            None
        }
    }
}

pub fn save_peer_config(cfg: &PeerLinkConfig) -> Result<(), String> {
    let path = peer_config_path();
    let json = serde_json::to_string_pretty(cfg).map_err(|e| format!("encode peer config: {e}"))?;
    write_atomic_private(&path, format!("{json}\n").as_bytes())
}

pub fn delete_saved_peer_config() -> Result<(), String> {
    let path = peer_config_path();
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("remove {}: {e}", path.display())),
    }
}

fn write_atomic_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("create {}: {e}", parent.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
    }
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&tmp)
        .map_err(|e| format!("create {}: {e}", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
    }
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("write {}: {e}", tmp.display())
        })?;
    drop(file);
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("replace {}: {e}", path.display())
    })
}

// ------------------------------------------------------------- TLS & pairing

fn normalize_fingerprint(fp: &str) -> String {
    fp.chars()
        .filter(|c| c.is_ascii_hexdigit())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn sha256_hex_der(der: &[u8]) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, der);
    let mut out = String::with_capacity(64);
    for b in digest.as_ref() {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn der_to_pem(der: &[u8]) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(der);
    let mut out = String::with_capacity(encoded.len() + 64);
    out.push_str("-----BEGIN CERTIFICATE-----\n");
    for chunk in encoded.as_bytes().chunks(64) {
        if let Ok(line) = std::str::from_utf8(chunk) {
            out.push_str(line);
            out.push('\n');
        }
    }
    out.push_str("-----END CERTIFICATE-----\n");
    out
}

fn system_root_store() -> RootCertStore {
    let mut roots = RootCertStore::empty();
    let native = rustls_native_certs::load_native_certs();
    for cert in native.certs {
        let _ = roots.add(cert);
    }
    roots
}

type CapturedPemSlot = Arc<Mutex<Option<String>>>;

/// Verifies a Hub server during one-time pairing: accepts either standard
/// system-trusted chains OR a certificate chain containing one of the exact
/// SHA-256 fingerprints embedded in the `phantom-peer://` pair string.
#[derive(Debug)]
struct PairPinVerifier {
    inner: Arc<WebPkiServerVerifier>,
    allowed_fps: Vec<String>,
    captured_pem: CapturedPemSlot,
}

impl PairPinVerifier {
    fn new(allowed_fps: Vec<String>) -> Result<(Self, CapturedPemSlot), String> {
        let roots = Arc::new(system_root_store());
        let inner = WebPkiServerVerifier::builder_with_provider(
            roots,
            Arc::new(rustls::crypto::ring::default_provider()),
        )
        .build()
        .map_err(|e| format!("init TLS verifier: {e}"))?;
        let captured = Arc::new(Mutex::new(None));
        Ok((
            Self {
                inner,
                allowed_fps,
                captured_pem: Arc::clone(&captured),
            },
            captured,
        ))
    }
}

impl ServerCertVerifier for PairPinVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, RustlsError> {
        if self
            .inner
            .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
            .is_ok()
        {
            return Ok(ServerCertVerified::assertion());
        }
        if self.allowed_fps.is_empty() {
            return Err(RustlsError::General(
                "hub certificate is not trusted by system roots and pair code carries no CA fingerprint"
                    .into(),
            ));
        }
        let chain_matches = std::iter::once(end_entity)
            .chain(intermediates.iter())
            .any(|cert| {
                let fp = sha256_hex_der(cert.as_ref());
                self.allowed_fps.iter().any(|allowed| allowed == &fp)
            });
        if chain_matches {
            let mut pem = der_to_pem(end_entity.as_ref());
            for cert in intermediates {
                pem.push_str(&der_to_pem(cert.as_ref()));
            }
            if let Ok(mut slot) = self.captured_pem.lock() {
                *slot = Some(pem);
            }
            return Ok(ServerCertVerified::assertion());
        }
        Err(RustlsError::General(
            "hub TLS certificate fingerprint does not match the peer pair code".into(),
        ))
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

/// Builds a strict TLS connector for persistent peer WebSocket links that
/// accepts system roots, any CA in `ca_path`, and exact pinned leaf certs in
/// `ca_path` (for self-signed leaf certificates without CA:TRUE).
#[derive(Debug)]
struct PinnedCaOrLeafVerifier {
    inner: Arc<WebPkiServerVerifier>,
    pinned_ders: Vec<Vec<u8>>,
}

impl ServerCertVerifier for PinnedCaOrLeafVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, RustlsError> {
        match self.inner.verify_server_cert(
            end_entity,
            intermediates,
            server_name,
            ocsp_response,
            now,
        ) {
            Ok(ok) => Ok(ok),
            Err(err) => {
                if self
                    .pinned_ders
                    .iter()
                    .any(|pinned| pinned.as_slice() == end_entity.as_ref())
                {
                    Ok(ServerCertVerified::assertion())
                } else {
                    Err(err)
                }
            }
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

pub fn build_peer_tls_connector(
    ca_path: Option<&Path>,
) -> Result<Option<tokio_tungstenite::Connector>, String> {
    let Some(ca) = ca_path else {
        return Ok(None);
    };
    let pem = std::fs::read(ca).map_err(|e| format!("reading {}: {e}", ca.display()))?;
    let mut roots = system_root_store();
    let mut pinned_ders = Vec::new();
    for cert in rustls_pemfile::certs(&mut pem.as_slice()) {
        let cert = cert.map_err(|e| format!("parsing {}: {e}", ca.display()))?;
        pinned_ders.push(cert.as_ref().to_vec());
        let _ = roots.add(cert);
    }
    if pinned_ders.is_empty() {
        return Err(format!("{} holds no certificate", ca.display()));
    }
    let inner = WebPkiServerVerifier::builder_with_provider(
        Arc::new(roots),
        Arc::new(rustls::crypto::ring::default_provider()),
    )
    .build()
    .map_err(|e| format!("init peer TLS verifier: {e}"))?;
    let verifier = Arc::new(PinnedCaOrLeafVerifier { inner, pinned_ders });
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| format!("TLS protocol config: {e}"))?
    .dangerous()
    .with_custom_certificate_verifier(verifier)
    .with_no_client_auth();
    Ok(Some(tokio_tungstenite::Connector::Rustls(Arc::new(config))))
}

pub async fn pair_with_hub(
    pair_string: &str,
    peer_name_override: Option<&str>,
) -> Result<PeerLinkConfig, String> {
    let payload = parse_peer_pair_string(pair_string)?;
    let chosen_name = peer_name_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or(payload.peer_name.clone())
        .unwrap_or_else(default_peer_name);
    let chosen_name = super::credentials::validate_peer_name(&chosen_name)?;

    let mut allowed_fps = Vec::new();
    for fp in [payload.ca_sha256.as_deref(), payload.tls_sha256.as_deref()]
        .into_iter()
        .flatten()
    {
        let norm = normalize_fingerprint(fp);
        if norm.len() == 64 && !allowed_fps.contains(&norm) {
            allowed_fps.push(norm);
        }
    }

    let (verifier, captured_pem) = PairPinVerifier::new(allowed_fps)?;
    let tls_config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| format!("TLS config: {e}"))?
    .dangerous()
    .with_custom_certificate_verifier(Arc::new(verifier))
    .with_no_client_auth();

    let client = reqwest::Client::builder()
        .timeout(PAIR_TIMEOUT)
        .use_preconfigured_tls(tls_config)
        .build()
        .map_err(|e| format!("build HTTP client: {e}"))?;

    let endpoint = format!("{}/api/room/pair-peer", payload.url);
    let resp = client
        .post(&endpoint)
        .json(&serde_json::json!({
            "pairCode": payload.code,
            "peerName": chosen_name,
        }))
        .send()
        .await
        .map_err(|e| format!("connecting to hub at {} failed: {e}", payload.url))?;

    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        let detail = serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|v| v["error"].as_str().map(str::to_string))
            .unwrap_or_else(|| format!("HTTP {status}"));
        return Err(format!("hub rejected peer pairing: {detail}"));
    }

    let paired: PairPeerApiResponse =
        serde_json::from_str(&text).map_err(|e| format!("invalid hub pair response: {e}"))?;

    let verified_pem = captured_pem.lock().ok().and_then(|g| g.clone());
    let ca_bundle = match (paired.ca_pem.as_deref(), verified_pem.as_deref()) {
        (Some(hub_ca), Some(leaf)) if !hub_ca.trim().is_empty() => {
            if hub_ca.trim() == leaf.trim() {
                Some(hub_ca.trim().to_string())
            } else {
                Some(format!("{}\n{}", hub_ca.trim(), leaf.trim()))
            }
        }
        (Some(hub_ca), None) if !hub_ca.trim().is_empty() => Some(hub_ca.trim().to_string()),
        (None, Some(leaf)) => Some(leaf.trim().to_string()),
        _ => None,
    };

    let ca_path = if let Some(pem) = ca_bundle {
        let dest = trusted_ca_path_for_url(&paired.hub_url);
        write_atomic_private(&dest, format!("{pem}\n").as_bytes())?;
        Some(dest)
    } else {
        None
    };

    Ok(PeerLinkConfig {
        peer_id: paired.peer_id,
        peer_name: paired.peer_name,
        owner: paired.owner,
        room: paired.room,
        hub_url: paired.hub_url,
        hub_ws_url: paired.hub_ws_url,
        peer_token: paired.peer_token,
        ca_path,
    })
}

// ------------------------------------------------------------ HTTP handlers

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerJoinBody {
    pub pair_string: String,
    #[serde(default)]
    pub peer_name: Option<String>,
}

fn json_error(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(serde_json::json!({ "error": msg.into() }))).into_response()
}

pub async fn http_peer_status(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if crate::http::auth::check_workspace_access(&state, &headers).is_err() {
        return json_error(StatusCode::UNAUTHORIZED, "workspace authentication required");
    }
    Json(state.peer_link.status(&state)).into_response()
}

pub async fn http_peer_join(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<PeerJoinBody>,
) -> Response {
    if crate::http::auth::check_workspace_access(&state, &headers).is_err() {
        return json_error(StatusCode::UNAUTHORIZED, "workspace authentication required");
    }
    match state
        .peer_link
        .join_live(state.clone(), &body.pair_string, body.peer_name.as_deref())
        .await
    {
        Ok(status) => Json(status).into_response(),
        Err(e) => json_error(StatusCode::BAD_REQUEST, e),
    }
}

pub async fn http_peer_leave(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if crate::http::auth::check_workspace_access(&state, &headers).is_err() {
        return json_error(StatusCode::UNAUTHORIZED, "workspace authentication required");
    }
    match state.peer_link.leave_live(&state) {
        Ok(status) => Json(status).into_response(),
        Err(e) => json_error(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

// ----------------------------------------------------------------------- CLI

pub async fn cli_join(args: &[String]) -> Result<(), String> {
    let mut pair_string: Option<String> = None;
    let mut peer_name: Option<String> = None;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--name" {
            peer_name = Some(
                iter.next()
                    .ok_or_else(|| "--name requires a value".to_string())?
                    .clone(),
            );
        } else if let Some(val) = arg.strip_prefix("--name=") {
            peer_name = Some(val.to_string());
        } else if pair_string.is_none() {
            pair_string = Some(arg.clone());
        } else {
            return Err(format!("unexpected argument: {arg}"));
        }
    }
    let Some(pair_string) = pair_string else {
        return Err("usage: phantom-server join <phantom-peer://...> [--name <peer-name>]".into());
    };
    let cfg = pair_with_hub(&pair_string, peer_name.as_deref()).await?;
    save_peer_config(&cfg)?;
    println!(
        "Paired peer {:?} with hub {} (room #{}, owner {}).",
        cfg.peer_name, cfg.hub_url, cfg.room, cfg.owner
    );
    println!("Saved peer config to {}", peer_config_path().display());
    println!("Start or restart phantom-server to connect.");
    Ok(())
}

pub fn cli_leave() -> Result<(), String> {
    delete_saved_peer_config()?;
    println!("Removed peer pairing ({}).", peer_config_path().display());
    Ok(())
}

pub fn cli_status() {
    match load_saved_peer_config() {
        Some(cfg) => {
            println!("Mode: peer");
            println!("Peer name: {}", cfg.peer_name);
            println!("Owner: {}", cfg.owner);
            println!("Hub: {}", cfg.hub_url);
            println!("Room: #{}", cfg.room);
            if let Some(ca) = cfg.ca_path {
                println!("Trusted CA: {}", ca.display());
            }
        }
        None => {
            println!("Mode: standalone hub (not paired to a remote hub)");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_peer_pair_string_and_rejects_device_pair_string() {
        let json = serde_json::json!({
            "url": "https://100.64.0.13:8099/",
            "code": "abc123",
            "caSha256": "AA:BB",
            "peerName": "node13"
        })
        .to_string();
        let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json.as_bytes());
        let parsed = parse_peer_pair_string(&format!("phantom-peer://{encoded}")).unwrap();
        assert_eq!(parsed.url, "https://100.64.0.13:8099");
        assert_eq!(parsed.code, "abc123");
        assert_eq!(parsed.ca_sha256.as_deref(), Some("AA:BB"));
        assert_eq!(parsed.peer_name.as_deref(), Some("node13"));

        // Must reject device pair prefix.
        assert!(parse_peer_pair_string(&format!("phantom-pair://{encoded}")).is_err());
    }

    #[test]
    fn peer_config_round_trips_with_private_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("peer.json");
        let cfg = PeerLinkConfig {
            peer_id: "peer_1".into(),
            peer_name: "mac-studio".into(),
            owner: "sam".into(),
            room: "main".into(),
            hub_url: "https://100.64.0.13:8099".into(),
            hub_ws_url: "wss://100.64.0.13:8099/room/ws".into(),
            peer_token: "secret-peer-token".into(),
            ca_path: None,
        };
        let bytes = serde_json::to_string_pretty(&cfg).unwrap();
        write_atomic_private(&path, bytes.as_bytes()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let loaded: PeerLinkConfig =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(loaded, cfg);
    }

    #[test]
    fn derives_hub_v2_client_ws_url_from_peer_link_config() {
        let mut cfg = PeerLinkConfig {
            peer_id: "peer_1".into(),
            peer_name: "mac-studio".into(),
            owner: "sam".into(),
            room: "main".into(),
            hub_url: "https://100.64.0.10:8099".into(),
            hub_ws_url: "wss://100.64.0.10:8099/room/ws".into(),
            peer_token: "secret-peer-token".into(),
            ca_path: None,
        };
        assert_eq!(
            hub_v2_client_ws_url(&cfg).unwrap(),
            "wss://100.64.0.10:8099/room/client"
        );

        cfg.hub_ws_url = "ws://127.0.0.1:8099/room/ws/".into();
        assert_eq!(
            hub_v2_client_ws_url(&cfg).unwrap(),
            "ws://127.0.0.1:8099/room/client"
        );

        cfg.hub_ws_url = String::new();
        cfg.hub_url = "http://127.0.0.1:8099/".into();
        assert_eq!(
            hub_v2_client_ws_url(&cfg).unwrap(),
            "ws://127.0.0.1:8099/room/client"
        );

        cfg.hub_url = "ftp://invalid.local".into();
        assert!(hub_v2_client_ws_url(&cfg).is_err());
    }
}
