//! ACCEPTANCE:
use super::*;
use std::path::Path;
use std::time::Duration;
use wefton_contracts::{
    platform_records::{ClockEvidence, PlatformDeadline},
    platform_tree_records::WorkIdentity,
    turn_contract::TurnDeadline,
    usage_records::UsageLaunchContext,
};
use wefton_execution_ports::{clock::ClockPort, transport::RuntimeOpenRequest};
use wefton_feature_ports::{
    compose::{ServiceGraphProfile, service_graph_with_profile, service_handles},
    isolation::RetainedLaunchOwner,
};
use wefton_sessions::retained_plan::{RetainedLaunchNeed, RetainedLaunchPlanner};
use wefton_sessions::session_command::launch_commit::{
    LaunchCommitInputs, request_retained_launch_lease,
};
use wefton_sessions::sessions::recovery_identity::claim_work;
use wefton_state_ports::{
    audit::{AuditRelayBudget, sanitize_audit_event},
    credentials::{CredentialLease, CredentialPort, CredentialReference},
    store::{AuditObligation, DurableCommit, InsertRecord, StorePort},
};
use wefton_storage::{
    st_audit_log::{AuditLogOptions, open_audit_log},
    st_store::{FileStoreOptions, open_file_store, storage_state_ports},
};

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

struct UnusedCredentials;

impl CredentialPort for UnusedCredentials {
    fn save(
        &self,
        _: &UsageLaunchContext,
        _: &[u8],
    ) -> Result<DurableCommit<CredentialReference>, WeftonError> {
        unreachable!("retained workspace planning never saves credentials")
    }

    fn acquire(
        &self,
        _: &CredentialReference,
        _: &UsageLaunchContext,
    ) -> Result<Box<dyn CredentialLease>, WeftonError> {
        unreachable!("retained workspace planning never acquires credentials")
    }
}

fn fixture_binary() -> String {
    format!("#!/bin/sh\necho {}\n", signed::VERSION)
}

static FIXTURE_HASH: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| signed::digest_hex(&fixture_binary()));

#[test]
fn windows_retained_planner_maps_only_approved_workspace() {
    // The planner reads production inputs in-process. Give just this test its
    // data root's signer in a child, without changing sibling tests' environment.
    const ROOT: &str = "WEFTON_TEST_RETAINED_ROOT";
    let Some(root) = std::env::var_os(ROOT) else {
        let root = tempfile::tempdir().unwrap();
        let binary = root.path().join("runtimes/codex/bin/codex.exe");
        signed::seed(root.path(), Some(&binary), FIXTURE_HASH.clone());
        let output = wefton_testkit::command_from(std::env::current_exe().unwrap())
            .args(["--exact", std::thread::current().name().unwrap()])
            .env(ROOT, root.path())
            .env(
                signed::FIXTURE_ENV,
                signed::fixture_trust(root.path()).unwrap(),
            )
            .output()
            .unwrap();
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{output:?}"
        );
        return;
    };
    check_workspace(Path::new(&root));
}

fn check_workspace(root: &Path) {
    let repo = root.join("repo 作業");
    std::fs::create_dir(&repo).unwrap();
    let dedicated = root.join("switch-codex");
    std::fs::create_dir(&dedicated).unwrap();
    std::fs::write(dedicated.join("auth.json"), "{\"fixture\":1}").unwrap();
    let sid_out = std::process::Command::new("whoami")
        .args(["/user", "/fo", "csv"])
        .output()
        .expect("whoami resolves the test user");
    assert!(
        sid_out.status.success(),
        "whoami must resolve the test user"
    );
    let sid_text = String::from_utf8_lossy(&sid_out.stdout);
    let mut sid = String::new();
    for line in sid_text.lines().skip(1) {
        let fields: Vec<&str> = line
            .split(',')
            .map(|field| field.trim().trim_matches('"'))
            .collect();
        if fields.len() == 2
            && fields[1].starts_with("S-1-")
            && fields[1]
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            sid = fields[1].to_string();
            break;
        }
    }
    assert!(!sid.is_empty(), "whoami must print the test user SID");
    let principal = format!("*{sid}");
    for path in [&dedicated.join("auth.json"), &dedicated] {
        let owned = std::process::Command::new("icacls")
            .arg(path)
            .arg("/setowner")
            .arg(&principal)
            .status()
            .expect("icacls sets the fixture owner");
        assert!(owned.success(), "icacls must own {}", path.display());
        let status = std::process::Command::new("icacls")
            .arg(path)
            .arg("/inheritance:r")
            .arg("/grant:r")
            .arg(format!("{principal}:F"))
            .status()
            .expect("icacls sets the fixture DACL");
        assert!(status.success(), "icacls must harden {}", path.display());
    }
    let (volume_serial, file_id) =
        wefton_isolation_backends::win_mxc_plan::dir_identity_of(&dedicated).unwrap();
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let approval = serde_json::json!({
        "runtimeId": "openai.codex",
        "approvedRoot": dedicated.to_str().unwrap(),
        "volumeSerial": volume_serial,
        "fileId": file_id,
        "expiresAtUtc": now_secs + 3600,
        "allowRwRotate": true,
        "descendantAccessAccepted": true,
    });
    std::fs::write(root.join("windows-switch-codex.json"), approval.to_string()).unwrap();
    let graph = service_graph_with_profile(1, ServiceGraphProfile::N01).unwrap();
    let handles = Arc::new(service_handles(&graph));
    let filesystem = wefton_host_state::fs_boundary::host_filesystem_adapter(root).unwrap();
    let state: Arc<dyn StatePorts> = Arc::new(storage_state_ports(
        open_file_store(FileStoreOptions {
            dir: root.into(),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        }),
        open_audit_log(AuditLogOptions {
            file: root.join(wefton_foundation::AUDIT_LOG_FILE),
            lock_timeout: Duration::from_secs(2),
            max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
        }),
        Box::new(filesystem),
        Box::new(UnusedCredentials),
    ));
    let project = "proj_11111111111111111111111111111111";
    let sandbox = JsonValue::Object([("network".into(), text("none"))].into_iter().collect());
    let policy = JsonValue::Object([("sandbox".into(), sandbox)].into_iter().collect());
    state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: project.into(),
                fields: [
                    ("repo".into(), text(repo.to_str().unwrap())),
                    ("policy".into(), policy),
                    (
                        "policyRevision".into(),
                        JsonValue::Number(JsonNumber::Unsigned(1)),
                    ),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
    let store = state.project_store(project).unwrap();
    store
        .insert(
            "agents",
            &InsertRecord {
                id: "agent".into(),
                fields: [
                    ("projectId".into(), text(project)),
                    ("runtimePluginId".into(), text("openai.codex")),
                    ("role".into(), text("worker")),
                    ("modelId".into(), text("model")),
                    ("effort".into(), text("high")),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();

    let host = PlatformScope {
        os: "windows".into(),
        user_identity: "fixture-user".into(),
        data_dir_identity: state
            .filesystem()
            .bound_data_root()
            .unwrap()
            .to_str()
            .unwrap()
            .into(),
        project_id: None,
    };
    let scope = PlatformScope {
        project_id: Some(project.into()),
        ..host.clone()
    };
    let work = WorkIdentity {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req".into(),
        scope,
        reason_code: "run".into(),
        project_id: project.into(),
        agent_id: "agent".into(),
        run_id: "run".into(),
        session_id: "session".into(),
        turn_id: None,
        attempt_id: "attempt".into(),
        request_message_ids: vec![],
        task_ids: vec![],
        runtime_id: "openai.codex".into(),
        mode: "foreground".into(),
        context_identity_ref: "ctx".into(),
        owner_epoch: 1,
        checkpoint_ref: None,
        stop_intent_revision: 0,
        predecessor_attempt_id: None,
    };
    claim_work(&work, store).unwrap();

    let clock = Arc::new(wefton_process::clock::NativeClock);
    let open = RuntimeOpenRequest {
        account_login_ref: None,
        retained_backend: None,
        prepared_windows_muse: None,
        scope: LaunchScope {
            project_id: project.into(),
            agent_id: work.agent_id.clone(),
            session_id: work.session_id.clone(),
            mode: RuntimeWriteAccess::Write,
        },
        runtime_id: work.runtime_id.clone(),
        mode: "app-server".into(),
        plugin_version: signed::VERSION.into(),
        model: None,
        effort: None,
        write_access: RuntimeWriteAccess::Write,
        cwd: repo,
        deadline: TurnDeadline {
            expires_at: clock.deadline_after(Duration::from_secs(10)).unwrap(),
            cleanup_budget: Duration::from_secs(1),
        },
        cancellation_ref: "session.run/run".into(),
        session_id: None,
        compact: false,
    };
    let need = RetainedLaunchNeed {
        work: &work,
        open: &open,
        deadline: PlatformDeadline {
            operation_id: "op".into(),
            phase: "launch".into(),
            remaining_ms: 10_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    };
    let binary = root.join("runtimes/codex/bin/codex.exe");
    std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
    std::fs::write(&binary, fixture_binary()).unwrap();
    let reviewed = wefton_transports::session_rpc::ReviewedCodexIdentity {
        runtime_version: signed::VERSION,
        binary_hash: &FIXTURE_HASH,
        ..wefton_transports::session_rpc::reviewed_codex_identity()
    };
    super::super::startup_probe::probe_scope(
        state.as_ref(),
        clock.as_ref(),
        &open.scope,
        &binary,
        &open.plugin_version,
        &[(&reviewed).into()],
    )
    .unwrap();
    let reader = Arc::new(super::super::scoped_probe_inputs::ScopedReader::new(
        state.clone(),
        clock.clone(),
        vec![(&reviewed).into()],
    ));
    let issuer = Arc::new(
        super::super::version_issuer::VersionIssuer::new(
            state.clone(),
            clock.clone(),
            reader.clone(),
        )
        .with_admitted(reviewed.clone()),
    );
    let resolver = ScopedCurrentPolicy::new(state.clone(), host)
        .with_admitted_identities(vec![(&reviewed).into()])
        .with_issuer(issuer.clone());
    let planner = super::super::retained_plan::HostRetainedPlanner::new(
        state.clone(),
        clock,
        reader,
        issuer,
        resolver,
        handles,
        Arc::new(wefton_artifacts::http_transfer::HttpAdapter),
    );

    let mut muse = open.clone();
    muse.runtime_id = "meta.muse".into();
    muse.mode = "one-shot".into();
    let mut muse_work = work.clone();
    muse_work.runtime_id = muse.runtime_id.clone();
    muse_work.mode = muse.mode.clone();
    let muse_need = RetainedLaunchNeed {
        work: &muse_work,
        open: &muse,
        deadline: need.deadline.clone(),
    };
    let error = planner.lease_request(&muse_need).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(
        error.details.get("reason"),
        Some(&text("muse_prepared_required"))
    );
    assert!(error.message.contains("needs its prepared launch binding"));
    assert!(error.message.contains("需要預先授權的啟動綁定"));

    let set_network = |mode: &str| {
        state
            .store()
            .update("projects", project, None, &mut |row| {
                let Some(JsonValue::Object(policy)) = row.fields.get_mut("policy") else {
                    panic!("project policy");
                };
                let Some(JsonValue::Object(sandbox)) = policy.get_mut("sandbox") else {
                    panic!("project sandbox");
                };
                sandbox.insert("network".into(), text(mode));
                row.fields.insert(
                    "policyRevision".into(),
                    JsonValue::Number(JsonNumber::Unsigned(row.version + 1)),
                );
                Ok(None)
            })
            .unwrap();
    };
    // The restricted token cannot turn the network off, so only full is planned.
    let refused = planner
        .lease_request(&need)
        .expect_err("a network-off policy must refuse before a lease is taken");
    assert_eq!(refused.code, ErrorCode::PluginNotReady);
    assert_eq!(
        refused.details.get("reason"),
        Some(&text("network_enforcement_unavailable"))
    );
    assert!(refused.message.contains("set the project network to full"));
    assert!(refused.message.contains("請將專案網路設為 full"));
    set_network("full");

    let lease = planner.lease_request(&need).unwrap();
    let held = wefton_foundation::redact::held_value_registry();
    let audit_key = "audit.obligation/77696e646f77735f72756e";
    let event = sanitize_audit_event(
        "human:test",
        "session.lease",
        &text(project),
        &text(&work.run_id),
        &JsonValue::Object([("outboxKey".into(), text(audit_key))].into()),
        &held,
    )
    .unwrap();
    let obligation = AuditObligation {
        key: audit_key.into(),
        after_seq: 0,
        event,
    };
    let mut budget = AuditRelayBudget {
        max_clear_attempts: 3,
        max_rows: 10,
        max_steps: 20,
        max_elapsed: Duration::from_secs(5),
        rows_used: 0,
        steps_used: 0,
        cleared: 0,
        last_elapsed: Duration::ZERO,
    };
    let locks = root.join("locks");
    std::fs::create_dir_all(&locks).unwrap();
    let owner = request_retained_launch_lease(
        planner.updates(&work.scope).as_ref(),
        &lease,
        work.clone(),
        LaunchCommitInputs {
            state: state.as_ref(),
            scope_id: &format!("{project}/{}/{}", work.agent_id, work.run_id),
            obligations: &[obligation],
            barrier: &locks.join("audit-obligations.lock"),
            project_id: project,
            held: &held,
            budget: &mut budget,
            elapsed: &|| Duration::ZERO,
        },
    )
    .expect("current Windows foreground work must commit its RunUse lease")
    .into_owned(state.clone())
    .unwrap();
    assert_windows_policy(&planner, &need, &owner, store, root);
}

fn assert_windows_policy(
    planner: &impl RetainedLaunchPlanner,
    need: &RetainedLaunchNeed<'_>,
    owner: &dyn RetainedLaunchOwner,
    store: &dyn StorePort,
    data_dir: &Path,
) {
    use wefton_isolation_backends::win_mxc_plan::strip_verbatim_prefix;
    use wefton_isolation_backends::win_paths::{
        GrantedAccess, LogicalAlias, NativePathGrant, map_native_paths,
    };

    let assert_grant = |need: &RetainedLaunchNeed<'_>, expected: &Path, access| {
        let request = planner
            .spawn_request(need, owner)
            .expect("approved Windows workspace");
        assert_eq!(request.scope.os, "windows");
        let canonical = expected.canonicalize().unwrap();
        assert_eq!(
            request.policy.approved_root_identities,
            [canonical.to_str().unwrap()]
        );
        assert_eq!(
            map_native_paths(&request.policy).unwrap(),
            [NativePathGrant {
                alias: LogicalAlias::Work,
                native_path: canonical.clone(),
                access,
            }]
        );
        let native = strip_verbatim_prefix(canonical.to_str().unwrap());
        assert_eq!(Path::new(&native).canonicalize().unwrap(), canonical);
        assert_eq!(&request.work, need.work);
        assert_eq!(request.runtime_id, "openai.codex");
        assert_eq!(request.mode, "app-server");
    };
    assert_grant(need, &need.open.cwd, GrantedAccess::Writable);

    let allocated = data_dir.join(&need.work.project_id).join("seat 作業");
    std::fs::create_dir_all(&allocated).unwrap();
    let set_worktree = |worktree: &Path| {
        store
            .update("agents", "agent", None, &mut |row| {
                row.fields.insert("name".into(), text("seat 作業"));
                row.fields
                    .insert("worktree".into(), text(worktree.to_str().unwrap()));
                Ok(None)
            })
            .unwrap();
    };
    set_worktree(&allocated);
    let error = planner.spawn_request(need, owner).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&text("retained_work_root_mismatch"))
    );
    let mut at_allocated = need.open.clone();
    at_allocated.cwd = allocated.clone();
    let allocated_need = RetainedLaunchNeed {
        work: need.work,
        open: &at_allocated,
        deadline: need.deadline.clone(),
    };
    assert_grant(&allocated_need, &allocated, GrantedAccess::Writable);

    let assert_refusal = |path: &Path, code, reason: &str| {
        set_worktree(path);
        let error = planner.spawn_request(need, owner).unwrap_err();
        assert_eq!(error.code, code, "{error:?}");
        assert_eq!(error.details.get("reason"), Some(&text(reason)));
    };
    for path in [
        std::path::PathBuf::from("relative"),
        data_dir.join("missing"),
        data_dir.join("runtimes/codex/bin/codex.exe"),
    ] {
        assert_refusal(
            &path,
            ErrorCode::PluginNotReady,
            "spawn_work_root_unavailable",
        );
    }
    assert_refusal(data_dir, ErrorCode::Forbidden, "policy_denied");
    let traversal = std::path::PathBuf::from(format!("{}\\..", allocated.display()));
    assert_refusal(&traversal, ErrorCode::Forbidden, "policy_denied");

    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let exclusive = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(&allocated)
        .unwrap();
    assert_refusal(
        &allocated,
        ErrorCode::PluginNotReady,
        "spawn_work_root_unavailable",
    );
    drop(exclusive);

    let outside = tempfile::tempdir().unwrap();
    std::fs::create_dir(outside.path().join("child")).unwrap();
    let junction = data_dir.join(&need.work.project_id).join("junction");
    assert!(
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&junction)
            .arg(outside.path())
            .status()
            .unwrap()
            .success()
    );
    assert_refusal(&junction, ErrorCode::Forbidden, "policy_denied");
    assert_refusal(
        &junction.join("child"),
        ErrorCode::Forbidden,
        "policy_denied",
    );
    std::fs::remove_dir(junction).unwrap();

    store
        .update("agents", "agent", None, &mut |row| {
            row.fields.insert("role".into(), text("dispatcher"));
            Ok(None)
        })
        .unwrap();
    set_worktree(&need.open.cwd);
    // The dispatcher's only root is its pack folder, which the session host creates before a
    // launch: granted read-only, never the project repository.
    let pack = wefton_foundation::core_path_key::dispatch_pack_dir(
        data_dir,
        &need.work.project_id,
        &need.work.agent_id,
    );
    std::fs::create_dir_all(&pack).unwrap();
    let mut read = need.open.clone();
    read.cwd = pack.clone();
    read.write_access = RuntimeWriteAccess::Read;
    read.scope.mode = RuntimeWriteAccess::Read;
    let read_need = RetainedLaunchNeed {
        work: need.work,
        open: &read,
        deadline: need.deadline.clone(),
    };
    assert_grant(&read_need, &pack, GrantedAccess::ReadOnly);
    let mut write = need.open.clone();
    write.cwd = pack.clone();
    let write_need = RetainedLaunchNeed {
        work: need.work,
        open: &write,
        deadline: need.deadline.clone(),
    };
    let denied = planner.spawn_request(&write_need, owner).unwrap_err();
    assert_eq!(
        denied.details.get("reason"),
        Some(&text("current_policy_role_write_unconfirmed"))
    );
    let mut in_repo = read.clone();
    in_repo.cwd = need.open.cwd.clone();
    let repo_need = RetainedLaunchNeed {
        work: need.work,
        open: &in_repo,
        deadline: need.deadline.clone(),
    };
    let refused = planner.spawn_request(&repo_need, owner).unwrap_err();
    assert_eq!(
        refused.details.get("reason"),
        Some(&text("retained_work_root_mismatch"))
    );
}
