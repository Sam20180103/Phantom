// Embedded terminals use the Hub WAL as their durable inbox. Only a fresh
// intent commit permits one write. A recovered intent can never send again.
use super::{credentials::sha256_hex, peer, Ref};
use crate::AppState;
use phantom_room::{Kind, Principal, Service};
use serde_json::{json, Value};
use std::{future::Future, sync::Arc, time::Duration};

pub(crate) fn enabled() -> bool {
    std::env::var("PHANTOM_ROOM_V2_TERMINAL").as_deref() == Ok("1")
}

fn principal(id: &str) -> Principal {
    Principal {
        principal_id: id.into(),
        kind: Kind::Agent,
        scopes: vec![],
    }
}

async fn record(svc: &Arc<Service>, job: &Value, kind: &str, data: Value) -> bool {
    let Some(id) = job["delivery_id"].as_str() else {
        return false;
    };
    let key = match data["ref"].as_str() {
        Some(name) => format!("local:{id}:{kind}:{}", sha256_hex(name)),
        None => format!("local:{id}:{kind}"),
    };
    let receipt = json!({"v":2,"room_id":svc.room(),"task_id":job["task_id"],
        "recipient":job["recipient"],"attempt":job["attempt"],"delivery_id":id,
        "kind":kind,"event_id":key,"data":data});
    let p = principal(job["recipient"].as_str().unwrap_or_default());
    match svc.apply_write(&p, receipt, true).await {
        Ok(r) => r["result"] == "ok",
        Err(e) => {
            log::warn!("terminal receipt {kind} failed: {e}");
            false
        }
    }
}

async fn unknown(svc: &Arc<Service>, job: &Value) {
    record(
        svc,
        job,
        "unknown",
        json!({"reason":"execution_unverified"}),
    )
    .await;
}

async fn check_files(state: &Arc<AppState>, svc: &Arc<Service>, job: &Value) -> bool {
    for artifact in job["data"]["artifacts"].as_array().into_iter().flatten() {
        if artifact["required"] != true {
            continue;
        }
        let name = artifact["ref"].as_str().unwrap_or_default();
        if job["verified"]
            .as_array()
            .is_some_and(|v| v.iter().any(|x| x == name))
        {
            continue;
        }
        let (owner, file) = name.split_once('/').unwrap_or_default();
        let valid = if super::is_plain_name(owner)
            && super::is_plain_name(file)
            && !file.starts_with('.')
            && !phantom_protocol::path::is_secret_path(file)
        {
            let reference = Ref::Handoff {
                peer: owner.into(),
                file: file.into(),
            };
            peer::resolve_ref(state, reference).await.is_ok_and(|text| {
                text.len() <= 65536
                    && artifact["bytes"] == text.len()
                    && artifact["sha256"] == sha256_hex(&text)
            })
        } else {
            false
        };
        if !valid {
            record(
                svc,
                job,
                "artifact_failed",
                json!({"ref":name,"reason":"unavailable_or_digest_mismatch"}),
            )
            .await;
            return false;
        }
        if !record(svc, job, "artifact_verified", artifact.clone()).await {
            return false;
        }
    }
    true
}

async fn deliver(svc: &Arc<Service>, job: &Value, send: impl Future<Output = bool>) {
    if job["intent"] == true {
        unknown(svc, job).await;
    } else if record(svc, job, "injection_intent", json!({})).await {
        if send.await {
            record(svc, job, "injected", json!({})).await;
        } else {
            unknown(svc, job).await;
        }
    }
}

async fn drain(state: &Arc<AppState>, svc: &Arc<Service>) -> Result<(), &'static str> {
    let agents = state.credentials.list_ephemeral_agents();
    for agent in &agents {
        for job in svc.pending_jobs(&principal(&agent.agent_id)).await? {
            if job["kind"] == "dispatch" {
                record(svc, &job, "peer_stored", json!({})).await;
            }
        }
    }
    for job in svc.local_inbox().await? {
        if job["intent"] == true {
            unknown(svc, &job).await;
            continue;
        }
        let Some(agent) = agents.iter().find(|a| job["recipient"] == a.agent_id) else {
            continue;
        };
        if !check_files(state, svc, &job).await {
            continue;
        }
        // Never paste user-provided task text, filenames or task IDs into a PTY.
        let Some(id) = job["delivery_id"]
            .as_str()
            .filter(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
        else {
            continue;
        };
        let note = format!("[Room v2] Check room_tasks for delivery {id}. Verify scope and attachments before claiming.");
        deliver(svc, &job, async {
            if state.rooms.is_peer()
                || !state
                    .credentials
                    .list_ephemeral_agents()
                    .iter()
                    .any(|a| a.id == agent.id)
            {
                return false;
            }
            matches!(
                state
                    .room_rmux
                    .deliver_room_message(&agent.name, &note, Duration::from_secs(2))
                    .await,
                Ok(true)
            )
        })
        .await;
    }
    Ok(())
}

pub(crate) async fn run(state: Arc<AppState>) {
    let Some(svc) = &state.room_v2 else { return };
    let mut changed = svc.subscribe();
    loop {
        if !state.rooms.is_peer() {
            if let Err(e) = drain(&state, svc).await {
                log::warn!("terminal inbox: {e}");
            }
        }
        tokio::select! {
            _=tokio::time::sleep(Duration::from_secs(30))=>(),
            _=changed.changed()=>(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use phantom_room::Scope;

    #[tokio::test]
    async fn restart_never_repeats_terminal_write() {
        for crash in ["stored", "intent", "written", "confirmed"] {
            let dir = tempfile::tempdir().unwrap();
            let open =
                || Service::open("main".into(), dir.path().to_owned(), vec![], None).unwrap();
            let svc = open();
            let alice = Principal {
                principal_id: "alice".into(),
                kind: Kind::Human,
                scopes: vec![Scope::Write],
            };
            let agent = principal("alice/cli");
            let create = json!({"v":2,"room_id":"main","task_id":"t","kind":"task.create","request_id":"r",
                "expected_version":0,"data":{"workspace_id":"w","goal":"g","scope":["s"],"acceptance":["a"],"assignee":"alice/cli"}});
            assert_eq!(
                svc.apply_write(&alice, create, false).await.unwrap()["result"],
                "ok"
            );
            let job = svc.pending_jobs(&agent).await.unwrap().remove(0);
            assert!(record(&svc, &job, "peer_stored", json!({})).await);
            assert!(!record(&svc, &job, "peer_stored", json!({})).await);
            let mut writes = 0;
            if crash != "stored" {
                assert!(record(&svc, &job, "injection_intent", json!({})).await);
                if crash != "intent" {
                    writes += 1;
                }
                if crash == "confirmed" {
                    assert!(record(&svc, &job, "injected", json!({})).await);
                }
            }
            drop(svc);
            let svc = open();
            for j in svc.local_inbox().await.unwrap() {
                deliver(&svc, &j, async {
                    writes += 1;
                    true
                })
                .await;
            }
            deliver(&svc, &job, async {
                writes += 1;
                true
            })
            .await;
            assert_eq!(writes, usize::from(crash != "intent"), "{crash}");
            assert!(svc.local_inbox().await.unwrap().is_empty());
            let events = svc.sync_events(&agent, 0).await.unwrap().0;
            let uncertain = matches!(crash, "intent" | "written");
            assert_eq!(
                events.last().unwrap()["kind"],
                if uncertain { "unknown" } else { "injected" }
            );
            if uncertain {
                assert!(!record(&svc, &job, "acked", json!({})).await);
                assert!(
                    record(
                        &svc,
                        &job,
                        "acked",
                        json!({"evidence":"manual reconciliation"})
                    )
                    .await
                );
            }
        }
    }
}
