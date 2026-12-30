use super::{
    credentials::{
        now_ms, sha256_hex, DispatchProposalRecord, ProjectDispatchRecord, RegisteredAgentRecord,
        VerifiedAgent,
    },
    mcp::{load_agent_tasks, ProjectedTask},
    peer,
    telemetry::{live_roster_telemetry, merge_live_telemetry},
    Participant,
};
use crate::{
    config::BootstrapDispatch,
    http::auth::{check_workspace_access, is_same_origin, SessionInfo},
    AppState,
};
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    Json,
};
use phantom_room::{
    evaluate_dispatch,
    schedule::{
        now_unix_secs, recommend_assignee_with_context, Availability, EvaluatedTelemetry,
        QuotaStatus, ScheduleContextRequest, TaskScheduleContext,
    },
    DispatchDecision, DispatchMode, DispatchRequest, HubProjectGrant, Kind, Principal,
    RepoPolicyPreferences, Scope,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};

const MAX_SCOPE_ITEMS: usize = 64;
const MAX_GOAL_CHARS: usize = 2000;
const MAX_AUDIT_RETURNED: usize = 25;

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone)]
pub(crate) struct ProjectContext {
    pub project_key: String,
    pub project_id: String,
    pub workspace: PathBuf,
    pub room: String,
}

#[derive(Debug, Clone)]
pub(crate) struct EffectiveProjectPolicy {
    pub ctx: ProjectContext,
    pub record: ProjectDispatchRecord,
    pub stored_mode: DispatchMode,
    pub effective_mode: DispatchMode,
    pub restricted_by_repo: bool,
    pub grant_revision: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub(crate) struct DynamicTaskSpec {
    #[serde(default)]
    pub task_id: Option<String>,
    pub goal: String,
    pub assignee: String,
    pub scope: Vec<String>,
    pub acceptance: Vec<String>,
    #[serde(default)]
    pub verifier: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub forbidden: Vec<String>,
    #[serde(default)]
    pub artifacts: Vec<Value>,
    #[serde(default)]
    pub schedule: Option<TaskScheduleContext>,
    #[serde(default)]
    pub request_id: Option<String>,
    #[serde(default = "default_true")]
    pub notify: bool,
}

#[derive(Debug, Clone)]
pub(crate) enum TaskManageAction {
    Retry {
        task_id: String,
    },
    Reassign {
        task_id: String,
        assignee: Option<String>,
        reason: String,
        force_reopen: bool,
    },
    Cancel {
        task_id: String,
        reason: String,
    },
    Verify {
        task_id: String,
        verdict: String,
        evidence: Vec<String>,
        reason: Option<String>,
    },
}

// ------------------------------------------------------------------ legacy bootstrap grant

pub(super) fn bound_grant(state: &AppState) -> Option<&BootstrapDispatch> {
    let room = &state.config.room;
    let grant = room.bootstrap_dispatch.as_ref()?;
    let lifetime = grant.expires_at_ms.saturating_sub(grant.starts_at_ms);
    (state.room_v2.as_ref()?.room() == grant.room
        && !state.peer_link.is_configured()
        && !room.peer_only
        && grant.registration_id.starts_with("agt_")
        && grant.room == room.name
        && grant.workspace.is_absolute()
        && room.workspace.as_ref() == Some(&grant.workspace)
        && (1..=86_400_000).contains(&lifetime)
        && !grant.tasks.is_empty())
    .then_some(grant)
}

fn project(grant: &BootstrapDispatch) -> String {
    grant
        .project_id
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_else(|| grant.workspace.display().to_string())
}

fn key(grant: &BootstrapDispatch) -> String {
    sha256_hex(
        &json!([
            grant.room,
            project(grant),
            grant.registration_id,
            grant.starts_at_ms
        ])
        .to_string(),
    )
}

fn revision(grant: &BootstrapDispatch, mode: &str) -> String {
    sha256_hex(&json!([grant, mode]).to_string())
}

fn preferences(grant: &BootstrapDispatch) -> Result<Option<RepoPolicyPreferences>, StatusCode> {
    let Some(id) = &grant.project_id else {
        return Ok(None);
    };
    let prefs = repo_dispatch_preferences(&grant.workspace).map_err(|_| StatusCode::FORBIDDEN)?;
    if prefs
        .as_ref()
        .and_then(|p| p.project_id.as_deref())
        .is_some_and(|s| phantom_room::ProjectId::parse(s).as_ref() != Ok(id))
    {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(prefs)
}

fn mode(state: &AppState, grant: &BootstrapDispatch) -> Result<String, StatusCode> {
    let configured = state
        .credentials
        .dispatch_mode(&key(grant))
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .or(state
            .credentials
            .dispatch_mode(&workspace_key(&grant.room, &grant.workspace))
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?)
        .unwrap_or_else(|| "automatic".to_owned());
    if configured == "revoked" {
        return Ok(configured);
    }
    let Ok(prefs) = preferences(grant) else {
        return Ok("manual".to_owned());
    };
    let preferred = prefs.and_then(|p| p.preferred_mode);
    match DispatchMode::parse(&configured).restrict_with(preferred) {
        Ok(DispatchMode::Automatic) => Ok("automatic".into()),
        Ok(DispatchMode::Batch) => Ok("batch".into()),
        _ => Ok("manual".into()),
    }
}

fn coordinator(state: &AppState, grant: &BootstrapDispatch) -> Option<RegisteredAgentRecord> {
    state
        .credentials
        .list_active_registered_agents()
        .ok()?
        .into_iter()
        .find(|a| a.id == grant.registration_id)
}

pub(super) fn active(state: &AppState, grant: &BootstrapDispatch, required: &str) -> bool {
    (grant.starts_at_ms..grant.expires_at_ms).contains(&now_ms())
        && mode(state, grant).is_ok_and(|m| m == required)
        && coordinator(state, grant).is_some()
}

pub(super) async fn create(
    state: &AppState,
    grant: &BootstrapDispatch,
    actor: &Principal,
    owner: &str,
    task_id: &str,
) -> Result<Value, String> {
    let Some(task) = grant.tasks.get(task_id) else {
        return Err("task outside bootstrap grant".into());
    };
    if let Some(project_id) = &grant.project_id {
        let lead = coordinator(state, grant).ok_or("inactive coordinator")?;
        let batch = actor.kind == Kind::Human;
        let policy = HubProjectGrant {
            project_id: project_id.clone(),
            mode: DispatchMode::parse(&mode(state, grant).map_err(|_| "unavailable policy")?),
            coordinator: if batch {
                lead.owner.clone()
            } else {
                lead.agent_id
            },
            expires_at_ms: grant.expires_at_ms as u64,
            revoked: false,
            allowed_task_ids: None,
            allowed_assignees: None,
            granted_by: lead.owner,
        };
        let request = DispatchRequest {
            project_id: project_id.clone(),
            task_id: task_id.into(),
            assignee: task.assignee.clone(),
            batch_confirmed: batch,
        };
        if evaluate_dispatch(actor, Some(&policy), None, &request, now_ms() as u64).decision
            != DispatchDecision::Allow
        {
            return Err("project policy denied dispatch".into());
        }
    }
    let assignee = resolve_assignee(state, owner, &task.assignee)?;
    if assignee == actor.principal_id {
        return Err("dispatcher cannot be assignee".into());
    }
    let Some(service) = &state.room_v2 else {
        return Err("Room v2 unavailable".into());
    };
    let mut command = json!({
        "v":2, "kind":"task.create", "room_id":grant.room, "task_id":task_id,
        "expected_version":0, "request_id":format!("bootstrap:{task_id}"),
        "data":{
            "workspace_id":project(grant), "goal":task.goal, "assignee":assignee,
            "verifier":owner, "scope":task.scope, "acceptance":task.acceptance,
            "depends_on":[], "forbidden":[], "artifacts":[]
        }
    });
    if let Some(ctx) = &task.schedule {
        command["data"]["schedule"] = json!(ctx);
    }
    match service.create_task(actor, command).await {
        Ok(resp) if matches!(resp["result"].as_str(), Some("ok" | "replay")) => Ok(resp),
        Ok(resp) => Err(format!("Room rejected task: {resp}")),
        Err(e) => Err(format!("task dispatch failed: {e}")),
    }
}

// ------------------------------------------------------------------ project-level policy

fn workspace_key(room: &str, workspace: &Path) -> String {
    format!(
        "workspace:{}",
        sha256_hex(&json!([room, workspace]).to_string())
    )
}

pub(crate) fn mode_str(mode: DispatchMode) -> &'static str {
    match mode {
        DispatchMode::Automatic => "automatic",
        DispatchMode::Batch => "batch",
        DispatchMode::Manual | DispatchMode::Unknown => "manual",
    }
}

fn repo_dispatch_preferences(workspace: &Path) -> Result<Option<RepoPolicyPreferences>, String> {
    let path = workspace.join(".phantom/agents.yaml");
    if !path
        .try_exists()
        .map_err(|_| "failed checking repo policy".to_string())?
    {
        return Ok(None);
    }
    let meta = path
        .symlink_metadata()
        .map_err(|_| "failed inspecting repo policy".to_string())?;
    let canon_ws = workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_path_buf());
    if !meta.is_file()
        || meta.len() > 1024 * 1024
        || !path
            .canonicalize()
            .is_ok_and(|p| p.starts_with(&canon_ws))
    {
        return Err("invalid repo policy path".into());
    }
    #[derive(Deserialize)]
    struct RepoAgentsFile {
        #[serde(default)]
        dispatch: Option<Value>,
    }
    let raw =
        std::fs::read_to_string(&path).map_err(|_| "failed reading repo policy".to_string())?;
    let parsed: RepoAgentsFile =
        serde_yaml::from_str(&raw).map_err(|_| "failed parsing repo agents.yaml".to_string())?;
    let Some(dispatch_val) = parsed.dispatch else {
        return Ok(None);
    };
    let json_text = serde_json::to_string(&dispatch_val)
        .map_err(|_| "failed encoding repo dispatch policy".to_string())?;
    phantom_room::parse_repo_policy_strict(&json_text)
        .map(Some)
        .map_err(|e| format!("invalid repo dispatch policy: {e}"))
}

pub(crate) fn project_context(state: &AppState) -> Result<ProjectContext, StatusCode> {
    let room = &state.config.room;
    let path = room
        .workspace
        .as_deref()
        .filter(|p| p.is_absolute() && p.to_str().is_some())
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    if room.bootstrap_dispatch.is_some()
        || state.room_v2.is_none()
        || state.peer_link.is_configured()
        || room.peer_only
    {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    let project_key = workspace_key(&room.name, path);
    let project_id = path.display().to_string();
    Ok(ProjectContext {
        project_key,
        project_id,
        workspace: path.to_path_buf(),
        room: room.name.clone(),
    })
}

pub(crate) fn effective_project_policy(
    state: &AppState,
) -> Result<EffectiveProjectPolicy, StatusCode> {
    let ctx = project_context(state)?;
    let record = state
        .credentials
        .get_project_dispatch(&ctx.project_key)
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let stored_mode = DispatchMode::parse(&record.mode);
    let (effective_mode, restricted_by_repo) = match repo_dispatch_preferences(&ctx.workspace) {
        Ok(Some(prefs)) => match stored_mode.restrict_with(prefs.preferred_mode) {
            Ok(eff) => (eff, eff != stored_mode),
            Err(_) => (DispatchMode::Manual, stored_mode != DispatchMode::Manual),
        },
        Ok(None) => (
            match stored_mode {
                DispatchMode::Unknown => DispatchMode::Manual,
                other => other,
            },
            false,
        ),
        Err(_) => (DispatchMode::Manual, stored_mode != DispatchMode::Manual),
    };
    let grant_revision = format!("proj:{}:{}", record.revision, mode_str(effective_mode));
    Ok(EffectiveProjectPolicy {
        ctx,
        record,
        stored_mode,
        effective_mode,
        restricted_by_repo,
        grant_revision,
    })
}

pub(crate) fn eligible_coordinators(state: &AppState, owner: &str) -> Vec<String> {
    let mut ids = BTreeSet::new();
    for eph in state.credentials.list_ephemeral_agents() {
        if eph.owner == owner {
            ids.insert(eph.agent_id);
        }
    }
    if let Ok(registered) = state.credentials.list_active_registered_agents() {
        for rec in registered {
            if rec.owner == owner {
                ids.insert(rec.agent_id);
            }
        }
    }
    ids.into_iter().collect()
}

pub(crate) fn can_agent_dispatch(
    state: &AppState,
    agent: &VerifiedAgent,
) -> Result<EffectiveProjectPolicy, String> {
    if state.config.room.bootstrap_dispatch.is_some() {
        return Err("bootstrap dispatch grant is active".into());
    }
    if !state.credentials.is_active_admin_username(&agent.owner) {
        return Err("only Hub admin-owned agents may dispatch project tasks".into());
    }
    let policy =
        effective_project_policy(state).map_err(|_| "Room v2 project policy is unavailable")?;
    let pinned = policy.record.coordinator.trim();
    if !pinned.is_empty() && agent.agent_id != pinned && agent.id != pinned {
        return Err(format!(
            "agent {} is not the configured project coordinator ({pinned})",
            agent.agent_id
        ));
    }
    Ok(policy)
}

pub(crate) fn resolve_assignee(
    state: &AppState,
    owner: &str,
    raw_assignee: &str,
) -> Result<String, String> {
    let trimmed = raw_assignee.trim().trim_start_matches('@');
    if trimmed.is_empty() {
        return Err("assignee must not be empty".into());
    }
    if let Some((peer, name)) = trimmed.split_once('/') {
        if peer == state.rooms.local_peer() {
            let local = state.credentials.list_ephemeral_agents();
            let mut matches = local.iter().filter(|a| a.name == name && a.owner == owner);
            if let Some(worker) = matches.next() {
                if matches.next().is_some() {
                    return Err(format!("ambiguous local worker {trimmed}"));
                }
                return Ok(worker.agent_id.clone());
            }
            if let Ok(reg) = state.credentials.list_active_registered_agents() {
                if let Some(worker) = reg.into_iter().find(|a| a.owner == owner && a.name == name) {
                    return Ok(worker.agent_id);
                }
            }
            return Err(format!("local worker {trimmed} is not running"));
        }
        return Ok(trimmed.to_string());
    }
    let local = state.credentials.list_ephemeral_agents();
    let mut matches = local.iter().filter(|a| a.name == trimmed && a.owner == owner);
    if let Some(worker) = matches.next() {
        if matches.next().is_some() {
            return Err(format!("ambiguous local worker {trimmed}"));
        }
        return Ok(worker.agent_id.clone());
    }
    if let Ok(reg) = state.credentials.list_active_registered_agents() {
        if let Some(worker) = reg
            .into_iter()
            .find(|a| a.owner == owner && a.name == trimmed)
        {
            return Ok(worker.agent_id);
        }
    }
    Err(format!(
        "unknown assignee {trimmed:?}; use <peer>/<agent> or <owner>/<agent>"
    ))
}

fn mention_target_for_assignee(state: &AppState, assignee: &str) -> String {
    if let Some(eph) = state
        .credentials
        .list_ephemeral_agents()
        .into_iter()
        .find(|e| e.agent_id == assignee)
    {
        return format!("{}/{}", state.rooms.local_peer(), eph.name);
    }
    assignee.to_string()
}

fn clip_single_line(text: &str, max_chars: usize) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    for (idx, ch) in flat.chars().enumerate() {
        if idx >= max_chars {
            out.push_str("...");
            break;
        }
        out.push(ch);
    }
    out
}

pub(crate) fn notify_assignee(
    state: &Arc<AppState>,
    from_actor: &str,
    assignee: &str,
    task_id: &str,
    action_label: &str,
    summary: &str,
) -> bool {
    let mention = mention_target_for_assignee(state, assignee);
    let snippet = clip_single_line(summary, 220);
    let text = format!(
        "@{mention} [Task {task_id}] {action_label}: {snippet} (run room tasks to claim and report progress)"
    );
    let from = match from_actor.split_once('/') {
        Some((owner_or_peer, name)) => Participant::agent(owner_or_peer, name),
        None => Participant::human(from_actor),
    };
    let online = state.online_room_agents();
    match state
        .rooms
        .post_with_online(from, text, Vec::new(), &online)
    {
        Ok(Some(msg)) => {
            peer::fanout(state, &msg);
            true
        }
        Ok(None) => true,
        Err(err) => {
            log::warn!("notify assignee {assignee} for {task_id} failed: {err:?}");
            false
        }
    }
}

fn random_hex(bytes_len: usize) -> String {
    let mut buf = vec![0u8; bytes_len];
    getrandom::fill(&mut buf).expect("system RNG unavailable");
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

fn validate_task_id(raw: Option<&str>) -> Result<String, String> {
    let Some(id) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(format!("T-{}", random_hex(4)));
    };
    if id.len() > 64
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        || id.starts_with('.')
        || id.contains("..")
    {
        return Err(format!(
            "invalid task_id {id:?}; use 1..=64 ASCII letters, digits, '-', '_', '.'"
        ));
    }
    Ok(id.to_string())
}

fn validate_string_list(items: &[String], field: &str) -> Result<Vec<String>, String> {
    let cleaned: Vec<String> = items
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if cleaned.is_empty() {
        return Err(format!("{field} must contain at least one non-empty item"));
    }
    if cleaned.len() > MAX_SCOPE_ITEMS {
        return Err(format!("{field} exceeds max {MAX_SCOPE_ITEMS} items"));
    }
    Ok(cleaned)
}

async fn merged_executor_telemetry(state: &Arc<AppState>) -> Vec<EvaluatedTelemetry> {
    let now = now_unix_secs();
    let mut roster = live_roster_telemetry(state).await;
    let persisted = match &state.room_v2 {
        Some(svc) => svc.list_telemetry(now).await.unwrap_or_default(),
        None => Vec::new(),
    };
    let existing_ids: BTreeSet<String> = roster
        .iter()
        .map(|e| e.principal_id.clone())
        .chain(persisted.iter().map(|e| e.principal_id.clone()))
        .collect();
    if let Ok(registered) = state.credentials.list_active_registered_agents() {
        let now_iso = phantom_room::schedule::format_unix_rfc3339(now);
        for reg in registered {
            if !existing_ids.contains(&reg.agent_id) {
                roster.push(EvaluatedTelemetry {
                    principal_id: reg.agent_id,
                    peer: reg.owner,
                    availability: if reg.last_seen_at.is_some() {
                        Availability::Online
                    } else {
                        Availability::Unknown
                    },
                    quota: QuotaStatus::Unknown,
                    remaining_pct: None,
                    reset_at: None,
                    source: "registered_agent".into(),
                    observed_at: now_iso.clone(),
                    ttl_secs: phantom_room::schedule::DEFAULT_TTL_SECS,
                    active_tasks: 0,
                    stale: false,
                });
            }
        }
    }
    merge_live_telemetry(persisted, roster)
}

struct AutoSelectContext<'a> {
    owner: &'a str,
    actor_id: &'a str,
    project_id: &'a str,
    task_id: &'a str,
    verifier: &'a str,
}

async fn select_auto_executor(
    state: &Arc<AppState>,
    sel: AutoSelectContext<'_>,
    schedule_ctx: Option<&TaskScheduleContext>,
    exclude_ids: &BTreeSet<String>,
) -> Result<(String, String), String> {
    let telemetry = merged_executor_telemetry(state).await;
    let mut ctx = schedule_ctx.cloned().unwrap_or_default();
    if ctx.project_id.is_none() {
        ctx.project_id = Some(sel.project_id.to_string());
    }
    let mut participants = exclude_ids.clone();
    participants.insert(sel.actor_id.to_string());
    let req = ScheduleContextRequest {
        task_id: sel.task_id,
        stage: "open",
        delivery_state: "registered",
        current_assignee: "",
        verifier: Some(sel.verifier),
        participants: &participants,
        context: &ctx,
        profiles: &state.config.room.schedule_profiles,
    };
    let rec = recommend_assignee_with_context(&req, &telemetry);
    for cand in rec.candidates {
        if cand.principal_id == sel.actor_id
            || cand.principal_id == sel.verifier
            || exclude_ids.contains(&cand.principal_id)
        {
            continue;
        }
        if let Ok(resolved) = resolve_assignee(state, sel.owner, &cand.principal_id) {
            if resolved != sel.actor_id
                && resolved != sel.verifier
                && !exclude_ids.contains(&resolved)
            {
                return Ok((
                    resolved,
                    format!("Auto-selected: {} ({})", cand.principal_id, cand.reason),
                ));
            }
        }
    }
    Err("no healthy online executor available for automatic selection".into())
}

pub(crate) async fn list_executors_with_telemetry(
    state: &Arc<AppState>,
    owner: &str,
    task_id: Option<&str>,
) -> Result<Value, String> {
    let policy = effective_project_policy(state).ok();
    let telemetry = merged_executor_telemetry(state).await;
    let mut roles: BTreeMap<String, String> = BTreeMap::new();
    let local_peer = state.rooms.local_peer();
    if let Some(ws) = state.config.room.workspace.as_deref() {
        if let Ok(local_agents) = crate::agents::registry::load(ws) {
            for a in local_agents {
                roles.insert(format!("{owner}/{}", a.name), a.role.clone());
                roles.insert(format!("{local_peer}/{}", a.name), a.role);
            }
        }
    }
    if let Ok(registered) = state.credentials.list_active_registered_agents() {
        for r in registered {
            if !r.role.trim().is_empty() {
                roles.insert(r.agent_id, r.role);
            }
        }
    }
    for (peer_name, agent) in state.rooms.remote_agents() {
        if !agent.role.trim().is_empty() {
            roles.insert(format!("{peer_name}/{}", agent.name), agent.role);
        }
    }
    let executors: Vec<Value> = telemetry
        .iter()
        .map(|t| {
            json!({
                "principal_id": t.principal_id,
                "peer": t.peer,
                "role": roles.get(&t.principal_id).cloned().unwrap_or_default(),
                "availability": t.availability,
                "quota": t.quota,
                "remaining_pct": t.remaining_pct,
                "active_tasks": t.active_tasks,
                "stale": t.stale,
                "source": t.source,
            })
        })
        .collect();
    let recommendation = if let (Some(tid), Some(svc)) = (task_id, &state.room_v2) {
        let principal = human_admin_principal(owner);
        let roster = live_roster_telemetry(state).await;
        svc.recommend_schedule(&principal, tid.to_string(), roster, now_unix_secs())
            .await
            .ok()
    } else {
        None
    };
    Ok(json!({
        "room": state.rooms.title(),
        "project_id": policy.as_ref().map(|p| p.ctx.project_id.clone()),
        "mode": policy.as_ref().map(|p| mode_str(p.effective_mode)).unwrap_or("manual"),
        "stored_mode": policy.as_ref().map(|p| mode_str(p.stored_mode)).unwrap_or("manual"),
        "executors": executors,
        "recommendation": recommendation,
    }))
}

pub(crate) async fn dispatch_or_stage_task(
    state: &Arc<AppState>,
    actor: &Principal,
    owner: &str,
    spec: DynamicTaskSpec,
) -> Result<Value, String> {
    let _lock = state.credentials.dispatch_lock.lock().await;
    let policy = effective_project_policy(state)
        .map_err(|_| "Room v2 project policy is unavailable on this server")?;
    let effective = policy.effective_mode;
    if matches!(effective, DispatchMode::Manual | DispatchMode::Unknown) {
        return Err(
            "dispatch policy is Manual; switch to Batch Confirm or Automatic in Settings or Room Policy to enable agent dispatch"
                .into(),
        );
    }

    let task_id = validate_task_id(spec.task_id.as_deref())?;
    let goal = spec.goal.trim().to_string();
    if goal.is_empty() || goal.len() > MAX_GOAL_CHARS {
        return Err(format!("goal must be 1..={MAX_GOAL_CHARS} characters"));
    }
    let scope = validate_string_list(&spec.scope, "scope")?;
    let acceptance = validate_string_list(&spec.acceptance, "acceptance")?;
    let verifier = spec
        .verifier
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(owner)
        .to_string();

    let (assignee, auto_reason) = if spec.assignee.trim().eq_ignore_ascii_case("auto") {
        let exclude = BTreeSet::new();
        let (picked, why) = select_auto_executor(
            state,
            AutoSelectContext {
                owner,
                actor_id: &actor.principal_id,
                project_id: &policy.ctx.project_id,
                task_id: &task_id,
                verifier: &verifier,
            },
            spec.schedule.as_ref(),
            &exclude,
        )
        .await?;
        (picked, Some(why))
    } else {
        (resolve_assignee(state, owner, &spec.assignee)?, None)
    };

    if assignee == verifier {
        return Err(format!(
            "verifier ({verifier}) must be different from assignee ({assignee})"
        ));
    }
    if actor.kind != Kind::Human && assignee == actor.principal_id {
        return Err("dispatcher cannot assign a task to itself".into());
    }

    let reason = spec
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or(auto_reason)
        .unwrap_or_else(|| format!("Dispatched by {}", actor.principal_id));

    if effective == DispatchMode::Batch {
        let proposal = DispatchProposalRecord {
            id: format!("prop_{}", random_hex(6)),
            project_key: policy.ctx.project_key.clone(),
            task_id: task_id.clone(),
            proposer: actor.principal_id.clone(),
            goal: goal.clone(),
            assignee: assignee.clone(),
            verifier: verifier.clone(),
            scope,
            acceptance,
            depends_on: spec.depends_on,
            forbidden: spec.forbidden,
            artifacts: spec.artifacts,
            schedule: spec.schedule.and_then(|s| serde_json::to_value(s).ok()),
            reason: reason.clone(),
            status: "pending".into(),
            created_at: now_ms(),
            decided_at: None,
            decided_by: None,
        };
        let (stored, created) = state.credentials.stage_dispatch_proposal(&proposal)?;
        if created {
            let _ = state.credentials.record_dispatch_audit(
                &policy.ctx.project_key,
                &actor.principal_id,
                "proposal.staged",
                Some(&stored.task_id),
                &json!({"assignee": stored.assignee, "reason": stored.reason}),
            );
        }
        return Ok(json!({
            "result": if created { "staged" } else { "already_staged" },
            "mode": "batch",
            "status": stored.status,
            "task_id": stored.task_id,
            "assignee": stored.assignee,
            "verifier": stored.verifier,
            "reason": stored.reason,
        }));
    }

    let Some(service) = &state.room_v2 else {
        return Err("Room v2 unavailable".into());
    };
    let request_id = spec
        .request_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("dispatch:{task_id}"));
    let mut command = json!({
        "v": 2,
        "kind": "task.create",
        "room_id": policy.ctx.room,
        "task_id": task_id,
        "expected_version": 0,
        "request_id": request_id,
        "data": {
            "workspace_id": policy.ctx.project_id,
            "goal": goal,
            "assignee": assignee,
            "verifier": verifier,
            "scope": scope,
            "acceptance": acceptance,
            "depends_on": spec.depends_on,
            "forbidden": spec.forbidden,
            "artifacts": spec.artifacts,
        }
    });
    if let Some(ctx) = &spec.schedule {
        command["data"]["schedule"] = json!(ctx);
    }
    let resp = service
        .create_task(actor, command)
        .await
        .map_err(|e| format!("task dispatch failed: {e}"))?;
    let outcome = resp["result"].as_str().unwrap_or("error");
    if !matches!(outcome, "ok" | "replay") {
        return Err(format!("Room rejected task: {resp}"));
    }
    let notified = if outcome == "ok" && spec.notify {
        notify_assignee(
            state,
            &actor.principal_id,
            &assignee,
            &task_id,
            "Assigned",
            &goal,
        )
    } else {
        false
    };
    if outcome == "ok" {
        let _ = state.credentials.record_dispatch_audit(
            &policy.ctx.project_key,
            &actor.principal_id,
            "task.dispatched",
            Some(&task_id),
            &json!({"assignee": assignee, "verifier": verifier, "reason": reason, "notified": notified}),
        );
    }
    let delivery_id = match resp
        .get("delivery_id")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
    {
        Some(id) => Some(id),
        None => load_project_task_events(service, &human_admin_principal(owner), &task_id)
            .await
            .ok()
            .and_then(|(t, _)| t.and_then(|p| p.delivery_id)),
    };
    Ok(json!({
        "result": outcome,
        "mode": "automatic",
        "task_id": task_id,
        "assignee": assignee,
        "verifier": verifier,
        "version": resp["version"],
        "delivery_id": delivery_id,
        "reason": reason,
        "notified": notified,
    }))
}

async fn load_project_task_events(
    service: &Arc<phantom_room::Service>,
    reader: &Principal,
    task_id: &str,
) -> Result<(Option<ProjectedTask>, Vec<Value>), String> {
    let mut all_events = Vec::new();
    let mut cursor = 0;
    for _ in 0..64 {
        let (batch, next) = service
            .sync_events(reader, cursor)
            .await
            .map_err(|e| format!("room v2 sync failed: {e}"))?;
        all_events.extend(batch);
        if next == cursor {
            break;
        }
        cursor = next;
    }
    let task_events: Vec<Value> = all_events
        .iter()
        .filter(|e| e.get("task_id").and_then(Value::as_str) == Some(task_id))
        .cloned()
        .collect();
    let projected = super::mcp::project_tasks(&task_events).into_iter().next();
    Ok((projected, task_events))
}

fn actor_participated_in_task(actor_id: &str, task: &ProjectedTask, events: &[Value]) -> bool {
    if task.assignee.as_deref() == Some(actor_id) {
        return true;
    }
    for ev in events {
        let kind = ev.get("kind").and_then(Value::as_str).unwrap_or_default();
        if ev.pointer("/data/assignee").and_then(Value::as_str) == Some(actor_id) {
            return true;
        }
        if matches!(
            kind,
            "peer_stored"
                | "injected"
                | "acked"
                | "started"
                | "submitted"
                | "artifact_verified"
                | "artifact_failed"
                | "shard.reported"
        ) && ev.get("actor_id").and_then(Value::as_str) == Some(actor_id)
        {
            return true;
        }
    }
    false
}

pub(crate) async fn manage_dispatched_task(
    state: &Arc<AppState>,
    actor: &Principal,
    owner: &str,
    action: TaskManageAction,
) -> Result<Value, String> {
    let _lock = state.credentials.dispatch_lock.lock().await;
    let policy = effective_project_policy(state)
        .map_err(|_| "Room v2 project policy is unavailable on this server")?;
    let is_human = actor.kind == Kind::Human;
    let effective = policy.effective_mode;

    if !is_human {
        match &action {
            TaskManageAction::Cancel { .. } => {
                if !matches!(effective, DispatchMode::Automatic | DispatchMode::Batch) {
                    return Err("dispatch policy is Manual; agent task management is paused".into());
                }
            }
            TaskManageAction::Retry { .. }
            | TaskManageAction::Reassign { .. }
            | TaskManageAction::Verify { .. } => {
                if effective != DispatchMode::Automatic {
                    return Err(
                        "Automatic dispatch policy is required for agent retry, reassign, or verification"
                            .into(),
                    );
                }
            }
        }
    }

    let Some(service) = &state.room_v2 else {
        return Err("Room v2 unavailable".into());
    };
    let reader = human_admin_principal(owner);

    match action {
        TaskManageAction::Cancel { task_id, reason } => {
            let reason = reason.trim();
            if reason.is_empty() {
                return Err("cancel requires a non-empty reason".into());
            }
            if state
                .credentials
                .set_proposal_status(&policy.ctx.project_key, &task_id, "discarded", &actor.principal_id)?
            {
                let _ = state.credentials.record_dispatch_audit(
                    &policy.ctx.project_key,
                    &actor.principal_id,
                    "proposal.discarded",
                    Some(&task_id),
                    &json!({"reason": reason}),
                );
                return Ok(json!({"result": "discarded", "task_id": task_id}));
            }
            let (Some(task), _) = load_project_task_events(service, &reader, &task_id).await? else {
                return Err(format!("task {task_id:?} not found"));
            };
            if task.workspace_id.as_deref() != Some(policy.ctx.project_id.as_str()) {
                return Err("task belongs to a different project".into());
            }
            let writer = if task.creator.as_deref() == Some(actor.principal_id.as_str()) {
                actor.clone()
            } else {
                human_admin_principal(owner)
            };
            let cmd = json!({
                "v": 2,
                "kind": "task.cancel",
                "room_id": policy.ctx.room,
                "task_id": task_id,
                "expected_version": task.version,
                "request_id": format!("cancel:{}:{}", task_id, random_hex(4)),
                "data": { "reason": reason }
            });
            let resp = service
                .apply_write(&writer, cmd, false)
                .await
                .map_err(|e| format!("cancel failed: {e}"))?;
            if resp["result"] != "ok" {
                return Err(format!("Room rejected cancel: {resp}"));
            }
            let _ = state.credentials.record_dispatch_audit(
                &policy.ctx.project_key,
                &actor.principal_id,
                "task.cancelled",
                Some(&task_id),
                &json!({"reason": reason}),
            );
            Ok(json!({
                "result": "ok",
                "action": "cancel",
                "task_id": task_id,
                "version": resp["version"],
            }))
        }
        TaskManageAction::Retry { task_id } => {
            let (Some(task), _) = load_project_task_events(service, &reader, &task_id).await? else {
                return Err(format!("task {task_id:?} not found"));
            };
            if task.workspace_id.as_deref() != Some(policy.ctx.project_id.as_str()) {
                return Err("task belongs to a different project".into());
            }
            let Some(delivery_id) = task.delivery_id.as_deref() else {
                return Err("task has no active delivery to retry".into());
            };
            let writer = if task.creator.as_deref() == Some(actor.principal_id.as_str()) {
                actor.clone()
            } else {
                human_admin_principal(owner)
            };
            let cmd = json!({
                "v": 2,
                "kind": "delivery.retry",
                "room_id": policy.ctx.room,
                "task_id": task_id,
                "expected_version": task.version,
                "request_id": format!("retry:{}:{}", task_id, random_hex(4)),
                "data": { "delivery_id": delivery_id }
            });
            let resp = service
                .apply_write(&writer, cmd, false)
                .await
                .map_err(|e| format!("retry failed: {e}"))?;
            if resp["result"] != "ok" {
                return Err(format!("Room rejected retry: {resp}"));
            }
            let notified = task.assignee.as_deref().is_some_and(|a| {
                notify_assignee(
                    state,
                    &actor.principal_id,
                    a,
                    &task_id,
                    "Retry",
                    task.goal.as_deref().unwrap_or("Please claim and proceed"),
                )
            });
            let _ = state.credentials.record_dispatch_audit(
                &policy.ctx.project_key,
                &actor.principal_id,
                "task.retried",
                Some(&task_id),
                &json!({"assignee": task.assignee, "notified": notified}),
            );
            Ok(json!({
                "result": "ok",
                "action": "retry",
                "task_id": task_id,
                "version": resp["version"],
                "notified": notified,
            }))
        }
        TaskManageAction::Reassign {
            task_id,
            assignee,
            reason,
            force_reopen,
        } => {
            let reason = reason.trim();
            if reason.is_empty() {
                return Err("reassign requires a non-empty reason".into());
            }
            let (Some(task), events) = load_project_task_events(service, &reader, &task_id).await?
            else {
                return Err(format!("task {task_id:?} not found"));
            };
            if task.workspace_id.as_deref() != Some(policy.ctx.project_id.as_str()) {
                return Err("task belongs to a different project".into());
            }
            if matches!(task.stage.as_str(), "done" | "cancelled") {
                return Err(format!("cannot reassign closed task (stage={})", task.stage));
            }
            let verifier = task.verifier.as_deref().unwrap_or(owner);
            let mut exclude = BTreeSet::new();
            if let Some(curr) = &task.assignee {
                exclude.insert(curr.clone());
            }
            let next_assignee = match assignee
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
            {
                Some(explicit) => resolve_assignee(state, owner, explicit)?,
                None => {
                    let (picked, _) = select_auto_executor(
                        state,
                        AutoSelectContext {
                            owner,
                            actor_id: &actor.principal_id,
                            project_id: &policy.ctx.project_id,
                            task_id: &task_id,
                            verifier,
                        },
                        None,
                        &exclude,
                    )
                    .await?;
                    picked
                }
            };
            if next_assignee == verifier {
                return Err(format!(
                    "new assignee ({next_assignee}) cannot equal verifier ({verifier})"
                ));
            }
            if !is_human && next_assignee == actor.principal_id {
                return Err("dispatcher cannot reassign task to itself".into());
            }
            let writer = if task.creator.as_deref() == Some(actor.principal_id.as_str()) {
                actor.clone()
            } else {
                human_admin_principal(owner)
            };

            if task.stage == "open" && task.delivery == "registered" {
                let cmd = json!({
                    "v": 2,
                    "kind": "task.reassign",
                    "room_id": policy.ctx.room,
                    "task_id": task_id,
                    "expected_version": task.version,
                    "request_id": format!("reassign:{}:{}", task_id, random_hex(4)),
                    "data": { "assignee": next_assignee, "reason": reason }
                });
                let resp = service
                    .apply_write(&writer, cmd, false)
                    .await
                    .map_err(|e| format!("reassign failed: {e}"))?;
                if resp["result"] != "ok" {
                    return Err(format!("Room rejected reassign: {resp}"));
                }
                let notified = notify_assignee(
                    state,
                    &actor.principal_id,
                    &next_assignee,
                    &task_id,
                    "Reassigned",
                    task.goal.as_deref().unwrap_or(reason),
                );
                let _ = state.credentials.record_dispatch_audit(
                    &policy.ctx.project_key,
                    &actor.principal_id,
                    "task.reassigned",
                    Some(&task_id),
                    &json!({"from": task.assignee, "to": next_assignee, "reason": reason, "notified": notified}),
                );
                let fresh_delivery_id = resp
                    .get("delivery_id")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                let fresh_delivery_id = match fresh_delivery_id {
                    Some(id) => Some(id),
                    None => load_project_task_events(service, &reader, &task_id)
                        .await
                        .ok()
                        .and_then(|(t, _)| t.and_then(|p| p.delivery_id)),
                };
                return Ok(json!({
                    "result": "ok",
                    "action": "reassign",
                    "task_id": task_id,
                    "assignee": next_assignee,
                    "version": resp["version"],
                    "delivery_id": fresh_delivery_id,
                    "notified": notified,
                }));
            }

            if !force_reopen {
                return Err(format!(
                    "task {task_id} is in stage={} delivery={}; pass force_reopen=true to cancel and reopen on {next_assignee}",
                    task.stage, task.delivery
                ));
            }

            let cancel_cmd = json!({
                "v": 2,
                "kind": "task.cancel",
                "room_id": policy.ctx.room,
                "task_id": task_id,
                "expected_version": task.version,
                "request_id": format!("recover-cancel:{}:{}", task_id, random_hex(4)),
                "data": { "reason": format!("Reassigned to {next_assignee}: {reason}") }
            });
            let cancel_resp = service
                .apply_write(&writer, cancel_cmd, false)
                .await
                .map_err(|e| format!("recovery cancel failed: {e}"))?;
            if cancel_resp["result"] != "ok" {
                return Err(format!("Room rejected recovery cancel: {cancel_resp}"));
            }

            let created_data = events
                .iter()
                .find(|e| e.get("kind").and_then(Value::as_str) == Some("task.created"))
                .and_then(|e| e.get("data"));
            let new_task_id = format!(
                "{}-r{}",
                task_id.chars().take(52).collect::<String>(),
                random_hex(3)
            );
            let scope: Vec<Value> = if task.scope.is_empty() {
                vec![json!(".")]
            } else {
                task.scope.clone()
            };
            let acceptance: Vec<Value> = if task.acceptance.is_empty() {
                vec![json!("Complete original task acceptance criteria")]
            } else {
                task.acceptance.clone()
            };
            let depends_on = created_data
                .and_then(|d| d.get("depends_on"))
                .cloned()
                .unwrap_or_else(|| json!([]));
            let forbidden = created_data
                .and_then(|d| d.get("forbidden"))
                .cloned()
                .unwrap_or_else(|| json!([]));
            let artifacts = created_data
                .and_then(|d| d.get("artifacts"))
                .cloned()
                .unwrap_or_else(|| json!([]));
            let goal = task
                .goal
                .clone()
                .unwrap_or_else(|| format!("Recovered from {task_id}"));
            let reopen_cmd = json!({
                "v": 2,
                "kind": "task.create",
                "room_id": policy.ctx.room,
                "task_id": new_task_id,
                "expected_version": 0,
                "request_id": format!("recover:{new_task_id}"),
                "data": {
                    "workspace_id": policy.ctx.project_id,
                    "goal": goal,
                    "assignee": next_assignee,
                    "verifier": verifier,
                    "scope": scope,
                    "acceptance": acceptance,
                    "depends_on": depends_on,
                    "forbidden": forbidden,
                    "artifacts": artifacts,
                }
            });
            let reopen_resp = service
                .create_task(actor, reopen_cmd)
                .await
                .map_err(|e| format!("recovery reopen failed: {e}"))?;
            if reopen_resp["result"] != "ok" {
                return Err(format!("Room rejected recovery task: {reopen_resp}"));
            }
            let notified = notify_assignee(
                state,
                &actor.principal_id,
                &next_assignee,
                &new_task_id,
                "Reassigned (recovered)",
                &goal,
            );
            let _ = state.credentials.record_dispatch_audit(
                &policy.ctx.project_key,
                &actor.principal_id,
                "task.recovered",
                Some(&new_task_id),
                &json!({"replaced_task_id": task_id, "from": task.assignee, "to": next_assignee, "reason": reason, "notified": notified}),
            );
            let fresh_delivery_id = reopen_resp
                .get("delivery_id")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let fresh_delivery_id = match fresh_delivery_id {
                Some(id) => Some(id),
                None => load_project_task_events(service, &reader, &new_task_id)
                    .await
                    .ok()
                    .and_then(|(t, _)| t.and_then(|p| p.delivery_id)),
            };
            Ok(json!({
                "result": "reopened",
                "action": "reassign",
                "cancelled_task_id": task_id,
                "task_id": new_task_id,
                "assignee": next_assignee,
                "version": reopen_resp["version"],
                "delivery_id": fresh_delivery_id,
                "notified": notified,
            }))
        }
        TaskManageAction::Verify {
            task_id,
            verdict,
            evidence,
            reason,
        } => {
            let verdict = verdict.trim().to_ascii_lowercase();
            if !matches!(verdict.as_str(), "accept" | "return") {
                return Err("verdict must be \"accept\" or \"return\"".into());
            }
            let cleaned_evidence = validate_string_list(&evidence, "evidence")?;
            let return_reason = reason
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            if verdict == "return" && return_reason.is_none() {
                return Err("return verdict requires a non-empty reason".into());
            }
            let (Some(task), events) = load_project_task_events(service, &reader, &task_id).await?
            else {
                return Err(format!("task {task_id:?} not found"));
            };
            if task.workspace_id.as_deref() != Some(policy.ctx.project_id.as_str()) {
                return Err("task belongs to a different project".into());
            }
            if actor_participated_in_task(&actor.principal_id, &task, &events) {
                return Err("an executor cannot verify a task it participated in".into());
            }
            let verifier_id = task.verifier.as_deref().unwrap_or(owner);
            if !is_human && verifier_id != owner && verifier_id != actor.principal_id {
                return Err("coordinator cannot verify a task owned by another verifier".into());
            }
            let tagged_evidence: Vec<String> = if is_human {
                cleaned_evidence
            } else {
                let mut out = vec![format!("Verified in Automatic mode by {}", actor.principal_id)];
                out.extend(cleaned_evidence);
                out
            };
            let verifier_principal = Principal {
                principal_id: verifier_id.to_string(),
                kind: Kind::Human,
                scopes: vec![Scope::Verify],
            };
            let mut data = json!({
                "verdict": verdict,
                "evidence": tagged_evidence,
            });
            if let Some(ref why) = return_reason {
                data["reason"] = json!(why);
            }
            let cmd = json!({
                "v": 2,
                "kind": "task.verify",
                "room_id": policy.ctx.room,
                "task_id": task_id,
                "expected_version": task.version,
                "request_id": format!("verify:{}:{}", task_id, random_hex(4)),
                "data": data,
            });
            let resp = service
                .apply_write(&verifier_principal, cmd, false)
                .await
                .map_err(|e| format!("verify failed: {e}"))?;
            if resp["result"] != "ok" {
                return Err(format!("Room rejected verify: {resp}"));
            }
            let notified = if verdict == "return" {
                task.assignee.as_deref().is_some_and(|a| {
                    notify_assignee(
                        state,
                        &actor.principal_id,
                        a,
                        &task_id,
                        "Returned",
                        return_reason.as_deref().unwrap_or("Fixes requested"),
                    )
                })
            } else {
                false
            };
            let _ = state.credentials.record_dispatch_audit(
                &policy.ctx.project_key,
                &actor.principal_id,
                "task.verified",
                Some(&task_id),
                &json!({"verdict": verdict, "reason": return_reason, "notified": notified}),
            );
            Ok(json!({
                "result": "ok",
                "action": "verify",
                "verdict": verdict,
                "task_id": task_id,
                "version": resp["version"],
                "notified": notified,
            }))
        }
    }
}

// ------------------------------------------------------------------ HTTP admin policy API

fn admin(state: &AppState, headers: &HeaderMap) -> Result<SessionInfo, StatusCode> {
    let session = check_workspace_access(state, headers)?;
    if !session.role.is_admin()
        || !matches!(state.config.auth, crate::config::Auth::Password { .. })
    {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(session)
}

pub(crate) fn human_admin_principal(username: &str) -> Principal {
    Principal {
        principal_id: username.to_string(),
        kind: Kind::Human,
        scopes: vec![Scope::Chat, Scope::Write, Scope::Verify, Scope::Approve],
    }
}

fn human(session: &SessionInfo) -> Principal {
    human_admin_principal(&session.username)
}

fn json_strings(values: &[Value]) -> Vec<String> {
    values
        .iter()
        .filter_map(|v| v.as_str().map(ToOwned::to_owned))
        .collect()
}

fn proposal_actor_principal(state: &AppState, proposer: &str, session: &SessionInfo) -> Principal {
    if proposer != session.username && !proposer.trim().is_empty() {
        let is_eph = state
            .credentials
            .list_ephemeral_agents()
            .into_iter()
            .any(|e| e.agent_id == proposer && e.owner == session.username);
        let is_reg = !is_eph
            && state
                .credentials
                .list_active_registered_agents()
                .ok()
                .is_some_and(|list| {
                    list.into_iter()
                        .any(|r| r.agent_id == proposer && r.owner == session.username)
                });
        if is_eph || is_reg {
            return Principal {
                principal_id: proposer.to_string(),
                kind: if is_eph && super::inbox::enabled() {
                    Kind::Agent
                } else {
                    Kind::ExternalBot
                },
                scopes: vec![Scope::Write],
            };
        }
    }
    human(session)
}

pub async fn get_policy(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    let session = admin(&state, &headers)?;
    if let Some(grant) = bound_grant(&state) {
        let lead = coordinator(&state, grant);
        if lead.as_ref().is_some_and(|a| a.owner != session.username) {
            return Err(StatusCode::FORBIDDEN);
        }
        let mode = mode(&state, grant)?;
        let (existing, _, _) = load_agent_tasks(
            state
                .room_v2
                .as_ref()
                .ok_or(StatusCode::SERVICE_UNAVAILABLE)?,
            &human(&session),
            0,
        )
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        let project_id = project(grant);
        let tasks: Vec<_> = grant
            .tasks
            .iter()
            .map(|(id, t)| {
                let found = existing.iter().find(|task| {
                    task.task_id == *id && task.workspace_id.as_deref() == Some(&project_id)
                });
                json!({
                    "task_id": id, "goal": t.goal, "assignee": t.assignee, "scope": t.scope,
                    "acceptance": t.acceptance, "reason": "Hub approved fixed card",
                    "status": if found.is_some() { "dispatched" } else { "pending" },
                    "stage": found.map(|t| &t.stage), "delivery": found.map(|t| &t.delivery)
                })
            })
            .collect();
        return Ok(Json(json!({
            "configured": true,
            "grant_type": "bootstrap",
            "project_id": project_id,
            "mode": if mode == "revoked" { "manual" } else { &mode },
            "effective_mode": if mode == "revoked" { "manual" } else { &mode },
            "coordinator": lead.as_ref().map(|a| a.agent_id.as_str()).unwrap_or_default(),
            "tasks": tasks,
            "expires_at_ms": grant.expires_at_ms,
            "starts_at_ms": grant.starts_at_ms,
            "revoked": mode == "revoked" || lead.is_none(),
            "grant_revision": revision(grant, &mode)
        })));
    }

    let policy = effective_project_policy(&state)?;
    let service = state
        .room_v2
        .as_ref()
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let (existing, _, _) = load_agent_tasks(service, &human(&session), 0)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let proposals = state
        .credentials
        .list_dispatch_proposals(&policy.ctx.project_key)
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let reason_by_task: BTreeMap<String, String> = proposals
        .iter()
        .map(|p| (p.task_id.clone(), p.reason.clone()))
        .collect();

    let mut seen_ids = BTreeSet::new();
    let mut tasks = Vec::new();
    for p in &proposals {
        if p.status != "pending" {
            continue;
        }
        seen_ids.insert(p.task_id.clone());
        tasks.push(json!({
            "task_id": p.task_id,
            "goal": p.goal,
            "assignee": p.assignee,
            "scope": p.scope,
            "acceptance": p.acceptance,
            "reason": if p.reason.is_empty() { format!("Proposed by {}", p.proposer) } else { p.reason.clone() },
            "proposer": p.proposer,
            "status": "pending",
            "stage": Value::Null,
            "delivery": Value::Null,
        }));
    }
    let mut project_tasks: Vec<&ProjectedTask> = existing
        .iter()
        .filter(|t| {
            t.workspace_id.as_deref() == Some(policy.ctx.project_id.as_str())
                && !seen_ids.contains(&t.task_id)
        })
        .collect();
    project_tasks.sort_by(|a, b| b.version.cmp(&a.version).then_with(|| a.task_id.cmp(&b.task_id)));
    for t in project_tasks.into_iter().take(50) {
        let reason = reason_by_task
            .get(&t.task_id)
            .cloned()
            .unwrap_or_else(|| {
                t.creator
                    .as_deref()
                    .map(|c| format!("Dispatched by {c}"))
                    .unwrap_or_else(|| "Dispatched in Room v2".into())
            });
        tasks.push(json!({
            "task_id": t.task_id,
            "goal": t.goal.clone().unwrap_or_default(),
            "assignee": t.assignee.clone().unwrap_or_else(|| "unassigned".into()),
            "scope": json_strings(&t.scope),
            "acceptance": json_strings(&t.acceptance),
            "reason": reason,
            "status": "dispatched",
            "stage": t.stage,
            "delivery": if t.delivery.is_empty() { Value::Null } else { json!(t.delivery) },
        }));
    }
    let audit = state
        .credentials
        .list_dispatch_audit(&policy.ctx.project_key, MAX_AUDIT_RETURNED)
        .unwrap_or_default();
    let coordinators = eligible_coordinators(&state, &session.username);

    Ok(Json(json!({
        "configured": true,
        "grant_type": "project",
        "project_id": policy.ctx.project_id,
        "mode": mode_str(policy.effective_mode),
        "stored_mode": mode_str(policy.stored_mode),
        "effective_mode": mode_str(policy.effective_mode),
        "restricted_by_repo": policy.restricted_by_repo,
        "coordinator": policy.record.coordinator,
        "coordinators": coordinators,
        "tasks": tasks,
        "expires_at_ms": Value::Null,
        "revoked": false,
        "grant_revision": policy.grant_revision,
        "recent_audit": audit,
    })))
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Change {
    Mode {
        project_id: String,
        grant_revision: String,
        mode: String,
    },
    Coordinator {
        project_id: String,
        grant_revision: String,
        coordinator: String,
    },
    Revoke {
        project_id: String,
        grant_revision: String,
    },
    Confirm {
        project_id: String,
        grant_revision: String,
        task_ids: Vec<String>,
    },
    Discard {
        project_id: String,
        grant_revision: String,
        task_ids: Vec<String>,
    },
}

pub async fn update_policy(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(change): Json<Change>,
) -> Result<Json<Value>, StatusCode> {
    let session = admin(&state, &headers)?;
    if !is_same_origin(&headers, state.config.tls.is_some()) {
        return Err(StatusCode::FORBIDDEN);
    }
    let _lock = state.credentials.dispatch_lock.lock().await;

    if let Some(grant) = bound_grant(&state) {
        let lead = coordinator(&state, grant).ok_or(StatusCode::FORBIDDEN)?;
        let (id, submitted_revision) = match &change {
            Change::Mode {
                project_id,
                grant_revision,
                ..
            }
            | Change::Revoke {
                project_id,
                grant_revision,
            }
            | Change::Confirm {
                project_id,
                grant_revision,
                ..
            } => (project_id, grant_revision),
            Change::Coordinator { .. } | Change::Discard { .. } => {
                return Err(StatusCode::BAD_REQUEST);
            }
        };
        if lead.owner != session.username
            || id != &project(grant)
            || submitted_revision != &revision(grant, &mode(&state, grant)?)
            || !(grant.starts_at_ms..grant.expires_at_ms).contains(&now_ms())
        {
            return Err(StatusCode::FORBIDDEN);
        }
        let next = match change {
            Change::Confirm { task_ids, .. } => {
                if task_ids.is_empty()
                    || task_ids.iter().collect::<BTreeSet<_>>().len() != task_ids.len()
                    || task_ids.iter().any(|id| !grant.tasks.contains_key(id))
                {
                    return Err(StatusCode::BAD_REQUEST);
                }
                for task in task_ids {
                    if !active(&state, grant, "batch") {
                        return Err(StatusCode::FORBIDDEN);
                    }
                    create(&state, grant, &human(&session), &session.username, &task)
                        .await
                        .map_err(|_| StatusCode::CONFLICT)?;
                }
                return Ok(Json(json!({"ok": true})));
            }
            Change::Revoke { .. } => "revoked".to_string(),
            Change::Mode { mode, .. }
                if matches!(mode.as_str(), "manual" | "batch" | "automatic") =>
            {
                mode
            }
            _ => return Err(StatusCode::BAD_REQUEST),
        };
        if !state
            .credentials
            .set_dispatch_mode(&key(grant), &next)
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        {
            return Err(StatusCode::CONFLICT);
        }
        return Ok(Json(json!({"ok": true})));
    }

    let policy = effective_project_policy(&state)?;
    let (submitted_project, submitted_revision) = match &change {
        Change::Mode {
            project_id,
            grant_revision,
            ..
        }
        | Change::Coordinator {
            project_id,
            grant_revision,
            ..
        }
        | Change::Revoke {
            project_id,
            grant_revision,
        }
        | Change::Confirm {
            project_id,
            grant_revision,
            ..
        }
        | Change::Discard {
            project_id,
            grant_revision,
            ..
        } => (project_id, grant_revision),
    };
    if submitted_project != &policy.ctx.project_id || submitted_revision != &policy.grant_revision {
        return Err(StatusCode::CONFLICT);
    }

    match change {
        Change::Mode { mode, .. } => {
            if !matches!(mode.as_str(), "manual" | "batch" | "automatic") {
                return Err(StatusCode::BAD_REQUEST);
            }
            let updated = state
                .credentials
                .update_project_dispatch(
                    &policy.ctx.project_key,
                    policy.record.revision,
                    Some(&mode),
                    None,
                    &session.username,
                )
                .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
            if updated.is_none() {
                return Err(StatusCode::CONFLICT);
            }
            let _ = state.credentials.record_dispatch_audit(
                &policy.ctx.project_key,
                &session.username,
                "policy.mode_changed",
                None,
                &json!({"from": mode_str(policy.stored_mode), "to": mode}),
            );
            Ok(Json(json!({"ok": true})))
        }
        Change::Coordinator { coordinator, .. } => {
            let trimmed = coordinator.trim();
            if !trimmed.is_empty() {
                let allowed = eligible_coordinators(&state, &session.username);
                if !allowed.iter().any(|c| c == trimmed) {
                    return Err(StatusCode::BAD_REQUEST);
                }
            }
            let updated = state
                .credentials
                .update_project_dispatch(
                    &policy.ctx.project_key,
                    policy.record.revision,
                    None,
                    Some(trimmed),
                    &session.username,
                )
                .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
            if updated.is_none() {
                return Err(StatusCode::CONFLICT);
            }
            let _ = state.credentials.record_dispatch_audit(
                &policy.ctx.project_key,
                &session.username,
                "policy.coordinator_changed",
                None,
                &json!({"coordinator": trimmed}),
            );
            Ok(Json(json!({"ok": true})))
        }
        Change::Revoke { .. } => {
            let updated = state
                .credentials
                .update_project_dispatch(
                    &policy.ctx.project_key,
                    policy.record.revision,
                    Some("manual"),
                    None,
                    &session.username,
                )
                .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
            if updated.is_none() {
                return Err(StatusCode::CONFLICT);
            }
            let _ = state.credentials.record_dispatch_audit(
                &policy.ctx.project_key,
                &session.username,
                "policy.paused",
                None,
                &json!({"from": mode_str(policy.stored_mode), "to": "manual"}),
            );
            Ok(Json(json!({"ok": true})))
        }
        Change::Confirm { task_ids, .. } => {
            if policy.effective_mode != DispatchMode::Batch {
                return Err(StatusCode::FORBIDDEN);
            }
            if task_ids.is_empty()
                || task_ids.iter().collect::<BTreeSet<_>>().len() != task_ids.len()
            {
                return Err(StatusCode::BAD_REQUEST);
            }
            let mut staged = Vec::with_capacity(task_ids.len());
            for tid in &task_ids {
                let Some(prop) = state
                    .credentials
                    .get_pending_proposal(&policy.ctx.project_key, tid)
                    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
                else {
                    return Err(StatusCode::BAD_REQUEST);
                };
                staged.push(prop);
            }
            let service = state
                .room_v2
                .as_ref()
                .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
            for prop in staged {
                let actor = proposal_actor_principal(&state, &prop.proposer, &session);
                let verifier = if prop.verifier.trim().is_empty() {
                    session.username.clone()
                } else {
                    prop.verifier.clone()
                };
                let mut command = json!({
                    "v": 2,
                    "kind": "task.create",
                    "room_id": policy.ctx.room,
                    "task_id": prop.task_id,
                    "expected_version": 0,
                    "request_id": format!("batch:{}", prop.id),
                    "data": {
                        "workspace_id": policy.ctx.project_id,
                        "goal": prop.goal,
                        "assignee": prop.assignee,
                        "verifier": verifier,
                        "scope": prop.scope,
                        "acceptance": prop.acceptance,
                        "depends_on": prop.depends_on,
                        "forbidden": prop.forbidden,
                        "artifacts": prop.artifacts,
                    }
                });
                if let Some(sched) = &prop.schedule {
                    command["data"]["schedule"] = sched.clone();
                }
                let resp = service
                    .create_task(&actor, command)
                    .await
                    .map_err(|_| StatusCode::CONFLICT)?;
                let outcome = resp["result"].as_str().unwrap_or("error");
                if !matches!(outcome, "ok" | "replay") {
                    return Err(StatusCode::CONFLICT);
                }
                let _ = state.credentials.set_proposal_status(
                    &policy.ctx.project_key,
                    &prop.task_id,
                    "dispatched",
                    &session.username,
                );
                let notified = if outcome == "ok" {
                    notify_assignee(
                        &state,
                        &session.username,
                        &prop.assignee,
                        &prop.task_id,
                        "Confirmed & assigned",
                        &prop.goal,
                    )
                } else {
                    false
                };
                let _ = state.credentials.record_dispatch_audit(
                    &policy.ctx.project_key,
                    &session.username,
                    "proposal.confirmed",
                    Some(&prop.task_id),
                    &json!({"assignee": prop.assignee, "proposer": prop.proposer, "notified": notified}),
                );
            }
            Ok(Json(json!({"ok": true})))
        }
        Change::Discard { task_ids, .. } => {
            if task_ids.is_empty()
                || task_ids.iter().collect::<BTreeSet<_>>().len() != task_ids.len()
            {
                return Err(StatusCode::BAD_REQUEST);
            }
            for tid in &task_ids {
                if state
                    .credentials
                    .get_pending_proposal(&policy.ctx.project_key, tid)
                    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
                    .is_none()
                {
                    return Err(StatusCode::BAD_REQUEST);
                }
            }
            for tid in task_ids {
                let _ = state.credentials.set_proposal_status(
                    &policy.ctx.project_key,
                    &tid,
                    "discarded",
                    &session.username,
                );
                let _ = state.credentials.record_dispatch_audit(
                    &policy.ctx.project_key,
                    &session.username,
                    "proposal.discarded",
                    Some(&tid),
                    &json!({}),
                );
            }
            Ok(Json(json!({"ok": true})))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::room::{
        agent_api::tests::test_app_state,
        credentials::{AgentVisibility, HubRoomAuth, UserRole},
    };

    fn admin_headers(app: &AppState, user: &crate::room::credentials::UserRecord) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("host", "localhost".parse().unwrap());
        headers.insert("origin", "http://localhost".parse().unwrap());
        headers.insert(
            "cookie",
            format!("phantom-session={}", app.sessions.issue(user))
                .parse()
                .unwrap(),
        );
        headers
    }

    #[tokio::test]
    async fn project_policy_switches_immediately_and_runs_batch_and_automatic_loops() {
        let (mut app, _guard) = test_app_state(None);
        let dir = tempfile::tempdir().unwrap();
        let user = app
            .credentials
            .create_user("alice", None, "fixture-pass", UserRole::Admin)
            .unwrap();
        let (coord, _) = app
            .credentials
            .create_registered_agent(&user.id, "lead", "coordinator", AgentVisibility::Team)
            .unwrap();
        let (worker_a, _) = app
            .credentials
            .create_registered_agent(&user.id, "worker-a", "backend", AgentVisibility::Team)
            .unwrap();
        let (worker_b, _) = app
            .credentials
            .create_registered_agent(&user.id, "worker-b", "frontend", AgentVisibility::Team)
            .unwrap();
        let auth = HubRoomAuth::new(app.credentials.clone(), app.rooms.clone());
        let service = phantom_room::Service::open(
            app.rooms.name.clone(),
            dir.path().join("db"),
            vec![],
            Some(Arc::new(auth)),
        )
        .unwrap();
        let st = Arc::get_mut(&mut app).unwrap();
        st.room_v2 = Some(service.clone());
        st.config.room.workspace = Some(dir.path().into());

        let headers = admin_headers(&app, &user);
        let initial = get_policy(State(app.clone()), headers.clone())
            .await
            .unwrap()
            .0;
        assert_eq!(initial["configured"], true);
        assert_eq!(initial["grant_type"], "project");
        assert_eq!(initial["mode"], "manual");
        assert_eq!(initial["revoked"], false);

        let coord_principal = Principal {
            principal_id: coord.agent_id.clone(),
            kind: Kind::ExternalBot,
            scopes: vec![Scope::Write],
        };
        let sample_spec = |tid: &str, assignee: &str| DynamicTaskSpec {
            task_id: Some(tid.into()),
            goal: format!("Deliver {tid}"),
            assignee: assignee.into(),
            scope: vec!["src/lib.rs".into()],
            acceptance: vec!["tests pass".into()],
            verifier: None,
            reason: Some("Assigned for test".into()),
            depends_on: vec![],
            forbidden: vec![],
            artifacts: vec![],
            schedule: None,
            request_id: None,
            notify: true,
        };

        // Manual mode blocks agent dispatch.
        assert!(
            dispatch_or_stage_task(&app, &coord_principal, "alice", sample_spec("T-MAN", &worker_a.agent_id))
                .await
                .is_err()
        );

        // Switch to Batch Confirm -> immediately active, stages proposals for admin confirmation.
        let _ = update_policy(
            State(app.clone()),
            headers.clone(),
            Json(serde_json::from_value(json!({
                "action": "mode",
                "project_id": initial["project_id"],
                "grant_revision": initial["grant_revision"],
                "mode": "batch"
            })).unwrap()),
        )
        .await
        .unwrap();

        let staged = dispatch_or_stage_task(
            &app,
            &coord_principal,
            "alice",
            sample_spec("T-BATCH-1", &worker_a.agent_id),
        )
        .await
        .unwrap();
        assert_eq!(staged["result"], "staged");
        assert_eq!(staged["status"], "pending");

        let staged2 = dispatch_or_stage_task(
            &app,
            &coord_principal,
            "alice",
            sample_spec("T-BATCH-2", &worker_b.agent_id),
        )
        .await
        .unwrap();
        assert_eq!(staged2["result"], "staged");

        let batch_policy = get_policy(State(app.clone()), headers.clone())
            .await
            .unwrap()
            .0;
        assert_eq!(batch_policy["mode"], "batch");
        assert_eq!(batch_policy["tasks"].as_array().unwrap().len(), 2);

        // Confirm T-BATCH-1 and discard T-BATCH-2.
        let _ = update_policy(
            State(app.clone()),
            headers.clone(),
            Json(serde_json::from_value(json!({
                "action": "confirm",
                "project_id": batch_policy["project_id"],
                "grant_revision": batch_policy["grant_revision"],
                "task_ids": ["T-BATCH-1"]
            })).unwrap()),
        )
        .await
        .unwrap();

        let after_confirm = get_policy(State(app.clone()), headers.clone())
            .await
            .unwrap()
            .0;
        let _ = update_policy(
            State(app.clone()),
            headers.clone(),
            Json(serde_json::from_value(json!({
                "action": "discard",
                "project_id": after_confirm["project_id"],
                "grant_revision": after_confirm["grant_revision"],
                "task_ids": ["T-BATCH-2"]
            })).unwrap()),
        )
        .await
        .unwrap();

        let after_discard = get_policy(State(app.clone()), headers.clone())
            .await
            .unwrap()
            .0;
        assert_eq!(after_discard["tasks"].as_array().unwrap().len(), 1);
        assert_eq!(after_discard["tasks"][0]["task_id"], "T-BATCH-1");
        assert_eq!(after_discard["tasks"][0]["status"], "dispatched");

        // Switch to Automatic -> immediately dispatches without secondary grant.
        let _ = update_policy(
            State(app.clone()),
            headers.clone(),
            Json(serde_json::from_value(json!({
                "action": "mode",
                "project_id": after_discard["project_id"],
                "grant_revision": after_discard["grant_revision"],
                "mode": "automatic"
            })).unwrap()),
        )
        .await
        .unwrap();

        let dispatched = dispatch_or_stage_task(
            &app,
            &coord_principal,
            "alice",
            sample_spec("T-AUTO-1", &worker_a.agent_id),
        )
        .await
        .unwrap();
        assert_eq!(dispatched["result"], "ok");
        assert_eq!(dispatched["mode"], "automatic");
        assert_eq!(dispatched["notified"], true);

        // Retry and reassign before claim.
        let retried = manage_dispatched_task(
            &app,
            &coord_principal,
            "alice",
            TaskManageAction::Retry {
                task_id: "T-AUTO-1".into(),
            },
        )
        .await
        .unwrap();
        assert_eq!(retried["result"], "ok");

        let reassigned = manage_dispatched_task(
            &app,
            &coord_principal,
            "alice",
            TaskManageAction::Reassign {
                task_id: "T-AUTO-1".into(),
                assignee: Some(worker_b.agent_id.clone()),
                reason: "worker-a overloaded".into(),
                force_reopen: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(reassigned["result"], "ok");
        assert_eq!(reassigned["assignee"], worker_b.agent_id);

        // Worker B claims, starts, and submits T-AUTO-1.
        let worker_b_principal = Principal {
            principal_id: worker_b.agent_id.clone(),
            kind: Kind::ExternalBot,
            scopes: vec![Scope::Write],
        };
        let delivery_id = reassigned["delivery_id"].as_str().unwrap().to_string();
        for (kind, data) in [
            ("peer_stored", json!({})),
            ("acked", json!({})),
            ("started", json!({"context": "working"})),
            (
                "submitted",
                json!({"changes": ["added feature"], "artifacts": [], "checks": [{"name":"test","ok":true}], "gaps": []}),
            ),
        ] {
            let receipt = json!({
                "v": 2,
                "room_id": app.rooms.name,
                "task_id": "T-AUTO-1",
                "recipient": worker_b.agent_id,
                "attempt": 2,
                "delivery_id": delivery_id,
                "kind": kind,
                "event_id": format!("ev:{kind}"),
                "data": data,
            });
            assert_eq!(
                service
                    .apply_write(&worker_b_principal, receipt, true)
                    .await
                    .unwrap()["result"],
                "ok"
            );
        }

        // Executor cannot verify its own task.
        assert!(manage_dispatched_task(
            &app,
            &worker_b_principal,
            "alice",
            TaskManageAction::Verify {
                task_id: "T-AUTO-1".into(),
                verdict: "accept".into(),
                evidence: vec!["self".into()],
                reason: None,
            },
        )
        .await
        .is_err());

        // Coordinator verifies routine task in Automatic mode.
        let verified = manage_dispatched_task(
            &app,
            &coord_principal,
            "alice",
            TaskManageAction::Verify {
                task_id: "T-AUTO-1".into(),
                verdict: "accept".into(),
                evidence: vec!["all tests passed".into()],
                reason: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(verified["result"], "ok");
        assert_eq!(verified["verdict"], "accept");

        // Switch back to Manual via revoke/pause -> immediately halts auto dispatch.
        let current = get_policy(State(app.clone()), headers.clone())
            .await
            .unwrap()
            .0;
        let _ = update_policy(
            State(app.clone()),
            headers.clone(),
            Json(serde_json::from_value(json!({
                "action": "revoke",
                "project_id": current["project_id"],
                "grant_revision": current["grant_revision"]
            })).unwrap()),
        )
        .await
        .unwrap();
        assert!(dispatch_or_stage_task(
            &app,
            &coord_principal,
            "alice",
            sample_spec("T-AFTER-STOP", &worker_a.agent_id),
        )
        .await
        .is_err());
    }

    #[tokio::test]
    async fn repo_policy_can_only_restrict_project_mode_and_never_escalate() {
        let (mut app, _guard) = test_app_state(None);
        let dir = tempfile::tempdir().unwrap();
        let user = app
            .credentials
            .create_user("alice", None, "fixture-pass", UserRole::Admin)
            .unwrap();
        let service = phantom_room::Service::open(
            app.rooms.name.clone(),
            dir.path().join("db"),
            vec![],
            None,
        )
        .unwrap();
        let st = Arc::get_mut(&mut app).unwrap();
        st.room_v2 = Some(service);
        st.config.room.workspace = Some(dir.path().into());

        let repo = dir.path().join(".phantom");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(
            repo.join("agents.yaml"),
            "dispatch:\n  preferred_mode: automatic\n",
        )
        .unwrap();
        let headers = admin_headers(&app, &user);
        let p = get_policy(State(app.clone()), headers.clone())
            .await
            .unwrap()
            .0;
        // Hub mode is manual; repo preferred_mode=automatic cannot escalate it.
        assert_eq!(p["effective_mode"], "manual");

        // Switch Hub to automatic, then repo preferred_mode=manual restricts it back to manual.
        let _ = update_policy(
            State(app.clone()),
            headers.clone(),
            Json(serde_json::from_value(json!({
                "action": "mode",
                "project_id": p["project_id"],
                "grant_revision": p["grant_revision"],
                "mode": "automatic"
            })).unwrap()),
        )
        .await
        .unwrap();
        std::fs::write(
            repo.join("agents.yaml"),
            "dispatch:\n  preferred_mode: manual\n",
        )
        .unwrap();
        let restricted = get_policy(State(app.clone()), headers.clone())
            .await
            .unwrap()
            .0;
        assert_eq!(restricted["stored_mode"], "automatic");
        assert_eq!(restricted["effective_mode"], "manual");
        assert_eq!(restricted["restricted_by_repo"], true);

        // Privilege claim in repo file fails closed to manual.
        std::fs::write(
            repo.join("agents.yaml"),
            "dispatch:\n  can_dispatch: true\n",
        )
        .unwrap();
        let denied = get_policy(State(app.clone()), headers).await.unwrap().0;
        assert_eq!(denied["effective_mode"], "manual");
        assert_eq!(denied["restricted_by_repo"], true);
    }

    #[tokio::test]
    async fn same_origin_admin_can_confirm_only_current_batch_and_revocation_is_final() {
        let (mut app, _guard) = test_app_state(None);
        let dir = tempfile::tempdir().unwrap();
        let user = app
            .credentials
            .create_user("alice", None, "fixture-pass", UserRole::Admin)
            .unwrap();
        let (lead, _) = app
            .credentials
            .create_registered_agent(&user.id, "lead", "", AgentVisibility::Team)
            .unwrap();
        let (worker, _) = app
            .credentials
            .create_registered_agent(&user.id, "worker", "", AgentVisibility::Team)
            .unwrap();
        let auth = HubRoomAuth::new(app.credentials.clone(), app.rooms.clone());
        let service = phantom_room::Service::open(
            app.rooms.name.clone(),
            dir.path().join("db"),
            vec![],
            Some(Arc::new(auth)),
        )
        .unwrap();
        let grant: BootstrapDispatch = serde_json::from_value(json!({
            "registration-id": lead.id, "project-id": "demo", "room": app.rooms.name, "workspace": dir.path(),
            "starts-at-ms": now_ms() - 1000, "expires-at-ms": now_ms() + 60000,
            "tasks": {"T": {"goal": "test", "assignee": worker.agent_id, "scope": ["src"], "acceptance": ["test"]}}
        }))
        .unwrap();
        let st = Arc::get_mut(&mut app).unwrap();
        st.room_v2 = Some(service);
        st.config.room.workspace = Some(dir.path().into());
        st.config.room.bootstrap_dispatch = Some(grant.clone());
        let repo = dir.path().join(".phantom");
        std::fs::create_dir(&repo).unwrap();
        for prefs in [
            "project_id: other",
            "preferred_mode: unexpected",
            "can_dispatch: true",
        ] {
            std::fs::write(repo.join("agents.yaml"), format!("dispatch:\n  {prefs}")).unwrap();
            assert!(!active(&app, &grant, "automatic"));
        }
        std::fs::write(
            repo.join("agents.yaml"),
            "dispatch: {project_id: demo, preferred_mode: automatic}",
        )
        .unwrap();
        assert!(active(&app, &grant, "automatic"));
        let mut headers = HeaderMap::new();
        headers.insert("host", "localhost".parse().unwrap());
        headers.insert("origin", "http://localhost".parse().unwrap());
        assert_eq!(
            get_policy(State(app.clone()), headers.clone())
                .await
                .unwrap_err(),
            StatusCode::UNAUTHORIZED
        );
        headers.insert(
            "cookie",
            format!("phantom-session={}", app.sessions.issue(&user))
                .parse()
                .unwrap(),
        );
        let send = |h: HeaderMap, mut data: Value, version: &str| {
            data["grant_revision"] = json!(revision(&grant, version));
            data["project_id"] = json!("demo");
            update_policy(
                State(app.clone()),
                h,
                Json(serde_json::from_value(data).unwrap()),
            )
        };
        let change = json!({"action": "mode", "mode": "batch"});
        let mut foreign = headers.clone();
        foreign.insert("origin", "https://other.invalid".parse().unwrap());
        assert_eq!(
            send(foreign, change.clone(), "automatic")
                .await
                .unwrap_err(),
            StatusCode::FORBIDDEN
        );
        let _ = send(headers.clone(), change, "automatic").await.unwrap();
        assert!(!active(&app, &grant, "automatic"));
        let batch = json!({"action": "confirm", "task_ids": ["T"]});
        assert!(send(headers.clone(), batch.clone(), "automatic")
            .await
            .is_err());
        assert!(send(
            headers.clone(),
            json!({"action": "confirm", "task_ids": ["T", "bad"]}),
            "batch"
        )
        .await
        .is_err());
        let get = || get_policy(State(app.clone()), headers.clone());
        assert_eq!(get().await.unwrap().0["tasks"][0]["status"], "pending");
        for _ in 0..2 {
            let _ = send(headers.clone(), batch.clone(), "batch").await.unwrap();
        }
        assert_eq!(get().await.unwrap().0["tasks"][0]["status"], "dispatched");
        let _ = send(headers.clone(), json!({"action": "revoke"}), "batch")
            .await
            .unwrap();
        assert_eq!(get().await.unwrap().0["revoked"], true);
        assert!(send(
            headers.clone(),
            json!({"action": "mode", "mode": "automatic"}),
            "revoked"
        )
        .await
        .is_err());
        assert!(!active(&app, &grant, "automatic"));
    }
}
