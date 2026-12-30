//! Optional server-side snapshot storage for browser Spaces sync.
//!
//! Browsers keep their own local Spaces by default and can explicitly push
//! their layout to the server or pull the server snapshot to overwrite local
//! state.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use serde_json::Value;

const FILE_NAME: &str = "spaces-sync.json";
const MAX_SNAPSHOT_BYTES: usize = 2 * 1024 * 1024;

#[derive(Deserialize)]
struct SaveArgs {
    snapshot: Value,
}

fn store_path(root: &Path) -> PathBuf {
    root.join(FILE_NAME)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn save_to(root: &Path, snapshot: Value) -> Result<Value, String> {
    if !snapshot.is_object() {
        return Err("spaces snapshot must be a JSON object".into());
    }
    let updated_at = now_ms();
    let payload = serde_json::json!({
        "updatedAt": updated_at,
        "snapshot": snapshot,
    });
    let bytes = serde_json::to_vec(&payload).map_err(|e| format!("encode spaces snapshot: {e}"))?;
    if bytes.len() > MAX_SNAPSHOT_BYTES {
        return Err("spaces snapshot exceeds 2 MiB limit".into());
    }
    std::fs::create_dir_all(root)
        .map_err(|e| format!("create {}: {e}", root.display()))?;

    static SEQ: AtomicU64 = AtomicU64::new(0);
    let tmp = root.join(format!(
        ".spaces-sync.{}.{}.tmp",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .map_err(|e| format!("create {}: {e}", tmp.display()))?;
    if let Err(e) = file.write_all(&bytes).and_then(|()| file.sync_all()) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("write {}: {e}", tmp.display()));
    }
    drop(file);
    let dest = store_path(root);
    if let Err(e) = std::fs::rename(&tmp, &dest) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("replace {}: {e}", dest.display()));
    }
    Ok(serde_json::json!({ "updatedAt": updated_at }))
}

fn load_from(root: &Path) -> Result<Value, String> {
    let path = store_path(root);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Value::Null),
        Err(e) => return Err(format!("read {}: {e}", path.display())),
    };
    serde_json::from_str(&text).map_err(|e| format!("parse {}: {e}", path.display()))
}

pub fn dispatch(cmd: &str, args: Value) -> Option<Result<Value, String>> {
    if !matches!(cmd, "spaces_sync_save" | "spaces_sync_load") {
        return None;
    }
    Some((|| {
        let root = dirs::data_dir()
            .ok_or("application data directory unavailable")?
            .join("phantom");
        match cmd {
            "spaces_sync_save" => {
                let a: SaveArgs =
                    serde_json::from_value(args).map_err(|e| format!("bad arguments: {e}"))?;
                save_to(&root, a.snapshot)
            }
            "spaces_sync_load" => load_from(&root),
            _ => unreachable!(),
        }
    })())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_snapshot_and_handles_missing() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load_from(dir.path()).unwrap(), Value::Null);

        let snap = serde_json::json!({
            "spaces": [{ "id": "default", "name": "Default" }],
            "states": { "default": { "tabs": [], "activeTabIndex": 0 } }
        });
        let saved = save_to(dir.path(), snap.clone()).unwrap();
        let updated_at = saved["updatedAt"].as_u64().unwrap();
        assert!(updated_at > 0);

        let loaded = load_from(dir.path()).unwrap();
        assert_eq!(loaded["updatedAt"].as_u64(), Some(updated_at));
        assert_eq!(loaded["snapshot"], snap);
    }

    #[test]
    fn rejects_non_object_and_oversized_snapshots() {
        let dir = tempfile::tempdir().unwrap();
        assert!(save_to(dir.path(), serde_json::json!([1, 2, 3])).is_err());

        let huge = serde_json::json!({ "pad": "x".repeat(MAX_SNAPSHOT_BYTES + 1) });
        assert!(save_to(dir.path(), huge).is_err());
    }
}
