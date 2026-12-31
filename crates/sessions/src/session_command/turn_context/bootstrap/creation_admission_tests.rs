//! Bootstrap creation and host admission tests.
use super::tests::{
    Admission, Effects, State, TestAdmission, TestLifecycle, continuity, obligations, run_context,
};
mod tests {
    use super::super::*;
    use super::{
        Admission, Effects, State, TestAdmission, TestLifecycle, continuity, obligations,
        run_context,
    };
    #[test]
        #[rustfmt::skip]
        fn fake_separates_equal_ids_across_collections() {
            let store = super::super::tests::FakeStore::default();
            let a = InsertRecord { id: "same".into(), fields: BTreeMap::from([("value".into(), s("a"))]) };
            let b = InsertRecord { id: "same".into(), fields: BTreeMap::from([("value".into(), s("b"))]) };
            store.insert("turn-contexts", &a).unwrap(); store.insert("runtime-sessions", &b).unwrap();
            assert_eq!(store.get("turn-contexts", "same").unwrap().unwrap().fields, a.fields);
            assert_eq!(store.get("runtime-sessions", "same").unwrap().unwrap().fields, b.fields);
            assert_eq!(store.list("turn-contexts", &|_| true).unwrap().len(), 1);
            assert_eq!(store.list("runtime-sessions", &|_| true).unwrap().len(), 1);
        }
    #[test]
    fn recovery_epoch_is_checked_under_bootstrap_lock() {
        let store = super::super::tests::FakeStore::default();
        let continuity = continuity();
        let obligations = obligations();
        let permit = BootstrapPermit {
            continuity: Some(&continuity),
            run_context: &run_context(),
            stop_owner: &TestLifecycle {
                store: None,
                revision: 2,
            },
            fresh_work: None,
            obligations: &obligations,
        };
        let input = super::super::tests::input();
        let mut origins = 0;
        let work = input.work.as_ref().unwrap();
        let lock = crate::continuity::acquire_project_lock(&store, Some("p1")).unwrap();
        assert_eq!(
            crate::sessions::recovery_identity::current_epoch(&store, work).unwrap(),
            1
        );
        store
            .insert(
                "recovery_work_scope",
                &InsertRecord {
                    id: "p1/a1/run".into(),
                    fields: BTreeMap::from([("ownerEpoch".into(), n(4))]),
                },
            )
            .unwrap();
        assert_eq!(
            crate::sessions::recovery_identity::current_epoch(&store, work).unwrap(),
            4
        );
        lock.release().unwrap();
        let error = create_first(
            &store,
            &store,
            input.clone(),
            &permit,
            true,
            &mut || {
                origins += 1;
                Ok(super::super::tests::clock())
            },
            &mut || Ok(()),
        )
        .unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&s("recovery_scope_epoch_changed"))
        );
        assert_eq!(origins, 0);
        store
            .update("recovery_work_scope", "p1/a1/run", Some(1), &mut |row| {
                row.fields.remove("ownerEpoch");
                Ok(None)
            })
            .unwrap();
        let error = create_first(
            &store,
            &store,
            input,
            &permit,
            true,
            &mut || panic!("invalid scope must not originate"),
            &mut || Ok(()),
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::IntegrityFailure);
        assert_eq!(
            error.details.get("reason"),
            Some(&s("recovery_scope_record_invalid"))
        );
    }
    #[test]
    fn both_owner_reads_use_the_bootstrap_project_lock() {
        let store = super::super::tests::FakeStore::default();
        let continuity = continuity();
        let obligations = obligations();
        let mut input = super::super::tests::input();
        input.work.as_mut().unwrap().stop_intent_revision = 0;
        let owner = TestLifecycle {
            store: Some(&store),
            revision: 0,
        };
        let permit = BootstrapPermit {
            continuity: Some(&continuity),
            run_context: &run_context(),
            fresh_work: None,
            obligations: &obligations,
            stop_owner: &owner,
        };
        create_first(
            &store,
            &store,
            input,
            &permit,
            true,
            &mut || Ok(super::super::tests::clock()),
            &mut || Ok(()),
        )
        .unwrap();
    }
    #[test]
    fn host_origin_uses_locked_owners_and_fresh_attempt_ids() {
        use crate::session_command::work_origin::{WorkSeed, originate_locked};
        let store = super::super::tests::FakeStore::default();
        let owner = TestLifecycle {
            store: Some(&store),
            revision: 0,
        };
        let scope = super::super::tests::work("old", None).scope;
        let seed = WorkSeed {
            scope: &scope,
            project: "p1",
            agent: "a1",
            runtime: "runtime.r",
            run: "run",
            session: "s1",
            turn: "t1",
            message: "m1",
            context_ref: "context",
            mode: "agent",
            task_ids: &[],
        };
        let lock = crate::continuity::acquire_project_lock(&store, Some("p1")).unwrap();
        let first = originate_locked(&store, &owner, &seed).unwrap();
        let second = originate_locked(&store, &owner, &seed).unwrap();
        assert_ne!(first.attempt_id, second.attempt_id);
        assert_eq!((first.owner_epoch, first.stop_intent_revision), (1, 0));
        assert_eq!(first.scope, scope);
        assert_eq!(
            (first.session_id.as_str(), first.turn_id.as_deref()),
            ("s1", Some("t1"))
        );
        lock.release().unwrap();
    }
    #[test]
    fn fresh_bootstrap_recovers_identity_without_admission_binding() {
        use crate::session_command::work_origin::WorkSeed;
        let store = super::super::tests::FakeStore::default();
        let continuity = continuity();
        let obligations = obligations();
        let owner = TestLifecycle {
            store: Some(&store),
            revision: 0,
        };
        let scope = super::super::tests::work("old", None).scope;
        let seed = WorkSeed {
            scope: &scope,
            project: "p1",
            agent: "a1",
            runtime: "runtime.r",
            run: "run",
            session: "s1",
            turn: "t1",
            message: "m1",
            context_ref: "context",
            mode: "agent",
            task_ids: &[],
        };
        let permit = BootstrapPermit {
            continuity: Some(&continuity),
            run_context: &run_context(),
            obligations: &obligations,
            stop_owner: &owner,
            fresh_work: Some(FreshWork { seed: &seed }),
        };
        let mut input = super::super::tests::input();
        input.work = None;
        let captured = std::cell::RefCell::new(None);
        let error = create_first_inner(
            &store,
            &store,
            input.clone(),
            &permit,
            true,
            false,
            &mut || Ok(super::super::tests::clock()),
            &mut || Ok(()),
            &mut |_| Ok(Vec::new()),
            &mut |_, work, lock| {
                assert_eq!(lock.project(), "p1");
                *captured.borrow_mut() = Some(work.clone());
                Err(conflict("admission_failed"))
            },
        )
        .unwrap_err();
        assert_eq!(error.details.get("reason"), Some(&s("admission_failed")));
        let replayed = create_first_inner(
            &store,
            &store,
            input,
            &permit,
            false,
            false,
            &mut || panic!("replay must not originate"),
            &mut || Ok(()),
            &mut |_| Ok(Vec::new()),
            &mut |_, work, lock| {
                assert_eq!(lock.project(), "p1");
                assert_eq!(Some(work), captured.borrow().as_ref());
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(
            Some(replayed.work_attempt_id.as_str()),
            captured
                .borrow()
                .as_ref()
                .map(|work| work.attempt_id.as_str())
        );
        assert!(
            store
                .list("budget-attempt-map", &|_| true)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn host_fake_clock_reaches_admission_for_fresh_and_resume() {
        use crate::session_command::{
            HostClockStart, host_input_tests, host_message, host_operation_clock,
            run_host_until_launch,
        };
        use std::sync::atomic::{AtomicU64, AtomicUsize};
        for resume in [false, true] {
            let store = super::super::tests::FakeStore::default();
            let mut record = continuity();
            if resume {
                record.runtime_session_id = "runtime-s1".into();
                crate::session_command::run_context::persist(&store, "s1", &run_context()).unwrap();
                crate::session_command::runtime_binding::bind(
                    &State(&store),
                    "p1",
                    "s1",
                    "runtime-s1",
                )
                .unwrap();
                store
                    .insert(
                        &crate::continuity::runtime_sessions_collection(),
                        &InsertRecord {
                            id: "a1".into(),
                            fields: crate::continuity::record_to_fields(&record),
                        },
                    )
                    .unwrap();
            }
            let obligations = obligations();
            let owner = TestLifecycle {
                store: Some(&store),
                revision: 0,
            };
            let admission = Admission(std::sync::Mutex::new(TestAdmission {
                fail: std::cell::Cell::new(false),
                over_limit: std::cell::Cell::new(false),
                calls: std::cell::Cell::new(0),
            }));
            let initial = super::super::tests::clock();
            let clock_owner = host_input_tests::ClockOwner {
                initial: initial.clone(),
                calls: AtomicUsize::new(0),
                budget: AtomicU64::new(0),
                refuse: false,
            };
            let mut request = host_input_tests::request();
            request.actor = Some("agent:a1".into());
            let routed = std::cell::Cell::new(false);
            let carrier = run_host_until_launch(
                &request,
                || {
                    Ok(crate::session_command::host_resolution::HostIdentity {
                        project_id: "p1".into(),
                        agent_id: "a1".into(),
                        runtime_plugin_id: "runtime.r".into(),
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
                |_| Ok(()),
                |_, _, evidence, scope| {
                    let clock = host_operation_clock(
                        &clock_owner,
                        &initial.operation_id,
                        HostClockStart {
                            scope: &initial.scope,
                            owner_epoch: initial.owner_epoch,
                            phase: &initial.phase,
                            budget_ms: initial.remaining_ms,
                        },
                    )?;
                    let message = host_message::select_with(
                        |_| {
                            Ok(V::Object(BTreeMap::from([
                                (
                                    "items".into(),
                                    V::Array(vec![V::Object(BTreeMap::from([
                                        ("id".into(), s("m1")),
                                        ("status".into(), s("QUEUED")),
                                        ("consuming".into(), V::Bool(false)),
                                    ]))]),
                                ),
                                ("nextCursor".into(), n(1)),
                            ])))
                        },
                        |_| {
                            routed.set(true);
                            Ok(())
                        },
                    )?;
                    let carrier = super::super::admit_host(
                        super::super::HostAdmissionInput {
                            lock_store: &store,
                            project_store: &store,
                            project: "p1",
                            agent: "a1",
                            runtime: "runtime.r",
                            pool: wefton_contracts::model_ids::SeatPool::new(
                                "runtime.r",
                                None,
                                None,
                                None,
                            ),
                            run: "run",
                            session: "s1",
                            turn: "t1",
                            message: &message,
                            task_ids: &[],
                            actor: "agent:a1",
                            model: None,
                            ignore_quota: false,
                            cancel_revision: 0,
                            continuity: resume.then_some(&record),
                            clock,
                            stop_owner: &owner,
                            admission: &admission,
                            reserved: &|_| {},
                            effects: &Effects,
                            capability_probe: &|_| Ok(Vec::new()),
                            evidence,
                            scope,
                            obligations: &obligations,
                        },
                        &mut || Ok(()),
                    )?;
                    Ok(carrier)
                },
            )
            .unwrap();
            assert!(routed.get());
            assert_eq!(
                carrier.runtime_session_id.as_deref(),
                resume.then_some("runtime-s1")
            );
            assert_eq!(carrier.work.request_message_ids, vec!["m1"]);
            assert_eq!(carrier.admission.reservation_id(), "reservation");
            assert_eq!(
                store
                    .get(&crate::continuity::runtime_sessions_collection(), "a1")
                    .unwrap()
                    .is_some(),
                resume
            );
        }
    }

    #[test]
    fn admission_retry_reuses_full_work_after_committed_context() {
        let store = super::super::tests::FakeStore::default();
        let obligations = obligations();
        let host_context = run_context();
        let owner = TestLifecycle {
            store: Some(&store),
            revision: 0,
        };
        let scope = super::super::tests::work("old", None).scope;
        let seed = crate::session_command::work_origin::WorkSeed {
            scope: &scope,
            project: "p1",
            agent: "a1",
            runtime: "runtime.r",
            run: "run",
            session: "s1",
            turn: "t1",
            message: "m1",
            context_ref: "context",
            mode: "agent",
            task_ids: &[],
        };
        let permit = BootstrapPermit {
            continuity: None,
            run_context: &host_context,
            obligations: &obligations,
            stop_owner: &owner,
            fresh_work: Some(FreshWork { seed: &seed }),
        };
        let prompt = vec!["m1".into(), "m2".into()];
        let scope = wefton_feature_ports::intake::EffectScope {
            project_id: Some("p1".into()),
            task_id: None,
            workspace_root: None,
            workspace_identity: None,
            resource: Some("a1".into()),
            runtime_id: Some("runtime.r".into()),
            plugin_id: None,
            run_id: None,
        };
        let evidence = wefton_feature_ports::intake::EffectEvidence {
            decision_id: "decision".into(),
            principal: "agent:a1".into(),
            operation: wefton_policy_rules::rbac::SESSION_RUN_ACTION.into(),
            scope: scope.clone(),
            authorization_revision: 1,
        };
        let admission = Admission(std::sync::Mutex::new(TestAdmission {
            fail: std::cell::Cell::new(true),
            over_limit: std::cell::Cell::new(false),
            calls: std::cell::Cell::new(0),
        }));
        let pool = wefton_contracts::model_ids::SeatPool::new("runtime.r", None, None, None);
        let host = || AdmissionInputs {
            pool: &pool,
            request: AdmissionRequest {
                session: "s1",
                turn: "t1",
                message: "m1",
                prompt: &prompt,
            },
            actor: "agent:a1",
            clock: super::super::tests::clock(),
            admission: &admission,
            reserved: &|_| {},
            effects: &Effects,
            evidence: &evidence,
            scope: &scope,
            capability: &|_| Ok(Vec::new()),
            run: "run",
            task: None,
        };
        let mut input = super::super::tests::input();
        input.work = None;
        let failure = create_and_admit(
            &store,
            &store,
            input.clone(),
            &permit,
            true,
            host(),
            &mut || Ok(()),
        )
        .err()
        .unwrap();
        assert_eq!(failure.details.get("reason"), Some(&s("admission_failed")));
        let row = store
            .get(COLLECTION, &key("p1", "s1", "t1"))
            .unwrap()
            .unwrap();
        let original = decode_work_identity(row.fields.get("work_identity")).unwrap();
        let admitted = create_and_admit(
            &store,
            &store,
            input.clone(),
            &permit,
            false,
            host(),
            &mut || Ok(()),
        )
        .ok()
        .unwrap();
        assert_eq!(admitted.work, original);
        assert_eq!(admitted.context.work_attempt_id, original.attempt_id);
        assert_eq!(admitted.admission.reservation_id(), "reservation");
        assert_eq!(admission.0.lock().unwrap().calls.get(), 2);
        admission.0.lock().unwrap().over_limit.set(true);
        let refusal =
            create_and_admit(
                &store,
                &store,
                input,
                &permit,
                false,
                host(),
                &mut || Ok(()),
            )
            .err()
            .unwrap();
        assert_eq!(refusal.code, ErrorCode::Conflict);
        assert_eq!(
            refusal.details.get("reason"),
            Some(&s("turn_budget_refused"))
        );
    }
}
