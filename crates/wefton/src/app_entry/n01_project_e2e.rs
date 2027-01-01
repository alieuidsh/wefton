use super::n01_project::{CopyPorts, open_project};
use super::{execution_inputs, state_inputs};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use wefton_contracts::child_env::ChildEnvironment;
use wefton_contracts::platform_tree_records::ProcessTreeIdentity;
use wefton_feature_ports::commands::GlobalContext;
use wefton_feature_ports::compose::{
    ServiceGraphProfile, service_graph_with_profile, service_handles,
};
use wefton_feature_ports::intake::{EffectAuthorization, EffectEvidence, EffectScope};
use wefton_foundation::core_error::WeftonError;
use wefton_process::worktree_git::run_git_output;
use wefton_projects::project_store::{
    OpenProjectRequest, ProjectStore, get_project, project_store,
};
use wefton_projects::worktree_share::HostPathProbe;
use wefton_state_ports::filesystem::AcquisitionRequest;
use wefton_state_ports::store::{
    AuditObligation, AuditedChange, InsertRecord, StatePorts, StoredRecord,
};

type R<T> = Result<T, WeftonError>;

struct Allow;

impl EffectAuthorization for Allow {
    fn authorize_effect(&self, who: &str, op: &str, scope: &EffectScope) -> R<EffectEvidence> {
        Ok(EffectEvidence {
            decision_id: "test".into(),
            principal: who.into(),
            operation: op.into(),
            scope: scope.clone(),
            authorization_revision: 1,
        })
    }
    fn with_effect(
        &self,
        _: &EffectEvidence,
        _: &str,
        _: &str,
        _: &EffectScope,
        effect: &mut dyn FnMut() -> R<()>,
    ) -> R<()> {
        effect()
    }
    fn with_native_writer(
        &self,
        _: &EffectEvidence,
        _: &str,
        _: &EffectScope,
        _: &[EffectScope],
        _: &mut dyn FnMut() -> R<ProcessTreeIdentity>,
    ) -> R<ProcessTreeIdentity> {
        Err(WeftonError {
            code: wefton_foundation::core_error::ErrorCode::InvalidInput,
            message: "unused".into(),
            details: Default::default(),
        })
    }
}

impl wefton_feature_ports::isolation::LaunchAuthorization for Allow {
    fn authorize(
        &self,
        p: &wefton_contracts::platform_policy_records::EffectivePolicy,
    ) -> R<wefton_contracts::platform_policy_records::PolicyDecisionResult> {
        Ok(
            wefton_contracts::platform_policy_records::PolicyDecisionResult {
                interface_revision: p.interface_revision.clone(),
                schema_version: p.schema_version,
                request_id: p.request_id.clone(),
                scope: p.scope.clone(),
                reason_code: p.reason_code.clone(),
                status: wefton_contracts::platform_policy_records::PolicyDecisionStatus::Authorized,
                effective_policy_revision: p.policy_revision,
            },
        )
    }
    fn authorize_recovery(
        &self,
        _: &wefton_contracts::platform_policy_records::RecoveryPolicyRequest,
    ) -> R<wefton_contracts::platform_policy_records::PolicyDecisionResult> {
        Err(WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "unused".into(),
            details: Default::default(),
        })
    }
}

struct NoPaths;

impl HostPathProbe for NoPaths {
    fn real_path(&self, _: &str) -> R<Option<String>> {
        Ok(None)
    }
    fn is_directory(&self, _: &str) -> bool {
        false
    }
}

fn environment() -> ChildEnvironment {
    std::env::vars().collect()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let args = args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
    let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
    let out = run_git_output(dir, &args, &environment(), None, &fresh).unwrap();
    assert_eq!(out.exit_code, 0, "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn git_exit(dir: &Path, args: &[&str]) -> i32 {
    let args = args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
    let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
    run_git_output(dir, &args, &environment(), None, &fresh)
        .unwrap()
        .exit_code
}

fn commit(repo: &Path, message: &str) {
    let identity = ["-c", "user.name=T", "-c", "user.email=t@example.com"];
    git(repo, &[&identity[..], &["commit", "-qm", message]].concat());
}

struct Source {
    root: PathBuf,
    request: OpenProjectRequest,
    worktree: PathBuf,
    data: PathBuf,
    evidence: PathBuf,
    head: String,
    secret_blob: String,
}

fn source(root: &Path) -> Source {
    let root = root.canonicalize().unwrap();
    let repo = root.join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("secret.txt"), "token=supersecret").unwrap();
    git(&repo, &["add", "secret.txt"]);
    commit(&repo, "add secret");
    let secret_blob = git(&repo, &["rev-parse", "HEAD:secret.txt"]);
    git(&repo, &["rm", "-q", "secret.txt"]);
    std::fs::write(repo.join("file.txt"), "content").unwrap();
    git(&repo, &["add", "file.txt"]);
    commit(&repo, "remove secret");
    let common = git(
        &repo,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    );
    let head = git(&repo, &["rev-parse", "HEAD"]);
    let branch = git(&repo, &["rev-parse", "--abbrev-ref", "HEAD"]);
    let top = repo.to_str().unwrap();
    let identity = wefton_isolation::iso_init::git_identity(top, &common, &head, &branch);
    let data = root.join("data");
    let sandbox = data.join("sandbox");
    std::fs::create_dir_all(&sandbox).unwrap();
    let meta = serde_json::json!({"git": true, "head": head, "branch": branch,
        "toplevel": top, "common_dir": common, "identity_sha256": identity});
    std::fs::write(sandbox.join("git-metadata.json"), meta.to_string()).unwrap();
    let roots = serde_json::json!({"write": [root.to_str().unwrap()]});
    std::fs::write(sandbox.join("approved-roots.json"), roots.to_string()).unwrap();
    let evidence = root.join("evidence");
    std::fs::create_dir(&evidence).unwrap();
    Source {
        request: OpenProjectRequest {
            checks_source: None,
            name: "project".into(),
            repo: Some(top.into()),
            policy: None,
            actor: "human:test".into(),
            now: std::time::SystemTime::now(),
            main_ref: None,
            verified_git_folder: None,
        },
        worktree: root.join("worker"),
        data,
        evidence,
        head,
        secret_blob,
        root,
    }
}

fn with_store<T>(root: &Path, run: impl FnOnce(&ProjectStore, &Arc<dyn StatePorts>) -> T) -> T {
    let state_dir = root.join("state");
    std::fs::create_dir_all(state_dir.join("locks")).unwrap();
    std::fs::write(state_dir.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    let context = GlobalContext {
        data_dir: state_dir,
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let graph = service_graph_with_profile(1, ServiceGraphProfile::N01).unwrap();
    let handles = Arc::new(service_handles(&graph));
    let (state, _) = state_inputs::state_inputs(&context, &handles).unwrap();
    let (execution, _) = execution_inputs::create(&handles, &context, &state, None).unwrap();
    wefton_agents::agent_registry::construct(&state, &execution, &handles).unwrap();
    let agents: Arc<dyn wefton_feature_ports::agents::AgentService> = Arc::new(
        wefton_agents::agent_registry::agent_registry(state.state.clone(), execution.clock.clone()),
    );
    let store = project_store(
        state.state.clone(),
        agents,
        execution.clock.clone(),
        execution.status_exclusion.clone(),
        (handles.clone(), handles.clone()),
        (handles.clone(), execution.backend.clone()),
        (
            execution.process.clone(),
            (
                Arc::new(NoPaths),
                execution.child_environment.clone(),
                "linux".to_string(),
                execution.git_run.clone(),
            ),
        ),
    );
    run(&store, &state.state)
}

fn test_policy() -> wefton_contracts::platform_policy_records::EffectivePolicy {
    wefton_contracts::platform_policy_records::EffectivePolicy {
        interface_revision: "test".to_string(),
        schema_version: 1,
        request_id: "test".to_string(),
        scope: wefton_contracts::platform_records::PlatformScope {
            os: "linux".to_string(),
            user_identity: "test".to_string(),
            data_dir_identity: "test".to_string(),
            project_id: None,
        },
        reason_code: "test".to_string(),
        actor_ref: "test".to_string(),
        authorization_revision: 0,
        policy_revision: 0,
        role: "worker".to_string(),
        work_access: "test".to_string(),
        approved_root_identities: vec![],
        reference_roots: vec![],
        review_roots: vec![],
        data_mounts: vec![],
        git_metadata_roots: vec![],
        git_metadata_authority: None,
        state_identity: "test".to_string(),
        version_evidence: None,
        sign_in_store_access_ref: "test".to_string(),
        install_identity: "test".to_string(),
        env_name_allowlist: vec![],
        secret_ref_names: vec![],
        network: wefton_contracts::platform_policy_records::NetworkPolicy {
            mode: wefton_contracts::platform_policy_records::NetworkMode::None,
            domain_policy_ref: None,
            native_cidr_policy_ref: None,
        },
        effective_limits: std::collections::BTreeMap::new(),
        stop_intent_revision: 0,
    }
}
fn project_rows(state: &Arc<dyn StatePorts>) -> Vec<StoredRecord> {
    state
        .store()
        .list("projects", &|_: &StoredRecord| true)
        .unwrap()
}

#[test]
fn open_project_leaves_a_shallow_copy_at_the_approved_commit_and_the_project_row() {
    let root = tempfile::tempdir().unwrap();
    let source = source(root.path());
    let filesystem =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&source.root).unwrap());
    let allocator = wefton_projects::worktree_alloc::writer_worktree_alloc(
        Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
            false,
        )),
        filesystem.clone(),
        environment(),
        "linux",
        Arc::new(wefton_process::worktree_git::GitRunAdapter),
    );
    let ports = CopyPorts {
        allocator: &allocator,
        filesystem: filesystem.as_ref(),
        effect: &Allow,
        owner_agent_id: "agent",
    };
    with_store(&source.root, |store, state| {
        let (project, copy) = open_project(
            store,
            &source.request,
            &source.worktree,
            &source.data,
            &source.evidence,
            &environment(),
            &ports,
        )
        .unwrap();
        let path = Path::new(&copy.path);
        assert!(path.is_dir());
        assert_eq!(git(path, &["rev-parse", "HEAD"]), source.head);
        assert_eq!(copy.authority.expected_head, source.head);
        assert_eq!(git(path, &["rev-list", "--all", "--count"]), "1");
        assert_eq!(git(path, &["rev-list", "HEAD", "--count"]), "1");
        assert_ne!(git_exit(path, &["cat-file", "-e", &source.secret_blob]), 0);
        assert!(git(path, &["remote"]).is_empty());
        let git_dir = git(path, &["rev-parse", "--absolute-git-dir"]);
        assert!(Path::new(&git_dir).starts_with(path));
        assert!(!Path::new(&git_dir).join("objects/info/alternates").exists());
        assert_ne!(PathBuf::from(&git_dir), source.root.join("repo/.git"));
        let rows = project_rows(state);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, project.id);
        assert_eq!(get_project(store, &project.id).unwrap(), project);
        assert!(source.evidence.join("project").is_file());
        assert!(source.evidence.join("worker-worktree").is_file());
        let mut policy = test_policy();
        policy.scope.project_id = Some(project.id.clone());
        policy.git_metadata_authority = Some(copy.authority.clone());
        let request = wefton_feature_ports::projects::WorkerGitCopyReleaseRequest {
            authority: copy.authority.clone(),
            policy,
            force: true,
            deadline: wefton_contracts::platform_records::PlatformDeadline {
                operation_id: "test".into(),
                phase: "test".into(),
                remaining_ms: 10000,
                absolute_not_after_utc: None,
                clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
            },
        };
        let original = source.root.join("original-worker");
        std::fs::rename(&source.worktree, &original).unwrap();
        std::fs::create_dir(&source.worktree).unwrap();
        std::fs::write(source.worktree.join("sentinel"), "keep").unwrap();
        assert!(
            wefton_projects::worktree_alloc::release_worker_git_copy(
                &allocator,
                state.as_ref(),
                (&Allow, &Allow),
                &request
            )
            .is_err()
        );
        assert!(source.worktree.join("sentinel").exists());
        std::fs::remove_file(source.worktree.join("sentinel")).unwrap();
        std::fs::remove_dir(&source.worktree).unwrap();
        std::fs::rename(original, &source.worktree).unwrap();
        assert!(
            wefton_projects::worktree_alloc::release_worker_git_copy(
                &allocator,
                state.as_ref(),
                (&Allow, &Allow),
                &request
            )
            .unwrap()
            .removed
        );
        assert!(!source.worktree.exists());
    });
}

#[test]
fn failure_after_the_copy_step_removes_both_the_project_row_and_the_copy() {
    let root = tempfile::tempdir().unwrap();
    let source = source(root.path());

    std::fs::write(source.evidence.join("worker-worktree"), "taken").unwrap();
    let filesystem =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&source.root).unwrap());
    let allocator = wefton_projects::worktree_alloc::writer_worktree_alloc(
        Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
            false,
        )),
        filesystem.clone(),
        environment(),
        "linux",
        Arc::new(wefton_process::worktree_git::GitRunAdapter),
    );
    let ports = CopyPorts {
        allocator: &allocator,
        filesystem: filesystem.as_ref(),
        effect: &Allow,
        owner_agent_id: "agent",
    };
    with_store(&source.root, |store, state| {
        let refused = open_project(
            store,
            &source.request,
            &source.worktree,
            &source.data,
            &source.evidence,
            &environment(),
            &ports,
        );
        assert!(refused.is_err());
        assert!(
            !source.worktree.exists(),
            "the private copy must be removed"
        );
        assert!(
            project_rows(state).is_empty(),
            "the project row must be rolled back"
        );
        assert!(!source.evidence.join("project").exists());
        assert_eq!(
            std::fs::read_to_string(source.evidence.join("worker-worktree")).unwrap(),
            "taken"
        );
    });
}

#[path = "n01_project_gates_tests.rs"]
mod gates;
#[test]
fn lead_project_open_defaults() {
    let root = tempfile::tempdir().unwrap();
    let source = source(root.path());
    let filesystem =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&source.root).unwrap());
    let allocator = wefton_projects::worktree_alloc::writer_worktree_alloc(
        Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
            false,
        )),
        filesystem.clone(),
        environment(),
        "linux",
        Arc::new(wefton_process::worktree_git::GitRunAdapter),
    );
    let ports = CopyPorts {
        allocator: &allocator,
        filesystem: filesystem.as_ref(),
        effect: &Allow,
        owner_agent_id: "worker",
    };
    with_store(&source.root, |store, _| {
        let (project, copy, evidence) = super::n01_project::open_project_defaulted(
            store,
            &source.request,
            None,
            &source.data,
            None,
            &environment(),
            &ports,
        )
        .unwrap();
        assert_eq!(
            Path::new(&copy.path),
            source
                .data
                .join("worktrees")
                .join(&project.id)
                .join("worker")
        );
        assert_eq!(evidence, source.data.join("evidence").join(&project.id));
        assert!(evidence.join("project").exists());
    });
}

#[test]
fn lead_project_open_explicit_wins() {
    let root = tempfile::tempdir().unwrap();
    let source = source(root.path());
    let filesystem =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&source.root).unwrap());
    let allocator = wefton_projects::worktree_alloc::writer_worktree_alloc(
        Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
            false,
        )),
        filesystem.clone(),
        environment(),
        "linux",
        Arc::new(wefton_process::worktree_git::GitRunAdapter),
    );
    let ports = CopyPorts {
        allocator: &allocator,
        filesystem: filesystem.as_ref(),
        effect: &Allow,
        owner_agent_id: "explicit-owner",
    };
    with_store(&source.root, |store, _| {
        let (project, copy, evidence) = super::n01_project::open_project_defaulted(
            store,
            &source.request,
            Some(&source.worktree),
            &source.data,
            Some(&source.evidence),
            &environment(),
            &ports,
        )
        .unwrap();
        assert_eq!(project.name, source.request.name);
        assert_eq!(Path::new(&copy.path), source.worktree);
        assert_eq!(copy.authority.owner_agent_id, "explicit-owner");
        assert_eq!(evidence, source.evidence);
        assert!(!source.data.join("worktrees").exists());
    });
}

#[test]
fn lead_project_open_reuses_project_for_repo() {
    let root = tempfile::tempdir().unwrap();
    let source = source(root.path());
    let filesystem =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&source.root).unwrap());
    let allocator = wefton_projects::worktree_alloc::writer_worktree_alloc(
        Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
            false,
        )),
        filesystem.clone(),
        environment(),
        "linux",
        Arc::new(wefton_process::worktree_git::GitRunAdapter),
    );
    let ports = CopyPorts {
        allocator: &allocator,
        filesystem: filesystem.as_ref(),
        effect: &Allow,
        owner_agent_id: "worker",
    };
    with_store(&source.root, |store, state| {
        let repo = source.request.repo.clone().unwrap();
        assert!(
            super::n01_project_defaults::existing_for_repo(state.as_ref(), store, &repo)
                .unwrap()
                .is_none()
        );
        let (project, _, _) = super::n01_project::open_project_defaulted(
            store,
            &source.request,
            None,
            &source.data,
            None,
            &environment(),
            &ports,
        )
        .unwrap();
        let found = super::n01_project_defaults::existing_for_repo(state.as_ref(), store, &repo)
            .unwrap()
            .expect("the open project is found by its repo");
        assert_eq!(found.id, project.id);
        super::n01_project_defaults::audit_reopen(state.as_ref(), &found, "human:test", None)
            .unwrap();
        let events = state.audit().read_since(0, &mut |_| {}).unwrap();
        let event = events.last().unwrap();
        assert_eq!(event.actor, "human:test");
        assert_eq!(event.action, "project.open");
        let wefton_foundation::core_error::JsonValue::Object(data) = &event.data else {
            panic!("audit data")
        };
        assert_eq!(
            data.get("gate"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "B12".into()
            ))
        );
        assert_eq!(
            data.get("actor"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "human:test".into()
            ))
        );
        let id = "agent_0123456789abcdef0123456789abcde1";
        let actor = format!("agent:{id}");
        let fields = [
            ("projectId", project.id.as_str()),
            ("role", "leader"),
            ("status", "IDLE"),
            ("name", "leader"),
        ]
        .into_iter()
        .map(|(key, value)| {
            (
                key.to_string(),
                wefton_foundation::core_error::JsonValue::String(value.to_string()),
            )
        })
        .collect();
        state
            .project_store(&project.id)
            .unwrap()
            .insert(
                "agents",
                &wefton_state_ports::store::InsertRecord {
                    id: id.into(),
                    fields,
                },
            )
            .unwrap();
        assert!(wefton_projects::project_gate::leader_or_human(
            store, &actor, None, None
        ));
        super::n01_project_defaults::audit_reopen(state.as_ref(), &found, &actor, None).unwrap();
        let events = state.audit().read_since(0, &mut |_| {}).unwrap();
        let event = events.last().unwrap();
        assert_eq!(event.actor, actor);
        let wefton_foundation::core_error::JsonValue::Object(data) = &event.data else {
            panic!("audit data")
        };
        assert_eq!(
            data.get("gate"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "B12".into()
            ))
        );
        assert_eq!(
            data.get("actor"),
            Some(&wefton_foundation::core_error::JsonValue::String(actor))
        );
        assert!(
            super::n01_project_defaults::existing_for_repo(state.as_ref(), store, "/no/such/repo")
                .unwrap()
                .is_none()
        );
        assert_eq!(project_rows(state).len(), 1);
        let paths = super::n01_project_defaults::reuse_paths(state.as_ref(), &project.id).unwrap();
        assert!(paths.worktree.is_none() && paths.evidence_dir.is_none());
        assert!(paths.warnings.is_empty());
        let missing = source.root.join("absent");
        state
            .store()
            .update("projects", &project.id, None, &mut |row| {
                use wefton_foundation::core_error::JsonValue;
                row.fields.insert(
                    "worktree".into(),
                    JsonValue::String(missing.to_string_lossy().into_owned()),
                );
                row.fields.insert(
                    "evidenceDir".into(),
                    JsonValue::String(source.evidence.to_string_lossy().into_owned()),
                );
                Ok(None)
            })
            .unwrap();
        let paths = super::n01_project_defaults::reuse_paths(state.as_ref(), &project.id).unwrap();
        assert_eq!(paths.worktree.as_deref(), missing.to_str());
        assert_eq!(paths.evidence_dir.as_deref(), source.evidence.to_str());
        assert_eq!(paths.warnings, ["worktree_missing"]);
        state
            .store()
            .update("projects", &project.id, None, &mut |row| {
                use wefton_foundation::core_error::JsonValue;
                row.fields.insert(
                    "worktree".into(),
                    JsonValue::String(source.root.to_string_lossy().into_owned()),
                );
                row.fields.insert(
                    "evidenceDir".into(),
                    JsonValue::String(missing.to_string_lossy().into_owned()),
                );
                Ok(None)
            })
            .unwrap();
        let paths = super::n01_project_defaults::reuse_paths(state.as_ref(), &project.id).unwrap();
        assert_eq!(paths.warnings, ["evidence_dir_missing"]);
    });
}

#[test]
fn lead_project_open_defaulted_refuses_unknown_agent_before_creating_project() {
    let root = tempfile::tempdir().unwrap();
    let mut source = source(root.path());
    source.request.actor = "agent:unknown".into();
    let filesystem =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&source.root).unwrap());
    let allocator = wefton_projects::worktree_alloc::writer_worktree_alloc(
        Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
            false,
        )),
        filesystem.clone(),
        environment(),
        "linux",
        Arc::new(wefton_process::worktree_git::GitRunAdapter),
    );
    let ports = CopyPorts {
        allocator: &allocator,
        filesystem: filesystem.as_ref(),
        effect: &Allow,
        owner_agent_id: "worker",
    };
    with_store(&source.root, |store, state| {
        let error = super::n01_project::open_project_defaulted(
            store,
            &source.request,
            None,
            &source.data,
            None,
            &environment(),
            &ports,
        )
        .unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "leader_required".into()
            )),
        );
        assert!(project_rows(state).is_empty());
        assert!(!source.data.join("worktrees").exists());
    });
}

/// A first open in a fresh data folder that is refused after it made its folders leaves none of
/// them behind, the shared `worktrees` and `evidence` folders included, and keeps the row out.
#[test]
fn failed_first_open_leaves_no_folder_it_created() {
    let root = tempfile::tempdir().unwrap();
    let mut source = source(root.path());
    let plain = source.root.join("plain");
    std::fs::create_dir(&plain).unwrap();
    std::fs::write(plain.join("keep.txt"), "not a repository").unwrap();
    source.request.repo = Some(plain.to_string_lossy().into_owned());
    let filesystem =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&source.root).unwrap());
    let allocator = wefton_projects::worktree_alloc::writer_worktree_alloc(
        Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
            false,
        )),
        filesystem.clone(),
        environment(),
        "linux",
        Arc::new(wefton_process::worktree_git::GitRunAdapter),
    );
    let ports = CopyPorts {
        allocator: &allocator,
        filesystem: filesystem.as_ref(),
        effect: &Allow,
        owner_agent_id: "worker",
    };
    let listing = |dir: &Path| {
        let mut names: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        names
    };
    with_store(&source.root, |store, state| {
        let before = listing(&source.data);
        let error = super::n01_project::open_project_defaulted(
            store,
            &source.request,
            None,
            &source.data,
            None,
            &environment(),
            &ports,
        )
        .unwrap_err();
        assert!(project_rows(state).is_empty(), "{error:?}");
        assert_eq!(listing(&source.data), before, "{error:?}");
        assert_eq!(
            std::fs::read_to_string(plain.join("keep.txt")).unwrap(),
            "not a repository"
        );
    });
}

const D15_CHILD_ROOT: &str = "WEFTON_D15_CHILD_ROOT";
const D15_ROOT_MODE: &str = "WEFTON_D15_ROOT_MODE";

#[test]
fn d15_data_dir_tree_is_owner_only_under_any_umask() {
    for (mask, root_mode) in [
        (0o022u32, 0o700u32),
        (0o002, 0o700),
        (0o000, 0o700),
        (0o000, 0o755),
    ] {
        let root = tempfile::tempdir().unwrap();
        let status = std::process::Command::new("sh")
            .arg("-c")
            .arg("umask \"$1\"; shift; exec \"$@\"")
            .arg("d15")
            .arg(format!("{mask:o}"))
            .arg(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg("app_entry::n01_project_e2e::d15_child_scenario")
            .arg("--nocapture")
            .env(D15_CHILD_ROOT, root.path())
            .env(D15_ROOT_MODE, format!("{root_mode:o}"))
            .status()
            .unwrap();
        assert!(
            status.success(),
            "umask {mask:03o} with a {root_mode:o} data root left a group/other-accessible entry below it"
        );
    }
}

#[test]
fn d15_child_scenario() {
    let Some(root) = std::env::var_os(D15_CHILD_ROOT) else {
        wefton_foundation::eprintln_clean!("SKIP: only runs as a child of its parent test");
        return;
    };
    let root = PathBuf::from(root);
    let data = root.join("d15");
    d15_run_setup_and_project_open(&root, &data);
    d15_assert_owner_only_tree(&data);
}

fn d15_run_setup_and_project_open(root: &Path, data: &Path) -> GlobalContext {
    use wefton_foundation::core_error::JsonValue;
    wefton_host_state::data_root::create_data_root(data).unwrap();
    if let Some(mode) = std::env::var(D15_ROOT_MODE)
        .ok()
        .and_then(|mode| u32::from_str_radix(&mode, 8).ok())
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(data, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    let context = GlobalContext {
        data_dir: data.into(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let graph = service_graph_with_profile(1, ServiceGraphProfile::N01).unwrap();
    let handles = Arc::new(service_handles(&graph));
    let (inputs, _) = state_inputs::state_inputs(&context, &handles).unwrap();
    let state = inputs.state.clone();
    let source = source(root);
    wefton_isolation_backends::init_native::write(
        data,
        &data.join("sandbox.json"),
        br#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#,
    )
    .unwrap();
    let boundary = {
        let pinned = inputs.filesystem.checked_path(data, false).unwrap();
        let identity = pinned.identity().expect("data root identity");
        inputs
            .filesystem
            .acquire(&AcquisitionRequest {
                registered_source: data.into(),
                authorized_identity: identity,
            })
            .unwrap()
    };
    for name in ["locks", "sandbox"] {
        if boundary.stat(Path::new(name)).unwrap().is_none() {
            boundary.create_private_directory(Path::new(name)).unwrap();
        }
    }
    boundary.close().unwrap();
    let roots = serde_json::json!({"write": [source.root.to_str().unwrap()]});
    let meta = serde_json::json!({"toplevel": source.request.repo});
    for (name, value) in [
        ("sandbox/approved-roots.json", roots),
        ("sandbox/git-metadata.json", meta),
    ] {
        wefton_isolation_backends::init_native::write(
            data,
            &data.join(name),
            serde_json::to_string(&value).unwrap().as_bytes(),
        )
        .unwrap();
    }
    let project_id = "project_0000000000000000000000000000d15a";
    state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: project_id.into(),
                fields: Default::default(),
            },
        )
        .unwrap();
    let obligation_key = "audit.obligation/643135".to_string();
    let event = wefton_state_ports::audit::sanitize_audit_event(
        "human",
        "d15",
        &JsonValue::Null,
        &JsonValue::Null,
        &JsonValue::Object(
            [(
                "outboxKey".to_string(),
                JsonValue::String(obligation_key.clone()),
            )]
            .into_iter()
            .collect(),
        ),
        &wefton_foundation::redact::held_value_registry(),
    )
    .unwrap();
    state
        .store()
        .commit_audited(
            &[AuditedChange::Insert {
                collection: "projects".into(),
                record: InsertRecord {
                    id: "project_0000000000000000000000000000d15b".into(),
                    fields: Default::default(),
                },
            }],
            &[AuditObligation {
                key: obligation_key,
                after_seq: 0,
                event,
            }],
        )
        .unwrap();
    super::n01_project_defaults::directory(
        data,
        project_id,
        "worktrees",
        inputs.filesystem.as_ref(),
    )
    .unwrap();
    super::n01_project_defaults::directory(
        data,
        project_id,
        "evidence",
        inputs.filesystem.as_ref(),
    )
    .unwrap();
    let filesystem =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&source.root).unwrap());
    let allocator = wefton_projects::worktree_alloc::writer_worktree_alloc(
        Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
            false,
        )),
        filesystem.clone(),
        environment(),
        "linux",
        Arc::new(wefton_process::worktree_git::GitRunAdapter),
    );
    let ports = CopyPorts {
        allocator: &allocator,
        filesystem: filesystem.as_ref(),
        effect: &Allow,
        owner_agent_id: "agent",
    };
    let (execution, _) =
        super::execution_inputs::create(&handles, &context, &inputs, None).unwrap();
    wefton_agents::agent_registry::construct(&inputs, &execution, &handles).unwrap();
    let agents: Arc<dyn wefton_feature_ports::agents::AgentService> = Arc::new(
        wefton_agents::agent_registry::agent_registry(state.clone(), execution.clock.clone()),
    );
    let store = project_store(
        state.clone(),
        agents,
        execution.clock.clone(),
        execution.status_exclusion.clone(),
        (handles.clone(), handles.clone()),
        (handles.clone(), execution.backend.clone()),
        (
            execution.process.clone(),
            (
                Arc::new(NoPaths),
                execution.child_environment.clone(),
                "linux".to_string(),
                execution.git_run.clone(),
            ),
        ),
    );
    let (_, copy) = open_project(
        &store,
        &source.request,
        &source.worktree,
        data,
        &source.evidence,
        &environment(),
        &ports,
    )
    .unwrap();
    assert!(Path::new(&copy.path).is_dir());
    context
}

fn d15_assert_owner_only_tree(data: &Path) {
    use std::os::unix::fs::PermissionsExt;
    fn visit(base: &Path, dir: &Path, bad: &mut Vec<String>, seen: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path
                .strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            let metadata = std::fs::symlink_metadata(&path).unwrap();
            if metadata.file_type().is_symlink() {
                bad.push(format!("symlink {name}"));
                continue;
            }
            let mode = metadata.permissions().mode();
            if mode & 0o077 != 0 {
                bad.push(format!("{:o} {name}", mode & 0o7777));
            }
            seen.push(name);
            if metadata.is_dir() {
                visit(base, &path, bad, seen);
            }
        }
    }
    let mut bad = Vec::new();
    let mut seen = Vec::new();
    visit(data, data, &mut bad, &mut seen);
    assert!(
        !seen.is_empty(),
        "the walked tree must not be empty, or the check proves nothing"
    );
    for required in [
        "wefton.db",
        "audit.log",
        "sandbox.json",
        "locks",
        "locks/audit-obligations.lock",
        "sandbox",
        "sandbox/approved-roots.json",
        "sandbox/git-metadata.json",
        "worktrees/project_0000000000000000000000000000d15a",
        "evidence/project_0000000000000000000000000000d15a",
    ] {
        assert!(
            seen.iter().any(|name| name == required),
            "setup/project open must create {required}; saw {seen:?}"
        );
    }
    assert!(
        bad.is_empty(),
        "group/other-accessible entries under the data dir: {bad:?}"
    );
}

// gitrepo-reviewed: git_person
fn git_person(dir: &Path, args: &[&str]) -> String {
    let args = args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
    let person = wefton_foundation::git_repo::GitRepo::person_argument(dir);
    let out = run_git_output(dir, &args, &environment(), None, &person).unwrap();
    assert_eq!(out.exit_code, 0, "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn linked_source(root: &std::path::Path) -> (Source, std::path::PathBuf) {
    let mut source = source(root);
    let repo = source.root.join("repo");
    let linked = source.root.join("linked");
    git(
        &repo,
        &["worktree", "add", linked.to_str().unwrap(), "-b", "linked"],
    );
    let linked = linked.canonicalize().unwrap();
    // The setup ran in the linked worktree: its metadata names it.
    let common = git_person(
        &linked,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    );
    let head = git_person(&linked, &["rev-parse", "HEAD"]);
    let branch = git_person(&linked, &["rev-parse", "--abbrev-ref", "HEAD"]);
    let top = linked.to_str().unwrap();
    let identity = wefton_isolation::iso_init::git_identity(top, &common, &head, &branch);
    let meta = serde_json::json!({"git": true, "head": head, "branch": branch,
        "toplevel": top, "common_dir": common, "identity_sha256": identity});
    std::fs::write(
        source.data.join("sandbox/git-metadata.json"),
        meta.to_string(),
    )
    .unwrap();
    source.request.repo = Some(top.into());
    (source, linked)
}

/// R8 open: `wefton project open` on a linked worktree stores the verified folder in the
/// project record and leaves the worker copy at the approved commit.
#[test]
fn open_project_on_a_linked_worktree_stores_the_verified_folder() {
    let root = tempfile::tempdir().unwrap();
    let (source, linked) = linked_source(root.path());
    let filesystem =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&source.root).unwrap());
    let allocator = wefton_projects::worktree_alloc::writer_worktree_alloc(
        Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
            false,
        )),
        filesystem.clone(),
        environment(),
        "linux",
        Arc::new(wefton_process::worktree_git::GitRunAdapter),
    );
    let ports = CopyPorts {
        allocator: &allocator,
        filesystem: filesystem.as_ref(),
        effect: &Allow,
        owner_agent_id: "worker",
    };
    with_store(&source.root, |store, state| {
        let (project, copy, _) = super::n01_project::open_project_defaulted(
            store,
            &source.request,
            None,
            &source.data,
            None,
            &environment(),
            &ports,
        )
        .unwrap();
        assert_eq!(
            project.repo.as_deref(),
            Some(linked.to_str().unwrap()),
            "the record keeps the verified folder"
        );
        assert_eq!(get_project(store, &project.id).unwrap().repo, project.repo);
        // The row carries the verified git folder from the open: the main
        // checkout's common folder, canonical, with its device and inode.
        let row = state.store().get("projects", &project.id).unwrap().unwrap();
        let stored = wefton_foundation::git_repo::VerifiedGitFolder::from_row(&row.fields)
            .expect("the row names the verified folder");
        let common = source.root.join("repo/.git").canonicalize().unwrap();
        let (dev, ino) = wefton_foundation::git_repo::VerifiedGitFolder::file_id(&common).unwrap();
        assert_eq!(stored.path(), common.as_path());
        assert_eq!((stored.dev(), stored.ino()), (dev, ino));
        let path = Path::new(&copy.path);
        assert!(path.is_dir());
        assert_eq!(git(path, &["rev-parse", "HEAD"]), source.head);
    });
}

/// R8 open: a linked worktree whose pointer does not verify is refused with one sentence
/// that names the folder to open instead, and keeps no record behind.
#[cfg(target_os = "linux")]
#[test]
fn open_project_on_a_broken_linked_worktree_names_another_folder() {
    let root = tempfile::tempdir().unwrap();
    let (source, linked) = linked_source(root.path());
    std::fs::write(linked.join(".git"), "gitdir: /nonexistent-admin\n").unwrap();
    let filesystem =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&source.root).unwrap());
    let allocator = wefton_projects::worktree_alloc::writer_worktree_alloc(
        Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
            false,
        )),
        filesystem.clone(),
        environment(),
        "linux",
        Arc::new(wefton_process::worktree_git::GitRunAdapter),
    );
    let ports = CopyPorts {
        allocator: &allocator,
        filesystem: filesystem.as_ref(),
        effect: &Allow,
        owner_agent_id: "worker",
    };
    with_store(&source.root, |store, state| {
        let error = super::n01_project::open_project_defaulted(
            store,
            &source.request,
            None,
            &source.data,
            None,
            &environment(),
            &ports,
        )
        .unwrap_err();
        assert!(
            error.message.contains("open the repository that holds it"),
            "one sentence names another folder: {}",
            error.message
        );
        assert!(
            !error.message.contains('\n'),
            "a single sentence: {}",
            error.message
        );
        assert!(project_rows(state).is_empty());
    });
}
