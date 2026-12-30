use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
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
    pub candidates: Vec<ScheduleCandidate>,
    pub excluded: Vec<ExcludedCandidate>,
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
    let (reassign_allowed, blocked_reason) = if stage == "done" || stage == "cancelled" {
        (false, Some("closed".to_string()))
    } else if delivery_state != "registered" || stage != "open" {
        (false, Some("reconcile_required".to_string()))
    } else {
        (true, None)
    };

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

        let (tier, reason) = match (entry.availability, entry.quota) {
            (Availability::Online, QuotaStatus::Available) => (0, "online with available quota"),
            (Availability::Online, QuotaStatus::Low) => (1, "online with low quota"),
            (Availability::Online, QuotaStatus::Unknown) => (2, "online (quota unknown)"),
            (Availability::Busy, QuotaStatus::Available) => (3, "busy with available quota"),
            (Availability::Busy, _) => (4, "busy"),
            (Availability::WaitingConfirmation, _) => (5, "waiting confirmation"),
            _ => (6, "limited availability"),
        };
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

        // Unreconciled delivery (unknown / injected) forbids reassignment!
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
    }
}
