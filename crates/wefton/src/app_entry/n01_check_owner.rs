use rustix::process::Pid;
use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, sync_channel};
use std::time::{Duration, Instant, SystemTime};
use wefton_contracts::platform_records::PlatformScope;
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism, TreeCloseMode, TreeCloseResult,
    TreeCloseStatus, WorkIdentity,
};
use wefton_execution_ports::isolation_backend::CheckExecutionRequest;
use wefton_execution_ports::process::ChildExit;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_isolation_backends::bwrap_launch::SandboxStatusWatch;
use wefton_isolation_backends::linux_bubblewrap::{
    CheckOwnership, CheckOwnershipPort, OwnedCheckEvent, OwnedCheckHandle, OwnedCheckLaunch,
    PreparedCheckLaunch, UncertainOwnedCheck,
};
use wefton_process::kill_tree::{
    CompleteTreeMembers, TreeEndMode, TreeEndOptions, TreeEndVerdict, TreeRegistry,
    end_contained_tree,
};
use wefton_process::process_group::{close_group, register_gated_group};
use wefton_process::reap::Waited;
use wefton_state_ports::store::{InsertRecord, StatePorts, StorePort};

const COLLECTION: &str = "verification-check-launches";
const STARTUP_ALLOWANCE: Duration = Duration::from_secs(60);
/// Crash crumbs cleaned per start: bounded, so one start never stalls
/// behind another era's backlog.
const SWEEP_BATCH: usize = 200;

pub(super) fn check_error(reason: &str, message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: message.into(),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

fn refused(message: &str) -> WeftonError {
    let mut error = check_error("sandbox_unavailable", message);
    error.code = ErrorCode::Unsupported;
    error
}

fn cargo_mount_mismatch() -> WeftonError {
    check_error(
        "cargo_target_mount_mismatch",
        "Cargo target mount mismatch / Cargo 目標掛載不符",
    )
}

pub(super) struct CheckOwner {
    state: Arc<dyn StatePorts>,
    scope: PlatformScope,
    image: String,
    batch: Option<(String, String)>,
}

impl CheckOwner {
    pub(super) fn new(
        root: &Path,
        image: String,
        state: Arc<dyn StatePorts>,
    ) -> Result<Self, WeftonError> {
        Ok(Self {
            state,
            scope: wefton_host_state::platform_scope::platform_scope(root)?,
            image,
            batch: None,
        })
    }

    pub(super) fn for_batch(mut self, project: &str, leader: &str) -> Self {
        self.batch = Some((project.into(), leader.into()));
        self
    }
}

/// Whether the recorded root of a `running` row is gone: a boot the row
/// predates, or a pid that no longer names its recorded start. Only the
/// dead are swept; anything unreadable keeps the row. A row whose
/// identity does not parse goes too: a live run's identity always parses
/// (its launch wrote it), and even a live run survives losing its row —
/// its close deletes idempotently, and a running hold never confirms
/// (see the closure source in n01_checks).
#[cfg(target_os = "linux")]
fn launch_stale(row: &wefton_state_ports::store::StoredRecord) -> bool {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    let pid = row.fields.get("rootPid").and_then(|value| match value {
        JsonValue::Number(JsonNumber::Unsigned(pid)) => u32::try_from(*pid).ok(),
        _ => None,
    });
    let start = row
        .fields
        .get("rootStartIdentity")
        .and_then(|value| match value {
            JsonValue::String(start) => start.parse::<u64>().ok(),
            _ => None,
        });
    let boot = row
        .fields
        .get("bootIdentity")
        .and_then(|value| match value {
            JsonValue::String(boot) => Some(boot.as_str()),
            _ => None,
        });
    let (Some(pid), Some(start), Some(boot)) = (pid, start, boot) else {
        return true;
    };
    let live_boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap_or_default();
    if live_boot.trim().is_empty() {
        return false;
    }
    if live_boot.trim() != boot.trim() {
        return true;
    }
    wefton_process::proc_ref::ProcRef::from_live_entry(pid, start).is_none()
}

/// Off Linux no kernel record proves a `running` row dead: only the
/// terminal rows below go.
#[cfg(not(target_os = "linux"))]
fn launch_stale(_row: &wefton_state_ports::store::StoredRecord) -> bool {
    false
}

/// What a crash left for this project: terminal rows (a backlog, or a
/// release whose delete failed) go unconditionally — terminal means
/// released; `running` rows go only when their recorded root is dead. A
/// `reserved` row never goes here: it carries no kernel identity yet,
/// and a live acquire may own it. Best effort per row, bounded in
/// total; what survives waits for the next start.
fn sweep_crashed_launches(
    store: &dyn StorePort,
    project: &str,
    task: Option<&str>,
) -> Result<(), WeftonError> {
    use wefton_foundation::core_error::JsonValue;
    let rows = store.list(COLLECTION, &|row| {
        row.fields.get("projectId") == Some(&JsonValue::String(project.into()))
            || task.is_some_and(|task| {
                row.fields.get("taskId") == Some(&JsonValue::String(task.into()))
            })
    })?;
    let mut swept = 0;
    for row in rows {
        if swept >= SWEEP_BATCH {
            break;
        }
        let state = row.fields.get("state");
        let terminal = matches!(state, Some(JsonValue::String(state)) if state == "closed" || state == "refused");
        let stale_running = matches!(state, Some(JsonValue::String(state)) if state == "running")
            && launch_stale(&row);
        if (terminal || stale_running) && store.delete(COLLECTION, &row.id, None).is_ok() {
            swept += 1;
        }
    }
    Ok(())
}

fn store_phase(
    store: &dyn StorePort,
    tree: &ProcessTreeIdentity,
    state: &str,
) -> Result<(), WeftonError> {
    store.update(COLLECTION, &tree.tree_id, None, &mut |row| {
        for (key, value) in [
            ("state", JsonValue::String(state.into())),
            (
                "rootPid",
                JsonValue::Number(JsonNumber::Unsigned(tree.root_pid.into())),
            ),
            (
                "bootIdentity",
                JsonValue::String(tree.boot_identity.clone()),
            ),
            (
                "rootStartIdentity",
                JsonValue::String(tree.root_start_identity.clone()),
            ),
        ] {
            row.fields.insert(key.into(), value);
        }
        Ok(Some(row.clone()))
    })?;
    Ok(())
}

impl CheckOwnershipPort for CheckOwner {
    fn gates_on_stdin(&self) -> bool {
        true
    }

    fn acquire(&self, request: &CheckExecutionRequest) -> Result<CheckOwnership, WeftonError> {
        let store = self.state.store();
        let (project_id, agent_id, task) = if let Some((project, leader)) = &self.batch {
            if request.cancel_ref.is_some() {
                return Err(refused("verification check owner scope mismatch"));
            }
            (project.clone(), leader.clone(), None)
        } else {
            let task = request
                .cancel_ref
                .as_deref()
                .filter(|id| !id.is_empty())
                .ok_or_else(|| refused("verification check has no task owner"))?;
            let row = store
                .get("tasks", task)?
                .ok_or_else(|| refused("check task disappeared"))?;
            let field = |name| match row.fields.get(name) {
                Some(JsonValue::String(value)) if !value.is_empty() => Some(value.clone()),
                _ => None,
            };
            let project = field("projectId").ok_or_else(|| refused("check task has no project"))?;
            let agent = field("assignee").ok_or_else(|| refused("check task has no assignee"))?;
            (project, agent, Some(task))
        };
        // The limits and the books follow the identity in the request, so
        // it must be the one found here. It never replaces it.
        if request.project_id != project_id
            || request.space_id != agent_id
            || (!request.task_id.is_empty() && Some(request.task_id.as_str()) != task)
        {
            return Err(refused("verification check owner scope mismatch"));
        }
        // What a crash left for this project goes now, before this run
        // adds its own row.
        sweep_crashed_launches(store, &project_id, task)?;
        let id = wefton_foundation::core_ids::new_id("verifycheck")?;
        let id = wefton_foundation::core_ids::opaque_id_text(&id).to_owned();
        let now = SystemTime::now();
        let mut scope = self.scope.clone();
        scope.project_id = Some(project_id.clone());
        let work = WorkIdentity {
            interface_revision: "N01-check".into(),
            schema_version: 1,
            request_id: id.clone(),
            scope: scope.clone(),
            reason_code: "verification.check".into(),
            project_id,
            agent_id,
            run_id: if request.run_id.is_empty() {
                id.clone()
            } else {
                request.run_id.clone()
            },
            session_id: String::new(),
            turn_id: None,
            attempt_id: id.clone(),
            request_message_ids: vec![],
            task_ids: task.into_iter().map(str::to_owned).collect(),
            runtime_id: "bubblewrap".into(),
            mode: "verification".into(),
            context_identity_ref: request.copy_path.to_string_lossy().into_owned(),
            owner_epoch: 1,
            checkpoint_ref: None,
            stop_intent_revision: 0,
            predecessor_attempt_id: None,
        };
        let tree = ProcessTreeIdentity {
            interface_revision: work.interface_revision.clone(),
            schema_version: work.schema_version,
            request_id: id.clone(),
            scope: scope.clone(),
            reason_code: work.reason_code.clone(),
            tree_id: id.clone(),
            work_identity_ref: id.clone(),
            owner_epoch: work.owner_epoch,
            boot_identity: String::new(),
            root_pid: 0,
            root_start_identity: String::new(),
            supervision_ref: id.clone(),
            supervision_mechanism: SupervisionMechanism::ProcessGroup,
            assignment_status: AssignmentStatus::Unverified,
            mechanism_evidence_ref: id.clone(),
            lifecycle_claim_ref: id.clone(),
            backend_invocation_id: id.clone(),
            launch_version_ref: self.image.clone(),
            created_at: now,
            last_verified_at: now,
        };
        let pending = TreeCloseResult {
            interface_revision: tree.interface_revision.clone(),
            schema_version: tree.schema_version,
            request_id: id.clone(),
            scope,
            reason_code: tree.reason_code.clone(),
            status: TreeCloseStatus::CleanupUnconfirmed,
            tree_id: id.clone(),
            verified_scopes: vec![],
            unconfirmed_scopes: vec![id.clone()],
            exit_code: None,
            signal: None,
            pending_operation_id: Some(id.clone()),
        };
        let mut fields = std::collections::BTreeMap::from([
            (
                "copyPath".into(),
                JsonValue::String(work.context_identity_ref.clone()),
            ),
            ("image".into(), JsonValue::String(self.image.clone())),
            ("state".into(), JsonValue::String("reserved".into())),
        ]);
        if let Some(task) = task {
            fields.insert("taskId".into(), JsonValue::String(task.into()));
        } else {
            fields.insert(
                "projectId".into(),
                JsonValue::String(work.project_id.clone()),
            );
            fields.insert("leaderId".into(), JsonValue::String(work.agent_id.clone()));
        }
        store.insert(COLLECTION, &InsertRecord { id, fields })?;
        Ok(CheckOwnership {
            work,
            tree,
            pending,
        })
    }

    fn refuse_reservation(&self, reservation: CheckOwnership, error: WeftonError) -> WeftonError {
        match record_refusal(self.state.store(), reservation, error) {
            OwnedCheckLaunch::Refused(error) => error,
            _ => refused("verification refusal could not be recorded"),
        }
    }

    fn launch_owned(
        &self,
        request: &CheckExecutionRequest,
        mut launch: PreparedCheckLaunch,
        mut owned: CheckOwnership,
    ) -> OwnedCheckLaunch {
        // A busy computer starts a sandbox slowly: a short check limit does
        // not apply to that.
        let deadline = Instant::now() + launch.wall_timeout.max(STARTUP_ALLOWANCE);
        let unit = launch.scope_unit().map(str::to_owned);
        let store = self.state.store();
        let mut backoffs = [Duration::from_millis(100), Duration::from_millis(400)].into_iter();
        loop {
            owned.tree.boot_identity.clear();
            owned.tree.root_pid = 0;
            owned.tree.root_start_identity.clear();
            let command = launch.command.stdin(Stdio::piped()).process_group(0);
            let mut child = match Waited::spawn(command) {
                Ok(child) => child,
                Err(error) => {
                    return record_refusal(
                        store,
                        owned,
                        refused(&format!("cannot start verification bubblewrap: {error}")),
                    );
                }
            };
            // Watch from spawn: every ending path below (including the
            // pre-gate refusals) proves the tree empty from sightings plus
            // live parent links, and sightings only exist when watching
            // started before the processes were born.
            let registry = TreeRegistry::watch_scoped(child.id_for_words(), unit.as_deref());
            let pidfd = i32::try_from(child.id_for_words())
                .ok()
                .filter(|pid| *pid > 1)
                .and_then(Pid::from_raw)
                .and_then(wefton_process::proc_ref::open_poll_pidfd);
            let mut gate = child.take_stdin();
            let receiver = match start_readers(&mut child) {
                Ok(receiver) => receiver,
                Err(error) => {
                    return refuse_or_uncertain(store, child, owned, error, request, &registry);
                }
            };
            let (boot, start) = match register_gated_group(&child, deadline) {
                Ok(registered) => registered,
                Err(error) => {
                    let error = child
                        .ended()
                        .ok()
                        .flatten()
                        .map_or(error, |status| pre_gate_refusal(&receiver, status));
                    return refuse_or_uncertain(store, child, owned, error, request, &registry);
                }
            };
            owned.tree.boot_identity = boot;
            owned.tree.root_pid = child.id_for_words();
            owned.tree.root_start_identity = start.to_string();
            owned.tree.last_verified_at = SystemTime::now();
            if let Err(error) = store_phase(store, &owned.tree, "running") {
                return refuse_or_uncertain(store, child, owned, error, request, &registry);
            }
            if let Some(expected) = &launch.cargo_target
                && !wefton_isolation_backends::linux_rust_toolchain::verify_cargo_mount(
                    child.id_for_words(),
                    expected,
                    deadline,
                )
                && child.ended().ok().flatten().is_none()
            {
                let error = cargo_mount_mismatch();
                let until = Instant::now() + request.cleanup_timeout;
                // The group close alone cannot see a descendant that left
                // the group, so the tree is ended and proven empty first;
                // only both together may be recorded as refused.
                let tree_empty = matches!(
                    registry.end(
                        &mut child,
                        &TreeEndOptions {
                            prior: &Default::default(),
                            cgroup: None,
                            mode: TreeEndMode::Kill,
                            reap_root: false,
                            deadline: until,
                            proc_root: None,
                        },
                    ),
                    TreeEndVerdict::ProvenEmpty
                );
                let group_closed = registry
                    .close_group(&mut child, TreeCloseMode::Cancel, until)
                    .is_ok();
                if tree_empty && group_closed {
                    return record_refusal(store, owned, error);
                }
                return uncertain(owned, error);
            }
            let status = if let Some(status) = child.ended().ok().flatten() {
                status
            } else {
                let gate_result = if Instant::now() >= deadline {
                    Err(refused(
                        "verification deadline elapsed before the check gate opened",
                    ))
                } else if let Some(gate) = &mut gate {
                    gate.write_all(&[1])
                        .map_err(|error| check_error("check_gate_write_failed", &error.to_string()))
                } else {
                    Err(refused("check launch gate unavailable"))
                };
                match gate_result {
                    Ok(()) => {
                        // The gate opened: the wrapper may still fail its
                        // setup (a missing mount point) before the command
                        // starts. The status watch tells the two apart, so
                        // the parent's copy closes now, on the only path
                        // that keeps launching with these fds.
                        if let Some(watch) = launch.status.as_ref() {
                            watch.release_parent();
                        }
                        return OwnedCheckLaunch::Started {
                            ownership: Box::new(owned.clone()),
                            handle: Box::new(CheckHandle {
                                child: Some(child),
                                state: self.state.clone(),
                                owned,
                                receiver,
                                eof: 0,
                                closed: None,
                                registry: Some(registry),
                                pidfd,
                                unconfirmed: CompleteTreeMembers::default(),
                                status: launch.status.take(),
                                stderr_sniff: Vec::new(),
                            }),
                        };
                    }
                    Err(error) => {
                        let wait_until = deadline.min(Instant::now() + Duration::from_millis(200));
                        loop {
                            if let Some(status) = child.ended().ok().flatten() {
                                break status;
                            }
                            let remaining = wait_until.saturating_duration_since(Instant::now());
                            if remaining.is_zero() {
                                return refuse_or_uncertain(
                                    store, child, owned, error, request, &registry,
                                );
                            }
                            std::thread::sleep(remaining.min(Duration::from_millis(5)));
                        }
                    }
                }
            };
            let until = Instant::now() + request.cleanup_timeout;
            // The root already exited, but its descendants may outlive it
            // outside the group; end the sighted tree and prove it empty
            // before the group close reaps and reports.
            let verdict = registry.end(
                &mut child,
                &TreeEndOptions {
                    prior: &Default::default(),
                    cgroup: None,
                    mode: TreeEndMode::Kill,
                    reap_root: false,
                    deadline: until,
                    proc_root: None,
                },
            );
            let cleanup = registry.close_group(&mut child, TreeCloseMode::Cancel, until);
            let mut error = pre_gate_refusal(&receiver, status);
            if verdict != TreeEndVerdict::ProvenEmpty {
                error.message.push_str(". Tree close unverified: ");
                match &verdict {
                    TreeEndVerdict::StillAlive(alive) => {
                        error
                            .message
                            .push_str(&format!("{} processes still alive", alive.len()));
                    }
                    // The owned path never names unconfirmed strays; kept for
                    // the shared verdict.
                    TreeEndVerdict::Unconfirmed(names) => {
                        error
                            .message
                            .push_str(&format!("{} processes still unconfirmed", names.len()));
                    }
                    TreeEndVerdict::NotProvable(reason) => error.message.push_str(reason),
                    TreeEndVerdict::ProvenEmpty => {}
                }
                return uncertain(owned, error);
            }
            if let Err(cleanup_error) = cleanup {
                error.message.push_str(". Group cleanup unconfirmed: ");
                error.message.push_str(&cleanup_error.message);
                return uncertain(owned, error);
            }
            if let Some(backoff) = backoffs.next()
                && backoff < deadline.saturating_duration_since(Instant::now())
            {
                std::thread::sleep(backoff);
                if Instant::now() < deadline {
                    continue;
                }
            }
            return record_refusal(store, owned, error);
        }
    }
}

fn pre_gate_refusal(
    receiver: &Receiver<Result<OwnedCheckEvent, WeftonError>>,
    status: ExitStatus,
) -> WeftonError {
    let wait_until = Instant::now() + Duration::from_millis(300);
    let mut stderr = Vec::new();
    let mut eofs = 0;
    while eofs < 2 && Instant::now() < wait_until {
        match receiver.recv_timeout(wait_until.saturating_duration_since(Instant::now())) {
            Ok(Ok(OwnedCheckEvent::Data {
                stderr: is_stderr,
                bytes,
            })) => {
                if is_stderr && stderr.len() < 1024 {
                    let keep = (1024 - stderr.len()).min(bytes.len());
                    stderr.extend_from_slice(&bytes[..keep]);
                }
            }
            Ok(Ok(OwnedCheckEvent::Eof(_))) => eofs += 1,
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let detail = String::from_utf8_lossy(&stderr).trim().to_owned();
    refused(&format!(
        "verification bubblewrap exited before the check gate opened ({status}): {}",
        if detail.is_empty() {
            "bubblewrap wrote no stderr".into()
        } else {
            detail
        }
    ))
}

fn refuse_or_uncertain(
    store: &dyn StorePort,
    mut child: Waited,
    owned: CheckOwnership,
    error: WeftonError,
    request: &CheckExecutionRequest,
    registry: &TreeRegistry,
) -> OwnedCheckLaunch {
    let until = Instant::now() + request.cleanup_timeout;
    // The tree is ended and proven empty by sightings plus parent links
    // first: the group close alone cannot see a descendant that left the
    // group. Without a registered group the proof is the whole close and
    // reaps the root; otherwise the group close still reaps and reports,
    // but only a proven-empty tree may be recorded as refused.
    let unregistered = owned.tree.root_pid == 0;
    let tree_empty = matches!(
        registry.end(
            &mut child,
            &TreeEndOptions {
                prior: &Default::default(),
                cgroup: None,
                mode: TreeEndMode::Kill,
                reap_root: unregistered,
                deadline: until,
                proc_root: None,
            },
        ),
        TreeEndVerdict::ProvenEmpty
    );
    let stopped = if unregistered {
        tree_empty
    } else {
        let group_closed = registry
            .close_group(&mut child, TreeCloseMode::Cancel, until)
            .is_ok();
        tree_empty && group_closed
    };
    if stopped {
        return record_refusal(store, owned, refused(&error.message));
    }
    // Not proven ended: the child's drop hands it to whoever still reaps it.
    uncertain(owned, error)
}

fn record_refusal(
    store: &dyn StorePort,
    owned: CheckOwnership,
    error: WeftonError,
) -> OwnedCheckLaunch {
    // Released and proven not running: the row goes away with the run,
    // and the check's copy can go.
    if let Err(store_error) = store.delete(COLLECTION, &owned.tree.tree_id, None) {
        return uncertain(
            owned,
            check_error(
                "check_refusal_unconfirmed",
                &format!("{}: {}", error.message, store_error.message),
            ),
        );
    }
    let mut error = error;
    error.details.insert(
        wefton_review::verify_exec::NOT_STARTED.into(),
        JsonValue::Bool(true),
    );
    OwnedCheckLaunch::Refused(error)
}

fn uncertain(owned: CheckOwnership, error: WeftonError) -> OwnedCheckLaunch {
    OwnedCheckLaunch::Uncertain(Box::new(UncertainOwnedCheck {
        tree: (owned.tree.root_pid != 0).then_some(owned.tree),
        closure: Some(owned.pending),
        error,
    }))
}

fn start_readers(
    child: &mut Waited,
) -> Result<Receiver<Result<OwnedCheckEvent, WeftonError>>, WeftonError> {
    let (send, receive) = sync_channel(1);
    let stdout = child
        .take_stdout()
        .ok_or_else(|| refused("check stdout unavailable"))?;
    let stderr = child
        .take_stderr()
        .ok_or_else(|| refused("check stderr unavailable"))?;
    let streams: [Box<dyn Read + Send>; 2] = [Box::new(stdout), Box::new(stderr)];
    for (index, mut stream) in streams.into_iter().enumerate() {
        let send = send.clone();
        std::thread::Builder::new()
            .spawn(move || {
                let stderr = index == 1;
                let mut buffer = [0; 4096];
                loop {
                    let event = match stream.read(&mut buffer) {
                        Ok(0) => Ok(OwnedCheckEvent::Eof(stderr)),
                        Ok(n) => Ok(OwnedCheckEvent::Data {
                            stderr,
                            bytes: buffer[..n].to_vec(),
                        }),
                        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(error) => {
                            Err(check_error("check_stream_read_failed", &error.to_string()))
                        }
                    };
                    let done = !matches!(&event, Ok(OwnedCheckEvent::Data { .. }));
                    if send.send(event).is_err() || done {
                        break;
                    }
                }
            })
            .map_err(|error| check_error("check_reader_start_failed", &error.to_string()))?;
    }
    Ok(receive)
}

struct CheckHandle {
    child: Option<Waited>,
    state: Arc<dyn StatePorts>,
    owned: CheckOwnership,
    receiver: Receiver<Result<OwnedCheckEvent, WeftonError>>,
    eof: u8,
    closed: Option<TreeCloseResult>,
    registry: Option<TreeRegistry>,
    pidfd: Option<std::os::fd::OwnedFd>,
    unconfirmed: CompleteTreeMembers,
    status: Option<SandboxStatusWatch>,
    /// The tail of the wrapper's stderr (at most a kilobyte): when the
    /// wrapper exits before the command starts, this carries its sentence.
    stderr_sniff: Vec<u8>,
}

fn end_check_tree(
    registry: Option<&TreeRegistry>,
    child: &mut Waited,
    options: &TreeEndOptions<'_>,
) -> TreeEndVerdict {
    match registry {
        Some(registry) => registry.end(child, options),
        None => end_contained_tree(child, options),
    }
}

/// A wrapper exit before the command started: the sandbox could not be
/// built, so the check could not run. Never the check failing: no exit
/// code is recorded, and the copy is released as never started.
fn sandbox_setup_failure(exit: &ChildExit, sniff: &[u8]) -> WeftonError {
    let sentence = String::from_utf8_lossy(sniff)
        .lines()
        .rfind(|line| !line.trim().is_empty())
        .unwrap_or("bubblewrap wrote no stderr")
        .chars()
        .take(500)
        .collect::<String>();
    let end = if let Some(code) = exit.exit_code {
        format!("bwrap exit {code}")
    } else if let Some(signal) = exit.signal.as_deref() {
        format!("bwrap killed by {signal}")
    } else {
        "bwrap exited".to_string()
    };
    let mut error = WeftonError {
        code: ErrorCode::Unsupported,
        message: format!(
            "check could not run: the sandbox failed before the command started ({end}): {sentence} / 檢查無法執行：沙盒在命令啟動前失敗（{end}）：{sentence}"
        ),
        details: [(
            "reason".into(),
            JsonValue::String("sandbox_unavailable".into()),
        )]
        .into(),
    };
    // Recorded and proven not running: the check's copy can go.
    error.details.insert(
        wefton_review::verify_exec::NOT_STARTED.into(),
        JsonValue::Bool(true),
    );
    error
}

impl CheckHandle {
    fn sniff_stderr(&mut self, bytes: &[u8]) {
        self.stderr_sniff.extend_from_slice(bytes);
        if self.stderr_sniff.len() > 1024 {
            let drop = self.stderr_sniff.len() - 1024;
            self.stderr_sniff.drain(..drop);
        }
    }

    fn close(
        &mut self,
        mode: TreeCloseMode,
        slice: Duration,
    ) -> Result<Option<TreeCloseResult>, WeftonError> {
        if self.closed.is_none() {
            let end = Instant::now() + slice;
            // The process group covers only its own group id: a descendant
            // that leaves the group (new session) is invisible to it. The
            // tree is ended and proven empty by sightings plus parent
            // links first; Cancel stops and kills it, Drain waits for the
            // natural exit without signaling. The group close still reaps
            // the root and reports how it died. While the tree is still
            // live or not provable, None asks the caller to poll again;
            // the unconfirmed set is carried into the next attempt so
            // orphans reparented between the attempts stay visible.
            let verdict = {
                let Some(child) = self.child.as_mut() else {
                    return Ok(None);
                };
                end_check_tree(
                    self.registry.as_ref(),
                    child,
                    &TreeEndOptions {
                        prior: &self.unconfirmed,
                        cgroup: None,
                        mode: if matches!(mode, TreeCloseMode::Cancel) {
                            TreeEndMode::Kill
                        } else {
                            TreeEndMode::Drain
                        },
                        reap_root: false,
                        deadline: end,
                        proc_root: None,
                    },
                )
            };
            match verdict {
                TreeEndVerdict::ProvenEmpty => {}
                TreeEndVerdict::StillAlive(alive) => {
                    self.unconfirmed.extend(alive);
                    return Ok(None);
                }
                // The owned path never names unconfirmed strays; kept for
                // the shared verdict.
                TreeEndVerdict::Unconfirmed(_) | TreeEndVerdict::NotProvable(_) => return Ok(None),
            }
            let Some(child) = self.child.as_mut() else {
                return Ok(None);
            };
            let closed = match self.registry.as_ref() {
                Some(registry) => registry.close_group(child, mode, end),
                None => close_group(child, mode, end),
            };
            let Ok(report) = closed else {
                return Ok(None);
            };
            let mut close = self.owned.pending.clone();
            close.status = TreeCloseStatus::VerifiedDead;
            close.verified_scopes = std::mem::take(&mut close.unconfirmed_scopes);
            close.exit_code = report.exit_code;
            close.signal = report.signal;
            close.pending_operation_id = None;
            self.closed = Some(close);
            if let Some(registry) = self.registry.as_ref() {
                registry.stop();
            }
        }
        // The run is released: its row goes away with it. A delete that
        // fails leaves a `running` row the next start's sweep takes.
        self.state
            .store()
            .delete(COLLECTION, &self.owned.tree.tree_id, None)?;
        Ok(self.closed.clone())
    }
}

impl Drop for CheckHandle {
    fn drop(&mut self) {
        if self.closed.is_none() {
            let _ = self.close(TreeCloseMode::Cancel, Duration::from_secs(1));
        }
        if self.closed.is_none()
            && let Some(mut child) = self.child.take()
        {
            // Last resort: keep ending the tree in the background instead
            // of dropping a possibly live tree and its handle.
            let prior = self.unconfirmed.clone();
            let registry = self.registry.take();
            std::thread::spawn(move || {
                let end = Instant::now() + Duration::from_secs(5);
                let _ = end_check_tree(
                    registry.as_ref(),
                    &mut child,
                    &TreeEndOptions {
                        prior: &prior,
                        cgroup: None,
                        mode: TreeEndMode::Kill,
                        reap_root: true,
                        deadline: end,
                        proc_root: None,
                    },
                );
                let _ = wefton_process::reap::wait_group(
                    &mut child,
                    wefton_process::reap::GROUP_END_LIMIT,
                );
            });
        }
    }
}

impl OwnedCheckHandle for CheckHandle {
    fn root_pid(&self) -> u32 {
        self.child
            .as_ref()
            .map(|child| child.id_for_words())
            .unwrap_or(self.owned.tree.root_pid)
    }

    fn poll_output(&mut self, slice: Duration) -> Result<OwnedCheckEvent, WeftonError> {
        if self.eof == 2 {
            // A running command may close both output streams long before
            // it exits. Wait on the owned root instead of repeatedly
            // entering tree cleanup while it runs.
            let deadline = Instant::now() + slice;
            if self.closed.is_none()
                && let Some(fd) = self.pidfd.as_ref()
            {
                use rustix::event::{PollFd, PollFlags, Timespec, poll};
                let timeout = Timespec {
                    tv_sec: slice.as_secs() as i64,
                    tv_nsec: slice.subsec_nanos().into(),
                };
                match poll(&mut [PollFd::new(fd, PollFlags::IN)], Some(&timeout)) {
                    Ok(0) | Err(rustix::io::Errno::INTR) => return Ok(OwnedCheckEvent::Idle),
                    Ok(_) => {}
                    Err(_) => self.pidfd = None,
                }
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            let Some(close) = self.close(TreeCloseMode::Drain, remaining)? else {
                return Ok(OwnedCheckEvent::Idle);
            };
            let exit = ChildExit {
                exit_code: close.exit_code,
                signal: close.signal,
            };
            // The wrapper exits the same way for a failing mount and a
            // failing command. Only the status watch tells them apart: no
            // `exit-code` document means the command never started, so the
            // run is the sandbox failing, never the check failing. A
            // command that passed needs no proof either way.
            if exit.exit_code != Some(0)
                && self
                    .status
                    .as_ref()
                    .is_some_and(|watch| !watch.command_proven())
            {
                return Err(sandbox_setup_failure(&exit, &self.stderr_sniff));
            }
            return Ok(OwnedCheckEvent::Exit(exit));
        }
        match self.receiver.recv_timeout(slice) {
            Ok(event) => {
                if matches!(event, Ok(OwnedCheckEvent::Eof(_))) {
                    self.eof += 1;
                }
                if let Ok(OwnedCheckEvent::Data {
                    stderr: true,
                    bytes,
                }) = &event
                {
                    self.sniff_stderr(bytes);
                }
                event
            }
            Err(RecvTimeoutError::Timeout) => Ok(OwnedCheckEvent::Idle),
            Err(RecvTimeoutError::Disconnected) => Err(check_error(
                "check_stream_lost",
                "verification output ended without EOF",
            )),
        }
    }

    fn poll_close(
        &mut self,
        mode: TreeCloseMode,
        _: &CheckExecutionRequest,
        slice: Duration,
    ) -> Option<TreeCloseResult> {
        match self.close(mode, slice) {
            Ok(close) => close,
            Err(_) => Some(self.owned.pending.clone()),
        }
    }

    fn pending_close(&mut self) -> TreeCloseResult {
        self.owned.pending.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_state_ports::store::{
        AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, LockOptions, StoredRecord,
        VersionedPatch,
    };
    type R<T> = Result<T, WeftonError>;
    type StoreUpdate = dyn Fn(&StoredRecord) -> R<()> + Send + Sync;
    struct FixtureStore {
        on_update: Box<StoreUpdate>,
        rows: Vec<StoredRecord>,
        deleted: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        fail_delete: bool,
    }

    impl FixtureStore {
        fn updating(on_update: Box<StoreUpdate>) -> Self {
            Self {
                on_update,
                rows: Vec::new(),
                deleted: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
                fail_delete: false,
            }
        }
    }

    impl StorePort for FixtureStore {
        fn get(&self, _: &str, _: &str) -> R<Option<StoredRecord>> {
            Ok(Some(StoredRecord {
                id: "task".into(),
                version: 1,
                fields: [
                    ("projectId".into(), JsonValue::String("p".into())),
                    ("assignee".into(), JsonValue::String("a".into())),
                ]
                .into(),
            }))
        }
        fn list(&self, _: &str, predicate: &dyn Fn(&StoredRecord) -> bool) -> R<Vec<StoredRecord>> {
            Ok(self
                .rows
                .iter()
                .filter(|row| predicate(row))
                .cloned()
                .collect())
        }
        fn insert(&self, _: &str, row: &InsertRecord) -> R<DurableCommit<StoredRecord>> {
            Ok(DurableCommit {
                value: StoredRecord {
                    id: row.id.clone(),
                    version: 1,
                    fields: row.fields.clone(),
                },
            })
        }
        fn update(
            &self,
            _: &str,
            id: &str,
            _: Option<u64>,
            patch: &mut dyn FnMut(&mut StoredRecord) -> R<Option<StoredRecord>>,
        ) -> R<DurableCommit<StoredRecord>> {
            let mut row = StoredRecord {
                id: id.into(),
                version: 1,
                fields: Default::default(),
            };
            let row = patch(&mut row)?.unwrap();
            (self.on_update)(&row)?;
            Ok(DurableCommit { value: row })
        }
        fn update_many(
            &self,
            _: &str,
            _: &[VersionedPatch],
        ) -> R<DurableCommit<Vec<StoredRecord>>> {
            unreachable!()
        }
        fn delete(&self, _: &str, id: &str, _: Option<u64>) -> R<DurableCommit<bool>> {
            if self.fail_delete {
                return Err(check_error("store_failed", "fixture store failure"));
            }
            self.deleted.lock().unwrap().push(id.into());
            Ok(DurableCommit { value: true })
        }
        fn prune(&self, _: &str, _: &dyn Fn(&StoredRecord) -> bool, _: bool) -> R<Vec<String>> {
            unreachable!()
        }
        fn archive_and_prune(
            &self,
            _: &str,
            _: &str,
            _: &dyn Fn(&StoredRecord) -> bool,
            _: &mut dyn FnMut(&StoredRecord) -> R<InsertRecord>,
        ) -> R<DurableCommit<Vec<String>>> {
            unreachable!()
        }
        fn commit_audited(
            &self,
            _: &[AuditedChange],
            _: &[AuditObligation],
        ) -> R<DurableCommit<()>> {
            unreachable!()
        }
        fn acquire_file_lock(&self, _: &Path, _: &LockOptions) -> R<Box<dyn AdvisoryLock>> {
            unreachable!()
        }
    }
    struct FakeState(FixtureStore);
    impl StatePorts for FakeState {
        fn store(&self) -> &dyn StorePort {
            &self.0
        }
        fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
            unreachable!()
        }
        fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
            unreachable!()
        }
        fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
            unreachable!()
        }
        fn project_store(&self, _: &str) -> R<&dyn StorePort> {
            unreachable!()
        }
    }
    fn check_owner(store: FixtureStore) -> CheckOwner {
        CheckOwner {
            state: Arc::new(FakeState(store)),
            scope: PlatformScope {
                os: "test".into(),
                user_identity: "u".into(),
                data_dir_identity: "d".into(),
                project_id: None,
            },
            image: "fixture".into(),
            batch: None,
        }
    }

    fn request_fixture() -> CheckExecutionRequest {
        use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
        CheckExecutionRequest {
            project_id: "p".into(),
            space_id: "a".into(),
            task_id: "task".into(),
            run_id: "run-fixture".into(),
            limits: None,
            check_limits: None,
            kind: wefton_execution_ports::isolation_backend::CheckSandboxKind::Native,
            sandbox: JsonValue::Null,
            copy_path: "/copy".into(),
            cwd: ".".into(),
            argv: vec!["true".into()],
            work_read_write: false,
            deadline: PlatformDeadline {
                operation_id: "test".into(),
                phase: "check".into(),
                remaining_ms: 10_000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            },
            cancel_ref: Some("task".into()),
            output_cap_bytes: 10,
            cancel_slice_ms: 50,
            cleanup_timeout: Duration::from_secs(1),
        }
    }

    #[test]
    fn closed_store_failure_reaches_output_caller_without_waiting() {
        let owner = check_owner(FixtureStore {
            on_update: Box::new(|_| Err(check_error("store_failed", "fixture store failure"))),
            rows: Vec::new(),
            deleted: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            fail_delete: true,
        });
        let request = request_fixture();
        let owned = owner.acquire(&request).unwrap();
        let close = owned.pending.clone();
        let mut child = Waited::spawn(&mut std::process::Command::new("true")).unwrap();
        child.wait().unwrap();
        let (_, receiver) = std::sync::mpsc::channel();
        let mut handle = CheckHandle {
            child: Some(child),
            state: owner.state.clone(),
            owned,
            receiver,
            eof: 2,
            closed: Some(close),
            registry: None,
            pidfd: None,
            unconfirmed: CompleteTreeMembers::default(),
            status: None,
            stderr_sniff: Vec::new(),
        };
        let started = Instant::now();
        let error = match handle.poll_output(Duration::from_secs(5)) {
            Err(e) => e,
            Ok(_) => panic!("expected store error"),
        };
        assert_eq!(error.message, "fixture store failure");
        assert!(started.elapsed() < Duration::from_secs(60));
        assert_eq!(
            handle
                .poll_close(TreeCloseMode::Cancel, &request, Duration::from_secs(5))
                .unwrap()
                .status,
            TreeCloseStatus::CleanupUnconfirmed
        );
    }

    /// Compile the group-escape probe: it forks a child that joins its own
    /// process group (invisible to a group kill) while staying attached,
    /// appends the child's pid to its pidfile argument, and then both pause
    /// (bounded by a 30 s self-kill so a test failure cannot leak forever).
    fn compile_escape_helper(dir: &std::path::Path) -> std::path::PathBuf {
        let source = r#"
#include <stdio.h>
#include <unistd.h>
int main(int argc, char **argv) {
    if (argc < 2) return 2;
    pid_t c = fork();
    if (c < 0) return 2;
    if (c == 0) {
        setpgid(0, 0);
        execl("/bin/sleep", "sleep", "30", (char *)0);
        _exit(2);
    }
    FILE *f = fopen(argv[1], "a");
    if (!f) return 2;
    fprintf(f, "%d\n", (int)c);
    fclose(f);
    alarm(30);
    for (;;) pause();
    return 0;
}
"#;
        std::fs::write(dir.join("esc.c"), source).unwrap();
        let helper = dir.join("esc");
        assert!(
            std::process::Command::new("cc")
                .arg("-o")
                .arg(&helper)
                .arg(dir.join("esc.c"))
                .status()
                .unwrap()
                .success()
        );
        helper
    }

    fn assert_recorded_tree_dead(pidfile: &std::path::Path, attempts: usize) {
        let text = std::fs::read_to_string(pidfile).unwrap();
        assert_eq!(text.lines().count(), attempts);
        for pid in text.lines() {
            if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) {
                let (_, fields) = stat.rsplit_once(')').unwrap();
                assert!(
                    matches!(fields.split_whitespace().next(), Some("Z" | "X")),
                    "{stat}"
                );
            }
        }
    }

    #[test]
    fn a_recorded_refusal_says_the_check_never_started() {
        let owner = check_owner(FixtureStore::updating(Box::new(|_| Ok(()))));
        let owned = owner.acquire(&request_fixture()).unwrap();
        let error = owner.refuse_reservation(owned, refused("cancelled"));
        assert_eq!(
            error.details.get(wefton_review::verify_exec::NOT_STARTED),
            Some(&JsonValue::Bool(true))
        );
    }

    #[test]
    fn pre_gate_exit_ends_group_escaped_tree() {
        // The root exits before the gate opens while a group-escaped (new
        // group, still attached) grandchild runs. The pre-gate cleanup ends
        // the sighted tree and proves it empty before the group close, so
        // the escapee dies too. (Fails on a group-only cleanup: the escapee
        // is outside the group and survives. Also fails without watching
        // from spawn: the escapee is reparented by cleanup time and only
        // the sightings find it.)
        let dir = tempfile::tempdir().unwrap();
        let helper = compile_escape_helper(dir.path());
        let escaped = dir.path().join("escaped");
        let owner = check_owner(FixtureStore::updating(Box::new(|row| {
            if row.fields["state"] == JsonValue::String("running".into()) {
                // Slow the gate: the root exits 100 ms after spawn, and
                // the watcher sights the attached escapee on its 25 ms
                // scans long before this store call returns.
                std::thread::sleep(Duration::from_millis(300));
            }
            Ok(())
        })));
        let request = request_fixture();
        let owned = owner.acquire(&request).unwrap();
        let mut command = std::process::Command::new("/bin/sh");
        command
            .args([
                "-c",
                r#""$1" "$2" &
                   sleep 0.1
                   echo 'esc-fixture: pre-gate exit' >&2
                   exit 17"#,
                "fixture",
            ])
            .arg(&helper)
            .arg(&escaped)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let launch = PreparedCheckLaunch {
            command,
            wall_timeout: Duration::from_secs(10),
            cargo_target: None,
            seccomp: None,
            status: None,
        };
        let error = match owner.launch_owned(&request, launch, owned) {
            OwnedCheckLaunch::Refused(error) => error,
            OwnedCheckLaunch::Started { .. } => panic!("pre-gate exit was reported as started"),
            OwnedCheckLaunch::Uncertain(result) => panic!("{}", result.error.message),
        };
        assert_recorded_tree_dead(&escaped, 3);
        assert!(
            error.message.contains("exit status: 17")
                && error.message.contains("esc-fixture: pre-gate exit"),
            "{}",
            error.message
        );
    }

    #[test]
    fn refused_close_ends_group_escaped_tree() {
        // The store fails right after the group registers, while the tree
        // (with a group-escaped grandchild) still runs. The refusal ends
        // the tree and proves it empty rather than closing the group only.
        // (Fails on a group-only refusal: the escapee survives.)
        let dir = tempfile::tempdir().unwrap();
        let helper = compile_escape_helper(dir.path());
        let escaped = dir.path().join("escaped");
        let owner = check_owner(FixtureStore::updating(Box::new(|row| {
            if row.fields["state"] == JsonValue::String("running".into()) {
                // Let the helper fork first: the refusal below must face
                // a live tree with a recorded escapee, not a half-spawn.
                std::thread::sleep(Duration::from_millis(200));
                return Err(check_error("store_failed", "fixture store failure"));
            }
            Ok(())
        })));
        let request = request_fixture();
        let owned = owner.acquire(&request).unwrap();
        let mut command = std::process::Command::new("/bin/sh");
        command
            .args(["-c", r#""$1" "$2" & sleep 5"#, "fixture"])
            .arg(&helper)
            .arg(&escaped)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let launch = PreparedCheckLaunch {
            command,
            wall_timeout: Duration::from_secs(10),
            cargo_target: None,
            seccomp: None,
            status: None,
        };
        match owner.launch_owned(&request, launch, owned) {
            OwnedCheckLaunch::Refused(_) => {}
            OwnedCheckLaunch::Started { .. } => panic!("refusal was reported as started"),
            OwnedCheckLaunch::Uncertain(result) => panic!("{}", result.error.message),
        }
        assert_recorded_tree_dead(&escaped, 1);
    }

    #[test]
    fn persistent_pre_gate_exit_is_retried_and_reports_wrapper_status() {
        let dir = tempfile::tempdir().unwrap();
        let attempts = dir.path().join("attempts");
        let owner = check_owner(FixtureStore::updating(Box::new(|row| {
            if row.fields["state"] == JsonValue::String("running".into()) {
                let JsonValue::Number(JsonNumber::Unsigned(pid)) = row.fields["rootPid"] else {
                    panic!("missing wrapper PID");
                };
                let pid = u32::try_from(pid).unwrap();
                let until = Instant::now() + Duration::from_secs(2);
                let ended = |pid: u32| {
                    std::fs::read_to_string(format!("/proc/{pid}/stat"))
                        .is_ok_and(|stat| stat.contains(") Z "))
                };
                while !ended(pid) {
                    assert!(Instant::now() < until, "wrapper did not exit");
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            Ok(())
        })));
        let request = request_fixture();
        let owned = owner.acquire(&request).unwrap();
        let mut command = std::process::Command::new("/bin/sh");
        command
            .args([
                "-c",
                r#"exec 0<&-
                   sleep 5 </dev/null >/dev/null 2>&1 &
                   printf '%s\n' "$!" >> "$1"
                   echo 'bwrap: setup failed' >&2
                   exit 17"#,
                "fixture",
            ])
            .arg(&attempts)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let launch = PreparedCheckLaunch {
            command,
            wall_timeout: Duration::from_secs(10),
            cargo_target: None,
            seccomp: None,
            status: None,
        };
        let error = match owner.launch_owned(&request, launch, owned) {
            OwnedCheckLaunch::Refused(error) => error,
            OwnedCheckLaunch::Started { .. } => panic!("pre-gate exit was reported as started"),
            OwnedCheckLaunch::Uncertain(result) => panic!("{}", result.error.message),
        };
        let attempts = std::fs::read_to_string(&attempts).unwrap();
        assert_eq!(attempts.lines().count(), 3);
        for pid in attempts.lines() {
            if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) {
                let (_, fields) = stat.rsplit_once(')').unwrap();
                assert!(
                    matches!(fields.split_whitespace().next(), Some("Z" | "X")),
                    "{stat}"
                );
            }
        }
        assert!(
            error.message.contains("exit status: 17")
                && error.message.contains("bwrap: setup failed"),
            "{}",
            error.message
        );
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("sandbox_unavailable".into()))
        );
    }

    fn launch_row(id: &str, fields: &[(&str, JsonValue)]) -> StoredRecord {
        StoredRecord {
            id: id.into(),
            version: 1,
            fields: fields
                .iter()
                .map(|(key, value)| ((*key).to_string(), value.clone()))
                .collect(),
        }
    }

    fn text(value: &str) -> JsonValue {
        JsonValue::String(value.into())
    }

    fn number(value: u64) -> JsonValue {
        JsonValue::Number(JsonNumber::Unsigned(value))
    }

    /// The start-ticks field of a live pid, read from its stat the way
    /// the process table keeps it.
    fn start_ticks(pid: u32) -> u64 {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
        let (_, fields) = stat.rsplit_once(')').unwrap();
        fields.split_whitespace().nth(19).unwrap().parse().unwrap()
    }

    struct Sleeper(std::process::Child);
    impl Drop for Sleeper {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn acquire_sweeps_crashed_launches_for_its_scope_only() {
        // The sweep keeps a live run of its own: this sleeper stands in
        // for one (killed on drop, even when the test panics).
        let sleeper = Sleeper(
            std::process::Command::new("/bin/sleep")
                .arg("30")
                .spawn()
                .unwrap(),
        );
        let pid = sleeper.0.id();
        let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap();
        let live = |id: &str, state: &str, extra: &[(&str, JsonValue)]| {
            let mut fields = vec![
                ("taskId", text("task")),
                ("state", text(state)),
                ("copyPath", text("/copy")),
            ];
            fields.extend(extra.iter().cloned());
            launch_row(id, &fields)
        };
        let identity = |pid: u64, start: &str, boot: &str| {
            vec![
                ("rootPid", number(pid)),
                ("rootStartIdentity", text(start)),
                ("bootIdentity", text(boot)),
            ]
        };
        let start = start_ticks(pid).to_string();
        let rows = vec![
            live("s-closed", "closed", &[]),
            live("s-refused", "refused", &[]),
            live(
                "s-dead-pid",
                "running",
                &identity(u64::from(u32::MAX), "1", boot.trim()),
            ),
            live(
                "s-wrong-boot",
                "running",
                &identity(
                    u64::from(pid),
                    &start,
                    "00000000-0000-0000-0000-000000000000",
                ),
            ),
            live(
                "k-live",
                "running",
                &identity(u64::from(pid), &start, boot.trim()),
            ),
            live("k-reserved", "reserved", &[]),
            launch_row(
                "s-batch",
                &[
                    ("projectId", text("p")),
                    ("leaderId", text("a")),
                    ("state", text("closed")),
                ],
            ),
            launch_row(
                "k-other-task",
                &[("taskId", text("other")), ("state", text("closed"))],
            ),
            launch_row(
                "k-other-project",
                &[("projectId", text("q")), ("state", text("closed"))],
            ),
        ];
        let deleted = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let owner = check_owner(FixtureStore {
            on_update: Box::new(|_| Ok(())),
            rows,
            deleted: deleted.clone(),
            fail_delete: false,
        });
        owner.acquire(&request_fixture()).unwrap();
        let mut swept = deleted.lock().unwrap().clone();
        swept.sort();
        assert_eq!(
            swept,
            vec![
                "s-batch",
                "s-closed",
                "s-dead-pid",
                "s-refused",
                "s-wrong-boot"
            ]
        );
    }

    #[test]
    fn acquire_sweep_stops_at_two_hundred_rows() {
        let rows = (0..201)
            .map(|n| {
                launch_row(
                    &format!("sweep-{n:03}"),
                    &[("taskId", text("task")), ("state", text("closed"))],
                )
            })
            .collect::<Vec<_>>();
        let deleted = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let owner = check_owner(FixtureStore {
            on_update: Box::new(|_| Ok(())),
            rows,
            deleted: deleted.clone(),
            fail_delete: false,
        });
        owner.acquire(&request_fixture()).unwrap();
        let swept = deleted.lock().unwrap();
        assert_eq!(swept.len(), 200);
        assert!(swept.contains(&"sweep-000".to_string()));
        assert!(!swept.contains(&"sweep-200".to_string()));
    }
}
