use super::*;

fn policy() -> wefton_contracts::platform_policy_records::EffectivePolicy {
    use wefton_contracts::platform_policy_records::*;
    use wefton_contracts::platform_records::*;
    EffectivePolicy {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-plan-1".to_string(),
        scope: PlatformScope {
            os: "windows".to_string(),
            user_identity: "user-fixture".to_string(),
            data_dir_identity: "data-fixture".to_string(),
            project_id: None,
        },
        reason_code: "reason-plan-1".to_string(),
        actor_ref: "actor-fixture".to_string(),
        authorization_revision: 1,
        policy_revision: 7,
        role: "worker".to_string(),
        work_access: "rw".to_string(),
        approved_root_identities: vec!["C:\\work".to_string()],
        reference_roots: vec!["D:\\refs\\sdk".to_string()],
        review_roots: Vec::new(),
        data_mounts: Vec::new(),
        git_metadata_roots: vec!["C:\\work\\.git".to_string()],
        git_metadata_authority: None,
        state_identity: "state-fixture".to_string(),
        version_evidence: None,
        sign_in_store_access_ref: "sign-in-fixture".to_string(),
        install_identity: "install-fixture".to_string(),
        env_name_allowlist: vec!["PATH".to_string(), "MISSING".to_string()],
        secret_ref_names: vec!["API_KEY_REF".to_string()],
        network: NetworkPolicy {
            mode: NetworkMode::Full,
            domain_policy_ref: Some("signed-endpoints-fixture".to_string()),
            native_cidr_policy_ref: None,
        },
        effective_limits: BTreeMap::new(),
        stop_intent_revision: 0,
    }
}

fn spawn_request() -> wefton_contracts::platform_records::BackendSpawnRequest {
    use wefton_contracts::platform_policy_records::*;
    use wefton_contracts::platform_records::*;
    use wefton_contracts::platform_tree_records::*;
    let scope = PlatformScope {
        os: "windows".to_string(),
        user_identity: "user-fixture".to_string(),
        data_dir_identity: "data-fixture".to_string(),
        project_id: None,
    };
    let work = WorkIdentity {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-plan-1".to_string(),
        scope: scope.clone(),
        reason_code: "reason-plan-1".to_string(),
        project_id: "project-fixture".to_string(),
        agent_id: "agent-fixture".to_string(),
        run_id: "run-fixture".to_string(),
        session_id: "session-fixture".to_string(),
        turn_id: None,
        attempt_id: "attempt-plan-1".to_string(),
        request_message_ids: Vec::new(),
        task_ids: Vec::new(),
        runtime_id: "openai.codex".to_string(),
        mode: "app-server".to_string(),
        context_identity_ref: "context-fixture".to_string(),
        owner_epoch: 1,
        checkpoint_ref: None,
        stop_intent_revision: 0,
        predecessor_attempt_id: None,
    };
    let version = LaunchVersionIdentity {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-plan-1".to_string(),
        scope: scope.clone(),
        reason_code: "reason-plan-1".to_string(),
        runtime_id: "openai.codex".to_string(),
        mode: "app-server".to_string(),
        install_id: "install-fixture".to_string(),
        selected_version: "0.0.0-fixture".to_string(),
        artifact_identity: "artifact-fixture".to_string(),
        canonical_executable_identity: "executable-fixture".to_string(),
        asset_identities: Vec::new(),
        verification_record_ref: "verification-fixture".to_string(),
        capability_record_ref: "capability-fixture".to_string(),
        active_generation: 1,
        known_good_ref: None,
        provenance_ref: "provenance-fixture".to_string(),
        integrity_evidence: IntegrityEvidence::PublishedVerified(
            wefton_contracts::platform_policy_records::PublishedVerificationEvidence {
                algorithm: "ed25519-fixture".to_string(),
                result: true,
                evidence_ref: "evidence-fixture".to_string(),
            },
        ),
    };
    BackendSpawnRequest {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-plan-1".to_string(),
        scope: scope.clone(),
        reason_code: "reason-plan-1".to_string(),
        work,
        parent_tree: None,
        version,
        lease: InstallationLease {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: "req-plan-1".to_string(),
            scope: scope.clone(),
            reason_code: "reason-plan-1".to_string(),
            lease_id: "lease-fixture".to_string(),
            runtime_id: "openai.codex".to_string(),
            install_id: "install-fixture".to_string(),
            version_identity_ref: "verification-fixture".to_string(),
            purpose: LeasePurpose::RunUse,
            owner_identity: "owner-fixture".to_string(),
            owner_epoch: 1,
            fencing_revision: 1,
            expires_at_utc: std::time::SystemTime::UNIX_EPOCH,
            operation_id: "op-lease-fixture".to_string(),
        },
        policy: policy(),
        profile_ref: "native-catalog:openai.codex:app-server".to_string(),
        runtime_id: "openai.codex".to_string(),
        mode: "app-server".to_string(),
        argv_template_ref: "native-catalog:openai.codex:app-server:argv".to_string(),
        transient_input_ref: "input-fixture".to_string(),
        deadline: PlatformDeadline {
            operation_id: "op-spawn-1".to_string(),
            phase: "spawn".to_string(),
            remaining_ms: 10_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
        cancel_ref: "cancel-fixture".to_string(),
        account_login_ref: None,
        model: None,
        effort: None,
        session_id: None,
        compact: false,
    }
}

#[test]
fn plan_profile_name_selects_runtime_and_mode() {
    assert_eq!(
        profile_name("openai.codex", "app-server").unwrap(),
        "openai.codex:app-server"
    );
    assert!(profile_name("", "app-server").is_err());
    assert!(profile_name("openai.codex", "").is_err());
}

#[test]
fn plan_capabilities_match_the_probe_order() {
    assert_eq!(
        capability_list(),
        vec![
            "appcontainer".to_string(),
            "job_objects".to_string(),
            "junctions".to_string()
        ]
    );
}

#[test]
fn verbatim_prefix_strips_for_create_process_cwd() {
    assert_eq!(strip_verbatim_prefix(r"\\?\C:\work"), r"C:\work");
    assert_eq!(
        strip_verbatim_prefix(r"\\?\UNC\host\share"),
        r"\\host\share"
    );
    assert_eq!(strip_verbatim_prefix(r"C:\work"), r"C:\work");
    assert_eq!(strip_verbatim_prefix(r"\\server\share"), r"\\server\share");
}

#[test]
fn plan_argv_quoting_never_splits_elements() {
    assert_eq!(quote_argv("cmd.exe", &[]), "cmd.exe");
    assert_eq!(
        quote_argv(
            "C:\\Windows\\System32\\cmd.exe",
            &["/C".to_string(), "echo hi there".to_string()]
        ),
        "C:\\Windows\\System32\\cmd.exe /C \"echo hi there\""
    );
    assert_eq!(quote_windows_arg(""), "\"\"");
    assert_eq!(quote_windows_arg("say \"hi\""), "\"say \\\"hi\\\"\"");
}

#[test]
fn plan_env_block_keeps_allowlisted_names_only() {
    let parent: BTreeMap<String, String> = [
        ("PATH".to_string(), "C:\\bin".to_string()),
        ("SECRET".to_string(), "s3cr3t-bytes".to_string()),
        ("OTHER".to_string(), "dropped".to_string()),
    ]
    .into_iter()
    .collect();
    let block = filter_env(
        &parent,
        &[
            "PATH".to_string(),
            "SECRET".to_string(),
            "MISSING".to_string(),
        ],
        &["SECRET".to_string()],
    );
    assert_eq!(block, vec![("PATH".to_string(), "C:\\bin".to_string())]);
    for (_, value) in &block {
        assert!(!value.contains("s3cr3t-bytes"));
    }
}

#[test]
fn plan_junction_aliases_are_last_segments_and_unique() {
    let plan = junction_plan(
        &["D:\\refs\\sdk".to_string(), "D:\\other\\sdk".to_string()],
        &["C:\\work\\.git".to_string()],
    );
    assert_eq!(plan.len(), 3);
    assert_eq!(plan[0].alias, "sdk");
    assert_eq!(plan[1].alias, "sdk-2");
    assert_eq!(plan[2].alias, ".git");
    for entry in &plan {
        assert!(!entry.target.contains("\\\\?\\"));
        assert!(!entry.alias.contains(['\\', '/', ':']));
    }
}

#[test]
fn plan_network_posture_narrows_full_and_refuses_allowlist() {
    assert_eq!(
        network_posture(&NetworkMode::None).unwrap(),
        PlanNetworkPosture::Deny
    );
    assert_eq!(
        network_posture(&NetworkMode::Full).unwrap(),
        PlanNetworkPosture::ProxyOnly
    );
    let error = network_posture(&NetworkMode::Allowlist).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("network_allowlist_refused".to_string()))
    );
    // One bilingual line, no id in the sentence, and no advice to use none.
    assert_eq!(error.message, NetworkMode::WINDOWS_FULL_ONLY);
    assert!(!error.message.contains("network_allowlist_refused"));
    assert!(!error.message.contains("use full or none"));
}

#[test]
fn plan_builds_from_a_spawn_request() {
    let plan = build_mxc_plan(&spawn_request()).unwrap();
    assert_eq!(plan.profile_name, "openai.codex:app-server");
    assert_eq!(plan.capabilities, capability_list());
    assert_eq!(
        plan.argv_line,
        "executable-fixture -c cli_auth_credentials_store=file app-server"
    );
    assert_eq!(plan.secret_ref_names, vec!["API_KEY_REF".to_string()]);
    assert_eq!(plan.network_posture, PlanNetworkPosture::ProxyOnly);
    assert!(plan.proxy_required);
    assert_eq!(
        plan.signed_endpoint_ref.as_deref(),
        Some("signed-endpoints-fixture")
    );
    assert_eq!(plan.enforced_caps, order_caps());
    assert_eq!(plan.junctions.len(), 2);
}

#[test]
fn plan_resolves_catalog_launch_to_version_executable() {
    let request = spawn_request();
    let (program, argv) = resolve_catalog_launch(&request).unwrap();
    assert_eq!(program, "executable-fixture");
    assert_eq!(program, request.version.canonical_executable_identity);
    assert_eq!(
        argv,
        vec![
            "-c".to_string(),
            "cli_auth_credentials_store=file".to_string(),
            "app-server".to_string()
        ]
    );
    let plan = build_mxc_plan(&request).unwrap();
    assert_eq!(
        plan.argv_line,
        "executable-fixture -c cli_auth_credentials_store=file app-server"
    );
    assert!(!plan.argv_line.contains("native-catalog"));
    assert!(!plan.argv_line.contains("argv-fixture"));
}

#[test]
fn plan_refuses_mutated_catalog_refs() {
    let mut mutated_profile = spawn_request();
    mutated_profile.profile_ref.push('x');
    let error = build_mxc_plan(&mutated_profile).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "catalog_launch_ref_mismatch".to_string()
        ))
    );
    let mut mutated_argv = spawn_request();
    mutated_argv.argv_template_ref.push('x');
    let error = build_mxc_plan(&mutated_argv).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "catalog_launch_ref_mismatch".to_string()
        ))
    );
}

#[test]
fn plan_refuses_empty_executable_identity() {
    let mut request = spawn_request();
    request.version.canonical_executable_identity.clear();
    let error = build_mxc_plan(&request).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "catalog_launch_executable_missing".to_string()
        ))
    );
}

#[test]
fn plan_refuses_runtime_mode_mismatch() {
    let mut version_mode = spawn_request();
    version_mode.version.mode = "other-mode".to_string();
    let error = build_mxc_plan(&version_mode).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "catalog_launch_binding_mismatch".to_string()
        ))
    );
    let mut work_runtime = spawn_request();
    work_runtime.work.runtime_id = "other.runtime".to_string();
    let error = build_mxc_plan(&work_runtime).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "catalog_launch_binding_mismatch".to_string()
        ))
    );
}

#[test]
fn plan_accepts_session_turn_mode_with_transport_launch_mode() {
    let mut request = spawn_request();
    request.work.mode = "foreground".to_string();
    let (program, argv) = resolve_catalog_launch(&request).unwrap();
    assert_eq!(program, "executable-fixture");
    assert_eq!(
        argv,
        vec![
            "-c".to_string(),
            "cli_auth_credentials_store=file".to_string(),
            "app-server".to_string()
        ]
    );
}

#[test]
fn plan_refuses_without_an_approved_root() {
    let mut request = spawn_request();
    request.policy.approved_root_identities.clear();
    let error = build_mxc_plan(&request).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("policy_denied".to_string()))
    );
}

#[test]
fn plan_refuses_an_expired_deadline_before_any_os_effect() {
    let mut request = spawn_request();
    request.deadline.remaining_ms = 0;
    let error = build_mxc_plan(&request).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("launch_deadline".to_string()))
    );
    assert_eq!(
        error.details.get("stage"),
        Some(&JsonValue::String("admission".to_string()))
    );
    assert!(!error.message.contains('\n'), "{}", error.message);
    assert!(
        error.message.contains(" / "),
        "bilingual: {}",
        error.message
    );
}

fn reason_of(error: &WeftonError) -> String {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason.clone(),
        _ => String::new(),
    }
}

#[test]
fn plan_classifies_only_codex_and_muse() {
    assert_eq!(
        classify_windows_runtime("openai.codex", "app-server").unwrap(),
        ApprovedWindowsRuntime::CodexAppServer
    );
    assert_eq!(
        classify_windows_runtime("meta.muse", "one-shot").unwrap(),
        ApprovedWindowsRuntime::MuseOneShot
    );
    assert_eq!(
        reason_of(&classify_windows_runtime("openai.codex", "exec").unwrap_err()),
        "runtime_unsupported"
    );
    assert_eq!(
        reason_of(&classify_windows_runtime("other.runtime", "app-server").unwrap_err()),
        "runtime_unsupported"
    );
}

#[test]
fn plan_resolves_standalone_and_node_recipes_only() {
    let standalone = ApprovedCodexLauncher {
        program: "C:\\tools\\codex.exe".to_string(),
        script: None,
    };
    let (program, argv) = resolve_approved_codex_argv(&standalone).unwrap();
    assert_eq!(program, "C:\\tools\\codex.exe");
    assert_eq!(
        argv,
        vec![
            "-c".to_string(),
            "cli_auth_credentials_store=file".to_string(),
            "app-server".to_string()
        ]
    );
    let node = ApprovedCodexLauncher {
        program: "C:\\tools\\node.exe".to_string(),
        script: Some("C:\\tools\\codex.js".to_string()),
    };
    let (program, argv) = resolve_approved_codex_argv(&node).unwrap();
    assert_eq!(program, "C:\\tools\\node.exe");
    assert_eq!(argv[0], "C:\\tools\\codex.js");
    assert_eq!(
        &argv[1..],
        &["-c", "cli_auth_credentials_store=file", "app-server"]
    );
    let bare_node = ApprovedCodexLauncher {
        program: "C:\\tools\\node.exe".to_string(),
        script: None,
    };
    assert_eq!(
        reason_of(&resolve_approved_codex_argv(&bare_node).unwrap_err()),
        "node_launcher_pair_required"
    );
    let scripted_exe = ApprovedCodexLauncher {
        program: "C:\\tools\\codex.exe".to_string(),
        script: Some("C:\\tools\\codex.js".to_string()),
    };
    assert_eq!(
        reason_of(&resolve_approved_codex_argv(&scripted_exe).unwrap_err()),
        "unsigned_recipe"
    );
}

#[test]
fn plan_refuses_unsigned_evidence_scope_and_lease_gaps() {
    let mut unsigned = spawn_request();
    unsigned.version.integrity_evidence =
        wefton_contracts::platform_policy_records::IntegrityEvidence::NotPublished;
    assert_eq!(
        reason_of(&build_mxc_plan(&unsigned).unwrap_err()),
        "unsigned_evidence"
    );
    let mut foreign_scope = spawn_request();
    foreign_scope.scope.os = "linux".to_string();
    foreign_scope.work.scope.os = "linux".to_string();
    foreign_scope.version.scope.os = "linux".to_string();
    foreign_scope.lease.scope.os = "linux".to_string();
    foreign_scope.policy.scope.os = "linux".to_string();
    assert_eq!(
        reason_of(&build_mxc_plan(&foreign_scope).unwrap_err()),
        "scope_os_mismatch"
    );
    let mut bad_lease = spawn_request();
    bad_lease.lease.install_id = "other-install".to_string();
    assert_eq!(
        reason_of(&build_mxc_plan(&bad_lease).unwrap_err()),
        "lease_binding_mismatch"
    );
    let mut muse = spawn_request();
    muse.runtime_id = "meta.muse".to_string();
    muse.mode = "one-shot".to_string();
    assert_eq!(
        reason_of(&build_mxc_plan(&muse).unwrap_err()),
        "muse_uses_prepared_oneshot"
    );
    let mut allowlist = spawn_request();
    allowlist.policy.network.mode =
        wefton_contracts::platform_policy_records::NetworkMode::Allowlist;
    assert_eq!(
        reason_of(&build_mxc_plan(&allowlist).unwrap_err()),
        "network_allowlist_refused"
    );
    // A full-network launch starts no relay, so it needs no signed endpoint list.
    let mut no_endpoints = spawn_request();
    no_endpoints.policy.network.domain_policy_ref = None;
    let planned = build_mxc_plan(&no_endpoints).expect("full without an endpoint list plans");
    assert_eq!(planned.signed_endpoint_ref, None);
}

#[test]
fn plan_seals_reviewer_shape_and_denies_git_authority() {
    let copy = "C:\\review\\copy".to_string();
    let scratch = "C:\\review\\scratch".to_string();
    let approved = [copy.clone()];
    let roots = [copy.clone(), scratch.clone()];
    let (sealed_copy, sealed_scratch) = check_reviewer_workspace(
        "reviewer",
        "rw",
        &approved,
        &roots,
        Some(std::path::Path::new(&copy)),
    )
    .unwrap();
    assert_eq!(sealed_copy, copy);
    assert_eq!(sealed_scratch, scratch);
    let single = [copy.clone()];
    assert_eq!(
        reason_of(
            &check_reviewer_workspace("reviewer", "rw", &approved, &single, None).unwrap_err()
        ),
        "reviewer_shape_mismatch"
    );
    let same = [copy.clone(), copy.clone()];
    assert_eq!(
        reason_of(&check_reviewer_workspace("reviewer", "rw", &approved, &same, None).unwrap_err()),
        "reviewer_shape_mismatch"
    );
    let mut request = spawn_request();
    request.policy.role = "reviewer".to_string();
    request.policy.approved_root_identities = vec![copy.clone()];
    request.policy.review_roots = vec![copy.clone(), scratch];
    request.policy.work_access = "rw".to_string();
    request.policy.git_metadata_roots = vec!["C:\\work\\.git".to_string()];
    assert_eq!(
        reason_of(&build_mxc_plan(&request).unwrap_err()),
        "reviewer_git_denied"
    );
}

#[test]
fn plan_argv_limit_is_shared_and_exact() {
    use wefton_transports::session_oneshot::windows_command_line_limit;
    assert_eq!(windows_command_line_limit(), 32767);
    let program = "C:\\tools\\muse.exe".to_string();
    let room = windows_command_line_limit() - program.len() - 2;
    let fits = vec!["p".repeat(room)];
    check_windows_argv(&program, &fits).unwrap();
    let overflow = vec!["p".repeat(room + 1)];
    let error = check_windows_argv(&program, &overflow).unwrap_err();
    assert_eq!(error.code, ErrorCode::LimitExceeded);
    let nul = vec!["a\0b".to_string()];
    assert_eq!(
        reason_of(&check_windows_argv(&program, &nul).unwrap_err()),
        "argv_nul_denied"
    );
}

fn canonical_spec() -> CanonicalEnvSpec {
    CanonicalEnvSpec {
        system_root: "C:\\Windows".to_string(),
        comspec: "C:\\Windows\\System32\\cmd.exe".to_string(),
        pathext: ".COM;.EXE;.BAT;.CMD".to_string(),
        system_path: "C:\\Windows\\System32;C:\\Windows".to_string(),
        proxy_url: Some("http://127.0.0.1:8080".to_string()),
        credential: RuntimeCredential::None,
    }
}

#[test]
fn plan_canonical_env_is_closed_and_loopback_only() {
    let env = canonical_runtime_env(&canonical_spec()).unwrap();
    assert_eq!(
        env.names(),
        vec![
            "SystemRoot".to_string(),
            "windir".to_string(),
            "ComSpec".to_string(),
            "PATHEXT".to_string(),
            "PATH".to_string(),
            "HTTPS_PROXY".to_string(),
            "HTTP_PROXY".to_string(),
            "NO_PROXY".to_string(),
        ]
    );
    let materialized = env.materialize_for_final_spawn();
    assert_eq!(
        materialized.get("HTTPS_PROXY").map(String::as_str),
        Some("http://127.0.0.1:8080")
    );
    assert_eq!(materialized.get("NO_PROXY").map(String::as_str), Some(""));
    let mut external = canonical_spec();
    external.proxy_url = Some("http://10.0.0.9:8080".to_string());
    assert_eq!(
        reason_of(&canonical_runtime_env(&external).unwrap_err()),
        "proxy_url_denied"
    );
    let mut relative = canonical_spec();
    relative.system_root = "Windows".to_string();
    assert_eq!(
        reason_of(&canonical_runtime_env(&relative).unwrap_err()),
        "env_system_root_denied"
    );
    let mut bare = canonical_spec();
    bare.proxy_url = None;
    let env = canonical_runtime_env(&bare).unwrap();
    assert!(!env.has("HTTPS_PROXY"));
    assert!(!env.has("HTTP_PROXY"));
    assert!(!env.has("NO_PROXY"));
}

#[test]
fn plan_staged_login_is_single_consume_and_exclusive() {
    use wefton_transports::windows_login::{WindowsApproval, WindowsLogin, WindowsLoginTimings};
    let now_ms = host_now_ms();
    let approval = WindowsApproval {
        runtime_id: "openai.codex".to_string(),
        approved_root: std::path::PathBuf::from("C:\\dedicated"),
        volume_serial: 1,
        file_id: 2,
        expires_at_utc_secs: host_now_utc_secs() + 600,
        allow_rw_rotate: true,
        descendant_access_accepted: true,
    };
    let login = WindowsLogin::InPlace {
        codex_home: std::path::PathBuf::from("C:\\dedicated"),
        volume_serial: 1,
        file_id: 2,
        allow_rw_rotate: true,
        expires_at_utc_secs: approval.expires_at_utc_secs,
        timings: WindowsLoginTimings::default(),
    };
    let dir = format!("C:\\data-plan-{}", now_ms);
    stage_windows_login("plan-key-1", &dir, login.clone(), approval.clone(), now_ms).unwrap();
    let rival = stage_windows_login("plan-key-2", &dir, login.clone(), approval.clone(), now_ms);
    assert_eq!(reason_of(&rival.unwrap_err()), "exclusive_use_not_held");
    let staged = take_staged_windows_login("plan-key-1", now_ms).expect("single consume");
    let rival = stage_windows_login(
        "plan-key-2",
        "another-data-root",
        login.clone(),
        approval.clone(),
        now_ms,
    );
    assert_eq!(reason_of(&rival.unwrap_err()), "exclusive_use_not_held");
    assert!(authorize_staged_windows_launch(&staged, approval.expires_at_utc_secs - 1).is_ok());
    let expired = authorize_staged_windows_launch(&staged, approval.expires_at_utc_secs);
    assert_eq!(expired.unwrap_err().reason(), "approval_expired");
    assert!(take_staged_windows_login("plan-key-1", now_ms).is_none());
    drop(staged);
    stage_windows_login("plan-key-2", &dir, login, approval, now_ms)
        .expect("drop releases reservation");
    drop(take_staged_windows_login("plan-key-2", now_ms));
}

#[test]
fn plan_checks_muse_oneshot_before_any_spawn() {
    let copy = std::path::PathBuf::from("C:\\review\\copy");
    let template = vec![
        "exec".to_string(),
        "--json".to_string(),
        "--disable-approval".to_string(),
        "--trust-workspace".to_string(),
        "{prompt}".to_string(),
    ];
    let mut argv = template.clone();
    argv[4] = "review the change".to_string();
    let env = canonical_runtime_env(&CanonicalEnvSpec {
        proxy_url: None,
        credential: RuntimeCredential::CodexHome("C:\\dedicated".to_string()),
        ..canonical_spec()
    })
    .unwrap();
    let request = MuseOneShotRequest {
        role: "reviewer".to_string(),
        work_access: "rw".to_string(),
        program: "C:\\tools\\muse.exe".to_string(),
        argv_template: template.clone(),
        argv: argv.clone(),
        cwd: copy.clone(),
        copy_root: copy.clone(),
        proxy_required: false,
    };
    assert_eq!(
        reason_of(&check_muse_oneshot(&request, env).unwrap_err()),
        "muse_key_missing"
    );
    let mut worker = request.clone();
    worker.role = "worker".to_string();
    let env = canonical_runtime_env(&canonical_spec()).unwrap();
    assert_eq!(
        reason_of(&check_muse_oneshot(&worker, env).unwrap_err()),
        "trust_workspace_denied"
    );
    let mut drifted = request.clone();
    drifted.argv[1] = "--yaml".to_string();
    let env = canonical_runtime_env(&canonical_spec()).unwrap();
    assert_eq!(
        reason_of(&check_muse_oneshot(&drifted, env).unwrap_err()),
        "muse_argv_mismatch"
    );
    let mut scripted = request.clone();
    scripted.program = "C:\\tools\\muse.ps1".to_string();
    let env = canonical_runtime_env(&canonical_spec()).unwrap();
    assert_eq!(
        reason_of(&check_muse_oneshot(&scripted, env).unwrap_err()),
        "muse_program_denied"
    );
}
