//! SQLite-backed identity and credential store (`auth.db`) plus ephemeral
//! in-memory tokens, one-time codes, and per-IP rate limiting.
//!
//! All long-lived credentials (users, invites, paired devices, registered
//! external agents) live in SQLite with WAL mode and `0600` permissions on Unix
//! so changes take effect immediately without restarting the server. Plaintext
//! tokens and one-time codes are never persisted; only SHA-256 digests are
//! stored.

use std::collections::{HashMap, VecDeque};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

/// Scopes granted to managed ephemeral agents and registered external agents.
/// Agents never receive `decision:approve`.
pub const AGENT_SCOPES: &[&str] = &[
    "room:post",
    "task:claim",
    "task:update",
    "decision:propose",
];

const PAIR_CODE_TTL_MS: i64 = 10 * 60 * 1000;
const REGISTER_CODE_TTL_MS: i64 = 10 * 60 * 1000;
const PBKDF2_ITERATIONS: u32 = 100_000;
const PBKDF2_SALT_LEN: usize = 16;
const PBKDF2_HASH_LEN: usize = 32;
const RATE_LIMIT_WINDOW: Duration = Duration::from_secs(60);
const RATE_LIMIT_MAX_ATTEMPTS: usize = 5;
const RATE_LIMIT_MAX_KEYS: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UserRole {
    Admin,
    Member,
    RoomOnly,
}

impl UserRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::Member => "member",
            Self::RoomOnly => "room-only",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "admin" => Some(Self::Admin),
            "member" => Some(Self::Member),
            "room-only" => Some(Self::RoomOnly),
            _ => None,
        }
    }

    pub fn is_admin(self) -> bool {
        matches!(self, Self::Admin)
    }

    /// Whether this role may access `/ws` (PTY/shell/fs) and `/files`.
    pub fn can_access_workspace(self) -> bool {
        !matches!(self, Self::RoomOnly)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentVisibility {
    Team,
    Private,
}

impl AgentVisibility {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Team => "team",
            Self::Private => "private",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "team" => Some(Self::Team),
            "private" => Some(Self::Private),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserRecord {
    pub id: String,
    pub username: String,
    pub display_name: String,
    pub role: UserRole,
    pub disabled: bool,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InviteRecord {
    pub id: String,
    pub role: UserRole,
    pub created_by: String,
    pub expires_at: i64,
    pub used_by: Option<String>,
    pub used_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceRecord {
    pub id: String,
    pub user_id: String,
    pub username: String,
    pub device_name: String,
    pub created_at: i64,
    pub last_seen_at: Option<i64>,
    pub revoked_at: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct VerifiedDevice {
    pub device_id: String,
    pub user_id: String,
    pub username: String,
    pub display_name: String,
    pub role: UserRole,
    pub device_name: String,
    pub token_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisteredAgentRecord {
    pub id: String,
    pub owner_user_id: String,
    pub owner: String,
    pub agent_id: String,
    pub name: String,
    pub role: String,
    pub visibility: AgentVisibility,
    pub mode: String,
    pub created_at: i64,
    pub last_seen_at: Option<i64>,
    pub revoked_at: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct EphemeralAgent {
    pub id: String,
    pub agent_id: String,
    pub owner: String,
    pub name: String,
    pub session_id: String,
    pub visibility: AgentVisibility,
    pub token_hash: String,
    pub scopes: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct VerifiedAgent {
    pub id: String,
    pub owner: String,
    pub agent_id: String,
    pub name: String,
    pub role: String,
    pub visibility: AgentVisibility,
    pub scopes: Vec<String>,
    pub is_ephemeral: bool,
    pub token_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectDispatchRecord {
    pub project_key: String,
    pub mode: String,
    pub coordinator: String,
    pub revision: i64,
    pub updated_by: String,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DispatchProposalRecord {
    pub id: String,
    pub project_key: String,
    pub task_id: String,
    pub proposer: String,
    pub goal: String,
    pub assignee: String,
    pub verifier: String,
    pub scope: Vec<String>,
    pub acceptance: Vec<String>,
    pub depends_on: Vec<String>,
    pub forbidden: Vec<String>,
    pub artifacts: Vec<serde_json::Value>,
    pub schedule: Option<serde_json::Value>,
    pub reason: String,
    pub status: String,
    pub created_at: i64,
    pub decided_at: Option<i64>,
    pub decided_by: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DispatchAuditRecord {
    pub id: i64,
    pub project_key: String,
    pub actor: String,
    pub action: String,
    pub task_id: Option<String>,
    pub detail: serde_json::Value,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerRecord {
    pub id: String,
    pub owner_user_id: String,
    pub owner: String,
    pub peer_name: String,
    pub created_at: i64,
    pub last_seen_at: Option<i64>,
    pub revoked_at: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct VerifiedPeer {
    pub peer_id: String,
    pub owner_user_id: String,
    pub owner: String,
    pub peer_name: String,
    pub token_hash: String,
}

#[derive(Debug, Clone)]
struct PairCodeEntry {
    user_id: String,
    expires_at: i64,
}

#[derive(Debug, Clone)]
struct PeerPairCodeEntry {
    owner_user_id: String,
    suggested_name: Option<String>,
    expires_at: i64,
}

#[derive(Debug, Clone)]
pub struct AgentRegisterCodeEntry {
    pub owner_user_id: String,
    pub owner: String,
    pub name: Option<String>,
    pub role: Option<String>,
    pub visibility: Option<AgentVisibility>,
    pub expires_at: i64,
}

#[derive(Default)]
struct MemoryState {
    pair_codes: HashMap<String, PairCodeEntry>,
    peer_pair_codes: HashMap<String, PeerPairCodeEntry>,
    agent_register_codes: HashMap<String, AgentRegisterCodeEntry>,
    ephemeral_agents: HashMap<String, EphemeralAgent>,
    rate_limits: HashMap<String, VecDeque<Instant>>,
}

pub struct CredentialsStore {
    pub(super) dispatch_lock: tokio::sync::Mutex<()>,
    conn: Mutex<Connection>,
    mem: Mutex<MemoryState>,
}

impl CredentialsStore {
    pub fn default_path() -> PathBuf {
        dirs::data_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("phantom")
            .join("auth.db")
    }

    pub fn open(path: impl AsRef<Path>) -> Result<Self, String> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("create auth db dir {}: {e}", parent.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
        }
        let conn = Connection::open(path)
            .map_err(|e| format!("open auth db {}: {e}", path.display()))?;
        init_schema(&conn)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(Self {
            conn: Mutex::new(conn),
            mem: Mutex::new(MemoryState::default()),
            dispatch_lock: Default::default(),
        })
    }

    pub fn open_in_memory() -> Result<Self, String> {
        let conn = Connection::open_in_memory()
            .map_err(|e| format!("open in-memory auth db: {e}"))?;
        init_schema(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
            mem: Mutex::new(MemoryState::default()),
            dispatch_lock: Default::default(),
        })
    }

    // ------------------------------------------------------------------ users

    pub fn user_count(&self) -> Result<usize, String> {
        let conn = self.conn.lock().expect("auth db poisoned");
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM users", [], |row| row.get(0))
            .map_err(|e| format!("count users: {e}"))?;
        Ok(count.max(0) as usize)
    }

    /// Seeds the initial admin account from `config.yaml` when `users` is empty.
    pub fn seed_initial_admin(
        &self,
        username: &str,
        password: &str,
    ) -> Result<Option<UserRecord>, String> {
        let mut conn = self.conn.lock().expect("auth db poisoned");
        let tx = conn
            .transaction()
            .map_err(|e| format!("begin seed admin tx: {e}"))?;
        let count: i64 = tx
            .query_row("SELECT COUNT(*) FROM users", [], |row| row.get(0))
            .map_err(|e| format!("count users: {e}"))?;
        if count > 0 {
            return Ok(None);
        }
        let username = validate_username(username)?;
        let id = format!("usr_{}", random_token_hex(12));
        let created_at = now_ms();
        let password_hash = hash_password(password);
        tx.execute(
            "INSERT INTO users (id, username, display_name, password_hash, role, disabled, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6)",
            params![id, username, username, password_hash, UserRole::Admin.as_str(), created_at],
        )
        .map_err(|e| format!("insert seeded admin: {e}"))?;
        tx.commit().map_err(|e| format!("commit seed admin: {e}"))?;
        Ok(Some(UserRecord {
            id,
            username: username.clone(),
            display_name: username,
            role: UserRole::Admin,
            disabled: false,
            created_at,
        }))
    }

    pub fn create_user(
        &self,
        username: &str,
        display_name: Option<&str>,
        password: &str,
        role: UserRole,
    ) -> Result<UserRecord, String> {
        let username = validate_username(username)?;
        if password.is_empty() {
            return Err("password must not be empty".into());
        }
        let display = display_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&username)
            .to_string();
        let id = format!("usr_{}", random_token_hex(12));
        let created_at = now_ms();
        let password_hash = hash_password(password);
        let conn = self.conn.lock().expect("auth db poisoned");
        conn.execute(
            "INSERT INTO users (id, username, display_name, password_hash, role, disabled, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6)",
            params![id, username, display, password_hash, role.as_str(), created_at],
        )
        .map_err(|e| {
            if is_unique_violation(&e) {
                format!("username {username:?} is already taken")
            } else {
                format!("create user: {e}")
            }
        })?;
        Ok(UserRecord {
            id,
            username,
            display_name: display,
            role,
            disabled: false,
            created_at,
        })
    }

    /// Authenticates a user by username and password.
    ///
    /// When `username` is `None` or empty, checks the earliest non-disabled
    /// admin user to preserve backward compatibility with single-password
    /// setups.
    pub fn authenticate_user(
        &self,
        username: Option<&str>,
        password: &str,
    ) -> Result<Option<UserRecord>, String> {
        let conn = self.conn.lock().expect("auth db poisoned");
        let name = username.map(str::trim).filter(|s| !s.is_empty());
        let row: Option<(UserRecord, String)> = match name {
            Some(uname) => conn
                .query_row(
                    "SELECT id, username, display_name, role, disabled, created_at, password_hash
                     FROM users WHERE username = ?1",
                    params![uname],
                    row_to_user_with_hash,
                )
                .optional()
                .map_err(|e| format!("query user: {e}"))?,
            None => conn
                .query_row(
                    "SELECT id, username, display_name, role, disabled, created_at, password_hash
                     FROM users WHERE role = 'admin' AND disabled = 0
                     ORDER BY created_at ASC LIMIT 1",
                    [],
                    row_to_user_with_hash,
                )
                .optional()
                .map_err(|e| format!("query default admin: {e}"))?,
        };
        let Some((user, stored_hash)) = row else {
            // Run a dummy PBKDF2 verification to equalize timing on unknown users.
            let _ = verify_password(DUMMY_PASSWORD_HASH, password);
            return Ok(None);
        };
        if user.disabled {
            let _ = verify_password(DUMMY_PASSWORD_HASH, password);
            return Ok(None);
        }
        if verify_password(&stored_hash, password) {
            Ok(Some(user))
        } else {
            Ok(None)
        }
    }

    pub fn get_user_by_id(&self, id: &str) -> Result<Option<UserRecord>, String> {
        let conn = self.conn.lock().expect("auth db poisoned");
        conn.query_row(
            "SELECT id, username, display_name, role, disabled, created_at
             FROM users WHERE id = ?1",
            params![id],
            row_to_user,
        )
        .optional()
        .map_err(|e| format!("get user by id: {e}"))
    }

    pub fn get_user_by_username(&self, username: &str) -> Result<Option<UserRecord>, String> {
        let conn = self.conn.lock().expect("auth db poisoned");
        conn.query_row(
            "SELECT id, username, display_name, role, disabled, created_at
             FROM users WHERE username = ?1",
            params![username],
            row_to_user,
        )
        .optional()
        .map_err(|e| format!("get user by username: {e}"))
    }

    pub fn list_users(&self) -> Result<Vec<UserRecord>, String> {
        let conn = self.conn.lock().expect("auth db poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT id, username, display_name, role, disabled, created_at
                 FROM users ORDER BY created_at ASC",
            )
            .map_err(|e| format!("prepare list users: {e}"))?;
        let rows = stmt
            .query_map([], row_to_user)
            .map_err(|e| format!("query list users: {e}"))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| format!("read user row: {e}"))?);
        }
        Ok(out)
    }

    pub fn update_user(
        &self,
        id: &str,
        role: Option<UserRole>,
        disabled: Option<bool>,
        display_name: Option<&str>,
    ) -> Result<Option<UserRecord>, String> {
        let mut conn = self.conn.lock().expect("auth db poisoned");
        let tx = conn
            .transaction()
            .map_err(|e| format!("begin update user tx: {e}"))?;
        let existing = tx
            .query_row(
                "SELECT id, username, display_name, role, disabled, created_at
                 FROM users WHERE id = ?1",
                params![id],
                row_to_user,
            )
            .optional()
            .map_err(|e| format!("fetch user for update: {e}"))?;
        let Some(mut user) = existing else {
            return Ok(None);
        };
        if let Some(new_role) = role {
            user.role = new_role;
        }
        if let Some(new_disabled) = disabled {
            user.disabled = new_disabled;
        }
        if let Some(new_display) = display_name {
            let trimmed = new_display.trim();
            if !trimmed.is_empty() {
                user.display_name = trimmed.to_string();
            }
        }
        tx.execute(
            "UPDATE users SET role = ?1, disabled = ?2, display_name = ?3 WHERE id = ?4",
            params![
                user.role.as_str(),
                if user.disabled { 1i64 } else { 0i64 },
                user.display_name,
                id
            ],
        )
        .map_err(|e| format!("update user: {e}"))?;
        tx.commit().map_err(|e| format!("commit update user: {e}"))?;
        Ok(Some(user))
    }

    pub fn active_token_hashes_for_user(&self, user_id: &str) -> Vec<String> {
        let conn = self.conn.lock().expect("auth db poisoned");
        let mut hashes = Vec::new();
        if let Ok(mut stmt) = conn.prepare(
            "SELECT token_hash FROM devices WHERE user_id = ?1 AND revoked_at IS NULL",
        ) {
            if let Ok(rows) = stmt.query_map(params![user_id], |r| r.get::<_, String>(0)) {
                hashes.extend(rows.flatten());
            }
        }
        if let Ok(mut stmt) = conn.prepare(
            "SELECT token_hash FROM agents WHERE owner_user_id = ?1 AND revoked_at IS NULL",
        ) {
            if let Ok(rows) = stmt.query_map(params![user_id], |r| r.get::<_, String>(0)) {
                hashes.extend(rows.flatten());
            }
        }
        if let Ok(mut stmt) = conn.prepare(
            "SELECT token_hash FROM peers WHERE owner_user_id = ?1 AND revoked_at IS NULL",
        ) {
            if let Ok(rows) = stmt.query_map(params![user_id], |r| r.get::<_, String>(0)) {
                hashes.extend(rows.flatten());
            }
        }
        hashes
    }

    // ---------------------------------------------------------------- invites

    pub fn create_invite(
        &self,
        role: UserRole,
        created_by: &str,
        ttl_secs: i64,
    ) -> Result<(InviteRecord, String), String> {
        let code = random_token_hex(24);
        let code_hash = sha256_hex(&code);
        let id = format!("inv_{}", random_token_hex(10));
        let expires_at = now_ms() + ttl_secs.max(60) * 1000;
        let conn = self.conn.lock().expect("auth db poisoned");
        conn.execute(
            "INSERT INTO invites (code_hash, id, role, created_by, expires_at, used_by, used_at)
             VALUES (?1, ?2, ?3, ?4, ?5, NULL, NULL)",
            params![code_hash, id, role.as_str(), created_by, expires_at],
        )
        .map_err(|e| format!("create invite: {e}"))?;
        Ok((
            InviteRecord {
                id,
                role,
                created_by: created_by.to_string(),
                expires_at,
                used_by: None,
                used_at: None,
            },
            code,
        ))
    }

    pub fn get_valid_invite(&self, code: &str) -> Result<Option<InviteRecord>, String> {
        let code_hash = sha256_hex(code.trim());
        let now = now_ms();
        let conn = self.conn.lock().expect("auth db poisoned");
        conn.query_row(
            "SELECT id, role, created_by, expires_at, used_by, used_at
             FROM invites
             WHERE code_hash = ?1 AND used_at IS NULL AND expires_at > ?2",
            params![code_hash, now],
            row_to_invite,
        )
        .optional()
        .map_err(|e| format!("get invite: {e}"))
    }

    pub fn list_invites(&self) -> Result<Vec<InviteRecord>, String> {
        let conn = self.conn.lock().expect("auth db poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT id, role, created_by, expires_at, used_by, used_at
                 FROM invites ORDER BY expires_at DESC",
            )
            .map_err(|e| format!("prepare list invites: {e}"))?;
        let rows = stmt
            .query_map([], row_to_invite)
            .map_err(|e| format!("query list invites: {e}"))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| format!("read invite row: {e}"))?);
        }
        Ok(out)
    }

    pub fn accept_invite(
        &self,
        code: &str,
        username: &str,
        display_name: Option<&str>,
        password: &str,
    ) -> Result<UserRecord, String> {
        let username = validate_username(username)?;
        if password.len() < 6 {
            return Err("password must be at least 6 characters".into());
        }
        let display = display_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&username)
            .to_string();
        let code_hash = sha256_hex(code.trim());
        let now = now_ms();
        let password_hash = hash_password(password);
        let user_id = format!("usr_{}", random_token_hex(12));

        let mut conn = self.conn.lock().expect("auth db poisoned");
        let tx = conn
            .transaction()
            .map_err(|e| format!("begin accept invite tx: {e}"))?;
        let invite = tx
            .query_row(
                "SELECT id, role, created_by, expires_at, used_by, used_at
                 FROM invites WHERE code_hash = ?1",
                params![code_hash],
                row_to_invite,
            )
            .optional()
            .map_err(|e| format!("lookup invite: {e}"))?;
        let Some(invite) = invite else {
            return Err("invalid invite code".into());
        };
        if invite.used_at.is_some() {
            return Err("invite has already been used".into());
        }
        if invite.expires_at <= now {
            return Err("invite has expired".into());
        }

        tx.execute(
            "INSERT INTO users (id, username, display_name, password_hash, role, disabled, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6)",
            params![user_id, username, display, password_hash, invite.role.as_str(), now],
        )
        .map_err(|e| {
            if is_unique_violation(&e) {
                format!("username {username:?} is already taken")
            } else {
                format!("create invited user: {e}")
            }
        })?;

        let updated = tx
            .execute(
                "UPDATE invites SET used_by = ?1, used_at = ?2
                 WHERE code_hash = ?3 AND used_at IS NULL",
                params![username, now, code_hash],
            )
            .map_err(|e| format!("mark invite used: {e}"))?;
        if updated != 1 {
            return Err("invite has already been used".into());
        }
        tx.commit().map_err(|e| format!("commit accept invite: {e}"))?;

        Ok(UserRecord {
            id: user_id,
            username,
            display_name: display,
            role: invite.role,
            disabled: false,
            created_at: now,
        })
    }

    // --------------------------------------------------- devices & pair codes

    pub fn create_pair_code(&self, user_id: &str) -> (String, i64) {
        let code = random_token_hex(16);
        let code_hash = sha256_hex(&code);
        let now = now_ms();
        let expires_at = now + PAIR_CODE_TTL_MS;
        let mut mem = self.mem.lock().expect("credentials mem poisoned");
        mem.pair_codes.retain(|_, v| v.expires_at > now);
        mem.pair_codes.insert(
            code_hash,
            PairCodeEntry {
                user_id: user_id.to_string(),
                expires_at,
            },
        );
        (code, expires_at)
    }

    pub fn consume_pair_code(&self, code: &str) -> Result<Option<UserRecord>, String> {
        let code_hash = sha256_hex(code.trim());
        let now = now_ms();
        let entry = {
            let mut mem = self.mem.lock().expect("credentials mem poisoned");
            mem.pair_codes.retain(|_, v| v.expires_at > now);
            mem.pair_codes.remove(&code_hash)
        };
        let Some(entry) = entry else {
            return Ok(None);
        };
        if entry.expires_at <= now {
            return Ok(None);
        }
        let user = self.get_user_by_id(&entry.user_id)?;
        Ok(user.filter(|u| !u.disabled))
    }

    pub fn create_device(
        &self,
        user_id: &str,
        device_name: &str,
    ) -> Result<(DeviceRecord, String), String> {
        let device_name = device_name.trim();
        let device_name = if device_name.is_empty() {
            "Unnamed device"
        } else {
            device_name
        };
        if device_name.len() > 128 {
            return Err("device name too long".into());
        }
        let user = self
            .get_user_by_id(user_id)?
            .ok_or_else(|| "user not found".to_string())?;
        if user.disabled {
            return Err("user account is disabled".into());
        }
        let id = format!("dev_{}", random_token_hex(12));
        let token = random_token_hex(32);
        let token_hash = sha256_hex(&token);
        let created_at = now_ms();
        let conn = self.conn.lock().expect("auth db poisoned");
        conn.execute(
            "INSERT INTO devices (id, user_id, device_name, token_hash, created_at, last_seen_at, revoked_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5, NULL)",
            params![id, user_id, device_name, token_hash, created_at],
        )
        .map_err(|e| format!("create device: {e}"))?;
        Ok((
            DeviceRecord {
                id,
                user_id: user.id,
                username: user.username,
                device_name: device_name.to_string(),
                created_at,
                last_seen_at: Some(created_at),
                revoked_at: None,
            },
            token,
        ))
    }

    pub fn verify_device(&self, token: &str) -> Option<VerifiedDevice> {
        let trimmed = token.trim();
        if trimmed.is_empty() {
            return None;
        }
        let token_hash = sha256_hex(trimmed);
        let conn = self.conn.lock().expect("auth db poisoned");
        let found: Option<(String, String, String, String, String, String)> = conn
            .query_row(
                "SELECT d.id, d.user_id, u.username, u.display_name, u.role, d.device_name
                 FROM devices d
                 JOIN users u ON u.id = d.user_id
                 WHERE d.token_hash = ?1 AND d.revoked_at IS NULL AND u.disabled = 0",
                params![token_hash],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                },
            )
            .optional()
            .ok()
            .flatten();
        let (device_id, user_id, username, display_name, role_raw, device_name) = found?;
        let role = UserRole::parse(&role_raw)?;
        let _ = conn.execute(
            "UPDATE devices SET last_seen_at = ?1 WHERE id = ?2",
            params![now_ms(), device_id],
        );
        Some(VerifiedDevice {
            device_id,
            user_id,
            username,
            display_name,
            role,
            device_name,
            token_hash,
        })
    }

    pub fn list_devices(&self, user_id: Option<&str>) -> Result<Vec<DeviceRecord>, String> {
        let conn = self.conn.lock().expect("auth db poisoned");
        let mut out = Vec::new();
        match user_id {
            Some(uid) => {
                let mut stmt = conn
                    .prepare(
                        "SELECT d.id, d.user_id, u.username, d.device_name, d.created_at, d.last_seen_at, d.revoked_at
                         FROM devices d
                         JOIN users u ON u.id = d.user_id
                         WHERE d.user_id = ?1 AND d.revoked_at IS NULL
                         ORDER BY d.created_at DESC",
                    )
                    .map_err(|e| format!("prepare list devices: {e}"))?;
                let rows = stmt
                    .query_map(params![uid], row_to_device)
                    .map_err(|e| format!("query list devices: {e}"))?;
                for row in rows {
                    out.push(row.map_err(|e| format!("read device row: {e}"))?);
                }
            }
            None => {
                let mut stmt = conn
                    .prepare(
                        "SELECT d.id, d.user_id, u.username, d.device_name, d.created_at, d.last_seen_at, d.revoked_at
                         FROM devices d
                         JOIN users u ON u.id = d.user_id
                         WHERE d.revoked_at IS NULL
                         ORDER BY d.created_at DESC",
                    )
                    .map_err(|e| format!("prepare list all devices: {e}"))?;
                let rows = stmt
                    .query_map([], row_to_device)
                    .map_err(|e| format!("query list all devices: {e}"))?;
                for row in rows {
                    out.push(row.map_err(|e| format!("read device row: {e}"))?);
                }
            }
        }
        Ok(out)
    }

    /// Revokes a paired device. Returns `Ok(Some((token_hash, username)))` if
    /// revoked, `Ok(None)` if not found, or `Err("forbidden")` if unauthorized.
    pub fn revoke_device(
        &self,
        device_id: &str,
        requester_user_id: &str,
        is_admin: bool,
    ) -> Result<Option<(String, String)>, String> {
        let mut conn = self.conn.lock().expect("auth db poisoned");
        let tx = conn
            .transaction()
            .map_err(|e| format!("begin revoke device tx: {e}"))?;
        let existing: Option<(String, String, String, Option<i64>)> = tx
            .query_row(
                "SELECT d.user_id, d.token_hash, u.username, d.revoked_at
                 FROM devices d
                 JOIN users u ON u.id = d.user_id
                 WHERE d.id = ?1",
                params![device_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()
            .map_err(|e| format!("lookup device: {e}"))?;
        let Some((owner_id, token_hash, username, revoked_at)) = existing else {
            return Ok(None);
        };
        if !is_admin && owner_id != requester_user_id {
            return Err("forbidden".into());
        }
        if revoked_at.is_none() {
            tx.execute(
                "UPDATE devices SET revoked_at = ?1 WHERE id = ?2",
                params![now_ms(), device_id],
            )
            .map_err(|e| format!("revoke device: {e}"))?;
        }
        tx.commit().map_err(|e| format!("commit revoke device: {e}"))?;
        Ok(Some((token_hash, username)))
    }

    // --------------------------------------------------- peers & pair codes

    pub fn create_peer_pair_code(
        &self,
        owner_user_id: &str,
        suggested_name: Option<String>,
    ) -> (String, i64) {
        let code = random_token_hex(16);
        let code_hash = sha256_hex(&code);
        let now = now_ms();
        let expires_at = now + PAIR_CODE_TTL_MS;
        let suggested_name = suggested_name
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let mut mem = self.mem.lock().expect("credentials mem poisoned");
        mem.peer_pair_codes.retain(|_, v| v.expires_at > now);
        mem.peer_pair_codes.insert(
            code_hash,
            PeerPairCodeEntry {
                owner_user_id: owner_user_id.to_string(),
                suggested_name,
                expires_at,
            },
        );
        (code, expires_at)
    }

    pub fn consume_peer_pair_code(
        &self,
        code: &str,
    ) -> Result<Option<(UserRecord, Option<String>)>, String> {
        let code_hash = sha256_hex(code.trim());
        let now = now_ms();
        let entry = {
            let mut mem = self.mem.lock().expect("credentials mem poisoned");
            mem.peer_pair_codes.retain(|_, v| v.expires_at > now);
            mem.peer_pair_codes.remove(&code_hash)
        };
        let Some(entry) = entry else {
            return Ok(None);
        };
        if entry.expires_at <= now {
            return Ok(None);
        }
        let user = self.get_user_by_id(&entry.owner_user_id)?;
        Ok(user
            .filter(|u| !u.disabled && u.role.can_access_workspace())
            .map(|u| (u, entry.suggested_name)))
    }

    pub fn create_peer(
        &self,
        owner_user_id: &str,
        peer_name: &str,
    ) -> Result<(PeerRecord, String), String> {
        let peer_name = validate_peer_name(peer_name)?;
        let owner = self
            .get_user_by_id(owner_user_id)?
            .ok_or_else(|| "owner user not found".to_string())?;
        if owner.disabled {
            return Err("owner account is disabled".into());
        }
        if !owner.role.can_access_workspace() {
            return Err("room-only accounts cannot pair peer servers".into());
        }
        let id = format!("peer_{}", random_token_hex(12));
        let token = random_token_hex(32);
        let token_hash = sha256_hex(&token);
        let created_at = now_ms();
        let mut conn = self.conn.lock().expect("auth db poisoned");
        let tx = conn
            .transaction()
            .map_err(|e| format!("begin create peer tx: {e}"))?;
        let existing: Option<String> = tx
            .query_row(
                "SELECT id FROM peers WHERE peer_name = ?1 AND revoked_at IS NULL LIMIT 1",
                params![peer_name],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| format!("check duplicate peer name: {e}"))?;
        if existing.is_some() {
            return Err(format!(
                "peer name {peer_name:?} is already paired; revoke it first or choose another name"
            ));
        }
        tx.execute(
            "INSERT INTO peers (id, owner_user_id, peer_name, token_hash, created_at, last_seen_at, revoked_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5, NULL)",
            params![id, owner.id, peer_name, token_hash, created_at],
        )
        .map_err(|e| format!("create peer: {e}"))?;
        tx.commit().map_err(|e| format!("commit create peer: {e}"))?;
        Ok((
            PeerRecord {
                id,
                owner_user_id: owner.id,
                owner: owner.username,
                peer_name,
                created_at,
                last_seen_at: Some(created_at),
                revoked_at: None,
            },
            token,
        ))
    }

    pub fn verify_peer(&self, token: &str) -> Option<VerifiedPeer> {
        let trimmed = token.trim();
        if trimmed.is_empty() {
            return None;
        }
        let token_hash = sha256_hex(trimmed);
        let conn = self.conn.lock().expect("auth db poisoned");
        let found: Option<(String, String, String, String, String)> = conn
            .query_row(
                "SELECT p.id, p.owner_user_id, u.username, u.role, p.peer_name
                 FROM peers p
                 JOIN users u ON u.id = p.owner_user_id
                 WHERE p.token_hash = ?1 AND p.revoked_at IS NULL AND u.disabled = 0",
                params![token_hash],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .optional()
            .ok()
            .flatten();
        let (peer_id, owner_user_id, owner, role_raw, peer_name) = found?;
        let role = UserRole::parse(&role_raw)?;
        if !role.can_access_workspace() {
            return None;
        }
        let _ = conn.execute(
            "UPDATE peers SET last_seen_at = ?1 WHERE id = ?2",
            params![now_ms(), peer_id],
        );
        Some(VerifiedPeer {
            peer_id,
            owner_user_id,
            owner,
            peer_name,
            token_hash,
        })
    }

    /// Returns true if `peer_name` belongs to an active, non-revoked paired
    /// peer whose owner account is enabled and has workspace access.
    pub fn is_active_peer_name(&self, peer_name: &str) -> bool {
        let trimmed = peer_name.trim();
        if trimmed.is_empty() {
            return false;
        }
        let conn = self.conn.lock().expect("auth db poisoned");
        let role_raw: Option<String> = conn
            .query_row(
                "SELECT u.role
                 FROM peers p
                 JOIN users u ON u.id = p.owner_user_id
                 WHERE p.peer_name = ?1 AND p.revoked_at IS NULL AND u.disabled = 0
                 LIMIT 1",
                params![trimmed],
                |row| row.get(0),
            )
            .optional()
            .ok()
            .flatten();
        role_raw
            .and_then(|r| UserRole::parse(&r))
            .is_some_and(UserRole::can_access_workspace)
    }

    pub fn list_peers(&self) -> Result<Vec<PeerRecord>, String> {
        let conn = self.conn.lock().expect("auth db poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT p.id, p.owner_user_id, u.username, p.peer_name, p.created_at, p.last_seen_at, p.revoked_at
                 FROM peers p
                 JOIN users u ON u.id = p.owner_user_id
                 WHERE p.revoked_at IS NULL AND u.disabled = 0
                 ORDER BY p.created_at DESC",
            )
            .map_err(|e| format!("prepare list peers: {e}"))?;
        let rows = stmt
            .query_map([], row_to_peer)
            .map_err(|e| format!("query list peers: {e}"))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| format!("read peer row: {e}"))?);
        }
        Ok(out)
    }

    pub fn revoke_peer(
        &self,
        peer_id: &str,
        requester_user_id: &str,
        is_admin: bool,
    ) -> Result<Option<(String, String)>, String> {
        let mut conn = self.conn.lock().expect("auth db poisoned");
        let tx = conn
            .transaction()
            .map_err(|e| format!("begin revoke peer tx: {e}"))?;
        let existing: Option<(String, String, String, Option<i64>)> = tx
            .query_row(
                "SELECT owner_user_id, token_hash, peer_name, revoked_at FROM peers WHERE id = ?1",
                params![peer_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()
            .map_err(|e| format!("lookup peer: {e}"))?;
        let Some((owner_id, token_hash, peer_name, revoked_at)) = existing else {
            return Ok(None);
        };
        if !is_admin && owner_id != requester_user_id {
            return Err("forbidden".into());
        }
        if revoked_at.is_none() {
            tx.execute(
                "UPDATE peers SET revoked_at = ?1 WHERE id = ?2",
                params![now_ms(), peer_id],
            )
            .map_err(|e| format!("revoke peer: {e}"))?;
        }
        tx.commit().map_err(|e| format!("commit revoke peer: {e}"))?;
        Ok(Some((token_hash, peer_name)))
    }

    // ----------------------------------------- registered & ephemeral agents

    pub fn create_registered_agent(
        &self,
        owner_user_id: &str,
        name: &str,
        role: &str,
        visibility: AgentVisibility,
    ) -> Result<(RegisteredAgentRecord, String), String> {
        let name = validate_agent_name(name)?;
        let role = role.trim();
        if role.len() > 128 {
            return Err("agent role too long".into());
        }
        let owner = self
            .get_user_by_id(owner_user_id)?
            .ok_or_else(|| "owner user not found".to_string())?;
        if owner.disabled {
            return Err("owner account is disabled".into());
        }
        let id = format!("agt_{}", random_token_hex(12));
        let token = random_token_hex(32);
        let token_hash = sha256_hex(&token);
        let created_at = now_ms();
        let conn = self.conn.lock().expect("auth db poisoned");
        conn.execute(
            "INSERT INTO agents (id, owner_user_id, name, role, visibility, mode, token_hash, created_at, last_seen_at, revoked_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 'external', ?6, ?7, NULL, NULL)",
            params![
                id,
                owner.id,
                name,
                role,
                visibility.as_str(),
                token_hash,
                created_at
            ],
        )
        .map_err(|e| format!("create registered agent: {e}"))?;
        let agent_id = format!("{}/{name}", owner.username);
        Ok((
            RegisteredAgentRecord {
                id,
                owner_user_id: owner.id,
                owner: owner.username,
                agent_id,
                name,
                role: role.to_string(),
                visibility,
                mode: "external".to_string(),
                created_at,
                last_seen_at: None,
                revoked_at: None,
            },
            token,
        ))
    }

    pub fn list_registered_agents(
        &self,
        viewer_user_id: &str,
        is_admin: bool,
    ) -> Result<Vec<RegisteredAgentRecord>, String> {
        let conn = self.conn.lock().expect("auth db poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT a.id, a.owner_user_id, u.username, a.name, a.role, a.visibility, a.mode,
                        a.created_at, a.last_seen_at, a.revoked_at
                 FROM agents a
                 JOIN users u ON u.id = a.owner_user_id
                 WHERE a.revoked_at IS NULL AND u.disabled = 0
                 ORDER BY a.created_at DESC",
            )
            .map_err(|e| format!("prepare list agents: {e}"))?;
        let rows = stmt
            .query_map([], row_to_agent)
            .map_err(|e| format!("query list agents: {e}"))?;
        let mut out = Vec::new();
        for row in rows {
            let rec = row.map_err(|e| format!("read agent row: {e}"))?;
            if is_admin
                || rec.visibility == AgentVisibility::Team
                || rec.owner_user_id == viewer_user_id
            {
                out.push(rec);
            }
        }
        Ok(out)
    }

    pub fn is_active_admin_username(&self, username: &str) -> bool {
        let trimmed = username.trim();
        if trimmed.is_empty() {
            return false;
        }
        let conn = self.conn.lock().expect("auth db poisoned");
        conn.query_row(
            "SELECT 1 FROM users WHERE username = ?1 AND role = 'admin' AND disabled = 0 LIMIT 1",
            params![trimmed],
            |_| Ok(true),
        )
        .optional()
        .ok()
        .flatten()
        .unwrap_or(false)
    }

    pub(super) fn dispatch_mode(&self, grant: &str) -> rusqlite::Result<Option<String>> {
        self.conn
            .lock()
            .expect("auth db poisoned")
            .query_row(
                "SELECT mode FROM dispatch_controls WHERE grant_id=?1",
                [grant],
                |row| row.get(0),
            )
            .optional()
    }

    pub(super) fn set_dispatch_mode(&self, grant: &str, mode: &str) -> rusqlite::Result<bool> {
        self.conn
            .lock()
            .expect("auth db poisoned")
            .execute(
                "INSERT INTO dispatch_controls(grant_id,mode) VALUES(?1,?2)
             ON CONFLICT(grant_id) DO UPDATE SET mode=excluded.mode
             WHERE dispatch_controls.mode!='revoked'",
                [grant, mode],
            )
            .map(|n| n == 1)
    }

    pub(super) fn get_project_dispatch(
        &self,
        project_key: &str,
    ) -> Result<ProjectDispatchRecord, String> {
        let conn = self.conn.lock().expect("auth db poisoned");
        if let Some(rec) = conn
            .query_row(
                "SELECT project_key, mode, coordinator, revision, updated_by, updated_at
                 FROM dispatch_projects WHERE project_key = ?1",
                params![project_key],
                |row| {
                    Ok(ProjectDispatchRecord {
                        project_key: row.get(0)?,
                        mode: row.get(1)?,
                        coordinator: row.get(2)?,
                        revision: row.get(3)?,
                        updated_by: row.get(4)?,
                        updated_at: row.get(5)?,
                    })
                },
            )
            .optional()
            .map_err(|e| format!("read dispatch project: {e}"))?
        {
            return Ok(rec);
        }
        let legacy_mode: Option<String> = conn
            .query_row(
                "SELECT mode FROM dispatch_controls WHERE grant_id = ?1",
                params![project_key],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| format!("read legacy dispatch control: {e}"))?;
        let mode = match legacy_mode.as_deref() {
            Some("automatic") => "automatic",
            Some("batch") => "batch",
            _ => "manual",
        };
        Ok(ProjectDispatchRecord {
            project_key: project_key.to_string(),
            mode: mode.to_string(),
            coordinator: String::new(),
            revision: 1,
            updated_by: String::new(),
            updated_at: 0,
        })
    }

    pub(super) fn update_project_dispatch(
        &self,
        project_key: &str,
        expected_revision: i64,
        mode: Option<&str>,
        coordinator: Option<&str>,
        updated_by: &str,
    ) -> Result<Option<ProjectDispatchRecord>, String> {
        let mut conn = self.conn.lock().expect("auth db poisoned");
        let tx = conn
            .transaction()
            .map_err(|e| format!("begin dispatch project tx: {e}"))?;
        let current = match tx
            .query_row(
                "SELECT project_key, mode, coordinator, revision, updated_by, updated_at
                 FROM dispatch_projects WHERE project_key = ?1",
                params![project_key],
                |row| {
                    Ok(ProjectDispatchRecord {
                        project_key: row.get(0)?,
                        mode: row.get(1)?,
                        coordinator: row.get(2)?,
                        revision: row.get(3)?,
                        updated_by: row.get(4)?,
                        updated_at: row.get(5)?,
                    })
                },
            )
            .optional()
            .map_err(|e| format!("select dispatch project: {e}"))?
        {
            Some(rec) => rec,
            None => {
                let legacy_mode: Option<String> = tx
                    .query_row(
                        "SELECT mode FROM dispatch_controls WHERE grant_id = ?1",
                        params![project_key],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(|e| format!("select legacy dispatch control: {e}"))?;
                let seed_mode = match legacy_mode.as_deref() {
                    Some("automatic") => "automatic",
                    Some("batch") => "batch",
                    _ => "manual",
                };
                ProjectDispatchRecord {
                    project_key: project_key.to_string(),
                    mode: seed_mode.to_string(),
                    coordinator: String::new(),
                    revision: 1,
                    updated_by: String::new(),
                    updated_at: 0,
                }
            }
        };
        if current.revision != expected_revision {
            return Ok(None);
        }
        let next_mode = mode.unwrap_or(&current.mode).to_string();
        let next_coordinator = coordinator.unwrap_or(&current.coordinator).to_string();
        let next_revision = current.revision + 1;
        let ts = now_ms();
        tx.execute(
            "INSERT INTO dispatch_projects (project_key, mode, coordinator, revision, updated_by, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(project_key) DO UPDATE SET
               mode = excluded.mode,
               coordinator = excluded.coordinator,
               revision = excluded.revision,
               updated_by = excluded.updated_by,
               updated_at = excluded.updated_at",
            params![project_key, next_mode, next_coordinator, next_revision, updated_by, ts],
        )
        .map_err(|e| format!("upsert dispatch project: {e}"))?;
        tx.commit()
            .map_err(|e| format!("commit dispatch project: {e}"))?;
        Ok(Some(ProjectDispatchRecord {
            project_key: project_key.to_string(),
            mode: next_mode,
            coordinator: next_coordinator,
            revision: next_revision,
            updated_by: updated_by.to_string(),
            updated_at: ts,
        }))
    }

    fn bump_project_revision_tx(
        tx: &rusqlite::Transaction<'_>,
        project_key: &str,
        actor: &str,
        ts: i64,
    ) -> Result<(), String> {
        let existing: Option<(String, String, i64)> = tx
            .query_row(
                "SELECT mode, coordinator, revision FROM dispatch_projects WHERE project_key = ?1",
                params![project_key],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(|e| format!("read project revision: {e}"))?;
        match existing {
            Some((_, _, rev)) => {
                tx.execute(
                    "UPDATE dispatch_projects SET revision = ?1, updated_by = ?2, updated_at = ?3
                     WHERE project_key = ?4",
                    params![rev + 1, actor, ts, project_key],
                )
                .map_err(|e| format!("bump project revision: {e}"))?;
            }
            None => {
                let legacy_mode: Option<String> = tx
                    .query_row(
                        "SELECT mode FROM dispatch_controls WHERE grant_id = ?1",
                        params![project_key],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(|e| format!("read legacy dispatch control: {e}"))?;
                let seed_mode = match legacy_mode.as_deref() {
                    Some("automatic") => "automatic",
                    Some("batch") => "batch",
                    _ => "manual",
                };
                tx.execute(
                    "INSERT INTO dispatch_projects (project_key, mode, coordinator, revision, updated_by, updated_at)
                     VALUES (?1, ?2, '', 2, ?3, ?4)",
                    params![project_key, seed_mode, actor, ts],
                )
                .map_err(|e| format!("seed project revision: {e}"))?;
            }
        }
        Ok(())
    }

    pub(super) fn stage_dispatch_proposal(
        &self,
        proposal: &DispatchProposalRecord,
    ) -> Result<(DispatchProposalRecord, bool), String> {
        let mut conn = self.conn.lock().expect("auth db poisoned");
        let tx = conn
            .transaction()
            .map_err(|e| format!("begin stage proposal tx: {e}"))?;
        let existing = tx
            .query_row(
                "SELECT id, project_key, task_id, proposer, goal, assignee, verifier,
                        scope_json, acceptance_json, depends_on_json, forbidden_json,
                        artifacts_json, schedule_json, reason, status, created_at,
                        decided_at, decided_by
                 FROM dispatch_proposals
                 WHERE project_key = ?1 AND task_id = ?2",
                params![proposal.project_key, proposal.task_id],
                row_to_dispatch_proposal,
            )
            .optional()
            .map_err(|e| format!("check existing proposal: {e}"))?;
        if let Some(found) = existing {
            if found.status == "pending" || found.status == "dispatched" {
                return Ok((found, false));
            }
        }
        let scope_json = serde_json::to_string(&proposal.scope).unwrap_or_else(|_| "[]".into());
        let acceptance_json =
            serde_json::to_string(&proposal.acceptance).unwrap_or_else(|_| "[]".into());
        let depends_on_json =
            serde_json::to_string(&proposal.depends_on).unwrap_or_else(|_| "[]".into());
        let forbidden_json =
            serde_json::to_string(&proposal.forbidden).unwrap_or_else(|_| "[]".into());
        let artifacts_json =
            serde_json::to_string(&proposal.artifacts).unwrap_or_else(|_| "[]".into());
        let schedule_json = proposal
            .schedule
            .as_ref()
            .and_then(|v| serde_json::to_string(v).ok());
        tx.execute(
            "INSERT INTO dispatch_proposals (
                id, project_key, task_id, proposer, goal, assignee, verifier,
                scope_json, acceptance_json, depends_on_json, forbidden_json,
                artifacts_json, schedule_json, reason, status, created_at,
                decided_at, decided_by
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,'pending',?15,NULL,NULL)
             ON CONFLICT(project_key, task_id) DO UPDATE SET
                id = excluded.id,
                proposer = excluded.proposer,
                goal = excluded.goal,
                assignee = excluded.assignee,
                verifier = excluded.verifier,
                scope_json = excluded.scope_json,
                acceptance_json = excluded.acceptance_json,
                depends_on_json = excluded.depends_on_json,
                forbidden_json = excluded.forbidden_json,
                artifacts_json = excluded.artifacts_json,
                schedule_json = excluded.schedule_json,
                reason = excluded.reason,
                status = 'pending',
                created_at = excluded.created_at,
                decided_at = NULL,
                decided_by = NULL",
            params![
                proposal.id,
                proposal.project_key,
                proposal.task_id,
                proposal.proposer,
                proposal.goal,
                proposal.assignee,
                proposal.verifier,
                scope_json,
                acceptance_json,
                depends_on_json,
                forbidden_json,
                artifacts_json,
                schedule_json,
                proposal.reason,
                proposal.created_at,
            ],
        )
        .map_err(|e| format!("insert dispatch proposal: {e}"))?;
        Self::bump_project_revision_tx(&tx, &proposal.project_key, &proposal.proposer, proposal.created_at)?;
        tx.commit()
            .map_err(|e| format!("commit dispatch proposal: {e}"))?;
        Ok((proposal.clone(), true))
    }

    pub(super) fn list_dispatch_proposals(
        &self,
        project_key: &str,
    ) -> Result<Vec<DispatchProposalRecord>, String> {
        let conn = self.conn.lock().expect("auth db poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT id, project_key, task_id, proposer, goal, assignee, verifier,
                        scope_json, acceptance_json, depends_on_json, forbidden_json,
                        artifacts_json, schedule_json, reason, status, created_at,
                        decided_at, decided_by
                 FROM dispatch_proposals
                 WHERE project_key = ?1 AND status != 'discarded'
                 ORDER BY CASE WHEN status = 'pending' THEN 0 ELSE 1 END, created_at DESC
                 LIMIT 100",
            )
            .map_err(|e| format!("prepare list proposals: {e}"))?;
        let rows = stmt
            .query_map(params![project_key], row_to_dispatch_proposal)
            .map_err(|e| format!("query list proposals: {e}"))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| format!("read proposal row: {e}"))?);
        }
        Ok(out)
    }

    pub(super) fn get_pending_proposal(
        &self,
        project_key: &str,
        task_id: &str,
    ) -> Result<Option<DispatchProposalRecord>, String> {
        let conn = self.conn.lock().expect("auth db poisoned");
        conn.query_row(
            "SELECT id, project_key, task_id, proposer, goal, assignee, verifier,
                    scope_json, acceptance_json, depends_on_json, forbidden_json,
                    artifacts_json, schedule_json, reason, status, created_at,
                    decided_at, decided_by
             FROM dispatch_proposals
             WHERE project_key = ?1 AND task_id = ?2 AND status = 'pending'",
            params![project_key, task_id],
            row_to_dispatch_proposal,
        )
        .optional()
        .map_err(|e| format!("get pending proposal: {e}"))
    }

    pub(super) fn set_proposal_status(
        &self,
        project_key: &str,
        task_id: &str,
        next_status: &str,
        decided_by: &str,
    ) -> Result<bool, String> {
        let mut conn = self.conn.lock().expect("auth db poisoned");
        let tx = conn
            .transaction()
            .map_err(|e| format!("begin proposal status tx: {e}"))?;
        let ts = now_ms();
        let changed = tx
            .execute(
                "UPDATE dispatch_proposals
                 SET status = ?1, decided_at = ?2, decided_by = ?3
                 WHERE project_key = ?4 AND task_id = ?5 AND status = 'pending'",
                params![next_status, ts, decided_by, project_key, task_id],
            )
            .map_err(|e| format!("update proposal status: {e}"))?;
        if changed > 0 {
            Self::bump_project_revision_tx(&tx, project_key, decided_by, ts)?;
        }
        tx.commit()
            .map_err(|e| format!("commit proposal status: {e}"))?;
        Ok(changed > 0)
    }

    pub(super) fn record_dispatch_audit(
        &self,
        project_key: &str,
        actor: &str,
        action: &str,
        task_id: Option<&str>,
        detail: &serde_json::Value,
    ) -> Result<(), String> {
        let conn = self.conn.lock().expect("auth db poisoned");
        let detail_json = serde_json::to_string(detail).unwrap_or_else(|_| "{}".into());
        conn.execute(
            "INSERT INTO dispatch_audit (project_key, actor, action, task_id, detail_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![project_key, actor, action, task_id, detail_json, now_ms()],
        )
        .map_err(|e| format!("insert dispatch audit: {e}"))?;
        Ok(())
    }

    pub(super) fn list_dispatch_audit(
        &self,
        project_key: &str,
        limit: usize,
    ) -> Result<Vec<DispatchAuditRecord>, String> {
        let conn = self.conn.lock().expect("auth db poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT id, project_key, actor, action, task_id, detail_json, created_at
                 FROM dispatch_audit
                 WHERE project_key = ?1
                 ORDER BY id DESC
                 LIMIT ?2",
            )
            .map_err(|e| format!("prepare dispatch audit: {e}"))?;
        let rows = stmt
            .query_map(params![project_key, limit.clamp(1, 200) as i64], |row| {
                let raw: String = row.get(5)?;
                Ok(DispatchAuditRecord {
                    id: row.get(0)?,
                    project_key: row.get(1)?,
                    actor: row.get(2)?,
                    action: row.get(3)?,
                    task_id: row.get(4)?,
                    detail: serde_json::from_str(&raw).unwrap_or_else(|_| serde_json::json!({})),
                    created_at: row.get(6)?,
                })
            })
            .map_err(|e| format!("query dispatch audit: {e}"))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| format!("read audit row: {e}"))?);
        }
        Ok(out)
    }

    pub fn list_active_registered_agents(&self) -> Result<Vec<RegisteredAgentRecord>, String> {
        let conn = self.conn.lock().expect("auth db poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT a.id, a.owner_user_id, u.username, a.name, a.role, a.visibility, a.mode,
                        a.created_at, a.last_seen_at, a.revoked_at
                 FROM agents a
                 JOIN users u ON u.id = a.owner_user_id
                 WHERE a.revoked_at IS NULL AND u.disabled = 0
                 ORDER BY a.created_at ASC",
            )
            .map_err(|e| format!("prepare active agents: {e}"))?;
        let rows = stmt
            .query_map([], row_to_agent)
            .map_err(|e| format!("query active agents: {e}"))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| format!("read active agent row: {e}"))?);
        }
        Ok(out)
    }

    /// Revokes a registered agent. Returns `Ok(Some((token_hash, agent_id)))`
    /// if revoked, `Ok(None)` if not found, or `Err("forbidden")` if unauthorized.
    pub fn revoke_registered_agent(
        &self,
        agent_record_id: &str,
        requester_user_id: &str,
        is_admin: bool,
    ) -> Result<Option<(String, String)>, String> {
        let mut conn = self.conn.lock().expect("auth db poisoned");
        let tx = conn
            .transaction()
            .map_err(|e| format!("begin revoke agent tx: {e}"))?;
        let existing: Option<(String, String, String, String, Option<i64>)> = tx
            .query_row(
                "SELECT a.owner_user_id, a.token_hash, u.username, a.name, a.revoked_at
                 FROM agents a
                 JOIN users u ON u.id = a.owner_user_id
                 WHERE a.id = ?1",
                params![agent_record_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .optional()
            .map_err(|e| format!("lookup agent: {e}"))?;
        let Some((owner_id, token_hash, owner_username, name, revoked_at)) = existing else {
            return Ok(None);
        };
        if !is_admin && owner_id != requester_user_id {
            return Err("forbidden".into());
        }
        if revoked_at.is_none() {
            tx.execute(
                "UPDATE agents SET revoked_at = ?1 WHERE id = ?2",
                params![now_ms(), agent_record_id],
            )
            .map_err(|e| format!("revoke agent: {e}"))?;
        }
        tx.commit().map_err(|e| format!("commit revoke agent: {e}"))?;
        Ok(Some((token_hash, format!("{owner_username}/{name}"))))
    }

    pub fn create_agent_register_code(
        &self,
        owner_user_id: &str,
        owner: &str,
        name: Option<String>,
        role: Option<String>,
        visibility: Option<AgentVisibility>,
    ) -> (String, i64) {
        let code = random_token_hex(16);
        let code_hash = sha256_hex(&code);
        let now = now_ms();
        let expires_at = now + REGISTER_CODE_TTL_MS;
        let mut mem = self.mem.lock().expect("credentials mem poisoned");
        mem.agent_register_codes.retain(|_, v| v.expires_at > now);
        mem.agent_register_codes.insert(
            code_hash,
            AgentRegisterCodeEntry {
                owner_user_id: owner_user_id.to_string(),
                owner: owner.to_string(),
                name,
                role,
                visibility,
                expires_at,
            },
        );
        (code, expires_at)
    }

    pub fn consume_agent_register_code(&self, code: &str) -> Option<AgentRegisterCodeEntry> {
        let code_hash = sha256_hex(code.trim());
        let now = now_ms();
        let mut mem = self.mem.lock().expect("credentials mem poisoned");
        mem.agent_register_codes.retain(|_, v| v.expires_at > now);
        mem.agent_register_codes
            .remove(&code_hash)
            .filter(|entry| entry.expires_at > now)
    }

    pub fn mint_ephemeral_agent(
        &self,
        owner: &str,
        name: &str,
        session_id: &str,
        visibility: AgentVisibility,
    ) -> (EphemeralAgent, String) {
        let token = random_token_hex(32);
        let token_hash = sha256_hex(&token);
        let id = format!("eph_{}", random_token_hex(12));
        let agent_id = format!("{owner}/{name}");
        let entry = EphemeralAgent {
            id,
            agent_id,
            owner: owner.to_string(),
            name: name.to_string(),
            session_id: session_id.to_string(),
            visibility,
            token_hash: token_hash.clone(),
            scopes: AGENT_SCOPES.iter().map(|s| (*s).to_string()).collect(),
        };
        let mut mem = self.mem.lock().expect("credentials mem poisoned");
        // Replace any stale ephemeral token for the same session.
        mem.ephemeral_agents
            .retain(|_, existing| existing.session_id != session_id);
        mem.ephemeral_agents.insert(token_hash, entry.clone());
        (entry, token)
    }

    // The pane holds only a random generation marker. Neither this row nor
    // a session name alone is sufficient to reactivate a credential.
    pub(crate) fn bind_managed_session(&self, agent: &EphemeralAgent) -> Result<(), String> {
        let mem = self.mem.lock().expect("credentials mem poisoned");
        if !mem.ephemeral_agents.contains_key(&agent.token_hash) {
            return Err("managed session already revoked".into());
        }
        self.conn.lock().expect("credentials db poisoned").execute(
            "INSERT OR REPLACE INTO managed_sessions VALUES(?,?,?,?,?,?)",
            params![agent.session_id, agent.id, agent.owner, agent.name,
                agent.visibility.as_str(), agent.token_hash],
        ).map_err(|e| format!("save managed session: {e}"))?;
        Ok(())
    }

    pub(crate) fn restore_managed_session(&self, session: &str, marker: &str) -> Result<bool, String> {
        let mut mem = self.mem.lock().expect("credentials mem poisoned");
        if mem.ephemeral_agents.values().any(|a| a.session_id == session) {
            return Ok(false);
        }
        let row = self.conn.lock().expect("credentials db poisoned").query_row(
            "SELECT owner,name,visibility,token_hash FROM managed_sessions
             WHERE session=? AND marker=? AND NOT EXISTS
             (SELECT 1 FROM users WHERE username=managed_sessions.owner AND disabled=1)",
            params![session, marker],
            |r| Ok((r.get::<_,String>(0)?, r.get::<_,String>(1)?,
                    r.get::<_,String>(2)?, r.get::<_,String>(3)?)),
        ).optional().map_err(|e| format!("restore managed session: {e}"))?;
        let Some((owner, name, visibility, token_hash)) = row else { return Ok(false) };
        let visibility = AgentVisibility::parse(&visibility).ok_or("invalid managed visibility")?;
        mem.ephemeral_agents.insert(token_hash.clone(), EphemeralAgent {
            id: marker.into(),
            agent_id: format!("{owner}/{name}"),
            owner, name, visibility, token_hash,
            session_id: session.into(),
            scopes: AGENT_SCOPES.iter().map(|s| (*s).to_string()).collect(),
        });
        Ok(true)
    }

    pub fn revoke_ephemeral_by_session(&self, session_id: &str) -> Vec<EphemeralAgent> {
        let mut mem = self.mem.lock().expect("credentials mem poisoned");
        if let Err(e) = self.conn.lock().expect("credentials db poisoned")
            .execute("DELETE FROM managed_sessions WHERE session=?", [session_id]) {
            log::error!("cannot remove managed session binding: {e}");
        }
        let mut removed = Vec::new();
        mem.ephemeral_agents.retain(|_, entry| {
            if entry.session_id == session_id {
                removed.push(entry.clone());
                false
            } else {
                true
            }
        });
        removed
    }

    pub fn list_ephemeral_agents(&self) -> Vec<EphemeralAgent> {
        let mem = self.mem.lock().expect("credentials mem poisoned");
        mem.ephemeral_agents.values().cloned().collect()
    }

    /// Verifies an agent bearer token against both ephemeral managed tokens and
    /// SQLite registered agents. Scopes are always restricted to `AGENT_SCOPES`.
    pub fn verify_agent_token(&self, token: &str) -> Option<VerifiedAgent> {
        let trimmed = token.trim();
        if trimmed.is_empty() {
            return None;
        }
        let token_hash = sha256_hex(trimmed);
        {
            let mem = self.mem.lock().expect("credentials mem poisoned");
            if let Some(eph) = mem.ephemeral_agents.get(&token_hash) {
                return Some(VerifiedAgent {
                    id: eph.id.clone(),
                    owner: eph.owner.clone(),
                    agent_id: eph.agent_id.clone(),
                    name: eph.name.clone(),
                    role: "managed".to_string(),
                    visibility: eph.visibility,
                    scopes: AGENT_SCOPES.iter().map(|s| (*s).to_string()).collect(),
                    is_ephemeral: true,
                    token_hash: eph.token_hash.clone(),
                });
            }
        }
        let conn = self.conn.lock().expect("auth db poisoned");
        let found: Option<(String, String, String, String, String)> = conn
            .query_row(
                "SELECT a.id, u.username, a.name, a.role, a.visibility
                 FROM agents a
                 JOIN users u ON u.id = a.owner_user_id
                 WHERE a.token_hash = ?1 AND a.revoked_at IS NULL AND u.disabled = 0",
                params![token_hash],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .optional()
            .ok()
            .flatten();
        let (id, owner, name, role, vis_raw) = found?;
        let visibility = AgentVisibility::parse(&vis_raw)?;
        let _ = conn.execute(
            "UPDATE agents SET last_seen_at = ?1 WHERE id = ?2",
            params![now_ms(), id],
        );
        Some(VerifiedAgent {
            id,
            agent_id: format!("{owner}/{name}"),
            owner,
            name,
            role,
            visibility,
            scopes: AGENT_SCOPES.iter().map(|s| (*s).to_string()).collect(),
            is_ephemeral: false,
            token_hash,
        })
    }

    // ----------------------------------------------------------- rate limiter

    /// Per-IP rate limiter (5 attempts per minute per bucket).
    pub fn check_rate_limit(&self, bucket: &str, ip: &str) -> bool {
        let now = Instant::now();
        let key = format!("{bucket}:{ip}");
        let mut mem = self.mem.lock().expect("credentials mem poisoned");
        if mem.rate_limits.len() >= RATE_LIMIT_MAX_KEYS && !mem.rate_limits.contains_key(&key) {
            mem.rate_limits.retain(|_, q| {
                while q
                    .front()
                    .is_some_and(|t| now.duration_since(*t) >= RATE_LIMIT_WINDOW)
                {
                    q.pop_front();
                }
                !q.is_empty()
            });
            if mem.rate_limits.len() >= RATE_LIMIT_MAX_KEYS {
                return false;
            }
        }
        let queue = mem.rate_limits.entry(key).or_default();
        while queue
            .front()
            .is_some_and(|t| now.duration_since(*t) >= RATE_LIMIT_WINDOW)
        {
            queue.pop_front();
        }
        if queue.len() >= RATE_LIMIT_MAX_ATTEMPTS {
            return false;
        }
        queue.push_back(now);
        true
    }
}

impl phantom_room::DynamicAuth for CredentialsStore {
    fn resolve_token(&self, token: &str) -> Option<phantom_room::Principal> {
        self.resolve_identity(token).map(|id| id.principal)
    }

    fn resolve_identity(&self, token: &str) -> Option<phantom_room::AuthIdentity> {
        if let Some(dev) = self.verify_device(token) {
            return Some(phantom_room::AuthIdentity {
                principal: phantom_room::Principal {
                    // Pairing identifies the account, not the person currently using the device.
                    principal_id: dev.username,
                    kind: phantom_room::Kind::Device,
                    scopes: vec![phantom_room::Scope::Chat, phantom_room::Scope::Write],
                },
                auth_id: Some(dev.token_hash),
                features: Vec::new(),
            });
        }
        if let Some(agent) = self.verify_agent_token(token) {
            return Some(phantom_room::AuthIdentity {
                principal: phantom_room::Principal {
                    principal_id: agent.agent_id,
                    kind: if agent.is_ephemeral {
                        phantom_room::Kind::Agent
                    } else {
                        phantom_room::Kind::ExternalBot
                    },
                    // Agents never receive Scope::Approve.
                    scopes: vec![phantom_room::Scope::Chat, phantom_room::Scope::Write],
                },
                auth_id: Some(agent.token_hash),
                features: Vec::new(),
            });
        }
        None
    }

    fn is_auth_id_active(&self, auth_id: &str) -> bool {
        let trimmed = auth_id.trim();
        if trimmed.is_empty() {
            return false;
        }
        {
            let mem = self.mem.lock().expect("credentials mem poisoned");
            if mem.ephemeral_agents.contains_key(trimmed) {
                return true;
            }
        }
        let conn = self.conn.lock().expect("auth db poisoned");
        let active_peer = conn
            .query_row(
                "SELECT 1 FROM peers p
                 JOIN users u ON u.id = p.owner_user_id
                 WHERE p.token_hash = ?1 AND p.revoked_at IS NULL AND u.disabled = 0
                 LIMIT 1",
                params![trimmed],
                |_| Ok(true),
            )
            .optional()
            .ok()
            .flatten()
            .unwrap_or(false);
        if active_peer {
            return true;
        }
        let active_device = conn
            .query_row(
                "SELECT 1 FROM devices d
                 JOIN users u ON u.id = d.user_id
                 WHERE d.token_hash = ?1 AND d.revoked_at IS NULL AND u.disabled = 0
                 LIMIT 1",
                params![trimmed],
                |_| Ok(true),
            )
            .optional()
            .ok()
            .flatten()
            .unwrap_or(false);
        if active_device {
            return true;
        }
        conn.query_row(
            "SELECT 1 FROM agents a
             JOIN users u ON u.id = a.owner_user_id
             WHERE a.token_hash = ?1 AND a.revoked_at IS NULL AND u.disabled = 0
             LIMIT 1",
            params![trimmed],
            |_| Ok(true),
        )
        .optional()
        .ok()
        .flatten()
        .unwrap_or(false)
    }

    fn lookup_principal(&self, principal_id: &str) -> Option<phantom_room::AuthIdentity> {
        let trimmed = principal_id.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some((owner, name)) = trimmed.split_once('/') {
            let mem = self.mem.lock().expect("credentials mem poisoned");
            if let Some(eph) = mem
                .ephemeral_agents
                .values()
                .find(|e| e.owner == owner && e.name == name)
            {
                return Some(phantom_room::AuthIdentity {
                    principal: phantom_room::Principal {
                        principal_id: eph.agent_id.clone(),
                        kind: if super::inbox::enabled() {
                            phantom_room::Kind::Agent
                        } else {
                            phantom_room::Kind::ExternalBot
                        },
                        scopes: vec![phantom_room::Scope::Chat, phantom_room::Scope::Write],
                    },
                    auth_id: Some(eph.token_hash.clone()),
                    features: if super::inbox::enabled() {
                        ["task.v2", "decision.v2", "terminal.inject", "artifact.sha256"]
                            .into_iter().map(String::from).collect()
                    } else {
                        vec!["task.v2".into(), "decision.v2".into()]
                    },
                });
            }
            drop(mem);
            if let Ok(agents) = self.list_active_registered_agents() {
                if let Some(reg) = agents.into_iter().find(|a| a.agent_id == trimmed) {
                    return Some(phantom_room::AuthIdentity {
                        principal: phantom_room::Principal {
                            principal_id: reg.agent_id,
                            kind: phantom_room::Kind::ExternalBot,
                            scopes: vec![phantom_room::Scope::Chat, phantom_room::Scope::Write],
                        },
                        auth_id: None,
                        features: vec!["task.v2".to_string(), "decision.v2".to_string()],
                    });
                }
            }
            return None;
        }
        if let Ok(Some(user)) = self.get_user_by_username(trimmed) {
            if !user.disabled {
                return Some(phantom_room::AuthIdentity {
                    principal: phantom_room::Principal {
                        principal_id: user.username,
                        kind: phantom_room::Kind::Human,
                        scopes: vec![
                            phantom_room::Scope::Chat,
                            phantom_room::Scope::Write,
                            phantom_room::Scope::Verify,
                            phantom_room::Scope::Approve,
                        ],
                    },
                    auth_id: None,
                    features: Vec::new(),
                });
            }
        }
        None
    }
}

/// Hub-level Room v2 `DynamicAuth` combining SQLite credentials with live
/// paired peer roster membership so `<peer>/<agent>` principals can be
/// assigned Room v2 tasks without manual per-peer external tokens.
pub struct HubRoomAuth {
    credentials: std::sync::Arc<CredentialsStore>,
    rooms: std::sync::Arc<super::Rooms>,
}

impl HubRoomAuth {
    pub fn new(
        credentials: std::sync::Arc<CredentialsStore>,
        rooms: std::sync::Arc<super::Rooms>,
    ) -> Self {
        Self { credentials, rooms }
    }
}

impl phantom_room::DynamicAuth for HubRoomAuth {
    fn resolve_token(&self, token: &str) -> Option<phantom_room::Principal> {
        self.credentials.resolve_token(token)
    }

    fn resolve_identity(&self, token: &str) -> Option<phantom_room::AuthIdentity> {
        self.credentials.resolve_identity(token)
    }

    fn is_auth_id_active(&self, auth_id: &str) -> bool {
        self.credentials.is_auth_id_active(auth_id)
    }

    fn lookup_principal(&self, principal_id: &str) -> Option<phantom_room::AuthIdentity> {
        if let Some(found) = self.credentials.lookup_principal(principal_id) {
            return Some(found);
        }
        let trimmed = principal_id.trim();
        let (peer, name) = trimmed.split_once('/')?;
        if validate_agent_name(name).is_err() {
            return None;
        }
        if peer == self.rooms.local_peer()
            && self
                .credentials
                .list_ephemeral_agents()
                .iter()
                .any(|e| e.name == name)
        {
            return Some(phantom_room::AuthIdentity {
                principal: phantom_room::Principal {
                    principal_id: trimmed.to_string(),
                    kind: phantom_room::Kind::Agent,
                    scopes: vec![phantom_room::Scope::Chat, phantom_room::Scope::Write],
                },
                auth_id: None,
                features: if super::inbox::enabled() {
                    ["task.v2", "decision.v2", "terminal.inject", "artifact.sha256"]
                        .into_iter()
                        .map(String::from)
                        .collect()
                } else {
                    vec!["task.v2".into(), "decision.v2".into()]
                },
            });
        }
        if self.credentials.is_active_peer_name(peer)
            && self
                .rooms
                .remote_agents()
                .iter()
                .any(|(p, a)| p == peer && a.name == name)
        {
            return Some(phantom_room::AuthIdentity {
                principal: phantom_room::Principal {
                    principal_id: trimmed.to_string(),
                    kind: phantom_room::Kind::ExternalBot,
                    scopes: vec![phantom_room::Scope::Chat, phantom_room::Scope::Write],
                },
                auth_id: None,
                features: vec!["task.v2".into(), "decision.v2".into()],
            });
        }
        None
    }
}

fn init_schema(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = 5000;

         CREATE TABLE IF NOT EXISTS managed_sessions (
             session TEXT PRIMARY KEY,
             marker TEXT NOT NULL UNIQUE,
             owner TEXT NOT NULL,
             name TEXT NOT NULL,
             visibility TEXT NOT NULL,
             token_hash TEXT NOT NULL UNIQUE
         );

         CREATE TABLE IF NOT EXISTS users (
             id TEXT PRIMARY KEY,
             username TEXT NOT NULL UNIQUE,
             display_name TEXT NOT NULL,
             password_hash TEXT NOT NULL,
             role TEXT NOT NULL CHECK (role IN ('admin', 'member', 'room-only')),
             disabled INTEGER NOT NULL DEFAULT 0,
             created_at INTEGER NOT NULL
         );

         CREATE TABLE IF NOT EXISTS invites (
             code_hash TEXT PRIMARY KEY,
             id TEXT NOT NULL UNIQUE,
             role TEXT NOT NULL CHECK (role IN ('admin', 'member', 'room-only')),
             created_by TEXT NOT NULL,
             expires_at INTEGER NOT NULL,
             used_by TEXT,
             used_at INTEGER
         );

         CREATE TABLE IF NOT EXISTS devices (
             id TEXT PRIMARY KEY,
             user_id TEXT NOT NULL,
             device_name TEXT NOT NULL,
             token_hash TEXT NOT NULL UNIQUE,
             created_at INTEGER NOT NULL,
             last_seen_at INTEGER,
             revoked_at INTEGER,
             FOREIGN KEY (user_id) REFERENCES users(id)
         );
         CREATE INDEX IF NOT EXISTS idx_devices_user_id ON devices(user_id);

         CREATE TABLE IF NOT EXISTS dispatch_controls (
             grant_id TEXT PRIMARY KEY,
             mode TEXT NOT NULL CHECK(mode IN ('manual','batch','automatic','revoked'))
         );

         CREATE TABLE IF NOT EXISTS dispatch_projects (
             project_key TEXT PRIMARY KEY,
             mode TEXT NOT NULL CHECK(mode IN ('manual','batch','automatic')),
             coordinator TEXT NOT NULL DEFAULT '',
             revision INTEGER NOT NULL DEFAULT 1,
             updated_by TEXT NOT NULL DEFAULT '',
             updated_at INTEGER NOT NULL DEFAULT 0
         );

         CREATE TABLE IF NOT EXISTS dispatch_proposals (
             id TEXT PRIMARY KEY,
             project_key TEXT NOT NULL,
             task_id TEXT NOT NULL,
             proposer TEXT NOT NULL,
             goal TEXT NOT NULL,
             assignee TEXT NOT NULL,
             verifier TEXT NOT NULL DEFAULT '',
             scope_json TEXT NOT NULL,
             acceptance_json TEXT NOT NULL,
             depends_on_json TEXT NOT NULL DEFAULT '[]',
             forbidden_json TEXT NOT NULL DEFAULT '[]',
             artifacts_json TEXT NOT NULL DEFAULT '[]',
             schedule_json TEXT,
             reason TEXT NOT NULL DEFAULT '',
             status TEXT NOT NULL CHECK(status IN ('pending','dispatched','discarded')),
             created_at INTEGER NOT NULL,
             decided_at INTEGER,
             decided_by TEXT,
             UNIQUE(project_key, task_id)
         );
         CREATE INDEX IF NOT EXISTS idx_dispatch_proposals_project
             ON dispatch_proposals(project_key, status, created_at);

         CREATE TABLE IF NOT EXISTS dispatch_audit (
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             project_key TEXT NOT NULL,
             actor TEXT NOT NULL,
             action TEXT NOT NULL,
             task_id TEXT,
             detail_json TEXT NOT NULL DEFAULT '{}',
             created_at INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_dispatch_audit_project
             ON dispatch_audit(project_key, id DESC);

         CREATE TABLE IF NOT EXISTS agents (
             id TEXT PRIMARY KEY,
             owner_user_id TEXT NOT NULL,
             name TEXT NOT NULL,
             role TEXT NOT NULL DEFAULT '',
             visibility TEXT NOT NULL CHECK (visibility IN ('team', 'private')),
             mode TEXT NOT NULL DEFAULT 'external',
             token_hash TEXT NOT NULL UNIQUE,
             created_at INTEGER NOT NULL,
             last_seen_at INTEGER,
             revoked_at INTEGER,
             FOREIGN KEY (owner_user_id) REFERENCES users(id)
         );
         CREATE INDEX IF NOT EXISTS idx_agents_owner ON agents(owner_user_id);

         CREATE TABLE IF NOT EXISTS peers (
             id TEXT PRIMARY KEY,
             owner_user_id TEXT NOT NULL,
             peer_name TEXT NOT NULL,
             token_hash TEXT NOT NULL UNIQUE,
             created_at INTEGER NOT NULL,
             last_seen_at INTEGER,
             revoked_at INTEGER,
             FOREIGN KEY (owner_user_id) REFERENCES users(id)
         );
         CREATE INDEX IF NOT EXISTS idx_peers_owner ON peers(owner_user_id);",
    )
    .map_err(|e| format!("init auth schema: {e}"))
}

fn row_to_dispatch_proposal(row: &rusqlite::Row<'_>) -> rusqlite::Result<DispatchProposalRecord> {
    let scope_raw: String = row.get(7)?;
    let acceptance_raw: String = row.get(8)?;
    let depends_raw: String = row.get(9)?;
    let forbidden_raw: String = row.get(10)?;
    let artifacts_raw: String = row.get(11)?;
    let schedule_raw: Option<String> = row.get(12)?;
    Ok(DispatchProposalRecord {
        id: row.get(0)?,
        project_key: row.get(1)?,
        task_id: row.get(2)?,
        proposer: row.get(3)?,
        goal: row.get(4)?,
        assignee: row.get(5)?,
        verifier: row.get(6)?,
        scope: serde_json::from_str(&scope_raw).unwrap_or_default(),
        acceptance: serde_json::from_str(&acceptance_raw).unwrap_or_default(),
        depends_on: serde_json::from_str(&depends_raw).unwrap_or_default(),
        forbidden: serde_json::from_str(&forbidden_raw).unwrap_or_default(),
        artifacts: serde_json::from_str(&artifacts_raw).unwrap_or_default(),
        schedule: schedule_raw.and_then(|s| serde_json::from_str(&s).ok()),
        reason: row.get(13)?,
        status: row.get(14)?,
        created_at: row.get(15)?,
        decided_at: row.get(16)?,
        decided_by: row.get(17)?,
    })
}

fn row_to_user(row: &rusqlite::Row<'_>) -> rusqlite::Result<UserRecord> {
    let role_raw: String = row.get(3)?;
    let role = UserRole::parse(&role_raw).unwrap_or(UserRole::RoomOnly);
    let disabled: i64 = row.get(4)?;
    Ok(UserRecord {
        id: row.get(0)?,
        username: row.get(1)?,
        display_name: row.get(2)?,
        role,
        disabled: disabled != 0,
        created_at: row.get(5)?,
    })
}

fn row_to_user_with_hash(row: &rusqlite::Row<'_>) -> rusqlite::Result<(UserRecord, String)> {
    let user = row_to_user(row)?;
    let hash: String = row.get(6)?;
    Ok((user, hash))
}

fn row_to_invite(row: &rusqlite::Row<'_>) -> rusqlite::Result<InviteRecord> {
    let role_raw: String = row.get(1)?;
    let role = UserRole::parse(&role_raw).unwrap_or(UserRole::RoomOnly);
    Ok(InviteRecord {
        id: row.get(0)?,
        role,
        created_by: row.get(2)?,
        expires_at: row.get(3)?,
        used_by: row.get(4)?,
        used_at: row.get(5)?,
    })
}

fn row_to_device(row: &rusqlite::Row<'_>) -> rusqlite::Result<DeviceRecord> {
    Ok(DeviceRecord {
        id: row.get(0)?,
        user_id: row.get(1)?,
        username: row.get(2)?,
        device_name: row.get(3)?,
        created_at: row.get(4)?,
        last_seen_at: row.get(5)?,
        revoked_at: row.get(6)?,
    })
}

fn row_to_agent(row: &rusqlite::Row<'_>) -> rusqlite::Result<RegisteredAgentRecord> {
    let owner: String = row.get(2)?;
    let name: String = row.get(3)?;
    let vis_raw: String = row.get(5)?;
    let visibility = AgentVisibility::parse(&vis_raw).unwrap_or(AgentVisibility::Team);
    Ok(RegisteredAgentRecord {
        id: row.get(0)?,
        owner_user_id: row.get(1)?,
        agent_id: format!("{owner}/{name}"),
        owner,
        name,
        role: row.get(4)?,
        visibility,
        mode: row.get(6)?,
        created_at: row.get(7)?,
        last_seen_at: row.get(8)?,
        revoked_at: row.get(9)?,
    })
}

fn row_to_peer(row: &rusqlite::Row<'_>) -> rusqlite::Result<PeerRecord> {
    Ok(PeerRecord {
        id: row.get(0)?,
        owner_user_id: row.get(1)?,
        owner: row.get(2)?,
        peer_name: row.get(3)?,
        created_at: row.get(4)?,
        last_seen_at: row.get(5)?,
        revoked_at: row.get(6)?,
    })
}

fn is_unique_violation(err: &rusqlite::Error) -> bool {
    matches!(
        err,
        rusqlite::Error::SqliteFailure(inner, _)
            if inner.code == rusqlite::ErrorCode::ConstraintViolation
    )
}

pub fn validate_username(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    if name.is_empty() || name.len() > 48 {
        return Err("username must be 1 to 48 characters".into());
    }
    let valid = name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
    if !valid || !name.chars().next().is_some_and(|c| c.is_ascii_alphanumeric()) {
        return Err("username must start with a letter or digit and use only [a-zA-Z0-9._-]".into());
    }
    Ok(name.to_string())
}

pub fn validate_agent_name(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    if name.is_empty() || name.len() > 48 {
        return Err("agent name must be 1 to 48 characters".into());
    }
    let valid = name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'));
    if !valid || !name.chars().next().is_some_and(|c| c.is_ascii_alphanumeric()) {
        return Err("agent name must start with a letter or digit and use only [a-zA-Z0-9_-]".into());
    }
    Ok(name.to_string())
}

pub fn validate_peer_name(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    if name.is_empty() || name.len() > 48 {
        return Err("peer name must be 1 to 48 characters".into());
    }
    if name.eq_ignore_ascii_case("local") {
        return Err("peer name \"local\" is reserved".into());
    }
    let valid = name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
    if !valid || !name.chars().next().is_some_and(|c| c.is_ascii_alphanumeric()) {
        return Err("peer name must start with a letter or digit and use only [a-zA-Z0-9._-]".into());
    }
    Ok(name.to_string())
}

pub fn sha256_hex(input: &str) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, input.as_bytes());
    hex_encode(digest.as_ref())
}

pub fn random_token_hex(num_bytes: usize) -> String {
    let mut buf = vec![0u8; num_bytes];
    getrandom::fill(&mut buf).expect("system RNG unavailable");
    hex_encode(&buf)
}

/// Hashes a password with PBKDF2-HMAC-SHA256 and a fresh 16-byte random salt.
pub fn hash_password(password: &str) -> String {
    let mut salt = [0u8; PBKDF2_SALT_LEN];
    getrandom::fill(&mut salt).expect("system RNG unavailable");
    let mut out = [0u8; PBKDF2_HASH_LEN];
    ring::pbkdf2::derive(
        ring::pbkdf2::PBKDF2_HMAC_SHA256,
        NonZeroU32::new(PBKDF2_ITERATIONS).expect("non-zero iterations"),
        &salt,
        password.as_bytes(),
        &mut out,
    );
    format!(
        "pbkdf2_sha256${PBKDF2_ITERATIONS}${}${}",
        hex_encode(&salt),
        hex_encode(&out)
    )
}

/// Constant-time password verification against a stored PBKDF2 hash.
pub fn verify_password(stored: &str, password: &str) -> bool {
    let mut parts = stored.split('$');
    if parts.next() != Some("pbkdf2_sha256") {
        return false;
    }
    let Some(iters) = parts.next().and_then(|s| s.parse::<u32>().ok()).and_then(NonZeroU32::new)
    else {
        return false;
    };
    let Some(salt) = parts.next().and_then(hex_decode) else {
        return false;
    };
    let Some(expected) = parts.next().and_then(hex_decode) else {
        return false;
    };
    if parts.next().is_some() {
        return false;
    }
    ring::pbkdf2::verify(
        ring::pbkdf2::PBKDF2_HMAC_SHA256,
        iters,
        &salt,
        password.as_bytes(),
        &expected,
    )
    .is_ok()
}

// Valid PBKDF2 format used only to equalize verification timing when a username
// does not exist.
const DUMMY_PASSWORD_HASH: &str = "pbkdf2_sha256$100000$000102030405060708090a0b0c0d0e0f$000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let bytes = s.as_bytes();
    let (chunks, rem) = bytes.as_chunks::<2>();
    if !rem.is_empty() {
        return None;
    }
    for pair in chunks {
        let hi = from_hex_digit(pair[0])?;
        let lo = from_hex_digit(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

fn from_hex_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_hash_uses_random_salt_and_verifies() {
        let h1 = hash_password("secret-123");
        let h2 = hash_password("secret-123");
        assert_ne!(h1, h2);
        assert!(verify_password(&h1, "secret-123"));
        assert!(verify_password(&h2, "secret-123"));
        assert!(!verify_password(&h1, "wrong"));
        assert!(!verify_password("not-a-hash", "secret-123"));
    }

    #[test]
    fn seed_admin_and_multi_user_invite_lifecycle() {
        let store = CredentialsStore::open_in_memory().unwrap();
        let admin = store
            .seed_initial_admin("sam", "admin-pass-1")
            .unwrap()
            .expect("admin seeded");
        assert_eq!(admin.username, "sam");
        assert_eq!(admin.role, UserRole::Admin);
        // Second seed is a no-op.
        assert!(store.seed_initial_admin("other", "pw").unwrap().is_none());

        // Single-password backward compatibility when username is omitted.
        let authed = store
            .authenticate_user(None, "admin-pass-1")
            .unwrap()
            .expect("default admin auth");
        assert_eq!(authed.username, "sam");
        assert!(store.authenticate_user(Some("sam"), "wrong").unwrap().is_none());

        // Invite creation stores only hash and accepts once.
        let (inv, code) = store.create_invite(UserRole::RoomOnly, "sam", 3600).unwrap();
        assert_eq!(inv.role, UserRole::RoomOnly);
        assert!(store.get_valid_invite(&code).unwrap().is_some());

        let alice = store
            .accept_invite(&code, "alice", Some("Alice"), "alice-pass-9")
            .unwrap();
        assert_eq!(alice.role, UserRole::RoomOnly);
        assert!(!alice.role.can_access_workspace());
        assert!(store.get_valid_invite(&code).unwrap().is_none());
        assert!(store
            .accept_invite(&code, "bob", None, "bob-pass-9")
            .is_err());
    }

    #[test]
    fn device_tokens_are_hashed_verified_and_revoked() {
        let store = CredentialsStore::open_in_memory().unwrap();
        let admin = store
            .seed_initial_admin("sam", "pass1234")
            .unwrap()
            .unwrap();

        let (pair_code, _exp) = store.create_pair_code(&admin.id);
        let paired_user = store.consume_pair_code(&pair_code).unwrap().unwrap();
        assert_eq!(paired_user.username, "sam");
        // Single-use.
        assert!(store.consume_pair_code(&pair_code).unwrap().is_none());

        let (dev, token) = store.create_device(&admin.id, "Sam-MacBook").unwrap();
        assert_eq!(token.len(), 64);

        // Plaintext token must never appear in SQLite.
        {
            let conn = store.conn.lock().unwrap();
            let stored_hash: String = conn
                .query_row(
                    "SELECT token_hash FROM devices WHERE id = ?1",
                    params![dev.id],
                    |r| r.get(0),
                )
                .unwrap();
            assert_ne!(stored_hash, token);
            assert_eq!(stored_hash, sha256_hex(&token));
        }

        let verified = store.verify_device(&token).expect("valid device");
        assert_eq!(verified.username, "sam");
        assert_eq!(verified.device_id, dev.id);

        let revoked = store
            .revoke_device(&dev.id, &admin.id, true)
            .unwrap()
            .expect("revoked");
        assert_eq!(revoked.0, sha256_hex(&token));
        assert!(store.verify_device(&token).is_none());
    }

    #[test]
    fn managed_session_requires_same_live_pane_and_survives_only_until_revoked() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.db");
        let open = || CredentialsStore::open(&path).unwrap();
        let store = open();
        let session = "phantom-agent-agy";
        let (agent, token) = store.mint_ephemeral_agent("sam", "agy", session, AgentVisibility::Private);
        store.bind_managed_session(&agent).unwrap();
        drop(store);
        assert!(!std::fs::read(&path).unwrap().windows(token.len()).any(|w| w == token.as_bytes()));
        let store = open();
        assert!(!store.restore_managed_session(session, "new-pane").unwrap());
        assert!(!store.restore_managed_session("other", &agent.id).unwrap());
        assert!(store.verify_agent_token(&token).is_none());
        assert!(store.restore_managed_session(session, &agent.id).unwrap());
        let restored = store.verify_agent_token(&token).unwrap();
        assert_eq!(restored.agent_id, "sam/agy");
        assert_eq!(restored.visibility, AgentVisibility::Private);
        assert_eq!(restored.scopes, agent.scopes);
        store.revoke_ephemeral_by_session(session);
        drop(store);
        let store = open();
        assert!(!store.restore_managed_session(session, &agent.id).unwrap());
        assert!(store.verify_agent_token(&token).is_none());
    }

    #[test]
    fn registered_and_ephemeral_agents_never_get_decision_approve() {
        let store = CredentialsStore::open_in_memory().unwrap();
        let sam = store
            .seed_initial_admin("sam", "pass1234")
            .unwrap()
            .unwrap();
        let alice = store
            .create_user("alice", None, "alice-pass", UserRole::Member)
            .unwrap();

        let (reg, reg_token) = store
            .create_registered_agent(&sam.id, "claude", "backend", AgentVisibility::Private)
            .unwrap();
        assert_eq!(reg.agent_id, "sam/claude");

        // Visibility filtering: Alice cannot see Sam's private agent, admin can.
        assert!(store
            .list_registered_agents(&alice.id, false)
            .unwrap()
            .is_empty());
        assert_eq!(
            store.list_registered_agents(&sam.id, true).unwrap().len(),
            1
        );

        let verified = store.verify_agent_token(&reg_token).expect("valid agent");
        assert_eq!(verified.agent_id, "sam/claude");
        assert!(!verified.scopes.iter().any(|s| s == "decision:approve"));
        assert!(verified.scopes.iter().any(|s| s == "task:claim"));

        // Alice cannot revoke Sam's agent.
        assert!(store
            .revoke_registered_agent(&reg.id, &alice.id, false)
            .is_err());
        // Sam revokes it -> immediately invalid.
        assert!(store
            .revoke_registered_agent(&reg.id, &sam.id, true)
            .unwrap()
            .is_some());
        assert!(store.verify_agent_token(&reg_token).is_none());

        // Ephemeral managed agent mint & session revoke.
        let (eph, eph_token) =
            store.mint_ephemeral_agent("sam", "codex", "sess-1", AgentVisibility::Team);
        assert_eq!(eph.agent_id, "sam/codex");
        let v_eph = store
            .verify_agent_token(&eph_token)
            .expect("valid ephemeral");
        assert!(v_eph.is_ephemeral);
        assert!(!v_eph.scopes.iter().any(|s| s == "decision:approve"));

        let removed = store.revoke_ephemeral_by_session("sess-1");
        assert_eq!(removed.len(), 1);
        assert!(store.verify_agent_token(&eph_token).is_none());
    }

    #[test]
    fn rate_limiter_allows_five_per_minute_per_ip() {
        let store = CredentialsStore::open_in_memory().unwrap();
        for _ in 0..5 {
            assert!(store.check_rate_limit("pair", "10.0.0.1"));
        }
        assert!(!store.check_rate_limit("pair", "10.0.0.1"));
        // Distinct IP still allowed.
        assert!(store.check_rate_limit("pair", "10.0.0.2"));
    }

    #[cfg(unix)]
    #[test]
    fn file_db_has_0600_permissions_and_wal_mode() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.db");
        let store = CredentialsStore::open(&path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let conn = store.conn.lock().unwrap();
        let journal: String = conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(journal.to_lowercase(), "wal");
    }

    #[tokio::test]
    async fn human_can_assign_room_v2_task_to_registered_and_ephemeral_agents() {
        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(CredentialsStore::open_in_memory().unwrap());
        let sam = store
            .seed_initial_admin("sam", "pass1234")
            .unwrap()
            .unwrap();
        let (reg, _reg_tok) = store
            .create_registered_agent(&sam.id, "claude", "backend", AgentVisibility::Team)
            .unwrap();
        let (eph, _eph_tok) =
            store.mint_ephemeral_agent("sam", "codex", "sess-1", AgentVisibility::Team);

        let svc = phantom_room::Service::open(
            "main".into(),
            dir.path().join("v2"),
            Vec::new(),
            Some(store.clone()),
        )
        .unwrap();

        let human = phantom_room::Principal {
            principal_id: "sam".into(),
            kind: phantom_room::Kind::Human,
            scopes: vec![
                phantom_room::Scope::Chat,
                phantom_room::Scope::Write,
                phantom_room::Scope::Approve,
            ],
        };

        for (task_id, assignee) in [("task-ext-1", &reg.agent_id), ("task-eph-1", &eph.agent_id)] {
            let msg = serde_json::json!({
                "v": 2,
                "room_id": "main",
                "task_id": task_id,
                "kind": "task.create",
                "request_id": format!("req-{task_id}"),
                "expected_version": 0,
                "data": {
                    "workspace_id": "ws-1",
                    "goal": "Fix auth bug",
                    "assignee": assignee,
                    "scope": ["crates/phantom-server"],
                    "acceptance": ["tests pass"]
                }
            });
            let resp = svc.apply_write(&human, msg, false).await.unwrap();
            assert_eq!(resp["result"], "ok", "failed assigning to {assignee}: {resp}");
        }
    }

    #[test]
    fn peer_pair_code_creation_verification_and_revocation() {
        let store = CredentialsStore::open_in_memory().unwrap();
        let sam = store.seed_initial_admin("sam", "pass1234").unwrap().unwrap();
        let bob = store
            .create_user("bob", None, "bobpass123", UserRole::Member)
            .unwrap();
        let guest = store
            .create_user("guest", None, "guestpass123", UserRole::RoomOnly)
            .unwrap();

        let (code, _exp) = store.create_peer_pair_code(&bob.id, Some("bob-mac".into()));
        let (owner, suggested) = store.consume_peer_pair_code(&code).unwrap().unwrap();
        assert_eq!(owner.username, "bob");
        assert_eq!(suggested.as_deref(), Some("bob-mac"));
        assert!(store.consume_peer_pair_code(&code).unwrap().is_none());

        let (peer, token) = store.create_peer(&bob.id, "bob-mac").unwrap();
        assert_eq!(peer.owner, "bob");
        assert_eq!(peer.peer_name, "bob-mac");

        // Duplicate active peer name rejected.
        assert!(store.create_peer(&sam.id, "bob-mac").is_err());
        // room-only cannot pair peers.
        assert!(store.create_peer(&guest.id, "guest-box").is_err());

        let verified = store.verify_peer(&token).expect("valid peer");
        assert_eq!(verified.peer_name, "bob-mac");
        assert_eq!(verified.owner, "bob");

        // Guest cannot revoke Bob's peer; admin Sam can.
        assert!(store.revoke_peer(&peer.id, &guest.id, false).is_err());
        let revoked = store.revoke_peer(&peer.id, &sam.id, true).unwrap().unwrap();
        assert_eq!(revoked.1, "bob-mac");
        assert!(store.verify_peer(&token).is_none());

        // Name can be reused after revocation.
        assert!(store.create_peer(&bob.id, "bob-mac").is_ok());
    }

    #[test]
    fn hub_room_auth_resolves_active_peer_agents_without_approve_or_verify() {
        use phantom_room::DynamicAuth as _;

        let store = std::sync::Arc::new(CredentialsStore::open_in_memory().unwrap());
        let admin = store.seed_initial_admin("admin", "pass1234").unwrap().unwrap();
        let (peer, _tok) = store.create_peer(&admin.id, "oraclevm").unwrap();
        assert!(store.is_active_peer_name("oraclevm"));
        assert!(!store.is_active_peer_name("unknown-peer"));

        let rooms = std::sync::Arc::new(super::super::Rooms::new(&crate::config::Room {
            name: "main".into(),
            peer: "node10".into(),
            ..Default::default()
        }));
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let (shutdown, _srx) = tokio::sync::watch::channel(false);
        rooms.attach_peer(
            "oraclevm",
            tx,
            Some(peer.id.clone()),
            shutdown,
            vec![super::super::RemoteAgent {
                name: "agy".into(),
                role: "worker".into(),
                running: true,
                state: None,
            }],
        );

        let hub_auth = HubRoomAuth::new(store.clone(), rooms);
        let resolved = hub_auth
            .lookup_principal("oraclevm/agy")
            .expect("active paired peer agent should resolve");
        assert_eq!(resolved.principal.principal_id, "oraclevm/agy");
        assert_eq!(resolved.principal.kind, phantom_room::Kind::ExternalBot);
        assert!(resolved.features.iter().any(|f| f == "task.v2"));
        assert!(!resolved.principal.scopes.contains(&phantom_room::Scope::Approve));
        assert!(!resolved.principal.scopes.contains(&phantom_room::Scope::Verify));

        // Unknown agent on active peer is rejected.
        assert!(hub_auth.lookup_principal("oraclevm/ghost").is_none());

        // Revoking the peer immediately removes principal resolution.
        store.revoke_peer(&peer.id, &admin.id, true).unwrap();
        assert!(!store.is_active_peer_name("oraclevm"));
        assert!(hub_auth.lookup_principal("oraclevm/agy").is_none());
    }
}
