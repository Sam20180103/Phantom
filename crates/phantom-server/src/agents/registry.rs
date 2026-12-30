//! Multi-CLI orchestration config: `.phantom/agents.yaml`, which names the
//! agents a workspace collaborates with (claude=backend, agy=frontend, …).
//!
//! Step one of the orchestration design (see `Phantom-任务清单.md` §二 P1): the
//! config plus named sessions. Later steps add `dispatch`/`nudge` and a
//! pluggable orchestrator, all keyed on the agent names defined here.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use phantom_core::workspace::{self, WorkspaceEnv, WorkspaceRegistry};
use serde::{Deserialize, Serialize};

pub(crate) fn workspace_root(
    cwd: &str,
    workspace: Option<WorkspaceEnv>,
    configured: Option<&Path>,
    registry: &WorkspaceRegistry,
) -> Result<String, String> {
    let requested = workspace::authorize(cwd, workspace, registry);
    let Some(configured) = configured else {
        return requested;
    };
    if requested
        .as_ref()
        .is_ok_and(|root| Path::new(root).join(".phantom/agents.yaml").is_file())
    {
        return requested;
    }
    workspace::authorize(&configured.to_string_lossy(), None, registry)
}

/// Visibility of a managed agent declared in `.phantom/agents.yaml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentVisibility {
    #[default]
    Team,
    Private,
}

/// One agent as declared in the config, plus whether it currently has a live
/// session. `running` is filled in by the caller from the rmux session list.
#[derive(Debug, Clone, Serialize)]
pub struct AgentDef {
    pub name: String,
    pub cmd: String,
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    pub visibility: AgentVisibility,
    pub running: bool,
}

impl AgentDef {
    /// Configured `cwd`, defaulting to `"."` (the workspace root).
    pub fn effective_cwd(&self) -> &str {
        self.cwd.as_deref().unwrap_or(".")
    }
}

#[derive(Deserialize)]
struct RawAgent {
    cmd: String,
    #[serde(default)]
    role: String,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    visibility: AgentVisibility,
}

#[derive(Deserialize)]
struct RawConfig {
    #[serde(default)]
    agents: std::collections::BTreeMap<String, RawAgent>,
}

fn clean_opt(value: Option<String>) -> Option<String> {
    value.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// Resolves an agent's configured `cwd` against `config_root`, expanding `~`.
/// When omitted or empty, defaults to `.` (resolved to `config_root`).
pub(crate) fn resolve_agent_cwd(config_root: &Path, agent_cwd: Option<&str>) -> Option<PathBuf> {
    let raw = agent_cwd.map(str::trim).filter(|s| !s.is_empty()).unwrap_or(".");
    if raw == "." {
        return Some(config_root.to_path_buf());
    }
    if raw == "~" {
        return dirs::home_dir();
    }
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix(r"~\")) {
        return dirs::home_dir().map(|home| home.join(rest));
    }
    let normalized = raw.strip_prefix("./").or_else(|| raw.strip_prefix(r".\")).unwrap_or(raw);
    let path = Path::new(normalized);
    if path.is_absolute() {
        Some(path.to_path_buf())
    } else {
        Some(config_root.join(path))
    }
}

/// Validates and writes an agent's default workspace into `<root>/.phantom/agents.yaml`,
/// preserving comments, ordering, and unrelated fields.
pub fn set_agent_cwd(root: &Path, name: &str, raw_cwd: Option<&str>) -> Result<Option<String>, String> {
    let path = root.join(".phantom/agents.yaml");
    let text = std::fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let cfg: RawConfig =
        serde_yaml::from_str(&text).map_err(|e| format!("parse {}: {e}", path.display()))?;
    if !cfg.agents.contains_key(name) {
        return Err(format!("unknown agent {name:?}"));
    }
    let target = match raw_cwd.map(str::trim).filter(|s| !s.is_empty()) {
        None => None,
        Some(raw) => {
            if raw.chars().any(char::is_control) {
                return Err("workspace path must not contain control characters".into());
            }
            let resolved = resolve_agent_cwd(root, Some(raw))
                .ok_or_else(|| "cannot resolve workspace path".to_string())?;
            let canonical = std::fs::canonicalize(&resolved)
                .map_err(|e| format!("workspace {raw:?} not accessible: {e}"))?;
            if !canonical.is_dir() {
                return Err(format!("workspace {raw:?} is not a directory"));
            }
            Some(phantom_core::path::to_canon(&canonical))
        }
    };
    let updated = set_agent_cwd_in_yaml(&text, name, target.as_deref())?;
    let verified: RawConfig =
        serde_yaml::from_str(&updated).map_err(|e| format!("verify updated yaml: {e}"))?;
    let stored = verified
        .agents
        .get(name)
        .and_then(|a| clean_opt(a.cwd.clone()));
    if stored != target {
        return Err("failed to update agent cwd cleanly; edit .phantom/agents.yaml directly".into());
    }
    write_atomic(&path, updated.as_bytes())?;
    Ok(target)
}

/// Creates or updates a managed agent entry in `<root>/.phantom/agents.yaml`.
/// Creates `.phantom/agents.yaml` automatically if absent, preserves existing
/// unrelated keys/comments, and validates YAML round-trip before replacing.
pub fn upsert_agent(
    root: &Path,
    name: &str,
    cmd: &str,
    role: &str,
    raw_cwd: Option<&str>,
    visibility: AgentVisibility,
) -> Result<AgentDef, String> {
    let name = crate::room::credentials::validate_agent_name(name)?;
    let cmd = cmd.trim();
    if cmd.is_empty() || cmd.len() > 256 || cmd.chars().any(char::is_control) {
        return Err("start command must be 1 to 256 single-line characters".into());
    }
    let role = role.trim();
    if role.len() > 128 || role.chars().any(char::is_control) {
        return Err("role must be at most 128 single-line characters".into());
    }
    let target_cwd = match raw_cwd.map(str::trim).filter(|s| !s.is_empty() && *s != ".") {
        None => None,
        Some(raw) => {
            if raw.chars().any(char::is_control) {
                return Err("workspace path must not contain control characters".into());
            }
            let resolved = resolve_agent_cwd(root, Some(raw))
                .ok_or_else(|| "cannot resolve workspace path".to_string())?;
            let canonical = std::fs::canonicalize(&resolved)
                .map_err(|e| format!("workspace {raw:?} not accessible: {e}"))?;
            if !canonical.is_dir() {
                return Err(format!("workspace {raw:?} is not a directory"));
            }
            Some(phantom_core::path::to_canon(&canonical))
        }
    };

    let path = root.join(".phantom/agents.yaml");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let existing = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("read {}: {e}", path.display())),
    };

    let updated = upsert_agent_in_yaml(
        &existing,
        &name,
        cmd,
        role,
        target_cwd.as_deref(),
        visibility,
    )?;
    let verified: RawConfig =
        serde_yaml::from_str(&updated).map_err(|e| format!("verify updated yaml: {e}"))?;
    let stored = verified
        .agents
        .get(&name)
        .ok_or_else(|| "updated agent missing from verified yaml".to_string())?;
    if stored.cmd != cmd || stored.role != role || stored.visibility != visibility {
        return Err("failed to update .phantom/agents.yaml cleanly".into());
    }
    write_atomic(&path, updated.as_bytes())?;
    Ok(AgentDef {
        name,
        cmd: cmd.to_string(),
        role: role.to_string(),
        cwd: target_cwd,
        visibility,
        running: false,
    })
}

/// Removes a managed agent entry from `<root>/.phantom/agents.yaml`.
pub fn remove_agent(root: &Path, name: &str) -> Result<bool, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("agent name is required".into());
    }
    let path = root.join(".phantom/agents.yaml");
    let text = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("read {}: {e}", path.display())),
    };
    let Some(updated) = remove_agent_in_yaml(&text, name)? else {
        return Ok(false);
    };
    let _: RawConfig =
        serde_yaml::from_str(&updated).map_err(|e| format!("verify updated yaml: {e}"))?;
    write_atomic(&path, updated.as_bytes())?;
    Ok(true)
}

fn format_agent_block(
    agent_indent: usize,
    prop_indent: usize,
    name: &str,
    cmd: &str,
    role: &str,
    cwd: Option<&str>,
    visibility: AgentVisibility,
) -> Result<Vec<String>, String> {
    let a_pad = " ".repeat(agent_indent);
    let p_pad = " ".repeat(prop_indent);
    let cmd_q = serde_json::to_string(cmd).map_err(|e| format!("encode cmd: {e}"))?;
    let mut block = vec![format!("{a_pad}{name}:"), format!("{p_pad}cmd: {cmd_q}")];
    if !role.is_empty() {
        let role_q = serde_json::to_string(role).map_err(|e| format!("encode role: {e}"))?;
        block.push(format!("{p_pad}role: {role_q}"));
    }
    if let Some(cwd_val) = cwd {
        block.push(format_cwd_line(prop_indent, cwd_val)?);
    }
    if visibility != AgentVisibility::Team {
        let vis = match visibility {
            AgentVisibility::Team => "team",
            AgentVisibility::Private => "private",
        };
        block.push(format!("{p_pad}visibility: {vis}"));
    }
    Ok(block)
}

pub(crate) fn upsert_agent_in_yaml(
    text: &str,
    name: &str,
    cmd: &str,
    role: &str,
    cwd: Option<&str>,
    visibility: AgentVisibility,
) -> Result<String, String> {
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    if text.trim().is_empty() {
        let mut lines = vec!["agents:".to_string()];
        lines.extend(format_agent_block(2, 4, name, cmd, role, cwd, visibility)?);
        return Ok(format!("{}{eol}", lines.join(eol)));
    }

    let mut lines: Vec<String> = text.lines().map(ToOwned::to_owned).collect();

    // Handle `agents: {}` empty flow mapping gracefully.
    let mut empty_flow_idx = None;
    for (idx, line) in lines.iter().enumerate() {
        if !is_blank_or_comment(line) && leading_spaces(line) == 0 {
            if let Some((key, rest)) = parse_mapping_key(line.trim_start()) {
                if key == "agents" && rest.trim() == "{}" {
                    empty_flow_idx = Some(idx);
                    break;
                }
            }
        }
    }
    if let Some(idx) = empty_flow_idx {
        lines[idx] = "agents:".to_string();
    }

    let Some((agents_idx, agents_indent)) = find_agents_header(&lines)? else {
        while lines.last().is_some_and(|l| l.trim().is_empty()) {
            lines.pop();
        }
        if !lines.is_empty() {
            lines.push(String::new());
        }
        lines.push("agents:".to_string());
        lines.extend(format_agent_block(2, 4, name, cmd, role, cwd, visibility)?);
        return Ok(format!("{}{eol}", lines.join(eol)));
    };

    let mut child_indent: Option<usize> = None;
    let mut last_agent_line = agents_idx;
    let mut existing_span: Option<(usize, usize, usize, usize)> = None;

    let mut i = agents_idx + 1;
    while i < lines.len() {
        let line = &lines[i];
        if is_blank_or_comment(line) {
            i += 1;
            continue;
        }
        let indent = leading_spaces(line);
        if indent <= agents_indent {
            break;
        }
        let expected_indent = *child_indent.get_or_insert(indent);
        last_agent_line = i;
        if indent == expected_indent {
            if let Some((key, _)) = parse_mapping_key(line.trim_start()) {
                let mut prop_indent: Option<usize> = None;
                let mut j = i + 1;
                let mut block_end = i + 1;
                while j < lines.len() {
                    let sub = &lines[j];
                    if is_blank_or_comment(sub) {
                        j += 1;
                        continue;
                    }
                    let sub_indent = leading_spaces(sub);
                    if sub_indent <= expected_indent {
                        break;
                    }
                    prop_indent.get_or_insert(sub_indent);
                    block_end = j + 1;
                    last_agent_line = j;
                    j += 1;
                }
                if key == name {
                    existing_span = Some((
                        i,
                        block_end,
                        expected_indent,
                        prop_indent.unwrap_or(expected_indent + 2),
                    ));
                    break;
                }
                i = j;
                continue;
            }
        }
        i += 1;
    }

    if let Some((start, end, a_indent, p_indent)) = existing_span {
        let block = format_agent_block(a_indent, p_indent, name, cmd, role, cwd, visibility)?;
        lines.splice(start..end, block);
    } else {
        let a_indent = child_indent.unwrap_or(agents_indent + 2);
        let p_indent = a_indent + 2;
        let block = format_agent_block(a_indent, p_indent, name, cmd, role, cwd, visibility)?;
        lines.splice(last_agent_line + 1..last_agent_line + 1, block);
    }

    Ok(format!("{}{eol}", lines.join(eol)))
}

pub(crate) fn remove_agent_in_yaml(text: &str, name: &str) -> Result<Option<String>, String> {
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines: Vec<String> = text.lines().map(ToOwned::to_owned).collect();
    let Some((agents_idx, agents_indent)) = find_agents_header(&lines)? else {
        return Ok(None);
    };

    let mut child_indent: Option<usize> = None;
    let mut target_span: Option<(usize, usize)> = None;
    let mut remaining_agents = 0usize;

    let mut i = agents_idx + 1;
    while i < lines.len() {
        let line = &lines[i];
        if is_blank_or_comment(line) {
            i += 1;
            continue;
        }
        let indent = leading_spaces(line);
        if indent <= agents_indent {
            break;
        }
        let expected_indent = *child_indent.get_or_insert(indent);
        if indent == expected_indent {
            if let Some((key, _)) = parse_mapping_key(line.trim_start()) {
                let mut j = i + 1;
                let mut block_end = i + 1;
                while j < lines.len() {
                    let sub = &lines[j];
                    if is_blank_or_comment(sub) {
                        j += 1;
                        continue;
                    }
                    if leading_spaces(sub) <= expected_indent {
                        break;
                    }
                    block_end = j + 1;
                    j += 1;
                }
                if key == name {
                    target_span = Some((i, block_end));
                } else {
                    remaining_agents += 1;
                }
                i = j;
                continue;
            }
        }
        i += 1;
    }

    let Some((start, end)) = target_span else {
        return Ok(None);
    };
    lines.drain(start..end);
    if remaining_agents == 0 {
        lines[agents_idx] = "agents: {}".to_string();
    }
    Ok(Some(format!("{}{eol}", lines.join(eol))))
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let parent = path
        .parent()
        .ok_or_else(|| format!("no parent dir for {}", path.display()))?;
    let tmp = parent.join(format!(
        ".agents.yaml.{}.{}.tmp",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .map_err(|e| format!("create {}: {e}", tmp.display()))?;
    if let Err(e) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("write {}: {e}", tmp.display()));
    }
    drop(file);
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("replace {}: {e}", path.display()));
    }
    Ok(())
}

pub(crate) fn set_agent_cwd_in_yaml(
    text: &str,
    name: &str,
    cwd: Option<&str>,
) -> Result<String, String> {
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let trailing_eol = text.ends_with('\n');
    let mut lines: Vec<String> = text.lines().map(ToOwned::to_owned).collect();

    let Some((agents_idx, agents_indent)) = find_agents_header(&lines)? else {
        return Err("agents block not found in .phantom/agents.yaml".into());
    };
    let mut child_indent: Option<usize> = None;
    let mut agent_span: Option<(usize, usize, usize, usize, Option<usize>)> = None;

    let mut i = agents_idx + 1;
    while i < lines.len() {
        let line = &lines[i];
        if is_blank_or_comment(line) {
            i += 1;
            continue;
        }
        let indent = leading_spaces(line);
        if indent <= agents_indent {
            break;
        }
        let expected_indent = *child_indent.get_or_insert(indent);
        if indent != expected_indent {
            i += 1;
            continue;
        }
        if let Some((key, rest)) = parse_mapping_key(line.trim_start()) {
            if key == name {
                if has_inline_value(rest) {
                    return Err("flow-style agent entry; edit .phantom/agents.yaml directly".into());
                }
                let mut last_content = i;
                let mut prop_indent: Option<usize> = None;
                let mut cwd_line = None;
                let mut j = i + 1;
                while j < lines.len() {
                    let sub = &lines[j];
                    if is_blank_or_comment(sub) {
                        j += 1;
                        continue;
                    }
                    let sub_indent = leading_spaces(sub);
                    if sub_indent <= expected_indent {
                        break;
                    }
                    let p_indent = *prop_indent.get_or_insert(sub_indent);
                    last_content = j;
                    if sub_indent == p_indent {
                        if let Some((sub_key, _)) = parse_mapping_key(sub.trim_start()) {
                            if sub_key == "cwd" {
                                cwd_line = Some(j);
                            }
                        }
                    }
                    j += 1;
                }
                agent_span = Some((
                    expected_indent,
                    last_content,
                    prop_indent.unwrap_or(expected_indent + 2),
                    j,
                    cwd_line,
                ));
                break;
            }
        }
        i += 1;
    }

    let Some((_, last_content, prop_indent, _, cwd_line)) = agent_span else {
        return Err(format!("agent {name:?} not found in .phantom/agents.yaml"));
    };

    match (cwd_line, cwd) {
        (Some(idx), Some(val)) => {
            lines[idx] = format_cwd_line(prop_indent, val)?;
        }
        (Some(idx), None) => {
            lines.remove(idx);
        }
        (None, Some(val)) => {
            lines.insert(last_content + 1, format_cwd_line(prop_indent, val)?);
        }
        (None, None) => return Ok(text.to_string()),
    }

    let mut out = lines.join(eol);
    if trailing_eol && !out.is_empty() {
        out.push_str(eol);
    }
    Ok(out)
}

fn format_cwd_line(indent: usize, val: &str) -> Result<String, String> {
    let quoted = serde_json::to_string(val).map_err(|e| format!("encode cwd: {e}"))?;
    Ok(format!("{}cwd: {quoted}", " ".repeat(indent)))
}

fn find_agents_header(lines: &[String]) -> Result<Option<(usize, usize)>, String> {
    for (idx, line) in lines.iter().enumerate() {
        if is_blank_or_comment(line) {
            continue;
        }
        let indent = leading_spaces(line);
        if indent != 0 {
            continue;
        }
        if let Some((key, rest)) = parse_mapping_key(line.trim_start()) {
            if key == "agents" {
                if has_inline_value(rest) {
                    return Err("flow-style agents block; edit .phantom/agents.yaml directly".into());
                }
                return Ok(Some((idx, indent)));
            }
        }
    }
    Ok(None)
}

fn is_blank_or_comment(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.is_empty() || trimmed.starts_with('#')
}

fn leading_spaces(line: &str) -> usize {
    line.bytes().take_while(|b| *b == b' ').count()
}

fn has_inline_value(rest: &str) -> bool {
    let trimmed = rest.trim_start();
    !trimmed.is_empty() && !trimmed.starts_with('#')
}

fn parse_mapping_key(trimmed: &str) -> Option<(String, &str)> {
    if let Some(rest) = trimmed.strip_prefix('\'') {
        let mut key = String::new();
        let mut chars = rest.char_indices().peekable();
        while let Some((idx, ch)) = chars.next() {
            if ch == '\'' {
                if let Some((_, '\'')) = chars.peek() {
                    key.push('\'');
                    chars.next();
                    continue;
                }
                let after = rest[idx + 1..].trim_start();
                let value = after.strip_prefix(':')?;
                if value.is_empty() || value.starts_with(|c: char| c.is_whitespace()) {
                    return Some((key, value));
                }
                return None;
            }
            key.push(ch);
        }
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('"') {
        let mut escaped = false;
        for (idx, ch) in rest.char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' {
                escaped = true;
                continue;
            }
            if ch == '"' {
                let raw_json = &trimmed[..idx + 2];
                let key: String = serde_json::from_str(raw_json).ok()?;
                let after = rest[idx + 1..].trim_start();
                let value = after.strip_prefix(':')?;
                if value.is_empty() || value.starts_with(|c: char| c.is_whitespace()) {
                    return Some((key, value));
                }
                return None;
            }
        }
        return None;
    }
    let bytes = trimmed.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b':' && (idx + 1 == bytes.len() || bytes[idx + 1].is_ascii_whitespace()) {
            let key = trimmed[..idx].trim_end();
            if !key.is_empty() {
                return Some((key.to_string(), &trimmed[idx + 1..]));
            }
            return None;
        }
    }
    None
}

/// Reads `<root>/.phantom/agents.yaml`. A missing file is not an error: it
/// means the workspace has not opted into orchestration, so it returns an empty
/// list rather than failing the command.
pub fn load(root: &Path) -> Result<Vec<AgentDef>, String> {
    let path = root.join(".phantom/agents.yaml");
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("read {}: {e}", path.display())),
    };
    let cfg: RawConfig =
        serde_yaml::from_str(&text).map_err(|e| format!("parse {}: {e}", path.display()))?;
    // BTreeMap keeps the order stable across calls, so the UI list doesn't
    // reshuffle between refreshes.
    Ok(cfg
        .agents
        .into_iter()
        .map(|(name, a)| AgentDef {
            name,
            cmd: a.cmd,
            role: a.role,
            cwd: clean_opt(a.cwd),
            visibility: a.visibility,
            running: false,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_workspace_recovers_stale_space_without_overriding_project_agents() {
        let dir = tempfile::tempdir().unwrap();
        let configured = dir.path().join("configured");
        let project = dir.path().join("project");
        std::fs::create_dir_all(configured.join(".phantom")).unwrap();
        std::fs::create_dir_all(project.join(".phantom")).unwrap();
        for root in [&configured, &project] {
            std::fs::write(root.join(".phantom/agents.yaml"), "agents: {}\n").unwrap();
        }
        let registry = WorkspaceRegistry::default();
        for cwd in [dir.path().join("removed"), dir.path().to_path_buf()] {
            let root = workspace_root(&cwd.to_string_lossy(), None, Some(&configured), &registry)
                .unwrap();
            assert_eq!(Path::new(&root), configured.canonicalize().unwrap());
        }
        let root = workspace_root(&project.to_string_lossy(), None, Some(&configured), &registry)
            .unwrap();
        assert_eq!(Path::new(&root), project.canonicalize().unwrap());
    }

    #[test]
    fn missing_file_is_empty_not_error() {
        // A workspace that hasn't opted into orchestration must not fail the
        // command — the panel just shows no agents.
        let dir = std::env::temp_dir().join(format!("phantom-agents-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(load(&dir).unwrap().len(), 0);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn parses_names_cmds_roles_and_visibility() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".phantom")).unwrap();
        std::fs::write(
            dir.path().join(".phantom/agents.yaml"),
            "agents:\n  claude:\n    cmd: claude\n    role: backend\n    cwd: /tmp/backend\n    visibility: private\n  agy:\n    cmd: antigravity\n    cwd: \"  \"\n",
        )
        .unwrap();
        let agents = load(dir.path()).unwrap();
        assert_eq!(agents.len(), 2);
        // BTreeMap order: agy before claude.
        assert_eq!(agents[0].name, "agy");
        assert_eq!(agents[0].cmd, "antigravity");
        assert_eq!(agents[0].role, "");
        assert_eq!(agents[0].cwd, None);
        assert_eq!(agents[0].effective_cwd(), ".");
        assert_eq!(agents[0].visibility, AgentVisibility::Team);
        assert_eq!(agents[1].name, "claude");
        assert_eq!(agents[1].role, "backend");
        assert_eq!(agents[1].cwd.as_deref(), Some("/tmp/backend"));
        assert_eq!(agents[1].effective_cwd(), "/tmp/backend");
        assert_eq!(agents[1].visibility, AgentVisibility::Private);
        assert!(agents.iter().all(|a| !a.running));
    }

    #[test]
    fn rejects_invalid_visibility() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".phantom")).unwrap();
        std::fs::write(
            dir.path().join(".phantom/agents.yaml"),
            "agents:\n  claude:\n    cmd: claude\n    visibility: public\n",
        )
        .unwrap();
        assert!(load(dir.path()).is_err());
    }

    #[test]
    fn resolves_relative_absolute_and_tilde_agent_cwds() {
        let root = Path::new("/opt/project");
        assert_eq!(resolve_agent_cwd(root, None), Some(PathBuf::from("/opt/project")));
        assert_eq!(resolve_agent_cwd(root, Some("  ")), Some(PathBuf::from("/opt/project")));
        assert_eq!(resolve_agent_cwd(root, Some(".")), Some(PathBuf::from("/opt/project")));
        assert_eq!(
            resolve_agent_cwd(root, Some("./apps/web")),
            Some(PathBuf::from("/opt/project/apps/web"))
        );
        assert_eq!(
            resolve_agent_cwd(root, Some("apps/web")),
            Some(PathBuf::from("/opt/project/apps/web"))
        );
        assert_eq!(
            resolve_agent_cwd(root, Some("/opt/other")),
            Some(PathBuf::from("/opt/other"))
        );
        if let Some(home) = dirs::home_dir() {
            assert_eq!(resolve_agent_cwd(root, Some("~")), Some(home.clone()));
            assert_eq!(
                resolve_agent_cwd(root, Some("~/work")),
                Some(home.join("work"))
            );
        }
    }

    #[test]
    fn set_agent_cwd_in_yaml_preserves_comments_and_handles_special_chars() {
        let yaml = "\
agents:
  codex:
    cmd: codex --no-alt-screen
    role: review
  # comment before claude
  claude:
    cmd: claude
    role: backend
handoff_dir: .phantom/handoff

# orchestrator comment
orchestrator:
  model: glm-5.2
";
        let added = set_agent_cwd_in_yaml(yaml, "claude", Some("/opt/my repo #1/后端")).unwrap();
        assert!(added.contains("# comment before claude"));
        assert!(added.contains("# orchestrator comment"));
        let parsed: RawConfig = serde_yaml::from_str(&added).unwrap();
        assert_eq!(
            parsed.agents["claude"].cwd.as_deref(),
            Some("/opt/my repo #1/后端")
        );
        assert_eq!(parsed.agents["codex"].cwd, None);

        let updated = set_agent_cwd_in_yaml(&added, "claude", Some("/opt/next")).unwrap();
        let parsed: RawConfig = serde_yaml::from_str(&updated).unwrap();
        assert_eq!(parsed.agents["claude"].cwd.as_deref(), Some("/opt/next"));

        let cleared = set_agent_cwd_in_yaml(&updated, "claude", None).unwrap();
        let parsed: RawConfig = serde_yaml::from_str(&cleared).unwrap();
        assert_eq!(parsed.agents["claude"].cwd, None);
        assert!(cleared.contains("# comment before claude"));
        assert_eq!(cleared, yaml);
    }

    #[test]
    fn set_agent_cwd_in_yaml_rejects_flow_style_and_unknown_agent() {
        let flow = "agents:\n  claude: { cmd: claude }\n";
        assert!(set_agent_cwd_in_yaml(flow, "claude", Some("/tmp")).is_err());
        let block = "agents:\n  claude:\n    cmd: claude\n";
        assert!(set_agent_cwd_in_yaml(block, "missing", Some("/tmp")).is_err());
    }

    #[test]
    fn set_agent_cwd_validates_dir_and_persists() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("frontend");
        std::fs::create_dir_all(dir.path().join(".phantom")).unwrap();
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(
            dir.path().join(".phantom/agents.yaml"),
            "agents:\n  agy:\n    cmd: agy\n    role: ui\n",
        )
        .unwrap();

        let saved = set_agent_cwd(dir.path(), "agy", Some("frontend")).unwrap();
        let expected = phantom_core::path::to_canon(target.canonicalize().unwrap());
        assert_eq!(saved.as_deref(), Some(expected.as_str()));
        assert_eq!(load(dir.path()).unwrap()[0].cwd, saved);

        assert!(set_agent_cwd(dir.path(), "agy", Some("nonexistent")).is_err());
        assert!(set_agent_cwd(dir.path(), "unknown", Some("frontend")).is_err());
        assert!(set_agent_cwd(dir.path(), "agy", Some("frontend\n  evil: true")).is_err());

        let cleared = set_agent_cwd(dir.path(), "agy", Some("   ")).unwrap();
        assert_eq!(cleared, None);
        assert_eq!(load(dir.path()).unwrap()[0].cwd, None);
    }

    #[test]
    fn upsert_and_remove_agent_create_update_and_preserve_yaml() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("api");
        std::fs::create_dir_all(&sub).unwrap();

        let created = upsert_agent(
            dir.path(),
            "claude",
            "claude",
            "backend",
            Some("api"),
            AgentVisibility::Team,
        )
        .unwrap();
        assert_eq!(created.name, "claude");
        assert_eq!(created.role, "backend");
        assert!(created.cwd.is_some());

        upsert_agent(
            dir.path(),
            "codex",
            "codex --no-alt-screen",
            "reviewer",
            None,
            AgentVisibility::Private,
        )
        .unwrap();

        let list = load(dir.path()).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "claude");
        assert_eq!(list[1].name, "codex");
        assert_eq!(list[1].visibility, AgentVisibility::Private);

        // Update existing agent cleanly.
        upsert_agent(
            dir.path(),
            "claude",
            "claude --model sonnet",
            "architect",
            None,
            AgentVisibility::Team,
        )
        .unwrap();
        let updated = load(dir.path()).unwrap();
        assert_eq!(updated[0].cmd, "claude --model sonnet");
        assert_eq!(updated[0].role, "architect");
        assert_eq!(updated[0].cwd, None);

        // Remove one, then remove the last.
        assert!(remove_agent(dir.path(), "codex").unwrap());
        assert!(!remove_agent(dir.path(), "missing").unwrap());
        assert_eq!(load(dir.path()).unwrap().len(), 1);

        assert!(remove_agent(dir.path(), "claude").unwrap());
        assert!(load(dir.path()).unwrap().is_empty());
    }
}
