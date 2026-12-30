use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::security::{check_path, check_shell_command, PathAccess, SafetyDecision};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolName {
    ReadFile,
    ListDirectory,
    FsSearch,
    FsGrep,
    Glob,
    Grep,
    GetTerminalOutput,
    BashLogs,
    BashList,
    BashKill,
    SuggestCommand,
    OpenPreview,
    TodoWrite,
    RunSubagent,
    ReadAgentOutput,
    WriteFile,
    Edit,
    MultiEdit,
    CreateDirectory,
    Rename,
    Delete,
    RunCommand,
    ShellSessionRun,
    ShellBgSpawn,
    BashRun,
    BashBackground,
    SpawnCodingAgent,
    SendToAgent,
}

impl ToolName {
    pub const ALL: &'static [ToolName] = &[
        Self::ReadFile,
        Self::ListDirectory,
        Self::FsSearch,
        Self::FsGrep,
        Self::Glob,
        Self::Grep,
        Self::GetTerminalOutput,
        Self::BashLogs,
        Self::BashList,
        Self::BashKill,
        Self::SuggestCommand,
        Self::OpenPreview,
        Self::TodoWrite,
        Self::RunSubagent,
        Self::ReadAgentOutput,
        Self::WriteFile,
        Self::Edit,
        Self::MultiEdit,
        Self::CreateDirectory,
        Self::Rename,
        Self::Delete,
        Self::RunCommand,
        Self::ShellSessionRun,
        Self::ShellBgSpawn,
        Self::BashRun,
        Self::BashBackground,
        Self::SpawnCodingAgent,
        Self::SendToAgent,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadFile => "read_file",
            Self::ListDirectory => "list_directory",
            Self::FsSearch => "fs_search",
            Self::FsGrep => "fs_grep",
            Self::Glob => "glob",
            Self::Grep => "grep",
            Self::GetTerminalOutput => "get_terminal_output",
            Self::BashLogs => "bash_logs",
            Self::BashList => "bash_list",
            Self::BashKill => "bash_kill",
            Self::SuggestCommand => "suggest_command",
            Self::OpenPreview => "open_preview",
            Self::TodoWrite => "todo_write",
            Self::RunSubagent => "run_subagent",
            Self::ReadAgentOutput => "read_agent_output",
            Self::WriteFile => "write_file",
            Self::Edit => "edit",
            Self::MultiEdit => "multi_edit",
            Self::CreateDirectory => "create_directory",
            Self::Rename => "rename",
            Self::Delete => "delete",
            Self::RunCommand => "run_command",
            Self::ShellSessionRun => "shell_session_run",
            Self::ShellBgSpawn => "shell_bg_spawn",
            Self::BashRun => "bash_run",
            Self::BashBackground => "bash_background",
            Self::SpawnCodingAgent => "spawn_coding_agent",
            Self::SendToAgent => "send_to_agent",
        }
    }

    pub const fn spec(self) -> &'static ToolSpec {
        tool_spec(self)
    }

    pub const fn approval_policy(self) -> ApprovalPolicy {
        self.spec().approval_policy
    }

    pub const fn requires_approval(self) -> bool {
        matches!(self.approval_policy(), ApprovalPolicy::RequireApproval)
    }
}

impl fmt::Display for ToolName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ToolName {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "read_file" => Ok(Self::ReadFile),
            "list_directory" => Ok(Self::ListDirectory),
            "fs_search" => Ok(Self::FsSearch),
            "fs_grep" => Ok(Self::FsGrep),
            "glob" => Ok(Self::Glob),
            "grep" => Ok(Self::Grep),
            "get_terminal_output" => Ok(Self::GetTerminalOutput),
            "bash_logs" => Ok(Self::BashLogs),
            "bash_list" => Ok(Self::BashList),
            "bash_kill" => Ok(Self::BashKill),
            "suggest_command" => Ok(Self::SuggestCommand),
            "open_preview" => Ok(Self::OpenPreview),
            "todo_write" => Ok(Self::TodoWrite),
            "run_subagent" => Ok(Self::RunSubagent),
            "read_agent_output" => Ok(Self::ReadAgentOutput),
            "write_file" => Ok(Self::WriteFile),
            "edit" => Ok(Self::Edit),
            "multi_edit" => Ok(Self::MultiEdit),
            "create_directory" => Ok(Self::CreateDirectory),
            "rename" => Ok(Self::Rename),
            "delete" => Ok(Self::Delete),
            "run_command" => Ok(Self::RunCommand),
            "shell_session_run" => Ok(Self::ShellSessionRun),
            "shell_bg_spawn" => Ok(Self::ShellBgSpawn),
            "bash_run" => Ok(Self::BashRun),
            "bash_background" => Ok(Self::BashBackground),
            "spawn_coding_agent" => Ok(Self::SpawnCodingAgent),
            "send_to_agent" => Ok(Self::SendToAgent),
            _ => Err(format!("unknown tool: {s}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalPolicy {
    AutoExecute,
    RequireApproval,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCategory {
    FilesystemRead,
    FilesystemMutate,
    Search,
    Shell,
    Terminal,
    Orchestration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ToolSpec {
    pub name: ToolName,
    pub category: ToolCategory,
    pub approval_policy: ApprovalPolicy,
    pub path_access: Option<PathAccess>,
    pub checks_shell_command: bool,
}

pub const TOOL_SPECS: &[ToolSpec] = &[
    ToolSpec { name: ToolName::ReadFile, category: ToolCategory::FilesystemRead, approval_policy: ApprovalPolicy::AutoExecute, path_access: Some(PathAccess::Read), checks_shell_command: false },
    ToolSpec { name: ToolName::ListDirectory, category: ToolCategory::FilesystemRead, approval_policy: ApprovalPolicy::AutoExecute, path_access: Some(PathAccess::Read), checks_shell_command: false },
    ToolSpec { name: ToolName::FsSearch, category: ToolCategory::Search, approval_policy: ApprovalPolicy::AutoExecute, path_access: Some(PathAccess::Read), checks_shell_command: false },
    ToolSpec { name: ToolName::FsGrep, category: ToolCategory::Search, approval_policy: ApprovalPolicy::AutoExecute, path_access: Some(PathAccess::Read), checks_shell_command: false },
    ToolSpec { name: ToolName::Glob, category: ToolCategory::Search, approval_policy: ApprovalPolicy::AutoExecute, path_access: Some(PathAccess::Read), checks_shell_command: false },
    ToolSpec { name: ToolName::Grep, category: ToolCategory::Search, approval_policy: ApprovalPolicy::AutoExecute, path_access: Some(PathAccess::Read), checks_shell_command: false },
    ToolSpec { name: ToolName::GetTerminalOutput, category: ToolCategory::Terminal, approval_policy: ApprovalPolicy::AutoExecute, path_access: None, checks_shell_command: false },
    ToolSpec { name: ToolName::BashLogs, category: ToolCategory::Shell, approval_policy: ApprovalPolicy::AutoExecute, path_access: None, checks_shell_command: false },
    ToolSpec { name: ToolName::BashList, category: ToolCategory::Shell, approval_policy: ApprovalPolicy::AutoExecute, path_access: None, checks_shell_command: false },
    ToolSpec { name: ToolName::BashKill, category: ToolCategory::Shell, approval_policy: ApprovalPolicy::AutoExecute, path_access: None, checks_shell_command: false },
    ToolSpec { name: ToolName::SuggestCommand, category: ToolCategory::Terminal, approval_policy: ApprovalPolicy::AutoExecute, path_access: None, checks_shell_command: true },
    ToolSpec { name: ToolName::OpenPreview, category: ToolCategory::Terminal, approval_policy: ApprovalPolicy::AutoExecute, path_access: None, checks_shell_command: false },
    ToolSpec { name: ToolName::TodoWrite, category: ToolCategory::Orchestration, approval_policy: ApprovalPolicy::AutoExecute, path_access: None, checks_shell_command: false },
    ToolSpec { name: ToolName::RunSubagent, category: ToolCategory::Orchestration, approval_policy: ApprovalPolicy::AutoExecute, path_access: None, checks_shell_command: false },
    ToolSpec { name: ToolName::ReadAgentOutput, category: ToolCategory::Orchestration, approval_policy: ApprovalPolicy::AutoExecute, path_access: None, checks_shell_command: false },
    ToolSpec { name: ToolName::WriteFile, category: ToolCategory::FilesystemMutate, approval_policy: ApprovalPolicy::RequireApproval, path_access: Some(PathAccess::Write), checks_shell_command: false },
    ToolSpec { name: ToolName::Edit, category: ToolCategory::FilesystemMutate, approval_policy: ApprovalPolicy::RequireApproval, path_access: Some(PathAccess::Write), checks_shell_command: false },
    ToolSpec { name: ToolName::MultiEdit, category: ToolCategory::FilesystemMutate, approval_policy: ApprovalPolicy::RequireApproval, path_access: Some(PathAccess::Write), checks_shell_command: false },
    ToolSpec { name: ToolName::CreateDirectory, category: ToolCategory::FilesystemMutate, approval_policy: ApprovalPolicy::RequireApproval, path_access: Some(PathAccess::Write), checks_shell_command: false },
    ToolSpec { name: ToolName::Rename, category: ToolCategory::FilesystemMutate, approval_policy: ApprovalPolicy::RequireApproval, path_access: Some(PathAccess::Write), checks_shell_command: false },
    ToolSpec { name: ToolName::Delete, category: ToolCategory::FilesystemMutate, approval_policy: ApprovalPolicy::RequireApproval, path_access: Some(PathAccess::Write), checks_shell_command: false },
    ToolSpec { name: ToolName::RunCommand, category: ToolCategory::Shell, approval_policy: ApprovalPolicy::RequireApproval, path_access: None, checks_shell_command: true },
    ToolSpec { name: ToolName::ShellSessionRun, category: ToolCategory::Shell, approval_policy: ApprovalPolicy::RequireApproval, path_access: None, checks_shell_command: true },
    ToolSpec { name: ToolName::ShellBgSpawn, category: ToolCategory::Shell, approval_policy: ApprovalPolicy::RequireApproval, path_access: None, checks_shell_command: true },
    ToolSpec { name: ToolName::BashRun, category: ToolCategory::Shell, approval_policy: ApprovalPolicy::RequireApproval, path_access: None, checks_shell_command: true },
    ToolSpec { name: ToolName::BashBackground, category: ToolCategory::Shell, approval_policy: ApprovalPolicy::RequireApproval, path_access: None, checks_shell_command: true },
    ToolSpec { name: ToolName::SpawnCodingAgent, category: ToolCategory::Orchestration, approval_policy: ApprovalPolicy::RequireApproval, path_access: None, checks_shell_command: false },
    ToolSpec { name: ToolName::SendToAgent, category: ToolCategory::Orchestration, approval_policy: ApprovalPolicy::RequireApproval, path_access: None, checks_shell_command: false },
];

pub const fn tool_spec(name: ToolName) -> &'static ToolSpec {
    match name {
        ToolName::ReadFile => &TOOL_SPECS[0],
        ToolName::ListDirectory => &TOOL_SPECS[1],
        ToolName::FsSearch => &TOOL_SPECS[2],
        ToolName::FsGrep => &TOOL_SPECS[3],
        ToolName::Glob => &TOOL_SPECS[4],
        ToolName::Grep => &TOOL_SPECS[5],
        ToolName::GetTerminalOutput => &TOOL_SPECS[6],
        ToolName::BashLogs => &TOOL_SPECS[7],
        ToolName::BashList => &TOOL_SPECS[8],
        ToolName::BashKill => &TOOL_SPECS[9],
        ToolName::SuggestCommand => &TOOL_SPECS[10],
        ToolName::OpenPreview => &TOOL_SPECS[11],
        ToolName::TodoWrite => &TOOL_SPECS[12],
        ToolName::RunSubagent => &TOOL_SPECS[13],
        ToolName::ReadAgentOutput => &TOOL_SPECS[14],
        ToolName::WriteFile => &TOOL_SPECS[15],
        ToolName::Edit => &TOOL_SPECS[16],
        ToolName::MultiEdit => &TOOL_SPECS[17],
        ToolName::CreateDirectory => &TOOL_SPECS[18],
        ToolName::Rename => &TOOL_SPECS[19],
        ToolName::Delete => &TOOL_SPECS[20],
        ToolName::RunCommand => &TOOL_SPECS[21],
        ToolName::ShellSessionRun => &TOOL_SPECS[22],
        ToolName::ShellBgSpawn => &TOOL_SPECS[23],
        ToolName::BashRun => &TOOL_SPECS[24],
        ToolName::BashBackground => &TOOL_SPECS[25],
        ToolName::SpawnCodingAgent => &TOOL_SPECS[26],
        ToolName::SendToAgent => &TOOL_SPECS[27],
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    pub call_id: String,
    pub tool: ToolName,
    pub arguments: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidatedToolCall {
    pub call_id: String,
    pub tool: ToolName,
    pub approval_policy: ApprovalPolicy,
    pub resolved_paths: Vec<String>,
    pub arguments: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToolValidationError {
    EmptyCallId,
    ArgumentsNotObject,
    MissingArgument { field: String },
    RelativePathWithoutCwd { path: String },
    PathDenied { path: String, reason: String },
    CommandDenied { reason: String },
    InvalidPreviewUrl { url: String, reason: String },
}

impl fmt::Display for ToolValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyCallId => f.write_str("tool call_id must not be empty"),
            Self::ArgumentsNotObject => f.write_str("tool arguments must be a JSON object"),
            Self::MissingArgument { field } => write!(f, "missing required argument \"{field}\""),
            Self::RelativePathWithoutCwd { path } => write!(
                f,
                "cannot resolve relative path \"{path}\" without an active cwd"
            ),
            Self::PathDenied { reason, .. } => f.write_str(reason),
            Self::CommandDenied { reason } => f.write_str(reason),
            Self::InvalidPreviewUrl { reason, .. } => f.write_str(reason),
        }
    }
}

impl std::error::Error for ToolValidationError {}

pub fn resolve_tool_path(raw_path: &str, cwd: Option<&str>) -> Result<String, ToolValidationError> {
    if is_absolute_path(raw_path) {
        return Ok(raw_path.to_string());
    }
    let Some(base) = cwd.filter(|c| !c.trim().is_empty()) else {
        return Err(ToolValidationError::RelativePathWithoutCwd {
            path: raw_path.to_string(),
        });
    };
    let sep = if base.contains('\\') && !base.contains('/') {
        '\\'
    } else {
        '/'
    };
    if base.ends_with(sep) {
        Ok(format!("{base}{raw_path}"))
    } else {
        Ok(format!("{base}{sep}{raw_path}"))
    }
}

fn is_absolute_path(p: &str) -> bool {
    let b = p.as_bytes();
    p.starts_with('/')
        || p.starts_with("\\\\")
        || (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'/' || b[2] == b'\\'))
}

fn get_string_arg<'a>(obj: &'a serde_json::Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| obj.get(*k).and_then(Value::as_str))
}

fn guard_path(
    raw_path: &str,
    cwd: Option<&str>,
    access: PathAccess,
) -> Result<String, ToolValidationError> {
    // Check raw path first so obvious secrets fail with a security denial even without cwd.
    if let SafetyDecision::Denied { reason } = check_path(raw_path, access) {
        return Err(ToolValidationError::PathDenied {
            path: raw_path.to_string(),
            reason,
        });
    }
    let resolved = resolve_tool_path(raw_path, cwd)?;
    if let SafetyDecision::Denied { reason } = check_path(&resolved, access) {
        return Err(ToolValidationError::PathDenied {
            path: resolved,
            reason,
        });
    }
    Ok(resolved)
}

pub fn validate_tool_call(
    call: &ToolCall,
    cwd: Option<&str>,
) -> Result<ValidatedToolCall, ToolValidationError> {
    if call.call_id.trim().is_empty() {
        return Err(ToolValidationError::EmptyCallId);
    }
    let Some(obj) = call.arguments.as_object() else {
        return Err(ToolValidationError::ArgumentsNotObject);
    };

    let spec = call.tool.spec();
    let mut resolved_paths = Vec::new();

    match call.tool {
        ToolName::ReadFile | ToolName::ListDirectory => {
            let raw = get_string_arg(obj, &["path"]).ok_or_else(|| {
                ToolValidationError::MissingArgument {
                    field: "path".to_string(),
                }
            })?;
            resolved_paths.push(guard_path(raw, cwd, PathAccess::Read)?);
        }
        ToolName::FsSearch | ToolName::FsGrep | ToolName::Glob | ToolName::Grep => {
            if let Some(raw) = get_string_arg(obj, &["root", "path"]) {
                if !raw.trim().is_empty() {
                    resolved_paths.push(guard_path(raw, cwd, PathAccess::Read)?);
                }
            } else if let Some(active_cwd) = cwd.filter(|c| !c.trim().is_empty()) {
                resolved_paths.push(guard_path(active_cwd, None, PathAccess::Read)?);
            }
        }
        ToolName::WriteFile
        | ToolName::Edit
        | ToolName::MultiEdit
        | ToolName::CreateDirectory
        | ToolName::Delete => {
            let raw = get_string_arg(obj, &["path"]).ok_or_else(|| {
                ToolValidationError::MissingArgument {
                    field: "path".to_string(),
                }
            })?;
            resolved_paths.push(guard_path(raw, cwd, PathAccess::Write)?);
        }
        ToolName::Rename => {
            let src = get_string_arg(obj, &["from", "source", "old_path"]).ok_or_else(|| {
                ToolValidationError::MissingArgument {
                    field: "from".to_string(),
                }
            })?;
            let dst = get_string_arg(obj, &["to", "destination", "new_path"]).ok_or_else(|| {
                ToolValidationError::MissingArgument {
                    field: "to".to_string(),
                }
            })?;
            resolved_paths.push(guard_path(src, cwd, PathAccess::Write)?);
            resolved_paths.push(guard_path(dst, cwd, PathAccess::Write)?);
        }
        ToolName::RunCommand
        | ToolName::ShellSessionRun
        | ToolName::ShellBgSpawn
        | ToolName::BashRun
        | ToolName::BashBackground
        | ToolName::SuggestCommand => {
            let command = get_string_arg(obj, &["command"]).ok_or_else(|| {
                ToolValidationError::MissingArgument {
                    field: "command".to_string(),
                }
            })?;
            if let SafetyDecision::Denied { reason } = check_shell_command(command) {
                return Err(ToolValidationError::CommandDenied { reason });
            }
            if let Some(raw_cwd) = get_string_arg(obj, &["cwd"]) {
                if !raw_cwd.trim().is_empty() {
                    resolved_paths.push(guard_path(raw_cwd, cwd, PathAccess::Read)?);
                }
            }
        }
        ToolName::OpenPreview => {
            let url = get_string_arg(obj, &["url"]).ok_or_else(|| {
                ToolValidationError::MissingArgument {
                    field: "url".to_string(),
                }
            })?;
            validate_loopback_preview_url(url)?;
        }
        ToolName::GetTerminalOutput
        | ToolName::BashLogs
        | ToolName::BashList
        | ToolName::BashKill
        | ToolName::TodoWrite
        | ToolName::RunSubagent
        | ToolName::ReadAgentOutput
        | ToolName::SpawnCodingAgent
        | ToolName::SendToAgent => {}
    }

    Ok(ValidatedToolCall {
        call_id: call.call_id.clone(),
        tool: call.tool,
        approval_policy: spec.approval_policy,
        resolved_paths,
        arguments: call.arguments.clone(),
    })
}

fn validate_loopback_preview_url(raw: &str) -> Result<(), ToolValidationError> {
    let trimmed = raw.trim();
    let rest = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))
        .ok_or_else(|| ToolValidationError::InvalidPreviewUrl {
            url: raw.to_string(),
            reason: "only http/https URLs are allowed".to_string(),
        })?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err(ToolValidationError::InvalidPreviewUrl {
            url: raw.to_string(),
            reason: "invalid preview URL host".to_string(),
        });
    }
    let host = if authority.starts_with('[') {
        authority
            .find(']')
            .map(|idx| &authority[..=idx])
            .unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    }
    .to_ascii_lowercase();

    let is_local = host == "localhost"
        || host == "127.0.0.1"
        || host == "0.0.0.0"
        || host == "[::1]"
        || host.ends_with(".localhost");
    if !is_local {
        return Err(ToolValidationError::InvalidPreviewUrl {
            url: raw.to_string(),
            reason: "open_preview is restricted to localhost URLs".to_string(),
        });
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalRequest {
    pub request_id: String,
    pub call_id: String,
    pub tool: ToolName,
    pub resolved_paths: Vec<String>,
    pub arguments: Value,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum ApprovalDecision {
    Approve,
    Deny { reason: Option<String> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ApprovalStatus {
    AutoApproved,
    Pending(ApprovalRequest),
    Approved,
    Denied { reason: Option<String> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalOutcome {
    AutoApproved,
    RequiresApproval(ApprovalRequest),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalResolution {
    pub request_id: String,
    pub call_id: String,
    pub tool: ToolName,
    pub decision: ApprovalDecision,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalError {
    DuplicateCallId { call_id: String },
    UnknownRequest { request_id: String },
    AlreadyResolved { request_id: String },
}

impl fmt::Display for ApprovalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateCallId { call_id } => write!(f, "duplicate tool call_id \"{call_id}\""),
            Self::UnknownRequest { request_id } => {
                write!(f, "unknown approval request \"{request_id}\"")
            }
            Self::AlreadyResolved { request_id } => {
                write!(f, "approval request \"{request_id}\" was already decided")
            }
        }
    }
}

impl std::error::Error for ApprovalError {}

#[derive(Debug, Clone)]
struct GateEntry {
    request_id: Option<String>,
    tool: ToolName,
    status: ApprovalStatus,
}

#[derive(Debug, Default, Clone)]
pub struct ApprovalGate {
    next_request_seq: u64,
    by_call_id: BTreeMap<String, GateEntry>,
    request_to_call: BTreeMap<String, String>,
}

impl ApprovalGate {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn evaluate(
        &mut self,
        validated: &ValidatedToolCall,
    ) -> Result<ApprovalOutcome, ApprovalError> {
        if self.by_call_id.contains_key(&validated.call_id) {
            return Err(ApprovalError::DuplicateCallId {
                call_id: validated.call_id.clone(),
            });
        }

        match validated.tool.approval_policy() {
            ApprovalPolicy::AutoExecute => {
                self.by_call_id.insert(
                    validated.call_id.clone(),
                    GateEntry {
                        request_id: None,
                        tool: validated.tool,
                        status: ApprovalStatus::AutoApproved,
                    },
                );
                Ok(ApprovalOutcome::AutoApproved)
            }
            ApprovalPolicy::RequireApproval => {
                self.next_request_seq += 1;
                let request_id = format!("apr-{}", self.next_request_seq);
                let request = ApprovalRequest {
                    request_id: request_id.clone(),
                    call_id: validated.call_id.clone(),
                    tool: validated.tool,
                    resolved_paths: validated.resolved_paths.clone(),
                    arguments: validated.arguments.clone(),
                    summary: summarize_approval_request(validated),
                };
                self.request_to_call
                    .insert(request_id.clone(), validated.call_id.clone());
                self.by_call_id.insert(
                    validated.call_id.clone(),
                    GateEntry {
                        request_id: Some(request_id),
                        tool: validated.tool,
                        status: ApprovalStatus::Pending(request.clone()),
                    },
                );
                Ok(ApprovalOutcome::RequiresApproval(request))
            }
        }
    }

    pub fn decide(
        &mut self,
        request_id: &str,
        decision: ApprovalDecision,
    ) -> Result<ApprovalResolution, ApprovalError> {
        let Some(call_id) = self.request_to_call.get(request_id).cloned() else {
            return Err(ApprovalError::UnknownRequest {
                request_id: request_id.to_string(),
            });
        };
        let entry = self
            .by_call_id
            .get_mut(&call_id)
            .ok_or_else(|| ApprovalError::UnknownRequest {
                request_id: request_id.to_string(),
            })?;

        if !matches!(entry.status, ApprovalStatus::Pending(_)) {
            return Err(ApprovalError::AlreadyResolved {
                request_id: request_id.to_string(),
            });
        }

        entry.status = match &decision {
            ApprovalDecision::Approve => ApprovalStatus::Approved,
            ApprovalDecision::Deny { reason } => ApprovalStatus::Denied {
                reason: reason.clone(),
            },
        };

        Ok(ApprovalResolution {
            request_id: request_id.to_string(),
            call_id,
            tool: entry.tool,
            decision,
        })
    }

    pub fn can_execute(&self, call_id: &str) -> bool {
        self.by_call_id.get(call_id).is_some_and(|entry| {
            matches!(
                entry.status,
                ApprovalStatus::AutoApproved | ApprovalStatus::Approved
            )
        })
    }

    pub fn status(&self, call_id: &str) -> Option<&ApprovalStatus> {
        self.by_call_id.get(call_id).map(|e| &e.status)
    }

    pub fn pending_count(&self) -> usize {
        self.by_call_id
            .values()
            .filter(|e| matches!(e.status, ApprovalStatus::Pending(_)))
            .count()
    }

    pub fn pending_requests(&self) -> Vec<&ApprovalRequest> {
        self.by_call_id
            .values()
            .filter_map(|e| match &e.status {
                ApprovalStatus::Pending(req) => Some(req),
                _ => None,
            })
            .collect()
    }

    pub fn cancel_all_pending(&mut self) -> Vec<String> {
        let mut cancelled = Vec::new();
        for entry in self.by_call_id.values_mut() {
            if matches!(entry.status, ApprovalStatus::Pending(_)) {
                if let Some(req_id) = &entry.request_id {
                    cancelled.push(req_id.clone());
                }
                entry.status = ApprovalStatus::Denied {
                    reason: Some("turn cancelled".to_string()),
                };
            }
        }
        cancelled
    }
}

fn summarize_approval_request(validated: &ValidatedToolCall) -> String {
    if let Some(cmd) = validated
        .arguments
        .as_object()
        .and_then(|o| o.get("command"))
        .and_then(Value::as_str)
    {
        return format!("{}: {}", validated.tool, cmd);
    }
    if !validated.resolved_paths.is_empty() {
        return format!("{}: {}", validated.tool, validated.resolved_paths.join(" -> "));
    }
    validated.tool.to_string()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn approval_policies_match_strict_read_vs_mutate_contract() {
        for auto in [
            ToolName::ReadFile,
            ToolName::ListDirectory,
            ToolName::FsSearch,
            ToolName::FsGrep,
            ToolName::Glob,
            ToolName::Grep,
        ] {
            assert_eq!(auto.approval_policy(), ApprovalPolicy::AutoExecute, "{auto}");
            assert!(!auto.requires_approval());
        }

        for gated in [
            ToolName::WriteFile,
            ToolName::Edit,
            ToolName::MultiEdit,
            ToolName::CreateDirectory,
            ToolName::Rename,
            ToolName::Delete,
            ToolName::RunCommand,
            ToolName::ShellSessionRun,
            ToolName::ShellBgSpawn,
            ToolName::BashRun,
            ToolName::BashBackground,
            ToolName::SpawnCodingAgent,
            ToolName::SendToAgent,
        ] {
            assert_eq!(
                gated.approval_policy(),
                ApprovalPolicy::RequireApproval,
                "{gated}"
            );
            assert!(gated.requires_approval());
        }

        for tool in ToolName::ALL {
            assert_eq!(ToolName::from_str(tool.as_str()).unwrap(), *tool);
            assert_eq!(tool.spec().name, *tool);
        }
    }

    #[test]
    fn argument_path_guards_block_secrets_traversal_and_rename_exfiltration() {
        let env_read = ToolCall {
            call_id: "c1".into(),
            tool: ToolName::ReadFile,
            arguments: json!({ "path": "../.env" }),
        };
        assert!(matches!(
            validate_tool_call(&env_read, Some("/workspace/app")),
            Err(ToolValidationError::PathDenied { .. })
        ));

        let cwd_in_ssh = ToolCall {
            call_id: "c2".into(),
            tool: ToolName::ReadFile,
            arguments: json!({ "path": "config" }),
        };
        assert!(matches!(
            validate_tool_call(&cwd_in_ssh, Some("/Users/me/.ssh")),
            Err(ToolValidationError::PathDenied { .. })
        ));

        let rename_from_secret = ToolCall {
            call_id: "c3".into(),
            tool: ToolName::Rename,
            arguments: json!({ "from": "/workspace/.env", "to": "/workspace/public.txt" }),
        };
        assert!(matches!(
            validate_tool_call(&rename_from_secret, Some("/workspace")),
            Err(ToolValidationError::PathDenied { .. })
        ));

        let rename_to_system = ToolCall {
            call_id: "c4".into(),
            tool: ToolName::Rename,
            arguments: json!({ "from": "/workspace/a.txt", "to": "/etc/hosts" }),
        };
        assert!(matches!(
            validate_tool_call(&rename_to_system, Some("/workspace")),
            Err(ToolValidationError::PathDenied { .. })
        ));

        let bad_shell = ToolCall {
            call_id: "c5".into(),
            tool: ToolName::RunCommand,
            arguments: json!({ "command": "rm -rf /" }),
        };
        assert!(matches!(
            validate_tool_call(&bad_shell, Some("/workspace")),
            Err(ToolValidationError::CommandDenied { .. })
        ));

        let bad_preview = ToolCall {
            call_id: "c6".into(),
            tool: ToolName::OpenPreview,
            arguments: json!({ "url": "https://evil.example.com" }),
        };
        assert!(matches!(
            validate_tool_call(&bad_preview, Some("/workspace")),
            Err(ToolValidationError::InvalidPreviewUrl { .. })
        ));

        let good_read = ToolCall {
            call_id: "c7".into(),
            tool: ToolName::ReadFile,
            arguments: json!({ "path": "src/main.rs" }),
        };
        let validated = validate_tool_call(&good_read, Some("/workspace")).unwrap();
        assert_eq!(validated.resolved_paths, vec!["/workspace/src/main.rs"]);

        let secret_without_cwd = ToolCall {
            call_id: "c8".into(),
            tool: ToolName::ReadFile,
            arguments: json!({ "path": ".env" }),
        };
        assert!(matches!(
            validate_tool_call(&secret_without_cwd, None),
            Err(ToolValidationError::PathDenied { .. })
        ));

        let relative_without_cwd = ToolCall {
            call_id: "c9".into(),
            tool: ToolName::ReadFile,
            arguments: json!({ "path": "src/main.rs" }),
        };
        assert!(matches!(
            validate_tool_call(&relative_without_cwd, None),
            Err(ToolValidationError::RelativePathWithoutCwd { .. })
        ));

        let search_secret_root = ToolCall {
            call_id: "c10".into(),
            tool: ToolName::FsSearch,
            arguments: json!({ "root": "/Users/me/.aws", "query": "cred" }),
        };
        assert!(matches!(
            validate_tool_call(&search_secret_root, Some("/workspace")),
            Err(ToolValidationError::PathDenied { .. })
        ));

        let grep_default_secret_cwd = ToolCall {
            call_id: "c11".into(),
            tool: ToolName::FsGrep,
            arguments: json!({ "pattern": "BEGIN" }),
        };
        assert!(matches!(
            validate_tool_call(&grep_default_secret_cwd, Some("/Users/me/.ssh")),
            Err(ToolValidationError::PathDenied { .. })
        ));

        let bg_secret_cwd = ToolCall {
            call_id: "c12".into(),
            tool: ToolName::ShellBgSpawn,
            arguments: json!({ "command": "python3 -m http.server", "cwd": "/Users/me/.kube" }),
        };
        assert!(matches!(
            validate_tool_call(&bg_secret_cwd, Some("/workspace")),
            Err(ToolValidationError::PathDenied { .. })
        ));

        let rename_alias_secret = ToolCall {
            call_id: "c13".into(),
            tool: ToolName::Rename,
            arguments: json!({ "old_path": "a.txt", "new_path": "../.env.production" }),
        };
        assert!(matches!(
            validate_tool_call(&rename_alias_secret, Some("/workspace/sub")),
            Err(ToolValidationError::PathDenied { .. })
        ));
    }

    #[test]
    fn approval_gate_enforces_single_decision_and_blocks_unapproved_execution() {
        let mut gate = ApprovalGate::new();

        let read_call = validate_tool_call(
            &ToolCall {
                call_id: "read-1".into(),
                tool: ToolName::FsGrep,
                arguments: json!({ "pattern": "fn main" }),
            },
            Some("/workspace"),
        )
        .unwrap();
        assert_eq!(gate.evaluate(&read_call), Ok(ApprovalOutcome::AutoApproved));
        assert!(gate.can_execute("read-1"));

        let write_call = validate_tool_call(
            &ToolCall {
                call_id: "write-1".into(),
                tool: ToolName::WriteFile,
                arguments: json!({ "path": "notes.txt", "content": "hi" }),
            },
            Some("/workspace"),
        )
        .unwrap();
        let req = match gate.evaluate(&write_call).unwrap() {
            ApprovalOutcome::RequiresApproval(r) => r,
            ApprovalOutcome::AutoApproved => panic!("write_file must require approval"),
        };
        assert!(!gate.can_execute("write-1"));
        assert_eq!(gate.pending_count(), 1);

        let res = gate.decide(&req.request_id, ApprovalDecision::Approve).unwrap();
        assert_eq!(res.call_id, "write-1");
        assert!(gate.can_execute("write-1"));
        assert_eq!(gate.pending_count(), 0);

        // Single-decision invariant: cannot replay or flip an already resolved request.
        assert_eq!(
            gate.decide(
                &req.request_id,
                ApprovalDecision::Deny {
                    reason: Some("too late".into())
                }
            ),
            Err(ApprovalError::AlreadyResolved {
                request_id: req.request_id
            })
        );
    }

    #[test]
    fn denied_tool_call_never_becomes_executable() {
        let mut gate = ApprovalGate::new();
        let del_call = validate_tool_call(
            &ToolCall {
                call_id: "del-1".into(),
                tool: ToolName::Delete,
                arguments: json!({ "path": "/workspace/tmp.txt" }),
            },
            Some("/workspace"),
        )
        .unwrap();
        let req = match gate.evaluate(&del_call).unwrap() {
            ApprovalOutcome::RequiresApproval(r) => r,
            ApprovalOutcome::AutoApproved => panic!("delete must require approval"),
        };
        gate.decide(
            &req.request_id,
            ApprovalDecision::Deny {
                reason: Some("keep file".into()),
            },
        )
        .unwrap();
        assert!(!gate.can_execute("del-1"));
        assert!(matches!(
            gate.evaluate(&del_call),
            Err(ApprovalError::DuplicateCallId { .. })
        ));
        assert!(matches!(
            gate.decide("apr-missing", ApprovalDecision::Approve),
            Err(ApprovalError::UnknownRequest { .. })
        ));
    }
}
