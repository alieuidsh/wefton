use super::*;
use wefton_feature_ports::intake::{EffectAuthorization, EffectEvidence, EffectScope};

#[test]
fn unavailable_owner_refuses_issuance_and_handoffs_without_callbacks() {
    let state = Arc::new(FakeStatePorts::new());
    let guard = Arc::new(FakeLocalFolderGuard::new(state.shared.clone()));
    let service = mk_service(state, guard);
    let scope = EffectScope {
        project_id: Some(P.into()),
        task_id: None,
        workspace_root: None,
        workspace_identity: None,
        resource: Some("agent".into()),
        runtime_id: Some("runtime".into()),
        plugin_id: None,
        run_id: None,
    };
    let error = service
        .authorize_effect("human:operator", "session.run", &scope)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(detail_reason(&error), Some("authorization_unavailable"));
    let evidence = EffectEvidence {
        decision_id: "unissued".into(),
        principal: "human:operator".into(),
        operation: "session.run".into(),
        scope: scope.clone(),
        authorization_revision: 1,
    };
    let mut calls = 0;
    // Product:  an unknown decision is a refusal naming its reason, not a
    // blanket "not implemented yet".
    let error = service
        .with_effect(
            &evidence,
            "human:operator",
            "session.run",
            &scope,
            &mut || {
                calls += 1;
                Ok(())
            },
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(detail_reason(&error), Some("evidence_unknown"));
    assert_eq!(detail_operation(&error), Some("session.run"));
    assert_eq!(calls, 0);
    let malformed = service
        .authorize_effect("caller", "session.run", &scope)
        .unwrap_err();
    assert_eq!(malformed.code, ErrorCode::Forbidden);
    assert_eq!(detail_reason(&malformed), Some("invalid_principal"));
}

#[test]
fn real_owner_refuses_unactivated_session_and_checks_principal_before_unknown_action() {
    let state = Arc::new(FakeStatePorts::new());
    let guard = Arc::new(FakeLocalFolderGuard::new(state.shared.clone()));
    let service = mk_service(state, guard);
    let scope = EffectScope {
        project_id: Some(P.into()),
        task_id: None,
        workspace_root: None,
        workspace_identity: None,
        resource: Some("agent".into()),
        runtime_id: Some("runtime".into()),
        plugin_id: None,
        run_id: None,
    };
    for principal in ["human:operator", "agent:leader"] {
        let error = service
            .authorize_effect(principal, "session.run", &scope)
            .unwrap_err();
        assert_eq!(detail_reason(&error), Some("authorization_unavailable"));
    }
    let error = service
        .authorize_effect("human:operator", "session.start", &scope)
        .unwrap_err();
    assert_eq!(detail_reason(&error), Some("unknown_operation"));
    let error = service
        .authorize_effect("caller", "session.start", &scope)
        .unwrap_err();
    assert_eq!(detail_reason(&error), Some("invalid_principal"));
}

#[test]
fn real_owner_resolves_stored_scope_and_overrides_but_never_issues_before_activation() {
    use wefton_foundation::core_error::JsonNumber;
    let state = Arc::new(FakeStatePorts::new());
    let guard = Arc::new(FakeLocalFolderGuard::new(state.shared.clone()));
    let service = mk_service(state.clone(), guard);
    let agent = "agent_00000000000000000000000000000001";
    let leader = "agent_00000000000000000000000000000003";
    let agent_record = |id: &str, project: &str, role: &str, status: &str| StoredRecord {
        id: id.into(),
        version: 1,
        fields: [
            ("projectId".into(), JsonValue::String(project.into())),
            (
                "runtimePluginId".into(),
                JsonValue::String("runtime.test".into()),
            ),
            ("role".into(), JsonValue::String(role.into())),
            ("status".into(), JsonValue::String(status.into())),
        ]
        .into_iter()
        .collect(),
    };
    {
        let mut shared = shared_guard(&state.shared);
        shared
            .collections
            .entry("projects".into())
            .or_default()
            .insert(
                P.into(),
                StoredRecord {
                    id: P.into(),
                    version: 1,
                    fields: BTreeMap::new(),
                },
            );
        let agents = shared.collections.entry("agents".into()).or_default();
        agents.insert(agent.into(), agent_record(agent, P, "worker", "ACTIVE"));
        agents.insert(leader.into(), agent_record(leader, P, "leader", "ACTIVE"));
        shared
            .collections
            .entry("effect-authorization".into())
            .or_default()
            .insert(
                "current".into(),
                StoredRecord {
                    id: "current".into(),
                    version: 1,
                    fields: [
                        (
                            "authorizationRevision".into(),
                            JsonValue::Number(JsonNumber::Unsigned(7)),
                        ),
                        ("roleGrants".into(), JsonValue::Object(BTreeMap::new())),
                    ]
                    .into_iter()
                    .collect(),
                },
            );
    }
    let scope = EffectScope {
        project_id: Some(P.into()),
        task_id: None,
        workspace_root: None,
        workspace_identity: None,
        resource: Some(agent.into()),
        runtime_id: Some("runtime.test".into()),
        plugin_id: None,
        run_id: Some("run1".into()),
    };
    let caller = format!("agent:{leader}");
    let worker = format!("agent:{agent}");
    let reason = |principal: &str, scope: &EffectScope| {
        let error = service
            .authorize_effect(principal, "session.run", scope)
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
        detail_reason(&error).unwrap().to_string()
    };
    assert_eq!(
        reason("human:operator", &scope),
        "authorization_unavailable"
    );
    assert_eq!(reason(&caller, &scope), "authorization_unavailable");
    assert_eq!(reason(&worker, &scope), "grant_denied");
    let mut wrong_runtime = scope.clone();
    wrong_runtime.runtime_id = Some("runtime.other".into());
    assert_eq!(reason("human:operator", &wrong_runtime), "scope_mismatch");
    let mut missing_project = scope.clone();
    missing_project.project_id = None;
    assert_eq!(reason("human:operator", &missing_project), "scope_mismatch");
    {
        let mut shared = shared_guard(&state.shared);
        let state = shared
            .collections
            .get_mut("effect-authorization")
            .unwrap()
            .get_mut("current")
            .unwrap();
        state.fields.insert(
            "roleGrants".into(),
            JsonValue::Object(
                [
                    (
                        "worker".into(),
                        JsonValue::Array(vec![JsonValue::String("session.run".into())]),
                    ),
                    ("leader".into(), JsonValue::Array(vec![])),
                ]
                .into_iter()
                .collect(),
            ),
        );
    }
    assert_eq!(reason(&worker, &scope), "authorization_unavailable");
    assert_eq!(reason(&caller, &scope), "grant_denied");
    {
        let mut shared = shared_guard(&state.shared);
        let row = shared
            .collections
            .get_mut("agents")
            .unwrap()
            .get_mut(agent)
            .unwrap();
        row.fields
            .insert("status".into(), JsonValue::String("RETIRED".into()));
    }
    assert_eq!(reason(&worker, &scope), "agent_retired");
    assert_eq!(shared_guard(&state.shared).update_count, 0);
}

#[test]
fn staged_owner_and_authority_cas_use_the_same_data_root_lock() {
    let state = Arc::new(FakeStatePorts::new());
    let guard = Arc::new(FakeLocalFolderGuard::new(state.shared.clone()));
    let service = mk_service(state.clone(), guard);
    let scope = EffectScope {
        project_id: Some(P.into()),
        task_id: None,
        workspace_root: None,
        workspace_identity: None,
        resource: Some("agent".into()),
        runtime_id: Some("runtime".into()),
        plugin_id: None,
        run_id: None,
    };
    let error = service
        .authorize_effect("human:operator", "session.run", &scope)
        .unwrap_err();
    assert_eq!(detail_reason(&error), Some("authorization_unavailable"));
    let lock_path = Path::new("locks/effect-authorization.lock");
    {
        let mut shared = shared_guard(&state.shared);
        assert_eq!(shared.lock_acquire_calls[0].0, lock_path);
        assert_eq!(shared.lock_release_count, 1);
        shared
            .collections
            .entry("agents".into())
            .or_default()
            .insert(
                "test-agent".into(),
                StoredRecord {
                    id: "test-agent".into(),
                    version: 1,
                    fields: BTreeMap::new(),
                },
            );
    }
    let changed = cas(&service, "agents", "test-agent", &mut |_| {
        assert!(
            shared_guard(&state.shared)
                .lock_held_paths
                .contains(lock_path)
        );
        Ok(Some(JsonValue::Object(
            [("status".into(), JsonValue::String("RETIRED".into()))]
                .into_iter()
                .collect(),
        )))
    })
    .unwrap();
    assert!(changed.is_some());
    let shared = shared_guard(&state.shared);
    assert_eq!(shared.lock_acquire_calls[1].0, lock_path);
    assert_eq!(shared.lock_release_count, 2);
    assert!(shared.lock_held_paths.is_empty());
}

#[test]
fn unavailable_authorization_lock_refuses_before_reads_or_cas_mutation() {
    let state = Arc::new(FakeStatePorts::new());
    let guard = Arc::new(FakeLocalFolderGuard::new(state.shared.clone()));
    let service = mk_service(state.clone(), guard);
    shared_guard(&state.shared).lock_acquire_error = Some(invalid_input("lock failed"));
    let scope = EffectScope {
        project_id: Some(P.into()),
        task_id: None,
        workspace_root: None,
        workspace_identity: None,
        resource: Some("agent".into()),
        runtime_id: Some("runtime".into()),
        plugin_id: None,
        run_id: None,
    };
    // Product:  a lock failure on the effect path keeps its own code and reason
    // instead of masking as unavailable.
    let error = service
        .authorize_effect("human:operator", "session.run", &scope)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(detail_reason(&error), Some("INVALID_INPUT"));
    assert_eq!(detail_operation(&error), Some("session.run"));
    let mut calls = 0;
    let error = cas(&service, "agents", "test-agent", &mut |_| {
        calls += 1;
        Ok(None)
    })
    .unwrap_err();
    assert_eq!(detail_reason(&error), Some("authorization_unavailable"));
    assert_eq!(calls, 0);
    let shared = shared_guard(&state.shared);
    assert_eq!(shared.get_count, 0);
    assert_eq!(shared.update_count, 0);
}

#[test]
fn authorization_reentry_is_refused_before_another_lock_acquisition() {
    let state = Arc::new(FakeStatePorts::new());
    let guard = Arc::new(FakeLocalFolderGuard::new(state.shared.clone()));
    let service = mk_service(state.clone(), guard);
    shared_guard(&state.shared)
        .collections
        .entry("leases".into())
        .or_default()
        .insert(
            "test-lease".into(),
            StoredRecord {
                id: "test-lease".into(),
                version: 1,
                fields: BTreeMap::new(),
            },
        );
    let scope = EffectScope {
        project_id: Some(P.into()),
        task_id: None,
        workspace_root: None,
        workspace_identity: None,
        resource: Some("agent".into()),
        runtime_id: Some("runtime".into()),
        plugin_id: None,
        run_id: None,
    };
    let result = cas(&service, "leases", "test-lease", &mut |_| {
        let error = service
            .authorize_effect("human:operator", "session.run", &scope)
            .unwrap_err();
        assert_eq!(detail_reason(&error), Some("lock_reentrant"));
        assert_eq!(error.code, ErrorCode::IoError);
        Ok(None)
    })
    .unwrap();
    assert!(result.is_none());
    let shared = shared_guard(&state.shared);
    assert_eq!(shared.lock_acquire_calls.len(), 1);
    assert_eq!(shared.lock_release_count, 1);
}

#[test]
fn authorization_release_failure_wins_over_success_and_body_error() {
    let state = Arc::new(FakeStatePorts::new());
    let guard = Arc::new(FakeLocalFolderGuard::new(state.shared.clone()));
    let service = mk_service(state.clone(), guard);
    {
        let mut shared = shared_guard(&state.shared);
        shared.lock_release_error = Some(invalid_input("release failed"));
        shared
            .collections
            .entry("agents".into())
            .or_default()
            .insert(
                "test-agent".into(),
                StoredRecord {
                    id: "test-agent".into(),
                    version: 1,
                    fields: BTreeMap::new(),
                },
            );
    }
    let error = cas(&service, "agents", "test-agent", &mut |_| Ok(None)).unwrap_err();
    assert_eq!(detail_reason(&error), Some("authorization_unavailable"));
    let error = cas(&service, "agents", "test-agent", &mut |_| {
        Err(invalid_input("body failed"))
    })
    .unwrap_err();
    assert_eq!(detail_reason(&error), Some("authorization_unavailable"));
    let shared = shared_guard(&state.shared);
    assert_eq!(shared.lock_release_count, 2);
    assert!(shared.lock_held_paths.is_empty());
}

#[test]
fn project_lock_cannot_be_followed_by_authority_lock_on_the_same_thread() {
    let state = Arc::new(FakeStatePorts::new());
    let guard = Arc::new(FakeLocalFolderGuard::new(state.shared.clone()));
    let service = mk_service(state.clone(), guard);
    let scope = EffectScope {
        project_id: Some(P.into()),
        task_id: None,
        workspace_root: None,
        workspace_identity: None,
        resource: Some("agent".into()),
        runtime_id: Some("runtime".into()),
        plugin_id: None,
        run_id: None,
    };
    with_project_lock(&service, P, &mut || {
        let error = service
            .authorize_effect("human:operator", "session.run", &scope)
            .unwrap_err();
        assert_eq!(detail_reason(&error), Some("lock_order_violation"));
        Ok(())
    })
    .unwrap();
    let shared = shared_guard(&state.shared);
    assert_eq!(shared.lock_acquire_calls.len(), 1);
    assert_eq!(
        shared.lock_acquire_calls[0].0,
        PathBuf::from(format!("locks/project-{P}.lock"))
    );
}

#[test]
fn project_lock_may_follow_authority_lock_and_release_failure_is_reported() {
    let state = Arc::new(FakeStatePorts::new());
    let guard = Arc::new(FakeLocalFolderGuard::new(state.shared.clone()));
    let service = mk_service(state.clone(), guard);
    shared_guard(&state.shared)
        .collections
        .entry("agents".into())
        .or_default()
        .insert(
            "test-agent".into(),
            StoredRecord {
                id: "test-agent".into(),
                version: 1,
                fields: BTreeMap::new(),
            },
        );
    cas(&service, "agents", "test-agent", &mut |_| {
        with_project_lock(&service, P, &mut || Ok(()))?;
        Ok(None)
    })
    .unwrap();
    {
        let mut shared = shared_guard(&state.shared);
        assert_eq!(
            shared.lock_acquire_calls[0].0,
            Path::new("locks/effect-authorization.lock")
        );
        assert_eq!(
            shared.lock_acquire_calls[1].0,
            PathBuf::from(format!("locks/project-{P}.lock"))
        );
        shared.lock_release_error = Some(invalid_input("release failure"));
    }
    let error = with_project_lock::<()>(&service, P, &mut || Err(invalid_input("body failure")))
        .unwrap_err();
    assert_eq!(detail_reason(&error), Some("lock_release_failed"));
}

// Table-driven coverage of every injectable call site (injected error ->
// expected code and reason), plus one still-refused test per site. Messages
// name the operation in English and zh-TW; genuinely-unavailable sites keep an
// operation-naming "not implemented yet" message.
use wefton_feature_ports::intake::SessionRunVerifier;

fn canned_error(code: ErrorCode, reason: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    wefton_error(code, &format!("injected {reason}"), &details, &registry())
}

fn detail_operation(error: &WeftonError) -> Option<&str> {
    match error.details.get("operation") {
        Some(JsonValue::String(value)) => Some(value.as_str()),
        _ => None,
    }
}

fn detail_lock(error: &WeftonError) -> Option<&str> {
    match error.details.get("lock") {
        Some(JsonValue::String(value)) => Some(value.as_str()),
        _ => None,
    }
}

fn unavailable_message(operation: &str) -> String {
    format!(
        "{operation} effect authorization is not implemented yet / {operation} 效果授權尚未實作"
    )
}

fn assert_allowlisted(error: &WeftonError, context: &str) {
    for key in error.details.keys() {
        assert!(
            ["reason", "operation", "lock", "retryable"].contains(&key.as_str()),
            "non-allowlisted detail {key:?} leaked for {context}"
        );
    }
}

fn operation_scope() -> EffectScope {
    EffectScope {
        project_id: Some(P.into()),
        task_id: None,
        workspace_root: None,
        workspace_identity: None,
        resource: Some("agent".into()),
        runtime_id: Some("runtime".into()),
        plugin_id: None,
        run_id: None,
    }
}

fn worker_git_scope() -> EffectScope {
    // Absolute on every platform: "/" is not absolute on Windows (no drive
    // prefix), and the worker_git shape check requires an absolute root.
    // The path is only ever checked with is_absolute(), never touched.
    let root = std::env::temp_dir().join("wefton-worker-git-scope");
    debug_assert!(root.is_absolute());
    EffectScope {
        project_id: Some(P.into()),
        task_id: None,
        workspace_root: Some(root),
        workspace_identity: Some("identity".into()),
        resource: Some("workspace".into()),
        runtime_id: None,
        plugin_id: None,
        run_id: None,
    }
}

fn seed_session_run(shared: &SharedCell) {
    let agent_record = |id: &str, project: &str, role: &str, status: &str| StoredRecord {
        id: id.into(),
        version: 1,
        fields: [
            ("projectId".into(), JsonValue::String(project.into())),
            (
                "runtimePluginId".into(),
                JsonValue::String("runtime.test".into()),
            ),
            ("role".into(), JsonValue::String(role.into())),
            ("status".into(), JsonValue::String(status.into())),
        ]
        .into_iter()
        .collect(),
    };
    let mut g = shared_guard(shared);
    g.collections
        .entry("effect-authorization".into())
        .or_default()
        .insert(
            "current".into(),
            StoredRecord {
                id: "current".into(),
                version: 1,
                fields: [
                    (
                        "authorizationRevision".into(),
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(7)),
                    ),
                    ("roleGrants".into(), JsonValue::Object(BTreeMap::new())),
                ]
                .into_iter()
                .collect(),
            },
        );
    g.collections.entry("projects".into()).or_default().insert(
        P.into(),
        StoredRecord {
            id: P.into(),
            version: 1,
            fields: BTreeMap::new(),
        },
    );
    let agents = g.collections.entry("agents".into()).or_default();
    agents.insert(
        "worker".into(),
        agent_record("worker", P, "worker", "ACTIVE"),
    );
    agents.insert(
        "leader".into(),
        agent_record("leader", P, "leader", "ACTIVE"),
    );
}

fn seed_worker_git(shared: &SharedCell) {
    seed_session_run(shared);
}

struct FakeVerifier {
    issue_error: Mutex<Option<WeftonError>>,
    run_error: Mutex<Option<WeftonError>>,
    skip_callback: Mutex<bool>,
}

impl FakeVerifier {
    fn passing() -> Self {
        Self {
            issue_error: Mutex::new(None),
            run_error: Mutex::new(None),
            skip_callback: Mutex::new(false),
        }
    }
}

impl FakeVerifier {
    fn failing_issue(error: WeftonError) -> Self {
        Self {
            issue_error: Mutex::new(Some(error)),
            run_error: Mutex::new(None),
            skip_callback: Mutex::new(false),
        }
    }
    fn failing_run(error: WeftonError) -> Self {
        Self {
            issue_error: Mutex::new(None),
            run_error: Mutex::new(Some(error)),
            skip_callback: Mutex::new(false),
        }
    }
    fn silent() -> Self {
        Self {
            issue_error: Mutex::new(None),
            run_error: Mutex::new(None),
            skip_callback: Mutex::new(true),
        }
    }
}

impl SessionRunVerifier for FakeVerifier {
    fn issue(&self, principal: &str, scope: &EffectScope) -> Result<EffectEvidence, WeftonError> {
        if let Some(error) = self.issue_error.lock().expect("verifier lock").clone() {
            return Err(error);
        }
        Ok(EffectEvidence {
            decision_id: "decision".into(),
            principal: principal.into(),
            operation: "session.run".into(),
            scope: scope.clone(),
            authorization_revision: 1,
        })
    }

    fn with_verified_run(
        &self,
        _evidence: &EffectEvidence,
        _principal: &str,
        _scope: &EffectScope,
        effect: &mut dyn FnMut() -> Result<(), WeftonError>,
    ) -> Result<(), WeftonError> {
        if let Some(error) = self.run_error.lock().expect("verifier lock").clone() {
            return Err(error);
        }
        if *self.skip_callback.lock().expect("verifier lock") {
            return Ok(());
        }
        effect()
    }
}

fn service_with_verifier(
    state: Arc<dyn StatePorts>,
    guard: Arc<dyn wefton_state_ports::filesystem::LocalFolderGuard>,
    verifier: FakeVerifier,
) -> WeftonService {
    new_service(state, guard, d_options())
        .expect("default D is valid")
        .with_session_run_verifier(Arc::new(verifier))
}

fn unissued_evidence(operation: &str, scope: &EffectScope) -> EffectEvidence {
    EffectEvidence {
        decision_id: "unissued".into(),
        principal: "human:operator".into(),
        operation: operation.into(),
        scope: scope.clone(),
        authorization_revision: 1,
    }
}

#[test]
fn effect_injected_errors_keep_code_and_reason() {
    struct Row {
        name: &'static str,
        operation: &'static str,
        code: ErrorCode,
        reason: &'static str,
        lock_named: bool,
        run: Box<dyn FnOnce() -> WeftonError>,
    }
    let rows: Vec<Row> = vec![
        Row {
            name: "verifier issue storage error",
            operation: "session.run",
            code: ErrorCode::IoError,
            reason: "storage_unavailable",
            lock_named: false,
            run: Box::new(|| {
                let state = Arc::new(FakeStatePorts::new());
                let guard = Arc::new(FakeLocalFolderGuard::new(state.shared.clone()));
                let service = service_with_verifier(
                    state,
                    guard,
                    FakeVerifier::failing_issue(canned_error(
                        ErrorCode::IoError,
                        "storage_unavailable",
                    )),
                );
                service
                    .authorize_effect("agent:leader", "session.run", &operation_scope())
                    .unwrap_err()
            }),
        },
        Row {
            name: "verifier issue refusal",
            operation: "session.run",
            code: ErrorCode::Forbidden,
            reason: "grant_denied",
            lock_named: false,
            run: Box::new(|| {
                let state = Arc::new(FakeStatePorts::new());
                let guard = Arc::new(FakeLocalFolderGuard::new(state.shared.clone()));
                let service = service_with_verifier(
                    state,
                    guard,
                    FakeVerifier::failing_issue(canned_error(ErrorCode::Forbidden, "grant_denied")),
                );
                service
                    .authorize_effect("agent:leader", "session.run", &operation_scope())
                    .unwrap_err()
            }),
        },
        Row {
            name: "lock acquire timeout on authorize",
            operation: "session.run",
            code: ErrorCode::IoError,
            reason: "lock_timeout",
            lock_named: true,
            run: Box::new(|| {
                let state = Arc::new(FakeStatePorts::new());
                let shared = state.shared.clone();
                let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
                let service = mk_service(state, guard);
                shared_guard(&shared).lock_acquire_error =
                    Some(canned_error(ErrorCode::IoError, "lock_timeout"));
                service
                    .authorize_effect("human:operator", "session.run", &operation_scope())
                    .unwrap_err()
            }),
        },
        Row {
            name: "lock release failure on handoff",
            operation: "session.run",
            code: ErrorCode::IoError,
            reason: "lock_release_failed",
            lock_named: true,
            run: Box::new(|| {
                let state = Arc::new(FakeStatePorts::new());
                let shared = state.shared.clone();
                let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
                let service = mk_service(state, guard);
                shared_guard(&shared).lock_release_error =
                    Some(canned_error(ErrorCode::IoError, "lock_release_failed"));
                // The body runs, then the release error is reported with its
                // own code and reason instead of masking as unavailable.
                let evidence = unissued_evidence("session.run", &operation_scope());
                service
                    .with_effect(
                        &evidence,
                        "human:operator",
                        "session.run",
                        &operation_scope(),
                        &mut || Ok(()),
                    )
                    .unwrap_err()
            }),
        },
        Row {
            name: "lock acquire timeout on handoff",
            operation: "session.run",
            code: ErrorCode::IoError,
            reason: "lock_timeout",
            lock_named: true,
            run: Box::new(|| {
                let state = Arc::new(FakeStatePorts::new());
                let shared = state.shared.clone();
                let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
                let service = mk_service(state, guard);
                shared_guard(&shared).lock_acquire_error =
                    Some(canned_error(ErrorCode::IoError, "lock_timeout"));
                let evidence = unissued_evidence("session.run", &operation_scope());
                service
                    .with_effect(
                        &evidence,
                        "human:operator",
                        "session.run",
                        &operation_scope(),
                        &mut || Ok(()),
                    )
                    .unwrap_err()
            }),
        },
        Row {
            name: "owner storage error on authorize",
            operation: "session.run",
            code: ErrorCode::IoError,
            reason: "storage_unavailable",
            lock_named: false,
            run: Box::new(|| {
                let state = Arc::new(FakeStatePorts::new());
                let shared = state.shared.clone();
                let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
                let service = mk_service(state, guard);
                shared_guard(&shared).get_error =
                    Some(canned_error(ErrorCode::IoError, "storage_unavailable"));
                service
                    .authorize_effect("human:operator", "session.run", &operation_scope())
                    .unwrap_err()
            }),
        },
        Row {
            name: "owner storage error on worker_git authorize",
            operation: "worker_git.prepare",
            code: ErrorCode::IoError,
            reason: "storage_unavailable",
            lock_named: false,
            run: Box::new(|| {
                let state = Arc::new(FakeStatePorts::new());
                let shared = state.shared.clone();
                let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
                let service = mk_service(state, guard);
                shared_guard(&shared).get_error =
                    Some(canned_error(ErrorCode::IoError, "storage_unavailable"));
                service
                    .authorize_effect("human:tester", "worker_git.prepare", &worker_git_scope())
                    .unwrap_err()
            }),
        },
        Row {
            name: "lock acquire timeout on worker_git authorize",
            operation: "worker_git.prepare",
            code: ErrorCode::IoError,
            reason: "lock_timeout",
            lock_named: true,
            run: Box::new(|| {
                let state = Arc::new(FakeStatePorts::new());
                let shared = state.shared.clone();
                let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
                let service = mk_service(state, guard);
                shared_guard(&shared).lock_acquire_error =
                    Some(canned_error(ErrorCode::IoError, "lock_timeout"));
                service
                    .authorize_effect("human:tester", "worker_git.prepare", &worker_git_scope())
                    .unwrap_err()
            }),
        },
        Row {
            name: "busy database timeout is not attributed to the effect lock",
            operation: "session.run",
            code: ErrorCode::IoError,
            reason: "lock_timeout",
            lock_named: false,
            run: Box::new(|| {
                let state = Arc::new(FakeStatePorts::new());
                let shared = state.shared.clone();
                let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
                let service = mk_service(state, guard);
                // Same reason a busy store reports, but this failure comes
                // from the owner read inside the lock, not from the lock.
                shared_guard(&shared).get_error =
                    Some(canned_error(ErrorCode::IoError, "lock_timeout"));
                service
                    .authorize_effect("human:operator", "session.run", &operation_scope())
                    .unwrap_err()
            }),
        },
        Row {
            name: "verifier handoff error is not masked",
            operation: "session.run",
            code: ErrorCode::Conflict,
            reason: "version_mismatch",
            lock_named: false,
            run: Box::new(|| {
                let state = Arc::new(FakeStatePorts::new());
                let guard = Arc::new(FakeLocalFolderGuard::new(state.shared.clone()));
                let service = service_with_verifier(
                    state,
                    guard,
                    FakeVerifier::failing_run(canned_error(
                        ErrorCode::Conflict,
                        "version_mismatch",
                    )),
                );
                let evidence = unissued_evidence("session.run", &operation_scope());
                let mut calls = 0;
                let error = service
                    .with_effect(
                        &evidence,
                        "agent:leader",
                        "session.run",
                        &operation_scope(),
                        &mut || {
                            calls += 1;
                            Ok(())
                        },
                    )
                    .unwrap_err();
                assert_eq!(calls, 0, "refused handoff must not run the effect");
                error
            }),
        },
    ];
    for row in rows {
        let error = (row.run)();
        assert_eq!(error.code, row.code, "wrong code for {}", row.name);
        assert_eq!(
            detail_reason(&error),
            Some(row.reason),
            "wrong reason for {}",
            row.name
        );
        assert_eq!(
            detail_operation(&error),
            Some(row.operation),
            "operation not named for {}",
            row.name
        );
        assert!(
            error.message.contains(row.operation),
            "message does not name {} for {}: {}",
            row.operation,
            row.name,
            error.message
        );
        assert!(
            error.message.contains("效果授權"),
            "message has no zh-TW text for {}: {}",
            row.name,
            error.message
        );
        if row.lock_named {
            assert_eq!(
                detail_lock(&error),
                Some("effect-authorization"),
                "lock not named for {}",
                row.name
            );
        } else {
            assert_eq!(
                detail_lock(&error),
                None,
                "lock must not be attributed for {}",
                row.name
            );
        }
        assert_allowlisted(&error, row.name);
    }
}

#[test]
fn effect_principals_and_unknown_operations_still_refused() {
    let state = Arc::new(FakeStatePorts::new());
    let guard = Arc::new(FakeLocalFolderGuard::new(state.shared.clone()));
    let service = mk_service(state, guard);
    for operation in ["session.run", "worker_git.prepare", "no.such.operation"] {
        let error = service
            .authorize_effect("caller", operation, &operation_scope())
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden, "operation {operation}");
        assert_eq!(detail_reason(&error), Some("invalid_principal"));
        assert_eq!(detail_operation(&error), Some(operation));
        assert!(error.message.contains(operation));
        assert!(error.message.contains("效果授權"));
    }
    for operation in ["session.start", "no.such.operation"] {
        let error = service
            .authorize_effect("human:operator", operation, &operation_scope())
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden, "operation {operation}");
        assert_eq!(detail_reason(&error), Some("unknown_operation"));
        assert_eq!(detail_operation(&error), Some(operation));
    }
    let evidence = unissued_evidence("session.run", &operation_scope());
    let error = service
        .with_effect(
            &evidence,
            "caller",
            "session.run",
            &operation_scope(),
            &mut || Ok(()),
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(detail_reason(&error), Some("invalid_principal"));
}

#[test]
fn effect_unactivated_owner_still_unavailable_not_masked() {
    let state = Arc::new(FakeStatePorts::new());
    let guard = Arc::new(FakeLocalFolderGuard::new(state.shared.clone()));
    let service = mk_service(state, guard);
    let error = service
        .authorize_effect("human:operator", "session.run", &operation_scope())
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(detail_reason(&error), Some("authorization_unavailable"));
    assert_eq!(error.message, unavailable_message("session.run"));
    assert_eq!(detail_operation(&error), Some("session.run"));

    let error = service
        .authorize_effect("human:tester", "worker_git.prepare", &worker_git_scope())
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(detail_reason(&error), Some("authorization_unavailable"));
    assert_eq!(error.message, unavailable_message("worker_git.prepare"));
}

#[test]
fn effect_resolve_refusals_keep_reason_and_name_operation() {
    let state = Arc::new(FakeStatePorts::new());
    let shared = state.shared.clone();
    let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
    let service = mk_service(state, guard);
    seed_session_run(&shared);
    let scope = EffectScope {
        project_id: Some(P.into()),
        task_id: None,
        workspace_root: None,
        workspace_identity: None,
        resource: Some("worker".into()),
        runtime_id: Some("runtime.test".into()),
        plugin_id: None,
        run_id: Some("run1".into()),
    };
    // Worker has no grant in the empty roleGrants: refused, not unavailable.
    let error = service
        .authorize_effect("agent:worker", "session.run", &scope)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(detail_reason(&error), Some("grant_denied"));
    assert_eq!(detail_operation(&error), Some("session.run"));
    assert!(error.message.contains("session.run"));
    assert!(error.message.contains("效果授權"));
    // Wrong runtime: scope mismatch.
    let mut wrong_runtime = scope.clone();
    wrong_runtime.runtime_id = Some("runtime.other".into());
    let error = service
        .authorize_effect("agent:worker", "session.run", &wrong_runtime)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(detail_reason(&error), Some("scope_mismatch"));
    // Retired caller.
    {
        let mut g = shared_guard(&shared);
        g.collections
            .get_mut("agents")
            .expect("agents")
            .get_mut("worker")
            .expect("worker")
            .fields
            .insert("status".into(), JsonValue::String("RETIRED".into()));
    }
    let error = service
        .authorize_effect("agent:worker", "session.run", &scope)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(detail_reason(&error), Some("agent_retired"));
}

#[test]
fn effect_resolved_session_run_without_verifier_stays_unavailable() {
    // Resolve succeeds (leader grant present) but there is no issuance path
    // without a verifier: still refused as genuinely unavailable.
    let state = Arc::new(FakeStatePorts::new());
    let shared = state.shared.clone();
    let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
    let service = mk_service(state, guard);
    seed_session_run(&shared);
    {
        let mut g = shared_guard(&shared);
        g.collections
            .get_mut("effect-authorization")
            .expect("auth")
            .get_mut("current")
            .expect("current")
            .fields
            .insert(
                "roleGrants".into(),
                JsonValue::Object(
                    [(
                        "leader".into(),
                        JsonValue::Array(vec![JsonValue::String("session.run".into())]),
                    )]
                    .into_iter()
                    .collect(),
                ),
            );
    }
    let scope = EffectScope {
        project_id: Some(P.into()),
        task_id: None,
        workspace_root: None,
        workspace_identity: None,
        resource: Some("leader".into()),
        runtime_id: Some("runtime.test".into()),
        plugin_id: None,
        run_id: Some("run1".into()),
    };
    let error = service
        .authorize_effect("agent:leader", "session.run", &scope)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(detail_reason(&error), Some("authorization_unavailable"));
    assert_eq!(error.message, unavailable_message("session.run"));
    assert_eq!(detail_operation(&error), Some("session.run"));
}

#[test]
fn effect_unknown_evidence_still_refused_without_running() {
    let state = Arc::new(FakeStatePorts::new());
    let guard = Arc::new(FakeLocalFolderGuard::new(state.shared.clone()));
    let service = mk_service(state, guard);
    let evidence = unissued_evidence("session.run", &operation_scope());
    let mut calls = 0;
    let error = service
        .with_effect(
            &evidence,
            "human:operator",
            "session.run",
            &operation_scope(),
            &mut || {
                calls += 1;
                Ok(())
            },
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(detail_reason(&error), Some("evidence_unknown"));
    assert_eq!(detail_operation(&error), Some("session.run"));
    assert_eq!(calls, 0);
}

#[test]
fn effect_worker_git_grant_denied_and_revision_change_still_refused() {
    let state = Arc::new(FakeStatePorts::new());
    let shared = state.shared.clone();
    let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
    let service = mk_service(state, guard);
    seed_worker_git(&shared);
    let scope = worker_git_scope();
    // Worker role is not the leader: grant denied, still refused.
    let error = service
        .authorize_effect("agent:worker", "worker_git.prepare", &scope)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(detail_reason(&error), Some("grant_denied"));
    assert_eq!(detail_operation(&error), Some("worker_git.prepare"));

    let evidence = service
        .authorize_effect("human:tester", "worker_git.prepare", &scope)
        .expect("human tester may prepare");
    // Tampered scope: mismatch refuses without running.
    let mut tampered = scope.clone();
    tampered.resource = Some("other".into());
    let mut calls = 0;
    let error = service
        .with_effect(
            &evidence,
            "human:tester",
            "worker_git.prepare",
            &tampered,
            &mut || {
                calls += 1;
                Ok(())
            },
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(detail_reason(&error), Some("scope_mismatch"));
    assert_eq!(calls, 0);
    // The tampered handoff consumed the issued evidence, so issue again,
    // then move the revision: refused without running.
    let evidence = service
        .authorize_effect("human:tester", "worker_git.prepare", &scope)
        .expect("human tester may prepare again");
    {
        let mut g = shared_guard(&shared);
        g.collections
            .get_mut("effect-authorization")
            .expect("auth")
            .get_mut("current")
            .expect("current")
            .fields
            .insert(
                "authorizationRevision".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(8)),
            );
    }
    let mut calls = 0;
    let error = service
        .with_effect(
            &evidence,
            "human:tester",
            "worker_git.prepare",
            &scope,
            &mut || {
                calls += 1;
                Ok(())
            },
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(
        detail_reason(&error),
        Some("authorization_revision_changed")
    );
    assert_eq!(calls, 0);
}

#[test]
fn effect_verifier_handoff_refusal_and_silent_verifier() {
    let state = Arc::new(FakeStatePorts::new());
    let guard = Arc::new(FakeLocalFolderGuard::new(state.shared.clone()));
    let service = service_with_verifier(
        state,
        guard,
        FakeVerifier::failing_run(canned_error(ErrorCode::Forbidden, "grant_denied")),
    );
    let evidence = unissued_evidence("session.run", &operation_scope());
    let mut calls = 0;
    let error = service
        .with_effect(
            &evidence,
            "agent:leader",
            "session.run",
            &operation_scope(),
            &mut || {
                calls += 1;
                Ok(())
            },
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(detail_reason(&error), Some("grant_denied"));
    assert_eq!(detail_operation(&error), Some("session.run"));
    assert_eq!(calls, 0);

    // A verifier that succeeds without running the effect leaves nothing
    // authorized: genuinely unavailable, effect not run.
    let state = Arc::new(FakeStatePorts::new());
    let guard = Arc::new(FakeLocalFolderGuard::new(state.shared.clone()));
    let service = service_with_verifier(state, guard, FakeVerifier::silent());
    let mut calls = 0;
    let error = service
        .with_effect(
            &evidence,
            "agent:leader",
            "session.run",
            &operation_scope(),
            &mut || {
                calls += 1;
                Ok(())
            },
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(detail_reason(&error), Some("authorization_unavailable"));
    assert_eq!(error.message, unavailable_message("session.run"));
    assert_eq!(calls, 0);
}

#[test]
fn effect_native_writer_stays_unavailable() {
    let state = Arc::new(FakeStatePorts::new());
    let guard = Arc::new(FakeLocalFolderGuard::new(state.shared.clone()));
    let service = mk_service(state, guard);
    let evidence = unissued_evidence("session.run", &operation_scope());
    let mut spawn =
        || -> Result<_, WeftonError> { panic!("native writer must not spawn when unavailable") };
    let error = service
        .with_native_writer(
            &evidence,
            "human:operator",
            &operation_scope(),
            &[],
            &mut spawn,
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(detail_reason(&error), Some("authorization_unavailable"));
    assert_eq!(error.message, unavailable_message("session.run"));
    assert_eq!(detail_operation(&error), Some("session.run"));
}

struct LeakingVerifier;

impl SessionRunVerifier for LeakingVerifier {
    fn issue(&self, principal: &str, scope: &EffectScope) -> Result<EffectEvidence, WeftonError> {
        let _ = (principal, scope);
        Err(WeftonError {
            code: ErrorCode::Forbidden,
            message: "upstream refusal with canary unregistered-canary-7349".into(),
            details: [
                ("operation".into(), JsonValue::String("session.run".into())),
                (
                    "lease_token".into(),
                    JsonValue::String("unregistered-canary-7349".into()),
                ),
                ("reason".into(), JsonValue::String("grant_denied".into())),
            ]
            .into(),
        })
    }

    fn with_verified_run(
        &self,
        _evidence: &EffectEvidence,
        _principal: &str,
        _scope: &EffectScope,
        _effect: &mut dyn FnMut() -> Result<(), WeftonError>,
    ) -> Result<(), WeftonError> {
        self.issue(_principal, _scope).map(|_| ())
    }
}

#[test]
fn verifier_secret_details_never_reach_the_caller() {
    for via_handoff in [false, true] {
        let state = Arc::new(FakeStatePorts::new());
        let guard = Arc::new(FakeLocalFolderGuard::new(state.shared.clone()));
        let service = new_service(state, guard, d_options())
            .expect("default D is valid")
            .with_session_run_verifier(Arc::new(LeakingVerifier));
        let evidence = unissued_evidence("session.run", &operation_scope());
        let mut calls = 0;
        let error = if via_handoff {
            service
                .with_effect(
                    &evidence,
                    "agent:leader",
                    "session.run",
                    &operation_scope(),
                    &mut || {
                        calls += 1;
                        Ok(())
                    },
                )
                .unwrap_err()
        } else {
            service
                .authorize_effect("agent:leader", "session.run", &operation_scope())
                .unwrap_err()
        };
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(detail_reason(&error), Some("grant_denied"));
        assert_eq!(detail_operation(&error), Some("session.run"));
        assert!(
            !error.details.values().any(|value| match value {
                JsonValue::String(text) => text.contains("canary"),
                _ => false,
            }),
            "secret detail leaked: {:?}",
            error.details
        );
        assert!(
            !error.message.contains("canary"),
            "secret reached the message: {}",
            error.message
        );
        assert_allowlisted(&error, "leaking verifier");
        assert_eq!(calls, 0);
    }
}

#[test]
fn effect_callback_errors_reach_the_caller_unwrapped() {
    let failure = || {
        let mut details = BTreeMap::new();
        details.insert("reason".into(), JsonValue::String("effect_blew_up".into()));
        wefton_error(
            ErrorCode::Conflict,
            "the effect itself failed",
            &details,
            &registry(),
        )
    };
    // Verifier handoff: the effect runs and its error passes through as is.
    let state = Arc::new(FakeStatePorts::new());
    let guard = Arc::new(FakeLocalFolderGuard::new(state.shared.clone()));
    let service = service_with_verifier(state, guard, FakeVerifier::passing());
    let evidence = unissued_evidence("session.run", &operation_scope());
    let expected = failure();
    let error = service
        .with_effect(
            &evidence,
            "agent:leader",
            "session.run",
            &operation_scope(),
            &mut || Err(expected.clone()),
        )
        .unwrap_err();
    assert_eq!(error, expected);

    // Worker-git handoff: same guarantee under the effect lock.
    let state = Arc::new(FakeStatePorts::new());
    let shared = state.shared.clone();
    let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
    let service = mk_service(state, guard);
    seed_session_run(&shared);
    let scope = worker_git_scope();
    let evidence = service
        .authorize_effect("human:tester", "worker_git.prepare", &scope)
        .expect("human tester may prepare");
    let expected = failure();
    let error = service
        .with_effect(
            &evidence,
            "human:tester",
            "worker_git.prepare",
            &scope,
            &mut || Err(expected.clone()),
        )
        .unwrap_err();
    assert_eq!(error, expected);
}

#[test]
fn worker_git_handoff_storage_failure_keeps_its_reason() {
    let state = Arc::new(FakeStatePorts::new());
    let shared = state.shared.clone();
    let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
    let service = mk_service(state, guard);
    seed_session_run(&shared);
    let scope = worker_git_scope();
    let evidence = service
        .authorize_effect("human:tester", "worker_git.prepare", &scope)
        .expect("human tester may prepare");
    shared_guard(&shared).get_error = Some(canned_error(ErrorCode::IoError, "storage_unavailable"));
    let mut calls = 0;
    let error = service
        .with_effect(
            &evidence,
            "human:tester",
            "worker_git.prepare",
            &scope,
            &mut || {
                calls += 1;
                Ok(())
            },
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(detail_reason(&error), Some("storage_unavailable"));
    assert_eq!(detail_operation(&error), Some("worker_git.prepare"));
    assert!(error.message.contains("worker_git.prepare"));
    assert!(error.message.contains("效果授權"));
    assert_allowlisted(&error, "worker_git handoff storage failure");
    assert_eq!(calls, 0);
}

#[test]
fn effect_path_order_violation_names_the_operation() {
    let state = Arc::new(FakeStatePorts::new());
    let guard = Arc::new(FakeLocalFolderGuard::new(state.shared.clone()));
    let service = mk_service(state, guard);
    let _project = wefton_state_ports::store::authority_reentry::enter_project();
    let error = service
        .authorize_effect("human:operator", "session.run", &operation_scope())
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(detail_reason(&error), Some("lock_order_violation"));
    assert_eq!(detail_operation(&error), Some("session.run"));
    assert_eq!(detail_lock(&error), Some("effect-authorization"));
}
