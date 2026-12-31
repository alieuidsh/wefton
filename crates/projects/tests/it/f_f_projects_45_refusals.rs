//! ACCEPTANCE:

use std::collections::BTreeMap;
use std::sync::Arc;
use wefton_feature_ports::projects::ProjectService;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::filesystem::FilesystemPort;

struct Never;

macro_rules! never_port {
    ($trait:path { $(fn $name:ident ($($arg:ident: $ty:ty),*) -> $ret:ty;)* }) => {
        impl $trait for Never {
            $(fn $name(&self, $($arg: $ty),*) -> $ret { panic!("refusal test reached a dormant owner") })*
        }
    };
}

never_port!(wefton_state_ports::store::StatePorts {
    fn store() -> &dyn wefton_state_ports::store::StorePort;
    fn audit() -> &dyn wefton_state_ports::audit::AuditPort;
    fn filesystem() -> &dyn FilesystemPort;
    fn credentials() -> &dyn wefton_state_ports::credentials::CredentialPort;
    fn project_store(_id: &str) -> Result<&dyn wefton_state_ports::store::StorePort,
        WeftonError>;
});
never_port!(wefton_execution_ports::clock::ClockPort {
    fn now() -> std::time::SystemTime;
    fn sleep(_secs: u64) -> ();
    fn reconcile_clock(_op: &wefton_contracts::platform_policy_records::OperationClock) -> Result<
        wefton_contracts::platform_policy_records::ClockReconcileResult,
        WeftonError>;
});
never_port!(wefton_execution_ports::process::ProcessPort {
    fn wait_exit(_tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline) -> Result<Option<wefton_execution_ports::process::ChildExit>,
        WeftonError>;
    fn spawn_detached(_request: &wefton_execution_ports::process::ProcessSpawnRequest) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        WeftonError>;
    fn spawn(_request: &wefton_execution_ports::process::ProcessSpawnRequest) -> Result<wefton_execution_ports::process::ChildHandle,
        WeftonError>;
    fn check_fresh_identity(_request: &wefton_contracts::platform_tree_records::TreeLivenessRequest) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult,
        WeftonError>;
    fn sample_activity(_tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity) -> Result<wefton_contracts::activity_event::ProcessActivitySample,
        WeftonError>;
    fn close_tree(_request: &wefton_contracts::platform_tree_records::TreeCloseRequest) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult,
        WeftonError>;
});
never_port!(wefton_execution_ports::process::StatusExclusionPort {
    fn exclude_from_status(_repo: &std::path::Path,
        _entry: &str,
        _git: &wefton_foundation::git_repo::GitRepo) -> wefton_execution_ports::process::StatusExcludeOutcome;
});
never_port!(wefton_execution_ports::process::GitRunPort {
    fn run_git(_cwd: &std::path::Path,
        _args: &[String],
        _env: &wefton_contracts::child_env::ChildEnvironment,
        _input: Option<&[u8]>,
        _repo: &wefton_foundation::git_repo::GitRepo) -> Result<wefton_execution_ports::process::GitRunOutput,
        WeftonError>;
});
never_port!(wefton_execution_ports::isolation_backend::IsolationBackend {
    fn engine_command(_argv: &[String],
        _timeout: std::time::Duration) -> Result<(i32,
        Vec<u8>,
        Vec<u8>),
        WeftonError>;
    fn probe(_request: &wefton_contracts::platform_records::BackendProbeRequest) -> Result<wefton_contracts::platform_records::BackendProbeResult,
        WeftonError>;
    fn spawn(_request: &wefton_contracts::platform_records::BackendSpawnRequest)
        -> wefton_contracts::platform_records::BackendLaunchResult;
    fn network_apply(_request: &wefton_contracts::platform_records::NetworkApplyRequest) -> Result<wefton_execution_ports::isolation_backend::NetworkApplyResult,
        WeftonError>;
    fn exec_bounded(_request: &wefton_contracts::platform_records::BoundedExecRequest) -> Result<wefton_execution_ports::isolation_backend::BoundedExecResult,
        WeftonError>;
});
never_port!(wefton_feature_ports::agents::AgentService {
    fn roster(_project_id: &str) -> Result<Vec<wefton_feature_ports::agents::AgentRosterEntry>,
        WeftonError>;
    fn current_leader(_project_id: &str) -> Result<Option<String>,
        WeftonError>;
    fn admitted_work(_project_id: &str) -> Result<Vec<wefton_feature_ports::agents::AdmittedWorkSummary>,
        WeftonError>;
    fn bindings(_project_id: &str) -> Result<Vec<wefton_contracts::usage_records::UsageBinding>,
        WeftonError>;
    fn capabilities(_runtime_id: &str) -> Result<Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>,
        WeftonError>;
    fn wait_agent_lock(_request: &wefton_feature_ports::agents::AgentLockRequest,
        _wait: std::time::Duration) -> Result<Box<dyn wefton_feature_ports::agents::AgentLockHandle>,
        WeftonError>;
    fn get_agent(_agent_id: &str) -> Result<wefton_foundation::core_error::JsonValue,
        WeftonError>;
    fn resolve_agent_id(_reference: &str,
        _project_id: Option<&str>) -> Result<String,
        WeftonError>;
    fn list_agent_rows(_project_id: &str,
        _status: Option<&str>,
        _role: Option<&str>,
        _all: bool) -> Result<Vec<wefton_foundation::core_error::JsonValue>,
        WeftonError>;
    fn spawn_agent(_request: &wefton_feature_ports::agents::SpawnRequest) -> Result<wefton_foundation::core_error::JsonValue,
        WeftonError>;
    fn spawn_agent_for_request(_request: &wefton_feature_ports::agents::SpawnRequest,
        _request_id: &str) -> Result<wefton_foundation::core_error::JsonValue,
        WeftonError>;
    fn retire_agent(_request: &wefton_feature_ports::agents::RetireRequest) -> Result<Vec<wefton_foundation::core_error::JsonValue>,
        WeftonError>;
    fn get_agent_refs(_agent_id: &str) -> Result<Vec<wefton_foundation::core_error::JsonValue>,
        WeftonError>;
    fn inspect_agent(_agent_id: &str,
        _limit: u32) -> Result<wefton_foundation::core_error::JsonValue,
        WeftonError>;
    fn leader_status(_project_id: &str) -> Result<wefton_foundation::core_error::JsonValue,
        WeftonError>;
    fn transfer_leadership(_project_id: &str,
        _actor: &str,
        _target_agent_id: &str,
        _expected_epoch: u64) -> Result<wefton_foundation::core_error::JsonValue,
        WeftonError>;
    fn insights_for(_project_id: &str,
        _actor: &str,
        _since: Option<&str>,
        _group_by: &[String],
        _min_sample: u64) -> Result<wefton_foundation::core_error::JsonValue,
        WeftonError>;
    fn say_agent(_request: &wefton_feature_ports::messages::SayRequest) -> Result<wefton_foundation::core_error::JsonValue,
        WeftonError>;
    fn ask_agent(_request: &wefton_feature_ports::sessions::AskRequest) -> Result<wefton_foundation::core_error::JsonValue,
        WeftonError>;
    fn begin_ask(_request: &wefton_feature_ports::sessions::AskRequest) -> Result<wefton_foundation::core_error::JsonValue,
        WeftonError>;
    fn claimed_spawn(_project_id: &str,
        _request_id: &str,
        _actor: &str) -> Result<Option<String>,
        WeftonError>;
    fn wait_run(_run_id: &str,
        _timeout: std::time::Duration) -> Result<wefton_foundation::core_error::JsonValue,
        WeftonError>;
    fn agent_runs(_agent: Option<&str>,
        _project_id: Option<&str>,
        _finalize: Option<&str>,
        _actor: Option<&str>,
        _force: bool,
        _reason: Option<&str>) -> Result<Vec<wefton_foundation::core_error::JsonValue>,
        WeftonError>;
    fn request_status(_project_id: &str,
        _request_message_id: &str) -> Result<wefton_foundation::core_error::JsonValue,
        WeftonError>;
    fn runner_status(_project_id: &str,
        _actor: &str) -> Result<wefton_foundation::core_error::JsonValue,
        WeftonError>;
    fn active_worktree_count(_project_id: &str) -> Result<usize,
        WeftonError>;
});
never_port!(wefton_feature_ports::isolation::LaunchAuthorization {
    fn authorize(_policy: &wefton_contracts::platform_policy_records::EffectivePolicy) -> Result<
        wefton_contracts::platform_policy_records::PolicyDecisionResult,
        WeftonError>;
    fn authorize_scoped(_policy: &wefton_contracts::platform_policy_records::EffectivePolicy,
        _scope: &wefton_contracts::launch_scope::LaunchScope) -> Result<
        wefton_contracts::platform_policy_records::PolicyDecisionResult,
        WeftonError>;
    fn authorize_retained(_policy: &wefton_contracts::platform_policy_records::EffectivePolicy,
        _scope: &wefton_contracts::launch_scope::LaunchScope,
        _owner: &dyn wefton_feature_ports::isolation::RetainedLaunchOwner,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline) -> Result<
        wefton_contracts::platform_policy_records::PolicyDecisionResult,
        WeftonError>;
    fn authorize_recovery(_request: &wefton_contracts::platform_policy_records::RecoveryPolicyRequest) -> Result<
        wefton_contracts::platform_policy_records::PolicyDecisionResult,
        WeftonError>;
});
never_port!(wefton_feature_ports::intake::EffectAuthorization {
    fn authorize_effect(_principal: &str,
        _operation: &str,
        _scope: &wefton_feature_ports::intake::EffectScope) -> Result<wefton_feature_ports::intake::EffectEvidence,
        WeftonError>;
    fn with_effect(_evidence: &wefton_feature_ports::intake::EffectEvidence,
        _principal: &str,
        _operation: &str,
        _scope: &wefton_feature_ports::intake::EffectScope,
        _effect: &mut dyn FnMut() -> Result<(), WeftonError>) -> Result<(),
        WeftonError>;
    fn with_native_writer(_evidence: &wefton_feature_ports::intake::EffectEvidence,
        _principal: &str,
        _scope: &wefton_feature_ports::intake::EffectScope,
        _read_scopes: &[wefton_feature_ports::intake::EffectScope],
        _spawn: &mut dyn FnMut() -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity,
            WeftonError>) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        WeftonError>;
});
never_port!(wefton_feature_ports::isolation::IsolationService {
    fn authorize_launch(_request: &wefton_contracts::platform_records::BackendSpawnRequest) -> Result<wefton_feature_ports::isolation::AuthorizedLaunch,
        WeftonError>;
    fn authorize_launch_retained(_request: &wefton_contracts::platform_records::BackendSpawnRequest,
        _owner: &dyn wefton_feature_ports::isolation::RetainedLaunchOwner) -> Result<wefton_feature_ports::isolation::AuthorizedLaunch,
        WeftonError>;
    fn prepare_mount(_plan: &wefton_feature_ports::isolation::MountPlan) -> Result<wefton_feature_ports::isolation::MountPlan,
        WeftonError>;
    fn credential_context(_project_id: &str) -> Result<wefton_contracts::usage_records::UsageLaunchContext,
        WeftonError>;
    fn egress_plan(_project_id: &str) -> Result<wefton_feature_ports::isolation::EgressPlan,
        WeftonError>;
    fn launch_context(_project_id: &str) -> Result<wefton_contracts::usage_records::UsageLaunchContext,
        WeftonError>;
});

impl wefton_projects::worktree_share::HostPathProbe for Never {
    fn real_path(&self, _path: &str) -> Result<Option<String>, WeftonError> {
        panic!("refusal test reached a dormant owner")
    }
    fn is_directory(&self, _path: &str) -> bool {
        panic!("refusal test reached a dormant owner")
    }
    fn filesystem(&self) -> Option<&dyn FilesystemPort> {
        panic!("refusal test reached a dormant owner")
    }
}

fn store() -> wefton_projects::project_store::ProjectStore {
    let never = Arc::new(Never);
    wefton_projects::project_store::project_store(
        never.clone(),
        never.clone(),
        never.clone(),
        never.clone(),
        (never.clone(), never.clone()),
        (never.clone(), never.clone()),
        (
            never.clone(),
            (
                never.clone(),
                BTreeMap::new(),
                "linux".to_owned(),
                never.clone(),
            ),
        ),
    )
}

fn remove_tree(path: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut stack = vec![path.to_path_buf()];
        while let Some(cur) = stack.pop() {
            let Ok(meta) = std::fs::symlink_metadata(&cur) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                let _ = std::fs::set_permissions(&cur, std::fs::Permissions::from_mode(0o755));
                if let Ok(rd) = std::fs::read_dir(&cur) {
                    for e in rd.flatten() {
                        stack.push(e.path());
                    }
                }
            }
        }
    }
    let _ = std::fs::remove_dir_all(path);
    let _ = std::fs::remove_file(path);
}

struct TempRoot(std::path::PathBuf);
impl TempRoot {
    fn new(prefix: &str) -> Self {
        let parent = std::env::temp_dir();
        let pid = std::process::id();
        for suffix in 0..1000 {
            let path = parent.join(format!("{prefix}-{pid}-{suffix}"));
            match std::fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create fixture directory: {error}"),
            }
        }
        panic!(
            "1000 fixture directories already exist for {prefix}-{pid} in {}",
            parent.display()
        )
    }
}
impl std::ops::Deref for TempRoot {
    type Target = std::path::Path;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl Drop for TempRoot {
    fn drop(&mut self) {
        remove_tree(&self.0);
    }
}

fn temp_dir_with_space_and_cjk() -> TempRoot {
    let temp = TempRoot::new("wefton f-projects-45 專案");
    let dir = temp.0.clone();
    println!("store refusal temp dir: {}", dir.display());
    temp
}

fn assert_not_in_first_release(error: &WeftonError, reason: &str) {
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(
        error.message.contains("not supported in this release"),
        "unexpected message: {}",
        error.message
    );
    assert!(
        error.message.contains("本版本尚不支援"),
        "missing zh-TW wording: {}",
        error.message
    );
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(reason.to_owned()))
    );
}

#[test]
fn project_active_worktree_count_not_in_first_release() {
    let _dir = temp_dir_with_space_and_cjk();
    let store = store();
    for project_id in ["project-1", "", "missing-Ω-專案"] {
        let result = ProjectService::active_worktree_count(&store, project_id);
        let error = match result {
            Err(error) => error,
            Ok(_) => panic!("active_worktree_count must refuse instead of counting"),
        };
        assert_not_in_first_release(&error, "project_active_worktree_count_not_in_first_release");
    }
}
