#[path = "u_c4_projects_d_project_store_stubs.rs"]
mod stubs;
use std::sync::{Arc, Mutex, atomic::AtomicUsize};
use wefton_feature_ports::projects::*;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_projects::worktree_sync::{
    SyncRequest, SyncResult, SyncStatus, sync_worktree_git, worktree_sync,
};

struct Projects {
    calls: Mutex<Vec<WorkerGitSyncRequest>>,
    result: Result<WorkerGitSyncResult, WeftonError>,
}
fn unused<T>() -> Result<T, WeftonError> {
    Err(WeftonError {
        code: ErrorCode::Unsupported,
        message: "unused".into(),
        details: Default::default(),
    })
}
impl ProjectService for Projects {
    fn projects(&self) -> Result<Vec<ProjectRecord>, WeftonError> {
        unused()
    }
    fn worktrees(&self, _: &str) -> Result<Vec<WorktreeRecord>, WeftonError> {
        unused()
    }
    fn select_environment(&self, _: &str) -> Result<EnvironmentSelection, WeftonError> {
        unused()
    }
    fn set_sandbox(
        &self,
        _: &SandboxSetRequest,
        _: Option<&mut SandboxMutation>,
    ) -> Result<ProjectSandbox, WeftonError> {
        unused()
    }
    fn active_worktree_count(&self, _: &str) -> Result<usize, WeftonError> {
        unused()
    }
    fn open_project(
        &self,
        _: &str,
        _: Option<&str>,
        _: Option<JsonValue>,
        _: &str,
    ) -> Result<ProjectRecord, WeftonError> {
        unused()
    }
    fn get_project(&self, _: &str) -> Result<ProjectRecord, WeftonError> {
        unused()
    }
    fn effective_project_limits(&self, _: &str) -> Result<JsonValue, WeftonError> {
        unused()
    }
    fn sync_worker_git(
        &self,
        request: &WorkerGitSyncRequest,
    ) -> Result<WorkerGitSyncResult, WeftonError> {
        self.calls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(request.clone());
        self.result.clone()
    }
}
#[test]
fn forward_maps_each_status_and_propagates_error_once() {
    for (source, target) in [
        (WorkerGitSyncStatus::UpToDate, SyncStatus::UpToDate),
        (WorkerGitSyncStatus::Synced, SyncStatus::Synced),
        (WorkerGitSyncStatus::Conflict, SyncStatus::Conflict),
    ] {
        let result = WorkerGitSyncResult {
            from_head: "M".into(),
            original_head: "H".into(),
            snapshot: Some("S".into()),
            to_head: "T".into(),
            status: source,
            files: vec!["a".into()],
        };
        let projects = Arc::new(Projects {
            calls: Mutex::new(vec![]),
            result: Ok(result),
        });
        let calls = Arc::new(AtomicUsize::new(0));
        let ports = Arc::new(stubs::GitPorts(calls.clone()));
        let sync = worktree_sync(
            ports.clone(),
            Arc::new(stubs::StubSyncProbe),
            Default::default(),
            "linux",
            ports,
            projects.clone(),
        );
        let req = SyncRequest {
            repo: "/repo".into(),
            worktree: "/worker".into(),
            from: "main".into(),
        };
        assert!(
            sync_worktree_git(&sync, &req)
                == Ok(SyncResult {
                    from_head: "M".into(),
                    original_head: "H".into(),
                    snapshot: Some("S".into()),
                    to_head: "T".into(),
                    status: target,
                    files: vec!["a".into()]
                }),
            "all fields mapped"
        );
        assert!(
            *projects.calls.lock().unwrap_or_else(|e| e.into_inner())
                == vec![WorkerGitSyncRequest {
                    repo: req.repo,
                    worktree: req.worktree,
                    from: req.from
                }],
            "exactly one unchanged request"
        );
        assert!(
            calls.load(std::sync::atomic::Ordering::SeqCst) == 0,
            "no git or process call"
        );
    }
    let error = WeftonError {
        code: ErrorCode::IoError,
        message: "owner error".into(),
        details: Default::default(),
    };
    let projects = Arc::new(Projects {
        calls: Mutex::new(vec![]),
        result: Err(error.clone()),
    });
    let ports = Arc::new(stubs::GitPorts(Arc::new(AtomicUsize::new(0))));
    let sync = worktree_sync(
        ports.clone(),
        Arc::new(stubs::StubSyncProbe),
        Default::default(),
        "linux",
        ports,
        projects.clone(),
    );
    assert!(
        sync_worktree_git(
            &sync,
            &SyncRequest {
                repo: "/r".into(),
                worktree: "/w".into(),
                from: "x".into()
            }
        ) == Err(error),
        "owner error unchanged"
    );
    assert!(
        projects
            .calls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
            == 1,
        "one owner call"
    );
}
struct DefaultProjects;
impl ProjectService for DefaultProjects {
    fn projects(&self) -> Result<Vec<ProjectRecord>, WeftonError> {
        unused()
    }
    fn worktrees(&self, _: &str) -> Result<Vec<WorktreeRecord>, WeftonError> {
        unused()
    }
    fn select_environment(&self, _: &str) -> Result<EnvironmentSelection, WeftonError> {
        unused()
    }
    fn set_sandbox(
        &self,
        _: &SandboxSetRequest,
        _: Option<&mut SandboxMutation>,
    ) -> Result<ProjectSandbox, WeftonError> {
        unused()
    }
    fn active_worktree_count(&self, _: &str) -> Result<usize, WeftonError> {
        unused()
    }
    fn open_project(
        &self,
        _: &str,
        _: Option<&str>,
        _: Option<JsonValue>,
        _: &str,
    ) -> Result<ProjectRecord, WeftonError> {
        unused()
    }
    fn get_project(&self, _: &str) -> Result<ProjectRecord, WeftonError> {
        unused()
    }
    fn effective_project_limits(&self, _: &str) -> Result<JsonValue, WeftonError> {
        unused()
    }
}
#[test]
fn default_service_refusal_has_no_git_calls() {
    let count = Arc::new(AtomicUsize::new(0));
    let ports = Arc::new(stubs::GitPorts(count.clone()));
    let sync = worktree_sync(
        ports.clone(),
        Arc::new(stubs::StubSyncProbe),
        Default::default(),
        "linux",
        ports,
        Arc::new(DefaultProjects),
    );
    let error = WeftonError {
        code: ErrorCode::Unsupported,
        message: "worker Git copy is unavailable".into(),
        details: std::collections::BTreeMap::from([(
            "reason".into(),
            JsonValue::String("git_metadata_copy_unavailable".into()),
        )]),
    };
    assert!(
        sync_worktree_git(
            &sync,
            &SyncRequest {
                repo: "/r".into(),
                worktree: "/w".into(),
                from: "x".into()
            }
        ) == Err(error),
        "default error unchanged"
    );
    assert!(
        count.load(std::sync::atomic::Ordering::SeqCst) == 0,
        "no git or process calls"
    );
}
