//! `phantom-server room <subcommand>` CLI for Room v2 tasks, decisions, history, and handoff fetch.
//!
//! Credentials come strictly from environment variables (`PHANTOM_ROOM_TOKEN` or
//! `PHANTOM_ROOM_TOKEN_FILE`), never CLI flags. All MCP operations call
//! `POST {base}/mcp/room` (JSON-RPC 2.0) and `fetch` calls
//! `GET {base}/api/room/ref?peer=<peer>&file=<file>`.

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};

use ring::digest::{Context, SHA256};
use serde_json::{json, Map, Value};

use super::say::{build_client, error_chain, resolve_base_url, resolve_token};
use crate::config::Config;
use crate::room::is_plain_name;

const MAX_REF_BYTES: usize = 2 * 1024 * 1024;
const MAX_HISTORY_LIMIT: u64 = 200;

#[derive(Debug, PartialEq)]
enum Command {
    Help,
    Roster {
        task_id: Option<String>,
    },
    Dispatch {
        task_id: Option<String>,
        args: Map<String, Value>,
    },
    Manage {
        action: &'static str,
        task_id: String,
        args: Map<String, Value>,
    },
    Tasks {
        all: bool,
        room: Option<String>,
        after: Option<u64>,
    },
    Task {
        action: &'static str,
        task_id: String,
        args: Map<String, Value>,
    },
    Propose {
        task_id: String,
        args: Map<String, Value>,
    },
    History {
        since: Option<u64>,
        limit: Option<u64>,
        room: Option<String>,
    },
    Fetch {
        peer: String,
        file: String,
        out: Option<PathBuf>,
    },
}

pub async fn run(args: &[String]) -> Result<(), String> {
    let cmd = parse_command(args)?;
    if matches!(cmd, Command::Help) {
        println!("{}", usage());
        return Ok(());
    }

    let token = resolve_token()?;
    let config = Config::load().ok();
    let base = resolve_base_url(config.as_ref());
    let client = build_client(config.as_ref())?;

    let output = execute_with(&cmd, &client, &base, &token).await?;
    match output {
        CliOutput::Json(val) => {
            let pretty = serde_json::to_string_pretty(&val).unwrap_or_else(|_| val.to_string());
            println!("{pretty}");
        }
        CliOutput::Raw(bytes) => {
            let mut stdout = std::io::stdout().lock();
            stdout
                .write_all(&bytes)
                .map_err(|e| format!("failed to write fetched bytes to stdout: {e}"))?;
            stdout
                .flush()
                .map_err(|e| format!("failed to flush stdout: {e}"))?;
        }
    }
    Ok(())
}

#[derive(Debug)]
enum CliOutput {
    Json(Value),
    Raw(Vec<u8>),
}

fn usage() -> &'static str {
    "Usage:
  phantom-server room roster [--task-id <id>]
  phantom-server room dispatch <approved_task_id>
  phantom-server room dispatch --goal <text> --assignee <agent|auto> --scope <path> [--scope ...] --acceptance <criterion> [--acceptance ...] [--task-id <id>] [--verifier <id>] [--reason <text>] [--no-notify]
  phantom-server room manage <retry|reassign|cancel|verify> <task_id> [--assignee <agent|auto>] [--reason <text>] [--force-reopen] [--verdict accept|return] [--evidence <text>]...
  phantom-server room tasks [--all] [--room <name>] [--after <seq>]
  phantom-server room task <claim|ack|peer-stored|start|submit|artifact-verified|artifact-failed|shard-report> <task_id> [options]
  phantom-server room propose <task_id> --background <text> --choice <id:label:impact> [--choice ...] --recommended <id> --rationale <text> [options]
  phantom-server room history [--since <seq>] [--limit <n>] [--room <name>]
  phantom-server room fetch <peer>:<file> [--out <path>]

Auth: set PHANTOM_ROOM_TOKEN or PHANTOM_ROOM_TOKEN_FILE (never pass tokens as CLI flags)."
}

fn reject_token_flag(args: &[String]) -> Result<(), String> {
    for arg in args {
        if arg == "--token" || arg.starts_with("--token=") {
            return Err(
                "passing tokens via CLI flags (--token) is forbidden; set PHANTOM_ROOM_TOKEN or PHANTOM_ROOM_TOKEN_FILE"
                    .into(),
            );
        }
    }
    Ok(())
}

fn parse_command(args: &[String]) -> Result<Command, String> {
    reject_token_flag(args)?;
    let Some((sub, rest)) = args.split_first() else {
        return Err(format!("missing room subcommand\n\n{}", usage()));
    };
    match sub.as_str() {
        "-h" | "--help" | "help" => Ok(Command::Help),
        "roster" => parse_roster(rest),
        "dispatch" => parse_dispatch(rest),
        "manage" => parse_manage(rest),
        "tasks" => parse_tasks(rest),
        "task" => parse_task(rest),
        "propose" => parse_propose(rest),
        "history" => parse_history(rest),
        "fetch" => parse_fetch(rest),
        other => Err(format!(
            "unknown room subcommand {other:?}\n\n{}",
            usage()
        )),
    }
}

fn parse_roster(args: &[String]) -> Result<Command, String> {
    let mut task_id = None;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let (flag, inline) = split_flag(arg);
        match flag {
            "-h" | "--help" => return Ok(Command::Help),
            "--task-id" => {
                let v = take_flag_value(flag, inline, &mut iter)?;
                task_id = Some(require_non_empty(flag, v)?);
            }
            other => return Err(format!("unknown flag for `room roster`: {other}")),
        }
    }
    Ok(Command::Roster { task_id })
}

fn parse_dispatch(args: &[String]) -> Result<Command, String> {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        return Ok(Command::Help);
    }
    if let [task] = args {
        if !task.starts_with("--") && !task.trim().is_empty() {
            return Ok(Command::Dispatch {
                task_id: Some(task.clone()),
                args: Map::new(),
            });
        }
    }
    let mut params = Map::new();
    let mut scope: Vec<Value> = Vec::new();
    let mut acceptance: Vec<Value> = Vec::new();
    let mut depends_on: Vec<Value> = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let (flag, inline) = split_flag(arg);
        match flag {
            "--task-id" => {
                let v = require_non_empty(flag, take_flag_value(flag, inline, &mut iter)?)?;
                params.insert("task_id".into(), json!(v));
            }
            "--goal" => {
                let v = require_non_empty(flag, take_flag_value(flag, inline, &mut iter)?)?;
                params.insert("goal".into(), json!(v));
            }
            "--assignee" => {
                let v = require_non_empty(flag, take_flag_value(flag, inline, &mut iter)?)?;
                params.insert("assignee".into(), json!(v));
            }
            "--verifier" => {
                let v = require_non_empty(flag, take_flag_value(flag, inline, &mut iter)?)?;
                params.insert("verifier".into(), json!(v));
            }
            "--reason" => {
                let v = require_non_empty(flag, take_flag_value(flag, inline, &mut iter)?)?;
                params.insert("reason".into(), json!(v));
            }
            "--scope" => {
                let v = require_non_empty(flag, take_flag_value(flag, inline, &mut iter)?)?;
                scope.push(json!(v));
            }
            "--acceptance" => {
                let v = require_non_empty(flag, take_flag_value(flag, inline, &mut iter)?)?;
                acceptance.push(json!(v));
            }
            "--depends-on" => {
                let v = require_non_empty(flag, take_flag_value(flag, inline, &mut iter)?)?;
                depends_on.push(json!(v));
            }
            "--no-notify" => {
                if inline.is_some() {
                    return Err("--no-notify does not take a value".into());
                }
                params.insert("notify".into(), json!(false));
            }
            other => return Err(format!("unknown flag for `room dispatch`: {other}")),
        }
    }
    if !params.contains_key("goal")
        || !params.contains_key("assignee")
        || scope.is_empty()
        || acceptance.is_empty()
    {
        return Err(
            "usage: phantom-server room dispatch <approved_task_id> OR phantom-server room dispatch --goal <text> --assignee <agent|auto> --scope <path> --acceptance <criterion>"
                .into(),
        );
    }
    params.insert("scope".into(), Value::Array(scope));
    params.insert("acceptance".into(), Value::Array(acceptance));
    if !depends_on.is_empty() {
        params.insert("depends_on".into(), Value::Array(depends_on));
    }
    Ok(Command::Dispatch {
        task_id: None,
        args: params,
    })
}

fn parse_manage(args: &[String]) -> Result<Command, String> {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        return Ok(Command::Help);
    }
    if args.len() < 2 {
        return Err(
            "usage: phantom-server room manage <retry|reassign|cancel|verify> <task_id> [options]"
                .into(),
        );
    }
    let action = match args[0].trim().to_ascii_lowercase().as_str() {
        "retry" => "retry",
        "reassign" => "reassign",
        "cancel" => "cancel",
        "verify" => "verify",
        other => {
            return Err(format!(
                "unsupported manage action {other:?}; expected retry, reassign, cancel, or verify"
            ))
        }
    };
    let task_id = require_non_empty("task_id", &args[1])?;
    let mut params = Map::new();
    let mut evidence: Vec<Value> = Vec::new();
    let mut iter = args[2..].iter();
    while let Some(arg) = iter.next() {
        let (flag, inline) = split_flag(arg);
        match flag {
            "--assignee" => {
                let v = require_non_empty(flag, take_flag_value(flag, inline, &mut iter)?)?;
                params.insert("assignee".into(), json!(v));
            }
            "--reason" => {
                let v = require_non_empty(flag, take_flag_value(flag, inline, &mut iter)?)?;
                params.insert("reason".into(), json!(v));
            }
            "--force-reopen" => {
                if inline.is_some() {
                    return Err("--force-reopen does not take a value".into());
                }
                params.insert("force_reopen".into(), json!(true));
            }
            "--verdict" => {
                let v = require_non_empty(flag, take_flag_value(flag, inline, &mut iter)?)?;
                params.insert("verdict".into(), json!(v));
            }
            "--evidence" => {
                let v = require_non_empty(flag, take_flag_value(flag, inline, &mut iter)?)?;
                evidence.push(json!(v));
            }
            other => return Err(format!("unknown flag for `room manage`: {other}")),
        }
    }
    if !evidence.is_empty() {
        params.insert("evidence".into(), Value::Array(evidence));
    }
    Ok(Command::Manage {
        action,
        task_id,
        args: params,
    })
}

/// Pops the value for a flag supporting both `--flag value` and `--flag=value`.
fn take_flag_value<'a>(
    flag: &str,
    inline: Option<&'a str>,
    iter: &mut std::slice::Iter<'a, String>,
) -> Result<&'a str, String> {
    match inline {
        Some(v) => Ok(v),
        None => iter
            .next()
            .map(String::as_str)
            .ok_or_else(|| format!("{flag} requires a value")),
    }
}

fn split_flag(arg: &str) -> (&str, Option<&str>) {
    match arg.split_once('=') {
        Some((k, v)) if k.starts_with("--") => (k, Some(v)),
        _ => (arg, None),
    }
}

fn parse_u64_flag(flag: &str, raw: &str, min: u64) -> Result<u64, String> {
    let n = raw
        .trim()
        .parse::<u64>()
        .map_err(|_| format!("{flag} must be a non-negative integer, got {raw:?}"))?;
    if n < min {
        return Err(format!("{flag} must be >= {min}, got {n}"));
    }
    Ok(n)
}

fn parse_i64_flag(flag: &str, raw: &str) -> Result<i64, String> {
    raw.trim()
        .parse::<i64>()
        .map_err(|_| format!("{flag} must be an integer, got {raw:?}"))
}

fn require_non_empty(flag: &str, raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("{flag} must not be empty"));
    }
    Ok(trimmed.to_string())
}

fn parse_json_or_string(raw: &str) -> Value {
    let trimmed = raw.trim();
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
            return val;
        }
    }
    Value::String(raw.to_string())
}

fn parse_tasks(args: &[String]) -> Result<Command, String> {
    let mut all = false;
    let mut room = None;
    let mut after = None;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let (flag, inline) = split_flag(arg);
        match flag {
            "-h" | "--help" => return Ok(Command::Help),
            "--all" => {
                if inline.is_some() {
                    return Err("--all does not take a value".into());
                }
                all = true;
            }
            "--room" => {
                let val = take_flag_value(flag, inline, &mut iter)?;
                room = Some(require_non_empty(flag, val)?);
            }
            "--after" => {
                let val = take_flag_value(flag, inline, &mut iter)?;
                after = Some(parse_u64_flag(flag, val, 0)?);
            }
            other => return Err(format!("unknown flag for `room tasks`: {other}")),
        }
    }
    Ok(Command::Tasks { all, room, after })
}

fn normalize_task_action(raw: &str) -> Result<&'static str, String> {
    let lower = raw.trim().to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "approve" | "decision:approve" | "decision.resolve" | "resolve" | "decision_resolve" | "verify"
    ) {
        return Err("agents are not permitted to approve, resolve, or verify decisions/tasks".into());
    }
    match lower.as_str() {
        "claim" => Ok("claim"),
        "ack" | "acked" => Ok("acked"),
        "peer-stored" | "peer_stored" => Ok("peer_stored"),
        "start" | "started" => Ok("started"),
        "submit" | "submitted" => Ok("submitted"),
        "artifact-verified" | "artifact_verified" => Ok("artifact_verified"),
        "artifact-failed" | "artifact_failed" => Ok("artifact_failed"),
        "shard-report" | "shard_report" | "shard.report" => Ok("shard_report"),
        other => Err(format!(
            "unsupported task action {other:?}; expected claim, ack, peer-stored, start, submit, artifact-verified, artifact-failed, or shard-report"
        )),
    }
}

fn parse_task(args: &[String]) -> Result<Command, String> {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        return Ok(Command::Help);
    }
    if args.len() < 2 {
        return Err(
            "usage: phantom-server room task <claim|ack|peer-stored|start|submit|artifact-verified|artifact-failed|shard-report> <task_id> [options]"
                .into(),
        );
    }
    let action = normalize_task_action(&args[0])?;
    let task_id = require_non_empty("task_id", &args[1])?;
    if task_id.starts_with("--") {
        return Err(format!("missing <task_id> before flag {task_id}"));
    }

    let mut params = Map::new();
    let mut changes: Vec<Value> = Vec::new();
    let mut checks: Vec<Value> = Vec::new();
    let mut artifacts: Vec<Value> = Vec::new();
    let mut gaps: Vec<Value> = Vec::new();

    let mut iter = args[2..].iter();
    while let Some(arg) = iter.next() {
        let (flag, inline) = split_flag(arg);
        match flag {
            "--delivery-id" => {
                let v = require_non_empty(flag, take_flag_value(flag, inline, &mut iter)?)?;
                params.insert("delivery_id".into(), json!(v));
            }
            "--attempt" => {
                let n = parse_u64_flag(flag, take_flag_value(flag, inline, &mut iter)?, 1)?;
                params.insert("attempt".into(), json!(n));
            }
            "--event-id" => {
                let v = require_non_empty(flag, take_flag_value(flag, inline, &mut iter)?)?;
                if v.len() > 128 {
                    return Err("--event-id must be at most 128 bytes".into());
                }
                params.insert("event_id".into(), json!(v));
            }
            "--evidence" => {
                let v = require_non_empty(flag, take_flag_value(flag, inline, &mut iter)?)?;
                params.insert("evidence".into(), json!(v));
            }
            "--context" => {
                let v = require_non_empty(flag, take_flag_value(flag, inline, &mut iter)?)?;
                params.insert("context".into(), json!(v));
            }
            "--worktree" | "--worktree-id" => {
                let v = require_non_empty(flag, take_flag_value(flag, inline, &mut iter)?)?;
                params.insert("worktree_id".into(), json!(v));
            }
            "--baseline" => {
                let v = require_non_empty(flag, take_flag_value(flag, inline, &mut iter)?)?;
                params.insert("baseline".into(), json!(v));
            }
            "--changes" => {
                let v = take_flag_value(flag, inline, &mut iter)?;
                changes.push(Value::String(v.to_string()));
            }
            "--checks" => {
                let v = take_flag_value(flag, inline, &mut iter)?;
                checks.push(parse_json_or_string(v));
            }
            "--artifacts" => {
                let v = take_flag_value(flag, inline, &mut iter)?;
                artifacts.push(parse_json_or_string(v));
            }
            "--gaps" => {
                let v = take_flag_value(flag, inline, &mut iter)?;
                gaps.push(Value::String(v.to_string()));
            }
            "--ref" => {
                let v = require_non_empty(flag, take_flag_value(flag, inline, &mut iter)?)?;
                params.insert("ref".into(), json!(v));
            }
            "--sha256" => {
                let v = require_non_empty(flag, take_flag_value(flag, inline, &mut iter)?)?;
                params.insert("sha256".into(), json!(v));
            }
            "--bytes" => {
                let n = parse_u64_flag(flag, take_flag_value(flag, inline, &mut iter)?, 0)?;
                params.insert("bytes".into(), json!(n));
            }
            "--reason" => {
                let v = require_non_empty(flag, take_flag_value(flag, inline, &mut iter)?)?;
                params.insert("reason".into(), json!(v));
            }
            "--shard-id" => {
                let v = require_non_empty(flag, take_flag_value(flag, inline, &mut iter)?)?;
                params.insert("shard_id".into(), json!(v));
            }
            "--input" => {
                let v = require_non_empty(flag, take_flag_value(flag, inline, &mut iter)?)?;
                params.insert("input".into(), json!(v));
            }
            "--command" => {
                let v = require_non_empty(flag, take_flag_value(flag, inline, &mut iter)?)?;
                params.insert("command".into(), json!(v));
            }
            "--exit-code" => {
                let n = parse_i64_flag(flag, take_flag_value(flag, inline, &mut iter)?)?;
                params.insert("exit_code".into(), json!(n));
            }
            "--summary" => {
                let v = require_non_empty(flag, take_flag_value(flag, inline, &mut iter)?)?;
                params.insert("summary".into(), json!(v));
            }
            other => return Err(format!("unknown flag for `room task`: {other}")),
        }
    }

    if !changes.is_empty() {
        params.insert("changes".into(), Value::Array(changes));
    }
    if !checks.is_empty() {
        params.insert("checks".into(), Value::Array(checks));
    }
    if !artifacts.is_empty() {
        params.insert("artifacts".into(), Value::Array(artifacts));
    }
    if !gaps.is_empty() {
        params.insert("gaps".into(), Value::Array(gaps));
    }

    Ok(Command::Task {
        action,
        task_id,
        args: params,
    })
}

fn parse_choice(raw: &str) -> Result<(String, Value), String> {
    let mut parts = raw.splitn(3, ':');
    let id = parts.next().map(str::trim).unwrap_or_default();
    let label = parts.next().map(str::trim).unwrap_or_default();
    let impact = parts.next().map(str::trim).unwrap_or_default();
    if id.is_empty() || label.is_empty() || impact.is_empty() {
        return Err(format!(
            "--choice must use <id:label:impact> with three non-empty parts, got {raw:?}"
        ));
    }
    Ok((
        id.to_string(),
        json!({
            "choice_id": id,
            "label": label,
            "impact": impact,
        }),
    ))
}

fn parse_propose(args: &[String]) -> Result<Command, String> {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        return Ok(Command::Help);
    }
    let Some((raw_task_id, rest)) = args.split_first() else {
        return Err(
            "usage: phantom-server room propose <task_id> --background <text> --choice <id:label:impact> [--choice ...] --recommended <id> --rationale <text> [options]"
                .into(),
        );
    };
    let task_id = require_non_empty("task_id", raw_task_id)?;
    if task_id.starts_with("--") {
        return Err(format!("missing <task_id> before flag {task_id}"));
    }

    let mut params = Map::new();
    let mut choice_ids = HashSet::new();
    let mut choices: Vec<Value> = Vec::new();
    let mut evidence: Vec<Value> = Vec::new();
    let mut approvers: Vec<Value> = Vec::new();
    let mut background: Option<String> = None;
    let mut recommended: Option<String> = None;
    let mut rationale: Option<String> = None;

    let mut iter = rest.iter();
    while let Some(arg) = iter.next() {
        let (flag, inline) = split_flag(arg);
        match flag {
            "--background" => {
                background = Some(require_non_empty(
                    flag,
                    take_flag_value(flag, inline, &mut iter)?,
                )?);
            }
            "--choice" => {
                let raw = take_flag_value(flag, inline, &mut iter)?;
                let (id, obj) = parse_choice(raw)?;
                if !choice_ids.insert(id.clone()) {
                    return Err(format!("duplicate --choice id {id:?}"));
                }
                choices.push(obj);
            }
            "--recommended" => {
                recommended = Some(require_non_empty(
                    flag,
                    take_flag_value(flag, inline, &mut iter)?,
                )?);
            }
            "--rationale" => {
                rationale = Some(require_non_empty(
                    flag,
                    take_flag_value(flag, inline, &mut iter)?,
                )?);
            }
            "--category" => {
                let cat = require_non_empty(flag, take_flag_value(flag, inline, &mut iter)?)?;
                if !matches!(
                    cat.as_str(),
                    "scope" | "prototype" | "policy" | "first_run" | "final_acceptance"
                ) {
                    return Err(format!(
                        "invalid --category {cat:?}; expected scope, prototype, policy, first_run, or final_acceptance"
                    ));
                }
                params.insert("category".into(), json!(cat));
            }
            "--subject" | "--subject-ref" => {
                let v = require_non_empty(flag, take_flag_value(flag, inline, &mut iter)?)?;
                params.insert("subject_ref".into(), json!(v));
            }
            "--no-action" => {
                let v = require_non_empty(flag, take_flag_value(flag, inline, &mut iter)?)?;
                params.insert("no_action".into(), json!(v));
            }
            "--decision-id" => {
                let v = require_non_empty(flag, take_flag_value(flag, inline, &mut iter)?)?;
                params.insert("decision_id".into(), json!(v));
            }
            "--revision" => {
                let n = parse_u64_flag(flag, take_flag_value(flag, inline, &mut iter)?, 1)?;
                params.insert("revision".into(), json!(n));
            }
            "--evidence" => {
                let v = require_non_empty(flag, take_flag_value(flag, inline, &mut iter)?)?;
                evidence.push(Value::String(v));
            }
            "--approver" => {
                let v = require_non_empty(flag, take_flag_value(flag, inline, &mut iter)?)?;
                approvers.push(Value::String(v));
            }
            "--expected-version" => {
                let n = parse_u64_flag(flag, take_flag_value(flag, inline, &mut iter)?, 1)?;
                params.insert("expected_version".into(), json!(n));
            }
            other => return Err(format!("unknown flag for `room propose`: {other}")),
        }
    }

    let background = background.ok_or("`room propose` requires --background <text>")?;
    if choices.len() < 2 {
        return Err("`room propose` requires at least two --choice <id:label:impact> flags".into());
    }
    let recommended = recommended.ok_or("`room propose` requires --recommended <id>")?;
    if !choice_ids.contains(&recommended) {
        return Err(format!(
            "--recommended {recommended:?} does not match any --choice id"
        ));
    }
    let rationale = rationale.ok_or("`room propose` requires --rationale <text>")?;

    params.insert("background".into(), json!(background));
    params.insert("choices".into(), Value::Array(choices));
    params.insert("recommended".into(), json!(recommended));
    params.insert("rationale".into(), json!(rationale));
    if !evidence.is_empty() {
        params.insert("evidence".into(), Value::Array(evidence));
    }
    if !approvers.is_empty() {
        params.insert("approvers".into(), Value::Array(approvers));
    }

    Ok(Command::Propose {
        task_id,
        args: params,
    })
}

fn parse_history(args: &[String]) -> Result<Command, String> {
    let mut since = None;
    let mut limit = None;
    let mut room = None;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let (flag, inline) = split_flag(arg);
        match flag {
            "-h" | "--help" => return Ok(Command::Help),
            "--since" => {
                let n = parse_u64_flag(flag, take_flag_value(flag, inline, &mut iter)?, 0)?;
                since = Some(n);
            }
            "--limit" => {
                let n = parse_u64_flag(flag, take_flag_value(flag, inline, &mut iter)?, 1)?;
                if n > MAX_HISTORY_LIMIT {
                    return Err(format!("--limit must be <= {MAX_HISTORY_LIMIT}, got {n}"));
                }
                limit = Some(n);
            }
            "--room" => {
                let v = require_non_empty(flag, take_flag_value(flag, inline, &mut iter)?)?;
                room = Some(v);
            }
            other => return Err(format!("unknown flag for `room history`: {other}")),
        }
    }
    Ok(Command::History { since, limit, room })
}

fn parse_peer_file(spec: &str) -> Result<(String, String), String> {
    let (peer, file) = spec
        .split_once(':')
        .ok_or_else(|| format!("expected <peer>:<file>, got {spec:?}"))?;
    validate_ref_parts(peer, file)?;
    Ok((peer.to_string(), file.to_string()))
}

fn validate_ref_parts(peer: &str, file: &str) -> Result<(), String> {
    if !is_plain_name(peer) {
        return Err(format!(
            "invalid peer name {peer:?}: must be a plain path segment without traversal"
        ));
    }
    if !is_plain_name(file) || file.starts_with('.') || phantom_protocol::path::is_secret_path(file)
    {
        return Err(format!(
            "invalid handoff filename {file:?}: must be a plain non-secret filename without path traversal"
        ));
    }
    Ok(())
}

fn parse_fetch(args: &[String]) -> Result<Command, String> {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        return Ok(Command::Help);
    }
    let Some((raw_ref, rest)) = args.split_first() else {
        return Err("usage: phantom-server room fetch <peer>:<file> [--out <path>]".into());
    };
    if raw_ref.starts_with("--") {
        return Err(format!("missing <peer>:<file> before flag {raw_ref}"));
    }
    let (peer, file) = parse_peer_file(raw_ref)?;

    let mut out = None;
    let mut iter = rest.iter();
    while let Some(arg) = iter.next() {
        let (flag, inline) = split_flag(arg);
        match flag {
            "--out" => {
                let v = require_non_empty(flag, take_flag_value(flag, inline, &mut iter)?)?;
                out = Some(PathBuf::from(v));
            }
            other => return Err(format!("unknown flag for `room fetch`: {other}")),
        }
    }
    Ok(Command::Fetch { peer, file, out })
}

fn build_mcp_call(tool_name: &str, arguments: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": tool_name,
            "arguments": arguments,
        }
    })
}

async fn call_mcp(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    tool_name: &str,
    arguments: Value,
) -> Result<Value, String> {
    let url = format!("{}/mcp/room", base.trim_end_matches('/'));
    let resp = client
        .post(&url)
        .bearer_auth(token)
        .json(&build_mcp_call(tool_name, arguments))
        .send()
        .await
        .map_err(|e| format!("MCP call {tool_name} to {url} failed: {}", error_chain(&e)))?;

    let status = resp.status();
    if !status.is_success() {
        let why = resp.text().await.unwrap_or_default();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(format!(
                "room refused the request: {status}. Check the agent credential. A managed session created before restart recovery needs a fresh launch."
            ));
        }
        return Err(match why.trim() {
            "" => format!("room refused the request: {status}"),
            why => format!("room refused the request: {status}: {why}"),
        });
    }

    let body: Value = resp
        .json()
        .await
        .map_err(|e| format!("invalid JSON-RPC response from {url}: {e}"))?;

    if let Some(err) = body.get("error").filter(|v| !v.is_null()) {
        let code = err.get("code").and_then(Value::as_i64).unwrap_or(-1);
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("unknown JSON-RPC error");
        return Err(format!("MCP error ({code}): {msg}"));
    }

    let result = body
        .get("result")
        .ok_or_else(|| "malformed JSON-RPC response: missing result".to_string())?;

    if result.get("isError").and_then(Value::as_bool) == Some(true) {
        let msg = result
            .pointer("/content/0/text")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| result.to_string());
        return Err(msg);
    }

    if let Some(structured) = result.get("structuredContent").filter(|v| !v.is_null()) {
        return Ok(structured.clone());
    }
    if let Some(text) = result.pointer("/content/0/text").and_then(Value::as_str) {
        if let Ok(parsed) = serde_json::from_str::<Value>(text) {
            return Ok(parsed);
        }
        return Ok(Value::String(text.to_string()));
    }
    Ok(result.clone())
}

fn filter_active_tasks(mut payload: Value) -> Value {
    if let Some(tasks) = payload.get_mut("tasks").and_then(Value::as_array_mut) {
        tasks.retain(|task| {
            !matches!(
                task.get("stage").and_then(Value::as_str),
                Some("done" | "cancelled")
            )
        });
    }
    payload
}

async fn execute_with(
    cmd: &Command,
    client: &reqwest::Client,
    base: &str,
    token: &str,
) -> Result<CliOutput, String> {
    match cmd {
        Command::Help => Ok(CliOutput::Json(json!({ "usage": usage() }))),
        Command::Roster { task_id } => {
            let mut arguments = Map::new();
            if let Some(tid) = task_id {
                arguments.insert("task_id".into(), json!(tid));
            }
            Ok(CliOutput::Json(
                call_mcp(client, base, token, "room_roster", Value::Object(arguments)).await?,
            ))
        }
        Command::Dispatch { task_id, args } => {
            let payload_args = if let Some(tid) = task_id {
                json!({ "task_id": tid })
            } else {
                Value::Object(args.clone())
            };
            Ok(CliOutput::Json(
                call_mcp(client, base, token, "room_dispatch_task", payload_args).await?,
            ))
        }
        Command::Manage {
            action,
            task_id,
            args,
        } => {
            let mut arguments = args.clone();
            arguments.insert("task_id".into(), json!(task_id));
            arguments.insert("action".into(), json!(action));
            Ok(CliOutput::Json(
                call_mcp(
                    client,
                    base,
                    token,
                    "room_manage_task",
                    Value::Object(arguments),
                )
                .await?,
            ))
        }
        Command::Tasks { all, room, after } => {
            let mut arguments = Map::new();
            if let Some(after) = after {
                arguments.insert("after".into(), json!(after));
            }
            if let Some(room) = room {
                arguments.insert("room".into(), json!(room));
            }
            let payload = call_mcp(client, base, token, "room_tasks", Value::Object(arguments)).await?;
            let payload = if *all {
                payload
            } else {
                filter_active_tasks(payload)
            };
            Ok(CliOutput::Json(payload))
        }
        Command::Task {
            action,
            task_id,
            args,
        } => {
            let mut arguments = args.clone();
            arguments.insert("task_id".into(), json!(task_id));
            arguments.insert("action".into(), json!(action));
            let payload = call_mcp(
                client,
                base,
                token,
                "room_update_task",
                Value::Object(arguments),
            )
            .await?;
            Ok(CliOutput::Json(payload))
        }
        Command::Propose { task_id, args } => {
            let mut arguments = args.clone();
            arguments.insert("task_id".into(), json!(task_id));
            let payload = call_mcp(
                client,
                base,
                token,
                "room_propose_decision",
                Value::Object(arguments),
            )
            .await?;
            Ok(CliOutput::Json(payload))
        }
        Command::History { since, limit, room } => {
            let mut arguments = Map::new();
            if let Some(since) = since {
                arguments.insert("since".into(), json!(since));
            }
            if let Some(limit) = limit {
                arguments.insert("limit".into(), json!(limit));
            }
            if let Some(room) = room {
                arguments.insert("room".into(), json!(room));
            }
            let payload =
                call_mcp(client, base, token, "room_history", Value::Object(arguments)).await?;
            Ok(CliOutput::Json(payload))
        }
        Command::Fetch { peer, file, out } => {
            validate_ref_parts(peer, file)?;
            let url = format!("{}/api/room/ref", base.trim_end_matches('/'));
            let mut resp = client
                .get(&url)
                .query(&[("peer", peer.as_str()), ("file", file.as_str())])
                .bearer_auth(token)
                .send()
                .await
                .map_err(|e| format!("fetching {peer}:{file} from {url} failed: {}", error_chain(&e)))?;

            let status = resp.status();
            if !status.is_success() {
                let why = resp.text().await.unwrap_or_default();
                if status == reqwest::StatusCode::UNAUTHORIZED {
                    return Err(format!(
                        "room refused ref fetch: {status}. Check the agent credential. A managed session created before restart recovery needs a fresh launch."
                    ));
                }
                return Err(match why.trim() {
                    "" => format!("room refused ref fetch: {status}"),
                    why => format!("room refused ref fetch: {status}: {why}"),
                });
            }

            let mut bytes = Vec::new();
            while let Some(chunk) = resp
                .chunk()
                .await
                .map_err(|e| format!("reading ref {peer}:{file} failed: {}", error_chain(&e)))?
            {
                if bytes.len().saturating_add(chunk.len()) > MAX_REF_BYTES {
                    return Err(format!(
                        "handoff ref {peer}:{file} exceeds maximum allowed size of {MAX_REF_BYTES} bytes"
                    ));
                }
                bytes.extend_from_slice(&chunk);
            }

            if let Some(path) = out {
                atomic_write(path, &bytes)?;
                let sha256 = sha256_hex(&bytes);
                Ok(CliOutput::Json(json!({
                    "peer": peer,
                    "file": file,
                    "out": path.display().to_string(),
                    "bytes": bytes.len(),
                    "sha256": sha256,
                })))
            } else {
                Ok(CliOutput::Raw(bytes))
            }
        }
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut ctx = Context::new(&SHA256);
    ctx.update(bytes);
    let digest = ctx.finish();
    digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    std::fs::create_dir_all(parent)
        .map_err(|e| format!("failed to create directory {}: {e}", parent.display()))?;

    let leaf = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .ok_or_else(|| format!("invalid output path: {}", path.display()))?;

    let mut rand_bytes = [0u8; 8];
    getrandom::fill(&mut rand_bytes)
        .map_err(|e| format!("failed to generate temporary file suffix: {e}"))?;
    let suffix: String = rand_bytes.iter().map(|b| format!("{b:02x}")).collect();
    let tmp_path = parent.join(format!(".{leaf}.tmp.{}.{suffix}", std::process::id()));

    let write_res = (|| -> std::io::Result<()> {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();

    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!("failed to write temporary file {}: {e}", tmp_path.display()));
    }

    if let Err(e) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!(
            "failed to atomically replace {}: {e}",
            path.display()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::Query;
    use axum::http::{header, HeaderMap, StatusCode};
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn dispatch_accepts_approved_id_or_dynamic_spec_and_parses_roster_and_manage() {
        assert_eq!(
            parse_command(&args(&["dispatch", "RV21-QA"])).unwrap(),
            Command::Dispatch {
                task_id: Some("RV21-QA".into()),
                args: Map::new(),
            }
        );
        for argv in [
            vec!["dispatch"],
            vec!["dispatch", " "],
            vec!["dispatch", "T", "--assignee", "other"],
        ] {
            assert!(parse_command(&args(&argv)).is_err());
        }

        let dyn_cmd = parse_command(&args(&[
            "dispatch",
            "--goal",
            "Build auth",
            "--assignee",
            "oraclevm/agy2",
            "--scope",
            "src/auth",
            "--acceptance",
            "tests pass",
            "--reason",
            "backend owner",
        ]))
        .unwrap();
        match dyn_cmd {
            Command::Dispatch { task_id, args } => {
                assert!(task_id.is_none());
                assert_eq!(args["goal"], "Build auth");
                assert_eq!(args["assignee"], "oraclevm/agy2");
                assert_eq!(args["scope"], json!(["src/auth"]));
                assert_eq!(args["acceptance"], json!(["tests pass"]));
            }
            other => panic!("unexpected: {other:?}"),
        }

        assert_eq!(
            parse_command(&args(&["roster", "--task-id", "T-1"])).unwrap(),
            Command::Roster {
                task_id: Some("T-1".into())
            }
        );
        let manage = parse_command(&args(&[
            "manage",
            "reassign",
            "T-1",
            "--assignee",
            "auto",
            "--reason",
            "worker offline",
            "--force-reopen",
        ]))
        .unwrap();
        match manage {
            Command::Manage {
                action,
                task_id,
                args,
            } => {
                assert_eq!(action, "reassign");
                assert_eq!(task_id, "T-1");
                assert_eq!(args["assignee"], "auto");
                assert_eq!(args["force_reopen"], true);
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn rejects_cli_token_flag_everywhere() {
        for cmd in [
            args(&["tasks", "--token", "secret"]),
            args(&["tasks", "--token=secret"]),
            args(&["--token", "secret", "history"]),
            args(&["fetch", "node10:spec.md", "--token=secret"]),
        ] {
            let err = parse_command(&cmd).unwrap_err();
            assert!(err.contains("--token"), "expected token error, got: {err}");
        }
    }

    #[test]
    fn parses_tasks_and_filters_terminal_stages_unless_all() {
        assert_eq!(
            parse_command(&args(&["tasks", "--room", "main", "--after=5"])).unwrap(),
            Command::Tasks {
                all: false,
                room: Some("main".into()),
                after: Some(5),
            }
        );
        assert_eq!(
            parse_command(&args(&["tasks", "--all"])).unwrap(),
            Command::Tasks {
                all: true,
                room: None,
                after: None,
            }
        );

        let payload = json!({
            "room": "main",
            "tasks": [
                { "taskId": "T-1", "stage": "open" },
                { "taskId": "T-2", "stage": "in_progress" },
                { "taskId": "T-3", "stage": "done" },
                { "taskId": "T-4", "stage": "cancelled" },
            ]
        });
        let filtered = filter_active_tasks(payload);
        let ids: Vec<&str> = filtered["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["taskId"].as_str())
            .collect();
        assert_eq!(ids, vec!["T-1", "T-2"]);
    }

    #[test]
    fn parses_all_task_actions_and_flags_and_blocks_approvals() {
        let cmd = parse_command(&args(&[
            "task",
            "submit",
            "T-42",
            "--delivery-id",
            "del_1",
            "--attempt",
            "2",
            "--context",
            "room-cli",
            "--worktree",
            "wt-node3",
            "--baseline",
            "36f4652",
            "--changes",
            "say.rs",
            "--changes=room_cli.rs",
            "--checks",
            r#"{"command":"cargo test","exit":0}"#,
            "--checks",
            "clippy clean",
            "--artifacts",
            r#"{"ref":"node3/rv2.patch","sha256":"abc"}"#,
            "--gaps",
            "none",
        ]))
        .unwrap();

        let Command::Task {
            action,
            task_id,
            args: map,
        } = cmd
        else {
            panic!("expected Command::Task");
        };
        assert_eq!(action, "submitted");
        assert_eq!(task_id, "T-42");
        assert_eq!(map["delivery_id"], json!("del_1"));
        assert_eq!(map["attempt"], json!(2));
        assert_eq!(map["context"], json!("room-cli"));
        assert_eq!(map["worktree_id"], json!("wt-node3"));
        assert_eq!(map["baseline"], json!("36f4652"));
        assert_eq!(map["changes"], json!(["say.rs", "room_cli.rs"]));
        assert_eq!(
            map["checks"],
            json!([{ "command": "cargo test", "exit": 0 }, "clippy clean"])
        );
        assert_eq!(
            map["artifacts"],
            json!([{ "ref": "node3/rv2.patch", "sha256": "abc" }])
        );
        assert_eq!(map["gaps"], json!(["none"]));

        // Verify shard-report & artifact actions map cleanly.
        let shard = parse_command(&args(&[
            "task",
            "shard-report",
            "T-9",
            "--shard-id",
            "s1",
            "--input",
            "agents/",
            "--command",
            "cargo test",
            "--exit-code",
            "0",
            "--summary",
            "all green",
        ]))
        .unwrap();
        let Command::Task {
            action,
            args: map,
            ..
        } = shard
        else {
            panic!("expected Command::Task");
        };
        assert_eq!(action, "shard_report");
        assert_eq!(map["shard_id"], json!("s1"));
        assert_eq!(map["input"], json!("agents/"));
        assert_eq!(map["command"], json!("cargo test"));
        assert_eq!(map["exit_code"], json!(0));
        assert_eq!(map["summary"], json!("all green"));

        let verified = parse_command(&args(&[
            "task",
            "artifact-verified",
            "T-9",
            "--ref",
            "node3/a.patch",
            "--sha256",
            "deadbeef",
            "--bytes",
            "1234",
        ]))
        .unwrap();
        let Command::Task {
            action,
            args: map,
            ..
        } = verified
        else {
            panic!("expected Command::Task");
        };
        assert_eq!(action, "artifact_verified");
        assert_eq!(map["ref"], json!("node3/a.patch"));
        assert_eq!(map["sha256"], json!("deadbeef"));
        assert_eq!(map["bytes"], json!(1234));

        let failed = parse_command(&args(&[
            "task",
            "artifact-failed",
            "T-9",
            "--ref",
            "node3/a.patch",
            "--reason",
            "digest mismatch",
        ]))
        .unwrap();
        let Command::Task {
            action,
            args: map,
            ..
        } = failed
        else {
            panic!("expected Command::Task");
        };
        assert_eq!(action, "artifact_failed");
        assert_eq!(map["reason"], json!("digest mismatch"));

        for (cli, expected) in [
            ("claim", "claim"),
            ("ack", "acked"),
            ("peer-stored", "peer_stored"),
            ("start", "started"),
        ] {
            let Command::Task { action, .. } = parse_command(&args(&["task", cli, "T-1"])).unwrap()
            else {
                panic!("expected Command::Task");
            };
            assert_eq!(action, expected);
        }

        for forbidden in ["approve", "decision:approve", "decision.resolve", "resolve", "verify"] {
            let err = parse_command(&args(&["task", forbidden, "T-1"])).unwrap_err();
            assert!(err.contains("not permitted"), "{forbidden}: {err}");
        }
    }

    #[test]
    fn parses_propose_with_colon_in_impact_and_validates_fields() {
        let cmd = parse_command(&args(&[
            "propose",
            "T-10",
            "--background",
            "Need protocol choice",
            "--choice",
            "a:HTTP MCP:Risk: low, reuses TLS",
            "--choice",
            "b:Custom WS:Risk: higher complexity",
            "--recommended",
            "a",
            "--rationale",
            "Simpler and matches spec",
            "--category",
            "policy",
            "--subject",
            "room-cli",
            "--no-action",
            "agents stay blocked",
            "--decision-id",
            "dec-1",
            "--revision",
            "2",
        ]))
        .unwrap();

        let Command::Propose { task_id, args: map } = cmd else {
            panic!("expected Command::Propose");
        };
        assert_eq!(task_id, "T-10");
        assert_eq!(map["background"], json!("Need protocol choice"));
        assert_eq!(map["recommended"], json!("a"));
        assert_eq!(map["rationale"], json!("Simpler and matches spec"));
        assert_eq!(map["category"], json!("policy"));
        assert_eq!(map["subject_ref"], json!("room-cli"));
        assert_eq!(map["no_action"], json!("agents stay blocked"));
        assert_eq!(map["decision_id"], json!("dec-1"));
        assert_eq!(map["revision"], json!(2));
        assert_eq!(
            map["choices"],
            json!([
                { "choice_id": "a", "label": "HTTP MCP", "impact": "Risk: low, reuses TLS" },
                { "choice_id": "b", "label": "Custom WS", "impact": "Risk: higher complexity" },
            ])
        );

        // Recommended choice must exist.
        assert!(parse_command(&args(&[
            "propose",
            "T-10",
            "--background",
            "bg",
            "--choice",
            "a:A:low",
            "--choice",
            "b:B:high",
            "--recommended",
            "c",
            "--rationale",
            "why",
        ]))
        .is_err());

        // Fewer than 2 choices rejected.
        assert!(parse_command(&args(&[
            "propose",
            "T-10",
            "--background",
            "bg",
            "--choice",
            "a:A:low",
            "--recommended",
            "a",
            "--rationale",
            "why",
        ]))
        .is_err());

        // Duplicate choice id rejected.
        assert!(parse_command(&args(&[
            "propose",
            "T-10",
            "--background",
            "bg",
            "--choice",
            "a:A:low",
            "--choice",
            "a:A2:med",
            "--recommended",
            "a",
            "--rationale",
            "why",
        ]))
        .is_err());
    }

    #[test]
    fn parses_history_and_validates_bounds() {
        assert_eq!(
            parse_command(&args(&["history", "--since", "10", "--limit", "50", "--room", "main"]))
                .unwrap(),
            Command::History {
                since: Some(10),
                limit: Some(50),
                room: Some("main".into()),
            }
        );
        assert!(parse_command(&args(&["history", "--limit", "0"])).is_err());
        assert!(parse_command(&args(&["history", "--limit", "201"])).is_err());
    }

    #[test]
    fn fetch_strictly_rejects_traversal_and_secret_paths() {
        let parsed =
            parse_command(&args(&["fetch", "node10:spec.md", "--out", "/tmp/out.md"])).unwrap();
        assert_eq!(
            parsed,
            Command::Fetch {
                peer: "node10".into(),
                file: "spec.md".into(),
                out: Some(PathBuf::from("/tmp/out.md")),
            }
        );

        for bad in [
            "missing-colon",
            ":file.md",
            "node10:",
            "../node10:file.md",
            "node10/sub:file.md",
            "node10:../secret.md",
            "node10:sub/file.md",
            "node10:.env",
            "node10:.hidden",
            "node10:id_rsa",
            "node10:credentials.json",
        ] {
            assert!(
                parse_command(&args(&["fetch", bad])).is_err(),
                "expected fetch to reject {bad:?}"
            );
        }
    }

    #[tokio::test]
    async fn mcp_and_fetch_end_to_end_with_atomic_write() {
        let seen_mcp: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_mcp_clone = seen_mcp.clone();

        let app = Router::new()
            .route(
                "/mcp/room",
                post(move |headers: HeaderMap, Json(body): Json<Value>| {
                    let seen = seen_mcp_clone.clone();
                    async move {
                        let auth = headers
                            .get(header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok());
                        if auth != Some("Bearer test-token") {
                            return (StatusCode::UNAUTHORIZED, Json(json!({ "error": "bad token" })));
                        }
                        seen.lock().unwrap().push(body.clone());
                        let name = body["params"]["name"].as_str().unwrap_or_default();
                        let payload = match name {
                            "room_tasks" => json!({
                                "room": "main",
                                "tasks": [
                                    { "taskId": "T-1", "stage": "in_progress" },
                                    { "taskId": "T-2", "stage": "done" }
                                ]
                            }),
                            "room_history" => json!({ "room": "main", "count": 1, "messages": [] }),
                            _ => json!({ "result": "ok", "tool": name }),
                        };
                        (
                            StatusCode::OK,
                            Json(json!({
                                "jsonrpc": "2.0",
                                "id": body["id"],
                                "result": {
                                    "content": [{ "type": "text", "text": payload.to_string() }],
                                    "structuredContent": payload,
                                    "isError": false
                                }
                            })),
                        )
                    }
                }),
            )
            .route(
                "/api/room/ref",
                get(|headers: HeaderMap, Query(q): Query<HashMap<String, String>>| async move {
                    let auth = headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok());
                    if auth != Some("Bearer test-token") {
                        return (StatusCode::UNAUTHORIZED, Vec::new());
                    }
                    if q.get("peer").map(String::as_str) == Some("node10")
                        && q.get("file").map(String::as_str) == Some("rv2.patch")
                    {
                        (StatusCode::OK, b"patch-bytes-v1\n".to_vec())
                    } else {
                        (StatusCode::NOT_FOUND, b"not found".to_vec())
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let client = reqwest::Client::new();
        let base = format!("http://{addr}");

        // 1. tasks without --all filters out done tasks
        let cmd = parse_command(&args(&["tasks"])).unwrap();
        let CliOutput::Json(val) = execute_with(&cmd, &client, &base, "test-token").await.unwrap()
        else {
            panic!("expected JSON output");
        };
        assert_eq!(val["tasks"].as_array().unwrap().len(), 1);
        assert_eq!(val["tasks"][0]["taskId"], json!("T-1"));

        // 2. tasks with --all returns all tasks
        let cmd = parse_command(&args(&["tasks", "--all"])).unwrap();
        let CliOutput::Json(val) = execute_with(&cmd, &client, &base, "test-token").await.unwrap()
        else {
            panic!("expected JSON output");
        };
        assert_eq!(val["tasks"].as_array().unwrap().len(), 2);

        // 3. unauthorized returns 401 guidance
        let err = execute_with(&cmd, &client, &base, "wrong-token")
            .await
            .unwrap_err();
        assert!(err.contains("401"), "expected 401 error, got: {err}");

        // 4. fetch without --out returns raw bytes
        let cmd = parse_command(&args(&["fetch", "node10:rv2.patch"])).unwrap();
        let CliOutput::Raw(raw) = execute_with(&cmd, &client, &base, "test-token").await.unwrap()
        else {
            panic!("expected raw bytes");
        };
        assert_eq!(raw, b"patch-bytes-v1\n");

        // 5. fetch with --out writes atomically and leaves no temp files
        let dir = tempfile::tempdir().unwrap();
        let out_path = dir.path().join("nested").join("rv2.patch");
        let cmd = parse_command(&args(&[
            "fetch",
            "node10:rv2.patch",
            "--out",
            out_path.to_str().unwrap(),
        ]))
        .unwrap();
        let CliOutput::Json(summary) =
            execute_with(&cmd, &client, &base, "test-token").await.unwrap()
        else {
            panic!("expected JSON summary");
        };
        assert_eq!(std::fs::read(&out_path).unwrap(), b"patch-bytes-v1\n");
        assert_eq!(summary["bytes"], json!(15));
        assert_eq!(summary["sha256"], json!(sha256_hex(b"patch-bytes-v1\n")));
        let entries: Vec<_> = std::fs::read_dir(out_path.parent().unwrap())
            .unwrap()
            .collect();
        assert_eq!(entries.len(), 1, "no temporary files should remain");

        // Verify JSON-RPC 2.0 envelope sent to /mcp/room.
        let calls = seen_mcp.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0]["jsonrpc"], json!("2.0"));
        assert_eq!(calls[0]["method"], json!("tools/call"));
        assert_eq!(calls[0]["params"]["name"], json!("room_tasks"));

        server.abort();
    }
}
