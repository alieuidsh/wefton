#[derive(Default)]
pub(crate) struct HeartbeatMailbox {
    state: std::sync::Mutex<(bool, Option<super::super::turn_progress::HeartbeatSnapshot>)>,
    ready: std::sync::Condvar,
}

impl HeartbeatMailbox {
    /// Hands the latest snapshot to the writer thread. The writer holds the
    /// lock only for the few instructions in `next` and never across a write,
    /// so waiting for it is bounded; giving up when the lock happens to be
    /// held would silently lose the whole heartbeat interval.
    pub(super) fn offer(&self, value: super::super::turn_progress::HeartbeatSnapshot) {
        let mut state = match self.state.try_lock() {
            Ok(state) => state,
            Err(std::sync::TryLockError::Poisoned(error)) => error.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                #[cfg(test)]
                observe(WaitStage::OfferContended);
                self.state.lock().unwrap_or_else(|error| error.into_inner())
            }
        };
        if !state.0 {
            state.1 = Some(value);
            self.ready.notify_one();
        }
    }
    #[cfg(test)]
    #[allow(dead_code, reason = "Held by the integration target")]
    pub(crate) fn hold_until(
        self: &std::sync::Arc<Self>,
        held: std::sync::mpsc::Sender<()>,
        release: std::sync::mpsc::Receiver<()>,
    ) -> std::thread::JoinHandle<()> {
        let mailbox = std::sync::Arc::clone(self);
        std::thread::spawn(move || {
            let _state = mailbox.state.lock().unwrap();
            held.send(()).unwrap();
            let _ = release.recv();
        })
    }
    #[cfg(test)]
    #[allow(dead_code, reason = "Used by the host turn unit test")]
    pub(crate) fn stopped_and_empty(&self) -> bool {
        let state = self.state.lock().unwrap();
        state.0 && state.1.is_none()
    }

    pub(super) fn stop(&self) {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.0 = true;
        state.1 = None;
        self.ready.notify_one();
    }
    pub(super) fn next(&self) -> Option<super::super::turn_progress::HeartbeatSnapshot> {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        while !state.0 && state.1.is_none() {
            state = self
                .ready
                .wait(state)
                .unwrap_or_else(|error| error.into_inner());
        }
        if state.0 { None } else { state.1.take() }
    }
}

#[cfg(test)]
std::thread_local! {
    pub(crate) static FAIL_ON_SPAWN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) fn spawn<F>(name: &str, task: F) -> std::io::Result<std::thread::JoinHandle<()>>
where
    F: FnOnce() + Send + 'static,
{
    #[cfg(test)]
    if FAIL_ON_SPAWN.with(|count| count.replace(count.get().saturating_sub(1))) == 1 {
        return Err(std::io::Error::other("injected worker spawn failure"));
    }
    std::thread::Builder::new()
        .name(name.to_string())
        .spawn(task)
}

#[derive(Default)]
pub(super) struct Wakeup {
    pending: std::sync::Mutex<bool>,
    ready: std::sync::Condvar,
}

impl Wakeup {
    pub(super) fn recheck_ms() -> u64 {
        #[cfg(test)]
        if let Some(bound) =
            WAIT_PROBE.with(|probe| probe.borrow().as_ref().map(|probe| probe.recheck_ms))
        {
            return bound;
        }
        50
    }

    pub(super) fn notify(&self) {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        *pending = true;
        self.ready.notify_one();
    }

    pub(super) fn wait(&self, budget: std::time::Duration) -> bool {
        #[cfg(test)]
        observe(WaitStage::BeforeRegister);
        let pending = self
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        #[cfg(test)]
        if !*pending {
            observe(WaitStage::Registering(&self.pending));
        }
        let (mut pending, _) = self
            .ready
            .wait_timeout_while(pending, budget, |notified| !*notified)
            .unwrap_or_else(|error| error.into_inner());
        let woken = std::mem::take(&mut *pending);
        #[cfg(test)]
        {
            drop(pending);
            observe(WaitStage::Returned(woken));
        }
        woken
    }
}

pub(super) struct NotifyOnDrop(pub(super) std::sync::Arc<Wakeup>);

impl Drop for NotifyOnDrop {
    fn drop(&mut self) {
        self.0.notify();
    }
}

#[cfg(test)]
#[allow(
    dead_code,
    reason = "Probe payloads are read by the integration target"
)]
pub(crate) enum WaitStage<'a> {
    BeforeRegister,
    Registering(&'a std::sync::Mutex<bool>),
    Returned(bool),
    WriterWait,
    BeforeOffer(&'a std::sync::Arc<HeartbeatMailbox>),
    OfferContended,
    AfterOffer,
}

#[cfg(test)]
pub(crate) struct WaitProbe {
    pub(crate) recheck_ms: u64,
    pub(crate) observe: Box<dyn FnMut(WaitStage<'_>)>,
}

#[cfg(test)]
std::thread_local! {
    pub(crate) static WAIT_PROBE: std::cell::RefCell<Option<WaitProbe>> = const {
        std::cell::RefCell::new(None)
    };
}

#[cfg(test)]
pub(super) fn observe(stage: WaitStage<'_>) {
    WAIT_PROBE.with(|probe| {
        if let Some(probe) = &mut *probe.borrow_mut() {
            (probe.observe)(stage);
        }
    });
}
