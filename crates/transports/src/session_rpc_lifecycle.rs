use super::{NativeRpcTransport, NativeSession, native_rpc_error};
use std::sync::{Arc, MutexGuard};
use std::time::Instant;
use wefton_contracts::platform_tree_records::{TreeCloseMode, TreeCloseResult, TreeCloseStatus};
use wefton_contracts::turn_contract::{
    CancellationRequest, CleanupStatus, CloseRequest, CloseResult, TurnDeadline, TurnRequest,
    TurnResult, TurnStatus,
};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

#[derive(Default)]
pub(super) struct State {
    pub closing: bool,
    retired: bool,
    active: Option<Active>,
}
struct Active {
    local_id: String,
    thread_id: String,
    runtime_id: Option<String>,
    outcome: Option<Result<TurnResult, WeftonError>>,
    interrupting: bool,
    interrupt_in_flight: bool,
}

fn state(session: &NativeSession) -> MutexGuard<'_, State> {
    session.state.lock().unwrap_or_else(|p| p.into_inner())
}
#[rustfmt::skip]
fn error(code: ErrorCode, message: &str) -> WeftonError { native_rpc_error(code, message) }

#[rustfmt::skip]
pub(super) fn begin(session: &NativeSession, request: &TurnRequest) -> Result<(), WeftonError> {
    let mut state = state(session);
    if state.closing || state.retired { return Err(error(ErrorCode::InvalidTransition, "Runtime session is closing")); }
    if state.active.as_ref().is_some_and(|a| a.interrupt_in_flight) { return Err(error(ErrorCode::Conflict, "Runtime interrupt is in flight")); }
    state.active = Some(Active { local_id: request.turn_id.clone(), thread_id: request.runtime_session_id.clone(), runtime_id: None, outcome: None, interrupting: false, interrupt_in_flight: false });
    Ok(())
}

pub(super) fn retire(session: &NativeSession) {
    state(session).retired = true;
}

pub(super) fn retired(session: &NativeSession) -> bool {
    let state = state(session);
    state.retired
        && state
            .active
            .as_ref()
            .is_none_or(|active| active.outcome.is_some())
}
#[rustfmt::skip]
pub(super) fn accepted(session: &NativeSession, local_id: &str, runtime_id: &str) {
    let mut state = state(session);
    if let Some(active) = state.active.as_mut().filter(|a| a.local_id == local_id) { active.runtime_id = Some(runtime_id.into()); }
    session.changed.notify_all();
}
/// The runtime's id for the host's turn, while it runs and is not being stopped.
pub(super) fn running_turn(session: &NativeSession, local_id: &str) -> Option<String> {
    let state = state(session);
    state
        .active
        .as_ref()
        .filter(|a| a.local_id == local_id && a.outcome.is_none() && !a.interrupting)
        .filter(|_| !state.closing)
        .and_then(|a| a.runtime_id.clone())
}
#[rustfmt::skip]
pub(super) fn finish(session: &NativeSession, result: &Result<TurnResult, WeftonError>) {
    let mut state = state(session);
    if let Some(active) = state.active.as_mut() { active.outcome = Some(result.clone()); }
    session.changed.notify_all();
}

pub(super) fn forget(transport: &NativeRpcTransport, thread: &str, session: &Arc<NativeSession>) {
    let mut sessions = transport
        ._sessions
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    if sessions
        .get(thread)
        .is_some_and(|current| Arc::ptr_eq(current, session))
    {
        sessions.remove(thread);
    }
}

#[rustfmt::skip]
pub(super) fn shutdown(session: &NativeSession, mode: TreeCloseMode, deadline: &TurnDeadline) -> Result<TreeCloseResult, WeftonError> {
    let mut closed = session.closed.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(result) = &*closed { return result.clone(); }
    let result = session.driver.shutdown(mode, deadline);
    // Only a verified close is final: an unconfirmed close (or an error)
    // must be retried by the next caller, never served from this cache
    // while the tree may still be alive.
    if matches!(&result, Ok(done) if matches!(done.status, TreeCloseStatus::VerifiedDead | TreeCloseStatus::AlreadyGone)) {
        *closed = Some(result.clone());
    }
    result
}

#[rustfmt::skip]
fn wait<'a>(session: &NativeSession, guard: MutexGuard<'a, State>, deadline: Instant) -> Result<MutexGuard<'a, State>, WeftonError> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() { return Err(error(ErrorCode::IoError, "Native interrupt deadline elapsed")); }
    let (guard, _) = session.changed.wait_timeout(guard, remaining).unwrap_or_else(|p| p.into_inner());
    Ok(guard)
}

#[rustfmt::skip]
fn interrupt_session(session: &NativeSession, local_id: &str, deadline: &TurnDeadline) -> Result<TurnResult, WeftonError> {
    let mut state = state(session);
    loop {
        let active = state.active.as_mut().filter(|a| a.local_id == local_id).ok_or_else(|| error(ErrorCode::NotFound, "Unknown active turn"))?;
        if let Some(outcome) = &active.outcome {
            let result = outcome.clone()?;
            return if result.status == TurnStatus::Cancelled { Ok(result) } else { Err(error(ErrorCode::InvalidTransition, "Turn was not interrupted")) };
        }
        if let Some(runtime_id) = active.runtime_id.clone().filter(|_| !active.interrupting) {
            active.interrupting = true;
            active.interrupt_in_flight = true;
            drop(state);
            let thread = session_thread(session)?;
            let sent = session.driver.interrupt_turn(&thread, &runtime_id, deadline);
            state = self::state(session);
            if let Some(active) = state.active.as_mut() { active.interrupt_in_flight = false; }
            if let Err(error) = sent {
                state.closing = true;
                session.changed.notify_all();
                return Err(error);
            }
            continue;
        }
        state = wait(session, state, deadline.expires_at)?;
    }
}

#[rustfmt::skip]
fn session_thread(session: &NativeSession) -> Result<String, WeftonError> {
    let state = state(session);
    state.active.as_ref().map(|a| a.thread_id.clone()).ok_or_else(|| error(ErrorCode::NotFound, "Unknown runtime session"))
}

#[rustfmt::skip]
pub(super) fn interrupt(transport: &NativeRpcTransport, request: &CancellationRequest) -> Result<TurnResult, WeftonError> {
    let sessions: Vec<Arc<NativeSession>> = transport._sessions.lock().unwrap_or_else(|p| p.into_inner()).values().cloned().collect();
    let matches: Vec<_> = sessions.into_iter().filter(|session| state(session).active.as_ref().is_some_and(|a| a.local_id == request.turn_id && a.outcome.is_none())).collect();
    if matches.len() != 1 { return Err(error(if matches.is_empty() { ErrorCode::NotFound } else { ErrorCode::Conflict }, "Unknown or ambiguous active turn")); }
    let session = &matches[0];
    let mut result = interrupt_session(session, &request.turn_id, &request.deadline);
    if let Err(ref error) = result && !matches!(error.code, ErrorCode::InvalidTransition | ErrorCode::NotFound | ErrorCode::Conflict) {
        state(session).closing = true;
        let closed = shutdown(session, TreeCloseMode::Cancel, &request.deadline);
        let thread = state(session).active.as_ref().map(|a| a.thread_id.clone());
        if let Some(thread) = thread { forget(transport, &thread, session); }
        if !matches!(closed, Ok(ref done) if matches!(done.status, TreeCloseStatus::VerifiedDead | TreeCloseStatus::AlreadyGone)) {
            transport._orphans.lock().unwrap_or_else(|p| p.into_inner()).push(session.driver.clone());
            if let Err(error) = &mut result { error.details.insert("cleanup".into(), wefton_foundation::core_error::JsonValue::String("cleanup_unconfirmed".into())); }
        }
    }
    result
}

#[rustfmt::skip]
pub(super) fn drain(transport: &NativeRpcTransport, request: &CloseRequest) -> CloseResult {
    let session = transport._sessions.lock().unwrap_or_else(|p| p.into_inner()).get(&request.runtime_session_id).cloned();
    let Some(session) = session else { return CloseResult { runtime_session_id: request.runtime_session_id.clone(), cleanup: CleanupStatus::CleanupUnconfirmed, reason: Some("unknown_session".into()) }; };
    let mut state = self::state(&session);
    if state.closing { return CloseResult { runtime_session_id: request.runtime_session_id.clone(), cleanup: CleanupStatus::CleanupUnconfirmed, reason: Some("already_closing".into()) }; }
    state.closing = true;
    while request.mode == TreeCloseMode::Drain && state.active.as_ref().is_some_and(|a| a.outcome.is_none()) && Instant::now() < request.deadline.expires_at {
        match wait(&session, state, request.deadline.expires_at) { Ok(next) => state = next, Err(_) => { state = self::state(&session); break; } }
    }
    let active = state.active.as_ref().filter(|a| a.outcome.is_none()).map(|a| a.local_id.clone());
    drop(state);
    let now = Instant::now();
    let cleanup_deadline = TurnDeadline { expires_at: now.checked_add(request.deadline.cleanup_budget).unwrap_or(now), cleanup_budget: request.deadline.cleanup_budget };
    if let Some(id) = active { let _ = interrupt_session(&session, &id, &cleanup_deadline); }
    let mode = if Instant::now() >= request.deadline.expires_at { TreeCloseMode::Cancel } else { request.mode.clone() };
    let closed = shutdown(&session, mode, &cleanup_deadline);
    let now = Instant::now();
    let reap_deadline = now.checked_add(request.deadline.cleanup_budget).unwrap_or(now);
    let mut state = self::state(&session);
    while state.active.as_ref().is_some_and(|a| a.outcome.is_none()) && Instant::now() < reap_deadline {
        match wait(&session, state, reap_deadline) { Ok(next) => state = next, Err(_) => { state = self::state(&session); break; } }
    }
    let finished = state.active.as_ref().is_none_or(|a| a.outcome.is_some());
    drop(state);
    forget(transport, &request.runtime_session_id, &session);
    let verified = finished && matches!(closed, Ok(ref result) if matches!(result.status, TreeCloseStatus::VerifiedDead | TreeCloseStatus::AlreadyGone));
    if !verified { transport._orphans.lock().unwrap_or_else(|p| p.into_inner()).push(session.driver.clone()); }
    CloseResult { runtime_session_id: request.runtime_session_id.clone(), cleanup: if verified { CleanupStatus::VerifiedStopped } else { CleanupStatus::CleanupUnconfirmed }, reason: if verified { None } else { Some("cleanup_unconfirmed".into()) } }
}

#[cfg(test)]
mod shutdown_cache_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    struct FlakyDriver {
        calls: AtomicUsize,
    }

    fn close_result(status: TreeCloseStatus) -> TreeCloseResult {
        TreeCloseResult {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: "test".into(),
            scope: wefton_contracts::platform_records::PlatformScope {
                os: "linux".into(),
                user_identity: "test".into(),
                data_dir_identity: "test".into(),
                project_id: None,
            },
            reason_code: "test".into(),
            status,
            tree_id: "tree-1".into(),
            verified_scopes: Vec::new(),
            unconfirmed_scopes: Vec::new(),
            exit_code: None,
            signal: None,
            pending_operation_id: None,
        }
    }

    fn unused<T>() -> Result<T, WeftonError> {
        panic!("unused driver method")
    }

    impl crate::xport_native_rpc::NativeRpcDriver for FlakyDriver {
        fn probe(
            &self,
            _: std::time::SystemTime,
            _: &TurnDeadline,
            _: &dyn wefton_contracts::turn_contract::CancellationState,
        ) -> Result<crate::acp_driver::DriverCapabilityReport, WeftonError> {
            unused()
        }
        fn start_session(
            &self,
            _: Option<&std::path::Path>,
            _: Option<&str>,
            _: &TurnDeadline,
            _: &dyn wefton_contracts::turn_contract::CancellationState,
        ) -> Result<String, WeftonError> {
            unused()
        }
        fn resume_session(
            &self,
            _: &str,
            _: &TurnDeadline,
            _: &dyn wefton_contracts::turn_contract::CancellationState,
        ) -> Result<String, WeftonError> {
            unused()
        }
        fn send_turn(
            &self,
            _: &str,
            _: &str,
            _: &TurnDeadline,
            _: &dyn wefton_contracts::turn_contract::CancellationState,
        ) -> Result<crate::acp_driver::TurnAcceptance, WeftonError> {
            unused()
        }
        fn subscribe(
            &self,
            _: &str,
        ) -> Result<
            std::sync::Arc<crate::event_queue::EventQueue<crate::event_queue::DriverEvent>>,
            WeftonError,
        > {
            unused()
        }
        fn interrupt_turn(&self, _: &str, _: &str, _: &TurnDeadline) -> Result<(), WeftonError> {
            unused()
        }
        fn has_exited(&self) -> bool {
            false
        }
        fn steer(
            &self,
            _: &wefton_contracts::steer::SteerRequest,
            _: &TurnDeadline,
            _: &dyn wefton_contracts::turn_contract::CancellationState,
        ) -> Result<wefton_contracts::steer::SteerOutcome, WeftonError> {
            unused()
        }
        fn interrupt(
            &self,
            _: &wefton_contracts::turn_contract::CancellationRequest,
        ) -> Result<TurnResult, WeftonError> {
            unused()
        }
        fn cancel(
            &self,
            _: &wefton_contracts::turn_contract::CancellationRequest,
            _: &dyn wefton_contracts::turn_contract::CancellationState,
        ) -> Result<TurnResult, WeftonError> {
            unused()
        }
        fn shutdown(
            &self,
            _: TreeCloseMode,
            _: &TurnDeadline,
        ) -> Result<TreeCloseResult, WeftonError> {
            if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                Ok(close_result(TreeCloseStatus::CleanupUnconfirmed))
            } else {
                Ok(close_result(TreeCloseStatus::VerifiedDead))
            }
        }
    }

    fn deadline() -> TurnDeadline {
        TurnDeadline {
            expires_at: Instant::now() + Duration::from_secs(5),
            cleanup_budget: Duration::from_secs(1),
        }
    }

    #[test]
    fn unconfirmed_shutdown_is_retried_not_cached() {
        let driver = Arc::new(FlakyDriver {
            calls: AtomicUsize::new(0),
        });
        let session = NativeSession {
            verified_progress: false,
            driver: driver.clone(),
            turn_lock: std::sync::Mutex::new(()),
            token_total: std::sync::Mutex::new(None),
            state: std::sync::Mutex::new(State::default()),
            changed: std::sync::Condvar::new(),
            closed: std::sync::Mutex::new(None),
            failure: Arc::new(std::sync::Mutex::new(None)),
            stderr: Default::default(),
        };
        let first = shutdown(&session, TreeCloseMode::Cancel, &deadline()).unwrap();
        assert_eq!(first.status, TreeCloseStatus::CleanupUnconfirmed);
        let second = shutdown(&session, TreeCloseMode::Cancel, &deadline()).unwrap();
        assert_eq!(second.status, TreeCloseStatus::VerifiedDead);
        assert_eq!(driver.calls.load(Ordering::SeqCst), 2);
        let third = shutdown(&session, TreeCloseMode::Cancel, &deadline()).unwrap();
        assert_eq!(third.status, TreeCloseStatus::VerifiedDead);
        assert_eq!(driver.calls.load(Ordering::SeqCst), 2);
    }
}
