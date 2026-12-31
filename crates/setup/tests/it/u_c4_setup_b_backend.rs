use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use wefton_contracts::child_env::ChildEnvironment;
use wefton_contracts::platform_records::{
    BackendIntegrationIdentity, BackendProbeRequest, BackendProbeResult, BackendProbeStatus,
    ClockEvidence, EnforcementCapabilityEvidence, EnforcementCapabilityLevel,
    InteractiveSessionStatus, PlatformDeadline, PlatformScope,
};
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism, TreeCloseMode, TreeCloseRequest,
    TreeCloseResult, TreeCloseStatus, TreeLivenessRequest, TreeLivenessResult,
};

use wefton_execution_ports::process::{ChildExit, ChildHandle, ProcessPort, ProcessSpawnRequest};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_setup::backend::{
    ProvisioningPlan, ProvisioningStep, default_external_wait_ms, execute_provisioning_plan,
    probe_isolation_backend,
};
use wefton_setup::front::SetupExitCode;
use wefton_testkit::FakeBackend;

#[derive(Debug, Clone, PartialEq)]
enum Call {
    Spawn {
        command: String,
        argv: Vec<String>,
        remaining_ms: u64,
    },
    Close {
        remaining_ms: u64,
    },
}

struct FakeProcess {
    stdout: BTreeMap<String, String>,
    exit: BTreeMap<String, Option<i32>>,
    fail_spawn: bool,
    calls: Mutex<Vec<Call>>,
}

impl FakeProcess {
    fn new() -> Self {
        FakeProcess {
            stdout: BTreeMap::new(),
            exit: BTreeMap::new(),
            fail_spawn: false,
            calls: Mutex::new(Vec::new()),
        }
    }

    fn spawns(&self) -> Vec<Call> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|call| matches!(call, Call::Spawn { .. }))
            .cloned()
            .collect()
    }

    fn spawned_argv(&self) -> Vec<String> {
        self.spawns()
            .into_iter()
            .filter_map(|call| match call {
                Call::Spawn { argv, .. } => Some(argv.join(" ")),
                Call::Close { .. } => None,
            })
            .collect()
    }
}

fn error(code: ErrorCode, message: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.to_string(),
        details: BTreeMap::new(),
    }
}

fn scope() -> PlatformScope {
    PlatformScope {
        os: "win32".to_string(),
        user_identity: "user-1".to_string(),
        data_dir_identity: "data-1".to_string(),
        project_id: None,
    }
}

fn deadline(remaining_ms: u64) -> PlatformDeadline {
    PlatformDeadline {
        operation_id: "op-1".to_string(),
        phase: "phase-1".to_string(),
        remaining_ms,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Unconfirmed,
    }
}

fn tree(tree_id: &str) -> ProcessTreeIdentity {
    ProcessTreeIdentity {
        interface_revision: "IF-test".to_string(),
        schema_version: 1,
        request_id: "req-tree".to_string(),
        scope: scope(),
        reason_code: "test".to_string(),
        tree_id: tree_id.to_string(),
        work_identity_ref: "work-1".to_string(),
        owner_epoch: 1,
        boot_identity: "boot-1".to_string(),
        root_pid: 42,
        root_start_identity: "start-1".to_string(),
        supervision_ref: "supervision-1".to_string(),
        supervision_mechanism: SupervisionMechanism::Job,
        assignment_status: AssignmentStatus::Verified,
        mechanism_evidence_ref: "evidence-1".to_string(),
        lifecycle_claim_ref: "claim-1".to_string(),
        backend_invocation_id: "invocation-1".to_string(),
        launch_version_ref: "launch-1".to_string(),
        created_at: UNIX_EPOCH,
        last_verified_at: UNIX_EPOCH,
    }
}

fn spawn_request(argv: &[&str], remaining_ms: u64) -> ProcessSpawnRequest {
    ProcessSpawnRequest {
        controls: wefton_execution_ports::process::SpawnControls::none(),
        command: "engine".to_string(),
        argv: argv.iter().map(|arg| arg.to_string()).collect(),
        cwd: std::path::PathBuf::from("."),
        environment: ChildEnvironment::new(),
        deadline: deadline(remaining_ms),
    }
}

fn close_result(status: TreeCloseStatus, exit_code: Option<i32>) -> TreeCloseResult {
    TreeCloseResult {
        interface_revision: "IF-test".to_string(),
        schema_version: 1,
        request_id: "req-close".to_string(),
        scope: scope(),
        reason_code: "test".to_string(),
        status,
        tree_id: "tree".to_string(),
        verified_scopes: Vec::new(),
        unconfirmed_scopes: Vec::new(),
        exit_code,
        signal: None,
        pending_operation_id: None,
    }
}

impl ProcessPort for FakeProcess {
    fn wait_exit(
        &self,
        tree: &ProcessTreeIdentity,
        _deadline: &PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        Ok(self
            .exit
            .get(&tree.tree_id)
            .copied()
            .unwrap_or(Some(0))
            .map(|code| ChildExit {
                exit_code: Some(code),
                signal: None,
            }))
    }

    fn spawn_detached(
        &self,
        _request: &ProcessSpawnRequest,
    ) -> Result<ProcessTreeIdentity, WeftonError> {
        Err(error(
            ErrorCode::Unsupported,
            "spawn_detached is not used by these tests",
        ))
    }

    fn spawn(&self, request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        self.calls.lock().unwrap().push(Call::Spawn {
            command: request.command.clone(),
            argv: request.argv.clone(),
            remaining_ms: request.deadline.remaining_ms,
        });
        if self.fail_spawn {
            return Err(error(ErrorCode::IoError, "spawn failed"));
        }
        let argv = request.argv.join(" ");
        let out = self.stdout.get(&argv).cloned().unwrap_or_default();
        Ok(ChildHandle {
            tree: tree(&argv),
            stdin: Box::new(std::io::sink()),
            stdout: Box::new(std::io::Cursor::new(out.into_bytes())),
            stderr: Box::new(std::io::empty()),
        })
    }

    fn check_fresh_identity(
        &self,
        _request: &TreeLivenessRequest,
    ) -> Result<TreeLivenessResult, WeftonError> {
        Err(error(ErrorCode::IoError, "not used by these tests"))
    }

    fn sample_activity(
        &self,
        _tree: &ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        Err(error(ErrorCode::IoError, "not used by these tests"))
    }

    fn close_tree(&self, request: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        self.calls.lock().unwrap().push(Call::Close {
            remaining_ms: request.deadline.remaining_ms,
        });
        match request.mode {
            TreeCloseMode::Drain => {
                let exit = self
                    .exit
                    .get(&request.tree.tree_id)
                    .copied()
                    .unwrap_or(Some(0));
                let status = if exit.is_some() {
                    TreeCloseStatus::VerifiedDead
                } else {
                    TreeCloseStatus::CleanupUnconfirmed
                };
                Ok(close_result(status, exit))
            }
            TreeCloseMode::Cancel => Ok(close_result(TreeCloseStatus::VerifiedDead, None)),
        }
    }
}

fn probe_result(status: BackendProbeStatus, fix_keys: Vec<String>) -> BackendProbeResult {
    BackendProbeResult {
        interface_revision: "IF-test".to_string(),
        schema_version: 1,
        request_id: "req-probe".to_string(),
        scope: scope(),
        reason_code: "probe".to_string(),
        status,
        backend_id: "fake-backend".to_string(),
        observed_integration: Some(BackendIntegrationIdentity {
            backend_id: "fake-backend".to_string(),
            sdk_or_helper_version: "1".to_string(),
            policy_contract_version: "1".to_string(),
        }),
        os_version: None,
        interactive_session: InteractiveSessionStatus::Present,
        capabilities: vec![EnforcementCapabilityEvidence {
            name: "sandbox".to_string(),
            level: EnforcementCapabilityLevel::Native,
            evidence_ref: "ev-1".to_string(),
            preserved_gpu_semantics: Vec::new(),
        }],
        observed_at: UNIX_EPOCH,
        fix_keys,
    }
}

fn probe_request() -> BackendProbeRequest {
    BackendProbeRequest {
        interface_revision: "IF-test".to_string(),
        schema_version: 1,
        request_id: "req-probe".to_string(),
        scope: scope(),
        reason_code: "probe".to_string(),
        required_capabilities: vec!["sandbox".to_string()],
        integration_identity: BackendIntegrationIdentity {
            backend_id: "fake-backend".to_string(),
            sdk_or_helper_version: "1".to_string(),
            policy_contract_version: "1".to_string(),
        },
        deadline: deadline(5000),
        cancel_ref: "cancel-probe".to_string(),
    }
}

#[test]
fn f14_default_external_wait_is_120_000_ms() {
    assert_eq!(default_external_wait_ms(), 120_000);
}

#[test]
fn m4_probe_backend_supported_returns_result() {
    let backend = FakeBackend::new();
    backend.set_probe(Ok(probe_result(BackendProbeStatus::Supported, Vec::new())));
    let result = probe_isolation_backend(&backend, &probe_request());
    let Ok(result) = result else {
        panic!("a supported probe must return its result");
    };
    assert_eq!(result.backend_id, "fake-backend");
    assert!(result.fix_keys.is_empty());
    assert_eq!(result.capabilities.len(), 1);
    assert_eq!(result.capabilities[0].name, "sandbox");
    assert_eq!(result.capabilities[0].evidence_ref, "ev-1");
    assert!(matches!(
        result.capabilities[0].level,
        EnforcementCapabilityLevel::Native
    ));
    assert!(matches!(result.status, BackendProbeStatus::Supported));
}

#[test]
fn m4_probe_backend_unsupported_refuses_naming_fix() {
    let backend = FakeBackend::new();
    backend.set_probe(Ok(probe_result(
        BackendProbeStatus::Unsupported,
        vec!["install_backend".to_string()],
    )));
    match probe_isolation_backend(&backend, &probe_request()) {
        Err(error) => {
            assert_eq!(error.code, ErrorCode::Unsupported);
            assert_eq!(
                error.message,
                "isolation backend fake-backend is unsupported on this machine; fix keys: install_backend. Setup refuses before any agent runs."
            );
        }
        Ok(_) => panic!("an unsupported probe must refuse"),
    }
}

#[test]
fn m4_probe_backend_unconfirmed_refuses() {
    let backend = FakeBackend::new();
    backend.set_probe(Ok(probe_result(
        BackendProbeStatus::Unconfirmed,
        Vec::new(),
    )));
    match probe_isolation_backend(&backend, &probe_request()) {
        Err(error) => {
            assert_eq!(error.code, ErrorCode::Unsupported);
            assert_eq!(
                error.message,
                "the capability probe of isolation backend fake-backend is unconfirmed: it must pass before any agent runs; no fix key was reported"
            );
        }
        Ok(_) => panic!("an unconfirmed probe must refuse"),
    }
}

#[test]
fn e1_15_execute_plan_runs_each_spawn_once_in_order() {
    let plan = ProvisioningPlan {
        backend_id: "fake-backend".to_string(),
        steps: vec![
            plan_step("A", Some(&["step-a"]), 5000),
            plan_step("B", Some(&["step-b"]), 7000),
        ],
        refusals: Vec::new(),
    };
    let process = FakeProcess::new();
    let mut lines = Vec::new();
    let mut on_line = |line: &str| lines.push(line.to_string());
    let result = execute_provisioning_plan(&plan, &process, &mut on_line);
    assert!(matches!(result, Ok(SetupExitCode::Done)));
    assert_eq!(
        process.spawns(),
        vec![
            Call::Spawn {
                command: "engine".to_string(),
                argv: vec!["step-a".to_string()],
                remaining_ms: 5000
            },
            Call::Spawn {
                command: "engine".to_string(),
                argv: vec!["step-b".to_string()],
                remaining_ms: 7000
            },
        ]
    );
}

#[test]
fn e1_15_execute_plan_person_step_printed_not_spawned() {
    let plan = ProvisioningPlan {
        backend_id: "fake-backend".to_string(),
        steps: vec![plan_step("install the package yourself", None, 0)],
        refusals: Vec::new(),
    };
    let process = FakeProcess::new();
    let mut lines = Vec::new();
    let mut on_line = |line: &str| lines.push(line.to_string());
    let result = execute_provisioning_plan(&plan, &process, &mut on_line);
    assert!(matches!(result, Ok(SetupExitCode::Done)));
    assert_eq!(lines, vec!["  1. install the package yourself".to_string()]);
    assert!(process.spawns().is_empty());
}

#[test]
fn e1_15_execute_plan_prints_each_numbered_step() {
    let plan = ProvisioningPlan {
        backend_id: "fake-backend".to_string(),
        steps: vec![
            plan_step("a", None, 0),
            plan_step("b", None, 0),
            plan_step("c", None, 0),
        ],
        refusals: Vec::new(),
    };
    let process = FakeProcess::new();
    let mut lines = Vec::new();
    let mut on_line = |line: &str| lines.push(line.to_string());
    let result = execute_provisioning_plan(&plan, &process, &mut on_line);
    assert!(matches!(result, Ok(SetupExitCode::Done)));
    assert_eq!(
        lines,
        vec![
            "  1. a".to_string(),
            "  2. b".to_string(),
            "  3. c".to_string()
        ]
    );
}

#[test]
fn e1_15_execute_plan_refusals_block_apply() {
    let plan = ProvisioningPlan {
        backend_id: "fake-backend".to_string(),
        steps: vec![plan_step("A", Some(&["step-a"]), 5000)],
        refusals: vec!["prefix is not empty".to_string()],
    };
    let process = FakeProcess::new();
    let mut lines = Vec::new();
    let mut on_line = |line: &str| lines.push(line.to_string());
    let result = execute_provisioning_plan(&plan, &process, &mut on_line);
    assert!(process.spawns().is_empty());
    assert_eq!(lines, vec!["prefix is not empty".to_string()]);
    match result {
        Err(error) => {
            assert_eq!(error.code, ErrorCode::InvalidInput);
            assert_eq!(error.message, "prefix is not empty");
        }
        Ok(_) => panic!("a refused plan must not succeed"),
    }
}

fn plan_step(label: &str, spawn: Option<&[&str]>, remaining_ms: u64) -> ProvisioningStep {
    ProvisioningStep {
        label: label.to_string(),
        spawn: spawn.map(|argv| spawn_request(argv, remaining_ms)),
    }
}

fn run_plan(
    plan: &ProvisioningPlan,
    process: &FakeProcess,
) -> (Result<SetupExitCode, WeftonError>, Vec<String>) {
    let mut lines = Vec::new();
    let mut on_line = |line: &str| lines.push(line.to_string());
    let result = execute_provisioning_plan(plan, process, &mut on_line);
    (result, lines)
}

fn plan_of(steps: Vec<ProvisioningStep>, refusals: &[&str]) -> ProvisioningPlan {
    ProvisioningPlan {
        backend_id: "fake-backend".to_string(),
        steps,
        refusals: refusals.iter().map(|refusal| refusal.to_string()).collect(),
    }
}

#[test]
fn edge_plan_empty_steps_is_done() {
    let (result, lines) = run_plan(&plan_of(Vec::new(), &[]), &FakeProcess::new());
    assert!(matches!(result, Ok(SetupExitCode::Done)));
    assert!(lines.is_empty());
}

#[test]
fn edge_plan_label_text_printed_verbatim() {
    let steps = vec![
        plan_step("", None, 0),
        plan_step("   ", None, 0),
        plan_step("安装", None, 0),
    ];
    let (result, lines) = run_plan(&plan_of(steps, &[]), &FakeProcess::new());
    assert!(matches!(result, Ok(SetupExitCode::Done)));
    assert_eq!(
        lines,
        vec![
            "  1. ".to_string(),
            "  2.    ".to_string(),
            "  3. 安装".to_string()
        ]
    );
}

#[test]
fn edge_plan_duplicate_steps_each_spawn() {
    let steps = vec![
        plan_step("a", Some(&["step-a"]), 5000),
        plan_step("a", Some(&["step-a"]), 5000),
    ];
    let process = FakeProcess::new();
    let (result, _) = run_plan(&plan_of(steps, &[]), &process);
    assert!(matches!(result, Ok(SetupExitCode::Done)));
    assert_eq!(
        process.spawned_argv(),
        vec!["step-a".to_string(), "step-a".to_string()]
    );
}

#[test]
fn edge_plan_no_refusals_runs_steps() {
    let steps = vec![plan_step("A", Some(&["step-a"]), 5000)];
    let process = FakeProcess::new();
    let (result, _) = run_plan(&plan_of(steps, &[]), &process);
    assert!(matches!(result, Ok(SetupExitCode::Done)));
    assert_eq!(process.spawned_argv(), vec!["step-a".to_string()]);
}

fn refused_outcome(refusal: &str) -> (Result<SetupExitCode, WeftonError>, Vec<String>, usize) {
    let steps = vec![plan_step("A", Some(&["step-a"]), 5000)];
    let process = FakeProcess::new();
    let (result, lines) = run_plan(&plan_of(steps, &[refusal]), &process);
    (result, lines, process.spawns().len())
}

#[test]
fn edge_plan_empty_refusal_blocks() {
    let (result, lines, spawns) = refused_outcome("");
    assert_eq!(spawns, 0);
    assert_eq!(lines, vec!["".to_string()]);
    match result {
        Err(error) => {
            assert_eq!(error.code, ErrorCode::InvalidInput);
            assert_eq!(error.message, "");
        }
        Ok(_) => panic!("a refused plan must not run"),
    }
}

#[test]
fn edge_plan_whitespace_refusal_blocks() {
    let (result, lines, spawns) = refused_outcome("   ");
    assert_eq!(spawns, 0);
    assert_eq!(lines, vec!["   ".to_string()]);
    match result {
        Err(error) => {
            assert_eq!(error.code, ErrorCode::InvalidInput);
            assert_eq!(error.message, "   ");
        }
        Ok(_) => panic!("a refused plan must not run"),
    }
}

#[test]
fn edge_plan_non_ascii_refusal_blocks() {
    let (result, lines, spawns) = refused_outcome("前缀非空");
    assert_eq!(spawns, 0);
    assert_eq!(lines, vec!["前缀非空".to_string()]);
    match result {
        Err(error) => {
            assert_eq!(error.code, ErrorCode::InvalidInput);
            assert_eq!(error.message, "前缀非空");
        }
        Ok(_) => panic!("a refused plan must not run"),
    }
}

#[test]
fn edge_plan_duplicate_refusals_joined() {
    let steps = vec![plan_step("A", Some(&["step-a"]), 5000)];
    let process = FakeProcess::new();
    let (result, lines) = run_plan(&plan_of(steps, &["x", "x"]), &process);
    assert!(process.spawns().is_empty());
    assert_eq!(lines, vec!["x".to_string(), "x".to_string()]);
    match result {
        Err(error) => assert_eq!(error.message, "x; x"),
        Ok(_) => panic!("a refused plan must not run"),
    }
}

#[test]
fn edge_plan_spawn_error_propagates() {
    let steps = vec![plan_step("A", Some(&["step-a"]), 5000)];
    let process = FakeProcess {
        fail_spawn: true,
        ..FakeProcess::new()
    };
    let (result, _) = run_plan(&plan_of(steps, &[]), &process);
    match result {
        Err(error) => {
            assert_eq!(error.code, ErrorCode::IoError);
            assert_eq!(error.message, "spawn failed");
        }
        Ok(_) => panic!("a failed spawn must be an error"),
    }
}

#[test]
fn edge_probe_request_passthrough() {
    let backend = FakeBackend::new();
    backend.set_probe(Ok(probe_result(BackendProbeStatus::Supported, Vec::new())));
    match probe_isolation_backend(&backend, &probe_request()) {
        Ok(result) => assert_eq!(result.request_id, "req-probe"),
        Err(_) => panic!("a supported probe must return its result"),
    }
}
