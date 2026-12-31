#[path = "../../../sessions/tests/it/r8_run_host.rs"]
mod rig;

#[path = "../../src/app_entry/host_resource_provider.rs"]
mod host_resource_provider;
#[allow(dead_code)]
#[path = "../../src/app_entry/n01_status.rs"]
mod n01_status;
#[path = "../../src/app_entry/status_storage.rs"]
mod status_storage;

use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use wefton_feature_ports::{plugins as status_pl, projects as status_pr};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};

type StatusRes<T> = Result<T, WeftonError>;
fn status_unavailable<T>() -> StatusRes<T> {
    Err(WeftonError {
        code: ErrorCode::Unsupported,
        message: "unavailable".into(),
        details: Default::default(),
    })
}
struct StatusProjects;
impl status_pr::ProjectService for StatusProjects {
    fn allocate_writer_worktree(
        &self,
        _: &str,
        _: &str,
        _: Option<&str>,
    ) -> StatusRes<status_pr::WorktreeRecord> {
        panic!("unexpected allocation")
    }
    fn undo_writer_worktree(
        &self,
        _: &status_pr::WorktreeRecord,
    ) -> StatusRes<status_pr::WriterWorktreeUndo> {
        panic!("unexpected undo")
    }
    fn prepare_worker_git_copy(
        &self,
        _: &status_pr::WorkerGitCopyRequest,
    ) -> StatusRes<status_pr::WorkerGitCopy> {
        panic!("unexpected copy")
    }
    fn hand_back_worker_git(
        &self,
        _: &status_pr::WorkerGitHandbackRequest,
    ) -> StatusRes<wefton_contracts::platform_policy_records::GitMetadataAuthority> {
        panic!("unexpected handback")
    }
    fn release_worker_git_copy(
        &self,
        _: &status_pr::WorkerGitCopyReleaseRequest,
    ) -> StatusRes<status_pr::WorkerGitCopyRelease> {
        panic!("unexpected copy")
    }
    fn sync_worker_git(
        &self,
        _: &status_pr::WorkerGitSyncRequest,
    ) -> StatusRes<status_pr::WorkerGitSyncResult> {
        panic!("unexpected sync")
    }
    fn projects(&self) -> StatusRes<Vec<status_pr::ProjectRecord>> {
        Ok(vec![status_pr::ProjectRecord {
            id: "p1".into(),
            name: "P".into(),
            repo: None,
            policy: JsonValue::Null,
            created_at: std::time::UNIX_EPOCH,
        }])
    }
    fn worktrees(&self, _: &str) -> StatusRes<Vec<status_pr::WorktreeRecord>> {
        status_unavailable()
    }
    fn select_environment(&self, _: &str) -> StatusRes<status_pr::EnvironmentSelection> {
        status_unavailable()
    }
    fn set_sandbox(
        &self,
        _: &status_pr::SandboxSetRequest,
        _: Option<&mut status_pr::SandboxMutation>,
    ) -> StatusRes<status_pr::ProjectSandbox> {
        panic!("unexpected sandbox mutation")
    }
    fn active_worktree_count(&self, _: &str) -> StatusRes<usize> {
        Ok(3)
    }
    fn open_project(
        &self,
        _: &str,
        _: Option<&str>,
        _: Option<JsonValue>,
        _: &str,
    ) -> StatusRes<status_pr::ProjectRecord> {
        panic!("unexpected project mutation")
    }
    fn get_project(&self, _: &str) -> StatusRes<status_pr::ProjectRecord> {
        status_unavailable()
    }
    fn effective_project_limits(&self, id: &str) -> StatusRes<JsonValue> {
        assert_eq!(id, "p1");
        Ok(JsonValue::Object(
            [(
                "retention".into(),
                JsonValue::Object(
                    [(
                        "run_log_days".into(),
                        JsonValue::Number(JsonNumber::Unsigned(21)),
                    )]
                    .into(),
                ),
            )]
            .into(),
        ))
    }
}
struct StatusPlugins;
impl status_pl::PluginService for StatusPlugins {
    fn manifest_inventory(&self) -> StatusRes<Vec<status_pl::ManifestEntry>> {
        Ok(vec![])
    }
    fn approve(&self, _: &str) -> StatusRes<status_pl::ManifestEntry> {
        panic!("unexpected approval")
    }
    fn probe(&self, _: &str) -> StatusRes<status_pl::ProbeReport> {
        panic!("unexpected probe")
    }
}

#[test]
fn status_and_dispatcher_pack_share_one_fixed_provider() {
    const FIGURES: &str = "cpu 16 cores, load 1.2; ram 12034/32000 MB free; disk 210000 MB free";
    let calls = Arc::new(AtomicUsize::new(0));
    let counting = calls.clone();
    let provider: Arc<dyn Fn() -> String + Send + Sync> = Arc::new(move || {
        counting.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        FIGURES.to_string()
    });
    let rig = rig::build_rig_with_resource_provider(false, false, provider.clone());
    *rig.agents.role.lock().unwrap() = "dispatcher".into();
    let text = rig::role_pack_host_tests::run(&rig, "run1", false);
    let pack_line = text
        .lines()
        .find(|line| line.starts_with("resources:"))
        .expect("dispatcher pack carries a resources line");
    let pack_figures = pack_line.strip_prefix("resources:").unwrap().trim();
    let dir = tempfile::tempdir().unwrap();
    let output = n01_status::status_with_quota(
        dir.path(),
        &StatusProjects,
        &StatusPlugins,
        "unknown",
        &provider,
    )
    .unwrap();
    let value: serde_json::Value = serde_json::from_str(&output).unwrap();
    let status_figures = value["resources"].as_str().unwrap();
    assert_eq!(status_figures, FIGURES, "{output}");
    assert_eq!(pack_figures, FIGURES, "{text}");
    for figure in [
        "cpu 16 cores",
        "load 1.2",
        "ram 12034/32000 MB free",
        "disk 210000 MB free",
    ] {
        assert!(status_figures.contains(figure), "{status_figures}");
        assert!(pack_figures.contains(figure), "{pack_figures}");
    }

    assert_eq!(
        value["projectNetworks"],
        serde_json::json!({"projects": {}, "truncated": false}),
        "{output}"
    );

    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);

    let other: Arc<dyn Fn() -> String + Send + Sync> =
        Arc::new(|| "cpu 1 cores, load 0.0; ram 1/2 MB free; disk 3 MB free".into());
    assert_ne!(other(), provider());
}
