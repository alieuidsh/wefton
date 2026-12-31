use super::*;
use crate::usage_reading::TokenSource;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use wefton_contracts::{
    platform_records::{ClockEvidence, PlatformDeadline},
    usage_records::TokenSnapshot,
};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
struct Owner(Arc<AtomicUsize>);
impl TokenSource for Owner {
    fn snapshot(&self, _: &str) -> Result<TokenSnapshot, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(graph_error(ErrorCode::IoError, "owner", "owner"))
    }
}
fn deadline() -> PlatformDeadline {
    PlatformDeadline {
        operation_id: "op".into(),
        phase: "open".into(),
        remaining_ms: 1,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Unconfirmed,
    }
}
fn fixture() -> (ServiceGraph, ServiceHandles, Arc<AtomicUsize>) {
    let mut graph = service_graph(1).unwrap();
    let handles = service_handles(&graph);
    let calls = Arc::new(AtomicUsize::new(0));
    bind_service(
        &handles,
        BoundService::Tokens(Arc::new(Owner(calls.clone()))),
    )
    .unwrap();
    crate::full_slot_fixture::fill(&handles, Some(ServiceSlot::Tokens));
    let hook: ServiceOpenRecoveryAction = Arc::new(|_| Ok(()));
    register_service_open_recovery(&handles, &hook).unwrap();
    open_service_graph(&mut graph, &deadline()).unwrap();
    (graph, handles, calls)
}
#[test]
fn g_busy() {
    let (g, h, calls) = fixture();
    let registry_guard = g._state._registry.lock().unwrap();
    let error = h.snapshot("project").unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(error.message, "service graph registry is busy");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        error,
        graph_error(
            ErrorCode::Conflict,
            "service graph registry is busy",
            "service_graph_busy"
        )
    );
    drop(registry_guard);
    assert_eq!(h.snapshot("project").unwrap_err().code, ErrorCode::IoError);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        h.snapshot("project").unwrap_err(),
        graph_error(ErrorCode::IoError, "owner", "owner")
    );
}
#[test]
fn g_poison() {
    let (g, h, calls) = fixture();
    let state = g._state.clone();
    assert_eq!(
        h.snapshot("project").unwrap_err(),
        graph_error(ErrorCode::IoError, "owner", "owner")
    );
    calls.store(0, Ordering::SeqCst);
    let _ = std::thread::spawn(move || {
        let _guard = state._registry.lock().unwrap();
        panic!("poison fixture");
    })
    .join();
    let error = h.snapshot("project").unwrap_err();
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
    assert_eq!(error.message, "service graph registry is unavailable");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        error,
        graph_error(
            ErrorCode::IntegrityFailure,
            "service graph registry is unavailable",
            "service_graph_registry_unavailable"
        )
    );
}
#[rustfmt::skip]
fn recovery_flush_request() -> wefton_contracts::platform_recovery_records::RecoveryFlushRequest { wefton_contracts::platform_recovery_records::RecoveryFlushRequest { interface_revision: "record-interface_revision".to_string(), schema_version: 19, request_id: "record-request_id".to_string(), scope: wefton_contracts::platform_records::PlatformScope { os: "record-scope-os".to_string(), user_identity: "record-scope-user_identity".to_string(), data_dir_identity: "record-scope-data_dir_identity".to_string(), project_id: Some("record-scope-project_id".to_string()) }, reason_code: "record-reason_code".to_string(), event_id: "record-event_id".to_string(), owner_epoch: 22, work_ids: vec!["record-work_ids-item".to_string()], stop_intent_revision: 66, notice_deadline: Some(wefton_contracts::platform_records::PlatformDeadline { operation_id: "record-notice_deadline-operation_id".to_string(), phase: "record-notice_deadline-phase".to_string(), remaining_ms: 42, absolute_not_after_utc: Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(76)), clock_evidence: wefton_contracts::platform_records::ClockEvidence::Verified }), deadline: wefton_contracts::platform_records::PlatformDeadline { operation_id: "record-deadline-operation_id".to_string(), phase: "record-deadline-phase".to_string(), remaining_ms: 25, absolute_not_after_utc: Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(59)), clock_evidence: wefton_contracts::platform_records::ClockEvidence::Verified }, cancel_ref: "record-cancel_ref".to_string() } }
#[test]
fn g_close_priority() {
    let (g, h, calls) = fixture();
    let _guard = g._state._registry.lock().unwrap();
    g._state._closing.store(true, Ordering::Release);
    assert_eq!(
        h.snapshot("project").unwrap_err().message,
        "service graph is closed"
    );
    let mut closure = || Ok(());
    let error = with_recovery_call(&h, &mut closure).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let recovery =
        crate::recovery::RecoveryService::flush(&h, &recovery_flush_request()).unwrap_err();
    assert_eq!(recovery.code, ErrorCode::Unsupported);
    assert_eq!(
        recovery.details,
        std::collections::BTreeMap::from([(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String(
                "recovery_services_unavailable".into()
            )
        )])
    );
}
#[test]
fn g_guard_error_unwind() {
    let (g, h, _) = fixture();
    let (owner, guard) = compose_admission::admit(&h, ServiceSlot::Tokens).unwrap();
    assert_eq!(g._state._active_calls.load(Ordering::Acquire), 1);
    drop(owner);
    drop(guard);
    assert_eq!(g._state._active_calls.load(Ordering::Acquire), 0);
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let (_owner, _guard) = compose_admission::admit(&h, ServiceSlot::Tokens).unwrap();
        panic!("unwind fixture");
    }));
    assert_eq!(g._state._active_calls.load(Ordering::Acquire), 0);
    assert!(g._state._registry.try_lock().is_ok());
    assert_eq!(h.snapshot("project").unwrap_err().code, ErrorCode::IoError);
    assert_eq!(g._state._active_calls.load(Ordering::Acquire), 0);
    struct PanicOwner;
    impl TokenSource for PanicOwner {
        fn snapshot(&self, _: &str) -> Result<TokenSnapshot, WeftonError> {
            panic!("owner unwind")
        }
    }
    let mut g = service_graph(1).unwrap();
    let h = service_handles(&g);
    bind_service(&h, BoundService::Tokens(Arc::new(PanicOwner))).unwrap();
    crate::full_slot_fixture::fill(&h, Some(ServiceSlot::Tokens));
    let hook: ServiceOpenRecoveryAction = Arc::new(|_| Ok(()));
    register_service_open_recovery(&h, &hook).unwrap();
    open_service_graph(&mut g, &deadline()).unwrap();
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| h.snapshot("project"))).is_err()
    );
    assert_eq!(g._state._active_calls.load(Ordering::Acquire), 0);
    assert!(g._state._registry.try_lock().is_ok());
}

#[test]
fn n01_profile_requires_review_and_rejects_absent_skills() {
    let mut graph = service_graph_with_profile(1, ServiceGraphProfile::N01).unwrap();
    let handles = service_handles(&graph);
    let missing = bound_service(&handles, ServiceSlot::Skills).err().unwrap();
    assert_eq!(
        missing.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "slot_absent_in_profile".into()
        ))
    );
    assert_eq!(
        missing.details["slot"],
        wefton_foundation::core_error::JsonValue::String("Skills".into())
    );
    assert!(open_service_graph(&mut graph, &deadline()).is_err());
    let m = crate::full_slot_fixture::new_mock();
    for service in [
        BoundService::Agents(m.clone()),
        BoundService::Sessions(m.clone()),
        BoundService::Messages(m.clone()),
        BoundService::Projects(m.clone()),
        BoundService::Usage(m.clone()),
        BoundService::Models(m.clone()),
        BoundService::Plugins(m.clone()),
        BoundService::Lifecycle(m.clone()),
        BoundService::Isolation(m.clone()),
        BoundService::Recovery(m.clone()),
        BoundService::Policy(m.clone()),
        BoundService::Intake(m.clone()),
        BoundService::BatchCheck(m.clone()),
        BoundService::Authorization(m.clone()),
        BoundService::MessageRecovery(m.clone()),
        BoundService::Effects(m.clone()),
        BoundService::Maintenance(m.clone()),
    ] {
        bind_service(&handles, service).unwrap();
    }
    assert!(open_service_graph(&mut graph, &deadline()).is_err());
    bind_service(&handles, BoundService::Review(m.clone())).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let hook: ServiceOpenRecoveryAction = Arc::new(move |_| {
        count.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });
    register_service_open_recovery(&handles, &hook).unwrap();
    open_service_graph(&mut graph, &deadline()).unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(bound_service(&handles, ServiceSlot::Sessions).is_ok());
    let absent = bind_service(&handles, BoundService::Skills(m)).unwrap_err();
    assert_eq!(absent, missing);
    let mut full = service_graph(1).unwrap();
    assert!(open_service_graph(&mut full, &deadline()).is_err());
}
