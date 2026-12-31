mod install_path;
mod install_stage;
mod install_switch;
mod todo_setup_failure;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_execution_ports::process::{ProcessPort, ProcessSpawnRequest};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::core_ids::{new_id, opaque_id_text};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryIdentity, EntryKind, FilesystemBoundary, FilesystemPort, OwnedEntry,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallPhase {
    Detect,
    Stage,
    Verify,
    Switch,
    Rollback,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallProgress {
    pub phase: crate::install::InstallPhase,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdatePlanKind {
    Fresh,
    Same,
    Older,
    Update,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdatePlan {
    pub kind: crate::install::UpdatePlanKind,
    pub current: Option<String>,
    pub candidate: String,
    pub dir: Option<std::path::PathBuf>,
    pub resume: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateExit {
    Ok,
    Same,
    Older,
    RolledBack,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedCheck {
    pub ok: bool,
    pub code: Option<String>,
}

const POINTER: &str = ".wefton-active-version";
const VERSIONS: &str = "versions";
const STATE: &str = ".wefton-update.json";
const STATE_PREV: &str = ".wefton-update.previous.json";
const MARKER: &str = ".wefton-install.json";
const STAGE_PREFIX: &str = ".wefton-install-";
const TEMP_PREFIX: &str = ".wefton-tmp-";
const EXCLUDED: [&str; 4] = ["node_modules", ".git", ".wefton-data", MARKER];
const CHECK_MS: u64 = 120_000;
const CLOSE_MS: u64 = 10_000;
const ELEVATED_CANCELLED: i32 = 1223;
const SYSTEM_DIR: &str = "C:\\Windows\\System32";
const PROGRESS_COLLECTION: &str = "setup_progress";
const PROGRESS_ID: &str = "setup-progress";
const OWNER_REF: &str = "wefton-setup-install";

type Res<T> = Result<T, wefton_foundation::core_error::WeftonError>;

fn fail(code: ErrorCode, message: impl Into<String>) -> WeftonError {
    let held = wefton_foundation::redact::held_value_registry();
    wefton_error(code, &message.into(), &BTreeMap::new(), &held)
}

fn emit(on_progress: &mut dyn FnMut(InstallProgress), phase: InstallPhase) {
    on_progress(InstallProgress {
        phase,
        elapsed_ms: 0,
    });
}

fn all_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

fn valid_version(v: &str) -> bool {
    let parts: Vec<&str> = v.splitn(3, '.').collect();
    if parts.len() != 3 || !all_digits(parts[0]) || !all_digits(parts[1]) {
        return false;
    }
    let end = parts[2]
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(parts[2].len());
    let (num, rest) = parts[2].split_at(end);
    all_digits(num)
        && (rest.is_empty()
            || (matches!(rest.as_bytes().first(), Some(b'.' | b'+' | b'-'))
                && rest.len() > 1
                && rest[1..]
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '-'))))
}

fn core_version(v: &str) -> String {
    v.chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect()
}

fn version_dir_name(v: &str) -> Res<String> {
    if !valid_version(v) {
        return Err(fail(
            ErrorCode::InvalidInput,
            format!("Refused: unsupported version in the active-version record: {v}"),
        ));
    }
    Ok(v.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect())
}

fn hex_of(prefix: &str) -> Res<String> {
    let id = new_id(prefix)?;
    let text = opaque_id_text(&id);
    Ok(text
        .split_once('_')
        .map_or(text, |(_, hex)| hex)
        .to_string())
}

fn valid_payload_name(rel: &str) -> bool {
    !rel.is_empty()
        && !rel.contains(['\\', ':', '\0'])
        && rel
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

struct Dir {
    root: PathBuf,
    b: Box<dyn FilesystemBoundary>,
}

impl Dir {
    fn path(&self, rel: &str) -> String {
        self.root.join(rel).display().to_string()
    }

    fn linked(&self, rel: &str) -> WeftonError {
        fail(
            ErrorCode::Forbidden,
            format!("Refused: linked entry: {}", self.path(rel)),
        )
    }

    fn stat(&self, rel: &str) -> Res<Option<EntryIdentity>> {
        self.b.stat(Path::new(rel)).map_err(|_| self.linked(rel))
    }

    fn is_dir(&self, rel: &str) -> Res<bool> {
        Ok(matches!(self.stat(rel)?, Some(id) if matches!(id.kind, EntryKind::Directory)))
    }

    fn read(&self, rel: &str) -> Res<Vec<u8>> {
        self.b.read(Path::new(rel)).map_err(|_| self.linked(rel))
    }

    fn list(&self, rel: &str) -> Res<Vec<String>> {
        let children = self.b.list(Path::new(rel)).map_err(|_| self.linked(rel))?;
        Ok(children
            .iter()
            .filter_map(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .collect())
    }

    fn create_file(&self, rel: &str, bytes: &[u8]) -> Res<Box<dyn OwnedEntry>> {
        self.b.create_file(Path::new(rel), bytes, 0o644)
    }

    fn create_dir(&self, rel: &str) -> Res<Box<dyn OwnedEntry>> {
        self.b.create_directory(Path::new(rel))
    }

    fn owned(&self, rel: &str) -> Res<Box<dyn OwnedEntry>> {
        let id = self.stat(rel)?.ok_or_else(|| {
            fail(
                ErrorCode::IoError,
                format!("file vanished: {}", self.path(rel)),
            )
        })?;
        self.b.acquire_owned(Path::new(rel), &id, OWNER_REF)
    }

    fn overwrite(&self, rel: &str, bytes: &[u8]) -> Res<()> {
        self.owned(rel)?.write(bytes, 0o644)
    }

    fn put(&self, rel: &str, bytes: &[u8]) -> Res<()> {
        match self.stat(rel)? {
            Some(_) => self.overwrite(rel, bytes),
            None => self.create_file(rel, bytes).map(drop),
        }
    }
}

fn open(fs: &dyn FilesystemPort, root: &Path) -> Res<Option<Dir>> {
    let linked = || {
        fail(
            ErrorCode::Forbidden,
            format!(
                "Refused: linked folder in the installation: {}",
                root.display()
            ),
        )
    };
    let pinned = fs.checked_path(root, true).map_err(|_| linked())?;
    pinned.check().map_err(|_| linked())?;
    pinned.check_parents().map_err(|_| linked())?;
    let Some(id) = pinned.identity() else {
        return Ok(None);
    };
    if !matches!(id.kind, EntryKind::Directory) {
        return Err(linked());
    }
    let b = fs.acquire(&AcquisitionRequest {
        registered_source: root.to_path_buf(),
        authorized_identity: id,
    })?;
    Ok(Some(Dir {
        root: root.to_path_buf(),
        b,
    }))
}

fn ensure_dir(fs: &dyn FilesystemPort, dir: &Path) -> Res<Dir> {
    if let Some(found) = open(fs, dir)? {
        return Ok(found);
    }
    let (Some(parent), Some(name)) = (dir.parent(), dir.file_name()) else {
        return Err(fail(
            ErrorCode::InvalidInput,
            format!("Refused: invalid folder: {}", dir.display()),
        ));
    };
    let made = ensure_dir(fs, parent)?;
    drop(made.create_dir(&name.to_string_lossy())?);
    open(fs, dir)?.ok_or_else(|| {
        fail(
            ErrorCode::IoError,
            format!("folder was not created: {}", dir.display()),
        )
    })
}

fn make_folders(d: &Dir, rel: &str) -> Res<Vec<Box<dyn OwnedEntry>>> {
    let mut made = Vec::new();
    let mut at = String::new();
    for part in rel.split('/').filter(|p| !p.is_empty()) {
        at = if at.is_empty() {
            part.to_string()
        } else {
            format!("{at}/{part}")
        };
        if d.stat(&at)?.is_none() {
            made.push(d.create_dir(&at)?);
        }
    }
    Ok(made)
}

fn check_bookkeeping(dir: &Dir) -> Res<()> {
    for name in [STATE, STATE_PREV, MARKER] {
        let plain = match dir.stat(name) {
            Ok(None) => true,
            Ok(Some(id)) => matches!(id.kind, EntryKind::File),
            Err(_) => false,
        };
        if !plain {
            return Err(fail(
                ErrorCode::Forbidden,
                format!(
                    "Refused: the update record is not a plain file: {}",
                    dir.path(name)
                ),
            ));
        }
    }
    Ok(())
}

fn read_version(dir: &Dir, rel: &str, role: &str) -> Res<String> {
    let refuse = || {
        fail(
            ErrorCode::InvalidInput,
            format!(
                "Refused: cannot read the {role} program version: {}",
                dir.path(rel)
            ),
        )
    };
    if !matches!(dir.stat(rel)?, Some(id) if matches!(id.kind, EntryKind::File)) {
        return Err(refuse());
    }
    let text = String::from_utf8(dir.read(rel)?).map_err(|_| refuse())?;
    match install_stage::parse_json(&text) {
        Some(JsonValue::Object(map)) => match (map.get("name"), map.get("version")) {
            (Some(JsonValue::String(name)), Some(JsonValue::String(version)))
                if name == "wefton" && valid_version(version) =>
            {
                Ok(version.clone())
            }
            _ => Err(refuse()),
        },
        _ => Err(refuse()),
    }
}

struct Active {
    path: PathBuf,
    version: String,
    record: Option<String>,
    legacy: bool,
}

fn active_of(install: &Path, inst: &Dir) -> Res<Option<Active>> {
    if inst.stat(POINTER)?.is_some() {
        let name = String::from_utf8(inst.read(POINTER)?)
            .map_err(|_| {
                fail(
                    ErrorCode::InvalidInput,
                    "Refused: the version pointer is not text",
                )
            })?
            .trim()
            .to_string();
        if name == "." {
            if inst.stat(MARKER)?.is_none() {
                return Err(fail(
                    ErrorCode::InvalidInput,
                    format!(
                        "Refused: the install record is missing: {}",
                        install.display()
                    ),
                ));
            }
            let version = read_version(inst, "package.json", "installed")?;
            return Ok(Some(Active {
                path: install.to_path_buf(),
                version,
                record: None,
                legacy: true,
            }));
        }
        let rel = format!("{VERSIONS}/{}", version_dir_name(&name)?);
        if !inst.is_dir(&rel)? {
            return Err(fail(
                ErrorCode::Forbidden,
                format!(
                    "Refused: the active version folder is missing: {}",
                    inst.path(&rel)
                ),
            ));
        }
        let version = read_version(inst, &format!("{rel}/package.json"), "installed")?;
        return Ok(Some(Active {
            path: install.join(&rel),
            version,
            record: Some(name),
            legacy: false,
        }));
    }
    if inst.stat(MARKER)?.is_none() {
        return Ok(None);
    }
    let version = read_version(inst, "package.json", "installed")?;
    Ok(Some(Active {
        path: install.to_path_buf(),
        version,
        record: None,
        legacy: true,
    }))
}

fn deadline(phase: &str, remaining_ms: u64) -> PlatformDeadline {
    PlatformDeadline {
        operation_id: format!("setup-{phase}"),
        phase: phase.to_string(),
        remaining_ms,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Unconfirmed,
    }
}

fn run_request(
    process: &dyn ProcessPort,
    request: &ProcessSpawnRequest,
    ms: u64,
) -> Res<Option<(i32, String)>> {
    let _ = ms;
    let outcome = wefton_execution_ports::bounded_run::run_port_completed(process, request)?;
    if outcome.cleanup != wefton_execution_ports::bounded_run::BoundedCleanup::VerifiedDead {
        return Err(wefton_error(
            ErrorCode::IoError,
            "setup step cleanup unconfirmed",
            &BTreeMap::from([(
                "reason".into(),
                JsonValue::String("step_cleanup_unconfirmed".into()),
            )]),
            &wefton_foundation::redact::held_value_registry(),
        ));
    }
    if outcome.timed_out || outcome.exit_code.is_none() {
        return Ok(None);
    }
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&outcome.stdout),
        String::from_utf8_lossy(&outcome.stderr)
    );
    Ok(Some((outcome.exit_code.unwrap_or(-1), text)))
}

pub fn update_exit_status(exit: crate::install::UpdateExit) -> i32 {
    install_stage::update_exit_status(exit)
}

pub fn plan_update(
    install_dir: &std::path::Path,
    source_dir: &std::path::Path,
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
) -> Result<crate::install::UpdatePlan, wefton_foundation::core_error::WeftonError> {
    install_stage::plan_update(install_dir, source_dir, fs)
}

pub fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    install_stage::compare_versions(a, b)
}

pub fn create_installer_stage(
    profile: &std::path::Path,
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
    install_stage::create_installer_stage(profile, fs)
}

pub fn complete_staged(
    source: &std::path::Path,
    dir: &std::path::Path,
    files: &[String],
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    install_stage::complete_staged(source, dir, files, fs)
}

pub fn verify_staged(
    dir: &std::path::Path,
    expected_version: &str,
    process: &dyn wefton_execution_ports::process::ProcessPort,
) -> Result<crate::install::StagedCheck, wefton_foundation::core_error::WeftonError> {
    install_stage::verify_staged(dir, expected_version, process)
}

pub fn switch_active(
    install_dir: &std::path::Path,
    candidate_dir: &std::path::Path,
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    install_switch::switch_active(install_dir, candidate_dir, fs)
}

pub fn rollback_active(
    install_dir: &std::path::Path,
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    install_switch::rollback_active(install_dir, fs)
}

pub fn run_staged_install(
    install_dir: &std::path::Path,
    source_dir: &std::path::Path,
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
    process: &dyn wefton_execution_ports::process::ProcessPort,
    on_progress: &mut dyn FnMut(crate::install::InstallProgress),
) -> Result<crate::install::UpdateExit, wefton_foundation::core_error::WeftonError> {
    install_switch::run_staged_install(install_dir, source_dir, fs, process, on_progress)
}

pub fn request_elevation(
    process: &dyn wefton_execution_ports::process::ProcessPort,
    request: &wefton_execution_ports::process::ProcessSpawnRequest,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    install_path::request_elevation(process, request)
}

pub fn write_progress_marker(
    state: &dyn wefton_state_ports::store::StatePorts,
    marker: &crate::install::SetupProgressMarker,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    install_path::write_progress_marker(state, marker)
}

pub fn restart_command() -> crate::install::RestartCommand {
    install_path::restart_command()
}

pub fn request_restart(
    confirmed: bool,
    process: &dyn wefton_execution_ports::process::ProcessPort,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    install_path::request_restart(confirmed, process)
}

pub fn refresh_path(
    process: &dyn wefton_execution_ports::process::ProcessPort,
    env: &mut wefton_contracts::child_env::ChildEnvironment,
) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError> {
    install_path::refresh_path(process, env)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupProgressMarker {
    pub action: String,
    pub restarts: Option<u32>,
    pub boot_time: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestartCommand {
    pub file: String,
    pub args: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupFailureRecord {
    pub reason_code: String,
    pub detail: String,
    pub tail: Vec<String>,
    pub log_path: Option<std::path::PathBuf>,
}

#[allow(clippy::too_many_arguments)]
pub fn write_failure_record(
    state: &dyn wefton_state_ports::store::StatePorts,
    data_dir: Option<&std::path::Path>,
    stage: Option<&str>,
    runtime: Option<&str>,
    reason_code: &str,
    output: &str,
    detail: &str,
    clock: &dyn wefton_execution_ports::clock::ClockPort,
) -> Result<crate::install::SetupFailureRecord, wefton_foundation::core_error::WeftonError> {
    todo_setup_failure::write(
        state,
        data_dir,
        stage,
        runtime,
        reason_code,
        output,
        detail,
        clock,
    )
}

#[cfg(all(test, target_os = "linux"))]
mod unconfirmed_tests {
    use super::*;

    #[test]
    fn unconfirmed_close_is_an_error() {
        let request = ProcessSpawnRequest {
            controls: wefton_execution_ports::process::SpawnControls::none(),
            command: "stub".into(),
            argv: Vec::new(),
            cwd: std::path::PathBuf::from("/tmp"),
            environment: Default::default(),
            deadline: deadline("unconfirmed", 300),
        };
        let error = run_request(
            &crate::backend::unconfirmed_tests::Unconfirmed,
            &request,
            300,
        )
        .expect_err("unconfirmed must surface");
        assert!(error.message.contains("cleanup unconfirmed"));
        let error = install_path::refresh_path(
            &crate::backend::unconfirmed_tests::Unconfirmed,
            &mut Default::default(),
        )
        .unwrap_err();
        assert!(error.message.contains("cleanup unconfirmed"));
    }
}

#[cfg(all(test, not(windows)))]
mod restart_noop_tests {
    #[test]
    fn confirmed_restart_starts_nothing_off_windows() {
        // The fake spawn succeeds, so a started restart would report
        // true: false proves the Windows command was never attempted.
        let started = super::install_path::request_restart(
            true,
            &crate::backend::unconfirmed_tests::Unconfirmed,
        )
        .expect("a confirmed restart off Windows stays a no-op");
        assert!(!started, "no restart command may start off Windows");
    }
}
