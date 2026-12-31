#[path = "u_n01_graph_owner_support/mod.rs"]
pub mod support;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Barrier, Mutex};
use support::*;
use wefton_feature_ports::compose::{
    bound_service, close_service_cleanup, close_service_graph, register_service_cleanup,
    service_effect,
};

#[test]
fn g_cleanup_order_retry() {
    let mut graph = ok(service_graph(8));
    let h = service_handles(&graph);
    let events = Arc::new(Mutex::new(Vec::new()));
    let fail = Arc::new(AtomicUsize::new(0));
    let phases = [
        ServiceCleanupPhase::Quiesce,
        ServiceCleanupPhase::Trees,
        ServiceCleanupPhase::Watchers,
        ServiceCleanupPhase::Stores,
    ];
    assert!(phases.len() == 4, "all teardown phases");
    for (index, phase) in phases.into_iter().enumerate() {
        let events = events.clone();
        let fail = fail.clone();
        let handle = h.clone();
        ok(register_service_cleanup(
            &h,
            &cleanup(phase, move |d| {
                assert!(*d == deadline(), "original cleanup deadline");
                closed(&error(service_effect(&handle, &mut || Ok(()))));
                events.lock().expect("cleanup log").push(index);
                if index == 1 && fail.fetch_add(1, Ordering::SeqCst) == 0 {
                    Err(sentinel())
                } else {
                    Ok(())
                }
            }),
        ));
    }
    let events2 = events.clone();
    let later_failure = Arc::new(AtomicUsize::new(0));
    let mut first_error = sentinel();
    first_error.message = "test reverse-first failure".to_string();
    let expected = first_error.clone();
    ok(register_service_cleanup(
        &h,
        &cleanup(ServiceCleanupPhase::Trees, move |_| {
            events2.lock().expect("cleanup log").push(4);
            if later_failure.fetch_add(1, Ordering::SeqCst) == 0 {
                Err(first_error.clone())
            } else {
                Ok(())
            }
        }),
    ));
    assert!(
        error(close_service_graph(&mut graph, &deadline())) == expected,
        "first phase error"
    );
    assert!(
        *events.lock().expect("cleanup log") == vec![0, 4, 1],
        "reverse phase and continue errors"
    );
    ok(close_service_graph(&mut graph, &deadline()));
    assert!(
        *events.lock().expect("cleanup log") == vec![0, 4, 1, 4, 1, 2, 3],
        "retry pending entries then advance watchers and stores"
    );
}

#[test]
fn g_cleanup_latched_failure() {
    let (mut graph, h) = graph();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let action = cleanup(ServiceCleanupPhase::Trees, move |_| {
        if count.fetch_add(1, Ordering::SeqCst) == 0 {
            Err(sentinel())
        } else {
            Ok(())
        }
    });
    let receipt = ok(register_service_cleanup(&h, &action));
    assert!(
        error(close_service_cleanup(&receipt, &deadline())) == sentinel(),
        "local error exact"
    );
    assert_reason(
        &error(register_service_cleanup(&h, &action)),
        ErrorCode::LimitExceeded,
        "service graph cleanup registry is full",
        "service_graph_cleanup_limit",
    );
    assert!(
        error(close_service_graph(&mut graph, &deadline())) == sentinel(),
        "initial unwind latched"
    );
    assert!(
        calls.load(Ordering::SeqCst) == 1,
        "initial close never retries local failure"
    );
    assert!(
        Arc::strong_count(&action.close) == 2,
        "failed controller retained"
    );
    ok(close_service_graph(&mut graph, &deadline()));
    assert!(
        calls.load(Ordering::SeqCst) == 2,
        "explicit graph retry once"
    );
    assert!(
        Arc::strong_count(&action.close) == 1,
        "successful retry frees controller"
    );
    ok(close_service_cleanup(&receipt, &deadline()));
}

#[test]
fn g_cleanup_running() {
    let (mut graph, h) = graph();
    let enter = Arc::new(Barrier::new(2));
    let leave = Arc::new(Barrier::new(2));
    let entered = enter.clone();
    let resume = leave.clone();
    let action = cleanup(ServiceCleanupPhase::Trees, move |_| {
        entered.wait();
        resume.wait();
        Ok(())
    });
    let receipt = ok(register_service_cleanup(&h, &action));
    std::thread::scope(|scope| {
        let local = scope.spawn(|| close_service_cleanup(&receipt, &deadline()));
        enter.wait();
        assert_reason(
            &error(close_service_cleanup(&receipt, &deadline())),
            ErrorCode::Conflict,
            "service graph cleanup is in flight",
            "service_graph_cleanup_in_flight",
        );
        assert_reason(
            &error(close_service_graph(&mut graph, &deadline())),
            ErrorCode::Conflict,
            "service graph cleanup is in flight",
            "service_graph_cleanup_in_flight",
        );
        leave.wait();
        ok(local.join().expect("local cleanup thread"));
    });
    ok(close_service_graph(&mut graph, &deadline()));
    assert!(
        Arc::strong_count(&action.close) == 1,
        "completion removes running controller"
    );
}

#[test]
fn g_no_default() {
    let (mut graph, h, owner) = ready();
    let recover = reconcile();
    let review: &dyn rv::ReviewService = &h;
    let results = [
        error(me::MessageRecovery::flush_journal(&h, &flush())),
        error(me::MessageRecovery::settle_message(&h, "test-task")),
        error(me::MessageRecovery::reconcile_work(&h, &recover)),
        error(se::SessionService::reconcile_runs(&h, &recover)),
        error(review.cross_vendor("test-task", "human:test")),
        error(review.assign("test-target")),
        error(review.evidence("test-review")),
        error(review.packet("test-review")),
        error(review.verdict("test-review")),
        error(review.assign_review(
            "test-task",
            "human:test",
            "test-agent",
            Some("focus"),
            true,
            Some("audit"),
        )),
        error(review.record_review(
            "test-task",
            "human:test",
            "test-agent",
            "test-verdict",
            Some("summary"),
            Some("test-message"),
        )),
        error(review.run_task_checks(
            "test-task",
            Some(17),
            std::path::Path::new("test-log"),
            &["test-check".to_string()],
            std::path::Path::new("test-worktree"),
        )),
        error(review.returned_patch("test-task", "human:test", "test-artifact")),
        error(review.decide_returned_patch(
            "test-task",
            "human:test",
            "test-artifact",
            "test-digest",
            &[JsonValue::Bool(true)],
        )),
        error(review.returned_patch_for_submission("test-task", "human:test")),
    ];
    assert!(
        results.len() == 15,
        "published default and review overrides"
    );
    for result in results {
        assert!(
            result == sentinel(),
            "owner implementation wins over default"
        );
    }
    assert!(
        owner.0.load(Ordering::SeqCst) == 15,
        "each override called exactly once"
    );
    ok(close_service_graph(&mut graph, &deadline()));
}

#[test]
fn g_effect_poison() {
    let (mut graph, h) = graph();
    assert!(
        ok(service_effect(&h, &mut || Ok(17))) == 17,
        "effect control"
    );
    let result = catch_unwind(AssertUnwindSafe(|| {
        service_effect(&h, &mut || -> R<()> {
            panic!("controlled leaf poison");
        })
    }));
    assert!(result.is_err(), "controlled leaf unwind");
    let mut effects = 0;
    assert_reason(
        &error(service_effect(&h, &mut || {
            effects += 1;
            Ok(())
        })),
        ErrorCode::IntegrityFailure,
        "service graph effect boundary is unavailable",
        "service_graph_effect_unavailable",
    );
    assert_reason(
        &error(close_service_graph(&mut graph, &deadline())),
        ErrorCode::Conflict,
        "service graph has active calls",
        "service_graph_calls_in_flight",
    );
    ok(bind_service(&h, BoundService::Tiers(owner())));
    assert!(
        effects == 0,
        "poison cannot invoke leaf or install close fence"
    );
}

#[test]
fn g_cleanup_deadline() {
    let (mut graph, h) = graph();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let action = cleanup(ServiceCleanupPhase::Stores, move |d| {
        count.fetch_add(1, Ordering::SeqCst);
        let e = E {
            code: ErrorCode::Unsupported,
            message: "service graph cleanup deadline is unavailable".to_string(),
            details: BTreeMap::from([(
                "reason".to_string(),
                JsonValue::String("service_graph_cleanup_deadline_unavailable".to_string()),
            )]),
        };
        if d.remaining_ms == 0 { Err(e) } else { Ok(()) }
    });
    let receipt = ok(register_service_cleanup(&h, &action));
    ok(close_service_cleanup(&receipt, &deadline()));
    let pending = ok(register_service_cleanup(&h, &action));
    let mut exhausted = deadline();
    exhausted.remaining_ms = 0;
    assert_reason(
        &error(close_service_cleanup(&pending, &exhausted)),
        ErrorCode::Unsupported,
        "service graph cleanup deadline is unavailable",
        "service_graph_cleanup_deadline_unavailable",
    );
    assert!(
        Arc::strong_count(&action.close) == 2,
        "owner refusal retains controller"
    );
    ok(close_service_cleanup(&pending, &deadline()));
    ok(close_service_graph(&mut graph, &deadline()));
    assert!(
        calls.load(Ordering::SeqCst) == 3,
        "controller owns bound proof and explicit retry"
    );
}

struct Dropping {
    id: usize,
    h: ServiceHandles,
    log: Arc<Mutex<Vec<usize>>>,
}

impl Drop for Dropping {
    fn drop(&mut self) {
        closed(&error(bound_service(&self.h, ServiceSlot::Tiers)));
        self.log.lock().expect("drop log").push(self.id);
    }
}

impl mc::TierSource for Dropping {
    fn tiers(&self, _: &str, _: &str) -> R<mc::TierProjection> {
        Ok(tier_value())
    }
}

impl ur::TokenSource for Dropping {
    fn snapshot(&self, _: &str) -> R<ucr::TokenSnapshot> {
        Err(sentinel())
    }
}

#[test]
fn g_reverse_owner_release() {
    let (mut graph, h) = graph();
    let log = Arc::new(Mutex::new(Vec::new()));
    ok(bind_service(
        &h,
        BoundService::Tiers(Arc::new(Dropping {
            id: 1,
            h: h.clone(),
            log: log.clone(),
        })),
    ));
    ok(bind_service(
        &h,
        BoundService::Tokens(Arc::new(Dropping {
            id: 2,
            h: h.clone(),
            log: log.clone(),
        })),
    ));
    let weak = ok(bound_service(&h, ServiceSlot::Tiers));
    let events = log.clone();
    ok(register_service_cleanup(
        &h,
        &cleanup(ServiceCleanupPhase::Stores, move |_| {
            events.lock().expect("drop log").push(0);
            Ok(())
        }),
    ));
    ok(close_service_graph(&mut graph, &deadline()));
    assert!(
        *log.lock().expect("drop log") == vec![0, 2, 1],
        "stores before reverse binding drops"
    );
    closed(&probe(&weak));
}

struct ReleaseProbe(ServiceHandles, Arc<AtomicUsize>);

impl Drop for ReleaseProbe {
    fn drop(&mut self) {
        let cleanup = cleanup(ServiceCleanupPhase::Stores, |_| Ok(()));
        let receipt = ok(register_service_cleanup(&self.0, &cleanup));
        ok(close_service_cleanup(&receipt, &deadline()));
        self.1.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn g_cleanup_drop_unlocked() {
    let (_graph, h) = graph();
    let drops = Arc::new(AtomicUsize::new(0));
    let captured = ReleaseProbe(h.clone(), drops.clone());
    let action = cleanup(ServiceCleanupPhase::Stores, move |_| {
        let _resource = &captured;
        Ok(())
    });
    let receipt = ok(register_service_cleanup(&h, &action));
    drop(action);
    ok(close_service_cleanup(&receipt, &deadline()));
    assert!(
        drops.load(Ordering::SeqCst) == 1,
        "controller drops after registry unlock and removal"
    );
}

#[test]
fn g_effect_callbacks() {
    let (mut graph, h) = graph();
    let owner = owner();
    let cases = bindings(&owner);
    assert!(cases.len() == 28, "all slots including custom effect owner");
    for (slot, service) in cases {
        if slot != ServiceSlot::Effects {
            ok(bind_service(&h, service));
        }
    }
    let calls = Arc::new(AtomicUsize::new(0));
    ok(bind_service(
        &h,
        BoundService::Effects(Arc::new(EffectOwner(calls.clone()))),
    ));
    ok(open_service_graph(&mut graph, &deadline()));
    let effect: &dyn it::EffectAuthorization = &h;
    let scope = it::EffectScope {
        project_id: Some("test-project".to_string()),
        task_id: Some("test-task".to_string()),
        workspace_root: None,
        workspace_identity: None,
        resource: Some("test-resource".to_string()),
        runtime_id: None,
        plugin_id: None,
        run_id: Some("test-run".to_string()),
    };
    let evidence = ok(effect.authorize_effect("human:test", "test-operation", &scope));
    assert!(
        evidence.authorization_revision == 17,
        "exact successful owner evidence"
    );
    let mut callbacks = 0;
    ok(effect.with_effect(
        &evidence,
        "human:test",
        "test-operation",
        &scope,
        &mut || {
            callbacks += 1;
            assert!(
                error(ur::TokenSource::snapshot(&h, "test-project")) == sentinel(),
                "borrowed callback may call sibling outside graph locks"
            );
            Ok(())
        },
    ));
    let e = error(effect.with_native_writer(
        &evidence,
        "human:test",
        &scope,
        std::slice::from_ref(&scope),
        &mut || {
            callbacks += 1;
            Err(sentinel())
        },
    ));
    assert!(e == sentinel(), "native callback error unchanged");
    assert!(
        callbacks == 2,
        "same borrowed mutable callbacks each invoked once"
    );
    assert!(
        calls.load(Ordering::SeqCst) == 3,
        "all effect methods use owner"
    );
    ok(close_service_graph(&mut graph, &deadline()));
    closed(&error(effect.with_effect(
        &evidence,
        "human:test",
        "test-operation",
        &scope,
        &mut || {
            callbacks += 1;
            Ok(())
        },
    )));
    closed(&error(effect.with_native_writer(
        &evidence,
        "human:test",
        &scope,
        std::slice::from_ref(&scope),
        &mut || {
            callbacks += 1;
            Err(sentinel())
        },
    )));
    assert!(callbacks == 2, "closed callbacks suppressed");
    assert!(
        calls.load(Ordering::SeqCst) == 3,
        "closed effect owners suppressed"
    );
}

#[test]
fn g_budget_zero() {
    let mut control = ok(service_graph(1));
    ok(close_service_graph(&mut control, &deadline()));
    let e = error(service_graph(0));
    assert!(
        e.code == ErrorCode::InvalidInput,
        "zero rejects before acquisition"
    );
    assert_reason(
        &e,
        ErrorCode::InvalidInput,
        "service graph cleanup budget is invalid",
        "service_graph_cleanup_budget_invalid",
    );
}

#[test]
fn g_budget_one() {
    let (mut graph, h) = graph();
    let action = cleanup(ServiceCleanupPhase::Stores, |_| Ok(()));
    ok(register_service_cleanup(&h, &action));
    assert!(
        Arc::strong_count(&action.close) == 2,
        "one reservation at minimum capacity"
    );
    ok(close_service_graph(&mut graph, &deadline()));
    assert!(
        Arc::strong_count(&action.close) == 1,
        "minimum reservation releases"
    );
}

#[test]
fn g_budget_two() {
    let mut graph = ok(service_graph(2));
    let h = service_handles(&graph);
    let action = cleanup(ServiceCleanupPhase::Stores, |_| Ok(()));
    ok(register_service_cleanup(&h, &action));
    ok(register_service_cleanup(&h, &action));
    assert!(
        Arc::strong_count(&action.close) == 3,
        "both injected reservations used"
    );
    ok(close_service_graph(&mut graph, &deadline()));
    assert!(
        Arc::strong_count(&action.close) == 1,
        "both reservations release"
    );
}

#[test]
fn g_budget_huge() {
    let mut graph = ok(service_graph(usize::MAX));
    assert!(
        close_service_graph(&mut graph, &deadline()).is_ok(),
        "large injected bound does not preallocate or invent a default"
    );
    let e = error(open_service_graph(&mut graph, &deadline()));
    assert!(
        e.code == ErrorCode::Forbidden,
        "large-capacity graph stays closed"
    );
    closed(&e);
}

#[test]
fn g_cleanup_snapshot_removed() {
    let mut graph = ok(service_graph(2));
    let h = service_handles(&graph);
    let calls = Arc::new(AtomicUsize::new(0));
    let first_count = Arc::new(AtomicUsize::new(0));
    let second_count = Arc::new(AtomicUsize::new(0));
    let first_calls = calls.clone();
    let first_seen = first_count.clone();
    let first = ok(register_service_cleanup(
        &h,
        &cleanup(ServiceCleanupPhase::Trees, move |_| {
            first_calls.fetch_add(1, Ordering::SeqCst);
            first_seen.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }),
    ));
    let second_calls = calls.clone();
    let second_seen = second_count.clone();
    ok(register_service_cleanup(
        &h,
        &cleanup(ServiceCleanupPhase::Trees, move |d| {
            second_calls.fetch_add(1, Ordering::SeqCst);
            second_seen.fetch_add(1, Ordering::SeqCst);
            close_service_cleanup(&first, d)
        }),
    ));
    ok(close_service_graph(&mut graph, &deadline()));
    assert!(
        calls.load(Ordering::SeqCst) == 2,
        "removed snapshot registration is not invoked twice"
    );
    assert!(
        first_count.load(Ordering::SeqCst) == 1,
        "first cleanup once"
    );
    assert!(
        second_count.load(Ordering::SeqCst) == 1,
        "second cleanup once"
    );
}

#[test]
fn g_new_forwarding_arguments() {
    use lc::LifecycleService;
    use pr::ProjectService;
    use up::UpdateService;

    struct Commit(u8);
    impl up::NativeLaunchCommit for Commit {
        fn identity(&self) -> &ptr::WorkIdentity {
            panic!("identity must not be called")
        }
        fn commit_run_use(
            &mut self,
            _: &str,
            _: Option<u64>,
            _: &BTreeMap<String, JsonValue>,
        ) -> R<()> {
            panic!("commit must not be called")
        }
    }
    let (mut graph, h, owner) = ready();
    let auth = ppr::GitMetadataAuthority {
        authority_ref: "authority-a".into(),
        owner_agent_id: "owner-b".into(),
        own_branch_ref: "branch-c".into(),
        expected_head: "head-d".into(),
        source_repository_identity: "repo-e".into(),
        copy_worktree_identity: "worktree-f".into(),
        copy_metadata_identity: "metadata-g".into(),
    };
    let copy = pr::WorkerGitCopyRequest {
        repo: Some("repo-h".into()),
        worktree: "worktree-i".into(),
        name: Some("name-j".into()),
        project_id: "project-k".into(),
        owner_agent_id: "owner-l".into(),
        policy: policy(),
        max_bytes: 31,
        deadline: deadline(),
        verified_git_folder: None,
    };
    let handback = pr::WorkerGitHandbackRequest {
        authority: auth.clone(),
        policy: policy(),
        target_ref: "target-m".into(),
        proposed_head: "head-n".into(),
        max_object_bytes: 37,
        max_objects: 41,
        max_history_depth: 43,
        max_steps: 47,
        max_quarantine_bytes: 53,
        deadline: deadline(),
    };
    let release = pr::WorkerGitCopyReleaseRequest {
        authority: auth,
        policy: policy(),
        force: true,
        deadline: deadline(),
    };
    let sync = pr::WorkerGitSyncRequest {
        repo: "repo-o".into(),
        worktree: "worktree-p".into(),
        from: "head-q".into(),
    };
    let refs_scope = scope();
    let installs = vec!["install-y".to_string()];
    let work = vec!["work-z".to_string()];
    let trees = vec!["tree-aa".to_string()];
    let refs_deadline = deadline();
    let refs_claim = ptr::LifecycleClaim {
        interface_revision: "claim-revision".into(),
        schema_version: 1,
        request_id: "claim-request".into(),
        scope: scope(),
        reason_code: "claim-reason".into(),
        data_dir_identity: "claim-data".into(),
        owner_identity: "claim-owner".into(),
        owner_epoch: 63,
        fencing_revision: 65,
        resource_identity: "claim-resource".into(),
        claim_ref: "claim-reference".into(),
    };

    let lease = ppr::LeaseRequest {
        interface_revision: "lease-v1".into(),
        schema_version: 1,
        request_id: "lease-ab".into(),
        scope: scope(),
        reason_code: "lease-ac".into(),
        operation: ppr::LeaseOperation::Acquire,
        lease: ppr::InstallationLease {
            interface_revision: "inner-v1".into(),
            schema_version: 1,
            request_id: "inner-ad".into(),
            scope: scope(),
            reason_code: "inner-ae".into(),
            lease_id: "lease-af".into(),
            runtime_id: "runtime-ag".into(),
            install_id: "install-ah".into(),
            version_identity_ref: "version-ai".into(),
            purpose: ppr::LeasePurpose::RunUse,
            owner_identity: "owner-aj".into(),
            owner_epoch: 59,
            fencing_revision: 61,
            expires_at_utc: std::time::UNIX_EPOCH,
            operation_id: "op-ak".into(),
        },
        expected_fencing_revision: 67,
        expected_install_generation: None,
        work_identity_ref: Some("work-al".into()),
        tree_identity_ref: Some("tree-am".into()),
        deadline: deadline(),
    };
    let mut commit = Commit(73);
    let commit_address = std::ptr::from_mut(&mut commit) as *mut ();
    let results = [
        error(h.prepare_worker_git_copy(&copy)),
        error(h.hand_back_worker_git(&handback)),
        error(h.release_worker_git_copy(&release)),
        error(h.sync_worker_git(&sync)),
        error(h.resolve_native_owner_refs(
            &refs_scope,
            "runtime-aq",
            &installs,
            &work,
            &trees,
            Some(&refs_claim),
            &refs_deadline,
        )),
        error(h.lease_for_launch(&lease, &mut commit)),
    ];
    assert!(results.len() == 6, "all newly unwaived methods");
    for result in results {
        assert!(result == sentinel(), "owner error forwarded unchanged");
    }
    let expected = vec![
        format!("prepare:{copy:?}"),
        format!("handback:{handback:?}"),
        format!("release:{release:?}"),
        format!("sync:{sync:?}"),
        format!(
            "refs:{refs_scope:?}:{:?}:{installs:?}:{work:?}:{trees:?}:{:?}:{refs_deadline:?}",
            "runtime-aq",
            Some(&refs_claim)
        ),
        format!("launch:{lease:?}:{commit_address:p}"),
    ];
    assert!(
        *owner.1.lock().expect("record calls") == expected,
        "each owner receives every argument and the original capability"
    );
    assert!(
        owner.0.load(Ordering::SeqCst) == 6,
        "each owner invoked once"
    );
    assert!(commit.0 == 73, "original capability preserved");
    ok(close_service_graph(&mut graph, &deadline()));
}
