use super::*;
use rusqlite::{params, Connection, OptionalExtension};
use std::{fs::File, path::Path};

pub struct Hub {
    db: Connection,
    _lock: File,
    pub(crate) room: String,
}
fn db<T>(r: rusqlite::Result<T>) -> Result<T> {
    r.map_err(|_| "storage_error")
}
fn load(conn: &Connection, id: &str) -> Result<Task> {
    let raw: Option<String> = db(conn
        .query_row("SELECT state FROM tasks WHERE id=?", [id], |r| r.get(0))
        .optional())?;
    match raw {
        Some(s) => serde_json::from_str(&s).map_err(|_| "storage_error"),
        None => Ok(Task::default()),
    }
}
fn uid(c: &Connection) -> Result<String> {
    db(c.query_row("SELECT lower(hex(randomblob(16)))", [], |r| r.get(0)))
}
impl Hub {
    pub fn open(dir: &Path, room: &str) -> Result<Self> {
        check(!room.is_empty(), "invalid")?;
        std::fs::create_dir_all(dir).map_err(|_| "data_directory")?;
        let lock = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join("room.lock"))
            .map_err(|_| "data_directory")?;
        lock.try_lock().map_err(|_| "already_locked")?;
        let conn = db(Connection::open(dir.join("room.sqlite3")))?;
        let mode: String = db(conn.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0)))?;
        check(mode == "wal", "wal_unavailable")?;
        db(conn.execute_batch("PRAGMA synchronous=FULL;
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
 CREATE TABLE IF NOT EXISTS agent_telemetry(principal_id TEXT PRIMARY KEY,body TEXT NOT NULL);"))?;
        db(conn.execute("INSERT OR IGNORE INTO authority VALUES(1,?)", [room]))?;
        check(
            db(
                conn.query_row("SELECT room FROM authority WHERE id=1", [], |r| {
                    r.get::<_, String>(0)
                }),
            )? == room,
            "wrong_room",
        )?;
        Ok(Self {
            db: conn,
            _lock: lock,
            room: room.into(),
        })
    }
    #[cfg(test)]
    fn write(&mut self, p: &Principal, input: &V, receipt: bool) -> V {
        self.write_checked(p, input, receipt, true)
    }
    pub(crate) fn write_checked(
        &mut self,
        p: &Principal,
        input: &V,
        receipt: bool,
        supports_files: bool,
    ) -> V {
        let id = if receipt { "event_id" } else { "request_id" };
        let mut out = self
            .apply(p, input, receipt, supports_files)
            .unwrap_or_else(|err| json!({"result":err}));
        if matches!(
            out["result"].as_str(),
            Some("version_conflict" | "revision_conflict" | "already_resolved")
        ) {
            if let Some(tid) = input["task_id"].as_str() {
                if let Ok(task) = load(&self.db, tid) {
                    if task.can_read(p) {
                        out["version"] = json!(task.version);
                        if let Some(card) = input["data"]["decision_id"]
                            .as_str()
                            .and_then(|id| task.cards.get(id))
                        {
                            out["revision"] = card["revision"].clone();
                        }
                    }
                }
            }
        }
        out["kind"] = json!("write_response");
        out["v"] = json!(2);
        out["room_id"] = json!(self.room);
        out["task_id"] = input["task_id"].clone();
        out[id] = input[id].clone();
        out
    }
    fn apply(
        &mut self,
        p: &Principal,
        input: &V,
        receipt: bool,
        supports_files: bool,
    ) -> Result<V> {
        let m: Envelope = serde_json::from_value(input.clone()).map_err(|_| "invalid")?;
        check(
            m.v == 2
                && m.room_id == self.room
                && m.data.is_object()
                && !m.task_id.trim().is_empty(),
            "invalid",
        )?;
        let actor = &p.principal_id;
        let tid = &m.task_id;
        let key = if receipt {
            check(
                m.request_id.is_none()
                    && m.expected_version.is_none()
                    && m.recipient.as_ref() == Some(actor),
                "forbidden",
            )?;
            format!("e:{}", field(input, "event_id")?)
        } else {
            check(
                m.event_id.is_none()
                    && m.recipient.is_none()
                    && m.delivery_id.is_none()
                    && m.attempt.is_none(),
                "invalid",
            )?;
            format!("r:{}", field(input, "request_id")?)
        };
        let tx = db(self.db.transaction())?;
        if !receipt && m.kind == "context.changed" {
            return Self::apply_context_changed(&self.room, tx, p, input, &m, &key);
        }
        let mut t = load(&tx, tid)?;
        t.authorize(p, &m.kind, receipt)?;
        if m.kind == "decision.resolve" {
            check(
                t.cards
                    .get(field(&m.data, "decision_id")?)
                    .is_some_and(|c| includes(&c["approvers"], actor)),
                "forbidden",
            )?;
        }
        let prior: Option<(String, String)> = db(tx
            .query_row(
                "SELECT input,response FROM writes WHERE actor=? AND id=?",
                params![actor, key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional())?;
        if let Some((old, response)) = prior {
            check(
                serde_json::from_str::<V>(&old).map_err(|_| "storage_error")? == *input,
                "idempotency_conflict",
            )?;
            let mut out: V = serde_json::from_str(&response).map_err(|_| "storage_error")?;
            out["result"] = json!("replay");
            return Ok(out);
        }
        if let Some(eid) = m.event_id.as_ref() {
            check(
                !db(tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM events WHERE event_id=?)",
                    [eid],
                    |r| r.get::<_, bool>(0),
                ))?,
                "idempotency_conflict",
            )?;
        }
        let mut events = vec![];
        let mut result = "ok";
        if receipt {
            let attempt = m.attempt.ok_or("invalid")?;
            if attempt < t.attempt {
                let existed: bool = db(tx.query_row(
                    "SELECT EXISTS(
                        SELECT 1 FROM events WHERE task=?
                        AND json_extract(body,'$.kind')='registered'
                        AND json_extract(body,'$.attempt')=?
                        AND json_extract(body,'$.recipient')=?
                        AND json_extract(body,'$.delivery_id')=?
                    )",
                    params![tid, attempt, actor, m.delivery_id],
                    |r| r.get(0),
                ))?;
                check(existed, "forbidden")?;
                db(tx.execute(
                    "INSERT INTO late VALUES(?,?)",
                    params![actor, input.to_string()],
                ))?;
                result = "audit_only";
            } else {
                check(
                    t.owner() == actor
                        && attempt == t.attempt
                        && m.delivery_id.as_ref() == Some(&t.delivery_id),
                    "forbidden",
                )?;
                t.receipt(p, &m)?;
                let event_kind = if m.kind == "shard.report" {
                    "shard.reported"
                } else {
                    m.kind.as_str()
                };
                events.push((event_kind, actor.as_str(), m.data.clone(), true));
                db(tx.execute("DELETE FROM outbox WHERE task=?", [tid]))?;
            }
        } else {
            let (k, data) = t.command(p, &m)?;
            if matches!(k, "task.created" | "task.message_linked") {
                if let Some(src) = data.get("source_message") {
                    let epoch = field(src, "epoch")?;
                    let seq = src["seq"].as_u64().ok_or("invalid")?;
                    check(
                        src.as_object().is_some_and(|obj| obj.len() == 2)
                            && epoch.len() <= 64
                            && epoch
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                            && (1..=9_007_199_254_740_991).contains(&seq),
                        "invalid",
                    )?;
                    check(
                        db(tx.execute(
                            "INSERT OR IGNORE INTO message_links VALUES(?,?,?,?,?)",
                            params![tid, actor, t.owner(), epoch, seq],
                        ))? == 1,
                        "already_linked",
                    )?;
                }
            }
            if k == "task.created" {
                for dep in data["depends_on"].as_array().into_iter().flatten() {
                    let parent = load(&tx, dep.as_str().ok_or("invalid")?)?;
                    check(
                        parent.can_read(p) && parent.stage == "done",
                        "dependency_pending",
                    )?;
                }
            }
            if !k.is_empty() {
                let retry = k == "retry_scheduled";
                events.push((k, if retry { "hub" } else { actor.as_str() }, data, retry));
            }
            if matches!(k, "task.created" | "task.reassigned") {
                if t.spec["artifacts"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|x| x["required"] == true))
                {
                    check(supports_files, "unsupported")?;
                }
                t.register(uid(&tx)?);
                events.push(("registered", "hub", json!({}), true));
            }
            match k {
                "task.created" | "task.reassigned" | "retry_scheduled" | "" => {
                    let action = if k.is_empty() {
                        "reconcile"
                    } else {
                        "dispatch"
                    };
                    db(tx.execute(
                        "INSERT OR REPLACE INTO outbox VALUES(?,?,?,?)",
                        params![tid, t.owner(), t.delivery_id, action],
                    ))?;
                }
                "task.resumed" => {
                    if t.stage == "open" && t.delivery == "registered" && !t.blocked() {
                        db(tx.execute(
                            "INSERT OR REPLACE INTO outbox VALUES(?,?,?,?)",
                            params![tid, t.owner(), t.delivery_id, "dispatch"],
                        ))?;
                    }
                }
                "task.cancelled" => {
                    db(tx.execute("DELETE FROM outbox WHERE task=?", [tid]))?;
                }
                _ => {}
            }
        }
        for (kind, who, data, delivery) in events {
            let eid = match &m.event_id {
                Some(id) => id.clone(),
                None => uid(&tx)?,
            };
            t.version += 1;
            let mut e = json!({"v":2,"room_id":self.room,"task_id":tid,"kind":kind,"data":data,"actor_id":who,"event_id":eid,"version":t.version});
            if delivery {
                e["attempt"] = json!(t.attempt);
                e["recipient"] = json!(t.owner());
                e["delivery_id"] = json!(t.delivery_id);
            }
            db(tx.execute(
                "INSERT INTO events(task,event_id,body)
                 VALUES(?,?,json_set(?,'$.at',strftime('%Y-%m-%dT%H:%M:%fZ','now')))",
                params![tid, eid, e.to_string()],
            ))?;
        }
        db(tx.execute(
            "INSERT OR REPLACE INTO tasks VALUES(?,?)",
            params![tid, serde_json::to_string(&t).map_err(|_| "storage_error")?],
        ))?;
        let out = json!({"result":result,"version":t.version});
        db(tx.execute(
            "INSERT INTO writes VALUES(?,?,?,?)",
            params![actor, key, input.to_string(), out.to_string()],
        ))?;
        db(tx.commit())?;
        Ok(out)
    }
fn apply_context_changed(
    room: &str,
    tx: rusqlite::Transaction<'_>,
    p: &Principal,
    input: &V,
    m: &Envelope,
    key: &str,
) -> Result<V> {
        check(p.kind == Kind::Human && p.has(Scope::Write), "forbidden")?;
        let actor = &p.principal_id;
        let prior: Option<(String, String)> = db(tx
            .query_row(
                "SELECT input,response FROM writes WHERE actor=? AND id=?",
                params![actor, key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional())?;
        if let Some((old, response)) = prior {
            check(
                serde_json::from_str::<V>(&old).map_err(|_| "storage_error")? == *input,
                "idempotency_conflict",
            )?;
            let mut out: V = serde_json::from_str(&response).map_err(|_| "storage_error")?;
            out["result"] = json!("replay");
            return Ok(out);
        }

        let reason = field(&m.data, "reason")?;
        let raw_changes = list(&m.data, "changes")?;
        let mut parsed_changes = Vec::with_capacity(raw_changes.len());
        for c in raw_changes {
            let kind = field(c, "kind")?;
            let repo = field(c, "repo")?;
            let path = field(c, "path")?;
            let to_rev = field(c, "to_rev")?;
            check(
                valid_context_kind(kind)
                    && repo.len() <= 128
                    && valid_rel_path(path)
                    && to_rev.len() <= 128,
                "invalid",
            )?;
            let from_rev = c.get("from_rev").and_then(V::as_str);
            parsed_changes.push((kind.to_owned(), repo.to_owned(), path.to_owned(), from_rev.map(str::to_owned), to_rev.to_owned(), c.clone()));
        }
        check(
            m.data.get("invalidate_decisions").is_none_or(|v| v == true),
            "invalid",
        )?;

        let mut all_tasks: BTreeMap<String, Task> = BTreeMap::new();
        {
            let mut q = db(tx.prepare("SELECT id,state FROM tasks ORDER BY id"))?;
            let mut rows = db(q.query([]))?;
            while let Some(row) = db(rows.next())? {
                let id: String = db(row.get(0))?;
                let state: String = db(row.get(1))?;
                let task: Task = serde_json::from_str(&state).map_err(|_| "storage_error")?;
                all_tasks.insert(id, task);
            }
        }

        // 1. Direct context_refs matches across all tasks (including done parents as dependency seeds).
        let mut direct_diffs: BTreeMap<String, Vec<V>> = BTreeMap::new();
        let mut dependents: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (id, t) in &all_tasks {
            for dep in t.spec["depends_on"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(V::as_str)
            {
                dependents.entry(dep.to_owned()).or_default().push(id.clone());
            }
            let mut matched = Vec::new();
            for cref in t.spec["context_refs"].as_array().into_iter().flatten() {
                let Some(repo) = cref["repo"].as_str() else { continue };
                let Some(path) = cref["path"].as_str() else { continue };
                let Some(rev) = cref["rev"].as_str() else { continue };
                for (kind, c_repo, c_path, _from_rev, to_rev, _) in &parsed_changes {
                    if repo == c_repo && path == c_path && rev != to_rev {
                        matched.push(json!({
                            "kind": kind,
                            "repo": c_repo,
                            "path": c_path,
                            "from_rev": rev,
                            "to_rev": to_rev,
                        }));
                    }
                }
            }
            if !matched.is_empty() {
                direct_diffs.insert(id.clone(), matched);
            }
        }

        // 2. Cycle-safe BFS over dependency graph so downstream dependent tasks also pause.
        let mut queue: std::collections::VecDeque<String> = direct_diffs.keys().cloned().collect();
        let mut affected_set: BTreeSet<String> = direct_diffs.keys().cloned().collect();
        let mut via_deps: BTreeMap<String, Vec<String>> = BTreeMap::new();
        while let Some(parent_id) = queue.pop_front() {
            if let Some(children) = dependents.get(&parent_id) {
                for child_id in children {
                    via_deps
                        .entry(child_id.clone())
                        .or_default()
                        .push(parent_id.clone());
                    if affected_set.insert(child_id.clone()) {
                        queue.push_back(child_id.clone());
                    }
                }
            }
        }

        let mut paused_tasks: Vec<String> = Vec::new();
        let mut invalidated_decisions: Vec<V> = Vec::new();
        let fallback_changes: Vec<V> = parsed_changes.iter().map(|c| c.5.clone()).collect();

        for task_id in affected_set {
            let Some(t) = all_tasks.get_mut(&task_id) else { continue };
            if t.stage == "done" || t.stage == "cancelled" {
                continue;
            }
            if t.creator != *actor && t.owner() != actor {
                continue;
            }
            let mut diffs = direct_diffs
                .get(&task_id)
                .cloned()
                .unwrap_or_else(|| fallback_changes.clone());
            let via = via_deps.get(&task_id).cloned().unwrap_or_default();

            // Do not discard another document's pending change before resume.
            for previous in &t.context_diffs {
                if !diffs.iter().any(|diff| {
                    diff["repo"] == previous["repo"] && diff["path"] == previous["path"]
                }) {
                    diffs.push(previous.clone());
                }
            }
            t.paused = true;
            t.pause_reason = reason.to_owned();
            t.context_diffs = diffs.clone();

            let pause_eid = uid(&tx)?;
            t.version += 1;
            let pause_ev = json!({
                "v": 2,
                "room_id": room,
                "task_id": task_id,
                "kind": "task.paused",
                "data": {
                    "reason": reason,
                    "changes": diffs,
                    "via_dependencies": via,
                },
                "actor_id": actor,
                "event_id": pause_eid,
                "version": t.version,
            });
            db(tx.execute(
                "INSERT INTO events(task,event_id,body)
                 VALUES(?,?,json_set(?,'$.at',strftime('%Y-%m-%dT%H:%M:%fZ','now')))",
                params![task_id, pause_eid, pause_ev.to_string()],
            ))?;

            // Pending cards also bind to the previous context, including indirect dependencies.
            for (decision_id, card) in &mut t.cards {
                let next_rev = card["revision"]
                    .as_u64()
                    .and_then(|rev| rev.checked_add(1))
                    .ok_or("invalid")?;
                card["revision"] = json!(next_rev);
                card["status"] = json!("pending");
                if let Some(obj) = card.as_object_mut() {
                    obj.remove("choice_id");
                    obj.insert("invalidated_reason".into(), json!(reason));
                }
                let rev_eid = uid(&tx)?;
                t.version += 1;
                let mut rev_data = card.clone();
                if let Some(obj) = rev_data.as_object_mut() {
                    obj.remove("status");
                }
                let rev_ev = json!({
                    "v": 2,
                    "room_id": room,
                    "task_id": task_id,
                    "kind": "decision.revised",
                    "data": rev_data,
                    "actor_id": actor,
                    "event_id": rev_eid,
                    "version": t.version,
                });
                db(tx.execute(
                    "INSERT INTO events(task,event_id,body)
                     VALUES(?,?,json_set(?,'$.at',strftime('%Y-%m-%dT%H:%M:%fZ','now')))",
                    params![task_id, rev_eid, rev_ev.to_string()],
                ))?;
                invalidated_decisions.push(json!({
                    "task_id": task_id,
                    "decision_id": decision_id,
                    "revision": next_rev,
                }));
            }

            db(tx.execute(
                "INSERT OR REPLACE INTO tasks VALUES(?,?)",
                params![task_id, serde_json::to_string(t).map_err(|_| "storage_error")?],
            ))?;
            paused_tasks.push(task_id);
        }

        let out = json!({
            "result": "ok",
            "paused_tasks": paused_tasks,
            "invalidated_decisions": invalidated_decisions,
        });
        db(tx.execute(
            "INSERT INTO writes VALUES(?,?,?,?)",
            params![actor, key, input.to_string(), out.to_string()],
        ))?;
        db(tx.commit())?;
        Ok(out)
    }

    pub fn report_telemetry(
        &mut self,
        p: &Principal,
        mut report: TelemetryReport,
        now_secs: i64,
    ) -> Result<EvaluatedTelemetry> {
        schedule::validate_telemetry(&report)?;
        if matches!(p.kind, Kind::Agent | Kind::ExternalBot) {
            check(report.principal_id == p.principal_id, "forbidden")?;
        } else if p.kind == Kind::Human {
            check(p.has(Scope::Write), "forbidden")?;
        } else {
            return Err("forbidden");
        }

        // A fast sender clock must not extend freshness beyond a TTL from receipt.
        if let Some(observed) = schedule::parse_rfc3339_secs(&report.observed_at) {
            check(observed <= now_secs.saturating_add(300), "invalid")?;
            if observed > now_secs {
                report.observed_at = schedule::format_unix_rfc3339(now_secs);
            }
        }
        let prior: Option<TelemetryReport> = db(self
            .db
            .query_row(
                "SELECT body FROM agent_telemetry WHERE principal_id=?",
                [&report.principal_id],
                |r| r.get::<_, String>(0),
            )
            .optional())?
            .and_then(|s| serde_json::from_str(&s).ok());

        // Never overwrite fresher self-reported/provider quota with coarse peer_roster snapshots.
        if report.source == "peer_roster" {
            if let Some(prev) = prior {
                let eval_prev = schedule::evaluate_telemetry(&prev, now_secs);
                if !eval_prev.stale && prev.source != "peer_roster" {
                    report.quota = prev.quota;
                    report.remaining_pct = prev.remaining_pct;
                    report.reset_at = prev.reset_at;
                    report.source = prev.source;
                    report.observed_at = prev.observed_at;
                    report.ttl_secs = prev.ttl_secs;
                    if eval_prev.availability == Availability::QuotaExhausted
                        && report.availability != Availability::Offline
                    {
                        report.availability = Availability::QuotaExhausted;
                    }
                }
            }
        }

        let active_counts = self.active_task_counts()?;
        if report.active_tasks == 0 {
            if let Some(&count) = active_counts.get(&report.principal_id) {
                report.active_tasks = count;
            }
        }

        let raw = serde_json::to_string(&report).map_err(|_| "storage_error")?;
        db(self.db.execute(
            "INSERT OR REPLACE INTO agent_telemetry VALUES(?,?)",
            params![&report.principal_id, raw],
        ))?;
        Ok(schedule::evaluate_telemetry(&report, now_secs))
    }

    fn active_task_counts(&self) -> Result<BTreeMap<String, u32>> {
        let mut counts = BTreeMap::new();
        let mut q = db(self.db.prepare("SELECT state FROM tasks"))?;
        let mut rows = db(q.query([]))?;
        while let Some(row) = db(rows.next())? {
            let state: String = db(row.get(0))?;
            let task: Task = serde_json::from_str(&state).map_err(|_| "storage_error")?;
            if task.stage == "in_progress" && !task.paused {
                *counts.entry(task.owner().to_owned()).or_insert(0) += 1;
            }
        }
        Ok(counts)
    }

    pub fn list_telemetry(&self, now_secs: i64) -> Result<Vec<EvaluatedTelemetry>> {
        let active_counts = self.active_task_counts()?;
        let mut q = db(self
            .db
            .prepare("SELECT body FROM agent_telemetry ORDER BY principal_id"))?;
        let mut rows = db(q.query([]))?;
        let mut out = Vec::new();
        while let Some(row) = db(rows.next())? {
            let raw: String = db(row.get(0))?;
            let mut report: TelemetryReport =
                serde_json::from_str(&raw).map_err(|_| "storage_error")?;
            report.active_tasks = active_counts
                .get(&report.principal_id)
                .copied()
                .unwrap_or(report.active_tasks);
            out.push(schedule::evaluate_telemetry(&report, now_secs));
        }
        Ok(out)
    }

    fn merged_telemetry(
        &self,
        extra_telemetry: &[EvaluatedTelemetry],
        now_secs: i64,
    ) -> Result<Vec<EvaluatedTelemetry>> {
        let active_counts = self.active_task_counts()?;
        let mut merged: BTreeMap<String, EvaluatedTelemetry> = self
            .list_telemetry(now_secs)?
            .into_iter()
            .map(|t| (t.principal_id.clone(), t))
            .collect();
        for ext in extra_telemetry {
            let mut incoming = ext.clone();
            if let Some(&count) = active_counts.get(&incoming.principal_id) {
                incoming.active_tasks = count;
            }
            match merged.get_mut(&incoming.principal_id) {
                Some(existing) if !existing.stale && existing.source != "peer_roster" => {
                    if incoming.availability == Availability::Offline {
                        existing.availability = Availability::Offline;
                    } else if existing.availability != Availability::QuotaExhausted
                        && !incoming.stale
                    {
                        existing.availability = incoming.availability;
                    }
                    if existing.peer.is_empty() {
                        existing.peer = incoming.peer;
                    }
                    existing.active_tasks = incoming.active_tasks;
                }
                _ => {
                    merged.insert(incoming.principal_id.clone(), incoming);
                }
            }
        }
        Ok(merged.into_values().collect())
    }

    pub fn recommend_schedule(
        &self,
        p: &Principal,
        task_id: &str,
        extra_telemetry: &[EvaluatedTelemetry],
        now_secs: i64,
    ) -> Result<ScheduleRecommendation> {
        let task = load(&self.db, task_id)?;
        check(task.version > 0 && task.can_read(p), "forbidden")?;
        let telemetry = self.merged_telemetry(extra_telemetry, now_secs)?;
        Ok(schedule::recommend_assignee(
            task_id,
            &task.stage,
            &task.delivery,
            task.owner(),
            task.spec["verifier"].as_str(),
            &task.participants,
            &telemetry,
        ))
    }

    pub(crate) fn recommend_profiled(
        &self,
        p: &Principal,
        task_id: &str,
        profiles: &[schedule::CandidateProfile],
        extra: &[EvaluatedTelemetry],
        now: i64,
    ) -> Result<ScheduleRecommendation> {
        if profiles.is_empty() {
            return self.recommend_schedule(p, task_id, extra, now);
        }
        let task = load(&self.db, task_id)?;
        check(task.version > 0 && task.can_read(p), "forbidden")?;
        let mut context: schedule::TaskScheduleContext = match task.spec.get("schedule") {
            Some(raw) => serde_json::from_value(raw.clone()).map_err(|_| "invalid")?,
            None => Default::default(),
        };
        context.project_id = Some(field(&task.spec, "workspace_id")?.to_owned());
        self.recommend_schedule_with_context(p, task_id, &context, profiles, extra, now)
    }

    /// Context-aware schedule recommendation combining stored telemetry with project bindings,
    /// roles, capabilities, and device compute/load metadata while keeping `recommend_schedule` intact.
    pub fn recommend_schedule_with_context(
        &self,
        p: &Principal,
        task_id: &str,
        context: &schedule::TaskScheduleContext,
        profiles: &[schedule::CandidateProfile],
        extra_telemetry: &[EvaluatedTelemetry],
        now_secs: i64,
    ) -> Result<ScheduleRecommendation> {
        let task = load(&self.db, task_id)?;
        check(task.version > 0 && task.can_read(p), "forbidden")?;
        let telemetry = self.merged_telemetry(extra_telemetry, now_secs)?;
        let mut rec = schedule::recommend_assignee_with_context(
            &schedule::ScheduleContextRequest {
                task_id,
                stage: &task.stage,
                delivery_state: &task.delivery,
                current_assignee: task.owner(),
                verifier: task.spec["verifier"].as_str(),
                participants: &task.participants,
                context,
                profiles,
            },
            &telemetry,
        );
        if task.paused && rec.reassign_allowed {
            rec.reassign_allowed = false;
            rec.blocked_reason = Some("task_paused".into());
            rec.recovery_conditions.push(
                "review_context_diff_and_resume: resolve invalidated decisions and run task.resume before reassigning".into(),
            );
        }
        Ok(rec)
    }

    pub fn sync(&self, p: &Principal, after: u64) -> Result<(Vec<V>, u64)> {
        let mut q=db(self.db.prepare("SELECT seq,body,state,events.task FROM events JOIN tasks ON tasks.id=events.task WHERE seq>? ORDER BY seq LIMIT 128"))?;
        let mut rows = db(q.query([after]))?;
        let mut watermark = after;
        let mut events = vec![];
        while let Some(row) = db(rows.next())? {
            watermark = db(row.get(0))?;
            let task: Task =
                serde_json::from_str(&db(row.get::<_, String>(2))?).map_err(|_| "storage_error")?;
            if task.can_read(p) {
                let mut e: V = serde_json::from_str(&db(row.get::<_, String>(1))?)
                    .map_err(|_| "storage_error")?;
                e["seq"] = json!(watermark);
                if task.should_blind_for(p) {
                    let task_id: String = db(row.get(3))?;
                    redact_blind_event(&mut e, &task.creator, &task_id);
                }
                events.push(e)
            }
        }
        Ok((events, watermark))
    }
    // Embedded receivers share the Hub WAL. Keep only their durable, unfinished receipts.
    pub(crate) fn local_inbox(&self) -> Result<Vec<V>> {
        let mut q = db(self.db.prepare(
            "SELECT id,state FROM tasks
             WHERE json_extract(state,'$.delivery')='peer_stored'
             AND EXISTS(SELECT 1 FROM events WHERE event_id='local:'||json_extract(state,'$.delivery_id')||':peer_stored' AND task=tasks.id)"
        ))?;
        let mut rows = db(q.query([]))?;
        let mut jobs = Vec::new();
        while let Some(row) = db(rows.next())? {
            let t: Task =
                serde_json::from_str(&db(row.get::<_, String>(1))?).map_err(|_| "storage_error")?;
            if t.stage == "open" && (t.intent || !t.blocked()) {
                jobs.push(
                    json!({"task_id":db(row.get::<_,String>(0))?, "room_id":self.room,
                    "recipient":t.owner(), "delivery_id":t.delivery_id, "attempt":t.attempt,
                    "data":t.spec, "intent":t.intent, "verified":t.verified}),
                );
            }
        }
        Ok(jobs)
    }

    pub fn pending(&self, p: &Principal) -> Result<Vec<V>> {
        let mut q=db(self.db.prepare("SELECT task,action,state FROM outbox JOIN tasks ON tasks.id=outbox.task WHERE recipient=?"))?;
        let mut rows = db(q.query([&p.principal_id]))?;
        let mut out = vec![];
        while let Some(row) = db(rows.next())? {
            let t: Task =
                serde_json::from_str(&db(row.get::<_, String>(2))?).map_err(|_| "storage_error")?;
            let action: String = db(row.get(1))?;
            if !t.blocked() || action == "reconcile" {
                out.push(json!({
                    "kind":action, "v":2, "room_id":self.room,
                    "task_id":db(row.get::<_,String>(0))?,
                    "delivery_id":t.delivery_id, "attempt":t.attempt,
                    "recipient":t.owner(), "data":t.spec, "retry":t.retries
                }));
            }
        }
        Ok(out)
    }
}

fn redact_blind_event(e: &mut V, creator: &str, task_id: &str) {
    let alias = format!("blind:{task_id}");
    if let Some(actor) = e.get("actor_id").and_then(V::as_str) {
        if actor != "hub" && actor != creator {
            e["actor_id"] = json!(alias);
        }
    }
    if e.get("recipient").is_some() {
        e["recipient"] = json!(alias);
    }
    if let Some(data) = e.get_mut("data").and_then(V::as_object_mut) {
        if data.contains_key("assignee") {
            data.insert("assignee".into(), json!(alias));
        }
        if data.contains_key("submitted_by") {
            data.insert("submitted_by".into(), json!(alias));
        }
        if data.contains_key("worktree_id") {
            data.insert("worktree_id".into(), json!("blind_worktree"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn context_change_pauses_affected_and_dependents_and_invalidates_approvals() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = Hub::open(dir.path(), "main").unwrap();
        let alice = Principal {
            principal_id: "alice".into(),
            kind: Kind::Human,
            scopes: vec![Scope::Write, Scope::Verify, Scope::Approve],
        };
        let bot = Principal {
            principal_id: "alice/bot".into(),
            kind: Kind::ExternalBot,
            scopes: vec![],
        };
        let device = Principal {
            principal_id: "alice".into(),
            kind: Kind::Device,
            scopes: vec![Scope::Write],
        };

        // 1. Completed parent task referencing prototype v1.
        assert_eq!(
            h.write(
                &alice,
                &json!({
                    "v":2,"room_id":"main","task_id":"T-PARENT","kind":"task.create","request_id":"r-p1",
                    "expected_version":0,"data":{
                        "workspace_id":"w","goal":"design proto","scope":["docs"],"acceptance":["ok"],
                        "assignee":"alice/bot","verifier":"alice",
                        "context_refs":[{"kind":"prototype","repo":"phantom","path":"docs/proto.html","rev":"rev-1"}]
                    }
                }),
                false
            )["result"],
            "ok"
        );
        let d_parent = h.pending(&bot).unwrap()[0]["delivery_id"].clone();
        for (eid, kind, data) in [
            ("ep1", "peer_stored", json!({})),
            ("ep2", "acked", json!({})),
            ("ep3", "started", json!({"context":"bot"})),
            ("ep4", "submitted", json!({"changes":["proto"],"artifacts":[],"checks":["ok"],"gaps":[]})),
        ] {
            assert_eq!(
                h.write(
                    &bot,
                    &json!({"v":2,"room_id":"main","task_id":"T-PARENT","kind":kind,"event_id":eid,"attempt":1,"delivery_id":d_parent,"recipient":"alice/bot","data":data}),
                    true
                )["result"],
                "ok"
            );
        }
        assert_eq!(
            h.write(
                &alice,
                &json!({"v":2,"room_id":"main","task_id":"T-PARENT","kind":"task.verify","request_id":"r-pv","expected_version":6,"data":{"verdict":"accept","evidence":["ok"]}}),
                false
            )["result"],
            "ok"
        );

        // 2. Active child task depending on T-PARENT + resolved decision D-CHILD.
        assert_eq!(
            h.write(
                &alice,
                &json!({
                    "v":2,"room_id":"main","task_id":"T-CHILD","kind":"task.create","request_id":"r-c1",
                    "expected_version":0,"data":{
                        "workspace_id":"w","goal":"implement ui","scope":["src"],"acceptance":["tests"],
                        "assignee":"alice/bot","depends_on":["T-PARENT"]
                    }
                }),
                false
            )["result"],
            "ok"
        );
        assert_eq!(
            h.write(
                &alice,
                &json!({
                    "v":2,"room_id":"main","task_id":"T-CHILD","kind":"decision.open","request_id":"r-d1",
                    "expected_version":2,"data":{
                        "decision_id":"D-CHILD","category":"prototype","subject_ref":"dependent-design","revision":1,
                        "background":"approve proto","choices":[{"choice_id":"approve","label":"Yes","impact":"Go"},{"choice_id":"reject","label":"No","impact":"Stop"}],
                        "recommended":"approve","rationale":"looks good","evidence":["v1"],"approvers":["alice"],"blocks":["T-CHILD"],"no_action":"wait"
                    }
                }),
                false
            )["result"],
            "ok"
        );
        assert_eq!(
            h.write(
                &alice,
                &json!({
                    "v":2,"room_id":"main","task_id":"T-CHILD","kind":"decision.resolve","request_id":"r-d2",
                    "data":{"decision_id":"D-CHILD","choice_id":"approve","expected_revision":1,"reason":"lgtm"}
                }),
                false
            )["result"],
            "ok"
        );

        // 3. Unrelated active task referencing a different doc.
        assert_eq!(
            h.write(
                &alice,
                &json!({
                    "v":2,"room_id":"main","task_id":"T-OTHER","kind":"task.create","request_id":"r-o1",
                    "expected_version":0,"data":{
                        "workspace_id":"w","goal":"unrelated","scope":["other"],"acceptance":["ok"],
                        "assignee":"alice/bot",
                        "context_refs":[{"kind":"contract","repo":"phantom","path":"docs/other.md","rev":"rev-9"}]
                    }
                }),
                false
            )["result"],
            "ok"
        );

        // Device/bot cannot trigger context.changed.
        let ctx_cmd = json!({
            "v":2,"room_id":"main","task_id":"_context","kind":"context.changed","request_id":"r-ctx-1",
            "data":{
                "reason":"prototype updated to rev-2",
                "changes":[{"kind":"prototype","repo":"phantom","path":"docs/proto.html","from_rev":"rev-1","to_rev":"rev-2"}]
            }
        });
        assert_eq!(h.write(&device, &ctx_cmd, false)["result"], "forbidden");
        assert_eq!(h.write(&bot, &ctx_cmd, false)["result"], "forbidden");

        let mut bypass = ctx_cmd.clone();
        bypass["data"]["invalidate_decisions"] = json!(false);
        assert_eq!(h.write(&alice, &bypass, false)["result"], "invalid");

        // Human triggers context.changed -> T-CHILD paused & D-CHILD bumped to rev 2; T-PARENT stays done; T-OTHER untouched.
        let resp = h.write(&alice, &ctx_cmd, false);
        assert_eq!(resp["result"], "ok", "{resp}");
        assert_eq!(resp["paused_tasks"], json!(["T-CHILD"]));
        assert_eq!(
            resp["invalidated_decisions"],
            json!([{"task_id":"T-CHILD","decision_id":"D-CHILD","revision":2}])
        );
        // Idempotent replay does not bump twice.
        assert_eq!(h.write(&alice, &ctx_cmd, false)["result"], "replay");

        let child = load(&h.db, "T-CHILD").unwrap();
        let other = load(&h.db, "T-OTHER").unwrap();
        assert!(child.paused);
        assert_eq!(child.stage, "open");
        assert_eq!(child.cards["D-CHILD"]["revision"], 2);
        assert_eq!(child.cards["D-CHILD"]["status"], "pending");
        assert!(!other.paused);
        assert_eq!(other.version, 2);

        // Stale approval at rev 1 fails with revision_conflict.
        assert_eq!(
            h.write(
                &alice,
                &json!({
                    "v":2,"room_id":"main","task_id":"T-CHILD","kind":"decision.resolve","request_id":"r-stale",
                    "data":{"decision_id":"D-CHILD","choice_id":"approve","expected_revision":1,"reason":"stale"}
                }),
                false
            )["result"],
            "revision_conflict"
        );

        // Resume is blocked until invalidated decision is re-approved!
        assert_eq!(
            h.write(
                &alice,
                &json!({
                    "v":2,"room_id":"main","task_id":"T-CHILD","kind":"task.resume","request_id":"r-res-early",
                    "expected_version":child.version,"data":{"reason":"try early"}
                }),
                false
            )["result"],
            "blocked"
        );

        // Re-approve at rev 2, then resume succeeds.
        assert_eq!(
            h.write(
                &alice,
                &json!({
                    "v":2,"room_id":"main","task_id":"T-CHILD","kind":"decision.resolve","request_id":"r-reapp",
                    "data":{"decision_id":"D-CHILD","choice_id":"approve","expected_revision":2,"reason":"reviewed v2"}
                }),
                false
            )["result"],
            "ok"
        );
        let child_after_reapp = load(&h.db, "T-CHILD").unwrap();
        assert_eq!(
            h.write(
                &alice,
                &json!({
                    "v":2,"room_id":"main","task_id":"T-CHILD","kind":"task.resume","request_id":"r-res-ok",
                    "expected_version":child_after_reapp.version,"data":{"reason":"v2 approved"}
                }),
                false
            )["result"],
            "ok"
        );
        assert!(!load(&h.db, "T-CHILD").unwrap().paused);

        // Even a pending decision with an indirect subject must reject stale responses.
        let mut next = ctx_cmd.clone();
        for rev in 3..=4 {
            next["request_id"] = json!(format!("change-{rev}"));
            next["data"]["changes"][0]["to_rev"] = json!(format!("rev-{rev}"));
            let response = h.write(&alice, &next, false);
            assert_eq!(response["invalidated_decisions"][0]["revision"], rev);
        }
    }

    #[test]
    fn collaboration_modes_blind_sharded_and_unified_arbiter() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = Hub::open(dir.path(), "main").unwrap();
        let alice = Principal {
            principal_id: "alice".into(),
            kind: Kind::Human,
            scopes: vec![Scope::Write, Scope::Approve, Scope::Verify],
        };
        let reviewer = Principal {
            principal_id: "bob".into(),
            kind: Kind::Human,
            scopes: vec![Scope::Verify, Scope::Approve],
        };
        let bot1 = Principal {
            principal_id: "alice/bot1".into(),
            kind: Kind::ExternalBot,
            scopes: vec![],
        };
        let bot2 = Principal {
            principal_id: "alice/bot2".into(),
            kind: Kind::ExternalBot,
            scopes: vec![],
        };

        // 1. Blind review: reviewer sees redacted author before reveal; bot2 cannot read bot1's proposal.
        assert_eq!(
            h.write(
                &alice,
                &json!({
                    "v":2,"room_id":"main","task_id":"T-BLIND-A","kind":"task.create","request_id":"rb1",
                    "expected_version":0,"data":{
                        "workspace_id":"w","goal":"proto A","scope":["ui"],"acceptance":["demo"],
                        "assignee":"alice/bot1","verifier":"bob",
                        "collaboration":{"mode":"blind_review","blind_group":"g1","reviewers":["bob"]}
                    }
                }),
                false
            )["result"],
            "ok"
        );
        assert!(h.sync(&bot2, 0).unwrap().0.is_empty());
        let blinded = h.sync(&reviewer, 0).unwrap().0;
        assert_eq!(blinded[0]["data"]["assignee"], "blind:T-BLIND-A");
        assert_eq!(blinded[1]["recipient"], "blind:T-BLIND-A");
        // Creator reveals -> reviewer sees real identity.
        assert_eq!(
            h.write(
                &alice,
                &json!({
                    "v":2,"room_id":"main","task_id":"T-BLIND-A","kind":"collaboration.reveal","request_id":"rb2",
                    "expected_version":2,"data":{"reason":"review complete"}
                }),
                false
            )["result"],
            "ok"
        );
        let unblinded = h.sync(&reviewer, 0).unwrap().0;
        assert_eq!(unblinded[0]["data"]["assignee"], "alice/bot1");
        assert_eq!(unblinded.last().unwrap()["kind"], "collaboration.revealed");

        // 2. Sharded testing: requires every shard reported or cited in gaps before submitted.
        assert_eq!(
            h.write(
                &alice,
                &json!({
                    "v":2,"room_id":"main","task_id":"T-SHARD","kind":"task.create","request_id":"rs1",
                    "expected_version":0,"data":{
                        "workspace_id":"w","goal":"sharded tests","scope":["tests"],"acceptance":["all shards"],
                        "assignee":"alice/bot1",
                        "collaboration":{"mode":"sharded","shards":[
                            {"shard_id":"rust","input_scope":"crates/phantom-room"},
                            {"shard_id":"web","input_scope":"src/features/room"}
                        ]}
                    }
                }),
                false
            )["result"],
            "ok"
        );
        let d_shard = load(&h.db, "T-SHARD").unwrap().delivery_id;
        for (eid, kind, data) in [
            ("es1", "peer_stored", json!({})),
            ("es2", "acked", json!({})),
            ("es3", "started", json!({"context":"ci"})),
            ("es4", "shard.report", json!({"shard_id":"rust","input":"crates/phantom-room","command":"cargo test -p phantom-room","exit_code":0,"summary":"28 passed"})),
        ] {
            assert_eq!(
                h.write(
                    &bot1,
                    &json!({"v":2,"room_id":"main","task_id":"T-SHARD","kind":kind,"event_id":eid,"attempt":1,"delivery_id":d_shard,"recipient":"alice/bot1","data":data}),
                    true
                )["result"],
                "ok"
            );
        }
        // Missing "web" shard with empty gaps -> rejected!
        assert_eq!(
            h.write(
                &bot1,
                &json!({"v":2,"room_id":"main","task_id":"T-SHARD","kind":"submitted","event_id":"es5-bad","attempt":1,"delivery_id":d_shard,"recipient":"alice/bot1","data":{"changes":["a"],"artifacts":[],"checks":["rust"],"gaps":[]}}),
                true
            )["result"],
            "invalid_transition"
        );
        // Report "web" shard -> submitted succeeds!
        assert_eq!(
            h.write(
                &bot1,
                &json!({"v":2,"room_id":"main","task_id":"T-SHARD","kind":"shard.report","event_id":"es5","attempt":1,"delivery_id":d_shard,"recipient":"alice/bot1","data":{"shard_id":"web","input":"src/features/room","command":"vitest","exit_code":0,"summary":"72 passed"}}),
                true
            )["result"],
            "ok"
        );
        assert_eq!(
            h.write(
                &bot1,
                &json!({"v":2,"room_id":"main","task_id":"T-SHARD","kind":"submitted","event_id":"es6","attempt":1,"delivery_id":d_shard,"recipient":"alice/bot1","data":{"changes":["a"],"artifacts":[],"checks":["rust","web"],"gaps":[]}}),
                true
            )["result"],
            "ok"
        );

        // 3. Unified arbiter: only designated Human arbiter may rule and must cite all candidates.
        assert_eq!(
            h.write(
                &alice,
                &json!({
                    "v":2,"room_id":"main","task_id":"T-ARB","kind":"task.create","request_id":"ra1",
                    "expected_version":0,"data":{
                        "workspace_id":"w","goal":"domain schema ruling","scope":["contracts"],"acceptance":["unified"],
                        "assignee":"alice/bot1",
                        "collaboration":{"mode":"unified_arbiter","arbiter":"bob","candidates":[
                            {"candidate_id":"cand-a","rev":"sha-a","summary":"option A"},
                            {"candidate_id":"cand-b","rev":"sha-b","summary":"option B"}
                        ]}
                    }
                }),
                false
            )["result"],
            "ok"
        );
        // Missing cand-b in cited_candidates -> invalid; non-arbiter alice -> forbidden.
        let bad_arb = json!({
            "v":2,"room_id":"main","task_id":"T-ARB","kind":"collaboration.arbitrate","request_id":"ra2",
            "expected_version":2,"data":{
                "selected_candidate":"cand-a","cited_candidates":["cand-a"],"missing_evidence":["perf"],"rationale":"pick A"
            }
        });
        assert_eq!(h.write(&alice, &bad_arb, false)["result"], "forbidden");
        assert_eq!(h.write(&reviewer, &bad_arb, false)["result"], "invalid");
        let good_arb = json!({
            "v":2,"room_id":"main","task_id":"T-ARB","kind":"collaboration.arbitrate","request_id":"ra3",
            "expected_version":2,"data":{
                "selected_candidate":"cand-a","cited_candidates":["cand-a","cand-b"],"missing_evidence":["perf benchmark pending"],"rationale":"cand-a preserves compatibility"
            }
        });
        assert_eq!(h.write(&reviewer, &good_arb, false)["result"], "ok");
    }

    #[test]
    fn telemetry_and_cross_node_scheduling_guards() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = Hub::open(dir.path(), "main").unwrap();
        let alice = Principal {
            principal_id: "alice".into(),
            kind: Kind::Human,
            scopes: vec![Scope::Write, Scope::Verify],
        };
        let bot1 = Principal {
            principal_id: "node10/codex".into(),
            kind: Kind::ExternalBot,
            scopes: vec![],
        };
        let bot2 = Principal {
            principal_id: "oraclevm/agy".into(),
            kind: Kind::ExternalBot,
            scopes: vec![],
        };
        let now = schedule::parse_rfc3339_secs("2026-12-29T05:01:00Z").unwrap();
        let report_b1 = TelemetryReport {
            principal_id: "node10/codex".into(),
            peer: "node10".into(),
            availability: Availability::QuotaExhausted,
            quota: QuotaStatus::Exhausted,
            remaining_pct: Some(0),
            reset_at: Some("2026-12-29T08:07:00Z".into()),
            source: "self_report".into(),
            observed_at: "2026-12-29T05:00:00Z".into(),
            ttl_secs: 300,
            active_tasks: 0,
        };
        let mut fast = report_b1.clone();
        fast.observed_at = schedule::format_unix_rfc3339(now + 299);
        let received = h.report_telemetry(&bot1, fast.clone(), now).unwrap();
        assert_eq!(received.observed_at, schedule::format_unix_rfc3339(now));
        assert!(h.list_telemetry(now + 301).unwrap()[0].stale);
        fast.observed_at = schedule::format_unix_rfc3339(now + 301);
        assert_eq!(h.report_telemetry(&bot1, fast, now), Err("invalid"));
        // bot2 cannot spoof bot1's telemetry!
        assert_eq!(h.report_telemetry(&bot2, report_b1.clone(), now), Err("forbidden"));
        assert!(h.report_telemetry(&bot1, report_b1, now).is_ok());

        // bot2 reports healthy quota; peer_roster update must NOT wipe bot2's self_report quota.
        let report_b2 = TelemetryReport {
            principal_id: "oraclevm/agy".into(),
            peer: "oraclevm".into(),
            availability: Availability::Online,
            quota: QuotaStatus::Available,
            remaining_pct: Some(88),
            reset_at: None,
            source: "self_report".into(),
            observed_at: "2026-12-29T05:00:00Z".into(),
            ttl_secs: 300,
            active_tasks: 0,
        };
        assert!(h.report_telemetry(&bot2, report_b2, now).is_ok());
        let roster_ping = TelemetryReport {
            principal_id: "oraclevm/agy".into(),
            peer: "oraclevm".into(),
            availability: Availability::Online,
            quota: QuotaStatus::Unknown,
            remaining_pct: None,
            reset_at: None,
            source: "peer_roster".into(),
            observed_at: "2026-12-29T05:00:30Z".into(),
            ttl_secs: 300,
            active_tasks: 0,
        };
        let merged = h.report_telemetry(&alice, roster_ping, now).unwrap();
        assert_eq!(merged.quota, QuotaStatus::Available);
        assert_eq!(merged.remaining_pct, Some(88));
        assert_eq!(merged.observed_at, "2026-12-29T05:00:00Z");

        assert_eq!(
            h.write(
                &alice,
                &json!({
                    "v":2,"room_id":"main","task_id":"T-SCHED","kind":"task.create","request_id":"rsc1",
                    "expected_version":0,"data":{
                        "workspace_id":"w","goal":"hand off","scope":["src"],"acceptance":["ok"],
                        "assignee":"node10/codex","verifier":"alice"
                    }
                }),
                false
            )["result"],
            "ok"
        );
        let rec = h.recommend_schedule(&alice, "T-SCHED", &[], now).unwrap();
        assert!(rec.reassign_allowed);
        assert_eq!(rec.candidates.len(), 1);
        assert_eq!(rec.candidates[0].principal_id, "oraclevm/agy");

        // Context-aware Hub scheduling preserves existing telemetry merge and blocks started/uncertain tasks.
        let low_node = TelemetryReport {
            principal_id: "node3/agy".into(),
            peer: "node3".into(),
            availability: Availability::Online,
            quota: QuotaStatus::Available,
            remaining_pct: Some(70),
            reset_at: None,
            source: "self_report".into(),
            observed_at: "2026-12-29T05:00:00Z".into(),
            ttl_secs: 300,
            active_tasks: 0,
        };
        h.report_telemetry(&alice, low_node, now).unwrap();

        let profiles = vec![
            schedule::CandidateProfile {
                principal_id: "oraclevm/agy".into(),
                allowed_projects: BTreeSet::from(["phantom".into()]),
                roles: BTreeSet::from(["reviewer".into(), "developer".into()]),
                compute_tier: schedule::ComputeTier::High,
                can_execute: true,
                cpu_load_pct: Some(20),
                free_memory_mb: Some(16384),
                ..Default::default()
            },
            schedule::CandidateProfile {
                principal_id: "node3/agy".into(),
                allowed_projects: BTreeSet::from(["phantom".into()]),
                roles: BTreeSet::from(["reviewer".into()]),
                compute_tier: schedule::ComputeTier::Low,
                can_execute: true,
                cpu_load_pct: Some(25),
                free_memory_mb: Some(2048),
                ..Default::default()
            },
        ];
        let restricted = h
            .recommend_profiled(&alice, "T-SCHED", &profiles, &[], now)
            .unwrap();
        assert!(restricted.candidates.is_empty());
        assert!(restricted
            .excluded
            .iter()
            .any(|x| x.reason == "project_not_bound"));
        let ro_ctx = schedule::TaskScheduleContext {
            project_id: Some("phantom".into()),
            required_role: Some("reviewer".into()),
            workload: schedule::TaskWorkload::ReadOnly,
            ..Default::default()
        };
        let ro_rec = h
            .recommend_schedule_with_context(&alice, "T-SCHED", &ro_ctx, &profiles, &[], now)
            .unwrap();
        assert!(ro_rec.reassign_allowed);
        assert_eq!(ro_rec.candidates[0].principal_id, "node3/agy");
        assert_eq!(ro_rec.candidates[1].principal_id, "oraclevm/agy");

        // Once started, Hub blocks blind reassignment and provides recovery conditions.
        let exec = Principal {
            principal_id: "node10/codex".into(),
            kind: Kind::Agent,
            scopes: vec![Scope::Chat, Scope::Write],
        };
        let pending = h.pending(&exec).unwrap();
        let did = pending[0]["delivery_id"].as_str().unwrap().to_owned();
        for (eid, kind, data) in [
            ("ps1", "peer_stored", json!({})),
            ("ii1", "injection_intent", json!({})),
            ("in1", "injected", json!({})),
            ("ak1", "acked", json!({})),
            ("st1", "started", json!({"context":"wt-1"})),
        ] {
            assert_eq!(
                h.write(
                    &exec,
                    &json!({
                        "v":2,"room_id":"main","task_id":"T-SCHED","kind":kind,
                        "event_id":eid,"delivery_id":did,"attempt":1,"recipient":"node10/codex","data":data
                    }),
                    true
                )["result"],
                "ok"
            );
        }
        let started_rec = h
            .recommend_schedule_with_context(&alice, "T-SCHED", &ro_ctx, &profiles, &[], now)
            .unwrap();
        assert!(!started_rec.reassign_allowed);
        assert_eq!(
            started_rec.blocked_reason.as_deref(),
            Some("task_already_started")
        );
        assert!(!started_rec.recovery_conditions.is_empty());
    }

    #[test]
    fn device_cannot_inherit_verifier_scope() {
        let task = Task {
            spec: json!({"verifier":"qa"}),
            ..Task::default()
        };
        let mut qa = Principal {
            principal_id: "qa".into(),
            kind: Kind::Device,
            scopes: vec![Scope::Verify],
        };
        assert!(!task.can_read(&qa));
        assert_eq!(task.authorize(&qa, "task.verify", false), Err("forbidden"));
        qa.kind = Kind::Human;
        assert!(task.can_read(&qa));
        assert!(task.authorize(&qa, "task.verify", false).is_ok());
        // Non-admin verifier cannot cancel tasks created by someone else.
        assert_eq!(task.authorize(&qa, "task.cancel", false), Err("forbidden"));
        // Human admin verifier retains management override on coordinator-created tasks.
        qa.scopes.extend([Scope::Write, Scope::Approve]);
        assert!(task.authorize(&qa, "task.cancel", false).is_ok());
        assert!(task.authorize(&qa, "task.reassign", false).is_ok());
    }

    #[test]
    fn message_links_do_not_dispatch_twice() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = Hub::open(dir.path(), "main").unwrap();
        let alice = Principal {
            principal_id: "alice".into(),
            kind: Kind::Human,
            scopes: vec![Scope::Write],
        };
        let bot = Principal {
            principal_id: "bot".into(),
            kind: Kind::ExternalBot,
            scopes: vec![],
        };
        let mut create = json!({"v":2,"room_id":"main","task_id":"t","kind":"task.create","request_id":"r",
            "expected_version":0,"data":{"workspace_id":"w","goal":"g","scope":["s"],
            "acceptance":["a"],"assignee":"bot","source_message":{"epoch":"ep-1","seq":42}}});
        assert_eq!(h.write(&alice, &create, false)["result"], "ok");
        let pending = h.pending(&bot).unwrap();
        create["task_id"] = json!("t2");
        create["request_id"] = json!("r2");
        assert_eq!(h.write(&alice, &create, false)["result"], "already_linked");
        let mut link = json!({"v":2,"room_id":"main","task_id":"t","kind":"task.link_message","request_id":"l",
            "expected_version":2,"data":{"source_message":{"epoch":"ep-1","seq":0}}});
        assert_eq!(h.write(&alice, &link, false)["result"], "invalid");
        link["data"]["source_message"]["seq"] = json!(43);
        assert_eq!(h.write(&bot, &link, false)["result"], "forbidden");
        assert_eq!(h.write(&alice, &link, false)["result"], "ok");
        assert_eq!(h.write(&alice, &link, false)["result"], "replay");
        assert_eq!(h.pending(&bot).unwrap(), pending);
        assert_eq!(h.sync(&bot, 0).unwrap().0[2]["kind"], "task.message_linked");
    }

    #[test]
    fn exclusive_writer() {
        let dir = tempfile::tempdir().unwrap();
        let h = Hub::open(dir.path(), "main").unwrap();
        assert!(matches!(
            Hub::open(dir.path(), "main"),
            Err("already_locked")
        ));
        drop(h);
        assert!(matches!(Hub::open(dir.path(), "other"), Err("wrong_room")));
        Hub::open(dir.path(), "main").unwrap();
    }

    #[test]
    fn restart_preserves_outbox_and_rejects_forged_receipts() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = Hub::open(dir.path(), "main").unwrap();
        let alice = Principal {
            principal_id: "alice".into(),
            kind: Kind::Human,
            scopes: vec![Scope::Write],
        };
        let bot = Principal {
            principal_id: "bot".into(),
            kind: Kind::ExternalBot,
            scopes: vec![],
        };
        let create = json!({
            "v":2,"room_id":"main","task_id":"t","kind":"task.create","request_id":"r",
            "expected_version":0,"data":{"workspace_id":"w","goal":"g","scope":["s"],
                "acceptance":["a"],"assignee":"bot","artifacts":[{
                    "ref":"node/a","bytes":1,"sha256":"a".repeat(64),"required":true
                }]}
        });
        assert_eq!(
            h.write_checked(&alice, &create, false, false)["result"],
            "unsupported"
        );
        assert_eq!(h.sync(&alice, 0).unwrap().1, 0);
        assert_eq!(h.write(&alice, &create, false)["result"], "ok");
        let pending = h.pending(&bot).unwrap();
        drop(h);
        let mut h = Hub::open(dir.path(), "main").unwrap();
        assert_eq!(h.write(&alice, &create, false)["result"], "replay");
        assert_eq!(h.pending(&bot).unwrap(), pending);
        let mut m = json!({
            "v":2,"room_id":"main","task_id":"t","kind":"peer_stored","event_id":"e",
            "attempt":1,"delivery_id":pending[0]["delivery_id"],"recipient":"bot","data":{}
        });
        assert_eq!(h.write(&alice, &m, true)["result"], "forbidden");
        assert_eq!(h.write(&bot, &m, true)["result"], "ok");
        assert_eq!(h.write(&bot, &m, true)["result"], "replay");
        assert!(h.pending(&bot).unwrap().is_empty());
        m["kind"] = json!("acked");
        assert_eq!(h.write(&bot, &m, true)["result"], "idempotency_conflict");
        m["event_id"] = json!("ack");
        assert_eq!(h.write(&bot, &m, true)["result"], "invalid_transition");
        m["kind"] = json!("artifact_verified");
        m["data"] = json!({"ref":"node/a","bytes":1,"sha256":"b".repeat(64)});
        assert_eq!(h.write(&bot, &m, true)["result"], "digest_mismatch");
        assert_eq!(h.sync(&alice, 0).unwrap().1, 3);
    }

    fn run(name: &str) {
        let f: V = serde_json::from_str(include_str!(
            "../../../docs/contracts/room-v2-fixtures.json"
        ))
        .unwrap();
        let case = |n: &str| {
            f["cases"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["name"] == n)
                .unwrap()
        };
        let c = case(name);
        let principal = |id: &str| {
            let row = f["principals"][id].as_array().unwrap();
            Principal {
                principal_id: id.into(),
                kind: serde_json::from_value(row[0].clone()).unwrap(),
                scopes: serde_json::from_value(json!(&row[1..])).unwrap(),
            }
        };
        let alice = principal("alice");
        let dir = tempfile::tempdir().unwrap();
        let open = || Hub::open(dir.path(), "main").unwrap();
        let mut h = open();
        let mut n = 0;
        let mut ids = BTreeMap::<String, V>::new();
        let mut sequence = BTreeMap::new();
        for group in c["resume"].as_str().map(case).into_iter().chain([c]) {
            for s in group["steps"].as_array().unwrap() {
                if s.get("fault").is_some() {
                    drop(h);
                    h = open();
                    if let Some(cursor) = s["cursor"].as_u64() {
                        let local = sequence[&cursor];
                        let replay = h.sync(&alice, local).unwrap().0;
                        let expected = s["replay_ids"].as_array().unwrap();
                        assert_eq!(replay.len(), expected.len());
                        for (event, expected_id) in replay.iter().zip(expected) {
                            let seq = expected_id.as_str().unwrap()[1..].parse::<u64>().unwrap();
                            assert_eq!(event["seq"], sequence[&seq]);
                        }
                    }
                }
                if let Some(id) = s["authenticated_as"].as_str() {
                    let receipt = s.get("receipt").is_some();
                    let mut m = s[if receipt { "receipt" } else { "command" }].clone();
                    if receipt {
                        m["delivery_id"] = ids[m["delivery_id"].as_str().unwrap()].clone()
                    } else if let Some(d) = m["data"]["delivery_id"].as_str() {
                        m["data"]["delivery_id"] = ids[d].clone()
                    }
                    let response = h.write(&principal(id), &m, receipt);
                    assert_eq!(response["result"], s["result"], "{name} {m}");
                }
                if let Some(mut expected) = s.get("event").cloned() {
                    // Phase 1 e28 duplicates e30. Before e29 reassignment the original recipient owns d1 (see late1).
                    if expected["event_id"] == "e28" && expected["attempt"] == 2 {
                        expected["attempt"] = json!(1);
                        expected["recipient"] = json!("node13/codex");
                        expected["delivery_id"] = json!("d1");
                    }
                    let e = &expected;
                    let mut events = h.sync(&alice, 0).unwrap().0;
                    if events.len() == n {
                        let mut m = e.clone();
                        for k in ["version", "actor_id", "seq", "at"] {
                            m.as_object_mut().unwrap().remove(k);
                        }
                        let receipt = e.get("delivery_id").is_some();
                        if receipt {
                            m["delivery_id"] = ids[e["delivery_id"].as_str().unwrap()].clone();
                        } else {
                            m["kind"] = json!(match e["kind"].as_str().unwrap() {
                                "task.reassigned" => "task.reassign",
                                "decision.opened" => "decision.open",
                                "decision.revised" => "decision.revise",
                                other => panic!("missing {other}"),
                            });
                            m["expected_version"] = json!(n);
                            m["request_id"] =
                                m.as_object_mut().unwrap().remove("event_id").unwrap();
                        }
                        let response =
                            h.write(&principal(e["actor_id"].as_str().unwrap()), &m, receipt);
                        assert_eq!(response["result"], "ok", "{name} {m}");
                        events = h.sync(&alice, 0).unwrap().0;
                    }
                    let actual = &events[n];
                    sequence.insert(e["seq"].as_u64().unwrap(), actual["seq"].as_u64().unwrap());
                    for k in [
                        "v",
                        "task_id",
                        "room_id",
                        "actor_id",
                        "kind",
                        "version",
                        "attempt",
                        "recipient",
                        "data",
                    ] {
                        assert_eq!(actual[k], e[k], "{name} event {n} field {k}")
                    }
                    if e["kind"] == "registered" {
                        ids.insert(
                            e["delivery_id"].as_str().unwrap().into(),
                            actual["delivery_id"].clone(),
                        );
                    }
                    if let Some(id) = e["delivery_id"].as_str() {
                        assert_eq!(actual["delivery_id"], ids[id])
                    }
                    n += 1;
                }
            }
        }
        let events = h.sync(&alice, 0).unwrap().0;
        assert_eq!(n, events.len());
        let t = load(&h.db, "T326").unwrap();
        let exp = &c["expect"];
        for (key, kind) in [
            ("injections", "injection_intent"),
            ("registrations", "registered"),
            ("decisions_recorded", "decision.resolved"),
        ] {
            if let Some(count) = exp.get(key) {
                assert_eq!(
                    events.iter().filter(|e| e["kind"] == kind).count(),
                    count.as_u64().unwrap() as usize
                )
            }
        }
        if exp.get("delivery").is_some() {
            assert_eq!(exp["delivery"], t.delivery)
        }
        if exp["task"].is_string() {
            assert_eq!(exp["task"], t.stage)
        }
        if exp["status"].is_string() {
            let card = t.cards.values().next().unwrap();
            assert_eq!(exp["status"], card["status"]);
            if exp["revision"].is_number() {
                assert_eq!(exp["revision"], card["revision"])
            }
        }
        if exp["auto_retry"] == false || exp["dispatch"] == false {
            assert!(h.pending(&principal(t.owner())).unwrap().is_empty())
        }
        if let Some(winner) = exp.get("winner") {
            assert_eq!(
                events
                    .iter()
                    .find(|e| e["kind"] == "decision.resolved")
                    .unwrap()["actor_id"],
                *winner
            );
        }
        if exp["old_approval_valid"] == false {
            assert!(t.blocked())
        }
        if exp["manual_resend"] == false {
            let retry = json!({"v":2,"room_id":"main","task_id":"T326","request_id":"check-retry","kind":"delivery.retry","expected_version":t.version,"data":{"delivery_id":t.delivery_id}});
            assert_eq!(
                h.write(&alice, &retry, false)["result"],
                "reconcile_required"
            );
        }
        if name == "legacy" {
            assert_eq!(n, 0);
            assert!(!includes(&c["steps"][0]["features"], "task.v2"))
        }
        if name == "dependency" || name == "timeout" {
            assert!(t.blocked())
        }
        if name == "replay" {
            assert!(h.sync(&alice, n as u64).unwrap().0.is_empty())
        }
        assert!(h.sync(&principal("smartbadge"), 0).unwrap().0.is_empty());
    }
    #[test]
    fn returned() {
        run("return")
    }
    macro_rules! fixtures {
        ($($name:ident),*) => {
            $(#[test] fn $name() { run(stringify!($name)) })*
        }
    }
    fixtures!(
        terminal_success,
        terminal_crash,
        reconciled,
        attachment_retry,
        bot,
        replay,
        legacy,
        race,
        stale,
        device_only,
        reopen,
        dependency,
        timeout,
        first_run,
        final_acceptance,
        retry,
        cancel,
        lost_ack
    );
}
