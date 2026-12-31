use super::validate_host_request;
use wefton_feature_ports::sessions::{SessionHostOutcome, SessionHostRequest};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub(in crate::session_command) fn request() -> SessionHostRequest {
    SessionHostRequest {
        agent: "agent".into(),
        project: Some("project".into()),
        write: false,
        actor: Some("human:operator".into()),
        model: None,
        effort: None,
        poll_ms: None,
        max_hops: None,
        idle_exit_ms: None,
        instructions: None,
        no_instructions: false,
        once: true,
        fresh: false,
        context: None,
        ignore_quota: false,
        operation_budget_ms: None,
        run_id: None,
        data_dir: None,
    }
}

struct UnavailableLifecycleClock;
impl wefton_feature_ports::lifecycle_events::LifecycleClocks for UnavailableLifecycleClock {
    fn start_clock(
        &self,
        _: &str,
        _: &wefton_contracts::platform_records::PlatformScope,
        _: u64,
        _: &str,
        _: u64,
    ) -> Result<wefton_contracts::platform_policy_records::OperationClock, WeftonError> {
        Err(super::turn_context_error(
            ErrorCode::Unsupported,
            "clock_owner_unavailable",
        ))
    }
    fn clock(
        &self,
        _: &str,
    ) -> Result<wefton_contracts::platform_policy_records::OperationClock, WeftonError> {
        panic!("clock owner is not called during this step")
    }
    fn reconcile_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        panic!("clock owner is not called during this step")
    }
}
pub(in crate::session_command) struct ClockOwner {
    pub(in crate::session_command) initial:
        wefton_contracts::platform_policy_records::OperationClock,
    pub(in crate::session_command) calls: std::sync::atomic::AtomicUsize,
    pub(in crate::session_command) budget: std::sync::atomic::AtomicU64,
    pub(in crate::session_command) refuse: bool,
}
impl wefton_feature_ports::lifecycle_events::LifecycleClocks for ClockOwner {
    fn start_clock(
        &self,
        _: &str,
        _: &wefton_contracts::platform_records::PlatformScope,
        _: u64,
        _: &str,
        budget: u64,
    ) -> Result<wefton_contracts::platform_policy_records::OperationClock, WeftonError> {
        self.budget
            .store(budget, std::sync::atomic::Ordering::SeqCst);
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.refuse {
            return Err(super::turn_context_error(
                ErrorCode::Unsupported,
                "fake_clock_refusal",
            ));
        }
        Ok(self.initial.clone())
    }
    fn clock(
        &self,
        _: &str,
    ) -> Result<wefton_contracts::platform_policy_records::OperationClock, WeftonError> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut current = self.initial.clone();
        current.remaining_ms -= 1;
        Ok(current)
    }
    fn reconcile_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        panic!("unexpected reconciliation")
    }
}
#[test]
fn host_clock_starts_then_reads_original_owner_clock() {
    let initial = super::turn_context::tests::clock();
    let owner = ClockOwner {
        initial: initial.clone(),
        calls: std::sync::atomic::AtomicUsize::new(0),
        budget: std::sync::atomic::AtomicU64::new(0),
        refuse: false,
    };
    let input = || super::HostClockStart {
        scope: &initial.scope,
        owner_epoch: initial.owner_epoch,
        phase: &initial.phase,
        budget_ms: initial.remaining_ms,
    };
    let actual = super::host_operation_clock(&owner, &initial.operation_id, input()).unwrap();
    assert_eq!(actual.remaining_ms, initial.remaining_ms - 1);
    assert_eq!(actual.clock_evidence, initial.clock_evidence);
    assert_eq!(owner.calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    let refusing = ClockOwner {
        initial: initial.clone(),
        calls: std::sync::atomic::AtomicUsize::new(0),
        budget: std::sync::atomic::AtomicU64::new(0),
        refuse: true,
    };
    let failure =
        super::host_operation_clock(&refusing, &initial.operation_id, input()).unwrap_err();
    assert_eq!(failure.code, ErrorCode::Unsupported);
    assert_eq!(
        failure.details.get("reason"),
        Some(&JsonValue::String("fake_clock_refusal".into()))
    );
    assert_eq!(refusing.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    let mut unconfirmed = initial.clone();
    unconfirmed.clock_evidence = wefton_contracts::platform_records::ClockEvidence::Unconfirmed;
    let malformed = ClockOwner {
        initial: unconfirmed,
        calls: std::sync::atomic::AtomicUsize::new(0),
        budget: std::sync::atomic::AtomicU64::new(0),
        refuse: false,
    };
    let failure =
        super::host_operation_clock(&malformed, &initial.operation_id, input()).unwrap_err();
    assert_eq!(failure.code, ErrorCode::IntegrityFailure);
    assert_eq!(malformed.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
}
#[test]
fn resolved_project_budget_reaches_clock_owner() {
    use wefton_foundation::core_error::JsonNumber;
    let cases = [
        (
            JsonValue::Object(
                [(
                    "timeouts".into(),
                    JsonValue::Object(
                        [(
                            "totalMs".into(),
                            JsonValue::Number(JsonNumber::Unsigned(9_000)),
                        )]
                        .into_iter()
                        .collect(),
                    ),
                )]
                .into_iter()
                .collect(),
            ),
            9_000,
        ),
        (
            JsonValue::Object(Default::default()),
            super::host_budget::DEFAULT_OPERATION_BUDGET_MS,
        ),
    ];
    for (limits, expected) in cases {
        let budget = super::host_budget::resolve(&limits).unwrap();
        let mut clock = super::turn_context::tests::clock();
        clock.remaining_ms = budget;
        let owner = ClockOwner {
            initial: clock.clone(),
            calls: std::sync::atomic::AtomicUsize::new(0),
            budget: std::sync::atomic::AtomicU64::new(0),
            refuse: false,
        };
        super::host_operation_clock(
            &owner,
            &clock.operation_id,
            super::HostClockStart {
                scope: &clock.scope,
                owner_epoch: clock.owner_epoch,
                phase: &clock.phase,
                budget_ms: budget,
            },
        )
        .unwrap();
        assert_eq!(
            owner.budget.load(std::sync::atomic::Ordering::SeqCst),
            expected
        );
    }
}
#[test]
fn clock_owner_refusal_precedes_message_routing() {
    let request = request();
    let initial = super::turn_context::tests::clock();
    let owner = ClockOwner {
        initial: initial.clone(),
        calls: std::sync::atomic::AtomicUsize::new(0),
        budget: std::sync::atomic::AtomicU64::new(0),
        refuse: true,
    };
    let routed = std::cell::Cell::new(false);
    let result = super::run_host_until_launch::<SessionHostOutcome, Option<String>>(
        &request,
        || {
            Ok(super::host_resolution::HostIdentity {
                project_id: "project".into(),
                agent_id: "agent".into(),
                runtime_plugin_id: "runtime".into(),
            })
        },
        |actor, action, scope| {
            Ok(wefton_feature_ports::intake::EffectEvidence {
                decision_id: "decision".into(),
                principal: actor.into(),
                operation: action.into(),
                scope: scope.clone(),
                authorization_revision: 1,
            })
        },
        |_| Ok(None),
        |_, _, _, _| {
            super::host_operation_clock(
                &owner,
                &initial.operation_id,
                super::HostClockStart {
                    scope: &initial.scope,
                    owner_epoch: initial.owner_epoch,
                    phase: &initial.phase,
                    budget_ms: initial.remaining_ms,
                },
            )?;
            routed.set(true);
            Ok(wefton_feature_ports::sessions::SessionHostOutcome::default())
        },
    )
    .unwrap_err();
    assert_eq!(result.code, ErrorCode::Unsupported);
    assert_eq!(
        result.details.get("reason"),
        Some(&JsonValue::String("fake_clock_refusal".into()))
    );
    assert!(!routed.get());
}
#[test]
fn host_clock_refusal_follows_identity_resolution() {
    let value = request();
    let called = std::cell::Cell::new(0);
    let prepared = std::cell::Cell::new(0);
    let result = super::run_host_until_launch::<SessionHostOutcome, Option<String>>(
        &value,
        || {
            called.set(called.get() + 1);
            Ok(super::host_resolution::HostIdentity {
                project_id: "project".into(),
                agent_id: "agent".into(),
                runtime_plugin_id: "runtime".into(),
            })
        },
        |actor, action, scope| {
            Ok(wefton_feature_ports::intake::EffectEvidence {
                decision_id: "decision".into(),
                principal: actor.into(),
                operation: action.into(),
                scope: scope.clone(),
                authorization_revision: 1,
            })
        },
        |_| {
            prepared.set(prepared.get() + 1);
            Ok(None)
        },
        |_, _, _, _| {
            let initial = super::turn_context::tests::clock();
            super::host_operation_clock(
                &UnavailableLifecycleClock,
                "operation",
                super::HostClockStart {
                    scope: &initial.scope,
                    owner_epoch: 1,
                    phase: "turn",
                    budget_ms: initial.remaining_ms,
                },
            )?;
            Ok(wefton_feature_ports::sessions::SessionHostOutcome::default())
        },
    );
    let error = result.unwrap_err();
    assert_eq!(called.get(), 1);
    assert_eq!(prepared.get(), 1);
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(
        error.message,
        "Turn context is unavailable / 回合情境無法使用"
    );
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("clock_owner_unavailable".into()))
    );
}

#[test]
fn host_entry_surfaces_authority_refusal_before_preparation() {
    let request = request();
    let error = super::run_host_until_launch::<SessionHostOutcome, Option<String>>(
        &request,
        || {
            Ok(super::host_resolution::HostIdentity {
                project_id: "project".into(),
                agent_id: "agent".into(),
                runtime_plugin_id: "runtime".into(),
            })
        },
        |_, _, scope| {
            assert!(scope.run_id.as_deref().is_some_and(|run| !run.is_empty()));
            Err(wefton_foundation::core_error::WeftonError {
                code: ErrorCode::Forbidden,
                message: "effect authorization is not implemented yet".into(),
                details: [(
                    "reason".into(),
                    JsonValue::String("authorization_unavailable".into()),
                )]
                .into_iter()
                .collect(),
            })
        },
        |_| panic!("refusal must precede preparation"),
        |_, _, _, _| panic!("refusal must precede continuation"),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(error.message, "effect authorization is not implemented yet");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("authorization_unavailable".into()))
    );
}
#[test]
fn host_entry_propagates_preparation_refusal_after_authorization() {
    let request = request();
    let error = super::run_host_until_launch::<SessionHostOutcome, Option<String>>(
        &request,
        || {
            Ok(super::host_resolution::HostIdentity {
                project_id: "project".into(),
                agent_id: "agent".into(),
                runtime_plugin_id: "runtime".into(),
            })
        },
        |actor, action, scope| {
            Ok(wefton_feature_ports::intake::EffectEvidence {
                decision_id: "decision".into(),
                principal: actor.into(),
                operation: action.into(),
                scope: scope.clone(),
                authorization_revision: 1,
            })
        },
        |_| {
            Err(super::turn_context_error(
                ErrorCode::Unsupported,
                "runtime_preparation_refused",
            ))
        },
        |_, _, _, _| panic!("refusal must precede continuation"),
    )
    .unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("runtime_preparation_refused".into()))
    );
}
#[test]
fn session_run_scope_uses_resolved_identity() {
    let identity = super::host_resolution::HostIdentity {
        project_id: "p".into(),
        agent_id: "a".into(),
        runtime_plugin_id: "r".into(),
    };
    let scope = super::session_run_scope(&identity, "run1");
    assert_eq!(scope.project_id.as_deref(), Some("p"));
    assert_eq!(scope.resource.as_deref(), Some("a"));
    assert_eq!(scope.runtime_id.as_deref(), Some("r"));
    assert_eq!(scope.task_id, None);
    assert_eq!(scope.workspace_root, None);
    assert_eq!(scope.workspace_identity, None);
    assert_eq!(scope.plugin_id, None);
    assert_eq!(scope.run_id.as_deref(), Some("run1"));
    assert_eq!(wefton_policy_rules::rbac::SESSION_RUN_ACTION, "session.run");
}

#[test]
fn context_agent_mismatch_has_structured_expected_identity() {
    let context = super::run_context::RunContext {
        project_id: "project".into(),
        agent_id: "agent".into(),
        runtime_plugin_id: "runtime".into(),
        actor: "human:operator".into(),
        model: None,
        ignore_quota: false,
    };
    let agent = |runtime: &str| {
        JsonValue::Object(
            [
                ("id".into(), JsonValue::String("agent".into())),
                ("projectId".into(), JsonValue::String("project".into())),
                ("runtimePluginId".into(), JsonValue::String(runtime.into())),
            ]
            .into_iter()
            .collect(),
        )
    };
    assert_eq!(
        super::verify_context_agent(&context, &agent("runtime")),
        Ok(())
    );
    let error = super::verify_context_agent(&context, &agent("foreign")).unwrap_err();
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("session_agent_identity_mismatch".into()))
    );
    assert_eq!(
        error.details.get("agentId"),
        Some(&JsonValue::String("agent".into()))
    );
    assert_eq!(
        error.details.get("projectId"),
        Some(&JsonValue::String("project".into()))
    );
    assert!(!format!("{error:?}").contains("foreign"));
}

#[test]
fn rejects_invalid_host_inputs_before_effects() {
    let mut value = request();
    assert_eq!(validate_host_request(&value), Ok(()));
    value.agent.clear();
    let error = validate_host_request(&value).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("missing_agent".into()))
    );
    value = request();
    value.actor = Some("invalid".into());
    let error = validate_host_request(&value).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("actor_invalid".into()))
    );
    value = request();
    value.instructions = Some("instructions".into());
    value.no_instructions = true;
    let error = validate_host_request(&value).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("instructions_flags_conflict".into()))
    );
}
