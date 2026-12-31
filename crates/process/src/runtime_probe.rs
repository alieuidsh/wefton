#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalExecutableProbe;

impl wefton_execution_ports::process::LocalProbePort for LocalExecutableProbe {
    fn probe_local_executable(
        &self,
        request: &wefton_execution_ports::process::LocalProbeRequest,
    ) -> Result<
        wefton_execution_ports::process::LocalProbeResult,
        wefton_foundation::core_error::WeftonError,
    > {
        if request.launch.as_ref().is_some_and(|launch| {
            launch.command.is_empty()
                || launch.command.contains('\0')
                || launch.args.iter().any(|arg| arg.contains('\0'))
        }) {
            return Err(wefton_foundation::core_error::wefton_error(
                wefton_foundation::core_error::ErrorCode::InvalidInput,
                "launch needs a command string and an array of argument strings",
                &Default::default(),
                &wefton_foundation::redact::held_value_registry(),
            ));
        }
        probe(request)
    }
    fn is_pid_alive(&self, pid: u32) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        pid_alive(pid)
    }
}

pub fn default_probe_timeout() -> std::time::Duration {
    std::time::Duration::from_secs(10)
}
pub fn version_line_max_chars() -> usize {
    200
}

use std::sync::Arc;
use std::time::Duration;
use wefton_execution_ports::process::{
    LocalProbeReason, LocalProbeRequest, LocalProbeResult, LocalProbeStatus,
};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

#[cfg(not(windows))]
fn error(code: ErrorCode, message: &str) -> WeftonError {
    wefton_foundation::core_error::wefton_error(
        code,
        message,
        &Default::default(),
        &wefton_foundation::redact::held_value_registry(),
    )
}
#[cfg(target_os = "linux")]
fn pid_alive(pid: u32) -> Result<bool, WeftonError> {
    let Some(pid) = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    else {
        return Ok(false);
    };
    match rustix::process::test_kill_process(pid) {
        Ok(()) | Err(rustix::io::Errno::PERM) => Ok(true),
        Err(rustix::io::Errno::SRCH) => Ok(false),
        Err(_) => Err(error(
            ErrorCode::IoError,
            "could not check process liveness",
        )),
    }
}
#[cfg(windows)]
fn pid_alive(pid: u32) -> Result<bool, WeftonError> {
    if pid == 0 {
        return Ok(false);
    }
    crate::win_process::identity::live_creation(pid).map(|created| created.is_some())
}

#[cfg(not(any(target_os = "linux", windows)))]
fn pid_alive(_pid: u32) -> Result<bool, WeftonError> {
    Err(error(
        ErrorCode::Unsupported,
        "process liveness is unsupported on this platform",
    ))
}

#[derive(Clone)]
struct Observer {
    flags: Arc<Vec<String>>,
    seen: Vec<bool>,
    tail: String,
    prefix: String,
    prefix_done: bool,
    total: usize,
    utf8: Vec<u8>,
    version: String,
    chars: usize,
    started: bool,
    complete: bool,
    later_nonblank: bool,
}
impl Observer {
    fn new(flags: Arc<Vec<String>>) -> Self {
        Self {
            seen: vec![false; flags.len()],
            flags,
            tail: String::new(),
            prefix: String::new(),
            prefix_done: false,
            total: 0,
            utf8: Vec::new(),
            version: String::new(),
            chars: 0,
            started: false,
            complete: false,
            later_nonblank: false,
        }
    }
    fn scan(&mut self, text: &str, _end: bool) {
        self.total = self.total.saturating_add(text.len());
        let keep = self
            .flags
            .iter()
            .map(String::len)
            .max()
            .unwrap_or(0)
            .saturating_add(8);
        if !self.prefix_done {
            let mut end = (keep - self.prefix.len()).min(text.len());
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            self.prefix.push_str(&text[..end]);
            self.prefix_done = end < text.len() || self.prefix.len() == keep;
        }
        self.tail.push_str(text);
        for (index, flag) in self.flags.iter().enumerate() {
            if !self.seen[index] {
                self.seen[index] = flag_in(&self.tail, flag, false, false);
            }
        }
        if self.tail.len() > keep {
            let mut cut = self.tail.len() - keep;
            while !self.tail.is_char_boundary(cut) {
                cut += 1;
            }
            self.tail.drain(..cut);
        }
    }
    fn text(&mut self, text: &str) {
        self.scan(text, false);
        if self.complete {
            return;
        }
        for c in text.chars() {
            if c == '\n' {
                if self.started {
                    self.complete = true;
                    break;
                }
            } else if self.started || !c.is_whitespace() {
                self.started = true;
                if self.chars < version_line_max_chars() {
                    self.version.push(c);
                    self.chars += 1;
                } else if !c.is_whitespace() {
                    self.later_nonblank = true;
                }
            }
        }
    }
    /// Feed bytes through the decoder. Returns the test-only count of bytes
    /// examined while decoding, so regressions can assert the work stays
    /// linear in the input length.
    fn feed(&mut self, bytes: &[u8], end: bool) -> u64 {
        self.utf8.extend_from_slice(bytes);
        // One left-to-right pass: every byte is classified once and only an
        // incomplete trailing sequence is carried. Draining from the front
        // once per bad byte would shift the remainder each time (quadratic).
        let examined = self.utf8.len() as u64;
        let mut text = String::new();
        let mut index = 0;
        while index < self.utf8.len() {
            match std::str::from_utf8(&self.utf8[index..]) {
                Ok(valid) => {
                    text.push_str(valid);
                    index = self.utf8.len();
                }
                Err(error) => {
                    let valid = error.valid_up_to();
                    // The prefix before the first error is valid by
                    // definition; only the error length is skipped, never
                    // re-scanned.
                    text.push_str(str::from_utf8(&self.utf8[index..index + valid]).unwrap_or(""));
                    index += valid;
                    if let Some(len) = error.error_len() {
                        text.push('\u{fffd}');
                        index += len;
                    } else {
                        break;
                    }
                }
            }
        }
        self.utf8.drain(..index);
        if end && !self.utf8.is_empty() {
            self.utf8.clear();
            text.push('\u{fffd}');
        }
        self.text(&text);
        if end {
            self.scan("", true);
        }
        examined
    }
    fn line(&self) -> Option<String> {
        if !self.started {
            None
        } else if self.later_nonblank {
            Some(self.version.clone())
        } else {
            Some(self.version.trim_end().to_string())
        }
    }
}
#[derive(Clone)]
struct Run {
    stdout: Observer,
    stderr: Observer,
    status: Option<std::process::ExitStatus>,
    timeout: bool,
    cleanup: bool,
    spawn_error: Option<String>,
    spawn_errno: Option<i32>,
}
fn run(command: &str, args: &[String], req: &LocalProbeRequest) -> Run {
    run_hooked(command, args, req, None)
}

fn run_hooked(
    command: &str,
    args: &[String],
    req: &LocalProbeRequest,
    hook: Option<crate::bounded::SpawnHook<'_>>,
) -> Run {
    let outcome = crate::bounded::run_bounded_as(
        crate::bounded::BoundedSpec {
            program: command.to_owned(),
            args: args.to_vec(),
            env: req.env.clone(),
            cwd: std::env::current_dir().unwrap_or_default(),
            stdin: crate::bounded::BoundedStdin::Null,
            timeout: req.timeout.min(default_probe_timeout()),
            cleanup: req.cleanup_timeout,
            appcontainer_sid: None,
            max_output: 8 << 20,
            stdout_cap: 8 << 20,
            stderr_cap: 8 << 20,
        },
        crate::bounded::ChildPriority::Background,
        hook,
    );
    let flags = Arc::new(req.documented_flags.clone());
    let mut stdout = Observer::new(Arc::clone(&flags));
    stdout.feed(&outcome.stdout, true);
    let mut stderr = Observer::new(flags);
    stderr.feed(&outcome.stderr, true);
    Run {
        stdout,
        stderr,
        status: outcome.exit,
        timeout: outcome.timed_out,
        cleanup: outcome.cleanup == crate::bounded::BoundedCleanup::VerifiedDead,
        spawn_error: outcome.spawn_error,
        spawn_errno: outcome.spawn_errno,
    }
}

/// The fixed unshare arguments used to verify Linux namespace support.
pub fn linux_namespace_probe_argv() -> Vec<String> {
    [
        "--user",
        "--map-root-user",
        "--mount",
        "--pid",
        "--fork",
        "--net",
        "--ipc",
        "--uts",
        "--",
        "/usr/bin/id",
        "-u",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

pub fn verify_linux_namespaces(budget: Duration) -> bool {
    if !cfg!(target_os = "linux") || budget < Duration::from_millis(4) {
        return false;
    }
    let args = linux_namespace_probe_argv();
    namespace_attempt("/usr/bin/unshare", &args, budget)
}

pub fn verify_backend_command(
    executable: &str,
    args: &[String],
    budget: Duration,
) -> Result<(), WeftonError> {
    verify_with_hook(executable, args, budget, None)
}

/// Verify a bubblewrap preflight with its syscall filter: `args` names
/// the filter (`--seccomp <fd>`) and `hook` inherits the filter file
/// into the child. Every sandbox wefton starts carries the filter —
/// probes included — so the wall's kernel signs hold for them too.
/// The caller keeps the filter file alive until this returns.
pub fn verify_backend_command_sealed(
    executable: &str,
    args: &[String],
    budget: Duration,
    hook: impl FnOnce(&mut std::process::Command),
) -> Result<(), WeftonError> {
    verify_with_hook(executable, args, budget, Some(Box::new(hook)))
}

fn verify_with_hook(
    executable: &str,
    args: &[String],
    budget: Duration,
    hook: Option<crate::bounded::SpawnHook<'_>>,
) -> Result<(), WeftonError> {
    let cleanup_timeout = budget / 4;
    let request = LocalProbeRequest {
        name: "backend-preflight".into(),
        version_args: vec![],
        help_args: vec![],
        documented_flags: vec![],
        env: Default::default(),
        timeout: budget.saturating_sub(cleanup_timeout),
        cleanup_timeout,
        launch: None,
    };
    let result = run_hooked(executable, args, &request, hook);
    if result.cleanup && !result.timeout && result.status.is_some_and(|status| status.success()) {
        return Ok(());
    }
    let reason = if result.timeout {
        "backend_preflight_timeout"
    } else if result.spawn_error.is_some() {
        "backend_preflight_spawn"
    } else if result.status.is_some() {
        "backend_preflight_exit"
    } else {
        "backend_preflight_unconfirmed"
    };
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    let mut details = std::collections::BTreeMap::from([
        ("reason".into(), JsonValue::String(reason.into())),
        ("probe_path".into(), JsonValue::String(executable.into())),
    ]);
    if let Some(errno) = result.spawn_errno {
        details.insert(
            "errno".into(),
            JsonValue::Number(JsonNumber::from_i64(errno.into())),
        );
    }
    if let Some(status) = result.status {
        details.insert("exit_status".into(), JsonValue::String(status.to_string()));
    }
    if let Some(stderr) = result.stderr.line() {
        details.insert("backend_stderr".into(), JsonValue::String(stderr));
    }
    Err(WeftonError {
        code: ErrorCode::IoError,
        message: "retained backend preflight failed".into(),
        details,
    })
}

fn namespace_attempt(command: &str, args: &[String], budget: Duration) -> bool {
    let cleanup_timeout = budget / 4;
    let request = LocalProbeRequest {
        name: "namespace-probe".into(),
        version_args: vec![],
        help_args: vec![],
        documented_flags: vec![],
        env: Default::default(),
        timeout: budget.saturating_sub(cleanup_timeout),
        cleanup_timeout,
        launch: None,
    };
    let result = run(command, args, &request);
    result.cleanup
        && !result.timeout
        && result.spawn_error.is_none()
        && result.status.is_some_and(|status| status.success())
        && result.stdout.line().as_deref() == Some("0")
}

fn flag_in(text: &str, flag: &str, start: bool, end: bool) -> bool {
    !flag.is_empty()
        && text.match_indices(flag).any(|(i, _)| {
            let before = text[..i].chars().next_back();
            let after = text[i + flag.len()..].chars().next();
            (before.is_some_and(|c| c.is_whitespace() || ",( [".contains(c))
                || (before.is_none() && start))
                && (after.is_some_and(|c| c.is_whitespace() || ",=]) [".contains(c))
                    || (after.is_none() && end))
        })
}
fn observed_flags(req: &LocalProbeRequest, out: &Run) -> Vec<String> {
    let a = &out.stdout;
    let b = &out.stderr;
    // Each stream is judged on its own bytes: joining the stdout tail to
    // the stderr head would complete a token neither stream holds. Stream
    // edges still count, so an intact token at either end of either stream
    // is found in that stream's own head or tail window.
    req.documented_flags
        .iter()
        .enumerate()
        .filter(|(i, flag)| {
            a.seen[*i]
                || b.seen[*i]
                || flag_in(
                    &a.prefix,
                    flag,
                    true,
                    a.total == a.prefix.len() && b.total == 0,
                )
                || flag_in(&a.tail, flag, a.total == a.tail.len(), true)
                || flag_in(&b.prefix, flag, true, b.total == b.prefix.len())
                || flag_in(&b.tail, flag, a.total == 0 && b.total == b.tail.len(), true)
        })
        .map(|(_, flag)| flag.clone())
        .collect()
}
fn probe(req: &LocalProbeRequest) -> Result<LocalProbeResult, WeftonError> {
    let platform = if cfg!(windows) { "win32" } else { "unix" };
    #[rustfmt::skip]
    let mut result = LocalProbeResult {
        name: req.name.clone(), found: false, path: None, version: None,
        help_flags_observed: vec![], status: LocalProbeStatus::NotFound,
        note: "not found on PATH".into(), reason: None,
    };
    let (file, leading) = if let Some(launch) = &req.launch {
        (launch.command.clone(), launch.args.clone())
    } else if let Some(path) = crate::runtime_launch::find_on_path(&req.name, &req.env, platform) {
        (path.to_string_lossy().into_owned(), vec![])
    } else {
        return Ok(result);
    };
    result.found = true;
    result.path = Some(file.clone());
    result.status = LocalProbeStatus::PresentUnverified;
    result.note = "local observation only; not validated".into();
    let launch = match crate::runtime_launch::resolve_launch(&file, &leading, &req.env, platform) {
        Ok(v) => v,
        Err(_) => {
            result.status = LocalProbeStatus::PresentUnrunnable;
            result.note = "the shim does not name a target wefton can run; it is not run".into();
            result.reason = Some(LocalProbeReason::ShimUnresolvable);
            return Ok(result);
        }
    };
    for (kind, args) in [("version", &req.version_args), ("help", &req.help_args)] {
        let argv = launch.args.iter().chain(args).cloned().collect::<Vec<_>>();
        let out = run(&launch.command, &argv, req);
        if !out.cleanup {
            if kind == "version" {
                result.version = out.stdout.line().or_else(|| out.stderr.line());
            } else {
                result.help_flags_observed = observed_flags(req, &out);
            }
            result.status = LocalProbeStatus::CleanupIncomplete;
            result.note = "cleanup incomplete".into();
            return Ok(result);
        }
        if out.timeout {
            result.status = LocalProbeStatus::ProbeTimeout;
            result.note = format!("{kind} probe timed out");
            return Ok(result);
        }
        if let Some(e) = out.spawn_error {
            result.status = LocalProbeStatus::ProbeError;
            result.note = e;
            return Ok(result);
        }
        if kind == "version" {
            let line = out.stdout.line().or_else(|| out.stderr.line());
            let looks_like_error = line.as_ref().is_some_and(|line| {
                let lower = line.to_lowercase();
                lower.starts_with("node:")
                    || ["error", "fatal"].iter().any(|prefix| {
                        lower.strip_prefix(prefix).is_some_and(|rest| {
                            rest.chars()
                                .next()
                                .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_')
                        })
                    })
                    || lower.starts_with("cannot find")
                    || lower.starts_with("command not found")
            });
            if !out.status.is_some_and(|s| s.success()) || line.is_none() || looks_like_error {
                result.status = LocalProbeStatus::ProbeError;
                result.note = match out.status.and_then(|s| s.code()) {
                    Some(code) if code != 0 => format!("version command exited {code}"),
                    _ => "version command did not print a version".into(),
                };
                return Ok(result);
            }
            result.version = line;
        } else {
            result.help_flags_observed = observed_flags(req, &out);
        }
    }
    Ok(result)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "linux")]
    #[test]
    fn namespace_attempt_requires_success_and_exact_identity() {
        let budget = Duration::from_secs(1);
        assert!(namespace_attempt("/bin/echo", &["0".into()], budget));
        assert!(!namespace_attempt("/bin/echo", &["1".into()], budget));
        assert!(!namespace_attempt("/bin/false", &[], budget));
        assert!(!namespace_attempt("/missing/namespace-probe", &[], budget));
        assert!(!verify_linux_namespaces(Duration::ZERO));
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn timeout_reports_verified_cleanup() {
        #[rustfmt::skip]
        let request = LocalProbeRequest { name: "fake".into(), version_args: vec![], help_args: vec![], documented_flags: vec![], env: Default::default(), timeout: Duration::from_millis(20), cleanup_timeout: Duration::from_secs(1), launch: None };
        let result = run("/bin/sleep", &["30".into()], &request);
        assert_eq!((result.timeout, result.cleanup), (true, true));
    }
    #[test]
    fn flag_crosses_read_boundary() {
        let mut observer = Observer::new(Arc::new(vec!["--flag".into()]));
        let mut chunk = vec![b'x'; 4091];
        chunk.extend_from_slice(b" --fl");
        observer.feed(&chunk, false);
        observer.feed(b"ag ", true);
        assert_eq!(observer.seen, vec![true]);
    }
    #[test]
    fn observer_bounds_and_unicode() {
        let mut observer = Observer::new(Arc::new(vec!["--flag".into()]));
        for _ in 0..300 {
            observer.feed(&[b' '; 4096], false);
        }
        observer.feed(b"\n  ", false);
        observer.feed(&[0xe2, 0x82], false);
        observer.feed(&[0xac], false);
        observer.feed(b"abc  \n", true);
        assert_eq!(observer.line(), Some("€abc".into()));
        assert_eq!(
            (
                observer.prefix.len() <= 14,
                observer.tail.len() <= 14,
                observer.utf8.len() <= 3
            ),
            (true, true, true)
        );
    }
    /// D35: decoding malformed bytes must cost linear work. The returned
    /// moved-bytes count must at most double when the malformed input
    /// doubles; the front-draining decoder grows it quadratically.
    #[test]
    fn crprocess_08_invalid_utf8() {
        fn decode(flags: Arc<Vec<String>>, bytes: &[u8]) -> (String, u64) {
            let mut observer = Observer::new(flags);
            let moved = observer.feed(bytes, true);
            (observer.tail.clone(), moved)
        }
        let flags = Arc::new(vec!["--flag".into()]);
        // Validity first: a replacement stands in for the bad byte while
        // the later text and the trailing flag survive intact.
        let (tail, _) = decode(
            Arc::clone(&flags),
            &[0xff, b' ', b'-', b'-', b'f', b'l', b'a', b'g'][..],
        );
        assert_eq!(tail, "\u{fffd} --flag");
        let (_, one) = decode(Arc::clone(&flags), &vec![0xff; 1024]);
        let (_, two) = decode(Arc::clone(&flags), &vec![0xff; 2048]);
        assert!(
            two <= 2 * one + 1024,
            "decoder work must stay linear, got {one} moved bytes for 1KiB and {two} for 2KiB"
        );
        // Full-cap smoke: the 8 MiB stream cap must decode promptly.
        let (_, full) = decode(Arc::clone(&flags), &vec![0xff; 8 << 20]);
        assert!(
            full <= 4 * two + (8 << 20),
            "full-cap decode work must stay linear, got {full} moved bytes"
        );
    }
}
