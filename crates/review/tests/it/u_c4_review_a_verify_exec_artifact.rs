use crate::harness::{
    ClockFake, RecordingBackend, RecordingFilesystem, abs_host_dir, run_request, tree,
};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use wefton_contracts::platform_records as pr;
use wefton_contracts::platform_tree_records as tr;
use wefton_execution_ports::process::{ChildExit, ChildHandle, ProcessPort, ProcessSpawnRequest};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_review::verify_exec::{check_output_cap_bytes, run_checks};
#[derive(Default)]
struct ArtifactState {
    trace: Vec<(String, Vec<u8>, u32)>,
    contents: Option<Vec<u8>>,
    fail_create: bool,
    fail_write: bool,
    fail_remove: bool,
}
fn fixture_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "fixture".into(),
        details: BTreeMap::new(),
    }
}
struct ScriptReader {
    data: std::io::Cursor<Vec<u8>>,
    stdout: bool,
    gate: Arc<(Mutex<bool>, Condvar)>,
    chunk: usize,
    fail_at_end: bool,
}
impl std::io::Read for ScriptReader {
    fn read(&mut self, output: &mut [u8]) -> std::io::Result<usize> {
        let (lock, cv) = &*self.gate;
        if !self.stdout {
            let mut done = lock.lock().unwrap();
            while !*done {
                done = cv.wait(done).unwrap();
            }
        }
        let n = output.len().min(self.chunk);
        let read = std::io::Read::read(&mut self.data, &mut output[..n])?;
        if self.stdout && read == 0 {
            *lock.lock().unwrap() = true;
            cv.notify_all();
            if self.fail_at_end {
                return Err(std::io::Error::other("fixture"));
            }
        }
        Ok(read)
    }
}
struct Process {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    chunk: usize,
    fail_at_end: bool,
    fail_spawn: bool,
    closes: AtomicUsize,
}
impl ProcessPort for Process {
    fn wait_exit(
        &self,
        _: &tr::ProcessTreeIdentity,
        _: &pr::PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        panic!("unexpected wait")
    }
    fn spawn_detached(
        &self,
        _: &ProcessSpawnRequest,
    ) -> Result<tr::ProcessTreeIdentity, WeftonError> {
        panic!("unexpected detached spawn")
    }
    fn spawn(&self, _: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        if self.fail_spawn {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "SPAWN_FAILED".into(),
                details: BTreeMap::new(),
            });
        }
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        Ok(ChildHandle {
            tree: tree(),
            stdin: Box::new(std::io::sink()),
            stdout: Box::new(ScriptReader {
                data: std::io::Cursor::new(self.stdout.clone()),
                stdout: true,
                gate: gate.clone(),
                chunk: self.chunk,
                fail_at_end: self.fail_at_end,
            }),
            stderr: Box::new(ScriptReader {
                data: std::io::Cursor::new(self.stderr.clone()),
                stdout: false,
                gate,
                chunk: self.chunk,
                fail_at_end: false,
            }),
        })
    }
    fn check_fresh_identity(
        &self,
        _: &tr::TreeLivenessRequest,
    ) -> Result<tr::TreeLivenessResult, WeftonError> {
        panic!("unexpected liveness")
    }
    fn sample_activity(
        &self,
        _: &tr::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        panic!("unexpected sample")
    }
    fn close_tree(
        &self,
        request: &tr::TreeCloseRequest,
    ) -> Result<tr::TreeCloseResult, WeftonError> {
        self.closes.fetch_add(1, Ordering::SeqCst);
        Ok(tr::TreeCloseResult {
            interface_revision: String::new(),
            schema_version: 0,
            request_id: String::new(),
            scope: request.scope.clone(),
            reason_code: String::new(),
            status: tr::TreeCloseStatus::VerifiedDead,
            tree_id: String::new(),
            verified_scopes: vec![],
            unconfirmed_scopes: vec![],
            exit_code: Some(0),
            signal: None,
            pending_operation_id: None,
        })
    }
}
fn execute(
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    chunk: usize,
) -> wefton_review::verify_exec::CheckRunEvidence {
    let process = Arc::new(Process {
        stdout,
        stderr,
        chunk,
        fail_at_end: false,
        fail_spawn: false,
        closes: AtomicUsize::new(0),
    });
    let executor = fixture_executor(
        process,
        Arc::new(RecordingBackend::default()),
        Arc::new(RecordingFilesystem::default()),
    );
    let mut request = run_request();
    request.commands.truncate(1);
    request.timeout_ms = 60000;
    run_checks(&executor, &request)
        .unwrap_or_else(|e| panic!("{}", e.message))
        .remove(0)
}

fn execute_recorded(
    bytes: Vec<u8>,
    state: Arc<Mutex<ArtifactState>>,
) -> wefton_review::verify_exec::CheckRunEvidence {
    execute_with_clock(bytes, state, Arc::new(ClockFake))
}
fn execute_with_clock(
    bytes: Vec<u8>,
    state: Arc<Mutex<ArtifactState>>,
    clock: Arc<dyn wefton_execution_ports::clock::ClockPort>,
) -> wefton_review::verify_exec::CheckRunEvidence {
    let process = Arc::new(Process {
        stdout: bytes,
        stderr: vec![],
        chunk: 8192,
        fail_at_end: false,
        fail_spawn: false,
        closes: AtomicUsize::new(0),
    });
    let executor = wefton_review::verify_exec::check_executor(
        process,
        Arc::new(RecordingBackend::default()),
        Arc::new(RecordingFilesystem::default()),
        None,
        Arc::new(ArtifactFake(state)),
        abs_host_dir("fixture-artifacts"),
        clock,
    );
    let mut request = run_request();
    request.commands.truncate(1);
    request.timeout_ms = 60000;
    run_checks(&executor, &request)
        .unwrap_or_else(|e| panic!("{}", e.message))
        .remove(0)
}

#[test]
fn repeated_clock_readings_give_distinct_check_run_ids() {
    let state = Arc::new(Mutex::new(ArtifactState::default()));
    let first = execute_with_clock(vec![], state.clone(), Arc::new(ClockFake));
    let second = execute_with_clock(vec![], state, Arc::new(ClockFake));
    assert!(!first.run_id.is_empty());
    assert_ne!(first.run_id, second.run_id);
}

#[test]
fn artifact_empty_output_hash() {
    let row = execute(vec![], vec![], 8192);
    assert_eq!(
        (
            row.exit_code,
            row.infra_error,
            row.output_truncated,
            row.duration_ms,
            row.log_sha256
        ),
        (
            Some(0),
            false,
            false,
            0,
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".into()
        )
    );
}

#[test]
fn artifact_exact_cap_hash() {
    let cap = check_output_cap_bytes();
    let state = Arc::new(Mutex::new(ArtifactState::default()));
    let row = execute_recorded(vec![b'x'; cap], state.clone());
    assert!(
        state.lock().unwrap().trace
            == vec![
                ("fixture-logs/first.log".into(), vec![], 0o600),
                ("write".into(), vec![b'x'; cap], 0o600)
            ],
        "exclusive create and exactly one full-cap write"
    );
    assert!(
        state.lock().unwrap().contents == Some(vec![b'x'; cap]),
        "stored file has exactly the full-cap payload"
    );
    assert_eq!(
        (
            row.exit_code,
            row.infra_error,
            row.output_truncated,
            row.log_sha256
        ),
        (
            Some(0),
            false,
            false,
            "8f990ba0b577b51cf009ea049368c16bbda1b21e1b93be07a824758bb253c39b".into()
        )
    );
}

#[test]
fn artifact_excess_cap_hash() {
    let cap = check_output_cap_bytes();
    let row = execute(vec![b'x'; cap + 1], vec![], 8192);
    assert_eq!(
        (
            row.exit_code,
            row.infra_error,
            row.output_truncated,
            row.log_sha256
        ),
        (
            Some(0),
            false,
            true,
            "2b34d862c3935edc164c59617f4ad54cd98d17f4d3116d9ab1b9b0476e238385".into()
        )
    );
}

#[test]
fn artifact_below_cap_hash() {
    let row = execute(b"abc".to_vec(), vec![], 8192);
    assert_eq!(
        (
            row.exit_code,
            row.infra_error,
            row.output_truncated,
            row.stdout_tail,
            row.log_sha256
        ),
        (
            Some(0),
            false,
            false,
            Some("abc".into()),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into()
        )
    );
}

#[test]
fn artifact_empty_write_trace() {
    let state = Arc::new(Mutex::new(ArtifactState::default()));
    let row = execute_recorded(vec![], state.clone());
    assert_eq!((row.exit_code, row.infra_error), (Some(0), false));
    assert!(
        state.lock().unwrap().trace
            == vec![
                ("fixture-logs/first.log".into(), vec![], 0o600),
                ("write".into(), vec![], 0o600)
            ],
        "create and empty write"
    );
}

#[test]
fn artifact_creation_failure() {
    let state = Arc::new(Mutex::new(ArtifactState {
        fail_create: true,
        ..ArtifactState::default()
    }));
    let row = execute_with_clock(
        vec![b'x'; check_output_cap_bytes() + 1],
        state.clone(),
        clock_42_ms(),
    );
    assert_eq!(row.duration_ms, 42);
    assert_eq!(
        (
            row.exit_code,
            row.infra_error,
            row.output_truncated,
            row.log_path,
            row.log_sha256
        ),
        (Some(0), true, true, String::new(), String::new())
    );
    assert!(
        state.lock().unwrap().trace == vec![("fixture-logs/first.log".into(), vec![], 0o600)],
        "no write after create failure"
    );
}

#[test]
fn artifact_write_failure_removes_owned_entry() {
    let state = Arc::new(Mutex::new(ArtifactState {
        fail_write: true,
        ..ArtifactState::default()
    }));
    let row = execute_with_clock(
        vec![b'x'; check_output_cap_bytes() + 1],
        state.clone(),
        clock_42_ms(),
    );
    assert_eq!(row.duration_ms, 42);
    let mut bytes = vec![b'x'; check_output_cap_bytes()];
    bytes.extend_from_slice(b"\n[OUTPUT TRUNCATED]\n");
    assert_eq!(
        (
            row.exit_code,
            row.infra_error,
            row.output_truncated,
            row.log_path,
            row.log_sha256
        ),
        (Some(0), true, true, String::new(), String::new())
    );
    assert!(
        state.lock().unwrap().trace
            == vec![
                ("fixture-logs/first.log".into(), vec![], 0o600),
                ("write".into(), bytes, 0o600),
                ("remove".into(), vec![], 0)
            ],
        "one write and owned removal"
    );
    assert_eq!(state.lock().unwrap().contents, None);
}

#[test]
fn artifact_write_and_removal_failure() {
    let state = Arc::new(Mutex::new(ArtifactState {
        fail_write: true,
        fail_remove: true,
        ..ArtifactState::default()
    }));
    let row = execute_with_clock(
        vec![b'x'; check_output_cap_bytes() + 1],
        state.clone(),
        clock_42_ms(),
    );
    assert_eq!(row.duration_ms, 42);
    let mut bytes = vec![b'x'; check_output_cap_bytes()];
    bytes.extend_from_slice(b"\n[OUTPUT TRUNCATED]\n");
    assert_eq!(
        (row.exit_code, row.infra_error, row.log_path, row.log_sha256),
        (Some(0), true, String::new(), String::new())
    );
    assert!(
        state.lock().unwrap().trace
            == vec![
                ("fixture-logs/first.log".into(), vec![], 0o600),
                ("write".into(), bytes, 0o600),
                ("remove".into(), vec![], 0)
            ],
        "no write retry"
    );
    let mut partial = vec![b'x'; check_output_cap_bytes()];
    partial.extend_from_slice(b"\n[OUTPUT TRUNCATED]");
    assert!(
        state.lock().unwrap().contents == Some(partial),
        "partial remains after removal failure"
    );
}

struct ScriptClock(Mutex<std::collections::VecDeque<std::time::SystemTime>>);
impl wefton_execution_ports::clock::ClockPort for ScriptClock {
    fn now(&self) -> std::time::SystemTime {
        self.0.lock().unwrap().pop_front().unwrap()
    }
    fn sleep(&self, _: u64) {
        unreachable!()
    }
    fn reconcile_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        unreachable!()
    }
}
fn clock_42_ms() -> Arc<dyn wefton_execution_ports::clock::ClockPort> {
    let start = std::time::UNIX_EPOCH;
    let end = start.checked_add(Duration::from_millis(42)).unwrap();
    Arc::new(ScriptClock(Mutex::new([start, end].into())))
}
fn timed_row(start: u64, end: u64) -> wefton_review::verify_exec::CheckRunEvidence {
    let base = std::time::UNIX_EPOCH;
    let clock = ScriptClock(Mutex::new(
        [
            base.checked_add(Duration::from_micros(start)).unwrap(),
            base.checked_add(Duration::from_micros(end)).unwrap(),
        ]
        .into(),
    ));
    execute_with_clock(
        vec![],
        Arc::new(Mutex::new(ArtifactState::default())),
        Arc::new(clock),
    )
}
#[test]
fn artifact_clock_backwards() {
    let row = timed_row(142000, 100000);
    assert_eq!(
        (row.duration_ms, row.infra_error, row.log_sha256),
        (
            0,
            false,
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".into()
        )
    );
}
#[test]
fn artifact_clock_equal() {
    assert_eq!(timed_row(100000, 100000).duration_ms, 0);
}
#[test]
fn artifact_clock_fractional() {
    assert_eq!(timed_row(100000, 142999).duration_ms, 42);
}

#[test]
fn artifact_spawn_failure() {
    let process = Arc::new(Process {
        stdout: vec![],
        stderr: vec![],
        chunk: 8192,
        fail_at_end: false,
        fail_spawn: true,
        closes: AtomicUsize::new(0),
    });
    let state = Arc::new(Mutex::new(ArtifactState::default()));
    let executor = wefton_review::verify_exec::check_executor(
        process,
        Arc::new(RecordingBackend::default()),
        Arc::new(RecordingFilesystem::default()),
        None,
        Arc::new(ArtifactFake(state.clone())),
        abs_host_dir("fixture-artifacts"),
        Arc::new(ClockFake),
    );
    let mut request = run_request();
    request.commands.truncate(1);
    request.timeout_ms = 60000;
    let row = run_checks(&executor, &request)
        .unwrap_or_else(|e| panic!("{}", e.message))
        .remove(0);
    assert_eq!(
        (
            row.spawn_error,
            row.exit_code,
            row.duration_ms,
            row.log_path,
            row.log_sha256,
            row.output_truncated
        ),
        (
            Some("SPAWN_FAILED".into()),
            Some(-1),
            0,
            String::new(),
            String::new(),
            false
        )
    );
    assert!(
        state.lock().unwrap().trace == Vec::new(),
        "spawn failure makes no artifact calls"
    );
}

#[cfg(not(windows))]
#[test]
fn artifact_clock_overflow() {
    let start = std::time::UNIX_EPOCH;
    let end = start
        .checked_add(Duration::from_secs(u64::MAX / 1000 + 1))
        .unwrap();
    let clock = ScriptClock(Mutex::new([start, end].into()));
    let row = execute_with_clock(
        vec![],
        Arc::new(Mutex::new(ArtifactState::default())),
        Arc::new(clock),
    );
    assert_eq!(row.duration_ms, u64::MAX);
}

struct BlockedReader(Arc<(Mutex<bool>, Condvar)>);
impl std::io::Read for BlockedReader {
    fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
        let (lock, cv) = &*self.0;
        let mut released = lock.lock().unwrap();
        while !*released {
            released = cv.wait(released).unwrap();
        }
        Ok(0)
    }
}
struct TimeoutProcess {
    inner: Process,
    gate: Arc<(Mutex<bool>, Condvar)>,
}
impl ProcessPort for TimeoutProcess {
    fn wait_exit(
        &self,
        tree: &tr::ProcessTreeIdentity,
        deadline: &pr::PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        self.inner.wait_exit(tree, deadline)
    }
    fn spawn_detached(
        &self,
        req: &ProcessSpawnRequest,
    ) -> Result<tr::ProcessTreeIdentity, WeftonError> {
        self.inner.spawn_detached(req)
    }
    fn spawn(&self, _: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        Ok(ChildHandle {
            tree: tree(),
            stdin: Box::new(std::io::sink()),
            stdout: Box::new(BlockedReader(self.gate.clone())),
            stderr: Box::new(BlockedReader(self.gate.clone())),
        })
    }
    fn check_fresh_identity(
        &self,
        req: &tr::TreeLivenessRequest,
    ) -> Result<tr::TreeLivenessResult, WeftonError> {
        self.inner.check_fresh_identity(req)
    }
    fn sample_activity(
        &self,
        tree: &tr::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        self.inner.sample_activity(tree)
    }
    fn close_tree(&self, req: &tr::TreeCloseRequest) -> Result<tr::TreeCloseResult, WeftonError> {
        let (lock, cv) = &*self.gate;
        *lock.lock().unwrap() = true;
        cv.notify_all();
        self.inner.close_tree(req)
    }
}
#[test]
fn artifact_timeout_trailer() {
    let state = Arc::new(Mutex::new(ArtifactState::default()));
    let process = TimeoutProcess {
        inner: Process {
            stdout: vec![],
            stderr: vec![],
            chunk: 8192,
            fail_at_end: false,
            fail_spawn: false,
            closes: AtomicUsize::new(0),
        },
        gate: Arc::new((Mutex::new(false), Condvar::new())),
    };
    let executor = wefton_review::verify_exec::check_executor(
        Arc::new(process),
        Arc::new(RecordingBackend::default()),
        Arc::new(RecordingFilesystem::default()),
        None,
        Arc::new(ArtifactFake(state.clone())),
        abs_host_dir("fixture-artifacts"),
        Arc::new(ClockFake),
    );
    let mut request = run_request();
    request.commands.truncate(1);
    request.timeout_ms = 1;
    let row = run_checks(&executor, &request)
        .unwrap_or_else(|e| panic!("{}", e.message))
        .remove(0);
    assert_eq!(
        (row.timed_out, row.exit_code, row.log_sha256),
        (
            true,
            None,
            "8e67f6afb8b5b189887ef6f52b262f666129c82cd11247a90d4a19a90a4e1b6b".into()
        )
    );
    assert!(
        state.lock().unwrap().trace
            == vec![
                ("fixture-logs/first.log".into(), vec![], 0o600),
                (
                    "write".into(),
                    b"\n[TIMED OUT after 1 ms; termination requested]\n".to_vec(),
                    0o600
                )
            ],
        "timeout trailer in single write"
    );
}

#[test]
fn artifact_clock_submillisecond() {
    assert_eq!(timed_row(100000, 100999).duration_ms, 0);
}
#[test]
fn artifact_clock_normal() {
    assert_eq!(timed_row(100000, 142000).duration_ms, 42);
}
#[test]
fn artifact_constructor_does_not_read_clock() {
    let clock = Arc::new(ScriptClock(Mutex::new(
        [std::time::UNIX_EPOCH, std::time::UNIX_EPOCH].into(),
    )));
    let process = Arc::new(Process {
        stdout: vec![],
        stderr: vec![],
        chunk: 8192,
        fail_at_end: false,
        fail_spawn: false,
        closes: AtomicUsize::new(0),
    });
    let _executor = wefton_review::verify_exec::check_executor(
        process,
        Arc::new(RecordingBackend::default()),
        Arc::new(RecordingFilesystem::default()),
        None,
        Arc::new(ArtifactFake(Arc::new(Mutex::new(ArtifactState::default())))),
        abs_host_dir("fixture-artifacts"),
        clock.clone(),
    );
    assert_eq!(
        *clock.0.lock().unwrap(),
        std::collections::VecDeque::from([std::time::UNIX_EPOCH, std::time::UNIX_EPOCH])
    );
}

struct OrderedReader {
    shared: Arc<(Mutex<u8>, Condvar)>,
    stderr: bool,
    step: u8,
}
impl std::io::Read for OrderedReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let (lock, cv) = &*self.shared;
        let mut phase = lock.lock().unwrap();
        let bytes: &[u8] = match (self.stderr, self.step) {
            (false, 0) => b"out\n",
            (false, 1) => {
                *phase = 1;
                cv.notify_all();
                while *phase < 2 {
                    phase = cv.wait(phase).unwrap();
                }
                b"done\n"
            }
            (true, 0) => {
                while *phase < 1 {
                    phase = cv.wait(phase).unwrap();
                }
                b"err\n"
            }
            (true, 1) => {
                *phase = 2;
                cv.notify_all();
                b""
            }
            _ => b"",
        };
        self.step += 1;
        out[..bytes.len()].copy_from_slice(bytes);
        Ok(bytes.len())
    }
}
struct OrderedProcess(Process);
impl ProcessPort for OrderedProcess {
    fn wait_exit(
        &self,
        tree: &tr::ProcessTreeIdentity,
        deadline: &pr::PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        self.0.wait_exit(tree, deadline)
    }
    fn spawn_detached(
        &self,
        req: &ProcessSpawnRequest,
    ) -> Result<tr::ProcessTreeIdentity, WeftonError> {
        self.0.spawn_detached(req)
    }
    fn spawn(&self, _: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        let shared = Arc::new((Mutex::new(0), Condvar::new()));
        Ok(ChildHandle {
            tree: tree(),
            stdin: Box::new(std::io::sink()),
            stdout: Box::new(OrderedReader {
                shared: shared.clone(),
                stderr: false,
                step: 0,
            }),
            stderr: Box::new(OrderedReader {
                shared,
                stderr: true,
                step: 0,
            }),
        })
    }
    fn check_fresh_identity(
        &self,
        req: &tr::TreeLivenessRequest,
    ) -> Result<tr::TreeLivenessResult, WeftonError> {
        self.0.check_fresh_identity(req)
    }
    fn sample_activity(
        &self,
        tree: &tr::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        self.0.sample_activity(tree)
    }
    fn close_tree(&self, req: &tr::TreeCloseRequest) -> Result<tr::TreeCloseResult, WeftonError> {
        self.0.close_tree(req)
    }
}
#[test]
fn artifact_ordered_evidence() {
    let state = Arc::new(Mutex::new(ArtifactState::default()));
    let process = OrderedProcess(Process {
        stdout: vec![],
        stderr: vec![],
        chunk: 8192,
        fail_at_end: false,
        fail_spawn: false,
        closes: AtomicUsize::new(0),
    });
    let start = std::time::UNIX_EPOCH
        .checked_add(Duration::from_millis(100))
        .unwrap();
    let end = start.checked_add(Duration::from_millis(42)).unwrap();
    let clock = Arc::new(ScriptClock(Mutex::new([start, end].into())));
    let root = abs_host_dir("fixture-artifacts");
    let executor = wefton_review::verify_exec::check_executor(
        Arc::new(process),
        Arc::new(RecordingBackend::default()),
        Arc::new(RecordingFilesystem::default()),
        None,
        Arc::new(ArtifactFake(state.clone())),
        root.clone(),
        clock,
    );
    let mut request = run_request();
    request.commands.truncate(1);
    request.commands[0].name = "lint".into();
    request.log_dir = "verify/run-a".into();
    request.timeout_ms = 60000;
    let row = run_checks(&executor, &request)
        .unwrap_or_else(|e| panic!("{}", e.message))
        .remove(0);
    assert!(
        !row.run_id.is_empty(),
        "a process run carries its own run id"
    );
    let expected = wefton_review::verify_exec::CheckRunEvidence {
        name: "lint".into(),
        argv: vec!["node".into(), "one".into()],
        hidden: None,
        exit_code: Some(0),
        timed_out: false,
        duration_ms: 42,
        log_path: root
            .join("verify/run-a")
            .join("lint.log")
            .to_str()
            .unwrap()
            .into(),
        log_sha256: "f49c4ae39a512171fb10996a17a675cf0fff78b7f5c352cf3356212cd89f35f1".into(),
        run_id: row.run_id.clone(),
        spawn_error: None,
        isolation: wefton_review::verify_exec::CheckIsolation::Process,
        infra_error: false,
        stdout_tail: Some("out\ndone\n".into()),
        stderr_tail: Some("err\n".into()),
        output_truncated: false,
        source_hash: None,
        applied: None,
        limit: None,
    };
    assert!(row == expected, "complete evidence row");
    assert!(
        state.lock().unwrap().trace
            == vec![
                ("verify/run-a/lint.log".into(), vec![], 0o600),
                ("write".into(), b"out\nerr\ndone\n".to_vec(), 0o600)
            ],
        "ordered bytes and single write"
    );
}

#[test]
fn artifact_clock_one_millisecond() {
    assert_eq!(timed_row(100_000, 101_000).duration_ms, 1);
}

#[test]
fn artifact_write_success_control() {
    let state = Arc::new(Mutex::new(ArtifactState::default()));
    let row = execute_with_clock(
        vec![b'x'; check_output_cap_bytes() + 1],
        state.clone(),
        clock_42_ms(),
    );
    let mut bytes = vec![b'x'; check_output_cap_bytes()];
    bytes.extend_from_slice(b"\n[OUTPUT TRUNCATED]\n");
    assert_eq!(
        (row.exit_code, row.infra_error, row.output_truncated),
        (Some(0), false, true)
    );
    assert!(
        state.lock().unwrap().trace
            == vec![
                ("fixture-logs/first.log".into(), vec![], 0o600),
                ("write".into(), bytes, 0o600),
            ],
        "one successful write"
    );
}

#[test]
fn artifact_budget_normal_exit_control() {
    let process = Arc::new(Process {
        stdout: vec![],
        stderr: vec![],
        chunk: 8192,
        fail_at_end: false,
        fail_spawn: false,
        closes: AtomicUsize::new(0),
    });
    let executor = fixture_executor(
        process.clone(),
        Arc::new(RecordingBackend::default()),
        Arc::new(RecordingFilesystem::default()),
    );
    let mut request = run_request();
    request.commands.truncate(1);
    request.timeout_ms = 60000;
    let row = run_checks(&executor, &request)
        .unwrap_or_else(|e| panic!("{}", e.message))
        .remove(0);
    assert_eq!(
        (
            row.exit_code,
            row.timed_out,
            row.stdout_tail,
            row.stderr_tail,
            process.closes.load(Ordering::SeqCst)
        ),
        (Some(0), false, None, None, 1)
    );
}

#[test]
fn artifact_empty_output_order() {
    let row = execute(vec![], vec![], 8192);
    assert_eq!((row.stdout_tail, row.stderr_tail), (None, None));
}

#[test]
fn artifact_repeated_stream_order() {
    let row = execute(b"aa".to_vec(), vec![], 1);
    assert_eq!(
        (row.stdout_tail, row.stderr_tail),
        (Some("aa".into()), None)
    );
}

struct ArtifactEntry(Arc<Mutex<ArtifactState>>);
impl wefton_state_ports::filesystem::RenameDestination for ArtifactEntry {}
impl wefton_state_ports::filesystem::OwnedEntry for ArtifactEntry {
    fn identity(&self) -> wefton_state_ports::filesystem::EntryIdentity {
        unreachable!()
    }
    fn write(&mut self, bytes: &[u8], mode: u32) -> Result<(), WeftonError> {
        let mut state = self.0.lock().unwrap();
        state.trace.push(("write".into(), bytes.to_vec(), mode));
        if state.fail_write {
            state.contents = Some(bytes[..bytes.len().saturating_sub(1)].to_vec());
            Err(fixture_error())
        } else {
            state.contents = Some(bytes.to_vec());
            Ok(())
        }
    }
    fn rename(
        &mut self,
        _: &mut dyn wefton_state_ports::filesystem::RenameDestination,
    ) -> Result<(), WeftonError> {
        unreachable!()
    }
    fn remove(self: Box<Self>) -> Result<(), WeftonError> {
        let mut state = self.0.lock().unwrap();
        state.trace.push(("remove".into(), Vec::new(), 0));
        if state.fail_remove {
            Err(fixture_error())
        } else {
            state.contents = None;
            Ok(())
        }
    }
}

struct ArtifactFake(Arc<Mutex<ArtifactState>>);
impl wefton_state_ports::filesystem::FilesystemBoundary for ArtifactFake {
    fn identity(&self) -> wefton_state_ports::filesystem::EntryIdentity {
        unreachable!()
    }
    fn validate_for_launch(&self) -> Result<(), wefton_foundation::core_error::WeftonError> {
        unreachable!()
    }
    fn lease(
        &self,
        _: &std::path::Path,
        _: &wefton_state_ports::filesystem::LeaseOptions,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::PinnedEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!()
    }
    fn stat(
        &self,
        _: &std::path::Path,
    ) -> Result<
        Option<wefton_state_ports::filesystem::EntryIdentity>,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!()
    }
    fn list(
        &self,
        _: &std::path::Path,
    ) -> Result<Vec<std::path::PathBuf>, wefton_foundation::core_error::WeftonError> {
        unreachable!()
    }
    fn read(
        &self,
        _: &std::path::Path,
    ) -> Result<Vec<u8>, wefton_foundation::core_error::WeftonError> {
        unreachable!()
    }
    fn create_file(
        &self,
        path: &std::path::Path,
        bytes: &[u8],
        mode: u32,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::OwnedEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        let mut state = self.0.lock().unwrap();
        state.trace.push((
            path.to_str().unwrap().replace('\\', "/"),
            bytes.to_vec(),
            mode,
        ));
        if state.fail_create {
            Err(fixture_error())
        } else {
            Ok(Box::new(ArtifactEntry(self.0.clone())))
        }
    }
    fn create_directory(
        &self,
        _: &std::path::Path,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::OwnedEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!()
    }
    fn read_link(
        &self,
        _: &std::path::Path,
    ) -> Result<Option<std::path::PathBuf>, wefton_foundation::core_error::WeftonError> {
        unreachable!()
    }
    fn create_symlink(
        &self,
        _: &std::path::Path,
        _: &std::path::Path,
        _: bool,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        unreachable!()
    }
    fn remove_link(
        &self,
        _: &std::path::Path,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        unreachable!()
    }
    fn remove_tree(
        &self,
        _: &std::path::Path,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        unreachable!()
    }
    fn acquire_owned(
        &self,
        _: &std::path::Path,
        _: &wefton_state_ports::filesystem::EntryIdentity,
        _: &str,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::OwnedEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!()
    }
    fn new_child_destination(
        &self,
        _: &std::path::Path,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::RenameDestination>,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!()
    }
    fn close(self: Box<Self>) -> Result<(), wefton_foundation::core_error::WeftonError> {
        unreachable!()
    }
}

fn fixture_executor(
    p: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
    b: std::sync::Arc<dyn wefton_execution_ports::isolation_backend::IsolationBackend>,
    f: std::sync::Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
) -> wefton_review::verify_exec::CheckExecutor {
    wefton_review::verify_exec::check_executor(
        p,
        b,
        f,
        None,
        std::sync::Arc::new(ArtifactFake(Arc::new(Mutex::new(ArtifactState::default())))),
        if cfg!(windows) {
            std::path::PathBuf::from(r"C:\fixture-artifacts")
        } else {
            std::path::PathBuf::from("/fixture-artifacts")
        },
        std::sync::Arc::new(ClockFake),
    )
}

#[test]
fn a_key_printed_by_a_check_is_not_written_to_its_log() {
    let key = ["sk-", "ant-api03-3333333333333333333333333333"].concat();
    let state = Arc::new(Mutex::new(ArtifactState::default()));
    let row = execute_recorded(format!("fail: {key}\n").into_bytes(), state.clone());
    let state = state.lock().unwrap();
    let written: Vec<u8> = state
        .trace
        .iter()
        .flat_map(|entry| entry.1.clone())
        .collect();
    let written = String::from_utf8(written).unwrap();
    assert!(!written.contains(&key), "{written}");
    assert!(written.contains("***"), "{written}");
    assert!(!format!("{:?}", row.stdout_tail).contains(&key));
}
