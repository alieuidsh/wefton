#![allow(dead_code)]

use std::time::Duration;
use wefton_contracts::platform_tree_records::{
    ProcessTreeIdentity, TreeCloseMode, TreeCloseResult,
};
use wefton_execution_ports::clock::ClockPort;
use wefton_execution_ports::isolation_backend::{
    CheckExecutionRequest, CheckExecutionResult, CheckOutputCallback, CheckSandboxKind,
    CheckScopeFacts,
};
use wefton_execution_ports::process::ChildExit;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub(crate) const CHECK_CHUNK_BYTES: usize = 4096;
pub(crate) const CHECK_QUEUE_SLOTS: usize = 1;

pub(crate) enum Launch {
    Started {
        kind: CheckSandboxKind,
        tree: ProcessTreeIdentity,
    },
    Unidentified {
        kind: CheckSandboxKind,
        closure: Option<Box<TreeCloseResult>>,
        error: WeftonError,
    },
    Uncertain {
        kind: CheckSandboxKind,
        tree: ProcessTreeIdentity,
        closure: Box<TreeCloseResult>,
        error: WeftonError,
    },
}

pub(crate) enum Event {
    Data {
        stderr: bool,
        bytes: Box<[u8; CHECK_CHUNK_BYTES]>,
        len: usize,
    },
    Eof(bool),
    Exit(ChildExit),
    Idle,
}

pub(crate) trait CheckLaunch {
    fn launch(&mut self, request: &CheckExecutionRequest) -> Result<Launch, WeftonError>;
    fn poll_output(&mut self, slice: Duration) -> Result<Event, WeftonError>;
    fn poll_close(
        &mut self,
        tree: &ProcessTreeIdentity,
        mode: TreeCloseMode,
        request: &CheckExecutionRequest,
        slice: Duration,
    ) -> Option<TreeCloseResult>;
    fn pending_close(&mut self, tree: &ProcessTreeIdentity) -> TreeCloseResult;
    /// The check is not going to be launched (`None`: cancelled). A launch that
    /// holds a reservation records that and returns the error to report.
    fn refuse_unstarted(&mut self, _error: Option<WeftonError>) -> Option<WeftonError> {
        None
    }
    /// The last scope counters read while the scope still existed, with
    /// the cgroup they came from. `(None, None)` when nothing could be
    /// read: breaches are then not known, never none.
    fn final_facts(&mut self) -> Option<CheckScopeFacts> {
        None
    }
}

fn backend_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "verification backend failed".into(),
        details: [(
            "reason".into(),
            JsonValue::String("verification_backend_failed".into()),
        )]
        .into(),
    }
}

pub(crate) fn bounded_delivery<'a>(
    output: &'a mut CheckOutputCallback<'a>,
    cap: usize,
) -> impl FnMut(bool, &[u8]) -> Result<(), WeftonError> + 'a {
    let mut delivered = 0usize;
    let mut failed = false;
    move |stderr, bytes| {
        let total = delivered.checked_add(bytes.len());
        if failed || total.is_none_or(|total| total > cap) {
            failed = true;
            return Err(backend_error());
        }
        if let Err(error) = output(stderr, bytes) {
            failed = true;
            return Err(error);
        }
        delivered = total.expect("checked above");
        Ok(())
    }
}

fn cleanup_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "verification cleanup unconfirmed".into(),
        details: [(
            "reason".into(),
            JsonValue::String("verification_cleanup_unconfirmed".into()),
        )]
        .into(),
    }
}

fn verified(tree: &ProcessTreeIdentity, closure: &TreeCloseResult) -> bool {
    use wefton_contracts::platform_tree_records::TreeCloseStatus;
    matches!(
        closure.status,
        TreeCloseStatus::VerifiedDead | TreeCloseStatus::AlreadyGone
    ) && closure.tree_id == tree.tree_id
        && closure.scope == tree.scope
        && closure.verified_scopes.contains(&tree.tree_id)
        && closure.unconfirmed_scopes.is_empty()
}

fn remaining(
    request: &CheckExecutionRequest,
    clock: &dyn ClockPort,
    elapsed: Duration,
) -> Duration {
    let budget = Duration::from_millis(request.deadline.remaining_ms).saturating_sub(elapsed);
    match request.deadline.absolute_not_after_utc {
        Some(end) => budget.min(end.duration_since(clock.now()).unwrap_or_default()),
        None => budget,
    }
}

pub(crate) fn supervise(
    capability: &mut dyn CheckLaunch,
    request: &CheckExecutionRequest,
    clock: &dyn ClockPort,
    cancel: &dyn Fn() -> Result<bool, WeftonError>,
    output: &mut CheckOutputCallback<'_>,
) -> Result<CheckExecutionResult, WeftonError> {
    let mut result = CheckExecutionResult {
        facts: None,
        applied: request.limits.clone(),
        kind: request.kind.clone(),
        started_at: None,
        tree: None,
        closure: None,
        exit: None,
        timed_out: false,
        cancelled: false,
        error: None,
    };
    match cancel() {
        Ok(false) => {}
        Ok(true) => {
            if let Some(refused) = capability.refuse_unstarted(None) {
                return Err(refused);
            }
            result.cancelled = true;
            return Ok(result);
        }
        Err(error) => {
            return Err(capability
                .refuse_unstarted(Some(error.clone()))
                .unwrap_or(error));
        }
    }
    let started_at = clock.now();
    let launched = capability.launch(request)?;
    let (kind, tree) = match launched {
        Launch::Unidentified {
            kind,
            closure,
            error,
        } => {
            result.kind = kind;
            result.closure = closure.map(|value| *value);
            result.error = Some(error);
            result.facts = capability.final_facts();
            return Ok(result);
        }
        Launch::Uncertain {
            kind,
            tree,
            closure,
            error,
        } => {
            result.kind = kind;
            result.tree = Some(tree);
            result.closure = Some(*closure);
            result.error = Some(error);
            result.facts = capability.final_facts();
            return Ok(result);
        }
        Launch::Started { kind, tree } => (kind, tree),
    };
    // The limit is the check's own: starting the sandbox is not part of it.
    let elapsed = clock.elapsed_origin();
    result.kind = kind;
    result.error = (result.kind != request.kind).then(backend_error);
    result.started_at = Some(started_at);
    let mut eof = [false; 2];
    let mut closing = false;
    let mut mode = TreeCloseMode::Drain;
    let mut cleanup_start: Option<Duration> = None;
    loop {
        let budget = remaining(request, clock, elapsed());
        // A command that already ended did not run out of time, however long
        // proving its processes gone takes.
        let ended = result.exit.is_some() && eof[0] && eof[1];
        if budget.is_zero() && !ended {
            result.timed_out = true;
        }
        if !result.cancelled && result.error.is_none() {
            match cancel() {
                Ok(true) => result.cancelled = true,
                Ok(false) => {}
                Err(error) => result.error = Some(error),
            }
        }
        if result.timed_out || result.cancelled || result.error.is_some() {
            mode = TreeCloseMode::Cancel;
            closing = true;
            if cleanup_start.is_none() {
                cleanup_start = Some(elapsed());
            }
        }
        if ended && budget.is_zero() && cleanup_start.is_none() {
            // Whatever it left behind is ended now.
            mode = TreeCloseMode::Cancel;
            cleanup_start = Some(elapsed());
        }
        let allowance = if let Some(start) = cleanup_start {
            request
                .cleanup_timeout
                .saturating_sub(elapsed().saturating_sub(start))
        } else {
            budget
        };
        if allowance.is_zero() && cleanup_start.is_some() {
            break;
        }
        let slice = allowance.min(Duration::from_millis(request.cancel_slice_ms.max(1)));
        if closing {
            if let Some(closure) = capability.poll_close(&tree, mode.clone(), request, slice) {
                if verified(&tree, &closure) {
                    result.closure = Some(closure);
                    break;
                }
                result.closure = Some(capability.pending_close(&tree));
                if result.error.is_none() {
                    result.error = Some(cleanup_error());
                }
                break;
            }
        } else {
            match capability.poll_output(slice) {
                Ok(Event::Data { stderr, bytes, len }) if len <= CHECK_CHUNK_BYTES => {
                    if output(stderr, &bytes[..len]).is_err() {
                        result.error = Some(backend_error());
                    }
                }
                Ok(Event::Eof(stderr)) => {
                    eof[usize::from(stderr)] = true;
                    closing = eof[0] && eof[1] && result.exit.is_some();
                }
                Ok(Event::Exit(exit)) => {
                    result.exit = Some(exit);
                    closing = eof[0] && eof[1];
                }
                Ok(Event::Idle) => {}
                Err(error) => result.error = Some(error),
                _ => result.error = Some(backend_error()),
            }
        }
    }
    if result.closure.is_none() {
        result.closure = Some(capability.pending_close(&tree));
        if result.error.is_none() {
            result.error = Some(cleanup_error());
        }
    }
    if result.cancelled || result.timed_out {
        result.exit = None;
    }
    // The check has ended: ask the launch what the kernel says about it.
    result.facts = capability.final_facts();
    result.tree = Some(tree);
    Ok(result)
}
