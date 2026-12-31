use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wefton_feature_ports::projects as pr;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_maintenance::ops_maintenance::{MaintenancePassResult, MaintenanceSkip};
use wefton_maintenance::ops_schedule::{
    MaintenanceTimer, create_maintenance_timer, settle_default_ms,
};

type R<T> = Result<T, WeftonError>;

fn failure(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "fixture failure".into(),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

struct Policy(Mutex<R<JsonValue>>);

fn interval(hours: u64) -> R<JsonValue> {
    let section = JsonValue::Object(
        [(
            "interval_hours".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(hours)),
        )]
        .into(),
    );
    Ok(JsonValue::Object(
        [("maintenance".to_string(), section)].into(),
    ))
}

impl pr::ProjectService for Policy {
    fn projects(&self) -> R<Vec<pr::ProjectRecord>> {
        Err(failure("unused"))
    }
    fn worktrees(&self, _: &str) -> R<Vec<pr::WorktreeRecord>> {
        Err(failure("unused"))
    }
    fn select_environment(&self, _: &str) -> R<pr::EnvironmentSelection> {
        Err(failure("unused"))
    }
    fn set_sandbox(
        &self,
        _: &pr::SandboxSetRequest,
        _: Option<&mut pr::SandboxMutation>,
    ) -> R<pr::ProjectSandbox> {
        Err(failure("unused"))
    }
    fn active_worktree_count(&self, _: &str) -> R<usize> {
        Err(failure("unused"))
    }
    fn open_project(
        &self,
        _: &str,
        _: Option<&str>,
        _: Option<JsonValue>,
        _: &str,
    ) -> R<pr::ProjectRecord> {
        Err(failure("unused"))
    }
    fn get_project(&self, _: &str) -> R<pr::ProjectRecord> {
        Err(failure("unused"))
    }
    fn effective_project_limits(&self, project_id: &str) -> R<JsonValue> {
        assert_eq!(project_id, "p");
        self.0.lock().unwrap().clone()
    }
}

fn result(skipped: Option<MaintenanceSkip>) -> MaintenancePassResult {
    MaintenancePassResult {
        skipped,
        models: None,
        warnings: Vec::new(),
        reprobe: Vec::new(),
        versions: Vec::new(),
        installed: Vec::new(),
        retention: None,
        accounting: None,
        accounting_retention: None,
        counts: None,
        duration_ms: 7,
    }
}

struct Rig {
    policy: Arc<Policy>,
    clock: Arc<Mutex<SystemTime>>,
    last: Arc<Mutex<wefton_maintenance::ops_schedule::LastPass>>,
    lines: Arc<Mutex<Vec<String>>>,
    passes: Arc<AtomicUsize>,
    started: Receiver<()>,
    release: Sender<R<MaintenancePassResult>>,
}

impl Rig {
    fn advance(&self, hours: u64) {
        *self.clock.lock().unwrap() += Duration::from_secs(hours * 3_600);
    }
    fn lines(&self) -> Vec<String> {
        std::mem::take(&mut *self.lines.lock().unwrap())
    }
    fn wait_started(&self) {
        self.started
            .recv_timeout(Duration::from_secs(60))
            .expect("the pass started");
    }
}

fn rig() -> (Rig, Box<dyn MaintenanceTimer + Send>) {
    let policy = Arc::new(Policy(Mutex::new(interval(6))));
    let clock = Arc::new(Mutex::new(UNIX_EPOCH + Duration::from_secs(1_000_000)));
    let lines = Arc::new(Mutex::new(Vec::new()));
    let passes = Arc::new(AtomicUsize::new(0));
    let (started_tx, started) = channel();
    let (release, outcomes) = channel::<R<MaintenancePassResult>>();
    let now_clock = clock.clone();
    let last = Arc::new(Mutex::new(
        wefton_maintenance::ops_schedule::LastPass::Found(*clock.lock().unwrap()),
    ));
    let last_read = last.clone();
    let sink = lines.clone();
    let count = passes.clone();
    let timer = create_maintenance_timer(
        policy.clone(),
        "p",
        Box::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
            started_tx.send(()).unwrap();
            outcomes
                .recv_timeout(Duration::from_secs(60))
                .expect("the test releases the pass")
        }),
        Box::new(move || *now_clock.lock().unwrap()),
        Box::new(move |line: &str| sink.lock().unwrap().push(line.to_string())),
        Box::new(move || Ok(last_read.lock().unwrap().clone())),
    );
    (
        Rig {
            policy,
            clock,
            last,
            lines,
            passes,
            started,
            release,
        },
        timer,
    )
}

fn settle(timer: &mut Box<dyn MaintenanceTimer + Send>) {
    timer
        .settle(Duration::from_millis(settle_default_ms()))
        .unwrap();
}

#[test]
fn a11_timer_runs_one_pass_per_interval_without_overlap_and_survives_failures() {
    let (rig, mut timer) = rig();
    assert!(!timer.tick().unwrap());
    rig.advance(6);
    assert!(timer.tick().unwrap());
    rig.wait_started();
    assert_eq!(rig.passes.load(Ordering::SeqCst), 1);

    rig.advance(1);
    assert!(!timer.tick().unwrap());
    assert_eq!(
        rig.lines(),
        [r#"{"event":"maintenance.skipped","reason":"pass_in_flight"}"#]
    );

    rig.advance(6);
    assert!(!timer.tick().unwrap());
    assert_eq!(
        rig.lines(),
        [r#"{"event":"maintenance.skipped","reason":"pass_in_flight"}"#]
    );
    assert_eq!(rig.passes.load(Ordering::SeqCst), 1);

    rig.release.send(Ok(result(None))).unwrap();
    settle(&mut timer);
    assert_eq!(
        rig.lines(),
        [r#"{"durationMs":"7","event":"maintenance.done"}"#]
    );

    assert!(timer.tick().unwrap());
    rig.wait_started();
    rig.release.send(Err(failure("pass_broke"))).unwrap();
    settle(&mut timer);
    assert_eq!(
        rig.lines(),
        [r#"{"event":"maintenance.failed","reason":"pass_broke"}"#]
    );
    assert_eq!(rig.passes.load(Ordering::SeqCst), 2);

    rig.advance(1);
    *rig.policy.0.lock().unwrap() = interval(1);
    assert!(
        timer.tick().unwrap(),
        "the next tick still runs after a failed pass"
    );
    rig.wait_started();
    rig.release
        .send(Ok(result(Some(MaintenanceSkip::MaintenanceRunning))))
        .unwrap();
    settle(&mut timer);
    assert_eq!(
        rig.lines(),
        [r#"{"event":"maintenance.skipped","reason":"MaintenanceRunning"}"#]
    );

    rig.advance(2);
    *rig.policy.0.lock().unwrap() = Err(failure("project_unreadable"));
    assert!(!timer.tick().unwrap());
    assert_eq!(
        rig.lines(),
        [r#"{"event":"maintenance.tick_failed","reason":"project_unreadable"}"#]
    );
    *rig.policy.0.lock().unwrap() = interval(0);
    assert!(!timer.tick().unwrap());
    *rig.policy.0.lock().unwrap() = interval(1);
    assert!(timer.tick().unwrap());
    rig.wait_started();
    rig.release.send(Ok(result(None))).unwrap();
    settle(&mut timer);
    assert_eq!(rig.passes.load(Ordering::SeqCst), 4);
    assert_eq!(rig.lines().len(), 1);
}

#[test]
fn a11_settle_is_bounded_and_a_panicking_pass_is_a_failed_line() {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let sink = lines.clone();
    let clock = Arc::new(Mutex::new(UNIX_EPOCH));
    let timer_clock = clock.clone();
    let mut timer = create_maintenance_timer(
        Arc::new(Policy(Mutex::new(interval(6)))),
        "p",
        Box::new(|| panic!("pass bug")),
        Box::new(move || *timer_clock.lock().unwrap()),
        Box::new(move |line: &str| sink.lock().unwrap().push(line.to_string())),
        Box::new(|| {
            Ok(wefton_maintenance::ops_schedule::LastPass::Found(
                UNIX_EPOCH,
            ))
        }),
    );
    *clock.lock().unwrap() += Duration::from_secs(6 * 3600);
    assert!(timer.tick().unwrap());
    timer.settle(Duration::from_secs(10)).unwrap();
    assert_eq!(
        *lines.lock().unwrap(),
        [r#"{"event":"maintenance.failed","reason":"pass_panicked"}"#]
    );
    let (_hold, never) = channel::<()>();
    let never = Mutex::new(never);
    let stuck_clock = clock.clone();
    let mut stuck = create_maintenance_timer(
        Arc::new(Policy(Mutex::new(interval(6)))),
        "p",
        Box::new(move || {
            let _ = never.lock().unwrap().recv();
            Ok(result(None))
        }),
        Box::new(move || *stuck_clock.lock().unwrap()),
        Box::new(|_: &str| {}),
        Box::new(|| {
            Ok(wefton_maintenance::ops_schedule::LastPass::Found(
                UNIX_EPOCH,
            ))
        }),
    );
    *clock.lock().unwrap() += Duration::from_secs(6 * 3600);
    assert!(stuck.tick().unwrap());
    stuck.settle(Duration::from_millis(50)).unwrap();
    assert!(!stuck.tick().unwrap());
    assert_eq!(settle_default_ms(), 5_000);
}

#[test]
fn a11_timer_reads_due_state_from_the_durable_record_not_memory() {
    let (rig, mut timer) = rig();
    // An old durable record makes the first tick due even though the timer
    // was just created: creation time is not the source of truth.
    *rig.last.lock().unwrap() = wefton_maintenance::ops_schedule::LastPass::Found(UNIX_EPOCH);
    assert!(timer.tick().unwrap());
    rig.wait_started();
    rig.release.send(Ok(result(None))).unwrap();
    settle(&mut timer);
    assert_eq!(rig.passes.load(Ordering::SeqCst), 1);
    // A fresh durable record is not due even after the interval passed since
    // the timer was created.
    *rig.clock.lock().unwrap() += Duration::from_secs(7 * 3600);
    *rig.last.lock().unwrap() =
        wefton_maintenance::ops_schedule::LastPass::Found(*rig.clock.lock().unwrap());
    assert!(!timer.tick().unwrap());
    assert_eq!(rig.passes.load(Ordering::SeqCst), 1);
    // A complete history with no record reads as due.
    *rig.last.lock().unwrap() = wefton_maintenance::ops_schedule::LastPass::NoneInCompleteHistory;
    assert!(timer.tick().unwrap());
    rig.wait_started();
    rig.release.send(Ok(result(None))).unwrap();
    settle(&mut timer);
    assert_eq!(rig.passes.load(Ordering::SeqCst), 2);
    // An unknown (truncated) history is never due: the timer stays quiet.
    *rig.last.lock().unwrap() = wefton_maintenance::ops_schedule::LastPass::Unknown;
    assert!(!timer.tick().unwrap());
    assert_eq!(rig.passes.load(Ordering::SeqCst), 2);
}

#[test]
fn a11_timer_reports_tick_failed_when_the_durable_record_is_unreadable() {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let sink = lines.clone();
    let clock = Arc::new(Mutex::new(UNIX_EPOCH));
    let timer_clock = clock.clone();
    let mut timer = create_maintenance_timer(
        Arc::new(Policy(Mutex::new(interval(6)))),
        "p",
        Box::new(|| panic!("no pass runs on an unreadable record")),
        Box::new(move || *timer_clock.lock().unwrap()),
        Box::new(move |line: &str| sink.lock().unwrap().push(line.to_string())),
        Box::new(|| Err(failure("audit_unreadable"))),
    );
    *clock.lock().unwrap() += Duration::from_secs(7 * 3600);
    assert!(!timer.tick().unwrap());
    assert_eq!(
        *lines.lock().unwrap(),
        [r#"{"event":"maintenance.tick_failed","reason":"audit_unreadable"}"#]
    );
}

#[test]
fn crmaint02_numbers_timer() {
    let (rig, mut timer) = rig();
    let defaults = wefton_policy_rules::policy_limits::maintenance_defaults();
    *rig.policy.0.lock().unwrap() =
        Ok(JsonValue::Object([("maintenance".into(), defaults)].into()));
    rig.advance(5);
    assert!(!timer.tick().unwrap());
    rig.advance(1);
    assert!(timer.tick().unwrap());
    rig.wait_started();
    rig.release.send(Ok(result(None))).unwrap();
    settle(&mut timer);
}
