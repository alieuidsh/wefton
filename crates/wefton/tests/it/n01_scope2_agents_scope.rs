#![cfg(any(target_os = "linux", windows))]

use crate::harness::readable_fs::*;
use std::{path::Path, sync::Arc, time::Duration};
use wefton_agents::agent_registry::agent_registry;
use wefton_feature_ports::agents::{
    AgentLockHandle, AgentLockRequest, AgentService, RetireRequest, SpawnRequest,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue as V, WeftonError};
use wefton_maintenance::{
    ops_cleanup::{
        LeftoverKind, LeftoverQuery, RemovalRequest, list_retired_leftovers,
        remove_retired_leftovers,
    },
    ops_retention_data::busy_agent_ids,
};
use wefton_state_ports::store::{InsertRecord, StatePorts};
use wefton_storage::{
    st_audit_log::{AuditLogOptions, open_audit_log},
    st_store::{FileStoreOptions, StorageStatePorts, open_file_store, storage_state_ports},
};
use wefton_testkit::FakeAgentLockHandle;

const P1: &str = "project_00000000000000000000000000000001";
const P2: &str = "project_00000000000000000000000000000002";
const A1: &str = "agent_00000000000000000000000000000001";
const A2: &str = "agent_00000000000000000000000000000002";
const A3: &str = "agent_00000000000000000000000000000003";

struct Fixture {
    root: std::path::PathBuf,
    _temp: tempfile::TempDir,
    state: Arc<StorageStatePorts>,
}

fn text(value: &str) -> V {
    V::String(value.into())
}

impl Fixture {
    fn new(projects: &[(&str, &Path)]) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("locks")).unwrap();
        let store = open_file_store(FileStoreOptions {
            dir: root.clone(),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
        let audit = open_audit_log(AuditLogOptions {
            file: root.join("audit.log"),
            lock_timeout: Duration::from_secs(2),
            max_segment_bytes: 5_000_000,
        });
        let fs =
            ReadableDirFs(wefton_host_state::fs_boundary::host_filesystem_adapter(&root).unwrap());
        let creds = wefton_host_state::signin_store::host_credential_store(&root, vec![]).unwrap();
        let state = Arc::new(storage_state_ports(
            store,
            audit,
            Box::new(fs),
            Box::new(creds),
        ));
        for (id, repo) in projects {
            std::fs::create_dir_all(root.join("projects").join(id).join("locks")).unwrap();
            state
                .store()
                .insert(
                    "projects",
                    &InsertRecord {
                        id: (*id).into(),
                        fields: [
                            ("name".into(), text(id)),
                            ("repo".into(), text(repo.to_str().unwrap())),
                            ("createdAt".into(), text("2026-01-01T00:00:00.000Z")),
                        ]
                        .into(),
                    },
                )
                .unwrap();
        }
        Self {
            root,
            _temp: temp,
            state,
        }
    }

    fn agent(&self, project: &str, id: &str, status: &str, worktree: Option<&Path>) {
        let mut fields = std::collections::BTreeMap::from([
            ("projectId".to_string(), text(project)),
            ("status".to_string(), text(status)),
            ("role".to_string(), text("worker")),
            ("name".to_string(), text(id)),
            ("createdAt".to_string(), text("2026-01-02T00:00:00.000Z")),
        ]);
        if let Some(path) = worktree {
            fields.insert("worktree".into(), text(path.to_str().unwrap()));
        }
        self.state
            .project_store(project)
            .unwrap()
            .insert(
                "agents",
                &InsertRecord {
                    id: id.into(),
                    fields,
                },
            )
            .unwrap();
    }

    fn registry(&self) -> wefton_agents::agent_registry::AgentRegistry {
        agent_registry(
            self.state.clone(),
            Arc::new(wefton_process::clock::NativeClock),
        )
    }

    fn query(&self, project: Option<&str>) -> LeftoverQuery {
        LeftoverQuery {
            data_dir: self.root.clone(),
            project_id: project.map(str::to_string),
            agent_ids: None,
            kinds: vec![LeftoverKind::Worktree],
        }
    }
}

fn ids(rows: &[V]) -> Vec<String> {
    let mut found: Vec<String> = rows
        .iter()
        .map(|row| match row {
            V::Object(fields) => match fields.get("id") {
                Some(V::String(id)) => id.clone(),
                other => panic!("row id: {other:?}"),
            },
            other => panic!("row: {other:?}"),
        })
        .collect();
    found.sort();
    found
}

#[test]
fn scope2_project_rows_read_project_store() {
    let repo = tempfile::tempdir().unwrap();
    let f = Fixture::new(&[(P1, repo.path()), (P2, repo.path())]);
    f.agent(P1, A1, "IDLE", None);
    f.agent(P1, A2, "BUSY", None);
    f.agent(P2, A3, "IDLE", None);
    let rows = f.registry().list_agent_rows(P1, None, None, true).unwrap();
    assert_eq!(ids(&rows), vec![A1.to_string(), A2.to_string()]);
    let rows = f.registry().list_agent_rows(P2, None, None, true).unwrap();
    assert_eq!(ids(&rows), vec![A3.to_string()]);
}

#[test]
fn scope2_busy_agent_ids_on_real_store() {
    let repo = tempfile::tempdir().unwrap();
    let f = Fixture::new(&[(P1, repo.path())]);
    f.agent(P1, A1, "IDLE", None);
    f.agent(P1, A2, "BUSY", None);
    f.state
        .project_store(P1)
        .unwrap()
        .insert(
            "runs",
            &InsertRecord {
                id: "live-run".into(),
                fields: [
                    ("projectId".into(), text(P1)),
                    ("agentId".into(), text(A1)),
                    ("status".into(), text("running")),
                ]
                .into(),
            },
        )
        .unwrap();
    let busy = busy_agent_ids(f.state.as_ref(), P1).unwrap();
    assert_eq!(busy.into_iter().collect::<Vec<_>>(), vec![A1.to_string()]);
}

#[test]
fn real_iso_scope2_cleanup_listing_real_store() {
    let repo = tempfile::tempdir().unwrap();
    let f = Fixture::new(&[(P1, repo.path()), (P2, repo.path())]);
    let tree = f.root.join("worktrees").join("retired");
    std::fs::create_dir_all(&tree).unwrap();
    git(&tree, &["init", "-q"]);
    f.agent(P1, A1, "RETIRED", Some(&tree));
    f.agent(P1, A2, "IDLE", None);
    let process = wefton_process::tree_supervision::native_tree_supervisor(false);
    for project in [None, Some(P1)] {
        let listing =
            list_retired_leftovers(f.state.as_ref(), &process, None, &f.query(project)).unwrap();
        let owners: Vec<_> = listing.agents.iter().map(|a| a.agent_id.as_str()).collect();
        assert_eq!(owners, vec![A1], "project {project:?}");
        assert_eq!(listing.leftovers.len(), 1, "project {project:?}");
    }
    let unknown = "project_0000000000000000000000000000ffff";
    let error = list_retired_leftovers(f.state.as_ref(), &process, None, &f.query(Some(unknown)))
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.message, "project not found");
}

#[test]
fn scope2_cleanup_retry_empty_listing_ok() {
    let repo = tempfile::tempdir().unwrap();
    let f = Fixture::new(&[(P1, repo.path())]);
    f.agent(P1, A1, "IDLE", None);
    let process = wefton_process::tree_supervision::native_tree_supervisor(false);
    let result = remove_retired_leftovers(
        f.state.as_ref(),
        &process,
        None,
        &f.registry(),
        &removal(&f, Some(P1)),
    )
    .unwrap();
    assert!(result.removed.is_empty());
    assert_eq!(result.failed, 0);
    assert!(result.listing.leftovers.is_empty());
}

#[test]
fn scope2_global_agents_still_refused() {
    let repo = tempfile::tempdir().unwrap();
    let f = Fixture::new(&[(P1, repo.path())]);
    f.agent(P1, A1, "IDLE", None);
    let error = f.state.store().list("agents", &|_| true).unwrap_err();
    assert_eq!(error.message, "collection requires a different store scope");
}

#[test]
fn real_iso_scope2_cleanup_sharer_check_error_not_swallowed() {
    let repo = tempfile::tempdir().unwrap();
    let f = Fixture::new(&[(P1, repo.path()), (P2, repo.path())]);
    let tree = f.root.join("worktrees").join("retired");
    std::fs::create_dir_all(&tree).unwrap();
    git(&tree, &["init", "-q"]);
    f.agent(P1, A1, "RETIRED", Some(&tree));
    let process = wefton_process::tree_supervision::native_tree_supervisor(false);
    let agents = LockOnly;

    assert!(f.state.project_store(P2).is_ok());
    let locks = f.root.join("projects").join(P2).join("locks");
    std::fs::remove_dir(&locks).unwrap();
    std::fs::write(&locks, b"not a directory").unwrap();
    let refusal = f.state.project_store(P2).err().expect("store refused");

    let error = remove_retired_leftovers(
        f.state.as_ref(),
        &process,
        None,
        &agents,
        &removal(&f, Some(P1)),
    )
    .unwrap_err();
    assert!(
        tree.exists(),
        "nothing is removed when the sharer check errors"
    );
    assert_eq!(error.message, refusal.message, "{error:?}");
}

fn removal(f: &Fixture, project: Option<&str>) -> RemovalRequest {
    RemovalRequest {
        data_dir: f.root.clone(),
        project_id: project.map(str::to_string),
        actor: "human:test".into(),
        force: false,
        agent_ids: None,
        kinds: vec![LeftoverKind::Worktree],
        now: std::time::SystemTime::now(),
    }
}

fn git(dir: &Path, args: &[&str]) {
    let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
    let output = wefton_process::worktree_git::run_git_output(
        dir,
        &args.iter().map(|x| (*x).to_string()).collect::<Vec<_>>(),
        &std::env::vars().collect(),
        None,
        &fresh,
    )
    .unwrap();
    assert_eq!(
        output.exit_code,
        0,
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

struct LockOnly;

type Res<T> = Result<T, WeftonError>;
impl AgentService for LockOnly {
    fn roster(&self, _: &str) -> Res<Vec<wefton_contracts::usage_records::UsageBinding>> {
        unreachable!()
    }
    fn current_leader(&self, _: &str) -> Res<Option<String>> {
        unreachable!()
    }
    fn admitted_work(
        &self,
        _: &str,
    ) -> Res<Vec<wefton_feature_ports::agents::AdmittedWorkSummary>> {
        unreachable!()
    }
    fn bindings(&self, _: &str) -> Res<Vec<wefton_contracts::usage_records::UsageBinding>> {
        unreachable!()
    }
    fn capabilities(
        &self,
        _: &str,
    ) -> Res<Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>> {
        unreachable!()
    }
    fn wait_agent_lock(&self, _: &AgentLockRequest, _: Duration) -> Res<Box<dyn AgentLockHandle>> {
        Ok(Box::new(FakeAgentLockHandle::new(
            std::path::PathBuf::new(),
            "token".to_string(),
        )))
    }
    fn get_agent(&self, _: &str) -> Res<V> {
        unreachable!()
    }
    fn resolve_agent_id(&self, _: &str, _: Option<&str>) -> Res<String> {
        unreachable!()
    }
    fn list_agent_rows(&self, _: &str, _: Option<&str>, _: Option<&str>, _: bool) -> Res<Vec<V>> {
        unreachable!()
    }
    fn spawn_agent(&self, _: &SpawnRequest) -> Res<V> {
        unreachable!()
    }
    fn retire_agent(&self, _: &RetireRequest) -> Res<Vec<V>> {
        unreachable!()
    }
    fn get_agent_refs(&self, _: &str) -> Res<Vec<V>> {
        unreachable!()
    }
    fn inspect_agent(&self, _: &str, _: u32) -> Res<V> {
        unreachable!()
    }
    fn leader_status(&self, _: &str) -> Res<V> {
        unreachable!()
    }
    fn transfer_leadership(&self, _: &str, _: &str, _: &str, _: u64) -> Res<V> {
        unreachable!()
    }
    fn insights_for(&self, _: &str, _: &str, _: Option<&str>, _: &[String], _: u64) -> Res<V> {
        unreachable!()
    }
    fn say_agent(&self, _: &wefton_feature_ports::messages::SayRequest) -> Res<V> {
        unreachable!()
    }
    fn ask_agent(&self, _: &wefton_feature_ports::sessions::AskRequest) -> Res<V> {
        unreachable!()
    }
    fn begin_ask(&self, _: &wefton_feature_ports::sessions::AskRequest) -> Res<V> {
        unreachable!()
    }
    fn wait_run(&self, _: &str, _: Duration) -> Res<V> {
        unreachable!()
    }
    fn agent_runs(
        &self,
        _: Option<&str>,
        _: Option<&str>,
        _: Option<&str>,
        _: Option<&str>,
        _: bool,
        _: Option<&str>,
    ) -> Res<Vec<V>> {
        unreachable!()
    }
    fn request_status(&self, _: &str, _: &str) -> Res<V> {
        unreachable!()
    }
    fn runner_status(&self, _: &str, _: &str) -> Res<V> {
        unreachable!()
    }
    fn active_worktree_count(&self, _: &str) -> Res<usize> {
        unreachable!()
    }
}
