use std::fmt;

use serde::{Deserialize, Serialize};

pub const MAX_OSC52_CLIPBOARD_BYTES: usize = 1024 * 1024;
const MAX_OSC52_ENCODED_LEN: usize = MAX_OSC52_CLIPBOARD_BYTES.div_ceil(3) * 4 + 4;

pub const DEFAULT_KNOWN_AGENTS: &[&str] = &[
    "claude", "codex", "gemini", "agy", "pi", "opencode", "grok",
];

const TERAX_MARKER: &str = "notify;Terax;";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Osc52Clipboard {
    pub selection: String,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Osc52Error {
    MissingSeparator,
    UnsupportedSelection,
    EmptyPayload,
    QueryRejected,
    PayloadTooLarge,
    InvalidBase64,
    InvalidUtf8,
}

impl Osc52Error {
    pub fn message(self) -> &'static str {
        match self {
            Self::MissingSeparator => "OSC 52 payload is missing ';' separator",
            Self::UnsupportedSelection => "OSC 52 selection does not target clipboard ('c')",
            Self::EmptyPayload => "OSC 52 payload is empty",
            Self::QueryRejected => "OSC 52 clipboard read queries ('?') are rejected",
            Self::PayloadTooLarge => "OSC 52 clipboard payload exceeds 1 MiB limit",
            Self::InvalidBase64 => "OSC 52 payload is not valid base64",
            Self::InvalidUtf8 => "OSC 52 payload is not valid UTF-8",
        }
    }
}

impl fmt::Display for Osc52Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for Osc52Error {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "marker", rename_all = "snake_case")]
pub enum Osc133Event {
    PromptStart,
    PromptEnd,
    CommandStart { command: Option<String> },
    CommandEnd { exit_code: Option<i32> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Osc777AgentKind {
    Working,
    Attention,
    Finished,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Osc777AgentEvent {
    pub agent: String,
    pub event: Osc777AgentKind,
}

pub fn parse_osc7_cwd(uri: &str) -> Option<String> {
    parse_osc7_cwd_for_platform(uri, false)
}

pub fn parse_osc7_cwd_for_platform(uri: &str, is_windows: bool) -> Option<String> {
    let rest = uri.strip_prefix("file://")?;
    let slash_idx = rest.find('/')?;
    let raw_path = &rest[slash_idx..];
    if raw_path.bytes().any(|b| b == 0) {
        return None;
    }

    let mut path = percent_decode_utf8(raw_path).unwrap_or_else(|| raw_path.to_owned());
    if path.bytes().any(|b| b == 0) {
        return None;
    }

    let bytes = path.as_bytes();
    if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' {
        path.remove(0);
    } else if is_windows {
        if let Some(mapped) = map_msys_drive_path(&path) {
            path = mapped;
        }
    }

    Some(path)
}

fn map_msys_drive_path(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    if bytes.len() >= 2 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() {
        let drive = (bytes[1] as char).to_ascii_uppercase();
        if bytes.len() == 2 {
            return Some(format!("{drive}:/"));
        }
        if bytes[2] == b'/' {
            return Some(format!("{drive}:{}", &path[2..]));
        }
    }
    None
}

fn percent_decode_utf8(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_nibble(bytes[i + 1])?;
            let lo = hex_nibble(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

const fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub fn validate_osc52(data: &str) -> Result<Osc52Clipboard, Osc52Error> {
    let (raw_selection, encoded) = data.split_once(';').ok_or(Osc52Error::MissingSeparator)?;
    let selection = if raw_selection.is_empty() {
        "c"
    } else {
        raw_selection
    };
    if !selection.contains('c') {
        return Err(Osc52Error::UnsupportedSelection);
    }
    if encoded.is_empty() {
        return Err(Osc52Error::EmptyPayload);
    }
    if encoded == "?" {
        return Err(Osc52Error::QueryRejected);
    }
    if encoded.len() > MAX_OSC52_ENCODED_LEN {
        return Err(Osc52Error::PayloadTooLarge);
    }

    let decoded = decode_base64_strict(encoded)?;
    if decoded.len() > MAX_OSC52_CLIPBOARD_BYTES {
        return Err(Osc52Error::PayloadTooLarge);
    }
    let text = String::from_utf8(decoded).map_err(|_| Osc52Error::InvalidUtf8)?;
    Ok(Osc52Clipboard {
        selection: selection.to_owned(),
        text,
    })
}

pub fn parse_osc52_clipboard(data: &str) -> Option<String> {
    validate_osc52(data).ok().map(|clip| clip.text)
}

fn decode_base64_strict(input: &str) -> Result<Vec<u8>, Osc52Error> {
    let mut compact = Vec::with_capacity(input.len());
    for b in input.bytes() {
        if matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c) {
            continue;
        }
        compact.push(b);
    }
    if compact.is_empty() || compact.len() % 4 != 0 {
        return Err(Osc52Error::InvalidBase64);
    }

    let padding = compact
        .iter()
        .rev()
        .take_while(|&&b| b == b'=')
        .count();
    if padding > 2 {
        return Err(Osc52Error::InvalidBase64);
    }

    let data_len = compact.len() - padding;
    if compact[..data_len].contains(&b'=') {
        return Err(Osc52Error::InvalidBase64);
    }

    let out_len = (compact.len() / 4) * 3 - padding;
    if out_len > MAX_OSC52_CLIPBOARD_BYTES {
        return Err(Osc52Error::PayloadTooLarge);
    }

    let mut out = Vec::with_capacity(out_len);
    for (idx, chunk) in compact.as_chunks::<4>().0.iter().enumerate() {
        let is_last = (idx + 1) * 4 == compact.len();
        let a = b64_val(chunk[0]).ok_or(Osc52Error::InvalidBase64)?;
        let b = b64_val(chunk[1]).ok_or(Osc52Error::InvalidBase64)?;
        out.push((a << 2) | (b >> 4));

        if chunk[2] == b'=' {
            if !is_last || chunk[3] != b'=' {
                return Err(Osc52Error::InvalidBase64);
            }
            if (b & 0x0f) != 0 {
                return Err(Osc52Error::InvalidBase64);
            }
            break;
        }
        let c = b64_val(chunk[2]).ok_or(Osc52Error::InvalidBase64)?;
        out.push((b << 4) | (c >> 2));

        if chunk[3] == b'=' {
            if !is_last {
                return Err(Osc52Error::InvalidBase64);
            }
            if (c & 0x03) != 0 {
                return Err(Osc52Error::InvalidBase64);
            }
            break;
        }
        let d = b64_val(chunk[3]).ok_or(Osc52Error::InvalidBase64)?;
        out.push((c << 6) | d);
    }

    Ok(out)
}

const fn b64_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

pub fn parse_osc133(payload: &str) -> Option<Osc133Event> {
    let body = payload.strip_prefix("133;").unwrap_or(payload);
    let (code, rest) = match body.split_once(';') {
        Some((head, tail)) => (head, Some(tail)),
        None => (body, None),
    };
    match code {
        "A" => Some(Osc133Event::PromptStart),
        "B" => Some(Osc133Event::PromptEnd),
        "C" => {
            let command = rest.filter(|s| !s.is_empty()).map(str::to_owned);
            Some(Osc133Event::CommandStart { command })
        }
        "D" => match rest {
            None | Some("") => Some(Osc133Event::CommandEnd { exit_code: None }),
            Some(tail) => {
                let first = tail.split(';').next().unwrap_or("");
                if first.is_empty() {
                    Some(Osc133Event::CommandEnd { exit_code: None })
                } else {
                    let exit_code = first.parse::<i32>().ok()?;
                    Some(Osc133Event::CommandEnd {
                        exit_code: Some(exit_code),
                    })
                }
            }
        },
        _ => None,
    }
}

pub fn parse_osc777_agent(payload: &str) -> Option<Osc777AgentEvent> {
    parse_osc777_agent_with_known(payload, DEFAULT_KNOWN_AGENTS)
}

pub fn parse_osc777_agent_with_known(
    payload: &str,
    known_agents: &[&str],
) -> Option<Osc777AgentEvent> {
    let body = payload.strip_prefix("777;").unwrap_or(payload);
    let tail = body.strip_prefix(TERAX_MARKER)?;
    // Legacy 3-field `notify;Terax;<event>` defaults to claude; 4-field names the agent.
    let (agent, raw_event) = match tail.split_once(';') {
        Some((name, event)) => {
            if !known_agents.contains(&name) {
                return None;
            }
            (name, event)
        }
        None => ("claude", tail),
    };
    let event = match raw_event {
        "working" => Osc777AgentKind::Working,
        "attention" => Osc777AgentKind::Attention,
        "finished" => Osc777AgentKind::Finished,
        _ => return None,
    };
    Some(Osc777AgentEvent {
        agent: agent.to_owned(),
        event,
    })
}

pub fn match_agent_command(cmd: &str, known_agents: &[&str]) -> Option<String> {
    for token in cmd.split_whitespace() {
        if token.starts_with('-') {
            continue;
        }
        let base = token.rsplit(['/', '\\']).next().unwrap_or(token);
        if let Some(&agent) = known_agents.iter().find(|&&a| {
            base.strip_prefix(a)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
        }) {
            return Some(agent.to_owned());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osc7_extracts_posix_and_windows_paths() {
        assert_eq!(
            parse_osc7_cwd("file://host/home/me/a%20b"),
            Some("/home/me/a b".to_owned())
        );
        assert_eq!(
            parse_osc7_cwd("file:///C:/Users/me/project"),
            Some("C:/Users/me/project".to_owned())
        );
        assert_eq!(
            parse_osc7_cwd_for_platform("file:///c/Users/leo/project", true),
            Some("C:/Users/leo/project".to_owned())
        );
        assert_eq!(
            parse_osc7_cwd_for_platform("file:///c", true),
            Some("C:/".to_owned())
        );
        assert_eq!(
            parse_osc7_cwd_for_platform("file:///c/Users/leo/project", false),
            Some("/c/Users/leo/project".to_owned())
        );
        assert_eq!(
            parse_osc7_cwd("file://localhost/tmp/bad%ZZescape"),
            Some("/tmp/bad%ZZescape".to_owned())
        );
        assert_eq!(parse_osc7_cwd("https://example.com/path"), None);
        assert_eq!(parse_osc7_cwd("file://host"), None);
        assert_eq!(parse_osc7_cwd("file:///home/me%00evil"), None);
    }

    #[test]
    fn osc52_validates_and_rejects_abuse() {
        assert_eq!(parse_osc52_clipboard("c;SGVsbG8="), Some("Hello".to_owned()));
        assert_eq!(parse_osc52_clipboard(";SGVsbG8="), Some("Hello".to_owned()));
        assert_eq!(
            parse_osc52_clipboard("c;zrsg5pel5pys6Kqe"),
            Some("\u{03bb} \u{65e5}\u{672c}\u{8a9e}".to_owned())
        );
        assert_eq!(parse_osc52_clipboard("pc;SGVsbG8="), Some("Hello".to_owned()));
        assert_eq!(
            validate_osc52("p;SGVsbG8="),
            Err(Osc52Error::UnsupportedSelection)
        );
        assert_eq!(validate_osc52("c;?"), Err(Osc52Error::QueryRejected));
        assert_eq!(validate_osc52("c;"), Err(Osc52Error::EmptyPayload));
        assert_eq!(validate_osc52("SGVsbG8="), Err(Osc52Error::MissingSeparator));
        assert_eq!(
            validate_osc52("c;bad base64!"),
            Err(Osc52Error::InvalidBase64)
        );
        assert_eq!(validate_osc52("c;/w=="), Err(Osc52Error::InvalidUtf8));

        let oversized = format!("c;{}", "A".repeat(1_398_110));
        assert_eq!(validate_osc52(&oversized), Err(Osc52Error::PayloadTooLarge));
    }

    #[test]
    fn osc133_parses_all_markers_and_rejects_malformed() {
        assert_eq!(parse_osc133("A"), Some(Osc133Event::PromptStart));
        assert_eq!(parse_osc133("133;A;aid=1"), Some(Osc133Event::PromptStart));
        assert_eq!(parse_osc133("B"), Some(Osc133Event::PromptEnd));
        assert_eq!(
            parse_osc133("C"),
            Some(Osc133Event::CommandStart { command: None })
        );
        assert_eq!(
            parse_osc133("C;claude -p hello"),
            Some(Osc133Event::CommandStart {
                command: Some("claude -p hello".to_owned())
            })
        );
        assert_eq!(
            parse_osc133("133;D;0"),
            Some(Osc133Event::CommandEnd { exit_code: Some(0) })
        );
        assert_eq!(
            parse_osc133("D;127;err=notfound"),
            Some(Osc133Event::CommandEnd {
                exit_code: Some(127)
            })
        );
        assert_eq!(
            parse_osc133("D"),
            Some(Osc133Event::CommandEnd { exit_code: None })
        );
        assert_eq!(
            parse_osc133("D;"),
            Some(Osc133Event::CommandEnd { exit_code: None })
        );
        assert_eq!(parse_osc133("D;not_a_number"), None);
        assert_eq!(parse_osc133("E;0"), None);
        assert_eq!(parse_osc133(""), None);
    }

    #[test]
    fn osc777_parses_3_and_4_field_markers() {
        assert_eq!(
            parse_osc777_agent("notify;Terax;attention"),
            Some(Osc777AgentEvent {
                agent: "claude".to_owned(),
                event: Osc777AgentKind::Attention,
            })
        );
        assert_eq!(
            parse_osc777_agent("777;notify;Terax;codex;working"),
            Some(Osc777AgentEvent {
                agent: "codex".to_owned(),
                event: Osc777AgentKind::Working,
            })
        );
        assert_eq!(
            parse_osc777_agent("notify;Terax;gemini;finished"),
            Some(Osc777AgentEvent {
                agent: "gemini".to_owned(),
                event: Osc777AgentKind::Finished,
            })
        );
        assert_eq!(parse_osc777_agent("notify;Terax;evil;attention"), None);
        assert_eq!(parse_osc777_agent("notify;Terax;codex;unknown"), None);
        assert_eq!(parse_osc777_agent("notify;Other;ready"), None);
    }

    #[test]
    fn agent_command_matcher_matches_pathed_and_aliased_commands() {
        assert_eq!(
            match_agent_command("/usr/local/bin/codex exec", DEFAULT_KNOWN_AGENTS),
            Some("codex".to_owned())
        );
        assert_eq!(
            match_agent_command("npx claude-enigma", DEFAULT_KNOWN_AGENTS),
            Some("claude".to_owned())
        );
        assert_eq!(
            match_agent_command("cat claude.txt", DEFAULT_KNOWN_AGENTS),
            None
        );
        assert_eq!(
            match_agent_command("claudexyz", DEFAULT_KNOWN_AGENTS),
            None
        );
    }
}
