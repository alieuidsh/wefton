use std::io::{Cursor, Read};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use wefton_contracts::activity_event::ProcessActivitySample;
use wefton_contracts::platform_records::{PlatformDeadline, PlatformScope};
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism, TreeCloseMode, TreeCloseRequest,
    TreeCloseResult, TreeCloseStatus, TreeLivenessRequest, TreeLivenessResult,
};
use wefton_execution_ports::process::{ChildExit, ChildHandle, ProcessPort, ProcessSpawnRequest};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_setup::front::{
    PackageContext, PackageContextStatus, SetupExitCode, detect_package_context_with_elapsed,
    setup_exit_status, ui_front_supported,
};

const PACKAGED: &str = "\u{feff}{\"status\":\"packaged\",\"pid\":123}";

struct Spawn {
    command: String,
    last_arg: String,
    remaining_ms: u64,
}

struct Gate {
    open: Mutex<bool>,
    changed: Condvar,
}

impl Gate {
    fn closed() -> Arc<Gate> {
        Arc::new(Gate {
            open: Mutex::new(false),
            changed: Condvar::new(),
        })
    }

    fn is_open(&self) -> bool {
        *self.open.lock().expect("gate lock")
    }

    fn release(&self) {
        *self.open.lock().expect("gate lock") = true;
        self.changed.notify_all();
    }
}

struct GateReader(Arc<Gate>);

impl Read for GateReader {
    fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
        let gate = &self.0;
        let guard = gate.open.lock().expect("gate lock");
        let _guard = gate
            .changed
            .wait_while(guard, |open| !*open)
            .expect("gate wait");
        Ok(0)
    }
}

struct Fake {
    spawn_fails: bool,
    stdout: Vec<u8>,
    exit_code: Option<i32>,
    expired: bool,
    root_hangs: bool,
    clock: Option<Arc<AtomicU64>>,
    /// Virtual milliseconds charged to the manual clock inside spawn, so a
    /// test can model launch cost separately from the work wait.
    spawn_charge_ms: u64,
    stdout_gate: Option<Arc<Gate>>,
    stderr_gate: Option<Arc<Gate>>,
    spawns: Mutex<Vec<Spawn>>,
    waits: Mutex<Vec<PlatformDeadline>>,
    closes: Mutex<Vec<&'static str>>,
    close_deadlines: Mutex<Vec<PlatformDeadline>>,
    blocked_at_close: Mutex<Vec<bool>>,
}

impl Fake {
    fn answering(stdout: &str) -> Self {
        Fake {
            spawn_fails: false,
            stdout: stdout.as_bytes().to_vec(),
            exit_code: Some(0),
            expired: false,
            root_hangs: false,
            clock: None,
            spawn_charge_ms: 0,
            stdout_gate: None,
            stderr_gate: None,
            spawns: Mutex::new(Vec::new()),
            waits: Mutex::new(Vec::new()),
            closes: Mutex::new(Vec::new()),
            close_deadlines: Mutex::new(Vec::new()),
            blocked_at_close: Mutex::new(Vec::new()),
        }
    }

    fn failing_spawn() -> Self {
        let mut fake = Fake::answering("");
        fake.spawn_fails = true;
        fake
    }

    fn exiting(mut self, code: Option<i32>) -> Self {
        self.exit_code = code;
        self
    }

    fn expiring(mut self) -> Self {
        self.expired = true;
        self.exit_code = None;
        self
    }

    fn hanging() -> Self {
        let mut fake = Fake::answering("");
        fake.root_hangs = true;
        fake.stdout_gate = Some(Gate::closed());
        fake
    }

    fn with_open_stderr(stdout: &str) -> Self {
        let mut fake = Fake::answering(stdout);
        fake.stderr_gate = Some(Gate::closed());
        fake
    }

    fn spawn_count(&self) -> usize {
        self.spawns.lock().expect("spawns lock").len()
    }

    fn wait_deadlines(&self) -> Vec<PlatformDeadline> {
        self.waits.lock().expect("waits lock").clone()
    }

    fn close_modes(&self) -> Vec<&'static str> {
        self.closes.lock().expect("closes lock").clone()
    }

    fn close_deadlines(&self) -> Vec<PlatformDeadline> {
        self.close_deadlines
            .lock()
            .expect("close deadlines lock")
            .clone()
    }

    fn blocked_at_close(&self) -> Vec<bool> {
        self.blocked_at_close.lock().expect("blocked lock").clone()
    }
}

fn fake_error(code: ErrorCode, message: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.to_string(),
        details: std::collections::BTreeMap::new(),
    }
}

fn fixture_scope() -> PlatformScope {
    PlatformScope {
        os: "win32".to_string(),
        user_identity: "fixture-user".to_string(),
        data_dir_identity: "fixture-data".to_string(),
        project_id: None,
    }
}

pub(super) fn fixture_tree() -> ProcessTreeIdentity {
    ProcessTreeIdentity {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "fixture-request".to_string(),
        scope: fixture_scope(),
        reason_code: "fixture".to_string(),
        tree_id: "tree-1".to_string(),
        work_identity_ref: "work-1".to_string(),
        owner_epoch: 1,
        boot_identity: "boot-1".to_string(),
        root_pid: 4242,
        root_start_identity: "start-1".to_string(),
        supervision_ref: "supervision-1".to_string(),
        supervision_mechanism: SupervisionMechanism::Job,
        assignment_status: AssignmentStatus::Verified,
        mechanism_evidence_ref: "evidence-1".to_string(),
        lifecycle_claim_ref: "claim-1".to_string(),
        backend_invocation_id: "invocation-1".to_string(),
        launch_version_ref: "launch-1".to_string(),
        created_at: std::time::SystemTime::UNIX_EPOCH,
        last_verified_at: std::time::SystemTime::UNIX_EPOCH,
    }
}

impl ProcessPort for Fake {
    fn spawn(&self, request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        let record = Spawn {
            command: request.command.clone(),
            last_arg: request.argv.last().cloned().unwrap_or_default(),
            remaining_ms: request.deadline.remaining_ms,
        };
        self.spawns.lock().expect("spawns lock").push(record);
        if self.spawn_fails {
            return Err(fake_error(ErrorCode::IoError, "unavailable"));
        }
        if let Some(clock) = &self.clock {
            clock.fetch_add(self.spawn_charge_ms, Ordering::SeqCst);
        }
        let stdout: Box<dyn Read + Send> = match &self.stdout_gate {
            Some(gate) => Box::new(GateReader(Arc::clone(gate))),
            None => Box::new(Cursor::new(self.stdout.clone())),
        };
        let stderr: Box<dyn Read + Send> = match &self.stderr_gate {
            Some(gate) => Box::new(GateReader(Arc::clone(gate))),
            None => Box::new(std::io::empty()),
        };
        Ok(ChildHandle {
            tree: fixture_tree(),
            stdin: Box::new(std::io::sink()),
            stdout,
            stderr,
        })
    }

    fn wait_exit(
        &self,
        _tree: &ProcessTreeIdentity,
        deadline: &PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        self.waits
            .lock()
            .expect("waits lock")
            .push(deadline.clone());
        if self.root_hangs {
            if let Some(clock) = &self.clock {
                clock.fetch_add(deadline.remaining_ms, Ordering::SeqCst);
            }
            return Ok(None);
        }
        Ok(Some(ChildExit {
            exit_code: self.exit_code,
            signal: None,
        }))
    }

    fn spawn_detached(
        &self,
        _request: &ProcessSpawnRequest,
    ) -> Result<ProcessTreeIdentity, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "detached spawn is not used by the package query",
        ))
    }

    fn check_fresh_identity(
        &self,
        _request: &TreeLivenessRequest,
    ) -> Result<TreeLivenessResult, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "identity check is not used by the package query",
        ))
    }

    fn sample_activity(
        &self,
        _tree: &ProcessTreeIdentity,
    ) -> Result<ProcessActivitySample, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "activity sampling is not used by the package query",
        ))
    }

    fn close_tree(&self, request: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        let mode = match request.mode {
            TreeCloseMode::Drain => "drain",
            TreeCloseMode::Cancel => "cancel",
        };
        self.closes.lock().expect("closes lock").push(mode);
        self.close_deadlines
            .lock()
            .expect("close deadlines lock")
            .push(request.deadline.clone());
        for gate in self.stdout_gate.iter().chain(self.stderr_gate.iter()) {
            let blocked = !gate.is_open();
            let mut seen = self.blocked_at_close.lock().expect("blocked lock");
            seen.push(blocked);
            gate.release();
        }
        Ok(TreeCloseResult {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: fixture_scope(),
            reason_code: "fixture".to_string(),
            status: if self.expired {
                TreeCloseStatus::CleanupUnconfirmed
            } else {
                TreeCloseStatus::VerifiedDead
            },
            tree_id: "tree-1".to_string(),
            verified_scopes: Vec::new(),
            unconfirmed_scopes: Vec::new(),
            exit_code: self.exit_code,
            signal: None,
            pending_operation_id: None,
        })
    }
}

fn context(status: PackageContextStatus, pid: u32) -> PackageContext {
    PackageContext { status, pid }
}

fn frozen_elapsed() -> wefton_execution_ports::bounded_run::Elapsed {
    std::sync::Arc::new(|| std::time::Duration::ZERO)
}

fn query(fake: &Fake, os: &str) -> PackageContext {
    detect_package_context_with_elapsed(
        fake,
        os,
        std::path::PathBuf::new(),
        Default::default(),
        &frozen_elapsed(),
    )
    .expect("the package query returns Ok")
}

#[test]
fn f1_setup_exit_status_done_is_0() {
    assert_eq!(setup_exit_status(SetupExitCode::Done), 0);
}

#[test]
fn f1_setup_exit_status_invalid_is_2() {
    assert_eq!(setup_exit_status(SetupExitCode::Invalid), 2);
}

#[test]
fn f13_setup_exit_status_missing_items_is_3() {
    assert_eq!(setup_exit_status(SetupExitCode::MissingItems), 3);
}

#[test]
fn f26_setup_exit_status_refused_terminal_is_6() {
    assert_eq!(setup_exit_status(SetupExitCode::RefusedTerminal), 6);
}

#[test]
fn f4_ui_front_supported_false_on_linux() {
    assert!(!ui_front_supported("linux"));
}

#[test]
fn f4_ui_front_supported_false_on_darwin() {
    assert!(!ui_front_supported("darwin"));
}

#[test]
fn ui_front_supported_true_on_win32() {
    assert!(ui_front_supported("win32"));
}

#[test]
fn ui_front_supported_empty_os_is_false() {
    assert!(!ui_front_supported(""));
}

#[test]
fn ui_front_supported_whitespace_os_is_false() {
    assert!(!ui_front_supported("   "));
}

#[test]
fn ui_front_supported_unknown_os_is_false() {
    assert!(!ui_front_supported("freebsd"));
}

#[test]
fn ui_front_supported_non_ascii_os_is_false() {
    assert!(!ui_front_supported("win32\u{e9}"));
}

#[test]
fn f26_detect_context_query_is_powershell_inspect() {
    let fake = Fake::answering(PACKAGED);
    assert_eq!(
        query(&fake, "win32"),
        context(PackageContextStatus::Packaged, 123)
    );
    assert_eq!(fake.spawn_count(), 1);
    let spawn = fake.spawns.lock().expect("spawns lock");
    assert_eq!(spawn[0].command, "powershell.exe");
    assert_eq!(spawn[0].last_arg, "-Inspect");
    // Independent literal: doubling the production budget constant must fail
    // this assertion rather than moving with it.
    assert_eq!(spawn[0].remaining_ms, 15_000);
}

#[test]
fn f26_detect_context_linux_is_unpackaged_no_spawn() {
    let fake = Fake::answering(PACKAGED);
    assert_eq!(
        query(&fake, "linux"),
        context(PackageContextStatus::Unpackaged, 0)
    );
    assert_eq!(fake.spawn_count(), 0);
}

#[test]
fn detect_context_empty_os_is_unpackaged_no_spawn() {
    let fake = Fake::answering(PACKAGED);
    assert_eq!(
        query(&fake, ""),
        context(PackageContextStatus::Unpackaged, 0)
    );
    assert_eq!(fake.spawn_count(), 0);
}

#[test]
fn detect_context_whitespace_os_is_unpackaged_no_spawn() {
    let fake = Fake::answering(PACKAGED);
    assert_eq!(
        query(&fake, "   "),
        context(PackageContextStatus::Unpackaged, 0)
    );
    assert_eq!(fake.spawn_count(), 0);
}

#[test]
fn detect_context_unknown_os_is_unpackaged_no_spawn() {
    let fake = Fake::answering(PACKAGED);
    assert_eq!(
        query(&fake, "freebsd"),
        context(PackageContextStatus::Unpackaged, 0)
    );
    assert_eq!(fake.spawn_count(), 0);
}

#[test]
fn detect_context_non_ascii_os_is_unpackaged_no_spawn() {
    let fake = Fake::answering(PACKAGED);
    assert_eq!(
        query(&fake, "win32\u{e9}"),
        context(PackageContextStatus::Unpackaged, 0)
    );
    assert_eq!(fake.spawn_count(), 0);
}

#[test]
fn f26_detect_context_spawn_failure_is_unknown() {
    let fake = Fake::failing_spawn();
    assert_eq!(
        query(&fake, "win32"),
        context(PackageContextStatus::Unknown, 0)
    );
    assert_eq!(fake.spawn_count(), 1);
}

#[test]
fn f26_detect_context_unpackaged_reports_pid() {
    let fake = Fake::answering("{\"status\":\"unpackaged\",\"pid\":123}");
    assert_eq!(
        query(&fake, "win32"),
        context(PackageContextStatus::Unpackaged, 123)
    );
}

#[test]
fn f26_detect_context_packaged_reports_pid() {
    let fake = Fake::answering(PACKAGED);
    assert_eq!(
        query(&fake, "win32"),
        context(PackageContextStatus::Packaged, 123)
    );
}

#[test]
fn f26_detect_context_unknown_record_reports_pid() {
    let fake = Fake::answering("{\"status\":\"unknown\",\"pid\":123}");
    assert_eq!(
        query(&fake, "win32"),
        context(PackageContextStatus::Unknown, 123)
    );
}

#[test]
fn f26_detect_context_empty_output_is_unknown() {
    let fake = Fake::answering("");
    assert_eq!(
        query(&fake, "win32"),
        context(PackageContextStatus::Unknown, 0)
    );
}

#[test]
fn f26_detect_context_non_json_output_is_unknown() {
    let fake = Fake::answering("unexpected");
    assert_eq!(
        query(&fake, "win32"),
        context(PackageContextStatus::Unknown, 0)
    );
}

#[test]
fn f26_detect_context_negative_pid_is_unknown() {
    let fake = Fake::answering("{\"status\":\"unpackaged\",\"pid\":-1}");
    assert_eq!(
        query(&fake, "win32"),
        context(PackageContextStatus::Unknown, 0)
    );
}

#[test]
fn f26_detect_context_unrecognized_status_is_unknown() {
    let fake = Fake::answering("{\"status\":\"anything\",\"pid\":0}");
    assert_eq!(
        query(&fake, "win32"),
        context(PackageContextStatus::Unknown, 0)
    );
}

#[test]
fn detect_context_empty_object_is_unknown() {
    let fake = Fake::answering("{}");
    assert_eq!(
        query(&fake, "win32"),
        context(PackageContextStatus::Unknown, 0)
    );
}

#[test]
fn detect_context_whitespace_output_is_unknown() {
    let fake = Fake::answering("   ");
    assert_eq!(
        query(&fake, "win32"),
        context(PackageContextStatus::Unknown, 0)
    );
}

#[test]
fn detect_context_zero_output_is_unknown() {
    let fake = Fake::answering("0");
    assert_eq!(
        query(&fake, "win32"),
        context(PackageContextStatus::Unknown, 0)
    );
}

#[test]
fn detect_context_absent_status_is_unknown() {
    let fake = Fake::answering("{\"pid\":123}");
    assert_eq!(
        query(&fake, "win32"),
        context(PackageContextStatus::Unknown, 0)
    );
}

#[test]
fn detect_context_extra_field_is_ignored() {
    let fake = Fake::answering("{\"status\":\"packaged\",\"pid\":123,\"extra\":true}");
    assert_eq!(
        query(&fake, "win32"),
        context(PackageContextStatus::Packaged, 123)
    );
}

#[test]
fn detect_context_pid_one_below_u32_max_is_kept() {
    let fake = Fake::answering("{\"status\":\"packaged\",\"pid\":4294967294}");
    assert_eq!(
        query(&fake, "win32"),
        context(PackageContextStatus::Packaged, 4_294_967_294)
    );
}

#[test]
fn detect_context_pid_at_u32_max_is_kept() {
    let fake = Fake::answering("{\"status\":\"packaged\",\"pid\":4294967295}");
    assert_eq!(
        query(&fake, "win32"),
        context(PackageContextStatus::Packaged, 4_294_967_295)
    );
}

#[test]
fn detect_context_pid_above_u32_max_is_unknown() {
    let fake = Fake::answering("{\"status\":\"packaged\",\"pid\":4294967296}");
    assert_eq!(
        query(&fake, "win32"),
        context(PackageContextStatus::Unknown, 0)
    );
}

#[test]
fn detect_context_pid_string_is_unknown() {
    let fake = Fake::answering("{\"status\":\"packaged\",\"pid\":\"123\"}");
    assert_eq!(
        query(&fake, "win32"),
        context(PackageContextStatus::Unknown, 0)
    );
}

#[test]
fn detect_context_non_ascii_status_is_unknown() {
    let fake = Fake::answering("{\"status\":\"packag\u{e9}d\",\"pid\":123}");
    assert_eq!(
        query(&fake, "win32"),
        context(PackageContextStatus::Unknown, 0)
    );
}

#[test]
fn detect_context_duplicate_keys_last_wins() {
    let fake =
        Fake::answering("{\"status\":\"packaged\",\"status\":\"unpackaged\",\"pid\":1,\"pid\":5}");
    assert_eq!(
        query(&fake, "win32"),
        context(PackageContextStatus::Unpackaged, 5)
    );
}

#[test]
fn detect_context_exit_zero_reads_record() {
    let fake = Fake::answering("{\"status\":\"unpackaged\",\"pid\":9}");
    assert_eq!(
        query(&fake, "win32"),
        context(PackageContextStatus::Unpackaged, 9)
    );
    assert_eq!(fake.close_modes(), ["drain"]);
}

#[test]
fn detect_context_exit_at_zero_bound_reads_record() {
    let fake = Fake::answering(PACKAGED).exiting(Some(0));
    assert_eq!(
        query(&fake, "win32"),
        context(PackageContextStatus::Packaged, 123)
    );
}

#[test]
fn detect_context_exit_zero_unknown_record_is_unknown() {
    let fake = Fake::answering("{\"status\":\"unknown\",\"pid\":0}").exiting(Some(0));
    assert_eq!(
        query(&fake, "win32"),
        context(PackageContextStatus::Unknown, 0)
    );
}

#[test]
fn detect_context_exit_one_below_zero_is_unknown() {
    let fake = Fake::answering(PACKAGED).exiting(Some(-1));
    assert_eq!(
        query(&fake, "win32"),
        context(PackageContextStatus::Unknown, 0)
    );
}

#[test]
fn detect_context_exit_one_above_zero_is_unknown() {
    let fake = Fake::answering(PACKAGED).exiting(Some(1));
    assert_eq!(
        query(&fake, "win32"),
        context(PackageContextStatus::Unknown, 0)
    );
}

#[test]
fn detect_context_negative_exit_is_unknown() {
    let fake = Fake::answering(PACKAGED).exiting(Some(i32::MIN));
    assert_eq!(
        query(&fake, "win32"),
        context(PackageContextStatus::Unknown, 0)
    );
}

#[test]
fn detect_context_timeout_is_unknown_and_cancels() {
    let fake = Fake::answering(PACKAGED).expiring();
    assert_eq!(
        query(&fake, "win32"),
        context(PackageContextStatus::Unknown, 0)
    );
    assert_eq!(fake.close_modes(), ["drain", "cancel"]);
}

#[test]
fn detect_context_wait_uses_the_query_budget() {
    let fake = Fake::answering(PACKAGED);
    assert_eq!(
        query(&fake, "win32"),
        context(PackageContextStatus::Packaged, 123)
    );
    let spawns = fake.spawns.lock().expect("spawns lock");
    assert_eq!(spawns.len(), 1);
    // Independent literals: doubling the production budget constant must fail
    // these assertions rather than moving with them.
    assert_eq!(spawns[0].remaining_ms, 15_000);
    drop(spawns);
    let waits = fake.wait_deadlines();
    assert_eq!(waits.len(), 1);
    assert_eq!(waits[0].remaining_ms, 15_000);
    assert_eq!(waits[0].operation_id, "setup-package-context");
    assert_eq!(waits[0].phase, "package-context");
}

#[test]
fn detect_context_expired_budget_is_unknown_and_cancels() {
    let clock = Arc::new(AtomicU64::new(0));
    let mut fake = Fake::hanging();
    fake.clock = Some(Arc::clone(&clock));
    let fake = Arc::new(fake);
    let worker_fake = Arc::clone(&fake);
    let elapsed: wefton_execution_ports::bounded_run::Elapsed =
        Arc::new(move || std::time::Duration::from_millis(clock.load(Ordering::SeqCst)));
    let (send, recv) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let result = detect_package_context_with_elapsed(
            worker_fake.as_ref(),
            "win32",
            std::path::PathBuf::new(),
            Default::default(),
            &elapsed,
        );
        send.send(result).expect("test receiver is alive");
    });
    let result = recv
        .recv_timeout(std::time::Duration::from_secs(60))
        .expect("package query must complete within the liveness guard")
        .expect("the package query returns Ok");
    assert_eq!(result, context(PackageContextStatus::Unknown, 0));
    let waits = fake.wait_deadlines();
    assert_eq!(waits.len(), 1);
    // Independent literals: a frozen clock would leave the full work budget
    // plus the cleanup grant to the cancel, so these pin the charged wait and
    // the remaining cleanup grant separately.
    assert_eq!(waits[0].operation_id, "setup-package-context");
    assert_eq!(waits[0].phase, "package-context");
    assert_eq!(waits[0].remaining_ms, 15_000);
    assert_eq!(fake.close_modes(), ["cancel"]);
    let closes = fake.close_deadlines();
    assert_eq!(closes.len(), 1);
    assert_eq!(closes[0].operation_id, "setup-package-context");
    assert_eq!(closes[0].phase, "package-context");
    assert_eq!(closes[0].remaining_ms, 1_000);
    assert_eq!(fake.blocked_at_close(), [true]);
    assert!(fake.stdout_gate.as_ref().expect("stdout gate").is_open());
    assert_eq!(fake.spawn_count(), 1);
}

#[test]
fn pmg41_query_charges_spawn_and_wait() {
    let clock = Arc::new(AtomicU64::new(0));
    let mut fake = Fake::hanging();
    fake.clock = Some(Arc::clone(&clock));
    // Model a 2,500 ms launch cost inside spawn: the wait must see the
    // remaining 12,500 ms and the cancel must keep the 1,000 ms grant.
    fake.spawn_charge_ms = 2_500;
    let fake = Arc::new(fake);
    let worker_fake = Arc::clone(&fake);
    let elapsed: wefton_execution_ports::bounded_run::Elapsed =
        Arc::new(move || std::time::Duration::from_millis(clock.load(Ordering::SeqCst)));
    let (send, recv) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let result = detect_package_context_with_elapsed(
            worker_fake.as_ref(),
            "win32",
            std::path::PathBuf::new(),
            Default::default(),
            &elapsed,
        );
        send.send(result).expect("test receiver is alive");
    });
    let result = recv
        .recv_timeout(std::time::Duration::from_secs(60))
        .expect("package query must complete within the liveness guard")
        .expect("the package query returns Ok");
    assert_eq!(result, context(PackageContextStatus::Unknown, 0));
    assert_eq!(fake.spawn_count(), 1);
    let spawns = fake.spawns.lock().expect("spawns lock");
    assert_eq!(spawns[0].remaining_ms, 15_000);
    drop(spawns);
    let waits = fake.wait_deadlines();
    assert_eq!(waits.len(), 1);
    assert_eq!(waits[0].remaining_ms, 12_500);
    assert_eq!(fake.close_modes(), ["cancel"]);
    let closes = fake.close_deadlines();
    assert_eq!(closes.len(), 1);
    assert_eq!(closes[0].remaining_ms, 1_000);
}

#[test]
fn pmg41_success_at_limit() {
    let clock = Arc::new(AtomicU64::new(15_000));
    let mut fake = Fake::answering(PACKAGED);
    fake.clock = Some(Arc::clone(&clock));
    // The full budget is already spent when the wait runs, so a valid exit
    // zero must still drain and report the packaged context instead of
    // timing out: this is the boundary control for the rejected
    // exit-at-limit conversion.
    let elapsed: wefton_execution_ports::bounded_run::Elapsed =
        Arc::new(move || std::time::Duration::from_millis(clock.load(Ordering::SeqCst)));
    let result = detect_package_context_with_elapsed(
        &fake,
        "win32",
        std::path::PathBuf::new(),
        Default::default(),
        &elapsed,
    )
    .expect("the package query returns Ok");
    assert_eq!(result, context(PackageContextStatus::Packaged, 123));
    assert_eq!(fake.close_modes(), ["drain"]);
    let waits = fake.wait_deadlines();
    assert_eq!(waits.len(), 1);
    assert_eq!(waits[0].remaining_ms, 0);
    let closes = fake.close_deadlines();
    assert_eq!(closes.len(), 1);
    assert_eq!(closes[0].remaining_ms, 0);
}

#[test]
fn detect_context_hung_pipe_is_unknown_and_cancels_at_the_bound() {
    let fake = Fake::hanging();
    assert_eq!(
        query(&fake, "win32"),
        context(PackageContextStatus::Unknown, 0)
    );
    assert_eq!(fake.close_modes(), ["cancel"]);
    assert_eq!(fake.blocked_at_close(), [true]);
}

#[test]
fn detect_context_open_stderr_does_not_hold_the_query() {
    let fake = Fake::with_open_stderr(PACKAGED);
    assert_eq!(
        query(&fake, "win32"),
        context(PackageContextStatus::Packaged, 123)
    );
    assert_eq!(fake.close_modes(), ["drain"]);
    assert_eq!(fake.blocked_at_close(), [true]);
}
