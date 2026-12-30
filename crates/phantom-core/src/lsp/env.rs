//! GUI-launched apps get a bare PATH on macOS, and servers like
//! typescript-language-server need the user's PATH themselves to find
//! `node`. Capture the login shell env once, reuse for detect and spawn.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[cfg(unix)]
const CAPTURE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Empty on Windows (full user env is inherited there) or if capture failed.
pub fn server_env_overlay() -> &'static HashMap<String, String> {
    static ENV: OnceLock<HashMap<String, String>> = OnceLock::new();
    ENV.get_or_init(|| {
        #[cfg(unix)]
        {
            match capture_login_env() {
                Some(mut env) => {
                    let login_path = env.get("PATH").map(OsStr::new);
                    let process_path = std::env::var_os("PATH");
                    if let Some(merged) =
                        merge_search_paths(login_path, process_path.as_deref(), &[])
                    {
                        if let Some(s) = merged.to_str() {
                            env.insert("PATH".to_string(), s.to_string());
                        }
                    }
                    env
                }
                None => {
                    log::warn!("lsp: login shell env capture failed, using process env");
                    HashMap::new()
                }
            }
        }
        #[cfg(windows)]
        {
            HashMap::new()
        }
    })
}

fn merge_search_paths(
    login_path: Option<&OsStr>,
    process_path: Option<&OsStr>,
    extra_dirs: &[PathBuf],
) -> Option<OsString> {
    let mut seen = HashSet::new();
    let mut merged = Vec::new();
    for raw in [login_path, process_path].into_iter().flatten() {
        for dir in std::env::split_paths(raw) {
            if !dir.as_os_str().is_empty() && seen.insert(dir.clone()) {
                merged.push(dir);
            }
        }
    }
    for dir in extra_dirs {
        if !dir.as_os_str().is_empty() && seen.insert(dir.clone()) {
            merged.push(dir.clone());
        }
    }
    if merged.is_empty() {
        return None;
    }
    std::env::join_paths(merged).ok()
}

fn default_extra_bin_dirs(home: Option<&Path>) -> Vec<PathBuf> {
    #[cfg(unix)]
    {
        let mut dirs = Vec::new();
        if let Some(home) = home {
            dirs.push(home.join(".local/bin"));
            dirs.push(home.join(".cargo/bin"));
            dirs.push(home.join(".gemini/antigravity/bin"));
            #[cfg(target_os = "macos")]
            dirs.push(home.join("Library/Application Support/Antigravity/bin"));
        }
        #[cfg(target_os = "macos")]
        {
            dirs.push(PathBuf::from("/opt/homebrew/bin"));
            dirs.push(PathBuf::from("/usr/local/bin"));
        }
        dirs
    }
    #[cfg(not(unix))]
    {
        let _ = home;
        Vec::new()
    }
}

fn resolve_binary_in(
    command: &str,
    login_path: Option<&OsStr>,
    process_path: Option<&OsStr>,
    extra_dirs: &[PathBuf],
    cwd: &Path,
) -> Option<PathBuf> {
    let command = command.trim();
    if command.is_empty() {
        return None;
    }
    let path = merge_search_paths(login_path, process_path, extra_dirs);
    which::which_in(command, path, cwd).ok()
}

pub fn resolve_binary(command: &str) -> Option<PathBuf> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
    let login_path = server_env_overlay().get("PATH").map(OsStr::new);
    let process_path = std::env::var_os("PATH");
    let extra_dirs = default_extra_bin_dirs(dirs::home_dir().as_deref());
    resolve_binary_in(
        command,
        login_path,
        process_path.as_deref(),
        &extra_dirs,
        &cwd,
    )
}

#[cfg(unix)]
fn capture_login_env() -> Option<HashMap<String, String>> {
    use shared_child::SharedChild;
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::sync::mpsc;
    use std::sync::Arc;

    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
    let mut cmd = Command::new(&shell);
    cmd.args(["-l", "-c", "/usr/bin/env -0"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    let child = Arc::new(SharedChild::spawn(&mut cmd).ok()?);
    let mut stdout = child.take_stdout()?;
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("phantom-lsp-env-capture".into())
        .spawn(move || {
            let mut buf = Vec::with_capacity(8 * 1024);
            let _ = stdout.read_to_end(&mut buf);
            let _ = tx.send(buf);
        })
        .ok()?;

    let bytes = match rx.recv_timeout(CAPTURE_TIMEOUT) {
        Ok(b) => {
            let _ = child.wait();
            b
        }
        Err(_) => {
            log::warn!("lsp: login shell env capture timed out after {CAPTURE_TIMEOUT:?}");
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
    };

    let env: HashMap<String, String> = bytes
        .split(|&b| b == 0)
        .filter(|chunk| !chunk.is_empty())
        .filter_map(|chunk| {
            let s = std::str::from_utf8(chunk).ok()?;
            let (k, v) = s.split_once('=')?;
            if k.is_empty() {
                return None;
            }
            Some((k.to_string(), v.to_string()))
        })
        .collect();
    if env.is_empty() {
        return None;
    }
    Some(env)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn make_exec(dir: &Path, name: &str) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, "#!/bin/sh\nexit 0\n").unwrap();
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).unwrap();
        path
    }

    #[test]
    fn resolve_binary_finds_sh() {
        let p = resolve_binary("sh").expect("sh must resolve");
        assert!(p.is_absolute());
    }

    #[test]
    fn resolve_binary_rejects_empty_and_missing() {
        assert!(resolve_binary("").is_none());
        assert!(resolve_binary("   ").is_none());
        assert!(resolve_binary("phantom-definitely-not-a-real-binary").is_none());
    }

    #[test]
    fn merge_search_paths_preserves_priority_and_deduplicates() {
        let merged = merge_search_paths(
            Some(OsStr::new("/login/a:/shared")),
            Some(OsStr::new("/shared:/proc/b")),
            &[PathBuf::from("/proc/b"), PathBuf::from("/extra/c")],
        )
        .expect("merged path");
        let dirs: Vec<PathBuf> = std::env::split_paths(&merged).collect();
        assert_eq!(
            dirs,
            vec![
                PathBuf::from("/login/a"),
                PathBuf::from("/shared"),
                PathBuf::from("/proc/b"),
                PathBuf::from("/extra/c"),
            ]
        );
    }

    #[test]
    fn resolve_binary_in_checks_login_then_process_then_extra_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let login_dir = tmp.path().join("login");
        let process_dir = tmp.path().join("process");
        let extra_dir = tmp.path().join("extra");

        let from_login = make_exec(&login_dir, "shared-cli");
        let _shadowed = make_exec(&process_dir, "shared-cli");
        let from_process = make_exec(&process_dir, "proc-only-cli");
        let from_extra = make_exec(&extra_dir, "agy");

        let login_os = login_dir.as_os_str();
        let process_os = process_dir.as_os_str();
        let extras = [extra_dir];

        assert_eq!(
            resolve_binary_in("shared-cli", Some(login_os), Some(process_os), &extras, tmp.path()),
            Some(from_login)
        );
        assert_eq!(
            resolve_binary_in("proc-only-cli", Some(login_os), Some(process_os), &extras, tmp.path()),
            Some(from_process)
        );
        assert_eq!(
            resolve_binary_in("agy", Some(login_os), Some(process_os), &extras, tmp.path()),
            Some(from_extra)
        );
    }
}
