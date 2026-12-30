//! `phantom-server say <text>` — the room's command-line entry point.
//!
//! This is the fallback that makes the room reachable from *any* agent: a CLI
//! that speaks MCP uses the tool, and everything else runs one command. Both end
//! up at `POST /room/post`, so there is one implementation of what posting means.
//!
//! Credentials come from the environment rather than flags, so a token never
//! lands in shell history or in a process listing:
//!
//! * `PHANTOM_ROOM_TOKEN` — the agent's token from the config's `room:` block.
//! * `PHANTOM_ROOM_TOKEN_FILE` - optional file containing the agent's token.
//! * `PHANTOM_ROOM_CA` — optional CA file supplied to managed sessions.
//! * `PHANTOM_ROOM_URL` — server base URL; defaults to the configured bind address.

use std::path::Path;

use crate::config::Config;

pub async fn run(args: &[String]) -> Result<(), String> {
    let (text, handoffs) = parse_args(args)?;
    let token = resolve_token()?;

    // The same config the server reads, for two things: where it listens, and
    // which certificate it presents. Best effort — an explicit URL is enough to
    // post without a readable config.
    let config = Config::load().ok();
    let base = resolve_base_url(config.as_ref());

    let resp = build_client(config.as_ref())?
        .post(format!("{base}/room/post"))
        .bearer_auth(token)
        .json(&serde_json::json!({ "text": text, "handoffs": handoffs }))
        .send()
        .await
        .map_err(|e| format!("posting to {base} failed: {}", error_chain(&e)))?;

    let status = resp.status();
    if !status.is_success() {
        let why = resp.text().await.unwrap_or_default();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(format!("room refused the message: {status}. Check the agent credential. A managed session created before restart recovery needs a fresh launch."));
        }
        return Err(match why.trim() {
            "" => format!("room refused the message: {status}"),
            why => format!("room refused the message: {status}: {why}"),
        });
    }
    Ok(())
}

/// Resolves the agent bearer token strictly from environment variables
/// (`PHANTOM_ROOM_TOKEN` or `PHANTOM_ROOM_TOKEN_FILE`), never CLI flags.
pub(crate) fn resolve_token() -> Result<String, String> {
    let env_token = std::env::var("PHANTOM_ROOM_TOKEN").ok();
    let env_file = std::env::var_os("PHANTOM_ROOM_TOKEN_FILE").map(std::path::PathBuf::from);
    resolve_token_from(env_token.as_deref(), env_file.as_deref())
}

pub(crate) fn resolve_token_from(
    env_token: Option<&str>,
    token_file: Option<&Path>,
) -> Result<String, String> {
    if let Some(tok) = env_token.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(tok.to_string());
    }
    if let Some(path) = token_file.filter(|p| !p.as_os_str().is_empty()) {
        let raw = std::fs::read_to_string(path).map_err(|e| {
            format!(
                "failed to read PHANTOM_ROOM_TOKEN_FILE ({}): {e}",
                path.display()
            )
        })?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(format!(
                "PHANTOM_ROOM_TOKEN_FILE ({}) is empty",
                path.display()
            ));
        }
        return Ok(trimmed.to_string());
    }
    Err("PHANTOM_ROOM_TOKEN (or PHANTOM_ROOM_TOKEN_FILE) is not set".into())
}

/// Resolves the server base URL from `PHANTOM_ROOM_URL` or the loaded config,
/// normalizing wildcard bind hosts to loopback and stripping any trailing slash.
pub(crate) fn resolve_base_url(config: Option<&Config>) -> String {
    let env_url = std::env::var("PHANTOM_ROOM_URL").ok();
    resolve_base_url_from(env_url.as_deref(), config)
}

pub(crate) fn resolve_base_url_from(env_url: Option<&str>, config: Option<&Config>) -> String {
    let raw = env_url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(normalize_post_url)
        .unwrap_or_else(|| {
            config
                .as_ref()
                .map(|c| c.room.post_url.clone())
                .unwrap_or_else(|| "http://127.0.0.1:8099".into())
        });
    raw.trim_end_matches('/').to_string()
}

// Existing shells can still have a wildcard URL inherited from an older server.
fn normalize_post_url(raw: &str) -> String {
    if let Ok(mut url) = reqwest::Url::parse(raw) {
        let host = match url.host_str() {
            Some("0.0.0.0") => "127.0.0.1",
            Some("[::]") => "[::1]",
            _ => return raw.into(),
        };
        if url.set_host(Some(host)).is_ok() {
            return url.into();
        }
    }
    raw.into()
}

/// `say [--ref FILE]... TEXT...`: the text, and the files from this machine's
/// `.phantom/handoff/` to attach. Only a word that is exactly `--ref` (or
/// `--ref=FILE`) is the flag, so text that merely mentions it stays text.
fn parse_args(args: &[String]) -> Result<(String, Vec<String>), String> {
    let mut handoffs = Vec::new();
    let mut words = Vec::new();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if arg == "--ref" {
            handoffs.push(args.next().ok_or("--ref needs a file name")?.clone());
        } else if let Some(file) = arg.strip_prefix("--ref=") {
            handoffs.push(file.to_string());
        } else {
            words.push(arg.as_str());
        }
    }
    Ok((words.join(" "), handoffs))
}

/// Trusts the server's own certificate, in addition to the system roots.
///
/// The recommended setup (`scripts/gen-phantom-cert.sh`) is a self-signed cert
/// on a private mesh, which no system root chains to — so `say` would fail
/// against exactly the deployment the README describes. Adding *that* file as a
/// trust anchor is not the same as skipping verification: an impostor still has
/// to present this certificate, and anything else is still rejected.
pub(crate) fn build_client(config: Option<&Config>) -> Result<reqwest::Client, String> {
    let mut builder = reqwest::Client::builder();

    // Both, because they cover different deployments and neither implies the
    // other. A self-signed host certificate validates as its own anchor, so it
    // is what a single machine needs; once a mesh CA signs that certificate the
    // leaf is no longer self-signed and only the *issuer* validates the chain.
    // Adding just one of them silently broke `say` the day a CA was introduced.
    let anchors = config.into_iter().flat_map(|c| {
        c.room
            .ca
            .clone()
            .into_iter()
            .chain(c.tls.as_ref().map(|t| t.cert.clone()))
    });

    let injected = std::env::var_os("PHANTOM_ROOM_CA").map(std::path::PathBuf::from);
    for path in anchors.chain(injected) {
        // A missing or unreadable file is not fatal: the URL may point at a
        // host whose chain the system roots already cover.
        match std::fs::read(&path) {
            Ok(pem) => match reqwest::Certificate::from_pem(&pem) {
                Ok(cert) => builder = builder.add_root_certificate(cert),
                Err(e) => log::debug!("ignoring {}: {e}", path.display()),
            },
            Err(e) => log::debug!("ignoring {}: {e}", path.display()),
        }
    }

    builder
        .build()
        .map_err(|e| format!("building the HTTP client failed: {e}"))
}

/// Flattens an error's source chain.
///
/// `reqwest`'s own `Display` is just "error sending request", which hides
/// whether the cause was a refused connection or a rejected certificate — the
/// two failures a first run actually hits.
pub(crate) fn error_chain(e: &dyn std::error::Error) -> String {
    let mut parts = vec![e.to_string()];
    let mut source = e.source();
    while let Some(s) = source {
        parts.push(s.to_string());
        source = s.source();
    }
    parts.join(": ")
}

#[cfg(test)]
mod tests {
    use super::parse_args;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn wildcard_bind_and_inherited_urls_use_loopback() {
        use crate::config::room_post_url;
        assert_eq!(
            room_post_url("0.0.0.0:8099".parse().unwrap(), true),
            "https://127.0.0.1:8099"
        );
        assert_eq!(
            room_post_url("[::]:9010".parse().unwrap(), false),
            "http://[::1]:9010"
        );
        assert_eq!(
            room_post_url("100.64.0.10:8099".parse().unwrap(), true),
            "https://100.64.0.10:8099"
        );
        assert_eq!(
            super::normalize_post_url("https://0.0.0.0:8099"),
            "https://127.0.0.1:8099/"
        );
        assert_eq!(
            super::normalize_post_url("http://[::]:9010/base"),
            "http://[::1]:9010/base"
        );
        assert_eq!(
            super::normalize_post_url("https://room.example"),
            "https://room.example"
        );
    }

    #[test]
    fn refs_are_pulled_out_of_the_text() {
        let (text, refs) = parse_args(&args(&[
            "@alpha/claude",
            "--ref",
            "api.md",
            "done",
            "--ref=notes.md",
        ]))
        .unwrap();
        assert_eq!(text, "@alpha/claude done");
        assert_eq!(refs, vec!["api.md", "notes.md"]);
    }

    #[test]
    fn text_that_mentions_the_flag_is_left_alone() {
        let (text, refs) = parse_args(&args(&["use --ref to attach"])).unwrap();
        assert_eq!(text, "use --ref to attach");
        assert!(refs.is_empty());
        assert!(parse_args(&args(&["hi", "--ref"])).is_err());
    }

    #[test]
    fn resolve_token_supports_env_and_token_file_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("room.token");
        std::fs::write(&file, "  file-secret-tok \n").unwrap();

        // Direct env token takes precedence over file.
        assert_eq!(
            super::resolve_token_from(Some(" env-tok "), Some(&file)).unwrap(),
            "env-tok"
        );
        // Blank env token falls back to token file.
        assert_eq!(
            super::resolve_token_from(Some("   "), Some(&file)).unwrap(),
            "file-secret-tok"
        );
        assert_eq!(
            super::resolve_token_from(None, Some(&file)).unwrap(),
            "file-secret-tok"
        );

        // Empty file and missing token fail cleanly.
        let empty = dir.path().join("empty.token");
        std::fs::write(&empty, "  \n").unwrap();
        assert!(super::resolve_token_from(None, Some(&empty)).is_err());
        assert!(super::resolve_token_from(None, None).is_err());
    }

    #[test]
    fn resolve_base_url_normalizes_and_trims_trailing_slash() {
        assert_eq!(
            super::resolve_base_url_from(Some("https://0.0.0.0:8099/"), None),
            "https://127.0.0.1:8099"
        );
        assert_eq!(
            super::resolve_base_url_from(Some("http://127.0.0.1:8099///"), None),
            "http://127.0.0.1:8099"
        );
        assert_eq!(
            super::resolve_base_url_from(None, None),
            "http://127.0.0.1:8099"
        );
    }
}
