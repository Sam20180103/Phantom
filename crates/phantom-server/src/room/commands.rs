//! The room's `invoke` surface: post, history, roster, peek.

use serde::Deserialize;
use serde_json::Value;

use super::credentials::CredentialsStore;
use super::{peer, Participant, Ref};
use crate::runtime::session::Connection;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PostArgs {
    text: String,
    #[serde(default)]
    refs: Vec<Ref>,
    #[serde(default)]
    attach: Vec<super::attach::Attachment>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HistoryArgs {
    #[serde(default)]
    since: Option<u64>,
    #[serde(default)]
    before: Option<u64>,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PeekArgs {
    target: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RosterArgs {
    cwd: String,
    #[serde(default)]
    workspace: Option<phantom_core::workspace::WorkspaceEnv>,
}

impl Connection {
    pub async fn dispatch_room(
        &self,
        cmd: &str,
        args: Value,
        username: Option<&str>,
    ) -> Option<Result<Value, String>> {
        Some(match cmd {
            "room_post" => match parse::<PostArgs>(args) {
                Ok(a) => self.room_post(a, username),
                Err(e) => Err(e),
            },
            "room_history" => match parse::<HistoryArgs>(args) {
                Ok(a) => {
                    let (messages, has_more) = self.rooms.history_page(a.since, a.before, a.limit);
                    Ok(serde_json::json!({
                        "room": self.rooms.title(),
                        "localPeer": self.rooms.local_peer(),
                        "epoch": self.rooms.epoch(),
                        "messages": messages,
                        "hasMore": has_more,
                    }))
                }
                Err(e) => Err(e),
            },
            "room_roster" => match parse::<RosterArgs>(args) {
                Ok(a) => self.room_roster(a.cwd, a.workspace).await,
                Err(e) => Err(e),
            },
            "room_peek" => match parse::<PeekArgs>(args) {
                Ok(a) => match super::parse_target(&a.target, &self.rooms.local_peer()) {
                    Some((peer, agent)) => peer::peek(&self.app, &peer, &agent, true)
                        .await
                        .map(Value::String),
                    None => Err(format!("{:?} is not an agent", a.target)),
                },
                Err(e) => Err(e),
            },
            _ => return None,
        })
    }

    fn room_post(&self, a: PostArgs, username: Option<&str>) -> Result<Value, String> {
        let workspace = self.app.config.room.workspace.as_deref();
        let local_peer = self.rooms.local_peer();
        let mut refs = a.refs;
        refs.extend(super::attach::store(workspace, &local_peer, a.attach)?);
        let speaker = username
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&local_peer);
        let from = Participant::human(speaker);
        let online = self.app.online_room_agents();
        match self
            .rooms
            .post_with_online(from, a.text, refs, &online)
            .map_err(|e| e.to_string())?
        {
            Some(msg) => {
                peer::fanout(&self.app, &msg);
                Ok(serde_json::json!(msg))
            }
            None => Ok(Value::Null),
        }
    }

    async fn room_roster(
        &self,
        cwd: String,
        workspace: Option<phantom_core::workspace::WorkspaceEnv>,
    ) -> Result<Value, String> {
        let mut agents = match self.agent_list(cwd, workspace).await? {
            Value::Array(agents) => agents,
            _ => Vec::new(),
        };
        if let Some(a) = &self.app.config.room.assistant {
            agents.insert(
                0,
                serde_json::json!({
                    "name": a.name,
                    "role": "assistant",
                    "running": true,
                    "state": self.rooms.assistant_state(),
                }),
            );
        }
        Ok(roster_entries_with_credentials(
            &self.rooms,
            &self.app.agents,
            &agents,
            Some(&self.app.credentials),
        ))
    }
}

/// Builds the roster the UI offers for `@` completion.
pub(crate) fn roster_entries_with_credentials(
    rooms: &super::Rooms,
    tracker: &crate::runtime::rmux_pty::AgentTracker,
    local_agents: &[Value],
    credentials: Option<&CredentialsStore>,
) -> Value {
    let peer = rooms.local_peer();
    let mut entries = vec![serde_json::json!({
        "id": Participant::human(&peer).display(),
        "peer": peer,
        "agent": Value::Null,
        "role": "human",
        "running": true,
    })];
    let mut seen_ids = std::collections::HashSet::new();
    seen_ids.insert(Participant::human(&peer).display());

    for a in local_agents {
        let name = a.get("name").and_then(Value::as_str).unwrap_or_default();
        let id = Participant::agent(&peer, name).display();
        seen_ids.insert(id.clone());
        entries.push(serde_json::json!({
            "id": id,
            "peer": peer,
            "agent": name,
            "role": a.get("role").cloned().unwrap_or(Value::Null),
            "running": a.get("running").cloned().unwrap_or(Value::Bool(false)),
            "state": a
                .get("state")
                .filter(|s| !s.is_null())
                .cloned()
                .unwrap_or_else(|| tracker.state(&format!("phantom-agent-{name}")).into()),
        }));
    }
    if let Some(creds) = credentials {
        for eph in creds.list_ephemeral_agents() {
            if seen_ids.insert(eph.agent_id.clone()) {
                entries.push(serde_json::json!({
                    "id": eph.agent_id,
                    "peer": eph.owner,
                    "agent": eph.name,
                    "role": "managed",
                    "running": true,
                    "state": tracker.state(&eph.session_id),
                }));
            }
        }
        if let Ok(registered) = creds.list_active_registered_agents() {
            for reg in registered {
                if seen_ids.insert(reg.agent_id.clone()) {
                    entries.push(serde_json::json!({
                        "id": reg.agent_id,
                        "peer": reg.owner,
                        "agent": reg.name,
                        "role": reg.role,
                        "running": true,
                        "state": Value::Null,
                    }));
                }
            }
        }
    }
    for (peer_name, a) in rooms.remote_agents() {
        let id = Participant::agent(&peer_name, &a.name).display();
        if seen_ids.insert(id.clone()) {
            entries.push(serde_json::json!({
                "id": id,
                "peer": peer_name,
                "agent": a.name,
                "role": a.role,
                "running": a.running,
                "state": a.state,
            }));
        }
    }
    Value::Array(entries)
}

fn parse<T: serde::de::DeserializeOwned>(args: Value) -> Result<T, String> {
    serde_json::from_value(args).map_err(|e| format!("bad arguments: {e}"))
}
