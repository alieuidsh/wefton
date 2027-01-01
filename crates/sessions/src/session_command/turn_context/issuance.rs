use super::*;
use crate::session_command::turn_invocation::TurnInvocation;
use crate::turn_admission::{AdmittedTurn, TurnAdmissionKey};

fn snapshot(
    store: &dyn StorePort,
    invocation: &TurnInvocation,
    admission: &TurnAdmissionKey,
) -> Result<TurnContextRecord, WeftonError> {
    let context = load_existing(
        store,
        &admission.project_id,
        &invocation.session,
        &invocation.turn,
        &invocation.message,
        &invocation.prompt_members,
    )?
    .ok_or_else(|| err(ErrorCode::Unsupported, "attempt"))?;
    if !identity_matches(&invocation.work, &context)
        || invocation.work.attempt_id != context.work_attempt_id
        || invocation.attempt != context.attempt
        || invocation.operation_clock != context.operation_clock
        || invocation.cancel_revision != context.cancel_revision
    {
        return Err(conflict("turn_invocation_stale"));
    }
    if admission.project_id != context.project_id
        || admission.agent_id != context.agent_id
        || admission.runtime_plugin_id != context.runtime
        || admission.attempt != context.attempt
        || admission.model != context.pinned_model
        || admission.ignore_quota != context.ignore_quota
        || admission.actor.is_empty()
    {
        return Err(conflict("turn_admission_key_mismatch"));
    }
    Ok(context)
}

pub(in crate::session_command) fn validate(
    store: &dyn StorePort,
    invocation: &TurnInvocation,
    admission: &TurnAdmissionKey,
    admitted: Option<&AdmittedTurn>,
) -> Result<(), WeftonError> {
    let context = snapshot(store, invocation, admission)?;
    if let Some(admitted) = admitted {
        admission_binding::validate_binding(
            &context,
            &invocation.work,
            &admission_binding::Invocation {
                session: &invocation.session,
                turn: &invocation.turn,
                message: &invocation.message,
                prompt: &invocation.prompt_members,
            },
            admission,
            admitted,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turn_admission::AdmittedTurn;
    use std::sync::atomic::AtomicU8;
    use std::time::{Duration, UNIX_EPOCH};
    use wefton_feature_ports::usage::TurnReservationRequest;

    struct Guard;
    impl crate::turn_dispatch::SendClaimGuard for Guard {
        fn claim(&self, _: &AtomicU8) -> Result<bool, WeftonError> {
            panic!("validation must not claim")
        }
    }
    #[test]
    fn persisted_invocation_and_admission_are_checked_without_claiming() {
        let store = super::super::tests::FakeStore::default();
        let context = super::super::validate(super::super::tests::input()).unwrap();
        let row = InsertRecord {
            id: super::super::key("p1", "s1", "t1"),
            fields: super::super::fields(&context),
        };
        store.insert(COLLECTION, &row).unwrap();
        let mut invocation = TurnInvocation {
            session: "s1".into(),
            turn: "t1".into(),
            message: "m1".into(),
            prompt_members: vec!["m1".into(), "m2".into()],
            work: super::super::tests::work("w1", None),
            launch_mode: wefton_execution_ports::transport::RuntimeWriteAccess::Read,
            attempt: 1,
            operation_clock: context.operation_clock.clone(),
            cancel_revision: 7,
            guard: Box::new(Guard),
        };
        let key = TurnAdmissionKey {
            project_id: "p1".into(),
            runtime_plugin_id: "runtime.r".into(),
            agent_id: "a1".into(),
            actor: "agent:a1".into(),
            model: None,
            attempt: 1,
            ignore_quota: false,
        };
        let reservation = TurnReservationRequest {
            project_id: "p1".into(),
            runtime_plugin_id: "runtime.r".into(),
            agent_id: "a1".into(),
            message_id: "m1".into(),
            attempt: 1,
            now: UNIX_EPOCH + Duration::from_secs(1_794_873_600),
        };
        let admitted = AdmittedTurn::fixture(reservation.clone(), "r1", &key);
        validate(&store, &invocation, &key, Some(&admitted)).unwrap();
        invocation.cancel_revision = 8;
        assert_eq!(
            validate(&store, &invocation, &key, None)
                .unwrap_err()
                .details
                .get("reason"),
            Some(&s("turn_invocation_stale"))
        );
        invocation.cancel_revision = 7;
        invocation.prompt_members.reverse();
        assert_eq!(
            validate(&store, &invocation, &key, None)
                .unwrap_err()
                .details
                .get("reason"),
            Some(&s("turn_context_prompt_message_ids_unavailable"))
        );
        invocation.prompt_members.reverse();
        let mut wrong = key.clone();
        wrong.model = Some("different".into());
        assert_eq!(
            validate(&store, &invocation, &wrong, None)
                .unwrap_err()
                .details
                .get("reason"),
            Some(&s("turn_admission_key_mismatch"))
        );
        let mut wrong_reservation = reservation;
        wrong_reservation.message_id = "other".into();
        let admitted = AdmittedTurn::fixture(wrong_reservation, "r1", &key);
        assert_eq!(
            validate(&store, &invocation, &key, Some(&admitted))
                .unwrap_err()
                .details
                .get("reason"),
            Some(&s("turn_effect_reservation_mismatch"))
        );
        assert_eq!(store.0.lock().unwrap().len(), 1);
    }
    struct UsageOwner {
        id: &'static str,
        invalid_scope: bool,
        calls: std::sync::atomic::AtomicUsize,
    }
    #[rustfmt::skip]
    impl wefton_feature_ports::usage::UsageService for UsageOwner {
        fn notice_body(&self, _: &wefton_contracts::usage_outcome_records::UsageNoticeCandidate) -> Result<wefton_feature_ports::usage::NoticeBody, WeftonError> { panic!("unexpected") }
        fn check(&self, _: &wefton_contracts::usage_check_records::CheckRequest, _: std::time::SystemTime) -> Result<wefton_contracts::usage_check_records::UsageCheckResult, WeftonError> { panic!("unexpected") }
        fn collect_for_verification(&self, _: &[String], _: &wefton_contracts::usage_records::UsageLaunchContext) -> Result<wefton_feature_ports::usage::VerificationUsageResult, WeftonError> { panic!("unexpected") }
        fn quota_before_turn(&self, _: &str, _: &str, _pool: &wefton_contracts::model_ids::SeatPool, _: bool, _: std::time::SystemTime) -> Result<Option<wefton_feature_ports::usage::QuotaHold>, WeftonError> { panic!("unexpected") }
        fn budget_status(&self, _: &str, _: &str) -> Result<wefton_foundation::core_error::JsonValue, WeftonError> { panic!("unexpected") }
        fn usage_status(&self, _: &str, _: &str) -> Result<wefton_foundation::core_error::JsonValue, WeftonError> { panic!("unexpected") }
        fn admit_turn(&self, request: &TurnReservationRequest, actor: &str, _pool: &wefton_contracts::model_ids::SeatPool, ignore: bool, token: &wefton_feature_ports::usage::AdmissionToken, _lock: &wefton_state_ports::store::project_lock::ProjectLock) -> Result<wefton_feature_ports::usage::PreTurnAdmission, WeftonError> {
            assert!(token.matches(&request.project_id, actor));
            assert_eq!(token.work().attempt_id, "w1");
            assert_eq!((request.project_id.as_str(), request.message_id.as_str(), request.attempt, actor, _pool.model(), ignore), ("p1", "m1", 1, "agent:a1", None, false));
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if self.id == "held" {
                use wefton_feature_ports::usage::{PreTurnAdmission, QuotaHold, QuotaHoldSource};
                return Ok(PreTurnAdmission::QuotaHeld(QuotaHold {
                    limits: vec![], runtime: "runtime.r".into(), pool: "daily".into(),
                    quota_group: wefton_contracts::usage_records::QuotaGroup { pool: "daily".into(), model_scope: None },
                    window: "day".into(), exhausted: true, resets_at: None,
                    hint: "daily quota reached".into(), source: QuotaHoldSource::Reading,
                }));
            }
            Ok(wefton_feature_ports::usage::PreTurnAdmission::Budget(wefton_feature_ports::usage::TurnReservation { ok: true, reservation_id: Some(self.id.into()), used: 1, max: None, window_start: None, window_ends: None, scope: self.invalid_scope.then_some(wefton_feature_ports::usage::BudgetScope::Runtime) }))
        }
        fn refund_start_failure(&self, _: &TurnReservationRequest, _: &str) -> Result<bool, WeftonError> { panic!("unexpected") }
    }
    struct Effects {
        deny: bool,
    }
    #[rustfmt::skip]
    impl wefton_feature_ports::intake::EffectAuthorization for Effects {
        fn authorize_effect(&self, actor: &str, operation: &str, scope: &wefton_feature_ports::intake::EffectScope) -> Result<wefton_feature_ports::intake::EffectEvidence, WeftonError> {
            if self.deny { return Err(conflict("test_authority_denied")); }
            Ok(wefton_feature_ports::intake::EffectEvidence { decision_id: "decision".into(), principal: actor.into(), operation: operation.into(), scope: scope.clone(), authorization_revision: 1 })
        }
        fn with_effect(&self, _: &wefton_feature_ports::intake::EffectEvidence, _: &str, _: &str, _: &wefton_feature_ports::intake::EffectScope, effect: &mut dyn FnMut() -> Result<(), WeftonError>) -> Result<(), WeftonError> { effect() }
        fn with_native_writer(&self, _: &wefton_feature_ports::intake::EffectEvidence, _: &str, _: &wefton_feature_ports::intake::EffectScope, _: &[wefton_feature_ports::intake::EffectScope], _: &mut dyn FnMut() -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError>) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError> { panic!("unexpected native writer") }
    }
    struct ProductionShapedRefusal;
    #[rustfmt::skip]
    impl wefton_feature_ports::intake::EffectAuthorization for ProductionShapedRefusal {
        fn authorize_effect(&self, _: &str, _: &str, _: &wefton_feature_ports::intake::EffectScope) -> Result<wefton_feature_ports::intake::EffectEvidence, WeftonError> {
            Err(WeftonError { code: ErrorCode::Forbidden, message: "effect authorization is not implemented yet".into(), details: BTreeMap::from([("reason".into(), s("authorization_unavailable"))]) })
        }
        fn with_effect(&self, _: &wefton_feature_ports::intake::EffectEvidence, _: &str, _: &str, _: &wefton_feature_ports::intake::EffectScope, _: &mut dyn FnMut() -> Result<(), WeftonError>) -> Result<(), WeftonError> { panic!("refusal must not invoke effect") }
        fn with_native_writer(&self, _: &wefton_feature_ports::intake::EffectEvidence, _: &str, _: &wefton_feature_ports::intake::EffectScope, _: &[wefton_feature_ports::intake::EffectScope], _: &mut dyn FnMut() -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError>) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError> { panic!("refusal must not spawn") }
    }
    struct Budget<'a> {
        store: &'a super::super::tests::FakeStore,
        cancel: bool,
        fail: bool,
        calls: std::cell::Cell<u32>,
    }
    impl crate::session_command::turn_invocation::BudgetGate for Budget<'_> {
        fn admit(
            &self,
            _: &TurnInvocation,
            _: &AdmittedTurn,
            _: &wefton_feature_ports::usage::AdmissionToken,
            _: &wefton_state_ports::store::project_lock::ProjectLock,
        ) -> Result<(), WeftonError> {
            assert!(
                wefton_state_ports::store::authority_reentry::ensure_authority_order().is_err()
            );
            self.calls.set(self.calls.get() + 1);
            if self.cancel {
                self.store.update(
                    COLLECTION,
                    &super::super::key("p1", "s1", "t1"),
                    Some(1),
                    &mut |row| {
                        row.fields.insert("cancel_revision".into(), n(8));
                        Ok(None)
                    },
                )?;
            }
            Ok(())
        }
        fn audited_claim(&self, _: &TurnInvocation, _: &AdmittedTurn) -> Result<(), WeftonError> {
            if self.fail {
                Err(conflict("audit_pending"))
            } else {
                Ok(())
            }
        }
    }
    #[test]
    fn issuance_checks_owner_admission_binding_budget_and_cancellation() {
        use crate::session_command::turn_invocation::{
            UnavailableBudget, issue_turn_effect_using as issue_turn_effect,
        };
        let store = super::super::tests::FakeStore::default();
        let lock_store = super::super::tests::FakeStore::default();
        let context = super::super::validate(super::super::tests::input()).unwrap();
        store
            .insert(
                COLLECTION,
                &InsertRecord {
                    id: super::super::key("p1", "s1", "t1"),
                    fields: super::super::fields(&context),
                },
            )
            .unwrap();
        crate::session_command::run_context::persist(
            &store,
            "s1",
            &crate::session_command::run_context::RunContext {
                project_id: "p1".into(),
                agent_id: "a1".into(),
                runtime_plugin_id: "runtime.r".into(),
                actor: "agent:a1".into(),
                model: None,
                ignore_quota: false,
            },
        )
        .unwrap();
        let invocation = || TurnInvocation {
            session: "s1".into(),
            turn: "t1".into(),
            message: "m1".into(),
            prompt_members: vec!["m1".into(), "m2".into()],
            work: super::super::tests::work("w1", None),
            launch_mode: wefton_execution_ports::transport::RuntimeWriteAccess::Read,
            attempt: 1,
            operation_clock: context.operation_clock.clone(),
            cancel_revision: 7,
            guard: Box::new(Guard),
        };
        let key = TurnAdmissionKey {
            project_id: "p1".into(),
            runtime_plugin_id: "runtime.r".into(),
            agent_id: "a1".into(),
            actor: "agent:a1".into(),
            model: None,
            attempt: 1,
            ignore_quota: false,
        };
        let request = TurnReservationRequest {
            project_id: "p1".into(),
            runtime_plugin_id: "runtime.r".into(),
            agent_id: "a1".into(),
            message_id: "m1".into(),
            attempt: 1,
            now: UNIX_EPOCH + Duration::from_secs(1_794_873_600),
        };
        let admitted = AdmittedTurn::fixture(request, "r1", &key);
        let budget = Budget {
            store: &store,
            cancel: false,
            fail: false,
            calls: std::cell::Cell::new(0),
        };
        let mut forged_key = key.clone();
        forged_key.actor = "agent:other".into();
        let forged = AdmittedTurn::fixture(admitted.reservation().clone(), "r1", &forged_key);
        let error = issue_turn_effect(
            &store,
            invocation(),
            "agent:other",
            &forged_key,
            Some(&forged),
            &Effects { deny: true },
            &budget,
            &lock_store,
        )
        .err()
        .unwrap();
        assert_eq!(error.code, ErrorCode::IntegrityFailure);
        assert_eq!(
            error.details.get("reason"),
            Some(&s("turn_context_actor_unavailable"))
        );
        assert_eq!(budget.calls.get(), 0);
        let refusal = issue_turn_effect(
            &store,
            invocation(),
            "agent:a1",
            &key,
            Some(&admitted),
            &ProductionShapedRefusal,
            &budget,
            &lock_store,
        )
        .err()
        .unwrap();
        assert_eq!(refusal.code, ErrorCode::Forbidden);
        assert_eq!(
            refusal.message,
            "effect authorization is not implemented yet"
        );
        assert_eq!(
            refusal.details.get("reason"),
            Some(&s("authorization_unavailable"))
        );
        assert_eq!(budget.calls.get(), 0);
        let effects = Effects { deny: false };
        let run =
            |inv,
             actor,
             admitted,
             effects: &Effects,
             budget: &dyn crate::session_command::turn_invocation::BudgetGate| {
                issue_turn_effect(
                    &store,
                    inv,
                    actor,
                    &key,
                    admitted,
                    effects,
                    budget,
                    &lock_store,
                )
            };
        assert_eq!(
            run(
                invocation(),
                "agent:other",
                Some(&admitted),
                &effects,
                &budget
            )
            .err()
            .unwrap()
            .details
            .get("reason"),
            Some(&s("turn_actor_mismatch"))
        );
        assert_eq!(
            run(invocation(), "agent:a1", None, &effects, &budget)
                .err()
                .unwrap()
                .details
                .get("reason"),
            Some(&s("turn_admission_unavailable"))
        );
        assert_eq!(
            run(
                invocation(),
                "agent:a1",
                Some(&admitted),
                &Effects { deny: true },
                &budget
            )
            .err()
            .unwrap()
            .details
            .get("reason"),
            Some(&s("test_authority_denied"))
        );
        let mut wrong = invocation();
        wrong.prompt_members.reverse();
        assert_eq!(
            run(wrong, "agent:a1", Some(&admitted), &effects, &budget)
                .err()
                .unwrap()
                .details
                .get("reason"),
            Some(&s("turn_context_prompt_message_ids_unavailable"))
        );
        assert_eq!(budget.calls.get(), 0);
        assert_eq!(
            run(
                invocation(),
                "agent:a1",
                Some(&admitted),
                &effects,
                &UnavailableBudget
            )
            .err()
            .unwrap()
            .details
            .get("reason"),
            Some(&s("budget_owner_unavailable"))
        );
        let pending = Budget {
            store: &store,
            cancel: false,
            fail: true,
            calls: std::cell::Cell::new(0),
        };
        assert_eq!(
            run(
                invocation(),
                "agent:a1",
                Some(&admitted),
                &effects,
                &pending
            )
            .err()
            .unwrap()
            .details
            .get("reason"),
            Some(&s("audit_pending"))
        );
        let owner = UsageOwner {
            id: "r1",
            invalid_scope: false,
            calls: std::sync::atomic::AtomicUsize::new(0),
        };
        let gate = crate::session_command::turn_invocation::UsageBudgetGate::new(&owner, &key);
        let forwarded = run(invocation(), "agent:a1", Some(&admitted), &effects, &gate)
            .ok()
            .unwrap();
        assert_eq!(forwarded.evidence.principal, "agent:a1");
        drop(forwarded.guard);
        assert_eq!(owner.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        let held = UsageOwner {
            id: "held",
            invalid_scope: false,
            calls: std::sync::atomic::AtomicUsize::new(0),
        };
        let held_gate = crate::session_command::turn_invocation::UsageBudgetGate::new(&held, &key);
        let refusal = run(
            invocation(),
            "agent:a1",
            Some(&admitted),
            &effects,
            &held_gate,
        )
        .err()
        .unwrap();
        assert_eq!(refusal.message, "daily quota reached");
        assert_eq!(refusal.details.get("quota_source"), Some(&s("reading")));
        assert_eq!(refusal.details.get("pool"), Some(&s("daily")));
        let wrong_owner = UsageOwner {
            id: "different",
            invalid_scope: false,
            calls: std::sync::atomic::AtomicUsize::new(0),
        };
        let wrong_gate =
            crate::session_command::turn_invocation::UsageBudgetGate::new(&wrong_owner, &key);
        assert_eq!(
            run(
                invocation(),
                "agent:a1",
                Some(&admitted),
                &effects,
                &wrong_gate
            )
            .err()
            .unwrap()
            .details
            .get("reason"),
            Some(&s("turn_reservation_changed"))
        );
        let malformed = UsageOwner {
            id: "r1",
            invalid_scope: true,
            calls: std::sync::atomic::AtomicUsize::new(0),
        };
        let malformed_gate =
            crate::session_command::turn_invocation::UsageBudgetGate::new(&malformed, &key);
        assert_eq!(
            run(
                invocation(),
                "agent:a1",
                Some(&admitted),
                &effects,
                &malformed_gate
            )
            .err()
            .unwrap()
            .details
            .get("reason"),
            Some(&s("turn_reservation_changed"))
        );
        let issued = run(invocation(), "agent:a1", Some(&admitted), &effects, &budget)
            .ok()
            .unwrap();
        assert_eq!(issued.evidence.principal, "agent:a1");
        assert_eq!(issued.launch_scope.project_id, "p1");
        assert_eq!(issued.launch_scope.agent_id, "a1");
        assert_eq!(issued.launch_scope.session_id, "s1");
        drop(issued.guard);
        let canceled = Budget {
            store: &store,
            cancel: true,
            fail: false,
            calls: std::cell::Cell::new(0),
        };
        let error = run(
            invocation(),
            "agent:a1",
            Some(&admitted),
            &effects,
            &canceled,
        )
        .err()
        .unwrap();
        assert_eq!(
            error.details.get("reason"),
            Some(&s("turn_invocation_stale"))
        );
        assert_eq!(error.details.get("send_state"), Some(&s("not_sent")));
    }

    struct AuthorityClock;
    #[rustfmt::skip]
    struct AuthorityState<'a> { global: &'a super::super::tests::FakeStore, project: &'a super::super::tests::FakeStore }
    #[rustfmt::skip]
    impl wefton_state_ports::store::StatePorts for AuthorityState<'_> {
        fn store(&self) -> &dyn StorePort { self.global }
        fn project_store(&self, project: &str) -> Result<&dyn StorePort, WeftonError> { assert_eq!(project, "p1"); Ok(self.project) }
        fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort { panic!("unexpected audit") }
        fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort { panic!("unexpected filesystem") }
        fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort { panic!("unexpected credentials") }
    }
    #[rustfmt::skip]
    impl wefton_execution_ports::clock::ClockPort for AuthorityClock {
        fn now(&self) -> std::time::SystemTime { UNIX_EPOCH + Duration::from_secs(1_794_873_600) }
        fn sleep(&self, _: u64) { panic!("unexpected sleep") }
        fn reconcile_clock(&self, _: &wefton_contracts::platform_policy_records::OperationClock)
            -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> { panic!("unexpected reconciliation") }
    }

    #[test]
    #[rustfmt::skip]
    fn production_issuance_uses_sessions_authority() {
        use wefton_feature_ports::intake::EffectAuthorization;
        use wefton_foundation::core_error::JsonNumber;
        let store = super::super::tests::FakeStore::default(); let global = super::super::tests::FakeStore::default();
        let state = AuthorityState { global: &global, project: &store };
        let context = super::super::validate(super::super::tests::input()).unwrap();
        let insert = |target: &super::super::tests::FakeStore, collection: &str, id: &str, fields: BTreeMap<String, V>| {
            target.insert(collection, &InsertRecord { id: id.into(), fields }).unwrap();
        };
        insert(&store, COLLECTION, &super::super::key("p1", "s1", "t1"), super::super::fields(&context));
        let owner = crate::session_command::run_context::RunContext { project_id: "p1".into(), agent_id: "a1".into(), runtime_plugin_id: "runtime.r".into(), actor: "agent:a1".into(), model: None, ignore_quota: false };
        insert(&store, crate::session_command::run_context::COLLECTION, &crate::session_command::run_context::key("s1").unwrap(), crate::session_command::run_context::fields(&owner).unwrap());
        insert(&global, "effect-authorization", "current", [("authorizationRevision".into(), V::Number(JsonNumber::Unsigned(7))), ("roleGrants".into(), V::Object(BTreeMap::new()))].into_iter().collect());
        insert(&global, "projects", "p1", BTreeMap::new());
        insert(&store, "agents", "a1", [("projectId".into(), s("p1")), ("runtimePluginId".into(), s("runtime.r")), ("role".into(), s("leader")), ("status".into(), s("ACTIVE"))].into_iter().collect());
        insert(&store, "leases", "p1", [("leaderId".into(), s("a1")), ("expiresAt".into(), s("2099-01-01T00:00:00.000Z")), ("epoch".into(), n(1))].into_iter().collect());
        let invocation = || TurnInvocation { session: "s1".into(), turn: "t1".into(), message: "m1".into(),
            prompt_members: vec!["m1".into(), "m2".into()], work: super::super::tests::work("w1", None), launch_mode: wefton_execution_ports::transport::RuntimeWriteAccess::Read, attempt: 1,
            operation_clock: context.operation_clock.clone(), cancel_revision: 7, guard: Box::new(Guard) };
        let key = TurnAdmissionKey { project_id: "p1".into(), runtime_plugin_id: "runtime.r".into(), agent_id: "a1".into(), actor: "agent:a1".into(), model: None, attempt: 1, ignore_quota: false };
        let request = TurnReservationRequest { project_id: "p1".into(), runtime_plugin_id: "runtime.r".into(), agent_id: "a1".into(), message_id: "m1".into(), attempt: 1, now: UNIX_EPOCH + Duration::from_secs(1_794_873_600) };
        let admitted = AdmittedTurn::fixture(request, "r1", &key);
        let budget = Budget { store: &store, cancel: false, fail: false, calls: std::cell::Cell::new(0) };
        let issued = crate::session_command::turn_invocation::issue_turn_effect(&state, invocation(), "agent:a1", &key, Some(&admitted), &AuthorityClock, &budget).unwrap();
        assert_eq!((issued.evidence.principal.as_str(), issued.evidence.authorization_revision), ("agent:a1", 7));
        assert_eq!(budget.calls.get(), 1);
        wefton_state_ports::store::authority_reentry::ensure_authority_order().unwrap();
        let mut effects = 0; let authority = issued.authority.as_ref().unwrap();
        authority.with_effect(&issued.evidence, "agent:a1", "session.run", &issued.evidence.scope, &mut || { effects += 1; Ok(()) }).unwrap(); assert_eq!(effects, 1);
        store.0.lock().unwrap().remove(&("leases".into(), "p1".into()));
        let error = authority.with_effect(&issued.evidence, "agent:a1", "session.run", &issued.evidence.scope, &mut || { effects += 1; Ok(()) }).unwrap_err(); assert_eq!(error.details.get("reason"), Some(&s("lease_unavailable"))); assert_eq!(effects, 1);
        let error = crate::session_command::turn_invocation::issue_turn_effect(&state, invocation(), "agent:a1", &key, Some(&admitted), &AuthorityClock, &budget).err().unwrap();
        assert_eq!(error.details.get("reason"), Some(&s("lease_unavailable")));
        assert_eq!(budget.calls.get(), 1);
    }
}
