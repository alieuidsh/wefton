#[path = "u_n01_graph_owner_support/mod.rs"]
pub mod support;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Barrier, Mutex};
use support::*;
use wefton_feature_ports::compose::{
    ServiceOpenRecoveryAction, bound_service, close_service_cleanup, close_service_graph,
    register_service_cleanup, register_service_open_recovery, service_effect, with_recovery_call,
};

#[test]
fn g_bound_each() {
    let (_graph, h) = graph();
    let owner = owner();
    let cases = bindings(&owner);
    assert!(cases.len() == 28, "all declared slots");
    for (slot, service) in cases {
        ok(bind_service(&h, service));
        let proxy = ok(bound_service(&h, slot.clone()));
        assert!(
            same_variant(&proxy, &slot),
            "proxy preserves the requested variant"
        );
    }
    assert!(
        owner.0.load(Ordering::SeqCst) == 0,
        "binding invokes no owner"
    );
}

#[test]
fn g_missing_each() {
    let (_graph, h) = graph();
    let owner = owner();
    let cases = bindings(&owner);
    assert!(cases.len() == 28, "all declared slots");
    for (slot, service) in cases {
        let (_control_graph, control) = graph();
        ok(bind_service(&control, service));
        let bound = ok(bound_service(&control, slot.clone()));
        assert!(
            same_variant(&bound, &slot),
            "accepted single-slot lookup control"
        );
        let e = error(bound_service(&h, slot.clone()));
        assert!(e.code == ErrorCode::NotFound, "unbound slot code");
        assert!(
            e.message == format!("service slot {slot:?} is not bound"),
            "slot name"
        );
        assert!(e.details.is_empty(), "unbound slot has no invented reason");
        let forwarded = probe(&proxy(&h, &slot));
        assert!(
            forwarded == e,
            "unbound forwarding preserves the named lookup refusal"
        );
    }
    assert!(
        owner.0.load(Ordering::SeqCst) == 0,
        "missing slots invoke no owner"
    );
}

#[test]
fn g_duplicate_each() {
    let (mut graph, h) = graph();
    let first = owner();
    let second = owner();
    let cases = bindings(&first)
        .into_iter()
        .zip(bindings(&second))
        .collect::<Vec<_>>();
    assert!(cases.len() == 28, "all declared slots");
    for ((slot, service), (_, replacement)) in cases {
        ok(bind_service(&h, service));
        assert!(
            same_variant(&ok(bound_service(&h, slot.clone())), &slot),
            "first bound"
        );
        let e = error(bind_service(&h, replacement));
        assert!(e.code == ErrorCode::Conflict, "duplicate slot code");
        assert!(
            e.message == format!("service slot {slot:?} is already bound"),
            "slot name"
        );
        assert!(e.details.is_empty(), "duplicate has no invented reason");
    }
    assert!(
        Arc::strong_count(&first) == 29,
        "every first owner reference stays bound"
    );
    assert!(
        Arc::strong_count(&second) == 1,
        "no replacement owner retained"
    );
    ok(open_service_graph(&mut graph, &deadline()));
    let slots = bindings(&first);
    assert!(slots.len() == 28, "all original owners");
    for (slot, _) in slots {
        assert!(
            probe(&proxy(&h, &slot)) == sentinel(),
            "first owner forwarded"
        );
    }
    assert!(
        first.0.load(Ordering::SeqCst) == 28,
        "first owners receive calls"
    );
    assert!(
        second.0.load(Ordering::SeqCst) == 0,
        "replacement owners never called"
    );
}

#[test]
fn g_not_ready_each() {
    let (_control, control, control_owner) = ready();
    let controls = bindings(&control_owner);
    assert!(controls.len() == 28, "all accepted controls");
    for (slot, _) in controls {
        assert!(
            probe(&proxy(&control, &slot)) == sentinel(),
            "accepted ready control"
        );
    }
    let (_graph, h, owner) = bound_graph(16);
    let cases = bindings(&owner);
    assert!(cases.len() == 28, "all declared slots");
    for (slot, _) in cases {
        let proxy = ok(bound_service(&h, slot.clone()));
        assert!(
            same_variant(&proxy, &slot),
            "construction lookup accepts a present slot"
        );
        assert_reason(
            &probe(&proxy),
            ErrorCode::Forbidden,
            "service graph recovery is incomplete",
            "service_graph_not_ready",
        );
    }
    assert!(
        owner.0.load(Ordering::SeqCst) == 0,
        "construction makes no owner call"
    );
}

#[test]
fn g_proxy_no_retain() {
    let (mut graph, h) = graph();
    let owner = owner();
    let cases = bindings(&owner);
    let mut proxies = Vec::new();
    assert!(cases.len() == 28, "all declared slots");
    for (slot, service) in cases {
        ok(bind_service(&h, service));
        let proxy = ok(bound_service(&h, slot.clone()));
        assert!(same_variant(&proxy, &slot), "weak proxy variant");
        proxies.push((slot, proxy.clone()));
    }
    assert!(
        Arc::strong_count(&owner) == 29,
        "proxy reads/clones retain no raw owner"
    );
    ok(open_service_graph(&mut graph, &deadline()));
    ok(close_service_graph(&mut graph, &deadline()));
    assert!(
        Arc::strong_count(&owner) == 1,
        "explicit close releases raw owners"
    );
    drop(graph);
    assert!(
        Arc::strong_count(&owner) == 1,
        "all raw graph owners released"
    );
    assert!(proxies.len() == 28, "all retained weak proxies");
    for (slot, proxy) in proxies {
        let e = probe(&proxy);
        if slot == ServiceSlot::Recovery {
            assert!(
                e.code == ErrorCode::Unsupported,
                "recovery expiry exception"
            );
            let reason = JsonValue::String("recovery_services_unavailable".to_string());
            assert!(
                e.details.get("reason") == Some(&reason),
                "published recovery reason"
            );
        } else {
            assert_reason(
                &e,
                ErrorCode::Forbidden,
                "service graph is closed",
                "service_graph_closed",
            );
        }
        assert_reason(
            &error(bound_service(&h, slot)),
            ErrorCode::Forbidden,
            "service graph is closed",
            "service_graph_closed",
        );
    }
    assert!(
        owner.0.load(Ordering::SeqCst) == 0,
        "expired proxies never reach owners"
    );
}

#[test]
fn g_bind_expired() {
    let (graph, h) = graph();
    let owner = owner();
    ok(bind_service(&h, BoundService::Models(owner.clone())));
    assert!(
        Arc::strong_count(&owner) == 2,
        "accepted binding retains the owner"
    );
    drop(graph);
    let e = error(bind_service(&h, BoundService::Models(owner.clone())));
    assert_reason(
        &e,
        ErrorCode::Forbidden,
        "service graph is closed",
        "service_graph_closed",
    );
    assert!(
        Arc::strong_count(&owner) == 1,
        "expired binding retains no owner"
    );
}

#[test]
fn g_recovery_expired() {
    let (graph, h) = graph();
    let owner = owner();
    ok(bind_service(&h, BoundService::Recovery(owner.clone())));
    let bound = ok(bound_service(&h, ServiceSlot::Recovery));
    let BoundService::Recovery(proxy) = bound else {
        panic!("recovery proxy variant");
    };
    assert_reason(
        &error(proxy.flush(&flush())),
        ErrorCode::Forbidden,
        "service graph recovery is incomplete",
        "service_graph_not_ready",
    );
    drop(graph);
    let reconcile = reconcile();
    let errors = [
        error(proxy.flush(&flush())),
        error(proxy.reconcile(&reconcile)),
    ];
    assert!(errors.len() == 2, "both recovery entry points");
    for e in errors {
        assert!(
            e.code == ErrorCode::Unsupported,
            "recovery expiry exception"
        );
        let reason = JsonValue::String("recovery_services_unavailable".to_string());
        assert!(
            e.details.get("reason") == Some(&reason),
            "published recovery reason"
        );
    }
    assert!(
        owner.0.load(Ordering::SeqCst) == 0,
        "recovery expiry has no owner accesses"
    );
}

#[test]
fn g_forward_all() {
    let (mut graph, h, owner) = ready();
    let cases = bindings(&owner);
    assert!(cases.len() == 28, "all forwarding traits");
    for (i, (slot, _)) in cases.into_iter().enumerate() {
        assert!(
            probe(&ok(bound_service(&h, slot))) == sentinel(),
            "exact owner carrier"
        );
        assert!(
            owner.0.load(Ordering::SeqCst) == i + 1,
            "one owner invocation per call"
        );
    }
    ok(close_service_graph(&mut graph, &deadline()));
    assert!(
        Arc::strong_count(&owner) == 1,
        "returned errors release every call guard"
    );
}

#[test]
fn g_closed_each() {
    let (mut graph, h, owner) = ready();
    let slots = bindings(&owner);
    assert!(slots.len() == 28, "all lifetime cases");
    for (slot, _) in &slots {
        assert!(probe(&proxy(&h, slot)) == sentinel(), "accepted open call");
    }
    ok(close_service_graph(&mut graph, &deadline()));
    for (slot, _) in slots {
        let e = probe(&proxy(&h, &slot));
        if slot == ServiceSlot::Recovery {
            unavailable_recovery(&e);
        } else {
            closed(&e);
        }
        closed(&error(bound_service(&h, slot)));
    }
    assert!(
        owner.0.load(Ordering::SeqCst) == 28,
        "closed calls have no owner access"
    );
    ok(close_service_graph(&mut graph, &deadline()));
    closed(&error(open_service_graph(&mut graph, &deadline())));
    closed(&error(bind_service(&h, BoundService::Tiers(owner.clone()))));
}

#[test]
fn g_recovery_closed() {
    let lifetimes = [false, true];
    assert!(lifetimes.len() == 2, "close and expiry independently");
    for expire in lifetimes {
        let (mut graph, h, owner) = ready();
        let BoundService::Recovery(proxy) = ok(bound_service(&h, ServiceSlot::Recovery)) else {
            panic!("recovery variant");
        };
        assert!(error(proxy.flush(&flush())) == sentinel(), "flush control");
        assert!(
            error(proxy.reconcile(&reconcile())) == sentinel(),
            "reconcile control"
        );
        let retained = if expire {
            drop(graph);
            None
        } else {
            ok(close_service_graph(&mut graph, &deadline()));
            Some(graph)
        };
        unavailable_recovery(&error(proxy.flush(&flush())));
        unavailable_recovery(&error(proxy.reconcile(&reconcile())));
        assert!(
            owner.0.load(Ordering::SeqCst) == 2,
            "no recovery access after lifetime"
        );
        drop(retained);
    }
}

#[test]
fn g_direct_recovery() {
    let (mut graph, h, _) = ready();
    let mut calls = 0;
    assert!(
        ok(with_recovery_call(&h, &mut || {
            calls += 1;
            Ok(17)
        })) == 17,
        "same value"
    );
    let result: R<()> = with_recovery_call(&h, &mut || {
        calls += 1;
        Err(sentinel())
    });
    assert!(error(result) == sentinel(), "same direct error");
    assert!(calls == 2, "direct body once per admission");
    let (_held, held, _) = bound_graph(1);
    let e = error(with_recovery_call(&held, &mut || {
        calls += 1;
        Ok(())
    }));
    assert_reason(
        &e,
        ErrorCode::Forbidden,
        "service graph recovery is incomplete",
        "service_graph_not_ready",
    );
    let (_missing, missing) = support::graph();
    let e = error(with_recovery_call(&missing, &mut || {
        calls += 1;
        Ok(())
    }));
    assert!(
        e.code == ErrorCode::NotFound,
        "missing direct recovery slot"
    );
    assert!(
        e.message == "service slot Recovery is not bound",
        "exact recovery slot"
    );
    assert!(e.details.is_empty(), "no invented slot reason");
    ok(close_service_graph(&mut graph, &deadline()));
    unavailable_recovery(&error(with_recovery_call(&h, &mut || {
        calls += 1;
        Ok(())
    })));
    drop(graph);
    unavailable_recovery(&error(with_recovery_call(&h, &mut || {
        calls += 1;
        Ok(())
    })));
    assert!(calls == 2, "all direct refusals suppress body");
}

#[test]
fn g_guard_error_unwind() {
    let modes = [0, 1, 2];
    assert!(modes.len() == 3, "return error and unwind");
    for mode in modes {
        let (mut graph, h, owner) = tier_graph(move |project, actor| {
            assert!(project == "test-project", "forwarded project argument");
            assert!(actor == "human:test", "forwarded actor argument");
            match mode {
                0 => Ok(tier_value()),
                1 => Err(sentinel()),
                _ => panic!("owner unwind"),
            }
        });
        let result = catch_unwind(AssertUnwindSafe(|| {
            mc::TierSource::tiers(&h, "test-project", "human:test")
        }));
        match (mode, result) {
            (0, Ok(Ok(value))) => assert!(value == tier_value(), "same owner success"),
            (1, Ok(Err(e))) => assert!(e == sentinel(), "same owner failure"),
            (2, Err(_)) => {}
            _ => panic!("expected owner outcome"),
        }
        let direct = catch_unwind(AssertUnwindSafe(|| {
            with_recovery_call(&h, &mut || -> R<()> {
                panic!("direct body unwind");
            })
        }));
        assert!(direct.is_err(), "controlled direct unwind");
        ok(close_service_graph(&mut graph, &deadline()));
        assert!(
            Arc::strong_count(&owner) == 1,
            "both guards leave owners releasable"
        );
    }
}

#[test]
fn g_inflight_reentrant() {
    let entered = Arc::new(Barrier::new(2));
    let resume = Arc::new(Barrier::new(2));
    let weak_handles = Arc::new(Mutex::new(None::<ServiceHandles>));
    let captured = weak_handles.clone();
    let enter = entered.clone();
    let leave = resume.clone();
    let (mut graph, h, owner) = tier_graph(move |_, _| {
        let handles = match &*captured.lock().expect("test handle cell") {
            Some(h) => h.clone(),
            None => panic!("installed weak handle"),
        };
        assert!(
            error(ur::TokenSource::snapshot(&handles, "test-project")) == sentinel(),
            "nested sibling call outside registry and effect locks"
        );
        enter.wait();
        leave.wait();
        Ok(tier_value())
    });
    *weak_handles.lock().expect("test handle cell") = Some(h.clone());
    let stores = Arc::new(AtomicUsize::new(0));
    let count = stores.clone();
    ok(register_service_cleanup(
        &h,
        &cleanup(ServiceCleanupPhase::Stores, move |_| {
            count.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }),
    ));
    std::thread::scope(|scope| {
        let call = scope.spawn(|| mc::TierSource::tiers(&h, "test-project", "human:test"));
        entered.wait();
        assert_reason(
            &error(close_service_graph(&mut graph, &deadline())),
            ErrorCode::Conflict,
            "service graph has active calls",
            "service_graph_calls_in_flight",
        );
        assert!(
            stores.load(Ordering::SeqCst) == 0,
            "stores retained during outer call"
        );
        assert!(Arc::strong_count(&owner) == 28, "all other owners retained");
        resume.wait();
        assert!(
            ok(call.join().expect("test owner thread")) == tier_value(),
            "nested outcome"
        );
    });
    ok(close_service_graph(&mut graph, &deadline()));
    assert!(
        stores.load(Ordering::SeqCst) == 1,
        "store released after outer guard"
    );
    assert!(
        Arc::strong_count(&owner) == 1,
        "owners released after guard"
    );
}

#[test]
fn g_before_effect() {
    let (mut graph, h, _) = ready();
    let effects = AtomicUsize::new(0);
    assert!(
        ok(service_effect(&h, &mut || {
            effects.fetch_add(1, Ordering::SeqCst);
            Ok(23)
        })) == 23,
        "accepted leaf control"
    );
    let entered = Barrier::new(2);
    let resume = Barrier::new(2);
    std::thread::scope(|scope| {
        let call = scope.spawn(|| {
            with_recovery_call(&h, &mut || {
                entered.wait();
                resume.wait();
                service_effect(&h, &mut || {
                    effects.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                })
            })
        });
        entered.wait();
        assert_reason(
            &error(close_service_graph(&mut graph, &deadline())),
            ErrorCode::Conflict,
            "service graph has active calls",
            "service_graph_calls_in_flight",
        );
        resume.wait();
        closed(&error(call.join().expect("paused recovery thread")));
    });
    assert!(
        effects.load(Ordering::SeqCst) == 1,
        "admitted call cannot start post-fence leaf"
    );
    ok(close_service_graph(&mut graph, &deadline()));
    drop(graph);
    closed(&error(service_effect(&h, &mut || {
        effects.fetch_add(1, Ordering::SeqCst);
        Ok(())
    })));
    assert!(
        effects.load(Ordering::SeqCst) == 1,
        "expired leaf suppressed"
    );
}

#[test]
fn g_effect_busy() {
    let (mut graph, h) = graph();
    assert!(ok(service_effect(&h, &mut || Ok(17))) == 17, "leaf control");
    let mut calls = 0;
    let failed: R<()> = service_effect(&h, &mut || {
        calls += 1;
        Err(sentinel())
    });
    assert!(error(failed) == sentinel(), "leaf error unchanged");
    assert!(calls == 1, "failed leaf invoked exactly once");
    let entered = Barrier::new(2);
    let resume = Barrier::new(2);
    let cleanups = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let leaf = scope.spawn(|| {
            service_effect(&h, &mut || {
                entered.wait();
                resume.wait();
                Ok(23)
            })
        });
        entered.wait();
        assert_reason(
            &error(service_effect(&h, &mut || {
                cleanups.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })),
            ErrorCode::Conflict,
            "service graph effect boundary is busy",
            "service_graph_effect_busy",
        );
        assert_reason(
            &error(close_service_graph(&mut graph, &deadline())),
            ErrorCode::Conflict,
            "service graph has active calls",
            "service_graph_calls_in_flight",
        );
        let owner = owner();
        ok(bind_service(&h, BoundService::Tiers(owner)));
        assert!(
            cleanups.load(Ordering::SeqCst) == 0,
            "busy leaf was not started"
        );
        resume.wait();
        assert!(
            ok(leaf.join().expect("leaf thread")) == 23,
            "first leaf finishes"
        );
    });
    ok(close_service_graph(&mut graph, &deadline()));
}

#[test]
fn g_open_required_each() {
    let (mut control, _, owner) = ready();
    ok(open_service_graph(&mut control, &deadline()));
    let slots = bindings(&owner);
    assert!(slots.len() == 28, "every required slot");
    for (absent, _) in slots {
        let (mut graph, h) = graph();
        let others = bindings(&owner);
        assert!(others.len() == 28, "all candidates minus one");
        for (slot, service) in others {
            if slot != absent {
                ok(bind_service(&h, service));
            }
        }
        let e = error(open_service_graph(&mut graph, &deadline()));
        assert!(e.code == ErrorCode::NotFound, "open requires every slot");
        assert!(
            e.message == format!("service slot {absent:?} is not bound"),
            "exact missing slot"
        );
        assert!(e.details.is_empty(), "missing open has no reason");
    }
    assert!(
        owner.0.load(Ordering::SeqCst) == 0,
        "open never invokes service owners"
    );
}

#[test]
fn g_open_hooks() {
    let (mut graph, h, owner) = bound_graph(3);
    let events = Arc::new(Mutex::new(Vec::new()));
    let failed = Arc::new(AtomicUsize::new(0));
    let indices = [1, 2, 3];
    assert!(indices.len() == 3, "three ordered recovery hooks");
    for index in indices {
        let events = events.clone();
        let failed = failed.clone();
        let handle = h.clone();
        let hook: ServiceOpenRecoveryAction = Arc::new(move |d| {
            assert!(*d == deadline(), "unchanged recovery deadline");
            events.lock().expect("hook log").push(index);
            assert_reason(
                &probe(&proxy(&handle, &ServiceSlot::Tiers)),
                ErrorCode::Forbidden,
                "service graph recovery is incomplete",
                "service_graph_not_ready",
            );
            if index == 2 && failed.fetch_add(1, Ordering::SeqCst) == 0 {
                Err(sentinel())
            } else {
                Ok(())
            }
        });
        ok(register_service_open_recovery(&h, &hook));
    }
    assert!(
        error(open_service_graph(&mut graph, &deadline())) == sentinel(),
        "original hook error"
    );
    assert!(
        *events.lock().expect("hook log") == vec![1, 2],
        "failure keeps later hooks dormant"
    );
    assert!(
        owner.0.load(Ordering::SeqCst) == 0,
        "failed recovery never publishes ready"
    );
    ok(open_service_graph(&mut graph, &deadline()));
    assert!(
        *events.lock().expect("hook log") == vec![1, 2, 2, 3],
        "only retained hooks retried"
    );
    assert!(
        probe(&proxy(&h, &ServiceSlot::Tiers)) == sentinel(),
        "recovered graph admits"
    );
    let repeat: ServiceOpenRecoveryAction = Arc::new(|_| Ok(()));
    ok(register_service_open_recovery(&h, &repeat));
    assert_reason(
        &probe(&proxy(&h, &ServiceSlot::Tiers)),
        ErrorCode::Forbidden,
        "service graph recovery is incomplete",
        "service_graph_not_ready",
    );
    ok(open_service_graph(&mut graph, &deadline()));
    ok(close_service_graph(&mut graph, &deadline()));
    closed(&error(register_service_open_recovery(&h, &repeat)));
}

#[test]
fn g_open_reentrant() {
    let (mut graph, h, _) = bound_graph(2);
    let late = Arc::new(AtomicUsize::new(0));
    let count = late.clone();
    let next: ServiceOpenRecoveryAction = Arc::new(move |_| {
        count.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });
    let handle = h.clone();
    let hook: ServiceOpenRecoveryAction =
        Arc::new(move |_| register_service_open_recovery(&handle, &next));
    ok(register_service_open_recovery(&h, &hook));
    assert_reason(
        &error(open_service_graph(&mut graph, &deadline())),
        ErrorCode::Forbidden,
        "service graph recovery is incomplete",
        "service_graph_not_ready",
    );
    assert!(
        late.load(Ordering::SeqCst) == 0,
        "new hook retains readiness hold"
    );
    ok(open_service_graph(&mut graph, &deadline()));
    assert!(
        late.load(Ordering::SeqCst) == 1,
        "new hook completed on explicit retry"
    );
}

#[test]
fn g_cleanup_capacity() {
    let mut large = ok(service_graph(usize::MAX));
    ok(close_service_graph(&mut large, &deadline()));
    assert_reason(
        &error(service_graph(0)),
        ErrorCode::InvalidInput,
        "service graph cleanup budget is invalid",
        "service_graph_cleanup_budget_invalid",
    );
    let (mut graph, h) = graph();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let action = cleanup(ServiceCleanupPhase::Stores, move |_| {
        count.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });
    let first = ok(register_service_cleanup(&h, &action));
    assert!(
        Arc::strong_count(&action.close) == 2,
        "successful reservation owns a clone"
    );
    assert_reason(
        &error(register_service_cleanup(&h, &action)),
        ErrorCode::LimitExceeded,
        "service graph cleanup registry is full",
        "service_graph_cleanup_limit",
    );
    let hook: ServiceOpenRecoveryAction = Arc::new(|_| Ok(()));
    assert_reason(
        &error(register_service_open_recovery(&h, &hook)),
        ErrorCode::LimitExceeded,
        "service graph cleanup registry is full",
        "service_graph_cleanup_limit",
    );
    assert!(
        Arc::strong_count(&action.close) == 2,
        "refusal does not retain borrowed action"
    );
    assert!(
        Arc::strong_count(&hook) == 1,
        "full registry does not clone hook"
    );
    ok(close_service_cleanup(&first, &deadline()));
    assert!(
        Arc::strong_count(&action.close) == 1,
        "success removes owned controller"
    );
    let second = ok(register_service_cleanup(&h, &action));
    ok(close_service_cleanup(&first, &deadline()));
    assert!(
        calls.load(Ordering::SeqCst) == 1,
        "stale receipt cannot close replacement"
    );
    ok(close_service_cleanup(&second, &deadline()));
    ok(register_service_open_recovery(&h, &hook));
    assert_reason(
        &error(register_service_cleanup(&h, &action)),
        ErrorCode::LimitExceeded,
        "service graph cleanup registry is full",
        "service_graph_cleanup_limit",
    );
    ok(close_service_graph(&mut graph, &deadline()));
    assert!(
        Arc::strong_count(&hook) == 1,
        "close releases unopened hook without running it"
    );
    closed(&error(register_service_cleanup(&h, &action)));
    drop(graph);
    ok(close_service_cleanup(&second, &deadline()));
    closed(&error(register_service_open_recovery(&h, &hook)));
    closed(&error(register_service_cleanup(&h, &action)));
    assert!(
        calls.load(Ordering::SeqCst) == 2,
        "exact local cleanup count"
    );
}
