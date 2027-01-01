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
    late_child: AtomicBool,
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
    fn tool_cpu_ms(&self, pid: u32) -> Result<Option<u64>, WeftonError> {
        if self.0.late_child.load(Ordering::SeqCst) {
            self.tree_cpu_ms(pid)
        } else {
            Ok(None)
        }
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
fn runner_status_requires_a_current_tool_for_busy_descendants() {
    let (tree, state) = stored(true);
    let actor = "human:test";
    let service = started(&tree, &state);
    let set_tool = |since: Option<u64>| {
        let mut row = state.store.get_rec("runner-running", "p:agent_a").unwrap();
        let time = |at| JsonValue::Number(JsonNumber::Unsigned(at));
        row.fields.insert("started_at".into(), time(START));
        row.fields.insert("last_activity_at".into(), time(START));
        row.fields
            .insert("tool_since_ms".into(), since.map_or(JsonValue::Null, time));
        state.store.put("runner-running", row);
    };
    let status = || {
        let result = wefton_agents::runner_svc::runner_status(&service, "p", actor).unwrap();
        assert!(!result.running[0].stalled);
        result.running[0].work
    };
    // Even a host crediting a late helper with all the CPU cannot prove a tool started.
    tree.late_child.store(true, Ordering::SeqCst);
    set_tool(None);
    run(&tree, &service, 1, 3, 50_000);
    assert_eq!(status(), Some(false));
    set_tool(Some(START - 1));
    assert_eq!(status(), Some(false));
    set_tool(Some(START + 3 * MINUTE + 1));
    assert_eq!(status(), Some(false));
    // A foreground tool reported by the runtime needs no inference from process age.
    tree.late_child.store(false, Ordering::SeqCst);
    set_tool(Some(START + 3 * MINUTE));
    run(&tree, &service, 4, 5, 50_000);
    assert_eq!(status(), Some(true));
    set_tool(None);
    assert_eq!(status(), Some(false));
    tree.now.store(START + 7 * MINUTE, Ordering::SeqCst);
    set_tool(Some(START + 3 * MINUTE));
    let result = wefton_agents::runner_svc::runner_status(&service, "p", actor).unwrap();
    assert_eq!(result.running[0].work, None);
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

#[test]
fn runner_status_ignores_a_shortening_flag_left_after_compaction() {
    use wefton_execution_ports::clock::ClockPort;
    use wefton_usage::accounting::{
        ReceiptOpenRequest, ReceiptOutcome, ReceiptPurpose, compaction_attempt, open_receipt,
        receipt_store,
    };
    let (tree, state) = stored(false);
    let actor = "human:test";
    let service = started(&tree, &state);
    let clock = Clock(tree.clone());
    let mut turn = state.store.get_rec("runner-running", "p:agent_a").unwrap();
    turn.fields.extend([
        (
            "started_at".into(),
            JsonValue::Number(JsonNumber::Unsigned(START)),
        ),
        ("run_id".into(), JsonValue::String("r1".into())),
        ("message_id".into(), JsonValue::String("m1".into())),
        ("shortening_context".into(), JsonValue::Bool(true)),
    ]);
    state.store.put("runner-running", turn.clone());
    let receipt = open_receipt(
        &receipt_store(state.clone()),
        &ReceiptOpenRequest {
            project_id: "p".into(),
            agent_id: "agent_a".into(),
            run_id: Some("r1".into()),
            request_id: Some("m1".into()),
            attempt_id: Some(compaction_attempt("m1")),
            collector_instance_id: None,
            purpose: ReceiptPurpose::Compaction,
            started_at: None,
            task_id: None,
            runtime: None,
            host_id: None,
            session_id: None,
            turn_id: None,
        },
        &clock,
    )
    .unwrap();
    let status = || {
        wefton_agents::runner_svc::runner_status(&service, "p", actor)
            .unwrap()
            .running
            .remove(0)
    };
    tree.now.store(
        START + wefton_agents::runner_svc::stall::stalled_threshold_ms(&service),
        Ordering::SeqCst,
    );
    let active = status();
    assert!(active.shortening_context && !active.stalled);
    turn.fields
        .insert("run_id".into(), JsonValue::String("other".into()));
    state.store.put("runner-running", turn.clone());
    assert!(!status().shortening_context);
    turn.fields
        .insert("run_id".into(), JsonValue::String("r1".into()));
    state.store.put("runner-running", turn);
    // Leave the hint set, just as if the host's clear hit a busy store.
    receipt.mark_degraded("refused").unwrap();
    assert!(status().stalled);
    receipt.finish(ReceiptOutcome::Failed, clock.now()).unwrap();
    let ended = status();
    assert!(!ended.shortening_context && ended.stalled);
}

#[cfg(feature = "stall-zero-c")]
#[test]
fn runner_board_tracks_a_live_tool_turn_without_a_dispatch() {
    let (tree, state) = stored(true);
    let actor = "human:test";
    let service = started(&tree, &state).with_project_owner("p", Some(actor.into()));
    state.store.put(
        "agents",
        StoredRecord {
            id: "agent_a".into(),
            version: 1,
            fields: BTreeMap::from([("projectId".into(), JsonValue::String("p".into()))]),
        },
    );
    let mut turn = state.store.get_rec("runner-running", "p:agent_a").unwrap();
    let number = JsonValue::Number(JsonNumber::Unsigned(START));
    for key in ["started_at", "last_activity_at", "tool_since_ms"] {
        turn.fields.insert(key.into(), number.clone());
    }
    state.store.put("runner-running", turn);
    let board = || {
        wefton_agents::runner_svc::runner_board(&service, "p", actor)
            .unwrap()
            .1
            .unwrap()
    };
    let active = board();
    let agent = &active.agents[0];
    assert_eq!(agent.state, "running");
    assert_eq!(agent.state_since, Some(START));
    assert_eq!(agent.last_activity_at, Some(START));
    tree.signalled.store(true, Ordering::SeqCst);
    assert_eq!(board().agents[0].state, "idle");
}
