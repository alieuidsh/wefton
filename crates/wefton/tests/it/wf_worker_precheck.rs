#![cfg(target_os = "linux")]

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use wefton_contracts::{platform_records as pr, platform_tree_records as tr, turn_contract as tc};
use wefton_execution_ports::{
    isolation_backend::{
        BoundedExecResult, CheckExecutionRequest, CheckExecutionResult, CheckOutputCallback,
        IsolationBackend, NetworkApplyResult,
    },
    process::ChildExit,
    transport::{RuntimeOpenRequest, TransportPort},
};
use wefton_feature_ports::{
    commands::GlobalContext,
    compose::ServiceHandles,
    sessions::{SessionHostRequest, SessionService},
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_review::check_plan::CheckEnvironmentPort;
use wefton_state_ports::store::{InsertRecord, StatePorts, StorePort};
use wefton_storage::st_store::{FileStore, FileStoreOptions, open_file_store};

const PROJECT: &str = "proj_00000000000000000000000000000101";
const OTHER_PROJECT: &str = "proj_00000000000000000000000000000102";
const LEADER: &str = "agent_00000000000000000000000000000201";
const WORKER: &str = "agent_00000000000000000000000000000202";
const REVIEWER: &str = "agent_00000000000000000000000000000203";
const WORKER_SESSION: &str = "agent_00000000000000000000000000000204";
const WORKER_ACTOR: &str = "agent:agent_00000000000000000000000000000202";
const WORKER_SESSION_ACTOR: &str = "agent:agent_00000000000000000000000000000204";

type RecordedCmdCalls = Arc<Mutex<Vec<(Vec<String>, PathBuf)>>>;

#[derive(Clone)]
struct RecordingCmdBackend {
    calls: RecordedCmdCalls,
    missing_target: Option<String>,
}

impl RecordingCmdBackend {
    fn new() -> Self {
        Self {
            calls: Arc::new(Mutex::new(Vec::new())),
            missing_target: None,
        }
    }

    fn with_missing_target(target: impl Into<String>) -> Self {
        Self {
            calls: Arc::new(Mutex::new(Vec::new())),
            missing_target: Some(target.into()),
        }
    }

    fn count(&self, check_exe: &str, step_match: &str) -> usize {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(argv, _)| {
                argv.first().is_some_and(|e| e == check_exe)
                    && argv.iter().any(|a| a.contains(step_match))
            })
            .count()
    }
}

fn supported_probe(digest: &str) -> pr::BackendProbeResult {
    pr::BackendProbeResult {
        interface_revision: pr::interface_revision(),
        schema_version: pr::schema_version(),
        request_id: "wf-check-probe".into(),
        scope: pr::PlatformScope {
            os: "linux".into(),
            user_identity: "worker".into(),
            data_dir_identity: "/tmp".into(),
            project_id: None,
        },
        reason_code: "ok".into(),
        status: pr::BackendProbeStatus::Supported,
        backend_id: "recording-cmd-backend".into(),
        observed_integration: None,
        os_version: None,
        interactive_session: pr::InteractiveSessionStatus::Unconfirmed,
        capabilities: vec![pr::EnforcementCapabilityEvidence {
            name: "check_namespaces_and_shell".into(),
            level: pr::EnforcementCapabilityLevel::Native,
            evidence_ref: digest.into(),
            preserved_gpu_semantics: vec![],
        }],
        observed_at: SystemTime::UNIX_EPOCH,
        fix_keys: vec![],
    }
}

impl IsolationBackend for RecordingCmdBackend {
    fn engine_command(
        &self,
        _argv: &[String],
        _timeout: Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "engine_command unused".into(),
            details: Default::default(),
        })
    }

    fn probe(
        &self,
        request: &pr::BackendProbeRequest,
    ) -> Result<pr::BackendProbeResult, WeftonError> {
        let mut res = supported_probe("wf-check-img-v1");
        res.request_id = request.request_id.clone();
        res.scope = request.scope.clone();
        Ok(res)
    }

    fn spawn(&self, _request: &pr::BackendSpawnRequest) -> pr::BackendLaunchResult {
        unreachable!("spawn unused in check-only test backend")
    }

    fn network_apply(
        &self,
        _request: &pr::NetworkApplyRequest,
    ) -> Result<NetworkApplyResult, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "network_apply unused".into(),
            details: Default::default(),
        })
    }

    fn exec_bounded(
        &self,
        _request: &pr::BoundedExecRequest,
    ) -> Result<BoundedExecResult, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "exec_bounded unused".into(),
            details: Default::default(),
        })
    }

    fn run_check(
        &self,
        request: &CheckExecutionRequest,
        _clock: &dyn wefton_execution_ports::clock::ClockPort,
        _cancel: &dyn Fn() -> Result<bool, WeftonError>,
        on_output: &mut CheckOutputCallback<'_>,
    ) -> Result<CheckExecutionResult, WeftonError> {
        self.calls
            .lock()
            .unwrap()
            .push((request.argv.clone(), request.copy_path.clone()));
        let work_dir = if request.cwd.as_os_str().is_empty() || request.cwd == Path::new(".") {
            request.copy_path.clone()
        } else {
            request.copy_path.join(&request.cwd)
        };
        if let Some(target) = self.missing_target.as_deref()
            && request.argv.first().map(String::as_str) == Some("cargo")
            && request.argv.iter().any(|arg| arg == target)
        {
            return Err(WeftonError {
                code: ErrorCode::Unsupported,
                message: format!(
                    "check names a Rust target this toolchain does not carry ({target})"
                ),
                details: BTreeMap::from([(
                    "reason".into(),
                    JsonValue::String("check_cargo_target_unavailable".into()),
                )]),
            });
        }
        let argv = request.argv.clone();
        let mut cmd = wefton_testkit::command_from(&argv[0]);
        cmd.args(&argv[1..]).current_dir(&work_dir);
        if argv.first().map(String::as_str) == Some("cargo") {
            let target_dir = request.copy_path.join(".wefton-target");
            cmd.env("CARGO_TARGET_DIR", &target_dir);
            cmd.env("CARGO_NET_OFFLINE", "true");
        }
        let output = cmd.output().map_err(|e| WeftonError {
            code: ErrorCode::IoError,
            message: e.to_string(),
            details: Default::default(),
        })?;
        if !output.stdout.is_empty() {
            on_output(false, &output.stdout)?;
        }
        if !output.stderr.is_empty() {
            on_output(true, &output.stderr)?;
        }
        let scope = pr::PlatformScope {
            os: "linux".into(),
            user_identity: "worker".into(),
            data_dir_identity: request.copy_path.to_string_lossy().into_owned(),
            project_id: None,
        };
        let tree_id = format!("tree-{}", self.calls.lock().unwrap().len());
        let tree = tr::ProcessTreeIdentity {
            interface_revision: pr::interface_revision(),
            schema_version: pr::schema_version(),
            request_id: "wf-check-exec".into(),
            scope: scope.clone(),
            reason_code: String::new(),
            tree_id: tree_id.clone(),
            work_identity_ref: "copy".into(),
            owner_epoch: 1,
            boot_identity: "boot".into(),
            root_pid: 1,
            root_start_identity: "1".into(),
            supervision_ref: "proc".into(),
            supervision_mechanism: tr::SupervisionMechanism::ProcessGroup,
            assignment_status: tr::AssignmentStatus::Verified,
            mechanism_evidence_ref: "proc".into(),
            lifecycle_claim_ref: "claim".into(),
            backend_invocation_id: "inv".into(),
            launch_version_ref: "1".into(),
            created_at: SystemTime::UNIX_EPOCH,
            last_verified_at: SystemTime::UNIX_EPOCH,
        };
        let closure = tr::TreeCloseResult {
            interface_revision: pr::interface_revision(),
            schema_version: pr::schema_version(),
            request_id: "wf-check-exec".into(),
            scope,
            reason_code: String::new(),
            status: tr::TreeCloseStatus::VerifiedDead,
            tree_id: tree_id.clone(),
            verified_scopes: vec![tree_id],
            unconfirmed_scopes: vec![],
            exit_code: output.status.code(),
            signal: None,
            pending_operation_id: None,
        };
        Ok(CheckExecutionResult {
            kind: request.kind.clone(),
            started_at: Some(SystemTime::UNIX_EPOCH),
            tree: Some(tree),
            closure: Some(closure),
            exit: Some(ChildExit {
                exit_code: output.status.code(),
                signal: None,
            }),
            timed_out: false,
            cancelled: false,
            error: None,
            facts: None,
            applied: None,
        })
    }
}

struct ScriptedReplyTransport {
    reply: Arc<Mutex<String>>,
    calls: Arc<Mutex<Vec<String>>>,
}

impl TransportPort for ScriptedReplyTransport {
    fn runtime_id(&self) -> Option<&str> {
        Some("openai.codex")
    }

    fn open_runtime(&self, req: &RuntimeOpenRequest) -> Result<String, WeftonError> {
        Ok(format!("rt-{}", req.scope.session_id))
    }

    fn send_turn(
        &self,
        req: &tc::TurnRequest,
        on_event: &mut dyn FnMut(tc::TurnEvent),
    ) -> Result<tc::TurnResult, WeftonError> {
        let reply =
            if req.text.contains("implement t-session") || req.text.contains("retry t-session") {
                self.reply.lock().unwrap().clone()
            } else {
                "acknowledged".into()
            };
        self.calls.lock().unwrap().push(req.message_id.clone());
        on_event(tc::TurnEvent {
            turn_id: req.turn_id.clone(),
            runtime_session_id: req.runtime_session_id.clone(),
            request_message_ids: vec![req.message_id.clone()],
            observed_at: SystemTime::UNIX_EPOCH,
            event: tc::TurnEventKind::Completed {
                reply: reply.clone(),
            },
        });
        Ok(tc::TurnResult {
            failure_class: None,
            failure_detail: None,
            failure_retry_after_ms: None,
            quota_windows: Vec::new(),
            refusals: Vec::new(),
            ok: true,
            status: tc::TurnStatus::Completed,
            reply: Some(reply),
            reason: None,
            turn_id: req.turn_id.clone(),
            runtime_session_id: req.runtime_session_id.clone(),
            request_message_ids: vec![req.message_id.clone()],
            addressed_message_ids: vec![req.message_id.clone()],
            duration_ms: 5,
            exit_code: Some(0),
            os_error_code: None,
            cleanup: tc::CleanupStatus::VerifiedStopped,
            usage: None,
        })
    }

    fn send_turn_with_acceptance(
        &self,
        req: &tc::TurnRequest,
        on_accept: &mut dyn FnMut(&str) -> Result<(), WeftonError>,
        on_event: &mut dyn FnMut(tc::TurnEvent),
    ) -> Result<tc::TurnResult, WeftonError> {
        on_accept(&req.turn_id)?;
        self.send_turn(req, on_event)
    }

    fn steer(
        &self,
        _req: &wefton_contracts::steer::SteerRequest,
    ) -> Result<wefton_contracts::steer::SteerOutcome, WeftonError> {
        Ok(wefton_contracts::steer::SteerOutcome {
            status: wefton_contracts::steer::SteerStatus::NotActive,
            turn_id: None,
        })
    }

    fn interrupt(&self, req: &tc::CancellationRequest) -> Result<tc::TurnResult, WeftonError> {
        Ok(tc::TurnResult {
            failure_class: None,
            failure_detail: None,
            failure_retry_after_ms: None,
            quota_windows: Vec::new(),
            refusals: Vec::new(),
            ok: false,
            status: tc::TurnStatus::Cancelled,
            reply: None,
            reason: Some("cancelled".into()),
            turn_id: req.turn_id.clone(),
            runtime_session_id: "rt-session-1".into(),
            request_message_ids: Vec::new(),
            addressed_message_ids: Vec::new(),
            duration_ms: 1,
            exit_code: None,
            os_error_code: None,
            cleanup: tc::CleanupStatus::VerifiedStopped,
            usage: None,
        })
    }

    fn resume_runtime(
        &self,
        session_id: &str,
        _: &RuntimeOpenRequest,
    ) -> Result<String, WeftonError> {
        Ok(session_id.to_owned())
    }

    fn drain(&self, req: &tc::CloseRequest) -> tc::CloseResult {
        tc::CloseResult {
            runtime_session_id: req.runtime_session_id.clone(),
            cleanup: tc::CleanupStatus::VerifiedStopped,
            reason: None,
        }
    }
}

pub(super) fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .env("LC_ALL", "C")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .args(args)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?} in {}: {}",
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

pub(super) fn open_store(dir: &Path) -> FileStore {
    open_file_store(FileStoreOptions {
        dir: dir.to_path_buf(),
        lock_timeout: Duration::from_secs(10),
        max_cache_bytes: 0,
    })
}

pub(super) fn insert_json(store: &dyn StorePort, collection: &str, id: &str, body: Value) {
    let JsonValue::Object(fields) =
        wefton_storage::st_state_files::parse_json_text(&body.to_string()).unwrap()
    else {
        unreachable!()
    };
    store
        .insert(
            collection,
            &InsertRecord {
                id: id.into(),
                fields,
            },
        )
        .unwrap();
}

fn env_factory(backend: Arc<RecordingCmdBackend>) -> wefton::task_close::CheckEnvFactory {
    Arc::new(move |data_dir: &Path, state: Arc<dyn StatePorts>| {
        wefton::host_check_environment_with_override(
            data_dir,
            state,
            backend.clone(),
            supported_probe("wf-check-img-v1"),
        )
    })
}

fn global_ctx(data_dir: &Path, actor: Option<&str>, project: Option<&str>) -> GlobalContext {
    GlobalContext {
        data_dir: data_dir.to_path_buf(),
        data_source: "test".into(),
        actor: actor.map(str::to_owned),
        project: project.map(str::to_owned),
        json_output: true,
        platform: "linux".into(),
    }
}

fn run_task_cli(
    data_dir: &Path,
    factory: &wefton::task_close::CheckEnvFactory,
    args: &[&str],
    stdin: Option<&[u8]>,
) -> Result<(wefton_cli::cli_output::ExitCode, String), WeftonError> {
    run_task_cli_as(data_dir, factory, WORKER_ACTOR, args, stdin)
}

fn run_task_cli_as(
    data_dir: &Path,
    factory: &wefton::task_close::CheckEnvFactory,
    actor: &str,
    args: &[&str],
    stdin: Option<&[u8]>,
) -> Result<(wefton_cli::cli_output::ExitCode, String), WeftonError> {
    let owned: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
    let mut out = Vec::new();
    let code = wefton::task_close::dispatch_with_env(
        &owned,
        &global_ctx(data_dir, Some(actor), Some(PROJECT)),
        Some(factory.clone()),
        stdin,
        &mut out,
    )?;
    Ok((code, String::from_utf8_lossy(&out).into_owned()))
}

pub(super) fn setup_git_repo(dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["config", "user.name", "Worker"]);
    git(dir, &["config", "user.email", "worker@example.com"]);
}

pub(super) fn clone_worker_copy(repo: &Path, dst: &Path, branch: &str) {
    git(
        repo.parent().unwrap(),
        &["clone", "-q", repo.to_str().unwrap(), dst.to_str().unwrap()],
    );
    git(dst, &["config", "user.name", "Worker"]);
    git(dst, &["config", "user.email", "worker@example.com"]);
    git(dst, &["checkout", "-qb", branch]);
}

#[path = "wf_precheck_cross.rs"]
mod cross;
#[path = "wf_precheck_report.rs"]
mod report;
#[path = "wf_restack_report.rs"]
mod round4;
