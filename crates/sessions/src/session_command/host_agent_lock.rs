use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use wefton_feature_ports::agents::{AgentLockHandle, AgentService, try_session_lock};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

const HEARTBEAT_MS: u64 = 5_000;
const RETRY_JOIN_POLLS: u32 = 10_000;

fn agent_busy() -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message: "agent lifecycle lock is held; nothing was launched".into(),
        details: [("reason".into(), JsonValue::String("agent_busy".into()))]
            .into_iter()
            .collect(),
    }
}

fn acquire(
    agents: &dyn AgentService,
    project: &str,
    agent: &str,
    pid: u32,
) -> Result<Box<dyn AgentLockHandle>, WeftonError> {
    match try_session_lock(project, agent, pid, |request| {
        agents.wait_agent_lock(request, Duration::ZERO)
    }) {
        Err(error) if error.code == ErrorCode::Conflict => Err(agent_busy()),
        outcome => outcome,
    }
}

const POLL: Duration = Duration::from_millis(50);

fn lock_lost() -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message: "agent lifecycle lock was lost; later effects were fenced".into(),
        details: [("reason".into(), JsonValue::String("agent_lock_lost".into()))]
            .into_iter()
            .collect(),
    }
}

type CancelHook = Box<dyn FnOnce() + Send>;

struct Shared {
    handle: Mutex<Option<Box<dyn AgentLockHandle>>>,
    lost: AtomicBool,

    cancel: Mutex<Vec<CancelHook>>,
    claimed: AtomicBool,
    over: AtomicBool,
    stop: (Mutex<bool>, Condvar),

    retry: Mutex<Option<RetryThread>>,
}

struct RetryThread {
    handle: std::thread::JoinHandle<()>,
    transport: Arc<dyn wefton_execution_ports::transport::TransportPort>,
}

impl Shared {
    fn mark_lost(&self) {
        let hooks = match self.cancel.lock() {
            Ok(mut slot) => {
                self.lost.store(true, Ordering::SeqCst);
                std::mem::take(&mut *slot)
            }
            Err(_) => {
                self.lost.store(true, Ordering::SeqCst);
                Vec::new()
            }
        };
        for hook in hooks {
            hook();
        }
    }
}

#[derive(Clone)]
pub(super) struct LockFence(Arc<Shared>);

impl LockFence {
    pub(super) fn is_lost(&self) -> bool {
        if self.0.lost.load(Ordering::SeqCst) {
            return true;
        }
        let lost = match self.0.handle.lock() {
            Ok(handle) => handle.as_ref().is_none_or(|handle| handle.lost()),
            Err(_) => true,
        };
        if lost {
            self.0.mark_lost();
        }
        lost
    }

    pub(super) fn check(&self) -> Result<(), WeftonError> {
        if self.is_lost() {
            return Err(lock_lost());
        }
        Ok(())
    }

    pub(super) fn on_lost(&self, hook: impl FnOnce() + Send + 'static) {
        let run_now = match self.0.cancel.lock() {
            Ok(mut slot) => {
                if self.0.lost.load(Ordering::SeqCst) {
                    true
                } else {
                    slot.push(Box::new(hook));
                    return;
                }
            }
            Err(_) => true,
        };
        if run_now {
            hook();
        }
    }

    pub(super) fn clear_on_lost(&self) {
        self.0.over.store(true, Ordering::SeqCst);
        if let Ok(mut slot) = self.0.cancel.lock() {
            slot.clear();
        }
    }

    pub(super) fn claim_send(
        &self,
        claim: impl FnOnce() -> Result<bool, WeftonError>,
    ) -> Result<bool, WeftonError> {
        self.check()?;
        let slot = self.0.cancel.lock().map_err(|_| lock_lost())?;
        if self.0.lost.load(Ordering::SeqCst) {
            return Err(lock_lost());
        }
        let claimed = claim()?;
        if claimed {
            self.0.claimed.store(true, Ordering::SeqCst);
        }
        drop(slot);
        Ok(claimed)
    }

    pub(super) fn send_claimed(&self) -> bool {
        self.0.claimed.load(Ordering::SeqCst)
    }

    pub(super) fn turn_over(&self) -> bool {
        self.0.over.load(Ordering::SeqCst)
    }

    pub(super) fn set_retry_thread(
        &self,
        handle: std::thread::JoinHandle<()>,
        transport: Arc<dyn wefton_execution_ports::transport::TransportPort>,
    ) {
        if let Ok(mut slot) = self.0.retry.lock() {
            *slot = Some(RetryThread { handle, transport });
        }
    }

    pub(super) fn join_retry_thread(&self) {
        let retry = match self.0.retry.lock() {
            Ok(mut slot) => slot.take(),
            Err(poisoned) => poisoned.into_inner().take(),
        };
        let Some(retry) = retry else {
            return;
        };
        for _ in 0..RETRY_JOIN_POLLS {
            if retry.handle.is_finished() {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        if !retry.handle.is_finished() {
            return;
        }
        let _ = retry.handle.join();
        retry.transport.lock_loss_retry_thread_exited();
    }
}

struct HeldLock {
    shared: Arc<Shared>,
    beat: Option<std::thread::JoinHandle<()>>,
}

impl HeldLock {
    fn start(handle: Box<dyn AgentLockHandle>, interval: Duration) -> Self {
        let shared = Arc::new(Shared {
            handle: Mutex::new(Some(handle)),
            lost: AtomicBool::new(false),
            cancel: Mutex::new(Vec::new()),
            claimed: AtomicBool::new(false),
            over: AtomicBool::new(false),
            stop: (Mutex::new(false), Condvar::new()),
            retry: Mutex::new(None),
        });
        let worker = Arc::clone(&shared);
        let beat = std::thread::Builder::new()
            .name("agent-lock-heartbeat".into())
            .spawn(move || heartbeat_loop(&worker, interval))
            .ok();
        if beat.is_none() {
            shared.lost.store(true, Ordering::SeqCst);
        }
        Self { shared, beat }
    }

    fn fence(&self) -> LockFence {
        LockFence(Arc::clone(&self.shared))
    }

    fn stop_beat(&mut self) {
        self.shared.over.store(true, Ordering::SeqCst);
        if let Ok(mut stop) = self.shared.stop.0.lock() {
            *stop = true;
        }
        self.shared.stop.1.notify_all();
        if let Some(beat) = self.beat.take() {
            let _ = beat.join();
        }
    }

    fn release(mut self) -> Result<(), WeftonError> {
        self.stop_beat();
        self.release_handle()
    }

    fn release_handle(&self) -> Result<(), WeftonError> {
        let handle = match self.shared.handle.lock() {
            Ok(mut slot) => slot.take(),
            Err(poisoned) => poisoned.into_inner().take(),
        };
        match handle {
            Some(handle) => handle.release(),
            None => Ok(()),
        }
    }
}

impl Drop for HeldLock {
    fn drop(&mut self) {
        self.stop_beat();
        let _ = self.release_handle();
    }
}

fn heartbeat_loop(shared: &Shared, interval: Duration) {
    let poll = POLL.min(interval);
    let per_beat = (interval.as_millis() / poll.as_millis().max(1)).max(1);
    let mut polls = 0u128;
    loop {
        let Ok(stopped) = shared.stop.0.lock() else {
            return;
        };
        let Ok((stopped, _)) = shared
            .stop
            .1
            .wait_timeout_while(stopped, poll, |stop| !*stop)
        else {
            return;
        };
        if *stopped {
            return;
        }
        drop(stopped);

        let alive = match shared.handle.lock() {
            Ok(slot) => {
                let alive = match slot.as_ref() {
                    Some(handle) if !handle.lost() => {
                        polls += 1;
                        if polls >= per_beat {
                            polls = 0;
                            handle.heartbeat().is_ok()
                        } else {
                            true
                        }
                    }
                    _ => false,
                };
                if !alive {
                    shared.lost.store(true, Ordering::SeqCst);
                }
                alive
            }
            Err(_) => {
                shared.lost.store(true, Ordering::SeqCst);
                false
            }
        };
        if !alive {
            shared.mark_lost();
            return;
        }
    }
}

#[cfg(test)]
pub(super) fn fence_for_test(handle: Box<dyn AgentLockHandle>) -> LockFence {
    let held = HeldLock::start(handle, Duration::from_millis(5_000));
    let fence = held.fence();
    std::mem::forget(held);
    fence
}

#[cfg(feature = "test-runtime")]
pub(super) fn fence_for_test_runtime(handle: Box<dyn AgentLockHandle>) -> LockFence {
    let held = HeldLock::start(handle, Duration::from_millis(5_000));
    let fence = held.fence();
    std::mem::forget(held);
    fence
}

pub(super) fn with_agent_lock<T>(
    agents: &dyn AgentService,
    project: &str,
    agent: &str,
    pid: u32,
    body: impl FnOnce(&LockFence) -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    let handle = acquire(agents, project, agent, pid)?;
    run_held(handle, Duration::from_millis(HEARTBEAT_MS), body)
}

fn run_held<T>(
    handle: Box<dyn AgentLockHandle>,
    interval: Duration,
    body: impl FnOnce(&LockFence) -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    let mut held = HeldLock::start(handle, interval);
    let fence = held.fence();
    let outcome = body(&fence);
    fence.clear_on_lost();

    held.stop_beat();
    let lost = fence.is_lost();

    fence.join_retry_thread();
    let released = held.release();
    if lost {
        return Err(lock_lost());
    }
    let value = outcome?;
    released?;
    Ok(value)
}

#[cfg(test)]
#[path = "host_agent_lock_tests.rs"]
mod tests;
