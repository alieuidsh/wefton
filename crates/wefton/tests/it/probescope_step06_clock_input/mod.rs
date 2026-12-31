use std::collections::VecDeque;
use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::{Duration, SystemTime};
use wefton_contracts::platform_policy_records::{ClockReconcileResult, OperationClock};
use wefton_execution_ports::clock::{ClockPort, PairedSample};
use wefton_foundation::core_error::WeftonError;
use wefton_process::clock::{NativeClock, linux_sampling};

pub struct Readings {
    pub awake: VecDeque<Result<(i64, i64), ()>>,
    pub inclusive: VecDeque<Result<(i64, i64), ()>>,
    pub boots: VecDeque<Result<String, ()>>,
    pub elapsed: VecDeque<Duration>,
}
impl Readings {
    pub fn counters(awake: &[u64], inclusive: &[u64]) -> Self {
        Self {
            awake: awake
                .iter()
                .map(|ms| Ok(((ms / 1000) as i64, ((ms % 1000) * 1_000_000) as i64)))
                .collect(),
            inclusive: inclusive
                .iter()
                .map(|ms| Ok(((ms / 1000) as i64, ((ms % 1000) * 1_000_000) as i64)))
                .collect(),
            boots: VecDeque::new(),
            elapsed: VecDeque::new(),
        }
    }
}
pub struct Script {
    reads: Mutex<VecDeque<Readings>>,
    pub awake_reads: AtomicUsize,
}
impl Script {
    pub fn new(reads: Vec<Readings>) -> Self {
        Self {
            reads: Mutex::new(reads.into()),
            awake_reads: AtomicUsize::new(0),
        }
    }
}
impl ClockPort for Script {
    fn boot_identity(&self) -> Result<String, WeftonError> {
        Ok("test-boot".into())
    }
    fn paired_sample(&self) -> Result<PairedSample, WeftonError> {
        let mut reads = self.reads.lock().unwrap();
        let mut next = reads
            .pop_front()
            .unwrap_or_else(|| Readings::counters(&[140, 140], &[141]));
        linux_sampling::sample_with(
            || {
                next.boots
                    .pop_front()
                    .unwrap_or_else(|| Ok("test-boot".into()))
            },
            || {
                self.awake_reads.fetch_add(1, Ordering::SeqCst);
                next.awake.pop_front().unwrap_or(Err(()))
            },
            || next.inclusive.pop_front().unwrap_or(Err(())),
            || next.elapsed.pop_front().unwrap_or_default(),
            || SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000),
        )
    }
    fn deadline_after(&self, duration: Duration) -> Option<std::time::Instant> {
        NativeClock.deadline_after(duration)
    }
    fn now(&self) -> SystemTime {
        NativeClock.now()
    }
    fn sleep(&self, ms: u64) {
        NativeClock.sleep(ms)
    }
    fn reconcile_clock(&self, clock: &OperationClock) -> Result<ClockReconcileResult, WeftonError> {
        NativeClock.reconcile_clock(clock)
    }
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_clock_skewed_origin_is_refused() {
    use self::{Readings, Script};
    use super::detail;
    use super::step06::*;
    use std::sync::Arc;
    use wefton_feature_ports::sessions::SessionService;
    let script = Arc::new(Script::new(vec![
        Readings::counters(&[100, 115, 120, 120], &[115, 120]),
        Readings::counters(&[130, 130], &[130]),
    ]));
    let mut install = install_with_clock(None, false, Some(script));
    let result = install.set.handles().run_host(&request());
    let opens = shared().opens.load(std::sync::atomic::Ordering::SeqCst);
    close(&mut install.set);
    // No level is named, so no effort gate judges the run; the skewed
    // origin is refused by the clock itself.
    let error = result.expect_err("a skewed origin is refused");
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::Unsupported,
        "{error:?}"
    );
    assert_eq!(
        detail(&error, "reason").as_deref(),
        Some("clock_unconfirmed")
    );
    assert_eq!(opens, 1, "the clock judges after the open");
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_clock_first_bracket_is_verified() {
    use super::step06::*;
    use std::sync::Arc;
    use wefton_feature_ports::sessions::SessionService;
    use wefton_foundation::core_error::{JsonNumber, JsonValue};

    let script = Arc::new(Script::new(vec![
        Readings::counters(&[100, 100], &[100]),
        Readings::counters(&[110, 110], &[110]),
    ]));
    let mut install = install_with_clock(None, false, Some(script));
    let _ = install.set.handles().run_host(&request());
    let state = install.set.state_inputs().unwrap().state.clone();
    let rows = state
        .project_store(PROJECT)
        .unwrap()
        .list("turn-contexts", &|_| true)
        .unwrap();
    assert_eq!(rows.len(), 1);
    let JsonValue::Object(clock) = &rows[0].fields["operation_clock"] else {
        panic!("missing operation clock");
    };
    let JsonValue::Object(evidence) = &clock["clock_evidence"] else {
        panic!("missing evidence");
    };
    assert_eq!(
        evidence["awake_ms"],
        JsonValue::Number(JsonNumber::Unsigned(100))
    );
    assert_eq!(
        evidence["suspend_inclusive_ms"],
        JsonValue::Number(JsonNumber::Unsigned(100))
    );
    close(&mut install.set);
}

#[cfg(target_os = "linux")]
#[test]
fn clock_second_straddle_refuses_before_launch() {
    use self::{Readings, Script};
    use super::step06::*;
    use super::{ErrorCode, detail};
    use std::sync::{Arc, atomic::Ordering};
    use wefton_feature_ports::sessions::SessionService;
    let script = Arc::new(Script::new(vec![
        Readings::counters(&[100, 101, 102, 103], &[101, 103]),
        Readings::counters(&[110, 110], &[111]),
    ]));
    let mut install = install_with_clock(None, false, Some(script));
    let result = install.set.handles().run_host(&request());
    let opens = shared().opens.load(Ordering::SeqCst);
    close(&mut install.set);
    let error = result.unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported, "{error:?}");
    assert_eq!(
        detail(&error, "reason").as_deref(),
        Some("clock_unconfirmed")
    );
    assert_eq!(opens, 0);
}

#[cfg(target_os = "linux")]
#[test]
fn clock_trailing_read_failure_refuses_before_launch() {
    use self::{Readings, Script};
    use super::step06::*;
    use super::{ErrorCode, detail};
    use std::sync::{Arc, atomic::Ordering};
    use wefton_feature_ports::sessions::SessionService;
    let mut failed = Readings::counters(&[110], &[110]);
    failed.awake.push_back(Err(()));
    let script = Arc::new(Script::new(vec![
        Readings::counters(&[100, 100], &[100]),
        failed,
    ]));
    let mut install = install_with_clock(None, false, Some(script));
    let result = install.set.handles().run_host(&request());
    let opens = shared().opens.load(Ordering::SeqCst);
    close(&mut install.set);
    let error = result.unwrap_err();
    assert_eq!(error.code, ErrorCode::IntegrityFailure, "{error:?}");
    assert_eq!(
        detail(&error, "reason").as_deref(),
        Some("turn_context_operation_clock_unavailable")
    );
    assert_eq!(opens, 0);
}

#[cfg(target_os = "linux")]
#[test]
fn clock_impossible_bracket_refuses_before_launch() {
    use self::{Readings, Script};
    use super::step06::*;
    use super::{ErrorCode, detail};
    use std::sync::{Arc, atomic::Ordering};
    use wefton_feature_ports::sessions::SessionService;
    for readings in [
        Readings::counters(&[100, 100], &[99]),
        Readings::counters(&[100, 99, 100, 100], &[100, 100]),
    ] {
        let script = Arc::new(Script::new(vec![
            readings,
            Readings::counters(&[110, 110], &[110]),
        ]));
        let mut install = install_with_clock(None, false, Some(script));
        let result = install.set.handles().run_host(&request());
        let opens = shared().opens.load(Ordering::SeqCst);
        close(&mut install.set);
        let error = result.unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported, "{error:?}");
        assert_eq!(
            detail(&error, "reason").as_deref(),
            Some("clock_unconfirmed")
        );
        assert_eq!(opens, 0);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn clock_timeout_before_retry_refuses() {
    use self::{Readings, Script};
    use super::step06::*;
    use super::{ErrorCode, detail};
    use std::sync::{Arc, atomic::Ordering};
    use std::time::Duration;
    use wefton_feature_ports::sessions::SessionService;
    let mut reads = Readings::counters(&[100, 101, 102, 102], &[101, 102]);
    reads.elapsed = [
        Duration::ZERO,
        Duration::from_millis(2000),
        Duration::from_millis(2000),
    ]
    .into();
    let script = Arc::new(Script::new(vec![
        reads,
        Readings::counters(&[110, 110], &[110]),
    ]));
    let mut install = install_with_clock(None, false, Some(script.clone()));
    let result = install.set.handles().run_host(&request());
    let opens = shared().opens.load(Ordering::SeqCst);
    close(&mut install.set);
    let error = result.unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported, "{error:?}");
    assert_eq!(
        detail(&error, "reason").as_deref(),
        Some("clock_unconfirmed")
    );
    assert_eq!(script.awake_reads.load(Ordering::SeqCst), 2);
    assert_eq!(opens, 0);
}

#[cfg(target_os = "linux")]
#[test]
fn clock_timeout_before_publication_refuses() {
    use self::{Readings, Script};
    use super::step06::*;
    use super::{ErrorCode, detail};
    use std::sync::{Arc, atomic::Ordering};
    use std::time::Duration;
    use wefton_feature_ports::sessions::SessionService;
    let mut reads = Readings::counters(&[100, 100], &[100]);
    reads.elapsed = [Duration::ZERO, Duration::from_millis(2000)].into();
    let script = Arc::new(Script::new(vec![
        reads,
        Readings::counters(&[110, 110], &[110]),
    ]));
    let mut install = install_with_clock(None, false, Some(script));
    let result = install.set.handles().run_host(&request());
    let opens = shared().opens.load(Ordering::SeqCst);
    close(&mut install.set);
    let error = result.unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported, "{error:?}");
    assert_eq!(
        detail(&error, "reason").as_deref(),
        Some("clock_unconfirmed")
    );
    assert_eq!(opens, 0);
}

#[cfg(target_os = "linux")]
#[test]
fn clock_retry_rechecks_boot_before_publication() {
    use self::{Readings, Script};
    use super::step06::*;
    use super::{ErrorCode, detail};
    use std::sync::{Arc, atomic::Ordering};
    use wefton_feature_ports::sessions::SessionService;
    let mut reads = Readings::counters(&[100, 101, 102, 102], &[101, 102]);
    reads.boots = [Ok("test-boot".into()), Err(())].into();
    let script = Arc::new(Script::new(vec![
        reads,
        Readings::counters(&[110, 110], &[110]),
    ]));
    let mut install = install_with_clock(None, false, Some(script));
    let result = install.set.handles().run_host(&request());
    let opens = shared().opens.load(Ordering::SeqCst);
    close(&mut install.set);
    let error = result.unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported, "{error:?}");
    assert_eq!(
        detail(&error, "reason").as_deref(),
        Some("clock_unconfirmed")
    );
    assert_eq!(opens, 0);
}

#[test]
fn clock_retry_keeps_original_evidence() {
    use super::step06::*;
    use std::sync::Arc;
    use wefton_feature_ports::sessions::SessionService;
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    let script = Arc::new(Script::new(vec![
        Readings::counters(&[100, 115, 120, 120], &[115, 120]),
        Readings::counters(&[130, 130], &[130]),
    ]));
    let mut install = install_with_clock(Some("high"), false, Some(script));
    let result = install.set.handles().run_host(&request());
    let _ = result;
    let state = install.set.state_inputs().unwrap().state.clone();
    let rows = state
        .project_store(PROJECT)
        .unwrap()
        .list("turn-contexts", &|_| true)
        .unwrap();
    assert_eq!(rows.len(), 1);
    let JsonValue::Object(clock) = &rows[0].fields["operation_clock"] else {
        panic!("missing operation clock")
    };
    let JsonValue::Object(evidence) = &clock["clock_evidence"] else {
        panic!("missing evidence")
    };
    assert_eq!(
        evidence["awake_ms"],
        JsonValue::Number(JsonNumber::Unsigned(120))
    );
    assert_eq!(
        evidence["suspend_inclusive_ms"],
        JsonValue::Number(JsonNumber::Unsigned(120))
    );
    assert_eq!(
        evidence["boot_identity"],
        JsonValue::String("test-boot".into())
    );
    assert_eq!(
        evidence["source"],
        JsonValue::String("LinuxBoottimeMonotonic".into())
    );
    assert_eq!(evidence["sampled_utc"], clock["started_utc"]);
    close(&mut install.set);
}
