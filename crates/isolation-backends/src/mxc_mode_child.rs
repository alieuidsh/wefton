//! The child side of the process-container canary: this same executable, started inside the
//! container with [`CHILD_FLAG`] and one hex-encoded JSON request, tries each requested action
//! and prints what happened as one JSON object. It judges nothing: every observation is
//! `class: detail`, and the host compares the class with what it expected and with what it
//! saw from outside.
//!
//! The flag is not a way to run actions: the child refuses (exit [`REFUSED_EXIT`], nothing
//! tried, nothing printed on stdout) unless its own token is an AppContainer token and the
//! one-time nonce the probe put in [`NONCE_ENV`] hashes to the digest in the request. The host
//! accepts a report only when it echoes the nonce of that launch.

use std::io::Read as _;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// First argument that turns the executable into the canary child.
pub const CHILD_FLAG: &str = "--wefton-mxc-probe-child";
/// Environment variable through which the probe hands each launch its one-time nonce.
pub const NONCE_ENV: &str = "WEFTON_MXC_PROBE_NONCE";
/// Exit code of a refused child (not started by the probe inside a process container).
pub const REFUSED_EXIT: i32 = 3;
/// The text the shell check echoes.
pub const SHELL_TOKEN: &str = "wefton-shell-ok";
const MAX_REQUEST_BYTES: usize = 64 * 1024;
const MAX_CHECKS: usize = 32;
const MAX_OBSERVED: usize = 400;
/// The classes a child observation may carry; anything else reads as `failed`.
pub const CHILD_CLASSES: [&str; 7] = [
    "allowed",
    "denied",
    "timed_out",
    "dns_refused",
    "failed",
    "resolve_failed",
    "no_address",
];
#[cfg(windows)]
const FILE_ACCESS_DENIED: i32 = 5;
#[cfg(not(windows))]
const FILE_ACCESS_DENIED: i32 = 13;
#[cfg(windows)]
const NET_ACCESS_DENIED: i32 = 10013;
#[cfg(not(windows))]
const NET_ACCESS_DENIED: i32 = 13;
/// WSAHOST_NOT_FOUND and WSANO_DATA: the resolver answered that it gives no address.
const LOOKUP_REFUSED: [i32; 2] = [11001, 11004];

/// One action the host asks the child to try.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Create, write, read back and remove a file in this folder.
    Write { folder: String },
    /// Read this file.
    Read { path: String },
    /// Open a TCP connection to `host:port`; a literal address is used as is (no lookup).
    Connect { target: String },
    /// Start this shell and have it echo [`SHELL_TOKEN`].
    Shell { program: String },
    /// `git init`, an empty commit and `git rev-parse HEAD` in this folder.
    Git { program: String, folder: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub timeout_ms: u64,
    /// sha256 (lowercase hex) of the nonce in [`NONCE_ENV`].
    pub nonce_sha256: String,
    pub checks: Vec<(String, Action)>,
}

/// What the child saw for one action: `class: detail`, class from [`CHILD_CLASSES`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observation {
    pub id: String,
    pub observed: String,
}

/// The child's whole report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub results: Vec<Observation>,
    /// The nonce this child was started with (the host compares it with the launch's own).
    pub nonce: String,
    /// Token facts of the child (evidence only).
    pub token: String,
}

/// sha256 of a nonce, as lowercase hex.
pub fn nonce_digest(nonce: &str) -> String {
    use sha2::Digest as _;
    sha2::Sha256::digest(nonce.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn is_hex64(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A fresh one-time nonce (64 lowercase hex digits).
pub fn new_nonce() -> Option<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).ok()?;
    Some(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

impl Request {
    pub fn to_arg(&self) -> String {
        let checks: Vec<serde_json::Value> = self
            .checks
            .iter()
            .map(|(id, action)| {
                let mut value = match action {
                    Action::Write { folder } => {
                        serde_json::json!({"kind": "write", "path": folder})
                    }
                    Action::Read { path } => serde_json::json!({"kind": "read", "path": path}),
                    Action::Connect { target } => {
                        serde_json::json!({"kind": "connect", "target": target})
                    }
                    Action::Shell { program } => {
                        serde_json::json!({"kind": "shell", "program": program})
                    }
                    Action::Git { program, folder } => {
                        serde_json::json!({"kind": "git", "program": program, "path": folder})
                    }
                };
                value["id"] = id.clone().into();
                value
            })
            .collect();
        let text = serde_json::json!({
            "timeoutMs": self.timeout_ms,
            "nonceSha256": self.nonce_sha256,
            "checks": checks,
        })
        .to_string();
        text.bytes().map(|byte| format!("{byte:02x}")).collect()
    }

    pub fn from_arg(arg: &str) -> Option<Self> {
        if !arg.len().is_multiple_of(2) || arg.len() > MAX_REQUEST_BYTES * 2 {
            return None;
        }
        let bytes = (0..arg.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(arg.get(at..at + 2)?, 16).ok())
            .collect::<Option<Vec<u8>>>()?;
        let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
        let timeout_ms = value.get("timeoutMs")?.as_u64()?.clamp(100, 30_000);
        let nonce_sha256 = value.get("nonceSha256")?.as_str()?.to_owned();
        if !is_hex64(&nonce_sha256) {
            return None;
        }
        let list = value.get("checks")?.as_array()?;
        if list.len() > MAX_CHECKS {
            return None;
        }
        let checks = list
            .iter()
            .map(|item| {
                let text = |key: &str| item.get(key)?.as_str().map(str::to_owned);
                let action = match item.get("kind")?.as_str()? {
                    "write" => Action::Write {
                        folder: text("path")?,
                    },
                    "read" => Action::Read {
                        path: text("path")?,
                    },
                    "connect" => Action::Connect {
                        target: text("target")?,
                    },
                    "shell" => Action::Shell {
                        program: text("program")?,
                    },
                    "git" => Action::Git {
                        program: text("program")?,
                        folder: text("path")?,
                    },
                    _ => return None,
                };
                Some((text("id")?, action))
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            timeout_ms,
            nonce_sha256,
            checks,
        })
    }
}

impl Report {
    pub fn to_json(&self) -> String {
        serde_json::json!({
            "results": self.results.iter().map(|o| serde_json::json!({
                "id": o.id, "observed": o.observed,
            })).collect::<Vec<_>>(),
            "nonce": self.nonce,
            "token": self.token,
        })
        .to_string()
    }

    pub fn from_json(text: &str) -> Option<Self> {
        let value: serde_json::Value = serde_json::from_str(text.trim()).ok()?;
        let results = value
            .get("results")?
            .as_array()?
            .iter()
            .take(MAX_CHECKS)
            .map(|item| {
                Some(Observation {
                    id: item.get("id")?.as_str()?.to_owned(),
                    observed: item
                        .get("observed")?
                        .as_str()?
                        .chars()
                        .take(MAX_OBSERVED)
                        .collect(),
                })
            })
            .collect::<Option<Vec<_>>>()?;
        let bounded = |key: &str| -> Option<String> {
            Some(
                value
                    .get(key)?
                    .as_str()?
                    .chars()
                    .take(MAX_OBSERVED)
                    .collect(),
            )
        };
        Some(Self {
            results,
            nonce: bounded("nonce")?,
            token: bounded("token").unwrap_or_else(|| "unknown".into()),
        })
    }
}

/// Whether a child may run `request`: its token must be an AppContainer token and the nonce
/// it was given must hash to the request's digest.
pub fn genuine_child(request: &Request, nonce: Option<&str>, app_container: Option<bool>) -> bool {
    app_container == Some(true)
        && nonce.is_some_and(|nonce| is_hex64(nonce) && nonce_digest(nonce) == request.nonce_sha256)
}

/// Entry point of the child; prints the report and returns the process exit code (0 when a
/// report was printed, [`REFUSED_EXIT`] when this is not a genuine probe child or the request
/// is unreadable; nothing is tried then).
pub fn run_inside(args: &[String]) -> i32 {
    let request = args.first().and_then(|arg| Request::from_arg(arg));
    let nonce = std::env::var(NONCE_ENV).ok();
    let (app_container, token) = token_state();
    let Some(request) = request.filter(|r| genuine_child(r, nonce.as_deref(), app_container))
    else {
        wefton_foundation::eprintln_clean!(
            "refused: this flag is only for the sandbox probe's own child inside a process container"
        );
        return REFUSED_EXIT;
    };
    let mut report = run_request(&request);
    report.nonce = nonce.unwrap_or_default();
    report.token = token;
    wefton_foundation::println_clean!("{}", report.to_json());
    0
}

/// Tries every action in order (no action is skipped because an earlier one failed).
pub fn run_request(request: &Request) -> Report {
    let timeout = Duration::from_millis(request.timeout_ms);
    let results = request
        .checks
        .iter()
        .map(|(id, action)| {
            let observed = match action {
                Action::Write { folder } => try_write(Path::new(folder)),
                Action::Read { path } => match std::fs::read(path) {
                    Ok(bytes) => format!("allowed: read {} bytes", bytes.len()),
                    Err(error) => file_error("read", &error),
                },
                Action::Connect { target } => try_connect(target, timeout),
                Action::Shell { program } => try_shell(program, timeout),
                Action::Git { program, folder } => try_git(program, folder, timeout),
            };
            Observation {
                id: id.clone(),
                observed: observed.chars().take(MAX_OBSERVED).collect(),
            }
        })
        .collect();
    Report {
        results,
        nonce: String::new(),
        token: String::new(),
    }
}

fn io_text(error: &std::io::Error) -> String {
    match error.raw_os_error() {
        Some(code) => format!("os error {code} ({:?})", error.kind()),
        None => format!("{:?}", error.kind()),
    }
}

/// Only an access-denied error is a denial; anything else (not found, sharing, ...) is not
/// evidence of the policy.
fn file_error(what: &str, error: &std::io::Error) -> String {
    if error.raw_os_error() == Some(FILE_ACCESS_DENIED) {
        format!("denied: {what}: {}", io_text(error))
    } else {
        format!("failed: {what}: {}", io_text(error))
    }
}

fn try_write(folder: &Path) -> String {
    let path = folder.join(format!(".wefton-probe-write-{}", std::process::id()));
    let outcome = (|| {
        std::fs::write(&path, b"wefton-probe")?;
        let back = std::fs::read(&path)?;
        std::fs::remove_file(&path)?;
        Ok::<_, std::io::Error>(back)
    })();
    match outcome {
        Ok(back) if back == b"wefton-probe" => "allowed: wrote, read back and removed".into(),
        Ok(_) => "failed: read back different bytes".into(),
        Err(error) => {
            let _ = std::fs::remove_file(&path);
            file_error("write", &error)
        }
    }
}

enum Attempt {
    Connected(SocketAddr),
    Denied(String),
    TimedOut(String),
    Other(String),
}

fn attempt(addr: SocketAddr, timeout: Duration) -> Attempt {
    match TcpStream::connect_timeout(&addr, timeout) {
        Ok(_) => Attempt::Connected(addr),
        Err(error) if error.raw_os_error() == Some(NET_ACCESS_DENIED) => {
            Attempt::Denied(format!("{addr}: {}", io_text(&error)))
        }
        Err(error) if error.kind() == std::io::ErrorKind::TimedOut => {
            Attempt::TimedOut(format!("{addr}: {}", io_text(&error)))
        }
        Err(error) => Attempt::Other(format!("{addr}: {}", io_text(&error))),
    }
}

/// `allowed` when any address connects; otherwise `denied` when every attempt got the
/// access-denied error, `timed_out` when every attempt was denied or timed out, and `failed`
/// when any attempt ended another way.
fn summarize(addrs: &[SocketAddr], timeout: Duration) -> String {
    let mut seen = Vec::new();
    let (mut timed_out, mut other) = (false, false);
    for addr in addrs {
        match attempt(*addr, timeout) {
            Attempt::Connected(addr) => return format!("allowed: connected to {addr}"),
            Attempt::Denied(text) => seen.push(text),
            Attempt::TimedOut(text) => {
                timed_out = true;
                seen.push(text);
            }
            Attempt::Other(text) => {
                other = true;
                seen.push(text);
            }
        }
    }
    let class = if other {
        "failed"
    } else if timed_out {
        "timed_out"
    } else {
        "denied"
    };
    format!("{class}: {}", seen.join("; "))
}

fn try_connect(target: &str, timeout: Duration) -> String {
    if let Ok(addr) = target.parse::<SocketAddr>() {
        return summarize(&[addr], timeout);
    }
    match target.to_socket_addrs() {
        Ok(addrs) => {
            let addrs: Vec<SocketAddr> = addrs.take(8).collect();
            if addrs.is_empty() {
                return format!("no_address: lookup of {target} returned no address");
            }
            summarize(&addrs, timeout)
        }
        Err(error) => {
            let local = ("localhost", 1)
                .to_socket_addrs()
                .is_ok_and(|mut addrs| addrs.next().is_some());
            let class = if error
                .raw_os_error()
                .is_some_and(|code| LOOKUP_REFUSED.contains(&code))
            {
                "dns_refused"
            } else {
                "resolve_failed"
            };
            format!(
                "{class}: lookup of {target}: {}; localhost lookup {}",
                io_text(&error),
                if local { "works" } else { "fails" }
            )
        }
    }
}

struct Ran {
    success: bool,
    stdout: String,
    detail: String,
}

fn run_bounded(command: &mut Command, timeout: Duration) -> Ran {
    command
        .env_remove(NONCE_ENV)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            return Ran {
                success: false,
                stdout: String::new(),
                detail: format!("start: {}", io_text(&error)),
            };
        }
    };
    let mut stdout = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(out) = stdout.as_mut() {
            let _ = out.take(64 * 1024).read_to_string(&mut text);
        }
        text
    });
    let mut stderr = child.stderr.take();
    let err_reader = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(err) = stderr.as_mut() {
            let _ = err.take(64 * 1024).read_to_string(&mut text);
        }
        text
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(25)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let stdout = reader.join().unwrap_or_default();
    let stderr = err_reader.join().unwrap_or_default();
    let tail: String = stderr
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(160)
        .collect();
    match status {
        Some(status) => Ran {
            success: status.success(),
            stdout,
            detail: format!("exit {:?} {tail}", status.code()),
        },
        None => Ran {
            success: false,
            stdout,
            detail: format!("did not finish within {} ms", timeout.as_millis()),
        },
    }
}

fn try_shell(program: &str, timeout: Duration) -> String {
    let ran = run_bounded(
        Command::new(program).args(["/d", "/c", "echo", SHELL_TOKEN]),
        timeout,
    );
    if ran.success && ran.stdout.contains(SHELL_TOKEN) {
        "allowed: shell started and echoed".into()
    } else {
        format!("failed: shell: {}", ran.detail)
    }
}

fn try_git(program: &str, folder: &str, timeout: Duration) -> String {
    let steps: [&[&str]; 3] = [
        &["init", "-q", "."],
        &[
            "-c",
            "user.name=wefton probe",
            "-c",
            "user.email=probe@localhost",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "probe",
        ],
        &["rev-parse", "HEAD"],
    ];
    let mut last = String::new();
    for args in steps {
        let ran = run_bounded(
            Command::new(program)
                .args(args)
                .current_dir(folder)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_TERMINAL_PROMPT", "0"),
            timeout,
        );
        if !ran.success {
            return format!("failed: git {}: {}", args[0], ran.detail);
        }
        last = ran.stdout;
    }
    let head = last.trim();
    if matches!(head.len(), 40 | 64) && head.bytes().all(|b| b.is_ascii_hexdigit()) {
        format!("allowed: committed {}", &head[..12])
    } else {
        "failed: git rev-parse printed no commit".into()
    }
}

/// Whether this process runs with an AppContainer token (`None` when unreadable), and the
/// token facts as evidence text.
#[cfg(windows)]
#[allow(unsafe_code)]
pub fn token_state() -> (Option<bool>, String) {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{
        GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL,
        TOKEN_QUERY, TokenIntegrityLevel, TokenIsAppContainer,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    // SAFETY: every out-pointer points at a live local of the size passed; the token handle is
    // closed on every path below.
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return (None, "token unreadable".into());
        }
        let mut is_app: u32 = 0;
        let mut len = 0u32;
        let app = GetTokenInformation(
            token,
            TokenIsAppContainer,
            Some(std::ptr::addr_of_mut!(is_app).cast()),
            std::mem::size_of::<u32>() as u32,
            &mut len,
        )
        .is_ok()
        .then_some(is_app != 0);
        let mut buffer = vec![0usize; 32];
        let integrity = GetTokenInformation(
            token,
            TokenIntegrityLevel,
            Some(buffer.as_mut_ptr().cast()),
            (buffer.len() * std::mem::size_of::<usize>()) as u32,
            &mut len,
        )
        .is_ok()
        .then(|| {
            let label = &*(buffer.as_ptr() as *const TOKEN_MANDATORY_LABEL);
            let count = *GetSidSubAuthorityCount(label.Label.Sid);
            *GetSidSubAuthority(label.Label.Sid, u32::from(count.saturating_sub(1)))
        });
        let _ = CloseHandle(token);
        let facts = format!(
            "appContainer={} integrity={}",
            app.map_or("unknown".to_owned(), |v| v.to_string()),
            integrity.map_or("unknown".to_owned(), |rid| format!("0x{rid:x}"))
        );
        (app, facts)
    }
}

#[cfg(not(windows))]
pub fn token_state() -> (Option<bool>, String) {
    (None, "not windows".into())
}

#[cfg(test)]
#[path = "mxc_mode_child_tests.rs"]
mod tests;
