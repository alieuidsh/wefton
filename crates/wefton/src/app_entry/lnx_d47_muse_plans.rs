use super::*;

#[test]
fn lnx_d47_b1_muse_worker_planned() {
    let rig = rig();
    let repo = seed_project(&rig);
    seed_agent(&rig, "muse_worker", MUSE, "worker", None);
    let binary = write_bin(&rig, "muse", MUSE_BYTES);
    let digest = sha256_hex(MUSE_BYTES);
    seed_envelope(&rig, Some(&digest), None);
    admit_muse(&rig, &binary, &digest);
    let stack = rig.stack();
    let signed = slot(&stack.registry, MUSE);
    assert_eq!(signed.runtime_version, MUSE_VERSION);
    let reviewed =
        super::super::runtime_launch::admitted_identity(rig.state.as_ref(), &rig.identity);
    let isolation = super::super::n01_sessions::admitted_identities(
        rig.state.as_ref(),
        &rig.identity,
        &reviewed,
        rig.clock.now(),
    );
    assert_eq!(slot(&isolation, MUSE).binary_hash, signed.binary_hash);
    assert_eq!(signed.binary_hash, digest);
    seed_probe(
        &rig,
        "muse_worker",
        &binary,
        MUSE_VERSION,
        std::slice::from_ref(signed),
    );
    let work = work_identity(&rig, "muse_worker", MUSE, Vec::new(), Vec::new());
    claim(&rig, &work);
    let open = open_request(&rig, "muse_worker", MUSE, "one-shot", MUSE_VERSION, repo);
    stack
        .policy
        .preflight_launch(&work.scope, &open.scope, MUSE)
        .unwrap();
    let need = RetainedLaunchNeed {
        work: &work,
        open: &open,
        deadline: plan_deadline(),
    };
    let lease = stack.planner.lease_request(&need).unwrap();
    assert_eq!(lease.lease.runtime_id, MUSE);
    let owner = commit_lease(&rig, &stack.planner, &lease, &work, "muse_worker");
    let request = stack.planner.spawn_request(&need, owner.as_ref()).unwrap();
    assert_eq!(request.profile_ref, "native-catalog:meta.muse:one-shot");
    assert_eq!(
        request.argv_template_ref,
        "native-catalog:meta.muse:one-shot:argv"
    );
    assert_eq!(request.policy.role, "worker");
    assert!(
        request
            .policy
            .state_identity
            .ends_with("agent-state/muse_worker/muse"),
        "muse-owned state dir: {}",
        request.policy.state_identity
    );
    assert_eq!(request.version.runtime_id, MUSE);
    assert_eq!(request.version.mode, "one-shot");
    assert_eq!(request.version.selected_version, MUSE_VERSION);
    let evidence = request
        .policy
        .version_evidence
        .as_ref()
        .expect("version evidence");
    assert_eq!(evidence.binary_hash, digest);
    assert_eq!(evidence.runtime_version, MUSE_VERSION);
    let catalog = wefton_environment_rules::native_catalog::native_catalog().unwrap();
    assert_eq!(
        super::super::scoped_probe_inputs::catalog_profile_mode(&catalog, MUSE),
        Some("one-shot")
    );
    use wefton_execution_ports::linux_launch_inputs::{LinuxExecutableValues, LinuxProfilePort};
    let owner = wefton_isolation_backends::runtime_profile::RuntimeProfileOwner::new(
        request.profile_ref.clone(),
        request.argv_template_ref.clone(),
        "settings".into(),
        MUSE.into(),
        "one-shot".into(),
        Arc::new(super::super::retained_plan::EmbeddedCodexCatalog),
    )
    .unwrap();
    let profile = owner.acquire_profile(&request).unwrap();
    let executable = LinuxExecutableValues {
        bubblewrap_host_executable: "/usr/bin/bwrap".into(),
        runtime_guest_executable: "/opt/wefton/muse".into(),
        runtime_executable_identity: digest,
        installation_mounts: vec![],
    };
    let (_, argv) = wefton_isolation_backends::linux_exec::runtime_argv(
        &executable,
        profile.values(),
        request.model.as_ref(),
        request.effort.as_deref(),
    )
    .unwrap();
    assert_eq!(&argv[..2], ["/bin/sh", "-ec"]);
    assert_eq!(&argv[4..7], ["/opt/wefton/muse", "exec", "--json"]);
    assert!(
        argv.windows(2).any(|p| p[0] == "--prompt-file"
            && p[1].starts_with("/tmp/wefton-muse-prompt")
            && p[1] != "/tmp/wefton-muse-prompt"),
        "prompt path is per-launch unique: {argv:?}"
    );
    assert!(!argv.iter().any(|v| v.contains("{prompt}")));
}

#[test]
fn lnx_d47_b1_muse_reviewer_planned() {
    let rig = rig();
    let repo = seed_project(&rig);
    seed_agent(&rig, "muse_reviewer", MUSE, "reviewer", None);
    let binary = write_bin(&rig, "muse", MUSE_BYTES);
    let digest = sha256_hex(MUSE_BYTES);
    seed_envelope(&rig, Some(&digest), None);
    admit_muse(&rig, &binary, &digest);
    let stack = rig.stack();
    let signed = slot(&stack.registry, MUSE);
    assert_eq!(signed.runtime_version, MUSE_VERSION);
    assert_eq!(signed.binary_hash, digest);
    seed_probe(
        &rig,
        "muse_reviewer",
        &binary,
        MUSE_VERSION,
        std::slice::from_ref(signed),
    );
    let copy = seed_review_copy(&rig, &repo, "muse_reviewer");
    let work = work_identity(
        &rig,
        "muse_reviewer",
        MUSE,
        vec!["task-review".into()],
        vec!["msg-review".into()],
    );
    claim(&rig, &work);
    let open = open_request(&rig, "muse_reviewer", MUSE, "one-shot", MUSE_VERSION, copy);
    stack
        .policy
        .preflight_launch(&work.scope, &open.scope, MUSE)
        .unwrap();
    let need = RetainedLaunchNeed {
        work: &work,
        open: &open,
        deadline: plan_deadline(),
    };
    let lease = stack.planner.lease_request(&need).unwrap();
    assert_eq!(lease.lease.runtime_id, MUSE);
    let owner = commit_lease(&rig, &stack.planner, &lease, &work, "muse_reviewer");
    let request = stack.planner.spawn_request(&need, owner.as_ref()).unwrap();
    assert_eq!(request.profile_ref, "native-catalog:meta.muse:one-shot");
    assert_eq!(
        request.argv_template_ref,
        "native-catalog:meta.muse:one-shot:argv"
    );
    assert_eq!(request.policy.role, "reviewer");
    assert!(
        request
            .policy
            .state_identity
            .ends_with("agent-state/muse_reviewer/muse"),
        "muse-owned state dir: {}",
        request.policy.state_identity
    );
    assert_eq!(request.version.runtime_id, MUSE);
    assert_eq!(request.version.mode, "one-shot");
    assert_eq!(request.version.selected_version, MUSE_VERSION);
    let evidence = request
        .policy
        .version_evidence
        .as_ref()
        .expect("version evidence");
    assert_eq!(evidence.binary_hash, digest);
    assert_eq!(evidence.runtime_version, MUSE_VERSION);
}

#[test]
fn lnx_d47_b1_codex_plan_unchanged() {
    let rig = rig();
    let repo = seed_project(&rig);
    seed_agent(
        &rig,
        "codex_worker",
        CODEX,
        "worker",
        Some(("gpt-5.6-terra", "high")),
    );
    let muse_binary = write_bin(&rig, "muse", MUSE_BYTES);
    let muse_digest = sha256_hex(MUSE_BYTES);
    let codex_binary = write_bin(&rig, "codex", CODEX_BYTES);
    let codex_digest = sha256_hex(CODEX_BYTES);
    seed_envelope(&rig, Some(&muse_digest), Some(&codex_digest));
    admit_muse(&rig, &muse_binary, &muse_digest);
    make_ready(
        &rig,
        CODEX,
        CODEX_VERSION,
        &codex_binary,
        &codex_digest,
        CODEX_SCHEMA,
    );
    let stack = rig.stack();
    let muse_row = slot(&stack.registry, MUSE);
    let codex_row = slot(&stack.registry, CODEX);
    assert_eq!(codex_row.runtime_version, CODEX_VERSION);
    assert_eq!(codex_row.binary_hash, codex_digest);
    seed_probe(
        &rig,
        "codex_worker",
        &codex_binary,
        CODEX_VERSION,
        std::slice::from_ref(codex_row),
    );
    let work = work_identity(&rig, "codex_worker", CODEX, Vec::new(), Vec::new());
    claim(&rig, &work);
    let open = open_request(
        &rig,
        "codex_worker",
        CODEX,
        "app-server",
        CODEX_VERSION,
        repo,
    );
    let need = RetainedLaunchNeed {
        work: &work,
        open: &open,
        deadline: plan_deadline(),
    };
    let lease = stack.planner.lease_request(&need).unwrap();
    let owner = commit_lease(&rig, &stack.planner, &lease, &work, "codex_worker");
    let request = stack.planner.spawn_request(&need, owner.as_ref()).unwrap();
    assert_eq!(
        request.profile_ref,
        "native-catalog:openai.codex:app-server"
    );
    assert_eq!(
        request.argv_template_ref,
        "native-catalog:openai.codex:app-server:argv"
    );
    assert!(
        request
            .policy
            .state_identity
            .ends_with("agent-state/codex_worker/codex"),
        "codex state dir: {}",
        request.policy.state_identity
    );
    assert_eq!(request.version.runtime_id, CODEX);
    assert_eq!(request.version.mode, "app-server");
    assert_eq!(request.version.selected_version, CODEX_VERSION);
    let scrubbed = scrubbed(&lease, &request, rig.base.to_str().unwrap());
    assert_eq!(
        sha256_hex(scrubbed.as_bytes()),
        CODEX_GOLDEN,
        "codex plan differs from base:\n{scrubbed}"
    );
    assert_eq!(muse_row.runtime_version, MUSE_VERSION);
    assert_eq!(muse_row.binary_hash, muse_digest);
}

#[test]
fn lnx_d47_b1_muse_app_server_refused() {
    let rig = rig();
    let repo = seed_project(&rig);
    seed_agent(&rig, "muse_worker", MUSE, "worker", None);
    let binary = write_bin(&rig, "muse", MUSE_BYTES);
    let digest = sha256_hex(MUSE_BYTES);
    seed_envelope(&rig, Some(&digest), None);
    admit_muse(&rig, &binary, &digest);
    let stack = rig.stack();
    let signed = slot(&stack.registry, MUSE);
    seed_probe(
        &rig,
        "muse_worker",
        &binary,
        MUSE_VERSION,
        std::slice::from_ref(signed),
    );
    let work = work_identity(&rig, "muse_worker", MUSE, Vec::new(), Vec::new());
    claim(&rig, &work);
    let open = open_request(&rig, "muse_worker", MUSE, "app-server", MUSE_VERSION, repo);
    let need = RetainedLaunchNeed {
        work: &work,
        open: &open,
        deadline: plan_deadline(),
    };
    let lease = stack.planner.lease_request(&need).unwrap();
    let owner = commit_lease(&rig, &stack.planner, &lease, &work, "muse_worker");
    let error = stack
        .planner
        .spawn_request(&need, owner.as_ref())
        .unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&text("runtime_profile_unavailable")),
        "{error:?}"
    );
    assert_eq!(error.details.get("runtime"), Some(&text(MUSE)), "{error:?}");
    assert_eq!(
        error.details.get("mode"),
        Some(&text("app-server")),
        "{error:?}"
    );
    assert!(
        error.message.contains(MUSE) && error.message.contains("app-server"),
        "{error:?}"
    );
    let (_, zh) = error.message.split_once(" / ").expect("bilingual message");
    assert!(zh.contains(MUSE) && zh.contains("app-server"), "{error:?}");
    assert!(!zh.is_ascii(), "{error:?}");
}

#[test]
fn lnx_d47_b1_grok_role_refused_names_runtime() {
    let rig = rig();
    let repo = seed_project(&rig);
    seed_agent(&rig, "grok_worker", GROK, "worker", None);
    let stack = rig.stack();
    let work = work_identity(&rig, "grok_worker", GROK, Vec::new(), Vec::new());
    claim(&rig, &work);
    let open = open_request(&rig, "grok_worker", GROK, "one-shot", "0.0.0", repo);
    let need = RetainedLaunchNeed {
        work: &work,
        open: &open,
        deadline: plan_deadline(),
    };
    let error = stack.planner.lease_request(&need).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&text("current_policy_agent_unconfirmed")),
        "{error:?}"
    );
    assert_eq!(
        error.details.get("detail"),
        Some(&text("role")),
        "{error:?}"
    );
    assert_eq!(error.details.get("runtime"), Some(&text(GROK)), "{error:?}");
    assert!(error.message.contains(GROK), "{error:?}");
    assert!(
        error.message.contains("role file does not allow"),
        "{error:?}"
    );
    assert!(error.message.contains("角色檔"), "{error:?}");
    let (_, zh) = error.message.split_once(" / ").expect("bilingual message");
    assert!(zh.contains(GROK), "{error:?}");
    assert!(!zh.is_ascii(), "{error:?}");
}

#[test]
fn lnx_d47_b1_muse_version_mismatch_names_runtime() {
    let rig = rig();
    let repo = seed_project(&rig);
    seed_agent(&rig, "muse_worker", MUSE, "worker", None);
    let binary = write_bin(&rig, "muse", MUSE_BYTES);
    let digest = sha256_hex(MUSE_BYTES);
    seed_envelope(&rig, Some(&digest), None);
    admit_muse(&rig, &binary, &digest);
    let stack = rig.stack();
    let signed = slot(&stack.registry, MUSE).clone();
    seed_probe(
        &rig,
        "muse_worker",
        &binary,
        MUSE_VERSION,
        std::slice::from_ref(&signed),
    );
    let work = work_identity(&rig, "muse_worker", MUSE, Vec::new(), Vec::new());
    claim(&rig, &work);
    let open = open_request(&rig, "muse_worker", MUSE, "one-shot", MUSE_VERSION, repo);
    let need = RetainedLaunchNeed {
        work: &work,
        open: &open,
        deadline: plan_deadline(),
    };
    let lease = stack.planner.lease_request(&need).unwrap();
    let owner = commit_lease(&rig, &stack.planner, &lease, &work, "muse_worker");
    make_ready(&rig, MUSE, MUSE_VERSION, &binary, &digest, "sha256:rotated");
    let error = stack
        .planner
        .spawn_request(&need, owner.as_ref())
        .unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&text("version_probe_unconfirmed")),
        "{error:?}"
    );
    assert!(error.message.contains(MUSE), "{error:?}");
    assert!(
        error.message.contains("launch version unconfirmed"),
        "{error:?}"
    );
    let (_, zh) = error.message.split_once(" / ").expect("bilingual message");
    assert!(zh.contains(MUSE), "{error:?}");
    assert!(!zh.is_ascii(), "{error:?}");
}

#[test]
fn lnx_d47_b1_muse_floor_only_identity_refused() {
    let rig = rig();
    let repo = seed_project(&rig);
    seed_agent(&rig, "muse_worker", MUSE, "worker", None);
    let binary = write_bin(&rig, "muse", MUSE_BYTES);
    let digest = sha256_hex(MUSE_BYTES);
    make_ready(&rig, MUSE, MUSE_VERSION, &binary, &digest, MUSE_SCHEMA);
    let stack = rig.stack();
    assert!(
        stack.registry.iter().all(|entry| entry.runtime_id != MUSE),
        "unsigned muse leaves no registry row"
    );
    let work = work_identity(&rig, "muse_worker", MUSE, Vec::new(), Vec::new());
    let open = open_request(&rig, "muse_worker", MUSE, "one-shot", MUSE_VERSION, repo);
    let need = RetainedLaunchNeed {
        work: &work,
        open: &open,
        deadline: plan_deadline(),
    };
    let error = stack.planner.lease_request(&need).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&text("current_policy_agent_unconfirmed")),
        "{error:?}"
    );
    assert_eq!(
        error.details.get("detail"),
        Some(&text("identity")),
        "{error:?}"
    );
    assert!(
        error.message.contains("no admitted signed identity"),
        "{error:?}"
    );
    assert!(error.message.contains("已准入"), "{error:?}");
}

#[test]
fn agy_worker_profile_requires_a_signed_identity() {
    let catalogs = wefton_environment_rules::native_catalog::native_catalog().unwrap();
    assert_eq!(
        super::super::scoped_probe_inputs::catalog_profile_mode(&catalogs, "google.agy"),
        Some("one-shot")
    );
    let profile = "native-catalog:google.agy:one-shot";
    assert!(
        wefton_isolation_backends::runtime_profile::RuntimeProfileOwner::new(
            profile.into(),
            format!("{profile}:argv"),
            "settings".into(),
            "google.agy".into(),
            "one-shot".into(),
            Arc::new(super::super::retained_plan::EmbeddedCodexCatalog)
        )
        .is_some()
    );
    let rig = rig();
    let repo = seed_project(&rig);
    seed_agent(&rig, "agy_worker", "google.agy", "worker", None);
    let work = work_identity(&rig, "agy_worker", "google.agy", Vec::new(), Vec::new());
    let open = open_request(&rig, "agy_worker", "google.agy", "one-shot", "1.5.30", repo);
    let stack = rig.stack();
    assert!(
        !stack
            .registry
            .iter()
            .any(|entry| entry.runtime_id == "google.agy"),
        "without signed admission no agy launch identity is offered"
    );
    let error = stack
        .policy
        .preflight_launch(&work.scope, &open.scope, "google.agy")
        .unwrap_err();
    assert_eq!(error.details.get("detail"), Some(&text("identity")));
}

#[test]
fn real_iso_agy_login_probe_shares_host_network_while_other_probes_stay_isolated() {
    use super::super::host_admission::AdmittedCandidate;
    use super::super::runtime_isolated::{BubblewrapRuntimeLaunch, IsolatedRuntimePort};
    use std::os::unix::fs::PermissionsExt;

    let home_root = tempfile::tempdir().unwrap();
    let home = home_root.path();
    std::fs::create_dir_all(home.join(".gemini/antigravity-cli")).unwrap();

    let launch_file = home.join("antigravity");
    std::fs::write(&launch_file, b"#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&launch_file, std::fs::Permissions::from_mode(0o755)).unwrap();
    let candidate = AdmittedCandidate::new(
        launch_file.clone(),
        launch_file.to_string_lossy().into_owned(),
        String::new(),
        None,
    );

    // Fake bwrap for the login probe: succeeds only when the production probe
    // shares the host network (no --unshare-net) while keeping the other
    // namespaces isolated and binding the login dir for login --status.
    let bin = tempfile::tempdir().unwrap();
    let login_bwrap = bin.path().join("bwrap-login");
    std::fs::write(
        &login_bwrap,
        b"#!/bin/sh\nhas_bind=0; has_login=0; has_status=0; has_pid=0; has_ipc=0; has_uts=0; has_env=0\nfor arg in \"$@\"; do\nif [ \"$arg\" = \"--unshare-net\" ]; then exit 1; fi\nif [ \"$arg\" = \"/tmp/.gemini/antigravity-cli\" ]; then has_bind=1; fi\nif [ \"$arg\" = \"login\" ]; then has_login=1; fi\nif [ \"$arg\" = \"--status\" ]; then has_status=1; fi\nif [ \"$arg\" = \"--unshare-pid\" ]; then has_pid=1; fi\nif [ \"$arg\" = \"--unshare-ipc\" ]; then has_ipc=1; fi\nif [ \"$arg\" = \"--unshare-uts\" ]; then has_uts=1; fi\nif [ \"$arg\" = \"--clearenv\" ]; then has_env=1; fi\ndone\nif [ \"$has_bind\" -ne 1 ]; then exit 2; fi\nif [ \"$has_login\" -ne 1 ] || [ \"$has_status\" -ne 1 ]; then exit 3; fi\nif [ \"$has_pid\" -ne 1 ] || [ \"$has_ipc\" -ne 1 ] || [ \"$has_uts\" -ne 1 ] || [ \"$has_env\" -ne 1 ]; then exit 4; fi\nexit 0\n",
    )
    .unwrap();
    std::fs::set_permissions(&login_bwrap, std::fs::Permissions::from_mode(0o755)).unwrap();

    let data_dir = tempfile::tempdir().unwrap();
    let logins_root = data_dir.path().join("logins");
    let agy_dir = logins_root.join("google.agy");
    std::fs::create_dir_all(&agy_dir).unwrap();
    std::fs::set_permissions(&logins_root, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::set_permissions(&agy_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(agy_dir.join("antigravity-oauth-token"), b"made-up-token").unwrap();
    std::fs::set_permissions(
        agy_dir.join("antigravity-oauth-token"),
        std::fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let probe = BubblewrapRuntimeLaunch::new(login_bwrap, scratch.path().to_path_buf());
    assert!(
        probe.agy_login_status_at(data_dir.path(), &candidate, Duration::from_secs(10)),
        "the production agy login probe must share the host network namespace"
    );

    // Fake bwrap for other probes: succeeds only when isolated (--unshare-net kept).
    let version_bwrap = bin.path().join("bwrap-version");
    std::fs::write(
        &version_bwrap,
        b"#!/bin/sh\nfor arg in \"$@\"; do\nif [ \"$arg\" = \"--unshare-net\" ]; then echo \"9.9.9-test\"; exit 0; fi\ndone\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&version_bwrap, std::fs::Permissions::from_mode(0o755)).unwrap();
    let isolated = BubblewrapRuntimeLaunch::new(version_bwrap, scratch.path().to_path_buf());
    let line = isolated
        .version_line(&candidate, Duration::from_secs(10))
        .expect("non-agy probes stay in an empty network namespace");
    assert_eq!(line, "9.9.9-test");
}
