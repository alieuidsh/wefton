#[test]
#[ignore = "stage C: NEW-test-acceptance-projects"]
fn acceptance_pending() {}

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use wefton_contracts::{
    activity_event::ProcessActivitySample, child_env::ChildEnvironment,
    platform_policy_records::GitMetadataAuthority, platform_records::PlatformDeadline,
    platform_tree_records::*,
};
use wefton_execution_ports::process::*;
use wefton_feature_ports::projects::*;
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_projects::{
    worktree_alloc::worktree_alloc, worktree_share::HostPathProbe, worktree_sync::worktree_sync,
};

type E = WeftonError;
#[derive(Default)]
struct Recorder(Mutex<Vec<&'static str>>);
impl Recorder {
    fn record(&self, call: &'static str) -> ! {
        self.0.lock().unwrap().push(call);
        panic!("unexpected call: {call}")
    }
    fn count(&self) -> usize {
        self.0.lock().unwrap().len()
    }
}
impl HostPathProbe for Recorder {
    fn real_path(&self, _: &str) -> Result<Option<String>, E> {
        self.record("real_path")
    }
    fn is_directory(&self, _: &str) -> bool {
        self.record("is_directory")
    }
}
impl GitRunPort for Recorder {
    fn run_git(
        &self,
        _: &Path,
        _: &[String],
        _: &ChildEnvironment,
        _: Option<&[u8]>,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<GitRunOutput, E> {
        self.record("run_git")
    }
}
impl ProcessPort for Recorder {
    fn wait_exit(
        &self,
        _: &ProcessTreeIdentity,
        _: &PlatformDeadline,
    ) -> Result<Option<ChildExit>, E> {
        self.record("wait_exit")
    }
    fn spawn_detached(&self, _: &ProcessSpawnRequest) -> Result<ProcessTreeIdentity, E> {
        self.record("spawn_detached")
    }
    fn spawn(&self, _: &ProcessSpawnRequest) -> Result<ChildHandle, E> {
        self.record("spawn")
    }
    fn check_fresh_identity(&self, _: &TreeLivenessRequest) -> Result<TreeLivenessResult, E> {
        self.record("check_fresh_identity")
    }
    fn sample_activity(&self, _: &ProcessTreeIdentity) -> Result<ProcessActivitySample, E> {
        self.record("sample_activity")
    }
    fn close_tree(&self, _: &TreeCloseRequest) -> Result<TreeCloseResult, E> {
        self.record("close_tree")
    }
    fn cancellation_requested(&self, _: &str) -> Result<bool, E> {
        self.record("cancellation_requested")
    }
}
impl ProjectService for Recorder {
    fn projects(&self) -> Result<Vec<ProjectRecord>, E> {
        self.record("projects")
    }
    fn worktrees(&self, _: &str) -> Result<Vec<WorktreeRecord>, E> {
        self.record("worktrees")
    }
    fn select_environment(&self, _: &str) -> Result<EnvironmentSelection, E> {
        self.record("select_environment")
    }
    fn set_sandbox(
        &self,
        _: &SandboxSetRequest,
        _: Option<&mut SandboxMutation>,
    ) -> Result<ProjectSandbox, E> {
        self.record("set_sandbox")
    }
    fn active_worktree_count(&self, _: &str) -> Result<usize, E> {
        self.record("active_worktree_count")
    }
    fn open_project(
        &self,
        _: &str,
        _: Option<&str>,
        _: Option<JsonValue>,
        _: &str,
    ) -> Result<ProjectRecord, E> {
        self.record("open_project")
    }
    fn get_project(&self, _: &str) -> Result<ProjectRecord, E> {
        self.record("get_project")
    }
    fn effective_project_limits(&self, _: &str) -> Result<JsonValue, E> {
        self.record("effective_project_limits")
    }
    fn prepare_worker_git_copy(&self, _: &WorkerGitCopyRequest) -> Result<WorkerGitCopy, E> {
        self.record("prepare_worker_git_copy")
    }
    fn hand_back_worker_git(
        &self,
        _: &WorkerGitHandbackRequest,
    ) -> Result<GitMetadataAuthority, E> {
        self.record("hand_back_worker_git")
    }
    fn release_worker_git_copy(
        &self,
        _: &WorkerGitCopyReleaseRequest,
    ) -> Result<WorkerGitCopyRelease, E> {
        self.record("release_worker_git_copy")
    }
    fn sync_worker_git(&self, _: &WorkerGitSyncRequest) -> Result<WorkerGitSyncResult, E> {
        self.record("sync_worker_git")
    }
}

struct Siblings {
    process: Arc<Recorder>,
    paths: Arc<Recorder>,
    git: Arc<Recorder>,
    projects: Arc<Recorder>,
}
impl Siblings {
    fn new() -> Self {
        Self {
            process: Arc::default(),
            paths: Arc::default(),
            git: Arc::default(),
            projects: Arc::default(),
        }
    }
    fn counts(&self) -> [usize; 4] {
        [
            Arc::strong_count(&self.process),
            Arc::strong_count(&self.paths),
            Arc::strong_count(&self.git),
            Arc::strong_count(&self.projects),
        ]
    }
    fn assert_calls(&self) {
        assert_eq!(self.process.count(), 0);
        assert_eq!(self.paths.count(), 0);
        assert_eq!(self.git.count(), 0);
        assert_eq!(self.projects.count(), 0);
    }
    fn alloc(
        &self,
        env: ChildEnvironment,
        platform: &str,
    ) -> wefton_projects::worktree_alloc::WorktreeAlloc {
        worktree_alloc(
            self.process.clone(),
            self.paths.clone(),
            env,
            platform,
            self.git.clone(),
        )
    }
    fn sync(
        &self,
        env: ChildEnvironment,
        platform: &str,
    ) -> wefton_projects::worktree_sync::WorktreeSync {
        worktree_sync(
            self.process.clone(),
            self.paths.clone(),
            env,
            platform,
            self.git.clone(),
            self.projects.clone(),
        )
    }
}
fn environment(value: &str) -> ChildEnvironment {
    BTreeMap::from([("PATH".to_owned(), value.to_owned())])
}
fn assert_counts(s: &Siblings, baseline: [usize; 4], delta: [usize; 4]) {
    let actual = s.counts();
    for i in 0..4 {
        assert_eq!(actual[i], baseline[i] + delta[i], "sibling {i}");
    }
}

#[test]
fn l05_alloc_construction_makes_zero_calls() {
    let s = Siblings::new();
    let _alloc = s.alloc(environment("/alloc"), "linux");
    s.assert_calls();
}
#[test]
fn l05_alloc_retains_the_same_arcs() {
    let s = Siblings::new();
    let before = s.counts();
    let alloc = s.alloc(environment("/alloc"), "linux");
    assert_counts(&s, before, [1, 1, 1, 0]);
    let cloned = alloc.clone();
    assert_counts(&s, before, [2, 2, 2, 0]);
    drop(alloc);
    assert_counts(&s, before, [1, 1, 1, 0]);
    drop(cloned);
    assert_counts(&s, before, [0, 0, 0, 0]);
}
#[test]
fn l05_sync_construction_makes_zero_calls() {
    let s = Siblings::new();
    let _sync = s.sync(environment("/sync"), "windows");
    s.assert_calls();
}
#[test]
fn l05_sync_retains_the_same_arcs() {
    let s = Siblings::new();
    let before = s.counts();
    let sync = s.sync(environment("/sync"), "windows");
    assert_counts(&s, before, [1, 1, 1, 1]);
    let cloned = sync.clone();
    assert_counts(&s, before, [2, 2, 2, 2]);
    drop(sync);
    assert_counts(&s, before, [1, 1, 1, 1]);
    drop(cloned);
    assert_counts(&s, before, [0, 0, 0, 0]);
}
#[test]
fn l05_independent_services_keep_their_own_arc_counts() {
    let a = Siblings::new();
    let b = Siblings::new();
    let (a_before, b_before) = (a.counts(), b.counts());
    let a_env = environment("/alloc");
    let b_env = environment("/sync");
    let a_platform = String::from("linux");
    let b_platform = String::from("windows");
    for alloc_first in [true, false] {
        let alloc = a.alloc(a_env.clone(), &a_platform);
        let sync = b.sync(b_env.clone(), &b_platform);
        assert_counts(&a, a_before, [1, 1, 1, 0]);
        assert_counts(&b, b_before, [1, 1, 1, 1]);
        if alloc_first {
            drop(alloc);
            assert_counts(&a, a_before, [0, 0, 0, 0]);
            assert_counts(&b, b_before, [1, 1, 1, 1]);
            drop(sync);
        } else {
            drop(sync);
            assert_counts(&b, b_before, [0, 0, 0, 0]);
            assert_counts(&a, a_before, [1, 1, 1, 0]);
            drop(alloc);
        }
        assert_counts(&a, a_before, [0, 0, 0, 0]);
        assert_counts(&b, b_before, [0, 0, 0, 0]);
    }
}
