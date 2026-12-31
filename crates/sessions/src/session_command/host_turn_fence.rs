use super::host_agent_lock::LockFence;
use crate::turn_dispatch::SendClaimGuard;
use std::sync::Arc;
use std::sync::atomic::AtomicU8;
use std::time::Duration;
use wefton_contracts::turn_contract::CancellationRequest;
use wefton_execution_ports::transport::TransportPort;
use wefton_foundation::core_error::{ErrorCode, WeftonError};

const RETRY: Duration = Duration::from_millis(5);

static LOCK_LOST_RETRY_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[allow(missing_docs)]
pub fn set_lock_lost_retry_interval_for_test(interval: Duration) {
    let micros = u64::try_from(interval.as_micros()).unwrap_or(u64::MAX - 1);
    LOCK_LOST_RETRY_US.store(micros + 1, std::sync::atomic::Ordering::SeqCst);
}

fn lock_lost_retry_interval() -> Duration {
    match LOCK_LOST_RETRY_US.load(std::sync::atomic::Ordering::SeqCst) {
        0 => RETRY,
        stored => Duration::from_micros(stored - 1),
    }
}

pub(super) struct FencedGuard {
    inner: Box<dyn SendClaimGuard>,
    fence: LockFence,
    state: Arc<dyn wefton_state_ports::store::StatePorts>,
    project: String,
    agent: String,
    runtime: String,
}

impl FencedGuard {
    pub(super) fn new(
        inner: Box<dyn SendClaimGuard>,
        fence: LockFence,
        state: Arc<dyn wefton_state_ports::store::StatePorts>,
        project: String,
        agent: String,
        runtime: String,
    ) -> Self {
        Self {
            inner,
            fence,
            state,
            project,
            agent,
            runtime,
        }
    }
}

impl SendClaimGuard for FencedGuard {
    fn check_retry(&self) -> Result<(), WeftonError> {
        self.fence.check()?;
        self.inner.check_retry()
    }
    fn claim(&self, boundary: &AtomicU8) -> Result<bool, WeftonError> {
        self.fence.claim_send(|| self.inner.claim(boundary))
    }
    fn accepted(&self, runtime_ref: &str) -> Result<(), WeftonError> {
        crate::continuity::mark_prompt_sent(
            self.state.as_ref(),
            &self.project,
            &self.agent,
            &self.runtime,
        )?;
        self.inner.accepted(runtime_ref)?;
        self.fence.check()
    }
}

pub(super) fn cancel_on_loss(
    fence: &LockFence,
    transport: Arc<dyn TransportPort>,
    cancel: CancellationRequest,
) {
    let watch = fence.clone();
    fence.on_lost(move || {
        let first = transport.interrupt(&cancel);
        if !retry_wanted(&first, &watch) {
            return;
        }
        let retry_transport = Arc::clone(&transport);
        let stored_transport = Arc::clone(&transport);
        let thread_watch = watch.clone();
        if let Ok(handle) = std::thread::Builder::new()
            .name("lock-lost-cancel".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(lock_lost_retry_interval());
                    let attempt = retry_transport.interrupt(&cancel);
                    if !retry_wanted(&attempt, &thread_watch) {
                        if thread_watch.turn_over() {
                            retry_transport.lock_loss_retry_observed_turn_over();
                        }
                        return;
                    }
                }
            })
        {
            watch.set_retry_thread(handle, stored_transport);
        }
    });
}

fn retry_wanted<T>(result: &Result<T, WeftonError>, watch: &LockFence) -> bool {
    matches!(result, Err(error) if error.code == ErrorCode::NotFound)
        && watch.send_claimed()
        && !watch.turn_over()
}
