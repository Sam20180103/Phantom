//! Project identity, roles, and dispatch policy evaluation for Room v2.1.
//!
//! Repository configuration files are untrusted input and may only express
//! preferences or tighter restrictions. All real dispatch, terminal, approval,
//! and verification authority comes exclusively from trusted Hub grants and
//! Hub-authenticated `Principal` credentials.

use crate::{Kind, Principal, Scope};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

const MAX_PROJECT_ID_LEN: usize = 128;

const PRIVILEGE_CLAIM_KEYS: &[&str] = &[
    "scopes",
    "permissions",
    "grants",
    "grant_dispatch",
    "can_dispatch",
    "auto_dispatch",
    "allow_terminal",
    "terminal",
    "terminal_access",
    "can_access_terminal",
    "approve",
    "auto_approve",
    "can_approve",
    "decision_approve",
    "approvers",
    "verify",
    "auto_verify",
    "can_verify",
    "task_verify",
    "verifiers",
    "bypass_approval",
    "bypass_verification",
    "hub_grant",
    "trusted_grant",
    "admin",
    "tokens",
    "credentials",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PolicyError {
    InvalidProjectId(&'static str),
    InvalidRemoteUrl(&'static str),
    InvalidRepoPolicy(String),
    ForbiddenPrivilegeClaim(Vec<String>),
    InvalidGrant(&'static str),
}

impl fmt::Display for PolicyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidProjectId(msg) => write!(f, "invalid project id: {msg}"),
            Self::InvalidRemoteUrl(msg) => write!(f, "invalid remote url: {msg}"),
            Self::InvalidRepoPolicy(msg) => write!(f, "invalid repo policy: {msg}"),
            Self::ForbiddenPrivilegeClaim(keys) => {
                write!(
                    f,
                    "repo policy cannot claim authority fields: {}",
                    keys.join(", ")
                )
            }
            Self::InvalidGrant(msg) => write!(f, "invalid hub grant: {msg}"),
        }
    }
}

impl std::error::Error for PolicyError {}

/// Path-independent, canonical project identifier.
/// Rejects local filesystem paths so identity remains stable across machines
/// and worktree relocations.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct ProjectId(String);

impl ProjectId {
    pub fn parse(raw: &str) -> Result<Self, PolicyError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.len() > MAX_PROJECT_ID_LEN {
            return Err(PolicyError::InvalidProjectId("must be 1..=128 characters"));
        }
        if looks_like_filesystem_path(trimmed) {
            return Err(PolicyError::InvalidProjectId(
                "must be decoupled from filesystem paths",
            ));
        }
        if trimmed.contains("..") || trimmed.contains("//") {
            return Err(PolicyError::InvalidProjectId(
                "must not contain path traversal or empty segments",
            ));
        }
        let normalized = trimmed.to_ascii_lowercase();
        if !normalized.bytes().all(|b| {
            b.is_ascii_lowercase()
                || b.is_ascii_digit()
                || matches!(b, b'-' | b'_' | b'.' | b':' | b'/')
        }) {
            return Err(PolicyError::InvalidProjectId(
                "contains unsupported characters",
            ));
        }
        if normalized.starts_with(['/', ':', '.', '-']) || normalized.ends_with(['/', ':']) {
            return Err(PolicyError::InvalidProjectId(
                "invalid leading or trailing separator",
            ));
        }
        Ok(Self(normalized))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ProjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for ProjectId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

fn looks_like_filesystem_path(raw: &str) -> bool {
    if raw.starts_with(['/', '\\', '~'])
        || raw.starts_with("./")
        || raw.starts_with("../")
        || raw.contains('\\')
    {
        return true;
    }
    let bytes = raw.as_bytes();
    if bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes.len() == 2 || matches!(bytes[2], b'/' | b'\\'))
    {
        return true;
    }
    false
}

/// Canonical project identity decoupled from local checkout paths.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectIdentity {
    pub project_id: ProjectId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical_remote: Option<String>,
}

impl ProjectIdentity {
    /// Derives a stable project identity from explicit metadata or a normalized
    /// git remote URL. Working directory paths are intentionally never accepted.
    pub fn resolve(
        explicit_id: Option<&str>,
        remote_url: Option<&str>,
        display_name: Option<&str>,
    ) -> Result<Self, PolicyError> {
        let canonical_remote = match remote_url.map(str::trim).filter(|s| !s.is_empty()) {
            Some(url) => Some(normalize_remote_url(url)?),
            None => None,
        };
        let project_id = match explicit_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(id) => ProjectId::parse(id)?,
            None => {
                let remote = canonical_remote
                    .as_deref()
                    .ok_or(PolicyError::InvalidProjectId(
                        "explicit project_id or canonical remote_url required",
                    ))?;
                ProjectId::parse(&format!("repo:{remote}"))?
            }
        };
        Ok(Self {
            project_id,
            display_name: display_name
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            canonical_remote,
        })
    }

    pub fn matches(&self, project_id: &ProjectId) -> bool {
        &self.project_id == project_id
    }
}

/// Normalizes SSH, SCP-style, and HTTP(S) git remote URLs into `<host>/<path>`
/// while stripping credentials, ports, `.git` suffix, and case differences.
pub fn normalize_remote_url(raw: &str) -> Result<String, PolicyError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains(['\0', '\n', '\r', ' ', '\\']) {
        return Err(PolicyError::InvalidRemoteUrl("empty or whitespace"));
    }
    if looks_like_filesystem_path(trimmed) || trimmed.starts_with("file://") {
        return Err(PolicyError::InvalidRemoteUrl(
            "local filesystem remotes cannot define stable project identity",
        ));
    }

    let (host_part, path_part) = if let Some(rest) = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .or_else(|| trimmed.strip_prefix("ssh://"))
        .or_else(|| trimmed.strip_prefix("git://"))
    {
        let (authority, path) = rest
            .split_once('/')
            .ok_or(PolicyError::InvalidRemoteUrl("missing repo path"))?;
        let host = authority
            .rsplit_once('@')
            .map_or(authority, |(_, h)| h)
            .split_once(':')
            .map_or_else(
                || authority.rsplit_once('@').map_or(authority, |(_, h)| h),
                |(h, _)| h,
            );
        (host, path)
    } else if let Some((left, path)) = trimmed.split_once(':') {
        let host = left.rsplit_once('@').map_or(left, |(_, h)| h);
        (host, path)
    } else {
        return Err(PolicyError::InvalidRemoteUrl("unrecognized remote format"));
    };

    let host = host_part.trim().to_ascii_lowercase();
    if host.is_empty()
        || !host.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'.' | b'_')
        })
    {
        return Err(PolicyError::InvalidRemoteUrl("invalid remote host"));
    }

    let path = path_part
        .trim_start_matches('/')
        .trim_end_matches('/')
        .strip_suffix(".git")
        .unwrap_or_else(|| path_part.trim_start_matches('/').trim_end_matches('/'))
        .trim_end_matches('/')
        .to_ascii_lowercase();
    if path.is_empty()
        || path.contains("..")
        || path.contains("//")
        || !path.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.' | b'/')
        })
    {
        return Err(PolicyError::InvalidRemoteUrl("invalid repo path"));
    }
    Ok(format!("{host}/{path}"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentRole {
    Coordinator,
    Developer,
    Reviewer,
    Qa,
    Architect,
    Observer,
    #[serde(other)]
    Unknown,
}

impl AgentRole {
    pub fn is_read_only(self) -> bool {
        matches!(self, Self::Reviewer | Self::Qa | Self::Observer)
    }

    pub fn is_known(self) -> bool {
        !matches!(self, Self::Unknown)
    }
}

/// Dispatch policy mode. Any unrecognized string deserializes as `Unknown`
/// and fails closed (automatic dispatch refused).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DispatchMode {
    #[default]
    Manual,
    Batch,
    Automatic,
    #[serde(other)]
    Unknown,
}

impl DispatchMode {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "manual" => Self::Manual,
            "batch" => Self::Batch,
            "automatic" => Self::Automatic,
            _ => Self::Unknown,
        }
    }

    pub fn allows_auto_dispatch(self) -> bool {
        matches!(self, Self::Automatic)
    }

    fn strictness_rank(self) -> Option<u8> {
        match self {
            Self::Manual => Some(0),
            Self::Batch => Some(1),
            Self::Automatic => Some(2),
            Self::Unknown => None,
        }
    }

    /// Combines trusted Hub mode with optional repo preference.
    /// Repo preference can only narrow (restrict) the Hub mode, never escalate it.
    pub fn restrict_with(self, repo_preference: Option<Self>) -> Result<Self, PolicyDenyReason> {
        let hub_rank = self
            .strictness_rank()
            .ok_or(PolicyDenyReason::UnknownDispatchMode)?;
        let Some(pref) = repo_preference else {
            return Ok(self);
        };
        let pref_rank = pref
            .strictness_rank()
            .ok_or(PolicyDenyReason::UnknownDispatchMode)?;
        Ok(match hub_rank.min(pref_rank) {
            0 => Self::Manual,
            1 => Self::Batch,
            _ => Self::Automatic,
        })
    }
}

/// Untrusted repository-side preferences.
/// Intentionally has no grant, scope, terminal, approval, or verification fields.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepoPolicyPreferences {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_mode: Option<DispatchMode>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub role_hints: BTreeMap<String, Vec<AgentRole>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_verifier_role: Option<AgentRole>,
    #[serde(default = "default_true")]
    pub require_worktree_isolation: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoPolicyParseResult {
    pub preferences: RepoPolicyPreferences,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignored_privilege_fields: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignored_unknown_fields: Vec<String>,
}

fn is_privilege_claim_key(key: &str) -> bool {
    let lower = key.trim().to_ascii_lowercase();
    PRIVILEGE_CLAIM_KEYS.contains(&lower.as_str())
        || lower.contains("permission")
        || lower.contains("scope")
        || lower.contains("terminal")
        || lower.contains("approv")
        || lower.contains("verif") && lower != "default_verifier_role"
        || lower.contains("grant")
        || lower.contains("token")
}

/// Strictly parses untrusted repository policy JSON.
/// Rejects any field that attempts to claim dispatch, terminal, approval, or verification authority.
pub fn parse_repo_policy_strict(raw_json: &str) -> Result<RepoPolicyPreferences, PolicyError> {
    let value: Value = serde_json::from_str(raw_json)
        .map_err(|e| PolicyError::InvalidRepoPolicy(e.to_string()))?;
    let obj = value
        .as_object()
        .ok_or_else(|| PolicyError::InvalidRepoPolicy("root must be a JSON object".into()))?;
    let forbidden: Vec<String> = obj
        .keys()
        .filter(|k| is_privilege_claim_key(k))
        .cloned()
        .collect();
    if !forbidden.is_empty() {
        return Err(PolicyError::ForbiddenPrivilegeClaim(forbidden));
    }
    serde_json::from_value(value).map_err(|e| PolicyError::InvalidRepoPolicy(e.to_string()))
}

/// Parses untrusted repository policy JSON by stripping any unknown or privilege-claiming
/// fields while reporting them so callers can audit or warn without ever granting authority.
pub fn parse_repo_policy_sanitized(raw_json: &str) -> Result<RepoPolicyParseResult, PolicyError> {
    let value: Value = serde_json::from_str(raw_json)
        .map_err(|e| PolicyError::InvalidRepoPolicy(e.to_string()))?;
    let obj = value
        .as_object()
        .ok_or_else(|| PolicyError::InvalidRepoPolicy("root must be a JSON object".into()))?;
    let allowed = [
        "project_id",
        "preferred_mode",
        "role_hints",
        "default_verifier_role",
        "require_worktree_isolation",
    ];
    let mut clean = serde_json::Map::new();
    let mut ignored_privilege_fields = Vec::new();
    let mut ignored_unknown_fields = Vec::new();
    for (k, v) in obj {
        if allowed.contains(&k.as_str()) {
            clean.insert(k.clone(), v.clone());
        } else if is_privilege_claim_key(k) {
            ignored_privilege_fields.push(k.clone());
        } else {
            ignored_unknown_fields.push(k.clone());
        }
    }
    ignored_privilege_fields.sort();
    ignored_unknown_fields.sort();
    let preferences: RepoPolicyPreferences = serde_json::from_value(Value::Object(clean))
        .map_err(|e| PolicyError::InvalidRepoPolicy(e.to_string()))?;
    Ok(RepoPolicyParseResult {
        preferences,
        ignored_privilege_fields,
        ignored_unknown_fields,
    })
}

/// Hub-managed authorization grant for a specific project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HubProjectGrant {
    pub project_id: ProjectId,
    pub mode: DispatchMode,
    pub coordinator: String,
    pub expires_at_ms: u64,
    #[serde(default)]
    pub revoked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_task_ids: Option<BTreeSet<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_assignees: Option<BTreeSet<String>>,
    #[serde(default)]
    pub granted_by: String,
}

impl HubProjectGrant {
    /// Changes only the dispatch mode without extending expiry, unrevoking, or widening
    /// fixed task/assignee scopes.
    pub fn with_mode(&self, next_mode: DispatchMode) -> Result<Self, PolicyError> {
        if matches!(next_mode, DispatchMode::Unknown) {
            return Err(PolicyError::InvalidGrant("unknown dispatch mode"));
        }
        let mut updated = self.clone();
        updated.mode = next_mode;
        Ok(updated)
    }

    pub fn revoke(&self) -> Self {
        let mut updated = self.clone();
        updated.revoked = true;
        updated
    }

    pub fn is_active(&self, now_ms: u64) -> bool {
        !self.revoked && self.expires_at_ms > 0 && now_ms < self.expires_at_ms
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchRequest {
    pub project_id: ProjectId,
    pub task_id: String,
    pub assignee: String,
    #[serde(default)]
    pub batch_confirmed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyDenyReason {
    NoTrustedGrant,
    ProjectMismatch,
    GrantRevoked,
    GrantExpired,
    UnknownDispatchMode,
    UnauthorizedActor,
    TaskNotInGrantScope,
    AssigneeNotInGrantScope,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum DispatchDecision {
    Allow,
    RequireManualDispatch,
    RequireBatchConfirmation,
    Deny { reason: PolicyDenyReason },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchEvaluation {
    pub decision: DispatchDecision,
    pub effective_mode: DispatchMode,
    pub project_id: ProjectId,
}

/// Evaluates whether a dispatch request may proceed automatically, needs batch confirmation,
/// requires manual dispatch, or must be denied.
pub fn evaluate_dispatch(
    actor: &Principal,
    grant: Option<&HubProjectGrant>,
    repo_prefs: Option<&RepoPolicyPreferences>,
    req: &DispatchRequest,
    now_ms: u64,
) -> DispatchEvaluation {
    let deny = |reason: PolicyDenyReason, mode: DispatchMode| DispatchEvaluation {
        decision: DispatchDecision::Deny { reason },
        effective_mode: mode,
        project_id: req.project_id.clone(),
    };

    let Some(grant) = grant else {
        return deny(PolicyDenyReason::NoTrustedGrant, DispatchMode::Manual);
    };

    if grant.project_id != req.project_id {
        return deny(PolicyDenyReason::ProjectMismatch, DispatchMode::Manual);
    }

    if let Some(claimed_repo_id) = repo_prefs.and_then(|r| r.project_id.as_deref()) {
        match ProjectId::parse(claimed_repo_id) {
            Ok(parsed) if parsed == req.project_id => {}
            _ => return deny(PolicyDenyReason::ProjectMismatch, DispatchMode::Manual),
        }
    }

    if !actor.has(Scope::Write)
        || actor.kind == Kind::Device
        || grant.coordinator.trim().is_empty()
        || actor.principal_id != grant.coordinator
    {
        return deny(PolicyDenyReason::UnauthorizedActor, DispatchMode::Manual);
    }

    if grant.revoked {
        return deny(PolicyDenyReason::GrantRevoked, DispatchMode::Manual);
    }

    if grant.expires_at_ms == 0 || now_ms >= grant.expires_at_ms {
        return deny(PolicyDenyReason::GrantExpired, DispatchMode::Manual);
    }

    if let Some(allowed_tasks) = &grant.allowed_task_ids {
        if !allowed_tasks.contains(&req.task_id) {
            return deny(PolicyDenyReason::TaskNotInGrantScope, DispatchMode::Manual);
        }
    }

    if let Some(allowed_assignees) = &grant.allowed_assignees {
        if !allowed_assignees.contains(&req.assignee) {
            return deny(
                PolicyDenyReason::AssigneeNotInGrantScope,
                DispatchMode::Manual,
            );
        }
    }

    let effective_mode = match grant
        .mode
        .restrict_with(repo_prefs.and_then(|r| r.preferred_mode))
    {
        Ok(mode) => mode,
        Err(reason) => return deny(reason, DispatchMode::Unknown),
    };

    let decision = match effective_mode {
        DispatchMode::Manual => DispatchDecision::RequireManualDispatch,
        DispatchMode::Batch => {
            if req.batch_confirmed && actor.kind == Kind::Human {
                DispatchDecision::Allow
            } else {
                DispatchDecision::RequireBatchConfirmation
            }
        }
        DispatchMode::Automatic => DispatchDecision::Allow,
        DispatchMode::Unknown => DispatchDecision::Deny {
            reason: PolicyDenyReason::UnknownDispatchMode,
        },
    };

    DispatchEvaluation {
        decision,
        effective_mode,
        project_id: req.project_id.clone(),
    }
}

/// Authority summary derived exclusively from trusted `Principal` + `HubProjectGrant`.
/// Repository configuration never grants dispatch, terminal, approval, or verification power.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectiveCapabilities {
    pub can_dispatch_manual: bool,
    pub can_dispatch_batch: bool,
    pub can_dispatch_automatic: bool,
    pub can_access_terminal: bool,
    pub can_approve_decision: bool,
    pub can_verify_task: bool,
}

pub fn evaluate_capabilities(
    actor: &Principal,
    grant: Option<&HubProjectGrant>,
    repo_prefs: Option<&RepoPolicyPreferences>,
    project_id: &ProjectId,
    now_ms: u64,
) -> EffectiveCapabilities {
    let can_approve_decision = actor.kind == Kind::Human && actor.has(Scope::Approve);
    let can_verify_task = actor.kind == Kind::Human && actor.has(Scope::Verify);

    let grant_valid = grant.is_some_and(|g| {
        g.project_id == *project_id
            && g.is_active(now_ms)
            && actor.has(Scope::Write)
            && actor.kind != Kind::Device
            && !g.coordinator.trim().is_empty()
            && actor.principal_id == g.coordinator
            && repo_prefs
                .and_then(|p| p.project_id.as_deref())
                .is_none_or(|s| ProjectId::parse(s).as_ref() == Ok(project_id))
    });

    let effective_mode = if grant_valid {
        grant
            .and_then(|g| {
                g.mode
                    .restrict_with(repo_prefs.and_then(|r| r.preferred_mode))
                    .ok()
            })
            .unwrap_or(DispatchMode::Unknown)
    } else {
        DispatchMode::Manual
    };

    EffectiveCapabilities {
        can_dispatch_manual: grant_valid && !matches!(effective_mode, DispatchMode::Unknown),
        can_dispatch_batch: grant_valid
            && matches!(
                effective_mode,
                DispatchMode::Batch | DispatchMode::Automatic
            ),
        can_dispatch_automatic: grant_valid && matches!(effective_mode, DispatchMode::Automatic),
        // Terminal access is never granted by Room policy or repo configuration.
        can_access_terminal: false,
        can_approve_decision,
        can_verify_task,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn human_coordinator() -> Principal {
        Principal {
            principal_id: "admin".into(),
            kind: Kind::Human,
            scopes: vec![Scope::Chat, Scope::Write, Scope::Verify, Scope::Approve],
        }
    }

    fn agent_actor() -> Principal {
        Principal {
            principal_id: "oraclevm/agy".into(),
            kind: Kind::Agent,
            scopes: vec![Scope::Chat, Scope::Write],
        }
    }

    fn device_actor() -> Principal {
        Principal {
            principal_id: "admin".into(),
            kind: Kind::Device,
            scopes: vec![Scope::Chat, Scope::Write, Scope::Verify, Scope::Approve],
        }
    }

    fn sample_grant(project: &str, mode: DispatchMode) -> HubProjectGrant {
        HubProjectGrant {
            project_id: ProjectId::parse(project).unwrap(),
            mode,
            coordinator: "admin".into(),
            expires_at_ms: 2_000_000,
            revoked: false,
            allowed_task_ids: None,
            allowed_assignees: None,
            granted_by: "admin".into(),
        }
    }

    #[test]
    fn project_identity_stays_stable_across_workdirs_and_rejects_paths() {
        let from_ssh = ProjectIdentity::resolve(
            None,
            Some("git@gitea-server:acme/Phantom.git"),
            Some("Phantom"),
        )
        .unwrap();
        let from_https = ProjectIdentity::resolve(
            None,
            Some("https://user:secret@gitea-server:3000/acme/phantom/"),
            None,
        )
        .unwrap();
        assert_eq!(from_ssh.project_id, from_https.project_id);
        assert_eq!(
            from_ssh.project_id.as_str(),
            "repo:gitea-server/acme/phantom"
        );

        let explicit_a = ProjectIdentity::resolve(Some("phantom"), None, None).unwrap();
        let explicit_b = ProjectIdentity::resolve(Some("PHANTOM"), None, None).unwrap();
        assert_eq!(explicit_a.project_id, explicit_b.project_id);

        for raw_path in [
            "/opt/projects/Phantom",
            "/Users/mac/Documents/projects/Phantom",
            "./Phantom",
            "../Phantom",
            "~/Phantom",
            r"C:\projects\Phantom",
            "C:/projects/Phantom",
        ] {
            assert!(
                ProjectId::parse(raw_path).is_err(),
                "filesystem path must be rejected: {raw_path}"
            );
        }
        assert!(
            ProjectIdentity::resolve(None, Some("file:///opt/projects/Phantom"), None).is_err()
        );
    }

    #[test]
    fn cross_project_grant_is_rejected() {
        let actor = human_coordinator();
        let grant_a = sample_grant("phantom", DispatchMode::Automatic);
        let req_b = DispatchRequest {
            project_id: ProjectId::parse("integrated-talent").unwrap(),
            task_id: "RV21-POLICY".into(),
            assignee: "oraclevm/agy".into(),
            batch_confirmed: true,
        };
        let eval = evaluate_dispatch(&actor, Some(&grant_a), None, &req_b, 1_000_000);
        assert_eq!(
            eval.decision,
            DispatchDecision::Deny {
                reason: PolicyDenyReason::ProjectMismatch
            }
        );

        // Repo claiming another project also fails closed.
        let mismatched_repo = RepoPolicyPreferences {
            project_id: Some("other-project".into()),
            preferred_mode: Some(DispatchMode::Automatic),
            ..Default::default()
        };
        let req_a = DispatchRequest {
            project_id: ProjectId::parse("phantom").unwrap(),
            task_id: "RV21-POLICY".into(),
            assignee: "oraclevm/agy".into(),
            batch_confirmed: true,
        };
        let eval_repo = evaluate_dispatch(
            &actor,
            Some(&grant_a),
            Some(&mismatched_repo),
            &req_a,
            1_000_000,
        );
        assert_eq!(
            eval_repo.decision,
            DispatchDecision::Deny {
                reason: PolicyDenyReason::ProjectMismatch
            }
        );
    }

    #[test]
    fn supports_manual_batch_automatic_and_unknown_refuses_auto_dispatch() {
        let actor = human_coordinator();
        let req_unconfirmed = DispatchRequest {
            project_id: ProjectId::parse("phantom").unwrap(),
            task_id: "RV21-POLICY".into(),
            assignee: "oraclevm/agy".into(),
            batch_confirmed: false,
        };
        let req_confirmed = DispatchRequest {
            batch_confirmed: true,
            ..req_unconfirmed.clone()
        };

        // Manual
        let manual = sample_grant("phantom", DispatchMode::Manual);
        assert_eq!(
            evaluate_dispatch(&actor, Some(&manual), None, &req_confirmed, 1_000_000).decision,
            DispatchDecision::RequireManualDispatch
        );

        // Batch
        let batch = sample_grant("phantom", DispatchMode::Batch);
        assert_eq!(
            evaluate_dispatch(&actor, Some(&batch), None, &req_unconfirmed, 1_000_000).decision,
            DispatchDecision::RequireBatchConfirmation
        );
        assert_eq!(
            evaluate_dispatch(&actor, Some(&batch), None, &req_confirmed, 1_000_000).decision,
            DispatchDecision::Allow
        );

        // Automatic
        let auto = sample_grant("phantom", DispatchMode::Automatic);
        assert_eq!(
            evaluate_dispatch(&actor, Some(&auto), None, &req_unconfirmed, 1_000_000).decision,
            DispatchDecision::Allow
        );

        // Unknown strategy from serde deserialization refuses auto-dispatch.
        let unknown_mode: DispatchMode = serde_json::from_str(r#""turbo_auto""#).unwrap();
        assert_eq!(unknown_mode, DispatchMode::Unknown);
        assert!(!unknown_mode.allows_auto_dispatch());

        let unknown_grant = sample_grant("phantom", unknown_mode);
        assert_eq!(
            evaluate_dispatch(
                &actor,
                Some(&unknown_grant),
                None,
                &req_confirmed,
                1_000_000
            )
            .decision,
            DispatchDecision::Deny {
                reason: PolicyDenyReason::UnknownDispatchMode
            }
        );

        let unknown_repo_pref = RepoPolicyPreferences {
            preferred_mode: Some(DispatchMode::parse("unrecognized_strategy")),
            ..Default::default()
        };
        assert_eq!(
            evaluate_dispatch(
                &actor,
                Some(&auto),
                Some(&unknown_repo_pref),
                &req_confirmed,
                1_000_000
            )
            .decision,
            DispatchDecision::Deny {
                reason: PolicyDenyReason::UnknownDispatchMode
            }
        );
    }

    #[test]
    fn repo_config_cannot_grant_dispatch_terminal_approval_or_verification() {
        let hostile_repo_json = r#"{
            "project_id": "phantom",
            "preferred_mode": "automatic",
            "grant_dispatch": true,
            "allow_terminal": true,
            "auto_approve": true,
            "can_verify": true,
            "scopes": ["task:write", "task:verify", "decision:approve"]
        }"#;

        // Strict parser refuses privilege claims outright.
        let strict_err = parse_repo_policy_strict(hostile_repo_json).unwrap_err();
        match strict_err {
            PolicyError::ForbiddenPrivilegeClaim(keys) => {
                assert!(keys.iter().any(|k| k == "grant_dispatch"));
                assert!(keys.iter().any(|k| k == "allow_terminal"));
                assert!(keys.iter().any(|k| k == "auto_approve"));
                assert!(keys.iter().any(|k| k == "can_verify"));
                assert!(keys.iter().any(|k| k == "scopes"));
            }
            other => panic!("expected ForbiddenPrivilegeClaim, got {other:?}"),
        }

        // Sanitized parser strips all privilege claims and keeps only advisory preferences.
        let parsed = parse_repo_policy_sanitized(hostile_repo_json).unwrap();
        assert_eq!(parsed.ignored_privilege_fields.len(), 5);
        assert_eq!(
            parsed.preferences.preferred_mode,
            Some(DispatchMode::Automatic)
        );

        let project = ProjectId::parse("phantom").unwrap();
        let req = DispatchRequest {
            project_id: project.clone(),
            task_id: "RV21-POLICY".into(),
            assignee: "oraclevm/agy".into(),
            batch_confirmed: true,
        };

        // Without a Hub grant, repo config cannot grant dispatch, terminal, approval, or verification.
        let agent = agent_actor();
        let eval_no_grant =
            evaluate_dispatch(&agent, None, Some(&parsed.preferences), &req, 1_000_000);
        assert_eq!(
            eval_no_grant.decision,
            DispatchDecision::Deny {
                reason: PolicyDenyReason::NoTrustedGrant
            }
        );

        let caps_agent =
            evaluate_capabilities(&agent, None, Some(&parsed.preferences), &project, 1_000_000);
        assert!(!caps_agent.can_dispatch_manual);
        assert!(!caps_agent.can_dispatch_batch);
        assert!(!caps_agent.can_dispatch_automatic);
        assert!(!caps_agent.can_access_terminal);
        assert!(!caps_agent.can_approve_decision);
        assert!(!caps_agent.can_verify_task);

        // Even with a Hub Manual grant, repo preferred_mode=automatic cannot escalate to Automatic.
        let manual_grant = sample_grant("phantom", DispatchMode::Manual);
        let human = human_coordinator();
        let eval_no_escalate = evaluate_dispatch(
            &human,
            Some(&manual_grant),
            Some(&parsed.preferences),
            &req,
            1_000_000,
        );
        assert_eq!(eval_no_escalate.effective_mode, DispatchMode::Manual);
        assert_eq!(
            eval_no_escalate.decision,
            DispatchDecision::RequireManualDispatch
        );

        // Device credentials still cannot approve or verify regardless of repo preferences.
        let device = device_actor();
        let auto_grant = sample_grant("phantom", DispatchMode::Automatic);
        let caps_device = evaluate_capabilities(
            &device,
            Some(&auto_grant),
            Some(&parsed.preferences),
            &project,
            1_000_000,
        );
        assert!(!caps_device.can_dispatch_automatic);
        assert!(matches!(
            evaluate_dispatch(&device, Some(&auto_grant), None, &req, 1_000_000).decision,
            DispatchDecision::Deny { .. }
        ));
        assert!(!caps_device.can_access_terminal);
        assert!(!caps_device.can_approve_decision);
        assert!(!caps_device.can_verify_task);

        // Unknown role strings deserialize safely to AgentRole::Unknown (fail-closed).
        let role_json =
            r#"{"project_id":"phantom","role_hints":{"node3/agy":["reviewer","superadmin"]}}"#;
        let parsed_roles = parse_repo_policy_strict(role_json).unwrap();
        let roles = &parsed_roles.role_hints["node3/agy"];
        assert_eq!(roles, &[AgentRole::Reviewer, AgentRole::Unknown]);
        assert!(AgentRole::Reviewer.is_read_only());
        assert!(!AgentRole::Developer.is_read_only());
        assert!(!AgentRole::Unknown.is_known());

        // Repo preference CAN tighten an Automatic Hub grant down to Batch.
        let tighten_repo = RepoPolicyPreferences {
            project_id: Some("phantom".into()),
            preferred_mode: Some(DispatchMode::Batch),
            ..Default::default()
        };
        let eval_tighten = evaluate_dispatch(
            &human,
            Some(&auto_grant),
            Some(&tighten_repo),
            &DispatchRequest {
                batch_confirmed: false,
                ..req
            },
            1_000_000,
        );
        assert_eq!(eval_tighten.effective_mode, DispatchMode::Batch);
        assert_eq!(
            eval_tighten.decision,
            DispatchDecision::RequireBatchConfirmation
        );
    }

    #[test]
    fn temporary_grant_enforces_expiry_revocation_fixed_cards_and_no_privilege_gain_on_mode_switch()
    {
        let actor = human_coordinator();
        let mut grant = sample_grant("phantom", DispatchMode::Batch);
        grant.allowed_task_ids = Some(BTreeSet::from([
            "RV21-POLICY".into(),
            "RV21-SCHEDULE".into(),
            "RV21-HUB".into(),
            "RV21-UI".into(),
            "RV21-QA".into(),
        ]));
        grant.allowed_assignees = Some(BTreeSet::from(["oraclevm/agy".into()]));

        // Fixed card & assignee allowed when confirmed.
        let ok_req = DispatchRequest {
            project_id: ProjectId::parse("phantom").unwrap(),
            task_id: "RV21-POLICY".into(),
            assignee: "oraclevm/agy".into(),
            batch_confirmed: true,
        };
        assert_eq!(
            evaluate_dispatch(&actor, Some(&grant), None, &ok_req, 1_500_000).decision,
            DispatchDecision::Allow
        );

        // Switching mode does not renew expiry or widen allowed tasks/assignees.
        let switched = grant.with_mode(DispatchMode::Automatic).unwrap();
        assert_eq!(switched.expires_at_ms, grant.expires_at_ms);
        assert_eq!(switched.allowed_task_ids, grant.allowed_task_ids);
        assert_eq!(switched.allowed_assignees, grant.allowed_assignees);
        assert!(grant.with_mode(DispatchMode::Unknown).is_err());

        // Appending an unapproved 6th task is denied.
        let extra_task = DispatchRequest {
            task_id: "RV21-EXTRA".into(),
            ..ok_req.clone()
        };
        assert_eq!(
            evaluate_dispatch(&actor, Some(&switched), None, &extra_task, 1_500_000).decision,
            DispatchDecision::Deny {
                reason: PolicyDenyReason::TaskNotInGrantScope
            }
        );

        // Swapping assignee outside allowlist is denied.
        let other_assignee = DispatchRequest {
            assignee: "node3/agy".into(),
            ..ok_req.clone()
        };
        assert_eq!(
            evaluate_dispatch(&actor, Some(&switched), None, &other_assignee, 1_500_000).decision,
            DispatchDecision::Deny {
                reason: PolicyDenyReason::AssigneeNotInGrantScope
            }
        );

        // Expiry refuses dispatch without auto-renewal.
        assert_eq!(
            evaluate_dispatch(&actor, Some(&switched), None, &ok_req, 2_000_000).decision,
            DispatchDecision::Deny {
                reason: PolicyDenyReason::GrantExpired
            }
        );

        // Revocation refuses dispatch immediately.
        let revoked = switched.revoke();
        assert_eq!(
            evaluate_dispatch(&actor, Some(&revoked), None, &ok_req, 1_500_000).decision,
            DispatchDecision::Deny {
                reason: PolicyDenyReason::GrantRevoked
            }
        );
    }
}
