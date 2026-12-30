//! Isolated Hub migration, takeover fencing, and state recovery for Room v2.1.
//!
//! Operates strictly on isolated Hub data directories and Room v2 state tables
//! (`tasks`, `events`, `writes`, `outbox`, `message_links`, `late`, `agent_telemetry`).
//! Never reads, exports, or transfers `auth.db`, bearer tokens, cookies, or TLS keys.

// Staged public migration API for isolated Hub verification before live HTTP route wiring.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use phantom_room::{Kind, Principal, Scope, Service};
use ring::digest::{Context, SHA256};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::RoomLog;

const FENCE_FILE: &str = "hub_fence.json";
const ROOM_DB_FILE: &str = "room.sqlite3";

const FORBIDDEN_CREDENTIAL_MARKERS: &[&str] = &[
    "auth.db",
    "token_hash",
    "password_hash",
    "phantom_room_token",
    "session_cookie",
    "private_key",
    "cert_key",
    "cert-key",
    "managed_sessions",
    "bearer ",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MigrationError {
    Unauthorized(&'static str),
    ProjectMismatch {
        expected: String,
        actual: String,
    },
    RoomMismatch {
        expected: String,
        actual: String,
    },
    HubMismatch {
        expected: String,
        actual: String,
    },
    HubNotActive(&'static str),
    HubFenced(&'static str),
    HubDemoted {
        superseded_by: String,
        generation: u64,
    },
    DualHubConflict {
        active_hub: String,
        active_generation: u64,
    },
    StaleGeneration {
        current: u64,
        attempted: u64,
    },
    TakeoverConflict(&'static str),
    DigestMismatch,
    ForbiddenCredentialTransfer(String),
    InjectedFailure(&'static str),
    Storage(String),
}

impl fmt::Display for MigrationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unauthorized(msg) => write!(f, "unauthorized takeover: {msg}"),
            Self::ProjectMismatch { expected, actual } => {
                write!(f, "project mismatch: expected {expected}, got {actual}")
            }
            Self::RoomMismatch { expected, actual } => {
                write!(f, "room mismatch: expected {expected}, got {actual}")
            }
            Self::HubMismatch { expected, actual } => {
                write!(f, "hub mismatch: expected {expected}, got {actual}")
            }
            Self::HubNotActive(msg) => write!(f, "hub not active: {msg}"),
            Self::HubFenced(msg) => write!(f, "hub fenced: {msg}"),
            Self::HubDemoted {
                superseded_by,
                generation,
            } => write!(
                f,
                "hub permanently demoted by {superseded_by} at generation {generation}"
            ),
            Self::DualHubConflict {
                active_hub,
                active_generation,
            } => write!(
                f,
                "dual-hub conflict: {active_hub} already holds active generation {active_generation}"
            ),
            Self::StaleGeneration { current, attempted } => {
                write!(f, "stale generation {attempted} (current {current})")
            }
            Self::TakeoverConflict(msg) => write!(f, "takeover conflict: {msg}"),
            Self::DigestMismatch => f.write_str("migration bundle sha256 mismatch"),
            Self::ForbiddenCredentialTransfer(marker) => {
                write!(f, "credential or token transfer forbidden ({marker})")
            }
            Self::InjectedFailure(stage) => write!(f, "injected migration failure at {stage}"),
            Self::Storage(msg) => write!(f, "storage error: {msg}"),
        }
    }
}

impl std::error::Error for MigrationError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureInjection {
    None,
    BeforeCommit,
    AfterStageBeforeActivate,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeoverAuthorization {
    pub takeover_id: String,
    pub project_id: String,
    pub room_id: String,
    pub source_hub_id: String,
    pub target_hub_id: String,
    pub target_generation: u64,
    pub issued_by: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum HubFenceState {
    Standby {
        hub_id: String,
        project_id: String,
        room_id: String,
    },
    Active {
        hub_id: String,
        project_id: String,
        room_id: String,
        generation: u64,
    },
    Draining {
        hub_id: String,
        project_id: String,
        room_id: String,
        generation: u64,
        takeover_id: String,
        target_hub_id: String,
    },
    Demoted {
        hub_id: String,
        project_id: String,
        room_id: String,
        generation: u64,
        superseded_by: String,
        takeover_id: String,
    },
}

impl HubFenceState {
    pub fn generation(&self) -> u64 {
        match self {
            Self::Standby { .. } => 0,
            Self::Active { generation, .. }
            | Self::Draining { generation, .. }
            | Self::Demoted { generation, .. } => *generation,
        }
    }

    pub fn is_active(&self) -> bool {
        matches!(self, Self::Active { .. })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveAuthorityLease {
    pub project_id: String,
    pub room_id: String,
    pub active_hub_id: String,
    pub generation: u64,
    pub takeover_id: Option<String>,
}

/// Shared fencing witness for isolated multi-hub simulation and split-brain prevention.
#[derive(Clone, Debug, Default)]
pub struct ClusterAuthorityFence {
    snapshots: BTreeMap<(String, String), MigrationManifest>,
    leases: BTreeMap<(String, String), ActiveAuthorityLease>,
}

impl ClusterAuthorityFence {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_initial(
        &mut self,
        project_id: &str,
        room_id: &str,
        hub_id: &str,
        generation: u64,
    ) -> Result<(), MigrationError> {
        let key = (project_id.to_owned(), room_id.to_owned());
        if let Some(existing) = self.leases.get(&key) {
            if existing.active_hub_id != hub_id || existing.generation != generation {
                return Err(MigrationError::DualHubConflict {
                    active_hub: existing.active_hub_id.clone(),
                    active_generation: existing.generation,
                });
            }
            return Ok(());
        }
        self.leases.insert(
            key,
            ActiveAuthorityLease {
                project_id: project_id.to_owned(),
                room_id: room_id.to_owned(),
                active_hub_id: hub_id.to_owned(),
                generation,
                takeover_id: None,
            },
        );
        Ok(())
    }

    pub fn verify_active(
        &self,
        project_id: &str,
        room_id: &str,
        hub_id: &str,
        generation: u64,
    ) -> Result<(), MigrationError> {
        let key = (project_id.to_owned(), room_id.to_owned());
        match self.leases.get(&key) {
            Some(lease) if lease.active_hub_id == hub_id && lease.generation == generation => {
                Ok(())
            }
            Some(lease) => Err(MigrationError::DualHubConflict {
                active_hub: lease.active_hub_id.clone(),
                active_generation: lease.generation,
            }),
            None => Err(MigrationError::HubNotActive("no active cluster lease")),
        }
    }

    pub fn promote_takeover(&mut self, auth: &TakeoverAuthorization) -> Result<(), MigrationError> {
        let key = (auth.project_id.clone(), auth.room_id.clone());
        if let Some(existing) = self.leases.get(&key) {
            if existing.active_hub_id == auth.target_hub_id
                && existing.generation == auth.target_generation
                && existing.takeover_id.as_deref() == Some(auth.takeover_id.as_str())
            {
                return Ok(());
            }
            if existing.generation >= auth.target_generation {
                return Err(MigrationError::DualHubConflict {
                    active_hub: existing.active_hub_id.clone(),
                    active_generation: existing.generation,
                });
            }
            if existing.active_hub_id != auth.source_hub_id {
                return Err(MigrationError::DualHubConflict {
                    active_hub: existing.active_hub_id.clone(),
                    active_generation: existing.generation,
                });
            }
        }
        self.leases.insert(
            key,
            ActiveAuthorityLease {
                project_id: auth.project_id.clone(),
                room_id: auth.room_id.clone(),
                active_hub_id: auth.target_hub_id.clone(),
                generation: auth.target_generation,
                takeover_id: Some(auth.takeover_id.clone()),
            },
        );
        Ok(())
    }

    pub fn active_lease(&self, project_id: &str, room_id: &str) -> Option<&ActiveAuthorityLease> {
        self.leases
            .get(&(project_id.to_owned(), room_id.to_owned()))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrationManifest {
    pub takeover_id: String,
    pub project_id: String,
    pub room_id: String,
    pub source_hub_id: String,
    pub target_hub_id: String,
    pub source_generation: u64,
    pub target_generation: u64,
    pub payload_sha256: String,
    pub includes_credentials: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskRow {
    pub id: String,
    pub state: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventRow {
    pub seq: i64,
    pub task: String,
    pub event_id: String,
    pub body: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WriteRow {
    pub actor: String,
    pub id: String,
    pub input: String,
    pub response: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboxRow {
    pub task: String,
    pub recipient: String,
    pub delivery: String,
    pub action: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageLinkRow {
    pub task: String,
    pub actor: String,
    pub recipient: String,
    pub epoch: String,
    pub seq: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LateRow {
    pub actor: String,
    pub body: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryRow {
    pub principal_id: String,
    pub body: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatSnapshot {
    pub epoch: String,
    pub lines: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrationPayload {
    pub tasks: Vec<TaskRow>,
    pub events: Vec<EventRow>,
    pub writes: Vec<WriteRow>,
    pub outbox: Vec<OutboxRow>,
    pub message_links: Vec<MessageLinkRow>,
    pub late: Vec<LateRow>,
    pub agent_telemetry: Vec<TelemetryRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_snapshot: Option<ChatSnapshot>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_files: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HubMigrationBundle {
    pub manifest: MigrationManifest,
    pub payload: MigrationPayload,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TakeoverOutcome {
    Activated {
        generation: u64,
        tasks_restored: usize,
        events_restored: usize,
        writes_restored: usize,
        outbox_restored: usize,
        message_links_restored: usize,
    },
    AlreadyApplied {
        generation: u64,
    },
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut ctx = Context::new(&SHA256);
    ctx.update(bytes);
    let digest = ctx.finish();
    let mut hex = String::with_capacity(64);
    for b in digest.as_ref() {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

pub fn compute_payload_sha256(payload: &MigrationPayload) -> Result<String, MigrationError> {
    let bytes = serde_json::to_vec(payload)
        .map_err(|e| MigrationError::Storage(format!("serialize payload: {e}")))?;
    Ok(sha256_hex(&bytes))
}

pub fn verify_takeover_authorization(
    actor: &Principal,
    auth: &TakeoverAuthorization,
) -> Result<(), MigrationError> {
    if actor.kind != Kind::Human {
        return Err(MigrationError::Unauthorized(
            "only direct human principals may authorize hub takeover",
        ));
    }
    if !actor.scopes.contains(&Scope::Write) || !actor.scopes.contains(&Scope::Approve) {
        return Err(MigrationError::Unauthorized(
            "human principal requires both task:write and decision:approve scopes",
        ));
    }
    if auth.takeover_id.trim().is_empty()
        || auth.project_id.trim().is_empty()
        || auth.room_id.trim().is_empty()
        || auth.source_hub_id.trim().is_empty()
        || auth.target_hub_id.trim().is_empty()
        || auth.source_hub_id == auth.target_hub_id
    {
        return Err(MigrationError::Unauthorized(
            "incomplete or self-referential takeover authorization",
        ));
    }
    if actor.principal_id != auth.issued_by {
        return Err(MigrationError::Unauthorized(
            "acting principal does not match authorization issuer",
        ));
    }
    Ok(())
}

/// Rejects any bundle that declares credentials or embeds forbidden token/auth artifacts.
pub fn validate_bundle_no_credentials(bundle: &HubMigrationBundle) -> Result<(), MigrationError> {
    if bundle.manifest.includes_credentials {
        return Err(MigrationError::ForbiddenCredentialTransfer(
            "manifest.includes_credentials=true".into(),
        ));
    }
    for name in &bundle.payload.extra_files {
        let lower = name.to_ascii_lowercase();
        for marker in FORBIDDEN_CREDENTIAL_MARKERS {
            if lower.contains(marker) {
                return Err(MigrationError::ForbiddenCredentialTransfer(name.clone()));
            }
        }
        if lower.ends_with(".key") || lower.ends_with(".pem") || lower.contains("token") {
            return Err(MigrationError::ForbiddenCredentialTransfer(name.clone()));
        }
    }
    let serialized = serde_json::to_string(&bundle.payload)
        .map_err(|e| MigrationError::Storage(format!("serialize payload: {e}")))?
        .to_ascii_lowercase();
    for marker in FORBIDDEN_CREDENTIAL_MARKERS {
        if serialized.contains(marker) {
            return Err(MigrationError::ForbiddenCredentialTransfer(
                (*marker).into(),
            ));
        }
    }
    Ok(())
}

fn write_fence_atomic(dir: &Path, fence: &HubFenceState) -> Result<(), MigrationError> {
    std::fs::create_dir_all(dir).map_err(|e| MigrationError::Storage(e.to_string()))?;
    let path = dir.join(FENCE_FILE);
    let tmp = dir.join(format!("{FENCE_FILE}.tmp"));
    let body = serde_json::to_vec_pretty(fence)
        .map_err(|e| MigrationError::Storage(format!("serialize fence: {e}")))?;
    std::fs::write(&tmp, body).map_err(|e| MigrationError::Storage(e.to_string()))?;
    std::fs::rename(&tmp, &path).map_err(|e| MigrationError::Storage(e.to_string()))?;
    Ok(())
}

fn read_fence(dir: &Path) -> Result<Option<HubFenceState>, MigrationError> {
    let path = dir.join(FENCE_FILE);
    if !path.exists() {
        return Ok(None);
    }
    let raw = std::fs::read(&path).map_err(|e| MigrationError::Storage(e.to_string()))?;
    let fence = serde_json::from_slice(&raw)
        .map_err(|e| MigrationError::Storage(format!("parse fence: {e}")))?;
    Ok(Some(fence))
}

fn ensure_ledger_table(conn: &Connection) -> Result<(), MigrationError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS migration_ledger(
            takeover_id TEXT PRIMARY KEY,
            project_id TEXT NOT NULL,
            room_id TEXT NOT NULL,
            source_hub_id TEXT NOT NULL,
            target_hub_id TEXT NOT NULL,
            generation INTEGER NOT NULL,
            payload_sha256 TEXT NOT NULL
        );",
    )
    .map_err(|e| MigrationError::Storage(e.to_string()))
}

fn ensure_room_schema(conn: &Connection, room_id: &str) -> Result<(), MigrationError> {
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;
         PRAGMA synchronous=FULL;
         CREATE TABLE IF NOT EXISTS authority(id INTEGER PRIMARY KEY,room TEXT);
         CREATE TABLE IF NOT EXISTS tasks(id TEXT PRIMARY KEY,state TEXT NOT NULL);
         CREATE INDEX IF NOT EXISTS inbox_delivery ON tasks(json_extract(state,'$.delivery'))
           WHERE json_extract(state,'$.delivery')='peer_stored';
         CREATE TABLE IF NOT EXISTS events(seq INTEGER PRIMARY KEY AUTOINCREMENT,task TEXT,event_id TEXT UNIQUE,body TEXT);
         CREATE TABLE IF NOT EXISTS writes(actor TEXT,id TEXT,input TEXT,response TEXT,PRIMARY KEY(actor,id));
         CREATE TABLE IF NOT EXISTS outbox(task TEXT PRIMARY KEY,recipient TEXT,delivery TEXT,action TEXT);
         CREATE TABLE IF NOT EXISTS message_links(task TEXT,actor TEXT,recipient TEXT,epoch TEXT,seq INTEGER,
           PRIMARY KEY(task,epoch,seq), UNIQUE(actor,recipient,epoch,seq));
         CREATE TABLE IF NOT EXISTS late(actor TEXT,body TEXT);
         CREATE TABLE IF NOT EXISTS agent_telemetry(principal_id TEXT PRIMARY KEY,body TEXT NOT NULL);",
    )
    .map_err(|e| MigrationError::Storage(e.to_string()))?;
    conn.execute("INSERT OR IGNORE INTO authority VALUES(1,?)", [room_id])
        .map_err(|e| MigrationError::Storage(e.to_string()))?;
    let existing_room: String = conn
        .query_row("SELECT room FROM authority WHERE id=1", [], |r| r.get(0))
        .map_err(|e| MigrationError::Storage(e.to_string()))?;
    if existing_room != room_id {
        return Err(MigrationError::RoomMismatch {
            expected: room_id.to_owned(),
            actual: existing_room,
        });
    }
    ensure_ledger_table(conn)?;
    Ok(())
}

/// Isolated Hub runtime wrapper used to execute and verify migration & takeover safely
/// without touching any live production Hub instance.
pub struct IsolatedHubNode {
    pub hub_id: String,
    pub project_id: String,
    pub room_id: String,
    pub data_dir: PathBuf,
    fence: HubFenceState,
    service: Option<Arc<Service>>,
}

impl IsolatedHubNode {
    pub fn open_active(
        hub_id: impl Into<String>,
        project_id: impl Into<String>,
        room_id: impl Into<String>,
        data_dir: PathBuf,
        cluster_fence: &mut ClusterAuthorityFence,
    ) -> Result<Self, MigrationError> {
        let hub_id = hub_id.into();
        let project_id = project_id.into();
        let room_id = room_id.into();
        std::fs::create_dir_all(&data_dir).map_err(|e| MigrationError::Storage(e.to_string()))?;

        let fence = match read_fence(&data_dir)? {
            Some(existing) => existing,
            None => {
                let initial = HubFenceState::Active {
                    hub_id: hub_id.clone(),
                    project_id: project_id.clone(),
                    room_id: room_id.clone(),
                    generation: 1,
                };
                write_fence_atomic(&data_dir, &initial)?;
                initial
            }
        };

        let service = match &fence {
            HubFenceState::Active { generation, .. } => {
                cluster_fence.register_initial(&project_id, &room_id, &hub_id, *generation)?;
                let svc = Service::open(room_id.clone(), data_dir.clone(), vec![], None)
                    .map_err(|e| MigrationError::Storage(e.to_string()))?;
                Some(svc)
            }
            _ => None,
        };

        Ok(Self {
            hub_id,
            project_id,
            room_id,
            data_dir,
            fence,
            service,
        })
    }

    pub fn open_standby(
        hub_id: impl Into<String>,
        project_id: impl Into<String>,
        room_id: impl Into<String>,
        data_dir: PathBuf,
    ) -> Result<Self, MigrationError> {
        let hub_id = hub_id.into();
        let project_id = project_id.into();
        let room_id = room_id.into();
        std::fs::create_dir_all(&data_dir).map_err(|e| MigrationError::Storage(e.to_string()))?;
        let fence = match read_fence(&data_dir)? {
            Some(existing) => existing,
            None => {
                let standby = HubFenceState::Standby {
                    hub_id: hub_id.clone(),
                    project_id: project_id.clone(),
                    room_id: room_id.clone(),
                };
                write_fence_atomic(&data_dir, &standby)?;
                standby
            }
        };
        Ok(Self {
            hub_id,
            project_id,
            room_id,
            data_dir,
            fence,
            service: None,
        })
    }

    pub fn fence_state(&self) -> &HubFenceState {
        &self.fence
    }

    pub fn chat_log_path(&self) -> PathBuf {
        self.data_dir.join(format!("{}.jsonl", self.room_id))
    }

    fn require_writable(
        &mut self,
        cluster_fence: &ClusterAuthorityFence,
    ) -> Result<Arc<Service>, MigrationError> {
        let generation = match &self.fence {
            HubFenceState::Active { generation, .. } => *generation,
            HubFenceState::Standby { .. } => {
                return Err(MigrationError::HubNotActive(
                    "standby hub cannot accept writes before authorized takeover",
                ));
            }
            HubFenceState::Draining { .. } => {
                return Err(MigrationError::HubFenced(
                    "source hub is draining for migration",
                ));
            }
            HubFenceState::Demoted {
                superseded_by,
                generation,
                ..
            } => {
                return Err(MigrationError::HubDemoted {
                    superseded_by: superseded_by.clone(),
                    generation: *generation,
                });
            }
        };

        if let Err(err) =
            cluster_fence.verify_active(&self.project_id, &self.room_id, &self.hub_id, generation)
        {
            if let Some(lease) = cluster_fence.active_lease(&self.project_id, &self.room_id) {
                if lease.active_hub_id != self.hub_id && lease.generation > generation {
                    self.service = None;
                    self.fence = HubFenceState::Demoted {
                        hub_id: self.hub_id.clone(),
                        project_id: self.project_id.clone(),
                        room_id: self.room_id.clone(),
                        generation: lease.generation,
                        superseded_by: lease.active_hub_id.clone(),
                        takeover_id: lease
                            .takeover_id
                            .clone()
                            .unwrap_or_else(|| "superseded".into()),
                    };
                    let _ = write_fence_atomic(&self.data_dir, &self.fence);
                }
            }
            return Err(err);
        }

        self.service
            .clone()
            .ok_or(MigrationError::HubNotActive("service handle closed"))
    }

    pub async fn apply_write(
        &mut self,
        actor: &Principal,
        message: Value,
        receipt: bool,
        cluster_fence: &ClusterAuthorityFence,
    ) -> Result<Value, MigrationError> {
        let svc = self.require_writable(cluster_fence)?;
        svc.apply_write(actor, message, receipt)
            .await
            .map_err(|e| MigrationError::Storage(e.to_string()))
    }

    pub async fn sync_events(
        &self,
        actor: &Principal,
        after: u64,
    ) -> Result<(Vec<Value>, u64), MigrationError> {
        let svc = self
            .service
            .as_ref()
            .ok_or(MigrationError::HubNotActive("service not open"))?;
        svc.sync_events(actor, after)
            .await
            .map_err(|e| MigrationError::Storage(e.to_string()))
    }

    pub async fn pending_jobs(&self, actor: &Principal) -> Result<Vec<Value>, MigrationError> {
        let svc = self
            .service
            .as_ref()
            .ok_or(MigrationError::HubNotActive("service not open"))?;
        svc.pending_jobs(actor)
            .await
            .map_err(|e| MigrationError::Storage(e.to_string()))
    }

    /// Freezes the active source Hub into `Draining` and closes its writer handle so
    /// no concurrent writes can land while exporting the migration snapshot.
    pub fn freeze_for_migration(
        &mut self,
        actor: &Principal,
        auth: &TakeoverAuthorization,
        cluster_fence: &ClusterAuthorityFence,
    ) -> Result<(), MigrationError> {
        verify_takeover_authorization(actor, auth)?;
        self.check_scope_matches(auth, true)?;
        let generation = match &self.fence {
            HubFenceState::Active { generation, .. } => *generation,
            HubFenceState::Draining { takeover_id, .. } if takeover_id == &auth.takeover_id => {
                return Ok(());
            }
            HubFenceState::Demoted {
                superseded_by,
                generation,
                ..
            } => {
                return Err(MigrationError::HubDemoted {
                    superseded_by: superseded_by.clone(),
                    generation: *generation,
                });
            }
            _ => return Err(MigrationError::HubNotActive("source hub is not active")),
        };
        if auth.target_generation <= generation {
            return Err(MigrationError::StaleGeneration {
                current: generation,
                attempted: auth.target_generation,
            });
        }
        cluster_fence.verify_active(&self.project_id, &self.room_id, &self.hub_id, generation)?;

        self.service = None;
        self.fence = HubFenceState::Draining {
            hub_id: self.hub_id.clone(),
            project_id: self.project_id.clone(),
            room_id: self.room_id.clone(),
            generation,
            takeover_id: auth.takeover_id.clone(),
            target_hub_id: auth.target_hub_id.clone(),
        };
        write_fence_atomic(&self.data_dir, &self.fence)?;
        Ok(())
    }

    /// Exports Room v2 state (and optional chat log) from a frozen source Hub.
    /// Deliberately excludes all auth databases, tokens, cookies, and private keys.
    pub fn export_bundle(
        &self,
        actor: &Principal,
        auth: &TakeoverAuthorization,
        witness: &mut ClusterAuthorityFence,
    ) -> Result<HubMigrationBundle, MigrationError> {
        verify_takeover_authorization(actor, auth)?;
        self.check_scope_matches(auth, true)?;
        let source_generation = match &self.fence {
            HubFenceState::Draining {
                generation,
                takeover_id,
                target_hub_id,
                ..
            } if takeover_id == &auth.takeover_id && target_hub_id == &auth.target_hub_id => {
                *generation
            }
            HubFenceState::Demoted {
                superseded_by,
                generation,
                ..
            } => {
                return Err(MigrationError::HubDemoted {
                    superseded_by: superseded_by.clone(),
                    generation: *generation,
                });
            }
            _ => {
                return Err(MigrationError::HubFenced(
                    "source hub must be frozen in draining state before export",
                ));
            }
        };

        let db_path = self.data_dir.join(ROOM_DB_FILE);
        let conn =
            Connection::open(&db_path).map_err(|e| MigrationError::Storage(e.to_string()))?;
        let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");

        let tasks = read_rows(&conn, "SELECT id, state FROM tasks ORDER BY id", |r| {
            Ok(TaskRow {
                id: r.get(0)?,
                state: r.get(1)?,
            })
        })?;
        let events = read_rows(
            &conn,
            "SELECT seq, task, event_id, body FROM events ORDER BY seq",
            |r| {
                Ok(EventRow {
                    seq: r.get(0)?,
                    task: r.get(1)?,
                    event_id: r.get(2)?,
                    body: r.get(3)?,
                })
            },
        )?;
        let writes = read_rows(
            &conn,
            "SELECT actor, id, input, response FROM writes ORDER BY actor, id",
            |r| {
                Ok(WriteRow {
                    actor: r.get(0)?,
                    id: r.get(1)?,
                    input: r.get(2)?,
                    response: r.get(3)?,
                })
            },
        )?;
        let outbox = read_rows(
            &conn,
            "SELECT task, recipient, delivery, action FROM outbox ORDER BY task",
            |r| {
                Ok(OutboxRow {
                    task: r.get(0)?,
                    recipient: r.get(1)?,
                    delivery: r.get(2)?,
                    action: r.get(3)?,
                })
            },
        )?;
        let message_links = read_rows(
            &conn,
            "SELECT task, actor, recipient, epoch, seq FROM message_links ORDER BY task, epoch, seq",
            |r| {
                Ok(MessageLinkRow {
                    task: r.get(0)?,
                    actor: r.get(1)?,
                    recipient: r.get(2)?,
                    epoch: r.get(3)?,
                    seq: r.get(4)?,
                })
            },
        )?;
        let late = read_rows(&conn, "SELECT actor, body FROM late ORDER BY rowid", |r| {
            Ok(LateRow {
                actor: r.get(0)?,
                body: r.get(1)?,
            })
        })?;
        let agent_telemetry = read_rows(
            &conn,
            "SELECT principal_id, body FROM agent_telemetry ORDER BY principal_id",
            |r| {
                Ok(TelemetryRow {
                    principal_id: r.get(0)?,
                    body: r.get(1)?,
                })
            },
        )?;

        let chat_path = self.chat_log_path();
        let chat_snapshot = if chat_path.exists() {
            let log = RoomLog::open(chat_path.clone());
            let raw = std::fs::read_to_string(&chat_path)
                .map_err(|e| MigrationError::Storage(e.to_string()))?;
            let lines = raw
                .lines()
                .filter(|line| !line.trim().is_empty())
                .map(ToOwned::to_owned)
                .collect();
            Some(ChatSnapshot {
                epoch: log.epoch().to_owned(),
                lines,
            })
        } else {
            None
        };

        let payload = MigrationPayload {
            tasks,
            events,
            writes,
            outbox,
            message_links,
            late,
            agent_telemetry,
            chat_snapshot,
            extra_files: Vec::new(),
        };
        let payload_sha256 = compute_payload_sha256(&payload)?;
        let bundle = HubMigrationBundle {
            manifest: MigrationManifest {
                takeover_id: auth.takeover_id.clone(),
                project_id: auth.project_id.clone(),
                room_id: auth.room_id.clone(),
                source_hub_id: auth.source_hub_id.clone(),
                target_hub_id: auth.target_hub_id.clone(),
                source_generation,
                target_generation: auth.target_generation,
                payload_sha256,
                includes_credentials: false,
            },
            payload,
        };
        validate_bundle_no_credentials(&bundle)?;
        witness.verify_active(
            &self.project_id,
            &self.room_id,
            &self.hub_id,
            source_generation,
        )?;
        for row in &bundle.payload.tasks {
            let state: Value = serde_json::from_str(&row.state)
                .map_err(|e| MigrationError::Storage(e.to_string()))?;
            if state["spec"]["workspace_id"].as_str() != Some(self.project_id.as_str()) {
                return Err(MigrationError::TakeoverConflict("foreign task in snapshot"));
            }
        }
        witness.snapshots.insert(
            (self.project_id.clone(), self.room_id.clone()),
            bundle.manifest.clone(),
        );
        Ok(bundle)
    }

    /// Permanently demotes the source Hub after target takeover succeeds.
    pub fn complete_demotion(
        &mut self,
        auth: &TakeoverAuthorization,
    ) -> Result<(), MigrationError> {
        self.check_scope_matches(auth, true)?;
        self.service = None;
        self.fence = HubFenceState::Demoted {
            hub_id: self.hub_id.clone(),
            project_id: self.project_id.clone(),
            room_id: self.room_id.clone(),
            generation: auth.target_generation,
            superseded_by: auth.target_hub_id.clone(),
            takeover_id: auth.takeover_id.clone(),
        };
        write_fence_atomic(&self.data_dir, &self.fence)?;
        Ok(())
    }

    /// Rolls a `Draining` source Hub back to `Active` ONLY when the takeover never
    /// activated on the target Hub (verified against `cluster_fence`).
    pub fn rollback_from_draining(
        &mut self,
        actor: &Principal,
        auth: &TakeoverAuthorization,
        cluster_fence: &mut ClusterAuthorityFence,
    ) -> Result<(), MigrationError> {
        verify_takeover_authorization(actor, auth)?;
        self.check_scope_matches(auth, true)?;
        let generation = match &self.fence {
            HubFenceState::Draining {
                generation,
                takeover_id,
                ..
            } if takeover_id == &auth.takeover_id => *generation,
            HubFenceState::Demoted {
                superseded_by,
                generation,
                ..
            } => {
                return Err(MigrationError::HubDemoted {
                    superseded_by: superseded_by.clone(),
                    generation: *generation,
                });
            }
            _ => {
                return Err(MigrationError::HubFenced(
                    "rollback requires matching draining migration state",
                ));
            }
        };

        cluster_fence.verify_active(&self.project_id, &self.room_id, &self.hub_id, generation)?;

        cluster_fence
            .snapshots
            .remove(&(self.project_id.clone(), self.room_id.clone()));
        self.fence = HubFenceState::Active {
            hub_id: self.hub_id.clone(),
            project_id: self.project_id.clone(),
            room_id: self.room_id.clone(),
            generation,
        };
        write_fence_atomic(&self.data_dir, &self.fence)?;
        let svc = Service::open(self.room_id.clone(), self.data_dir.clone(), vec![], None)
            .map_err(|e| MigrationError::Storage(e.to_string()))?;
        self.service = Some(svc);
        Ok(())
    }

    /// Validates authorization, project match, bundle integrity, and no-credential rules,
    /// then atomically imports state into this target Hub and activates write authority.
    pub fn takeover_from_bundle(
        &mut self,
        actor: &Principal,
        auth: &TakeoverAuthorization,
        bundle: &HubMigrationBundle,
        cluster_fence: &mut ClusterAuthorityFence,
        failure_injection: FailureInjection,
    ) -> Result<TakeoverOutcome, MigrationError> {
        verify_takeover_authorization(actor, auth)?;
        self.check_scope_matches(auth, false)?;
        if bundle.manifest.takeover_id != auth.takeover_id
            || bundle.manifest.project_id != auth.project_id
            || bundle.manifest.room_id != auth.room_id
            || bundle.manifest.source_hub_id != auth.source_hub_id
            || bundle.manifest.target_hub_id != auth.target_hub_id
            || bundle.manifest.target_generation != auth.target_generation
        {
            return Err(MigrationError::TakeoverConflict(
                "bundle manifest does not match takeover authorization",
            ));
        }
        if auth.target_generation <= bundle.manifest.source_generation {
            return Err(MigrationError::StaleGeneration {
                current: bundle.manifest.source_generation,
                attempted: auth.target_generation,
            });
        }

        validate_bundle_no_credentials(bundle)?;
        let actual_sha = compute_payload_sha256(&bundle.payload)?;
        if actual_sha != bundle.manifest.payload_sha256 {
            return Err(MigrationError::DigestMismatch);
        }

        let db_path = self.data_dir.join(ROOM_DB_FILE);
        let mut conn =
            Connection::open(&db_path).map_err(|e| MigrationError::Storage(e.to_string()))?;
        ensure_room_schema(&conn, &self.room_id)?;

        // Idempotent repeat takeover check: exact same takeover_id + digest + generation
        // returns AlreadyApplied with zero re-writes and zero duplicate dispatches.
        let prior: Option<(String, i64, String)> = conn
            .query_row(
                "SELECT source_hub_id, generation, payload_sha256 FROM migration_ledger WHERE takeover_id=?",
                [&auth.takeover_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(|e| MigrationError::Storage(e.to_string()))?;
        if let Some((prev_src, prev_gen, prev_sha)) = prior {
            if prev_src == auth.source_hub_id
                && prev_gen as u64 == auth.target_generation
                && prev_sha == bundle.manifest.payload_sha256
            {
                if self.fence.is_active() && self.service.is_some() {
                    cluster_fence.verify_active(
                        &self.project_id,
                        &self.room_id,
                        &self.hub_id,
                        auth.target_generation,
                    )?;
                    return Ok(TakeoverOutcome::AlreadyApplied {
                        generation: auth.target_generation,
                    });
                }
                // A prior commit can be staged without having activated the target.
                return self.activate_snapshot(auth, bundle, cluster_fence);
            }
            return Err(MigrationError::TakeoverConflict(
                "takeover_id already applied with different payload or source",
            ));
        }

        if self.fence.generation() >= auth.target_generation {
            return Err(MigrationError::StaleGeneration {
                current: self.fence.generation(),
                attempted: auth.target_generation,
            });
        }

        if let Some(lease) = cluster_fence.active_lease(&auth.project_id, &auth.room_id) {
            if lease.generation >= auth.target_generation
                || lease.active_hub_id != auth.source_hub_id
            {
                return Err(MigrationError::DualHubConflict {
                    active_hub: lease.active_hub_id.clone(),
                    active_generation: lease.generation,
                });
            }
        }

        self.verify_snapshot(bundle, cluster_fence)?;
        let tx = conn
            .transaction()
            .map_err(|e| MigrationError::Storage(e.to_string()))?;
        tx.execute_batch(
            "DELETE FROM tasks;
             DELETE FROM events;
             DELETE FROM writes;
             DELETE FROM outbox;
             DELETE FROM message_links;
             DELETE FROM late;
             DELETE FROM agent_telemetry;",
        )
        .map_err(|e| MigrationError::Storage(e.to_string()))?;

        for row in &bundle.payload.tasks {
            tx.execute(
                "INSERT INTO tasks(id, state) VALUES(?, ?)",
                params![row.id, row.state],
            )
            .map_err(|e| MigrationError::Storage(e.to_string()))?;
        }
        for row in &bundle.payload.events {
            tx.execute(
                "INSERT INTO events(seq, task, event_id, body) VALUES(?, ?, ?, ?)",
                params![row.seq, row.task, row.event_id, row.body],
            )
            .map_err(|e| MigrationError::Storage(e.to_string()))?;
        }
        for row in &bundle.payload.writes {
            tx.execute(
                "INSERT INTO writes(actor, id, input, response) VALUES(?, ?, ?, ?)",
                params![row.actor, row.id, row.input, row.response],
            )
            .map_err(|e| MigrationError::Storage(e.to_string()))?;
        }
        for row in &bundle.payload.outbox {
            tx.execute(
                "INSERT INTO outbox(task, recipient, delivery, action) VALUES(?, ?, ?, ?)",
                params![row.task, row.recipient, row.delivery, row.action],
            )
            .map_err(|e| MigrationError::Storage(e.to_string()))?;
        }
        for row in &bundle.payload.message_links {
            tx.execute(
                "INSERT INTO message_links(task, actor, recipient, epoch, seq) VALUES(?, ?, ?, ?, ?)",
                params![row.task, row.actor, row.recipient, row.epoch, row.seq],
            )
            .map_err(|e| MigrationError::Storage(e.to_string()))?;
        }
        for row in &bundle.payload.late {
            tx.execute(
                "INSERT INTO late(actor, body) VALUES(?, ?)",
                params![row.actor, row.body],
            )
            .map_err(|e| MigrationError::Storage(e.to_string()))?;
        }
        for row in &bundle.payload.agent_telemetry {
            tx.execute(
                "INSERT INTO agent_telemetry(principal_id, body) VALUES(?, ?)",
                params![row.principal_id, row.body],
            )
            .map_err(|e| MigrationError::Storage(e.to_string()))?;
        }
        tx.execute(
            "INSERT INTO migration_ledger(takeover_id, project_id, room_id, source_hub_id, target_hub_id, generation, payload_sha256)
             VALUES(?, ?, ?, ?, ?, ?, ?)",
            params![
                auth.takeover_id,
                auth.project_id,
                auth.room_id,
                auth.source_hub_id,
                auth.target_hub_id,
                auth.target_generation as i64,
                bundle.manifest.payload_sha256,
            ],
        )
        .map_err(|e| MigrationError::Storage(e.to_string()))?;

        if matches!(failure_injection, FailureInjection::BeforeCommit) {
            drop(tx);
            return Err(MigrationError::InjectedFailure("before_commit"));
        }

        if matches!(
            failure_injection,
            FailureInjection::AfterStageBeforeActivate
        ) {
            // Keep transaction rolled back so target never activates with partial/unleased state.
            drop(tx);
            return Err(MigrationError::InjectedFailure(
                "after_stage_before_activate",
            ));
        }

        // Commit only staging data. Activation still requires a current frozen snapshot.
        tx.commit()
            .map_err(|e| MigrationError::Storage(e.to_string()))?;
        drop(conn);
        self.activate_snapshot(auth, bundle, cluster_fence)
    }

    fn verify_snapshot(
        &self,
        bundle: &HubMigrationBundle,
        witness: &ClusterAuthorityFence,
    ) -> Result<(), MigrationError> {
        let key = (self.project_id.clone(), self.room_id.clone());
        if witness.snapshots.get(&key) != Some(&bundle.manifest) {
            return Err(MigrationError::HubFenced(
                "snapshot not frozen or rolled back",
            ));
        }
        witness.verify_active(
            &self.project_id,
            &self.room_id,
            &bundle.manifest.source_hub_id,
            bundle.manifest.source_generation,
        )
    }

    fn activate_snapshot(
        &mut self,
        auth: &TakeoverAuthorization,
        bundle: &HubMigrationBundle,
        witness: &mut ClusterAuthorityFence,
    ) -> Result<TakeoverOutcome, MigrationError> {
        self.verify_snapshot(bundle, witness)?;
        if let Some(chat) = &bundle.payload.chat_snapshot {
            let chat_path = self.chat_log_path();
            let content = if chat.lines.is_empty() {
                String::new()
            } else {
                format!("{}\n", chat.lines.join("\n"))
            };
            std::fs::write(&chat_path, content)
                .map_err(|e| MigrationError::Storage(e.to_string()))?;
            std::fs::write(chat_path.with_extension("epoch"), &chat.epoch)
                .map_err(|e| MigrationError::Storage(e.to_string()))?;
        }

        let next = HubFenceState::Active {
            hub_id: self.hub_id.clone(),
            project_id: self.project_id.clone(),
            room_id: self.room_id.clone(),
            generation: auth.target_generation,
        };

        let svc = Service::open(self.room_id.clone(), self.data_dir.clone(), vec![], None)
            .map_err(|e| MigrationError::Storage(e.to_string()))?;
        write_fence_atomic(&self.data_dir, &next)?;
        witness.promote_takeover(auth)?;
        witness
            .snapshots
            .remove(&(self.project_id.clone(), self.room_id.clone()));
        self.fence = next;
        self.service = Some(svc);

        Ok(TakeoverOutcome::Activated {
            generation: auth.target_generation,
            tasks_restored: bundle.payload.tasks.len(),
            events_restored: bundle.payload.events.len(),
            writes_restored: bundle.payload.writes.len(),
            outbox_restored: bundle.payload.outbox.len(),
            message_links_restored: bundle.payload.message_links.len(),
        })
    }

    fn check_scope_matches(
        &self,
        auth: &TakeoverAuthorization,
        is_source: bool,
    ) -> Result<(), MigrationError> {
        if auth.project_id != self.project_id {
            return Err(MigrationError::ProjectMismatch {
                expected: self.project_id.clone(),
                actual: auth.project_id.clone(),
            });
        }
        if auth.room_id != self.room_id {
            return Err(MigrationError::RoomMismatch {
                expected: self.room_id.clone(),
                actual: auth.room_id.clone(),
            });
        }
        let expected_hub = if is_source {
            &auth.source_hub_id
        } else {
            &auth.target_hub_id
        };
        if expected_hub != &self.hub_id {
            return Err(MigrationError::HubMismatch {
                expected: self.hub_id.clone(),
                actual: expected_hub.clone(),
            });
        }
        Ok(())
    }
}

fn read_rows<T, F>(conn: &Connection, sql: &str, mut map: F) -> Result<Vec<T>, MigrationError>
where
    F: FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
{
    let mut stmt = conn
        .prepare(sql)
        .map_err(|e| MigrationError::Storage(e.to_string()))?;
    let rows = stmt
        .query_map([], |r| map(r))
        .map_err(|e| MigrationError::Storage(e.to_string()))?;
    let mut out = Vec::new();
    for item in rows {
        out.push(item.map_err(|e| MigrationError::Storage(e.to_string()))?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn human_admin() -> Principal {
        Principal {
            principal_id: "admin".into(),
            kind: Kind::Human,
            scopes: vec![Scope::Chat, Scope::Write, Scope::Verify, Scope::Approve],
        }
    }

    fn agent_exec() -> Principal {
        Principal {
            principal_id: "oraclevm/agy".into(),
            kind: Kind::Agent,
            scopes: vec![Scope::Chat, Scope::Write],
        }
    }

    fn device_admin() -> Principal {
        Principal {
            principal_id: "admin".into(),
            kind: Kind::Device,
            scopes: vec![Scope::Chat, Scope::Write, Scope::Approve],
        }
    }

    fn make_auth(takeover_id: &str, target_generation: u64) -> TakeoverAuthorization {
        TakeoverAuthorization {
            takeover_id: takeover_id.into(),
            project_id: "phantom".into(),
            room_id: "main".into(),
            source_hub_id: "hub-node10".into(),
            target_hub_id: "hub-node13".into(),
            target_generation,
            issued_by: "admin".into(),
        }
    }

    #[tokio::test]
    async fn cross_directory_migration_preserves_tasks_links_deliveries_idempotency_and_fences_old_hub(
    ) {
        let dir_old = tempfile::tempdir().unwrap();
        let dir_new = tempfile::tempdir().unwrap();
        let mut cluster = ClusterAuthorityFence::new();
        let admin = human_admin();
        let exec = agent_exec();

        // Seed fake auth.db in old dir to prove credential databases are never transferred.
        std::fs::write(
            dir_old.path().join("auth.db"),
            "secret-token-hash-do-not-copy",
        )
        .unwrap();

        let mut old_hub = IsolatedHubNode::open_active(
            "hub-node10",
            "phantom",
            "main",
            dir_old.path().to_path_buf(),
            &mut cluster,
        )
        .unwrap();
        let mut new_hub = IsolatedHubNode::open_standby(
            "hub-node13",
            "phantom",
            "main",
            dir_new.path().to_path_buf(),
        )
        .unwrap();

        // Standby Hub must refuse writes before authorized takeover.
        let standby_write = new_hub
            .apply_write(
                &admin,
                json!({
                    "v": 2, "room_id": "main", "task_id": "T-EARLY", "kind": "task.create",
                    "request_id": "req-early", "expected_version": 0,
                    "data": {
                        "workspace_id": "phantom", "goal": "early", "assignee": "oraclevm/agy",
                        "scope": ["src"], "acceptance": ["ok"]
                    }
                }),
                false,
                &cluster,
            )
            .await;
        assert!(matches!(
            standby_write,
            Err(MigrationError::HubNotActive(_))
        ));

        // Seed a chat log entry to verify chat history and epoch survive cross-directory migration.
        let mut old_chat = RoomLog::open(old_hub.chat_log_path());
        let chat_seq = old_chat.next_seq();
        old_chat.append(super::super::RoomMsg {
            seq: chat_seq,
            ts: 1_798_500_000_000,
            from: super::super::Participant::human("admin"),
            kind: super::super::MsgKind::Say,
            text: "dispatch RV21-MIG-1".into(),
            mentions: vec![],
            refs: vec![],
        });
        let old_chat_epoch = old_chat.epoch().to_owned();
        drop(old_chat);

        // Create a task with a linked chat message on old Hub and record a receipt.
        let create_cmd = json!({
            "v": 2, "room_id": "main", "task_id": "RV21-MIG-1", "kind": "task.create",
            "request_id": "req-mig-create-1", "expected_version": 0,
            "data": {
                "workspace_id": "phantom", "goal": "Survive Hub migration",
                "assignee": "oraclevm/agy", "verifier": "admin",
                "scope": ["crates/phantom-server/src/room/migration.rs"],
                "acceptance": ["preserved"],
                "source_message": { "epoch": "ep-hub-1", "seq": 77 }
            }
        });
        let created = old_hub
            .apply_write(&admin, create_cmd.clone(), false, &cluster)
            .await
            .unwrap();
        assert_eq!(created["result"], "ok");

        let pending_before = old_hub.pending_jobs(&exec).await.unwrap();
        assert_eq!(pending_before.len(), 1);
        let delivery_id = pending_before[0]["delivery_id"]
            .as_str()
            .unwrap()
            .to_owned();

        // Freeze source Hub, verify old Hub loses write permission immediately.
        let auth = make_auth("tk-001", 2);
        old_hub
            .freeze_for_migration(&admin, &auth, &cluster)
            .unwrap();
        let blocked_old = old_hub
            .apply_write(&admin, create_cmd.clone(), false, &cluster)
            .await;
        assert!(matches!(blocked_old, Err(MigrationError::HubFenced(_))));

        let bundle = old_hub.export_bundle(&admin, &auth, &mut cluster).unwrap();
        assert!(!bundle.manifest.includes_credentials);
        assert_eq!(bundle.payload.tasks.len(), 1);
        assert_eq!(bundle.payload.message_links.len(), 1);
        assert_eq!(bundle.payload.outbox.len(), 1);

        // Unauthorized agent / device / cross-project takeover attempts must all fail.
        assert!(matches!(
            new_hub.takeover_from_bundle(
                &exec,
                &auth,
                &bundle,
                &mut cluster,
                FailureInjection::None
            ),
            Err(MigrationError::Unauthorized(_))
        ));
        assert!(matches!(
            new_hub.takeover_from_bundle(
                &device_admin(),
                &auth,
                &bundle,
                &mut cluster,
                FailureInjection::None
            ),
            Err(MigrationError::Unauthorized(_))
        ));
        let mut wrong_project_auth = auth.clone();
        wrong_project_auth.project_id = "other-project".into();
        assert!(matches!(
            new_hub.takeover_from_bundle(
                &admin,
                &wrong_project_auth,
                &bundle,
                &mut cluster,
                FailureInjection::None
            ),
            Err(MigrationError::ProjectMismatch { .. })
        ));
        assert!(!new_hub.fence_state().is_active());

        // Authorized takeover activates new Hub and demotes old Hub.
        let outcome = new_hub
            .takeover_from_bundle(&admin, &auth, &bundle, &mut cluster, FailureInjection::None)
            .unwrap();
        assert_eq!(
            outcome,
            TakeoverOutcome::Activated {
                generation: 2,
                tasks_restored: 1,
                events_restored: 2,
                writes_restored: 1,
                outbox_restored: 1,
                message_links_restored: 1,
            }
        );
        old_hub.complete_demotion(&auth).unwrap();
        assert!(!dir_new.path().join("auth.db").exists());
        let migrated_chat = RoomLog::open(new_hub.chat_log_path());
        assert_eq!(migrated_chat.epoch(), old_chat_epoch);
        let migrated_msgs = migrated_chat.since(None);
        assert_eq!(migrated_msgs.len(), 1);
        assert_eq!(migrated_msgs[0].text, "dispatch RV21-MIG-1");

        // Repeat takeover with same id + bundle is idempotent and does NOT duplicate outbox/events.
        let repeat = new_hub
            .takeover_from_bundle(&admin, &auth, &bundle, &mut cluster, FailureInjection::None)
            .unwrap();
        assert_eq!(repeat, TakeoverOutcome::AlreadyApplied { generation: 2 });

        let pending_after = new_hub.pending_jobs(&exec).await.unwrap();
        assert_eq!(pending_after.len(), 1);
        assert_eq!(pending_after[0]["task_id"], "RV21-MIG-1");
        assert_eq!(pending_after[0]["delivery_id"], delivery_id);

        // Replaying the original task.create request_id on the new Hub returns "replay" (no duplicate dispatch).
        let replay = new_hub
            .apply_write(&admin, create_cmd, false, &cluster)
            .await
            .unwrap();
        assert_eq!(replay["result"], "replay");

        // Linking the already-migrated chat message again is rejected by preserved message_links uniqueness.
        let dup_link = new_hub
            .apply_write(
                &admin,
                json!({
                    "v": 2, "room_id": "main", "task_id": "RV21-MIG-2", "kind": "task.create",
                    "request_id": "req-mig-dup-link", "expected_version": 0,
                    "data": {
                        "workspace_id": "phantom", "goal": "Dup link",
                        "assignee": "oraclevm/agy", "scope": ["src"], "acceptance": ["ok"],
                        "source_message": { "epoch": "ep-hub-1", "seq": 77 }
                    }
                }),
                false,
                &cluster,
            )
            .await
            .unwrap();
        assert_eq!(dup_link["result"], "already_linked");

        // New Hub can advance delivery receipts on the migrated task.
        let stored = new_hub
            .apply_write(
                &exec,
                json!({
                    "v": 2, "room_id": "main", "task_id": "RV21-MIG-1", "kind": "peer_stored",
                    "event_id": "ev-ps-1", "delivery_id": delivery_id, "attempt": 1,
                    "recipient": "oraclevm/agy", "data": {}
                }),
                true,
                &cluster,
            )
            .await
            .unwrap();
        assert_eq!(stored["result"], "ok");

        // Old Hub permanently lost write permission and cannot roll back.
        let old_write = old_hub
            .apply_write(
                &admin,
                json!({
                    "v": 2, "room_id": "main", "task_id": "RV21-STALE", "kind": "task.create",
                    "request_id": "req-stale", "expected_version": 0,
                    "data": {
                        "workspace_id": "phantom", "goal": "stale",
                        "assignee": "oraclevm/agy", "scope": ["src"], "acceptance": ["ok"]
                    }
                }),
                false,
                &cluster,
            )
            .await;
        assert!(matches!(old_write, Err(MigrationError::HubDemoted { .. })));
        assert!(old_hub
            .rollback_from_draining(&admin, &auth, &mut cluster)
            .is_err());

        let (events, watermark) = new_hub.sync_events(&admin, 0).await.unwrap();
        assert!(watermark >= 3);
        assert!(events
            .iter()
            .any(|e| e["task_id"] == "RV21-MIG-1" && e["kind"] == "peer_stored"));
    }

    #[tokio::test]
    async fn mid_flight_failure_rolls_back_cleanly_and_blocks_dual_hub_conflict_and_token_transfer()
    {
        let dir_old = tempfile::tempdir().unwrap();
        let dir_new = tempfile::tempdir().unwrap();
        let mut cluster = ClusterAuthorityFence::new();
        let admin = human_admin();

        let mut old_hub = IsolatedHubNode::open_active(
            "hub-node10",
            "phantom",
            "main",
            dir_old.path().to_path_buf(),
            &mut cluster,
        )
        .unwrap();
        let mut new_hub = IsolatedHubNode::open_standby(
            "hub-node13",
            "phantom",
            "main",
            dir_new.path().to_path_buf(),
        )
        .unwrap();

        old_hub
            .apply_write(
                &admin,
                json!({
                    "v": 2, "room_id": "main", "task_id": "RV21-RB-1", "kind": "task.create",
                    "request_id": "req-rb-1", "expected_version": 0,
                    "data": {
                        "workspace_id": "phantom", "goal": "Rollback check",
                        "assignee": "oraclevm/agy", "scope": ["src"], "acceptance": ["ok"]
                    }
                }),
                false,
                &cluster,
            )
            .await
            .unwrap();

        let auth = make_auth("tk-fail-1", 2);
        old_hub
            .freeze_for_migration(&admin, &auth, &cluster)
            .unwrap();
        let bundle = old_hub.export_bundle(&admin, &auth, &mut cluster).unwrap();

        // Mid-flight failure before commit keeps target standby and rolls back cleanly.
        assert!(matches!(
            new_hub.takeover_from_bundle(
                &admin,
                &auth,
                &bundle,
                &mut cluster,
                FailureInjection::BeforeCommit
            ),
            Err(MigrationError::InjectedFailure("before_commit"))
        ));
        assert!(!new_hub.fence_state().is_active());

        // Mid-flight failure after stage before activation also prevents target writes.
        assert!(matches!(
            new_hub.takeover_from_bundle(
                &admin,
                &auth,
                &bundle,
                &mut cluster,
                FailureInjection::AfterStageBeforeActivate
            ),
            Err(MigrationError::InjectedFailure(
                "after_stage_before_activate"
            ))
        ));
        assert!(!new_hub.fence_state().is_active());

        // Source Hub can safely roll back to Active and continue accepting writes.
        old_hub
            .rollback_from_draining(&admin, &auth, &mut cluster)
            .unwrap();
        let resumed_write = old_hub
            .apply_write(
                &admin,
                json!({
                    "v": 2, "room_id": "main", "task_id": "RV21-RB-2", "kind": "task.create",
                    "request_id": "req-rb-2", "expected_version": 0,
                    "data": {
                        "workspace_id": "phantom", "goal": "After rollback",
                        "assignee": "oraclevm/agy", "scope": ["src"], "acceptance": ["ok"]
                    }
                }),
                false,
                &cluster,
            )
            .await
            .unwrap();
        assert_eq!(resumed_write["result"], "ok");

        assert!(matches!(
            new_hub.takeover_from_bundle(
                &admin,
                &auth,
                &bundle,
                &mut cluster,
                FailureInjection::None
            ),
            Err(MigrationError::HubFenced(_))
        ));
        // Token/credential transfer in bundle is explicitly rejected (both file entries and embedded secrets).
        let mut poisoned_bundle = bundle.clone();
        poisoned_bundle.payload.extra_files.push("auth.db".into());
        poisoned_bundle.manifest.payload_sha256 =
            compute_payload_sha256(&poisoned_bundle.payload).unwrap();
        assert!(matches!(
            new_hub.takeover_from_bundle(
                &admin,
                &auth,
                &poisoned_bundle,
                &mut cluster,
                FailureInjection::None
            ),
            Err(MigrationError::ForbiddenCredentialTransfer(_))
        ));

        let mut bearer_bundle = bundle.clone();
        bearer_bundle.payload.late.push(LateRow {
            actor: "leak".into(),
            body: "Authorization: Bearer super-secret-token".into(),
        });
        bearer_bundle.manifest.payload_sha256 =
            compute_payload_sha256(&bearer_bundle.payload).unwrap();
        assert!(matches!(
            new_hub.takeover_from_bundle(
                &admin,
                &auth,
                &bearer_bundle,
                &mut cluster,
                FailureInjection::None
            ),
            Err(MigrationError::ForbiddenCredentialTransfer(_))
        ));

        // Corrupted payload digest is rejected.
        let mut tampered = bundle.clone();
        tampered.manifest.payload_sha256 = "0".repeat(64);
        assert!(matches!(
            new_hub.takeover_from_bundle(
                &admin,
                &auth,
                &tampered,
                &mut cluster,
                FailureInjection::None
            ),
            Err(MigrationError::DigestMismatch)
        ));

        // Dual-hub split-brain conflict: if a new Hub is promoted while old Hub thinks it is still
        // Active (without calling complete_demotion), cluster fence blocks old Hub writes immediately.
        let stale_view = old_hub.fence.clone();
        let auth2 = make_auth("tk-ok-2", 2);
        assert!(old_hub.export_bundle(&admin, &auth, &mut cluster).is_err());
        old_hub
            .freeze_for_migration(&admin, &auth2, &cluster)
            .unwrap();
        let bundle2 = old_hub.export_bundle(&admin, &auth2, &mut cluster).unwrap();
        // Simulate a stale process retaining its original local view.
        old_hub.fence = stale_view;
        // Now simulate split-brain: new_hub takes over generation 2 while old_hub still holds Active(gen=1).
        new_hub
            .takeover_from_bundle(
                &admin,
                &auth2,
                &bundle2,
                &mut cluster,
                FailureInjection::None,
            )
            .unwrap();
        let split_brain_write = old_hub
            .apply_write(
                &admin,
                json!({
                    "v": 2, "room_id": "main", "task_id": "RV21-SPLIT", "kind": "task.create",
                    "request_id": "req-split", "expected_version": 0,
                    "data": {
                        "workspace_id": "phantom", "goal": "Split brain",
                        "assignee": "oraclevm/agy", "scope": ["src"], "acceptance": ["ok"]
                    }
                }),
                false,
                &cluster,
            )
            .await;
        assert!(matches!(
            split_brain_write,
            Err(MigrationError::DualHubConflict {
                active_generation: 2,
                ..
            })
        ));
        // Auto-demoted after detecting split-brain.
        assert!(matches!(
            old_hub.fence_state(),
            HubFenceState::Demoted { generation: 2, .. }
        ));

        // Replaying an older/stale generation takeover on a third standby fails closed.
        let dir_third = tempfile::tempdir().unwrap();
        let mut third_hub = IsolatedHubNode::open_standby(
            "hub-node3",
            "phantom",
            "main",
            dir_third.path().to_path_buf(),
        )
        .unwrap();
        let mut stale_auth = auth2.clone();
        stale_auth.target_hub_id = "hub-node3".into();
        let mut stale_bundle = bundle2.clone();
        stale_bundle.manifest.target_hub_id = "hub-node3".into();
        assert!(matches!(
            third_hub.takeover_from_bundle(
                &admin,
                &stale_auth,
                &stale_bundle,
                &mut cluster,
                FailureInjection::None
            ),
            Err(MigrationError::DualHubConflict {
                active_generation: 2,
                ..
            })
        ));
    }
}
