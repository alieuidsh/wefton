/// Builds the launch planner exactly the way installed_launch_stack does
/// (probes over a test-built admitted registry, issuer, policy with
/// test-built admitted identities and role table), so the test drives the
/// launch function the CLI calls — RetainedLaunchPlanner::lease_request —
/// rather than the policy function alone. A hermetic fixture admits no
/// signed Muse identity, so the admitted registry and role table stand in
/// for the signed flow production wires on a signed host.
struct LaunchHarness {
    services: wefton_cli::compose::ServiceSet,
    planner: wefton::app_entry::retained_plan::HostRetainedPlanner,
    work: wefton_contracts::platform_tree_records::WorkIdentity,
    open: wefton_execution_ports::transport::RuntimeOpenRequest,
    deadline: wefton_contracts::platform_records::PlatformDeadline,
}

fn launch_harness(
    root: &Path,
    agent: &str,
    run: &str,
    runtime: &str,
    transport_mode: &str,
    admitted: wefton_transports::runtime_identity::RuntimeIdentity,
    roles: RuntimeRoleTable,
) -> LaunchHarness {
    let services = compose(root);
    let state = services.state_inputs().unwrap().state.clone();
    let execution = services.execution_inputs().unwrap();
    let clock = execution.clock.clone();
    let http = execution.http.clone();
    let host = wefton_host_state::platform_scope::platform_scope(root).unwrap();
    let reader = std::sync::Arc::new(wefton::app_entry::scoped_probe_inputs::ScopedReader::new(
        state.clone(),
        clock.clone(),
        vec![admitted.clone()],
    ));
    let issuer = std::sync::Arc::new(wefton::app_entry::version_issuer::VersionIssuer::new(
        state.clone(),
        clock.clone(),
        reader.clone(),
    ));
    let policy =
        wefton::app_entry::current_policy::ScopedCurrentPolicy::new(state.clone(), host.clone())
            .with_issuer(issuer.clone())
            .with_admitted_identities(vec![admitted])
            .with_runtime_roles(roles);
    let graph = wefton_feature_ports::compose::service_graph_with_profile(
        1,
        wefton_feature_ports::compose::ServiceGraphProfile::N01,
    )
    .unwrap();
    let planner = wefton::app_entry::retained_plan::HostRetainedPlanner::new(
        state,
        clock.clone(),
        reader,
        issuer,
        policy,
        std::sync::Arc::new(wefton_feature_ports::compose::service_handles(&graph)),
        http,
    );
    let work = wefton_contracts::platform_tree_records::WorkIdentity {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-rt-policy-01".into(),
        scope: wefton_contracts::platform_records::PlatformScope {
            project_id: Some(PROJECT.into()),
            ..host
        },
        reason_code: "run".into(),
        project_id: PROJECT.into(),
        agent_id: agent.into(),
        run_id: run.into(),
        session_id: run.into(),
        turn_id: None,
        attempt_id: "attempt-1".into(),
        request_message_ids: Vec::new(),
        task_ids: Vec::new(),
        runtime_id: runtime.into(),
        mode: "foreground".into(),
        context_identity_ref: "ctx".into(),
        owner_epoch: 1,
        checkpoint_ref: None,
        stop_intent_revision: 0,
        predecessor_attempt_id: None,
    };
    let open = wefton_execution_ports::transport::RuntimeOpenRequest {
        account_login_ref: None,
        retained_backend: None,
        prepared_windows_muse: None,
        scope: wefton_contracts::launch_scope::LaunchScope {
            project_id: PROJECT.into(),
            agent_id: agent.into(),
            session_id: run.into(),
            mode: wefton_contracts::launch_scope::RuntimeWriteAccess::Write,
        },
        runtime_id: runtime.into(),
        mode: transport_mode.into(),
        plugin_version: VERSION.into(),
        model: None,
        effort: None,
        write_access: wefton_contracts::launch_scope::RuntimeWriteAccess::Write,
        cwd: root.to_path_buf(),
        deadline: wefton_contracts::turn_contract::TurnDeadline {
            expires_at: clock
                .deadline_after(std::time::Duration::from_secs(10))
                .unwrap(),
            cleanup_budget: std::time::Duration::from_secs(1),
        },
        cancellation_ref: "session.run/run".into(),
        session_id: None,
        compact: false,
    };
    let deadline = wefton_contracts::platform_records::PlatformDeadline {
        operation_id: "op-rt-policy-01".into(),
        phase: "launch".into(),
        remaining_ms: 10_000,
        absolute_not_after_utc: None,
        clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
    };
    LaunchHarness {
        services,
        planner,
        work,
        open,
        deadline,
    }
}

fn assert_role_refusal(harness: &mut LaunchHarness) -> String {
    use wefton_sessions::retained_plan::{RetainedLaunchNeed, RetainedLaunchPlanner};
    let need = RetainedLaunchNeed {
        work: &harness.work,
        open: &harness.open,
        deadline: harness.deadline.clone(),
    };
    let error = harness
        .planner
        .lease_request(&need)
        .expect_err("a role the file does not allow must be refused");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(REASON.into())),
        "{error:?}"
    );
    assert_eq!(
        error.details.get("detail"),
        Some(&JsonValue::String("role".into())),
        "{error:?}"
    );
    assert!(error.message.contains(ROLE_EN), "{error:?}");
    assert!(error.message.contains(ROLE_ZH), "{error:?}");
    assert!(!error.message.contains(IDENTITY_EN), "{error:?}");
    assert!(!error.message.contains(IDENTITY_ZH), "{error:?}");
    close(&mut harness.services);
    error.message
}

/// Linux: the installed run stops at identity for muse (no signed admission
/// hermetically), so the admitted registry stands in for the signed flow and
/// the launch path must refuse the worker on the role file.
#[cfg(target_os = "linux")]
#[test]
fn rt_policy_01_role_refused_through_product_launch() {
    let fixture = Fixture::new();
    let zero = "0".repeat(64);
    write_registry(&fixture.root, &[(CODEX, None, &zero), (MUSE, None, &zero)]);
    elect_leader(&fixture.root);
    let worker = spawn(&fixture.root, "muse-worker", "worker", MUSE, MUSE_MODEL);
    let admitted = wefton_transports::runtime_identity::RuntimeIdentity {
        runtime_id: MUSE.into(),
        runtime_version: "1.2.3".into(),
        os: std::env::consts::OS.into(),
        arch: std::env::consts::ARCH.into(),
        binary_hash: zero,
        schema_hash: None,
        protocol_id: None,
    };
    let roles = RuntimeRoleTable::from_json_files(&[(
        MUSE,
        r#"{"runtime_id":"meta.muse","platforms":{"linux":{"roles":["reviewer"],"write_modes":["write"]}}}"#,
    )])
    .unwrap();
    let mut harness = launch_harness(
        &fixture.root,
        &worker.agent,
        &worker.run,
        MUSE,
        "app-server",
        admitted,
        roles,
    );
    assert_role_refusal(&mut harness);
}

/// Windows: lease_request refuses meta.muse eagerly (muse_prepared_required)
/// before the policy, so no planner-level muse run can reach the role
/// decision hermetically. The admitted/role shape is proven through the
/// launch path with the admittable runtime instead: admitted codex plus a
/// role table denying worker must refuse with the role detail.
#[cfg(windows)]
#[test]
fn rt_policy_01_role_refused_through_product_launch() {
    let fixture = Fixture::new_without_verified_endpoints();
    let zero = "0".repeat(64);
    write_registry(&fixture.root, &[(CODEX, None, &zero), (MUSE, None, &zero)]);
    elect_leader(&fixture.root);
    let worker = spawn(&fixture.root, "codex-worker", "worker", CODEX, CODEX_MODEL);
    set_network(&fixture.root, "full");
    let admitted = wefton_transports::runtime_identity::RuntimeIdentity {
        runtime_id: CODEX.into(),
        runtime_version: VERSION.into(),
        os: std::env::consts::OS.into(),
        arch: std::env::consts::ARCH.into(),
        binary_hash: zero,
        schema_hash: None,
        protocol_id: None,
    };
    let roles = RuntimeRoleTable::from_json_files(&[(
        CODEX,
        r#"{"runtime_id":"openai.codex","platforms":{"windows":{"roles":["reviewer"],"write_modes":["write"]}}}"#,
    )])
    .unwrap();
    let mut harness = launch_harness(
        &fixture.root,
        &worker.agent,
        &worker.run,
        CODEX,
        "app-server",
        admitted,
        roles,
    );
    assert_role_refusal(&mut harness);
}

#[test]
fn rt_policy_01_role_file_cannot_widen() {
    let fixture = Fixture::new_without_verified_endpoints();
    let zero = "0".repeat(64);
    #[cfg(target_os = "linux")]
    write_registry(&fixture.root, &[(CODEX, None, &zero), (GROK, None, &zero)]);
    #[cfg(windows)]
    write_registry(&fixture.root, &[(CODEX, None, &zero), (MUSE, None, &zero)]);
    let sender = elect_leader(&fixture.root);
    let codex = spawn_from(
        &fixture.root,
        "codex",
        "worker",
        CODEX,
        CODEX_MODEL,
        Some(&sender),
    );
    #[cfg(windows)]
    set_network(&fixture.root, "full");
    let with_file = session_run(&fixture.root, &codex.agent, &codex.run);
    assert_policy_refusal(&with_file, IDENTITY_EN, IDENTITY_ZH);
    let line = |output: &Output| {
        String::from_utf8_lossy(&output.stderr)
            .lines()
            .find(|line| line.contains(REASON))
            .unwrap_or_default()
            .to_owned()
    };
    #[cfg(target_os = "linux")]
    {
        let grok = spawn_from(
            &fixture.root,
            "grok",
            "worker",
            GROK,
            GROK_MODEL,
            Some(&sender),
        );
        // The new ACP role cannot authorize an unsigned Grok.
        let unadmitted = session_run(&fixture.root, &grok.agent, &grok.run);
        assert_policy_refusal(&unadmitted, IDENTITY_EN, IDENTITY_ZH);
        assert_eq!(line(&with_file), line(&unadmitted));
        // Exercise the missing-role decision independently of the shipped Grok role.
        let mut harness = launch_harness(
            &fixture.root, &grok.agent, &grok.run, GROK, "acp",
            wefton_transports::runtime_identity::RuntimeIdentity {
                runtime_id: GROK.into(), runtime_version: VERSION.into(),
                os: std::env::consts::OS.into(), arch: std::env::consts::ARCH.into(),
                binary_hash: zero, schema_hash: None, protocol_id: None,
            }, RuntimeRoleTable::default(),
        );
        let grok_line = assert_role_refusal(&mut harness);
        assert!(grok_line.contains(GROK), "{grok_line}");
        assert_ne!(line(&with_file), grok_line);
        let present = wefton_transports::runtime_identity::production_table()
            .entries()
            .iter()
            .any(|entry| {
                entry.runtime_id == GROK
                    && entry.os == std::env::consts::OS
                    && entry.arch == std::env::consts::ARCH
                    && !entry.runtime_version.is_empty()
            });
        assert!(
            present,
            "static table must carry the reviewed runtime under test"
        );
        // The Grok under test is unadmitted: its zero hash matches no
        // floor row. (The floor carries Grok as a first-release runtime;
        // what matters here is that this test's Grok is not admitted.)
        let floor = wefton_contracts::runtime_list::production_floor().unwrap();
        let grok_block = floor.block(GROK).expect("the floor carries Grok");
        let zero_hash = "0".repeat(64);
        assert!(
            matches!(
                grok_block.row_by_hash(&zero_hash, std::env::consts::OS, std::env::consts::ARCH),
                Ok(None)
            ),
            "the Grok under test must match no floor row"
        );
    }
    #[cfg(windows)]
    {
        set_network(&fixture.root, "none");
        let reviewer = spawn_from(
            &fixture.root,
            "muse-reviewer",
            "reviewer",
            MUSE,
            MUSE_MODEL,
            Some(&sender),
        );
        set_network(&fixture.root, "full");
        seed_review_binding(&fixture.root, &reviewer.agent, &reviewer.task);
        let allowed_but_unadmitted = session_run(&fixture.root, &reviewer.agent, &reviewer.run);
        assert_policy_refusal(&allowed_but_unadmitted, IDENTITY_EN, IDENTITY_ZH);
        assert_eq!(line(&with_file), line(&allowed_but_unadmitted));
    }
}

#[test]
fn rt_policy_01_discovery_embeds_roles_dir() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/runtimes/roles");
    let mut stems: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(&dir).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        stems.push(name.trim_end_matches(".json").to_owned());
    }
    assert!(!stems.is_empty());
    let shipped = RuntimeRoleTable::shipped();
    for stem in &stems {
        let text = std::fs::read(dir.join(format!("{stem}.json"))).unwrap();
        let text = String::from_utf8(text).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
        let platforms = parsed.get("platforms").unwrap().as_object().unwrap();
        let (os, entry) = platforms.iter().next().unwrap();
        let role = entry.get("roles").unwrap().as_array().unwrap()[0]
            .as_str()
            .unwrap();
        let mode = entry.get("write_modes").unwrap().as_array().unwrap()[0]
            .as_str()
            .unwrap();
        assert!(
            shipped.allows(stem, os, role, mode),
            "discovered file {stem} must be live in shipped()"
        );
    }
}
