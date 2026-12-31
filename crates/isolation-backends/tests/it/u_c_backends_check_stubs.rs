use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};
use wefton_contracts::platform_policy_records::{ClockReconcileResult, OperationClock};
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_execution_ports::clock::ClockPort;
use wefton_execution_ports::isolation_backend::{
    CheckExecutionRequest, CheckLimitRaise, CheckLimitRaises, CheckSandboxKind, IsolationBackend,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_isolation_backends::{
    linux_bubblewrap::BubblewrapBackend, win_launch::WindowsMxcBackend,
};

struct CountingClock(AtomicUsize);
impl ClockPort for CountingClock {
    fn now(&self) -> SystemTime {
        self.0.fetch_add(1, Ordering::SeqCst);
        SystemTime::UNIX_EPOCH
    }
    fn sleep(&self, _ms: u64) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
    fn reconcile_clock(
        &self,
        _clock: &OperationClock,
    ) -> Result<ClockReconcileResult, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected clock reconciliation")
    }
}

fn check(backend: &dyn IsolationBackend) -> (WeftonError, usize, usize, usize) {
    let request = CheckExecutionRequest {
        project_id: "project-fixture".into(),
        space_id: "space-fixture".into(),
        task_id: "task-fixture".into(),
        run_id: "run-fixture".into(),
        limits: Some(
            wefton_execution_ports::isolation_backend::CheckScopeBudget {
                memory: "2g".into(),
                processes: 256,
                cpu_cores: 1.0,
                cpu_shared: true,
                cpu_pool_required: false,
                launch_timeout_ms: 10_000,
                data_dir: "/data-test".into(),
                cpu_pool_bp: 60000,
                cpu_scope_cap_bp: None,
                cpu_weight: 17,
                cpu_seconds: 300,
                scratch_bytes: 536_870_912,
                wall_ms: 300_000,
                raise: CheckLimitRaises {
                    wall: CheckLimitRaise {
                        own: true,
                        key: "wall_s",
                    },
                    cpu: CheckLimitRaise {
                        own: true,
                        key: "cpu_s",
                    },
                    memory: CheckLimitRaise {
                        own: true,
                        key: "memory",
                    },
                    processes: CheckLimitRaise {
                        own: true,
                        key: "processes",
                    },
                    write: CheckLimitRaise {
                        own: true,
                        key: "write",
                    },
                    cores: CheckLimitRaise {
                        own: false,
                        key: "cpu.total",
                    },
                },
                role: "worker".into(),
            },
        ),
        check_limits: None,
        kind: CheckSandboxKind::Native,
        sandbox: JsonValue::Object(BTreeMap::from([(
            "kind".to_string(),
            JsonValue::String("native".to_string()),
        )])),
        copy_path: "/fixture/copy".into(),
        cwd: ".".into(),
        argv: vec!["check".into(), "argument".into()],
        work_read_write: false,
        deadline: PlatformDeadline {
            operation_id: "verify-probe".into(),
            phase: "verify".into(),
            remaining_ms: 1000,
            absolute_not_after_utc: Some(SystemTime::UNIX_EPOCH),
            clock_evidence: ClockEvidence::Unconfirmed,
        },
        cancel_ref: Some("cancel".into()),
        output_cap_bytes: 1_048_576,
        cancel_slice_ms: 50,
        cleanup_timeout: Duration::from_millis(1000),
    };
    let clock = CountingClock(AtomicUsize::new(0));
    let cancel_count = Cell::new(0usize);
    let output_count = Cell::new(0usize);
    let cancel = || {
        cancel_count.set(
            cancel_count
                .get()
                .checked_add(1)
                .expect("cancel counter overflow"),
        );
        Ok(false)
    };
    let mut output = |_stderr: bool, _bytes: &[u8]| {
        output_count.set(
            output_count
                .get()
                .checked_add(1)
                .expect("output counter overflow"),
        );
        Ok(())
    };
    let error = match backend.run_check(&request, &clock, &cancel, &mut output) {
        Err(error) => error,
        Ok(_) => panic!("expected refusal"),
    };
    (
        error,
        clock.0.load(Ordering::SeqCst),
        cancel_count.get(),
        output_count.get(),
    )
}

fn expected() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "sandboxed verification requires a disposable copy".to_string(),
        details: BTreeMap::from([(
            "reason".to_string(),
            JsonValue::String("sandbox_unavailable".to_string()),
        )]),
    }
}

#[test]
fn bubblewrap_refuses_without_effects() {
    let (error, clock, cancel, output) = check(&BubblewrapBackend);
    assert!(error == expected(), "complete refusal matches");
    assert_eq!((clock, cancel, output), (0, 0, 0));
}

#[test]
fn windows_mxc_refuses_without_effects() {
    let (error, clock, cancel, output) = check(&WindowsMxcBackend);
    assert!(error == expected(), "complete refusal matches");
    assert_eq!((clock, cancel, output), (0, 0, 0));
}
