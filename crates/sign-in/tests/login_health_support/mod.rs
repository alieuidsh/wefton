use std::collections::BTreeMap;
use std::time::SystemTime;
use wefton_execution_ports::clock::ClockPort;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_sign_in::login_health::{HealthNotifier, HealthReading, HealthStore};

#[derive(Default)]
pub struct Store(pub BTreeMap<String, HealthReading>);
impl HealthStore for Store {
    fn get(&self, runtime: &str) -> Option<HealthReading> {
        self.0.get(runtime).cloned()
    }
    fn put(&mut self, runtime: &str, reading: HealthReading) {
        self.0.insert(runtime.into(), reading);
    }
}
#[derive(Default)]
pub struct Notices(pub Vec<String>);
impl HealthNotifier for Notices {
    fn notify(&mut self, runtime: &str, class: &str) {
        self.0.push(format!("{runtime} {class}"));
    }
}
pub struct Clock(pub SystemTime);
impl ClockPort for Clock {
    fn now(&self) -> SystemTime {
        self.0
    }
    fn sleep(&self, _: u64) {}
    fn reconcile_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        Err(unavailable())
    }
}
fn unavailable() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "unavailable".into(),
        details: BTreeMap::new(),
    }
}
