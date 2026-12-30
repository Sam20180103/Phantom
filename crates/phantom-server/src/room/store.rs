//! The room's append-only log.
//!
//! One JSONL file, one message per line, plus an in-memory ring of the most
//! recent messages so `room_history` answers without touching the disk. JSONL
//! rather than sqlite because the access pattern is "append, and read the tail"
//! and nothing else — and a plain text log can be `tail -f`'d while debugging a
//! cross-machine handoff, which is exactly when you want to see it.

use std::collections::{HashSet, VecDeque};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{MsgKind, RoomMsg};

/// How many recent messages stay in memory for `room_history`. A reconnecting
/// client asks for everything after the last `seq` it saw; anything older than
/// this window it simply doesn't get, which is the right trade for a chat log.
const RING_CAP: usize = 500;

/// Default page size when a client requests paginated history.
pub const DEFAULT_HISTORY_LIMIT: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum PruneSpec {
    KeepLast { keep: usize },
    BeforeSeq { before_seq: u64 },
    BySeqs { seqs: Vec<u64> },
    NoticesOnly,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PruneResult {
    pub removed: usize,
    pub remaining: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup_file: Option<String>,
    pub epoch: String,
}

/// Cap on the tail we read back at startup. A room log grows without bound, and
/// reading all of it to recover the last 500 lines would be silly.
const TAIL_BYTES: u64 = 1 << 22; // 4 MiB

pub struct RoomLog {
    path: PathBuf,
    ring: VecDeque<RoomMsg>,
    next_seq: u64,
    /// Which log this is. Sequence numbers start again whenever a log does —
    /// a renamed room, a deleted file, a hub moved to another box — so anyone
    /// holding messages has to be able to tell they came from a different one.
    epoch: String,
    /// Whether `epoch` is on disk yet. Written with the first message, not at
    /// open: a log with nothing in it needs no identity to keep.
    epoch_saved: bool,
}

impl RoomLog {
    /// Opens (creating the parent directory) and primes the ring from the tail.
    ///
    /// A corrupt or unreadable log is not fatal: the room starts empty rather
    /// than the server refusing to boot. Losing chat history is recoverable;
    /// losing the terminal that history is about is not.
    pub fn open(path: PathBuf) -> Self {
        if let Some(dir) = path.parent() {
            if let Err(e) = std::fs::create_dir_all(dir) {
                log::error!("room log dir {}: {e}", dir.display());
            }
        }
        let ring = read_tail(&path);
        let next_seq = ring.back().map_or(0, |m| m.seq + 1);
        // A log with nothing in it is a new log, whatever the epoch file left
        // beside it says: deleting the history must not keep its identity.
        let (epoch, epoch_saved) = match read_epoch(&path) {
            Some(epoch) if !ring.is_empty() => (epoch, true),
            _ => (new_epoch(), false),
        };
        let mut log = Self { path, ring, next_seq, epoch, epoch_saved };
        // History from before epochs existed: name it now, not on the next
        // message, or it would be a different log after every restart.
        if !log.ring.is_empty() {
            log.save_epoch();
        }
        log
    }

    fn save_epoch(&mut self) {
        if !self.epoch_saved {
            write_epoch(&self.path, &self.epoch);
            self.epoch_saved = true;
        }
    }

    pub fn epoch(&self) -> &str {
        &self.epoch
    }

    /// Peer side: starts mirroring a different log. What this machine held is
    /// set aside under its old epoch's name rather than deleted — the hub's
    /// copy may be the thing that was lost. True if there was anything to set
    /// aside, as opposed to a first join adopting the hub's log.
    pub fn restart_as(&mut self, epoch: &str) -> bool {
        let had_copy = !self.ring.is_empty();
        if had_copy {
            let aside = self.path.with_extension(format!("{}.jsonl", self.epoch));
            if let Err(e) = std::fs::rename(&self.path, &aside) {
                log::error!("setting {} aside: {e}", self.path.display());
            }
        }
        self.ring.clear();
        self.next_seq = 0;
        self.epoch = epoch.to_string();
        self.epoch_saved = false;
        had_copy
    }

    /// Claims the next sequence number. Monotonic within a process run and,
    /// because it resumes from the log's last line, across restarts too.
    pub fn next_seq(&mut self) -> u64 {
        let seq = self.next_seq;
        self.next_seq += 1;
        seq
    }

    /// Appends to the ring and to disk. A write failure is logged, not
    /// propagated: the message is already live in the ring and on its way to
    /// every subscriber, so failing the post would be a lie.
    pub fn append(&mut self, msg: RoomMsg) {
        if self.ring.len() == RING_CAP {
            self.ring.pop_front();
        }
        let line = match serde_json::to_string(&msg) {
            Ok(l) => l,
            Err(e) => {
                log::error!("serializing room message: {e}");
                self.ring.push_back(msg);
                return;
            }
        };
        self.ring.push_back(msg);
        self.save_epoch();
        let written = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .and_then(|mut f| writeln!(f, "{line}"));
        if let Err(e) = written {
            log::error!("appending to {}: {e}", self.path.display());
        }
    }

    /// The newest message's sequence, if any.
    pub fn last_seq(&self) -> Option<u64> {
        self.ring.back().map(|m| m.seq)
    }

    /// Everything after `seq`, oldest first. `None` means "the whole window",
    /// which is what a client asks for on its first load.
    pub fn since(&self, seq: Option<u64>) -> Vec<RoomMsg> {
        match seq {
            Some(s) => self.ring.iter().filter(|m| m.seq > s).cloned().collect(),
            None => self.ring.iter().cloned().collect(),
        }
    }

    /// Paginated history read from the in-memory ring. Returns `(messages, has_more)`.
    /// - `since`: incremental catch-up after `seq` (oldest first).
    /// - `before`: page backwards for messages strictly older than `before` (capped by `limit`).
    /// - both `None`: tail window capped by `limit` (defaults to full ring for legacy callers).
    pub fn query(
        &self,
        since: Option<u64>,
        before: Option<u64>,
        limit: Option<usize>,
    ) -> (Vec<RoomMsg>, bool) {
        if let Some(s) = since {
            let msgs: Vec<RoomMsg> = self.ring.iter().filter(|m| m.seq > s).cloned().collect();
            return (msgs, false);
        }
        if let Some(b) = before {
            let older: Vec<RoomMsg> = self.ring.iter().filter(|m| m.seq < b).cloned().collect();
            let cap = limit.unwrap_or(DEFAULT_HISTORY_LIMIT).clamp(1, RING_CAP);
            if older.len() > cap {
                let start = older.len() - cap;
                return (older[start..].to_vec(), true);
            }
            return (older, false);
        }
        let cap = limit.unwrap_or(RING_CAP).clamp(1, RING_CAP);
        if self.ring.len() > cap {
            let start = self.ring.len() - cap;
            let msgs: Vec<RoomMsg> = self.ring.iter().skip(start).cloned().collect();
            return (msgs, true);
        }
        (self.ring.iter().cloned().collect(), false)
    }

    /// Selectively prunes chat messages from disk and memory after saving a
    /// timestamped backup. Keeps `next_seq` monotonic when messages remain and
    /// rotates `epoch` on full clear.
    pub fn prune(&mut self, spec: PruneSpec) -> Result<PruneResult, String> {
        let mut all = read_all_messages(&self.path);
        if all.is_empty() && !self.ring.is_empty() {
            all = self.ring.iter().cloned().collect();
        }
        let total = all.len();
        let kept: Vec<RoomMsg> = match spec {
            PruneSpec::KeepLast { keep } => {
                if keep >= total {
                    all
                } else {
                    all.split_off(total - keep)
                }
            }
            PruneSpec::BeforeSeq { before_seq } => {
                all.into_iter().filter(|m| m.seq >= before_seq).collect()
            }
            PruneSpec::BySeqs { seqs } => {
                let drop_set: HashSet<u64> = seqs.into_iter().collect();
                all.into_iter()
                    .filter(|m| !drop_set.contains(&m.seq))
                    .collect()
            }
            PruneSpec::NoticesOnly => all
                .into_iter()
                .filter(|m| m.kind != MsgKind::Notice)
                .collect(),
        };

        let removed = total.saturating_sub(kept.len());
        if removed == 0 {
            return Ok(PruneResult {
                removed: 0,
                remaining: kept.len(),
                backup_file: None,
                epoch: self.epoch.clone(),
            });
        }

        let backup_file = if self.path.exists() {
            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let backup = self.path.with_extension(format!("prune-{ts}.jsonl"));
            std::fs::copy(&self.path, &backup)
                .map_err(|e| format!("backup room log {}: {e}", backup.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&backup, std::fs::Permissions::from_mode(0o600));
            }
            backup.file_name().map(|n| n.to_string_lossy().into_owned())
        } else {
            None
        };

        let tmp = self.path.with_extension(format!("tmp-{}", std::process::id()));
        {
            let mut file = std::fs::File::create(&tmp)
                .map_err(|e| format!("create temp room log: {e}"))?;
            for m in &kept {
                let line = serde_json::to_string(m)
                    .map_err(|e| format!("serialize room message: {e}"))?;
                writeln!(file, "{line}").map_err(|e| format!("write temp room log: {e}"))?;
            }
            file.sync_all().map_err(|e| format!("sync temp room log: {e}"))?;
        }
        std::fs::rename(&tmp, &self.path)
            .map_err(|e| format!("replace room log: {e}"))?;

        let start = kept.len().saturating_sub(RING_CAP);
        self.ring = kept[start..].iter().cloned().collect();
        if kept.is_empty() {
            self.next_seq = 0;
            self.epoch = new_epoch();
            self.epoch_saved = false;
            write_epoch(&self.path, &self.epoch);
            self.epoch_saved = true;
        } else {
            let max_seq = kept.iter().map(|m| m.seq).max().unwrap_or(0);
            self.next_seq = self.next_seq.max(max_seq + 1);
            self.save_epoch();
        }

        Ok(PruneResult {
            removed,
            remaining: kept.len(),
            backup_file,
            epoch: self.epoch.clone(),
        })
    }
}

fn read_all_messages(path: &Path) -> Vec<RoomMsg> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in raw.lines() {
        if line.trim().is_empty() {
            continue;
        }
        if let Ok(msg) = serde_json::from_str::<RoomMsg>(line) {
            out.push(msg);
        }
    }
    out
}

fn epoch_path(log: &Path) -> PathBuf {
    log.with_extension("epoch")
}

fn read_epoch(log: &Path) -> Option<String> {
    let text = std::fs::read_to_string(epoch_path(log)).ok()?;
    let epoch = text.trim();
    (!epoch.is_empty()).then(|| epoch.to_string())
}

fn write_epoch(log: &Path, epoch: &str) {
    if let Err(e) = std::fs::write(epoch_path(log), epoch) {
        log::error!("writing {}: {e}", epoch_path(log).display());
    }
}

fn new_epoch() -> String {
    let mut bytes = [0u8; 8];
    if getrandom::fill(&mut bytes).is_err() {
        // Unique enough to tell two logs apart, which is all it is for.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        bytes = (nanos as u64).to_le_bytes();
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Reads up to the last [`RING_CAP`] well-formed messages.
///
/// Seeks to the last [`TAIL_BYTES`] and drops the first (probably partial)
/// line. Malformed lines are skipped rather than fatal — a half-written line
/// from a killed process must not cost the whole history.
fn read_tail(path: &Path) -> VecDeque<RoomMsg> {
    let mut file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(_) => return VecDeque::new(),
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let partial_first = len > TAIL_BYTES;
    if partial_first && file.seek(SeekFrom::End(-(TAIL_BYTES as i64))).is_err() {
        return VecDeque::new();
    }
    let mut buf = String::new();
    // Lossy on purpose: one bad byte shouldn't discard the log.
    let mut bytes = Vec::new();
    if file.read_to_end(&mut bytes).is_err() {
        return VecDeque::new();
    }
    buf.push_str(&String::from_utf8_lossy(&bytes));

    let mut lines = buf.lines();
    if partial_first {
        lines.next();
    }
    let mut ring = VecDeque::new();
    for line in lines {
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<RoomMsg>(line) {
            Ok(msg) => {
                if ring.len() == RING_CAP {
                    ring.pop_front();
                }
                ring.push_back(msg);
            }
            Err(e) => log::warn!("skipping malformed room log line: {e}"),
        }
    }
    ring
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::room::Participant;

    fn tmp(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "phantom-room-{tag}-{}-{:?}.jsonl",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    fn msg(seq: u64, text: &str) -> RoomMsg {
        RoomMsg {
            seq,
            ts: 0,
            from: Participant::human("local"),
            mentions: Vec::new(),
            text: text.into(),
            refs: Vec::new(),
            kind: Default::default(),
        }
    }

    #[test]
    fn seq_is_monotonic_and_resumes_across_reopen() {
        let path = tmp("seq");
        let mut log = RoomLog::open(path.clone());
        assert_eq!(log.next_seq(), 0);
        assert_eq!(log.next_seq(), 1);
        log.append(msg(1, "hi"));

        // A restart must not hand out a seq the log already used, or a
        // reconnecting client's `since` filter would silently drop messages.
        let mut reopened = RoomLog::open(path.clone());
        assert_eq!(reopened.next_seq(), 2);
        std::fs::remove_file(&path).ok();
        std::fs::remove_file(path.with_extension("epoch")).ok();
    }

    #[test]
    fn since_filters_and_round_trips_through_disk() {
        let path = tmp("since");
        let mut log = RoomLog::open(path.clone());
        for i in 0..3 {
            log.append(msg(i, &format!("m{i}")));
        }
        assert_eq!(log.since(None).len(), 3);
        let tail = log.since(Some(0));
        assert_eq!(tail.len(), 2);
        assert_eq!(tail[0].text, "m1");

        let reopened = RoomLog::open(path.clone());
        assert_eq!(reopened.since(None).len(), 3);
        assert_eq!(reopened.since(Some(1))[0].text, "m2");
        std::fs::remove_file(&path).ok();
        std::fs::remove_file(path.with_extension("epoch")).ok();
    }

    #[test]
    fn malformed_line_is_skipped_not_fatal() {
        let path = tmp("bad");
        let mut log = RoomLog::open(path.clone());
        log.append(msg(0, "good"));
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"{not json\n")
            .unwrap();
        let reopened = RoomLog::open(path.clone());
        assert_eq!(reopened.since(None).len(), 1);
        std::fs::remove_file(&path).ok();
        std::fs::remove_file(path.with_extension("epoch")).ok();
    }

    #[test]
    fn a_log_keeps_its_epoch_until_it_is_a_new_log() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("room.jsonl");
        let mut log = RoomLog::open(path.clone());
        let first = log.epoch().to_string();
        log.append(msg(0, "hi"));
        // Reopened with its history: the same log.
        assert_eq!(RoomLog::open(path.clone()).epoch(), first);
        // History deleted, epoch file left behind: a new log all the same, or
        // everyone holding the old messages would mistake the new ones for them.
        std::fs::remove_file(&path).unwrap();
        assert_ne!(RoomLog::open(path.clone()).epoch(), first);
    }

    #[test]
    fn a_mirror_restarting_as_another_log_sets_the_old_one_aside() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mirror.jsonl");
        let mut log = RoomLog::open(path.clone());
        let old = log.epoch().to_string();
        log.append(msg(41, "from the old hub log"));

        log.restart_as("feedface");
        assert_eq!(log.epoch(), "feedface");
        assert!(log.since(None).is_empty());
        assert!(dir.path().join(format!("mirror.{old}.jsonl")).exists(), "kept, not deleted");
        // And it stays that log across a restart of this machine.
        log.append(msg(0, "from the new one"));
        assert_eq!(RoomLog::open(path).epoch(), "feedface");
    }

    #[test]
    fn ring_is_capped() {
        let path = tmp("cap");
        let mut log = RoomLog::open(path.clone());
        for i in 0..(RING_CAP as u64 + 10) {
            log.append(msg(i, "x"));
        }
        assert_eq!(log.since(None).len(), RING_CAP);
        std::fs::remove_file(&path).ok();
        std::fs::remove_file(path.with_extension("epoch")).ok();
    }

    #[test]
    fn query_paginates_tail_and_before_cursor() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("page.jsonl");
        let mut log = RoomLog::open(path);
        for i in 1..=150 {
            log.append(msg(i, &format!("m{i}")));
        }
        let (tail, has_more) = log.query(None, None, Some(100));
        assert_eq!(tail.len(), 100);
        assert_eq!(tail.first().unwrap().seq, 51);
        assert_eq!(tail.last().unwrap().seq, 150);
        assert!(has_more);

        let (older, has_more2) = log.query(None, Some(51), Some(100));
        assert_eq!(older.len(), 50);
        assert_eq!(older.first().unwrap().seq, 1);
        assert_eq!(older.last().unwrap().seq, 50);
        assert!(!has_more2);
    }

    #[test]
    fn prune_selectively_clears_with_backup_and_rotates_epoch_on_full_clear() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("prune.jsonl");
        let mut log = RoomLog::open(path.clone());
        let initial_epoch = log.epoch().to_string();
        for i in 1..=5 {
            let mut m = msg(i, &format!("m{i}"));
            if i == 2 {
                m.kind = MsgKind::Notice;
            }
            log.append(m);
        }

        let r1 = log.prune(PruneSpec::NoticesOnly).unwrap();
        assert_eq!(r1.removed, 1);
        assert_eq!(r1.remaining, 4);
        assert!(r1.backup_file.is_some());
        assert_eq!(r1.epoch, initial_epoch);
        assert_eq!(log.next_seq(), 6);

        let r2 = log.prune(PruneSpec::BeforeSeq { before_seq: 4 }).unwrap();
        assert_eq!(r2.removed, 2);
        assert_eq!(r2.remaining, 2);
        assert_eq!(log.since(None).iter().map(|m| m.seq).collect::<Vec<_>>(), vec![4, 5]);

        let r3 = log.prune(PruneSpec::KeepLast { keep: 0 }).unwrap();
        assert_eq!(r3.removed, 2);
        assert_eq!(r3.remaining, 0);
        assert_ne!(r3.epoch, initial_epoch);
        assert!(log.since(None).is_empty());
        assert_eq!(log.next_seq(), 0);
    }
}
