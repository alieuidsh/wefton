use super::{safe_sync_environment, sync_platform};
use std::collections::BTreeMap;
use std::sync::Arc;
use wefton_state_ports::filesystem::FilesystemPort;

struct Never;
macro_rules! never_port {
    ($trait:path { $(fn $name:ident ($($arg:ident: $ty:ty),*) -> $ret:ty;)* }) => {
        impl $trait for Never {
            $(fn $name(&self, $($arg: $ty),*) -> $ret { panic!("unused port") })*
        }
    };
}
never_port!(wefton_state_ports::store::StatePorts {
    fn store() -> &dyn wefton_state_ports::store::StorePort;
    fn audit() -> &dyn wefton_state_ports::audit::AuditPort;
    fn filesystem() -> &dyn FilesystemPort;
    fn credentials() -> &dyn wefton_state_ports::credentials::CredentialPort;
    fn project_store(_id: &str) -> Result<&dyn wefton_state_ports::store::StorePort,
        super::WeftonError>;
});
impl wefton_execution_ports::clock::ClockPort for Never {
    fn now(&self) -> std::time::SystemTime {
        panic!("unused clock")
    }
    fn sleep(&self, _: u64) {
        panic!("unused clock")
    }
    fn reconcile_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, super::WeftonError>
    {
        panic!("unused clock")
    }
}
never_port!(wefton_execution_ports::process::ProcessPort {
    fn wait_exit(_tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline) -> Result<Option<wefton_execution_ports::process::ChildExit>,
        super::WeftonError>;
    fn spawn_detached(_request: &wefton_execution_ports::process::ProcessSpawnRequest) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        super::WeftonError>;
    fn spawn(_request: &wefton_execution_ports::process::ProcessSpawnRequest) -> Result<wefton_execution_ports::process::ChildHandle,
        super::WeftonError>;
    fn check_fresh_identity(_request: &wefton_contracts::platform_tree_records::TreeLivenessRequest) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult,
        super::WeftonError>;
    fn sample_activity(_tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity) -> Result<wefton_contracts::activity_event::ProcessActivitySample,
        super::WeftonError>;
    fn close_tree(_request: &wefton_contracts::platform_tree_records::TreeCloseRequest) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult,
        super::WeftonError>;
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
        super::WeftonError>;
});
never_port!(wefton_execution_ports::isolation_backend::IsolationBackend {
    fn engine_command(_argv: &[String],
        _timeout: std::time::Duration) -> Result<(i32,
        Vec<u8>,
        Vec<u8>),
        super::WeftonError>;
    fn probe(_request: &wefton_contracts::platform_records::BackendProbeRequest) -> Result<wefton_contracts::platform_records::BackendProbeResult,
        super::WeftonError>;
    fn spawn(_request: &wefton_contracts::platform_records::BackendSpawnRequest)
        -> wefton_contracts::platform_records::BackendLaunchResult;
    fn network_apply(_request: &wefton_contracts::platform_records::NetworkApplyRequest) -> Result<wefton_execution_ports::isolation_backend::NetworkApplyResult,
        super::WeftonError>;
    fn exec_bounded(_request: &wefton_contracts::platform_records::BoundedExecRequest) -> Result<wefton_execution_ports::isolation_backend::BoundedExecResult,
        super::WeftonError>;
});
impl crate::worktree_share::HostPathProbe for Never {
    fn real_path(&self, _: &str) -> Result<Option<String>, super::WeftonError> {
        panic!("unused probe")
    }
    fn is_directory(&self, _: &str) -> bool {
        panic!("unused probe")
    }
}

#[test]
fn constructor_retains_filtered_copy_after_source_mutation() {
    let graph = match wefton_feature_ports::compose::service_graph(1) {
        Ok(graph) => graph,
        Err(_) => panic!("graph"),
    };
    let handles = Arc::new(wefton_feature_ports::compose::service_handles(&graph));
    let never = Arc::new(Never);
    let mut source = BTreeMap::from([
        ("PATH".to_owned(), "initial".to_owned()),
        ("GIT_DIR".to_owned(), "drop".to_owned()),
    ]);
    let safe = match safe_sync_environment(&source, "linux") {
        Ok(env) => env,
        Err(_) => panic!("environment"),
    };
    let store = super::project_store(
        never.clone(),
        handles.clone(),
        never.clone(),
        never.clone(),
        (handles.clone(), handles.clone()),
        (handles, never.clone()),
        (
            never.clone(),
            (never.clone(), safe, "linux".to_owned(), never),
        ),
    );
    source.insert("PATH".to_owned(), "changed".to_owned());
    assert_eq!(
        store._sync_inputs.1.get("PATH").map(String::as_str),
        Some("initial")
    );
    assert!(!store._sync_inputs.1.contains_key("GIT_DIR"));
}

#[test]
fn filters_cloned_environment_and_maps_platforms() {
    let mut source = BTreeMap::from([
        ("GIT_A".to_owned(), "a".to_owned()),
        ("git_x".to_owned(), "x".to_owned()),
        ("Git_Y".to_owned(), "y".to_owned()),
        ("wefton_secret".to_owned(), "s".to_owned()),
        ("PATH".to_owned(), "p".to_owned()),
    ]);
    let original = source.clone();
    let Ok(linux) = safe_sync_environment(&source, "linux") else {
        panic!("linux environment")
    };
    let Ok(windows) = safe_sync_environment(&source, "win32") else {
        panic!("windows environment")
    };
    assert_eq!(source, original);
    assert!(!linux.contains_key("GIT_A"));
    assert!(linux.contains_key("git_x") && linux.contains_key("Git_Y"));
    assert!(!linux.contains_key("wefton_secret"));
    assert!(!windows.contains_key("GIT_A"));
    assert!(!windows.contains_key("git_x") && !windows.contains_key("Git_Y"));
    assert!(!windows.contains_key("wefton_secret"));
    source.insert("PATH".to_owned(), "changed".to_owned());
    assert_eq!(linux.get("PATH").map(String::as_str), Some("p"));
    assert!(matches!(
        safe_sync_environment(&BTreeMap::new(), "linux"), Ok(env) if env.is_empty()
    ));
    assert_eq!(sync_platform("windows"), "win32");
    assert_eq!(sync_platform("linux"), "linux");
    assert_eq!(sync_platform("other"), "other");
}
