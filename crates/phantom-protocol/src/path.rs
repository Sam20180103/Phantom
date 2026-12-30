use serde::{Deserialize, Serialize};

const SECRET_EXTENSIONS: &[&str] = &[
    ".pem",
    ".key",
    ".p12",
    ".pfx",
    ".asc",
    ".gpg",
    ".keystore",
    ".jks",
];

const SSH_KEY_PREFIXES: &[&str] = &["id_rsa", "id_dsa", "id_ecdsa", "id_ed25519"];

const EXACT_SECRET_NAMES: &[&str] = &[
    "known_hosts",
    "authorized_keys",
    "htpasswd",
    ".netrc",
    "_netrc",
    "credentials",
    ".pgpass",
    ".npmrc",
    ".pypirc",
];

const PROTECTED_DIRS: &[&str] = &[
    "/.ssh",
    "/.gnupg",
    "/.aws",
    "/.azure",
    "/.kube",
    "/.docker",
    "/.config/gh",
    "/.config/git",
    "/.config/gcloud",
    "/.config/op",
    "/.git",
    "/.terraform.d",
    "/.local/share/keyrings",
    "/library/keychains",
    "/library/cookies",
    "/etc",
    "/private/etc",
    "/proc",
    "/sys",
    "/var/db",
    "/var/root",
    "/private/var/db",
    "/private/var/root",
    "/appdata/roaming/microsoft/credentials",
    "/appdata/local/microsoft/credentials",
    "/appdata/roaming/gcloud",
];

const WRITE_DENY_PREFIXES: &[&str] = &[
    "/etc/",
    "/var/db/",
    "/var/root/",
    "/system/",
    "/library/keychains/",
    "/library/launchagents/",
    "/library/launchdaemons/",
    "/private/etc/",
    "/private/var/db/",
    "/usr/bin/",
    "/usr/sbin/",
    "/usr/local/bin/",
    "/bin/",
    "/sbin/",
    "/boot/",
    "/windows/",
    "/program files/",
    "/program files (x86)/",
    "/programdata/",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessMode {
    Read,
    Write,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathSafetyResult {
    pub allowed: bool,
    pub reason: Option<String>,
}

impl PathSafetyResult {
    pub fn allow() -> Self {
        Self {
            allowed: true,
            reason: None,
        }
    }

    pub fn deny(reason: impl Into<String>) -> Self {
        Self {
            allowed: false,
            reason: Some(reason.into()),
        }
    }
}

/// Normalizes a path to forward slashes while preserving Windows drive letters,
/// UNC share prefixes (`//server/share`), and extended-length prefixes (`//?/`).
pub fn normalize_path(path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }

    let replaced = path.replace('\\', "/");

    enum Root<'a> {
        Extended(&'a str),
        Unc { server: &'a str, share: &'a str },
        Drive(char, bool),
        Posix,
        Relative,
    }

    let (root, rest) = if let Some(after) = replaced.strip_prefix("//?/") {
        (Root::Extended("//?/"), after)
    } else if let Some(after) = replaced.strip_prefix("//./") {
        (Root::Extended("//./"), after)
    } else if let Some(after_unc) = replaced.strip_prefix("//") {
        let trimmed = after_unc.trim_start_matches('/');
        let mut parts = trimmed.splitn(3, '/');
        match (parts.next(), parts.next()) {
            (Some(server), Some(share)) if !server.is_empty() && !share.is_empty() => {
                (Root::Unc { server, share }, parts.next().unwrap_or(""))
            }
            _ => (Root::Posix, trimmed),
        }
    } else if has_drive_prefix(&replaced) {
        let drive = replaced.as_bytes()[0] as char;
        let tail = &replaced[2..];
        let absolute = tail.starts_with('/');
        (Root::Drive(drive, absolute), tail)
    } else if replaced.starts_with('/') {
        (Root::Posix, replaced.as_str())
    } else {
        (Root::Relative, replaced.as_str())
    };

    let (root_str, is_absolute, remainder) = match root {
        Root::Extended(prefix) => {
            if let Some(unc_tail) = rest
                .strip_prefix("UNC/")
                .or_else(|| rest.strip_prefix("unc/"))
            {
                let mut parts = unc_tail.splitn(3, '/');
                if let (Some(server), Some(share)) = (parts.next(), parts.next()) {
                    if !server.is_empty() && !share.is_empty() {
                        (
                            format!("{prefix}UNC/{server}/{share}"),
                            true,
                            parts.next().unwrap_or(""),
                        )
                    } else {
                        (prefix.to_owned(), true, rest)
                    }
                } else {
                    (prefix.to_owned(), true, rest)
                }
            } else if has_drive_prefix(rest) {
                let drive = rest.as_bytes()[0] as char;
                (format!("{prefix}{drive}:"), true, &rest[2..])
            } else {
                (prefix.to_owned(), true, rest)
            }
        }
        Root::Unc { server, share } => (format!("//{server}/{share}"), true, rest),
        Root::Drive(drive, true) => (format!("{drive}:"), true, rest),
        Root::Drive(drive, false) => (format!("{drive}:"), false, rest),
        Root::Posix => (String::new(), true, rest),
        Root::Relative => (String::new(), false, rest),
    };

    let mut segments: Vec<&str> = Vec::new();
    for seg in remainder.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            if let Some(&last) = segments.last() {
                if last != ".." {
                    segments.pop();
                    continue;
                }
            }
            if !is_absolute {
                segments.push("..");
            }
            continue;
        }
        segments.push(seg);
    }

    if root_str.is_empty() {
        if is_absolute {
            if segments.is_empty() {
                "/".to_owned()
            } else {
                format!("/{}", segments.join("/"))
            }
        } else if segments.is_empty() {
            ".".to_owned()
        } else {
            segments.join("/")
        }
    } else if segments.is_empty() {
        if root_str.ends_with(':') && is_absolute {
            format!("{root_str}/")
        } else {
            root_str
        }
    } else if root_str.ends_with('/') || (root_str.ends_with(':') && !is_absolute) {
        format!("{root_str}{}", segments.join("/"))
    } else {
        format!("{root_str}/{}", segments.join("/"))
    }
}

pub fn basename(path: &str) -> &str {
    let trimmed = path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return "";
    }
    match trimmed.rfind(['/', '\\']) {
        Some(idx) => &trimmed[idx + 1..],
        None => trimmed,
    }
}

pub fn is_secret_path(path: &str) -> bool {
    !check_readable(path).allowed
}

pub fn is_write_blocked(path: &str) -> bool {
    !check_writable(path).allowed
}

pub fn check_path_safety(path: &str, mode: AccessMode) -> PathSafetyResult {
    match mode {
        AccessMode::Read => check_readable(path),
        AccessMode::Write => check_writable(path),
    }
}

pub fn check_readable(path: &str) -> PathSafetyResult {
    if path.is_empty() {
        return PathSafetyResult::deny("Refused: empty path.");
    }
    if path.bytes().any(|b| b < 0x20) {
        return PathSafetyResult::deny("Refused: path contains control bytes.");
    }

    let raw_base = basename(path);
    if matches_secret_basename(raw_base) {
        return PathSafetyResult::deny(format!(
            "Refused: \"{raw_base}\" matches a sensitive-file pattern."
        ));
    }

    let cmp = comparison_form(path);
    let cmp_base = basename(&cmp);
    if matches_secret_basename(cmp_base) {
        return PathSafetyResult::deny(format!(
            "Refused: \"{raw_base}\" matches a sensitive-file pattern."
        ));
    }

    let cmp_with_leading = if cmp.starts_with('/') {
        format!("{cmp}/")
    } else {
        format!("/{cmp}/")
    };
    for &dir in PROTECTED_DIRS {
        let needle = format!("{dir}/");
        if cmp_with_leading.contains(&needle) {
            let label = dir.trim_start_matches('/');
            return PathSafetyResult::deny(format!(
                "Refused: path is inside a protected directory ({label})."
            ));
        }
    }

    PathSafetyResult::allow()
}

pub fn check_writable(path: &str) -> PathSafetyResult {
    let read_result = check_readable(path);
    if !read_result.allowed {
        return read_result;
    }

    let cmp = comparison_form(path);
    let cmp_for_prefix = if cmp.starts_with('/') {
        cmp
    } else {
        format!("/{cmp}")
    };
    let cmp_with_slash = format!("{cmp_for_prefix}/");

    for &prefix in WRITE_DENY_PREFIXES {
        if cmp_for_prefix.starts_with(prefix) || cmp_with_slash.starts_with(prefix) {
            let label = prefix.trim_end_matches('/');
            return PathSafetyResult::deny(format!(
                "Refused: writes under \"{label}\" are not allowed."
            ));
        }
    }

    PathSafetyResult::allow()
}

fn has_drive_prefix(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn is_delim_or_end(rest: &str) -> bool {
    match rest.chars().next() {
        None => true,
        Some('.' | ':') => true,
        Some(c) => c.is_whitespace(),
    }
}

fn matches_secret_basename(base: &str) -> bool {
    if base.is_empty() {
        return false;
    }
    let lower = base.to_ascii_lowercase();

    if let Some(rest) = lower.strip_prefix(".env") {
        if is_delim_or_end(rest) {
            return true;
        }
    }

    for &ext in SECRET_EXTENSIONS {
        let mut search = lower.as_str();
        while let Some(idx) = search.find(ext) {
            let after = &search[idx + ext.len()..];
            if is_delim_or_end(after) {
                return true;
            }
            search = &search[idx + 1..];
        }
    }

    for &prefix in SSH_KEY_PREFIXES {
        if let Some(rest) = lower.strip_prefix(prefix) {
            if rest.is_empty()
                || rest.starts_with(['.', '_', '-', ':'])
                || rest.starts_with(char::is_whitespace)
            {
                return true;
            }
        }
    }

    for &name in EXACT_SECRET_NAMES {
        if let Some(rest) = lower.strip_prefix(name) {
            if is_delim_or_end(rest) {
                return true;
            }
        }
    }

    if let Some(rest) = lower
        .strip_prefix("secrets.")
        .or_else(|| lower.strip_prefix("secret."))
    {
        for &ext in &["json", "yaml", "yml", "toml", "env"] {
            if let Some(after) = rest.strip_prefix(ext) {
                if is_delim_or_end(after) {
                    return true;
                }
            }
        }
    }

    if let Some(rest) = lower
        .strip_prefix("service-account")
        .or_else(|| lower.strip_prefix("service_account"))
        .or_else(|| lower.strip_prefix("serviceaccount"))
    {
        let mut search = rest;
        while let Some(idx) = search.find(".json") {
            let after = &search[idx + 5..];
            if is_delim_or_end(after) {
                return true;
            }
            search = &search[idx + 1..];
        }
    }

    false
}

/// Builds a lowercased, Windows-ADS/trailing-dot stripped, lexically resolved
/// comparison form matching `security.ts` plus traversal normalization.
fn comparison_form(path: &str) -> String {
    let mut s = path.replace('\\', "/");

    if let Some(after) = s.strip_prefix("//?/") {
        s = format!("/{after}");
    } else if let Some(after) = s.strip_prefix("//./") {
        s = format!("/{after}");
    }

    if let Some(after_unc) = s
        .strip_prefix("/UNC/")
        .or_else(|| s.strip_prefix("/unc/"))
    {
        s = format!("/{after_unc}");
    }

    let trimmed = s.trim_start_matches('/');
    if has_drive_prefix(trimmed) {
        s = trimmed[2..].to_owned();
    } else if has_drive_prefix(&s) {
        s = s[2..].to_owned();
    }

    let is_absolute = s.starts_with('/');
    let mut segments: Vec<String> = Vec::new();

    for raw_seg in s.split('/') {
        let without_ads = match raw_seg.find(':') {
            Some(idx) => &raw_seg[..idx],
            None => raw_seg,
        };
        let cleaned = if without_ads == "." || without_ads == ".." {
            without_ads
        } else {
            without_ads.trim_end_matches(|c: char| c == '.' || c.is_whitespace())
        };
        if cleaned.is_empty() || cleaned == "." {
            continue;
        }
        if cleaned == ".." {
            if let Some(last) = segments.last() {
                if last != ".." {
                    segments.pop();
                    continue;
                }
            }
            if !is_absolute {
                segments.push("..".to_owned());
            }
            continue;
        }
        segments.push(cleaned.to_ascii_lowercase());
    }

    if is_absolute {
        if segments.is_empty() {
            "/".to_owned()
        } else {
            format!("/{}", segments.join("/"))
        }
    } else {
        segments.join("/")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_posix_windows_and_unc_paths() {
        assert_eq!(normalize_path(""), "");
        assert_eq!(normalize_path("/a/b/../c/./d/"), "/a/c/d");
        assert_eq!(normalize_path("///"), "/");
        assert_eq!(normalize_path("a\\b\\..\\c"), "a/c");
        assert_eq!(normalize_path("../a/b"), "../a/b");
        assert_eq!(normalize_path("C:\\Users\\me\\project\\"), "C:/Users/me/project");
        assert_eq!(normalize_path("C:\\"), "C:/");
        assert_eq!(normalize_path("C:\\Users\\..\\.."), "C:/");
        assert_eq!(
            normalize_path("\\\\server\\share\\dir\\..\\file.txt"),
            "//server/share/file.txt"
        );
        assert_eq!(
            normalize_path("\\\\server\\share\\..\\..\\file.txt"),
            "//server/share/file.txt"
        );
        assert_eq!(
            normalize_path("\\\\?\\C:\\Users\\me\\file.txt"),
            "//?/C:/Users/me/file.txt"
        );
    }

    #[test]
    fn basename_is_backslash_and_trailing_slash_aware() {
        assert_eq!(basename("/home/me/file.txt"), "file.txt");
        assert_eq!(basename("C:\\Users\\me\\file.txt"), "file.txt");
        assert_eq!(basename("/home/me/dir/"), "dir");
        assert_eq!(basename("C:\\Users\\me\\dir\\"), "dir");
        assert_eq!(basename("plain.rs"), "plain.rs");
        assert_eq!(basename("/"), "");
    }

    #[test]
    fn blocks_secret_basenames_and_windows_bypass_attempts() {
        for blocked in [
            "/home/me/.env",
            "/home/me/.env.local",
            "/home/me/.env.production",
            "C:\\Users\\me\\.env.",
            "C:\\Users\\me\\.env ",
            "C:\\Users\\me\\.env::$DATA",
            "C:\\Users\\me\\.env:stream",
            "/home/me/dir/../.env",
            "/home/me/.ENV.LOCAL",
            "/home/me/server.pem",
            "/home/me/server.pem.bak",
            "/home/me/server.key",
            "/home/me/cert.pfx",
            "/home/me/key.p12",
            "/home/me/Documents/id_rsa",
            "/home/me/Documents/id_rsa.bak",
            "/home/me/Documents/id_rsa_old",
            "/home/me/Documents/id_ed25519-backup",
            "/home/me/Documents/id_rsa.pub",
            "/home/me/.aws/credentials",
            "/home/me/.npmrc",
            "/home/me/.pypirc",
            "/home/me/secrets.yaml",
            "/home/me/secret.toml",
            "/home/me/service-account-prod.json",
            "/home/me/service_account.json",
        ] {
            assert!(is_secret_path(blocked), "expected blocked: {blocked}");
            assert!(is_write_blocked(blocked), "expected write blocked: {blocked}");
        }

        for allowed in [
            "/home/me/Documents/id_rsaxyz.txt",
            "/home/me/Documents/notes.txt",
            "/home/me/.environment",
            "/home/me/src/main.rs",
            "C:/Users/me/Documents/report.docx",
        ] {
            assert!(!is_secret_path(allowed), "expected allowed: {allowed}");
            assert!(!is_write_blocked(allowed), "expected writable: {allowed}");
        }
    }

    #[test]
    fn blocks_protected_directories_traversal_and_case_variants() {
        for blocked in [
            "/home/me/.ssh/config",
            "/Home/Me/.SSH/config",
            ".ssh/id_rsa",
            "\\\\?\\C:\\Users\\me\\.ssh\\id_rsa",
            "/home/me/project/../.ssh/config",
            "/home/me/.aws/config",
            "/home/me/.kube/config",
            "/home/me/repo/.git/config",
            "/Users/me/Library/Keychains/login.keychain-db",
            "/home/me/.local/share/keyrings/login.keyring",
            "/etc/shadow",
            "/tmp/foo/../../etc/passwd",
            "/proc/self/environ",
            "/sys/class/dmi/id/product_uuid",
            "/private/etc/master.passwd",
            "C:\\Users\\me\\AppData\\Roaming\\Microsoft\\Credentials\\cred",
        ] {
            assert!(is_secret_path(blocked), "expected blocked: {blocked}");
        }

        assert!(!is_secret_path("/home/me/.sshx/file"));
        assert!(!is_secret_path("/home/me/.gitignore-stuff/config"));
        assert!(is_secret_path(""));
        assert!(is_secret_path("/home/me/\0.txt"));
        assert!(is_secret_path("/home/me/\n.txt"));
    }

    #[test]
    fn write_blocks_system_directories_on_posix_and_windows() {
        for blocked in [
            "C:\\Windows\\System32\\file",
            "c:/PROGRAM FILES/x",
            "C:/ProgramData/app.cfg",
            "/usr/bin/tool",
            "/System/Library/CoreServices/foo",
            "/Library/LaunchDaemons/com.example.plist",
        ] {
            assert!(is_write_blocked(blocked), "expected write blocked: {blocked}");
        }
    }
}
