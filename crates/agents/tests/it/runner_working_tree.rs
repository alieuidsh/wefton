//! A silent session whose process tree works is not stalled; one that waits,
//! or works beyond every build, still ends.
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use wefton_agents::runner_svc::stall::StallConfig;
use wefton_agents::runner_svc::{RunnerRequest, RunnerService, run_runner_once, runner_service};
use wefton_contracts::platform_tree_records::ProcessTreeIdentity;
use wefton_execution_ports::process::{ChildExit, ChildHandle, ProcessSpawnRequest};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::StoredRecord;

#[allow(dead_code)]
#[path = "common/runner_svc_fakes.rs"]
mod runner_svc_fakes;
use runner_svc_fakes::{MemState, MemStore, NoBackend, NoSessions, TestHost};

const PID: u32 = 7100;
const MINUTE: u64 = 60_000;
const START: u64 = 100_000_000;

fn unavailable() -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "unavailable".into(),
        details: BTreeMap::new(),
    }
}

/// One tree with a settable CPU time; a signal ends it.
#[derive(Default)]
struct Tree {
    /// Time awake; 0 = this clock cannot say.
    awake: AtomicU64,
    now: AtomicU64,
    cpu: AtomicU64,
    readable: AtomicBool,
    signalled: AtomicBool,
}

struct Process(Arc<Tree>);
impl wefton_execution_ports::process::ProcessPort for Process {
    fn tree_members(&self, pid: u32) -> Result<Vec<u32>, WeftonError> {
        Ok(vec![pid])
    }
    fn tree_cpu_ms(&self, _: u32) -> Result<Option<u64>, WeftonError> {
        Ok(self
            .0
            .readable
            .load(Ordering::SeqCst)
            .then(|| self.0.cpu.load(Ordering::SeqCst)))
    }
    // Records only: no process is ever signalled by this test.
    fn signal_tree(
        &self,
        target: &wefton_execution_ports::process::SignalTarget,
        _: bool,
    ) -> Result<bool, WeftonError> {
        assert_eq!(target.pid(), PID);
        self.0.signalled.store(true, Ordering::SeqCst);
        Ok(true)
    }
    fn wait_exit(
        &self,
        _: &ProcessTreeIdentity,
        _: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        Err(unavailable())
    }
    fn spawn_detached(&self, _: &ProcessSpawnRequest) -> Result<ProcessTreeIdentity, WeftonError> {
        Err(unavailable())
    }
    fn spawn(&self, _: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        Err(unavailable())
    }
    fn check_fresh_identity(
        &self,
        _: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError> {
        Err(unavailable())
    }
    fn sample_activity(
        &self,
        _: &ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        Err(unavailable())
    }
    fn close_tree(
        &self,
        _: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        Err(unavailable())
    }
}

struct Probe(Arc<Tree>);
impl wefton_execution_ports::process::LocalProbePort for Probe {
    fn probe_local_executable(
        &self,
        _: &wefton_execution_ports::process::LocalProbeRequest,
    ) -> Result<wefton_execution_ports::process::LocalProbeResult, WeftonError> {
        Err(unavailable())
    }
    fn is_pid_alive(&self, _: u32) -> Result<bool, WeftonError> {
        Ok(!self.0.signalled.load(Ordering::SeqCst))
    }
}

struct Clock(Arc<Tree>);
impl wefton_execution_ports::clock::ClockPort for Clock {
    fn now(&self) -> std::time::SystemTime {
        std::time::UNIX_EPOCH + Duration::from_millis(self.0.now.load(Ordering::SeqCst))
    }
    fn sleep(&self, _: u64) {}
    fn awake_beat(&self) -> Option<(String, u64)> {
        let awake = self.0.awake.load(Ordering::SeqCst);
        (awake > 0).then(|| ("boot".into(), awake))
    }
    fn reconcile_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        Err(unavailable())
    }
}

fn rig(readable: bool) -> (Arc<Tree>, RunnerService) {
    let (tree, state) = stored(readable);
    let service = started(&tree, &state);
    (tree, service)
}

fn stored(readable: bool) -> (Arc<Tree>, Arc<MemState>) {
    let tree = Arc::new(Tree::default());
    tree.now.store(START, Ordering::SeqCst);
    tree.readable.store(readable, Ordering::SeqCst);
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    let number = |value: u64| JsonValue::Number(JsonNumber::Unsigned(value));
    let text = |value: &str| JsonValue::String(value.into());
    state.store.put(
        "runner-running",
        StoredRecord {
            id: "p:agent_a".into(),
            version: 1,
            fields: BTreeMap::from([
                ("project_id".into(), text("p")),
                ("agent_id".into(), text("agent_a")),
                ("pid".into(), number(u64::from(PID))),
                ("process_started_at".into(), number(10_000)),
                ("started_ms".into(), number(START)),
                ("last_activity_ms".into(), number(START)),
            ]),
        },
    );
    (tree, state)
}

/// A runner over what is stored: a second one is the program started again.
fn started(tree: &Arc<Tree>, state: &Arc<MemState>) -> RunnerService {
    runner_service(
        state.clone(),
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        Arc::new(Clock(tree.clone())),
        Arc::new(Probe(tree.clone())),
        Arc::new(TestHost { available: true }),
        Arc::new(Process(tree.clone())),
    )
    .with_maintenance(Arc::new(|_| Ok(())))
    .with_stall(StallConfig {
        stall_ms: 24 * 60 * MINUTE,
        stall_kill_minutes: 60,
        stall_kill_grace_ms: 100,
        stall_busy_kill_minutes: 360,
    })
}

fn round(service: &RunnerService) {
    let request = RunnerRequest {
        project_id: "p".into(),
        actor: "human:test".into(),
        once: true,
        interval: None,
        grace: None,
        paused: false,
        restart: None,
    };
    run_runner_once(service, &request).expect("round runs");
}

/// One round a minute, the tree using `cpu_ms` in each, until minute `until`
/// or the stop; the minute reached.
fn run(tree: &Tree, service: &RunnerService, from: u64, until: u64, cpu_ms: u64) -> u64 {
    for minute in from..=until {
        tree.now.store(START + minute * MINUTE, Ordering::SeqCst);
        tree.cpu.fetch_add(cpu_ms, Ordering::SeqCst);
        round(service);
        if tree.signalled.load(Ordering::SeqCst) {
            return minute;
        }
    }
    until
}

#[test]
fn a_working_tree_is_left_alone_until_it_has_waited_the_limit() {
    let (tree, service) = rig(true);
    run(&tree, &service, 1, 180, 50_000);
    assert!(
        !tree.signalled.load(Ordering::SeqCst),
        "a compiling agent was stopped as stalled"
    );
    let stopped = run(&tree, &service, 181, 400, 0);
    assert!(tree.signalled.load(Ordering::SeqCst));
    assert_eq!(stopped, 240, "60 minutes after the last work");
}

#[test]
fn a_waiting_poll_loop_is_not_work() {
    let (tree, service) = rig(true);
    assert_eq!(run(&tree, &service, 1, 200, 600), 60);
}

#[test]
fn a_tree_busy_for_ever_still_ends() {
    let (tree, service) = rig(true);
    assert_eq!(run(&tree, &service, 1, 500, 50_000), 360);
}

#[test]
fn a_tree_that_cannot_be_read_is_judged_by_its_messages_alone() {
    let (tree, service) = rig(false);
    assert_eq!(run(&tree, &service, 1, 200, 50_000), 60);
}

/// Nor does one put back before the first count is written.
#[test]
fn a_clock_put_back_in_the_first_minute_does_not_hold_up_the_limit() {
    let (tree, service) = rig(true);
    for minute in 1..=100 {
        tree.now
            .store(START + minute * MINUTE - 120 * MINUTE, Ordering::SeqCst);
        round(&service);
        if tree.signalled.load(Ordering::SeqCst) {
            assert!((60..=62).contains(&minute), "stopped at {minute}");
            return;
        }
    }
    panic!("a clock put back held the limit up");
}

/// The machine sleeps eight hours in minute 31 and the program starts again in
/// minute 35: only the time awake counts, before and after.
#[test]
fn a_sleep_is_not_silence_also_after_a_restart() {
    let (tree, state) = stored(true);
    let mut service = started(&tree, &state);
    for minute in 1..=100 {
        let slept = if minute > 30 { 480 * MINUTE } else { 0 };
        tree.now
            .store(START + minute * MINUTE + slept, Ordering::SeqCst);
        tree.awake.store(minute * MINUTE, Ordering::SeqCst);
        if minute == 35 {
            service = started(&tree, &state);
        }
        round(&service);
        if tree.signalled.load(Ordering::SeqCst) {
            assert_eq!(minute, 60, "stopped at the wrong minute");
            return;
        }
    }
    panic!("a sleep switched the limit off");
}

/// A clock put back two hours does not stop the count of a waiting tree.
#[test]
fn a_clock_put_back_does_not_hold_up_the_limit() {
    let (tree, service) = rig(true);
    assert_eq!(run(&tree, &service, 1, 30, 0), 30);
    let back = 120 * MINUTE;
    for minute in 31..=100 {
        tree.now
            .store(START + minute * MINUTE - back.min(START), Ordering::SeqCst);
        round(&service);
        if tree.signalled.load(Ordering::SeqCst) {
            assert!(minute <= 62, "stopped only at {minute}");
            return;
        }
    }
    panic!("a clock put back held the limit up");
}
