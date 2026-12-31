//! Launch plan checks: registry evidence, codex stdio, claude one-shot, argv limits.
use super::*;

type SpawnMutation = Box<dyn Fn(&mut BackendSpawnRequest)>;

#[test]
fn signed_registry() {
    let plan = plan::build_mxc_plan(&spawn_request()).expect("sealed fixture request plans");
    assert_eq!(plan.profile_name, "openai.codex:app-server");
    assert_eq!(
        plan.argv_line,
        "executable-fixture -c cli_auth_credentials_store=file app-server"
    );
    assert_eq!(plan.network_posture, plan::PlanNetworkPosture::Deny);
    assert!(!plan.proxy_required);

    let unsigned_cases: Vec<(&str, SpawnMutation)> = vec![
        (
            "not-published",
            Box::new(|request| {
                request.version.integrity_evidence = IntegrityEvidence::NotPublished;
            }),
        ),
        (
            "not-found",
            Box::new(|request| {
                request.version.integrity_evidence = IntegrityEvidence::NotFound;
            }),
        ),
        (
            "result-false",
            Box::new(|request| {
                request.version.integrity_evidence =
                    IntegrityEvidence::PublishedVerified(PublishedVerificationEvidence {
                        algorithm: "ed25519-fixture".to_string(),
                        result: false,
                        evidence_ref: "evidence-fixture".to_string(),
                    });
            }),
        ),
        (
            "evidence-ref-empty",
            Box::new(|request| {
                request.version.integrity_evidence =
                    IntegrityEvidence::PublishedVerified(PublishedVerificationEvidence {
                        algorithm: "ed25519-fixture".to_string(),
                        result: true,
                        evidence_ref: String::new(),
                    });
            }),
        ),
        (
            "artifact-empty",
            Box::new(|request| {
                request.version.artifact_identity.clear();
            }),
        ),
        (
            "verification-empty",
            Box::new(|request| {
                request.version.verification_record_ref.clear();
            }),
        ),
        (
            "capability-empty",
            Box::new(|request| {
                request.version.capability_record_ref.clear();
            }),
        ),
        (
            "version-empty",
            Box::new(|request| {
                request.version.selected_version.clear();
            }),
        ),
    ];
    for (name, mutate) in &unsigned_cases {
        let mut request = spawn_request();
        mutate(&mut request);
        let error = plan::build_mxc_plan(&request).unwrap_err();
        assert_eq!(reason_of(&error), "unsigned_evidence", "case {name}");
    }

    let mut refs = spawn_request();
    refs.profile_ref.push('x');
    assert_eq!(
        reason_of(&plan::build_mxc_plan(&refs).unwrap_err()),
        "catalog_launch_ref_mismatch"
    );
    let mut lease = spawn_request();
    lease.lease.install_id = "other-install".to_string();
    assert_eq!(
        reason_of(&plan::build_mxc_plan(&lease).unwrap_err()),
        "lease_binding_mismatch"
    );
    let mut purpose = spawn_request();
    purpose.lease.purpose = LeasePurpose::Stage;
    assert_eq!(
        reason_of(&plan::build_mxc_plan(&purpose).unwrap_err()),
        "lease_purpose_mismatch"
    );
    let mut fence = spawn_request();
    fence.lease.owner_epoch += 1;
    assert_eq!(
        reason_of(&plan::build_mxc_plan(&fence).unwrap_err()),
        "lease_fence_mismatch"
    );

    let mut changed = spawn_request();
    changed.deadline.clock_evidence = ClockEvidence::Verified;
    changed.deadline.absolute_not_after_utc = Some(std::time::SystemTime::UNIX_EPOCH);
    assert_eq!(
        reason_of(&plan::build_mxc_plan(&changed).unwrap_err()),
        "launch_deadline"
    );
    let mut changed = spawn_request();
    changed.policy.install_identity.push('x');
    assert_eq!(
        reason_of(&plan::build_mxc_plan(&changed).unwrap_err()),
        "lease_binding_mismatch"
    );
    let mut changed = spawn_request();
    changed.lease.version_identity_ref.push('x');
    assert_eq!(
        reason_of(&plan::build_mxc_plan(&changed).unwrap_err()),
        "lease_binding_mismatch"
    );
    let mut changed = spawn_request();
    changed.policy.stop_intent_revision += 1;
    assert_eq!(
        reason_of(&plan::build_mxc_plan(&changed).unwrap_err()),
        "stop_revision_mismatch"
    );

    let standalone = plan::ApprovedCodexLauncher {
        program: "C:\\tools\\codex.exe".to_string(),
        script: None,
    };
    let (_, argv) = plan::resolve_approved_codex_argv(&standalone).unwrap();
    assert_eq!(
        argv,
        vec!["-c", "cli_auth_credentials_store=file", "app-server"]
    );
    let node = plan::ApprovedCodexLauncher {
        program: "C:\\tools\\node.exe".to_string(),
        script: Some("C:\\tools\\codex.js".to_string()),
    };
    let (_, argv) = plan::resolve_approved_codex_argv(&node).unwrap();
    assert_eq!(argv[0], "C:\\tools\\codex.js");
    let bare = plan::ApprovedCodexLauncher {
        program: "C:\\tools\\NODE.EXE".to_string(),
        script: None,
    };
    assert_eq!(
        reason_of(&plan::resolve_approved_codex_argv(&bare).unwrap_err()),
        "node_launcher_pair_required"
    );
    let mut installed_node = spawn_request();
    installed_node.version.canonical_executable_identity = r"C:\tools\node.exe".into();
    installed_node.version.asset_identities =
        vec![format!("{}:{}", "a".repeat(64), r"C:\tools\codex.js")];
    let (_, resolved) = plan::resolve_catalog_launch(&installed_node).expect("signed node recipe");
    assert_eq!(resolved[0], r"C:\tools\codex.js");
    installed_node.version.asset_identities.push(format!(
        "{}:{}",
        "b".repeat(64),
        r"C:\tools\ambiguous.js"
    ));
    assert_eq!(
        reason_of(&plan::resolve_catalog_launch(&installed_node).unwrap_err()),
        "unsigned_recipe",
    );
    println!(
        "WINLIFT_PLAN signed_registry PASS cases={}",
        unsigned_cases.len() + 7
    );
}

#[test]
fn codex_stdio() {
    use wefton_execution_ports::isolation_backend::RetainedBackendFactory;
    use wefton_isolation_backends::win_mxc_retained::WinMxcRetainedFactory;

    let mut request = spawn_request();
    request.deadline.clock_evidence = ClockEvidence::Verified;
    request.deadline.absolute_not_after_utc =
        Some(std::time::SystemTime::now() + std::time::Duration::from_secs(60));
    request.lease.expires_at_utc = request.deadline.absolute_not_after_utc.unwrap();
    let owner: Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner> =
        Arc::new(FakeOwner {
            work: request.work.clone(),
            lease_id: request.lease.lease_id.clone(),
        });
    let process = Arc::new(FakeProcess::default());
    for (version, program, reason) in [
        (
            IntegrityEvidence::NotPublished,
            "C:\\tools\\codex.exe",
            "unsigned_evidence",
        ),
        (
            verified_evidence(),
            "C:\\tools\\node.exe",
            "node_launcher_pair_required",
        ),
    ] {
        let mut rejected = request.clone();
        rejected.version.integrity_evidence = version;
        rejected.version.canonical_executable_identity = program.into();
        let error = WinMxcRetainedFactory::default()
            .bind(&rejected, owner.clone(), process.clone())
            .err()
            .expect("bind rejects an unapproved recipe or evidence");
        assert_eq!(reason_of(&error), reason);
    }
    let backend = WinMxcRetainedFactory::default()
        .bind(&request, owner, process.clone())
        .expect("catalog refs bind");
    let tree = ProcessTreeIdentity {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: request.request_id.clone(),
        scope: request.scope.clone(),
        reason_code: request.reason_code.clone(),
        tree_id: "tree-fixture".to_string(),
        work_identity_ref: "attempt-plan-1".to_string(),
        owner_epoch: 1,
        boot_identity: "windows-mxc".to_string(),
        root_pid: 0,
        root_start_identity: "start-fixture".to_string(),
        supervision_ref: "win-job".to_string(),
        supervision_mechanism: SupervisionMechanism::Job,
        assignment_status: AssignmentStatus::Unverified,
        mechanism_evidence_ref: "proof".to_string(),
        lifecycle_claim_ref: "claim".to_string(),
        backend_invocation_id: "invocation".to_string(),
        launch_version_ref: "v".to_string(),
        created_at: std::time::SystemTime::UNIX_EPOCH,
        last_verified_at: std::time::SystemTime::UNIX_EPOCH,
    };
    let streams = match backend.take_stdio(&request, &tree, &["stdin".to_string()]) {
        Err(error) => error,
        Ok(_) => panic!("stdio needs retained pipes"),
    };
    assert_eq!(
        reason_of(&streams),
        if cfg!(windows) {
            "retained_tree_mismatch"
        } else {
            "exec_needs_retained_tree"
        },
    );

    use wefton_contracts::platform_records::BackendLaunchResult;
    let mut changed = request.clone();
    changed.policy.policy_revision += 1;
    let BackendLaunchResult::Refused(error) = backend.spawn(&changed) else {
        panic!("a substituted policy cannot launch");
    };
    assert_eq!(
        error.message_args.get("reason"),
        Some(&JsonValue::String("retained_spawn_policy_mismatch".into()))
    );
    process.0.store(true, Ordering::SeqCst);
    let BackendLaunchResult::Refused(error) = backend.spawn(&request) else {
        panic!("cancellation after bind cannot launch");
    };
    assert_eq!(
        error.message_args.get("reason"),
        Some(&JsonValue::String("retained_spawn_cancelled".into()))
    );

    println!("WINLIFT_PLAN codex_stdio PASS");
}

#[test]
fn muse_start_once() {
    let checked =
        plan::check_muse_oneshot(&muse_request("review the marker change"), muse_env_none())
            .expect("the pinned reviewer invocation checks");
    let debug = format!("{checked:?}");
    assert!(!debug.contains("sk\x2dwinlift-plan-fake-key"));
    assert!(!debug.contains("review the marker change"));
    assert!(debug.contains("muse.exe"));

    let mut worker = muse_request("review the marker change");
    worker.role = "worker".to_string();
    assert_eq!(
        reason_of(&plan::check_muse_oneshot(&worker, muse_env_none()).unwrap_err()),
        "trust_workspace_denied"
    );
    let mut plain_worker = muse_request("review the marker change");
    plain_worker.role = "worker".to_string();
    plain_worker.argv.retain(|arg| arg != "--trust-workspace");
    plain_worker
        .argv_template
        .retain(|arg| arg != "--trust-workspace");
    assert_eq!(
        reason_of(&plan::check_muse_oneshot(&plain_worker, muse_env_none()).unwrap_err()),
        "muse_reviewer_only"
    );
    let mut drifted = muse_request("review the marker change");
    drifted.argv[1] = "--yaml".to_string();
    assert_eq!(
        reason_of(&plan::check_muse_oneshot(&drifted, muse_env_none()).unwrap_err()),
        "muse_argv_mismatch"
    );
    let mut wrong_cwd = muse_request("review the marker change");
    wrong_cwd.cwd = std::path::PathBuf::from("C:\\work");
    assert_eq!(
        reason_of(&plan::check_muse_oneshot(&wrong_cwd, muse_env_none()).unwrap_err()),
        "trust_workspace_denied"
    );
    let mut ro = muse_request("review the marker change");
    ro.work_access = "ro".to_string();
    assert_eq!(
        reason_of(&plan::check_muse_oneshot(&ro, muse_env_none()).unwrap_err()),
        "muse_work_access_denied"
    );

    let refusal =
        wefton_isolation_backends::win_launch::spawn_checked_muse_oneshot(checked).unwrap_err();
    assert_eq!(reason_of(&refusal), "oneshot_streams_pending");

    #[cfg(target_os = "windows")]
    {
        let tag = unique("musesingle");
        assert!(wefton_isolation_backends::win_mxc_os::no_leftovers(&tag));
    }
    println!("WINLIFT_PLAN muse_start_once PASS");
}

#[test]
fn argv_limit() {
    use wefton_transports::session_oneshot::windows_command_line_limit;
    assert_eq!(windows_command_line_limit(), 32767);
    let program = "C:\\tools\\muse.exe".to_string();
    let room = windows_command_line_limit() - program.len() - 2;
    plan::check_windows_argv(&program, &["p".repeat(room)]).expect("exact limit fits");
    let error = plan::check_windows_argv(&program, &["p".repeat(room + 1)]).unwrap_err();
    assert_eq!(error.code, ErrorCode::LimitExceeded);
    assert_eq!(
        reason_of(&plan::check_windows_argv(&program, &["a\0b".to_string()]).unwrap_err()),
        "argv_nul_denied"
    );
    assert_eq!(
        reason_of(&plan::check_windows_argv("", &[]).unwrap_err()),
        "argv_program_missing"
    );

    let exact = format!("{}\"", "p".repeat(room - 4));
    plan::check_windows_argv(&program, std::slice::from_ref(&exact))
        .expect("exact native quote-only limit fits");
    assert_eq!(
        plan::check_windows_argv(&program, &[format!("{exact}p")])
            .unwrap_err()
            .code,
        ErrorCode::LimitExceeded
    );
    let wide = "𝄞".repeat(room / 2);
    plan::check_windows_argv(&program, &[wide]).expect("UTF-16 units count, not bytes");
    let wide_over = "𝄞".repeat(room / 2 + 1);
    let error = plan::check_windows_argv(&program, &[wide_over]).unwrap_err();
    assert_eq!(error.code, ErrorCode::LimitExceeded);

    let long_script = plan::ApprovedCodexLauncher {
        program: "C:\\tools\\node.exe".to_string(),
        script: Some("s".repeat(windows_command_line_limit())),
    };
    let error = plan::resolve_approved_codex_argv(&long_script).unwrap_err();
    assert_eq!(error.code, ErrorCode::LimitExceeded);

    let mut long_prompt = muse_request(&"p".repeat(room));
    long_prompt.argv[4] = "p".repeat(windows_command_line_limit());
    let error = plan::check_muse_oneshot(&long_prompt, muse_env_none()).unwrap_err();
    assert_eq!(error.code, ErrorCode::LimitExceeded);
    println!("WINLIFT_PLAN argv_limit PASS");
}
