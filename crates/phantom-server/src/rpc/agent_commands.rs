//! Agent-hook dispatch and managed-agent environment/scope helpers.

use std::path::Path;

use phantom_core::agent;
use serde::Deserialize;
use serde_json::Value;

/// Fixed scope set granted to managed ephemeral agents.
/// Never includes `decision:approve` or host PTY/filesystem access.
pub const MANAGED_AGENT_SCOPES: &[&str] = &[
    "room:post",
    "task:claim",
    "task:update",
    "decision:propose",
];

#[derive(Deserialize)]
struct AgentArgs {
    agent: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InstallMcpArgs {
    tool: String,
    mcp_url: String,
    token: String,
    #[serde(default)]
    server_name: Option<String>,
}

pub fn dispatch(cmd: &str, args: Value) -> Option<Result<Value, String>> {
    Some(match cmd {
        "agent_enable_hooks" => parse(args)
            .and_then(|a: AgentArgs| agent::agent_enable_hooks(a.agent).map(|()| Value::Null)),
        "agent_hooks_status" => {
            parse(args).map(|a: AgentArgs| serde_json::json!(agent::agent_hooks_status(a.agent)))
        }
        "agent_detect_local" => Ok(serde_json::json!(agent::agent_detect_local())),
        "agent_install_mcp_config" => parse(args).and_then(|a: InstallMcpArgs| {
            agent::agent_install_mcp_config(a.tool, a.mcp_url, a.token, a.server_name)
                .map(|installed| serde_json::json!(installed))
        }),
        _ => return None,
    })
}

/// Formats the canonical Room identity `<owner>/<name>` for an agent.
#[cfg(test)]
pub fn format_agent_id(owner: &str, name: &str) -> String {
    let owner = owner.trim();
    let name = name.trim();
    if owner.is_empty() {
        name.to_string()
    } else {
        format!("{owner}/{name}")
    }
}

/// Returns true iff every scope is an allowed agent scope and `decision:approve`
/// is never granted.
pub fn agent_scopes_are_safe(scopes: &[String]) -> bool {
    !scopes.is_empty()
        && scopes
            .iter()
            .all(|s| MANAGED_AGENT_SCOPES.contains(&s.as_str()) && s != "decision:approve")
}

/// Builds the `KEY=VALUE` environment variables injected into a managed agent
/// session so it can reach the Room without any manual token configuration.
pub fn build_managed_agent_env(
    token: &str,
    room_url: &str,
    agent_id: &str,
    room_ca: Option<&Path>,
) -> Vec<String> {
    let mut env = vec![
        format!("PHANTOM_ROOM_TOKEN={token}"),
        format!("PHANTOM_ROOM_URL={room_url}"),
        format!("PHANTOM_AGENT_ID={agent_id}"),
    ];
    if let Some(ca) = room_ca {
        let ca_str = ca.to_string_lossy();
        if !ca_str.trim().is_empty() {
            env.push(format!("PHANTOM_ROOM_CA={ca_str}"));
        }
    }
    env
}

/// Merges `injected` `KEY=VALUE` entries into `base_env`, replacing any
/// existing entries with the same key so credentials are never duplicated.
pub fn merge_env_vars(base_env: &mut Vec<String>, injected: Vec<String>) {
    for entry in injected {
        if let Some((key, _)) = entry.split_once('=') {
            let prefix = format!("{key}=");
            base_env.retain(|existing| !existing.starts_with(&prefix));
        }
        base_env.push(entry);
    }
}

fn parse<T: serde::de::DeserializeOwned>(args: Value) -> Result<T, String> {
    serde_json::from_value(args).map_err(|e| format!("bad arguments: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_scopes_never_include_decision_approve() {
        assert!(!MANAGED_AGENT_SCOPES.contains(&"decision:approve"));
        let scopes: Vec<String> = MANAGED_AGENT_SCOPES.iter().map(|s| (*s).to_string()).collect();
        assert!(agent_scopes_are_safe(&scopes));

        let mut escalated = scopes.clone();
        escalated.push("decision:approve".to_string());
        assert!(!agent_scopes_are_safe(&escalated));
        assert!(!agent_scopes_are_safe(&[]));
    }

    #[test]
    fn builds_managed_agent_env_with_and_without_ca() {
        let env = build_managed_agent_env(
            "tok-123",
            "https://100.64.0.16:8099",
            "sam/claude",
            None,
        );
        assert_eq!(
            env,
            vec![
                "PHANTOM_ROOM_TOKEN=tok-123",
                "PHANTOM_ROOM_URL=https://100.64.0.16:8099",
                "PHANTOM_AGENT_ID=sam/claude",
            ]
        );

        let with_ca = build_managed_agent_env(
            "tok-456",
            "https://100.64.0.16:8099",
            "sam/claude",
            Some(Path::new("/etc/phantom/ca.pem")),
        );
        assert_eq!(
            with_ca,
            vec![
                "PHANTOM_ROOM_TOKEN=tok-456",
                "PHANTOM_ROOM_URL=https://100.64.0.16:8099",
                "PHANTOM_AGENT_ID=sam/claude",
                "PHANTOM_ROOM_CA=/etc/phantom/ca.pem",
            ]
        );
    }

    #[test]
    fn merge_env_vars_replaces_existing_keys_without_duplication() {
        let mut base = vec![
            "PATH=/usr/bin".to_string(),
            "PHANTOM_ROOM_TOKEN=stale".to_string(),
            "PHANTOM_AGENT_ID=old/agent".to_string(),
        ];
        merge_env_vars(
            &mut base,
            build_managed_agent_env("fresh", "https://hub:8099", "sam/claude", None),
        );
        assert_eq!(
            base.iter()
                .filter(|e| e.starts_with("PHANTOM_ROOM_TOKEN="))
                .count(),
            1
        );
        assert!(base.contains(&"PATH=/usr/bin".to_string()));
        assert!(base.contains(&"PHANTOM_ROOM_TOKEN=fresh".to_string()));
        assert!(base.contains(&"PHANTOM_ROOM_URL=https://hub:8099".to_string()));
        assert!(base.contains(&"PHANTOM_AGENT_ID=sam/claude".to_string()));
    }

    #[test]
    fn format_agent_id_joins_owner_and_name() {
        assert_eq!(format_agent_id("sam", "claude"), "sam/claude");
        assert_eq!(format_agent_id(" sam ", " claude "), "sam/claude");
        assert_eq!(format_agent_id("", "claude"), "claude");
    }
}
