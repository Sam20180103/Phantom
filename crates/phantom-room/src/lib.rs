//! Room v2 authority. Host paths and terminal operations stay on peers.
pub mod policy;
pub mod schedule;
mod store;
mod transport;
pub use policy::{
    evaluate_capabilities, evaluate_dispatch, normalize_remote_url, parse_repo_policy_sanitized,
    parse_repo_policy_strict, AgentRole, DispatchDecision, DispatchEvaluation, DispatchMode,
    DispatchRequest, EffectiveCapabilities, HubProjectGrant, PolicyDenyReason, PolicyError,
    ProjectId, ProjectIdentity, RepoPolicyParseResult, RepoPolicyPreferences,
};
pub use schedule::{
    Availability, EvaluatedTelemetry, ExcludedCandidate, QuotaStatus, ScheduleCandidate,
    ScheduleRecommendation, TelemetryReport,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as V};
use std::collections::{BTreeMap, BTreeSet};
pub use store::Hub;
pub use transport::{requested, AuthIdentity, Credential, DynamicAuth, Service};

type Result<T> = std::result::Result<T, &'static str>;
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Human,
    Device,
    Agent,
    ExternalBot,
}
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Debug)]
pub enum Scope {
    #[serde(rename = "chat")]
    Chat,
    #[serde(rename = "task:write")]
    Write,
    #[serde(rename = "task:verify")]
    Verify,
    #[serde(rename = "decision:approve")]
    Approve,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Principal {
    pub principal_id: String,
    pub kind: Kind,
    pub scopes: Vec<Scope>,
}
impl Principal {
    fn has(&self, s: Scope) -> bool {
        self.scopes.contains(&s) && !(self.kind == Kind::Device && s == Scope::Verify)
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    v: u8,
    room_id: String,
    task_id: String,
    kind: String,
    data: V,
    request_id: Option<String>,
    expected_version: Option<u64>,
    delivery_id: Option<String>,
    attempt: Option<u64>,
    recipient: Option<String>,
    event_id: Option<String>,
}
fn check(ok: bool, err: &'static str) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(err)
    }
}
fn field<'a>(v: &'a V, k: &str) -> Result<&'a str> {
    v[k].as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or("invalid")
}
fn list<'a>(v: &'a V, k: &str) -> Result<&'a Vec<V>> {
    v[k].as_array().filter(|a| !a.is_empty()).ok_or("invalid")
}
fn includes(a: &V, s: &str) -> bool {
    a.as_array().is_some_and(|a| a.iter().any(|x| x == s))
}

fn valid_context_kind(kind: &str) -> bool {
    matches!(
        kind,
        "requirement" | "prototype" | "dictionary" | "contract" | "acceptance" | "decision"
    )
}

fn valid_rel_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 256
        && !path.starts_with('/')
        && !path.contains(['\\', '\0'])
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

pub(crate) fn validate_context_refs(refs: &V) -> Result<()> {
    let items = refs.as_array().ok_or("invalid")?;
    let mut seen = BTreeSet::new();
    for item in items {
        let kind = field(item, "kind")?;
        let repo = field(item, "repo")?;
        let path = field(item, "path")?;
        let rev = field(item, "rev")?;
        check(
            valid_context_kind(kind)
                && repo.len() <= 128
                && valid_rel_path(path)
                && rev.len() <= 128
                && seen.insert((repo.to_owned(), path.to_owned())),
            "invalid",
        )?;
    }
    Ok(())
}

fn validate_collaboration(collab: &V, assignee: &str) -> Result<()> {
    let mode = field(collab, "mode")?;
    match mode {
        "solo" => {
            if collab.get("worktree_id").is_some() {
                let wt = field(collab, "worktree_id")?;
                check(wt.len() <= 128, "invalid")?;
            }
            Ok(())
        }
        "blind_review" => {
            let group = field(collab, "blind_group")?;
            check(group.len() <= 128, "invalid")?;
            let reviewers = list(collab, "reviewers")?;
            check(
                reviewers
                    .iter()
                    .all(|r| r.as_str().is_some_and(|s| !s.trim().is_empty() && s != assignee)),
                "invalid",
            )?;
            check(
                collab
                    .get("revealed")
                    .is_none_or(|v| v.as_bool() == Some(false)),
                "invalid",
            )?;
            Ok(())
        }
        "sharded" => {
            let shards = list(collab, "shards")?;
            let mut ids = BTreeSet::new();
            for shard in shards {
                let sid = field(shard, "shard_id")?;
                let scope = field(shard, "input_scope")?;
                check(
                    sid.len() <= 64 && scope.len() <= 256 && ids.insert(sid.to_owned()),
                    "invalid",
                )?;
            }
            Ok(())
        }
        "unified_arbiter" => {
            let arbiter = field(collab, "arbiter")?;
            check(arbiter.len() <= 128 && arbiter != assignee, "invalid")?;
            let candidates = list(collab, "candidates")?;
            let mut ids = BTreeSet::new();
            for cand in candidates {
                let cid = field(cand, "candidate_id")?;
                let rev = field(cand, "rev")?;
                let summary = field(cand, "summary")?;
                check(
                    cid.len() <= 64
                        && rev.len() <= 128
                        && summary.len() <= 512
                        && ids.insert(cid.to_owned()),
                    "invalid",
                )?;
            }
            Ok(())
        }
        _ => Err("invalid"),
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Task {
    creator: String,
    spec: V,
    version: u64,
    stage: String,
    attempt: u64,
    delivery_id: String,
    delivery: String,
    intent: bool,
    verified: BTreeSet<String>,
    cards: BTreeMap<String, V>,
    retries: u8,
    participants: BTreeSet<String>,
    #[serde(default)]
    paused: bool,
    #[serde(default)]
    pause_reason: String,
    #[serde(default)]
    context_diffs: Vec<V>,
    #[serde(default)]
    revealed: bool,
    #[serde(default)]
    shard_reports: BTreeMap<String, V>,
    #[serde(default)]
    arbitration: Option<V>,
}
impl Task {
    fn owner(&self) -> &str {
        self.spec["assignee"].as_str().unwrap_or_default()
    }
    fn collaboration_mode(&self) -> &str {
        self.spec["collaboration"]["mode"]
            .as_str()
            .unwrap_or("solo")
    }
    fn should_blind_for(&self, p: &Principal) -> bool {
        self.collaboration_mode() == "blind_review"
            && !self.revealed
            && self.creator != p.principal_id
            && self.owner() != p.principal_id
    }
    fn can_read(&self, p: &Principal) -> bool {
        let id = &p.principal_id;
        self.creator == *id
            || self.owner() == id
            || self.spec["verifier"] == *id && p.has(Scope::Verify)
            || self.cards.values().any(|c| {
                includes(&c["approvers"], id) && p.kind == Kind::Human && p.has(Scope::Approve)
            })
            || (self.collaboration_mode() == "blind_review"
                && p.kind != Kind::Device
                && (p.has(Scope::Verify) || p.has(Scope::Write))
                && includes(&self.spec["collaboration"]["reviewers"], id))
            || (self.collaboration_mode() == "unified_arbiter"
                && p.kind == Kind::Human
                && (p.has(Scope::Approve) || p.has(Scope::Verify))
                && self.spec["collaboration"]["arbiter"] == *id)
    }
    fn authorize(&self, p: &Principal, k: &str, receipt: bool) -> Result<()> {
        let id = &p.principal_id;
        let is_human_admin_verifier = p.kind == Kind::Human
            && p.has(Scope::Write)
            && p.has(Scope::Approve)
            && self.spec["verifier"] == *id;
        let ok = if receipt {
            matches!(p.kind, Kind::Agent | Kind::ExternalBot) && self.participants.contains(id)
        } else {
            match k {
                "task.create" => p.has(Scope::Write),
                "task.verify" => {
                    p.has(Scope::Verify)
                        && self.spec["verifier"] == *id
                        && !self.participants.contains(id)
                }
                "decision.resolve" => {
                    p.kind == Kind::Human && p.has(Scope::Approve) && self.can_read(p)
                }
                "task.resume" => {
                    p.kind == Kind::Human
                        && p.has(Scope::Write)
                        && (self.creator == *id || self.owner() == id || is_human_admin_verifier)
                }
                "collaboration.reveal" => p.has(Scope::Write) && self.creator == *id,
                "collaboration.arbitrate" => {
                    p.kind == Kind::Human
                        && (p.has(Scope::Approve) || p.has(Scope::Verify))
                        && self.collaboration_mode() == "unified_arbiter"
                        && self.spec["collaboration"]["arbiter"] == *id
                }
                _ => {
                    p.has(Scope::Write)
                        && (self.creator == *id || self.owner() == id || is_human_admin_verifier)
                }
            }
        };
        check(ok, "forbidden")
    }
    fn has_blocking_decision(&self) -> bool {
        self.cards
            .values()
            .any(|c| c["status"] != "resolved" || c["choice_id"] == "reject")
    }
    fn blocked(&self) -> bool {
        self.paused || self.has_blocking_decision()
    }
    fn register(&mut self, id: String) {
        self.attempt += 1;
        self.delivery_id = id;
        self.delivery = "registered".into();
        self.retries = 0;
        self.participants.insert(self.owner().to_owned());
        self.verified.clear();
        self.intent = false;
    }
    fn command(&mut self, p: &Principal, m: &Envelope) -> Result<(&'static str, V)> {
        let d = &m.data;
        let valid = |yes| check(yes, "invalid");
        check(self.stage != "cancelled", "cancelled")?;
        check(self.version > 0 || m.kind == "task.create", "invalid")?;
        check(self.stage != "done", "closed")?;
        if m.kind != "decision.resolve" {
            check(m.expected_version == Some(self.version), "version_conflict")?;
        }
        let k = match m.kind.as_str() {
            "task.create" => {
                valid(self.version == 0)?;
                for key in ["workspace_id", "goal", "assignee"] {
                    field(d, key)?;
                }
                for key in ["scope", "acceptance"] {
                    valid(
                        list(d, key)?
                            .iter()
                            .all(|x| x.as_str().is_some_and(|s| !s.trim().is_empty())),
                    )?;
                }
                for key in ["depends_on", "forbidden", "artifacts"] {
                    valid(d.get(key).is_none_or(V::is_array))?;
                }
                if d.get("verifier").is_some() {
                    valid(field(d, "verifier")? != field(d, "assignee")?)?;
                }
                if let Some(refs) = d.get("context_refs") {
                    validate_context_refs(refs)?;
                }
                if let Some(collab) = d.get("collaboration") {
                    validate_collaboration(collab, field(d, "assignee")?)?;
                }
                let mut refs = BTreeSet::new();
                for a in d["artifacts"].as_array().into_iter().flatten() {
                    let name = field(a, "ref")?;
                    let sha = field(a, "sha256")?;
                    valid(
                        refs.insert(name)
                            && name.split('/').all(|part| !matches!(part, "" | "." | ".."))
                            && !name.contains(['\\', ':'])
                            && sha.len() == 64
                            && sha
                                .bytes()
                                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                            && a["bytes"].is_u64()
                            && a["required"].is_boolean(),
                    )?;
                }
                self.creator = p.principal_id.clone();
                self.spec = d.clone();
                self.stage = "open".into();
                "task.created"
            }
            "task.link_message" => {
                valid(
                    d.as_object().is_some_and(|v| v.len() == 1)
                        && d.get("source_message").is_some(),
                )?;
                "task.message_linked"
            }
            "task.cancel" => {
                field(d, "reason")?;

                self.stage = "cancelled".into();
                "task.cancelled"
            }
            "task.reassign" => {
                field(d, "reason")?;
                field(d, "assignee")?;
                check(
                    self.delivery == "registered" && self.stage == "open",
                    "reconcile_required",
                )?;
                valid(d["assignee"] != self.spec["verifier"])?;
                self.spec["assignee"] = d["assignee"].clone();
                return Ok((
                    "task.reassigned",
                    json!({"assignee":d["assignee"],"reason":d["reason"],"attempt":self.attempt+1}),
                ));
            }
            "task.set_verifier" => {
                let id = field(d, "verifier")?;
                valid(!self.participants.contains(id) && self.creator == p.principal_id)?;
                self.spec["verifier"] = json!(id);
                "task.verifier_set"
            }
            "task.verify" => {
                check(self.stage == "in_review" && !self.blocked(), "blocked")?;
                valid(
                    list(d, "evidence")?
                        .iter()
                        .all(|item| item.as_str().is_some_and(|s| !s.trim().is_empty())),
                )?;
                match field(d, "verdict")? {
                    "accept" => {
                        self.stage = "done".into();
                        return Ok(("task.accepted", json!({"evidence":d["evidence"]})));
                    }
                    "return" => {
                        field(d, "reason")?;
                        self.stage = "in_progress".into();
                        "task.returned"
                    }
                    _ => return Err("invalid"),
                }
            }
            "delivery.retry" | "delivery.reconcile" => {
                valid(d["delivery_id"] == self.delivery_id)?;
                if m.kind == "delivery.reconcile" {
                    check(
                        matches!(self.delivery.as_str(), "unknown" | "injected"),
                        "invalid",
                    )?;
                    return Ok(("", V::Null));
                }
                check(self.delivery == "registered", "reconcile_required")?;
                check(self.retries < 3, "retry_limit")?;
                self.retries += 1;
                return Ok(("retry_scheduled", json!({})));
            }
            "decision.open" | "decision.revise" => {
                let id = field(d, "decision_id")?;
                for key in [
                    "subject_ref",
                    "background",
                    "recommended",
                    "rationale",
                    "no_action",
                ] {
                    field(d, key)?;
                }
                valid(matches!(
                    field(d, "category")?,
                    "scope" | "prototype" | "policy" | "first_run" | "final_acceptance"
                ))?;
                let rev = d["revision"].as_u64().filter(|n| *n > 0).ok_or("invalid")?;
                let choices = list(d, "choices")?;
                let mut ids = BTreeSet::new();
                for c in choices {
                    field(c, "label")?;
                    field(c, "impact")?;
                    valid(ids.insert(field(c, "choice_id")?))?;
                }
                valid(ids.contains(field(d, "recommended")?) && ids.len() >= 2)?;
                list(d, "evidence")?;
                valid(
                    list(d, "approvers")?
                        .iter()
                        .all(|a| a.as_str().is_some_and(|id| !id.is_empty())),
                )?;
                valid(d.get("status").is_none() && d.get("choice_id").is_none())?;
                valid(list(d, "blocks")?.as_slice() == [m.task_id.as_str()])?;
                let kind = match (m.kind.as_str(), self.cards.get(id)) {
                    ("decision.open", None) => "decision.opened",
                    ("decision.revise", Some(old))
                        if old["revision"].as_u64().is_some_and(|n| n < rev) =>
                    {
                        "decision.revised"
                    }
                    _ => return Err("revision_conflict"),
                };
                let mut card = d.clone();
                card["status"] = json!("pending");

                self.cards.insert(id.into(), card);
                kind
            }
            "decision.resolve" => {
                let card = self
                    .cards
                    .get_mut(field(d, "decision_id")?)
                    .ok_or("forbidden")?;
                check(includes(&card["approvers"], &p.principal_id), "forbidden")?;
                check(
                    card["revision"] == d["expected_revision"],
                    "revision_conflict",
                )?;
                check(card["status"] == "pending", "already_resolved")?;
                field(d, "reason")?;
                let choice = field(d, "choice_id")?;
                valid(
                    list(card, "choices")?
                        .iter()
                        .any(|c| c["choice_id"] == choice),
                )?;
                card["status"] = json!("resolved");
                card["choice_id"] = json!(choice);
                let mut out = d.clone();
                out["revision"] = card["revision"].clone();
                return Ok(("decision.resolved", out));
            }
            "task.resume" => {
                valid(self.paused)?;
                check(!self.has_blocking_decision(), "blocked")?;
                field(d, "reason")?;
                let mut resumed = d.clone();
                if let Some(mut refs) = self.spec.get("context_refs").cloned() {
                    for item in refs.as_array_mut().ok_or("invalid")? {
                        if let Some(diff) = self.context_diffs.iter().find(|diff| {
                            item["repo"] == diff["repo"] && item["path"] == diff["path"]
                        }) {
                            item["rev"] = diff["to_rev"].clone();
                        }
                    }
                    check(
                        d.get("context_refs").is_none_or(|explicit| explicit == &refs),
                        "revision_conflict",
                    )?;
                    self.spec["context_refs"] = refs.clone();
                    resumed["context_refs"] = refs;
                } else if let Some(refs) = d.get("context_refs") {
                    validate_context_refs(refs)?;
                    self.spec["context_refs"] = refs.clone();
                }
                self.paused = false;
                self.pause_reason.clear();
                self.context_diffs.clear();
                return Ok(("task.resumed", resumed));
            }
            "collaboration.reveal" => {
                valid(self.collaboration_mode() == "blind_review" && !self.revealed)?;
                field(d, "reason")?;
                self.revealed = true;
                "collaboration.revealed"
            }
            "collaboration.arbitrate" => {
                valid(self.collaboration_mode() == "unified_arbiter")?;
                check(!self.paused, "blocked")?;
                field(d, "rationale")?;
                let selected = field(d, "selected_candidate")?;
                let declared: BTreeSet<&str> = self.spec["collaboration"]["candidates"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|c| c["candidate_id"].as_str())
                    .collect();
                valid(selected == "none" || declared.contains(selected))?;
                let cited = list(d, "cited_candidates")?;
                let cited_set: BTreeSet<&str> = cited.iter().filter_map(V::as_str).collect();
                valid(cited_set.len() == cited.len() && declared.is_subset(&cited_set))?;
                let missing = d.get("missing_evidence").and_then(V::as_array).ok_or("invalid")?;
                valid(missing.iter().all(|m| m.as_str().is_some_and(|s| !s.trim().is_empty())))?;
                self.arbitration = Some(json!({
                    "arbiter": p.principal_id,
                    "selected_candidate": selected,
                    "cited_candidates": cited,
                    "missing_evidence": missing,
                    "rationale": d["rationale"],
                }));
                "collaboration.arbitrated"
            }
            _ => return Err("unsupported"),
        };
        Ok((k, d.clone()))
    }
    fn receipt(&mut self, p: &Principal, m: &Envelope) -> Result<()> {
        let d = &m.data;
        let k = m.kind.as_str();
        let state = self.delivery.as_str();
        let ready = self.spec["artifacts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|a| a["required"] == true)
            .all(|a| {
                self.verified
                    .contains(a["ref"].as_str().unwrap_or_default())
            });
        let baseline = self
            .spec
            .get("baseline")
            .or(self.spec.get("context_version"));
        let valid = |yes| check(yes, "invalid_transition");
        check(self.stage != "cancelled" && self.stage != "done", "closed")?;
        if matches!(k, "injection_intent" | "started" | "submitted" | "shard.report") {
            check(!self.blocked(), "blocked")?;
        }
        match k {
            "peer_stored" => valid(state == "registered")?,
            "artifact_verified" | "artifact_failed" => {
                valid(state == "peer_stored" && !self.intent)?;
                let name = field(d, "ref")?;
                let a = list(&self.spec, "artifacts")?
                    .iter()
                    .find(|a| a["ref"] == name)
                    .ok_or("invalid")?;
                if k == "artifact_failed" {
                    field(d, "reason")?;
                    self.verified.remove(name);
                } else {
                    check(
                        a["sha256"] == d["sha256"] && a["bytes"] == d["bytes"],
                        "digest_mismatch",
                    )?;
                    self.verified.insert(name.into());
                }
                return Ok(());
            }
            "injection_intent" => {
                valid(p.kind == Kind::Agent && state == "peer_stored" && ready && !self.intent)?;
                self.intent = true;
                return Ok(());
            }
            "injected" => {
                valid(self.intent && matches!(state, "peer_stored" | "unknown"))?;
                if state == "unknown" {
                    field(d, "evidence")?;
                }
            }
            "unknown" => {
                field(d, "reason")?;
                valid(self.intent && matches!(state, "peer_stored" | "injected"))?;
            }
            "acked" => {
                if state == "unknown" {
                    field(d, "evidence")?;
                }
                valid(
                    ready
                        && (matches!(state, "injected" | "unknown")
                            || state == "peer_stored" && p.kind == Kind::ExternalBot),
                )?;
                check(
                    baseline.is_none_or(|b| d["baseline"] == *b),
                    "baseline_mismatch",
                )?;
            }
            "started" => {
                valid(state == "acked" && self.stage == "open" && ready)?;
                check(
                    baseline.is_none_or(|b| d["baseline"] == *b),
                    "baseline_mismatch",
                )?;
                valid(field(d, "worktree_id").is_ok() || field(d, "context").is_ok())?;
                if self.collaboration_mode() == "solo" {
                    if let Some(bound) = self.spec["collaboration"]["worktree_id"].as_str() {
                        valid(d["worktree_id"].as_str() == Some(bound))?;
                    }
                }
                self.stage = "in_progress".into();
                return Ok(());
            }
            "shard.report" => {
                valid(self.stage == "in_progress" && self.collaboration_mode() == "sharded")?;
                let sid = field(d, "shard_id")?;
                let exists = self.spec["collaboration"]["shards"]
                    .as_array()
                    .is_some_and(|shards| shards.iter().any(|s| s["shard_id"] == sid));
                valid(exists)?;
                field(d, "input")?;
                field(d, "command")?;
                valid(d["exit_code"].is_i64())?;
                field(d, "summary")?;
                self.shard_reports.insert(sid.to_owned(), d.clone());
                return Ok(());
            }
            "submitted" => {
                valid(
                    self.stage == "in_progress"
                        && ["changes", "artifacts", "checks", "gaps"]
                            .iter()
                            .all(|f| d[f].is_array()),
                )?;
                if self.collaboration_mode() == "sharded" {
                    let gaps: Vec<&str> = d["gaps"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(V::as_str)
                        .collect();
                    let all_accounted = self.spec["collaboration"]["shards"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|s| s["shard_id"].as_str())
                        .all(|sid| {
                            self.shard_reports.contains_key(sid)
                                || gaps.iter().any(|g| g.contains(sid))
                        });
                    valid(all_accounted)?;
                }
                self.stage = "in_review".into();
                return Ok(());
            }
            _ => return Err("unsupported"),
        }
        self.delivery = k.into();
        Ok(())
    }
}
