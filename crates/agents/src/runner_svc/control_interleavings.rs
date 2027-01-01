use super::daemon_timer_fakes::{MemState, MemStore, NoBackend, NoSessions};
use super::idle_handover_tests::{self as fixture, AdvClock, SpawnDetachedOk, StartHost};
use super::*;
use crate::runner_svc as svc;
use crate::runner_svc::control_record::{CAS_HOOK, Wanted, inspect};
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, mpsc};
use std::time::SystemTime;
use wefton_execution_ports::process::{
    LocalProbePort, LocalProbeRequest, LocalProbeResult, ProcessSpawnRequest,
};
use wefton_execution_ports::runner_host::{
    RunnerHostPort, RunnerTerminationOutcome, RunnerTerminationPolicy,
};

const OLD: u32 = 111;
type Live = Arc<Mutex<BTreeSet<u32>>>;

struct Host {
    pid: u32,
    live: Live,
}

impl LocalProbePort for Host {
    fn probe_local_executable(
        &self,
        _: &LocalProbeRequest,
    ) -> Result<LocalProbeResult, WeftonError> {
        unreachable!("the control paths only probe process identities")
    }

    fn is_pid_alive(&self, pid: u32) -> Result<bool, WeftonError> {
        Ok(self.live.lock().unwrap().contains(&pid))
    }
}

impl RunnerHostPort for Host {
    fn self_pid(&self) -> Result<u32, WeftonError> {
        Ok(self.pid)
    }

    fn daemon_spawn_request(&self, project: &str) -> Result<ProcessSpawnRequest, WeftonError> {
        StartHost.daemon_spawn_request(project)
    }

    fn process_start_identity(
        &self,
        pid: u32,
        timeout: Duration,
    ) -> Result<Option<SystemTime>, WeftonError> {
        StartHost.process_start_identity(pid, timeout)
    }

    fn terminate_tree(
        &self,
        pid: u32,
        expected: Option<SystemTime>,
        _: RunnerTerminationPolicy,
        timeout: Duration,
    ) -> Result<RunnerTerminationOutcome, WeftonError> {
        assert_eq!(expected, self.process_start_identity(pid, timeout)?);
        self.live.lock().unwrap().remove(&pid);
        Ok(RunnerTerminationOutcome::Terminated)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Operation {
    Start,
    Stop,
    Child,
    Handover,
    Idle,
    Crash,
    Upgrade,
    Refused,
    Queue,
}

const OPERATIONS: [Operation; 9] = [
    Operation::Start,
    Operation::Stop,
    Operation::Child,
    Operation::Handover,
    Operation::Idle,
    Operation::Crash,
    Operation::Upgrade,
    Operation::Refused,
    Operation::Queue,
];

#[test]
fn start_timeout_reports_a_concurrent_stop_without_hiding_other_errors() {
    let service = World::new(false).service(123);
    let timeout = || {
        conflict(
            "unit timed out",
            "runner_unit_start_timeout",
            BTreeMap::new(),
        )
    };
    let reason = |error: WeftonError| error.details.get("reason").cloned();
    assert_eq!(
        reason(stopped_after_start_timeout(&service, "p", timeout())),
        Some(JsonValue::String("runner_unit_start_timeout".into()))
    );
    control_record::stop(&service, "p", "human:test", false, |_| Ok(false)).unwrap();
    assert_eq!(
        reason(stopped_after_start_timeout(&service, "p", timeout())),
        Some(JsonValue::String("runner_stopped".into()))
    );
    let unrelated = conflict("denied", "unit_denied", BTreeMap::new());
    assert_eq!(
        reason(stopped_after_start_timeout(&service, "p", unrelated)),
        Some(JsonValue::String("unit_denied".into()))
    );
}

#[derive(Clone)]
struct World {
    state: Arc<MemState>,
    live: Live,
    epoch: u64,
}

impl World {
    fn new(occupied: bool) -> Self {
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        let live = Live::default();
        if occupied {
            fixture::seed_holder(&state.store, u64::from(OLD));
            live.lock().unwrap().insert(OLD);
        }
        Self {
            state,
            live,
            epoch: if occupied { 5 } else { 0 },
        }
    }

    fn service(&self, pid: u32) -> RunnerService {
        let host = Arc::new(Host {
            pid,
            live: self.live.clone(),
        });
        let world = self.clone();
        let child_pid = pid + 4_242;
        let process = SpawnDetachedOk {
            pid: Some(child_pid),
            on_spawn: Some(Arc::new(move |launch| {
                let epoch = launch.environment[super::super::control_record::CONTROL_EPOCH_ENV]
                    .parse()
                    .unwrap();
                let child = world.service(child_pid).with_control_epoch(Some(epoch));
                let _ = claim_daemon(&child, &fixture::request());
            })),
        };
        svc::runner_service(
            self.state.clone(),
            Arc::new(NoBackend),
            Arc::new(NoSessions),
            Arc::new(AdvClock {
                ms: Mutex::new(260_000),
            }),
            host.clone(),
            host,
            Arc::new(process),
        )
        .with_maintenance(Arc::new(|_| Ok(())))
    }

    fn apply(&self, operation: Operation, service: &RunnerService) -> bool {
        let mut request = fixture::request();
        match operation {
            Operation::Start => {
                // The spawn yields a detached process identity. Child
                // registration is scheduled independently.
                let _ = svc::start_runner_by_person(service, &request);
            }
            Operation::Stop => {
                return svc::stop_runner(service, "p", &request.actor, Duration::ZERO).is_ok();
            }
            Operation::Child => {
                let _ = claim_daemon(
                    &service.clone().with_control_epoch(Some(self.epoch)),
                    &request,
                );
            }
            Operation::Handover => {
                let _ = claim_daemon(service, &request);
            }
            Operation::Idle => {
                let exit = idle_release_or_exit(
                    service,
                    &request,
                    "p",
                    OLD,
                    Some(10_000),
                    1_000,
                    &mut None,
                )
                .unwrap();
                if exit {
                    self.live.lock().unwrap().remove(&OLD);
                }
            }
            Operation::Crash => {
                let crashed = inspect(service, "p").2.unwrap_or(OLD);
                self.live.lock().unwrap().remove(&crashed);
                request.restart = Some(false);
                let _ = claim_daemon(service, &request);
            }
            Operation::Upgrade => {
                if svc::stop_runner_intent(
                    service,
                    "p",
                    &request.actor,
                    Duration::ZERO,
                    RunnerTerminationPolicy::RequireConfirmed,
                    true,
                )
                .is_ok()
                {
                    request.restart = Some(false);
                    let _ = claim_daemon(service, &request);
                }
            }
            Operation::Queue => {
                fixture::seed_agent(&self.state.store, "agent_a", &[]);
                fixture::seed_message(&self.state.store, "msg_waiting", "agent_a");
                svc::ensure_runner_started(service, &request).unwrap();
            }
            Operation::Refused => {
                let before = self.state.store.get_rec("runner-control", "p");
                request.actor = "bogus".into();
                assert!(run_daemon_impl(service, &request).is_err());
                request.once = true;
                assert!(svc::run_runner_once(service, &request).is_err());
                assert!(svc::start_runner_by_person(service, &request).is_err());
                assert!(svc::stop_runner(service, "p", &request.actor, Duration::ZERO).is_err());
                assert_eq!(self.state.store.get_rec("runner-control", "p"), before);
            }
        }
        false
    }
}

enum Checkpoint {
    Ready,
    CompareAndSet,
    RetirementWait,
    Returned { stopped: bool },
}

fn replay(
    operations: &[Operation],
    occupied: bool,
    prefix: &[usize],
    mut choose: impl FnMut(usize) -> usize,
) -> Vec<Vec<usize>> {
    let world = World::new(occupied);
    let observer = world.service(0);
    let mut alternatives = Vec::new();
    std::thread::scope(|scope| {
        let mut threads = Vec::new();
        for (index, &operation) in operations.iter().enumerate() {
            let pid = 200 + u32::try_from(index).unwrap();
            let (advance, permission) = mpsc::channel::<()>();
            let (event, checkpoint) = mpsc::channel();
            let world = &world;
            scope.spawn(move || {
                let service = world.service(pid);
                event.send(Checkpoint::Ready).unwrap();
                permission.recv().unwrap();
                let live = world.live.clone();
                let observing = service.clone();
                let permission = Arc::new(Mutex::new(permission));
                let resume = permission.clone();
                let steps = event.clone();
                CAS_HOOK.with(|slot| {
                    slot.replace(Some(Arc::new(move |operation, committed| {
                        if committed && operation == "become_holder" {
                            let pid = inspect(&observing, "p").2.unwrap();
                            live.lock().unwrap().insert(pid);
                        }
                        steps
                            .send(if operation == "retirement_wait" {
                                Checkpoint::RetirementWait
                            } else {
                                Checkpoint::CompareAndSet
                            })
                            .unwrap();
                        resume.lock().unwrap().recv().unwrap();
                    })))
                });
                let stopped = world.apply(operation, &service);
                CAS_HOOK.with(|slot| slot.take());
                event.send(Checkpoint::Returned { stopped }).unwrap();
            });
            assert!(matches!(checkpoint.recv().unwrap(), Checkpoint::Ready));
            threads.push(Some((advance, checkpoint)));
        }
        let mut trace = Vec::new();
        let mut waiting_for_exit = vec![false; threads.len()];
        let mut failure = None;
        let mut last = inspect(&observer, "p");
        loop {
            let old_alive = world.live.lock().unwrap().contains(&OLD);
            let ready: Vec<_> = threads
                .iter()
                .enumerate()
                .filter_map(|(i, thread)| {
                    (thread.is_some() && !(old_alive && waiting_for_exit[i])).then_some(i)
                })
                .collect();
            if ready.is_empty() {
                assert!(
                    threads.iter().all(Option::is_none),
                    "retiring owner never exited"
                );
                break;
            }
            let index = prefix.get(trace.len()).copied().unwrap_or_else(|| {
                let pick = choose(ready.len());
                for &other in ready.iter().filter(|&&i| i != ready[pick]) {
                    let mut alternate = trace.clone();
                    alternate.push(other);
                    alternatives.push(alternate);
                }
                ready[pick]
            });
            trace.push(index);
            let (advance, checkpoint) = threads[index].as_ref().unwrap();
            advance.send(()).unwrap();
            let event = checkpoint.recv().unwrap();
            waiting_for_exit[index] = matches!(event, Checkpoint::RetirementWait);
            let (wanted, epoch, holder) = inspect(&observer, "p");
            let live = world.live.lock().unwrap();
            let newer_owner = holder.is_some() && holder != last.2;
            let epoch_regressed =
                epoch < last.1 || ((wanted != last.0 || newer_owner) && epoch == last.1);
            if epoch_regressed
                || live.len() > 1
                || (matches!(event, Checkpoint::Returned { stopped: true })
                    && wanted == Wanted::Stopped
                    && !live.is_empty())
            {
                failure = Some(format!(
                    "{operations:?} {trace:?} {wanted:?} {epoch} holder={holder:?} live={live:?}"
                ));
            }
            last = (wanted, epoch, holder);
            drop(live);
            if matches!(event, Checkpoint::Returned { .. }) {
                threads[index] = None;
            }
        }
        if world
            .state
            .store
            .get_rec("messages", "msg_waiting")
            .is_some()
            && inspect(&observer, "p").0 == Wanted::Run
        {
            assert!(
                inspect(&observer, "p").2.is_some_and(|pid| world
                    .live
                    .lock()
                    .unwrap()
                    .contains(&pid)),
                "work stranded: {operations:?} {trace:?}"
            );
        }
        assert!(failure.is_none(), "{}", failure.unwrap_or_default());
    });
    alternatives
}

fn run_pairs(first_operations: std::ops::Range<usize>) {
    for index in first_operations {
        let first = OPERATIONS[index];
        for &second in &OPERATIONS[index..] {
            let occupied = [first, second].iter().any(|operation| {
                matches!(
                    operation,
                    Operation::Idle | Operation::Crash | Operation::Handover | Operation::Upgrade
                )
            });
            let mut todo = vec![Vec::new()];
            while let Some(prefix) = todo.pop() {
                todo.extend(replay(&[first, second], occupied, &prefix, |_| 0));
            }
        }
    }
}

#[test]
fn starts_and_stop_interleavings() {
    run_pairs(0..3);
}

#[test]
fn handover_idle_and_crash_interleavings() {
    run_pairs(3..6);
}

#[test]
fn upgrade_refusal_and_queue_interleavings() {
    run_pairs(6..OPERATIONS.len());
}

impl World {
    /// A service whose detached children never claim on their own (but
    /// stay live): the test decides when a holder stands.
    fn service_without_claim(&self, pid: u32, live_child: u32) -> RunnerService {
        let host = Arc::new(Host {
            pid,
            live: self.live.clone(),
        });
        self.live.lock().unwrap().insert(live_child);
        let process = SpawnDetachedOk {
            pid: Some(live_child),
            on_spawn: None,
        };
        svc::runner_service(
            self.state.clone(),
            Arc::new(NoBackend),
            Arc::new(NoSessions),
            Arc::new(AdvClock {
                ms: Mutex::new(260_000),
            }),
            host.clone(),
            host,
            Arc::new(process),
        )
        .with_maintenance(Arc::new(|_| Ok(())))
    }
}

#[test]
fn detached_ensure_says_started_only_when_a_holder_stands() {
    // The child stays live but never claims: without the repair `ensure`
    // says Started before any holder stands; with it the start is lost.
    let world = World::new(false);
    let service = world.service_without_claim(200, 4442);
    let error = svc::ensure_runner_started(&service, &fixture::request()).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "runner_start_lost".into()
        )),
        "a detached start with no holder must be lost, not started"
    );
}

#[test]
fn detached_ensure_still_starts_when_the_child_holds() {
    // The child claims synchronously (as a fast real child does): Started.
    let world = World::new(false);
    // The spawned child (service pid + 4242) is a live process, as the
    // replay harness marks holders live on their winning compare-and-set.
    world.live.lock().unwrap().insert(200 + 4_242);
    let service = world.service(200);
    assert_eq!(
        svc::ensure_runner_started(&service, &fixture::request()).unwrap(),
        svc::EnsureRunner::Started
    );
}

#[test]
fn seeded_triples_of_control_operations() {
    let mut seed = 0x9d36_12ae_u32;
    let mut next = |n| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as usize % n
    };
    for _ in 0..48 {
        let operations = std::array::from_fn::<_, 3, _>(|_| OPERATIONS[next(OPERATIONS.len())]);
        replay(&operations, next(2) == 1, &[], &mut next);
    }
}

#[test]
fn daemon_claim_bounds_a_stuck_handover_without_taking_the_project() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let world = World::new(true);
    let service = world
        .service(222)
        .with_data_dir_check(Arc::new(|| panic!("unexpected round")));
    svc::control_record::retire_holder(&service, "p", OLD, Some(10_000), None).unwrap();
    let before = world.state.store.get_rec("runner-control", "p").unwrap();
    let waits = Arc::new(AtomicUsize::new(0));
    let count = waits.clone();
    CAS_HOOK.with(|slot| {
        slot.replace(Some(Arc::new(move |point, _| {
            if point == "retirement_wait" {
                assert!(
                    count.fetch_add(1, Ordering::Relaxed) < 100,
                    "unbounded wait"
                );
            }
        })));
    });
    let result = svc::run_daemon(&service, &fixture::request());
    CAS_HOOK.with(|slot| slot.take());
    assert_eq!(
        result.unwrap_err().details["reason"],
        JsonValue::String("runner_retirement_timeout".into())
    );
    assert!(waits.load(Ordering::Relaxed) > 0);
    assert_eq!(
        world.state.store.get_rec("runner-control", "p").unwrap(),
        before
    );
    world.live.lock().unwrap().remove(&OLD);
    assert!(
        claim_daemon(&service, &fixture::request())
            .unwrap()
            .is_some()
    );
}
