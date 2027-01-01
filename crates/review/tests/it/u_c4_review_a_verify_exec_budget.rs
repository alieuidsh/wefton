use crate::harness::{RecordingBackend, RecordingFilesystem, fixture_executor, run_request, tree};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use wefton_contracts::platform_records as pr;
use wefton_contracts::platform_tree_records as tr;
use wefton_execution_ports::process::{ChildExit, ChildHandle, ProcessPort, ProcessSpawnRequest};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_review::verify_exec::run_checks;
type ReaderRendezvous = (Arc<(Mutex<u8>, Condvar)>, u8);

struct Reader {
    data: std::io::Cursor<Vec<u8>>,
    stall: bool,
    fail: bool,
    gate: Arc<(Mutex<bool>, Condvar)>,
    returned: Arc<AtomicUsize>,
    rendezvous: Option<ReaderRendezvous>,
}
impl std::io::Read for Reader {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if self.fail {
            self.fail = false;
            return Err(std::io::Error::other("fixture"));
        }
        if let Some((rendezvous, bit)) = self.rendezvous.take() {
            let (lock, cv) = &*rendezvous;
            let mut active = lock.lock().unwrap();
            *active |= bit;
            cv.notify_all();
            while *active != 3 {
                active = cv.wait(active).unwrap();
            }
        }
        let n = std::io::Read::read(&mut self.data, buffer)?;
        if n != 0 {
            return Ok(n);
        }
        if self.stall {
            let (lock, cv) = &*self.gate;
            let mut closed = lock.lock().unwrap();
            while !*closed {
                closed = cv.wait(closed).unwrap();
            }
            self.returned.fetch_add(1, Ordering::SeqCst);
            self.stall = false;
        }
        Ok(0)
    }
}
struct Process {
    gate: Arc<(Mutex<bool>, Condvar)>,
    returned: Arc<AtomicUsize>,
    closes: AtomicUsize,
    spawns: AtomicUsize,
    requests: Mutex<Vec<ProcessSpawnRequest>>,
    output: Vec<u8>,
    errors: Vec<u8>,
    stalled_stream: u8,
    error: bool,
    stderr_error: bool,
    rendezvous: Option<Arc<(Mutex<u8>, Condvar)>>,
    close_block: Option<Arc<(Mutex<bool>, Condvar)>>,
    close_entered: Arc<(Mutex<bool>, Condvar)>,
    root_exited: bool,
    verified: bool,
    close_mode: Mutex<Option<tr::TreeCloseMode>>,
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
        panic!("unexpected spawn")
    }
    fn spawn(&self, request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        self.spawns.fetch_add(1, Ordering::SeqCst);
        self.requests.lock().unwrap().push(request.clone());
        let reader = |data, stall, fail, bit| {
            Box::new(Reader {
                data: std::io::Cursor::new(data),
                stall,
                fail,
                gate: self.gate.clone(),
                returned: self.returned.clone(),
                rendezvous: self.rendezvous.as_ref().map(|gate| (gate.clone(), bit)),
            })
        };
        Ok(ChildHandle {
            tree: tree(),
            stdin: Box::new(std::io::sink()),
            stdout: reader(self.output.clone(), self.stalled_stream == 1, self.error, 1),
            stderr: reader(
                self.errors.clone(),
                self.stalled_stream == 2,
                self.stderr_error,
                2,
            ),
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
        panic!("unexpected activity")
    }
    fn close_tree(
        &self,
        request: &tr::TreeCloseRequest,
    ) -> Result<tr::TreeCloseResult, WeftonError> {
        self.closes.fetch_add(1, Ordering::SeqCst);
        *self.close_mode.lock().unwrap() = Some(request.mode.clone());
        if let Some(rendezvous) = &self.rendezvous {
            let (lock, cv) = &**rendezvous;
            *lock.lock().unwrap() = 3;
            cv.notify_all();
        }
        let (entered, entered_cv) = &*self.close_entered;
        *entered.lock().unwrap() = true;
        entered_cv.notify_all();
        if request.mode == tr::TreeCloseMode::Drain
            && let Some(block) = &self.close_block
        {
            let (lock, cv) = &**block;
            let mut released = lock.lock().unwrap();
            while !*released {
                released = cv.wait(released).unwrap();
            }
        }
        let (lock, cv) = &*self.gate;
        *lock.lock().unwrap() = true;
        cv.notify_all();
        Ok(tr::TreeCloseResult {
            interface_revision: String::new(),
            schema_version: 0,
            request_id: String::new(),
            scope: request.scope.clone(),
            reason_code: String::new(),
            status: if self.verified {
                tr::TreeCloseStatus::VerifiedDead
            } else {
                tr::TreeCloseStatus::CleanupUnconfirmed
            },
            tree_id: String::new(),
            verified_scopes: vec![],
            unconfirmed_scopes: vec![],
            exit_code: if self.root_exited { Some(0) } else { None },
            signal: None,
            pending_operation_id: None,
        })
    }
}
fn process(stalled_stream: u8, error: bool, output: Vec<u8>, errors: Vec<u8>) -> Arc<Process> {
    Arc::new(Process {
        gate: Arc::new((Mutex::new(false), Condvar::new())),
        returned: Arc::new(AtomicUsize::new(0)),
        closes: AtomicUsize::new(0),
        spawns: AtomicUsize::new(0),
        requests: Mutex::new(Vec::new()),
        output,
        errors,
        stalled_stream,
        error,
        stderr_error: false,
        rendezvous: None,
        close_block: None,
        close_entered: Arc::new((Mutex::new(false), Condvar::new())),
        root_exited: stalled_stream != 1,
        verified: true,
        close_mode: Mutex::new(None),
    })
}
fn execute(
    p: Arc<Process>,
    timeout: u64,
) -> Result<Vec<wefton_review::verify_exec::CheckRunEvidence>, WeftonError> {
    let executor = fixture_executor(
        p,
        Arc::new(RecordingBackend::default()),
        Arc::new(RecordingFilesystem::default()),
    );
    let mut request = run_request();
    request.commands.truncate(1);
    request.timeout_ms = timeout;
    run_checks(&executor, &request)
}
fn paired_stalled_stdout(
    timeout: u64,
) -> (
    Arc<Process>,
    Vec<wefton_review::verify_exec::CheckRunEvidence>,
    Arc<Process>,
    Vec<wefton_review::verify_exec::CheckRunEvidence>,
) {
    let mut short = process(1, false, vec![], vec![]);
    let mut long = process(1, false, vec![], vec![]);
    Arc::get_mut(&mut short).unwrap().root_exited = true;
    Arc::get_mut(&mut long).unwrap().root_exited = true;
    Arc::get_mut(&mut long).unwrap().gate = short.gate.clone();
    let long_process = long.clone();
    let long_run = std::thread::spawn(move || execute(long_process, 60000));
    let short_rows = execute(short.clone(), timeout).unwrap_or_else(|e| panic!("{}", e.message));
    let long_rows = long_run
        .join()
        .unwrap()
        .unwrap_or_else(|e| panic!("{}", e.message));
    (short, short_rows, long, long_rows)
}

#[test]
fn stalled_stdout_times_out_and_closes() {
    let (short, short_rows, long, long_rows) = paired_stalled_stdout(1);
    assert!(short_rows[0].timed_out, "short budget timed out");
    assert_eq!(short_rows[0].exit_code, None);
    assert_eq!(
        *short.close_mode.lock().unwrap(),
        Some(tr::TreeCloseMode::Cancel)
    );
    assert_eq!(short.closes.load(Ordering::SeqCst), 1);
    assert_eq!(short.returned.load(Ordering::SeqCst), 1);
    assert!(!long_rows[0].timed_out, "long budget completed");
    assert_eq!(long_rows[0].exit_code, Some(0));
    assert_eq!(long.closes.load(Ordering::SeqCst), 1);
}

#[test]
fn stalled_stdout_long_timeout_control() {
    let (short, short_rows, long, long_rows) = paired_stalled_stdout(1);
    assert!(short_rows[0].timed_out, "short budget timed out");
    assert_eq!(short.closes.load(Ordering::SeqCst), 1);
    assert!(!long_rows[0].timed_out, "long budget completed");
    assert_eq!(long_rows[0].exit_code, Some(0));
    assert_eq!(
        *long.close_mode.lock().unwrap(),
        Some(tr::TreeCloseMode::Drain)
    );
    assert_eq!(long.closes.load(Ordering::SeqCst), 1);
}
#[test]
fn stalled_stderr_preserves_stdout() {
    let p = process(2, false, b"hello".to_vec(), vec![]);
    assert!(p.root_exited, "root has already exited");
    let rows = execute(p.clone(), 1).unwrap_or_else(|e| panic!("{}", e.message));
    assert!(rows[0].timed_out, "expected timeout");
    assert_eq!(rows[0].stdout_tail.as_deref(), Some("hello"));
    assert_eq!(p.closes.load(Ordering::SeqCst), 1);
    assert_eq!(p.returned.load(Ordering::SeqCst), 1);
}
#[test]
fn unstalled_stderr_preserves_stdout_control() {
    let p = process(0, false, b"hello".to_vec(), vec![]);
    let rows = execute(p.clone(), 60000).unwrap_or_else(|e| panic!("{}", e.message));
    assert_eq!(rows[0].stdout_tail.as_deref(), Some("hello"));
    assert_eq!(rows[0].exit_code, Some(0));
    assert!(!rows[0].timed_out, "expected normal exit");
    assert_eq!(p.spawns.load(Ordering::SeqCst), 1);
    assert_eq!(p.closes.load(Ordering::SeqCst), 1);
}

#[test]
fn both_streams_larger_than_pipe_buffer_are_captured() {
    let mut p = process(0, false, vec![b'a'; 131072], vec![b'b'; 131072]);
    Arc::get_mut(&mut p).unwrap().rendezvous = Some(Arc::new((Mutex::new(0), Condvar::new())));
    let rows = execute(p.clone(), 60000).unwrap_or_else(|e| panic!("{}", e.message));
    assert!(
        rows[0].stdout_tail.as_deref() == Some("a".repeat(131072).as_str()),
        "stdout bytes"
    );
    assert!(
        rows[0].stderr_tail.as_deref() == Some("b".repeat(131072).as_str()),
        "stderr bytes"
    );
    assert_eq!(p.closes.load(Ordering::SeqCst), 1);
    assert!(!rows[0].timed_out, "expected normal exit");
}
#[test]
fn reader_error_closes_tree() {
    let p = process(0, true, vec![], vec![]);
    match execute(p.clone(), 60000) {
        Err(e) => {
            assert_eq!(e.code, ErrorCode::IoError);
            assert_eq!(e.message, "verification output read failed");
            assert!(e.details.is_empty(), "reader error has no details");
        }
        Ok(_) => panic!("expected reader error"),
    }
    assert_eq!(p.closes.load(Ordering::SeqCst), 1);
}
#[test]
fn reader_error_unblocks_other_stream() {
    let p = process(2, true, vec![], vec![]);
    let error = match execute(p.clone(), 60000) {
        Err(error) => error,
        Ok(_) => panic!("expected reader error"),
    };
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(error.message, "verification output read failed");
    assert!(error.details.is_empty());
    assert_eq!(p.closes.load(Ordering::SeqCst), 1);
    assert_eq!(p.returned.load(Ordering::SeqCst), 1);
    assert_eq!(
        *p.close_mode.lock().unwrap(),
        Some(tr::TreeCloseMode::Cancel)
    );
}

#[test]
fn stderr_reader_error_closes_tree() {
    let mut p = process(0, false, vec![], vec![]);
    Arc::get_mut(&mut p).unwrap().stderr_error = true;
    let error = match execute(p.clone(), 60000) {
        Err(error) => error,
        Ok(_) => panic!("expected reader error"),
    };
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(error.message, "verification output read failed");
    assert!(error.details.is_empty());
    assert_eq!(p.closes.load(Ordering::SeqCst), 1);
    assert_eq!(
        *p.close_mode.lock().unwrap(),
        Some(tr::TreeCloseMode::Cancel)
    );
}

#[test]
fn empty_stderr_reaches_eof() {
    let p = process(0, false, vec![], vec![]);
    let rows = execute(p.clone(), 60000).unwrap_or_else(|e| panic!("{}", e.message));
    assert_eq!(rows[0].exit_code, Some(0));
    assert_eq!(rows[0].stderr_tail, None);
    assert!(!rows[0].timed_out);
    assert_eq!(p.closes.load(Ordering::SeqCst), 1);
}

#[test]
fn normal_exit_is_preserved() {
    let p = process(0, false, vec![], vec![]);
    let rows = execute(p.clone(), 60000).unwrap_or_else(|e| panic!("{}", e.message));
    assert_eq!(rows[0].exit_code, Some(0));
    assert!(!rows[0].timed_out, "expected normal exit");
    assert_eq!(rows[0].stdout_tail, None);
    assert_eq!(rows[0].stderr_tail, None);
    assert_eq!(
        *p.close_mode.lock().unwrap(),
        Some(tr::TreeCloseMode::Drain)
    );
    assert_eq!(p.closes.load(Ordering::SeqCst), 1);
}
#[test]
fn max_timeout_is_refused() {
    let p = process(0, false, vec![], vec![]);
    match execute(p.clone(), u64::MAX) {
        Err(e) => {
            assert_eq!(e.code, ErrorCode::InvalidInput);
            assert_eq!(e.message, "timeoutMs is too large");
        }
        Ok(_) => panic!("expected refusal"),
    }
    assert_eq!(p.closes.load(Ordering::SeqCst), 0);
}

#[test]
fn maximum_timeout_boundary_is_refused() {
    let p = process(0, false, vec![], vec![]);
    let error = match execute(p.clone(), u64::MAX) {
        Err(error) => error,
        Ok(_) => panic!("expected refusal"),
    };
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "timeoutMs is too large");
    assert_eq!(p.closes.load(Ordering::SeqCst), 0);
}

#[test]
fn zero_timeout_is_refused() {
    let p = process(0, false, vec![], vec![]);
    match execute(p.clone(), 0) {
        Err(e) => {
            assert_eq!(e.code, ErrorCode::InvalidInput);
            assert_eq!(e.message, "timeoutMs must be a positive integer");
        }
        Ok(_) => panic!("expected refusal"),
    }
    assert_eq!(p.closes.load(Ordering::SeqCst), 0);
}

#[test]
fn zero_timeout_boundary_is_invalid() {
    let p = process(0, false, vec![], vec![]);
    let error = match execute(p.clone(), 0) {
        Err(error) => error,
        Ok(_) => panic!("expected refusal"),
    };
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "timeoutMs must be a positive integer");
    assert_eq!(p.closes.load(Ordering::SeqCst), 0);
}

#[test]
fn unconfirmed_close_is_refused() {
    let mut p = process(0, false, vec![], vec![]);
    Arc::get_mut(&mut p).unwrap().verified = false;
    match execute(p.clone(), 60000) {
        Err(e) => {
            assert_eq!(e.code, ErrorCode::IoError);
            assert_eq!(e.message, "verification cleanup unconfirmed");
            assert!(e.details.is_empty(), "no additional error details");
        }
        Ok(_) => panic!("expected cleanup refusal"),
    }
    assert_eq!(p.closes.load(Ordering::SeqCst), 1);
}
#[test]
fn output_evidence_scrubs_credential_shapes() {
    let p = process(
        0,
        false,
        b"AIzaSyB0123456789abcd".to_vec(),
        b"xai-0123456789abcdef".to_vec(),
    );
    let rows = execute(p, 60000).unwrap_or_else(|e| panic!("{}", e.message));
    assert_eq!(rows[0].stdout_tail.as_deref(), Some("***"));
    assert_eq!(rows[0].stderr_tail.as_deref(), Some("***"));
    assert_eq!(rows[0].exit_code, Some(0));
}
#[test]
fn one_below_max_timeout_is_valid() {
    let p = process(0, false, vec![], vec![]);
    let rows = execute(p.clone(), u64::MAX - 1).unwrap_or_else(|e| panic!("{}", e.message));
    assert_eq!(rows[0].exit_code, Some(0));
    assert!(!rows[0].timed_out, "expected normal exit");
    assert_eq!(p.closes.load(Ordering::SeqCst), 1);
}
#[test]
fn code_execution_argv_is_refused_before_spawn() {
    let p = process(0, false, vec![], vec![]);
    let executor = fixture_executor(
        p.clone(),
        Arc::new(RecordingBackend::default()),
        Arc::new(RecordingFilesystem::default()),
    );
    let mut request = run_request();
    request.commands.truncate(1);
    request.timeout_ms = 60000;
    request.commands[0].argv[1] = "--eval".into();
    match run_checks(&executor, &request) {
        Err(e) => {
            assert_eq!(e.code, ErrorCode::InvalidInput);
            assert_eq!(e.message, "argv contains a code-execution flag");
            assert!(e.details.is_empty(), "no additional error details");
        }
        Ok(_) => panic!("expected argv refusal"),
    }
    assert_eq!(p.closes.load(Ordering::SeqCst), 0);
    assert_eq!(p.spawns.load(Ordering::SeqCst), 0);
}

#[test]
fn two_ms_stalled_stdout_times_out() {
    let (short, short_rows, long, long_rows) = paired_stalled_stdout(2);
    assert!(short_rows[0].timed_out, "short budget timed out");
    assert_eq!(short_rows[0].exit_code, None);
    assert_eq!(short.closes.load(Ordering::SeqCst), 1);
    assert_eq!(short.returned.load(Ordering::SeqCst), 1);
    assert!(!long_rows[0].timed_out, "long budget completed");
    assert_eq!(long_rows[0].exit_code, Some(0));
    assert_eq!(long.closes.load(Ordering::SeqCst), 1);
}

#[test]
fn stream_and_output_edge_values_are_preserved() {
    let cases: &[(&[u8], Option<&str>)] = &[
        (b"", None),
        (b"   ", Some("   ")),
        (b"missing-id", Some("missing-id")),
        (b"-1", Some("-1")),
        (&[0xff], Some("\u{fffd}")),
        ("é".as_bytes(), Some("é")),
        (b"duplicate duplicate", Some("duplicate duplicate")),
    ];
    for &(bytes, expected) in cases {
        let p = process(0, false, bytes.to_vec(), bytes.to_vec());
        let rows = execute(p.clone(), 60000).unwrap_or_else(|e| panic!("{}", e.message));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].stdout_tail.as_deref(), expected);
        assert_eq!(rows[0].stderr_tail.as_deref(), expected);
        assert_eq!(rows[0].exit_code, Some(0));
        assert!(!rows[0].timed_out);
        assert_eq!(p.closes.load(Ordering::SeqCst), 1);
    }
}

#[test]
fn argv_edge_values_have_exact_results() {
    let mut cases: Vec<(Vec<String>, bool)> = vec![
        (vec![], false),
        (vec!["node".into(), "".into()], false),
        (vec!["node".into(), "   ".into()], true),
        (vec!["node".into(), "missing-id".into()], true),
        (vec!["node".into(), "-1".into()], true),
        (vec!["node".into(), "\0".into()], false),
        (vec!["node".into(), "é".into()], true),
    ];
    for len in [19, 20, 21] {
        let mut argv = vec!["node".to_string()];
        argv.extend((1..len).map(|_| "arg".to_string()));
        cases.push((argv, true));
    }
    for (argv, valid) in cases {
        let p = process(0, false, vec![], vec![]);
        let executor = fixture_executor(
            p.clone(),
            Arc::new(RecordingBackend::default()),
            Arc::new(RecordingFilesystem::default()),
        );
        let mut request = run_request();
        request.commands.truncate(1);
        request.timeout_ms = 60000;
        request.commands[0].argv = argv.clone();
        match run_checks(&executor, &request) {
            Ok(rows) if valid => {
                assert_eq!(rows.len(), 1);
                assert!(rows[0].argv == argv, "argv of the recorded spawn");
                assert_eq!(rows[0].exit_code, Some(0));
                assert_eq!(p.closes.load(Ordering::SeqCst), 1);
            }
            Err(error) if !valid => {
                assert_eq!(error.code, ErrorCode::InvalidInput);
                assert_eq!(error.message, "argv must be a non-empty array of strings");
                assert_eq!(p.closes.load(Ordering::SeqCst), 0);
            }
            _ => panic!("unexpected argv result"),
        }
    }
}

#[test]
fn valid_argv_is_run_by_unit_fake() {
    let p = process(0, false, vec![], vec![]);
    let rows = execute(p.clone(), 60000).unwrap_or_else(|e| panic!("{}", e.message));
    assert_eq!(rows.len(), 1);
    assert!(
        rows[0].argv == vec!["node".to_string(), "one".to_string()],
        "argv of the recorded spawn"
    );
    assert_eq!(rows[0].exit_code, Some(0));
    assert_eq!(p.spawns.load(Ordering::SeqCst), 1);
    let requests = p.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    let spawn = &requests[0];
    assert_eq!(spawn.command, "node");
    assert!(
        spawn.argv == vec!["one".to_string()],
        "argv forwarded to the ProcessPort spawn"
    );
    assert_eq!(p.closes.load(Ordering::SeqCst), 1);
}

#[test]
fn unknown_argv_is_refused_by_unit_fake() {
    let p = process(0, false, vec![], vec![]);
    let executor = fixture_executor(
        p.clone(),
        Arc::new(RecordingBackend::default()),
        Arc::new(RecordingFilesystem::default()),
    );
    let mut request = run_request();
    request.commands.truncate(1);
    request.timeout_ms = 60000;
    request.commands[0].argv[0] = "git".into();
    let error = match run_checks(&executor, &request) {
        Err(error) => error,
        Ok(_) => panic!("expected unknown executable refusal"),
    };
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert!(error.message.contains("`git`"), "{}", error.message);
    assert!(error.message.contains("not supported"), "{}", error.message);
    assert_eq!(
        error.details.get("name"),
        Some(&JsonValue::String("first".into()))
    );
    assert_eq!(
        error.details.get("executable"),
        Some(&JsonValue::String("git".into()))
    );
    assert_eq!(p.spawns.load(Ordering::SeqCst), 0);
    assert_eq!(p.closes.load(Ordering::SeqCst), 0);
}

#[test]
fn close_completion_after_budget_is_timed_out() {
    let mut p = process(0, false, vec![], vec![]);
    let block = Arc::new((Mutex::new(false), Condvar::new()));
    Arc::get_mut(&mut p).unwrap().close_block = Some(block.clone());
    let child = p.clone();
    let run = std::thread::spawn(move || execute(child, 1000));
    let (entered, entered_cv) = &*p.close_entered;
    let mut started = entered.lock().unwrap();
    while !*started {
        started = entered_cv.wait(started).unwrap();
    }
    drop(started);
    let rows = run
        .join()
        .unwrap()
        .unwrap_or_else(|e| panic!("{}", e.message));
    let (lock, cv) = &*block;
    *lock.lock().unwrap() = true;
    cv.notify_all();
    assert!(rows[0].timed_out, "expected timeout");
    assert!(rows[0].infra_error, "pending close must be visible");
    assert_eq!(rows[0].exit_code, None);
    assert_eq!(p.closes.load(Ordering::SeqCst), 1);
    assert_eq!(
        *p.close_mode.lock().unwrap(),
        Some(tr::TreeCloseMode::Drain)
    );
}
