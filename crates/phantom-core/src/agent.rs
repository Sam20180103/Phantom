use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

// How a given agent's hook delivers our OSC 777 marker into the terminal.
#[derive(Clone, Copy)]
enum Delivery {
    // Claude returns the sequence via a `terminalSequence` JSON field (it lost
    // /dev/tty access in v2.1.139) and emits it in-band. Cross-platform.
    TerminalSequence,
    // Codex/Gemini hooks can't write to the terminal, so the hook command emits
    // the marker itself: to /dev/tty on Unix, via a CONOUT$ helper on Windows.
    Osc,
}

struct AgentSpec {
    agent: &'static str,
    dir: &'static str,
    file: &'static str,
    events: &'static [(&'static str, &'static str)],
    matcher: bool,
    delivery: Delivery,
}

const AGENTS: &[AgentSpec] = &[
    AgentSpec {
        agent: "claude",
        dir: ".claude",
        file: "settings.json",
        events: &[
            ("UserPromptSubmit", "working"),
            ("Notification", "attention"),
            ("Stop", "finished"),
        ],
        matcher: false,
        delivery: Delivery::TerminalSequence,
    },
    AgentSpec {
        agent: "codex",
        dir: ".codex",
        file: "hooks.json",
        events: &[
            ("UserPromptSubmit", "working"),
            ("PermissionRequest", "attention"),
            ("Stop", "finished"),
        ],
        matcher: false,
        delivery: Delivery::Osc,
    },
    AgentSpec {
        agent: "gemini",
        dir: ".gemini",
        file: "settings.json",
        events: &[
            ("BeforeAgent", "working"),
            ("Notification", "attention"),
            ("AfterAgent", "finished"),
        ],
        matcher: true,
        delivery: Delivery::Osc,
    },
];

const AGY_HOOKS_DIR: &str = ".gemini/config";
const AGY_HOOKS_FILE: &str = "hooks.json";
const AGY_HOOK_GROUP: &str = "terax-notifications";

#[cfg(unix)]
fn agy_hook_command(event: &str, response_json: &str) -> String {
    format!(
        r#"[ -n "$TERAX_TERMINAL" ] && {{ printf '\033]777;notify;Terax;agy;{event}\007' > /dev/tty 2>/dev/null || true; }}; printf '{response_json}'"#
    )
}

#[cfg(windows)]
fn agy_hook_command(event: &str, response_json: &str) -> String {
    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "terax.exe".to_string());
    format!(r#""{exe}" __terax_notify agy {event} & echo {response_json}"#)
}

fn agy_status_needle(event: &str) -> String {
    #[cfg(unix)]
    {
        format!("notify;Terax;agy;{event}")
    }
    #[cfg(windows)]
    {
        format!("__terax_notify agy {event}")
    }
}

fn merge_agy_hooks(mut root: Value) -> Value {
    if !root.is_object() {
        root = json!({});
    }
    let obj = root.as_object_mut().unwrap();
    obj.insert(
        AGY_HOOK_GROUP.to_string(),
        json!({
            "PreInvocation": [
                {
                    "type": "command",
                    "command": agy_hook_command("working", "{}"),
                    "timeout": 5
                }
            ],
            "PreToolUse": [
                {
                    "matcher": "ask_question",
                    "hooks": [
                        {
                            "type": "command",
                            "command": agy_hook_command("attention", r#"{"decision":"allow"}"#),
                            "timeout": 5
                        }
                    ]
                }
            ],
            "Stop": [
                {
                    "type": "command",
                    "command": agy_hook_command("finished", r#"{"decision":"allow"}"#),
                    "timeout": 5
                }
            ]
        }),
    );
    root
}

fn enable_agy_hooks() -> Result<(), String> {
    let path = home_path(AGY_HOOKS_DIR, AGY_HOOKS_FILE)?;
    let dir = path.parent().unwrap();
    std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    let existing = match std::fs::read_to_string(&path) {
        Ok(s) => existing_config(Some(&s), &path)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({}),
        Err(e) => return Err(format!("read {}: {e}", path.display())),
    };
    let merged = merge_agy_hooks(existing);
    let out = serde_json::to_string_pretty(&merged).map_err(|e| e.to_string())?;
    write_atomic(&path, &out)
}

const PI_EXTENSION_DIR: &str = ".pi/agent/extensions";
const PI_EXTENSION_FILE: &str = "terax-notifications.ts";
const PI_EXTENSION_MARKER: &str = "terax-pi-notifications-v1";
const PI_STATUS_NEEDLES: [&str; 6] = [
    PI_EXTENSION_MARKER,
    "agent_start",
    "agent_settled",
    "notify;Terax;pi;${event}",
    "emit(\"working\")",
    "emit(\"finished\")",
];
const PI_EXTENSION: &str = r#"// terax-pi-notifications-v1
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

export default function (pi: ExtensionAPI) {
  const emit = (event: "working" | "finished") => {
    if (process.env.TERAX_TERMINAL) {
      process.stdout.write(`\u001b]777;notify;Terax;pi;${event}\u0007`);
    }
  };

  pi.on("agent_start", () => emit("working"));
  pi.on("agent_settled", () => emit("finished"));
}
"#;

// Substrings identifying a hook command as ours, across every form we've ever
// emitted (legacy /dev/tty Claude, current TerminalSequence, Osc, Windows
// helper). Used to prune our own groups before reinserting so installs are
// idempotent and migrate older markers.
const OWNED_MARKERS: [&str; 3] = ["notify;Terax;", "terax;notify", "__terax_notify"];

fn find(agent: &str) -> Result<&'static AgentSpec, String> {
    AGENTS
        .iter()
        .find(|s| s.agent == agent)
        .ok_or_else(|| format!("unknown agent {agent}"))
}

fn hook_command(spec: &AgentSpec, event: &str) -> String {
    match spec.delivery {
        Delivery::TerminalSequence => format!(
            r#"[ -n "$TERAX_TERMINAL" ] && printf '{{"terminalSequence":"\\u001b]777;notify;Terax;{event}\\u0007"}}' || true"#
        ),
        Delivery::Osc => osc_command(spec.agent, event),
    }
}

// Marker to the tty, then `{}` on stdout: Codex/Gemini require a JSON no-op.
#[cfg(unix)]
fn osc_command(agent: &str, event: &str) -> String {
    format!(
        r#"[ -n "$TERAX_TERMINAL" ] && printf '\033]777;notify;Terax;{agent};{event}\007' > /dev/tty; printf '{{}}'"#
    )
}

#[cfg(windows)]
fn osc_command(agent: &str, event: &str) -> String {
    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "terax.exe".to_string());
    format!(r#""{exe}" __terax_notify {agent} {event}"#)
}

// The stable substring that proves a given (agent, event) hook is installed.
// Kept in sync with hook_command so status reflects what enable writes.
fn status_needle(spec: &AgentSpec, event: &str) -> String {
    match spec.delivery {
        Delivery::TerminalSequence => format!("notify;Terax;{event}"),
        Delivery::Osc => {
            #[cfg(unix)]
            {
                format!("notify;Terax;{};{event}", spec.agent)
            }
            #[cfg(windows)]
            {
                format!("__terax_notify {} {event}", spec.agent)
            }
        }
    }
}

fn is_ours(group: &Value) -> bool {
    group
        .get("hooks")
        .and_then(Value::as_array)
        .is_some_and(|hs| {
            hs.iter().any(|h| {
                h.get("command")
                    .and_then(Value::as_str)
                    .is_some_and(|c| OWNED_MARKERS.iter().any(|m| c.contains(m)))
            })
        })
}

// A group with no hooks is inert cruft (e.g. left behind when someone deletes
// our command but not its wrapper). Drop it so the file stays clean.
fn is_empty_group(group: &Value) -> bool {
    group
        .get("hooks")
        .and_then(Value::as_array)
        .is_none_or(|hs| hs.is_empty())
}

fn merge_hooks(mut root: Value, spec: &AgentSpec) -> Value {
    if !root.is_object() {
        root = json!({});
    }
    let obj = root.as_object_mut().unwrap();
    let hooks = obj.entry("hooks").or_insert_with(|| json!({}));
    if !hooks.is_object() {
        *hooks = json!({});
    }
    let hooks = hooks.as_object_mut().unwrap();

    for (event, marker) in spec.events {
        let arr = hooks.entry(*event).or_insert_with(|| json!([]));
        if !arr.is_array() {
            *arr = json!([]);
        }
        let arr = arr.as_array_mut().unwrap();
        arr.retain(|group| !is_ours(group) && !is_empty_group(group));
        let mut group = json!({
            "hooks": [ { "type": "command", "command": hook_command(spec, marker) } ]
        });
        if spec.matcher {
            group["matcher"] = json!("*");
        }
        arr.push(group);
    }
    root
}

fn existing_config(contents: Option<&str>, path: &std::path::Path) -> Result<Value, String> {
    match contents {
        Some(s) if !s.trim().is_empty() => serde_json::from_str::<Value>(s).map_err(|e| {
            format!("{} is not valid JSON ({e}); refusing to overwrite", path.display())
        }),
        _ => Ok(json!({})),
    }
}

fn home_path(dir: &str, file: &str) -> Result<std::path::PathBuf, String> {
    Ok(dirs::home_dir()
        .ok_or_else(|| "could not resolve home dir".to_string())?
        .join(dir)
        .join(file))
}

fn settings_path(spec: &AgentSpec) -> Result<std::path::PathBuf, String> {
    home_path(spec.dir, spec.file)
}

fn pi_extension_path() -> Result<std::path::PathBuf, String> {
    home_path(PI_EXTENSION_DIR, PI_EXTENSION_FILE)
}

fn pi_extension_contents(
    existing: Option<&str>,
    path: &std::path::Path,
) -> Result<&'static str, String> {
    if existing.is_some_and(|s| !s.trim().is_empty() && !s.contains(PI_EXTENSION_MARKER)) {
        return Err(format!(
            "{} is not managed by Terax; refusing to overwrite",
            path.display()
        ));
    }
    Ok(PI_EXTENSION)
}

fn write_atomic(path: &std::path::Path, contents: &str) -> Result<(), String> {
    let tmp = path.with_extension("terax-tmp");
    std::fs::write(&tmp, contents).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("rename into {}: {e}", path.display())
    })
}

fn pi_extension_write_path(path: &std::path::Path) -> Result<std::path::PathBuf, String> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            std::fs::canonicalize(path).map_err(|e| format!("resolve {}: {e}", path.display()))
        }
        Ok(_) => Ok(path.to_path_buf()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(path.to_path_buf()),
        Err(e) => Err(format!("inspect {}: {e}", path.display())),
    }
}

fn enable_pi_extension_at(path: &std::path::Path) -> Result<(), String> {
    let dir = path.parent().unwrap();
    std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    let existing = match std::fs::read_to_string(path) {
        Ok(s) if s == PI_EXTENSION => return Ok(()),
        Ok(s) => Some(s),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("read {}: {e}", path.display())),
    };
    let contents = pi_extension_contents(existing.as_deref(), path)?;
    write_atomic(&pi_extension_write_path(path)?, contents)
}

fn enable_pi_extension() -> Result<(), String> {
    enable_pi_extension_at(&pi_extension_path()?)
}

pub fn agent_enable_hooks(agent: String) -> Result<(), String> {
    if agent == "pi" {
        return enable_pi_extension();
    }
    if agent == "agy" {
        return enable_agy_hooks();
    }
    let spec = find(&agent)?;
    let path = settings_path(spec)?;
    let dir = path.parent().unwrap();
    std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;

    let existing = match std::fs::read_to_string(&path) {
        Ok(s) => existing_config(Some(&s), &path)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({}),
        Err(e) => return Err(format!("read {}: {e}", path.display())),
    };

    let merged = merge_hooks(existing, spec);
    let out = serde_json::to_string_pretty(&merged).map_err(|e| e.to_string())?;
    write_atomic(&path, &out)
}

// The raw OSC 777 bytes the detector parses. Kept in one place so the Windows
// CONOUT$ path can't drift from what the Unix /dev/tty hook emits.
#[cfg(any(windows, test))]
fn conout_marker(agent: &str, event: &str) -> String {
    format!("\x1b]777;notify;Terax;{agent};{event}\x07")
}

// Windows has no /dev/tty: the hook calls `terax.exe __terax_notify ...` and we
// write the marker into the ConPTY console. GUI-subsystem release inherits no
// console, so attach to the hook runner's first.
#[cfg(windows)]
pub fn emit_conout_marker(agent: &str, event: &str) {
    use std::io::Write;
    use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};

    if std::env::var_os("TERAX_TERMINAL").is_none() {
        return;
    }
    unsafe {
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("CONOUT$")
    {
        let _ = f.write_all(conout_marker(agent, event).as_bytes());
    }
}

pub fn agent_hooks_status(agent: String) -> bool {
    if agent == "pi" {
        return pi_extension_path()
            .ok()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .is_some_and(|content| {
                PI_STATUS_NEEDLES
                    .iter()
                    .all(|needle| content.contains(needle))
            });
    }
    if agent == "agy" {
        return home_path(AGY_HOOKS_DIR, AGY_HOOKS_FILE)
            .ok()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .is_some_and(|content| {
                ["working", "attention", "finished"]
                    .iter()
                    .all(|ev| content.contains(&agy_status_needle(ev)))
            });
    }
    let Ok(spec) = find(&agent) else {
        return false;
    };
    let Some(content) = settings_path(spec)
        .ok()
        .and_then(|p| std::fs::read_to_string(p).ok())
    else {
        return false;
    };
    spec.events
        .iter()
        .all(|(_, m)| content.contains(&status_needle(spec, m)))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LocalAgentInfo {
    pub id: String,
    pub tool: String,
    pub label: String,
    pub kind: String,
    pub default_command: String,
    pub installed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binary_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_path: Option<String>,
    pub supports_mcp: bool,
    pub supports_auto_config: bool,
    pub supports_hooks: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct InstalledMcpConfig {
    pub tool: String,
    pub server_name: String,
    pub path: String,
    pub format: String,
}

struct LocalToolSpec {
    id: &'static str,
    label: &'static str,
    kind: &'static str,
    binary: &'static str,
    default_command: &'static str,
    mcp_rel_path: Option<&'static str>,
    supports_mcp: bool,
    supports_auto_config: bool,
    supports_hooks: bool,
    probe_dir: Option<&'static str>,
}

const LOCAL_TOOLS: &[LocalToolSpec] = &[
    LocalToolSpec {
        id: "claude",
        label: "Claude Code",
        kind: "cli",
        binary: "claude",
        default_command: "claude",
        mcp_rel_path: Some(".claude.json"),
        supports_mcp: true,
        supports_auto_config: true,
        supports_hooks: true,
        probe_dir: Some(".claude"),
    },
    LocalToolSpec {
        id: "codex",
        label: "Codex CLI",
        kind: "cli",
        binary: "codex",
        default_command: "codex --no-alt-screen",
        mcp_rel_path: Some(".codex/config.toml"),
        supports_mcp: true,
        supports_auto_config: true,
        supports_hooks: true,
        probe_dir: Some(".codex"),
    },
    LocalToolSpec {
        id: "cursor",
        label: "Cursor",
        kind: "ide",
        binary: "cursor",
        default_command: "cursor",
        mcp_rel_path: Some(".cursor/mcp.json"),
        supports_mcp: true,
        supports_auto_config: true,
        supports_hooks: false,
        probe_dir: Some(".cursor"),
    },
    LocalToolSpec {
        id: "gemini",
        label: "Gemini CLI",
        kind: "cli",
        binary: "gemini",
        default_command: "gemini",
        mcp_rel_path: Some(".gemini/settings.json"),
        supports_mcp: true,
        supports_auto_config: true,
        supports_hooks: true,
        probe_dir: None,
    },
    LocalToolSpec {
        id: "opencode",
        label: "OpenCode",
        kind: "cli",
        binary: "opencode",
        default_command: "opencode",
        mcp_rel_path: Some(".config/opencode/opencode.json"),
        supports_mcp: true,
        supports_auto_config: true,
        supports_hooks: false,
        probe_dir: Some(".config/opencode"),
    },
    LocalToolSpec {
        id: "agy",
        label: "Antigravity",
        kind: "ide",
        binary: "agy",
        default_command: "agy",
        mcp_rel_path: Some(".gemini/config/mcp_config.json"),
        supports_mcp: true,
        supports_auto_config: true,
        supports_hooks: true,
        probe_dir: Some(".gemini/config"),
    },
    LocalToolSpec {
        id: "pi",
        label: "Pi",
        kind: "cli",
        binary: "pi",
        default_command: "pi",
        mcp_rel_path: None,
        supports_mcp: false,
        supports_auto_config: false,
        supports_hooks: true,
        probe_dir: Some(".pi"),
    },
    LocalToolSpec {
        id: "grok",
        label: "Grok CLI",
        kind: "cli",
        binary: "grok",
        default_command: "grok",
        mcp_rel_path: None,
        supports_mcp: false,
        supports_auto_config: false,
        supports_hooks: false,
        probe_dir: None,
    },
];

fn detect_tool_binary(spec: &LocalToolSpec, home: Option<&Path>) -> (bool, Option<String>) {
    if let Some(bin) = crate::lsp::env::resolve_binary(spec.binary) {
        return (true, Some(crate::path::to_canon(bin)));
    }
    #[cfg(target_os = "macos")]
    {
        let app = match spec.id {
            "cursor" => Some("/Applications/Cursor.app"),
            "agy" => Some("/Applications/Antigravity.app"),
            _ => None,
        };
        if let Some(app_path) = app {
            if Path::new(app_path).exists() {
                return (true, Some(app_path.to_string()));
            }
        }
    }
    if let (Some(home), Some(rel_dir)) = (home, spec.probe_dir) {
        if spec.kind == "ide" && home.join(rel_dir).is_dir() {
            return (true, None);
        }
    }
    (false, None)
}

pub fn agent_detect_local() -> Vec<LocalAgentInfo> {
    let home = dirs::home_dir();
    let mut detected = Vec::with_capacity(LOCAL_TOOLS.len());
    for spec in LOCAL_TOOLS {
        let (installed, binary_path) = detect_tool_binary(spec, home.as_deref());
        let config_path = match (home.as_deref(), spec.mcp_rel_path) {
            (Some(h), Some(rel)) => Some(crate::path::to_canon(h.join(rel))),
            _ => None,
        };
        detected.push(LocalAgentInfo {
            id: spec.id.to_string(),
            tool: spec.id.to_string(),
            label: spec.label.to_string(),
            kind: spec.kind.to_string(),
            default_command: spec.default_command.to_string(),
            installed,
            binary_path,
            config_path,
            supports_mcp: spec.supports_mcp,
            supports_auto_config: spec.supports_auto_config,
            supports_hooks: spec.supports_hooks,
        });
    }
    detected.sort_by_key(|item| !item.installed);
    detected
}

fn find_local_tool(tool: &str) -> Result<&'static LocalToolSpec, String> {
    let normalized = tool.trim().to_ascii_lowercase();
    LOCAL_TOOLS
        .iter()
        .find(|spec| spec.id == normalized)
        .ok_or_else(|| format!("unsupported local agent tool: {tool}"))
}

pub fn validate_mcp_install_args(
    tool: &str,
    mcp_url: &str,
    token: &str,
    server_name: Option<&str>,
) -> Result<(String, String, String), String> {
    let spec = find_local_tool(tool)?;
    if !spec.supports_auto_config {
        return Err(format!("{} does not support automatic MCP config", spec.label));
    }
    let url = mcp_url.trim();
    if !(url.starts_with("https://") || url.starts_with("http://"))
        || url.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err("invalid MCP URL: must start with http:// or https://".into());
    }
    let tok = token.trim();
    if tok.is_empty() || tok.chars().any(char::is_control) {
        return Err("agent token must not be empty or contain control characters".into());
    }
    let name = server_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("phantom-room");
    if name.len() > 64
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
    {
        return Err("MCP server name must use only [a-zA-Z0-9_-] (max 64 chars)".into());
    }
    Ok((url.to_string(), tok.to_string(), name.to_string()))
}

pub fn merge_mcp_json(
    existing: Value,
    tool: &str,
    server_name: &str,
    mcp_url: &str,
    token: &str,
) -> Result<Value, String> {
    let mut root = match existing {
        Value::Object(map) => Value::Object(map),
        _ => json!({}),
    };
    let auth_header = format!("Bearer {token}");
    let (container_key, entry) = match tool {
        "claude" => (
            "mcpServers",
            json!({
                "type": "http",
                "url": mcp_url,
                "headers": { "Authorization": auth_header }
            }),
        ),
        "cursor" => (
            "mcpServers",
            json!({
                "url": mcp_url,
                "headers": { "Authorization": auth_header }
            }),
        ),
        "gemini" => (
            "mcpServers",
            json!({
                "httpUrl": mcp_url,
                "headers": { "Authorization": auth_header }
            }),
        ),
        "opencode" => (
            "mcp",
            json!({
                "type": "remote",
                "url": mcp_url,
                "headers": { "Authorization": auth_header }
            }),
        ),
        "agy" => (
            "mcpServers",
            json!({
                "serverUrl": mcp_url,
                "headers": { "Authorization": auth_header }
            }),
        ),
        other => return Err(format!("{other} does not use JSON MCP config")),
    };

    let root_obj = root.as_object_mut().expect("root is JSON object");
    if !root_obj.get(container_key).is_some_and(Value::is_object) {
        root_obj.insert(container_key.to_string(), json!({}));
    }
    root_obj
        .get_mut(container_key)
        .and_then(Value::as_object_mut)
        .expect("container is JSON object")
        .insert(server_name.to_string(), entry);
    Ok(root)
}

fn is_codex_server_section(trimmed_header: &str, server_name: &str) -> bool {
    let Some(inner) = trimmed_header
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .map(str::trim)
    else {
        return false;
    };
    let bare = format!("mcp_servers.{server_name}");
    let bare_headers = format!("mcp_servers.{server_name}.http_headers");
    let quoted = format!("mcp_servers.\"{server_name}\"");
    let quoted_headers = format!("mcp_servers.\"{server_name}\".http_headers");
    inner == bare || inner == bare_headers || inner == quoted || inner == quoted_headers
}

pub fn upsert_codex_mcp_toml(
    existing: &str,
    server_name: &str,
    mcp_url: &str,
    token: &str,
) -> Result<String, String> {
    let url_lit = serde_json::to_string(mcp_url).map_err(|e| format!("encode url: {e}"))?;
    let auth_lit = serde_json::to_string(&format!("Bearer {token}"))
        .map_err(|e| format!("encode authorization header: {e}"))?;

    let mut kept: Vec<&str> = Vec::new();
    let mut skipping = false;
    for line in existing.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            skipping = is_codex_server_section(trimmed, server_name);
        }
        if !skipping {
            kept.push(line);
        }
    }
    while kept.last().is_some_and(|l| l.trim().is_empty()) {
        kept.pop();
    }

    let mut out = kept.join("\n");
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    let section = if server_name.contains('-') {
        format!("mcp_servers.\"{server_name}\"")
    } else {
        format!("mcp_servers.{server_name}")
    };
    out.push_str(&format!(
        "[{section}]\nurl = {url_lit}\n\n[{section}.http_headers]\nAuthorization = {auth_lit}\n"
    ));
    Ok(out)
}

fn write_atomic_secret(path: &Path, content: &str) -> Result<(), String> {
    let target = pi_extension_write_path(path)?;
    let dir = target
        .parent()
        .ok_or_else(|| format!("no parent directory for {}", target.display()))?;
    std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    let tmp = dir.join(format!(
        ".{}.{}.tmp",
        target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("mcp"),
        std::process::id()
    ));
    std::fs::write(&tmp, content).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    if let Err(e) = std::fs::rename(&tmp, &target) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("replace {}: {e}", target.display()));
    }
    Ok(())
}

pub fn install_mcp_config_at(
    path: &Path,
    tool: &str,
    mcp_url: &str,
    token: &str,
    server_name: Option<&str>,
) -> Result<InstalledMcpConfig, String> {
    let (url, tok, name) = validate_mcp_install_args(tool, mcp_url, token, server_name)?;
    let tool_id = tool.trim().to_ascii_lowercase();
    if tool_id == "codex" {
        let existing = match std::fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("read {}: {e}", path.display())),
        };
        let next = upsert_codex_mcp_toml(&existing, &name, &url, &tok)?;
        write_atomic_secret(path, &next)?;
        return Ok(InstalledMcpConfig {
            tool: tool_id,
            server_name: name,
            path: crate::path::to_canon(path),
            format: "toml".to_string(),
        });
    }

    let existing = match std::fs::read_to_string(path) {
        Ok(s) => existing_config(Some(&s), path)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({}),
        Err(e) => return Err(format!("read {}: {e}", path.display())),
    };
    let merged = merge_mcp_json(existing, &tool_id, &name, &url, &tok)?;
    let out = serde_json::to_string_pretty(&merged).map_err(|e| e.to_string())?;
    write_atomic_secret(path, &format!("{out}\n"))?;
    Ok(InstalledMcpConfig {
        tool: tool_id,
        server_name: name,
        path: crate::path::to_canon(path),
        format: "json".to_string(),
    })
}

pub fn agent_install_mcp_config(
    tool: String,
    mcp_url: String,
    token: String,
    server_name: Option<String>,
) -> Result<InstalledMcpConfig, String> {
    let spec = find_local_tool(&tool)?;
    let rel = spec
        .mcp_rel_path
        .ok_or_else(|| format!("{} does not support automatic MCP config", spec.label))?;
    let home = dirs::home_dir().ok_or_else(|| "cannot resolve home directory".to_string())?;
    let path: PathBuf = home.join(rel);
    install_mcp_config_at(&path, spec.id, &mcp_url, &token, server_name.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(agent: &str) -> &'static AgentSpec {
        find(agent).unwrap()
    }

    fn hook_count(root: &Value, event: &str) -> usize {
        root["hooks"][event].as_array().map_or(0, Vec::len)
    }

    fn command(root: &Value, event: &str, idx: usize) -> String {
        root["hooks"][event][idx]["hooks"][0]["command"]
            .as_str()
            .unwrap()
            .to_string()
    }

    #[test]
    fn claude_adds_all_event_hooks_to_empty_config() {
        let out = merge_hooks(json!({}), spec("claude"));
        assert_eq!(hook_count(&out, "UserPromptSubmit"), 1);
        assert_eq!(hook_count(&out, "Notification"), 1);
        assert_eq!(hook_count(&out, "Stop"), 1);
        assert!(command(&out, "Notification", 0).contains("notify;Terax;attention"));
        assert!(command(&out, "Stop", 0).contains("notify;Terax;finished"));
        assert!(command(&out, "UserPromptSubmit", 0).contains("notify;Terax;working"));
        assert!(command(&out, "Stop", 0).contains("terminalSequence"));
        assert!(!command(&out, "Stop", 0).contains("/dev/tty"));
    }

    #[test]
    fn is_idempotent_per_agent() {
        for agent in ["claude", "codex", "gemini"] {
            let s = spec(agent);
            let once = merge_hooks(json!({}), s);
            let twice = merge_hooks(once.clone(), s);
            assert_eq!(once, twice, "{agent} not idempotent");
        }
    }

    #[test]
    fn conout_marker_matches_detector_format() {
        // Exactly the bytes pty/agent_detect parses (ESC ] 777 ; ... BEL).
        assert_eq!(
            conout_marker("gemini", "attention"),
            "\u{1b}]777;notify;Terax;gemini;attention\u{7}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn codex_emits_four_field_dev_tty_marker() {
        let out = merge_hooks(json!({}), spec("codex"));
        assert_eq!(hook_count(&out, "UserPromptSubmit"), 1);
        assert_eq!(hook_count(&out, "PermissionRequest"), 1);
        assert_eq!(hook_count(&out, "Stop"), 1);
        let stop = command(&out, "Stop", 0);
        assert!(stop.contains("notify;Terax;codex;finished"));
        assert!(stop.contains("> /dev/tty"));
        // Codex Stop rejects empty/non-JSON stdout; the hook must emit a no-op.
        assert!(stop.contains("printf '{}'"));
        assert!(!stop.contains("terminalSequence"));
    }

    #[cfg(unix)]
    #[test]
    fn gemini_uses_matcher_and_named_marker() {
        let out = merge_hooks(json!({}), spec("gemini"));
        assert_eq!(out["hooks"]["BeforeAgent"][0]["matcher"], "*");
        assert!(command(&out, "AfterAgent", 0).contains("notify;Terax;gemini;finished"));
        assert!(command(&out, "Notification", 0).contains("notify;Terax;gemini;attention"));
    }

    #[test]
    fn pi_extension_emits_named_working_and_finished_markers() {
        let path = std::path::Path::new("/x/terax-notifications.ts");
        let extension = pi_extension_contents(None, path).unwrap();
        for needle in PI_STATUS_NEEDLES {
            assert!(extension.contains(needle), "missing {needle}");
        }
        assert!(extension.contains("process.env.TERAX_TERMINAL"));
        assert!(extension.contains("process.stdout.write"));
    }

    #[test]
    fn pi_extension_only_replaces_terax_owned_file() {
        let path = std::path::Path::new("/x/terax-notifications.ts");
        assert!(pi_extension_contents(Some("export const mine = true;"), path).is_err());
        assert!(pi_extension_contents(Some(PI_EXTENSION), path).is_ok());
        assert!(pi_extension_contents(Some("  \n"), path).is_ok());
    }

    #[test]
    fn pi_extension_install_is_atomic_idempotent_and_preserves_foreign_files() {
        let dir = std::env::temp_dir().join(format!("terax-pi-extension-{}", std::process::id()));
        let path = dir.join(PI_EXTENSION_FILE);
        let _ = std::fs::remove_dir_all(&dir);

        enable_pi_extension_at(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), PI_EXTENSION);
        enable_pi_extension_at(&path).unwrap();

        std::fs::write(&path, "export const mine = true;").unwrap();
        assert!(enable_pi_extension_at(&path).is_err());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "export const mine = true;"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn pi_extension_install_preserves_symlink() {
        use std::os::unix::fs::symlink;

        let dir =
            std::env::temp_dir().join(format!("terax-pi-extension-symlink-{}", std::process::id()));
        let target = dir.join("managed.ts");
        let path = dir.join(PI_EXTENSION_FILE);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&target, format!("// {PI_EXTENSION_MARKER}\n")).unwrap();
        symlink(&target, &path).unwrap();

        enable_pi_extension_at(&path).unwrap();

        assert!(std::fs::symlink_metadata(&path)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(std::fs::read_to_string(target).unwrap(), PI_EXTENSION);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn migrates_legacy_dev_tty_hook() {
        let legacy = json!({
            "hooks": {
                "Notification": [
                    { "hooks": [ {
                        "type": "command",
                        "command": "[ -n \"$TERAX_TERMINAL\" ] && printf '\\033]777;terax;notify\\033\\\\' > /dev/tty || true"
                    } ] }
                ]
            }
        });
        let out = merge_hooks(legacy, spec("claude"));
        assert_eq!(hook_count(&out, "Notification"), 1);
        assert!(command(&out, "Notification", 0).contains("terminalSequence"));
        assert!(!command(&out, "Notification", 0).contains("/dev/tty"));
    }

    #[test]
    fn preserves_unrelated_settings_and_foreign_hooks() {
        let input = json!({
            "permissions": { "allow": ["Bash"] },
            "hooks": {
                "Notification": [
                    { "hooks": [ { "type": "command", "command": "say hi" } ] }
                ]
            }
        });
        let out = merge_hooks(input, spec("claude"));
        assert_eq!(out["permissions"]["allow"][0], "Bash");
        assert_eq!(hook_count(&out, "Notification"), 2);
        assert_eq!(command(&out, "Notification", 0), "say hi");
    }

    #[test]
    fn replaces_non_object_root() {
        let out = merge_hooks(json!("garbage"), spec("codex"));
        assert_eq!(hook_count(&out, "Stop"), 1);
    }

    #[test]
    fn prunes_empty_groups_and_collapses_duplicates() {
        let input = json!({
            "hooks": {
                "Notification": [
                    { "hooks": [] },
                    { "hooks": [ { "type": "command", "command": hook_command(spec("claude"), "attention") } ] }
                ]
            }
        });
        let out = merge_hooks(input, spec("claude"));
        assert_eq!(hook_count(&out, "Notification"), 1);
        assert!(command(&out, "Notification", 0).contains("notify;Terax;attention"));
    }

    #[test]
    fn existing_config_absent_or_empty_starts_fresh() {
        let p = std::path::Path::new("/x/settings.json");
        assert_eq!(existing_config(None, p).unwrap(), json!({}));
        assert_eq!(existing_config(Some("   \n"), p).unwrap(), json!({}));
    }

    #[test]
    fn agy_hooks_merge_preserves_other_named_hooks() {
        let input = json!({
            "lint-checker": {
                "PostToolUse": []
            }
        });
        let out = merge_agy_hooks(input);
        assert!(out["lint-checker"].is_object());
        let group = &out[AGY_HOOK_GROUP];
        let s = serde_json::to_string(group).unwrap();
        for ev in ["working", "attention", "finished"] {
            assert!(s.contains(&agy_status_needle(ev)), "missing {ev}");
        }
        assert_eq!(merge_agy_hooks(out.clone()), out);
    }

    #[test]
    fn existing_config_refuses_to_clobber_invalid_json() {
        let p = std::path::Path::new("/x/settings.json");
        assert!(existing_config(Some("{ not json,"), p).is_err());
        assert_eq!(
            existing_config(Some(r#"{"permissions":{}}"#), p).unwrap(),
            json!({ "permissions": {} })
        );
    }

    #[test]
    fn merge_mcp_json_preserves_other_servers_for_each_tool() {
        let base = json!({
            "theme": "dark",
            "mcpServers": { "other": { "url": "https://other.invalid" } },
            "mcp": { "existing": { "type": "remote", "url": "https://other.invalid" } }
        });

        let claude = merge_mcp_json(
            base.clone(),
            "claude",
            "phantom-room",
            "https://hub:8099/mcp/room",
            "tok-1",
        )
        .unwrap();
        assert_eq!(claude["theme"], "dark");
        assert_eq!(claude["mcpServers"]["other"]["url"], "https://other.invalid");
        assert_eq!(claude["mcpServers"]["phantom-room"]["type"], "http");
        assert_eq!(
            claude["mcpServers"]["phantom-room"]["headers"]["Authorization"],
            "Bearer tok-1"
        );

        let gemini = merge_mcp_json(
            base.clone(),
            "gemini",
            "phantom-room",
            "https://hub:8099/mcp/room",
            "tok-2",
        )
        .unwrap();
        assert_eq!(
            gemini["mcpServers"]["phantom-room"]["httpUrl"],
            "https://hub:8099/mcp/room"
        );

        let opencode = merge_mcp_json(
            base.clone(),
            "opencode",
            "phantom-room",
            "https://hub:8099/mcp/room",
            "tok-3",
        )
        .unwrap();
        assert_eq!(opencode["mcp"]["existing"]["type"], "remote");
        assert_eq!(opencode["mcp"]["phantom-room"]["type"], "remote");
        assert_eq!(
            opencode["mcp"]["phantom-room"]["url"],
            "https://hub:8099/mcp/room"
        );
    }

    #[test]
    fn codex_toml_upsert_replaces_existing_section_and_preserves_rest() {
        let initial = "\
model = \"o3\"

[mcp_servers.\"phantom-room\"]
url = \"https://old:8099/mcp/room\"

[mcp_servers.\"phantom-room\".http_headers]
Authorization = \"Bearer old-tok\"

[mcp_servers.other]
url = \"https://keep.invalid\"
";
        let updated = upsert_codex_mcp_toml(
            initial,
            "phantom-room",
            "https://new:8099/mcp/room",
            "new-tok",
        )
        .unwrap();
        assert!(updated.contains("model = \"o3\""));
        assert!(updated.contains("[mcp_servers.other]"));
        assert!(!updated.contains("old-tok"));
        assert!(updated.contains("url = \"https://new:8099/mcp/room\""));
        assert!(updated.contains("Authorization = \"Bearer new-tok\""));
    }

    #[test]
    fn install_mcp_config_at_validates_and_writes_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let claude_path = dir.path().join(".claude.json");
        let installed = install_mcp_config_at(
            &claude_path,
            "claude",
            "https://100.64.0.13:8099/mcp/room",
            "tok-abc",
            None,
        )
        .unwrap();
        assert_eq!(installed.server_name, "phantom-room");
        assert_eq!(installed.format, "json");
        let saved: Value =
            serde_json::from_str(&std::fs::read_to_string(&claude_path).unwrap()).unwrap();
        assert_eq!(
            saved["mcpServers"]["phantom-room"]["headers"]["Authorization"],
            "Bearer tok-abc"
        );

        let codex_path = dir.path().join("config.toml");
        let installed_codex = install_mcp_config_at(
            &codex_path,
            "codex",
            "https://100.64.0.13:8099/mcp/room",
            "tok-xyz",
            Some("my-hub"),
        )
        .unwrap();
        assert_eq!(installed_codex.format, "toml");
        assert!(std::fs::read_to_string(&codex_path)
            .unwrap()
            .contains("Bearer tok-xyz"));

        assert!(install_mcp_config_at(&claude_path, "claude", "ftp://bad", "tok", None).is_err());
        assert!(install_mcp_config_at(&claude_path, "pi", "https://hub/mcp/room", "tok", None).is_err());
        assert!(install_mcp_config_at(&claude_path, "claude", "https://hub/mcp/room", "tok", Some("../evil")).is_err());
    }
}
