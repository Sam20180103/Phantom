use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, Error as RustlsError, RootCertStore, SignatureScheme};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::error::Error as StdError;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, Emitter, State};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio_rustls::TlsConnector;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::header::{self, HeaderValue};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use url::Url;

const MAX_PEM_BYTES: usize = 256 * 1024;
const MAX_ERROR_BODY_BYTES: usize = 4096;
const MAX_HTTP_BODY_BYTES: usize = 1024 * 1024;
const MAX_HOST_FILENAME_LEN: usize = 180;
const PROBE_CONNECT_TIMEOUT: Duration = Duration::from_secs(6);
const PROBE_TOTAL_TIMEOUT: Duration = Duration::from_secs(10);
const PAIR_TIMEOUT: Duration = Duration::from_secs(15);
const WS_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const WS_SEND_QUEUE_CAP: usize = 256;

const ROOM_SECRET_SERVICE: &str = "phantom-room";
const ROOM_V1_SECRET_ACCOUNT: &str = "client-token";
const ROOM_V2_SECRET_ACCOUNT: &str = "v2-token";

const EVENT_ROOM_V1_MSG: &str = "phantom:room-v1-msg";
const EVENT_ROOM_V2_MSG: &str = "phantom:room-v2-msg";
const EVENT_ROOM_STATUS: &str = "phantom:room-status";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum RoomProbeResult {
    #[serde(rename_all = "camelCase")]
    Ok {
        room: Option<String>,
        peer: Option<String>,
        v2_enabled: bool,
        has_ca: bool,
    },
    #[serde(rename_all = "camelCase")]
    UntrustedCert {
        sha256: String,
        subject: String,
        issuer: String,
        pem: String,
    },
    #[serde(rename_all = "camelCase")]
    Unreachable { reason: String },
    #[serde(rename_all = "camelCase")]
    HttpError { http_status: u16, reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomPairResult {
    pub device_id: String,
    pub device_token: String,
    pub user: String,
    pub role: String,
    pub room: String,
    pub v2_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ca_pem: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomHttpResponse {
    pub status: u16,
    pub body: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RoomChannel {
    V1,
    V2,
}

impl RoomChannel {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "v1" => Ok(Self::V1),
            "v2" => Ok(Self::V2),
            _ => Err(format!(
                "invalid room channel '{raw}': expected 'v1' or 'v2'"
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::V1 => "v1",
            Self::V2 => "v2",
        }
    }

    fn msg_event(self) -> &'static str {
        match self {
            Self::V1 => EVENT_ROOM_V1_MSG,
            Self::V2 => EVENT_ROOM_V2_MSG,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RoomMsgEvent {
    text: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RoomStatusEvent {
    channel: &'static str,
    state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerRoomInfo {
    #[serde(default)]
    room: Option<String>,
    #[serde(default)]
    peer: Option<String>,
    #[serde(default)]
    v2_enabled: bool,
    #[serde(default)]
    has_ca: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PairRequestBody {
    #[serde(skip_serializing_if = "Option::is_none")]
    username: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    password: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pair_code: Option<String>,
    device_name: String,
}

struct ActiveWs {
    conn_id: u64,
    tx: mpsc::Sender<String>,
    shutdown: Option<oneshot::Sender<()>>,
    task: tauri::async_runtime::JoinHandle<()>,
}

impl ActiveWs {
    fn stop(mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        self.task.abort();
    }
}

#[derive(Default)]
struct RoomBridgeInner {
    sockets: Mutex<HashMap<RoomChannel, ActiveWs>>,
    next_id: AtomicU64,
}

impl RoomBridgeInner {
    fn next_conn_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed) + 1
    }

    fn replace(&self, channel: RoomChannel, active: ActiveWs) {
        let prior = {
            let mut guard = self.sockets.lock().expect("RoomBridgeState poisoned");
            guard.insert(channel, active)
        };
        if let Some(old) = prior {
            old.stop();
        }
    }

    fn close_channel(&self, channel: RoomChannel) -> bool {
        let prior = {
            let mut guard = self.sockets.lock().expect("RoomBridgeState poisoned");
            guard.remove(&channel)
        };
        if let Some(old) = prior {
            old.stop();
            true
        } else {
            false
        }
    }

    fn remove_if_matching(&self, channel: RoomChannel, conn_id: u64) -> bool {
        let mut guard = self.sockets.lock().expect("RoomBridgeState poisoned");
        let matches = guard
            .get(&channel)
            .map(|active| active.conn_id == conn_id)
            .unwrap_or(false);
        if matches {
            guard.remove(&channel);
        }
        matches
    }

    fn sender(&self, channel: RoomChannel) -> Option<mpsc::Sender<String>> {
        let guard = self.sockets.lock().expect("RoomBridgeState poisoned");
        guard.get(&channel).map(|active| active.tx.clone())
    }

    fn close_all(&self) {
        let drained: Vec<ActiveWs> = {
            let mut guard = self.sockets.lock().expect("RoomBridgeState poisoned");
            guard.drain().map(|(_, v)| v).collect()
        };
        for active in drained {
            active.stop();
        }
    }
}

#[derive(Default, Clone)]
pub struct RoomBridgeState {
    inner: Arc<RoomBridgeInner>,
}

impl RoomBridgeState {
    pub fn close_all(&self) {
        self.inner.close_all();
    }
}

// ---------------------------------------------------------------------------
// Pure helpers (URL normalization, host sanitization, PEM/DER/X.509, TLS)
// ---------------------------------------------------------------------------

pub fn normalize_http_base_url(raw: &str) -> Result<Url, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("hub URL is empty".to_string());
    }
    let candidate = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };
    let mut parsed = Url::parse(&candidate).map_err(|e| format!("invalid hub URL: {e}"))?;
    match parsed.scheme() {
        "http" | "https" => {}
        "ws" => {
            parsed
                .set_scheme("http")
                .map_err(|_| "invalid hub URL scheme".to_string())?;
        }
        "wss" => {
            parsed
                .set_scheme("https")
                .map_err(|_| "invalid hub URL scheme".to_string())?;
        }
        other => {
            return Err(format!(
                "unsupported hub URL scheme '{other}': expected http or https"
            ));
        }
    }
    if parsed.host_str().is_none() {
        return Err("hub URL must include a host".to_string());
    }
    parsed.set_query(None);
    parsed.set_fragment(None);
    let clean_path = parsed.path().trim_end_matches('/').to_string();
    parsed.set_path(&clean_path);
    Ok(parsed)
}

pub fn parse_http_request_url(raw: &str) -> Result<Url, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("request URL is empty".to_string());
    }
    let parsed = Url::parse(trimmed).map_err(|e| format!("invalid request URL: {e}"))?;
    match parsed.scheme() {
        "http" | "https" => {}
        other => {
            return Err(format!(
                "unsupported request URL scheme '{other}': expected http or https"
            ));
        }
    }
    if parsed.host_str().is_none() {
        return Err("request URL must include a host".to_string());
    }
    Ok(parsed)
}

pub fn parse_http_method(raw: &str) -> Result<reqwest::Method, String> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "GET" => Ok(reqwest::Method::GET),
        "POST" => Ok(reqwest::Method::POST),
        "PUT" => Ok(reqwest::Method::PUT),
        "PATCH" => Ok(reqwest::Method::PATCH),
        "DELETE" => Ok(reqwest::Method::DELETE),
        "HEAD" => Ok(reqwest::Method::HEAD),
        other => Err(format!("unsupported HTTP method '{other}'")),
    }
}

pub fn normalize_ws_url(raw: &str) -> Result<Url, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("WebSocket URL is empty".to_string());
    }
    let candidate = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("wss://{trimmed}")
    };
    let mut parsed = Url::parse(&candidate).map_err(|e| format!("invalid WebSocket URL: {e}"))?;
    match parsed.scheme() {
        "ws" | "wss" => {}
        "http" => {
            parsed
                .set_scheme("ws")
                .map_err(|_| "invalid WebSocket URL scheme".to_string())?;
        }
        "https" => {
            parsed
                .set_scheme("wss")
                .map_err(|_| "invalid WebSocket URL scheme".to_string())?;
        }
        other => {
            return Err(format!(
                "unsupported WebSocket URL scheme '{other}': expected ws or wss"
            ));
        }
    }
    if parsed.host_str().is_none() {
        return Err("WebSocket URL must include a host".to_string());
    }
    Ok(parsed)
}

pub fn sanitize_host_port(raw_url: &str) -> Result<String, String> {
    let parsed = normalize_http_base_url(raw_url)?;
    let host = parsed
        .host_str()
        .ok_or_else(|| "hub URL must include a host".to_string())?;
    let port = parsed
        .port_or_known_default()
        .ok_or_else(|| "unable to determine hub port".to_string())?;
    let stripped = host.trim_start_matches('[').trim_end_matches(']');
    let mut sanitized = String::with_capacity(stripped.len());
    for ch in stripped.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() || lower == '.' || lower == '-' || lower == '_' {
            sanitized.push(lower);
        } else {
            sanitized.push('_');
        }
    }
    if sanitized.is_empty()
        || sanitized.contains("..")
        || sanitized.starts_with('.')
        || sanitized.ends_with('.')
    {
        return Err("invalid host in URL".to_string());
    }
    let name = format!("{sanitized}_{port}");
    if name.len() > MAX_HOST_FILENAME_LEN {
        return Err("host name exceeds maximum safe length".to_string());
    }
    Ok(name)
}

pub fn parse_pem_certs(pem: &str) -> Result<Vec<CertificateDer<'static>>, String> {
    if pem.len() > MAX_PEM_BYTES {
        return Err("PEM input exceeds 256 KiB limit".to_string());
    }
    let mut cursor = std::io::Cursor::new(pem.as_bytes());
    let mut certs = Vec::new();
    for item in rustls_pemfile::certs(&mut cursor) {
        let cert = item.map_err(|e| format!("invalid PEM certificate: {e}"))?;
        certs.push(cert);
    }
    if certs.is_empty() {
        return Err("PEM contains no certificates".to_string());
    }
    Ok(certs)
}

pub fn der_to_pem(der: &[u8]) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(der);
    let mut out = String::with_capacity(encoded.len() + 80);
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

pub fn sha256_fingerprint(der: &[u8]) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, der);
    let bytes = digest.as_ref();
    let mut out = String::with_capacity(bytes.len() * 3 - 1);
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 {
            out.push(':');
        }
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02X}");
    }
    out
}

pub fn pem_sha256_fingerprint(pem: &str) -> Result<String, String> {
    let certs = parse_pem_certs(pem)?;
    Ok(sha256_fingerprint(certs[0].as_ref()))
}

pub fn merge_pem_bundles(pems: &[&str]) -> Result<Option<String>, String> {
    let mut seen: Vec<Vec<u8>> = Vec::new();
    for pem in pems {
        let trimmed = pem.trim();
        if trimmed.is_empty() {
            continue;
        }
        for cert in parse_pem_certs(trimmed)? {
            let bytes = cert.as_ref().to_vec();
            if !seen.contains(&bytes) {
                seen.push(bytes);
            }
        }
    }
    if seen.is_empty() {
        return Ok(None);
    }
    let mut merged = String::new();
    for der in &seen {
        merged.push_str(&der_to_pem(der));
    }
    Ok(Some(merged))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertSummary {
    pub sha256: String,
    pub subject: String,
    pub issuer: String,
}

pub fn extract_cert_summary(der: &[u8]) -> CertSummary {
    let sha256 = sha256_fingerprint(der);
    let (issuer, subject) = parse_x509_issuer_subject(der)
        .unwrap_or_else(|| ("Unknown".to_string(), "Unknown".to_string()));
    CertSummary {
        sha256,
        subject,
        issuer,
    }
}

fn read_der_tlv(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let tag = *input.first()?;
    let len_byte = *input.get(1)?;
    let (len, header_len) = if len_byte < 0x80 {
        (len_byte as usize, 2usize)
    } else {
        let count = (len_byte & 0x7F) as usize;
        if count == 0 || count > 4 {
            return None;
        }
        let len_bytes = input.get(2..2 + count)?;
        let mut val = 0usize;
        for &b in len_bytes {
            val = (val << 8) | (b as usize);
        }
        (val, 2 + count)
    };
    let end = header_len.checked_add(len)?;
    let value = input.get(header_len..end)?;
    let rest = input.get(end..)?;
    Some((tag, value, rest))
}

fn parse_x509_issuer_subject(der: &[u8]) -> Option<(String, String)> {
    let (cert_tag, cert_val, _) = read_der_tlv(der)?;
    if cert_tag != 0x30 {
        return None;
    }
    let (tbs_tag, mut tbs, _) = read_der_tlv(cert_val)?;
    if tbs_tag != 0x30 {
        return None;
    }

    // Optional explicit [0] version tag.
    if tbs.first().copied() == Some(0xA0) {
        let (_, _, rest) = read_der_tlv(tbs)?;
        tbs = rest;
    }
    // serialNumber (INTEGER)
    let (serial_tag, _, rest) = read_der_tlv(tbs)?;
    if serial_tag != 0x02 {
        return None;
    }
    // signature (AlgorithmIdentifier SEQUENCE)
    let (sig_tag, _, rest) = read_der_tlv(rest)?;
    if sig_tag != 0x30 {
        return None;
    }
    // issuer (Name SEQUENCE)
    let (issuer_tag, issuer_val, rest) = read_der_tlv(rest)?;
    if issuer_tag != 0x30 {
        return None;
    }
    // validity (Validity SEQUENCE)
    let (val_tag, _, rest) = read_der_tlv(rest)?;
    if val_tag != 0x30 {
        return None;
    }
    // subject (Name SEQUENCE)
    let (subject_tag, subject_val, _) = read_der_tlv(rest)?;
    if subject_tag != 0x30 {
        return None;
    }

    let issuer = format_x509_name(issuer_val);
    let subject = format_x509_name(subject_val);
    Some((issuer, subject))
}

fn format_x509_name(mut bytes: &[u8]) -> String {
    let mut parts = Vec::new();
    while !bytes.is_empty() {
        let Some((set_tag, mut set_val, rest)) = read_der_tlv(bytes) else {
            break;
        };
        bytes = rest;
        if set_tag != 0x31 {
            continue;
        }
        while !set_val.is_empty() {
            let Some((seq_tag, seq_val, set_rest)) = read_der_tlv(set_val) else {
                break;
            };
            set_val = set_rest;
            if seq_tag != 0x30 {
                continue;
            }
            let Some((oid_tag, oid_val, after_oid)) = read_der_tlv(seq_val) else {
                continue;
            };
            if oid_tag != 0x06 {
                continue;
            }
            let Some((val_tag, val_bytes, _)) = read_der_tlv(after_oid) else {
                continue;
            };
            let label = match oid_val {
                [0x55, 0x04, 0x03] => "CN",
                [0x55, 0x04, 0x0A] => "O",
                [0x55, 0x04, 0x0B] => "OU",
                [0x55, 0x04, 0x06] => "C",
                [0x55, 0x04, 0x08] => "ST",
                [0x55, 0x04, 0x07] => "L",
                _ => continue,
            };
            let text = decode_asn1_string(val_tag, val_bytes);
            if !text.is_empty() {
                parts.push(format!("{label}={text}"));
            }
        }
    }
    if parts.is_empty() {
        "Unknown".to_string()
    } else {
        parts.join(", ")
    }
}

fn decode_asn1_string(tag: u8, bytes: &[u8]) -> String {
    match tag {
        // BMPString is big-endian UCS-2 / UTF-16.
        0x1E if bytes.len().is_multiple_of(2) => {
            let (chunks, _) = bytes.as_chunks::<2>();
            let units: Vec<u16> = chunks.iter().map(|c| u16::from_be_bytes(*c)).collect();
            String::from_utf16_lossy(&units)
        }
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

// ---------------------------------------------------------------------------
// Strict TLS verification + explicit per-host pin verifier & probe-only capture
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct PinnedOrCaVerifier {
    inner: Arc<WebPkiServerVerifier>,
    pinned_ders: Vec<CertificateDer<'static>>,
}

impl ServerCertVerifier for PinnedOrCaVerifier {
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
            Ok(verified) => Ok(verified),
            Err(err) => {
                // Only accept an exact byte-for-byte pinned leaf cert that the user explicitly
                // approved for this host. Handshake signature verification still runs below.
                if self
                    .pinned_ders
                    .iter()
                    .any(|pinned| pinned.as_ref() == end_entity.as_ref())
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

/// Probe-only verifier that records the peer's certificate chain and immediately aborts the
/// TLS handshake before any application data or credentials can ever be sent.
#[derive(Debug)]
struct CapturingCertVerifier {
    captured: Arc<Mutex<Option<Vec<CertificateDer<'static>>>>>,
    schemes: Vec<SignatureScheme>,
}

impl CapturingCertVerifier {
    fn new() -> (Self, Arc<Mutex<Option<Vec<CertificateDer<'static>>>>>) {
        let captured = Arc::new(Mutex::new(None));
        let provider = rustls::crypto::ring::default_provider();
        let schemes = provider
            .signature_verification_algorithms
            .supported_schemes();
        (
            Self {
                captured: Arc::clone(&captured),
                schemes,
            },
            captured,
        )
    }
}

impl ServerCertVerifier for CapturingCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, RustlsError> {
        let mut chain = Vec::with_capacity(1 + intermediates.len());
        chain.push(end_entity.clone().into_owned());
        for cert in intermediates {
            chain.push(cert.clone().into_owned());
        }
        if let Ok(mut slot) = self.captured.lock() {
            *slot = Some(chain);
        }
        Err(RustlsError::General("probe_cert_captured".to_string()))
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        Err(RustlsError::General("probe_cert_captured".to_string()))
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        Err(RustlsError::General("probe_cert_captured".to_string()))
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.schemes.clone()
    }
}

pub fn build_rustls_client_config(extra_pems: &[&str]) -> Result<rustls::ClientConfig, String> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut roots = RootCertStore::empty();
    let native = rustls_native_certs::load_native_certs();
    for cert in native.certs {
        let _ = roots.add(cert);
    }
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());

    let mut pinned_ders = Vec::new();
    for pem in extra_pems {
        let trimmed = pem.trim();
        if trimmed.is_empty() {
            continue;
        }
        for cert in parse_pem_certs(trimmed)? {
            let _ = roots.add(cert.clone());
            pinned_ders.push(cert);
        }
    }

    let roots = Arc::new(roots);
    let config = if pinned_ders.is_empty() {
        rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("failed to configure TLS protocol versions: {e}"))?
            .with_root_certificates(roots)
            .with_no_client_auth()
    } else {
        let webpki = WebPkiServerVerifier::builder_with_provider(roots, Arc::clone(&provider))
            .build()
            .map_err(|e| format!("failed to build TLS verifier: {e}"))?;
        let verifier = Arc::new(PinnedOrCaVerifier {
            inner: webpki,
            pinned_ders,
        });
        rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("failed to configure TLS protocol versions: {e}"))?
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth()
    };

    Ok(config)
}

fn build_reqwest_client(
    extra_pems: &[&str],
    connect_timeout: Duration,
    total_timeout: Duration,
) -> Result<reqwest::Client, String> {
    let tls_config = build_rustls_client_config(extra_pems)?;
    reqwest::Client::builder()
        .no_proxy()
        .use_preconfigured_tls(tls_config)
        .connect_timeout(connect_timeout)
        .timeout(total_timeout)
        .build()
        .map_err(|e| format!("failed to initialize HTTP client: {e}"))
}

// ---------------------------------------------------------------------------
// Trusted CA persistence (mode 0600 on Unix, atomic write)
// ---------------------------------------------------------------------------

fn trusted_ca_dir() -> Result<PathBuf, String> {
    let base = dirs::config_dir()
        .ok_or_else(|| "unable to resolve user config directory".to_string())?;
    Ok(base.join("phantom").join("trusted-cas"))
}

pub fn save_trusted_ca_in(dir: &Path, url: &str, ca_pem: &str) -> Result<String, String> {
    let certs = parse_pem_certs(ca_pem)?;
    let fingerprint = sha256_fingerprint(certs[0].as_ref());
    let key = sanitize_host_port(url)?;

    std::fs::create_dir_all(dir)
        .map_err(|e| format!("failed to create trusted-cas directory: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }

    let final_path = dir.join(format!("{key}.pem"));
    let tmp_path = dir.join(format!(".{key}.{}.tmp", std::process::id()));

    let mut file = open_private_file(&tmp_path)?;
    if let Err(e) = file.write_all(ca_pem.as_bytes()).and_then(|()| file.sync_all()) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!("failed to write trusted CA file: {e}"));
    }
    drop(file);

    if let Err(e) = std::fs::rename(&tmp_path, &final_path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!("failed to save trusted CA file: {e}"));
    }

    Ok(fingerprint)
}

pub fn load_trusted_ca_in(dir: &Path, url: &str) -> Result<Option<String>, String> {
    let key = sanitize_host_port(url)?;
    let path = dir.join(format!("{key}.pem"));
    match std::fs::read_to_string(&path) {
        Ok(content) => {
            if content.trim().is_empty() {
                Ok(None)
            } else {
                Ok(Some(content))
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("failed to read trusted CA file: {err}")),
    }
}

fn open_private_file(path: &Path) -> Result<std::fs::File, String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .map_err(|e| format!("failed to open temporary CA file: {e}"))
    }
    #[cfg(not(unix))]
    {
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)
            .map_err(|e| format!("failed to open temporary CA file: {e}"))
    }
}

fn load_saved_ca_for(url: &str) -> Option<String> {
    let dir = trusted_ca_dir().ok()?;
    load_trusted_ca_in(&dir, url).ok().flatten()
}

// ---------------------------------------------------------------------------
// Error inspection & probe-only certificate capture
// ---------------------------------------------------------------------------

fn error_looks_like_tls_cert(err: &(dyn StdError + 'static)) -> bool {
    let mut cur: Option<&(dyn StdError + 'static)> = Some(err);
    while let Some(e) = cur {
        if let Some(rustls_err) = e.downcast_ref::<RustlsError>() {
            if matches!(
                rustls_err,
                RustlsError::InvalidCertificate(_) | RustlsError::NoCertificatesPresented
            ) {
                return true;
            }
        }
        let msg = e.to_string().to_ascii_lowercase();
        if msg.contains("invalid peer certificate")
            || msg.contains("unknownissuer")
            || msg.contains("unknown issuer")
            || msg.contains("certificate")
            || msg.contains("notvalidforname")
        {
            return true;
        }
        cur = e.source();
    }
    false
}

fn format_error_chain(err: &(dyn StdError + 'static)) -> String {
    let mut parts = Vec::new();
    let mut cur: Option<&(dyn StdError + 'static)> = Some(err);
    while let Some(e) = cur {
        let s = e.to_string();
        if !s.is_empty() && parts.last().map(|prev: &String| prev != &s).unwrap_or(true) {
            parts.push(s);
        }
        cur = e.source();
    }
    if parts.is_empty() {
        "unknown network error".to_string()
    } else {
        parts.join(": ")
    }
}

fn extract_http_error_reason(status: reqwest::StatusCode, body: &[u8]) -> String {
    let slice = &body[..body.len().min(MAX_ERROR_BODY_BYTES)];
    if let Ok(json) = serde_json::from_slice::<serde_json::Value>(slice) {
        if let Some(msg) = json
            .get("error")
            .or_else(|| json.get("message"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return msg.to_string();
        }
    }
    let text = String::from_utf8_lossy(slice).trim().to_string();
    if !text.is_empty() {
        return text;
    }
    status
        .canonical_reason()
        .unwrap_or("HTTP error")
        .to_string()
}

async fn capture_server_cert(host: &str, port: u16) -> Result<RoomProbeResult, String> {
    let host_unbracketed = host.trim_start_matches('[').trim_end_matches(']');
    let server_name = ServerName::try_from(host_unbracketed.to_string())
        .map_err(|_| format!("invalid TLS server name '{host_unbracketed}'"))?;

    let (verifier, captured) = CapturingCertVerifier::new();
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls_config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("failed to build TLS probe config: {e}"))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();

    let connector = TlsConnector::from(Arc::new(tls_config));
    let stream = tokio::time::timeout(
        PROBE_CONNECT_TIMEOUT,
        TcpStream::connect((host_unbracketed, port)),
    )
    .await
    .map_err(|_| "connection timed out while inspecting certificate".to_string())?
    .map_err(|e| format!("failed to connect while inspecting certificate: {e}"))?;

    // Expected to fail immediately after capturing the peer certificate chain.
    let _ = tokio::time::timeout(
        PROBE_CONNECT_TIMEOUT,
        connector.connect(server_name, stream),
    )
    .await;

    let chain = captured
        .lock()
        .ok()
        .and_then(|mut guard| guard.take())
        .filter(|c| !c.is_empty())
        .ok_or_else(|| "server presented no TLS certificate".to_string())?;

    let summary = extract_cert_summary(chain[0].as_ref());
    let mut pem = String::new();
    for cert in &chain {
        pem.push_str(&der_to_pem(cert.as_ref()));
    }

    Ok(RoomProbeResult::UntrustedCert {
        sha256: summary.sha256,
        subject: summary.subject,
        issuer: summary.issuer,
        pem,
    })
}

fn emit_status(app: &AppHandle, channel: RoomChannel, state: &'static str, reason: Option<String>) {
    let _ = app.emit(
        EVENT_ROOM_STATUS,
        RoomStatusEvent {
            channel: channel.as_str(),
            state,
            reason,
        },
    );
}

// ---------------------------------------------------------------------------
// Thin Tauri command shell
// ---------------------------------------------------------------------------

async fn probe_hub_in(
    ca_dir: Option<&Path>,
    url: &str,
    ca_pem: Option<&str>,
) -> Result<RoomProbeResult, String> {
    let base = normalize_http_base_url(url)?;
    let saved_ca = ca_dir.and_then(|dir| load_trusted_ca_in(dir, base.as_str()).ok().flatten());
    let mut extra_pems: Vec<&str> = Vec::new();
    if let Some(ref pem) = saved_ca {
        extra_pems.push(pem.as_str());
    }
    if let Some(pem) = ca_pem {
        if !pem.trim().is_empty() {
            parse_pem_certs(pem)?;
            extra_pems.push(pem);
        }
    }

    let client = build_reqwest_client(&extra_pems, PROBE_CONNECT_TIMEOUT, PROBE_TOTAL_TIMEOUT)?;
    let info_url = format!("{}/api/room/info", base.as_str().trim_end_matches('/'));

    match client.get(&info_url).send().await {
        Ok(resp) => {
            let status = resp.status();
            let body = resp
                .bytes()
                .await
                .map_err(|e| format!("failed to read server response: {e}"))?;
            if status.is_success() {
                let info: ServerRoomInfo = serde_json::from_slice(&body)
                    .map_err(|e| format!("invalid /api/room/info response: {e}"))?;
                Ok(RoomProbeResult::Ok {
                    room: info.room,
                    peer: info.peer,
                    v2_enabled: info.v2_enabled,
                    has_ca: info.has_ca,
                })
            } else {
                Ok(RoomProbeResult::HttpError {
                    http_status: status.as_u16(),
                    reason: extract_http_error_reason(status, &body),
                })
            }
        }
        Err(err) => {
            if base.scheme() == "https" && error_looks_like_tls_cert(&err) {
                if let (Some(host), Some(port)) = (base.host_str(), base.port_or_known_default()) {
                    if let Ok(untrusted) = capture_server_cert(host, port).await {
                        return Ok(untrusted);
                    }
                }
            }
            Ok(RoomProbeResult::Unreachable {
                reason: format_error_chain(&err),
            })
        }
    }
}

#[tauri::command]
pub async fn room_probe(url: String, ca_pem: Option<String>) -> Result<RoomProbeResult, String> {
    let dir = trusted_ca_dir().ok();
    probe_hub_in(dir.as_deref(), &url, ca_pem.as_deref()).await
}

#[tauri::command]
pub async fn room_save_trusted_ca(url: String, ca_pem: String) -> Result<String, String> {
    let dir = trusted_ca_dir()?;
    save_trusted_ca_in(&dir, &url, &ca_pem)
}

#[tauri::command]
pub async fn room_load_trusted_ca(url: String) -> Result<Option<String>, String> {
    let dir = trusted_ca_dir()?;
    load_trusted_ca_in(&dir, &url)
}

#[tauri::command]
pub async fn room_pair(
    app: AppHandle,
    url: String,
    username: Option<String>,
    password: Option<String>,
    pair_code: Option<String>,
    device_name: String,
    trusted_ca_pem: Option<String>,
) -> Result<RoomPairResult, String> {
    let base = normalize_http_base_url(&url)?;
    let device_name = device_name.trim().to_string();
    if device_name.is_empty() {
        return Err("device name is required".to_string());
    }

    let clean_username = username
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let clean_password = password.filter(|s| !s.is_empty());
    let clean_pair_code = pair_code
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    if clean_pair_code.is_none() && clean_password.is_none() {
        return Err("password or pair code is required".to_string());
    }

    let saved_ca = load_saved_ca_for(base.as_str());
    let mut extra_pems: Vec<&str> = Vec::new();
    if let Some(ref pem) = saved_ca {
        extra_pems.push(pem.as_str());
    }
    if let Some(ref pem) = trusted_ca_pem {
        if !pem.trim().is_empty() {
            parse_pem_certs(pem)?;
            extra_pems.push(pem.as_str());
        }
    }

    let client = build_reqwest_client(&extra_pems, PROBE_CONNECT_TIMEOUT, PAIR_TIMEOUT)?;
    let pair_url = format!("{}/api/room/pair", base.as_str().trim_end_matches('/'));
    let payload = PairRequestBody {
        username: clean_username,
        password: clean_password,
        pair_code: clean_pair_code,
        device_name,
    };

    let resp = client
        .post(&pair_url)
        .json(&payload)
        .send()
        .await
        .map_err(|e| format!("failed to contact hub for pairing: {}", format_error_chain(&e)))?;

    let status = resp.status();
    let body = resp
        .bytes()
        .await
        .map_err(|e| format!("failed to read pairing response: {e}"))?;
    if !status.is_success() {
        let reason = extract_http_error_reason(status, &body);
        return Err(format!("pairing failed (HTTP {}): {reason}", status.as_u16()));
    }

    let result: RoomPairResult = serde_json::from_slice(&body)
        .map_err(|e| format!("invalid pairing response from server: {e}"))?;

    // Persist CA bundle (merging any server-returned CA PEM with the user-approved PEM).
    let mut to_save: Vec<&str> = Vec::new();
    if let Some(ref server_ca) = result.ca_pem {
        if !server_ca.trim().is_empty() {
            to_save.push(server_ca.as_str());
        }
    }
    if let Some(ref user_ca) = trusted_ca_pem {
        if !user_ca.trim().is_empty() {
            to_save.push(user_ca.as_str());
        }
    }
    if let Some(merged) = merge_pem_bundles(&to_save)? {
        let dir = trusted_ca_dir()?;
        save_trusted_ca_in(&dir, base.as_str(), &merged)?;
    }

    // Persist device token into OS Keychain under the room secret service.
    super::secrets::secrets_set(
        app.clone(),
        ROOM_SECRET_SERVICE.to_string(),
        ROOM_V1_SECRET_ACCOUNT.to_string(),
        result.device_token.clone(),
    )
    .await?;
    if result.v2_enabled {
        super::secrets::secrets_set(
            app,
            ROOM_SECRET_SERVICE.to_string(),
            ROOM_V2_SECRET_ACCOUNT.to_string(),
            result.device_token.clone(),
        )
        .await?;
    }

    Ok(result)
}

#[tauri::command]
pub async fn room_http_request(
    url: String,
    method: String,
    headers: Option<HashMap<String, String>>,
    body: Option<String>,
) -> Result<RoomHttpResponse, String> {
    let parsed_url = parse_http_request_url(&url)?;
    let http_method = parse_http_method(&method)?;

    if let Some(ref payload) = body {
        if payload.len() > MAX_HTTP_BODY_BYTES {
            return Err("request body exceeds 1 MiB limit".to_string());
        }
    }

    let saved_ca = load_saved_ca_for(parsed_url.as_str());
    let mut extra_pems: Vec<&str> = Vec::new();
    if let Some(ref pem) = saved_ca {
        extra_pems.push(pem.as_str());
    }

    let client = build_reqwest_client(&extra_pems, PROBE_CONNECT_TIMEOUT, PAIR_TIMEOUT)?;
    let mut req = client.request(http_method, parsed_url);

    if let Some(hdrs) = headers {
        for (k, v) in hdrs {
            let name = reqwest::header::HeaderName::from_bytes(k.as_bytes())
                .map_err(|_| format!("invalid header name '{k}'"))?;
            let val = reqwest::header::HeaderValue::from_str(&v)
                .map_err(|_| format!("invalid value for header '{k}'"))?;
            req = req.header(name, val);
        }
    }

    if let Some(payload) = body {
        req = req.body(payload);
    }

    let mut resp = req
        .send()
        .await
        .map_err(|e| format!("room HTTP request failed: {}", format_error_chain(&e)))?;

    let status = resp.status().as_u16();
    let mut buf = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("failed to read room HTTP response: {e}"))?
    {
        if buf.len().saturating_add(chunk.len()) > MAX_HTTP_BODY_BYTES {
            return Err("room HTTP response exceeds 1 MiB limit".to_string());
        }
        buf.extend_from_slice(&chunk);
    }

    let body_text = String::from_utf8_lossy(&buf).into_owned();
    Ok(RoomHttpResponse {
        status,
        body: body_text,
    })
}

#[tauri::command]
pub async fn room_ws_connect(
    app: AppHandle,
    state: State<'_, RoomBridgeState>,
    channel: String,
    url: String,
    protocol: Option<String>,
    token: Option<String>,
    ca_pem: Option<String>,
) -> Result<(), String> {
    let ch = RoomChannel::parse(&channel)?;
    let ws_url = normalize_ws_url(&url)?;

    // Close any previous socket on this channel before opening a new one.
    state.inner.close_channel(ch);

    let saved_ca = load_saved_ca_for(ws_url.as_str());
    let mut extra_pems: Vec<&str> = Vec::new();
    if let Some(ref pem) = saved_ca {
        extra_pems.push(pem.as_str());
    }
    if let Some(ref pem) = ca_pem {
        if !pem.trim().is_empty() {
            parse_pem_certs(pem)?;
            extra_pems.push(pem.as_str());
        }
    }

    let tls_config = build_rustls_client_config(&extra_pems)?;
    let mut request = ws_url
        .as_str()
        .into_client_request()
        .map_err(|e| format!("invalid WebSocket request: {e}"))?;

    if let Some(proto) = protocol.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let val = HeaderValue::from_str(proto)
            .map_err(|_| "invalid Sec-WebSocket-Protocol header".to_string())?;
        request
            .headers_mut()
            .insert(header::SEC_WEBSOCKET_PROTOCOL, val);
    }

    if let Some(tok) = token.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let val = HeaderValue::from_str(&format!("Bearer {tok}"))
            .map_err(|_| "invalid Authorization token header".to_string())?;
        request.headers_mut().insert(header::AUTHORIZATION, val);
    }

    let connector = tokio_tungstenite::Connector::Rustls(Arc::new(tls_config));
    let dial = tokio_tungstenite::connect_async_tls_with_config(
        request,
        None,
        false,
        Some(connector),
    );
    let (socket, _resp) = match tokio::time::timeout(WS_CONNECT_TIMEOUT, dial).await {
        Ok(Ok(pair)) => pair,
        Ok(Err(e)) => {
            return Err(format!("WebSocket connect failed: {e}"));
        }
        Err(_) => {
            return Err("WebSocket connect timed out".to_string());
        }
    };

    let (mut sink, mut stream) = socket.split();
    let (tx, mut rx) = mpsc::channel::<String>(WS_SEND_QUEUE_CAP);
    let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
    let conn_id = state.inner.next_conn_id();
    let inner = Arc::clone(&state.inner);
    let app_for_task = app.clone();

    let task = tauri::async_runtime::spawn(async move {
        let mut final_state: &'static str = "closed";
        let mut final_reason: Option<String> = None;

        loop {
            tokio::select! {
                _ = &mut shutdown_rx => {
                    let _ = sink.send(WsMessage::Close(None)).await;
                    break;
                }
                outbound = rx.recv() => {
                    match outbound {
                        Some(text) => {
                            if let Err(e) = sink.send(WsMessage::Text(text.into())).await {
                                final_state = "error";
                                final_reason = Some(format!("WebSocket send failed: {e}"));
                                break;
                            }
                        }
                        None => {
                            let _ = sink.send(WsMessage::Close(None)).await;
                            break;
                        }
                    }
                }
                inbound = stream.next() => {
                    match inbound {
                        Some(Ok(WsMessage::Text(text))) => {
                            let _ = app_for_task.emit(
                                ch.msg_event(),
                                RoomMsgEvent { text: text.to_string() },
                            );
                        }
                        Some(Ok(WsMessage::Ping(payload))) => {
                            let _ = sink.send(WsMessage::Pong(payload)).await;
                        }
                        Some(Ok(WsMessage::Pong(_)))
                        | Some(Ok(WsMessage::Binary(_)))
                        | Some(Ok(WsMessage::Frame(_))) => {}
                        Some(Ok(WsMessage::Close(frame))) => {
                            final_reason = frame
                                .map(|f| f.reason.to_string())
                                .filter(|s| !s.is_empty());
                            break;
                        }
                        Some(Err(e)) => {
                            final_state = "error";
                            final_reason = Some(format!("WebSocket error: {e}"));
                            break;
                        }
                        None => break,
                    }
                }
            }
        }

        if inner.remove_if_matching(ch, conn_id) {
            if final_state == "error" {
                emit_status(&app_for_task, ch, "error", final_reason.clone());
                emit_status(&app_for_task, ch, "closed", final_reason);
            } else {
                emit_status(&app_for_task, ch, "closed", final_reason);
            }
        }
    });

    state.inner.replace(
        ch,
        ActiveWs {
            conn_id,
            tx,
            shutdown: Some(shutdown_tx),
            task,
        },
    );
    emit_status(&app, ch, "open", None);
    Ok(())
}

#[tauri::command]
pub async fn room_ws_send(
    state: State<'_, RoomBridgeState>,
    channel: String,
    text: String,
) -> Result<(), String> {
    let ch = RoomChannel::parse(&channel)?;
    let tx = state
        .inner
        .sender(ch)
        .ok_or_else(|| format!("room channel '{}' is not connected", ch.as_str()))?;
    tx.try_send(text)
        .map_err(|e| format!("failed to send on room channel '{}': {e}", ch.as_str()))
}

#[tauri::command]
pub async fn room_ws_close(
    app: AppHandle,
    state: State<'_, RoomBridgeState>,
    channel: String,
) -> Result<(), String> {
    let ch = RoomChannel::parse(&channel)?;
    if state.inner.close_channel(ch) {
        emit_status(&app, ch, "closed", None);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn der_tlv(tag: u8, value: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        let len = value.len();
        if len < 0x80 {
            out.push(len as u8);
        } else if len <= 0xFF {
            out.push(0x81);
            out.push(len as u8);
        } else {
            out.push(0x82);
            out.push((len >> 8) as u8);
            out.push((len & 0xFF) as u8);
        }
        out.extend_from_slice(value);
        out
    }

    fn der_name(entries: &[(&[u8], &str)]) -> Vec<u8> {
        let mut body = Vec::new();
        for (oid, val) in entries {
            let mut atv = Vec::new();
            atv.extend_from_slice(&der_tlv(0x06, oid));
            atv.extend_from_slice(&der_tlv(0x0C, val.as_bytes()));
            let seq = der_tlv(0x30, &atv);
            body.extend_from_slice(&der_tlv(0x31, &seq));
        }
        der_tlv(0x30, &body)
    }

    fn synthetic_cert_der(issuer: &[(&[u8], &str)], subject: &[(&[u8], &str)]) -> Vec<u8> {
        let mut tbs = Vec::new();
        // version [0] EXPLICIT INTEGER 2 (v3)
        tbs.extend_from_slice(&der_tlv(0xA0, &der_tlv(0x02, &[0x02])));
        // serialNumber INTEGER 1
        tbs.extend_from_slice(&der_tlv(0x02, &[0x01]));
        // signature AlgorithmIdentifier SEQUENCE
        tbs.extend_from_slice(&der_tlv(0x30, &[0x06, 0x03, 0x55, 0x04, 0x03]));
        // issuer Name
        tbs.extend_from_slice(&der_name(issuer));
        // validity SEQUENCE
        tbs.extend_from_slice(&der_tlv(0x30, &[]));
        // subject Name
        tbs.extend_from_slice(&der_name(subject));
        let tbs_seq = der_tlv(0x30, &tbs);

        let mut cert = Vec::new();
        cert.extend_from_slice(&tbs_seq);
        cert.extend_from_slice(&der_tlv(0x30, &[]));
        cert.extend_from_slice(&der_tlv(0x03, &[0x00]));
        der_tlv(0x30, &cert)
    }

    #[test]
    fn sanitize_host_port_handles_normal_and_ipv6_urls() {
        assert_eq!(
            sanitize_host_port("https://100.64.0.16:8099").unwrap(),
            "100.64.0.16_8099"
        );
        assert_eq!(
            sanitize_host_port("https://Hub.Example.COM/").unwrap(),
            "hub.example.com_443"
        );
        assert_eq!(
            sanitize_host_port("http://localhost:3000/room").unwrap(),
            "localhost_3000"
        );
        assert_eq!(
            sanitize_host_port("100.64.0.16:8099").unwrap(),
            "100.64.0.16_8099"
        );
        assert_eq!(
            sanitize_host_port("https://[::1]:8099").unwrap(),
            "__1_8099"
        );
    }

    #[test]
    fn sanitize_host_port_blocks_traversal_and_bad_schemes() {
        assert!(sanitize_host_port("https://..").is_err());
        assert!(sanitize_host_port("https://foo..bar:8099").is_err());
        assert!(sanitize_host_port("file:///etc/passwd").is_err());
        assert!(sanitize_host_port("javascript:alert(1)").is_err());
        assert!(sanitize_host_port("").is_err());
    }

    #[test]
    fn normalize_urls_converts_schemes_cleanly() {
        let http = normalize_http_base_url("wss://100.64.0.16:8099/").unwrap();
        assert_eq!(http.as_str(), "https://100.64.0.16:8099/");

        let ws = normalize_ws_url("https://100.64.0.16:8099/room/client").unwrap();
        assert_eq!(ws.as_str(), "wss://100.64.0.16:8099/room/client");

        let ws_plain = normalize_ws_url("http://127.0.0.1:8099/room/client").unwrap();
        assert_eq!(ws_plain.as_str(), "ws://127.0.0.1:8099/room/client");
    }

    #[test]
    fn sha256_fingerprint_formats_uppercase_colon_hex() {
        let fp = sha256_fingerprint(b"phantom");
        assert_eq!(fp.len(), 32 * 3 - 1);
        assert!(fp.split(':').all(|p| p.len() == 2 && p.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_lowercase())));
        assert_eq!(
            sha256_fingerprint(b""),
            "E3:B0:C4:42:98:FC:1C:14:9A:FB:F4:C8:99:6F:B9:24:27:AE:41:E4:64:9B:93:4C:A4:95:99:1B:78:52:B8:55"
        );
    }

    #[test]
    fn der_pem_roundtrip_and_x509_summary() {
        let der = synthetic_cert_der(
            &[(&[0x55, 0x04, 0x03], "Phantom Mesh CA"), (&[0x55, 0x04, 0x0A], "Phantom")],
            &[(&[0x55, 0x04, 0x03], "hub.local")],
        );
        let pem = der_to_pem(&der);
        let parsed = parse_pem_certs(&pem).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].as_ref(), der.as_slice());

        let summary = extract_cert_summary(&der);
        assert_eq!(summary.issuer, "CN=Phantom Mesh CA, O=Phantom");
        assert_eq!(summary.subject, "CN=hub.local");
        assert_eq!(summary.sha256, pem_sha256_fingerprint(&pem).unwrap());
    }

    #[test]
    fn malformed_der_never_panics_and_falls_back() {
        let summary = extract_cert_summary(&[0x30, 0x82, 0xFF, 0xFF]);
        assert_eq!(summary.subject, "Unknown");
        assert_eq!(summary.issuer, "Unknown");
        assert!(!summary.sha256.is_empty());

        assert!(parse_pem_certs("not a pem").is_err());
        assert!(parse_pem_certs("").is_err());
    }

    #[test]
    fn probe_result_serializes_without_tag_collision() {
        let ok_json = serde_json::to_value(RoomProbeResult::Ok {
            room: Some("main".to_string()),
            peer: Some("mac-hub".to_string()),
            v2_enabled: true,
            has_ca: true,
        })
        .unwrap();
        assert_eq!(ok_json["status"], "ok");
        assert_eq!(ok_json["room"], "main");
        assert_eq!(ok_json["peer"], "mac-hub");
        assert_eq!(ok_json["v2Enabled"], true);
        assert_eq!(ok_json["hasCa"], true);

        let untrusted_json = serde_json::to_value(RoomProbeResult::UntrustedCert {
            sha256: "AA:BB".to_string(),
            subject: "CN=hub".to_string(),
            issuer: "CN=Phantom CA".to_string(),
            pem: "-----BEGIN CERTIFICATE-----\n".to_string(),
        })
        .unwrap();
        assert_eq!(untrusted_json["status"], "untrusted_cert");
        assert_eq!(untrusted_json["sha256"], "AA:BB");

        let http_err_json = serde_json::to_value(RoomProbeResult::HttpError {
            http_status: 404,
            reason: "Not Found".to_string(),
        })
        .unwrap();
        assert_eq!(http_err_json["status"], "http_error");
        assert_eq!(http_err_json["httpStatus"], 404);
        assert_eq!(http_err_json["reason"], "Not Found");
        let roundtrip: RoomProbeResult = serde_json::from_value(http_err_json).unwrap();
        assert_eq!(
            roundtrip,
            RoomProbeResult::HttpError {
                http_status: 404,
                reason: "Not Found".to_string(),
            }
        );

        let pair_json = serde_json::to_value(RoomPairResult {
            device_id: "dev-1".to_string(),
            device_token: "tok".to_string(),
            user: "sam".to_string(),
            role: "admin".to_string(),
            room: "main".to_string(),
            v2_enabled: true,
            ca_pem: None,
        })
        .unwrap();
        assert_eq!(pair_json["deviceId"], "dev-1");
        assert_eq!(pair_json["deviceToken"], "tok");
        assert_eq!(pair_json["v2Enabled"], true);
        assert!(pair_json.get("caPem").is_none());
    }

    #[test]
    fn save_and_load_trusted_ca_persists_with_0600_mode() {
        let dir = tempfile::tempdir().unwrap();
        let der = synthetic_cert_der(&[(&[0x55, 0x04, 0x03], "CA")], &[(&[0x55, 0x04, 0x03], "CA")]);
        let pem = der_to_pem(&der);
        let url = "https://100.64.0.16:8099";

        assert!(load_trusted_ca_in(dir.path(), url).unwrap().is_none());
        let fp = save_trusted_ca_in(dir.path(), url, &pem).unwrap();
        assert_eq!(fp, sha256_fingerprint(&der));

        let loaded = load_trusted_ca_in(dir.path(), url).unwrap().unwrap();
        assert_eq!(loaded, pem);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file_path = dir.path().join("100.64.0.16_8099.pem");
            let mode = std::fs::metadata(&file_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn merge_pem_bundles_deduplicates_certs() {
        let der_a = synthetic_cert_der(&[(&[0x55, 0x04, 0x03], "A")], &[(&[0x55, 0x04, 0x03], "A")]);
        let der_b = synthetic_cert_der(&[(&[0x55, 0x04, 0x03], "B")], &[(&[0x55, 0x04, 0x03], "B")]);
        let pem_a = der_to_pem(&der_a);
        let pem_b = der_to_pem(&der_b);

        let merged = merge_pem_bundles(&[&pem_a, &pem_b, &pem_a])
            .unwrap()
            .unwrap();
        let certs = parse_pem_certs(&merged).unwrap();
        assert_eq!(certs.len(), 2);
        assert_eq!(certs[0].as_ref(), der_a.as_slice());
        assert_eq!(certs[1].as_ref(), der_b.as_slice());
    }

    #[test]
    fn build_rustls_client_config_succeeds_and_rejects_bad_pem() {
        assert!(build_rustls_client_config(&[]).is_ok());
        assert!(build_rustls_client_config(&["not-a-valid-pem"]).is_err());
    }

    #[test]
    fn room_channel_parse_accepts_only_v1_and_v2() {
        assert_eq!(RoomChannel::parse("v1").unwrap(), RoomChannel::V1);
        assert_eq!(RoomChannel::parse("v2").unwrap(), RoomChannel::V2);
        assert!(RoomChannel::parse("v3").is_err());
        assert!(RoomChannel::parse("").is_err());
    }

    #[test]
    fn http_request_validation_and_response_serialization() {
        let u = parse_http_request_url("https://100.64.0.16:8099/api/room/devices?all=1").unwrap();
        assert_eq!(u.scheme(), "https");
        assert_eq!(u.path(), "/api/room/devices");
        assert_eq!(u.query(), Some("all=1"));
        assert!(parse_http_request_url("file:///etc/passwd").is_err());
        assert!(parse_http_request_url("wss://hub.local/room").is_err());
        assert!(parse_http_request_url("").is_err());

        assert_eq!(parse_http_method("get").unwrap(), reqwest::Method::GET);
        assert_eq!(parse_http_method("POST").unwrap(), reqwest::Method::POST);
        assert_eq!(parse_http_method("PATCH").unwrap(), reqwest::Method::PATCH);
        assert_eq!(parse_http_method("DELETE").unwrap(), reqwest::Method::DELETE);
        assert!(parse_http_method("TRACE").is_err());
        assert!(parse_http_method("CONNECT").is_err());

        let resp_json = serde_json::to_value(RoomHttpResponse {
            status: 200,
            body: "{\"ok\":true}".to_string(),
        })
        .unwrap();
        assert_eq!(resp_json["status"], 200);
        assert_eq!(resp_json["body"], "{\"ok\":true}");
    }

    fn generate_self_signed_pair(dir: &Path, cn: &str) -> Option<(String, String)> {
        let cert_path = dir.join(format!("{cn}.crt"));
        let key_path = dir.join(format!("{cn}.key"));
        let status = std::process::Command::new("openssl")
            .args([
                "req",
                "-x509",
                "-newkey",
                "rsa:2048",
                "-sha256",
                "-days",
                "1",
                "-nodes",
                "-keyout",
                key_path.to_str()?,
                "-out",
                cert_path.to_str()?,
                "-subj",
                &format!("/CN={cn}"),
                "-addext",
                "subjectAltName=IP:127.0.0.1,DNS:localhost",
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .ok()?;
        if !status.success() {
            return None;
        }
        let cert_pem = std::fs::read_to_string(&cert_path).ok()?;
        let key_pem = std::fs::read_to_string(&key_path).ok()?;
        Some((cert_pem, key_pem))
    }

    fn generate_ca_and_leaf(dir: &Path) -> Option<(String, String, String)> {
        let ca_cert = dir.join("ca.pem");
        let ca_key = dir.join("ca-key.pem");
        let leaf_csr = dir.join("leaf.csr");
        let leaf_cert = dir.join("leaf.pem");
        let leaf_key = dir.join("leaf-key.pem");
        let ext_file = dir.join("leaf.ext");
        std::fs::write(
            &ext_file,
            "subjectAltName=IP:127.0.0.1,DNS:localhost\nbasicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\n",
        )
        .ok()?;

        let run = |args: &[&str]| -> Option<()> {
            let ok = std::process::Command::new("openssl")
                .args(args)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .ok()?
                .success();
            if ok { Some(()) } else { None }
        };

        run(&[
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-sha256",
            "-days",
            "1",
            "-nodes",
            "-keyout",
            ca_key.to_str()?,
            "-out",
            ca_cert.to_str()?,
            "-subj",
            "/CN=Phantom Test CA",
            "-addext",
            "basicConstraints=critical,CA:TRUE,pathlen:0",
            "-addext",
            "keyUsage=critical,keyCertSign,cRLSign",
        ])?;
        run(&[
            "req",
            "-new",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-keyout",
            leaf_key.to_str()?,
            "-out",
            leaf_csr.to_str()?,
            "-subj",
            "/CN=phantom-ca-leaf",
        ])?;
        run(&[
            "x509",
            "-req",
            "-in",
            leaf_csr.to_str()?,
            "-CA",
            ca_cert.to_str()?,
            "-CAkey",
            ca_key.to_str()?,
            "-CAcreateserial",
            "-days",
            "1",
            "-sha256",
            "-out",
            leaf_cert.to_str()?,
            "-extfile",
            ext_file.to_str()?,
        ])?;

        Some((
            std::fs::read_to_string(&ca_cert).ok()?,
            std::fs::read_to_string(&leaf_cert).ok()?,
            std::fs::read_to_string(&leaf_key).ok()?,
        ))
    }

    async fn run_duplex_handshake(
        server_cfg: Arc<rustls::ServerConfig>,
        client_cfg: Arc<rustls::ClientConfig>,
        server_name: &str,
    ) -> Result<String, std::io::Error> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let acceptor = tokio_rustls::TlsAcceptor::from(server_cfg);
        let server_task = tokio::spawn(async move {
            let Ok(mut tls) = acceptor.accept(server_io).await else {
                return;
            };
            let _ = tls.write_all(b"pong").await;
            let _ = tls.shutdown().await;
        });

        let connector = TlsConnector::from(client_cfg);
        let name = ServerName::try_from(server_name.to_string()).unwrap();
        let res = match connector.connect(name, client_io).await {
            Ok(mut tls) => {
                let mut buf = Vec::new();
                let _ = tls.read_to_end(&mut buf).await;
                Ok(String::from_utf8_lossy(&buf).into_owned())
            }
            Err(e) => Err(e),
        };
        let _ = server_task.await;
        res
    }

    #[test]
    fn tls_handshake_verifies_self_signed_and_ca_signed_certs_and_rejects_untrusted() {
        let dir = tempfile::tempdir().unwrap();
        let Some((self_cert_pem, self_key_pem)) =
            generate_self_signed_pair(dir.path(), "phantom-test-hub")
        else {
            return;
        };
        let Some((other_cert_pem, _)) = generate_self_signed_pair(dir.path(), "phantom-other-ca")
        else {
            return;
        };
        let Some((ca_pem, leaf_cert_pem, leaf_key_pem)) = generate_ca_and_leaf(dir.path()) else {
            return;
        };

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let make_server_cfg = |cert_pem: &str, key_pem: &str| {
                let certs = parse_pem_certs(cert_pem).unwrap();
                let mut key_cursor = std::io::Cursor::new(key_pem.as_bytes());
                let key = rustls_pemfile::private_key(&mut key_cursor)
                    .unwrap()
                    .expect("private key");
                let provider = Arc::new(rustls::crypto::ring::default_provider());
                Arc::new(
                    rustls::ServerConfig::builder_with_provider(provider)
                        .with_safe_default_protocol_versions()
                        .unwrap()
                        .with_no_client_auth()
                        .with_single_cert(certs, key)
                        .unwrap(),
                )
            };

            // --- Part A: Self-signed server cert ---
            let self_server = make_server_cfg(&self_cert_pem, &self_key_pem);

            // 1. Default strict config rejects untrusted self-signed cert.
            let default_cfg = Arc::new(build_rustls_client_config(&[]).unwrap());
            let err = run_duplex_handshake(Arc::clone(&self_server), default_cfg, "127.0.0.1")
                .await
                .unwrap_err();
            assert!(
                error_looks_like_tls_cert(&err),
                "expected TLS cert error, got: {err}"
            );

            // 2. Probe-only CapturingCertVerifier records the cert chain and aborts handshake.
            let (verifier, captured) = CapturingCertVerifier::new();
            let probe_cfg = Arc::new(
                rustls::ClientConfig::builder_with_provider(Arc::new(
                    rustls::crypto::ring::default_provider(),
                ))
                .with_safe_default_protocol_versions()
                .unwrap()
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(verifier))
                .with_no_client_auth(),
            );
            assert!(
                run_duplex_handshake(Arc::clone(&self_server), probe_cfg, "127.0.0.1")
                    .await
                    .is_err(),
                "probe verifier must always abort before app data"
            );
            let chain = captured.lock().unwrap().take().expect("captured cert");
            let summary = extract_cert_summary(chain[0].as_ref());
            assert_eq!(summary.subject, "CN=phantom-test-hub");
            assert_eq!(summary.issuer, "CN=phantom-test-hub");
            assert_eq!(summary.sha256, pem_sha256_fingerprint(&self_cert_pem).unwrap());
            let captured_pem = der_to_pem(chain[0].as_ref());

            // 3. Trusting an unrelated CA still fails TLS verification.
            let wrong_cfg = Arc::new(build_rustls_client_config(&[&other_cert_pem]).unwrap());
            assert!(
                run_duplex_handshake(Arc::clone(&self_server), wrong_cfg, "127.0.0.1")
                    .await
                    .is_err()
            );

            // 4. Trusting the captured self-signed cert succeeds.
            let trusted_self_cfg = Arc::new(build_rustls_client_config(&[&captured_pem]).unwrap());
            let reply = run_duplex_handshake(self_server, trusted_self_cfg, "127.0.0.1")
                .await
                .unwrap();
            assert_eq!(reply, "pong");

            // --- Part B: Private-CA-signed leaf cert (server sends only leaf) ---
            let ca_leaf_server = make_server_cfg(&leaf_cert_pem, &leaf_key_pem);

            // 1. Default strict config rejects CA-signed leaf cert.
            let default_cfg = Arc::new(build_rustls_client_config(&[]).unwrap());
            assert!(
                run_duplex_handshake(Arc::clone(&ca_leaf_server), default_cfg, "127.0.0.1")
                    .await
                    .is_err()
            );

            // 2. Trusting the private CA validates the leaf cert via WebPKI.
            let ca_cfg = Arc::new(build_rustls_client_config(&[&ca_pem]).unwrap());
            let reply = run_duplex_handshake(Arc::clone(&ca_leaf_server), ca_cfg, "127.0.0.1")
                .await
                .unwrap();
            assert_eq!(reply, "pong");

            // 3. Pinning the exact captured leaf cert (before receiving ca.pem) also succeeds.
            let pinned_leaf_cfg = Arc::new(build_rustls_client_config(&[&leaf_cert_pem]).unwrap());
            let reply =
                run_duplex_handshake(Arc::clone(&ca_leaf_server), pinned_leaf_cfg, "127.0.0.1")
                    .await
                    .unwrap();
            assert_eq!(reply, "pong");

            // 4. Trusting an unrelated CA still rejects the CA-signed leaf cert.
            let wrong_cfg = Arc::new(build_rustls_client_config(&[&other_cert_pem]).unwrap());
            assert!(
                run_duplex_handshake(ca_leaf_server, wrong_cfg, "127.0.0.1")
                    .await
                    .is_err()
            );
        });
    }

    #[test]
    fn probe_reports_unreachable_on_closed_port() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            drop(listener);

            let res = probe_hub_in(None, &format!("http://127.0.0.1:{port}"), None)
                .await
                .unwrap();
            match res {
                RoomProbeResult::Unreachable { reason } => assert!(!reason.is_empty()),
                other => panic!("expected Unreachable, got {other:?}"),
            }
        });
    }
}
