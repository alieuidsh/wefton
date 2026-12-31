use std::io::Read;
use std::time::Duration;

use wefton_contracts::platform_records::PlatformDeadline;
use wefton_contracts::platform_tree_records::{TreeCloseMode, TreeCloseStatus};
use wefton_foundation::core_error::WeftonError;

use crate::clock::ClockPort;
use crate::process::{ProcessPort, ProcessSpawnRequest, SpawnOutcome};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoundedCleanup {
    VerifiedDead,
    Unconfirmed(String),
}

pub struct PortOutcome {
    pub exit_code: Option<i32>,
    pub signal: Option<String>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub timed_out: bool,
    pub cleanup: BoundedCleanup,
    pub output_error: bool,
    pub stdout_truncated: bool,
    pub wait_failed: bool,
    pub cleanup_pending: bool,
    pub tree: wefton_contracts::platform_tree_records::ProcessTreeIdentity,
}

#[allow(clippy::large_enum_variant)]
pub enum PortResult {
    Completed(PortOutcome),
    Refused(WeftonError),
    Uncertain {
        token: String,
        root_pid: Option<u32>,
    },
}

const PORT_MAX_OUTPUT: usize = 16 << 20;
const PORT_CLEANUP: Duration = Duration::from_secs(1);

struct ElapsedClock;

impl ClockPort for ElapsedClock {
    fn now(&self) -> std::time::SystemTime {
        std::time::SystemTime::UNIX_EPOCH
    }
    fn sleep(&self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }
    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        Err(WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "clock_unconfirmed".into(),
            details: Default::default(),
        })
    }
}

pub type Elapsed = std::sync::Arc<dyn Fn() -> Duration + Send + Sync>;

pub fn new_elapsed() -> Elapsed {
    std::sync::Arc::from(ElapsedClock.elapsed_origin())
}

fn remaining_ms(elapsed: &Elapsed, limit: Duration) -> u64 {
    let left = limit.saturating_sub(elapsed());
    u64::try_from(left.as_nanos().div_ceil(1_000_000)).unwrap_or(u64::MAX)
}

type PortRead = (Vec<u8>, bool, bool);
/// A finished read and the stream it came from.
type PortStream = (PortRead, Box<dyn Read + Send>);

fn read_port_capped<R: Read>(mut reader: R, cap: usize) -> PortRead {
    let mut kept = Vec::new();
    let mut truncated = false;
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => return (kept, false, truncated),
            Ok(n) => {
                let room = cap.saturating_sub(kept.len());
                truncated |= n > room;
                kept.extend_from_slice(&chunk[..n.min(room)]);
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return (kept, true, truncated),
        }
    }
}

struct PortGuard<'a> {
    process: &'a dyn ProcessPort,
    close: wefton_contracts::platform_tree_records::TreeCloseRequest,
    elapsed: Elapsed,
    cleanup_limit: Duration,
    cleanup_budget: Duration,
    armed: bool,
}

fn fallback_close_ms(cleanup_budget: Duration) -> u64 {
    u64::try_from(cleanup_budget.as_millis())
        .unwrap_or(u64::MAX)
        .max(1)
}

impl Drop for PortGuard<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let mut close = self.close.clone();
        close.mode = TreeCloseMode::Cancel;
        if !std::thread::panicking() {
            let limit = self
                .cleanup_limit
                .min((self.elapsed)().saturating_add(self.cleanup_budget));
            close.deadline.remaining_ms = remaining_ms(&self.elapsed, limit);
        }
        let _ = self.process.close_tree(&close);
    }
}

pub fn run_port_bounded_input(
    process: &dyn ProcessPort,
    request: &ProcessSpawnRequest,
    input: Vec<u8>,
) -> PortResult {
    run_port_inner(
        process,
        request,
        Some(input),
        PORT_CLEANUP,
        PORT_MAX_OUTPUT,
        false,
    )
}

pub fn run_port_bounded(process: &dyn ProcessPort, request: &ProcessSpawnRequest) -> PortResult {
    run_port_inner(process, request, None, PORT_CLEANUP, PORT_MAX_OUTPUT, false)
}

pub fn run_port_bounded_verified(
    process: &dyn ProcessPort,
    request: &ProcessSpawnRequest,
    cleanup: Duration,
    max_output: usize,
) -> PortResult {
    run_port_inner(process, request, None, cleanup, max_output, true)
}

enum StreamMsg {
    Data(bool, Vec<u8>),
    End,
    Error,
}

pub fn run_port_streamed(
    process: std::sync::Arc<dyn ProcessPort>,
    request: &ProcessSpawnRequest,
    sink: &mut dyn FnMut(bool, &[u8]),
) -> PortResult {
    use wefton_contracts::platform_tree_records::TreeCloseRequest;
    let handle = match process.spawn_owned(request) {
        SpawnOutcome::Started(handle) => handle,
        SpawnOutcome::Refused(error) => return PortResult::Refused(error),
        SpawnOutcome::Uncertain { token, root_pid } => {
            return PortResult::Uncertain {
                token: token.0,
                root_pid,
            };
        }
    };
    let crate::process::ChildHandle {
        tree,
        stdin,
        stdout,
        stderr,
    } = handle;
    let elapsed: Elapsed = std::sync::Arc::from(ElapsedClock.elapsed_origin());
    let work_limit = Duration::from_millis(request.deadline.remaining_ms);
    let cleanup_limit = work_limit + PORT_CLEANUP;
    let remaining = |limit: Duration, base: &PlatformDeadline| {
        let mut deadline = base.clone();
        deadline.remaining_ms = remaining_ms(&elapsed, limit);
        deadline
    };
    drop(stdin);
    let (send, recv) = std::sync::mpsc::sync_channel::<StreamMsg>(4);
    for (is_stderr, mut stream) in [(false, stdout), (true, stderr)] {
        let send = send.clone();
        std::thread::spawn(move || {
            let mut chunk = [0u8; 8192];
            loop {
                match stream.read(&mut chunk) {
                    Ok(0) => {
                        let _ = send.send(StreamMsg::End);
                        break;
                    }
                    Ok(n) => {
                        if send
                            .send(StreamMsg::Data(is_stderr, chunk[..n].to_vec()))
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        let _ = send.send(StreamMsg::Error);
                        break;
                    }
                }
            }
        });
    }
    drop(send);
    let mut ends = 0usize;
    let mut timed_out = false;
    let mut output_error = false;
    while ends < 2 {
        let left = work_limit.saturating_sub(elapsed());
        if left.is_zero() {
            timed_out = true;
            break;
        }
        match recv.recv_timeout(left) {
            Ok(StreamMsg::Data(is_stderr, bytes)) => sink(is_stderr, &bytes),
            Ok(StreamMsg::End) => ends += 1,
            Ok(StreamMsg::Error) => {
                ends += 1;
                output_error = true;
                break;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                timed_out = true;
                break;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                output_error = true;
                break;
            }
        }
    }
    let close_limit = if output_error && !timed_out {
        elapsed() + PORT_CLEANUP
    } else {
        cleanup_limit
    };
    let mut close = TreeCloseRequest {
        interface_revision: tree.interface_revision.clone(),
        schema_version: tree.schema_version,
        request_id: tree.request_id.clone(),
        scope: tree.scope.clone(),
        reason_code: tree.reason_code.clone(),
        tree: tree.clone(),
        mode: if timed_out || output_error {
            TreeCloseMode::Cancel
        } else {
            TreeCloseMode::Drain
        },
        reason: "bounded port stream".into(),
        deadline: request.deadline.clone(),
        cancel_ref: String::new(),
    };
    let draining = close.mode == TreeCloseMode::Drain;
    let wait_limit = if draining { work_limit } else { close_limit };
    close.deadline = remaining(wait_limit, &request.deadline);
    let operation_deadline = request.deadline.clone();
    let close_elapsed = elapsed.clone();
    let (close_send, close_recv) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut result = process.close_tree(&close);
        let verified = |result: &Result<
            wefton_contracts::platform_tree_records::TreeCloseResult,
            WeftonError,
        >| {
            matches!(
                result,
                Ok(result) if matches!(
                    result.status,
                    TreeCloseStatus::VerifiedDead | TreeCloseStatus::AlreadyGone
                )
            )
        };
        let finished = close_elapsed();
        if draining && finished >= work_limit && !verified(&result) {
            close.mode = TreeCloseMode::Cancel;
            close.deadline = operation_deadline;
            close.deadline.remaining_ms = remaining_ms(&close_elapsed, cleanup_limit);
            result = process.close_tree(&close);
        }
        let _ = close_send.send((finished, result));
    });
    while ends < 2 {
        let left = wait_limit.saturating_sub(elapsed());
        if left.is_zero() {
            break;
        }
        match recv.recv_timeout(left) {
            Ok(StreamMsg::Data(is_stderr, bytes)) if !output_error => sink(is_stderr, &bytes),
            Ok(StreamMsg::Data(..)) => {}
            Ok(StreamMsg::End) => ends += 1,
            Ok(StreamMsg::Error) => {
                ends += 1;
                output_error = true;
            }
            Err(_) => break,
        }
    }
    let left = wait_limit.saturating_sub(elapsed());
    let close_result = close_recv.recv_timeout(left).ok();
    if draining
        && close_result
            .as_ref()
            .is_none_or(|(finished, _)| *finished >= work_limit)
    {
        timed_out = true;
    }
    let (exit_code, signal, cleanup, cleanup_pending) = match close_result.map(|(_, result)| result)
    {
        Some(Ok(result)) => (
            result.exit_code,
            result.signal,
            if matches!(
                result.status,
                TreeCloseStatus::VerifiedDead | TreeCloseStatus::AlreadyGone
            ) {
                BoundedCleanup::VerifiedDead
            } else {
                BoundedCleanup::Unconfirmed(format!("{:?}", result.status))
            },
            false,
        ),
        Some(Err(error)) => (
            None,
            None,
            BoundedCleanup::Unconfirmed(error.message),
            false,
        ),
        None => (
            None,
            None,
            BoundedCleanup::Unconfirmed("close_pending".into()),
            true,
        ),
    };
    PortResult::Completed(PortOutcome {
        exit_code: if timed_out { None } else { exit_code },
        signal,
        stdout: Vec::new(),
        stderr: Vec::new(),
        timed_out,
        cleanup,
        output_error,
        stdout_truncated: false,
        wait_failed: false,
        cleanup_pending,
        tree,
    })
}

#[allow(unused_assignments)]
fn run_port_inner(
    process: &dyn ProcessPort,
    request: &ProcessSpawnRequest,
    input: Option<Vec<u8>>,
    cleanup_budget: Duration,
    max_output: usize,
    require_evidence: bool,
) -> PortResult {
    run_port_inner_with_elapsed(
        process,
        request,
        input,
        cleanup_budget,
        max_output,
        require_evidence,
        new_elapsed(),
    )
}

#[allow(unused_assignments)]
fn run_port_inner_with_elapsed(
    process: &dyn ProcessPort,
    request: &ProcessSpawnRequest,
    input: Option<Vec<u8>>,
    cleanup_budget: Duration,
    max_output: usize,
    require_evidence: bool,
    elapsed: Elapsed,
) -> PortResult {
    use wefton_contracts::platform_tree_records::TreeCloseRequest;
    let work_limit = Duration::from_millis(request.deadline.remaining_ms);
    let cleanup_limit = work_limit + cleanup_budget;
    let remaining = |limit: Duration, base: &PlatformDeadline| {
        let mut deadline = base.clone();
        deadline.remaining_ms = remaining_ms(&elapsed, limit);
        deadline
    };
    let handle = match process.spawn_owned(request) {
        SpawnOutcome::Started(handle) => handle,
        SpawnOutcome::Refused(error) => return PortResult::Refused(error),
        SpawnOutcome::Uncertain { token, root_pid } => {
            return PortResult::Uncertain {
                token: token.0,
                root_pid,
            };
        }
    };
    let crate::process::ChildHandle {
        tree,
        stdin,
        stdout,
        stderr,
    } = handle;
    // Arm cleanup before invoking any fallible external code: the first clock
    // read used to happen here, so a panicking injected clock skipped the
    // cancel entirely. The stored deadline is exactly the cleanup budget, so
    // an unwind still attempts one bounded cancel without trusting the clock.
    // Every later close recomputes a precise deadline from the clock.
    let mut close = TreeCloseRequest {
        interface_revision: tree.interface_revision.clone(),
        schema_version: tree.schema_version,
        request_id: tree.request_id.clone(),
        scope: tree.scope.clone(),
        reason_code: tree.reason_code.clone(),
        tree: tree.clone(),
        mode: TreeCloseMode::Drain,
        reason: "bounded port run".into(),
        deadline: {
            let mut deadline = request.deadline.clone();
            deadline.remaining_ms = fallback_close_ms(cleanup_budget);
            deadline
        },
        cancel_ref: String::new(),
    };
    let mut guard = PortGuard {
        process,
        close: close.clone(),
        elapsed: elapsed.clone(),
        cleanup_limit,
        cleanup_budget,
        armed: true,
    };
    match input {
        Some(bytes) => {
            let mut stdin = stdin;
            std::thread::spawn(move || {
                use std::io::Write;
                let _ = stdin.write_all(&bytes);
            });
        }
        None => drop(stdin),
    }
    // The child's streams carry the port's ownership of its tree, so each
    // reader hands its stream back with the bytes instead of dropping it at
    // end of file: the tree stays owned until the close below has run.
    let (out_send, out_recv) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut stdout = stdout;
        let read = read_port_capped(&mut stdout, max_output);
        let _ = out_send.send((read, stdout));
    });
    let (err_send, err_recv) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut stderr = stderr;
        let read = read_port_capped(&mut stderr, max_output);
        let _ = err_send.send((read, stderr));
    });
    let waited = process.wait_exit(&tree, &remaining(work_limit, &request.deadline));
    let wait_failed = waited.is_err();
    let (mut exit_code, mut signal, mut cleanup) = (
        None,
        None,
        BoundedCleanup::Unconfirmed("close not attempted".into()),
    );
    let mut timed_out = false;
    macro_rules! close_once {
        ($mode:expr, $limit:expr) => {{
            close.mode = $mode;
            close.deadline = remaining($limit, &request.deadline);
            match process.close_tree(&close) {
                Ok(result) => {
                    if result.signal.is_some() {
                        signal = result.signal.clone();
                    }
                    cleanup = if matches!(
                        result.status,
                        TreeCloseStatus::VerifiedDead | TreeCloseStatus::AlreadyGone
                    ) && (!require_evidence
                        || result.tree_id == tree.tree_id
                            && result.scope == tree.scope
                            && result.verified_scopes.contains(&tree.tree_id)
                            && result.unconfirmed_scopes.is_empty())
                    {
                        BoundedCleanup::VerifiedDead
                    } else {
                        BoundedCleanup::Unconfirmed(format!("{:?}", result.status))
                    };
                    Some(result)
                }
                Err(error) => {
                    cleanup = BoundedCleanup::Unconfirmed(error.message);
                    None
                }
            }
        }};
    }
    match waited {
        Ok(Some(exit)) if require_evidence => {
            exit_code = exit.exit_code;
            close_once!(TreeCloseMode::Cancel, cleanup_limit);
        }
        Ok(Some(exit)) => {
            exit_code = exit.exit_code;
            close_once!(TreeCloseMode::Drain, work_limit);
            if cleanup != BoundedCleanup::VerifiedDead {
                close_once!(TreeCloseMode::Cancel, cleanup_limit);
            }
        }
        Ok(None) => {
            timed_out = true;
            close_once!(TreeCloseMode::Cancel, cleanup_limit);
        }
        Err(_) if require_evidence => {
            timed_out = true;
            close_once!(TreeCloseMode::Cancel, cleanup_limit);
        }
        Err(_) => {
            timed_out = true;
            close_once!(TreeCloseMode::Drain, work_limit);
            if cleanup != BoundedCleanup::VerifiedDead {
                close_once!(TreeCloseMode::Cancel, cleanup_limit);
            }
        }
    }
    guard.armed = false;
    finish_port(
        out_recv,
        err_recv,
        &elapsed,
        cleanup_limit,
        exit_code,
        signal,
        timed_out,
        cleanup,
        tree,
        wait_failed,
    )
}

#[allow(clippy::too_many_arguments)]
fn finish_port(
    out_recv: std::sync::mpsc::Receiver<PortStream>,
    err_recv: std::sync::mpsc::Receiver<PortStream>,
    elapsed: &Elapsed,
    cleanup_limit: Duration,
    exit_code: Option<i32>,
    signal: Option<String>,
    mut timed_out: bool,
    mut cleanup: BoundedCleanup,
    tree: wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    wait_failed: bool,
) -> PortResult {
    let collect = |recv: &std::sync::mpsc::Receiver<PortStream>| match recv
        .recv_timeout(cleanup_limit.saturating_sub(elapsed()))
    {
        Ok(((bytes, failed, truncated), _stream)) => (bytes, failed, false, truncated),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => (Vec::new(), false, true, false),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => (Vec::new(), true, false, false),
    };
    let (stdout, out_failed, out_incomplete, stdout_truncated) = collect(&out_recv);
    let (stderr, err_failed, err_incomplete, _) = collect(&err_recv);
    if out_incomplete || err_incomplete {
        timed_out = true;
    }
    let output_error = out_failed || err_failed;
    if output_error && cleanup == BoundedCleanup::VerifiedDead {
        cleanup = BoundedCleanup::Unconfirmed("output_unconfirmed".into());
    }
    PortResult::Completed(PortOutcome {
        exit_code,
        signal,
        stdout,
        stderr,
        timed_out,
        cleanup,
        output_error,
        stdout_truncated,
        wait_failed,
        cleanup_pending: false,
        tree,
    })
}

pub fn run_port_completed(
    process: &dyn ProcessPort,
    request: &ProcessSpawnRequest,
) -> Result<PortOutcome, WeftonError> {
    match run_port_bounded(process, request) {
        PortResult::Completed(outcome) => Ok(outcome),
        PortResult::Refused(error) => Err(error),
        PortResult::Uncertain { token, root_pid } => Err(port_uncertain_error(token, root_pid)),
    }
}

pub fn run_port_or_none(
    process: &dyn ProcessPort,
    request: &ProcessSpawnRequest,
) -> Result<Option<PortOutcome>, WeftonError> {
    match run_port_bounded(process, request) {
        PortResult::Completed(outcome) => Ok(Some(outcome)),
        PortResult::Refused(_) => Ok(None),
        PortResult::Uncertain { token, root_pid } => Err(port_uncertain_error(token, root_pid)),
    }
}

pub fn run_port_or_none_with_elapsed(
    process: &dyn ProcessPort,
    request: &ProcessSpawnRequest,
    elapsed: &Elapsed,
) -> Result<Option<PortOutcome>, WeftonError> {
    match run_port_inner_with_elapsed(
        process,
        request,
        None,
        PORT_CLEANUP,
        PORT_MAX_OUTPUT,
        false,
        elapsed.clone(),
    ) {
        PortResult::Completed(outcome) => Ok(Some(outcome)),
        PortResult::Refused(_) => Ok(None),
        PortResult::Uncertain { token, root_pid } => Err(port_uncertain_error(token, root_pid)),
    }
}

pub fn port_uncertain_error(token: String, root_pid: Option<u32>) -> WeftonError {
    match (SpawnOutcome::Uncertain {
        token: crate::process::SpawnReconcileToken(token),
        root_pid,
    })
    .into_result()
    {
        Err(error) => error,
        Ok(_) => unreachable!("uncertain spawn has no handle"),
    }
}

#[cfg(test)]
mod tests {
    use super::read_port_capped;

    #[test]
    fn capture_distinguishes_exact_cap_from_truncation() {
        assert_eq!(
            read_port_capped(&b"abc"[..], 3),
            (b"abc".to_vec(), false, false)
        );
        assert_eq!(
            read_port_capped(&b"abcd"[..], 3),
            (b"abc".to_vec(), false, true)
        );
    }
}
