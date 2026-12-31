mod job;
mod streams;
use crate::win_process::{self, identity::live_creation};
use job::Job;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};
use wefton_contracts::platform_records::{
    PlatformDeadline, PlatformScope, interface_revision, schema_version,
};
use wefton_contracts::platform_tree_records::*;
use wefton_execution_ports::process::{
    ChildExit, ChildHandle, ProcessSpawnRequest, Reconciled, SpawnOutcome, SpawnReconcileToken,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

type Slot = Arc<Mutex<Owned>>;
struct Owned {
    tree: ProcessTreeIdentity,
    process: Arc<win_process::OwnedProcessHandle>,
    job: Job,
    pipes: Vec<Weak<Mutex<std::fs::File>>>,
    lease: Weak<Lease>,
    observe_only: bool,
}

struct Lease {
    slot: Slot,
}
impl Drop for Lease {
    fn drop(&mut self) {
        self.slot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .job
            .release();
    }
}
#[derive(Default)]
struct Registry {
    children: BTreeMap<String, Weak<Mutex<Owned>>>,
    detached: BTreeMap<String, Slot>,
}
fn registry() -> &'static Mutex<Registry> {
    static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}
fn error(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "windows process operation failed".into(),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}
fn lock<T>(mutex: &Mutex<T>, end: Instant) -> Result<MutexGuard<'_, T>, WeftonError> {
    loop {
        match mutex.try_lock() {
            Ok(guard) => return Ok(guard),
            Err(std::sync::TryLockError::Poisoned(_)) => {
                return Err(error("process_owner_unavailable"));
            }
            Err(_) if Instant::now() >= end => return Err(error("process_owner_timeout")),
            Err(_) => std::thread::sleep(Duration::from_millis(1)),
        }
    }
}
fn lookup(id: &str, end: Instant) -> Result<Option<Slot>, WeftonError> {
    Ok(lock(registry(), end)?
        .children
        .get(id)
        .and_then(Weak::upgrade))
}
fn slot_for_pid(pid: u32, end: Instant) -> Result<Option<Slot>, WeftonError> {
    let prefix = format!("windows-job:{pid}:");
    let candidates: Vec<_> = lock(registry(), end)?
        .children
        .range(prefix.clone()..)
        .map_while(|(id, slot)| Some((id.strip_prefix(&prefix)?, slot)))
        .filter_map(|(created, slot)| Some((created.parse().ok()?, slot.upgrade()?)))
        .collect();
    select_owner(candidates, live_creation(pid)?)
}
fn select_owner<T>(candidates: Vec<(u64, T)>, live: Option<u64>) -> Result<Option<T>, WeftonError> {
    let mut matching = candidates
        .into_iter()
        .filter(|(created, _)| live.is_none_or(|live| live == *created));
    match (matching.next(), matching.next(), live) {
        (Some((_, slot)), None, _) => Ok(Some(slot)),
        (None, None, Some(_)) => Err(error("process_owner_absent")),
        (None, None, None) => Ok(None),
        _ => Err(error("process_identity_mismatch")),
    }
}
fn checked(tree: &ProcessTreeIdentity, end: Instant) -> Result<Slot, WeftonError> {
    let slot = lookup(&tree.tree_id, end)?.ok_or_else(|| error("process_owner_absent"))?;
    if lock(&slot, end)?.tree != *tree {
        return Err(error("process_identity_mismatch"));
    }
    Ok(slot)
}

/// Resolves a bare command name (no directory part, for example `git`) the
/// way the Linux port's exec search does, so process creation never completes
/// it from the current directory:
/// - only absolute PATH directories are searched, in PATH order; relative and
///   empty entries are skipped;
/// - a name ending in `.exe` or `.com` is looked up as given; any other name
///   is looked up with `.exe`, then `.com` appended, so a batch or script file
///   (`tool.bat`, `tool.cmd`) is never started;
/// - the request's PATH wins, even when it is empty; without one the host
///   PATH is searched;
/// - a bare name found nowhere is refused before anything starts.
///
/// A name with a directory part is the caller's explicit path and is left as
/// given (`Ok(None)`).
fn resolve_bare_program(
    request: &ProcessSpawnRequest,
) -> Result<Option<std::path::PathBuf>, WeftonError> {
    let name = request.command.as_str();
    if name.is_empty() || name.contains(['\\', '/', ':']) {
        return Ok(None);
    }
    let lower = name.to_ascii_lowercase();
    let names: Vec<String> = if lower.ends_with(".exe") || lower.ends_with(".com") {
        vec![name.to_owned()]
    } else {
        vec![format!("{name}.exe"), format!("{name}.com")]
    };
    let path = request
        .environment
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("PATH"))
        .map(|(_, value)| std::ffi::OsString::from(value))
        .or_else(|| std::env::var_os("PATH"))
        .unwrap_or_default();
    std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .find(|candidate| std::fs::metadata(candidate).is_ok_and(|meta| meta.is_file()))
        .map(Some)
        .ok_or_else(|| program_not_found(name))
}

fn program_not_found(name: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::NotFound,
        message: format!("program not found on PATH: {name}"),
        details: BTreeMap::from([
            (
                "reason".into(),
                JsonValue::String("program_not_found_on_path".into()),
            ),
            (
                "message_zh_tw".into(),
                JsonValue::String(format!("在 PATH 中找不到程式：{name}")),
            ),
        ]),
    }
}

fn launch(
    request: &ProcessSpawnRequest,
    piped: bool,
    work: Option<(&WorkIdentity, &str)>,
) -> Result<(ProcessTreeIdentity, Option<ChildHandle>), WeftonError> {
    let end = super::deadline(&request.deadline);
    if Instant::now() >= end {
        return Err(error("spawn_timeout"));
    }
    let resolved;
    let request = match resolve_bare_program(request)? {
        Some(program) => {
            resolved = ProcessSpawnRequest {
                command: program.to_string_lossy().into_owned(),
                ..request.clone()
            };
            &resolved
        }
        None => request,
    };
    let job = win_process::create_job()?;
    let process = win_process::spawn_in_job_checked(&job, request, None)?;
    if !piped {
        drop(process.take_stdin());
    }
    let pid = win_process::owned_process_id(&process);
    let created = win_process::identity::owned_creation(&process)?;
    let id = format!("windows-job:{pid}:{created}");
    let now = crate::wall_now();
    let mut tree = ProcessTreeIdentity {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: id.clone(),
        scope: PlatformScope {
            os: "windows".into(),
            user_identity: String::new(),
            data_dir_identity: String::new(),
            project_id: None,
        },
        reason_code: "spawn".into(),
        tree_id: id.clone(),
        work_identity_ref: String::new(),
        owner_epoch: 0,
        boot_identity: String::new(),
        root_pid: pid,
        root_start_identity: created.to_string(),
        supervision_ref: id.clone(),
        supervision_mechanism: SupervisionMechanism::Job,
        assignment_status: AssignmentStatus::Verified,
        mechanism_evidence_ref: id.clone(),
        lifecycle_claim_ref: String::new(),
        backend_invocation_id: String::new(),
        launch_version_ref: String::new(),
        created_at: now,
        last_verified_at: now,
    };
    if let Some((work, reference)) = work {
        tree.scope = work.scope.clone();
        tree.work_identity_ref = reference.into();
        tree.owner_epoch = work.owner_epoch;
    }

    let pipes = if piped {
        vec![
            process.take_stdin(),
            process.take_stdout(),
            process.take_stderr(),
        ]
        .into_iter()
        .map(|pipe| {
            pipe.map(|file| Arc::new(Mutex::new(file)))
                .ok_or_else(|| error("process_pipes_unavailable"))
        })
        .collect::<Result<Vec<_>, _>>()?
    } else {
        for stream in [process.take_stdout(), process.take_stderr()]
            .into_iter()
            .flatten()
        {
            std::thread::Builder::new()
                .name("windows-detached-drain".into())
                .spawn(move || {
                    let _ =
                        std::io::copy(&mut std::io::BufReader::new(stream), &mut std::io::sink());
                })
                .map_err(|_| error("process_drain_unavailable"))?;
        }
        Vec::new()
    };
    let slot = Arc::new(Mutex::new(Owned {
        tree: tree.clone(),
        job: Job::new(job),
        process: Arc::new(process),
        pipes: pipes.iter().map(Arc::downgrade).collect(),
        lease: Weak::new(),
        observe_only: false,
    }));
    let mut records = lock(registry(), end)?;
    if Instant::now() >= end {
        return Err(error("spawn_timeout"));
    }
    records.children.retain(|_, slot| slot.strong_count() != 0);
    records.children.insert(id.clone(), Arc::downgrade(&slot));
    let handle = if piped {
        let lease = Arc::new(Lease { slot: slot.clone() });
        lock(&slot, end)?.lease = Arc::downgrade(&lease);
        Some(streams::handle(tree.clone(), lease, pipes)?)
    } else {
        records.detached.insert(id, slot);
        None
    };
    Ok((tree, handle))
}

pub(super) fn spawn(request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
    launch(request, true, None)?
        .1
        .ok_or_else(|| error("process_pipes_unavailable"))
}
pub(super) fn spawn_owned(request: &ProcessSpawnRequest) -> SpawnOutcome {
    match spawn(request) {
        Ok(handle) => SpawnOutcome::Started(handle),
        Err(error) => SpawnOutcome::Refused(error),
    }
}
pub(super) fn spawn_detached(
    request: &ProcessSpawnRequest,
) -> Result<ProcessTreeIdentity, WeftonError> {
    launch(request, false, None).map(|(tree, _)| tree)
}
pub(super) fn spawn_owned_scoped(
    request: &ProcessSpawnRequest,
    work: &WorkIdentity,
    reference: &str,
) -> SpawnOutcome {
    let root = std::path::Path::new(&work.scope.data_dir_identity);
    if work.scope.os != "windows"
        || work.scope.user_identity.is_empty()
        || work.scope.project_id.as_deref() != Some(work.project_id.as_str())
        || work.project_id.is_empty()
        || work.agent_id.is_empty()
        || work.run_id.is_empty()
        || work.session_id.is_empty()
        || work.attempt_id.is_empty()
        || work.runtime_id.is_empty()
        || work.mode.is_empty()
        || work.owner_epoch == 0
        || reference.is_empty()
        || !root.is_absolute()
        || !std::fs::canonicalize(root).is_ok_and(|path| path == root && path.is_dir())
    {
        let mut refusal = error("scoped_work_invalid");
        refusal.code = ErrorCode::InvalidInput;
        return SpawnOutcome::Refused(refusal);
    }
    match launch(request, true, Some((work, reference))) {
        Ok((_, Some(handle))) => SpawnOutcome::Started(handle),
        Ok(_) => SpawnOutcome::Refused(error("process_pipes_unavailable")),
        Err(error) => SpawnOutcome::Refused(error),
    }
}
pub struct RetainedExitObservation {
    _slot: Slot,
}

pub fn observe_retained_exit(
    tree: &ProcessTreeIdentity,
    process: &win_process::OwnedProcessHandle,
    deadline: &PlatformDeadline,
) -> Result<RetainedExitObservation, WeftonError> {
    let end = super::deadline(deadline);
    if tree.root_pid != win_process::owned_process_id(process)
        || tree.root_start_identity != win_process::owned_process_creation(process)?.to_string()
    {
        return Err(error("process_identity_mismatch"));
    }
    let process = Arc::new(win_process::duplicate_for_wait(process)?);
    let slot = Arc::new(Mutex::new(Owned {
        tree: tree.clone(),
        process,
        job: Job::Released,
        pipes: Vec::new(),
        lease: Weak::new(),
        observe_only: true,
    }));
    let mut records = lock(registry(), end)?;
    if Instant::now() >= end {
        return Err(error("process_owner_timeout"));
    }
    records
        .children
        .retain(|_, entry| entry.strong_count() != 0);
    if records.children.contains_key(&tree.tree_id) {
        return Err(error("process_identity_mismatch"));
    }
    records
        .children
        .insert(tree.tree_id.clone(), Arc::downgrade(&slot));
    Ok(RetainedExitObservation { _slot: slot })
}

pub(super) fn oom_killed(tree: &ProcessTreeIdentity) -> bool {
    limit_stop_reason(tree).is_some()
}

pub(super) fn limit_stop_reason(
    tree: &ProcessTreeIdentity,
) -> Option<wefton_execution_ports::process::LimitStop> {
    use wefton_execution_ports::process::{LimitResource, LimitStop};
    let snapshot = (|| {
        let records = registry().try_lock().ok()?;
        let slot = records
            .children
            .get(tree.tree_id.as_str())?
            .upgrade()
            .or_else(|| records.detached.get(&tree.tree_id).cloned())?;
        let guard = slot.try_lock().ok()?;
        if guard.tree != *tree
            || win_process::wait_process_bounded(&guard.process, Instant::now()).ok()? == 0
        {
            return None;
        }
        match &guard.job {
            Job::Owned { handle, .. } => win_process::job_snapshot(handle).ok(),
            _ => None,
        }
    })();
    let snapshot = snapshot?;
    let peak = snapshot.peak_job_memory_bytes;
    let cap = snapshot.limits.job_memory_bytes;
    win_process::job_oom_exceeded(peak, cap)
        .then(|| LimitStop::new(LimitResource::Memory, Some(peak), Some(cap)))
}

pub(super) fn wait_exit(
    tree: &ProcessTreeIdentity,
    deadline: &PlatformDeadline,
) -> Result<Option<ChildExit>, WeftonError> {
    let end = super::deadline(deadline);
    let process = {
        let slot = checked(tree, end)?;
        lock(&slot, end)?.process.clone()
    };
    loop {
        let slice = end.min(Instant::now() + Duration::from_millis(10));
        match win_process::wait_process_bounded(&process, slice) {
            Ok(code) => {
                return Ok(Some(ChildExit {
                    exit_code: Some(code as i32),
                    signal: None,
                }));
            }
            Err(error) if matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "wait_timeout") =>
                {}
            Err(error) => return Err(error),
        }
        if Instant::now() >= end {
            return Ok(None);
        }
    }
}

pub(super) fn reconcile_uncertain(token: &SpawnReconcileToken) -> Result<Reconciled, WeftonError> {
    let fields: Vec<_> = token.0.split(':').collect();
    let ["windows-job", pid, created] = fields.as_slice() else {
        return Ok(Reconciled::StillPending);
    };
    let (Ok(pid), Ok(created)) = (pid.parse::<u32>(), created.parse::<u64>()) else {
        return Ok(Reconciled::StillPending);
    };
    let matching = match live_creation(pid) {
        Ok(Some(actual)) => actual == created,
        Ok(None) => false,
        Err(_) => return Ok(Reconciled::StillPending),
    };
    let end = Instant::now() + Duration::from_secs(1);
    let Some(slot) = lookup(&token.0, end)? else {
        return Ok(if matching {
            Reconciled::StillPending
        } else {
            Reconciled::ClosedAbsent(token.0.clone())
        });
    };
    if lock(&slot, end)?.observe_only {
        return Ok(Reconciled::StillPending);
    }
    if !matching {
        return Ok(if matches!(job::terminate(&slot, end), Ok(true)) {
            Reconciled::ClosedAbsent(token.0.clone())
        } else {
            Reconciled::StillPending
        });
    }
    let guard = lock(&slot, end)?;
    if !matches!(
        guard.job,
        Job::Owned {
            terminating: false,
            ..
        }
    ) {
        return Ok(Reconciled::StillPending);
    }
    let pipes: Option<Vec<_>> = guard.pipes.iter().map(Weak::upgrade).collect();
    let Some(pipes) = pipes else {
        return Ok(Reconciled::StillPending);
    };
    let Some(lease) = guard.lease.upgrade() else {
        return Ok(Reconciled::StillPending);
    };
    let tree = guard.tree.clone();
    drop(guard);
    Ok(Reconciled::Adopted(streams::handle(tree, lease, pipes)?))
}

pub(crate) struct ExternalTrack(#[allow(dead_code)] Slot);

pub(crate) fn track_external(
    tree: ProcessTreeIdentity,
    process: Arc<win_process::OwnedProcessHandle>,
    job: &win_process::JobObject,
    end: Instant,
) -> Result<(u64, ExternalTrack), WeftonError> {
    let created = win_process::identity::owned_creation(&process)?;
    let duplicate = win_process::duplicate_job(job)?;
    let slot = Arc::new(Mutex::new(Owned {
        tree: tree.clone(),
        process,
        job: Job::new(duplicate),
        pipes: Vec::new(),
        lease: Weak::new(),
        observe_only: false,
    }));
    let mut records = lock(registry(), end)?;
    if Instant::now() >= end {
        return Err(error("spawn_timeout"));
    }
    records.children.retain(|_, slot| slot.strong_count() != 0);
    if records.children.contains_key(&tree.tree_id) {
        return Err(error("process_owner_unavailable"));
    }
    records
        .children
        .insert(tree.tree_id.clone(), Arc::downgrade(&slot));
    Ok((created, ExternalTrack(slot)))
}

pub(super) fn liveness(
    request: &TreeLivenessRequest,
) -> (TreeLivenessStatus, Vec<OwnedScopeEvidence>) {
    let end = super::deadline(&request.deadline);
    let Ok(Some(slot)) = lookup(&request.tree.tree_id, end) else {
        return (TreeLivenessStatus::Unconfirmed, vec![]);
    };
    let Ok(guard) = lock(&slot, end) else {
        return (TreeLivenessStatus::Unconfirmed, vec![]);
    };
    if guard.tree != request.tree || request.scope != guard.tree.scope {
        return (TreeLivenessStatus::IdentityMismatch, vec![]);
    }
    if guard.observe_only {
        return (TreeLivenessStatus::Unconfirmed, vec![]);
    }
    match guard.job {
        Job::Verified => return (TreeLivenessStatus::Dead, vec![]),
        Job::Released => return (TreeLivenessStatus::Unconfirmed, vec![]),
        Job::Owned { .. } => {}
    }
    let status = match guard.job.members() {
        Ok(members) if members.is_empty() => TreeLivenessStatus::Dead,
        Ok(_) => TreeLivenessStatus::AliveMatch,
        Err(_) => TreeLivenessStatus::Unconfirmed,
    };
    (
        status,
        vec![OwnedScopeEvidence {
            owned_scope: guard.tree.supervision_ref.clone(),
            evidence_ref: guard.tree.mechanism_evidence_ref.clone(),
            observed_at: crate::wall_now(),
        }],
    )
}
pub(super) fn close_tree(request: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
    let end = super::deadline(&request.deadline);
    let mut result = TreeCloseResult {
        interface_revision: request.interface_revision.clone(),
        schema_version: request.schema_version,
        request_id: request.request_id.clone(),
        scope: request.scope.clone(),
        reason_code: request.reason_code.clone(),
        status: TreeCloseStatus::CleanupUnconfirmed,
        tree_id: request.tree.tree_id.clone(),
        verified_scopes: vec![],
        unconfirmed_scopes: vec![request.tree.supervision_ref.clone()],
        exit_code: None,
        signal: None,
        pending_operation_id: None,
    };
    let Some(slot) = lookup(&request.tree.tree_id, end)? else {
        return Ok(result);
    };
    let process = {
        let guard = lock(&slot, end)?;
        if guard.tree != request.tree || request.scope != guard.tree.scope {
            result.status = TreeCloseStatus::Refused;
            return Ok(result);
        }
        if guard.observe_only || Instant::now() >= end {
            return Ok(result);
        }
        guard.process.clone()
    };
    if matches!(request.mode, TreeCloseMode::Drain) {
        let grace = end.min(Instant::now() + Duration::from_secs(1));
        while Instant::now() < grace && !lock(&slot, end)?.job.members()?.is_empty() {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    if !matches!(job::terminate(&slot, end), Ok(true)) {
        return Ok(result);
    }
    result.exit_code = win_process::wait_process_bounded(&process, end)
        .ok()
        .map(|code| code as i32);
    result.status = TreeCloseStatus::VerifiedDead;
    result
        .verified_scopes
        .push(request.tree.supervision_ref.clone());
    result.unconfirmed_scopes.clear();
    if let Ok(mut records) = lock(registry(), end) {
        records.detached.remove(&request.tree.tree_id);
    }
    Ok(result)
}

pub(crate) fn signal(pid: u32) -> Result<bool, WeftonError> {
    let end = Instant::now() + Duration::from_secs(5);
    if pid < 2 || pid == std::process::id() {
        return Err(error("pid_signal_refused"));
    }
    let Some(slot) = slot_for_pid(pid, end)? else {
        return Ok(false);
    };
    if lock(&slot, end)?.observe_only {
        return Err(error("process_owner_absent"));
    }
    if !matches!(lock(&slot, end)?.job, Job::Owned { .. }) {
        return Ok(false);
    }
    if !job::terminate(&slot, end)? {
        return Err(error("cleanup_unconfirmed"));
    }
    Ok(true)
}
/// CPU time of the whole job, ended processes included.
pub(crate) fn tree_cpu_ms(pid: u32) -> Result<Option<u64>, WeftonError> {
    let end = Instant::now() + Duration::from_secs(1);
    let Some(slot) = slot_for_pid(pid, end)? else {
        return Ok(None);
    };
    let guard = lock(&slot, end)?;
    if guard.observe_only {
        return Ok(None);
    }
    Ok(match &guard.job {
        Job::Owned { handle, .. } => win_process::job_cpu_ms(handle),
        _ => None,
    })
}

pub(crate) fn tree_members(pid: u32) -> Result<Vec<u32>, WeftonError> {
    let end = Instant::now() + Duration::from_secs(1);
    let Some(slot) = slot_for_pid(pid, end)? else {
        return Ok(vec![]);
    };
    let guard = lock(&slot, end)?;
    if guard.observe_only {
        return Err(error("process_owner_absent"));
    }
    guard.job.members()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oom_killed_false_for_unknown_tree() {
        let tree = ProcessTreeIdentity {
            interface_revision: interface_revision(),
            schema_version: schema_version(),
            request_id: "test".into(),
            scope: PlatformScope {
                os: "windows".into(),
                user_identity: String::new(),
                data_dir_identity: String::new(),
                project_id: None,
            },
            reason_code: "test".into(),
            tree_id: "no-such-tree".into(),
            work_identity_ref: String::new(),
            owner_epoch: 0,
            boot_identity: String::new(),
            root_pid: 0,
            root_start_identity: String::new(),
            supervision_ref: String::new(),
            supervision_mechanism: SupervisionMechanism::Job,
            assignment_status: AssignmentStatus::Unverified,
            mechanism_evidence_ref: String::new(),
            lifecycle_claim_ref: String::new(),
            backend_invocation_id: String::new(),
            launch_version_ref: String::new(),
            created_at: crate::wall_now(),
            last_verified_at: crate::wall_now(),
        };
        assert!(!oom_killed(&tree), "unknown trees claim no OOM");
    }

    /// A request for `command` run in the current directory; `path` is the
    /// request's PATH (absent: the host PATH is searched).
    fn bare_request(command: &str, path: Option<&str>, argv: &[&str]) -> ProcessSpawnRequest {
        ProcessSpawnRequest {
            controls: wefton_execution_ports::process::SpawnControls::none(),
            command: command.into(),
            argv: argv.iter().map(|arg| (*arg).to_string()).collect(),
            cwd: std::env::current_dir().unwrap(),
            environment: path
                .map(|path| BTreeMap::from([("Path".to_string(), path.to_string())]))
                .unwrap_or_default(),
            deadline: PlatformDeadline {
                operation_id: "bare-program".into(),
                phase: "test".into(),
                remaining_ms: 10_000,
                absolute_not_after_utc: None,
                clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
            },
        }
    }

    fn refusal_reason(error: &WeftonError) -> Option<&str> {
        match error.details.get("reason") {
            Some(JsonValue::String(reason)) => Some(reason.as_str()),
            _ => None,
        }
    }

    #[test]
    fn bare_program_names_resolve_only_to_images_on_absolute_path_entries() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("tool.exe"), b"").unwrap();
        std::fs::write(dir.path().join("other.com"), b"").unwrap();
        std::fs::write(dir.path().join("script.bat"), b"").unwrap();
        std::fs::write(dir.path().join("script.cmd"), b"").unwrap();
        let path = dir.path().to_str().unwrap();
        let resolve = |command: &str| resolve_bare_program(&bare_request(command, Some(path), &[]));
        assert_eq!(resolve("tool").unwrap(), Some(dir.path().join("tool.exe")));
        assert_eq!(
            resolve("tool.exe").unwrap(),
            Some(dir.path().join("tool.exe"))
        );
        assert_eq!(
            resolve("other").unwrap(),
            Some(dir.path().join("other.com"))
        );
        for missing in ["script", "script.bat", "script.cmd", "missing", "tool.bat"] {
            let error = resolve(missing).expect_err(missing);
            assert_eq!(error.code, ErrorCode::NotFound, "{missing}");
            assert_eq!(
                refusal_reason(&error),
                Some("program_not_found_on_path"),
                "{missing}"
            );
            assert!(error.message.contains(missing), "{}", error.message);
            assert!(error.details.contains_key("message_zh_tw"), "{missing}");
        }
        let named = dir.path().join("tool.exe");
        assert_eq!(
            resolve(named.to_str().unwrap()).unwrap(),
            None,
            "a path is the caller's and left as given"
        );
        assert_eq!(resolve(r"sub\tool").unwrap(), None);
        assert!(
            resolve_bare_program(&bare_request("tool", Some("relative-dir"), &[])).is_err(),
            "relative PATH entries are skipped"
        );
        assert!(
            resolve_bare_program(&bare_request("hostname", Some(""), &[])).is_err(),
            "an empty request PATH is not replaced by the host PATH"
        );
    }

    #[test]
    fn bare_program_without_request_path_runs_from_the_host_path() {
        use wefton_execution_ports::bounded_run::{BoundedCleanup, run_port_completed};
        let outcome = run_port_completed(
            &crate::tree_supervision::native_tree_supervisor(false),
            &bare_request("hostname", None, &[]),
        )
        .expect("a bare host program name starts");
        assert_eq!(outcome.exit_code, Some(0));
        assert!(!outcome.stdout.is_empty(), "the host program ran");
        assert_eq!(outcome.cleanup, BoundedCleanup::VerifiedDead);
    }

    /// Set in the copy of this test binary that runs with the planted folder
    /// as its current directory.
    const PLANTED_CURRENT_DIR: &str = "WEFTON_TEST_PLANTED_CURRENT_DIR";

    /// Process creation completes a partial program name from the parent's
    /// current directory. A `git.exe` and a `git.bat` planted there, each of
    /// which writes `ran.txt` when started, must never run for the bare names
    /// `git`, `git.exe` or `git.bat` when PATH does not name them.
    #[test]
    fn bare_program_in_the_current_directory_is_never_started() {
        if std::env::var_os(PLANTED_CURRENT_DIR).is_some() {
            planted_current_directory_check();
            return;
        }
        let planted = tempfile::tempdir().unwrap();
        let system_root = std::env::var("SystemRoot").expect("SystemRoot");
        std::fs::copy(
            std::path::Path::new(&system_root).join(r"System32\cmd.exe"),
            planted.path().join("git.exe"),
        )
        .unwrap();
        std::fs::write(planted.path().join("git.bat"), b"@echo ran>ran.txt\r\n").unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "tree_supervision::windows::tests::bare_program_in_the_current_directory_is_never_started",
                "--exact",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(PLANTED_CURRENT_DIR, "1")
            .current_dir(planted.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "the planted check ran"
        );
        assert!(
            planted.path().join("control.txt").is_file(),
            "the planted image does run when named by its path"
        );
        assert!(
            !planted.path().join("ran.txt").exists(),
            "a planted program was started"
        );
    }

    fn planted_current_directory_check() {
        use wefton_execution_ports::bounded_run::run_port_completed;
        let here = std::env::current_dir().unwrap();
        let empty = tempfile::tempdir().unwrap();
        let supervisor = crate::tree_supervision::native_tree_supervisor(false);
        for path in [Some(empty.path().to_str().unwrap()), Some("")] {
            for command in ["git", "git.exe", "git.bat"] {
                let request = bare_request(command, path, &["/c", "echo ran>ran.txt"]);
                let Err(error) = run_port_completed(&supervisor, &request) else {
                    panic!("{command} with PATH {path:?} started instead of being refused");
                };
                assert_eq!(
                    refusal_reason(&error),
                    Some("program_not_found_on_path"),
                    "{command} with PATH {path:?}: {error:?}"
                );
            }
        }
        assert!(
            !here.join("ran.txt").exists(),
            "a planted program was started"
        );
        let planted = here.join("git.exe");
        let control = bare_request(
            planted.to_str().unwrap(),
            Some(empty.path().to_str().unwrap()),
            &["/c", "echo control>control.txt"],
        );
        let outcome = run_port_completed(&supervisor, &control).expect("the planted image runs");
        assert_eq!(outcome.exit_code, Some(0));
    }

    #[test]
    fn pid_owner_selection_uses_exact_creation_time() {
        let candidates = vec![(42, "retained"), (43, "live")];
        assert_eq!(
            select_owner(candidates.clone(), Some(43)).unwrap(),
            Some("live")
        );
        assert!(select_owner(candidates.clone(), Some(44)).is_err());
        assert!(select_owner(candidates, None).is_err());
        assert_eq!(
            select_owner(vec![(42, "retained")], None).unwrap(),
            Some("retained")
        );
    }
}
