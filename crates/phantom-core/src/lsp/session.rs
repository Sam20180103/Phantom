use std::collections::HashMap;
use std::io::{Read, Write};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::thread;
use std::time::{Duration, Instant};

use shared_child::SharedChild;

use super::framing::{encode_frame, FrameDecoder};

const READ_BUF: usize = 32 * 1024;
const STDERR_LINE_CAP: usize = 512;
const STDERR_TAIL_LINES: usize = 8;
const MEM_POLL_INTERVAL: Duration = Duration::from_secs(30);
// Workspace loading transiently peaks far above steady state; only police
// steady state.
const MEM_STARTUP_GRACE: Duration = Duration::from_secs(120);
const DEFAULT_MAX_RSS_MB: u64 = 4096;
// Pipe pumps and the waiter only shuffle bytes, so they need very little stack.
const THREAD_STACK: usize = 256 * 1024;

pub(super) type SessionMap = RwLock<HashMap<u32, Arc<LspSession>>>;

fn spawn_thread(
    name: String,
    work: impl FnOnce() + Send + 'static,
) -> Result<thread::JoinHandle<()>, String> {
    thread::Builder::new()
        .name(name)
        .stack_size(THREAD_STACK)
        .spawn(work)
        .map_err(|e| e.to_string())
}

/// Resident size in whole MB when it exceeds the budget.
fn over_budget(rss_bytes: u64, cap_mb: u64) -> Option<u64> {
    let rss_mb = rss_bytes / (1024 * 1024);
    (rss_mb > cap_mb).then_some(rss_mb)
}

/// When the next memory check is due: once after the startup grace, then on
/// the steady-state interval.
fn next_memory_check(now: Instant, first: bool) -> Instant {
    now + if first {
        MEM_STARTUP_GRACE
    } else {
        MEM_POLL_INTERVAL
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LspExit {
    pub code: Option<i32>,
    pub stderr_tail: String,
    pub reason: Option<String>,
}

/// Transport-agnostic event sink for decoded LSP JSON-RPC messages and exit events.
pub trait LspEventSink: Send + Sync + 'static {
    /// Deliver one decoded JSON-RPC payload. Returning `false` signals that the
    /// consumer channel is gone and the reader thread should terminate the server.
    fn on_message(&self, id: u32, message: String) -> bool;

    /// Called once after the language server exits and stdout has drained.
    fn on_exit(&self, id: u32, exit: LspExit);
}

pub struct LspSession {
    #[cfg(windows)]
    _job: Option<crate::proc::job::ProcessJob>,
    child: Arc<SharedChild>,
    stdin: Mutex<Option<ChildStdin>>,
    exited: Arc<AtomicBool>,
}

impl LspSession {
    pub fn write_message(&self, payload: &str) -> Result<(), String> {
        let mut guard = self.stdin.lock().unwrap_or_else(|e| e.into_inner());
        let stdin = guard.as_mut().ok_or("lsp session stdin closed")?;
        stdin
            .write_all(&encode_frame(payload))
            .and_then(|_| stdin.flush())
            .map_err(|e| format!("lsp write failed: {e}"))
    }

    pub(super) fn is_exited(&self) -> bool {
        self.exited.load(Ordering::Acquire)
    }

    // Servers fork helpers (cargo check, rustc, proc-macro hosts); killing
    // only the leader leaves them burning CPU. Unix: signal the process
    // group. Windows: the Job Object covers the tree.
    // Signal before taking stdin lock so a wedged write_message receives EPIPE
    // instead of blocking kill().
    pub fn kill(&self) {
        #[cfg(unix)]
        unsafe {
            libc::kill(-(self.child.id() as libc::pid_t), libc::SIGKILL);
        }
        let _ = self.child.kill();
        *self.stdin.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

impl Drop for LspSession {
    fn drop(&mut self) {
        self.kill();
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn spawn(
    id: u32,
    binary: &std::path::Path,
    args: &[String],
    extra_env: &HashMap<String, String>,
    root: &std::path::Path,
    max_rss_mb: Option<u64>,
    sessions: Weak<SessionMap>,
    sink: Arc<dyn LspEventSink>,
) -> Result<Arc<LspSession>, String> {
    let mut cmd = Command::new(binary);
    cmd.args(args)
        .current_dir(root)
        .envs(super::env::server_env_overlay())
        .envs(extra_env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::proc::hide_console(&mut cmd);
    #[cfg(unix)]
    unsafe {
        use std::os::unix::process::CommandExt;
        cmd.pre_exec(|| {
            libc::setpgid(0, 0);
            Ok(())
        });
    }

    let child = Arc::new(
        SharedChild::spawn(&mut cmd)
            .map_err(|e| format!("lsp spawn failed for {}: {e}", binary.display()))?,
    );
    let kill_on_fail = || {
        let _ = child.kill();
    };
    let stdin = child.take_stdin().ok_or_else(|| {
        kill_on_fail();
        "lsp: no stdin pipe".to_string()
    })?;
    let mut stdout = child.take_stdout().ok_or_else(|| {
        kill_on_fail();
        "lsp: no stdout pipe".to_string()
    })?;
    let mut stderr = child.take_stderr().ok_or_else(|| {
        kill_on_fail();
        "lsp: no stderr pipe".to_string()
    })?;

    #[cfg(windows)]
    let job = match crate::proc::job::ProcessJob::create_for(child.id()) {
        Ok(j) => Some(j),
        Err(e) => {
            log::warn!("lsp job-object setup failed for pid={}: {e}", child.id());
            None
        }
    };

    let exited = Arc::new(AtomicBool::new(false));
    let session = Arc::new(LspSession {
        #[cfg(windows)]
        _job: job,
        child: child.clone(),
        stdin: Mutex::new(Some(stdin)),
        exited: exited.clone(),
    });

    let session_reader = session.clone();
    let reader_sink = sink.clone();
    let reader_thread = spawn_thread(format!("phantom-lsp-reader-{id}"), move || {
        let mut decoder = FrameDecoder::default();
        let mut buf = [0u8; READ_BUF];
        loop {
            match stdout.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => match decoder.push(&buf[..n]) {
                    Ok(messages) => {
                        for msg in messages {
                            if !reader_sink.on_message(id, msg) {
                                log::info!("lsp id={id}: channel closed; killing server");
                                session_reader.kill();
                                return;
                            }
                        }
                    }
                    Err(e) => {
                        log::error!("lsp id={id}: {e}; killing server");
                        session_reader.kill();
                        return;
                    }
                },
                Err(e) => {
                    log::debug!("lsp id={id} stdout ended: {e}");
                    break;
                }
            }
        }
    })?;

    let stderr_tail: Arc<Mutex<std::collections::VecDeque<String>>> =
        Arc::new(Mutex::new(std::collections::VecDeque::new()));
    let stderr_tail_w = stderr_tail.clone();
    spawn_thread(format!("phantom-lsp-stderr-{id}"), move || {
        let mut buf = [0u8; 4096];
        let mut line: Vec<u8> = Vec::new();
        let push_line = |line: &mut Vec<u8>| {
            if line.is_empty() {
                return;
            }
            let text = String::from_utf8_lossy(line).into_owned();
            log::debug!("lsp id={id} stderr: {text}");
            let mut tail = stderr_tail_w.lock().unwrap_or_else(|e| e.into_inner());
            if tail.len() >= STDERR_TAIL_LINES {
                tail.pop_front();
            }
            tail.push_back(text);
            line.clear();
        };
        while let Ok(n) = stderr.read(&mut buf) {
            if n == 0 {
                break;
            }
            for &b in &buf[..n] {
                if b == b'\n' {
                    push_line(&mut line);
                } else if line.len() < STDERR_LINE_CAP {
                    line.push(b);
                }
            }
        }
        push_line(&mut line);
    })?;

    let kill_reason: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let cap_mb = max_rss_mb.unwrap_or(DEFAULT_MAX_RSS_MB);
    let pid = child.id();
    let session_w = session.clone();
    let child_waiter = child;
    let exited_w = exited;
    // One thread both reaps the server and polices its memory: the wait is a
    // timed condvar sleep, so an idle server costs two wakeups per minute and
    // no dedicated polling thread.
    spawn_thread(format!("phantom-lsp-waiter-{id}"), move || {
        let mut check_at = next_memory_check(Instant::now(), true);
        let code = loop {
            match child_waiter.wait_deadline(check_at) {
                Ok(Some(status)) => break status.code(),
                Ok(None) => {
                    if let Some(rss) = super::rss::rss_bytes(pid) {
                        if let Some(rss_mb) = over_budget(rss, cap_mb) {
                            log::warn!(
                                "lsp id={id} rss {rss_mb} MB over budget {cap_mb} MB; killing"
                            );
                            *kill_reason.lock().unwrap_or_else(|e| e.into_inner()) = Some(format!(
                                "Killed after exceeding the {cap_mb} MB memory budget ({rss_mb} MB resident)."
                            ));
                            session_w.kill();
                        }
                    }
                    check_at = next_memory_check(Instant::now(), false);
                }
                Err(e) => {
                    log::warn!("lsp id={id} wait failed: {e}");
                    break None;
                }
            }
        };
        exited_w.store(true, Ordering::Release);
        // Bounded, not join: a grandchild inheriting stdout keeps the
        // pipe open past child exit and would hang us.
        let deadline = Instant::now() + Duration::from_millis(500);
        while Instant::now() < deadline && !reader_thread.is_finished() {
            thread::sleep(Duration::from_millis(10));
        }
        if let Some(map) = sessions.upgrade() {
            map.write().unwrap_or_else(|e| e.into_inner()).remove(&id);
        }
        log::info!("lsp id={id} exited code={code:?}");
        let tail: Vec<String> = stderr_tail
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect();
        let exit = LspExit {
            code,
            stderr_tail: tail.join("\n"),
            reason: kill_reason.lock().unwrap_or_else(|e| e.into_inner()).take(),
        };
        sink.on_exit(id, exit);
    })?;

    Ok(session)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn dummy_session(child: Arc<SharedChild>, stdin: Option<ChildStdin>) -> LspSession {
        LspSession {
            child,
            stdin: Mutex::new(stdin),
            exited: Arc::new(AtomicBool::new(false)),
        }
    }

    #[test]
    fn memory_checks_wait_out_the_grace_then_settle_to_the_slow_interval() {
        let now = Instant::now();
        assert_eq!(next_memory_check(now, true), now + MEM_STARTUP_GRACE);
        assert_eq!(next_memory_check(now, false), now + MEM_POLL_INTERVAL);
        assert!(MEM_STARTUP_GRACE > MEM_POLL_INTERVAL);
    }

    #[test]
    fn budget_is_enforced_in_whole_megabytes() {
        let mb = 1024 * 1024;
        assert_eq!(over_budget(4096 * mb, 4096), None);
        assert_eq!(over_budget(4096 * mb + mb - 1, 4096), None);
        assert_eq!(over_budget(4097 * mb, 4096), Some(4097));
    }

    #[test]
    fn a_deadline_wait_returns_at_the_deadline_without_a_polling_loop() {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "sleep 30"]);
        let child = SharedChild::spawn(&mut cmd).expect("spawn");
        let started = Instant::now();
        let waited = child
            .wait_deadline(started + Duration::from_millis(150))
            .expect("wait");
        assert!(waited.is_none());
        assert!(started.elapsed() >= Duration::from_millis(140));
        let _ = child.kill();
        let _ = child.wait();
    }

    #[test]
    fn drop_kills_child() {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "sleep 30"]).stdin(Stdio::piped());
        let child = Arc::new(SharedChild::spawn(&mut cmd).expect("spawn"));
        let stdin = child.take_stdin();
        let session = dummy_session(child.clone(), stdin);

        assert!(child.try_wait().expect("try_wait").is_none());
        drop(session);

        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if child.try_wait().expect("try_wait").is_some() {
                break;
            }
            assert!(Instant::now() < deadline, "child alive 2s after drop");
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn kill_takes_down_process_group() {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "sleep 30 & echo $!; wait"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        unsafe {
            use std::os::unix::process::CommandExt;
            cmd.pre_exec(|| {
                libc::setpgid(0, 0);
                Ok(())
            });
        }
        let child = Arc::new(SharedChild::spawn(&mut cmd).expect("spawn"));
        let stdin = child.take_stdin();
        let mut stdout = child.take_stdout().expect("stdout");

        let mut buf = [0u8; 32];
        let n = stdout.read(&mut buf).expect("read grandchild pid");
        let grandchild: i32 = String::from_utf8_lossy(&buf[..n])
            .trim()
            .parse()
            .expect("pid");

        let session = dummy_session(child.clone(), stdin);
        session.kill();
        let _ = child.wait();

        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let alive = unsafe { libc::kill(grandchild, 0) } == 0;
            if !alive {
                break;
            }
            assert!(Instant::now() < deadline, "grandchild survived group kill");
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn write_after_kill_errors() {
        let mut cmd = Command::new("/bin/cat");
        cmd.stdin(Stdio::piped()).stdout(Stdio::null());
        let child = Arc::new(SharedChild::spawn(&mut cmd).expect("spawn"));
        let stdin = child.take_stdin();
        let session = dummy_session(child, stdin);

        session.kill();
        assert!(session.write_message("{}").is_err());
    }
}
