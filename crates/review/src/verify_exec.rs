#[path = "verify_exec_copy.rs"]
mod verify_exec_copy;
#[cfg(test)]
use verify_exec_copy::{CopyHold, finish_sandbox_copy};
use verify_exec_copy::{run_sandboxed, sandbox_admission};

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use wefton_contracts::child_env::child_env;
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
#[cfg(test)]
use wefton_contracts::platform_tree_records::ProcessTreeIdentity;
use wefton_contracts::platform_tree_records::TreeCloseStatus;
use wefton_execution_ports::process::ProcessSpawnRequest;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::{held_value_registry, scrub_secrets};

use crate::verify_checks::CHECK_SYSTEM_TOOLS;

const VERIFY_CLEANUP_GRACE_MS: u64 = 1000;
const MAX_CHECKS: usize = 20;
const MAX_ARGV: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckIsolation {
    Process,
    Native,
}

/// Which limit ended a check that could not finish: wall clock time,
/// processor time, memory, processes, or room to write.
pub use wefton_execution_ports::isolation_backend::CheckLimitKind;

/// The limit one run was held to, in numbers. The memory text the backend
/// enforced arrives parsed; `None` where the backend predates the echo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedCheckLimits {
    pub wall_ms: u64,
    pub cpu_s: u64,
    /// The cores the run could use, in basis points of one core: its own
    /// hard cap, or the shared pool when that is the lower one.
    pub cores_bp: u64,
    pub memory_bytes: Option<u64>,
    pub processes: u64,
    pub write_bytes: u64,
    /// Which setting raises each enforced value.
    pub raise: wefton_execution_ports::isolation_backend::CheckLimitRaises,
    /// The role the budget resolved for (`worker` for batch runs).
    pub role: String,
}

/// The limit that stopped one run, with the enforced number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckLimitHit {
    pub kind: CheckLimitKind,
    pub value: u64,
    /// Which setting raises the enforced value.
    pub raise: wefton_execution_ports::isolation_backend::CheckLimitRaise,
    /// The role the budget resolved for (`worker` for batch runs).
    pub role: String,
}

/// One answer to "what came of this check", shared with every gate.
pub use wefton_feature_ports::required_checks::CheckOutcome;

/// Live run evidence as the one answer reads it: a projection, no
/// decision. The stored rows project the same way; [`CheckOutcome`]'s
/// one function judges both.
pub fn outcome_facts(
    evidence: &CheckRunEvidence,
) -> wefton_feature_ports::required_checks::CheckRunFacts {
    use wefton_feature_ports::required_checks::{CheckLimitFacts, CheckRunFacts};
    CheckRunFacts {
        limit: evidence.limit.as_ref().map(|hit| CheckLimitFacts {
            kind: hit.kind.name().to_owned(),
            value: hit.value,
            unit: hit.kind.unit().to_owned(),
            own: hit.raise.own,
            key: hit.raise.key.to_owned(),
            role: hit.role.clone(),
        }),
        exit_code: evidence.exit_code,
        timed_out: evidence.timed_out,
        infra_error: evidence.infra_error,
        spawn_error: evidence.spawn_error.clone(),
    }
}

/// The one answer from the evidence of the run: this projects and
/// [`wefton_feature_ports::required_checks::check_outcome`] judges, so
/// live evidence and stored rows meet the same decision.
pub fn check_outcome(project: &str, evidence: &CheckRunEvidence) -> CheckOutcome {
    wefton_feature_ports::required_checks::check_outcome(project, &outcome_facts(evidence))
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunChecksRequest {
    pub root: std::path::PathBuf,
    pub temp_parent: std::path::PathBuf,
    pub cwd: String,
    pub commands: Vec<crate::verify_checks::CheckDefinition>,
    pub timeout_ms: u64,
    pub log_dir: std::path::PathBuf,
    pub allowed_executables: Vec<String>,
    pub sandbox_work_read_write: bool,
    pub data_dir: Option<std::path::PathBuf>,
    pub project_id: Option<String>,
    /// Space (agent) the checks are billed to; the task's assignee.
    pub space_id: String,
    pub refs: Vec<String>,
    pub cancel_ref: Option<String>,
    pub cancel_phase: crate::verify_copy_holds::CheckTaskPhase,
    /// Hidden files the copy withheld; every row made carries the same fact.
    pub hidden: Option<wefton_contracts::review_wait::HiddenFact>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckRunEvidence {
    pub name: String,
    pub argv: Vec<String>,
    pub hidden: Option<wefton_contracts::review_wait::HiddenFact>,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub duration_ms: u64,
    pub log_path: String,
    pub log_sha256: String,
    /// Unique id of this check run. Two runs never share one, even when
    /// their logs match, so a rework key built from it never collides
    /// across runs. Empty only for rows that never ran.
    pub run_id: String,
    pub spawn_error: Option<String>,
    pub isolation: crate::verify_exec::CheckIsolation,
    pub infra_error: bool,
    pub stdout_tail: Option<String>,
    pub stderr_tail: Option<String>,
    pub output_truncated: bool,

    pub source_hash: Option<String>,
    /// The limits this run was held to, `None` where unknown.
    pub applied: Option<AppliedCheckLimits>,
    /// The limit that stopped this run, if it could not finish. Such a
    /// run is never judged: not passed, not failed.
    pub limit: Option<CheckLimitHit>,
}

/// Error detail of a check that its owner recorded as never started.
pub const NOT_STARTED: &str = "checkNotStarted";

#[derive(Clone)]
pub struct CheckExecutor {
    _process: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
    _backend: std::sync::Arc<dyn wefton_execution_ports::isolation_backend::IsolationBackend>,
    _filesystem: std::sync::Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    _check_probe: Option<wefton_contracts::platform_records::BackendProbeResult>,
    _artifact_root: std::sync::Arc<dyn wefton_state_ports::filesystem::FilesystemBoundary>,
    _artifact_root_path: std::path::PathBuf,
    _clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
    _cancel: Option<std::sync::Arc<dyn crate::verify_copy_holds::CheckCancelSource>>,
    _holds: Option<std::sync::Arc<dyn crate::verify_copy_holds::CopyHoldLedger>>,
    _closure: Option<std::sync::Arc<dyn crate::verify_copy_holds::CheckClosureSource>>,
}

fn held() -> wefton_foundation::redact::HeldValueRegistry {
    held_value_registry()
}

fn wefton_err(
    code: ErrorCode,
    message: &str,
    details: &BTreeMap<String, JsonValue>,
) -> WeftonError {
    wefton_error(code, message, details, &held())
}

fn invalid(message: &str) -> WeftonError {
    wefton_err(ErrorCode::InvalidInput, message, &BTreeMap::new())
}

fn invalid_details(message: &str, details: BTreeMap<String, JsonValue>) -> WeftonError {
    wefton_err(ErrorCode::InvalidInput, message, &details)
}

fn forbidden(message: &str) -> WeftonError {
    wefton_err(ErrorCode::Forbidden, message, &BTreeMap::new())
}

fn check_name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 40
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn executable_basename(first: &str) -> String {
    let stem = first
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(first)
        .split('.')
        .next()
        .unwrap_or(first);
    stem.to_string()
}

/// A refusal that says what is missing and what helps: the executable, where
/// the sandbox looked for it, and the one remedy. The image carries only the
/// shell; any other tool must already stand where the sandbox binds it, and
/// `cargo` needs the projected Rust toolchain instead.
fn missing_executable(name: &str, executable: &str, allowed: &[String]) -> WeftonError {
    let message = if executable == "cargo" {
        "executable `cargo` is not provided by the installed check image (looked for the Rust toolchain in ~/.rustup/toolchains and /usr/bin); install it with `rustup toolchain install stable` and run this command again / 已安裝的檢查映像未提供執行檔 `cargo`（已在 ~/.rustup/toolchains 與 /usr/bin 搜尋 Rust 工具鏈）；請執行 `rustup toolchain install stable` 安裝後再重新執行此指令".to_string()
    } else if executable != "sh" && !CHECK_SYSTEM_TOOLS.contains(&executable) {
        let supported = format!("sh, cargo, {}", CHECK_SYSTEM_TOOLS.join(", "));
        format!(
            "executable `{executable}` is not supported by the check sandbox (supported: {supported}); use one of those as the check command instead / 檢查沙盒不支援執行檔 `{executable}`（支援：{supported}）；請改用其中之一作為檢查指令"
        )
    } else {
        format!(
            "executable `{executable}` is not provided by the installed check image (looked in /usr/bin and /bin); install it with the system package manager and run this command again / 已安裝的檢查映像未提供執行檔 `{executable}`（已搜尋 /usr/bin 與 /bin）；請以系統套件管理程式安裝後再重新執行此指令"
        )
    };
    missing_component(name, executable, &message, allowed)
}

/// One refusal shape for a missing check binary.
fn missing_component(name: &str, binary: &str, message: &str, allowed: &[String]) -> WeftonError {
    let mut d = BTreeMap::new();
    d.insert("name".into(), JsonValue::String(name.to_string()));
    d.insert("executable".into(), JsonValue::String(binary.to_string()));
    let code = if allowed.is_empty() {
        ErrorCode::InvalidInput
    } else {
        ErrorCode::Forbidden
    };
    wefton_err(code, message, &d)
}

const NEXTEST_NEEDS_BINARY: &str = "cargo subcommand `nextest` needs executable `cargo-nextest`, which the check sandbox does not provide (looked in /usr/bin and /bin); use `cargo test` as the check instead / cargo 子命令 `nextest` 需要執行檔 `cargo-nextest`，但檢查沙盒未提供（已搜尋 /usr/bin 與 /bin）；請改用 `cargo test` 作為檢查";
const CLIPPY_NEEDS_COMPONENT: &str = "cargo subcommand `clippy` needs executables `cargo-clippy` and `clippy-driver`, which the check sandbox does not provide (looked in the Rust toolchain's bin directory and /usr/bin); install them with `rustup component add clippy` and run this command again / cargo 子命令 `clippy` 需要執行檔 `cargo-clippy` 與 `clippy-driver`，但檢查沙盒未提供（已搜尋 Rust 工具鏈的 bin 目錄與 /usr/bin）；請執行 `rustup component add clippy` 安裝後再重新執行此指令";
const FMT_NEEDS_COMPONENT: &str = "cargo subcommand `fmt` needs executables `cargo-fmt` and `rustfmt`, which the check sandbox does not provide (looked in the Rust toolchain's bin directory and /usr/bin); install them with `rustup component add rustfmt` and run this command again / cargo 子命令 `fmt` 需要執行檔 `cargo-fmt` 與 `rustfmt`，但檢查沙盒未提供（已搜尋 Rust 工具鏈的 bin 目錄與 /usr/bin）；請執行 `rustup component add rustfmt` 安裝後再重新執行此指令";

fn check_argv(name: &str, argv: &[String], allowed: &[String]) -> Result<(), WeftonError> {
    if argv.is_empty() || argv.iter().any(|a| a.is_empty() || a.contains('\0')) {
        return Err(invalid("argv must be a non-empty array of strings"));
    }
    let first = &argv[0];
    if first == "."
        || first == ".."
        || first.starts_with('-')
        || first.contains('/')
        || first.contains('\\')
    {
        return Err(invalid("argv[0] must be a bare executable name"));
    }
    let executable = executable_basename(first);
    // Component binaries are capabilities, never bare commands: direct use bypasses cargo's gates.
    if ["cargo-nextest", "cargo-clippy", "cargo-fmt"].contains(&executable.as_str()) {
        return Err(invalid(&format!(
            "executable `{executable}` runs only through its `cargo` subcommand; use `cargo nextest`, `cargo clippy` or `cargo fmt` as the check instead / 執行檔 `{executable}` 只能經由其 `cargo` 子命令執行；請改用 `cargo nextest`、`cargo clippy` 或 `cargo fmt` 作為檢查"
        )));
    }
    let cargo_fmt = cfg!(all(target_os = "linux", target_arch = "x86_64"))
        && argv == ["cargo", "fmt", "--all", "--check"];
    if !cargo_fmt && !allowed.iter().any(|a| a == &executable) {
        return Err(missing_executable(name, &executable, allowed));
    }
    let mut before_double_dash = true;
    for arg in argv.iter().skip(1) {
        if executable == "cargo" && before_double_dash && arg == "--" {
            before_double_dash = false;
            continue;
        }
        if executable == "cargo" && !before_double_dash {
            continue;
        }
        let flag = arg.split('=').next().unwrap_or(arg);
        let short = flag.strip_prefix('-').filter(|rest| !rest.starts_with('-'));
        let denied = match executable.as_str() {
            "node" => {
                matches!(flag, "--eval" | "--print")
                    || short.is_some_and(|s| s.contains(['e', 'p']))
            }
            "git" => matches!(flag, "-c" | "--config-env"),
            "bash" | "sh" => short.is_some_and(|s| s.contains('c')),
            "npm" => flag == "--script-shell",
            "cargo" => {
                matches!(
                    flag,
                    "--manifest-path" | "-Z" | "--config" | "--config-file" | "-C" | "--target-dir"
                ) || arg.starts_with("-Z")
            }
            _ => false,
        };
        if denied {
            return Err(invalid("argv contains a code-execution flag"));
        }
    }
    if executable == "npm" {
        let sub = argv.iter().skip(1).find(|a| !a.starts_with('-'));
        if let Some(s) = sub
            && !matches!(s.as_str(), "test" | "t" | "run" | "run-script" | "start")
        {
            return Err(invalid(
                "npm subcommand is not allowed; use test, run, run-script or start",
            ));
        }
    }
    // A check of the project runs the project's own code in any case (`sh` scripts, `make`, `npm`, and the tests and build scripts of `cargo test`
    // may start whatever they like), so the boundary is the sandbox (folders, network, environment), which is the same for all of them and is not
    // touched here; the look at cargo's arguments is there to catch mistakes, not attacks.
    if executable == "cargo" {
        let sub = argv
            .iter()
            .skip(1)
            .take_while(|a| a.as_str() != "--")
            .find(|a| !a.starts_with('-'));
        // A cargo subcommand needing a second binary refuses by naming it; exact fmt is exempt.
        let want = match sub.map(String::as_str) {
            Some("nextest") => Some(("cargo-nextest", NEXTEST_NEEDS_BINARY)),
            Some("clippy") => Some(("cargo-clippy", CLIPPY_NEEDS_COMPONENT)),
            Some("fmt") if !cargo_fmt => Some(("cargo-fmt", FMT_NEEDS_COMPONENT)),
            _ => None,
        };
        if let Some((binary, message)) = want
            && !allowed.iter().any(|a| a == binary)
        {
            return Err(missing_component(name, binary, message, allowed));
        }
        if !matches!(
            sub.map(String::as_str),
            Some("test" | "clippy" | "fmt" | "check" | "xtask" | "nextest")
        ) {
            return Err(invalid(
                "cargo subcommand is not allowed; use test, clippy, fmt, check or xtask",
            ));
        }
    }
    Ok(())
}

fn path_is_inside(root: &Path, target: &Path) -> bool {
    target.strip_prefix(root).is_ok()
}

fn probe_deadline(ms: u64) -> PlatformDeadline {
    PlatformDeadline {
        operation_id: "verify-probe".to_string(),
        phase: "verify".to_string(),
        remaining_ms: ms,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Unconfirmed,
    }
}

const OUTPUT_MARKER: &[u8] = b"\n[OUTPUT TRUNCATED]\n";

struct BoundedCapture {
    final_bytes: Vec<u8>,
    digest: Sha256,
    head: Vec<(bool, u8)>,
    tail: VecDeque<(bool, u8)>,
    truncated: bool,
}

impl BoundedCapture {
    fn new() -> Self {
        Self {
            final_bytes: Vec::new(),
            digest: Sha256::new(),
            head: Vec::new(),
            tail: VecDeque::new(),
            truncated: false,
        }
    }

    fn push(&mut self, stderr: bool, bytes: &[u8]) {
        let cap = check_output_cap_bytes();
        let remaining = cap.saturating_sub(self.final_bytes.len());
        if !self.truncated {
            let n = remaining.min(bytes.len());
            self.final_bytes.extend_from_slice(&bytes[..n]);
            self.digest.update(&bytes[..n]);
            if n < bytes.len() {
                self.final_bytes.extend_from_slice(OUTPUT_MARKER);
                self.digest.update(OUTPUT_MARKER);
                self.truncated = true;
            }
        }
        for &byte in bytes {
            if self.head.len() < cap / 2 {
                self.head.push((stderr, byte));
            } else {
                if self.tail.len() == cap / 2 {
                    self.tail.pop_front();
                }
                self.tail.push_back((stderr, byte));
            }
        }
    }

    fn tails(&self) -> (Option<String>, Option<String>) {
        self.tails_with_registry(&held())
    }

    fn tails_with_registry(
        &self,
        snapshot: &wefton_foundation::redact::HeldValueRegistry,
    ) -> (Option<String>, Option<String>) {
        let project = |start: usize, end: usize, stderr: bool| {
            let bytes: Vec<u8> = self
                .head
                .iter()
                .chain(self.tail.iter())
                .skip(start)
                .take(end - start)
                .filter_map(|&(tag, byte)| (tag == stderr).then_some(byte))
                .collect();
            scrub_secrets(&String::from_utf8_lossy(&bytes), snapshot)
        };
        let len = self.head.len() + self.tail.len();
        if self.truncated {
            let split = check_output_cap_bytes() / 2;
            let stdout =
                project(0, split, false) + "\n[OUTPUT TRUNCATED]\n" + &project(split, len, false);
            let stderr = project(0, split, true) + &project(split, len, true);
            (Some(stdout), (!stderr.is_empty()).then_some(stderr))
        } else {
            let stdout = project(0, len, false);
            let stderr = project(0, len, true);
            (
                (!stdout.is_empty()).then_some(stdout),
                (!stderr.is_empty()).then_some(stderr),
            )
        }
    }
}

fn child_env_for_checks() -> Result<wefton_contracts::child_env::ChildEnvironment, WeftonError> {
    let parent = BTreeMap::new();
    let mut extra = BTreeMap::new();
    extra.insert("GIT_CONFIG_NOSYSTEM".into(), "1".into());
    extra.insert("GIT_CONFIG_GLOBAL".into(), "/dev/null".into());
    extra.insert("GIT_CONFIG_COUNT".into(), "1".into());
    extra.insert("GIT_CONFIG_KEY_0".into(), "core.fsmonitor".into());
    extra.insert("GIT_CONFIG_VALUE_0".into(), "false".into());
    child_env(&parent, &extra)
}

pub fn check_executor(
    process: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
    backend: std::sync::Arc<dyn wefton_execution_ports::isolation_backend::IsolationBackend>,
    filesystem: std::sync::Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    _check_probe: Option<wefton_contracts::platform_records::BackendProbeResult>,
    _artifact_root: std::sync::Arc<dyn wefton_state_ports::filesystem::FilesystemBoundary>,
    _artifact_root_path: std::path::PathBuf,
    _clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
) -> crate::verify_exec::CheckExecutor {
    CheckExecutor {
        _process: process,
        _backend: backend,
        _filesystem: filesystem,
        _check_probe,
        _artifact_root,
        _artifact_root_path,
        _clock,
        _cancel: None,
        _holds: None,
        _closure: None,
    }
}

impl CheckExecutor {
    pub fn with_cancel_source(
        mut self,
        source: std::sync::Arc<dyn crate::verify_copy_holds::CheckCancelSource>,
    ) -> Self {
        self._cancel = Some(source);
        self
    }

    pub fn with_hold_ledger(
        mut self,
        ledger: std::sync::Arc<dyn crate::verify_copy_holds::CopyHoldLedger>,
    ) -> Self {
        self._holds = Some(ledger);
        self
    }

    pub fn with_closure_source(
        mut self,
        source: std::sync::Arc<dyn crate::verify_copy_holds::CheckClosureSource>,
    ) -> Self {
        self._closure = Some(source);
        self
    }
}

pub fn validate_check_definitions(
    checks: &wefton_foundation::core_error::JsonValue,
    allowed_executables: &[String],
) -> Result<
    std::collections::BTreeMap<String, Vec<String>>,
    wefton_foundation::core_error::WeftonError,
> {
    let map = match checks {
        JsonValue::Object(m) => m,
        _ => {
            return Err(invalid(
                "checks must be an object mapping check names to { argv }",
            ));
        }
    };
    if map.len() > MAX_CHECKS {
        let mut d = BTreeMap::new();
        d.insert(
            "count".into(),
            JsonValue::Number(JsonNumber::Unsigned(map.len() as u64)),
        );
        return Err(invalid_details(
            &format!("at most {MAX_CHECKS} checks are allowed"),
            d,
        ));
    }
    let mut out = BTreeMap::new();
    for (name, def) in map {
        if !check_name_ok(name) {
            return Err(invalid("check name must match /^[a-z0-9-]{1,40}$/"));
        }
        let JsonValue::Object(obj) = def else {
            return Err(invalid("each check must be an object with argv"));
        };
        let Some(JsonValue::Array(items)) = obj.get("argv") else {
            return Err(invalid("each check must be an object with argv"));
        };
        let argv: Vec<String> = items
            .iter()
            .map(|v| match v {
                JsonValue::String(s) => Ok(s.clone()),
                _ => Err(invalid("each check must be an object with argv")),
            })
            .collect::<Result<_, _>>()?;
        if argv.len() > MAX_ARGV {
            return Err(invalid(&format!(
                "argv may have at most {MAX_ARGV} elements"
            )));
        }
        check_argv(name, &argv, allowed_executables)?;
        if let Some(issue) = crate::verify_checks::limits_issue(obj, true) {
            return Err(invalid(&format!("check {name}: {issue}")));
        }
        out.insert(name.clone(), argv);
    }
    Ok(out)
}

fn commit_artifact<F>(
    root: &dyn wefton_state_ports::filesystem::FilesystemBoundary,
    relative: &Path,
    bytes: &[u8],
    digest: Sha256,
    finalize: F,
) -> Result<String, ()>
where
    F: FnOnce(Sha256) -> Result<String, ()>,
{
    // Check output is tool text: the log file holds it without secrets, and the
    // recorded digest is the digest of the file.
    let clean = wefton_foundation::redact::scrub_bytes(bytes);
    let digest = if clean.as_ref() == bytes {
        digest
    } else {
        let mut digest = Sha256::new();
        digest.update(&clean);
        digest
    };
    let bytes = clean.as_ref();
    let mut entry = root.create_file(relative, &[], 0o600).map_err(|_| ())?;
    if entry.write(bytes, 0o600).is_err() {
        let _ = entry.remove();
        return Err(());
    }
    match finalize(digest) {
        Ok(hash) => Ok(hash),
        Err(()) => {
            let _ = entry.remove();
            Err(())
        }
    }
}

/// Allocate an opaque id for each check attempt, independent of clock precision.
fn new_check_run_id() -> Result<String, WeftonError> {
    let id = wefton_foundation::core_ids::new_id("check")?;
    Ok(wefton_foundation::core_ids::opaque_id_text(&id).to_owned())
}

pub fn run_checks(
    executor: &crate::verify_exec::CheckExecutor,
    request: &crate::verify_exec::RunChecksRequest,
) -> Result<Vec<crate::verify_exec::CheckRunEvidence>, wefton_foundation::core_error::WeftonError> {
    if !request.root.is_absolute() {
        return Err(invalid("root must be an absolute directory"));
    }
    let sandboxed = request.commands.iter().any(|command| command.sandbox);
    if sandboxed
        && (!request.temp_parent.is_absolute()
            || request.temp_parent.starts_with(&request.root)
            || request
                .temp_parent
                .components()
                .any(|c| c == std::path::Component::ParentDir)
            || request
                .root
                .components()
                .any(|c| c == std::path::Component::ParentDir))
    {
        let mut details = BTreeMap::new();
        details.insert(
            "reason".into(),
            JsonValue::String("verification_temp_parent_invalid".into()),
        );
        return Err(invalid_details(
            "temp_parent must be absolute and outside root",
            details,
        ));
    }
    if request.cwd.trim().is_empty() {
        return Err(invalid("cwd must be a non-empty string"));
    }
    if request.log_dir.as_os_str().is_empty() {
        return Err(invalid("logDir must be a non-empty string"));
    }
    if request.timeout_ms == 0 {
        return Err(invalid("timeoutMs must be a positive integer"));
    }
    if request.timeout_ms == u64::MAX {
        return Err(invalid("timeoutMs is too large"));
    }
    if request.commands.is_empty() {
        return Err(invalid("commands must be a non-empty array"));
    }
    let cwd = PathBuf::from(&request.cwd);
    if cwd
        .components()
        .any(|c| c == std::path::Component::ParentDir)
        || request
            .root
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        return Err(invalid("cwd and root must not contain parent segments"));
    }
    if cwd.is_absolute() && !path_is_inside(&request.root, &cwd) {
        return Err(forbidden("cwd is outside the verification root"));
    }
    if sandboxed {
        sandbox_admission(executor)?;
        return run_sandboxed(executor, request, &cwd);
    }
    let work_cwd = if cwd.is_absolute() {
        cwd
    } else {
        request.root.join(&request.cwd)
    };
    let resolution_error = || {
        let mut details = BTreeMap::new();
        details.insert(
            "reason".into(),
            JsonValue::String("verify_cwd_resolution_unavailable".into()),
        );
        wefton_err(
            ErrorCode::Unsupported,
            "verify_cwd_resolution_unavailable",
            &details,
        )
    };
    let root_real = executor
        ._filesystem
        .real_path(&request.root)
        .map_err(|error| {
            if error.code == ErrorCode::NotFound {
                invalid("cwd must be an existing directory")
            } else {
                resolution_error()
            }
        })?;
    let cwd_real = executor._filesystem.real_path(&work_cwd).map_err(|error| {
        if error.code == ErrorCode::NotFound {
            invalid("cwd must be an existing directory")
        } else {
            resolution_error()
        }
    })?;
    if !root_real.is_absolute() || !cwd_real.is_absolute() {
        return Err(resolution_error());
    }
    if !cwd_real.starts_with(&root_real) {
        return Err(forbidden("cwd is outside the verification root"));
    }
    match executor._filesystem.readable_dir(&cwd_real) {
        Ok(true) => {}
        Ok(false) => return Err(invalid("cwd must be an existing directory")),
        Err(error) if error.code == ErrorCode::NotFound => {
            return Err(invalid("cwd must be an existing directory"));
        }
        Err(_) => return Err(resolution_error()),
    }
    let env = child_env_for_checks()?;
    for command in &request.commands {
        check_argv(&command.name, &command.argv, &request.allowed_executables)?;
    }
    let mut evidence = Vec::with_capacity(request.commands.len());
    for command in &request.commands {
        let mut row = CheckRunEvidence {
            name: command.name.clone(),
            argv: command.argv.clone(),
            hidden: request.hidden.clone(),
            exit_code: None,
            timed_out: false,
            duration_ms: 0,
            log_path: String::new(),
            log_sha256: String::new(),
            run_id: String::new(),
            spawn_error: None,
            isolation: CheckIsolation::Process,
            infra_error: false,
            stdout_tail: None,
            stderr_tail: None,
            output_truncated: false,
            source_hash: None,
            applied: None,
            limit: None,
        };
        let spawn_req = ProcessSpawnRequest {
            controls: wefton_execution_ports::process::SpawnControls::none(),
            command: command.argv[0].clone(),
            argv: command.argv[1..].to_vec(),
            cwd: cwd_real.clone(),
            environment: env.clone(),
            deadline: probe_deadline(request.timeout_ms),
        };
        let start = executor._clock.now();
        row.run_id = new_check_run_id()?;
        let mut capture = BoundedCapture::new();
        let streamed = wefton_execution_ports::bounded_run::run_port_streamed(
            executor._process.clone(),
            &spawn_req,
            &mut |is_stderr, bytes| capture.push(is_stderr, bytes),
        );
        match streamed {
            wefton_execution_ports::bounded_run::PortResult::Completed(outcome) => {
                if !outcome.cleanup_pending
                    && outcome.cleanup
                        != wefton_execution_ports::bounded_run::BoundedCleanup::VerifiedDead
                {
                    return Err(wefton_err(
                        ErrorCode::IoError,
                        "verification cleanup unconfirmed",
                        &BTreeMap::new(),
                    ));
                }
                if outcome.output_error {
                    return Err(wefton_err(
                        ErrorCode::IoError,
                        "verification output read failed",
                        &BTreeMap::new(),
                    ));
                }
                row.output_truncated = capture.truncated;
                (row.stdout_tail, row.stderr_tail) = capture.tails();
                row.timed_out = outcome.timed_out;
                row.infra_error = outcome.cleanup_pending;
                if !row.timed_out {
                    row.exit_code = outcome.exit_code;
                } else {
                    // A host check is held to its wall clock only.
                    row.limit = Some(CheckLimitHit {
                        kind: CheckLimitKind::Wall,
                        value: request.timeout_ms,
                        raise: wefton_execution_ports::isolation_backend::CheckLimitRaise::for_ask(
                            CheckLimitKind::Wall,
                        ),
                        // No budget ran: the role names nothing, and the
                        // check's own key raises it.
                        role: "worker".into(),
                    });
                }
                if row.timed_out {
                    let trailer = format!(
                        "\n[TIMED OUT after {} ms; termination requested]\n",
                        request.timeout_ms
                    );
                    capture.final_bytes.extend_from_slice(trailer.as_bytes());
                    capture.digest.update(trailer.as_bytes());
                }
                let relative = request.log_dir.join(format!("{}.log", command.name));
                match commit_artifact(
                    executor._artifact_root.as_ref(),
                    &relative,
                    &capture.final_bytes,
                    capture.digest.clone(),
                    |digest| {
                        Ok(digest
                            .finalize()
                            .iter()
                            .map(|byte| format!("{byte:02x}"))
                            .collect())
                    },
                ) {
                    Ok(hash) => {
                        row.log_sha256 = hash;
                        row.log_path = executor
                            ._artifact_root_path
                            .join(&relative)
                            .to_string_lossy()
                            .into_owned();
                    }
                    Err(()) => row.infra_error = true,
                }
                row.duration_ms = executor
                    ._clock
                    .now()
                    .duration_since(start)
                    .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
                    .unwrap_or(0);
            }
            wefton_execution_ports::bounded_run::PortResult::Uncertain { token, root_pid } => {
                return Err(wefton_execution_ports::bounded_run::port_uncertain_error(
                    token, root_pid,
                ));
            }
            wefton_execution_ports::bounded_run::PortResult::Refused(e) => {
                row.spawn_error = Some(e.message);
                row.exit_code = Some(-1);
            }
        }
        evidence.push(row);
    }
    Ok(evidence)
}

pub fn check_output_cap_bytes() -> usize {
    1_048_576
}

pub fn check_cancel_slice_ms() -> u64 {
    50
}

#[cfg(test)]
mod capture_tests {
    use super::*;

    #[test]
    fn process_run_id_is_stable_but_unique_per_run() {
        let first = new_check_run_id().unwrap();
        let second = new_check_run_id().unwrap();
        assert_ne!(
            first, second,
            "each attempt needs its own id even with the same clock"
        );
        wefton_foundation::core_ids::validate_id(&first).unwrap();
        wefton_foundation::core_ids::validate_id(&second).unwrap();
    }

    #[test]
    fn final_bytes_exact_cap() {
        let mut capture = BoundedCapture::new();
        let bytes = vec![b'x'; check_output_cap_bytes()];
        capture.push(false, &bytes);
        assert!(capture.final_bytes == bytes, "exact prefix");
    }

    #[test]
    fn final_bytes_one_excess_and_chunks() {
        let cap = check_output_cap_bytes();
        let bytes = vec![b'x'; cap + 1];
        let mut first = BoundedCapture::new();
        let mut second = BoundedCapture::new();
        first.push(false, &bytes[..1]);
        first.push(false, &bytes[1..]);
        for chunk in bytes.chunks(65536) {
            second.push(false, chunk);
        }
        let mut expected = vec![b'x'; cap];
        expected.extend_from_slice(OUTPUT_MARKER);
        assert!(first.final_bytes == expected, "one marker");
        assert!(second.final_bytes == expected, "chunk independent");
    }

    #[test]
    fn final_bytes_far_above_and_queue_bound() {
        let cap = check_output_cap_bytes();
        let mut capture = BoundedCapture::new();
        capture.push(false, &vec![b'a'; cap / 2]);
        capture.push(false, &vec![b'b'; cap]);
        capture.push(false, &vec![b'z'; cap / 2]);
        let expected = [
            vec![b'a'; cap / 2],
            vec![b'b'; cap / 2],
            OUTPUT_MARKER.to_vec(),
        ]
        .concat();
        assert!(capture.final_bytes == expected, "capped prefix");
        for _ in 0..6 {
            capture.push(false, &vec![b'z'; cap]);
            assert!(capture.head.len() + capture.tail.len() <= cap);
        }
    }

    #[test]
    fn final_bytes_stderr_only() {
        let cap = check_output_cap_bytes();
        let mut capture = BoundedCapture::new();
        capture.push(true, &vec![b'e'; cap + 1]);
        let expected = [vec![b'e'; cap], OUTPUT_MARKER.to_vec()].concat();
        assert!(capture.final_bytes == expected, "one marker");
    }
}

#[cfg(test)]
mod copy_execution_tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use wefton_state_ports::filesystem::{DisposableCopyCleanup, disposable_copy};

    struct Cleanup(Arc<AtomicUsize>, bool);
    impl DisposableCopyCleanup for Cleanup {
        fn release(&mut self) -> Result<(), WeftonError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            if self.1 {
                Err(invalid("release failed"))
            } else {
                Ok(())
            }
        }
    }

    struct Backend(
        Option<
            Result<wefton_execution_ports::isolation_backend::CheckExecutionResult, WeftonError>,
        >,
    );
    impl Backend {
        fn run_check(
            &mut self,
            path: &Path,
            calls: &AtomicUsize,
        ) -> Result<wefton_execution_ports::isolation_backend::CheckExecutionResult, WeftonError>
        {
            assert_eq!(path, Path::new("/copy"));
            assert_eq!(
                calls.load(Ordering::SeqCst),
                0,
                "release must follow backend return"
            );
            self.0.take().expect("backend called once")
        }
    }
    fn cpu_exceeded() -> WeftonError {
        use wefton_foundation::core_error::{ErrorCode, JsonValue};
        WeftonError {
            code: ErrorCode::IoError,
            message: "processor time limit reached".into(),
            details: [(
                "reason".into(),
                JsonValue::String("check_cpu_exceeded".into()),
            )]
            .into(),
        }
    }
    fn backend_result() -> wefton_execution_ports::isolation_backend::CheckExecutionResult {
        use wefton_contracts::{platform_records::PlatformScope, platform_tree_records as tr};
        let scope = PlatformScope {
            os: "fixture".into(),
            user_identity: "owner".into(),
            data_dir_identity: "data".into(),
            project_id: None,
        };
        let tree = ProcessTreeIdentity {
            interface_revision: "1".into(),
            schema_version: 1,
            request_id: "check".into(),
            scope: scope.clone(),
            reason_code: String::new(),
            tree_id: "tree".into(),
            work_identity_ref: "copy".into(),
            owner_epoch: 1,
            boot_identity: "boot".into(),
            root_pid: 1,
            root_start_identity: "start".into(),
            supervision_ref: "scope".into(),
            supervision_mechanism: tr::SupervisionMechanism::Job,
            assignment_status: tr::AssignmentStatus::NotApplicable,
            mechanism_evidence_ref: "proof".into(),
            lifecycle_claim_ref: "claim".into(),
            backend_invocation_id: "invocation".into(),
            launch_version_ref: "launch".into(),
            created_at: std::time::UNIX_EPOCH,
            last_verified_at: std::time::UNIX_EPOCH,
        };
        let close = tr::TreeCloseResult {
            interface_revision: "1".into(),
            schema_version: 1,
            request_id: "check".into(),
            scope,
            reason_code: String::new(),
            status: TreeCloseStatus::VerifiedDead,
            tree_id: "tree".into(),
            verified_scopes: vec!["tree".into()],
            unconfirmed_scopes: vec![],
            exit_code: Some(0),
            signal: None,
            pending_operation_id: None,
        };
        wefton_execution_ports::isolation_backend::CheckExecutionResult {
            facts: None,
            applied: None,
            kind: wefton_execution_ports::isolation_backend::CheckSandboxKind::Native,
            started_at: Some(std::time::UNIX_EPOCH),
            tree: Some(tree),
            closure: Some(close),
            exit: None,
            timed_out: false,
            cancelled: false,
            error: None,
        }
    }
    #[test]
    fn a_check_that_never_started_releases_its_copy() {
        use wefton_execution_ports::isolation_backend::CheckSandboxKind;
        let calls = Arc::new(AtomicUsize::new(0));
        let copy = disposable_copy(
            "/copy-unstarted".into(),
            Box::new(Cleanup(calls.clone(), false)),
        );
        let mut hold = CopyHold::new(None, None);
        let mut refused = invalid("cancelled before launch");
        refused
            .details
            .insert(NOT_STARTED.into(), JsonValue::Bool(true));
        let result =
            finish_sandbox_copy(&mut hold, copy, &CheckSandboxKind::Native, |_| Err(refused));
        assert!(result.is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn scripted_backend_closure_controls_copy_release() {
        use wefton_execution_ports::isolation_backend::CheckSandboxKind;
        for case in 0..10 {
            let mut reply = backend_result();
            match case {
                0 => reply.closure.as_mut().unwrap().status = TreeCloseStatus::CleanupUnconfirmed,
                1 => reply.closure.as_mut().unwrap().tree_id = "other".into(),
                2 => reply.closure.as_mut().unwrap().verified_scopes.clear(),
                3 => reply
                    .closure
                    .as_mut()
                    .unwrap()
                    .unconfirmed_scopes
                    .push("descendant".into()),
                4 => reply.tree = None,
                8 => {
                    reply.timed_out = true;
                    reply.closure.as_mut().unwrap().status = TreeCloseStatus::CleanupUnconfirmed;
                }
                9 => {
                    reply.error = Some(cpu_exceeded());
                    reply.closure.as_mut().unwrap().status = TreeCloseStatus::CleanupUnconfirmed;
                }
                _ => {}
            }
            let calls = Arc::new(AtomicUsize::new(0));
            let copy = disposable_copy("/copy".into(), Box::new(Cleanup(calls.clone(), case == 6)));
            let mut hold = CopyHold::new(None, None);
            let mut backend = Backend(Some(if case == 7 {
                Err(invalid("backend failed"))
            } else {
                Ok(reply)
            }));
            let result = finish_sandbox_copy(&mut hold, copy, &CheckSandboxKind::Native, |path| {
                backend.run_check(path, &calls)
            });
            assert_eq!(
                result.is_ok(),
                case == 5 || case == 8 || case == 9,
                "case {case}"
            );
            if let Err(error) = result {
                assert_eq!(error.code, ErrorCode::IoError);
                let reason = if case == 6 {
                    "verification_copy_release_failed"
                } else {
                    "verification_cleanup_unconfirmed"
                };
                assert_eq!(
                    error.details.get("reason"),
                    Some(&JsonValue::String(reason.into()))
                );
            }
            drop(hold);
            assert_eq!(
                calls.load(Ordering::SeqCst),
                usize::from(case == 5 || case == 6),
                "held copies must not release on drop"
            );
        }
    }
}
