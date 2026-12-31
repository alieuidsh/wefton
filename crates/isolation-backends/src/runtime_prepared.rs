//! Prepared self-unpacked runtime payloads.
//!
//! Grok and Copilot unpack a few hundred megabytes on first start (Grok
//! into `$HOME/.grok/runtime/<hash>`, Copilot into
//! `$XDG_CACHE_HOME/copilot/pkg` or `$HOME/.cache/copilot/pkg`). Wefton
//! prepares that payload once per version in its own data folder and
//! bind-mounts it read-only into every turn sandbox, so ten agents do
//! not make ten copies and no agent can change what the next agent runs.
//!
//! The prepare itself runs in wefton's own throwaway sandbox (empty home,
//! no network, no agent code or input), never inside an agent's turn
//! sandbox. The payload is verified against the program's own SHA256SUMS
//! where there is one (Grok); Copilot ships no checksums, so its
//! `.extraction-complete` marker gates acceptance and a tree digest is
//! recorded.
//!
//! The reason the guest paths are what they are:
//! - `GROK_HOME` moves config, logs and auth, but NOT `runtime/`: the
//!   runtime always lands in `$HOME/.grok/runtime/<hash>`. No variable
//!   moves it.
//! - `COPILOT_HOME` moves config and logs, but NOT the cache. The cache
//!   follows `XDG_CACHE_HOME` (unset in the sandbox) or `$HOME/.cache`.
//! - Copilot crashes without `HOME` (`uv_os_homedir ENOENT`), so the
//!   sandbox sets `HOME` to the agent state dir for Copilot.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use wefton_execution_ports::linux_launch_inputs::{LinuxBind, LinuxMountAccess};

/// How a prepare run makes the program unpack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Trigger {
    /// Run argv, feed one `initialize`, read the first answer line, close
    /// stdin (of the ACP server the start record names) and wait for exit. An answered `initialize` means the
    /// startup unpack finished.
    InitializeThenExit { request: &'static str },
    /// Run argv to exit with stdin closed (the program unpacks even for
    /// `--version`).
    RunToExit { argv: &'static [&'static str] },
}

/// How the unpacked payload is found and verified.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Payload {
    /// `$HOME/.grok/runtime/<hash>/`: the single subdir carrying the
    /// program's own `SHA256SUMS`.
    GrokRuntime,
    /// `$HOME/.cache/copilot/pkg/`: accepted on the program's own
    /// `.extraction-complete` marker; a tree digest is recorded.
    CopilotPkg,
}

struct Spec {
    runtime: &'static str,
    trigger: Trigger,
    payload: Payload,
}

const GROK_INITIALIZE: &str = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":1,\"clientCapabilities\":{\"fs\":{\"readTextFile\":true},\"terminal\":true},\"clientInfo\":{\"name\":\"wefton-prepare\",\"version\":\"1\"}}}\n";

const SPECS: &[Spec] = &[
    Spec {
        runtime: "xai.grok",
        trigger: Trigger::InitializeThenExit {
            request: GROK_INITIALIZE,
        },
        payload: Payload::GrokRuntime,
    },
    Spec {
        runtime: "github.copilot",
        trigger: Trigger::RunToExit {
            argv: &["--version"],
        },
        payload: Payload::CopilotPkg,
    },
];

fn spec(runtime: &str) -> Option<&'static Spec> {
    SPECS.iter().find(|spec| spec.runtime == runtime)
}

/// Upper bound for one prepared payload (the real ones are ~400 MB).
const MAX_PAYLOAD_BYTES: u64 = 2_000_000_000;
/// Upper bound for one prepare run (unpack plus verify plus copy).
const PREPARE_TIMEOUT: Duration = Duration::from_secs(240);
/// A prepare lock older than this is a crashed holder.
const LOCK_STALE_AFTER: Duration = Duration::from_secs(900);

/// Marker schema: markers without this schema (rounds 1-3 did not
/// preserve nanosecond mtimes) are not trusted and the version prepares again.
const MARKER_SCHEMA: &str = "4";

/// A prepared payload ready to be bind-mounted read-only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prepared {
    /// Host path of the stored payload (the bind source).
    pub source: PathBuf,
    /// Guest path under the sandbox home (the bind destination suffix).
    pub guest_suffix: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrepareOutcome {
    Ready(Prepared),
    /// The binary unpacks nothing (fixtures, older programs): no bind.
    Empty,
    /// The runtime has no self-unpacked payload: no bind.
    NotApplicable,
    /// Preparing failed this many times in a row: the runtime starts
    /// without the prepared folder. The cause travels with the
    /// outcome and stays in the store's failures file.
    Degraded {
        failures: u32,
        reason: &'static str,
        detail: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrepareError {
    pub reason: &'static str,
    pub detail: String,
}

impl PrepareError {
    fn failed(detail: impl Into<String>) -> Self {
        Self {
            reason: "runtime_prepare_failed",
            detail: detail.into(),
        }
    }
}

impl std::fmt::Display for PrepareError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.reason, self.detail)
    }
}

impl std::error::Error for PrepareError {}

fn store_dir(data_dir: &Path, runtime: &str, version: &str) -> PathBuf {
    data_dir
        .join("prepared-runtimes")
        .join(runtime)
        .join(version)
}

/// One path segment, never empty, never `.` or `..`, never a separator.
fn valid_segment(segment: &str) -> bool {
    !segment.is_empty() && segment != "." && segment != ".." && !segment.contains(['/', '\\', '\0'])
}

/// Whether a bind carries a prepared payload: read-only, sourced at
/// `<data root>/prepared-runtimes/<runtime>/<version>/payload`. The one
/// read-only-store check and the mount maker share this predicate, so a
/// bind the maker builds always passes the check and nothing else does.
pub fn prepared_store_bind(data_root: &Path, bind: &LinuxBind) -> bool {
    if !matches!(bind.access, LinuxMountAccess::ReadOnly) {
        return false;
    }
    let Ok(relative) = bind.source.strip_prefix(data_root) else {
        return false;
    };
    let mut parts = relative.components();
    let first = parts.next().and_then(|part| part.as_os_str().to_str());
    let runtime = parts.next().and_then(|part| part.as_os_str().to_str());
    let version = parts.next().and_then(|part| part.as_os_str().to_str());
    let last = parts.next().and_then(|part| part.as_os_str().to_str());
    first == Some("prepared-runtimes")
        && runtime.is_some_and(valid_segment)
        && version.is_some_and(valid_segment)
        && last == Some("payload")
        && parts.next().is_none()
}

/// A verified prepared payload: read-only store bind whose marker names
/// a non-empty `verified` field (`sha256sums:…` or `tree:…`).
pub fn verified_prepared_payload_bind(data_root: &Path, bind: &LinuxBind) -> bool {
    if !prepared_store_bind(data_root, bind) {
        return false;
    }
    let Some(store) = bind.source.parent() else {
        return false;
    };
    read_marker(store)
        .and_then(|marker| marker.get("verified").cloned())
        .is_some_and(|verified| !verified.is_empty())
}

fn read_marker(store: &Path) -> Option<BTreeMap<String, String>> {
    let bytes = std::fs::read(store.join("marker.json")).ok()?;
    let value: BTreeMap<String, serde_json::Value> = serde_json::from_slice(&bytes).ok()?;
    value
        .into_iter()
        .map(|(key, value)| Some((key, value.as_str()?.to_owned())))
        .collect()
}

/// Ensure the payload for one runtime version exists in the data dir.
/// Locked per version, so ten agents prepare once; re-prepares when the
/// binary identity changed under a kept version string. `binary_identity`
/// is the binary's sha256 (never its path); `bwrap` is the verified
/// wrapper the trigger runs under. A failure writes no marker, so the
/// next start tries again; after [`DEGRADED_AFTER_FAILURES`] failures
/// in a row the runtime starts without the prepared folder instead of
/// failing the launch.
pub fn ensure_prepared(
    data_dir: &Path,
    runtime: &str,
    version: &str,
    binary_identity: &str,
    binary: &Path,
    bwrap: &Path,
) -> Result<PrepareOutcome, PrepareError> {
    let spec = match spec(runtime) {
        Some(spec) => spec,
        None => return Ok(PrepareOutcome::NotApplicable),
    };
    if !valid_segment(version) {
        return Err(PrepareError::failed(
            "refused version for the prepared store",
        ));
    }
    let store = store_dir(data_dir, runtime, version);
    let _lock = StoreLock::acquire(&store)?;
    if let Some(marker) = read_marker(&store)
        && marker.get("schema").map(String::as_str) == Some(MARKER_SCHEMA)
        && marker.get("runtime").map(String::as_str) == Some(runtime)
        && marker.get("version").map(String::as_str) == Some(version)
        && marker.get("binary_identity").map(String::as_str) == Some(binary_identity)
    {
        if marker.get("empty").map(String::as_str) == Some("true") {
            return Ok(PrepareOutcome::Empty);
        }
        if let Some(suffix) = marker.get("guest_suffix") {
            let source = store.join("payload");
            if !suffix.is_empty() && source.is_dir() {
                return Ok(PrepareOutcome::Ready(Prepared {
                    source,
                    guest_suffix: PathBuf::from(suffix),
                }));
            }
        }
    }
    match prepare(
        spec,
        data_dir,
        &store,
        runtime,
        version,
        binary_identity,
        binary,
        bwrap,
    ) {
        Ok(outcome) => {
            clear_failures(&store);
            Ok(outcome)
        }
        Err(error) => {
            let failures = note_failure(&store, &error);
            if failures >= DEGRADED_AFTER_FAILURES {
                Ok(PrepareOutcome::Degraded {
                    failures,
                    reason: error.reason,
                    detail: error.detail,
                })
            } else {
                Err(error)
            }
        }
    }
}

/// Consecutive prepare failures after which the runtime starts
/// without the prepared folder instead of failing the launch.
const DEGRADED_AFTER_FAILURES: u32 = 3;

fn read_failures(store: &Path) -> u32 {
    let bytes = std::fs::read(store.join("failures.json")).unwrap_or_default();
    let value: BTreeMap<String, serde_json::Value> =
        serde_json::from_slice(&bytes).unwrap_or_default();
    value
        .get("failures")
        .and_then(serde_json::Value::as_u64)
        .and_then(|count| u32::try_from(count).ok())
        .unwrap_or(0)
}

/// Record one more consecutive failure with its cause. A success
/// clears the file, so the count is always "in a row".
fn note_failure(store: &Path, error: &PrepareError) -> u32 {
    let failures = read_failures(store).saturating_add(1);
    let mut record = BTreeMap::new();
    record.insert("failures".to_string(), serde_json::Value::from(failures));
    record.insert(
        "reason".to_string(),
        serde_json::Value::String(error.reason.to_string()),
    );
    record.insert(
        "detail".to_string(),
        serde_json::Value::String(error.detail.clone()),
    );
    record.insert(
        "failed_at_unix".to_string(),
        serde_json::Value::String(unix_now().to_string()),
    );
    if let Ok(bytes) = serde_json::to_vec(&record) {
        let tmp = store.join(format!("failures-{}.tmp", std::process::id()));
        if std::fs::write(&tmp, &bytes).is_ok() {
            let _ = std::fs::rename(&tmp, store.join("failures.json"));
        }
    }
    failures
}

fn clear_failures(store: &Path) {
    let _ = std::fs::remove_file(store.join("failures.json"));
}

/// A lock directory: `mkdir` is atomic, so at most one prepare runs per
/// version. Stale locks (a crashed holder) are broken by age.
struct StoreLock {
    dir: PathBuf,
}

impl StoreLock {
    fn acquire(store: &Path) -> Result<Self, PrepareError> {
        std::fs::create_dir_all(store)
            .map_err(|err| PrepareError::failed(format!("prepared store: {err}")))?;
        let dir = store.join("lock");
        let end = SystemTime::now() + PREPARE_TIMEOUT + Duration::from_secs(60);
        loop {
            match std::fs::create_dir(&dir) {
                Ok(()) => {
                    let holder = format!(
                        "{{\"pid\":{},\"started\":{}}}",
                        std::process::id(),
                        unix_now()
                    );
                    let _ = std::fs::write(dir.join("holder.json"), holder);
                    return Ok(Self { dir });
                }
                Err(_) => {
                    if lock_is_stale(&dir) {
                        let _ = std::fs::remove_dir_all(&dir);
                        continue;
                    }
                    if SystemTime::now() >= end {
                        return Err(PrepareError::failed(
                            "another prepare holds the lock past its bound",
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }
            }
        }
    }
}

impl Drop for StoreLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn lock_is_stale(dir: &Path) -> bool {
    let bytes = std::fs::read(dir.join("holder.json")).unwrap_or_default();
    let value: BTreeMap<String, serde_json::Value> =
        serde_json::from_slice(&bytes).unwrap_or_default();
    let started = value.get("started").and_then(serde_json::Value::as_u64);
    started.is_some_and(|started| {
        UNIX_EPOCH + Duration::from_secs(started) + LOCK_STALE_AFTER < SystemTime::now()
    })
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|age| age.as_secs())
        .unwrap_or(0)
}

fn cleanup_stale_staging(store: &Path) {
    let Ok(entries) = std::fs::read_dir(store) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("prep-")
            || name.starts_with("payload.tmp-")
            || name.starts_with("payload.old-")
        {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// The lock needs the data folder, hence the eighth argument.
#[allow(clippy::too_many_arguments)]
fn prepare(
    spec: &Spec,
    data_dir: &Path,
    store: &Path,
    runtime: &str,
    version: &str,
    binary_identity: &str,
    binary: &Path,
    bwrap: &Path,
) -> Result<PrepareOutcome, PrepareError> {
    // The trigger starts the installed program, so it runs under the
    // install's shared lock (from the one door), like the turn or the
    // probe that needs it; an uninstall, fetch or remove waits it out
    // instead of pulling the install away mid-unpack.
    let install = wefton_host_state::run_locks::install_for_digest(binary_identity)
        .or_else(|| {
            // A fixture passes an opaque identity: hash the binary
            // itself, the same file the verified identity names in
            // production (read at most 256 MiB, then give up).
            let file = std::fs::File::open(binary).ok()?;
            let digest =
                crate::file_digest::sha256_of(&file, &mut |read| read > 256 * 1024 * 1024).ok()?;
            wefton_host_state::run_locks::install_for_digest(&digest)
        })
        .ok_or_else(|| PrepareError::failed("unverified binary"))?;
    let guard = crate::run_lease_sync::start_installed(&crate::run_lease_sync::InstalledStart {
        data_dir: data_dir.to_path_buf(),
        runtime: runtime.to_owned(),
        install,
    })
    .map_err(|error| match error {
        wefton_host_state::run_locks::TakeError::Busy => {
            PrepareError::failed("install is in use; the prepare runs again next start")
        }
        _ => PrepareError::failed("install lock failed"),
    })?;
    cleanup_stale_staging(store);
    let scratch = ScratchDirs::create_in(store)?;
    run_trigger(spec, binary, bwrap, &scratch, &guard)?;
    let found = match spec.payload {
        Payload::GrokRuntime => discover_grok(&scratch.home)?,
        Payload::CopilotPkg => discover_copilot(&scratch.home)?,
    };
    let Some(found) = found else {
        write_marker(
            store,
            runtime,
            version,
            binary_identity,
            None,
            "the binary unpacked no payload",
        )?;
        return Ok(PrepareOutcome::Empty);
    };
    let verified = match spec.payload {
        Payload::GrokRuntime => verify_grok(&found)?,
        Payload::CopilotPkg => verify_copilot(&found)?,
    };
    let source = install_payload(&found.path, store)?;
    write_marker(
        store,
        runtime,
        version,
        binary_identity,
        Some(&MarkerReady {
            guest_suffix: found.guest_suffix.to_string_lossy().into_owned(),
            verified,
        }),
        "",
    )?;
    Ok(PrepareOutcome::Ready(Prepared {
        source,
        guest_suffix: found.guest_suffix,
    }))
}

struct ScratchDirs {
    home: PathBuf,
    work: PathBuf,
    root: PathBuf,
}

impl ScratchDirs {
    fn create_in(store: &Path) -> Result<Self, PrepareError> {
        let mut random = [0u8; 8];
        getrandom::fill(&mut random)
            .map_err(|err| PrepareError::failed(format!("random: {err}")))?;
        let root = store.join(format!(
            "prep-{}-{}",
            std::process::id(),
            u64::from_ne_bytes(random)
        ));
        let home = root.join("home");
        let work = root.join("work");
        std::fs::create_dir_all(&home)
            .and_then(|_| std::fs::create_dir_all(&work))
            .map_err(|err| PrepareError::failed(format!("scratch dirs: {err}")))?;
        Ok(Self { home, work, root })
    }
}

impl Drop for ScratchDirs {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// How much of the trigger's stderr lands in the error text.
const STDERR_TAIL_BYTES: usize = 4096;
/// Lines scanned for the initialize answer before giving up.
const ANSWER_LINES: usize = 1024;
/// Grace after stdin close for the orderly stop before killing.
const ORDERLY_STOP_GRACE: Duration = Duration::from_secs(15);

/// Run the trigger in a throwaway sandbox through the one reviewed
/// builder: empty home, no network, a clean environment, the binary
/// read-only and inherited on purpose. No agent code or input. Ready
/// needs a complete successful start: exit status 0, or (for the
/// initialize trigger) our own orderly stop after the full first
/// answer was read before stdin closed. Anything else fails with its
/// cause and the version prepares again next start.
fn run_trigger(
    spec: &Spec,
    binary: &Path,
    bwrap: &Path,
    scratch: &ScratchDirs,
    guard: &crate::run_lease_sync::StartGuard,
) -> Result<(), PrepareError> {
    let server = wefton_contracts::runtime_start::acp_argv(spec.runtime);
    let server: Vec<&str> = server.iter().map(String::as_str).collect();
    let argv: &[&str] = match spec.trigger {
        Trigger::InitializeThenExit { .. } => &server,
        Trigger::RunToExit { argv } => argv,
    };
    // The preparation is a sandbox start like any other: it runs in
    // a scope with the fixed small helper budget, never bare. No
    // scope, no preparation; the probe then asks without a payload.
    let scope = crate::bwrap_launch::Scope::detect(
        crate::bwrap_launch::ScopeLimits::probe(),
        Duration::from_secs(30),
    )
    .map_err(|err| PrepareError::failed(format!("prepare scope: {err}")))?;
    let mut scoped = crate::reviewed_sandbox::command_scoped(
        &crate::reviewed_sandbox::ReviewedLaunch {
            bwrap,
            binary,
            guest_exe: "/opt/tool",
            argv,
            env: &[],
            home_src: Some(&scratch.home),
            home_guest: "/home/u",
            work_src: Some(&scratch.work),
            chdir: "/work",
            payload: None,
            networked: false,
        },
        &scope,
        guard,
    )
    .map_err(|err| PrepareError::failed(format!("prepare sandbox: {err}")))?;
    // The wrapped command carries only the scope's own variables
    // (the user bus address); bwrap carries its environment into the
    // sandbox only through --setenv, so no host secret reaches the
    // child, and the scope address stays (clearing it would break the
    // user scope the preparation runs in).
    scoped
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // No filter, no preparation: the trigger never starts bare.
    if !scoped.is_sealed() {
        return Err(PrepareError::failed(
            "prepare sandbox: the syscall filter is unavailable".to_string(),
        ));
    }
    // The one scoped start: the seal stays alive in `scoped` until
    // the trigger dialogue below returns, and the inherited
    // descriptor closes once the child holds its own copy.
    // Qualified: this sealed start returns a Waited, not a bare child.
    let mut child = crate::reviewed_sandbox::ScopedReviewedCommand::spawn(&mut scoped)
        .map_err(|err| PrepareError::failed(format!("prepare sandbox: {err}")))?;
    // Stderr is kept for the error text (bounded, scrubbed), read on
    // its own thread so a chatty binary never blocks on a full pipe.
    let stderr = child.take_stderr().map(|stderr| {
        std::thread::spawn(move || {
            let mut tail = Vec::new();
            let mut chunk = [0u8; 8192];
            let mut stderr = stderr;
            use std::io::Read;
            while let Ok(read) = stderr.read(&mut chunk) {
                if read == 0 {
                    break;
                }
                tail.extend_from_slice(&chunk[..read]);
                let overflow = tail.len().saturating_sub(STDERR_TAIL_BYTES);
                tail.drain(..overflow);
            }
            tail
        })
    });
    let outcome = match spec.trigger {
        Trigger::InitializeThenExit { request } => run_initialize_trigger(&mut child, request),
        Trigger::RunToExit { .. } => run_to_exit_trigger(&mut child),
    };
    let tail = stderr
        .and_then(|thread| thread.join().ok())
        .map(|bytes| scrub_tail(&bytes))
        .filter(|tail| !tail.is_empty());
    match outcome {
        Ok(()) => Ok(()),
        Err(mut error) => {
            if let Some(tail) = tail {
                error.detail.push_str("; stderr: ");
                error.detail.push_str(&tail);
            }
            Err(error)
        }
    }
}

/// Scrub a stderr tail for the error text: lossy UTF-8, secrets out.
fn scrub_tail(bytes: &[u8]) -> String {
    wefton_foundation::redact::scrub_secrets(
        &String::from_utf8_lossy(bytes),
        &wefton_foundation::redact::held_value_registry(),
    )
    .trim()
    .to_owned()
}

/// End the trigger child and reap it: every error return below goes
/// through here, so the install's shared guard (held by the caller)
/// never drops while the child still runs.
fn stop_trigger(child: &mut wefton_process::reap::Waited) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Feed one `initialize`, read the full first answer BEFORE stdin
/// closes, then close stdin and stop orderly: an answered initialize
/// proves the startup unpack finished. Ready when the answer arrived
/// and the child then exited with status 0 or was stopped orderly
/// after the grace below.
fn run_initialize_trigger(
    child: &mut wefton_process::reap::Waited,
    request: &str,
) -> Result<(), PrepareError> {
    use std::io::{BufRead, Write};
    let mut stdin = match child.take_stdin() {
        Some(stdin) => stdin,
        None => {
            stop_trigger(child);
            return Err(PrepareError::failed("prepare sandbox lost its stdin pipe"));
        }
    };
    if let Err(err) = stdin.write_all(request.as_bytes()) {
        stop_trigger(child);
        return Err(PrepareError::failed(format!("prepare stdin: {err}")));
    }
    if let Err(err) = stdin.flush() {
        stop_trigger(child);
        return Err(PrepareError::failed(format!("prepare stdin: {err}")));
    }
    // The answer to initialize is read BEFORE stdin closes: closing
    // first can exit the child before the unpack finishes. Lines that
    // are not the answer (notifications) pass by, bounded. The read
    // runs on its own thread with a bound: a silent child must never
    // hold the store lock forever.
    let stdout = match child.take_stdout() {
        Some(stdout) => stdout,
        None => {
            stop_trigger(child);
            return Err(PrepareError::failed("prepare sandbox lost its stdout pipe"));
        }
    };
    let (answer_tx, answer_rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut lines = std::io::BufReader::new(stdout).lines();
        for _ in 0..ANSWER_LINES {
            let line = match lines.next() {
                Some(Ok(line)) => line,
                _ => break,
            };
            if is_initialize_answer(&line) {
                let _ = answer_tx.send(true);
                return;
            }
        }
        let _ = answer_tx.send(false);
    });
    match answer_rx.recv_timeout(PREPARE_TIMEOUT) {
        Ok(true) => {}
        Ok(false) => {
            stop_trigger(child);
            let _ = reader.join();
            return Err(PrepareError::failed(
                "prepare run ended without an initialize answer",
            ));
        }
        Err(_) => {
            stop_trigger(child);
            let _ = reader.join();
            return Err(PrepareError::failed("prepare run past its bound"));
        }
    }
    drop(stdin);
    let _ = reader.join();
    // Our own orderly stop after the full first answer: stdin EOF
    // lets the agent exit itself; past the grace it is killed. Either
    // way the unpack the answer proved stays.
    let end = SystemTime::now() + ORDERLY_STOP_GRACE;
    loop {
        match child.try_wait() {
            // It left by itself: only a clean exit proves a finished start.
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => {
                return Err(PrepareError::failed(format!(
                    "prepare run exited with status {status}"
                )));
            }
            Ok(None) if SystemTime::now() < end => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Ok(None) => {
                stop_trigger(child);
                return Ok(());
            }
            Err(err) => {
                stop_trigger(child);
                return Err(PrepareError::failed(format!("prepare wait: {err}")));
            }
        }
    }
}

/// Whether one stdout line is the full first answer: the JSON-RPC
/// response to our initialize request (id 1).
fn is_initialize_answer(line: &str) -> bool {
    let line = line.trim();
    if line.is_empty() || !line.starts_with('{') {
        return false;
    }
    serde_json::from_str::<serde_json::Value>(line).is_ok_and(|value| {
        value.get("id").and_then(serde_json::Value::as_u64) == Some(1)
            && value.get("result").is_some()
    })
}

/// Run argv to exit with stdin closed. Ready needs exit status 0.
fn run_to_exit_trigger(child: &mut wefton_process::reap::Waited) -> Result<(), PrepareError> {
    drop(child.take_stdin());
    // Drain stdout on its own thread: a chatty binary must never block
    // on a full pipe while the parent waits for its exit.
    let drainer = child
        .take_stdout()
        .map(|stdout| std::thread::spawn(move || drain(stdout)));
    let end = SystemTime::now() + PREPARE_TIMEOUT;
    let outcome = loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if status.success() {
                    break Ok(());
                }
                break Err(PrepareError::failed(format!(
                    "prepare run exited with status {status}"
                )));
            }
            Ok(None) if SystemTime::now() < end => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Ok(None) => {
                stop_trigger(child);
                break Err(PrepareError::failed("prepare run past its bound"));
            }
            Err(err) => {
                stop_trigger(child);
                break Err(PrepareError::failed(format!("prepare wait: {err}")));
            }
        }
    };
    if let Some(drainer) = drainer {
        let _ = drainer.join();
    }
    outcome
}

/// Read a pipe to its end without keeping it.
fn drain(stdout: std::process::ChildStdout) {
    let mut stdout = std::io::BufReader::new(stdout);
    let mut chunk = [0u8; 8192];
    while stdout.read(&mut chunk).unwrap_or(0) > 0 {}
}

struct FoundPayload {
    path: PathBuf,
    guest_suffix: PathBuf,
}

fn discover_grok(home: &Path) -> Result<Option<FoundPayload>, PrepareError> {
    let runtime = home.join(".grok/runtime");
    let mut candidates = Vec::new();
    let entries = match std::fs::read_dir(&runtime) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(PrepareError::failed(format!("prepare discovery: {error}"))),
    };
    let mut unpacked_something = false;
    for entry in entries {
        let entry =
            entry.map_err(|err| PrepareError::failed(format!("prepare discovery: {err}")))?;
        let path = entry.path();
        unpacked_something = true;
        if path.is_dir() && path.join("SHA256SUMS").is_file() {
            candidates.push(path);
        }
    }
    match candidates.len() {
        // A partial unpack is a failure, never "this program unpacks
        // nothing": the next start tries again.
        0 if unpacked_something => Err(PrepareError::failed("the unpack is incomplete")),
        0 => Ok(None),
        1 => {
            let path = candidates.pop().expect("one candidate");
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            Ok(Some(FoundPayload {
                path,
                guest_suffix: PathBuf::from(".grok/runtime").join(name),
            }))
        }
        _ => Err(PrepareError::failed(
            "several runtime unpacks appeared; refusing to guess",
        )),
    }
}

fn discover_copilot(home: &Path) -> Result<Option<FoundPayload>, PrepareError> {
    // XDG_CACHE_HOME is unset in the prep sandbox, like in the turn
    // sandbox, so the cache always lands under the home.
    let pkg = home.join(".cache/copilot/pkg");
    if !pkg.is_dir() {
        return Ok(None);
    }
    if find_marker(&pkg, ".extraction-complete", 4)? {
        Ok(Some(FoundPayload {
            path: pkg,
            guest_suffix: PathBuf::from(".cache/copilot/pkg"),
        }))
    } else if std::fs::read_dir(&pkg).is_ok_and(|mut entries| entries.next().is_none()) {
        Ok(None)
    } else {
        Err(PrepareError::failed("the unpack is incomplete"))
    }
}

fn find_marker(dir: &Path, name: &str, depth: u8) -> Result<bool, PrepareError> {
    if depth == 0 {
        return Ok(false);
    }
    let entries = std::fs::read_dir(dir)
        .map_err(|err| PrepareError::failed(format!("prepare discovery: {err}")))?;
    for entry in entries {
        let entry =
            entry.map_err(|err| PrepareError::failed(format!("prepare discovery: {err}")))?;
        let path = entry.path();
        if path.is_symlink() {
            continue;
        }
        if path.is_dir() {
            if find_marker(&path, name, depth - 1)? {
                return Ok(true);
            }
        } else if entry.file_name().as_os_str() == name {
            return Ok(true);
        }
    }
    Ok(false)
}

fn sha256_file(path: &Path) -> Result<[u8; 32], PrepareError> {
    let mut file = std::fs::File::open(path)
        .map_err(|err| PrepareError::failed(format!("prepare verify: {err}")))?;
    let mut hasher = Sha256::new();
    let mut chunk = [0u8; 65536];
    loop {
        let read = file
            .read(&mut chunk)
            .map_err(|err| PrepareError::failed(format!("prepare verify: {err}")))?;
        if read == 0 {
            break;
        }
        hasher.update(&chunk[..read]);
    }
    Ok(hasher.finalize().into())
}

fn hex_lower(bytes: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0xf) as usize] as char);
    }
    out
}

/// Verify the payload against the program's own `SHA256SUMS`.
fn verify_grok(found: &FoundPayload) -> Result<String, PrepareError> {
    let sums = std::fs::read_to_string(found.path.join("SHA256SUMS"))
        .map_err(|err| PrepareError::failed(format!("prepare verify: {err}")))?;
    let mut checked = 0u64;
    for (index, line) in sums.lines().enumerate() {
        let line = line.trim_end();
        if line.is_empty() {
            continue;
        }
        let (digest, name) = line.split_once(' ').ok_or_else(|| {
            PrepareError::failed(format!("SHA256SUMS line {} is malformed", index + 1))
        })?;
        if digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(PrepareError::failed(format!(
                "SHA256SUMS line {} is malformed",
                index + 1
            )));
        }
        let name = name.trim_start_matches([' ', '*']);
        let relative = name.strip_prefix("./").unwrap_or(name);
        if relative.is_empty()
            || relative.starts_with('/')
            || relative.split('/').any(|part| part == "..")
        {
            return Err(PrepareError::failed(format!(
                "SHA256SUMS line {} escapes the payload",
                index + 1
            )));
        }
        let actual = hex_lower(&sha256_file(&found.path.join(relative))?);
        if actual != digest.to_ascii_lowercase() {
            return Err(PrepareError::failed(format!(
                "payload file {relative} fails its SHA256SUMS check"
            )));
        }
        checked += 1;
    }
    if checked == 0 {
        return Err(PrepareError::failed("SHA256SUMS lists no files"));
    }
    Ok(format!("sha256sums:{checked}"))
}

/// Copilot ships no checksums: the `.extraction-complete` marker gates
/// acceptance and a tree digest over every file is recorded.
fn verify_copilot(found: &FoundPayload) -> Result<String, PrepareError> {
    let mut names = Vec::new();
    collect_files(&found.path, &found.path, &mut names)?;
    if names.is_empty() {
        return Err(PrepareError::failed("copilot payload holds no files"));
    }
    names.sort();
    let mut hasher = Sha256::new();
    for name in &names {
        hasher.update(name.as_bytes());
        hasher.update([0]);
        hasher.update(sha256_file(&found.path.join(name))?);
    }
    Ok(format!("tree:{}", hex_lower(&hasher.finalize().into())))
}

fn collect_files(root: &Path, dir: &Path, names: &mut Vec<String>) -> Result<(), PrepareError> {
    let entries = std::fs::read_dir(dir)
        .map_err(|err| PrepareError::failed(format!("prepare verify: {err}")))?;
    for entry in entries {
        let entry = entry.map_err(|err| PrepareError::failed(format!("prepare verify: {err}")))?;
        let path = entry.path();
        if path.is_symlink() {
            continue;
        }
        if path.is_dir() {
            collect_files(root, &path, names)?;
        } else if path.is_file() {
            let relative = path
                .strip_prefix(root)
                .map_err(|err| PrepareError::failed(format!("prepare verify: {err}")))?;
            names.push(relative.to_string_lossy().into_owned());
        }
    }
    Ok(())
}

const MAX_PAYLOAD_DEPTH: u8 = 32;

fn dir_bytes_bounded(
    dir: &Path,
    max_bytes: u64,
    depth: u8,
    total: &mut u64,
) -> Result<(), PrepareError> {
    if depth == 0 {
        return Err(PrepareError::failed("payload exceeds its depth bound"));
    }
    let entries = std::fs::read_dir(dir)
        .map_err(|err| PrepareError::failed(format!("prepared store: {err}")))?;
    for entry in entries {
        let entry = entry.map_err(|err| PrepareError::failed(format!("prepared store: {err}")))?;
        let kind = entry
            .file_type()
            .map_err(|err| PrepareError::failed(format!("prepared store: {err}")))?;
        if kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            dir_bytes_bounded(&entry.path(), max_bytes, depth - 1, total)?;
        } else if kind.is_file() {
            let len = entry
                .metadata()
                .map_err(|err| PrepareError::failed(format!("prepared store: {err}")))?
                .len();
            *total = total.saturating_add(len);
            if *total > max_bytes {
                return Err(PrepareError::failed("payload exceeds its size bound"));
            }
        }
    }
    Ok(())
}

/// Move or copy the verified payload into `<store>/payload` while preserving
/// exact nanosecond mtimes (Grok checks `.unpacked` size+mtime against every
/// file and tries to rename the read-only mountpoint aside on mismatch).
fn install_payload(found: &Path, store: &Path) -> Result<PathBuf, PrepareError> {
    let mut total = 0u64;
    dir_bytes_bounded(found, MAX_PAYLOAD_BYTES, MAX_PAYLOAD_DEPTH, &mut total)?;
    match std::fs::remove_file(store.join("marker.json")) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(PrepareError::failed(format!("marker: {err}"))),
    }
    let staged = store.join(format!("payload.tmp-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&staged);
    let moved = match std::fs::rename(found, &staged) {
        Ok(()) => true,
        Err(err) => {
            #[cfg(unix)]
            let cross_device = err.raw_os_error() == Some(libc::EXDEV);
            #[cfg(not(unix))]
            let cross_device = false;
            if cross_device {
                false
            } else {
                return Err(PrepareError::failed(format!("prepared store: {err}")));
            }
        }
    };
    if !moved {
        copy_payload(found, &staged)?;
    }
    let source = store.join("payload");
    let old = store.join(format!("payload.old-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&old);
    if source.exists() {
        std::fs::rename(&source, &old)
            .map_err(|err| PrepareError::failed(format!("prepared store: {err}")))?;
    }
    if let Err(err) = std::fs::rename(&staged, &source) {
        if old.exists() && !source.exists() {
            let _ = std::fs::rename(&old, &source);
        }
        return Err(PrepareError::failed(format!("prepared store: {err}")));
    }
    let _ = std::fs::remove_dir_all(&old);
    Ok(source)
}

fn copy_payload(source: &Path, target: &Path) -> Result<(), PrepareError> {
    std::fs::create_dir_all(target)
        .map_err(|err| PrepareError::failed(format!("prepared store: {err}")))?;
    let mut copied = 0u64;
    copy_dir(source, target, &mut copied)?;
    copy_mtime(source, target)?;
    Ok(())
}

fn copy_dir(source: &Path, target: &Path, copied: &mut u64) -> Result<(), PrepareError> {
    let entries = std::fs::read_dir(source)
        .map_err(|err| PrepareError::failed(format!("prepared store: {err}")))?;
    for entry in entries {
        let entry = entry.map_err(|err| PrepareError::failed(format!("prepared store: {err}")))?;
        let from = entry.path();
        let to = target.join(entry.file_name());
        let kind = entry
            .file_type()
            .map_err(|err| PrepareError::failed(format!("prepared store: {err}")))?;
        if kind.is_symlink() {
            let _link_target = std::fs::read_link(&from)
                .map_err(|err| PrepareError::failed(format!("prepared store: {err}")))?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(&_link_target, &to)
                .map_err(|err| PrepareError::failed(format!("prepared store: {err}")))?;
            #[cfg(not(unix))]
            return Err(PrepareError::failed("payload symlinks need a unix host"));
        } else if kind.is_dir() {
            std::fs::create_dir_all(&to)
                .map_err(|err| PrepareError::failed(format!("prepared store: {err}")))?;
            copy_dir(&from, &to, copied)?;
            copy_mode(&from, &to)?;
            copy_mtime(&from, &to)?;
        } else if kind.is_file() {
            let bytes = std::fs::copy(&from, &to)
                .map_err(|err| PrepareError::failed(format!("prepared store: {err}")))?;
            copy_mode(&from, &to)?;
            copy_mtime(&from, &to)?;
            *copied += bytes;
            if *copied > MAX_PAYLOAD_BYTES {
                return Err(PrepareError::failed("payload exceeds its size bound"));
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
#[allow(unsafe_code)]
fn copy_mtime(from: &Path, to: &Path) -> Result<(), PrepareError> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::symlink_metadata(from)
        .map_err(|err| PrepareError::failed(format!("prepared store: {err}")))?;
    let c_to = CString::new(to.as_os_str().as_bytes())
        .map_err(|err| PrepareError::failed(format!("prepared store: {err}")))?;
    let times = [
        libc::timespec {
            tv_sec: meta.atime(),
            tv_nsec: meta.atime_nsec(),
        },
        libc::timespec {
            tv_sec: meta.mtime(),
            tv_nsec: meta.mtime_nsec(),
        },
    ];
    // SAFETY: c_to is NUL-terminated and times holds two valid timespecs.
    let rc = unsafe {
        libc::utimensat(
            libc::AT_FDCWD,
            c_to.as_ptr(),
            times.as_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if rc != 0 {
        return Err(PrepareError::failed(format!(
            "prepared store mtime: {}",
            std::io::Error::last_os_error()
        )));
    }
    Ok(())
}

#[cfg(not(unix))]
fn copy_mtime(from: &Path, to: &Path) -> Result<(), PrepareError> {
    let modified = std::fs::metadata(from)
        .and_then(|meta| meta.modified())
        .map_err(|err| PrepareError::failed(format!("prepared store: {err}")))?;
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(to)
        .map_err(|err| PrepareError::failed(format!("prepared store: {err}")))?;
    file.set_modified(modified)
        .map_err(|err| PrepareError::failed(format!("prepared store: {err}")))
}

#[cfg(unix)]
fn copy_mode(from: &Path, to: &Path) -> Result<(), PrepareError> {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(from)
        .map_err(|err| PrepareError::failed(format!("prepared store: {err}")))?
        .permissions()
        .mode()
        & 0o7777;
    std::fs::set_permissions(to, std::fs::Permissions::from_mode(mode))
        .map_err(|err| PrepareError::failed(format!("prepared store: {err}")))
}

#[cfg(not(unix))]
fn copy_mode(_from: &Path, _to: &Path) -> Result<(), PrepareError> {
    Ok(())
}

struct MarkerReady {
    guest_suffix: String,
    verified: String,
}

fn write_marker(
    store: &Path,
    runtime: &str,
    version: &str,
    binary_identity: &str,
    ready: Option<&MarkerReady>,
    empty_reason: &str,
) -> Result<(), PrepareError> {
    let mut marker = BTreeMap::new();
    marker.insert("schema".to_string(), MARKER_SCHEMA.to_string());
    marker.insert("runtime".to_string(), runtime.to_string());
    marker.insert("version".to_string(), version.to_string());
    marker.insert("binary_identity".to_string(), binary_identity.to_string());
    marker.insert("prepared_at_unix".to_string(), unix_now().to_string());
    if let Some(ready) = ready {
        marker.insert("empty".to_string(), "false".to_string());
        marker.insert("guest_suffix".to_string(), ready.guest_suffix.clone());
        marker.insert("verified".to_string(), ready.verified.clone());
    } else {
        marker.insert("empty".to_string(), "true".to_string());
        marker.insert("empty_reason".to_string(), empty_reason.to_string());
    }
    let bytes = serde_json::to_vec(&marker)
        .map_err(|err| PrepareError::failed(format!("marker: {err}")))?;
    let tmp = store.join(format!("marker-{}.tmp", std::process::id()));
    std::fs::write(&tmp, &bytes).map_err(|err| PrepareError::failed(format!("marker: {err}")))?;
    std::fs::rename(&tmp, store.join("marker.json"))
        .map_err(|err| PrepareError::failed(format!("marker: {err}")))?;
    Ok(())
}

/// Link an already prepared payload into a home of wefton's own
/// (sign-in, sign-out): Grok unpacks `runtime/` and Copilot its
/// package cache below `$HOME`, and a sign-in must reuse what
/// [`ensure_prepared`] verified instead of unpacking a second copy.
/// Only the exact version and binary the marker names is linked;
/// anything else (or anything already in that place) answers false
/// and the vendor unpacks once into the own home itself.
pub fn link_ready_payload(
    data_dir: &Path,
    runtime: &str,
    version: &str,
    binary_identity: &str,
    home: &Path,
) -> bool {
    let Some(spec) = spec(runtime) else {
        return false;
    };
    if !valid_segment(version) || !home.is_absolute() {
        return false;
    }
    let owned_root = data_dir.join("prepared-runtimes").join(runtime);
    let Some((at, source)) =
        ready_payload_target(data_dir, runtime, version, binary_identity, home)
    else {
        clear_stale_owned_links(home, spec.payload, None, &owned_root);
        return false;
    };
    let linked = link_payload_into(&at, &source, &owned_root);
    clear_stale_owned_links(home, spec.payload, Some(&source), &owned_root);
    linked
}

fn ready_payload_target(
    data_dir: &Path,
    runtime: &str,
    version: &str,
    binary_identity: &str,
    home: &Path,
) -> Option<(PathBuf, PathBuf)> {
    let store = store_dir(data_dir, runtime, version);
    let marker = read_marker(&store).unwrap_or_default();
    let want = |key: &str, value: &str| marker.get(key).map(String::as_str) == Some(value);
    if !want("schema", MARKER_SCHEMA)
        || !want("runtime", runtime)
        || !want("version", version)
        || !want("binary_identity", binary_identity)
    {
        return None;
    }
    let verified = marker.get("verified").map(String::as_str).unwrap_or("");
    let suffix = marker.get("guest_suffix").map(String::as_str).unwrap_or("");
    if verified.is_empty() || suffix.is_empty() {
        return None;
    }
    let suffix_path = Path::new(suffix);
    if suffix_path.is_absolute()
        || suffix_path
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
    {
        return None;
    }
    let source = store.join("payload");
    source.is_dir().then(|| (home.join(suffix_path), source))
}

#[cfg(unix)]
fn clear_stale_owned_links(home: &Path, payload: Payload, keep: Option<&Path>, owned_root: &Path) {
    let drop_if_stale = |at: &Path| {
        if let Ok(there) = std::fs::read_link(at)
            && there.starts_with(owned_root)
            && keep != Some(there.as_path())
        {
            let _ = std::fs::remove_file(at);
        }
    };
    match payload {
        Payload::CopilotPkg => drop_if_stale(&home.join(".cache/copilot/pkg")),
        Payload::GrokRuntime => {
            if let Ok(entries) = std::fs::read_dir(home.join(".grok/runtime")) {
                for entry in entries.take(64).flatten() {
                    drop_if_stale(&entry.path());
                }
            }
        }
    }
}

#[cfg(not(unix))]
fn clear_stale_owned_links(_: &Path, _: Payload, _: Option<&Path>, _: &Path) {}

/// Symlink `at` to `source` (parents created private): true when the
/// link is ours afterwards, atomically replacing an older link wefton
/// created under `owned_root`; false when anything else is in that
/// place (left alone, never replaced).
#[cfg(unix)]
fn link_payload_into(at: &Path, source: &Path, owned_root: &Path) -> bool {
    use std::os::unix::fs::DirBuilderExt;
    let Some(parent) = at.parent() else {
        return false;
    };
    if std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)
        .is_err()
    {
        return false;
    }
    match std::fs::read_link(at) {
        Ok(there) if there == source => true,
        Ok(there) if there.starts_with(owned_root) => {
            let tmp = parent.join(format!(".wefton-link-tmp-{}", std::process::id()));
            let _ = std::fs::remove_file(&tmp);
            let ok = std::os::unix::fs::symlink(source, &tmp).is_ok()
                && std::fs::rename(&tmp, at).is_ok();
            if !ok {
                let _ = std::fs::remove_file(&tmp);
            }
            ok
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            std::os::unix::fs::symlink(source, at).is_ok()
        }
        _ => false,
    }
}

#[cfg(not(unix))]
fn link_payload_into(_at: &Path, _source: &Path, _owned_root: &Path) -> bool {
    false
}

#[cfg(all(test, target_os = "linux"))]
mod trigger_reap_tests {
    /// An error return ends the trigger child and reaps it before the
    /// install's guard drops: afterwards the child is gone (no runner, no
    /// zombie), so the freed guard frees nothing that still runs. Red when
    /// the early return drops the guard first.
    #[test]
    fn a_failed_trigger_leaves_no_child_behind() {
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("30")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map(wefton_process::reap::Waited::of_new)
            .unwrap();
        assert!(child.id_for_words() > 1, "a real child pid");
        // Lose the pipes first: the trigger refuses without feeding.
        child.take_stdin();
        let error =
            super::run_initialize_trigger(&mut child, "{}\n").expect_err("no stdin: refused");
        assert!(error.detail.contains("stdin"), "{error}");
        // Ended and reaped: the child answers exited. A live child
        // answers None, which is what the early return left behind
        // before (no kill, no wait).
        assert!(
            matches!(child.try_wait(), Ok(Some(_))),
            "the trigger child is ended and reaped"
        );
    }
}

#[cfg(all(test, target_os = "linux"))]
mod link_ready_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    struct Scratch {
        path: PathBuf,
    }

    impl Scratch {
        fn take(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "wefton-prepared-link-{name}-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|elapsed| elapsed.as_nanos())
                    .unwrap_or_default()
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn plant_marker(store: &Path, fields: &[(&str, &str)]) {
        std::fs::create_dir_all(store.join("payload")).unwrap();
        let marker: BTreeMap<&str, &str> = fields.iter().cloned().collect();
        std::fs::write(
            store.join("marker.json"),
            serde_json::to_vec(&marker).unwrap(),
        )
        .unwrap();
    }

    /// A sign-in reuses the verified payload for its exact version and
    /// binary; anything else answers false and unpacks on its own.
    #[test]
    fn only_the_exact_verified_payload_is_linked() {
        let data = Scratch::take("exact");
        let home = data.path.join("logins/xai.grok/home");
        std::fs::create_dir_all(&home).unwrap();
        let store = store_dir(&data.path, "xai.grok", "2.0.22");
        plant_marker(
            &store,
            &[
                ("schema", MARKER_SCHEMA),
                ("runtime", "xai.grok"),
                ("version", "2.0.22"),
                ("binary_identity", "digest-1"),
                ("guest_suffix", ".grok/runtime/hash-1"),
                ("verified", "sha256sums:ok"),
            ],
        );
        assert!(link_ready_payload(
            &data.path, "xai.grok", "2.0.22", "digest-1", &home
        ));
        let at = home.join(".grok/runtime/hash-1");
        assert_eq!(std::fs::read_link(&at).unwrap(), store.join("payload"));
        assert_eq!(
            home.join(".grok").metadata().unwrap().permissions().mode() & 0o777,
            0o700
        );
        // Idempotent: ours again answers true.
        assert!(link_ready_payload(
            &data.path, "xai.grok", "2.0.22", "digest-1", &home
        ));
        // Another version or binary, an unverified marker, a missing
        // payload, or a runtime without payloads: all false, and the
        // foreign file in the copilot place is left alone.
        assert!(!link_ready_payload(
            &data.path, "xai.grok", "2.0.23", "digest-1", &home
        ));
        assert!(!link_ready_payload(
            &data.path, "xai.grok", "2.0.22", "digest-2", &home
        ));
        assert!(!link_ready_payload(
            &data.path,
            "openai.codex",
            "0.164.0",
            "digest-1",
            &home
        ));
        let copilot_home = data.path.join("logins/github.copilot/home");
        let foreign = copilot_home.join(".cache/copilot/pkg");
        std::fs::create_dir_all(&foreign).unwrap();
        std::fs::write(foreign.join("mine"), b"x").unwrap();
        let copilot_store = store_dir(&data.path, "github.copilot", "1.0.128");
        plant_marker(
            &copilot_store,
            &[
                ("schema", MARKER_SCHEMA),
                ("runtime", "github.copilot"),
                ("version", "1.0.128"),
                ("binary_identity", "digest-9"),
                ("guest_suffix", ".cache/copilot/pkg"),
                ("verified", "tree:ok"),
            ],
        );
        assert!(!link_ready_payload(
            &data.path,
            "github.copilot",
            "1.0.128",
            "digest-9",
            &copilot_home
        ));
        assert!(foreign.join("mine").is_file());
    }

    /// Upgrading Copilot must not leave a stale symlink pointing at an
    /// older prepared version: when the new version is ready the link
    /// switches to it; when the new version is not ready yet the old
    /// owned link is removed so the new binary never reads, corrupts or
    /// crashes on an older/removed payload. Foreign symlinks stay untouched.
    #[test]
    fn copilot_upgrade_replaces_or_clears_stale_owned_link() {
        let data = Scratch::take("upgrade");
        let home = data.path.join("logins/github.copilot/home");
        std::fs::create_dir_all(&home).unwrap();
        let old_store = store_dir(&data.path, "github.copilot", "1.0.128");
        plant_marker(
            &old_store,
            &[
                ("schema", MARKER_SCHEMA),
                ("runtime", "github.copilot"),
                ("version", "1.0.128"),
                ("binary_identity", "digest-old"),
                ("guest_suffix", ".cache/copilot/pkg"),
                ("verified", "tree:old"),
            ],
        );
        assert!(link_ready_payload(
            &data.path,
            "github.copilot",
            "1.0.128",
            "digest-old",
            &home
        ));
        let at = home.join(".cache/copilot/pkg");
        assert_eq!(std::fs::read_link(&at).unwrap(), old_store.join("payload"));

        // Upgrade to 1.0.129 once prepared: owned link switches atomically.
        let new_store = store_dir(&data.path, "github.copilot", "1.0.129");
        plant_marker(
            &new_store,
            &[
                ("schema", MARKER_SCHEMA),
                ("runtime", "github.copilot"),
                ("version", "1.0.129"),
                ("binary_identity", "digest-new"),
                ("guest_suffix", ".cache/copilot/pkg"),
                ("verified", "tree:new"),
            ],
        );
        assert!(link_ready_payload(
            &data.path,
            "github.copilot",
            "1.0.129",
            "digest-new",
            &home
        ));
        assert_eq!(std::fs::read_link(&at).unwrap(), new_store.join("payload"));

        // Upgrade to 1.0.130 before it is prepared: stale owned link is cleared
        // so 1.0.130 never mutates 1.0.129's payload or fails on a dangling link.
        assert!(!link_ready_payload(
            &data.path,
            "github.copilot",
            "1.0.130",
            "digest-next",
            &home
        ));
        assert!(
            std::fs::symlink_metadata(&at).is_err(),
            "stale owned symlink must be cleared when upgraded version is unprepared"
        );

        // A foreign symlink is never removed or replaced.
        std::os::unix::fs::symlink("/tmp/foreign-copilot-pkg", &at).unwrap();
        assert!(!link_ready_payload(
            &data.path,
            "github.copilot",
            "1.0.129",
            "digest-new",
            &home
        ));
        assert_eq!(
            std::fs::read_link(&at).unwrap(),
            PathBuf::from("/tmp/foreign-copilot-pkg")
        );
    }
}
