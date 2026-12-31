use std::collections::BTreeMap;

use wefton_contracts::platform_records::BackendProbeStatus;
use wefton_execution_ports::process::{ProcessPort, ProcessSpawnRequest};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;

use crate::front::SetupExitCode;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProvisioningStep {
    pub label: String,
    pub spawn: Option<wefton_execution_ports::process::ProcessSpawnRequest>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProvisioningPlan {
    pub backend_id: String,
    pub steps: Vec<crate::backend::ProvisioningStep>,
    pub refusals: Vec<String>,
}

pub fn default_external_wait_ms() -> u64 {
    120_000
}

pub fn probe_isolation_backend(
    backend: &dyn wefton_execution_ports::isolation_backend::IsolationBackend,
    request: &wefton_contracts::platform_records::BackendProbeRequest,
) -> Result<
    wefton_contracts::platform_records::BackendProbeResult,
    wefton_foundation::core_error::WeftonError,
> {
    let result = backend.probe(request)?;
    let (reason, message) = match &result.status {
        BackendProbeStatus::Supported => return Ok(result),
        BackendProbeStatus::Unsupported => (
            "probe_unsupported",
            format!(
                "isolation backend {} is unsupported on this machine; {}. Setup refuses before any agent runs.",
                result.backend_id,
                fix_text(&result.fix_keys)
            ),
        ),
        BackendProbeStatus::Unconfirmed => (
            "probe_unconfirmed",
            format!(
                "the capability probe of isolation backend {} is unconfirmed: it must pass before any agent runs; {}",
                result.backend_id,
                fix_text(&result.fix_keys)
            ),
        ),
    };
    Err(fail(ErrorCode::Unsupported, &message, reason))
}

pub fn execute_provisioning_plan(
    plan: &crate::backend::ProvisioningPlan,
    process: &dyn wefton_execution_ports::process::ProcessPort,
    on_line: &mut dyn FnMut(&str),
) -> Result<crate::front::SetupExitCode, wefton_foundation::core_error::WeftonError> {
    if !plan.refusals.is_empty() {
        for refusal in &plan.refusals {
            on_line(refusal);
        }
        return Err(fail(
            ErrorCode::InvalidInput,
            &plan.refusals.join("; "),
            "apply_refused",
        ));
    }
    for (index, step) in plan.steps.iter().enumerate() {
        on_line(&format!("  {}. {}", index + 1, step.label));
        let Some(request) = &step.spawn else {
            continue;
        };
        let run = run_step(process, request)?;
        if run.exit_code != Some(0) {
            let command = format!("{} {}", request.command, request.argv.join(" "));
            return Err(step_failure(
                &step.label,
                &run,
                request.deadline.remaining_ms,
                &command,
                "",
            ));
        }
    }
    Ok(SetupExitCode::Done)
}

struct StepRun {
    exit_code: Option<i32>,
    signal: Option<String>,
    timed_out: bool,
}

fn fail(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    wefton_error(code, message, &details, &held_value_registry())
}

fn fix_text(fix_keys: &[String]) -> String {
    if fix_keys.is_empty() {
        "no fix key was reported".to_string()
    } else {
        format!("fix keys: {}", fix_keys.join(", "))
    }
}

fn run_step(
    process: &dyn ProcessPort,
    request: &ProcessSpawnRequest,
) -> Result<StepRun, WeftonError> {
    let outcome = wefton_execution_ports::bounded_run::run_port_completed(process, request)?;
    if outcome.cleanup != wefton_execution_ports::bounded_run::BoundedCleanup::VerifiedDead {
        return Err(fail(
            ErrorCode::IoError,
            "setup step cleanup unconfirmed; a process may remain",
            "step_cleanup_unconfirmed",
        ));
    }
    Ok(StepRun {
        exit_code: outcome.exit_code,
        signal: outcome.signal,
        timed_out: outcome.timed_out,
    })
}

fn step_failure(
    subject: &str,
    run: &StepRun,
    bound_ms: u64,
    command: &str,
    note: &str,
) -> WeftonError {
    let (reason, message) = if run.timed_out {
        (
            "step_timeout",
            format!(
                "{subject} timed out after {} s and was stopped{note}: {command}",
                bound_ms / 1000
            ),
        )
    } else if let Some(signal) = run.signal.as_deref().filter(|signal| !signal.is_empty()) {
        (
            "step_signal",
            format!("{subject} was stopped by signal {signal}. Run it by hand: {command}"),
        )
    } else {
        let code = run
            .exit_code
            .map_or_else(|| "unknown".to_string(), |code| code.to_string());
        (
            "step_failed",
            format!("{subject} failed (exit {code}): {command}"),
        )
    };
    fail(ErrorCode::IoError, &message, reason)
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) mod unconfirmed_tests {
    use super::*;
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
    use wefton_contracts::platform_tree_records::{
        AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism, TreeCloseResult,
        TreeCloseStatus, TreeLivenessRequest, TreeLivenessResult,
    };
    use wefton_execution_ports::process::{ChildExit, ChildHandle};

    pub(crate) struct Unconfirmed;
    impl ProcessPort for Unconfirmed {
        fn wait_exit(
            &self,
            _tree: &ProcessTreeIdentity,
            _deadline: &PlatformDeadline,
        ) -> Result<Option<ChildExit>, WeftonError> {
            Ok(Some(ChildExit {
                exit_code: Some(0),
                signal: None,
            }))
        }
        fn spawn_detached(
            &self,
            _request: &ProcessSpawnRequest,
        ) -> Result<ProcessTreeIdentity, WeftonError> {
            Err(fail(ErrorCode::Unsupported, "no spawn", "unsupported"))
        }
        fn spawn(&self, request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
            let _ = request;
            Ok(ChildHandle {
                tree: ProcessTreeIdentity {
                    interface_revision: String::new(),
                    schema_version: 0,
                    request_id: String::new(),
                    scope: wefton_contracts::platform_records::PlatformScope {
                        os: String::new(),
                        user_identity: String::new(),
                        data_dir_identity: String::new(),
                        project_id: None,
                    },
                    reason_code: String::new(),
                    tree_id: "unconfirmed".into(),
                    work_identity_ref: String::new(),
                    owner_epoch: 0,
                    boot_identity: String::new(),
                    root_pid: 0,
                    root_start_identity: String::new(),
                    supervision_ref: String::new(),
                    supervision_mechanism: SupervisionMechanism::Job,
                    assignment_status: AssignmentStatus::NotApplicable,
                    mechanism_evidence_ref: String::new(),
                    lifecycle_claim_ref: String::new(),
                    backend_invocation_id: String::new(),
                    launch_version_ref: String::new(),
                    created_at: std::time::SystemTime::UNIX_EPOCH,
                    last_verified_at: std::time::SystemTime::UNIX_EPOCH,
                },
                stdin: Box::new(std::io::sink()),
                stdout: Box::new(std::io::Cursor::new(Vec::new())),
                stderr: Box::new(std::io::empty()),
            })
        }
        fn check_fresh_identity(
            &self,
            _request: &TreeLivenessRequest,
        ) -> Result<TreeLivenessResult, WeftonError> {
            Err(fail(ErrorCode::Unsupported, "no identity", "unsupported"))
        }
        fn sample_activity(
            &self,
            _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
            Err(fail(ErrorCode::Unsupported, "no activity", "unsupported"))
        }
        fn close_tree(
            &self,
            request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
        ) -> Result<TreeCloseResult, WeftonError> {
            Ok(TreeCloseResult {
                interface_revision: request.interface_revision.clone(),
                schema_version: request.schema_version,
                request_id: request.request_id.clone(),
                scope: request.scope.clone(),
                reason_code: request.reason_code.clone(),
                status: TreeCloseStatus::CleanupUnconfirmed,
                tree_id: request.tree.tree_id.clone(),
                verified_scopes: Vec::new(),
                unconfirmed_scopes: vec![request.tree.supervision_ref.clone()],
                exit_code: None,
                signal: None,
                pending_operation_id: None,
            })
        }
    }

    #[test]
    fn unconfirmed_close_is_an_error_even_with_zero_exit() {
        let request = ProcessSpawnRequest {
            controls: wefton_execution_ports::process::SpawnControls::none(),
            command: "stub".into(),
            argv: Vec::new(),
            cwd: std::path::PathBuf::from("/tmp"),
            environment: Default::default(),
            deadline: PlatformDeadline {
                operation_id: "unconfirmed".into(),
                phase: "step".into(),
                remaining_ms: 300,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            },
        };
        let result = run_step(&Unconfirmed, &request);
        assert!(matches!(result, Err(error) if error.message.contains("cleanup unconfirmed")));
    }
}
