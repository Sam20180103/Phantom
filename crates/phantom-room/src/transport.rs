use super::*;
use axum::{
    extract::ws::{Message, WebSocket, WebSocketUpgrade},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use subtle::ConstantTimeEq;
use tokio::sync::watch;

const SESSION_TOKEN_SENTINEL: &str = "__session__";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Credential {
    pub token: String,
    pub principal: Principal,
    #[serde(default)]
    pub features: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthIdentity {
    pub principal: Principal,
    pub auth_id: Option<String>,
    pub features: Vec<String>,
}

impl From<Principal> for AuthIdentity {
    fn from(principal: Principal) -> Self {
        Self {
            principal,
            auth_id: None,
            features: Vec::new(),
        }
    }
}

pub trait DynamicAuth: Send + Sync {
    fn resolve_token(&self, token: &str) -> Option<Principal>;

    fn resolve_identity(&self, token: &str) -> Option<AuthIdentity> {
        self.resolve_token(token).map(AuthIdentity::from)
    }

    fn is_auth_id_active(&self, _auth_id: &str) -> bool {
        true
    }

    fn lookup_principal(&self, _principal_id: &str) -> Option<AuthIdentity> {
        None
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    room_id: String,
    data_dir: PathBuf,
    credentials: Vec<Credential>,
}

struct ActiveConnection {
    principal: Principal,
    auth_id: Option<String>,
    features: Vec<String>,
    shutdown: watch::Sender<bool>,
}

#[derive(Default)]
struct ConnectionRegistry {
    next_id: AtomicU64,
    active: Mutex<HashMap<u64, ActiveConnection>>,
}

impl ConnectionRegistry {
    fn register(
        &self,
        principal: Principal,
        auth_id: Option<String>,
        features: Vec<String>,
    ) -> (u64, watch::Receiver<bool>) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = watch::channel(false);
        let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        active.insert(
            id,
            ActiveConnection {
                principal,
                auth_id,
                features,
                shutdown: tx,
            },
        );
        (id, rx)
    }

    fn unregister(&self, id: u64) {
        let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        active.remove(&id);
    }

    fn disconnect_where(&self, pred: impl Fn(&ActiveConnection) -> bool) -> usize {
        let mut senders = Vec::new();
        {
            let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
            let ids: Vec<u64> = active
                .iter()
                .filter_map(|(&id, conn)| pred(conn).then_some(id))
                .collect();
            for id in ids {
                if let Some(conn) = active.remove(&id) {
                    senders.push(conn.shutdown);
                }
            }
        }
        let count = senders.len();
        for tx in senders {
            let _ = tx.send(true);
        }
        count
    }

    fn find_principal(&self, principal_id: &str) -> Option<AuthIdentity> {
        let active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        active
            .values()
            .find(|conn| conn.principal.principal_id == principal_id)
            .map(|conn| AuthIdentity {
                principal: conn.principal.clone(),
                auth_id: conn.auth_id.clone(),
                features: conn.features.clone(),
            })
    }

    fn count(&self) -> usize {
        self.active.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

struct ConnectionGuard<'a> {
    connections: &'a ConnectionRegistry,
    id: u64,
}

impl Drop for ConnectionGuard<'_> {
    fn drop(&mut self) {
        self.connections.unregister(self.id);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HelloToken<'a> {
    Session,
    Explicit(&'a str),
}

fn validate_principal(principal: &Principal) -> Result<()> {
    let id = &principal.principal_id;
    check(!id.trim().is_empty() && id != "hub", "invalid credential")
}

fn validate_static_credentials(credentials: &[Credential]) -> Result<()> {
    let mut ids = BTreeSet::new();
    let mut tokens = BTreeSet::new();
    for c in credentials {
        validate_principal(&c.principal)?;
        let id = &c.principal.principal_id;
        check(
            c.token.len() >= 24 && tokens.insert(&c.token) && ids.insert(id),
            "invalid credential",
        )?;
    }
    Ok(())
}

fn parse_hello_token(hello: &V) -> Result<HelloToken<'_>> {
    match hello.get("token") {
        None | Some(V::Null) => Ok(HelloToken::Session),
        Some(V::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() || trimmed == SESSION_TOKEN_SENTINEL {
                Ok(HelloToken::Session)
            } else {
                Ok(HelloToken::Explicit(trimmed))
            }
        }
        Some(_) => Err("invalid"),
    }
}

fn resolve_handshake_auth(
    token: HelloToken<'_>,
    preauth: Option<AuthIdentity>,
    resolver: Option<&dyn DynamicAuth>,
    static_credentials: &[Credential],
) -> Result<(AuthIdentity, bool)> {
    match token {
        HelloToken::Session => {
            let identity = preauth.ok_or("unauthorized")?;
            validate_principal(&identity.principal).map_err(|_| "unauthorized")?;
            Ok((identity, false))
        }
        HelloToken::Explicit(raw) => {
            if let Some(identity) = resolver.and_then(|r| r.resolve_identity(raw)) {
                validate_principal(&identity.principal).map_err(|_| "unauthorized")?;
                return Ok((identity, true));
            }
            let cred = static_credentials
                .iter()
                .find(|c| bool::from(c.token.as_bytes().ct_eq(raw.as_bytes())))
                .ok_or("unauthorized")?;
            Ok((
                AuthIdentity {
                    principal: cred.principal.clone(),
                    auth_id: None,
                    features: cred.features.clone(),
                },
                false,
            ))
        }
    }
}

fn negotiate_features(
    hello: &V,
    identity: &AuthIdentity,
    peer: bool,
) -> Result<Vec<&'static str>> {
    let p = &identity.principal;
    let executor = matches!(p.kind, Kind::Agent | Kind::ExternalBot);
    check(!peer || executor, "forbidden")?;
    let features: Vec<_> = [
        "task.v2",
        "decision.v2",
        "artifact.sha256",
        "terminal.inject",
    ]
    .into_iter()
    .filter(|s| {
        includes(&hello["features"], s) && (*s != "terminal.inject" || p.kind == Kind::Agent)
    })
    .collect();
    if executor {
        check(
            identity.features.iter().all(|s| features.contains(&s.as_str())),
            "unsupported",
        )?;
    }
    Ok(features)
}

pub struct Service {
    profiles: Vec<schedule::CandidateProfile>,
    room_id: String,
    static_credentials: Vec<Credential>,
    resolver: Option<Arc<dyn DynamicAuth>>,
    hub: Mutex<Hub>,
    changed: watch::Sender<()>,
    connections: ConnectionRegistry,
}

pub fn requested(ws: &WebSocketUpgrade) -> bool {
    ws.requested_protocols().any(|v| v == "room.v2")
}

impl Service {
    pub fn from_env() -> Result<Option<Arc<Self>>> {
        Self::from_env_with_auth(None)
    }

    pub fn from_env_with_auth(
        resolver: Option<Arc<dyn DynamicAuth>>,
    ) -> Result<Option<Arc<Self>>> {
        let Some(path) = std::env::var_os("PHANTOM_ROOM_V2_CONFIG") else {
            return Ok(None);
        };
        let bytes = std::fs::read(path).map_err(|_| "cannot read Room v2 config")?;
        let config: Config =
            serde_json::from_slice(&bytes).map_err(|_| "invalid Room v2 config")?;
        Self::open(config.room_id, config.data_dir, config.credentials, resolver).map(Some)
    }

    pub fn open(
        room_id: String,
        data_dir: PathBuf,
        static_credentials: Vec<Credential>,
        resolver: Option<Arc<dyn DynamicAuth>>,
    ) -> Result<Arc<Self>> {
        Self::open_with_profiles(room_id, data_dir, static_credentials, resolver, vec![])
    }
    pub fn open_with_profiles(
        room_id: String,
        data_dir: PathBuf,
        static_credentials: Vec<Credential>,
        resolver: Option<Arc<dyn DynamicAuth>>,
        profiles: Vec<schedule::CandidateProfile>,
    ) -> Result<Arc<Self>> {
        let mut ids = BTreeSet::new();
        for profile in &profiles {
            check(
                !profile.principal_id.trim().is_empty() && ids.insert(&profile.principal_id),
                "invalid schedule profile",
            )?;
        }
        validate_static_credentials(&static_credentials)?;
        let hub = Hub::open(&data_dir, &room_id)?;
        Ok(Arc::new(Self {
            room_id,
            static_credentials,
            resolver,
            profiles,
            hub: Mutex::new(hub),
            changed: watch::channel(()).0,
            connections: ConnectionRegistry::default(),
        }))
    }

    // Cached quota can outlive a peer connection or registration. Resolve every
    // proposed executor again, including rooms without explicit profiles.
    fn eligible(&self, mut rec: ScheduleRecommendation) -> ScheduleRecommendation {
        let mut rank = 0;
        rec.candidates.retain_mut(|candidate| {
            if self.find_principal(&candidate.principal_id).is_some_and(|id| {
                matches!(id.principal.kind, Kind::Agent | Kind::ExternalBot)
                    && id.principal.has(Scope::Write)
                    && id.features.iter().any(|f| f == "task.v2")
            }) {
                rank += 1;
                candidate.rank = rank;
                return true;
            }
            rec.excluded.push(ExcludedCandidate {
                principal_id: candidate.principal_id.clone(),
                peer: candidate.peer.clone(),
                reason: "offline_or_unauthorized".into(),
                availability: Availability::Unknown,
                quota: candidate.quota,
                stale: candidate.stale,
            });
            false
        });
        rec
    }

    pub fn uses_token(&self, token: &str) -> bool {
        self.static_credentials
            .iter()
            .any(|c| bool::from(c.token.as_bytes().ct_eq(token.as_bytes())))
    }

    pub fn subscribe(&self) -> watch::Receiver<()> {
        self.changed.subscribe()
    }

    pub async fn local_inbox(self: &Arc<Self>) -> Result<Vec<V>> {
        self.database(|h| h.local_inbox()).await
    }

    pub fn room(&self) -> &str {
        &self.room_id
    }

    pub fn active_connections(&self) -> usize {
        self.connections.count()
    }

    pub async fn disconnect_principal(&self, principal_id: &str) -> usize {
        let count = self
            .connections
            .disconnect_where(|conn| conn.principal.principal_id == principal_id);
        if count > 0 {
            tokio::task::yield_now().await;
        }
        count
    }

    pub async fn disconnect_by_auth_id(&self, auth_id: &str) -> usize {
        let count = self.connections.disconnect_where(|conn| {
            conn.auth_id
                .as_deref()
                .is_some_and(|id| bool::from(id.as_bytes().ct_eq(auth_id.as_bytes())))
        });
        if count > 0 {
            tokio::task::yield_now().await;
        }
        count
    }

    pub async fn sync_events(
        self: &Arc<Self>,
        principal: &Principal,
        after: u64,
    ) -> Result<(Vec<V>, u64)> {
        validate_principal(principal)?;
        let who = principal.clone();
        self.database(move |h| h.sync(&who, after)).await
    }

    pub async fn pending_jobs(self: &Arc<Self>, principal: &Principal) -> Result<Vec<V>> {
        validate_principal(principal)?;
        let who = principal.clone();
        self.database(move |h| h.pending(&who)).await
    }

    /// Check the same target and verifier capabilities as a WebSocket task.
    pub async fn create_task(self: &Arc<Self>, principal: &Principal, message: V) -> Result<V> {
        check(message["kind"] == "task.create", "invalid")?;
        self.capabilities(&message, &[])?;
        self.apply_write(principal, message, false).await
    }

    pub async fn apply_write(
        self: &Arc<Self>,
        principal: &Principal,
        message: V,
        receipt: bool,
    ) -> Result<V> {
        validate_principal(principal)?;
        let who = principal.clone();
        let response = self
            .database(move |h| Ok(h.write_checked(&who, &message, receipt, true)))
            .await?;
        if response["result"] == "ok" {
            self.changed.send_replace(());
        }
        Ok(response)
    }

    pub async fn report_telemetry(
        self: &Arc<Self>,
        principal: &Principal,
        report: TelemetryReport,
        now_secs: i64,
    ) -> Result<EvaluatedTelemetry> {
        validate_principal(principal)?;
        let who = principal.clone();
        let evaluated = self
            .database(move |h| h.report_telemetry(&who, report, now_secs))
            .await?;
        Ok(evaluated)
    }

    pub async fn list_telemetry(
        self: &Arc<Self>,
        now_secs: i64,
    ) -> Result<Vec<EvaluatedTelemetry>> {
        self.database(move |h| h.list_telemetry(now_secs)).await
    }

    pub async fn recommend_schedule(
        self: &Arc<Self>,
        principal: &Principal,
        task_id: String,
        extra_telemetry: Vec<EvaluatedTelemetry>,
        now_secs: i64,
    ) -> Result<ScheduleRecommendation> {
        validate_principal(principal)?;
        let who = principal.clone();
        let profiles = self.profiles.clone();
        self.database(move |h| {
            h.recommend_profiled(&who, &task_id, &profiles, &extra_telemetry, now_secs)
        })
        .await
        .map(|rec| self.eligible(rec))
    }

    pub fn upgrade(self: &Arc<Self>, ws: WebSocketUpgrade, peer: bool) -> Response {
        if peer {
            self.upgrade_inner(ws, true, None)
        } else {
            self.upgrade_authenticated(ws, None)
        }
    }

    pub fn upgrade_authenticated(
        self: &Arc<Self>,
        ws: WebSocketUpgrade,
        preauth: Option<Principal>,
    ) -> Response {
        self.upgrade_authenticated_identity(ws, preauth.map(AuthIdentity::from))
    }

    pub fn upgrade_authenticated_identity(
        self: &Arc<Self>,
        ws: WebSocketUpgrade,
        preauth: Option<AuthIdentity>,
    ) -> Response {
        self.upgrade_inner(ws, false, preauth)
    }

    fn upgrade_inner(
        self: &Arc<Self>,
        ws: WebSocketUpgrade,
        peer: bool,
        preauth: Option<AuthIdentity>,
    ) -> Response {
        if !requested(&ws) {
            return StatusCode::UPGRADE_REQUIRED.into_response();
        }
        let svc = self.clone();
        ws.protocols(["room.v2"])
            .max_message_size(256 * 1024)
            .max_frame_size(256 * 1024)
            .on_upgrade(move |mut socket| async move {
                if let Err("revoked") = svc.serve(&mut socket, peer, preauth).await {
                    close_socket(&mut socket).await;
                }
            })
    }

    fn find_principal(&self, principal_id: &str) -> Option<AuthIdentity> {
        if let Some(identity) = self
            .resolver
            .as_ref()
            .and_then(|r| r.lookup_principal(principal_id))
        {
            return Some(identity);
        }
        if let Some(cred) = self
            .static_credentials
            .iter()
            .find(|c| c.principal.principal_id == principal_id)
        {
            return Some(AuthIdentity {
                principal: cred.principal.clone(),
                auth_id: None,
                features: cred.features.clone(),
            });
        }
        self.connections.find_principal(principal_id)
    }

    async fn database<T: Send + 'static>(
        self: &Arc<Self>,
        f: impl FnOnce(&mut Hub) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let svc = self.clone();
        tokio::task::spawn_blocking(move || {
            let mut h = svc.hub.lock().map_err(|_| "storage_error")?;
            f(&mut h)
        })
        .await
        .map_err(|_| "storage_error")?
    }

    async fn database_checked<T: Send + 'static>(
        self: &Arc<Self>,
        shutdown: &mut watch::Receiver<bool>,
        f: impl FnOnce(&mut Hub) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        if *shutdown.borrow() {
            return Err("revoked");
        }
        tokio::select! {
            biased;
            res = shutdown.wait_for(|&revoked| revoked) => {
                let _ = res;
                Err("revoked")
            }
            res = self.database(f) => res,
        }
    }

    async fn serve(
        self: Arc<Self>,
        ws: &mut WebSocket,
        peer: bool,
        preauth: Option<AuthIdentity>,
    ) -> Result<()> {
        let hello = tokio::time::timeout(Duration::from_secs(5), read(ws))
            .await
            .map_err(|_| "timeout")??;
        check(
            hello["kind"] == "hello"
                && hello["v"] == 2
                && hello["room_id"] == self.room()
                && includes(&hello["features"], "task.v2"),
            "unsupported",
        )?;
        let token = parse_hello_token(&hello)?;
        let (identity, from_dynamic) = resolve_handshake_auth(
            token,
            preauth,
            self.resolver.as_deref(),
            &self.static_credentials,
        )?;
        let features = negotiate_features(&hello, &identity, peer)?;
        let negotiated: Vec<String> = features.iter().map(|s| (*s).to_owned()).collect();
        let (conn_id, mut shutdown) = self.connections.register(
            identity.principal.clone(),
            identity.auth_id.clone(),
            negotiated,
        );
        let _guard = ConnectionGuard {
            connections: &self.connections,
            id: conn_id,
        };
        // Re-check dynamic credentials after registration so revocation racing the handshake cannot slip through.
        if from_dynamic {
            if let HelloToken::Explicit(raw) = token {
                let still_valid = self
                    .resolver
                    .as_ref()
                    .is_some_and(|r| r.resolve_identity(raw).is_some());
                check(still_valid, "unauthorized")?;
            }
        } else if let Some(auth_id) = identity.auth_id.as_deref() {
            if let Some(resolver) = self.resolver.as_ref() {
                check(resolver.is_auth_id_active(auth_id), "unauthorized")?;
            }
        }
        if *shutdown.borrow() {
            return Err("revoked");
        }
        let p = &identity.principal;
        let executor = matches!(p.kind, Kind::Agent | Kind::ExternalBot);
        send_checked(
            ws,
            json!({"v":2,"room_id":self.room(),"kind":"hello","features":features,"principal":p}),
            &mut shutdown,
        )
        .await?;
        let mut changed = self.changed.subscribe();
        let mut after = None;
        let mut sent = BTreeSet::new();
        let mut refresh = false;
        loop {
            if *shutdown.borrow() {
                return Err("revoked");
            }
            if refresh {
                if let Some(mut cursor) = after {
                    // Snapshot jobs with the final event page. A concurrent create after
                    // "synced" must never deliver a job ahead of its task.created event.
                    let pending = loop {
                        let who = p.clone();
                        let (events, next, jobs) = self
                            .database_checked(&mut shutdown, move |h| {
                                let (events, next) = h.sync(&who, cursor)?;
                                let jobs = if executor && cursor == next {
                                    h.pending(&who)?
                                } else {
                                    Vec::new()
                                };
                                Ok((events, next, jobs))
                            })
                            .await?;
                        for e in events {
                            if !features.contains(&"decision.v2")
                                && e["kind"]
                                    .as_str()
                                    .is_some_and(|k| k.starts_with("decision."))
                            {
                                continue;
                            }
                            send_checked(ws, json!({"kind":"event","event":e}), &mut shutdown)
                                .await?;
                        }
                        if cursor == next {
                            break jobs;
                        }
                        cursor = next;
                    };
                    after = Some(cursor);
                    send_checked(
                        ws,
                        json!({"v":2,"kind":"synced","room_id":self.room(),"after":cursor}),
                        &mut shutdown,
                    )
                    .await?;
                    if executor {
                        let mut current = BTreeSet::new();
                        for job in pending {
                            let key = (
                                job["delivery_id"].to_string(),
                                job["kind"].to_string(),
                                job["retry"].to_string(),
                            );
                            if job["data"]["artifacts"]
                                .as_array()
                                .is_some_and(|a| a.iter().any(|x| x["required"] == true))
                                && !features.contains(&"artifact.sha256")
                            {
                                continue;
                            }
                            if !sent.contains(&key) {
                                send_checked(ws, job, &mut shutdown).await?;
                            }
                            current.insert(key);
                        }
                        sent = current;
                    }
                }
                refresh = false;
            }
            let frame = tokio::select! {
                biased;
                res = shutdown.wait_for(|&revoked| revoked) => {
                    let _ = res;
                    return Err("revoked");
                }
                _ = changed.changed() => {
                    refresh = true;
                    continue;
                }
                msg = read(ws) => msg?,
            };
            if *shutdown.borrow() {
                return Err("revoked");
            }
            if frame["kind"] == "sync" {
                check(
                    frame["room_id"] == self.room() && frame["v"] == 2,
                    "invalid",
                )?;
                after = Some(frame["after"].as_u64().ok_or("invalid")?);
                refresh = true;
                continue;
            }
            let kind = field(&frame, "kind")?;
            if kind == "telemetry.report" {
                let req_id = frame.get("request_id").cloned().unwrap_or(V::Null);
                let response = match serde_json::from_value::<TelemetryReport>(frame["report"].clone()) {
                    // Browser administrator overrides use the role-checked HTTP endpoint.
                    Ok(_) if !executor => json!({"v":2,"kind":"telemetry_response","room_id":self.room(),"request_id":req_id,"result":"forbidden"}),
                    Ok(report) => {
                        let who = p.clone();
                        let now = schedule::now_unix_secs();
                        match self
                            .database_checked(&mut shutdown, move |h| {
                                h.report_telemetry(&who, report, now)
                            })
                            .await
                        {
                            Ok(telemetry) => {
                                json!({"v":2,"kind":"telemetry_response","room_id":self.room(),"request_id":req_id,"result":"ok","telemetry":telemetry})
                            }
                            Err("revoked") => return Err("revoked"),
                            Err(err) => {
                                json!({"v":2,"kind":"telemetry_response","room_id":self.room(),"request_id":req_id,"result":err})
                            }
                        }
                    }
                    Err(_) => {
                        json!({"v":2,"kind":"telemetry_response","room_id":self.room(),"request_id":req_id,"result":"invalid"})
                    }
                };
                send_checked(ws, response, &mut shutdown).await?;
                continue;
            }
            if kind == "telemetry.list" {
                let req_id = frame.get("request_id").cloned().unwrap_or(V::Null);
                let now = schedule::now_unix_secs();
                let list = self
                    .database_checked(&mut shutdown, move |h| h.list_telemetry(now))
                    .await?;
                send_checked(
                    ws,
                    json!({"v":2,"kind":"telemetry_list","room_id":self.room(),"request_id":req_id,"telemetry":list}),
                    &mut shutdown,
                )
                .await?;
                continue;
            }
            if kind == "schedule.recommend" {
                let req_id = frame.get("request_id").cloned().unwrap_or(V::Null);
                let task_id = frame["task_id"].as_str().unwrap_or_default().to_owned();
                let who = p.clone();
                let now = schedule::now_unix_secs();
                let profiles = self.profiles.clone();
                let response = match self
                    .database_checked(&mut shutdown, move |h| {
                        h.recommend_profiled(&who, &task_id, &profiles, &[], now)
                    })
                    .await
                {
                    Ok(rec) => json!({"v":2,"kind":"schedule_recommendation","room_id":self.room(),"request_id":req_id,"result":"ok","recommendation":self.eligible(rec)}),
                    Err("revoked") => return Err("revoked"),
                    Err(err) => json!({"v":2,"kind":"schedule_recommendation","room_id":self.room(),"request_id":req_id,"result":err}),
                };
                send_checked(ws, response, &mut shutdown).await?;
                continue;
            }
            check(matches!(kind, "command" | "receipt"), "unsupported")?;
            let m = frame[kind].clone();
            let receipt = kind == "receipt";
            let who = p.clone();
            let supports_files = features.contains(&"artifact.sha256")
                && m["data"]["assignee"]
                    .as_str()
                    .and_then(|id| self.find_principal(id))
                    .is_some_and(|target| target.features.iter().any(|f| f == "artifact.sha256"));
            let response = if let Err(error) = self.capabilities(&m, &features) {
                json!({"v":2,"kind":"write_response","room_id":self.room(),"task_id":m["task_id"],"request_id":m["request_id"],"result":error})
            } else {
                self.database_checked(&mut shutdown, move |h| {
                    Ok(h.write_checked(&who, &m, receipt, supports_files))
                })
                .await?
            };
            if response["result"] == "ok" {
                self.changed.send_replace(());
            }
            send_checked(ws, response, &mut shutdown).await?;
        }
    }

    fn capabilities(&self, m: &V, features: &[&str]) -> Result<()> {
        let kind = field(m, "kind")?;
        if kind.starts_with("decision.") {
            check(features.contains(&"decision.v2"), "unsupported")?;
        }
        if matches!(kind, "task.set_verifier" | "task.create")
            && m["data"].get("verifier").is_some()
        {
            let ok = m["data"]["verifier"]
                .as_str()
                .and_then(|id| self.find_principal(id))
                .is_some_and(|id| id.principal.has(Scope::Verify));
            check(ok, "unsupported")?;
        }
        if matches!(kind, "decision.open" | "decision.revise") {
            for approver in list(&m["data"], "approvers")? {
                let Some(approver_id) = approver.as_str() else {
                    return Err("unsupported");
                };
                let ok = self.find_principal(approver_id).is_some_and(|id| {
                    id.principal.kind == Kind::Human && id.principal.has(Scope::Approve)
                });
                check(ok, "unsupported")?;
            }
        }
        if kind == "task.create"
            && m["data"]["collaboration"]["mode"] == "unified_arbiter"
        {
            let ok = m["data"]["collaboration"]["arbiter"]
                .as_str()
                .and_then(|id| self.find_principal(id))
                .is_some_and(|id| {
                    id.principal.kind == Kind::Human
                        && (id.principal.has(Scope::Approve) || id.principal.has(Scope::Verify))
                });
            check(ok, "unsupported")?;
        }
        if matches!(kind, "task.create" | "task.reassign") {
            let id = field(&m["data"], "assignee")?;
            let target = self.find_principal(id).ok_or("unsupported")?;
            let supports = |s: &str| target.features.iter().any(|f| f == s);
            check(
                supports("task.v2")
                    && match target.principal.kind {
                        Kind::Agent => supports("terminal.inject"),
                        Kind::ExternalBot => true,
                        _ => false,
                    },
                "unsupported",
            )?;
            if m["data"]["artifacts"]
                .as_array()
                .is_some_and(|a| a.iter().any(|x| x["required"] == true))
            {
                check(
                    supports("artifact.sha256") && features.contains(&"artifact.sha256"),
                    "unsupported",
                )?;
            }
        }
        Ok(())
    }
}

async fn read(ws: &mut WebSocket) -> Result<V> {
    loop {
        match ws.recv().await {
            Some(Ok(Message::Text(t))) => return serde_json::from_str(&t).map_err(|_| "invalid"),
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
            _ => return Err("closed"),
        }
    }
}

async fn send(ws: &mut WebSocket, msg: V) -> Result<()> {
    tokio::time::timeout(
        Duration::from_secs(10),
        ws.send(Message::Text(msg.to_string().into())),
    )
    .await
    .map_err(|_| "timeout")?
    .map_err(|_| "closed")
}

async fn send_checked(
    ws: &mut WebSocket,
    msg: V,
    shutdown: &mut watch::Receiver<bool>,
) -> Result<()> {
    if *shutdown.borrow() {
        return Err("revoked");
    }
    tokio::select! {
        biased;
        res = shutdown.wait_for(|&revoked| revoked) => {
            let _ = res;
            Err("revoked")
        }
        res = send(ws, msg) => res,
    }
}

async fn close_socket(ws: &mut WebSocket) {
    let _ = tokio::time::timeout(Duration::from_millis(250), ws.send(Message::Close(None))).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockDynamicAuth {
        tokens: Mutex<HashMap<String, AuthIdentity>>,
        principals: Mutex<HashMap<String, AuthIdentity>>,
    }

    impl MockDynamicAuth {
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
    }

    impl DynamicAuth for MockDynamicAuth {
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

    fn human(id: &str) -> Principal {
        Principal {
            principal_id: id.into(),
            kind: Kind::Human,
            scopes: vec![Scope::Write, Scope::Approve],
        }
    }

    #[test]
    fn parse_hello_token_handles_session_and_explicit_values() {
        assert_eq!(parse_hello_token(&json!({})).unwrap(), HelloToken::Session);
        assert_eq!(
            parse_hello_token(&json!({"token": null})).unwrap(),
            HelloToken::Session
        );
        assert_eq!(
            parse_hello_token(&json!({"token": ""})).unwrap(),
            HelloToken::Session
        );
        assert_eq!(
            parse_hello_token(&json!({"token": "   "})).unwrap(),
            HelloToken::Session
        );
        assert_eq!(
            parse_hello_token(&json!({"token": "__session__"})).unwrap(),
            HelloToken::Session
        );
        assert_eq!(
            parse_hello_token(&json!({"token": "secret-token"})).unwrap(),
            HelloToken::Explicit("secret-token")
        );
        assert_eq!(parse_hello_token(&json!({"token": 42})), Err("invalid"));
    }

    #[test]
    fn handshake_auth_precedence_and_preauth_rules() {
        let dynamic = MockDynamicAuth::new();
        let dyn_tok = "d".repeat(32);
        let static_tok = "s".repeat(32);
        let shared_tok = "x".repeat(32);

        dynamic.insert(
            &dyn_tok,
            AuthIdentity {
                principal: human("dyn-alice"),
                auth_id: Some("device:1".into()),
                features: vec!["task.v2".into()],
            },
        );
        dynamic.insert(
            &shared_tok,
            AuthIdentity {
                principal: human("dyn-wins"),
                auth_id: Some("device:2".into()),
                features: vec![],
            },
        );
        let static_creds = vec![
            Credential {
                token: static_tok.clone(),
                principal: human("static-bob"),
                features: vec!["task.v2".into()],
            },
            Credential {
                token: shared_tok.clone(),
                principal: human("static-loses"),
                features: vec![],
            },
        ];

        // Session token requires preauth.
        assert_eq!(
            resolve_handshake_auth(HelloToken::Session, None, Some(&dynamic), &static_creds),
            Err("unauthorized")
        );

        // Preauth with empty/__session__ token authenticates directly and keeps auth_id.
        let (id, from_dyn) = resolve_handshake_auth(
            HelloToken::Session,
            Some(AuthIdentity {
                principal: human("cookie-sam"),
                auth_id: Some("peer:hash-1".into()),
                features: vec![],
            }),
            Some(&dynamic),
            &static_creds,
        )
        .unwrap();
        assert_eq!(id.principal.principal_id, "cookie-sam");
        assert_eq!(id.auth_id.as_deref(), Some("peer:hash-1"));
        assert!(!from_dyn);

        // Explicit token overrides preauth and checks dynamic auth before static credentials.
        let (id, from_dyn) = resolve_handshake_auth(
            HelloToken::Explicit(&shared_tok),
            Some(AuthIdentity::from(human("cookie-sam"))),
            Some(&dynamic),
            &static_creds,
        )
        .unwrap();
        assert_eq!(id.principal.principal_id, "dyn-wins");
        assert_eq!(id.auth_id.as_deref(), Some("device:2"));
        assert!(from_dyn);

        // Static fallback works when dynamic resolver does not match.
        let (id, from_dyn) = resolve_handshake_auth(
            HelloToken::Explicit(&static_tok),
            Some(AuthIdentity::from(human("cookie-sam"))),
            Some(&dynamic),
            &static_creds,
        )
        .unwrap();
        assert_eq!(id.principal.principal_id, "static-bob");
        assert!(!from_dyn);

        // Invalid explicit token MUST NOT fall back to preauth.
        assert_eq!(
            resolve_handshake_auth(
                HelloToken::Explicit("wrong-explicit-token"),
                Some(AuthIdentity::from(human("cookie-sam"))),
                Some(&dynamic),
                &static_creds,
            ),
            Err("unauthorized")
        );

        // Reserved or empty preauth principal IDs are rejected.
        assert_eq!(
            resolve_handshake_auth(
                HelloToken::Session,
                Some(AuthIdentity::from(human("hub"))),
                Some(&dynamic),
                &static_creds,
            ),
            Err("unauthorized")
        );
    }

    #[test]
    fn service_open_allows_empty_static_credentials_and_validates_non_empty() {
        let dir = tempfile::tempdir().unwrap();
        let svc = Service::open("main".into(), dir.path().to_path_buf(), vec![], None).unwrap();
        assert_eq!(svc.room(), "main");
        assert_eq!(svc.active_connections(), 0);
        drop(svc);

        let dir2 = tempfile::tempdir().unwrap();
        let short_cred = Credential {
            token: "too-short".into(),
            principal: human("alice"),
            features: vec![],
        };
        assert!(Service::open("main".into(), dir2.path().to_path_buf(), vec![short_cred], None).is_err());
    }
}
