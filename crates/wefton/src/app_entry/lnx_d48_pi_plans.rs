use super::*;

#[test]
fn lnx_d48_b1_pi_worker_planned() {
    let rig = rig();
    let repo = seed_project(&rig);
    seed_agent(
        &rig,
        "pi_worker",
        PI,
        "worker",
        Some(("openrouter", "high")),
    );
    let binary = write_bin(&rig, "pi", PI_BYTES);
    let digest = sha256_hex(PI_BYTES);
    seed_pi_envelope(&rig, &digest);
    admit_pi(&rig, &binary, &digest);
    let stack = rig.stack();
    let signed = slot(&stack.registry, PI);
    assert_eq!(signed.runtime_version, PI_VERSION);
    assert_eq!(signed.binary_hash, digest);
    seed_probe(
        &rig,
        "pi_worker",
        &binary,
        PI_VERSION,
        std::slice::from_ref(signed),
    );
    let work = work_identity(&rig, "pi_worker", PI, Vec::new(), Vec::new());
    claim(&rig, &work);
    let open = open_request(&rig, "pi_worker", PI, "one-shot", PI_VERSION, repo);
    stack
        .policy
        .preflight_launch(&work.scope, &open.scope, PI)
        .unwrap();
    let need = RetainedLaunchNeed {
        work: &work,
        open: &open,
        deadline: plan_deadline(),
    };
    let lease = stack.planner.lease_request(&need).unwrap();
    assert_eq!(lease.lease.runtime_id, PI);
    let owner = commit_lease(&rig, &stack.planner, &lease, &work, "pi_worker");
    let request = stack.planner.spawn_request(&need, owner.as_ref()).unwrap();
    assert_eq!(request.profile_ref, "native-catalog:pi.pi:one-shot");
    assert_eq!(
        request.argv_template_ref,
        "native-catalog:pi.pi:one-shot:argv"
    );
    assert_eq!(request.policy.role, "worker");
    assert!(
        request
            .policy
            .state_identity
            .ends_with("agent-state/pi_worker/pi"),
        "pi-owned state dir: {}",
        request.policy.state_identity
    );
    assert_eq!(request.version.runtime_id, PI);
    assert_eq!(request.version.mode, "one-shot");
    assert_eq!(request.version.selected_version, PI_VERSION);
    let evidence = request
        .policy
        .version_evidence
        .as_ref()
        .expect("version evidence");
    assert_eq!(evidence.binary_hash, digest);
    assert_eq!(evidence.runtime_version, PI_VERSION);
    let catalog = wefton_environment_rules::native_catalog::native_catalog().unwrap();
    assert_eq!(
        super::super::scoped_probe_inputs::catalog_profile_mode(&catalog, PI),
        Some("one-shot")
    );
    use wefton_execution_ports::linux_launch_inputs::{LinuxExecutableValues, LinuxProfilePort};
    let owner = wefton_isolation_backends::runtime_profile::RuntimeProfileOwner::new(
        request.profile_ref.clone(),
        request.argv_template_ref.clone(),
        "settings".into(),
        PI.into(),
        "one-shot".into(),
        Arc::new(super::super::retained_plan::EmbeddedCodexCatalog),
    )
    .unwrap();
    let profile = owner.acquire_profile(&request).unwrap();
    let executable = LinuxExecutableValues {
        bubblewrap_host_executable: "/usr/bin/bwrap".into(),
        runtime_guest_executable: "/opt/wefton/pi/pi".into(),
        runtime_executable_identity: digest,
        installation_mounts: vec![],
    };
    let (_, argv) = wefton_isolation_backends::linux_exec::runtime_argv(
        &executable,
        profile.values(),
        None,
        None,
    )
    .unwrap();
    assert_eq!(&argv[..2], ["/bin/sh", "-ec"]);
    assert_eq!(argv[3], "wefton-pi");
    assert_eq!(argv[5], "--wefton-relay-forward");
    assert_eq!(argv[6], "/var/lib/wefton-state/relay.sock");
    assert_eq!(argv[7], wefton_transports::pi_pi::PI_RELAY_PORT.to_string());
    assert_eq!(argv[8], "--");
    assert_eq!(argv[9], "/opt/wefton/pi/pi");
    assert!(argv.contains(&"--model".to_string()));
    assert!(argv.contains(&wefton_transports::pi_pi::PI_MODEL.to_string()));
    assert!(!argv.iter().any(|v| v.contains("{prompt}")));
    assert!(argv.contains(&"--session-dir".to_string()));
    assert!(argv.contains(&wefton_transports::pi_pi::PI_GUEST_SESSION_DIR.to_string()));
    assert!(argv.contains(&"--session-id".to_string()));
    assert!(argv.contains(&wefton_transports::pi_pi::PI_SESSION_ID.to_string()));
}

#[test]
fn lnx_d48_b1_pi_reviewer_planned() {
    let rig = rig();
    let repo = seed_project(&rig);
    seed_agent(
        &rig,
        "pi_reviewer",
        PI,
        "reviewer",
        Some(("openrouter", "high")),
    );
    let binary = write_bin(&rig, "pi", PI_BYTES);
    let digest = sha256_hex(PI_BYTES);
    seed_pi_envelope(&rig, &digest);
    admit_pi(&rig, &binary, &digest);
    let stack = rig.stack();
    let signed = slot(&stack.registry, PI);
    assert_eq!(signed.runtime_version, PI_VERSION);
    assert_eq!(signed.binary_hash, digest);
    seed_probe(
        &rig,
        "pi_reviewer",
        &binary,
        PI_VERSION,
        std::slice::from_ref(signed),
    );
    let copy = seed_review_copy(&rig, &repo, "pi_reviewer");
    let work = work_identity(
        &rig,
        "pi_reviewer",
        PI,
        vec!["task-review".into()],
        vec!["msg-review".into()],
    );
    claim(&rig, &work);
    let open = open_request(&rig, "pi_reviewer", PI, "one-shot", PI_VERSION, copy);
    stack
        .policy
        .preflight_launch(&work.scope, &open.scope, PI)
        .unwrap();
    let need = RetainedLaunchNeed {
        work: &work,
        open: &open,
        deadline: plan_deadline(),
    };
    let lease = stack.planner.lease_request(&need).unwrap();
    assert_eq!(lease.lease.runtime_id, PI);
    let owner = commit_lease(&rig, &stack.planner, &lease, &work, "pi_reviewer");
    let request = stack.planner.spawn_request(&need, owner.as_ref()).unwrap();
    assert_eq!(request.profile_ref, "native-catalog:pi.pi:one-shot");
    assert_eq!(request.policy.role, "reviewer");
    assert!(
        request
            .policy
            .state_identity
            .ends_with("agent-state/pi_reviewer/pi"),
        "pi-owned state dir: {}",
        request.policy.state_identity
    );
    assert_eq!(request.version.runtime_id, PI);
    assert_eq!(request.version.mode, "one-shot");
    assert_eq!(request.version.selected_version, PI_VERSION);
}

#[test]
fn lnx_d48_b1_pi_app_server_refused() {
    let rig = rig();
    let repo = seed_project(&rig);
    seed_agent(
        &rig,
        "pi_worker",
        PI,
        "worker",
        Some(("openrouter", "high")),
    );
    let binary = write_bin(&rig, "pi", PI_BYTES);
    let digest = sha256_hex(PI_BYTES);
    seed_pi_envelope(&rig, &digest);
    admit_pi(&rig, &binary, &digest);
    let stack = rig.stack();
    let signed = slot(&stack.registry, PI);
    seed_probe(
        &rig,
        "pi_worker",
        &binary,
        PI_VERSION,
        std::slice::from_ref(signed),
    );
    let work = work_identity(&rig, "pi_worker", PI, Vec::new(), Vec::new());
    claim(&rig, &work);
    let open = open_request(&rig, "pi_worker", PI, "app-server", PI_VERSION, repo);
    let need = RetainedLaunchNeed {
        work: &work,
        open: &open,
        deadline: plan_deadline(),
    };
    let lease = stack.planner.lease_request(&need).unwrap();
    let owner = commit_lease(&rig, &stack.planner, &lease, &work, "pi_worker");
    let error = stack
        .planner
        .spawn_request(&need, owner.as_ref())
        .unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&text("runtime_profile_unavailable")),
        "{error:?}"
    );
    assert_eq!(error.details.get("runtime"), Some(&text(PI)), "{error:?}");
    assert!(error.message.contains(PI), "{error:?}");
}

#[test]
fn lnx_d48_b1_pi_version_mismatch_names_runtime() {
    let rig = rig();
    let repo = seed_project(&rig);
    seed_agent(
        &rig,
        "pi_worker",
        PI,
        "worker",
        Some(("openrouter", "high")),
    );
    let binary = write_bin(&rig, "pi", PI_BYTES);
    let digest = sha256_hex(PI_BYTES);
    seed_pi_envelope(&rig, &digest);
    admit_pi(&rig, &binary, &digest);
    let stack = rig.stack();
    let signed = slot(&stack.registry, PI).clone();
    seed_probe(
        &rig,
        "pi_worker",
        &binary,
        PI_VERSION,
        std::slice::from_ref(&signed),
    );
    let work = work_identity(&rig, "pi_worker", PI, Vec::new(), Vec::new());
    claim(&rig, &work);
    let open = open_request(&rig, "pi_worker", PI, "one-shot", PI_VERSION, repo);
    let need = RetainedLaunchNeed {
        work: &work,
        open: &open,
        deadline: plan_deadline(),
    };
    let lease = stack.planner.lease_request(&need).unwrap();
    let owner = commit_lease(&rig, &stack.planner, &lease, &work, "pi_worker");
    make_ready(&rig, PI, PI_VERSION, &binary, &digest, "sha256:rotated");
    let error = stack
        .planner
        .spawn_request(&need, owner.as_ref())
        .unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&text("version_probe_unconfirmed")),
        "{error:?}"
    );
    assert!(error.message.contains(PI), "{error:?}");
    assert!(
        error.message.contains("launch version unconfirmed"),
        "{error:?}"
    );
    let (_, zh) = error.message.split_once(" / ").expect("bilingual message");
    assert!(zh.contains(PI), "{error:?}");
    assert!(!zh.is_ascii(), "{error:?}");
}

#[test]
fn lnx_d48_b1_pi_floor_only_identity_refused() {
    let rig = rig();
    let repo = seed_project(&rig);
    seed_agent(
        &rig,
        "pi_worker",
        PI,
        "worker",
        Some(("openrouter", "high")),
    );
    let binary = write_bin(&rig, "pi", PI_BYTES);
    let digest = sha256_hex(PI_BYTES);
    make_ready(&rig, PI, PI_VERSION, &binary, &digest, PI_SCHEMA);
    let stack = rig.stack();
    assert!(
        stack.registry.iter().all(|entry| entry.runtime_id != PI),
        "unsigned pi leaves no registry row"
    );
    let work = work_identity(&rig, "pi_worker", PI, Vec::new(), Vec::new());
    let open = open_request(&rig, "pi_worker", PI, "one-shot", PI_VERSION, repo);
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
