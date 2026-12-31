#![allow(dead_code)]

use wefton_contracts::platform_records::PlatformDeadline;
use wefton_contracts::platform_tree_records::{
    ProcessTreeIdentity, TreeCloseMode, TreeCloseRequest, TreeCloseResult, TreeCloseStatus,
    TreeLivenessRequest, TreeLivenessStatus,
};
use wefton_execution_ports::process::{ChildHandle, ProcessPort, SpawnOutcome};

pub(crate) enum TreeCloseOutcome {
    Closed(Box<TreeCloseResult>),
    Unconfirmed,
}

#[rustfmt::skip]
pub(crate) fn close_after_started(
    process: &dyn ProcessPort,
    child: &ChildHandle,
    deadline: &PlatformDeadline,
    cancel_ref: &str,
) -> TreeCloseOutcome {
    let started = std::time::Instant::now();
    let exited = matches!(process.wait_exit(&child.tree, deadline), Ok(Some(_)));
    let mut remaining = deadline.clone();
    remaining.remaining_ms = remaining.remaining_ms.saturating_sub(
        u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
    );
    if !exited {
        let _ = close_started_tree(process, &child.tree, TreeCloseMode::Cancel, &remaining, cancel_ref);
        return TreeCloseOutcome::Unconfirmed;
    }
    close_started_tree(process, &child.tree, TreeCloseMode::Drain, &remaining, cancel_ref)
}

#[rustfmt::skip]
pub(crate) fn uncertain_spawn_result(
    kind: wefton_execution_ports::isolation_backend::CheckSandboxKind,
    tree: Option<ProcessTreeIdentity>,
) -> wefton_execution_ports::isolation_backend::CheckExecutionResult {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    wefton_execution_ports::isolation_backend::CheckExecutionResult { facts: None, applied: None,
        kind, started_at: None, tree, closure: None, exit: None,
        timed_out: false, cancelled: false,
        error: Some(WeftonError {
            code: ErrorCode::IoError,
            message: "verification cleanup unconfirmed".into(),
            details: [("reason".into(), JsonValue::String("verification_cleanup_unconfirmed".into()))].into(),
        }),
    }
}

pub(crate) fn unresolved_spawn(
    kind: wefton_execution_ports::isolation_backend::CheckSandboxKind,
    outcome: SpawnOutcome,
) -> wefton_execution_ports::isolation_backend::CheckExecutionResult {
    let mut result = uncertain_spawn_result(kind, None);
    if let Err(error) = outcome.into_result()
        && let Some(result_error) = &mut result.error
    {
        for (key, value) in error.details {
            if key == "spawn_reconcile_token" || key == "root_pid" {
                result_error.details.insert(key, value);
            }
        }
    }
    result
}

#[rustfmt::skip]
pub(crate) fn spawn_unverified_check(
    process: &dyn ProcessPort,
    request: &wefton_execution_ports::process::ProcessSpawnRequest,
    kind: wefton_execution_ports::isolation_backend::CheckSandboxKind,
    cancel_ref: &str,
) -> wefton_execution_ports::isolation_backend::CheckExecutionResult {
    let tree = match process.spawn_owned(request) {
        SpawnOutcome::Started(child) => {
            let _ = close_after_started(process, &child, &request.deadline, cancel_ref);
            Some(child.tree)
        }
        outcome @ (SpawnOutcome::Uncertain { .. } | SpawnOutcome::Refused(_)) => return unresolved_spawn(kind, outcome),
    };
    uncertain_spawn_result(kind, tree)
}

pub(crate) fn close_started_tree(
    process: &dyn ProcessPort,
    tree: &ProcessTreeIdentity,
    mode: TreeCloseMode,
    deadline: &PlatformDeadline,
    cancel_ref: &str,
) -> TreeCloseOutcome {
    if deadline.remaining_ms == 0
        || deadline
            .absolute_not_after_utc
            .is_some_and(|end| end <= std::time::SystemTime::now())
    {
        return TreeCloseOutcome::Unconfirmed;
    }
    let started = std::time::Instant::now();
    let liveness = TreeLivenessRequest {
        interface_revision: tree.interface_revision.clone(),
        schema_version: tree.schema_version,
        request_id: tree.request_id.clone(),
        scope: tree.scope.clone(),
        reason_code: tree.reason_code.clone(),
        tree: tree.clone(),
        fresh: true,
        deadline: deadline.clone(),
    };
    let Ok(observed) = process.check_fresh_identity(&liveness) else {
        return TreeCloseOutcome::Unconfirmed;
    };
    if observed.scope != tree.scope
        || observed.request_id != tree.request_id
        || !matches!(
            observed.status,
            TreeLivenessStatus::AliveMatch | TreeLivenessStatus::Dead
        )
        || !observed.evidence.iter().any(|entry| {
            entry.owned_scope == tree.supervision_ref && !entry.evidence_ref.is_empty()
        })
    {
        return TreeCloseOutcome::Unconfirmed;
    }
    let mut close_deadline = deadline.clone();
    close_deadline.remaining_ms = deadline
        .remaining_ms
        .saturating_sub(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX));
    if let Some(end) = deadline.absolute_not_after_utc {
        let remaining = end
            .duration_since(std::time::SystemTime::now())
            .unwrap_or_default();
        close_deadline.remaining_ms = close_deadline
            .remaining_ms
            .min(u64::try_from(remaining.as_millis()).unwrap_or(u64::MAX));
    }
    if close_deadline.remaining_ms == 0 {
        return TreeCloseOutcome::Unconfirmed;
    }
    let request = TreeCloseRequest {
        interface_revision: tree.interface_revision.clone(),
        schema_version: tree.schema_version,
        request_id: tree.request_id.clone(),
        scope: tree.scope.clone(),
        reason_code: tree.reason_code.clone(),
        tree: tree.clone(),
        mode,
        reason: "verification".into(),
        deadline: close_deadline,
        cancel_ref: cancel_ref.into(),
    };
    let Ok(result) = process.close_tree(&request) else {
        return TreeCloseOutcome::Unconfirmed;
    };
    if started.elapsed() >= std::time::Duration::from_millis(deadline.remaining_ms)
        || deadline
            .absolute_not_after_utc
            .is_some_and(|end| end <= std::time::SystemTime::now())
        || result.scope != tree.scope
        || result.tree_id != tree.tree_id
        || !matches!(
            result.status,
            TreeCloseStatus::VerifiedDead | TreeCloseStatus::AlreadyGone
        )
        || !result.verified_scopes.contains(&tree.supervision_ref)
        || !result.unconfirmed_scopes.is_empty()
    {
        return TreeCloseOutcome::Unconfirmed;
    }
    TreeCloseOutcome::Closed(Box::new(result))
}

#[rustfmt::skip]
static PENDING_READERS: std::sync::Mutex<std::collections::BTreeMap<String, Vec<std::thread::JoinHandle<()>>>> = std::sync::Mutex::new(std::collections::BTreeMap::new());

#[rustfmt::skip]
pub(crate) fn spawn_check_with_io(
    process: &dyn ProcessPort,
    spawn: &wefton_execution_ports::process::ProcessSpawnRequest,
    request: &wefton_execution_ports::isolation_backend::CheckExecutionRequest,
    clock: &dyn wefton_execution_ports::clock::ClockPort,
    cancel: &dyn Fn() -> Result<bool, wefton_foundation::core_error::WeftonError>,
    output: &mut wefton_execution_ports::isolation_backend::CheckOutputCallback<'_>,
) -> wefton_execution_ports::isolation_backend::CheckExecutionResult {
    use super::check_supervision::{CHECK_CHUNK_BYTES, Event, bounded_delivery};
    use std::{sync::{Arc, atomic::{AtomicBool, Ordering}, mpsc}, time::{Duration, SystemTime}};
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    let backend_error = || WeftonError { code: ErrorCode::IoError, message: "verification backend failed".into(), details: [("reason".into(), JsonValue::String("verification_backend_failed".into()))].into() };
    let origin = clock.elapsed_origin();
    let child = match process.spawn_owned(spawn) {
        SpawnOutcome::Started(child) => child,
        outcome => return unresolved_spawn(request.kind.clone(), outcome),
    };
    let mut result = uncertain_spawn_result(request.kind.clone(), Some(child.tree.clone()));
    result.started_at = Some(clock.now());
    drop(child.stdin);
    let (tx, rx) = mpsc::sync_channel(1);
    let stop = Arc::new(AtomicBool::new(false));
    let mut workers = Vec::new();
    let mut failure = None;
    for (stderr, mut reader) in [(false, child.stdout), (true, child.stderr)] {
        let tx = tx.clone(); let stop = stop.clone();
        match std::thread::Builder::new().spawn(move || {
            while !stop.load(Ordering::Acquire) {
                let mut bytes = Box::new([0; CHECK_CHUNK_BYTES]);
                let event = match reader.read(&mut bytes[..]) {
                    Ok(0) => { let _ = tx.send(Ok(Event::Eof(stderr))); break; }
                    Ok(len) => Ok(Event::Data { stderr, bytes, len }),
                    Err(_) => Err(()),
                };
                let failed = event.is_err();
                if tx.send(event).is_err() || failed { break; }
            }
        }) { Ok(worker) => workers.push(worker), Err(_) => { failure = Some(backend_error()); break; } }
    }
    drop(tx);
    let mut forward = |stderr, bytes: &[u8]| output(stderr, bytes);
    let mut deliver = bounded_delivery(&mut forward, request.output_cap_bytes);
    let mut eof = 0;
    loop {
        let mut budget = Duration::from_millis(request.deadline.remaining_ms).saturating_sub(origin());
        if let Some(end) = request.deadline.absolute_not_after_utc { budget = budget.min(end.duration_since(clock.now()).unwrap_or_default()); }
        result.timed_out = budget.is_zero();
        match cancel() { Ok(value) => result.cancelled |= value, Err(_) => failure = Some(backend_error()) }
        if result.timed_out || result.cancelled || failure.is_some() { break; }
        let slice = budget.min(Duration::from_millis(request.cancel_slice_ms.max(1)));
        if eof == 2 {
            let mut poll = request.deadline.clone(); poll.remaining_ms = 0; poll.absolute_not_after_utc = Some(clock.now());
            match process.wait_exit(&child.tree, &poll) { Ok(Some(exit)) => { result.exit = Some(exit); break; }, Ok(None) => clock.sleep(slice.as_millis() as u64), Err(_) => failure = Some(backend_error()) }
            continue;
        }
        let event = rx.recv_timeout(slice);
        if origin() >= Duration::from_millis(request.deadline.remaining_ms) || request.deadline.absolute_not_after_utc.is_some_and(|end| clock.now() >= end) { result.timed_out = true; break; }
        match cancel() { Ok(true) => { result.cancelled = true; break; }, Ok(false) => {}, Err(_) => { failure = Some(backend_error()); break; } }
        match event {
            Ok(Ok(Event::Data { stderr, bytes, len })) => if let Err(error) = deliver(stderr, &bytes[..len]) { failure = Some(error); },
            Ok(Ok(Event::Eof(_))) => eof += 1,
            Err(mpsc::RecvTimeoutError::Timeout) => {},
            _ => failure = Some(backend_error()),
        }
    }
    stop.store(true, Ordering::Release); drop(rx);
    let mut cleanup = request.deadline.clone();
    cleanup.remaining_ms = u64::try_from(request.cleanup_timeout.as_millis()).unwrap_or(u64::MAX);
    cleanup.absolute_not_after_utc = SystemTime::now().checked_add(request.cleanup_timeout);
    let mode = if result.cancelled || result.timed_out || failure.is_some() { TreeCloseMode::Cancel } else { TreeCloseMode::Drain };
    if let TreeCloseOutcome::Closed(_) = close_started_tree(process, &child.tree, mode, &cleanup, request.cancel_ref.as_deref().unwrap_or(""))
        && let Some(error) = failure { result.error = Some(error); }
    if result.cancelled || result.timed_out { result.exit = None; }
    if let Ok(mut pending) = PENDING_READERS.lock() {
        for handles in pending.values_mut() { handles.retain(|worker| !worker.is_finished()); }
        pending.retain(|_, handles| !handles.is_empty());
        for worker in workers { if worker.is_finished() { let _ = worker.join(); } else { pending.entry(child.tree.tree_id.clone()).or_default().push(worker); } }
    }
    result
}
