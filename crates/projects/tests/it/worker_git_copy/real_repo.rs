use super::*;
use std::path::Path;
use std::process::Command;
use wefton_contracts::platform_policy_records::{EffectivePolicy, NetworkMode, NetworkPolicy};
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline, PlatformScope};
use wefton_contracts::platform_tree_records::ProcessTreeIdentity;
use wefton_execution_ports::process::GitRunPort;
use wefton_feature_ports::intake::{EffectAuthorization, EffectEvidence, EffectScope};
use wefton_feature_ports::projects::{
    WorkerGitCopy, WorkerGitCopyReleaseRequest, WorkerGitCopyRequest,
};

const WORKER: &str = "agent_11111111111111111111111111111111";
const ACTOR: &str = "human:tester";

struct CopyEffects;

impl EffectAuthorization for CopyEffects {
    fn authorize_effect(
        &self,
        principal: &str,
        operation: &str,
        scope: &EffectScope,
    ) -> Result<EffectEvidence, WeftonError> {
        assert_eq!(principal, ACTOR);
        assert!(matches!(
            operation,
            "worker_git.prepare" | "worker_git.release"
        ));
        assert_eq!(scope.project_id.as_deref(), Some(ALPHA));
        assert_eq!(scope.resource.as_deref(), Some("worker space 測試"));
        assert!(
            scope
                .workspace_identity
                .as_deref()
                .unwrap()
                .starts_with("ei1:")
        );
        Ok(EffectEvidence {
            decision_id: "fixture".into(),
            principal: principal.into(),
            operation: operation.into(),
            scope: scope.clone(),
            authorization_revision: 1,
        })
    }

    fn with_effect(
        &self,
        evidence: &EffectEvidence,
        principal: &str,
        operation: &str,
        scope: &EffectScope,
        effect: &mut dyn FnMut() -> Result<(), WeftonError>,
    ) -> Result<(), WeftonError> {
        assert_eq!(&evidence.scope, scope);
        assert_eq!(evidence.principal, principal);
        assert_eq!(evidence.operation, operation);
        effect()
    }

    fn with_native_writer(
        &self,
        _: &EffectEvidence,
        _: &str,
        _: &EffectScope,
        _: &[EffectScope],
        _: &mut dyn FnMut() -> Result<ProcessTreeIdentity, WeftonError>,
    ) -> Result<ProcessTreeIdentity, WeftonError> {
        Err(unused("native writer"))
    }
}

pub(crate) fn fixture_effects(_: &Path, _: &str) -> Arc<dyn EffectAuthorization> {
    Arc::new(CopyEffects)
}

fn policy() -> EffectivePolicy {
    EffectivePolicy {
        interface_revision: "test".into(),
        schema_version: 1,
        request_id: "copy".into(),
        scope: PlatformScope {
            os: "linux".into(),
            user_identity: "test".into(),
            data_dir_identity: "test".into(),
            project_id: Some(ALPHA.into()),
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

fn git(repo: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .expect("git available");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().into()
}

fn worker_record(path: &str, status: &str) -> JsonValue {
    object(&[
        ("id", text(WORKER)),
        ("projectId", text(ALPHA)),
        ("role", text("worker")),
        ("worktree", text(path)),
        ("status", text(status)),
    ])
}

/// This test copies on the real disk, which must hold the copy plus the 1 GB
/// the product keeps free: when the machine lacks it, say so in plain words
/// instead of an unwrap.
fn copy_or_need_1gb(result: Result<WorkerGitCopy, WeftonError>) -> WorkerGitCopy {
    match result {
        Ok(copy) => copy,
        Err(error) if error.details.get("reason") == Some(&text("worker_git_copy_no_space")) => {
            panic!(
                "the worker copy needs about 1 GB free on the temp disk and this machine lacks it: {}",
                error.message
            )
        }
        Err(error) => panic!("worker copy: {error:?}"),
    }
}

pub(crate) fn prepares_and_retires_independent_copy_of_packed_repo<F: FilesystemPort + 'static>(
    root: &Path,
    make_fs: impl FnOnce(&Path) -> F,
    git_runner: Arc<dyn GitRunPort>,
    make_effects: impl FnOnce(&Path, &str) -> Arc<dyn EffectAuthorization>,
) {
    let repo = root.join("project space 專案");
    let data = root.join("data");
    let target = data.join(ALPHA).join("worker space 測試");
    std::fs::create_dir(&repo).unwrap();
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    git(&repo, &["init", "--object-format=sha1"]);
    let committed = "committed\n".repeat(400);
    std::fs::write(repo.join("hello.txt"), &committed).unwrap();
    git(&repo, &["add", "hello.txt"]);
    git(
        &repo,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-m",
            "base",
        ],
    );
    git(&repo, &["gc", "--quiet"]);
    let head = git(&repo, &["rev-parse", "HEAD"]);
    std::fs::write(repo.join("hello.txt"), "local edit\n").unwrap();
    std::fs::write(repo.join("untracked"), "private\n").unwrap();

    let state = FakeState {
        fs: make_fs(&data),
        store: FakeStore::default(),
        audit: FakeAudit,
        creds: FakeCreds,
    };
    state.store.seed(
        ALPHA,
        project_fields("alpha", repo.to_str(), JsonValue::Null, ALPHA_AT),
    );
    let path = target.to_str().unwrap();
    let agents = Arc::new(FakeAgents {
        copy_worker: Mutex::new(Some(worker_record(path, "IDLE"))),
        ..Default::default()
    });
    let unused_ports = Arc::new(GitPorts(Arc::new(AtomicUsize::new(0))));
    let clock = Arc::new(FakeClock {
        reads: AtomicUsize::new(0),
    });
    let owner = project_store(
        Arc::new(state),
        agents.clone(),
        clock.clone(),
        Arc::new(FakeStatusExclusion),
        (unused_ports.clone(), make_effects(root, ALPHA)),
        (unused_ports.clone(), unused_ports.clone()),
        (
            unused_ports,
            (
                Arc::new(StubSyncProbe),
                std::env::vars().collect(),
                "linux".into(),
                git_runner,
            ),
        ),
    );
    let deadline = PlatformDeadline {
        operation_id: "copy".into(),
        phase: "test".into(),
        remaining_ms: 120_000,
        absolute_not_after_utc: Some(alpha_time() + Duration::from_secs(3600)),
        clock_evidence: ClockEvidence::Verified,
    };
    let mut request = WorkerGitCopyRequest {
        repo: repo.to_str().map(str::to_owned),
        worktree: path.into(),
        name: None,
        project_id: ALPHA.into(),
        owner_agent_id: WORKER.into(),
        policy: policy(),
        max_bytes: 512,
        deadline: deadline.clone(),
        verified_git_folder: None,
    };
    assert_eq!(
        owner.prepare_worker_git_copy(&request).unwrap_err().details["reason"],
        text("copy_unavailable")
    );
    assert!(!target.exists());

    request.max_bytes = 1_000_000;
    let reads = clock.reads.load(Ordering::SeqCst);
    request.deadline.absolute_not_after_utc = Some(alpha_time());
    assert_eq!(
        owner.prepare_worker_git_copy(&request).unwrap_err().details["reason"],
        text("copy_unavailable")
    );
    assert!(clock.reads.load(Ordering::SeqCst) > reads);
    assert!(!target.exists());
    request.deadline = deadline.clone();
    let copy = copy_or_need_1gb(owner.prepare_worker_git_copy(&request));
    assert_eq!(copy.authority.expected_head, head);
    assert_eq!(
        git(&target, &["symbolic-ref", "HEAD"]),
        copy.authority.own_branch_ref
    );
    assert!(git(&target, &["remote"]).is_empty());
    assert!(git(&target, &["status", "--porcelain"]).is_empty());
    assert_eq!(
        std::fs::read_to_string(target.join("hello.txt")).unwrap(),
        committed
    );
    assert!(!target.join("untracked").exists());
    assert!(!target.join(".git/objects/info/alternates").exists());
    assert_eq!(
        owner.prepare_worker_git_copy(&request).unwrap_err().code,
        ErrorCode::Conflict
    );

    let mut release = WorkerGitCopyReleaseRequest {
        authority: copy.authority.clone(),
        policy: policy(),
        force: false,
        deadline,
    };
    assert_eq!(
        owner
            .release_worker_git_copy(&release)
            .unwrap()
            .kept_reason
            .as_deref(),
        Some("force_required")
    );
    release.force = true;
    assert_eq!(
        owner.release_worker_git_copy(&release).unwrap_err().code,
        ErrorCode::Forbidden
    );
    *agents.copy_worker.lock().unwrap() = Some(worker_record(path, "RETIRED"));
    release.authority.expected_head = "forged".into();
    assert_eq!(
        owner.release_worker_git_copy(&release).unwrap_err().code,
        ErrorCode::Forbidden
    );
    assert!(target.exists());

    release.authority = copy.authority;
    let peer = "agent_22222222222222222222222222222222";
    *agents.copy_peers.lock().unwrap() = vec![object(&[("agentId", text(peer))])];
    let kept = owner.release_worker_git_copy(&release).unwrap();
    assert_eq!(kept.shared_peers, [peer]);
    assert!(!kept.removed);
    agents.copy_peers.lock().unwrap().clear();

    let original = target.with_extension("original");
    std::fs::rename(&target, &original).unwrap();
    std::fs::create_dir(&target).unwrap();
    assert_eq!(
        owner.release_worker_git_copy(&release).unwrap_err().code,
        ErrorCode::Forbidden
    );
    assert!(target.is_dir());
    std::fs::remove_dir(&target).unwrap();
    std::fs::rename(&original, &target).unwrap();
    release.policy.role = "dispatcher".into();
    assert_eq!(
        owner.release_worker_git_copy(&release).unwrap_err().code,
        ErrorCode::Forbidden
    );
    release.policy.role = "worker".into();
    assert!(owner.release_worker_git_copy(&release).unwrap().removed);
    assert!(!target.exists());

    request.policy.role = "dispatcher".into();
    assert_eq!(
        owner.prepare_worker_git_copy(&request).unwrap_err().code,
        ErrorCode::Forbidden
    );
    request.policy.role = "researcher".into();
    assert_eq!(
        owner.prepare_worker_git_copy(&request).unwrap_err().code,
        ErrorCode::Forbidden
    );
    request.policy.role = "worker".into();
    let mut researcher = worker_record(path, "IDLE");
    if let JsonValue::Object(fields) = &mut researcher {
        fields.insert("role".into(), text("researcher"));
    }
    *agents.copy_worker.lock().unwrap() = Some(researcher);
    assert_eq!(
        owner.prepare_worker_git_copy(&request).unwrap_err().code,
        ErrorCode::Forbidden
    );
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        std::fs::read_to_string(repo.join("hello.txt")).unwrap(),
        "local edit\n"
    );
}
