//! Per-project runner user units and the per-data-folder login resume unit on
//! Linux systemd user managers.
//!
//! Only units bearing this module's own prefixes (`wefton-runner-` and
//! `wefton-resume-`) are ever queried, stopped, reset, written or removed.

use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::bounded::{BoundedOutcome, BoundedSpec, BoundedStdin, run_bounded};
use wefton_contracts::child_env::PERSON_FOLDER_VAR_NAMES;
use wefton_execution_ports::process::ProcessSpawnRequest;
use wefton_execution_ports::runner_host::{RunnerUnitStart, RunnerUnitStatus};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_foundation::sha256_hex;

pub const SYSTEMD_RUN: &str = "/usr/bin/systemd-run";
pub const SYSTEMCTL: &str = "/usr/bin/systemctl";
pub const LOGINCTL: &str = "/usr/bin/loginctl";

pub const RUNNER_UNIT_PREFIX: &str = "wefton-runner-";
pub const RESUME_UNIT_PREFIX: &str = "wefton-resume-";
pub const RUNNER_UNIT_ENV: &str = "WEFTON_RUNNER_UNIT";
pub const RESUME_UNIT_HEADER: &str = "# wefton-resume-unit 1\n";

// HOME is a base variable. A folder absent from the shell must also
// be absent from the unit, even if the manager has a value for it.
// XDG_RUNTIME_DIR is no such choice: the session gives it, and the manager
// knows the right one when a shell (su, cron) has none.
fn runner_folders() -> impl Iterator<Item = &'static str> {
    std::iter::once("HOME").chain(
        PERSON_FOLDER_VAR_NAMES
            .into_iter()
            .filter(|name| *name != "XDG_RUNTIME_DIR"),
    )
}

/// Restart budget enforced by systemd on every per-project runner unit.
pub const RUNNER_START_LIMIT_BURST: u32 = 5;
pub const RUNNER_START_LIMIT_INTERVAL_SECS: u64 = 600;
/// Growing restart backoff enforced by systemd (`1s` .. `16s` across 4 steps).
pub const RUNNER_RESTART_SEC: &str = "1s";
pub const RUNNER_RESTART_STEPS: u32 = 4;
pub const RUNNER_RESTART_MAX_DELAY_SEC: &str = "16s";

const START_WAIT_TIMEOUT: Duration = Duration::from_secs(10);
const START_POLL_INTERVAL: Duration = Duration::from_millis(50);
/// How long a second starter waits for the first one's start lock: as long
/// as the first may hold it. One attempt holds it across a stale-unit clear
/// (stop 15 s + reset 5 s), the manager version (5 s), `systemd-run` (15 s),
/// the wait for the unit's main process (10 s) and the wait for the claim
/// (10 s): 60 s. At most three attempts run under one hold, so 180 s.
/// (The pending-restart wait below is 25 s + 10 s per attempt, inside this.)
const START_LOCK_TIMEOUT: Duration = Duration::from_secs(180);
const START_LOCK_POLL: Duration = Duration::from_millis(25);
/// `RestartSteps=` and `RestartMaxDelaySec=` arrived in systemd 254;
/// Debian 12 ships 252, so below 254 they must be left out.
const RESTART_BACKOFF_MIN_VERSION: u32 = 254;

fn io_err(reason: &str, message: impl Into<String>) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: message.into(),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}

fn invalid_err(reason: &str, message: impl Into<String>) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.into(),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}

fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn runtime_dir_path() -> String {
    #[cfg(any(test, feature = "test-runtime"))]
    if let Some(dir) = std::env::var_os("WEFTON_TEST_XDG_RUNTIME_DIR")
        && !dir.is_empty()
    {
        return dir.to_string_lossy().into_owned();
    }
    #[allow(unsafe_code)]
    let uid = unsafe { libc::geteuid() };
    format!("/run/user/{uid}")
}

fn systemd_run_program() -> String {
    #[cfg(any(test, feature = "test-runtime"))]
    if let Some(path) = std::env::var_os("WEFTON_TEST_SYSTEMD_RUN")
        && !path.is_empty()
    {
        return path.to_string_lossy().into_owned();
    }
    SYSTEMD_RUN.to_string()
}

fn systemctl_program() -> String {
    #[cfg(any(test, feature = "test-runtime"))]
    if let Some(path) = std::env::var_os("WEFTON_TEST_SYSTEMCTL")
        && !path.is_empty()
    {
        return path.to_string_lossy().into_owned();
    }
    SYSTEMCTL.to_string()
}

/// Extra OPTIONAL `--property=` values a test injects (comma-separated),
/// to prove the fallback that restarts without optional properties.
fn extra_optional_properties() -> Vec<String> {
    #[cfg(any(test, feature = "test-runtime"))]
    if let Some(list) = std::env::var_os("WEFTON_TEST_EXTRA_SYSTEMD_PROPS") {
        return list
            .to_string_lossy()
            .split(',')
            .map(str::trim)
            .filter(|p| !p.is_empty() && !p.contains(['\0', '\r', '\n']))
            .map(str::to_string)
            .take(8)
            .collect();
    }
    Vec::new()
}

/// One start lock for the data folder: look, decide, stop the stale unit,
/// spawn and wait for the claim all happen while holding this. A second
/// starter waits (bounded) for the first one's end instead of stopping a
/// unit another start has just made. Dropping releases.
pub struct RunnerStartLock {
    _file: std::fs::File,
    _local: std::sync::MutexGuard<'static, ()>,
}

static START_IN_PROCESS: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub fn acquire_runner_start_lock(data_root: &Path) -> Result<RunnerStartLock, WeftonError> {
    let dir = data_root.join("locks");
    std::fs::create_dir_all(&dir).map_err(|e| {
        io_err(
            "runner_start_lock_failed",
            format!("cannot create {}: {e}", dir.display()),
        )
    })?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("runner-start.lock"))
        .map_err(|e| {
            io_err(
                "runner_start_lock_failed",
                format!("cannot open start lock: {e}"),
            )
        })?;
    let deadline = Instant::now() + START_LOCK_TIMEOUT;
    loop {
        // The in-process mutex first: flock does not exclude threads of
        // this same process from each other.
        if let Ok(local) = START_IN_PROCESS.try_lock() {
            #[allow(unsafe_code)]
            // SAFETY: flock on a descriptor this function owns.
            let locked = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if locked == 0 {
                return Ok(RunnerStartLock {
                    _file: file,
                    _local: local,
                });
            }
            drop(local);
        }
        if Instant::now() >= deadline {
            return Err(io_err(
                "runner_start_busy",
                "another runner start is still running",
            ));
        }
        std::thread::sleep(START_LOCK_POLL);
    }
}

/// Explain what is missing if systemd's user manager cannot be reached.
pub fn missing_user_manager() -> Option<String> {
    let run = systemd_run_program();
    if !Path::new(&run).is_file() {
        return Some(format!("{run} is missing"));
    }
    let ctl = systemctl_program();
    if !Path::new(&ctl).is_file() {
        return Some(format!("{ctl} is missing"));
    }
    let dir = runtime_dir_path();
    let has_socket = ["systemd/private", "bus"].into_iter().any(|socket| {
        Path::new(&dir)
            .join(socket)
            .metadata()
            .is_ok_and(|entry| entry.file_type().is_socket())
    });
    if !has_socket {
        return Some(format!(
            "systemd user manager socket not found under {dir} (expected systemd/private or bus)"
        ));
    }
    None
}

pub fn is_available() -> bool {
    missing_user_manager().is_none()
}

/// One honest line for `runner start` when no systemd user manager is
/// around: detached now, and nothing comes back after a crash or a
/// reboot. `missing` is [`missing_user_manager`]'s cause.
pub fn detached_without_manager_line(missing: &str) -> String {
    format!(
        "warning: no systemd user manager ({missing}): the runner starts detached and will not restart after a crash or a reboot / 警告：沒有 systemd 使用者管理員（{missing}）：執行器以獨立程序啟動，當機或重開機後不會自動重啟"
    )
}

/// One honest line for `setup` when the resume unit was written but no
/// systemd user manager is around to run it.
pub fn resume_unit_without_manager_line(missing: &str) -> String {
    format!(
        "warning: the login resume unit was written, but no systemd user manager is running ({missing}), so nothing restarts the runner after a crash or a reboot / 警告：已寫入登入恢復單元，但目前沒有 systemd 使用者管理員（{missing}），當機或重開機後不會自動重啟執行器"
    )
}

pub fn user_runtime_dir() -> Option<String> {
    is_available().then(runtime_dir_path)
}

fn project_slug(project_id: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in project_id.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            out.push(lower);
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
        if out.len() >= 32 {
            break;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "project".to_string()
    } else {
        trimmed
    }
}

/// Deterministic transient unit name (without `.service`) for one project in
/// one data folder. Two data folders with the same project id get distinct
/// names.
pub fn runner_unit_name(data_dir: &Path, project_id: &str) -> String {
    let root = canonical(data_dir);
    let key = format!("{}\0{}", root.display(), project_id);
    let digest = sha256_hex(key.as_bytes());
    let slug = project_slug(project_id);
    format!("{RUNNER_UNIT_PREFIX}{slug}-{}", &digest[..12])
}

pub fn runner_service_name(data_dir: &Path, project_id: &str) -> String {
    format!("{}.service", runner_unit_name(data_dir, project_id))
}

/// True only for unit names (without `.service`) created by this module.
pub fn is_own_runner_unit(unit: &str) -> bool {
    unit.len() <= 128
        && unit.strip_prefix(RUNNER_UNIT_PREFIX).is_some_and(|rest| {
            !rest.is_empty()
                && rest
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        })
}

fn is_own_runner_service(service: &str) -> bool {
    service
        .strip_suffix(".service")
        .is_some_and(is_own_runner_unit)
}

/// Deterministic persistent login-resume unit name (`<name>.service`) for one
/// data folder. Two data folders always produce two different units.
pub fn resume_unit_name(data_dir: &Path) -> String {
    let root = canonical(data_dir);
    let digest = sha256_hex(root.to_string_lossy().as_bytes());
    format!("{RESUME_UNIT_PREFIX}{}.service", &digest[..12])
}

pub fn is_own_resume_unit(name: &str) -> bool {
    name.strip_prefix(RESUME_UNIT_PREFIX)
        .and_then(|rest| rest.strip_suffix(".service"))
        .is_some_and(|hex| {
            hex.len() == 12
                && hex
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        })
}

struct ResumeDir {
    dir: PathBuf,
    runtime: Option<String>,
}

impl ResumeDir {
    fn paths(&self, data_dir: &Path) -> (PathBuf, PathBuf) {
        let name = resume_unit_name(data_dir);
        (
            self.dir.join(&name),
            self.dir.join("default.target.wants").join(name),
        )
    }

    fn reload(&self) -> Result<(), WeftonError> {
        if let Some(runtime) = &self.runtime
            && !run_systemctl(runtime, &["daemon-reload"], Duration::from_secs(10))
                .is_some_and(|answer| answer.exit_code() == Some(0) && !answer.output_overflow)
        {
            return Err(io_err(
                "resume_unit_reload_failed",
                "could not reload the systemd user manager after changing login resume files. Retry the operation / 變更登入恢復檔案後無法重新載入 systemd 使用者管理員，請重試",
            ));
        }
        Ok(())
    }
}

fn resume_manager(home: Option<&Path>) -> Option<String> {
    let runtime = user_runtime_dir()?;
    // Never reload the host manager for an alternate HOME. A test can
    // supply its own manager and socket alongside its temporary home.
    #[cfg(any(test, feature = "test-runtime"))]
    if systemctl_program() != SYSTEMCTL && std::env::var_os("WEFTON_TEST_XDG_RUNTIME_DIR").is_some()
    {
        return Some(runtime);
    }
    let account = real_passwd_home()?;
    (canonical(home?) == canonical(&account)).then_some(runtime)
}

fn unit_search_path(runtime: &str) -> Result<String, WeftonError> {
    run_systemctl(
        runtime,
        &["show", "--property=UnitPath", "--value"],
        Duration::from_secs(5),
    )
    .filter(|out| out.exit_code() == Some(0) && !out.output_overflow)
    .and_then(|out| String::from_utf8(out.stdout).ok())
    .ok_or_else(|| io_err(
        "resume_unit_path_unknown",
        "cannot read the systemd user manager's unit search path / 無法讀取 systemd 使用者管理員的單元搜尋路徑",
    ))
}

fn manager_searches(list: &str, candidate: &Path) -> bool {
    // systemctl prints space-separated absolute paths. Spaces inside a
    // directory name need not mark the start of another path.
    let Some(paths) = list.trim_end().strip_prefix('/') else {
        return false;
    };
    paths.split(" /").any(|entry| {
        candidate
            .strip_prefix("/")
            .is_ok_and(|path| path == Path::new(entry))
    })
}

fn resume_candidates(home: Option<&Path>) -> impl Iterator<Item = PathBuf> {
    let default = home
        .filter(|p| p.is_absolute())
        .map(|p| p.join(".config/systemd/user"));
    let custom = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .map(|p| p.join("systemd/user"));
    [default, custom].into_iter().flatten()
}

/// The manager's list is evidence of visibility, never authority to
/// create a file at a new path. Prefer the stable home location when
/// visible, even under shells with a private XDG_CONFIG_HOME.
fn resume_dir(home: Option<&Path>) -> Result<ResumeDir, WeftonError> {
    let runtime = resume_manager(home);
    let paths = runtime.as_deref().map(unit_search_path).transpose()?;
    let dir = resume_candidates(home)
        .find(|candidate| paths.as_deref().is_none_or(|list| manager_searches(list, candidate)))
        .ok_or_else(|| io_err(
            "resume_unit_no_config_dir",
            "cannot locate a user unit directory. Set HOME and XDG_CONFIG_HOME to match the systemd user manager / 找不到使用者單元目錄，請將 HOME 和 XDG_CONFIG_HOME 設為與 systemd 使用者管理員相同",
        ))?;
    Ok(ResumeDir { dir, runtime })
}

fn current_resume_dir() -> Result<ResumeDir, WeftonError> {
    resume_dir(std::env::var_os("HOME").as_deref().map(Path::new))
}

pub fn user_units_dir() -> Option<PathBuf> {
    current_resume_dir().ok().map(|units| units.dir)
}

pub fn user_units_dir_for(home: &Path) -> PathBuf {
    resume_dir(Some(home)).map_or_else(|_| home.join(".config/systemd/user"), |units| units.dir)
}

pub fn resume_unit_path_for(home: &Path, data_dir: &Path) -> PathBuf {
    user_units_dir_for(home).join(resume_unit_name(data_dir))
}

pub fn resume_wants_link_path_for(home: &Path, data_dir: &Path) -> PathBuf {
    user_units_dir_for(home)
        .join("default.target.wants")
        .join(resume_unit_name(data_dir))
}

/// Resolve the unit and its link from the same manager observation.
fn resume_unit_paths(data_dir: &Path) -> Result<(PathBuf, PathBuf), WeftonError> {
    Ok(current_resume_dir()?.paths(data_dir))
}

/// Uninstall needs no manager when neither candidate has any files.
/// An uncertain lookup still requires a verified location and the caller's
/// independent ownership checks on the pinned entries.
pub fn resume_paths_for_uninstall(data: &Path) -> Result<Option<(PathBuf, PathBuf)>, WeftonError> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    for dir in resume_candidates(home.as_deref()) {
        let (unit, link) = ResumeDir { dir, runtime: None }.paths(data);
        for path in [unit, link] {
            if !matches!(std::fs::symlink_metadata(path), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
            {
                return resume_dir(home.as_deref()).map(|units| Some(units.paths(data)));
            }
        }
    }
    Ok(None)
}

pub fn resume_unit_path(data_dir: &Path) -> Option<PathBuf> {
    resume_unit_paths(data_dir).ok().map(|paths| paths.0)
}

pub fn resume_wants_link_path(data_dir: &Path) -> Option<PathBuf> {
    resume_unit_paths(data_dir).ok().map(|paths| paths.1)
}

fn valid_env_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Quote one argument for systemd `ExecStart=` / `ExecStopPost=`.
pub fn systemd_escape_arg(value: &str) -> Result<String, WeftonError> {
    systemd_quote(value, true)
}

fn systemd_quote(value: &str, expand_dollars: bool) -> Result<String, WeftonError> {
    if value.contains(['\0', '\r', '\n']) {
        return Err(invalid_err(
            "systemd_arg_invalid",
            "systemd command argument contains control characters",
        ));
    }
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '%' => out.push_str("%%"),
            '$' if expand_dollars => out.push_str("$$"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    Ok(out)
}

fn run_systemctl(runtime_dir: &str, args: &[&str], timeout: Duration) -> Option<BoundedOutcome> {
    let program = systemctl_program();
    if !Path::new(&program).is_file() {
        return None;
    }
    let outcome = run_bounded(BoundedSpec {
        program,
        args: std::iter::once("--user")
            .chain(args.iter().copied())
            .map(str::to_owned)
            .collect(),
        env: [("XDG_RUNTIME_DIR".into(), runtime_dir.into())].into(),
        cwd: "/".into(),
        stdin: BoundedStdin::Null,
        timeout,
        cleanup: Duration::from_secs(2),
        max_output: 64 * 1024,
        stdout_cap: 64 * 1024,
        stderr_cap: 4096,
        appcontainer_sid: None,
    });
    (!outcome.timed_out).then_some(outcome)
}

/// Parse `systemd 252 (252.26-1~deb12u1)` from `systemctl --version`.
fn parse_manager_version(text: &str) -> Option<u32> {
    let first = text.lines().next()?.trim();
    let rest = first.strip_prefix("systemd ")?;
    rest.split(|c: char| !c.is_ascii_digit())
        .next()
        .and_then(|n| n.parse::<u32>().ok())
}

/// Ask the user manager's version once, to leave out properties its
/// systemd does not know yet. `None` when it cannot be told.
fn manager_version(runtime_dir: &str) -> Option<u32> {
    let outcome = run_systemctl(runtime_dir, &["--version"], Duration::from_secs(5))?;
    if outcome.exit_code() != Some(0) {
        return None;
    }
    String::from_utf8(outcome.stdout)
        .ok()
        .and_then(|text| parse_manager_version(&text))
}

fn parse_show(text: &str) -> BTreeMap<&str, &str> {
    let mut map = BTreeMap::new();
    for line in text.lines() {
        if let Some((key, value)) = line.split_once('=') {
            map.insert(key, value);
        }
    }
    map
}

fn query_unit_with(runtime_dir: &str, service: &str) -> Option<RunnerUnitStatus> {
    if !is_own_runner_service(service) {
        return None;
    }
    let outcome = run_systemctl(
        runtime_dir,
        &[
            "show",
            "--property=LoadState",
            "--property=ActiveState",
            "--property=SubState",
            "--property=Result",
            "--property=MainPID",
            "--property=NRestarts",
            "--property=ExecMainExitTimestamp",
            "--property=KillMode",
            service,
        ],
        Duration::from_secs(5),
    )?;
    if outcome.exit_code() != Some(0) {
        return None;
    }
    let text = String::from_utf8(outcome.stdout).ok()?;
    let props = parse_show(&text);
    if props.get("LoadState") == Some(&"not-found") || props.is_empty() {
        return None;
    }
    let unit = service.strip_suffix(".service")?.to_string();
    let active_state = (*props.get("ActiveState").unwrap_or(&"")).to_string();
    let sub_state = (*props.get("SubState").unwrap_or(&"")).to_string();
    let result = (*props.get("Result").unwrap_or(&"")).to_string();
    let main_pid = props
        .get("MainPID")
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(0);
    let n_restarts = props
        .get("NRestarts")
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(0);
    let exit_timestamp = props
        .get("ExecMainExitTimestamp")
        .filter(|v| !v.is_empty())
        .map(|v| (*v).to_string());
    let kill_mode = props
        .get("KillMode")
        .filter(|v| !v.is_empty())
        .map(|v| (*v).to_string());
    Some(RunnerUnitStatus {
        unit,
        active_state,
        sub_state,
        result,
        main_pid,
        n_restarts,
        exit_timestamp,
        kill_mode,
    })
}

pub fn query_runner_unit(data_dir: &Path, project_id: &str) -> Option<RunnerUnitStatus> {
    let runtime = user_runtime_dir()?;
    let service = runner_service_name(data_dir, project_id);
    query_unit_with(&runtime, &service)
}

fn build_exec_stop_post(
    exe: &str,
    project_id: &str,
    data_dir: &Path,
) -> Result<String, WeftonError> {
    let root = canonical(data_dir);
    let root_str = root
        .to_str()
        .ok_or_else(|| invalid_err("systemd_arg_invalid", "data dir path must be UTF-8"))?;
    Ok(format!(
        "{} runner unit-stopped --project {} --actor {} --data-dir {}",
        systemd_escape_arg(exe)?,
        systemd_escape_arg(project_id)?,
        systemd_escape_arg("human:runner")?,
        systemd_escape_arg(root_str)?,
    ))
}

fn already_running_err(pid: u32) -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message: "the project's runner unit already runs".into(),
        details: BTreeMap::from([
            (
                "reason".into(),
                JsonValue::String("runner_unit_already_running".into()),
            ),
            (
                "pid".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                    u64::from(pid),
                )),
            ),
        ]),
    }
}

/// A loaded unit with a main process is somebody's live runner: never stop
/// it, never take its name. Only a unit with no live main may be cleared.
fn unit_main_is_live(status: &RunnerUnitStatus) -> bool {
    status.main_pid > 0
        && matches!(
            status.active_state.as_str(),
            "active" | "activating" | "reloading" | "deactivating"
        )
}

fn clear_stale_unit(runtime_dir: &str, service: &str) {
    let _ = run_systemctl(runtime_dir, &["stop", service], Duration::from_secs(15));
    let _ = run_systemctl(
        runtime_dir,
        &["reset-failed", service],
        Duration::from_secs(5),
    );
}

/// A single auto-restart delay is at most `RestartMaxDelaySec` (16 s);
/// 25 s covers it with room for the exec itself.
const PENDING_RESTART_TIMEOUT: Duration = Duration::from_secs(25);

fn start_wait_deadline(timeout: Duration) -> Instant {
    #[cfg(test)]
    if tests::EXPIRE_START_WAIT.replace(false) {
        return Instant::now();
    }
    Instant::now() + timeout
}

/// A unit with no live main whose restart is on its way (`activating` /
/// `auto-restart`, `MainPID=0`): systemd brings the runner back by itself.
fn unit_restart_pending(status: &RunnerUnitStatus) -> bool {
    status.main_pid == 0 && status.sub_state == "auto-restart"
}

enum PendingRestart {
    Live(u32),
    Gone,
    Timeout,
}

/// Wait (bounded) for a pending auto-restart's process to appear.
fn await_pending_restart(runtime_dir: &str, service: &str) -> PendingRestart {
    let deadline = start_wait_deadline(PENDING_RESTART_TIMEOUT);
    loop {
        match query_unit_with(runtime_dir, service) {
            Some(status) if status.main_pid > 0 => {
                return PendingRestart::Live(status.main_pid);
            }
            None => return PendingRestart::Gone,
            _ => {}
        }
        if Instant::now() >= deadline {
            // One last look: a restart that landed on the deadline counts.
            return match query_unit_with(runtime_dir, service) {
                Some(status) if status.main_pid > 0 => PendingRestart::Live(status.main_pid),
                None => PendingRestart::Gone,
                _ => PendingRestart::Timeout,
            };
        }
        std::thread::sleep(START_POLL_INTERVAL);
    }
}

fn start_timeout(service: &str, pending_restart: bool) -> WeftonError {
    let message = if pending_restart {
        format!("timed out waiting for {service} pending restart / 等待 {service} 自動重新啟動逾時")
    } else {
        format!(
            "timed out waiting for {service} MainPID / 等待 {service} 回報主程序編號（MainPID）逾時"
        )
    };
    io_err("runner_unit_start_timeout", message)
}

/// What a start does with a loaded unit that has no live main. A pending
/// auto-restart is never reset: systemd's count of crashes stays, so a
/// crashing runner still reaches its start limit instead of being kept
/// alive forever by queued work. Only a unit that really gave up (failed,
/// inactive) is cleared for the fresh start.
fn clear_or_await_stale_unit(
    runtime_dir: &str,
    service: &str,
    existing: &RunnerUnitStatus,
) -> Result<(), WeftonError> {
    if unit_restart_pending(existing) {
        return match await_pending_restart(runtime_dir, service) {
            PendingRestart::Live(pid) => Err(already_running_err(pid)),
            PendingRestart::Gone => Ok(()),
            PendingRestart::Timeout => Err(start_timeout(service, true)),
        };
    }
    clear_stale_unit(runtime_dir, service);
    Ok(())
}

fn stderr_refuses_property(stderr: &str) -> bool {
    let lower = stderr.to_lowercase();
    lower.contains("unknown")
        && (lower.contains("assign") || lower.contains("propert") || lower.contains("setting"))
}

fn stderr_already_loaded(stderr: &str) -> bool {
    stderr.to_lowercase().contains("already")
}

fn stderr_unit_not_loaded(stderr: &str, service: &str) -> bool {
    if service.is_empty() {
        return false;
    }
    let target = format!("unit {} not loaded", service.to_ascii_lowercase());
    stderr.to_ascii_lowercase().contains(&target)
}

/// The growing-backoff properties, only where the manager knows them
/// (systemd 254+). Everywhere else a plain `RestartSec` with systemd's own
/// start limit applies. An unknown version keeps them: the refusal
/// fallback below then starts without the optional ones instead.
fn optional_restart_properties(runtime_dir: &str) -> Vec<String> {
    let modern = manager_version(runtime_dir).is_none_or(|v| v >= RESTART_BACKOFF_MIN_VERSION);
    let mut props = Vec::new();
    if modern {
        props.push(format!("RestartSteps={RUNNER_RESTART_STEPS}"));
        props.push(format!("RestartMaxDelaySec={RUNNER_RESTART_MAX_DELAY_SEC}"));
    }
    props.extend(extra_optional_properties());
    props
}

/// Start the project's runner daemon inside its own systemd user unit.
/// Returns `Ok(None)` when no user manager is available. A unit whose main
/// process lives is never touched: that is `runner_unit_already_running`.
pub fn start_runner_unit(
    data_dir: &Path,
    project_id: &str,
    request: &ProcessSpawnRequest,
) -> Result<Option<RunnerUnitStart>, WeftonError> {
    let Some(runtime) = user_runtime_dir() else {
        return Ok(None);
    };
    let unit = runner_unit_name(data_dir, project_id);
    let service = format!("{unit}.service");
    if !is_own_runner_unit(&unit) {
        return Err(invalid_err(
            "runner_unit_invalid",
            "computed runner unit name is invalid",
        ));
    }
    // A live unit for this exact project is the runner: report it, never
    // stop it. Only a unit with no live main that really gave up (failed,
    // inactive) is cleared before the launch; a pending auto-restart is
    // waited out, never reset.
    if let Some(existing) = query_unit_with(&runtime, &service) {
        if unit_main_is_live(&existing) {
            return Err(already_running_err(existing.main_pid));
        }
        clear_or_await_stale_unit(&runtime, &service, &existing)?;
    }
    let stop_post = build_exec_stop_post(&request.command, project_id, data_dir)?;
    let description = format!(
        "Wefton runner for {}",
        project_id.replace(['\0', '\r', '\n'], " ")
    );
    let optional = optional_restart_properties(&runtime);
    let base_args = vec![
        "--user".to_string(),
        format!("--unit={unit}"),
        "--quiet".to_string(),
        "--no-ask-password".to_string(),
        format!("--description={description}"),
        format!("--working-directory={}", request.cwd.display()),
        "--property=Restart=on-failure".to_string(),
        format!("--property=RestartSec={RUNNER_RESTART_SEC}"),
        format!("--property=StartLimitIntervalSec={RUNNER_START_LIMIT_INTERVAL_SECS}"),
        format!("--property=StartLimitBurst={RUNNER_START_LIMIT_BURST}"),
        "--property=KillMode=process".to_string(),
        format!("--property=ExecStopPost={stop_post}"),
    ];
    let mut env: BTreeMap<String, String> = BTreeMap::new();
    env.insert("XDG_RUNTIME_DIR".into(), runtime.clone());
    let mut setenv_args = Vec::new();
    let environment = &request.environment;
    #[cfg(feature = "test-runtime")]
    let environment = &{
        let mut environment = environment.clone();
        crate::tree_supervision::test_owner::hand_on(&mut environment);
        environment
    };
    // UnsetEnvironment applies after manager inheritance, including on a
    // restart. Keep this mandatory even on the retry without backoff.
    let missing: Vec<_> = runner_folders()
        .filter(|key| !environment.contains_key(*key))
        .collect();
    if !missing.is_empty() {
        setenv_args.push(format!("--property=UnsetEnvironment={}", missing.join(" ")));
    }
    for (key, value) in environment {
        if valid_env_key(key) && key != RUNNER_UNIT_ENV {
            // systemd-run itself must reach a live bus: when the person's
            // runtime dir holds none (a relocated test value, a stale dir),
            // it connects at the real one instead. The unit always receives
            // the person's value.
            if key == "XDG_RUNTIME_DIR" && !std::path::Path::new(value).join("bus").exists() {
                setenv_args.push(format!("--setenv={key}={value}"));
                continue;
            }
            env.insert(key.clone(), value.clone());
            setenv_args.push(format!("--setenv={key}"));
        }
    }
    env.insert(RUNNER_UNIT_ENV.into(), unit.clone());
    setenv_args.push(format!("--setenv={RUNNER_UNIT_ENV}"));
    let program = systemd_run_program();
    let attempt = |with_optional: bool| {
        let mut args = base_args.clone();
        if with_optional {
            for prop in &optional {
                args.push(format!("--property={prop}"));
            }
        }
        args.extend(setenv_args.iter().cloned());
        args.push("--".to_string());
        args.push(request.command.clone());
        args.extend(request.argv.iter().cloned());
        run_bounded(BoundedSpec {
            program: program.clone(),
            args,
            env: env.clone(),
            cwd: "/".into(),
            stdin: BoundedStdin::Null,
            timeout: Duration::from_secs(15),
            cleanup: Duration::from_secs(2),
            max_output: 64 * 1024,
            stdout_cap: 64 * 1024,
            stderr_cap: 8 * 1024,
            appcontainer_sid: None,
        })
    };
    let mut used_optional = true;
    let outcome = attempt(true);
    let outcome = if outcome.exit_code() != Some(0) && !outcome.timed_out {
        let stderr = String::from_utf8_lossy(&outcome.stderr).into_owned();
        if stderr_refuses_property(&stderr) && !optional.is_empty() {
            // An older systemd (or an unknown property): start again
            // without the optional ones, and say so.
            wefton_foundation::eprintln_clean!(
                "wefton runner {project_id}: systemd refused optional restart properties ({}); started without them",
                stderr.trim().replace(['\r', '\n'], " ")
            );
            used_optional = false;
            attempt(false)
        } else {
            outcome
        }
    } else {
        outcome
    };
    if outcome.timed_out || outcome.exit_code() != Some(0) {
        let stderr = String::from_utf8_lossy(&outcome.stderr).into_owned();
        if stderr_already_loaded(&stderr) {
            // The name appeared between the look and the run: a live main
            // is the runner (already running); only a stale leftover is
            // cleared for one more attempt, and a pending auto-restart is
            // waited out, never reset.
            if let Some(existing) = query_unit_with(&runtime, &service) {
                if unit_main_is_live(&existing) {
                    return Err(already_running_err(existing.main_pid));
                }
                clear_or_await_stale_unit(&runtime, &service, &existing)?;
                let retry = attempt(used_optional);
                if !retry.timed_out && retry.exit_code() == Some(0) {
                    return wait_for_unit_main(&runtime, &service, &unit);
                }
                let retry_err = String::from_utf8_lossy(&retry.stderr).into_owned();
                if stderr_already_loaded(&retry_err)
                    && let Some(again) = query_unit_with(&runtime, &service)
                    && unit_main_is_live(&again)
                {
                    return Err(already_running_err(again.main_pid));
                }
                return Err(io_err(
                    "runner_unit_start_failed",
                    format!("systemd-run failed for {service}: {}", retry_err.trim()),
                ));
            }
        }
        return Err(io_err(
            "runner_unit_start_failed",
            format!("systemd-run failed for {service}: {}", stderr.trim()),
        ));
    }
    wait_for_unit_main(&runtime, &service, &unit)
}

/// Wait (bounded) for the fresh unit's main process to appear.
fn wait_for_unit_main(
    runtime_dir: &str,
    service: &str,
    unit: &str,
) -> Result<Option<RunnerUnitStart>, WeftonError> {
    let deadline = start_wait_deadline(START_WAIT_TIMEOUT);
    loop {
        if let Some(status) = query_unit_with(runtime_dir, service) {
            if status.main_pid > 0 {
                return Ok(Some(RunnerUnitStart {
                    unit: unit.to_string(),
                    pid: status.main_pid,
                }));
            }
            if matches!(status.active_state.as_str(), "failed" | "inactive") {
                // The unit exited quickly (for example, a refused claim or
                // an invalid launch); the starter decides (retry or report).
                return Err(io_err(
                    "runner_unit_exited",
                    format!(
                        "runner unit {service} ended during start (state={}, result={})",
                        status.active_state, status.result
                    ),
                ));
            }
        }
        if Instant::now() >= deadline {
            return Err(start_timeout(service, false));
        }
        std::thread::sleep(START_POLL_INTERVAL);
    }
}

/// Stop and reset the project's runner user unit. Returns `Ok(true)` when a
/// loaded unit was stopped/reset, `Ok(false)` when no manager or unit exists.
pub fn stop_runner_unit(data_dir: &Path, project_id: &str) -> Result<bool, WeftonError> {
    let Some(runtime) = user_runtime_dir() else {
        return Ok(false);
    };
    let service = runner_service_name(data_dir, project_id);
    if !is_own_runner_service(&service) {
        return Ok(false);
    }
    let Some(status) = query_unit_with(&runtime, &service) else {
        return Ok(false);
    };
    if matches!(
        status.active_state.as_str(),
        "active" | "activating" | "reloading" | "deactivating"
    ) {
        let outcome = run_systemctl(&runtime, &["stop", &service], Duration::from_secs(15))
            .ok_or_else(|| {
                io_err(
                    "runner_unit_stop_timeout",
                    format!("timed out stopping {service}"),
                )
            })?;
        if outcome.exit_code() != Some(0) {
            let stderr = String::from_utf8_lossy(&outcome.stderr);
            if stderr_unit_not_loaded(&stderr, &service) {
                return Ok(false);
            }
            return Err(io_err(
                "runner_unit_stop_failed",
                format!("systemctl stop failed for {service}: {}", stderr.trim()),
            ));
        }
    }
    let _ = run_systemctl(
        &runtime,
        &["reset-failed", &service],
        Duration::from_secs(5),
    );
    Ok(true)
}

fn resume_unit_header(data_dir: &Path) -> String {
    let root = canonical(data_dir);
    format!("{RESUME_UNIT_HEADER}# data-dir: {}\n", root.display())
}

pub fn resume_unit_content(exe: &Path, data_dir: &Path) -> Result<String, WeftonError> {
    let mut folders = String::new();
    for name in runner_folders() {
        if let Ok(value) = std::env::var(name) {
            // Environment= expands % specifiers, but leaves $ literal.
            let assignment = systemd_quote(&format!("{name}={value}"), false)?;
            folders.push_str(&format!("Environment={assignment}\n"));
        } else {
            folders.push_str(&format!("UnsetEnvironment={name}\n"));
        }
    }
    let unit = resume_unit(exe, data_dir, &folders)?;
    if unit.len() as u64 > MAX_UNIT {
        return Err(invalid_err(
            "resume_unit_invalid",
            "login unit exceeds 64 KiB",
        ));
    }
    Ok(unit)
}

const MAX_UNIT: u64 = 64 * 1024;

fn resume_unit(exe: &Path, data_dir: &Path, folders: &str) -> Result<String, WeftonError> {
    let root = canonical(data_dir);
    let exe_str = exe
        .to_str()
        .ok_or_else(|| invalid_err("resume_unit_invalid", "executable path must be UTF-8"))?;
    let root_str = root
        .to_str()
        .ok_or_else(|| invalid_err("resume_unit_invalid", "data dir path must be UTF-8"))?;
    let header = resume_unit_header(&root);
    let exec = format!(
        "{} runner resume --data-dir {}",
        systemd_escape_arg(exe_str)?,
        systemd_escape_arg(root_str)?,
    );
    Ok(format!(
        "{header}[Unit]\nDescription=Resume Wefton runners for {}\nAfter=default.target\n\n[Service]\nType=oneshot\n{folders}ExecStart={exec}\n\n[Install]\nWantedBy=default.target\n",
        root.display().to_string().replace(['\r', '\n'], " "),
    ))
}

/// A different shell may uninstall. Require the exact unit for this
/// executable and data folder, allowing only the generated folder
/// directives in order, or the original 0.1.0 unit without them.
pub fn matches_resume_unit(exe: &Path, data_dir: &Path, bytes: &[u8]) -> bool {
    if bytes.len() as u64 > MAX_UNIT {
        return false;
    }
    let (Ok(unit), Ok(template)) = (std::str::from_utf8(bytes), resume_unit(exe, data_dir, "\0"))
    else {
        return false;
    };
    let Some((before, after)) = template.split_once('\0') else {
        return false;
    };
    let Some(mut lines) = unit
        .strip_prefix(before)
        .and_then(|s| s.strip_suffix(after))
    else {
        return false;
    };
    if lines.is_empty() {
        return true;
    }
    for name in runner_folders() {
        let Some((line, rest)) = lines.split_once('\n') else {
            return false;
        };
        lines = rest;
        if line == format!("UnsetEnvironment={name}") {
            continue;
        }
        let Some(value) = line
            .strip_prefix(&format!("Environment=\"{name}="))
            .and_then(|s| s.strip_suffix('"'))
        else {
            return false;
        };
        let mut chars = value.chars();
        while let Some(ch) = chars.next() {
            match ch {
                '"' | '\r' | '\0' => return false,
                '%' if chars.next() != Some('%') => return false,
                '\\' if !matches!(chars.next(), Some('\\' | '"')) => return false,
                _ => {}
            }
        }
    }
    lines.is_empty()
}

fn atomic_write_file(path: &Path, content: &[u8], private: bool) -> Result<(), WeftonError> {
    let parent = path
        .parent()
        .ok_or_else(|| io_err("resume_unit_write_failed", "unit path has no parent"))?;
    std::fs::create_dir_all(parent)
        .map_err(|e| io_err("resume_unit_write_failed", format!("create dir: {e}")))?;
    let dir_flags = if private {
        libc::O_DIRECTORY | libc::O_NOFOLLOW
    } else {
        libc::O_DIRECTORY
    };
    let dir_file = std::fs::File::options()
        .read(true)
        .custom_flags(dir_flags)
        .open(parent)
        .map_err(|e| io_err("resume_unit_write_failed", format!("open dir: {e}")))?;
    if private {
        dir_file
            .set_permissions(std::fs::Permissions::from_mode(0o700))
            .map_err(|e| io_err("resume_unit_write_failed", format!("chmod dir: {e}")))?;
    }
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("unit");
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let tmp = parent.join(format!(".{file_name}.tmp.{}.{nonce}", std::process::id()));
    let mode = if private { 0o600 } else { 0o644 };
    let write_res = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .custom_flags(libc::O_NOFOLLOW)
            .mode(mode)
            .open(&tmp)?;
        file.write_all(content)?;
        file.set_permissions(std::fs::Permissions::from_mode(mode))?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path)?;
        dir_file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(io_err(
            "resume_unit_write_failed",
            format!("write {}: {err}", path.display()),
        ));
    }
    Ok(())
}

fn real_passwd_home() -> Option<PathBuf> {
    #[allow(unsafe_code)]
    unsafe {
        let pw = libc::getpwuid(libc::geteuid());
        if pw.is_null() || (*pw).pw_dir.is_null() {
            return None;
        }
        let dir = std::ffi::CStr::from_ptr((*pw).pw_dir).to_str().ok()?;
        (!dir.is_empty()).then(|| PathBuf::from(dir))
    }
}

/// Proof of ownership for a persistent login-resume unit file.
pub fn is_owned_resume_unit(path: &Path, data_dir: &Path) -> bool {
    let expected_name = resume_unit_name(data_dir);
    if path.file_name().and_then(|n| n.to_str()) != Some(expected_name.as_str()) {
        return false;
    }
    use std::io::Read;
    let Ok(file) = std::fs::File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    else {
        return false;
    };
    let Ok(meta) = file.metadata() else {
        return false;
    };
    #[allow(unsafe_code)]
    let uid = unsafe { libc::geteuid() };
    if !meta.is_file() || meta.uid() != uid || meta.len() > MAX_UNIT {
        return false;
    }
    let mut text = String::new();
    file.take(MAX_UNIT + 1).read_to_string(&mut text).is_ok()
        && text.len() as u64 <= MAX_UNIT
        && text.starts_with(&resume_unit_header(data_dir))
}

fn link_points_to(link: &Path, target: &Path) -> bool {
    std::fs::read_link(link).is_ok_and(|dest| dest == target)
}

pub fn resume_unit_installed(data_dir: &Path) -> bool {
    let Ok((unit, link)) = resume_unit_paths(data_dir) else {
        return false;
    };
    is_owned_resume_unit(&unit, data_dir) && link_points_to(&link, &unit)
}

pub fn install_resume_unit(exe: &Path, data_dir: &Path) -> Result<PathBuf, WeftonError> {
    install_in(&current_resume_dir()?, exe, data_dir)
}

fn install_in(units: &ResumeDir, exe: &Path, data_dir: &Path) -> Result<PathBuf, WeftonError> {
    let (unit, link) = units.paths(data_dir);
    if std::fs::symlink_metadata(&unit).is_ok() && !is_owned_resume_unit(&unit, data_dir) {
        return Err(io_err(
            "resume_unit_unowned",
            format!("refusing to overwrite unowned unit {}", unit.display()),
        ));
    }
    let content = resume_unit_content(exe, data_dir)?;
    atomic_write_file(&unit, content.as_bytes(), false)?;
    if let Some(wants) = link.parent() {
        std::fs::create_dir_all(wants)
            .map_err(|e| io_err("resume_unit_write_failed", format!("create wants dir: {e}")))?;
    }
    if std::fs::symlink_metadata(&link).is_ok() {
        if !link_points_to(&link, &unit) {
            return Err(io_err(
                "resume_unit_unowned",
                format!("refusing to replace unowned link {}", link.display()),
            ));
        }
    } else {
        std::os::unix::fs::symlink(&unit, &link)
            .map_err(|e| io_err("resume_unit_write_failed", format!("symlink wants: {e}")))?;
    }
    units.reload()?;
    Ok(unit)
}

/// Remove the persistent login-resume unit for `data_dir` only if ownership
/// matches. Returns `Ok(true)` when a unit or its wants symlink was removed.
pub fn remove_resume_unit(data_dir: &Path) -> Result<bool, WeftonError> {
    remove_in(&current_resume_dir()?, data_dir)
}

fn remove_in(units: &ResumeDir, data_dir: &Path) -> Result<bool, WeftonError> {
    let (unit, link) = units.paths(data_dir);
    let mut removed = false;
    let unit_exists = std::fs::symlink_metadata(&unit).is_ok();
    if unit_exists && !is_owned_resume_unit(&unit, data_dir) {
        return Ok(false);
    }
    if link_points_to(&link, &unit) {
        match std::fs::remove_file(&link) {
            Ok(()) => removed = true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(io_err(
                    "resume_unit_remove_failed",
                    format!("remove link: {e}"),
                ));
            }
        }
    }
    if unit_exists {
        match std::fs::remove_file(&unit) {
            Ok(()) => removed = true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(io_err(
                    "resume_unit_remove_failed",
                    format!("remove unit: {e}"),
                ));
            }
        }
    }
    // An interruption or a failed reload can leave both paths absent.
    // Repeating disable must still finish the reload.
    units.reload()?;
    Ok(removed)
}

pub fn start_at_login_setting_path(data_dir: &Path) -> PathBuf {
    data_dir.join("config").join("runner-login.json")
}

/// Default is on (`true`).
pub fn start_at_login_enabled(data_dir: &Path) -> bool {
    let path = start_at_login_setting_path(data_dir);
    let Ok(text) = std::fs::read_to_string(path) else {
        return true;
    };
    !text.contains("\"startAtLogin\":false") && !text.contains("\"startAtLogin\": false")
}

pub fn set_start_at_login(exe: &Path, data_dir: &Path, enabled: bool) -> Result<bool, WeftonError> {
    let units = current_resume_dir()?;
    let path = start_at_login_setting_path(data_dir);
    let body = if enabled {
        "{\"startAtLogin\":true}\n"
    } else {
        "{\"startAtLogin\":false}\n"
    };
    atomic_write_file(&path, body.as_bytes(), true)?;
    if enabled {
        install_in(&units, exe, data_dir)?;
        Ok(true)
    } else {
        remove_in(&units, data_dir)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LingerStatus {
    Enabled,
    Disabled { user: String },
    Unknown { user: String },
}

pub fn current_username() -> String {
    for key in ["USER", "LOGNAME"] {
        if let Ok(value) = std::env::var(key)
            && !value.is_empty()
            && !value.chars().any(char::is_whitespace)
        {
            return value;
        }
    }
    #[allow(unsafe_code)]
    let uid = unsafe { libc::geteuid() };
    uid.to_string()
}

/// Read-only check of systemd lingering. Never modifies lingering.
pub fn check_linger() -> LingerStatus {
    let user = current_username();
    if !Path::new(LOGINCTL).is_file() {
        return LingerStatus::Unknown { user };
    }
    let outcome = run_bounded(BoundedSpec {
        program: LOGINCTL.into(),
        args: vec![
            "show-user".into(),
            user.clone(),
            "--property=Linger".into(),
            "--value".into(),
        ],
        env: BTreeMap::new(),
        cwd: "/".into(),
        stdin: BoundedStdin::Null,
        timeout: Duration::from_secs(5),
        cleanup: Duration::from_secs(2),
        max_output: 4096,
        stdout_cap: 4096,
        stderr_cap: 4096,
        appcontainer_sid: None,
    });
    if outcome.timed_out || outcome.exit_code() != Some(0) {
        return LingerStatus::Unknown { user };
    }
    match String::from_utf8_lossy(&outcome.stdout).trim() {
        "yes" => LingerStatus::Enabled,
        "no" => LingerStatus::Disabled { user },
        _ => LingerStatus::Unknown { user },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_names_distinguish_data_dirs_and_reject_foreign_names() {
        let a = runner_unit_name(Path::new("/tmp/a"), "demo");
        let b = runner_unit_name(Path::new("/tmp/b"), "demo");
        assert_ne!(a, b);
        assert!(is_own_runner_unit(&a));
        assert!(is_own_runner_unit(&b));
        assert!(!is_own_runner_unit("ssh.service"));
        assert!(!is_own_runner_unit("wefton-bwrap-1-2"));
        assert!(!is_own_runner_unit("wefton-runner-"));

        let ra = resume_unit_name(Path::new("/tmp/a"));
        let rb = resume_unit_name(Path::new("/tmp/b"));
        assert_ne!(ra, rb);
        assert!(is_own_resume_unit(&ra));
        assert!(is_own_resume_unit(&rb));
        assert!(!is_own_resume_unit("wefton-runner-abc.service"));
        assert!(!is_own_resume_unit("wefton-resume-ZZZZZZZZZZZZ.service"));
    }

    #[test]
    fn start_timeouts_name_the_unit_and_wait_in_both_languages() {
        let service = "wefton-runner-demo.service";
        for (pending, english, chinese) in [
            (true, "pending restart", "自動重新啟動"),
            (false, "MainPID", "主程序編號"),
        ] {
            let error = start_timeout(service, pending);
            let (en, zh) = error.message.split_once(" / ").unwrap();
            assert!(en.contains(service) && en.contains(english));
            assert!(zh.contains(service) && zh.contains(chinese) && zh.contains("逾時"));
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("runner_unit_start_timeout".into()))
            );
        }
    }

    #[test]
    fn no_manager_lines_name_the_cause_and_the_cost_in_both_languages() {
        for line in [
            detached_without_manager_line("/usr/bin/systemctl is missing"),
            resume_unit_without_manager_line("socket not found under /run/user/1"),
        ] {
            assert!(line.contains("/"), "{line}");
            assert!(line.contains("systemd"), "{line}");
            assert!(
                line.contains("will not restart after a crash or a reboot")
                    || line.contains("nothing restarts the runner after a crash or a reboot"),
                "{line}"
            );
            assert!(line.contains("當機或重開機後"), "{line}");
            assert!(line.contains("使用者管理員"), "{line}");
            assert!(
                line.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
                "{line}"
            );
        }
        assert!(detached_without_manager_line("x").contains("starts detached"));
        assert!(resume_unit_without_manager_line("x").contains("login resume unit was written"));
    }

    #[test]
    fn systemd_escape_quotes_special_chars_and_rejects_newlines() {
        assert_eq!(
            systemd_escape_arg("/path with spaces/a\"b\\c%d$e").unwrap(),
            "\"/path with spaces/a\\\"b\\\\c%%d$$e\""
        );
        assert!(systemd_escape_arg("bad\nline").is_err());
        assert!(systemd_escape_arg("bad\0nul").is_err());
    }

    #[test]
    fn resume_unit_content_includes_ownership_header_and_wanted_by() {
        let text =
            resume_unit_content(Path::new("/usr/bin/wefton"), Path::new("/data/one")).unwrap();
        assert!(text.starts_with(RESUME_UNIT_HEADER));
        assert!(text.contains("# data-dir: /data/one\n"));
        assert!(text.contains("WantedBy=default.target"));
        assert!(text.contains("runner resume --data-dir"));
    }

    #[test]
    fn login_folders_keep_unit_ownership_exact_across_shells_and_upgrades() {
        let exe = Path::new("/usr/bin/wefton");
        let data = Path::new("/data/one");
        let matches = |text: &str| matches_resume_unit(exe, data, text.as_bytes());
        assert!(matches(&resume_unit(exe, data, "").unwrap()));
        let value = systemd_quote("XDG_DATA_HOME=/path with spaces/a\"b\\c%d$e", false).unwrap();
        assert_eq!(value, r#""XDG_DATA_HOME=/path with spaces/a\"b\\c%%d$e""#);
        let mut env = String::from("Environment=\"HOME=/srv/test\"\n");
        for name in runner_folders().skip(1) {
            if name == "XDG_DATA_HOME" {
                env.push_str(&format!("Environment={value}\n"));
            } else {
                env.push_str(&format!("UnsetEnvironment={name}\n"));
            }
        }
        let text = resume_unit(exe, data, &env).unwrap();
        assert!(matches(&text));
        for edited in [
            text.replace("/usr/bin/wefton", "/usr/bin/other"),
            text.replace("%%d", "%d"),
            text.replace("HOME=/srv/test", "HOME=/srv/test\" \"OTHER=1"),
            text.replace("XDG_DATA_HOME", "OTHER"),
            text.replace("ExecStart=", "Environment=OTHER=1\nExecStart="),
            text.replace("UnsetEnvironment=XDG_STATE_HOME\n", ""),
            format!("{text}# personal\n"),
        ] {
            assert!(!matches(&edited), "{edited}");
        }
    }

    #[test]
    fn runner_folders_leave_the_session_folder_to_the_manager() {
        assert!(!runner_folders().any(|name| name == "XDG_RUNTIME_DIR"));
        for name in ["HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "CODEX_HOME"] {
            assert!(runner_folders().any(|folder| folder == name), "{name}");
        }
    }

    #[test]
    fn manager_version_parses_systemd_version_line() {
        assert_eq!(
            parse_manager_version("systemd 252 (252.26-1~deb12u1)\n+PAM +AUDIT"),
            Some(252)
        );
        assert_eq!(parse_manager_version("systemd 257 (257-1)"), Some(257));
        assert_eq!(parse_manager_version("systemd 254"), Some(254));
        assert_eq!(parse_manager_version("garbage"), None);
        assert_eq!(parse_manager_version(""), None);
    }

    /// Stand-in user manager: fake `systemctl`/`systemd-run` scripts that
    /// answer like an old (252, refuses the 254 properties) or a new
    /// systemd. Process-wide env under one mutex, removed on drop.
    struct Standin {
        _guard: std::sync::MutexGuard<'static, ()>,
        _temp: tempfile::TempDir,
        _socket: std::os::unix::net::UnixListener,
        args_log: PathBuf,
    }

    static STANDIN_ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());

    impl Standin {
        /// `version`: first line number faked for `systemctl --version`.
        /// `show`: evolving, always active, pending restart or never loaded.
        /// `refuse`: shell `case` patterns the fake run refuses, `|`-joined.
        fn new(version: &str, show: &str, refuse: &str) -> Self {
            let guard = STANDIN_ENV.lock().unwrap();
            let temp = tempfile::tempdir().unwrap();
            let rt = temp.path().join("rt");
            std::fs::create_dir_all(&rt).unwrap();
            let socket = std::os::unix::net::UnixListener::bind(rt.join("bus")).unwrap();
            let state = temp.path().join("show_count");
            let ctl = temp.path().join("systemctl");
            let show_body = if show == "pending_restart" {
                "echo 'LoadState=loaded\nActiveState=activating\nSubState=auto-restart\nMainPID=0'"
                    .to_string()
            } else if show == "never_loaded" {
                "echo 'LoadState=not-found'".to_string()
            } else if show == "always_active" {
                "echo \"LoadState=loaded\"\n  echo \"ActiveState=active\"\n  echo \"SubState=running\"\n  echo \"Result=success\"\n  echo \"MainPID=424242\"\n  echo \"NRestarts=0\"\n  echo \"ExecMainExitTimestamp=\"\n  echo \"KillMode=process\"".to_string()
            } else {
                format!(
                    "n=$(cat \"{}\" 2>/dev/null || echo 0); n=$((n+1)); echo \"$n\" > \"{}\"\n  if [ \"$n\" -ge 2 ]; then\n    echo \"LoadState=loaded\"\n    echo \"ActiveState=active\"\n    echo \"SubState=running\"\n    echo \"Result=success\"\n    echo \"MainPID=424242\"\n    echo \"NRestarts=0\"\n    echo \"ExecMainExitTimestamp=\"\n    echo \"KillMode=process\"\n  else\n    echo \"LoadState=not-found\"\n  fi",
                    state.display(),
                    state.display()
                )
            };
            std::fs::write(
                &ctl,
                format!(
                    "#!/bin/sh\nif [ \"$2\" = \"--version\" ]; then echo \"systemd {version} (stand-in)\"; exit 0; fi\nif [ \"$2\" = \"show\" ]; then\n  {show_body}\n  exit 0\nfi\nexit 0\n"
                ),
            )
            .unwrap();
            let run = temp.path().join("systemd-run");
            let refuse_arms = refuse
                .split('|')
                .filter(|p| !p.is_empty())
                .map(|p| format!("{p}) echo \"Unknown assignment: $a\" >&2; exit 1;;"))
                .collect::<Vec<_>>()
                .join("\n    ");
            std::fs::write(
                &run,
                format!(
                    "#!/bin/sh\necho \"$@\" >> \"{}\"\nfor a in \"$@\"; do\n  case \"$a\" in\n    {refuse_arms}\n  esac\ndone\nexit 0\n",
                    temp.path().join("run_args").display()
                ),
            )
            .unwrap();
            for path in [&ctl, &run] {
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
            }
            let args_log = temp.path().join("run_args");
            #[allow(unsafe_code)]
            // SAFETY: under STANDIN_ENV, and only these tests read these names.
            unsafe {
                std::env::set_var("WEFTON_TEST_SYSTEMD_RUN", &run);
                std::env::set_var("WEFTON_TEST_SYSTEMCTL", &ctl);
                std::env::set_var("WEFTON_TEST_XDG_RUNTIME_DIR", &rt);
            }
            Standin {
                _guard: guard,
                _temp: temp,
                _socket: socket,
                args_log,
            }
        }

        fn run_calls(&self) -> Vec<String> {
            std::fs::read_to_string(&self.args_log)
                .unwrap_or_default()
                .lines()
                .map(str::to_string)
                .collect()
        }

        fn data_dir(&self) -> PathBuf {
            let data = self._temp.path().join("data");
            std::fs::create_dir_all(&data).unwrap();
            data
        }
    }

    impl Drop for Standin {
        fn drop(&mut self) {
            #[allow(unsafe_code)]
            // SAFETY: under STANDIN_ENV, and only these tests read these names.
            unsafe {
                for key in [
                    "WEFTON_TEST_SYSTEMD_RUN",
                    "WEFTON_TEST_SYSTEMCTL",
                    "WEFTON_TEST_XDG_RUNTIME_DIR",
                    "WEFTON_TEST_EXTRA_SYSTEMD_PROPS",
                    "WEFTON_TEST_RUNNER_OWNER",
                ] {
                    std::env::remove_var(key);
                }
            }
        }
    }

    fn standin_request(cwd: PathBuf) -> wefton_execution_ports::process::ProcessSpawnRequest {
        wefton_execution_ports::process::ProcessSpawnRequest {
            command: "/bin/true".into(),
            argv: Vec::new(),
            cwd,
            environment: Default::default(),
            controls: wefton_execution_ports::process::SpawnControls::none(),
            deadline: wefton_contracts::platform_records::PlatformDeadline {
                operation_id: "standin".into(),
                phase: "spawn".into(),
                remaining_ms: 10_000,
                absolute_not_after_utc: None,
                clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
            },
        }
    }

    #[test]
    fn start_omits_254_properties_on_252_and_succeeds() {
        // A stand-in that answers like Debian 12's systemd 252: the 254
        // properties are left out up front, so one call starts the unit.
        let standin = Standin::new("252", "evolving", "*RestartSteps=*|*RestartMaxDelaySec=*");
        let data = standin.data_dir();
        let started = start_runner_unit(&data, "project_252", &standin_request(data.clone()))
            .expect("start on 252")
            .expect("manager available");
        assert_eq!(started.pid, 424242);
        let calls = standin.run_calls();
        assert_eq!(calls.len(), 1, "one systemd-run call: {calls:?}");
        assert!(
            !calls[0].contains("RestartSteps") && !calls[0].contains("RestartMaxDelaySec"),
            "254 properties must be omitted on 252: {}",
            calls[0]
        );
        assert!(
            calls[0].contains("RestartSec=1s"),
            "plain RestartSec: {}",
            calls[0]
        );
    }

    #[test]
    fn start_keeps_growing_backoff_on_modern_systemd() {
        let standin = Standin::new("257", "evolving", "");
        let data = standin.data_dir();
        let started = start_runner_unit(&data, "project_257", &standin_request(data.clone()))
            .expect("start on 257")
            .expect("manager available");
        assert_eq!(started.pid, 424242);
        let calls = standin.run_calls();
        assert_eq!(calls.len(), 1, "one systemd-run call: {calls:?}");
        assert!(
            calls[0].contains("RestartSteps=4") && calls[0].contains("RestartMaxDelaySec=16s"),
            "growing backoff on 254+: {}",
            calls[0]
        );
    }

    #[cfg(feature = "test-runtime")]
    #[test]
    fn start_hands_the_test_owner_to_the_systemd_runner() {
        let standin = Standin::new("257", "evolving", "");
        let data = standin.data_dir();
        // SAFETY: the stand-in holds STANDIN_ENV and restores the test variables on drop.
        #[allow(unsafe_code)]
        unsafe {
            std::env::set_var("WEFTON_TEST_RUNNER_OWNER", "123:456");
        }
        start_runner_unit(&data, "project_owned", &standin_request(data.clone()))
            .expect("start owned unit")
            .expect("manager available");
        let calls = standin.run_calls();
        assert_eq!(calls.len(), 1);
        assert!(calls[0].contains("--setenv=WEFTON_TEST_RUNNER_OWNER"));
    }

    #[test]
    fn start_without_optional_properties_when_the_manager_refuses_one() {
        // An invented property the stand-in refuses like 252 refuses the
        // 254 ones: the start is tried again without the optional ones.
        let standin = Standin::new("257", "evolving", "*X-Wefton-Invented-*");
        #[allow(unsafe_code)]
        // SAFETY: under STANDIN_ENV, and only these tests read this name.
        unsafe {
            std::env::set_var("WEFTON_TEST_EXTRA_SYSTEMD_PROPS", "X-Wefton-Invented-1=1");
        }
        let data = standin.data_dir();
        let started = start_runner_unit(&data, "project_inv", &standin_request(data.clone()))
            .expect("start with fallback")
            .expect("manager available");
        assert_eq!(started.pid, 424242);
        let calls = standin.run_calls();
        assert_eq!(calls.len(), 2, "refused, then started again: {calls:?}");
        let unset = format!(
            "UnsetEnvironment={}",
            runner_folders().collect::<Vec<_>>().join(" ")
        );
        assert!(calls.iter().all(|call| call.contains(&unset)));
        assert!(calls.iter().all(|call| !call.contains("XDG_RUNTIME_DIR")));
        assert!(
            calls[0].contains("X-Wefton-Invented-1"),
            "first tries it: {}",
            calls[0]
        );
        assert!(
            !calls[1].contains("X-Wefton-Invented-1")
                && !calls[1].contains("RestartSteps")
                && !calls[1].contains("RestartMaxDelaySec"),
            "second starts without the optional ones: {}",
            calls[1]
        );
    }

    thread_local! {
        // Expire only the next wait on this thread, after the normal status query.
        pub(super) static EXPIRE_START_WAIT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    #[test]
    fn runner_start_timeouts_name_the_unit_and_wait_in_both_languages() {
        for (show, english, chinese, launches) in [
            ("pending_restart", "pending restart", "自動重新啟動", 0),
            ("never_loaded", "MainPID", "主程序", 1),
        ] {
            let standin = Standin::new("257", show, "");
            let data = standin.data_dir();
            let service = runner_service_name(&data, "project_timeout");
            EXPIRE_START_WAIT.set(true);
            let error = start_runner_unit(&data, "project_timeout", &standin_request(data.clone()))
                .expect_err("the unit never supplies a main process");
            assert_eq!(standin.run_calls().len(), launches);
            assert_eq!(error.code, ErrorCode::IoError);
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("runner_unit_start_timeout".into()))
            );
            let (en, zh) = error.message.split_once(" / ").expect("bilingual timeout");
            assert!(en.contains(&service) && en.contains("timed out") && en.contains(english));
            assert!(zh.contains(&service) && zh.contains("逾時") && zh.contains(chinese));
        }
    }

    #[test]
    fn live_unit_reports_already_running_and_is_never_stopped() {
        let standin = Standin::new("257", "always_active", "");
        let data = standin.data_dir();
        let error = start_runner_unit(&data, "project_live", &standin_request(data.clone()))
            .expect_err("a live unit is already running");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("runner_unit_already_running".into())),
            "{error:?}"
        );
        assert!(
            standin.run_calls().is_empty(),
            "no systemd-run call against a live unit"
        );
    }

    #[test]
    fn stop_treats_not_loaded_unit_as_already_stopped() {
        assert!(stderr_unit_not_loaded(
            "Failed to stop wefton-runner-x.service: Unit wefton-runner-x.service not loaded.",
            "wefton-runner-x.service",
        ));
        assert!(!stderr_unit_not_loaded(
            "Failed to stop wefton-runner-x.service: Unit other.service not loaded.",
            "wefton-runner-x.service",
        ));
        assert!(!stderr_unit_not_loaded(
            "Failed to stop wefton-runner-x.service: Unit wefton-runner-x2.service not loaded.",
            "wefton-runner-x.service",
        ));
        assert!(!stderr_unit_not_loaded(
            "Failed to stop wefton-runner-x.service: Unit wefton-runner-x.service.d not loaded.",
            "wefton-runner-x.service",
        ));
        assert!(!stderr_unit_not_loaded(
            "Failed to stop wefton-runner-x.service: not loaded.",
            "wefton-runner-x.service",
        ));
        assert!(!stderr_unit_not_loaded(
            "Failed to stop: Permission denied",
            "wefton-runner-x.service",
        ));
        assert!(!stderr_unit_not_loaded("Unit  not loaded.", "",));
        let standin = Standin::new("257", "always_active", "");
        let ctl = standin._temp.path().join("systemctl");
        std::fs::write(
            &ctl,
            "#!/bin/sh\nif [ \"$2\" = \"show\" ]; then\n  echo \"LoadState=loaded\"\n  echo \"ActiveState=active\"\n  echo \"SubState=running\"\n  echo \"Result=success\"\n  echo \"MainPID=424242\"\n  echo \"NRestarts=0\"\n  echo \"ExecMainExitTimestamp=\"\n  echo \"KillMode=process\"\n  exit 0\nfi\nif [ \"$2\" = \"stop\" ]; then\n  echo \"Failed to stop $3: Unit $3 not loaded.\" >&2\n  exit 5\nfi\nexit 0\n",
        )
        .unwrap();
        std::fs::set_permissions(&ctl, std::fs::Permissions::from_mode(0o700)).unwrap();
        let data = standin.data_dir();
        assert!(!stop_runner_unit(&data, "project_gone").unwrap());
        std::fs::write(
            &ctl,
            "#!/bin/sh\nif [ \"$2\" = \"show\" ]; then\n  echo \"LoadState=loaded\"\n  echo \"ActiveState=active\"\n  echo \"SubState=running\"\n  echo \"Result=success\"\n  echo \"MainPID=424242\"\n  echo \"NRestarts=0\"\n  echo \"ExecMainExitTimestamp=\"\n  echo \"KillMode=process\"\n  exit 0\nfi\nif [ \"$2\" = \"stop\" ]; then\n  echo \"Failed to stop $3: Unit other.service not loaded.\" >&2\n  exit 5\nfi\nexit 0\n",
        )
        .unwrap();
        std::fs::set_permissions(&ctl, std::fs::Permissions::from_mode(0o700)).unwrap();
        let err = stop_runner_unit(&data, "project_other")
            .expect_err("not loaded for another unit must fail stop");
        assert_eq!(
            err.details.get("reason"),
            Some(&JsonValue::String("runner_unit_stop_failed".into())),
            "{err:?}"
        );
    }

    #[test]
    fn install_and_remove_resume_unit_checks_ownership() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let xdg = tmp.path().join("cfg");
        // Use helper functions directly against our own temp unit dir to avoid
        // mutating process-wide env vars across parallel tests.
        let unit_dir = xdg.join("systemd/user");
        let unit = unit_dir.join(resume_unit_name(&data));
        let content = resume_unit_content(Path::new("/usr/bin/wefton"), &data).unwrap();
        atomic_write_file(&unit, content.as_bytes(), false).unwrap();
        assert!(is_owned_resume_unit(&unit, &data));
        assert!(!is_owned_resume_unit(&unit, &tmp.path().join("other")));

        // Tamper header: ownership proof fails.
        std::fs::write(&unit, "[Unit]\nDescription=foreign\n").unwrap();
        assert!(!is_owned_resume_unit(&unit, &data));
    }
}
