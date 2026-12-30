use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{SystemTime, UNIX_EPOCH};

pub const DEFAULT_TTL_SECS: u64 = 300;
const MIN_TTL_SECS: u64 = 10;
const MAX_TTL_SECS: u64 = 86_400;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Availability {
    Online,
    Busy,
    WaitingConfirmation,
    QuotaExhausted,
    Offline,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaStatus {
    Available,
    Low,
    Exhausted,
    Unknown,
}

fn default_ttl() -> u64 {
    DEFAULT_TTL_SECS
}

/// Sanitized availability and quota snapshot for one execution principal.
/// Strict field list prevents raw account or billing fields from entering Room state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TelemetryReport {
    pub principal_id: String,
    #[serde(default)]
    pub peer: String,
    pub availability: Availability,
    pub quota: QuotaStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_pct: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_at: Option<String>,
    pub source: String,
    pub observed_at: String,
    #[serde(default = "default_ttl")]
    pub ttl_secs: u64,
    #[serde(default)]
    pub active_tasks: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvaluatedTelemetry {
    pub principal_id: String,
    pub peer: String,
    pub availability: Availability,
    pub quota: QuotaStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remaining_pct: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reset_at: Option<String>,
    pub source: String,
    pub observed_at: String,
    pub ttl_secs: u64,
    pub active_tasks: u32,
    pub stale: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleCandidate {
    pub principal_id: String,
    pub peer: String,
    pub rank: u32,
    pub availability: Availability,
    pub quota: QuotaStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remaining_pct: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reset_at: Option<String>,
    pub source: String,
    pub observed_at: String,
    pub stale: bool,
    pub active_tasks: u32,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExcludedCandidate {
    pub principal_id: String,
    pub peer: String,
    pub reason: String,
    pub availability: Availability,
    pub quota: QuotaStatus,
    pub stale: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleRecommendation {
    pub task_id: String,
    pub current_assignee: String,
    pub reassign_allowed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recovery_conditions: Vec<String>,
    pub candidates: Vec<ScheduleCandidate>,
    pub excluded: Vec<ExcludedCandidate>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskWorkload {
    ReadOnly,
    #[default]
    Write,
    HeavyBuild,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComputeTier {
    Low,
    #[default]
    Standard,
    High,
}

/// Optional execution metadata for a candidate principal used by context-aware scheduling.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateProfile {
    pub principal_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclusive_project_id: Option<String>,
    #[serde(default)]
    pub allowed_projects: BTreeSet<String>,
    #[serde(default)]
    pub roles: BTreeSet<String>,
    #[serde(default)]
    pub capabilities: BTreeSet<String>,
    #[serde(default)]
    pub can_execute: bool,
    #[serde(default)]
    pub read_only_only: bool,
    #[serde(default)]
    pub compute_tier: ComputeTier,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_load_pct: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub free_memory_mb: Option<u64>,
}

/// Task-level scheduling requirements (project binding, role, capabilities, workload).
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TaskScheduleContext {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_role: Option<String>,
    #[serde(default)]
    pub required_capabilities: BTreeSet<String>,
    #[serde(default)]
    pub workload: TaskWorkload,
    #[serde(default)]
    pub verifier_conflict_ids: BTreeSet<String>,
}

#[derive(Clone, Debug)]
pub struct ScheduleContextRequest<'a> {
    pub task_id: &'a str,
    pub stage: &'a str,
    pub delivery_state: &'a str,
    pub current_assignee: &'a str,
    pub verifier: Option<&'a str>,
    pub participants: &'a BTreeSet<String>,
    pub context: &'a TaskScheduleContext,
    pub profiles: &'a [CandidateProfile],
}

pub fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn format_unix_rfc3339(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{min:02}:{sec:02}Z")
}

/// Parses an RFC 3339 timestamp with `Z` or `+/-HH:MM` offset into Unix seconds.
pub fn parse_rfc3339_secs(raw: &str) -> Option<i64> {
    let bytes = raw.as_bytes();
    if bytes.len() < 20 || (bytes[10] != b'T' && bytes[10] != b't') {
        return None;
    }
    if bytes[4] != b'-' || bytes[7] != b'-' || bytes[13] != b':' || bytes[16] != b':' {
        return None;
    }
    let year: i64 = raw.get(0..4)?.parse().ok()?;
    let month: u32 = raw.get(5..7)?.parse().ok()?;
    let day: u32 = raw.get(8..10)?.parse().ok()?;
    let hour: u32 = raw.get(11..13)?.parse().ok()?;
    let min: u32 = raw.get(14..16)?.parse().ok()?;
    let sec: u32 = raw.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=days_in_month(year, month)).contains(&day)
        || hour > 23
        || min > 59
        || sec > 60
    {
        return None;
    }
    let mut idx = 19;
    if bytes.get(idx) == Some(&b'.') {
        idx += 1;
        let start = idx;
        while idx < bytes.len() && bytes[idx].is_ascii_digit() {
            idx += 1;
        }
        if idx == start {
            return None;
        }
    }
    let tz = raw.get(idx..)?;
    let offset_secs: i64 = if tz == "Z" || tz == "z" {
        0
    } else if tz.len() == 6 && tz.as_bytes()[3] == b':' {
        let sign = match tz.as_bytes()[0] {
            b'+' => 1_i64,
            b'-' => -1_i64,
            _ => return None,
        };
        let oh: i64 = tz.get(1..3)?.parse().ok()?;
        let om: i64 = tz.get(4..6)?.parse().ok()?;
        if oh > 23 || om > 59 {
            return None;
        }
        sign * (oh * 3600 + om * 60)
    } else {
        return None;
    };

    let days = days_from_civil(year, month, day);
    let utc = days * 86_400 + i64::from(hour) * 3600 + i64::from(min) * 60 + i64::from(sec.min(59));
    Some(utc - offset_secs)
}

fn is_leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32)
}

pub fn validate_telemetry(report: &TelemetryReport) -> Result<(), &'static str> {
    let id = report.principal_id.trim();
    if id.is_empty() || id.len() > 128 || id == "hub" {
        return Err("invalid");
    }
    if report.peer.len() > 64 {
        return Err("invalid");
    }
    let source = report.source.trim();
    if source.is_empty() || source.len() > 64 {
        return Err("invalid");
    }
    if report.remaining_pct.is_some_and(|p| p > 100) {
        return Err("invalid");
    }
    if parse_rfc3339_secs(&report.observed_at).is_none() {
        return Err("invalid");
    }
    if let Some(reset) = report.reset_at.as_deref() {
        if parse_rfc3339_secs(reset).is_none() {
            return Err("invalid");
        }
    }
    if report.ttl_secs < MIN_TTL_SECS || report.ttl_secs > MAX_TTL_SECS {
        return Err("invalid");
    }
    Ok(())
}

/// Evaluates freshness and normalizes stale or post-reset records to `Unknown`.
pub fn evaluate_telemetry(report: &TelemetryReport, now_secs: i64) -> EvaluatedTelemetry {
    let observed = parse_rfc3339_secs(&report.observed_at);
    let ttl = report.ttl_secs.clamp(MIN_TTL_SECS, MAX_TTL_SECS) as i64;
    let stale = match observed {
        None => true,
        Some(ts) => now_secs > ts.saturating_add(ttl) || ts > now_secs.saturating_add(300),
    };

    if stale {
        return EvaluatedTelemetry {
            principal_id: report.principal_id.clone(),
            peer: report.peer.clone(),
            availability: Availability::Unknown,
            quota: QuotaStatus::Unknown,
            remaining_pct: None,
            reset_at: report.reset_at.clone(),
            source: report.source.clone(),
            observed_at: report.observed_at.clone(),
            ttl_secs: report.ttl_secs,
            active_tasks: report.active_tasks,
            stale: true,
        };
    }

    let mut quota = report.quota;
    if quota == QuotaStatus::Exhausted {
        if let Some(reset_ts) = report.reset_at.as_deref().and_then(parse_rfc3339_secs) {
            if now_secs >= reset_ts {
                quota = QuotaStatus::Unknown;
            }
        }
    }

    let availability = if quota == QuotaStatus::Exhausted {
        Availability::QuotaExhausted
    } else {
        report.availability
    };

    EvaluatedTelemetry {
        principal_id: report.principal_id.clone(),
        peer: report.peer.clone(),
        availability,
        quota,
        remaining_pct: report.remaining_pct,
        reset_at: report.reset_at.clone(),
        source: report.source.clone(),
        observed_at: report.observed_at.clone(),
        ttl_secs: report.ttl_secs,
        active_tasks: report.active_tasks,
        stale: false,
    }
}

pub(crate) fn reassignment_guard(
    stage: &str,
    delivery_state: &str,
) -> (bool, Option<String>, Vec<String>) {
    if stage == "done" || stage == "cancelled" {
        return (
            false,
            Some("closed".to_string()),
            vec!["task_closed: open a follow-up task instead of reassigning".into()],
        );
    }
    if stage == "in_progress" {
        return (
            false,
            Some("task_already_started".to_string()),
            vec![
                "confirm_stop_or_handoff: wait for current executor to finish or explicitly cancel"
                    .into(),
                "cancel_and_reopen: cancel the started task before dispatching to another node"
                    .into(),
            ],
        );
    }
    if stage == "in_review" {
        return (
            false,
            Some("task_in_review".to_string()),
            vec![
                "await_verifier_verdict: wait for verifier accept/return decision".into(),
                "cancel_and_reopen: or cancel and create a replacement task if superseded".into(),
            ],
        );
    }
    if delivery_state == "unknown" {
        return (
            false,
            Some("reconcile_required".to_string()),
            vec![
                "run_delivery_reconcile: verify whether previous recipient already received the task".into(),
                "record_receipt_or_cancel: wait for acked/injected evidence or cancel before creating a new task".into(),
            ],
        );
    }
    if delivery_state != "registered" || stage != "open" {
        return (
            false,
            Some("reconcile_required".to_string()),
            vec![
                "confirm_recipient_status: delivery has progressed past registered; reconcile or cancel before reassigning".into(),
            ],
        );
    }
    (true, None, Vec::new())
}

/// Computes lead-confirmed reassignment recommendations without ever mutating task state.
pub fn recommend_assignee(
    task_id: &str,
    stage: &str,
    delivery_state: &str,
    current_assignee: &str,
    verifier: Option<&str>,
    _participants: &BTreeSet<String>,
    telemetry: &[EvaluatedTelemetry],
) -> ScheduleRecommendation {
    let (reassign_allowed, blocked_reason, recovery_conditions) =
        reassignment_guard(stage, delivery_state);

    let mut scored: Vec<(u8, u32, u8, &EvaluatedTelemetry, String)> = Vec::new();
    let mut excluded = Vec::new();

    for entry in telemetry {
        if entry.principal_id == current_assignee {
            excluded.push(ExcludedCandidate {
                principal_id: entry.principal_id.clone(),
                peer: entry.peer.clone(),
                reason: "current_assignee".into(),
                availability: entry.availability,
                quota: entry.quota,
                stale: entry.stale,
            });
            continue;
        }
        if verifier.is_some_and(|v| v == entry.principal_id) {
            excluded.push(ExcludedCandidate {
                principal_id: entry.principal_id.clone(),
                peer: entry.peer.clone(),
                reason: "assigned_verifier".into(),
                availability: entry.availability,
                quota: entry.quota,
                stale: entry.stale,
            });
            continue;
        }
        if entry.stale || entry.availability == Availability::Unknown {
            excluded.push(ExcludedCandidate {
                principal_id: entry.principal_id.clone(),
                peer: entry.peer.clone(),
                reason: "stale_or_unknown".into(),
                availability: entry.availability,
                quota: entry.quota,
                stale: entry.stale,
            });
            continue;
        }
        if entry.availability == Availability::Offline {
            excluded.push(ExcludedCandidate {
                principal_id: entry.principal_id.clone(),
                peer: entry.peer.clone(),
                reason: "offline".into(),
                availability: entry.availability,
                quota: entry.quota,
                stale: entry.stale,
            });
            continue;
        }
        if entry.availability == Availability::QuotaExhausted
            || entry.quota == QuotaStatus::Exhausted
        {
            excluded.push(ExcludedCandidate {
                principal_id: entry.principal_id.clone(),
                peer: entry.peer.clone(),
                reason: "quota_exhausted".into(),
                availability: entry.availability,
                quota: entry.quota,
                stale: entry.stale,
            });
            continue;
        }

        let (tier, reason) = availability_quota_tier(entry.availability, entry.quota);
        let remaining_inv = 100_u8.saturating_sub(entry.remaining_pct.unwrap_or(50));
        scored.push((tier, entry.active_tasks, remaining_inv, entry, reason.into()));
    }

    scored.sort_by(|a, b| {
        (a.0, a.1, a.2, &a.3.principal_id).cmp(&(b.0, b.1, b.2, &b.3.principal_id))
    });
    excluded.sort_by(|a, b| a.principal_id.cmp(&b.principal_id));

    let candidates = scored
        .into_iter()
        .enumerate()
        .map(|(idx, (_, _, _, entry, reason))| ScheduleCandidate {
            principal_id: entry.principal_id.clone(),
            peer: entry.peer.clone(),
            rank: (idx + 1) as u32,
            availability: entry.availability,
            quota: entry.quota,
            remaining_pct: entry.remaining_pct,
            reset_at: entry.reset_at.clone(),
            source: entry.source.clone(),
            observed_at: entry.observed_at.clone(),
            stale: entry.stale,
            active_tasks: entry.active_tasks,
            reason,
        })
        .collect();

    ScheduleRecommendation {
        task_id: task_id.to_string(),
        current_assignee: current_assignee.to_string(),
        reassign_allowed,
        blocked_reason,
        recovery_conditions,
        candidates,
        excluded,
    }
}

fn availability_quota_tier(availability: Availability, quota: QuotaStatus) -> (u8, &'static str) {
    match (availability, quota) {
        (Availability::Online, QuotaStatus::Available) => (0, "online with available quota"),
        (Availability::Online, QuotaStatus::Low) => (1, "online with low quota"),
        (Availability::Online, QuotaStatus::Unknown) => (2, "online (quota unknown)"),
        (Availability::Busy, QuotaStatus::Available) => (3, "busy with available quota"),
        (Availability::Busy, _) => (4, "busy"),
        (Availability::WaitingConfirmation, _) => (5, "waiting confirmation"),
        _ => (6, "limited availability"),
    }
}

fn normalize_tag(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}

fn profile_has_tag(set: &BTreeSet<String>, expected: &str) -> bool {
    let want = normalize_tag(expected);
    set.iter().any(|item| normalize_tag(item) == want)
}

fn effective_compute_tier(profile: Option<&CandidateProfile>) -> ComputeTier {
    match profile {
        None => ComputeTier::Standard,
        Some(p) => {
            if p.compute_tier == ComputeTier::Low || p.free_memory_mb.is_some_and(|mb| mb < 4096) {
                ComputeTier::Low
            } else {
                p.compute_tier
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct CandidateRankKey {
    avail_tier: u8,
    overloaded_penalty: u8,
    compute_penalty: u8,
    load_bucket: u8,
    active_tasks: u32,
    project_affinity: u8,
    remaining_inv: u8,
    principal_id: String,
}

/// Context-aware scheduler reusing `recommend_assignee` while applying project bindings,
/// roles, execution capabilities, verifier conflicts, and device compute/load preferences.
pub fn recommend_assignee_with_context(
    req: &ScheduleContextRequest<'_>,
    telemetry: &[EvaluatedTelemetry],
) -> ScheduleRecommendation {
    let base = recommend_assignee(
        req.task_id,
        req.stage,
        req.delivery_state,
        req.current_assignee,
        req.verifier,
        req.participants,
        telemetry,
    );

    let profile_by_id: BTreeMap<&str, &CandidateProfile> = req
        .profiles
        .iter()
        .map(|p| (p.principal_id.as_str(), p))
        .collect();

    let mut excluded = base.excluded;
    let mut scored: Vec<(CandidateRankKey, ScheduleCandidate)> = Vec::new();
    let req_project = req.context.project_id.as_deref().filter(|s| !s.is_empty());
    let req_role = req
        .context
        .required_role
        .as_deref()
        .map(normalize_tag)
        .filter(|s| !s.is_empty());

    for mut cand in base.candidates {
        let profile = profile_by_id.get(cand.principal_id.as_str()).copied();

        if req
            .context
            .verifier_conflict_ids
            .contains(&cand.principal_id)
            || (req_role.as_deref() == Some("verifier")
                && req.participants.contains(&cand.principal_id))
        {
            excluded.push(ExcludedCandidate {
                principal_id: cand.principal_id,
                peer: cand.peer,
                reason: "verifier_conflict".into(),
                availability: cand.availability,
                quota: cand.quota,
                stale: cand.stale,
            });
            continue;
        }

        if let Some(p) = profile {
            if !p.can_execute {
                excluded.push(ExcludedCandidate {
                    principal_id: cand.principal_id,
                    peer: cand.peer,
                    reason: "unauthorized".into(),
                    availability: cand.availability,
                    quota: cand.quota,
                    stale: cand.stale,
                });
                continue;
            }
            if p.read_only_only && req.context.workload != TaskWorkload::ReadOnly {
                excluded.push(ExcludedCandidate {
                    principal_id: cand.principal_id,
                    peer: cand.peer,
                    reason: "read_only_restricted".into(),
                    availability: cand.availability,
                    quota: cand.quota,
                    stale: cand.stale,
                });
                continue;
            }
            if let Some(excl) = p.exclusive_project_id.as_deref() {
                if excl.is_empty() || req_project != Some(excl) {
                    excluded.push(ExcludedCandidate {
                        principal_id: cand.principal_id,
                        peer: cand.peer,
                        reason: "cross_project_exclusive".into(),
                        availability: cand.availability,
                        quota: cand.quota,
                        stale: cand.stale,
                    });
                    continue;
                }
            }
            if !p.allowed_projects.is_empty() {
                let bound = req_project.is_some_and(|proj| p.allowed_projects.contains(proj));
                if !bound {
                    excluded.push(ExcludedCandidate {
                        principal_id: cand.principal_id,
                        peer: cand.peer,
                        reason: "project_not_bound".into(),
                        availability: cand.availability,
                        quota: cand.quota,
                        stale: cand.stale,
                    });
                    continue;
                }
            }
            if let Some(role) = req_role.as_deref() {
                if !profile_has_tag(&p.roles, role) {
                    excluded.push(ExcludedCandidate {
                        principal_id: cand.principal_id,
                        peer: cand.peer,
                        reason: "role_mismatch".into(),
                        availability: cand.availability,
                        quota: cand.quota,
                        stale: cand.stale,
                    });
                    continue;
                }
            }
            if req
                .context
                .required_capabilities
                .iter()
                .any(|cap| !profile_has_tag(&p.capabilities, cap))
            {
                excluded.push(ExcludedCandidate {
                    principal_id: cand.principal_id,
                    peer: cand.peer,
                    reason: "missing_capability".into(),
                    availability: cand.availability,
                    quota: cand.quota,
                    stale: cand.stale,
                });
                continue;
            }
        } else {
            excluded.push(ExcludedCandidate {
                principal_id: cand.principal_id,
                peer: cand.peer,
                reason: "missing_profile_capabilities".into(),
                availability: cand.availability,
                quota: cand.quota,
                stale: cand.stale,
            });
            continue;
        }

        let (avail_tier, base_reason) = availability_quota_tier(cand.availability, cand.quota);
        let cpu_load = profile.and_then(|p| p.cpu_load_pct).unwrap_or(50).min(100);
        let overloaded_penalty = u8::from(cpu_load >= 90);
        let load_bucket = cpu_load / 20;
        let tier = effective_compute_tier(profile);
        let (compute_penalty, tier_note) = match (req.context.workload, tier) {
            (TaskWorkload::ReadOnly, ComputeTier::Low) => {
                (0, "low-compute preferred for read-only")
            }
            (TaskWorkload::ReadOnly, ComputeTier::Standard) => (1, "standard compute"),
            (TaskWorkload::ReadOnly, ComputeTier::High) => (2, "high compute reserved for builds"),
            (TaskWorkload::Write, ComputeTier::High) => (0, "high compute"),
            (TaskWorkload::Write, ComputeTier::Standard) => (1, "standard compute"),
            (TaskWorkload::Write, ComputeTier::Low) => (3, "low-compute fallback"),
            (TaskWorkload::HeavyBuild, ComputeTier::High) => {
                (0, "high compute preferred for build")
            }
            (TaskWorkload::HeavyBuild, ComputeTier::Standard) => (1, "standard compute"),
            (TaskWorkload::HeavyBuild, ComputeTier::Low) => (4, "low-compute fallback for build"),
        };
        let project_affinity = match (
            req_project,
            profile.and_then(|p| p.exclusive_project_id.as_deref()),
        ) {
            (Some(want), Some(excl)) if want == excl => 0,
            _ => 1,
        };
        let remaining_inv = 100_u8.saturating_sub(cand.remaining_pct.unwrap_or(50));
        cand.reason = if overloaded_penalty > 0 {
            format!("{base_reason}; {tier_note}; high load ({cpu_load}%)")
        } else {
            format!("{base_reason}; {tier_note}")
        };

        let key = CandidateRankKey {
            avail_tier,
            overloaded_penalty,
            compute_penalty,
            load_bucket,
            active_tasks: cand.active_tasks,
            project_affinity,
            remaining_inv,
            principal_id: cand.principal_id.clone(),
        };
        scored.push((key, cand));
    }

    scored.sort_by(|a, b| a.0.cmp(&b.0));
    excluded.sort_by(|a, b| a.principal_id.cmp(&b.principal_id));

    let candidates = scored
        .into_iter()
        .enumerate()
        .map(|(idx, (_, mut cand))| {
            cand.rank = (idx + 1) as u32;
            cand
        })
        .collect();

    ScheduleRecommendation {
        task_id: base.task_id,
        current_assignee: base.current_assignee,
        reassign_allowed: base.reassign_allowed,
        blocked_reason: base.blocked_reason,
        recovery_conditions: base.recovery_conditions,
        candidates,
        excluded,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(
        id: &str,
        peer: &str,
        availability: Availability,
        quota: QuotaStatus,
        remaining_pct: Option<u8>,
        observed_at: &str,
    ) -> TelemetryReport {
        TelemetryReport {
            principal_id: id.into(),
            peer: peer.into(),
            availability,
            quota,
            remaining_pct,
            reset_at: None,
            source: "self_report".into(),
            observed_at: observed_at.into(),
            ttl_secs: 300,
            active_tasks: 0,
        }
    }

    #[test]
    fn rfc3339_roundtrip_and_staleness_degrade_to_unknown() {
        let ts = parse_rfc3339_secs("2026-12-29T05:00:00Z").unwrap();
        assert_eq!(format_unix_rfc3339(ts), "2026-12-29T05:00:00Z");
        assert_eq!(
            parse_rfc3339_secs("2026-12-29T13:00:00+08:00").unwrap(),
            ts
        );

        let fresh = evaluate_telemetry(
            &sample(
                "oraclevm/agy",
                "oraclevm",
                Availability::Online,
                QuotaStatus::Available,
                Some(85),
                "2026-12-29T05:00:00Z",
            ),
            ts + 120,
        );
        assert!(!fresh.stale);
        assert_eq!(fresh.availability, Availability::Online);
        assert_eq!(fresh.quota, QuotaStatus::Available);

        let stale = evaluate_telemetry(
            &sample(
                "oraclevm/agy",
                "oraclevm",
                Availability::Online,
                QuotaStatus::Available,
                Some(85),
                "2026-12-29T05:00:00Z",
            ),
            ts + 301,
        );
        assert!(stale.stale);
        assert_eq!(stale.availability, Availability::Unknown);
        assert_eq!(stale.quota, QuotaStatus::Unknown);
        assert_eq!(stale.remaining_pct, None);
    }

    #[test]
    fn recommendation_ranks_nodes_excludes_verifier_and_blocks_unreconciled() {
        let now = parse_rfc3339_secs("2026-12-29T05:01:00Z").unwrap();
        let records = vec![
            evaluate_telemetry(
                &sample(
                    "node10/codex",
                    "node10",
                    Availability::QuotaExhausted,
                    QuotaStatus::Exhausted,
                    Some(0),
                    "2026-12-29T05:00:00Z",
                ),
                now,
            ),
            evaluate_telemetry(
                &sample(
                    "oraclevm/agy",
                    "oraclevm",
                    Availability::Online,
                    QuotaStatus::Available,
                    Some(90),
                    "2026-12-29T05:00:00Z",
                ),
                now,
            ),
            evaluate_telemetry(
                &sample(
                    "node3/agy",
                    "node3",
                    Availability::Online,
                    QuotaStatus::Low,
                    Some(20),
                    "2026-12-29T05:00:00Z",
                ),
                now,
            ),
            evaluate_telemetry(
                &sample(
                    "mbp32G/agy",
                    "mbp32G",
                    Availability::Online,
                    QuotaStatus::Available,
                    Some(95),
                    "2026-12-29T05:00:00Z",
                ),
                now,
            ),
            evaluate_telemetry(
                &sample(
                    "stale/agy",
                    "stale",
                    Availability::Online,
                    QuotaStatus::Available,
                    Some(99),
                    "2026-12-29T04:00:00Z",
                ),
                now,
            ),
        ];

        // mbp32G/agy is assigned verifier -> must be excluded from reassign candidates!
        let rec = recommend_assignee(
            "RV2-06",
            "open",
            "registered",
            "node10/codex",
            Some("mbp32G/agy"),
            &BTreeSet::new(),
            &records,
        );
        assert!(rec.reassign_allowed);
        assert_eq!(rec.candidates.len(), 2);
        assert_eq!(rec.candidates[0].principal_id, "oraclevm/agy");
        assert_eq!(rec.candidates[1].principal_id, "node3/agy");
        assert!(rec
            .excluded
            .iter()
            .any(|e| e.principal_id == "mbp32G/agy" && e.reason == "assigned_verifier"));
        assert!(rec
            .excluded
            .iter()
            .any(|e| e.principal_id == "stale/agy" && e.reason == "stale_or_unknown"));

        // Unreconciled delivery (unknown / injected) forbids reassignment with recovery conditions!
        let locked = recommend_assignee(
            "RV2-06",
            "open",
            "unknown",
            "node10/codex",
            Some("mbp32G/agy"),
            &BTreeSet::new(),
            &records,
        );
        assert!(!locked.reassign_allowed);
        assert_eq!(locked.blocked_reason.as_deref(), Some("reconcile_required"));
        assert!(locked
            .recovery_conditions
            .iter()
            .any(|c| c.contains("run_delivery_reconcile")));

        // Started task forbids blind reassignment and states clear reason + recovery conditions.
        let started = recommend_assignee(
            "RV2-06",
            "in_progress",
            "acked",
            "node10/codex",
            Some("mbp32G/agy"),
            &BTreeSet::new(),
            &records,
        );
        assert!(!started.reassign_allowed);
        assert_eq!(
            started.blocked_reason.as_deref(),
            Some("task_already_started")
        );
        assert!(started
            .recovery_conditions
            .iter()
            .any(|c| c.contains("cancel_and_reopen")));
    }

    #[test]
    fn context_scheduler_filters_project_auth_conflicts_and_prefers_low_compute_for_read_only() {
        let now = parse_rfc3339_secs("2026-12-29T05:01:00Z").unwrap();
        let telemetry = vec![
            evaluate_telemetry(
                &sample(
                    "low-ro/agy",
                    "node3",
                    Availability::Online,
                    QuotaStatus::Available,
                    Some(75),
                    "2026-12-29T05:00:00Z",
                ),
                now,
            ),
            evaluate_telemetry(
                &sample(
                    "high-build/agy",
                    "mbp32G",
                    Availability::Online,
                    QuotaStatus::Available,
                    Some(95),
                    "2026-12-29T05:00:00Z",
                ),
                now,
            ),
            evaluate_telemetry(
                &sample(
                    "offline/agy",
                    "off",
                    Availability::Offline,
                    QuotaStatus::Available,
                    Some(99),
                    "2026-12-29T05:00:00Z",
                ),
                now,
            ),
            evaluate_telemetry(
                &sample(
                    "unauth/agy",
                    "unauth",
                    Availability::Online,
                    QuotaStatus::Available,
                    Some(99),
                    "2026-12-29T05:00:00Z",
                ),
                now,
            ),
            evaluate_telemetry(
                &sample(
                    "other-proj/agy",
                    "other",
                    Availability::Online,
                    QuotaStatus::Available,
                    Some(99),
                    "2026-12-29T05:00:00Z",
                ),
                now,
            ),
            evaluate_telemetry(
                &sample(
                    "conflict-qa/agy",
                    "qa",
                    Availability::Online,
                    QuotaStatus::Available,
                    Some(99),
                    "2026-12-29T05:00:00Z",
                ),
                now,
            ),
            evaluate_telemetry(
                &sample(
                    "stale/agy",
                    "stale",
                    Availability::Online,
                    QuotaStatus::Available,
                    Some(99),
                    "2026-12-29T04:00:00Z",
                ),
                now,
            ),
        ];

        let profiles = vec![
            CandidateProfile {
                principal_id: "low-ro/agy".into(),
                allowed_projects: BTreeSet::from(["phantom".into()]),
                roles: BTreeSet::from(["reviewer".into(), "developer".into()]),
                capabilities: BTreeSet::from(["git".into()]),
                can_execute: true,
                read_only_only: false,
                compute_tier: ComputeTier::Low,
                cpu_load_pct: Some(25),
                free_memory_mb: Some(2048),
                ..Default::default()
            },
            CandidateProfile {
                principal_id: "high-build/agy".into(),
                allowed_projects: BTreeSet::from(["phantom".into()]),
                roles: BTreeSet::from(["reviewer".into(), "developer".into()]),
                capabilities: BTreeSet::from(["git".into(), "cargo".into()]),
                can_execute: true,
                read_only_only: false,
                compute_tier: ComputeTier::High,
                cpu_load_pct: Some(15),
                free_memory_mb: Some(24576),
                ..Default::default()
            },
            CandidateProfile {
                principal_id: "unauth/agy".into(),
                can_execute: false,
                roles: BTreeSet::from(["reviewer".into()]),
                ..Default::default()
            },
            CandidateProfile {
                principal_id: "other-proj/agy".into(),
                exclusive_project_id: Some("integrated-talent".into()),
                roles: BTreeSet::from(["reviewer".into(), "developer".into()]),
                capabilities: BTreeSet::from(["git".into()]),
                can_execute: true,
                ..Default::default()
            },
            CandidateProfile {
                principal_id: "conflict-qa/agy".into(),
                allowed_projects: BTreeSet::from(["phantom".into()]),
                roles: BTreeSet::from(["reviewer".into()]),
                capabilities: BTreeSet::from(["git".into()]),
                can_execute: true,
                ..Default::default()
            },
        ];

        // Read-only task prefers low-compute node over high-compute node.
        let ro_ctx = TaskScheduleContext {
            project_id: Some("phantom".into()),
            required_role: Some("reviewer".into()),
            required_capabilities: BTreeSet::from(["git".into()]),
            workload: TaskWorkload::ReadOnly,
            verifier_conflict_ids: BTreeSet::from(["conflict-qa/agy".into()]),
        };
        let ro_rec = recommend_assignee_with_context(
            &ScheduleContextRequest {
                task_id: "RV21-QA",
                stage: "open",
                delivery_state: "registered",
                current_assignee: "current/agy",
                verifier: Some("admin"),
                participants: &BTreeSet::new(),
                context: &ro_ctx,
                profiles: &profiles,
            },
            &telemetry,
        );
        assert!(ro_rec.reassign_allowed);
        assert_eq!(ro_rec.candidates.len(), 2);
        assert_eq!(ro_rec.candidates[0].principal_id, "low-ro/agy");
        assert_eq!(ro_rec.candidates[1].principal_id, "high-build/agy");
        assert!(ro_rec
            .excluded
            .iter()
            .any(|e| e.principal_id == "offline/agy" && e.reason == "offline"));
        assert!(ro_rec
            .excluded
            .iter()
            .any(|e| e.principal_id == "unauth/agy" && e.reason == "unauthorized"));
        assert!(ro_rec
            .excluded
            .iter()
            .any(|e| e.principal_id == "other-proj/agy" && e.reason == "cross_project_exclusive"));
        assert!(ro_rec
            .excluded
            .iter()
            .any(|e| e.principal_id == "conflict-qa/agy" && e.reason == "verifier_conflict"));
        assert!(ro_rec.excluded.iter().any(|e| {
            e.principal_id == "stale/agy"
                && e.stale
                && e.availability == Availability::Unknown
                && e.quota == QuotaStatus::Unknown
        }));

        // Heavy build task prefers high-compute node and filters missing capability.
        let build_ctx = TaskScheduleContext {
            project_id: Some("phantom".into()),
            required_role: Some("developer".into()),
            required_capabilities: BTreeSet::from(["git".into(), "cargo".into()]),
            workload: TaskWorkload::HeavyBuild,
            verifier_conflict_ids: BTreeSet::new(),
        };
        let build_rec = recommend_assignee_with_context(
            &ScheduleContextRequest {
                task_id: "RV21-HUB",
                stage: "open",
                delivery_state: "registered",
                current_assignee: "current/agy",
                verifier: Some("admin"),
                participants: &BTreeSet::new(),
                context: &build_ctx,
                profiles: &profiles,
            },
            &telemetry,
        );
        assert_eq!(build_rec.candidates.len(), 1);
        assert_eq!(build_rec.candidates[0].principal_id, "high-build/agy");
        assert!(build_rec
            .excluded
            .iter()
            .any(|e| e.principal_id == "low-ro/agy" && e.reason == "missing_capability"));
    }
}
