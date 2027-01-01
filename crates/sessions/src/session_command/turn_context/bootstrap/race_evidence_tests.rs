//! Bootstrap race, rollback, and capability evidence tests.
use super::tests::{
    State, TestLifecycle, admit_with_capability, capability_record, continuity, ledger_admission,
    obligations, run_context, seed_run_rows,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
mod tests {
    use super::super::*;
    use super::{Arc, Barrier};
    use super::{AtomicUsize, Ordering};
    use super::{
        State, TestLifecycle, admit_with_capability, capability_record, continuity,
        ledger_admission, obligations, run_context, seed_run_rows,
    };
    #[test]
    fn competing_creators_commit_one_pair_and_replay() {
        let store = super::super::tests::FakeStore::default();
        let start = Arc::new(Barrier::new(3));
        let relays = Arc::new(AtomicUsize::new(0));
        let origins = Arc::new(AtomicUsize::new(0));
        let mut threads = Vec::new();
        for _ in 0..2 {
            let store = store.clone();
            let start = start.clone();
            let relays = relays.clone();
            let origins = origins.clone();
            threads.push(std::thread::spawn(move || {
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
                start.wait();
                create_first(
                    &store,
                    &store,
                    super::super::tests::input(),
                    &permit,
                    true,
                    &mut || {
                        origins.fetch_add(1, Ordering::SeqCst);
                        Ok(super::super::tests::clock())
                    },
                    &mut || {
                        relays.fetch_add(1, Ordering::SeqCst);
                        Ok(())
                    },
                )
            }));
        }
        start.wait();
        let first = threads.remove(0).join().unwrap().unwrap();
        let second = threads.remove(0).join().unwrap().unwrap();
        assert_eq!(first, second);
        assert_eq!(first.record_revision, 1);
        assert_eq!(store.0.lock().unwrap().len(), 4);
        assert_eq!(relays.load(Ordering::SeqCst), 2);
        assert_eq!(origins.load(Ordering::SeqCst), 1);
    }
    #[test]
    fn origin_only_on_absence_and_failure_writes_nothing() {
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
        let mut input = super::super::tests::input();
        input.operation_clock = None;
        let mut calls = 0;
        let error = create_first(
            &store,
            &store,
            input.clone(),
            &permit,
            true,
            &mut || {
                calls += 1;
                Err(conflict("origin_failed"))
            },
            &mut || panic!("relay after failed origin"),
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
        assert_eq!(calls, 1);
        assert!(store.0.lock().unwrap().is_empty());
        let created = create_first(
            &store,
            &store,
            input.clone(),
            &permit,
            true,
            &mut || {
                calls += 1;
                Ok(super::super::tests::clock())
            },
            &mut || Ok(()),
        )
        .unwrap();
        assert_eq!(calls, 2);
        assert_eq!(store.0.lock().unwrap().len(), 4);
        let host_id = crate::session_command::run_context::key("s1").unwrap();
        let before = store
            .get(crate::session_command::run_context::COLLECTION, &host_id)
            .unwrap()
            .unwrap();
        let replayed = create_first(
            &store,
            &store,
            input,
            &permit,
            false,
            &mut || panic!("replay must not originate"),
            &mut || Ok(()),
        )
        .unwrap();
        assert_eq!(replayed, created);
        let after = store
            .get(crate::session_command::run_context::COLLECTION, &host_id)
            .unwrap()
            .unwrap();
        assert_eq!(before, after);
    }
    #[test]
    fn continuity_failure_rolls_back_both_inserts() {
        let store = super::super::tests::FakeStore::default();
        store.2.store(true, Ordering::SeqCst);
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
        let mut relay_calls = 0;
        let error = create_first(
            &store,
            &store,
            super::super::tests::input(),
            &permit,
            true,
            &mut || Ok(super::super::tests::clock()),
            &mut || {
                relay_calls += 1;
                Ok(())
            },
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
        assert!(store.0.lock().unwrap().is_empty());
        assert_eq!(relay_calls, 0);
    }
    #[test]
    fn relay_failure_holds_committed_pair() {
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
        let error = create_first(
            &store,
            &store,
            super::super::tests::input(),
            &permit,
            true,
            &mut || Ok(super::super::tests::clock()),
            &mut || Err(conflict("relay_pending")),
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::IoError);
        assert_eq!(error.details.get("committed"), Some(&V::Bool(true)));
        assert_eq!(store.0.lock().unwrap().len(), 4);
    }

    #[test]
    fn missing_scope_refuses_all_continuity_mutations() {
        let store = super::super::tests::FakeStore::default();
        for error in [
            crate::continuity::put(&State(&store), None, "a1", &continuity()).unwrap_err(),
            crate::continuity::clear(&State(&store), None, "a1").unwrap_err(),
        ] {
            assert_eq!(
                error.details.get("reason"),
                Some(&s("continuity_project_scope_unavailable"))
            );
        }
        assert!(store.0.lock().unwrap().is_empty());
    }
    #[test]
    fn put_races_create_first_without_partial_bootstrap() {
        let store = super::super::tests::FakeStore::default();
        let start = Arc::new(Barrier::new(3));
        let writer_store = store.clone();
        let writer_start = start.clone();
        let writer = std::thread::spawn(move || {
            writer_start.wait();
            crate::continuity::put(&State(&writer_store), Some("p1"), "a1", &continuity()).unwrap();
        });
        let creator_store = store.clone();
        let creator_start = start.clone();
        let creator = std::thread::spawn(move || {
            let record = continuity();
            let obligations = obligations();
            let permit = BootstrapPermit {
                continuity: Some(&record),
                run_context: &run_context(),
                stop_owner: &TestLifecycle {
                    store: None,
                    revision: 2,
                },
                fresh_work: None,
                obligations: &obligations,
            };
            creator_start.wait();
            create_first(
                &creator_store,
                &creator_store,
                super::super::tests::input(),
                &permit,
                true,
                &mut || Ok(super::super::tests::clock()),
                &mut || Ok(()),
            )
        });
        start.wait();
        writer.join().unwrap();
        let result = creator.join().unwrap();
        let rows = store.0.lock().unwrap();
        assert!(rows.contains_key(&(
            crate::continuity::runtime_sessions_collection(),
            "a1".into()
        )));
        match result {
            Ok(_) => assert_eq!(rows.len(), 4),
            Err(error) => {
                assert_eq!(error.code, ErrorCode::Conflict);
                assert_eq!(rows.len(), 1);
            }
        }
    }

    #[test]
    fn admission_chain_exhaustion_is_retryable_without_a_partial_turn() {
        use wefton_contracts::proto_vocab::CapabilityLevel;
        use wefton_state_ports::store::ledger_chain::CHAIN_WRITE_TRIES;
        let store = super::super::tests::FakeStore::default();
        let capability = |_: &str| Ok(vec![capability_record("1.0", CapabilityLevel::Native)]);
        store.5.store(CHAIN_WRITE_TRIES, Ordering::SeqCst);
        let Err(error) = admit_with_capability(&store, &capability) else {
            panic!("admitted despite losing every ledger write");
        };
        assert_eq!(store.5.load(Ordering::SeqCst), 0);
        assert_eq!(error.details["committed"], V::Bool(false));
        assert!(error.message.contains("try the write again"), "{error:?}");
        assert!(
            store
                .get(COLLECTION, &key("p1", "s1", "t1"))
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .get("runtime-admissions", "admission:t1")
                .unwrap()
                .is_none()
        );
        admit_with_capability(&store, &capability).unwrap();
        seed_run_rows(&store);
        ledger_admission(&store);
    }

    #[test]
    fn admission_evidence_is_the_decision_input_and_ignores_later_capability_changes() {
        use wefton_contracts::proto_vocab::CapabilityLevel;
        let store = super::super::tests::FakeStore::default();
        let stage = std::cell::Cell::new(0u32);
        let probes = std::cell::Cell::new(0u32);
        let capability = |runtime: &str| {
            assert_eq!(runtime, "runtime.r");
            probes.set(probes.get() + 1);
            match stage.get() {
                0 => Ok(vec![capability_record("1.0", CapabilityLevel::Native)]),
                1 => Ok(vec![capability_record("9.9", CapabilityLevel::Unsupported)]),
                _ => Err(conflict("probe_down")),
            }
        };
        let admitted = admit_with_capability(&store, &capability).unwrap();
        assert_eq!(probes.get(), 1, "the admission reads the capability once");
        // The admission hands back exactly what it decided on.
        let decided = admitted
            .admission_evidence
            .expect("a newly admitted turn returns its decision inputs");
        assert!(decided.ready);
        assert_eq!(decided.requirements.len(), 1);
        assert_eq!(decided.requirements[0].capability, "usage-reading");
        assert_eq!(
            decided.capability,
            Ok(vec![capability_record("1.0", CapabilityLevel::Native)])
        );
        // The evidence row exists as soon as the turn does: it was committed
        // with the turn context, already linked into the run's chain.
        let row = store
            .get("runtime-admissions", "admission:t1")
            .unwrap()
            .expect("admission evidence is written by the admission itself");
        assert!(
            store
                .get(COLLECTION, &key("p1", "s1", "t1"))
                .unwrap()
                .is_some()
        );
        assert_eq!(row.fields.get("taskId"), Some(&s("task-1")));
        assert_eq!(row.fields.get("ready"), Some(&V::Bool(true)));
        assert_eq!(row.fields.get("runtimeVersion"), Some(&s("1.0")));
        let entry = store
            .get("ledger-chain", "entry:task-1:0000000000")
            .unwrap()
            .expect("chain link committed with the row");
        assert_eq!(
            entry.fields.get("body_hash"),
            row.fields.get("ledgerBodyHash")
        );
        assert!(store.get("ledger-chain", "head:task-1").unwrap().is_some());
        seed_run_rows(&store);
        let expected_requirements = V::Array(vec![V::Object(BTreeMap::from([
            ("capability".into(), s("usage-reading")),
            (
                "acceptedLevels".into(),
                V::Array(vec![s("native"), s("emulated")]),
            ),
        ]))]);
        // The capability result changes after admission, then the probe
        // breaks entirely: the ledger keeps showing the decision-time values.
        for later in [1, 2] {
            stage.set(later);
            let shown = ledger_admission(&store);
            assert_eq!(shown.get("admitted"), Some(&V::Bool(true)));
            assert_eq!(shown.get("decision"), Some(&s("capability_ready")));
            assert_eq!(shown.get("reason"), Some(&s("ready")));
            assert_eq!(shown.get("runtime_version"), Some(&s("1.0")));
            assert_eq!(shown.get("requirements"), Some(&expected_requirements));
            let Some(V::Array(result)) = shown.get("modes") else {
                panic!("capability result recorded");
            };
            let Some(V::Object(first)) = result.first() else {
                panic!("capability record");
            };
            assert_eq!(first.get("runtimeVersion"), Some(&s("1.0")));
            wefton_review::review::run_ledger::verify_chain(&store, "p1", "task-1").unwrap();
        }
        assert_eq!(probes.get(), 1, "nothing read the capability again");
    }

    #[test]
    fn admission_records_a_probe_error_as_an_error_never_as_ready() {
        let store = super::super::tests::FakeStore::default();
        let capability = |_: &str| Err(conflict("probe_down"));
        // Capability readiness is recorded, not enforced: the turn's refusal
        // conditions are unchanged, and the record says what was decided.
        admit_with_capability(&store, &capability).unwrap();
        seed_run_rows(&store);
        let shown = ledger_admission(&store);
        assert_eq!(shown.get("admitted"), Some(&V::Bool(false)));
        assert_eq!(shown.get("decision"), Some(&s("capability_probe_error")));
        assert_eq!(shown.get("reason"), Some(&s("error")));
        assert!(matches!(shown.get("probe_error"), Some(V::String(_))));
        assert_eq!(shown.get("modes"), Some(&V::Array(Vec::new())));
    }

    #[test]
    fn capability_decision_requires_every_mode_to_read_usage() {
        use wefton_contracts::proto_vocab::CapabilityLevel;
        let ready = |probe| decide_capability("runtime.r", probe).ready;
        assert!(ready(Ok(vec![capability_record(
            "1",
            CapabilityLevel::Native
        )])));
        assert!(ready(Ok(vec![capability_record(
            "1",
            CapabilityLevel::Emulated
        )])));
        assert!(!ready(Ok(vec![capability_record(
            "1",
            CapabilityLevel::Unsupported
        )])));
        assert!(!ready(Ok(vec![capability_record(
            "1",
            CapabilityLevel::Unknown
        )])));
        assert!(!ready(Ok(Vec::new())));
        assert!(!ready(Err(conflict("probe_down"))));
        // A record for another runtime says nothing about this one.
        let mut other = capability_record("1", CapabilityLevel::Native);
        other.runtime_id = "runtime.other".into();
        assert!(!ready(Ok(vec![other])));
    }
}
