#[path = "dg_gitcopy/fixtures_fs.rs"]
mod fixtures_fs;
#[path = "dg_gitcopy/fixtures_ports.rs"]
mod fixtures_ports;

use std::collections::BTreeMap;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;

use fixtures_fs::MemFs;
use fixtures_ports::ACTOR;
use fixtures_ports::FakeAgents;
use fixtures_ports::FakeAudit;
use fixtures_ports::FakeBackend;
use fixtures_ports::FakeClock;
use fixtures_ports::FakeCreds;
use fixtures_ports::FakeEffects;
use fixtures_ports::FakeGit;
use fixtures_ports::FakeIsolation;
use fixtures_ports::FakeLaunchAuth;
use fixtures_ports::FakeProbe;
use fixtures_ports::FakeProcess;
use fixtures_ports::FakeState;
use fixtures_ports::FakeStatusExclusion;
use fixtures_ports::FakeStore;
use fixtures_ports::FakeTasks;
use fixtures_ports::GitCopyState;
use fixtures_ports::HEAD;
use fixtures_ports::LockMode;
use fixtures_ports::OTHER_HEAD;
use fixtures_ports::PEER;
use fixtures_ports::PROJ;
use fixtures_ports::WORKER;
use fixtures_ports::agent_row;
use fixtures_ports::task_json;
use fixtures_ports::text;
use wefton_contracts::child_env::ChildEnvironment;
use wefton_contracts::platform_policy_records::EffectivePolicy;
use wefton_contracts::platform_policy_records::NetworkMode;
use wefton_contracts::platform_policy_records::NetworkPolicy;
use wefton_contracts::platform_records::ClockEvidence;
use wefton_contracts::platform_records::PlatformDeadline;
use wefton_contracts::platform_records::PlatformScope;
use wefton_feature_ports::projects::ProjectService;
use wefton_feature_ports::projects::WorkerGitCopyRequest;
use wefton_foundation::core_error::ErrorCode;
use wefton_foundation::core_error::JsonValue;
use wefton_foundation::core_error::WeftonError;
use wefton_projects::project_store::ProjectStore;
use wefton_projects::project_store::project_store;
use wefton_projects::worker_git_copy_sweep::SweepRequest;
use wefton_projects::worker_git_copy_sweep::sweep_worker_git_copies;
use wefton_state_ports::filesystem::EntryKind;

fn policy() -> EffectivePolicy {
    EffectivePolicy {
        interface_revision: "test".into(),
        schema_version: 1,
        request_id: "copy".into(),
        scope: PlatformScope {
            os: "linux".into(),
            user_identity: "test".into(),
            data_dir_identity: "test".into(),
            project_id: Some(PROJ.into()),
        },
        reason_code: "test".into(),
        actor_ref: ACTOR.into(),
        authorization_revision: 1,
        policy_revision: 1,
        role: "worker".into(),
        work_access: "rw".into(),
        approved_root_identities: vec![],
        reference_roots: vec![],
        review_roots: vec![],
        data_mounts: vec![],
        git_metadata_roots: vec![],
        git_metadata_authority: None,
        state_identity: "test".into(),
        version_evidence: None,
        sign_in_store_access_ref: "test".into(),
        install_identity: "test".into(),
        env_name_allowlist: vec![],
        secret_ref_names: vec![],
        network: NetworkPolicy {
            mode: NetworkMode::None,
            domain_policy_ref: None,
            native_cidr_policy_ref: None,
        },
        effective_limits: BTreeMap::new(),
        stop_intent_revision: 0,
    }
}

fn deadline() -> PlatformDeadline {
    PlatformDeadline {
        operation_id: "copy".into(),
        phase: "test".into(),
        remaining_ms: 120_000,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Unconfirmed,
    }
}

fn project_fields(repo: &str) -> BTreeMap<String, JsonValue> {
    BTreeMap::from([
        ("name".into(), text("alpha")),
        ("repo".into(), text(repo)),
        ("policy".into(), JsonValue::Object(BTreeMap::new())),
        ("createdAt".into(), text("2026-01-01T00:00:00.000Z")),
    ])
}

struct Harness {
    owner: ProjectStore,
    fs: MemFs,
    git: Arc<FakeGit>,
    agents: Arc<FakeAgents>,
    tasks: Arc<FakeTasks>,
    audit: Arc<FakeAudit>,
    repo: PathBuf,
    target: PathBuf,
}

fn seed_source_repo(fs: &MemFs, repo: &Path) {
    fs.mkdir(repo);
    fs.mkdir(&repo.join(".git"));
    fs.mkdir(&repo.join(".git/objects"));
    fs.write_file(&repo.join(".git/HEAD"), b"ref: refs/heads/main\n");
    fs.write_file(
        &repo.join(".git/packed-refs"),
        format!("{HEAD} refs/heads/main\n").as_bytes(),
    );
}

fn build_harness() -> Harness {
    let root = std::env::temp_dir().join("wefton-mem");
    let fs = MemFs::new(&root);
    let data = root.join("data");
    let repo = root.join("project space 專案");
    let parent = data.join(PROJ);
    let target = parent.join("worker space 測試");
    fs.mkdir(&data);
    fs.mkdir(&parent);
    seed_source_repo(&fs, &repo);

    let store = FakeStore {
        projects: Mutex::new(std::collections::HashMap::new()),
    };
    store.seed(PROJ, project_fields(repo.to_str().unwrap()));
    let audit = Arc::new(FakeAudit::new());
    let state = Arc::new(FakeState {
        store,
        audit: audit.clone(),
        fs: fs.clone(),
        creds: FakeCreds,
    });
    let agents = Arc::new(FakeAgents::new());
    let tasks = Arc::new(FakeTasks::new());
    let git = Arc::new(FakeGit::new());
    let owner = project_store(
        state,
        agents.clone(),
        Arc::new(FakeClock),
        Arc::new(FakeStatusExclusion),
        (Arc::new(FakeLaunchAuth), Arc::new(FakeEffects)),
        (Arc::new(FakeIsolation), Arc::new(FakeBackend)),
        (
            Arc::new(FakeProcess),
            (
                Arc::new(FakeProbe),
                ChildEnvironment::new(),
                "linux".into(),
                git.clone(),
            ),
        ),
    );
    Harness {
        owner,
        fs,
        git,
        agents,
        tasks,
        audit,
        repo,
        target,
    }
}

fn prepare_copy(harness: &Harness, owner_id: &str, target: &Path, status: &str) -> String {
    harness.agents.seed(
        owner_id,
        agent_row(PROJ, target.to_str().unwrap(), status, &[]),
    );
    let request = WorkerGitCopyRequest {
        repo: harness.repo.to_str().map(str::to_owned),
        worktree: target.to_str().unwrap().into(),
        name: None,
        project_id: PROJ.into(),
        owner_agent_id: owner_id.into(),
        policy: policy(),
        max_bytes: 1_000_000,
        deadline: deadline(),
        verified_git_folder: None,
    };
    let copy = harness
        .owner
        .prepare_worker_git_copy(&request)
        .expect("real create path prepares the copy");
    assert!(harness.fs.present(target));
    copy.authority.authority_ref.clone()
}

fn sweep_request(dry_run: bool) -> SweepRequest {
    SweepRequest {
        actor: ACTOR.into(),
        project_id: Some(PROJ.into()),
        dry_run,
        max_copies: 64,
    }
}

fn audit_actions(harness: &Harness) -> Vec<String> {
    harness
        .audit
        .events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|event| match event {
            JsonValue::Object(fields) => match fields.get("action") {
                Some(JsonValue::String(action)) => Some(action.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

fn retire(harness: &Harness, owner_id: &str) {
    let target = harness.target.clone();
    harness.agents.seed(
        owner_id,
        agent_row(PROJ, target.to_str().unwrap(), "RETIRED", &[]),
    );
}

fn seed_clean_git(harness: &Harness, target: &Path) {
    harness.git.seed(
        target,
        GitCopyState {
            head: HEAD.into(),
            dirty: false,
            fail: false,
            user_identity: None,
        },
    );
}

fn sweep(harness: &Harness, dry_run: bool) -> wefton_projects::worker_git_copy_sweep::SweepResult {
    sweep_worker_git_copies(
        &harness.owner,
        harness.tasks.as_ref(),
        &ChildEnvironment::new(),
        &sweep_request(dry_run),
    )
    .expect("sweep runs")
}

#[test]
fn retired_clean_copy_is_removed_with_its_record() {
    let harness = build_harness();
    let authority = prepare_copy(&harness, WORKER, &harness.target.clone(), "IDLE");
    retire(&harness, WORKER);
    seed_clean_git(&harness, &harness.target.clone());

    let result = sweep(&harness, false);
    assert!(result.kept.is_empty(), "kept: {:?}", result.kept);
    assert!(!result.truncated);
    assert_eq!(result.removed.len(), 1);
    assert_eq!(result.removed[0].authority_ref, authority);
    assert_eq!(result.removed[0].agent_id, WORKER);
    assert!(!result.removed[0].record_only);
    assert!(!harness.fs.present(&harness.target.clone()));
    assert_eq!(audit_actions(&harness), ["worker_git_copy.sweep_removed"]);
    let event = format!("{:?}", harness.audit.events.lock().unwrap()[0]);
    assert!(event.contains(WORKER), "audit names the agent: {event}");
    assert!(
        event.contains("worker space 測試"),
        "audit names the path: {event}"
    );

    let again = sweep(&harness, false);
    assert!(again.removed.is_empty() && again.kept.is_empty());
}

#[test]
fn live_agent_copy_is_kept_before_any_git_read() {
    let harness = build_harness();
    prepare_copy(&harness, WORKER, &harness.target.clone(), "IDLE");
    seed_clean_git(&harness, &harness.target.clone());

    let result = sweep(&harness, false);
    assert!(result.removed.is_empty());
    assert_eq!(result.kept.len(), 1);
    assert_eq!(result.kept[0].reason, "agent_live");
    assert!(harness.fs.present(&harness.target.clone()));
    assert_eq!(harness.git.call_count("status"), 0);
    assert!(audit_actions(&harness).is_empty());
}

#[test]
fn gone_agent_copy_is_removed() {
    let harness = build_harness();
    let authority = prepare_copy(&harness, WORKER, &harness.target.clone(), "IDLE");
    harness.agents.rows.lock().unwrap().remove(WORKER);
    seed_clean_git(&harness, &harness.target.clone());

    let result = sweep(&harness, false);
    assert!(result.kept.is_empty(), "kept: {:?}", result.kept);
    assert_eq!(result.removed.len(), 1);
    assert_eq!(result.removed[0].authority_ref, authority);
    assert!(!harness.fs.present(&harness.target.clone()));
    assert_eq!(audit_actions(&harness), ["worker_git_copy.sweep_removed"]);
}

#[test]
fn registry_error_keeps_the_copy() {
    let harness = build_harness();
    prepare_copy(&harness, WORKER, &harness.target.clone(), "IDLE");
    retire(&harness, WORKER);
    *harness.agents.get_error.lock().unwrap() = Some(WeftonError {
        code: ErrorCode::IoError,
        message: "fixture registry down".into(),
        details: BTreeMap::new(),
    });

    let result = sweep(&harness, false);
    assert!(result.removed.is_empty());
    assert_eq!(result.kept.len(), 1);
    assert_eq!(result.kept[0].reason, "registry_unavailable");
    assert!(harness.fs.present(&harness.target.clone()));
    assert!(audit_actions(&harness).is_empty());
}

#[test]
fn open_task_keeps_the_copy() {
    let harness = build_harness();
    prepare_copy(&harness, WORKER, &harness.target.clone(), "IDLE");
    retire(&harness, WORKER);
    seed_clean_git(&harness, &harness.target.clone());
    harness.tasks.rows.lock().unwrap().push(task_json(
        "task_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        Some(WORKER),
        "ASSIGNED",
    ));

    let result = sweep(&harness, false);
    assert!(result.removed.is_empty());
    assert_eq!(result.kept.len(), 1);
    assert_eq!(result.kept[0].reason, "open_task");
    assert!(harness.fs.present(&harness.target.clone()));
    assert!(audit_actions(&harness).is_empty());
}

#[test]
fn closed_tasks_do_not_block_removal() {
    let harness = build_harness();
    prepare_copy(&harness, WORKER, &harness.target.clone(), "IDLE");
    retire(&harness, WORKER);
    seed_clean_git(&harness, &harness.target.clone());
    let mut rows = harness.tasks.rows.lock().unwrap();
    rows.push(task_json(
        "task_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        Some(WORKER),
        "DONE",
    ));
    rows.push(task_json(
        "task_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        Some(WORKER),
        "CANCELLED",
    ));
    rows.push(task_json(
        "task_cccccccccccccccccccccccccccccccc",
        Some(WORKER),
        "FAILED",
    ));
    rows.push(task_json(
        "task_dddddddddddddddddddddddddddddddd",
        Some(PEER),
        "ASSIGNED",
    ));
    drop(rows);

    let result = sweep(&harness, false);
    assert!(result.kept.is_empty(), "kept: {:?}", result.kept);
    assert_eq!(result.removed.len(), 1);
}

#[test]
fn dirty_copy_is_kept() {
    let harness = build_harness();
    prepare_copy(&harness, WORKER, &harness.target.clone(), "IDLE");
    retire(&harness, WORKER);
    harness.git.seed(
        &harness.target.clone(),
        GitCopyState {
            head: HEAD.into(),
            dirty: true,
            fail: false,
            user_identity: None,
        },
    );

    let result = sweep(&harness, false);
    assert!(result.removed.is_empty());
    assert_eq!(result.kept.len(), 1);
    assert_eq!(result.kept[0].reason, "dirty");
    assert!(harness.fs.present(&harness.target.clone()));
    assert!(audit_actions(&harness).is_empty());
}

#[test]
fn unpushed_copy_is_kept() {
    let harness = build_harness();
    prepare_copy(&harness, WORKER, &harness.target.clone(), "IDLE");
    retire(&harness, WORKER);
    harness.git.seed(
        &harness.target.clone(),
        GitCopyState {
            head: OTHER_HEAD.into(),
            dirty: false,
            fail: false,
            user_identity: None,
        },
    );

    let result = sweep(&harness, false);
    assert!(result.removed.is_empty());
    assert_eq!(result.kept.len(), 1);
    assert_eq!(result.kept[0].reason, "unpushed_ref:HEAD");
    assert!(harness.fs.present(&harness.target.clone()));
    assert!(audit_actions(&harness).is_empty());
}

#[test]
fn git_failure_keeps_the_copy() {
    let harness = build_harness();
    prepare_copy(&harness, WORKER, &harness.target.clone(), "IDLE");
    retire(&harness, WORKER);
    harness.git.seed(
        &harness.target.clone(),
        GitCopyState {
            head: HEAD.into(),
            dirty: false,
            fail: true,
            user_identity: None,
        },
    );

    let result = sweep(&harness, false);
    assert!(result.removed.is_empty());
    assert_eq!(result.kept.len(), 1);
    assert_eq!(result.kept[0].reason, "dirty");
    assert!(harness.fs.present(&harness.target.clone()));
    assert!(audit_actions(&harness).is_empty());
}

#[test]
fn record_without_directory_is_cleaned() {
    let harness = build_harness();
    let authority = prepare_copy(&harness, WORKER, &harness.target.clone(), "IDLE");
    retire(&harness, WORKER);
    seed_clean_git(&harness, &harness.target.clone());
    harness.fs.remove_subtree(&harness.target.clone());

    let result = sweep(&harness, false);
    assert!(result.kept.is_empty(), "kept: {:?}", result.kept);
    assert_eq!(result.removed.len(), 1);
    assert_eq!(result.removed[0].authority_ref, authority);
    assert!(result.removed[0].record_only);
    assert_eq!(audit_actions(&harness), ["worker_git_copy.sweep_removed"]);
}

#[test]
fn dry_run_keeps_tree_and_record() {
    let harness = build_harness();
    let authority = prepare_copy(&harness, WORKER, &harness.target.clone(), "IDLE");
    retire(&harness, WORKER);
    seed_clean_git(&harness, &harness.target.clone());

    let result = sweep(&harness, true);
    assert!(result.removed.is_empty());
    assert_eq!(result.kept.len(), 1);
    assert_eq!(result.kept[0].authority_ref, authority);
    assert_eq!(result.kept[0].reason, "dry_run");
    assert!(harness.fs.present(&harness.target.clone()));
    assert!(audit_actions(&harness).is_empty());

    let live = sweep(&harness, false);
    assert_eq!(live.removed.len(), 1);
    assert_eq!(live.removed[0].authority_ref, authority);
}

#[test]
fn replaced_tree_is_skipped_with_record_intact() {
    let harness = build_harness();
    let authority = prepare_copy(&harness, WORKER, &harness.target.clone(), "IDLE");
    retire(&harness, WORKER);
    seed_clean_git(&harness, &harness.target.clone());

    harness
        .fs
        .swap_identity(&harness.target.clone(), EntryKind::File);

    let result = sweep(&harness, false);
    assert!(result.removed.is_empty());
    assert_eq!(result.kept.len(), 1);
    assert_eq!(result.kept[0].authority_ref, authority);
    assert_eq!(result.kept[0].reason, "identity_mismatch");
    assert!(harness.fs.present(&harness.target.clone()));
    assert!(audit_actions(&harness).is_empty());

    let again = sweep(&harness, false);
    assert_eq!(again.kept.len(), 1);
    assert_eq!(again.kept[0].reason, "identity_mismatch");
}

#[test]
fn held_lock_keeps_the_copy() {
    let harness = build_harness();
    prepare_copy(&harness, WORKER, &harness.target.clone(), "IDLE");
    retire(&harness, WORKER);
    seed_clean_git(&harness, &harness.target.clone());
    *harness.agents.lock_mode.lock().unwrap() = LockMode::Contended;

    let result = sweep(&harness, false);
    assert!(result.removed.is_empty());
    assert_eq!(result.kept.len(), 1);
    assert_eq!(result.kept[0].reason, "lock_held");
    assert!(harness.fs.present(&harness.target.clone()));
    assert!(audit_actions(&harness).is_empty());
}

#[test]
fn lock_error_keeps_the_copy() {
    let harness = build_harness();
    prepare_copy(&harness, WORKER, &harness.target.clone(), "IDLE");
    retire(&harness, WORKER);
    seed_clean_git(&harness, &harness.target.clone());
    *harness.agents.lock_mode.lock().unwrap() = LockMode::Error;

    let result = sweep(&harness, false);
    assert!(result.removed.is_empty());
    assert_eq!(result.kept.len(), 1);
    assert_eq!(result.kept[0].reason, "lock_held");
    assert!(harness.fs.present(&harness.target.clone()));
    assert!(audit_actions(&harness).is_empty());
}

#[test]
fn live_sharer_keeps_the_copy_until_it_retires() {
    let harness = build_harness();
    let target = harness.target.clone();
    harness.agents.seed(
        WORKER,
        agent_row(PROJ, target.to_str().unwrap(), "RETIRED", &[PEER]),
    );
    harness
        .agents
        .seed(PEER, agent_row(PROJ, target.to_str().unwrap(), "IDLE", &[]));
    let request = WorkerGitCopyRequest {
        repo: harness.repo.to_str().map(str::to_owned),
        worktree: target.to_str().unwrap().into(),
        name: None,
        project_id: PROJ.into(),
        owner_agent_id: WORKER.into(),
        policy: policy(),
        max_bytes: 1_000_000,
        deadline: deadline(),
        verified_git_folder: None,
    };
    harness
        .owner
        .prepare_worker_git_copy(&request)
        .expect("real create path prepares the copy");
    seed_clean_git(&harness, &target);

    let kept = sweep(&harness, false);
    assert!(kept.removed.is_empty());
    assert_eq!(kept.kept.len(), 1);
    assert_eq!(kept.kept[0].reason, "shared_worktree");
    assert!(harness.fs.present(&target));

    harness.agents.seed(
        PEER,
        agent_row(PROJ, target.to_str().unwrap(), "RETIRED", &[]),
    );
    let removed = sweep(&harness, false);
    assert!(removed.kept.is_empty(), "kept: {:?}", removed.kept);
    assert_eq!(removed.removed.len(), 1);
}

#[test]
fn worker_copy_config_carries_host_given_identity() {
    let harness = build_harness();
    harness.git.seed(
        &harness.repo.clone(),
        GitCopyState {
            head: HEAD.into(),
            dirty: false,
            fail: false,
            user_identity: Some(("Ada Lovelace".into(), "ada@example.com".into())),
        },
    );
    let target = harness.target.clone();
    prepare_copy(&harness, WORKER, &target, "IDLE");
    let config = String::from_utf8(harness.fs.read_bytes(&target.join(".git/config")))
        .expect("config is utf-8");
    assert!(
        config.contains("[user]"),
        "worker copy pins a [user] section: {config}"
    );
    assert!(
        config.contains("name = Ada Lovelace"),
        "worker copy keeps the user's own name: {config}"
    );
    assert!(
        config.contains("email = ada@example.com"),
        "worker copy keeps the user's own email: {config}"
    );
}

#[test]
fn worker_copy_config_falls_back_to_the_agent() {
    let harness = build_harness();
    let target = harness.target.clone();
    prepare_copy(&harness, WORKER, &target, "IDLE");
    let config = String::from_utf8(harness.fs.read_bytes(&target.join(".git/config")))
        .expect("config is utf-8");
    let identity = wefton_execution_ports::git_identity::wefton_identity(WORKER);
    assert!(
        config.contains("[user]"),
        "worker copy pins a [user] section: {config}"
    );
    assert!(
        config.contains(&format!("name = {}", identity.name)),
        "worker copy names the owner agent: {config}"
    );
    assert!(
        config.contains(&format!("email = {}", identity.email)),
        "worker copy mails the owner agent: {config}"
    );
}

#[path = "dg_gitcopy/regressions.rs"]
mod regressions;
