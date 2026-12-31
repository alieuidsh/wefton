#[allow(dead_code, unused_imports)]
#[path = "../../../feature-ports/tests/it/u_n01_graph_owner_support/mod.rs"]
mod graph_support;

fn open_fixture_graph(graph: &mut wefton_feature_ports::compose::ServiceGraph) {
    use wefton_feature_ports::compose::{
        bind_service, bound_service, open_service_graph, service_handles,
    };
    let handles = service_handles(graph);
    let owner = graph_support::owner();
    for (slot, service) in graph_support::bindings(&owner) {
        if bound_service(&handles, slot).is_err() {
            bind_service(&handles, service).expect("bind fixture slot");
        }
    }
    open_service_graph(graph, &graph_support::deadline()).expect("open fixture graph");
}

#[path = "u_c4_projects_d_project_store.rs"]
mod fixtures;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use wefton_feature_ports::{
    compose::{BoundService, bind_service, service_graph, service_handles},
    projects::*,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_projects::worktree_sync::{self, SyncRequest, SyncStatus};

type E = WeftonError;
struct Poison;
impl wefton_projects::worktree_share::HostPathProbe for Poison {
    fn real_path(&self, _: &str) -> Result<Option<String>, E> {
        panic!("path probe called")
    }
    fn is_directory(&self, _: &str) -> bool {
        panic!("path probe called")
    }
}
impl wefton_execution_ports::process::ProcessPort for Poison {
    fn wait_exit(
        &self,
        _: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<wefton_execution_ports::process::ChildExit>, E> {
        panic!("process called")
    }
    fn spawn_detached(
        &self,
        _: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, E> {
        panic!("process called")
    }
    fn spawn(
        &self,
        _: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_execution_ports::process::ChildHandle, E> {
        panic!("process called")
    }
    fn check_fresh_identity(
        &self,
        _: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, E> {
        panic!("process called")
    }
    fn sample_activity(
        &self,
        _: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, E> {
        panic!("process called")
    }
    fn close_tree(
        &self,
        _: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, E> {
        panic!("process called")
    }
    fn cancellation_requested(&self, _: &str) -> Result<bool, E> {
        panic!("process called")
    }
}
struct Owner {
    calls: Mutex<Vec<WorkerGitSyncRequest>>,
    response: Result<WorkerGitSyncResult, E>,
}
impl ProjectService for Owner {
    fn projects(&self) -> Result<Vec<ProjectRecord>, E> {
        panic!("unexpected projects")
    }
    fn worktrees(&self, _: &str) -> Result<Vec<WorktreeRecord>, E> {
        panic!("unexpected worktrees")
    }
    fn select_environment(&self, _: &str) -> Result<EnvironmentSelection, E> {
        panic!("unexpected select")
    }
    fn set_sandbox(
        &self,
        _: &SandboxSetRequest,
        _: Option<&mut SandboxMutation>,
    ) -> Result<ProjectSandbox, E> {
        panic!("unexpected sandbox")
    }
    fn active_worktree_count(&self, _: &str) -> Result<usize, E> {
        panic!("unexpected count")
    }
    fn open_project(
        &self,
        _: &str,
        _: Option<&str>,
        _: Option<JsonValue>,
        _: &str,
    ) -> Result<ProjectRecord, E> {
        panic!("unexpected open")
    }
    fn get_project(&self, _: &str) -> Result<ProjectRecord, E> {
        panic!("unexpected get")
    }
    fn effective_project_limits(&self, _: &str) -> Result<JsonValue, E> {
        panic!("unexpected limits")
    }
    fn sync_worker_git(&self, request: &WorkerGitSyncRequest) -> Result<WorkerGitSyncResult, E> {
        self.calls.lock().unwrap().push(request.clone());
        self.response.clone()
    }
}
fn request() -> SyncRequest {
    SyncRequest {
        repo: "S".into(),
        worktree: "A".into(),
        from: "M".into(),
    }
}
fn typed_request() -> WorkerGitSyncRequest {
    WorkerGitSyncRequest {
        repo: "S".into(),
        worktree: "A".into(),
        from: "M".into(),
    }
}
impl wefton_execution_ports::process::GitRunPort for Poison {
    fn run_git(
        &self,
        _: &std::path::Path,
        _: &[String],
        _: &wefton_contracts::child_env::ChildEnvironment,
        _: Option<&[u8]>,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<
        wefton_execution_ports::process::GitRunOutput,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected Git call")
    }
}
fn make_sync(
    handles: wefton_feature_ports::compose::ServiceHandles,
) -> worktree_sync::WorktreeSync {
    worktree_sync::worktree_sync(
        Arc::new(Poison),
        Arc::new(Poison),
        Default::default(),
        "test",
        Arc::new(Poison),
        Arc::new(handles),
    )
}
#[test]
fn projects_all_statuses() {
    for (status, expected, snapshot) in [
        (WorkerGitSyncStatus::UpToDate, SyncStatus::UpToDate, None),
        (
            WorkerGitSyncStatus::Synced,
            SyncStatus::Synced,
            Some("S".to_owned()),
        ),
        (
            WorkerGitSyncStatus::Conflict,
            SyncStatus::Conflict,
            Some("S".to_owned()),
        ),
    ] {
        let owner = Arc::new(Owner {
            calls: Mutex::new(vec![]),
            response: Ok(WorkerGitSyncResult {
                from_head: "M".into(),
                original_head: "H".into(),
                snapshot: snapshot.clone(),
                to_head: "T".into(),
                status,
                files: vec!["z".into(), "a".into()],
            }),
        });
        let mut graph = service_graph(1).unwrap();
        let handles = service_handles(&graph);
        bind_service(&handles, BoundService::Projects(owner.clone())).unwrap();
        open_fixture_graph(&mut graph);
        let sync = make_sync(handles);
        assert!(
            owner.calls.lock().unwrap().is_empty(),
            "constructor must not call owner"
        );
        let result = worktree_sync::sync_worktree_git(&sync, &request()).unwrap();
        assert!(
            owner.calls.lock().unwrap().as_slice() == [typed_request()],
            "one exact request"
        );
        assert_eq!(result.from_head, "M");
        assert_eq!(result.original_head, "H");
        assert_eq!(result.snapshot, snapshot);
        assert_eq!(result.to_head, "T");
        assert_eq!(result.status, expected);
        assert_eq!(result.files, vec!["z", "a"]);
    }
}
#[test]
fn owner_error_is_unchanged() {
    let error = E {
        code: ErrorCode::Conflict,
        message: "owner failure".into(),
        details: [("reason".into(), JsonValue::String("example".into()))]
            .into_iter()
            .collect(),
    };
    let owner = Arc::new(Owner {
        calls: Mutex::new(vec![]),
        response: Err(error.clone()),
    });
    let mut graph = service_graph(1).unwrap();
    let handles = service_handles(&graph);
    bind_service(&handles, BoundService::Projects(owner.clone())).unwrap();
    open_fixture_graph(&mut graph);
    let sync = make_sync(handles);
    assert!(
        owner.calls.lock().unwrap().is_empty(),
        "constructor must not call owner"
    );
    let actual = worktree_sync::sync_worktree_git(&sync, &request()).unwrap_err();
    assert!(actual.code == error.code, "code");
    assert!(actual.message == error.message, "message");
    assert!(actual.details == error.details, "details");
    assert!(
        owner.calls.lock().unwrap().as_slice() == [typed_request()],
        "one exact request"
    );
}
#[test]
fn real_store_default_refuses_without_git_calls() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut graph = service_graph(1).unwrap();
    let handles = service_handles(&graph);
    bind_service(
        &handles,
        BoundService::Projects(Arc::new(fixtures::git_stub_store(calls.clone()))),
    )
    .unwrap();
    open_fixture_graph(&mut graph);
    let sync = make_sync(handles);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let error = worktree_sync::sync_worktree_git(&sync, &request()).unwrap_err();
    assert!(error.code == ErrorCode::Unsupported, "code");
    assert!(error.message == "worker Git copy is unavailable", "message");
    assert!(
        error.details
            == [(
                "reason".into(),
                JsonValue::String("git_metadata_copy_unavailable".into())
            )]
            .into_iter()
            .collect(),
        "details"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

struct DefaultOwner;
impl ProjectService for DefaultOwner {
    fn projects(&self) -> Result<Vec<ProjectRecord>, E> {
        panic!("unexpected projects")
    }
    fn worktrees(&self, _: &str) -> Result<Vec<WorktreeRecord>, E> {
        panic!("unexpected worktrees")
    }
    fn select_environment(&self, _: &str) -> Result<EnvironmentSelection, E> {
        panic!("unexpected select")
    }
    fn set_sandbox(
        &self,
        _: &SandboxSetRequest,
        _: Option<&mut SandboxMutation>,
    ) -> Result<ProjectSandbox, E> {
        panic!("unexpected sandbox")
    }
    fn active_worktree_count(&self, _: &str) -> Result<usize, E> {
        panic!("unexpected count")
    }
    fn open_project(
        &self,
        _: &str,
        _: Option<&str>,
        _: Option<JsonValue>,
        _: &str,
    ) -> Result<ProjectRecord, E> {
        panic!("unexpected open")
    }
    fn get_project(&self, _: &str) -> Result<ProjectRecord, E> {
        panic!("unexpected get")
    }
    fn effective_project_limits(&self, _: &str) -> Result<JsonValue, E> {
        panic!("unexpected limits")
    }
}
#[test]
fn inherited_default_refuses_without_fallback() {
    let mut graph = service_graph(1).unwrap();
    let handles = service_handles(&graph);
    bind_service(&handles, BoundService::Projects(Arc::new(DefaultOwner))).unwrap();
    open_fixture_graph(&mut graph);
    let sync = make_sync(handles);
    let error = worktree_sync::sync_worktree_git(&sync, &request()).unwrap_err();
    assert!(error.code == ErrorCode::Unsupported, "code");
    assert!(error.message == "worker Git copy is unavailable", "message");
    assert!(
        error.details
            == [(
                "reason".into(),
                JsonValue::String("git_metadata_copy_unavailable".into())
            )]
            .into_iter()
            .collect(),
        "details"
    );
}
#[test]
fn weak_proxy_errors_propagate() {
    let graph = service_graph(1).unwrap();
    let sync = make_sync(service_handles(&graph));
    let error = worktree_sync::sync_worktree_git(&sync, &request()).unwrap_err();
    assert!(error.code == ErrorCode::NotFound, "unbound code");
    assert!(
        error.message == "service slot Projects is not bound",
        "unbound message"
    );
    assert!(error.details.is_empty(), "unbound details");
    drop(graph);
    let error = worktree_sync::sync_worktree_git(&sync, &request()).unwrap_err();
    assert!(error.code == ErrorCode::Forbidden, "expired code");
    assert!(
        error.message == "service graph is closed",
        "expired message"
    );
    assert!(
        error.details
            == [(
                "reason".into(),
                JsonValue::String("service_graph_closed".into())
            )]
            .into_iter()
            .collect(),
        "expired details"
    );
}

fn project_request(input: SyncRequest) -> (SyncRequest, Vec<WorkerGitSyncRequest>) {
    let owner = Arc::new(Owner {
        calls: Mutex::new(vec![]),
        response: Ok(WorkerGitSyncResult {
            from_head: "M".into(),
            original_head: "H".into(),
            snapshot: None,
            to_head: "T".into(),
            status: WorkerGitSyncStatus::UpToDate,
            files: vec![],
        }),
    });
    let mut graph = service_graph(1).unwrap();
    let handles = service_handles(&graph);
    bind_service(&handles, BoundService::Projects(owner.clone())).unwrap();
    open_fixture_graph(&mut graph);
    let sync = make_sync(handles);
    let result = worktree_sync::sync_worktree_git(&sync, &input).unwrap();
    let calls = owner.calls.lock().unwrap().clone();
    assert_eq!(result.status, SyncStatus::UpToDate);
    (input, calls)
}

#[test]
fn empty_request_fields_are_forwarded() {
    let (input, calls) = project_request(SyncRequest {
        repo: "".into(),
        worktree: "".into(),
        from: "".into(),
    });
    assert!(
        calls
            == [WorkerGitSyncRequest {
                repo: input.repo,
                worktree: input.worktree,
                from: input.from,
            }],
        "empty fields forwarded exactly once"
    );
}

#[test]
fn whitespace_request_fields_are_forwarded() {
    let (input, calls) = project_request(SyncRequest {
        repo: " ".into(),
        worktree: "\t".into(),
        from: "\n".into(),
    });
    assert!(
        calls
            == [WorkerGitSyncRequest {
                repo: input.repo,
                worktree: input.worktree,
                from: input.from,
            }],
        "whitespace fields forwarded exactly once"
    );
}

#[test]
fn unicode_request_fields_are_forwarded() {
    let (input, calls) = project_request(SyncRequest {
        repo: "仓".into(),
        worktree: "木".into(),
        from: "é".into(),
    });
    assert!(
        calls
            == [WorkerGitSyncRequest {
                repo: input.repo,
                worktree: input.worktree,
                from: input.from,
            }],
        "unicode fields forwarded exactly once"
    );
}
