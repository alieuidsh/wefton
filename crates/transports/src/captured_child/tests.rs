use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use wefton_contracts::child_env::ChildEnvironment;
use wefton_contracts::platform_records::PlatformScope;
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, SupervisionMechanism, TreeCloseResult, TreeLivenessRequest,
    TreeLivenessResult,
};
use wefton_contracts::turn_contract::{CancellationRequest, CancellationState};
use wefton_execution_ports::process::ChildExit;

struct Process(
    AtomicBool,
    bool,
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
);

struct BrokenWriter(std::sync::Arc<std::sync::atomic::AtomicUsize>);
impl Write for BrokenWriter {
    fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(std::io::ErrorKind::BrokenPipe.into())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl ProcessPort for Process {
    fn spawn(&self, request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        assert_eq!(request.deadline.remaining_ms, 100);
        self.0.store(true, Ordering::Relaxed);
        Ok(ChildHandle {
            tree: ProcessTreeIdentity {
                interface_revision: interface_revision(),
                schema_version: schema_version(),
                request_id: "test".into(),
                scope: PlatformScope {
                    os: std::env::consts::OS.into(),
                    user_identity: "test".into(),
                    data_dir_identity: "test".into(),
                    project_id: None,
                },
                reason_code: "spawned".into(),
                tree_id: "test".into(),
                work_identity_ref: "test".into(),
                owner_epoch: 1,
                boot_identity: "test".into(),
                root_pid: 1,
                root_start_identity: "test".into(),
                supervision_ref: "test".into(),
                supervision_mechanism: SupervisionMechanism::ProcessGroup,
                assignment_status: AssignmentStatus::Verified,
                mechanism_evidence_ref: "test".into(),
                lifecycle_claim_ref: "test".into(),
                backend_invocation_id: "test".into(),
                launch_version_ref: "test".into(),
                created_at: SystemTime::UNIX_EPOCH,
                last_verified_at: SystemTime::UNIX_EPOCH,
            },
            stdin: if self.1 {
                Box::new(BrokenWriter(self.2.clone()))
            } else {
                Box::new(std::io::sink())
            },
            stdout: Box::new(&b"ok"[..]),
            stderr: Box::new(std::io::empty()),
        })
    }

    fn wait_exit(
        &self,
        _: &ProcessTreeIdentity,
        _: &PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        Ok(Some(ChildExit {
            exit_code: Some(0),
            signal: None,
        }))
    }

    fn spawn_detached(&self, _: &ProcessSpawnRequest) -> Result<ProcessTreeIdentity, WeftonError> {
        unreachable!()
    }

    fn check_fresh_identity(
        &self,
        _: &TreeLivenessRequest,
    ) -> Result<TreeLivenessResult, WeftonError> {
        unreachable!()
    }

    fn sample_activity(
        &self,
        _: &ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        unreachable!()
    }

    fn close_tree(&self, _: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        Err(invalid("fixture has no live process"))
    }
}

struct Noop;

impl CancellationState for Noop {
    fn is_cancelled(&self) -> bool {
        false
    }

    fn cancellation(&self) -> Option<CancellationRequest> {
        None
    }
}

impl CaptureObserver for Noop {
    fn on_activity(&mut self) {}
    fn on_stderr(&mut self, _: &str) -> bool {
        false
    }
    fn on_event(&mut self, _: &JsonValue) {}
    fn on_transport_event(&mut self, _: &TransportEventMark) {}
    fn is_final_result(&mut self, _: &str) -> bool {
        false
    }
    fn on_result(&mut self) -> bool {
        false
    }
}

struct CancelOnStart(AtomicBool);
impl CancellationState for CancelOnStart {
    fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
    fn cancellation(&self) -> Option<CancellationRequest> {
        None
    }
}
struct StartObserver<'a>(&'a CancelOnStart);
impl CaptureObserver for StartObserver<'_> {
    fn on_started(&mut self, _: &ProcessTreeIdentity) -> Result<(), WeftonError> {
        self.0.0.store(true, Ordering::SeqCst);
        Ok(())
    }
    fn on_activity(&mut self) {}
    fn on_stderr(&mut self, _: &str) -> bool {
        false
    }
    fn on_event(&mut self, _: &JsonValue) {}
    fn on_transport_event(&mut self, _: &TransportEventMark) {}
    fn is_final_result(&mut self, _: &str) -> bool {
        false
    }
    fn on_result(&mut self) -> bool {
        false
    }
}

#[test]
fn cancellation_in_started_callback_sends_no_input() {
    let writes = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let process = Process(AtomicBool::new(false), true, writes.clone());
    let request = CaptureRequest {
        command: "fixture".into(),
        argv: Vec::new(),
        cwd: std::path::PathBuf::new(),
        env: ChildEnvironment::new(),
        exact_env: true,
        input: Some(b"prompt".to_vec()),
        timeout_ms: 1000,
        spawn_timeout_ms: Some(100),
        max_output_bytes: None,
        result_grace_ms: 0,
        stop_on_result: false,
        result_is_json: false,
        result_event: None,
        event_type_field: None,
        fallback_type_field: None,
    };
    let cancel = CancelOnStart(AtomicBool::new(false));
    let result = run_captured(
        &process,
        &ChildEnvironment::new(),
        &request,
        &cancel,
        &mut StartObserver(&cancel),
    )
    .unwrap();
    assert_eq!(result.outcome, CaptureOutcome::Cancelled);
    assert_eq!(writes.load(Ordering::SeqCst), 0);
}

#[test]
fn broken_stdin_is_not_success() {
    let process = Process(AtomicBool::new(false), true, Default::default());
    let request = CaptureRequest {
        command: "fixture".into(),
        argv: Vec::new(),
        cwd: std::path::PathBuf::new(),
        env: ChildEnvironment::new(),
        exact_env: true,
        input: Some(b"prompt".to_vec()),
        timeout_ms: 1000,
        spawn_timeout_ms: Some(100),
        max_output_bytes: None,
        result_grace_ms: 0,
        stop_on_result: false,
        result_is_json: false,
        result_event: None,
        event_type_field: None,
        fallback_type_field: None,
    };
    let result = run_captured(
        &process,
        &ChildEnvironment::new(),
        &request,
        &Noop,
        &mut Noop,
    )
    .unwrap();
    assert_ne!(result.outcome, CaptureOutcome::Exited);
}

#[test]
fn csd_spawn_delay_does_not_consume_run_budget() {
    let process = Process(AtomicBool::new(false), false, Default::default());
    let request = CaptureRequest {
        command: "fixture".into(),
        argv: Vec::new(),
        cwd: std::path::PathBuf::new(),
        env: ChildEnvironment::new(),
        exact_env: true,
        input: None,
        timeout_ms: 50,
        spawn_timeout_ms: Some(100),
        max_output_bytes: None,
        result_grace_ms: 0,
        stop_on_result: false,
        result_is_json: false,
        result_event: None,
        event_type_field: None,
        fallback_type_field: None,
    };
    let before = Instant::now();
    let confirmed = before + Duration::from_millis(75);
    let result = run_captured_with_clock(
        &process,
        &ChildEnvironment::new(),
        &request,
        &Noop,
        &mut Noop,
        || {
            if process.0.load(Ordering::Relaxed) {
                confirmed
            } else {
                before
            }
        },
    )
    .unwrap();
    assert_eq!(result.outcome, CaptureOutcome::Exited);
    assert_eq!(result.exit_code, Some(0));
    assert_eq!(result.stdout, "ok");
}

#[test]
fn csd_queued_output_limit_beats_deadline_expiry() {
    let process = Process(AtomicBool::new(false), false, Default::default());
    let request = CaptureRequest {
        command: "fixture".into(),
        argv: Vec::new(),
        cwd: std::path::PathBuf::new(),
        env: ChildEnvironment::new(),
        exact_env: true,
        input: None,
        timeout_ms: 50,
        spawn_timeout_ms: Some(100),
        max_output_bytes: Some(4),
        result_grace_ms: 0,
        stop_on_result: false,
        result_is_json: false,
        result_event: None,
        event_type_field: None,
        fallback_type_field: None,
    };
    let tree = ProcessTreeIdentity {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: "test".into(),
        scope: PlatformScope {
            os: std::env::consts::OS.into(),
            user_identity: "test".into(),
            data_dir_identity: "test".into(),
            project_id: None,
        },
        reason_code: "spawned".into(),
        tree_id: "test".into(),
        work_identity_ref: "test".into(),
        owner_epoch: 1,
        boot_identity: "test".into(),
        root_pid: 1,
        root_start_identity: "test".into(),
        supervision_ref: "test".into(),
        supervision_mechanism: SupervisionMechanism::ProcessGroup,
        assignment_status: AssignmentStatus::Verified,
        mechanism_evidence_ref: "test".into(),
        lifecycle_claim_ref: "test".into(),
        backend_invocation_id: "test".into(),
        launch_version_ref: "test".into(),
        created_at: SystemTime::UNIX_EPOCH,
        last_verified_at: SystemTime::UNIX_EPOCH,
    };
    let (tx, rx) = sync_channel::<Msg>(CHANNEL_SLOTS);
    tx.send(Msg::Data(Stream::Out, vec![b'x'; 8])).unwrap();
    drop(tx);
    let cancel = Noop;
    let mut observer = Noop;
    let started = Instant::now();
    let mut run = Run {
        process: &process,
        tree: &tree,
        request: &request,
        cancel: &cancel,
        observer: &mut observer,
        rx: &rx,
        cap: 4,
        col: Collected::new(),
    };
    let stop = run.supervise(started, &|| started + Duration::from_secs(3600));
    assert_eq!(stop.outcome, CaptureOutcome::OutputLimit);
    assert!(stop.kill);
}

#[test]
fn memory_stop_with_a_surviving_root_is_noted_not_failed() {
    use wefton_execution_ports::process::{LimitResource, LimitStop};
    let memory = || LimitStop::new(LimitResource::Memory, Some(123), Some(456));
    // No stop: nothing to note.
    assert_eq!(super::check_limit_stop_or_note(None, true).unwrap(), None);
    // A memory stop with a surviving root comes back for the once-note.
    assert_eq!(
        super::check_limit_stop_or_note(Some(memory()), true).unwrap(),
        Some(memory())
    );
    // A memory stop whose root died of it fails as before.
    let error = super::check_limit_stop_or_note(Some(memory()), false).unwrap_err();
    assert_eq!(error.message, memory().failure().message);
    // Any other stop fails however the root ended.
    for resource in [LimitResource::Processes, LimitResource::Disk] {
        let stop = LimitStop::new(resource, Some(1), Some(2));
        for survived in [false, true] {
            let error = super::check_limit_stop_or_note(Some(stop.clone()), survived).unwrap_err();
            assert_eq!(error.message, stop.failure().message);
        }
    }
    // The note names the kill and carries the numbers.
    let JsonValue::Object(detail) = super::memory_kill_note(&memory()) else {
        panic!("the memory note is an object");
    };
    assert_eq!(
        detail.get("kind"),
        Some(&JsonValue::String("scope_memory_kill".to_string()))
    );
    assert!(matches!(
        detail.get("observedBytes"),
        Some(JsonValue::Number(_))
    ));
    assert!(matches!(
        detail.get("budgetBytes"),
        Some(JsonValue::Number(_))
    ));
}
