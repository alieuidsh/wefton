//! Codex outside renewal on wefton's own sign-in store
//! (`<data_dir>/logins/openai.codex/auth.json`).
//!
//! Seats hold stripped copies (refresh token emptied). Renewal happens outside,
//! under the one lock `<data_dir>/locks/login-openai.codex.lock`, via
//! `codex -c cli_auth_credentials_store=file app-server` (`account/read` with
//! `refreshToken: true`, falling back to `false`). The person's `$HOME/.codex`
//! is never touched.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant, SystemTime};

use wefton_execution_ports::person_login::wefton_login_primary_file;
use wefton_process::reap::Waited;

use crate::login_holder::{COPY_WAIT, LockCaller, fingerprint_path, lock_holder, push_to_seat};

pub const RENEW_AFTER: Duration = Duration::from_secs(20 * 3600);
pub const STALE_AFTER: Duration = Duration::from_secs(44 * 3600);
const ASK_AGAIN_AFTER: Duration = Duration::from_secs(3600);
const REFRESH_TIMEOUT: Duration = Duration::from_secs(60);
const HARD_KILL_LIMIT: Duration = Duration::from_secs(180);
const GRACE_EXIT: Duration = Duration::from_secs(5);
const MID_TURN_EVERY: Duration = Duration::from_secs(30 * 60);
const MAX_LINE_BYTES: u64 = 256 * 1024;

fn refresh_timeout() -> Duration {
    std::env::var("WEFTON_CODEX_RENEW_TIMEOUT_SECS")
        .ok()
        .and_then(|text| text.parse::<u64>().ok())
        .filter(|secs| (1..=60).contains(secs))
        .map(Duration::from_secs)
        .unwrap_or(REFRESH_TIMEOUT)
}

fn hard_kill_timeout() -> Duration {
    if let Some(secs) = std::env::var("WEFTON_CODEX_RENEW_HARD_TIMEOUT_SECS")
        .ok()
        .and_then(|text| text.parse::<u64>().ok())
        .filter(|secs| (1..=600).contains(secs))
    {
        return Duration::from_secs(secs);
    }
    if let Some(secs) = std::env::var("WEFTON_CODEX_RENEW_TIMEOUT_SECS")
        .ok()
        .and_then(|text| text.parse::<u64>().ok())
        .filter(|secs| (1..=60).contains(secs))
    {
        return Duration::from_secs((secs * 2).max(secs + 2));
    }
    HARD_KILL_LIMIT
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FreshOutcome {
    Ready {
        renewed: bool,
    },
    SignInRequired,
    /// Vendor could not be asked (no network, missing program, timeout, busy lock,
    /// non-auth error). Caller must retry with growing pauses instead of asking
    /// the person to sign in.
    CouldNotAsk,
}

#[derive(Debug, Clone)]
pub struct SeatIds {
    pub root: PathBuf,
    pub home_in_root: PathBuf,
    pub data_dir: PathBuf,
    pub runtime: String,
}

pub fn program_override() -> Option<PathBuf> {
    std::env::var_os("WEFTON_CODEX_BIN")
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
}

fn program() -> Option<PathBuf> {
    if let Some(path) = program_override() {
        return Some(path);
    }
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path).take(64) {
        if !dir.is_absolute() {
            continue;
        }
        let candidate = dir.join("codex");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn auth_file(data_dir: &Path) -> Option<PathBuf> {
    wefton_login_primary_file("openai.codex", data_dir)
}

fn file_age(path: &Path) -> Option<Duration> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mtime = meta.modified().ok()?;
    SystemTime::now()
        .duration_since(mtime)
        .ok()
        .or(Some(Duration::ZERO))
}

fn asked_path(data_dir: &Path) -> PathBuf {
    data_dir.join("locks/codex-renew-asked")
}

fn asked_recently(data_dir: &Path) -> bool {
    asked_path(data_dir)
        .metadata()
        .and_then(|meta| meta.modified())
        .is_ok_and(|mtime| {
            SystemTime::now()
                .duration_since(mtime)
                .is_ok_and(|age| age < ASK_AGAIN_AFTER)
        })
}

fn mark_asked(data_dir: &Path) {
    let path = asked_path(data_dir);
    if let Some(parent) = path.parent()
        && std::fs::create_dir_all(parent).is_err()
    {
        return;
    }
    if std::fs::write(&path, b"asked\n").is_ok() {
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
}

pub fn renewal_due(data_dir: &Path) -> bool {
    let Some(path) = auth_file(data_dir) else {
        return false;
    };
    file_age(&path).is_some_and(|age| age > RENEW_AFTER) && !asked_recently(data_dir)
}

/// Content fingerprint (SHA-256 hex, never token bytes) of `<data_dir>/logins/openai.codex/auth.json`.
pub fn fingerprint_now(data_dir: &Path) -> Option<String> {
    let auth = auth_file(data_dir)?;
    fingerprint_path(&auth)
}

/// Forced renewal at the START of a Codex turn (before seat seed and before bwrap).
/// Under the exclusive vendor lock: if another seat already moved the holder hash,
/// returns `Ready { renewed: true }` with zero vendor calls. Otherwise calls
/// `codex -c cli_auth_credentials_store=file app-server` once and returns
/// `Ready { renewed: true }` ONLY when the content hash actually changed.
pub fn ensure_fresh_forced_from(
    data_dir: &Path,
    attempt_fingerprint: Option<&str>,
) -> FreshOutcome {
    let Some(auth) = auth_file(data_dir) else {
        return FreshOutcome::SignInRequired;
    };
    match std::fs::symlink_metadata(&auth) {
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return FreshOutcome::SignInRequired;
        }
        Err(_) => return FreshOutcome::CouldNotAsk,
    }
    let Ok(lock) = lock_holder(data_dir, "openai.codex", true, COPY_WAIT, LockCaller::Turn) else {
        return FreshOutcome::CouldNotAsk;
    };
    if let Some(want) = attempt_fingerprint
        && let Some(now) = fingerprint_path(&auth)
        && now != want
    {
        return FreshOutcome::Ready { renewed: true };
    }
    let Some(codex) = program() else {
        return FreshOutcome::CouldNotAsk;
    };
    let outcome = ask_outside(data_dir, &codex, &auth, &lock);
    match outcome {
        AskOutcome::Renewed => {
            mark_asked(data_dir);
            FreshOutcome::Ready { renewed: true }
        }
        AskOutcome::Valid => {
            mark_asked(data_dir);
            FreshOutcome::Ready { renewed: false }
        }
        AskOutcome::SignedOut => {
            mark_asked(data_dir);
            FreshOutcome::SignInRequired
        }
        AskOutcome::Failed => FreshOutcome::CouldNotAsk,
    }
}

/// Age-gated pre-turn / mid-turn renewal on wefton's own Codex folder.
pub fn ensure_fresh(data_dir: &Path) -> FreshOutcome {
    ensure_fresh_with(data_dir, COPY_WAIT, LockCaller::Turn)
}

/// Non-blocking check for usage probes: never waits behind a running turn or renewal.
pub fn ensure_fresh_for_probe(data_dir: &Path) -> FreshOutcome {
    let ready = FreshOutcome::Ready { renewed: false };
    let Some(auth) = auth_file(data_dir) else {
        return ready;
    };
    if std::fs::symlink_metadata(&auth).is_err() {
        return ready;
    }
    let age = file_age(&auth);
    if age.is_none_or(|age| age <= RENEW_AFTER) {
        return ready;
    }
    if asked_recently(data_dir) {
        return match age {
            Some(age) if age >= STALE_AFTER => FreshOutcome::SignInRequired,
            _ => ready,
        };
    }
    let Ok(_lock) = lock_holder(
        data_dir,
        "openai.codex",
        true,
        Duration::ZERO,
        LockCaller::Probe,
    ) else {
        return ready;
    };
    // A usage probe never calls the vendor CLI synchronously (avoids 90+60s waits).
    ready
}

fn ensure_fresh_with(data_dir: &Path, wait: Duration, caller: LockCaller) -> FreshOutcome {
    let ready = FreshOutcome::Ready { renewed: false };
    let Some(auth) = auth_file(data_dir) else {
        return ready;
    };
    if std::fs::symlink_metadata(&auth).is_err() {
        return ready;
    }
    let age = file_age(&auth);
    if age.is_none_or(|age| age <= RENEW_AFTER) {
        return ready;
    }
    if asked_recently(data_dir) {
        return match age {
            Some(age) if age >= STALE_AFTER => FreshOutcome::CouldNotAsk,
            _ => ready,
        };
    }
    let young = || match file_age(&auth) {
        Some(age) if age >= STALE_AFTER => FreshOutcome::CouldNotAsk,
        _ => ready,
    };
    let Ok(lock) = lock_holder(data_dir, "openai.codex", true, wait, caller) else {
        return young();
    };
    if !renewal_due(data_dir) {
        return young();
    }
    let Some(codex) = program() else {
        return young();
    };
    let outcome = ask_outside(data_dir, &codex, &auth, &lock);
    match outcome {
        AskOutcome::Renewed => {
            mark_asked(data_dir);
            FreshOutcome::Ready { renewed: true }
        }
        AskOutcome::Valid => {
            mark_asked(data_dir);
            ready
        }
        AskOutcome::SignedOut => {
            mark_asked(data_dir);
            FreshOutcome::SignInRequired
        }
        AskOutcome::Failed => young(),
    }
}

enum AskOutcome {
    Renewed,
    Valid,
    SignedOut,
    Failed,
}

fn ask_outside(data_dir: &Path, codex: &Path, auth: &Path, lock: &std::fs::File) -> AskOutcome {
    let codex_home = auth.parent().unwrap_or(auth);
    let before = fingerprint_path(auth);
    let Some(mut child) = spawn_app_server(data_dir, codex, codex_home, lock) else {
        return AskOutcome::Failed;
    };
    let outcome = converse(&mut child, data_dir, before.as_deref(), auth);
    // Always harden permissions and re-check the holder after the child exits
    // (even if it had to be killed at the hard limit), so a completed write is
    // never overlooked.
    let _ = crate::login_holder::harden_login_permissions(data_dir, "openai.codex");
    let after = fingerprint_path(auth);
    if after.is_some() && after.as_deref() != before.as_deref() {
        AskOutcome::Renewed
    } else {
        outcome
    }
}

fn spawn_app_server(
    data_dir: &Path,
    codex: &Path,
    codex_home: &Path,
    lock: &std::fs::File,
) -> Option<Waited> {
    use std::os::unix::process::CommandExt;
    // The sign-in folder through the one host-start function; a failure
    // refuses the renewal, never runs codex on the person's home.
    let prepared = wefton_execution_ports::person_login::prepare_vendor_host_env(
        "openai.codex",
        data_dir,
        wefton_execution_ports::person_login::VendorHomeNeed::OwnSignIn,
    )
    .ok()?;
    let mut command = Command::new(codex);
    let mut search = std::ffi::OsString::new();
    if let Some(dir) = codex.parent().filter(|dir| dir.is_absolute()) {
        search.push(dir);
        search.push(":");
    }
    search.push("/usr/bin:/bin");
    command
        .args(["-c", "cli_auth_credentials_store=file", "app-server"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .current_dir(codex_home)
        .env_clear()
        .env("PATH", search);
    // HOME and the whole vendor environment come from the one
    // host-start function below; nothing is set by hand here.
    for key in &prepared.remove {
        command.env_remove(key);
    }
    for (key, value) in &prepared.env {
        command.env(key, value);
    }
    for key in [
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
    ] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    // Let the renewing child inherit the exclusive flock open file
    // description (no die_with_parent): if the runner is SIGKILLed mid-renewal,
    // the child finishes writing auth.json while keeping the lock held, and the
    // kernel releases the flock when the child exits.
    let lock_fd = lock.as_raw_fd();
    // SAFETY: umask and fcntl(F_SETFD, 0) are async-signal-safe; both
    // run only in the child process after fork.
    #[allow(unsafe_code)]
    unsafe {
        command.pre_exec(move || {
            // The child rewrites the shared holder file (tmp + rename)
            // with its own umask-derived mode. Born 0600/0700, the file
            // is never visible with wide rights to a concurrent start
            // or probe that checks before taking the vendor lock; otherwise
            // concurrent starts can refuse it as having bad permissions.
            // The post-exit harden stays as the exact-mode guarantee.
            libc::umask(0o077);
            if libc::fcntl(lock_fd, libc::F_SETFD, 0) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Waited::spawn(&mut command).ok()
}

fn finish_child(child: &mut Waited, stdin: Option<std::process::ChildStdin>, limit: Instant) {
    // Close stdin so app-server observes EOF and exits cleanly.
    drop(stdin);
    while Instant::now() < limit {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) => std::thread::sleep(Duration::from_millis(25)),
            Err(_) => break,
        }
    }
    if matches!(child.try_wait(), Ok(None)) {
        let _ = child.kill();
    }
    let _ = child.wait();
}

fn converse(child: &mut Waited, data_dir: &Path, before: Option<&str>, auth: &Path) -> AskOutcome {
    let start = Instant::now();
    let rpc_end = start + refresh_timeout();
    let hard_end = start + hard_kill_timeout().max(refresh_timeout());
    let mut stdin = child.take_stdin();
    let stdout = child.take_stdout();
    let (Some(input), Some(output)) = (stdin.as_mut(), stdout) else {
        finish_child(child, stdin, start + GRACE_EXIT);
        return AskOutcome::Failed;
    };
    let mut reader = answer_lines(output);
    let mut id = 0u64;
    if !matches!(
        send_request(
            input,
            &mut reader,
            &mut id,
            "initialize",
            "{\"clientInfo\":{\"name\":\"wefton\",\"version\":\"1\"}}",
            rpc_end,
        ),
        SendResult::Reply(_)
    ) {
        finish_child(child, stdin, (start + GRACE_EXIT).min(hard_end));
        return AskOutcome::Failed;
    }
    if input
        .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"initialized\"}\n")
        .is_err()
        || input.flush().is_err()
    {
        finish_child(child, stdin, (start + GRACE_EXIT).min(hard_end));
        return AskOutcome::Failed;
    }
    let mut answer = send_request(
        input,
        &mut reader,
        &mut id,
        "account/read",
        "{\"refreshToken\":true}",
        rpc_end,
    );
    // Only fall back to refreshToken:false when the server explicitly rejects
    // the method/params as unknown — never send a duplicate RPC on timeout.
    if let SendResult::Reply(ref line) = answer
        && is_unknown_method(line)
    {
        answer = send_request(
            input,
            &mut reader,
            &mut id,
            "account/read",
            "{\"refreshToken\":false}",
            rpc_end,
        );
    }
    let line = match answer {
        SendResult::Reply(line) => {
            finish_child(child, stdin, (Instant::now() + GRACE_EXIT).min(hard_end));
            line
        }
        SendResult::TimedOut => {
            // Do not kill mid-renewal: keep stdin open and wait until hard_end
            // for either the RPC reply or child exit.
            let waited = wait_until_reply_or_exit(child, &mut reader, id, hard_end);
            match waited {
                Some(line) => {
                    finish_child(child, stdin, (Instant::now() + GRACE_EXIT).min(hard_end));
                    line
                }
                None => {
                    finish_child(child, stdin, hard_end);
                    return AskOutcome::Failed;
                }
            }
        }
        SendResult::Failed => {
            // Renewal may already be in flight (e.g. >64 lines or closed stdout):
            // close stdin and wait until the long limit, then ask_outside checks the store.
            finish_child(child, stdin, hard_end);
            return AskOutcome::Failed;
        }
    };
    if is_signed_out(&line) {
        return AskOutcome::SignedOut;
    }
    if !is_ok(&line) {
        return AskOutcome::Failed;
    }
    // Harden permissions BEFORE fingerprinting: under `umask 0002`, Codex
    // rewrites `auth.json` with group-write mode (`0664`), which
    // `open_checked_holder` inside `fingerprint_path` would reject.
    let _ = crate::login_holder::harden_login_permissions(data_dir, "openai.codex");
    let after = fingerprint_path(auth);
    if after.is_some() && after.as_deref() != before {
        AskOutcome::Renewed
    } else {
        AskOutcome::Valid
    }
}

enum SendResult {
    Reply(String),
    TimedOut,
    Failed,
}

fn wait_until_reply_or_exit(
    child: &mut Waited,
    reader: &mut Receiver<String>,
    want_id: u64,
    hard_end: Instant,
) -> Option<String> {
    while Instant::now() < hard_end {
        match reader.try_recv() {
            Ok(line) => {
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(line.trim())
                    && value.get("id").and_then(|got| got.as_u64()) == Some(want_id)
                {
                    return Some(line);
                }
                continue;
            }
            Err(TryRecvError::Disconnected) => return None,
            Err(TryRecvError::Empty) => {}
        }
        if matches!(child.try_wait(), Ok(Some(_))) {
            // Drain any last line buffered right before exit.
            for _ in 0..64 {
                match reader.try_recv() {
                    Ok(line) => {
                        if let Ok(value) = serde_json::from_str::<serde_json::Value>(line.trim())
                            && value.get("id").and_then(|got| got.as_u64()) == Some(want_id)
                        {
                            return Some(line);
                        }
                    }
                    Err(_) => break,
                }
            }
            return None;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    None
}

fn send_request(
    input: &mut std::process::ChildStdin,
    reader: &mut Receiver<String>,
    id: &mut u64,
    method: &str,
    params: &str,
    end: Instant,
) -> SendResult {
    *id += 1;
    if end.saturating_duration_since(Instant::now()).is_zero() {
        return SendResult::TimedOut;
    }
    let line = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"{method}\",\"params\":{params}}}\n"
    );
    if input.write_all(line.as_bytes()).is_err() || input.flush().is_err() {
        return SendResult::Failed;
    }
    for _ in 0..64 {
        let left = end.saturating_duration_since(Instant::now());
        match reader.recv_timeout(left) {
            Ok(line) => {
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(line.trim())
                    && value.get("id").and_then(|got| got.as_u64()) == Some(*id)
                {
                    return SendResult::Reply(line);
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => return SendResult::TimedOut,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return SendResult::Failed,
        }
    }
    SendResult::Failed
}

fn answer_lines(output: std::process::ChildStdout) -> Receiver<String> {
    let (send, lines) = std::sync::mpsc::sync_channel(64);
    std::thread::spawn(move || {
        let mut reader = BufReader::new(output);
        for _ in 0..64 {
            let mut line = String::new();
            let read = (&mut reader).take(MAX_LINE_BYTES + 1).read_line(&mut line);
            let whole = matches!(read, Ok(bytes) if bytes > 0 && bytes as u64 <= MAX_LINE_BYTES);
            if !whole || send.send(line).is_err() {
                break;
            }
        }
        // Signal Disconnected immediately while draining stdout so a running
        // renewal child never dies on SIGPIPE.
        drop(send);
        let mut sink = [0u8; 4096];
        loop {
            match reader.read(&mut sink) {
                Ok(0) => break,
                Ok(_) => continue,
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    });
    lines
}

fn is_unknown_method(line: &str) -> bool {
    let value: serde_json::Value = serde_json::from_str(line.trim()).unwrap_or_default();
    matches!(
        value.pointer("/error/code").and_then(|c| c.as_i64()),
        Some(-32601 | -32602)
    )
}

fn is_ok(line: &str) -> bool {
    let value: serde_json::Value = serde_json::from_str(line.trim()).unwrap_or_default();
    value.get("error").is_none() && value.get("result").is_some()
}

/// Mirrored in `transports::vendor_diagnostic`: change both together.
pub fn is_signed_out(line: &str) -> bool {
    let value: serde_json::Value = serde_json::from_str(line.trim()).unwrap_or_default();
    if value
        .pointer("/result/account")
        .is_some_and(|account| account.is_null())
    {
        return true;
    }
    if let Some(error) = value.get("error") {
        if matches!(
            error.get("code").and_then(|c| c.as_i64()),
            Some(-32000 | 401)
        ) {
            return true;
        }
        let msg = error.get("message").and_then(|m| m.as_str()).unwrap_or("");
        if msg.contains("no Codex credentials were found")
            || msg.contains("credentials are incomplete")
            || (msg.contains("re-run") && msg.contains("codex login"))
        {
            return true;
        }
    }
    value
        .get("result")
        .and_then(|r| r.as_str())
        .is_some_and(|text| {
            text.contains("no Codex credentials were found")
                || text.contains("credentials are incomplete")
                || (text.contains("re-run") && text.contains("codex login"))
        })
}

/// Mid-turn renewal thread for a running Codex turn.
pub struct CodexFresh {
    stop: Arc<AtomicBool>,
}

impl CodexFresh {
    pub fn start_for_seat(data_dir: &Path, every: Option<Duration>, seat: Option<SeatIds>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let data_dir = data_dir.to_path_buf();
        let every = every.unwrap_or(MID_TURN_EVERY);
        std::thread::Builder::new()
            .name("codex-renew".into())
            .spawn(move || {
                while !flag.load(Ordering::Relaxed) {
                    std::thread::sleep(every.min(Duration::from_secs(3600)));
                    if flag.load(Ordering::Relaxed) {
                        break;
                    }
                    if ensure_fresh(&data_dir) != FreshOutcome::SignInRequired
                        && let Some(seat) = &seat
                        && let Err(reason) = push_to_seat(
                            &seat.root,
                            &seat.home_in_root,
                            &seat.data_dir,
                            &seat.runtime,
                        )
                    {
                        wefton_foundation::eprintln_clean!(
                            "a renewed sign-in could not be pushed into the seat yet: {reason} / 更新後的登入尚無法推入座位：{reason}"
                        );
                    }
                }
            })
            .ok();
        Self { stop }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Drop for CodexFresh {
    fn drop(&mut self) {
        self.stop();
    }
}
