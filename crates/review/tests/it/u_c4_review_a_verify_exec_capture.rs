use crate::harness::{RecordingBackend, RecordingFilesystem, fixture_executor, run_request, tree};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use wefton_contracts::platform_records as pr;
use wefton_contracts::platform_tree_records as tr;
use wefton_execution_ports::process::{ChildExit, ChildHandle, ProcessPort, ProcessSpawnRequest};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_review::verify_exec::{check_output_cap_bytes, run_checks};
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

const MARKER: &str = "\n[OUTPUT TRUNCATED]\n";

#[test]
fn capture_default_cap() {
    assert_eq!(check_output_cap_bytes(), 1_048_576);
}

#[test]
fn capture_empty_output() {
    let row = execute(vec![], vec![], 8192);
    assert_eq!(
        (row.output_truncated, row.stdout_tail, row.stderr_tail),
        (false, None, None)
    );
}

#[test]
fn capture_exact_cap() {
    let cap = check_output_cap_bytes();
    let row = execute(vec![b'x'; cap], vec![], 8192);
    assert_eq!(
        (row.output_truncated, row.stdout_tail, row.stderr_tail),
        (false, Some("x".repeat(cap)), None)
    );
}

#[test]
fn capture_one_excess() {
    let cap = check_output_cap_bytes();
    let row = execute(vec![b'x'; cap + 1], vec![], 8192);
    let expected = "x".repeat(cap / 2) + MARKER + &"x".repeat(cap / 2);
    assert_eq!(
        (row.output_truncated, row.stdout_tail, row.stderr_tail),
        (true, Some(expected), None)
    );
}

#[test]
fn capture_chunk_independence() {
    let cap = check_output_cap_bytes();
    let a = execute(vec![b'x'; cap + 1], vec![], 4096);
    let b = execute(vec![b'x'; cap + 1], vec![], 8192);
    let expected = "x".repeat(cap / 2) + MARKER + &"x".repeat(cap / 2);
    assert_eq!(
        b.stdout_tail.as_deref(),
        Some(expected.as_str()),
        "capture_one_excess"
    );
    assert!(b.output_truncated);
    assert_eq!(b.stderr_tail, None);
    assert_eq!((b.exit_code, b.infra_error), (Some(0), false));
    assert_eq!(
        b.log_sha256, "2b34d862c3935edc164c59617f4ad54cd98d17f4d3116d9ab1b9b0476e238385",
        "artifact_excess_cap_hash"
    );
    assert_eq!(a.log_sha256, b.log_sha256);
    assert_eq!(
        (a.output_truncated, a.stdout_tail, a.stderr_tail),
        (b.output_truncated, b.stdout_tail, b.stderr_tail)
    );
}

#[test]
fn capture_stderr_excess() {
    let cap = check_output_cap_bytes();
    let row = execute(vec![b'x'; cap], b"e".to_vec(), 8192);
    let expected = "x".repeat(cap / 2) + MARKER + &"x".repeat(cap / 2 - 1);
    assert_eq!(
        (row.output_truncated, row.stdout_tail, row.stderr_tail),
        (true, Some(expected), Some("e".into()))
    );
}

#[test]
fn capture_source_marker() {
    let row = execute(MARKER.as_bytes().to_vec(), vec![], 8192);
    assert_eq!(
        (row.output_truncated, row.stdout_tail, row.stderr_tail),
        (false, Some(MARKER.into()), None)
    );
}

#[test]
fn capture_far_above() {
    let cap = check_output_cap_bytes();
    let bytes = [vec![b'a'; cap / 2], vec![b'b'; cap], vec![b'z'; cap / 2]].concat();
    let row = execute(bytes, vec![], 8192);
    let expected = "a".repeat(cap / 2) + MARKER + &"z".repeat(cap / 2);
    assert_eq!(
        (row.output_truncated, row.stdout_tail, row.stderr_tail),
        (true, Some(expected), None)
    );
}

#[test]
fn capture_stderr_only() {
    let cap = check_output_cap_bytes();
    let row = execute(vec![], vec![b'e'; cap + 1], 8192);
    assert_eq!(
        (row.output_truncated, row.stdout_tail, row.stderr_tail),
        (true, Some(MARKER.into()), Some("e".repeat(cap)))
    );
}

#[test]
fn capture_utf8_regions() {
    let cap = check_output_cap_bytes();
    let mut bytes = vec![b'a'; cap / 2 - 1];
    bytes.push(0xc3);
    bytes.extend_from_slice(b"qq");
    bytes.push(0xa9);
    bytes.extend_from_slice(&vec![b'b'; cap / 2 - 1]);
    let row = execute(bytes, vec![], 8192);
    let expected = "a".repeat(cap / 2 - 1) + "�" + MARKER + "�" + &"b".repeat(cap / 2 - 1);
    assert_eq!(
        (row.output_truncated, row.stdout_tail, row.stderr_tail),
        (true, Some(expected), None)
    );
    let below = execute(vec![0xc3, 0xa9], vec![], 8192);
    assert_eq!(
        (below.output_truncated, below.stdout_tail, below.stderr_tail),
        (false, Some("é".into()), None)
    );
}

#[test]
fn capture_scrubs_credential_shape() {
    let secret = b"AIzaSyB0123456789abcd";
    let below = execute(secret.to_vec(), vec![], 8192);
    assert_eq!(
        (below.output_truncated, below.stdout_tail, below.stderr_tail),
        (false, Some("***".into()), None)
    );
    let cap = check_output_cap_bytes();
    let mut bytes = secret.to_vec();
    bytes.push(b' ');
    bytes.extend_from_slice(&vec![b'x'; cap]);
    let row = execute(bytes, vec![], 8192);
    let expected = "*** ".to_string()
        + &"x".repeat(cap / 2 - secret.len() - 1)
        + MARKER
        + &"x".repeat(cap / 2);
    assert_eq!(
        (row.output_truncated, row.stdout_tail, row.stderr_tail),
        (true, Some(expected), None)
    );
}

#[test]
fn capture_whitespace_preserved() {
    let row = execute(b" \t\n ".to_vec(), vec![], 8192);
    assert_eq!(
        (row.output_truncated, row.stdout_tail, row.stderr_tail),
        (false, Some(" \t\n ".into()), None)
    );
}

#[test]
fn capture_non_ascii_preserved() {
    let row = execute("é雪".as_bytes().to_vec(), vec![], 8192);
    assert_eq!(
        (row.output_truncated, row.stdout_tail, row.stderr_tail),
        (false, Some("é雪".into()), None)
    );
}

#[test]
fn capture_reader_error() {
    let process = Arc::new(Process {
        stdout: vec![b'x'; check_output_cap_bytes() + 1],
        stderr: vec![],
        chunk: 8192,
        fail_at_end: true,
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
    match run_checks(&executor, &request) {
        Err(e) => {
            assert_eq!(e.code, ErrorCode::IoError);
            assert_eq!(e.message, "verification output read failed");
            assert!(e.details.is_empty(), "reader error has no details");
        }
        Ok(_) => panic!("expected reader error"),
    }
    assert_eq!(process.closes.load(Ordering::SeqCst), 1);
}
