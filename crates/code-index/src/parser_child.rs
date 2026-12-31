//! Hardened isolated child parser execution and per-build streaming parser session.
//!
//! Containment guarantees on Linux:
//! - Minimal read-only mounts (`/usr`, `/lib`, `/lib64`, `/bin`, `/etc/ld.so.cache`, plus the
//!   single canonical parser executable at `/run/wefton-bin/parser`); NEVER `--ro-bind / /`.
//! - Clean environment (`--clearenv`), isolated namespaces (`--unshare-net`, `--unshare-pid`,
//!   `--unshare-ipc`, `--unshare-uts`, `--die-with-parent`).
//! - Virtual memory cap (`prlimit --as=<bytes>`).
//! - Fail-closed when required containment (`bwrap`/`prlimit`) is missing (`containment_unavailable`).
//! - Concurrent non-deadlocking stdin/stdout/stderr handling under a single per-file wall deadline.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use wefton_process::reap::Waited;

use serde_json::{Value, json};
use wefton_foundation::core_error::WeftonError;

mod launch;
use launch::ParserDeadline;

use crate::bounds::{IndexBounds, max_nesting_depth};
use crate::structure::{
    EdgeKind, ExtractedRef, ExtractedSymbol, ExtractionOutcome, StructureExtractor, SymbolKind,
};
use crate::ts_extractor::TreeSitterExtractor;

const MAX_CHILD_STDOUT_BYTES: u64 = 4 * 1024 * 1024;
const MAX_CHILD_STDERR_BYTES: u64 = 64 * 1024;
const MAX_CHILD_STDIN_BYTES: u64 = 2 * 1024 * 1024;

/// Isolated per-file parser child runner.
#[derive(Debug, Clone)]
pub struct ChildParserRunner {
    /// Executable invoked as the parser child (e.g. `wefton` with `--wefton-code-parse-child`).
    pub child_exe: PathBuf,
    /// Arguments passed to `child_exe`.
    pub child_args: Vec<String>,
    /// Whether to require Linux `bwrap --unshare-net` + `prlimit` containment (fails closed if missing).
    pub isolate_network: bool,
    pub per_file_timeout: Duration,
    pub child_mem_bytes: u64,
    pub max_nesting: usize,
    pub grammar_version: String,
}

impl ChildParserRunner {
    pub fn for_wefton_binary(wefton_exe: PathBuf, bounds: &IndexBounds) -> Self {
        Self {
            child_exe: wefton_exe,
            child_args: vec!["--wefton-code-parse-child".into()],
            isolate_network: cfg!(target_os = "linux"),
            per_file_timeout: Duration::from_millis(bounds.max_parser_file_ms),
            child_mem_bytes: bounds.max_parser_child_mem_bytes,
            max_nesting: bounds.max_parser_nesting,
            grammar_version: crate::schema::GRAMMAR_VERSION_V1.to_owned(),
        }
    }

    /// Parse one file inside an isolated child process with explicit containment binary paths
    /// and an optional tighter wall-clock deadline.
    pub fn parse_isolated_with_bins_and_deadline(
        &self,
        path: &str,
        content: &[u8],
        bwrap_path: &Path,
        prlimit_path: &Path,
        outer_deadline: Option<Instant>,
    ) -> ExtractionOutcome {
        let bins = (bwrap_path, prlimit_path);
        self.parse_with_clock(path, content, bins, outer_deadline, Instant::now)
    }

    /// Allow an integration fixture to charge time at the same post-spawn
    /// polls as the real runner, including when the stdin writer is blocked.
    #[doc(hidden)]
    pub fn parse_with_clock(
        &self,
        path: &str,
        content: &[u8],
        (bwrap_path, prlimit_path): (&Path, &Path),
        outer_deadline: Option<Instant>,
        mut clock: impl FnMut() -> Instant,
    ) -> ExtractionOutcome {
        let depth = max_nesting_depth(content);
        if depth > self.max_nesting {
            return ExtractionOutcome::ParserFailed {
                reason: format!("nesting_depth_exceeded:{depth}>{}", self.max_nesting),
            };
        }

        let payload = json!({
            "path": path,
            "max_nesting": self.max_nesting,
            "content": String::from_utf8_lossy(content),
        })
        .to_string();

        let Some(mut deadline) =
            ParserDeadline::new(clock(), self.per_file_timeout, outer_deadline)
        else {
            return ExtractionOutcome::ParserFailed {
                reason: "parser_timeout".into(),
            };
        };
        let cmd = match build_isolated_command(
            &wefton_isolation_backends::launch_table::Launch::parser_child(),
            &self.child_exe,
            &self.child_args,
            self.isolate_network,
            self.child_mem_bytes,
            bwrap_path,
            prlimit_path,
        ) {
            Ok(c) => c,
            Err(reason) => return ExtractionOutcome::ParserFailed { reason },
        };
        let mut child = match deadline.spawn(cmd, &mut clock) {
            Ok(c) => c,
            Err(reason) => return ExtractionOutcome::ParserFailed { reason },
        };

        // Drive stdin, stdout, and stderr concurrently so large payloads or chatty children never deadlock.
        let stdin_handle = child.take_stdin().map(|mut stdin| {
            let bytes = payload.into_bytes();
            std::thread::spawn(move || {
                let _ = stdin.write_all(&bytes);
                let _ = stdin.flush();
            })
        });
        let stdout_handle = child.take_stdout().map(|out| {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = out.take(MAX_CHILD_STDOUT_BYTES).read_to_end(&mut buf);
                buf
            })
        });
        let stderr_handle = child.take_stderr().map(|err| {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = err.take(MAX_CHILD_STDERR_BYTES).read_to_end(&mut buf);
                buf
            })
        });

        let status = loop {
            match wefton_process::reap::try_wait_group(
                &mut child,
                wefton_process::reap::GROUP_END_LIMIT,
            ) {
                Ok(Some(reaped)) => match reaped.group.unproven() {
                    None => break Ok(reaped.status),
                    Some(left) => break Err(format!("child_cleanup_unconfirmed:{left}")),
                },
                Ok(None) => {
                    if clock() >= deadline.end {
                        stop_parser(&mut child);
                        break Err("parser_timeout".into());
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(e) => {
                    stop_parser(&mut child);
                    break Err(format!("child_wait_failed:{e}"));
                }
            }
        };

        if let Some(h) = stdin_handle {
            let _ = h.join();
        }
        let stdout = stdout_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        let stderr = stderr_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_default();

        let status = match status {
            Ok(st) => st,
            Err(reason) => return ExtractionOutcome::ParserFailed { reason },
        };
        if !status.success() {
            if self.isolate_network
                && (stderr.starts_with(b"bwrap:") || stderr.starts_with(b"prlimit:"))
            {
                return ExtractionOutcome::ParserFailed {
                    reason: "containment_unavailable:launcher_failed".into(),
                };
            }
            return ExtractionOutcome::ParserFailed {
                reason: format!("child_exit_{}", status.code().unwrap_or(-1)),
            };
        }
        decode_parse_child_response(&stdout)
    }

    /// Parse one file inside an isolated child process with explicit containment binary paths.
    #[cfg(target_os = "linux")]
    pub fn parse_isolated_with_bins(
        &self,
        path: &str,
        content: &[u8],
        bwrap_path: &Path,
        prlimit_path: &Path,
    ) -> ExtractionOutcome {
        self.parse_isolated_with_bins_and_deadline(path, content, bwrap_path, prlimit_path, None)
    }

    /// Parse one file inside an isolated child process using the default system containment paths.
    pub fn parse_isolated(&self, path: &str, content: &[u8]) -> ExtractionOutcome {
        self.extract_with_deadline(path, content, None)
    }
}

impl StructureExtractor for ChildParserRunner {
    fn grammar_version(&self) -> &str {
        &self.grammar_version
    }

    fn extract(&self, path: &str, content: &[u8]) -> ExtractionOutcome {
        self.parse_isolated(path, content)
    }

    fn extract_with_deadline(
        &self,
        path: &str,
        content: &[u8],
        deadline: Option<Instant>,
    ) -> ExtractionOutcome {
        self.parse_isolated_with_bins_and_deadline(
            path,
            content,
            Path::new("/usr/bin/bwrap"),
            Path::new("/usr/bin/prlimit"),
            deadline,
        )
    }
}

// A launcher can fork before setting up --die-with-parent. Stop the
// registered group before joining readers of inherited pipes.
fn stop_parser(child: &mut Waited) {
    #[cfg(target_os = "linux")]
    wefton_process::kill_tree::kill_tree(Some(child), true);
    #[cfg(not(target_os = "linux"))]
    let _ = child.kill();
    let _ = wefton_process::reap::wait_group(child, wefton_process::reap::GROUP_END_LIMIT);
}

struct ActiveBatchChild {
    child: Waited,
    requests: mpsc::Sender<Vec<u8>>,
    responses: mpsc::Receiver<Result<Vec<u8>, &'static str>>,
}

// The first exchange carries no source. Its acknowledgement distinguishes a
// launcher that exited before exec from a parser crash on the very first file.
const READY_REQUEST: &[u8] = b"{\"op\":\"ready\"}\n";
const READY_RESPONSE: &[u8] = b"{\"status\":\"ready\"}\n";

impl ActiveBatchChild {
    fn exchange(&self, payload: Vec<u8>, deadline: Instant) -> Result<Vec<u8>, &'static str> {
        self.requests
            .send(payload)
            .map_err(|_| "child_write_failed")?;
        self.responses
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|e| match e {
                mpsc::RecvTimeoutError::Timeout => "parser_timeout",
                mpsc::RecvTimeoutError::Disconnected => "child_unexpected_eof",
            })?
    }

    fn shutdown(mut self) {
        drop(self.requests);
        stop_parser(&mut self.child);
    }
}

/// Non-resident per-build isolated parser session (`wefton --wefton-code-parse-child --batch`).
///
/// Spawns one minimally-mounted `bwrap --unshare-net` + `prlimit` child per one-shot build,
/// streams file requests over NDJSON pipes with a strict per-file 2 s timeout, restarts the child
/// cleanly if any file times out or crashes, and strictly kills + reaps the child on `Drop`.
pub struct IsolatedParserSession {
    child_exe: PathBuf,
    isolate_network: bool,
    per_file_timeout: Duration,
    child_mem_bytes: u64,
    max_nesting: usize,
    grammar_version: String,
    active: Mutex<Option<ActiveBatchChild>>,
}

impl IsolatedParserSession {
    pub fn for_wefton_binary(wefton_exe: PathBuf, bounds: &IndexBounds) -> Self {
        Self {
            child_exe: wefton_exe,
            isolate_network: cfg!(target_os = "linux"),
            per_file_timeout: Duration::from_millis(bounds.max_parser_file_ms),
            child_mem_bytes: bounds.max_parser_child_mem_bytes,
            max_nesting: bounds.max_parser_nesting,
            grammar_version: crate::schema::GRAMMAR_VERSION_V1.to_owned(),
            active: Mutex::new(None),
        }
    }

    /// Fail closed before starting a production build or live structural parse if required Linux
    /// containment binaries (`bwrap` / `prlimit`) are unavailable.
    pub fn ensure_containment_available(&self) -> Result<(), WeftonError> {
        #[cfg(target_os = "linux")]
        if self.isolate_network {
            use crate::bilingual_error;
            use wefton_foundation::core_error::ErrorCode;

            if !Path::new("/usr/bin/bwrap").is_file() {
                return Err(bilingual_error(
                    ErrorCode::Unsupported,
                    "containment_unavailable",
                    "parser sandbox unavailable: /usr/bin/bwrap is missing",
                    "解析器沙箱不可用：缺少 /usr/bin/bwrap",
                ));
            }
            if self.child_mem_bytes > 0 && !Path::new("/usr/bin/prlimit").is_file() {
                return Err(bilingual_error(
                    ErrorCode::Unsupported,
                    "containment_unavailable",
                    "parser sandbox unavailable: /usr/bin/prlimit is missing",
                    "解析器沙箱不可用：缺少 /usr/bin/prlimit",
                ));
            }
        }
        Ok(())
    }

    /// Return the OS PID of the currently spawned batch parser child, if active.
    pub fn child_pid(&self) -> Option<u32> {
        self.active
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|a| a.child.id_for_words()))
    }

    fn spawn_batch_child(&self, deadline: &mut ParserDeadline) -> Result<ActiveBatchChild, String> {
        let args = vec!["--wefton-code-parse-child".into(), "--batch".into()];
        let cmd = build_isolated_command(
            &wefton_isolation_backends::launch_table::Launch::parser_child(),
            &self.child_exe,
            &args,
            self.isolate_network,
            self.child_mem_bytes,
            Path::new("/usr/bin/bwrap"),
            Path::new("/usr/bin/prlimit"),
        )?;
        let mut child = deadline.spawn(cmd, Instant::now)?;
        let mut stdin = child
            .take_stdin()
            .ok_or_else(|| "child_stdin_missing".to_owned())?;
        let stdout = child
            .take_stdout()
            .ok_or_else(|| "child_stdout_missing".to_owned())?;
        if let Some(stderr) = child.take_stderr() {
            std::thread::spawn(move || {
                let mut sink = Vec::new();
                let _ = stderr.take(MAX_CHILD_STDERR_BYTES).read_to_end(&mut sink);
            });
        }
        let (req_tx, req_rx) = mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            while let Ok(bytes) = req_rx.recv() {
                if stdin.write_all(&bytes).is_err() || stdin.flush().is_err() {
                    break;
                }
            }
        });
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut line = Vec::new();
                let res = (&mut reader)
                    .take(MAX_CHILD_STDOUT_BYTES + 1)
                    .read_until(b'\n', &mut line);
                match res {
                    Ok(0) | Err(_) => {
                        let _ = tx.send(Err("child_unexpected_eof"));
                        break;
                    }
                    Ok(_) if line.len() as u64 > MAX_CHILD_STDOUT_BYTES => {
                        let _ = tx.send(Err("child_response_too_large"));
                        break;
                    }
                    Ok(_) if tx.send(Ok(line)).is_err() => break,
                    Ok(_) => {}
                }
            }
        });
        let active = ActiveBatchChild {
            child,
            requests: req_tx,
            responses: rx,
        };
        match active.exchange(READY_REQUEST.to_vec(), deadline.end) {
            Ok(line) if line == READY_RESPONSE => Ok(active),
            failed => {
                active.shutdown();
                match failed {
                    Err("parser_timeout") => Err("parser_timeout".into()),
                    _ => Err("containment_unavailable:parser_not_ready".into()),
                }
            }
        }
    }
}

impl Drop for IsolatedParserSession {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.active.lock()
            && let Some(active) = guard.take()
        {
            active.shutdown();
        }
    }
}

impl StructureExtractor for IsolatedParserSession {
    fn grammar_version(&self) -> &str {
        &self.grammar_version
    }

    fn extract(&self, path: &str, content: &[u8]) -> ExtractionOutcome {
        self.extract_with_deadline(path, content, None)
    }

    fn extract_with_deadline(
        &self,
        path: &str,
        content: &[u8],
        outer: Option<Instant>,
    ) -> ExtractionOutcome {
        if TreeSitterExtractor::detect_language(path).is_none() {
            return ExtractionOutcome::UnsupportedLanguage;
        }
        let Some(mut deadline) = ParserDeadline::new(Instant::now(), self.per_file_timeout, outer)
        else {
            return ExtractionOutcome::ParserFailed {
                reason: "parser_timeout".into(),
            };
        };
        let depth = max_nesting_depth(content);
        if depth > self.max_nesting {
            return ExtractionOutcome::ParserFailed {
                reason: format!("nesting_depth_exceeded:{depth}>{}", self.max_nesting),
            };
        }
        let mut guard = match self.active.lock() {
            Ok(g) => g,
            Err(_) => {
                return ExtractionOutcome::ParserFailed {
                    reason: "parser_session_poisoned".into(),
                };
            }
        };
        if guard.is_none() {
            match self.spawn_batch_child(&mut deadline) {
                Ok(child) => *guard = Some(child),
                Err(reason) => return ExtractionOutcome::ParserFailed { reason },
            }
        }
        let mut payload = json!({
            "path": path,
            "max_nesting": self.max_nesting,
            "content": String::from_utf8_lossy(content),
        })
        .to_string()
        .into_bytes();
        payload.push(b'\n');
        let active = guard.as_mut().expect("child present");
        match active.exchange(payload, deadline.end) {
            Ok(line) => decode_parse_child_response(&line),
            Err(reason) => {
                if let Some(dead) = guard.take() {
                    dead.shutdown();
                }
                ExtractionOutcome::ParserFailed {
                    reason: reason.into(),
                }
            }
        }
    }
}

/// A parser child command with its sandbox seal: on Linux with network
/// isolation the command is a scope-wrapped bubblewrap start carrying the
/// product syscall filter; the caller keeps the whole value alive until
/// the spawn. Other paths carry a direct command and no filter.
struct IsolatedParserCommand {
    command: Command,
    // Held, never read: the sealed filter must stay lent until the spawn.
    #[allow(dead_code)]
    sealed: Option<wefton_isolation_backends::sealed_command::SealedCommand>,
}

fn build_isolated_command(
    launch: &wefton_isolation_backends::launch_table::Launch,
    child_exe: &Path,
    child_args: &[String],
    isolate_network: bool,
    child_mem_bytes: u64,
    bwrap_path: &Path,
    prlimit_path: &Path,
) -> Result<IsolatedParserCommand, String> {
    #[cfg(target_os = "linux")]
    {
        if isolate_network {
            if !bwrap_path.is_file() {
                return Err(format!(
                    "containment_unavailable:missing_bwrap:{}",
                    bwrap_path.display()
                ));
            }
            if child_mem_bytes > 0 && !prlimit_path.is_file() {
                return Err(format!(
                    "containment_unavailable:missing_prlimit:{}",
                    prlimit_path.display()
                ));
            }
            let mut cmd =
                wefton_isolation_backends::sealed_command::SealedCommand::bwrap(bwrap_path, false);
            cmd.args(wefton_contracts::sandbox_role::sandbox_system());
            if Path::new("/etc/ld.so.cache").is_file() {
                cmd.args(["--ro-bind", "/etc/ld.so.cache", "/etc/ld.so.cache"]);
            }
            cmd.args([
                "--chdir",
                "/tmp",
                "--clearenv",
                "--setenv",
                "PATH",
                "/usr/bin:/bin",
                "--setenv",
                "HOME",
                "/tmp",
                "--setenv",
                "TMPDIR",
                "/tmp",
            ]);
            // Bind an external parser binary (such as `target/debug/wefton`) read-only at a fixed path
            // without exposing `/home`, `<data>`, or any repository directory.
            let guest_exe: PathBuf = if child_exe.is_absolute()
                && !child_exe.starts_with("/usr")
                && !child_exe.starts_with("/bin")
            {
                let canon = child_exe.canonicalize().map_err(|e| {
                    format!("containment_unavailable:child_exe_canonicalize_failed:{e}")
                })?;
                cmd.args(["--tmpfs", "/run/wefton-bin", "--ro-bind"])
                    .arg(&canon)
                    .args(["/run/wefton-bin/parser", "--remount-ro", "/run/wefton-bin"]);
                PathBuf::from("/run/wefton-bin/parser")
            } else {
                child_exe.to_path_buf()
            };
            cmd.arg("--");
            if child_mem_bytes > 0 {
                cmd.arg(prlimit_path)
                    .arg(format!("--as={child_mem_bytes}"))
                    .arg("--");
            }
            cmd.arg(guest_exe).args(child_args);
            launch
                .admit(&cmd.get_args().collect::<Vec<_>>())
                .map_err(|_| "containment_unavailable:launch_table_refused".to_owned())?;
            // The parser is a sandbox start like any other: it runs in a
            // scope with the fixed small helper budget and the product
            // syscall filter No scope or no filter, no
            // parser. The seal runs after the launch list, which reads
            // the bubblewrap arguments, not the scope prefix. The prlimit
            // address-space cap stays as a second, tighter bound.
            let scope = wefton_isolation_backends::bwrap_launch::Scope::detect(
                wefton_isolation_backends::bwrap_launch::ScopeLimits::probe(),
                std::time::Duration::from_secs(30),
            )
            .map_err(|error| format!("containment_unavailable:scope_unavailable:{error}"))?;
            if !cmd.is_sealed() {
                return Err("containment_unavailable:filter_unavailable".to_owned());
            }
            let command = scope.wrap_sealed_command(&cmd);
            return Ok(IsolatedParserCommand {
                command,
                sealed: Some(cmd),
            });
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (
        launch,
        isolate_network,
        child_mem_bytes,
        bwrap_path,
        prlimit_path,
    );

    let mut cmd = Command::new(child_exe);
    cmd.args(child_args);
    Ok(IsolatedParserCommand {
        command: cmd,
        sealed: None,
    })
}

/// Entry point executed inside the isolated single-shot parser child (`wefton --wefton-code-parse-child`).
pub fn run_parse_child_stdio(extractor: &dyn StructureExtractor) -> i32 {
    let mut raw = Vec::new();
    if io::stdin()
        .take(MAX_CHILD_STDIN_BYTES)
        .read_to_end(&mut raw)
        .is_err()
    {
        return 2;
    }
    let Some(out) = handle_parse_request_bytes(&raw, extractor) else {
        return 2;
    };
    if io::stdout().write_all(out.to_string().as_bytes()).is_err() {
        return 1;
    }
    0
}

/// Entry point executed inside the per-build streaming parser child (`wefton --wefton-code-parse-child --batch`).
pub fn run_parse_child_batch_stdio(extractor: &dyn StructureExtractor) -> i32 {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = BufReader::new(stdin.lock());
    let mut writer = stdout.lock();
    let mut line = Vec::new();
    loop {
        line.clear();
        match (&mut reader)
            .take(MAX_CHILD_STDIN_BYTES + 1)
            .read_until(b'\n', &mut line)
        {
            Ok(0) => return 0,
            Ok(_) if line == READY_REQUEST => {
                if writer.write_all(READY_RESPONSE).is_err() || writer.flush().is_err() {
                    return 1;
                }
            }
            Ok(_) => {
                if line.len() as u64 > MAX_CHILD_STDIN_BYTES {
                    let resp = json!({"status": "parser_failed", "reason": "request_too_large"});
                    let bad = writeln!(writer, "{resp}").is_err() || writer.flush().is_err();
                    if bad || !line.ends_with(b"\n") {
                        return 1;
                    }
                    continue;
                }
                let resp = handle_parse_request_bytes(&line, extractor).unwrap_or_else(
                    || json!({"status": "parser_failed", "reason": "invalid_request"}),
                );
                if writeln!(writer, "{resp}").is_err() || writer.flush().is_err() {
                    return 1;
                }
            }
            Err(_) => return 1,
        }
    }
}

fn handle_parse_request_bytes(raw: &[u8], extractor: &dyn StructureExtractor) -> Option<Value> {
    let req = serde_json::from_slice::<Value>(raw).ok()?;
    let path = req.get("path").and_then(Value::as_str)?;
    let content = req.get("content").and_then(Value::as_str)?;
    let max_nesting = req
        .get("max_nesting")
        .and_then(Value::as_u64)
        .unwrap_or(512) as usize;
    let depth = max_nesting_depth(content.as_bytes());
    let outcome = if depth > max_nesting {
        ExtractionOutcome::ParserFailed {
            reason: format!("nesting_depth_exceeded:{depth}>{max_nesting}"),
        }
    } else {
        extractor.extract(path, content.as_bytes())
    };
    Some(encode_parse_child_response(&outcome))
}

fn encode_parse_child_response(outcome: &ExtractionOutcome) -> Value {
    match outcome {
        ExtractionOutcome::UnsupportedLanguage => json!({"status": "unsupported_language"}),
        ExtractionOutcome::ParserFailed { reason } => {
            json!({"status": "parser_failed", "reason": reason})
        }
        ExtractionOutcome::Extracted {
            language,
            symbols,
            refs,
            has_error,
        } => json!({
            "status": "extracted",
            "language": language,
            "has_error": has_error,
            "symbols": symbols.iter().map(|s| json!({
                "name": s.name,
                "qualified_name": s.qualified_name,
                "kind": s.kind.as_str(),
                "scope": s.scope,
                "line": s.line,
                "end_line": s.end_line,
                "col": s.col,
            })).collect::<Vec<_>>(),
            "refs": refs.iter().map(|r| json!({
                "name": r.name,
                "kind": r.kind.as_str(),
                "scope": r.scope,
                "caller_qualified_name": r.caller_qualified_name,
                "line": r.line,
                "col": r.col,
            })).collect::<Vec<_>>(),
        }),
    }
}

fn decode_parse_child_response(bytes: &[u8]) -> ExtractionOutcome {
    let Ok(val) = serde_json::from_slice::<Value>(bytes) else {
        return ExtractionOutcome::ParserFailed {
            reason: "child_invalid_json".into(),
        };
    };
    match val.get("status").and_then(Value::as_str) {
        Some("unsupported_language") => ExtractionOutcome::UnsupportedLanguage,
        Some("parser_failed") => ExtractionOutcome::ParserFailed {
            reason: val
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("parser_failed")
                .to_owned(),
        },
        Some("extracted") => {
            let str_f =
                |obj: &Value, k: &str| obj.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
            let u32_f =
                |obj: &Value, k: &str| obj.get(k).and_then(Value::as_u64).unwrap_or(1) as u32;
            let language = str_f(&val, "language");
            let mut symbols = Vec::new();
            if let Some(arr) = val.get("symbols").and_then(Value::as_array) {
                for s in arr {
                    let Some(kind) = s
                        .get("kind")
                        .and_then(Value::as_str)
                        .and_then(SymbolKind::parse)
                    else {
                        continue;
                    };
                    symbols.push(ExtractedSymbol {
                        name: str_f(s, "name"),
                        qualified_name: str_f(s, "qualified_name"),
                        kind,
                        scope: str_f(s, "scope"),
                        line: u32_f(s, "line"),
                        end_line: u32_f(s, "end_line"),
                        col: u32_f(s, "col"),
                    });
                }
            }
            let mut refs = Vec::new();
            if let Some(arr) = val.get("refs").and_then(Value::as_array) {
                for r in arr {
                    refs.push(ExtractedRef {
                        name: str_f(r, "name"),
                        kind: r
                            .get("kind")
                            .and_then(Value::as_str)
                            .and_then(EdgeKind::parse)
                            .unwrap_or(EdgeKind::Call),
                        scope: str_f(r, "scope"),
                        caller_qualified_name: r
                            .get("caller_qualified_name")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        line: u32_f(r, "line"),
                        col: u32_f(r, "col"),
                    });
                }
            }
            ExtractionOutcome::Extracted {
                language,
                symbols,
                refs,
                has_error: val
                    .get("has_error")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            }
        }
        _ => ExtractionOutcome::ParserFailed {
            reason: "child_unknown_status".into(),
        },
    }
}

// The batch fixture needs executable Unix scripts and Linux process groups.
#[cfg(all(test, target_os = "linux"))]
#[path = "parser_child_tests.rs"]
mod tests;

#[cfg(all(test, windows))]
mod tests {
    crate::bwrap_skip::skip!(real_iso_batch_session_timeout_and_stdout_cap);
}
