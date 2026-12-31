#[test]
#[rustfmt::skip]
fn planner_emits_catalog_profile_refs() {
    let root = tempfile::tempdir().unwrap(); let base = std::fs::canonicalize(root.path()).unwrap();
    let repo = base.join("repo"); std::fs::create_dir(&repo).unwrap(); std::fs::create_dir(base.join("locks")).unwrap();
    std::fs::write(base.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    let engine_path = base.join("bwrap"); std::fs::write(&engine_path, b"").unwrap();
    let context = wefton_feature_ports::commands::GlobalContext { data_dir: base.clone(), data_source: "test".into(), actor: None, project: None, json_output: false, platform: "linux".into() };
    let mut set = match wefton_cli::compose::compose(&super::super::n01_compose::factories_with(test_execution, test_isolation), &context, None) { Ok(set) => set, Err(error) => panic!("compose: {:?}", error.cause) };
    let handles = set.handles();
    let state = set.state_inputs().unwrap().state.clone();
    let project = "proj_11111111111111111111111111111111";
    let sandbox: Map = [("runtime".into(), text("bubblewrap")), ("executable".into(), text(engine_path.to_str().unwrap())), ("image".into(), text("name:tag")), ("network".into(), text("none"))].into_iter().collect();
    state.store().insert("projects", &InsertRecord { id: project.into(), fields: [("repo".into(), text(repo.to_str().unwrap())), ("policy".into(), JsonValue::Object([("sandbox".into(), JsonValue::Object(sandbox))].into_iter().collect())), ("policyRevision".into(), num(1))].into_iter().collect() }).unwrap();
    let store = state.project_store(project).unwrap();
    store.insert("agents", &InsertRecord { id: "agent".into(), fields: [("projectId".into(), text(project)), ("runtimePluginId".into(), text("openai.codex")), ("role".into(), text("worker")), ("modelId".into(), text("model")), ("effort".into(), text("high"))].into_iter().collect() }).unwrap();
    let mut scope = wefton_host_state::platform_scope::platform_scope(&base).unwrap(); let host = scope.clone(); scope.project_id = Some(project.into());
    let launch = LaunchScope { project_id: project.into(), agent_id: "agent".into(), session_id: "session".into(), mode: RuntimeWriteAccess::Write };
    let work = WorkIdentity { interface_revision: "S15-IF-2".into(), schema_version: 1, request_id: "req".into(), scope: scope.clone(), reason_code: "run".into(), project_id: project.into(), agent_id: "agent".into(), run_id: "run".into(), session_id: "session".into(), turn_id: None, attempt_id: "attempt".into(), request_message_ids: vec![], task_ids: vec![], runtime_id: "openai.codex".into(), mode: "foreground".into(), context_identity_ref: "ctx".into(), owner_epoch: 1, checkpoint_ref: None, stop_intent_revision: 0, predecessor_attempt_id: None };
    wefton_sessions::sessions::recovery_identity::claim_work(&work, store).unwrap();
    let binary = base.join("fake-codex"); std::fs::write(&binary, b"#!/bin/sh\necho 0.180.0\n").unwrap();
    let reviewed = reviewed();
    let clock = Arc::new(wefton_process::clock::NativeClock);
    super::super::startup_probe::probe_scope(state.as_ref(), clock.as_ref(), &launch, &binary, "0.180.0", &[(&reviewed).into()]).unwrap();
    let reader = Arc::new(super::super::scoped_probe_inputs::ScopedReader::new(state.clone(), clock.clone(), vec![(&reviewed).into()]));
    let issuer = Arc::new(super::super::version_issuer::VersionIssuer::new(state.clone(), clock.clone(), reader.clone()).with_test_reviewed(reviewed.clone()));
    let current = |issuer: &Arc<super::super::version_issuer::VersionIssuer>| super::super::current_policy::ScopedCurrentPolicy::new(state.clone(), host.clone()).with_admitted_identities(vec![(&reviewed).into()]).with_issuer(issuer.clone());
    let planner = HostRetainedPlanner::new(state.clone(), clock.clone(), reader, issuer.clone(), current(&issuer), handles.clone(), Arc::new(wefton_artifacts::http_transfer::HttpAdapter));
    let open = RuntimeOpenRequest { account_login_ref: None, retained_backend: None, prepared_windows_muse: None, scope: launch.clone(), runtime_id: "openai.codex".into(), mode: "app-server".into(), plugin_version: "0.180.0".into(), model: None, effort: None, write_access: RuntimeWriteAccess::Write, cwd: repo.clone(), deadline: TurnDeadline { expires_at: clock.deadline_after(Duration::from_secs(10)).unwrap(), cleanup_budget: Duration::from_secs(1) }, cancellation_ref: "session.run/run".into(), session_id: None, compact: false, };
    let deadline = PlatformDeadline { operation_id: "op".into(), phase: "launch".into(), remaining_ms: 10_000, absolute_not_after_utc: None, clock_evidence: ClockEvidence::Unconfirmed };
    let need = RetainedLaunchNeed { work: &work, open: &open, deadline };
    let lease_request = planner.lease_request(&need).unwrap();
    let held = wefton_foundation::redact::held_value_registry(); let event = sanitize_audit_event("human:test", "lease", &JsonValue::Null, &JsonValue::Null, &JsonValue::Object([("outboxKey".into(), text("audit.obligation/6c65617365"))].into_iter().collect()), &held).unwrap();
    let obligations = vec![AuditObligation { key: "audit.obligation/6c65617365".into(), after_seq: 0, event }];
    let mut budget = AuditRelayBudget { max_clear_attempts: 3, max_rows: 10, max_steps: 20, max_elapsed: Duration::from_secs(5), rows_used: 0, steps_used: 0, cleared: 0, last_elapsed: Duration::ZERO };
    let barrier = base.join("locks/audit-obligations.lock"); let scope_id = format!("{project}/agent/run");
    let updates = planner.updates(&work.scope);
    let lease = request_retained_launch_lease(updates.as_ref(), &lease_request, work.clone(), LaunchCommitInputs { state: state.as_ref(), scope_id: &scope_id, obligations: &obligations, barrier: &barrier, project_id: project, held: &held, budget: &mut budget, elapsed: &|| Duration::ZERO }).unwrap();
    let owner: Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner> = Arc::new(lease.into_owned(state.clone()).unwrap());
    let request = planner.spawn_request(&need, owner.as_ref()).unwrap();
    assert_eq!(request.profile_ref, PROFILE_REF);
    assert_eq!(request.argv_template_ref, ARGV_REF);
    assert_eq!(request.profile_ref, "native-catalog:openai.codex:app-server");
    assert_eq!(request.argv_template_ref, "native-catalog:openai.codex:app-server:argv");
    drop(updates); wefton_cli::compose::close_service_set(&mut set, &PlatformDeadline { operation_id: "close".into(), phase: "close".into(), remaining_ms: 5000, absolute_not_after_utc: None, clock_evidence: ClockEvidence::Unconfirmed }).unwrap();
}
