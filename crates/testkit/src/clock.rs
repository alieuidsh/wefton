use std::collections::BTreeMap;
use std::sync::Mutex;
use wefton_execution_ports::clock::{ClockPort, PairedSample};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

fn unsupported(what: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: format!("fake port does not support {what}"),
        details: BTreeMap::new(),
    }
}

pub fn fixture_time(secs: u64) -> std::time::SystemTime {
    std::time::UNIX_EPOCH
        .checked_add(std::time::Duration::from_secs(secs))
        .expect("fixture time")
}

pub struct FakeClock {
    seconds: std::sync::atomic::AtomicU64,
    calls: std::sync::atomic::AtomicUsize,
    sleeps: Mutex<Vec<u64>>,
    injected: Mutex<Option<WeftonError>>,
}

impl FakeClock {
    pub fn new(seconds: u64) -> Self {
        FakeClock {
            seconds: std::sync::atomic::AtomicU64::new(seconds),
            calls: std::sync::atomic::AtomicUsize::new(0),
            sleeps: Mutex::new(Vec::new()),
            injected: Mutex::new(None),
        }
    }

    pub fn advance(&self, seconds: u64) {
        self.seconds
            .fetch_add(seconds, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn set(&self, seconds: u64) {
        self.seconds
            .store(seconds, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn calls(&self) -> usize {
        self.calls.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn sleeps(&self) -> Vec<u64> {
        self.sleeps.lock().expect("fake clock").clone()
    }

    pub fn inject_error(&self, error: WeftonError) {
        *self.injected.lock().expect("fake clock") = Some(error);
    }

    pub fn clear_injected(&self) {
        *self.injected.lock().expect("fake clock") = None;
    }

    fn injected_error(&self) -> Option<WeftonError> {
        self.injected.lock().expect("fake clock").clone()
    }
}

impl ClockPort for FakeClock {
    fn now(&self) -> std::time::SystemTime {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        fixture_time(self.seconds.load(std::sync::atomic::Ordering::SeqCst))
    }

    fn sleep(&self, ms: u64) {
        self.sleeps.lock().expect("fake clock").push(ms);
    }

    fn paired_sample(&self) -> Result<PairedSample, WeftonError> {
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        Err(unsupported("paired sample"))
    }

    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        Err(unsupported("reconcile clock"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_time_and_sleep_log() {
        let clock = FakeClock::new(100);
        assert_eq!(clock.now(), fixture_time(100));
        clock.advance(50);
        assert_eq!(clock.now(), fixture_time(150));
        clock.set(7);
        assert_eq!(clock.now(), fixture_time(7));
        clock.sleep(30);
        assert_eq!(clock.calls(), 3);
        assert_eq!(clock.sleeps(), vec![30]);
        assert!(clock.paired_sample().is_err());
    }
}
