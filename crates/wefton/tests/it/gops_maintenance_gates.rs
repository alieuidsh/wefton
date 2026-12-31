#![cfg(any(target_os = "linux", windows))]

use crate::harness::readable_fs::*;
use std::{sync::Arc, time::Duration};
use wefton_agents::agent_registry::agent_registry;
use wefton_feature_ports::projects::{self, ProjectService};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue as V, WeftonError};
use wefton_maintenance::{
    ops_cleanup::{LeftoverKind, RemovalRequest, remove_retired_leftovers},
    ops_retention_data::{ProjectPruneRequest, prune_project_data},
};
use wefton_state_ports::store::{InsertRecord, StatePorts, StorePort};
use wefton_storage::{
    st_audit_log::{AuditLogOptions, open_audit_log},
    st_store::{FileStoreOptions, StorageStatePorts, open_file_store, storage_state_ports},
};

const P1: &str = "project_00000000000000000000000000000b16";
type Res<T> = Result<T, WeftonError>;

fn text(value: &str) -> V {
    V::String(value.into())
}

fn insert(store: &dyn StorePort, collection: &str, id: &str, fields: &[(&str, &str)]) {
    store
        .insert(
            collection,
            &InsertRecord {
                id: id.into(),
                fields: fields
                    .iter()
                    .map(|(key, value)| ((*key).to_string(), text(value)))
                    .collect(),
            },
        )
        .unwrap();
}

struct Fixture {
    root: std::path::PathBuf,
    _temp: tempfile::TempDir,
    state: Arc<StorageStatePorts>,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("locks")).unwrap();
        std::fs::create_dir_all(root.join("projects").join(P1).join("locks")).unwrap();
        let fs =
            ReadableDirFs(wefton_host_state::fs_boundary::host_filesystem_adapter(&root).unwrap());
        let creds = wefton_host_state::signin_store::host_credential_store(&root, vec![]).unwrap();
        let state = Arc::new(storage_state_ports(
            open_file_store(FileStoreOptions {
                dir: root.clone(),
                lock_timeout: Duration::from_secs(2),
                max_cache_bytes: 0,
            }),
            open_audit_log(AuditLogOptions {
                file: root.join("audit.log"),
                lock_timeout: Duration::from_secs(2),
                max_segment_bytes: 5_000_000,
            }),
            Box::new(fs),
            Box::new(creds),
        ));
        insert(
            state.store(),
            "projects",
            P1,
            &[("name", "gops"), ("createdAt", "2026-01-01T00:00:00.000Z")],
        );
        for (id, role, status) in [
            ("lead", "leader", "IDLE"),
            ("work", "worker", "IDLE"),
            ("old", "leader", "RETIRED"),
        ] {
            insert(
                state.project_store(P1).unwrap(),
                "agents",
                id,
                &[
                    ("projectId", P1),
                    ("role", role),
                    ("status", status),
                    ("name", id),
                    ("createdAt", "2026-01-02T00:00:00.000Z"),
                ],
            );
        }
        // The lease is the seat: lead holds P1's live lease. Tests that need
        // another generation overwrite this row.
        let live_until = wefton_agents::lease_store::lease_time_text(
            std::time::SystemTime::now() + Duration::from_secs(3600),
        );
        state
            .project_store(P1)
            .unwrap()
            .insert(
                "leases",
                &InsertRecord {
                    id: P1.into(),
                    fields: [("leaderId", "lead"), ("expiresAt", &live_until)]
                        .into_iter()
                        .map(|(key, value)| (key.to_string(), text(value)))
                        .collect(),
                },
            )
            .unwrap();
        Self {
            root,
            _temp: temp,
            state,
        }
    }

    fn registry(&self) -> wefton_agents::agent_registry::AgentRegistry {
        agent_registry(
            self.state.clone(),
            Arc::new(wefton_process::clock::NativeClock),
        )
    }

    fn cleanup(&self, actor: &str) -> Res<wefton_maintenance::ops_cleanup::CleanupResult> {
        self.cleanup_with_force(actor, false)
    }

    fn cleanup_with_force(
        &self,
        actor: &str,
        force: bool,
    ) -> Res<wefton_maintenance::ops_cleanup::CleanupResult> {
        let process = wefton_process::tree_supervision::native_tree_supervisor(false);
        remove_retired_leftovers(
            self.state.as_ref(),
            &process,
            None,
            &self.registry(),
            &RemovalRequest {
                data_dir: self.root.clone(),
                project_id: Some(P1.into()),
                actor: actor.into(),
                force,
                agent_ids: None,
                kinds: vec![LeftoverKind::Worktree],
                now: std::time::SystemTime::now(),
            },
        )
    }

    fn prune(
        &self,
        actor: &str,
    ) -> Res<wefton_maintenance::ops_retention_data::DataRetentionResult> {
        prune_project_data(
            self.state.as_ref(),
            &self.registry(),
            &Projects,
            &ProjectPruneRequest {
                data_dir: self.root.clone(),
                project_id: P1.into(),
                actor: actor.into(),
                now: std::time::SystemTime::now(),
            },
        )
    }

    fn seed_replies(&self) -> (std::path::PathBuf, std::path::PathBuf) {
        let replies = self.root.join("replies");
        std::fs::create_dir_all(&replies).unwrap();
        let make = |name: &str, age_days: u64| {
            let path = replies.join(format!("{name}.reply"));
            let file = std::fs::File::create(&path).unwrap();
            file.set_modified(
                std::time::SystemTime::now() - Duration::from_secs(age_days * 86_400),
            )
            .unwrap();
            drop(file);
            std::fs::write(
                path.with_extension("json"),
                serde_json::json!({"projectId": P1, "agentId": "lead", "state": "done"})
                    .to_string(),
            )
            .unwrap();
            path
        };
        (make("expired", 4000), make("fresh", 0))
    }

    fn events(&self, action: &str) -> Vec<(String, V)> {
        self.state
            .audit()
            .read_since(0, &mut |_| {})
            .unwrap()
            .into_iter()
            .filter(|record| record.action == action)
            .map(|record| (record.actor, record.data))
            .collect()
    }
}

fn field<'a>(data: &'a V, key: &str) -> Option<&'a V> {
    match data {
        V::Object(map) => map.get(key),
        _ => None,
    }
}

fn reason(error: &WeftonError) -> Option<&V> {
    error.details.get("reason")
}

const REFUSED: [&str; 6] = [
    "agent:work",
    "agent:old",
    "agent:ghost",
    "agent:",
    "lead",
    "",
];

#[test]
fn gops_cleanup_leader_agent_passes_and_audits() {
    let f = Fixture::new();
    for actor in ["agent:lead", "human:owner"] {
        let result = f.cleanup(actor).unwrap();
        assert!(result.removed.is_empty(), "{actor}");
        assert_eq!(result.failed, 0, "{actor}");
    }
    let events = f.events("cleanup.summary");
    let actors: Vec<&str> = events.iter().map(|(actor, _)| actor.as_str()).collect();
    assert_eq!(actors, vec!["agent:lead", "human:owner"]);
    for (_, data) in &events {
        assert_eq!(field(data, "gate"), Some(&text("B16")));
        assert_eq!(
            field(data, "removedCount"),
            Some(&V::Number(JsonNumber::Unsigned(0)))
        );
        assert_eq!(field(data, "removedIds"), Some(&V::Array(vec![])));
    }
}

#[test]
fn gops_cleanup_force_by_leader_passes_others_refused() {
    let f = Fixture::new();
    // `--force` is the explicit confirmation; the leader's request scopes
    // what is removed, and only retired leftovers go.
    assert!(f.cleanup_with_force("agent:lead", true).is_ok());
    assert!(f.cleanup_with_force("human:owner", true).is_ok());
    for actor in ["agent:work", "agent:old", "agent:ghost"] {
        let error = f.cleanup_with_force(actor, true).unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden, "{actor}");
        assert_eq!(reason(&error), Some(&text("leader_required")), "{actor}");
    }
}

#[test]
fn gops_cleanup_expired_holder_renews() {
    let f = Fixture::new();
    // Let lead's lease run out: even the holder is refused, with the renew
    // command instead of a stranger's refusal.
    let past = wefton_agents::lease_store::lease_time_text(
        std::time::SystemTime::now() - Duration::from_secs(3600),
    );
    f.state
        .project_store(P1)
        .unwrap()
        .update("leases", P1, None, &mut |row| {
            row.fields.insert("expiresAt".into(), text(&past));
            Ok(None)
        })
        .unwrap();
    for cleanup in [
        f.cleanup("agent:lead").unwrap_err(),
        f.cleanup_with_force("agent:lead", true).unwrap_err(),
    ] {
        assert_eq!(reason(&cleanup), Some(&text("leader_lease_expired")));
        assert!(
            cleanup.message.contains("wefton leader renew"),
            "names the renew command: {}",
            cleanup.message
        );
    }
    let error = f.prune("agent:lead").unwrap_err();
    assert_eq!(reason(&error), Some(&text("leader_lease_expired")));
}

#[test]
fn gops_cleanup_worker_agent_refused() {
    let f = Fixture::new();
    for actor in REFUSED {
        let error = f.cleanup(actor).unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden, "{actor}");
        assert_eq!(reason(&error), Some(&text("leader_required")), "{actor}");
    }
    assert!(f.events("cleanup.summary").is_empty());
}

#[test]
fn gops_prune_leader_agent_passes_and_audits() {
    let f = Fixture::new();
    let (_, fresh) = f.seed_replies();
    let result = f.prune("agent:lead").unwrap();
    assert_eq!(result.skipped, None);
    assert!(fresh.exists());
    f.prune("human:owner").unwrap();
    assert!(fresh.exists());
    let events = f.events("retention.summary");
    let actors: Vec<&str> = events.iter().map(|(actor, _)| actor.as_str()).collect();
    assert_eq!(actors, vec!["agent:lead", "human:owner"]);
    for (_, data) in &events {
        assert_eq!(field(data, "gate"), Some(&text("B17")));
        assert_eq!(field(data, "trigger"), Some(&text("prune")));
        assert!(matches!(field(data, "categories"), Some(V::Object(_))));
    }
}

#[test]
fn gops_prune_worker_agent_refused() {
    let f = Fixture::new();
    let (expired, _) = f.seed_replies();
    for actor in REFUSED {
        let error = f.prune(actor).unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden, "{actor}");
        assert_eq!(reason(&error), Some(&text("leader_required")), "{actor}");
    }
    assert!(expired.exists(), "a refused prune removes nothing");
    assert!(f.events("retention.summary").is_empty());
}

struct Projects;
impl ProjectService for Projects {
    fn projects(&self) -> Res<Vec<projects::ProjectRecord>> {
        unreachable!()
    }
    fn worktrees(&self, _: &str) -> Res<Vec<projects::WorktreeRecord>> {
        unreachable!()
    }
    fn select_environment(&self, _: &str) -> Res<projects::EnvironmentSelection> {
        unreachable!()
    }
    fn set_sandbox(
        &self,
        _: &projects::SandboxSetRequest,
        _: Option<&mut projects::SandboxMutation>,
    ) -> Res<projects::ProjectSandbox> {
        unreachable!()
    }
    fn active_worktree_count(&self, _: &str) -> Res<usize> {
        Ok(0)
    }
    fn open_project(
        &self,
        _: &str,
        _: Option<&str>,
        _: Option<V>,
        _: &str,
    ) -> Res<projects::ProjectRecord> {
        unreachable!()
    }
    fn get_project(&self, project_id: &str) -> Res<projects::ProjectRecord> {
        Ok(projects::ProjectRecord {
            id: project_id.into(),
            name: "gops".into(),
            repo: None,
            policy: V::Null,
            created_at: std::time::UNIX_EPOCH,
        })
    }
    fn effective_project_limits(&self, _: &str) -> Res<V> {
        let days = |n| V::Number(JsonNumber::Unsigned(n));
        Ok(V::Object(
            [(
                "retention".into(),
                V::Object(
                    [
                        ("run_log_days".into(), days(30)),
                        ("temp_days".into(), days(7)),
                        ("reports_days".into(), days(90)),
                        ("reports_max_mb".into(), days(200)),
                        ("review_copies_retained_days".into(), days(14)),
                        ("review_copies_retained_max_mb".into(), days(2048)),
                    ]
                    .into(),
                ),
            )]
            .into(),
        ))
    }
}
