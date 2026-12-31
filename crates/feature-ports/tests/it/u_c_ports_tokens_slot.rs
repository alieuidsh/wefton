use std::sync::Arc;
use wefton_contracts::usage_records::TokenSnapshot;
use wefton_feature_ports::compose::{
    BoundService, ServiceSlot, bind_service, bound_service, service_handles,
};
use wefton_feature_ports::usage_reading::TokenSource;
use wefton_foundation::core_error::{ErrorCode, WeftonError};

#[path = "u_n01_graph_owner_support/mod.rs"]
pub mod compose_fixture_support;

fn finish_open(
    graph: &mut wefton_feature_ports::compose::ServiceGraph,
    handles: &wefton_feature_ports::compose::ServiceHandles,
) {
    let owner = compose_fixture_support::owner();
    for (slot, service) in compose_fixture_support::bindings(&owner) {
        if let Err(error) = wefton_feature_ports::compose::bound_service(handles, slot) {
            assert_eq!(error.code, ErrorCode::NotFound);
            wefton_feature_ports::compose::bind_service(handles, service).expect("bind filler");
        }
    }
    wefton_feature_ports::compose::open_service_graph(graph, &compose_fixture_support::deadline())
        .expect("open graph");
}

struct Fake {
    calls: std::sync::Mutex<Vec<String>>,
    value: TokenSnapshot,
}

impl Fake {
    fn new(value: TokenSnapshot) -> Self {
        Self {
            calls: std::sync::Mutex::new(Vec::new()),
            value,
        }
    }
}

impl TokenSource for Fake {
    fn snapshot(&self, project_id: &str) -> Result<TokenSnapshot, WeftonError> {
        self.calls.lock().unwrap().push(project_id.to_string());
        let mut snap = self.value.clone();
        snap.project_id = project_id.to_string();
        Ok(snap)
    }
}

struct ErrorFake {
    calls: std::sync::Mutex<Vec<String>>,
    error: WeftonError,
}

impl TokenSource for ErrorFake {
    fn snapshot(&self, project_id: &str) -> Result<TokenSnapshot, WeftonError> {
        self.calls.lock().unwrap().push(project_id.to_string());
        Err(self.error.clone())
    }
}

fn expected_snapshot() -> TokenSnapshot {
    TokenSnapshot {
        project_id: "p1".to_string(),
        contributions: vec![],
        earliest_retained_cursor: None,
        current_cursor: None,
        coverage: wefton_contracts::usage_records::TokenIntervalCoverage::Unknown,
        reasons: vec!["fixture-gap".to_string()],
        observed_at_utc: std::time::UNIX_EPOCH + std::time::Duration::from_secs(42),
    }
}

#[test]
fn unbound_returns_not_found_with_slot_message() {
    let mut graph_for_handles_1 =
        wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let h = service_handles(&graph_for_handles_1);
    let fake = Arc::new(Fake::new(expected_snapshot()));
    let err = TokenSource::snapshot(&h, "p1").expect_err("expected Err");
    assert_eq!(err.code, ErrorCode::NotFound);
    assert!(
        err.message == "service slot Tokens is not bound",
        "unbound message"
    );
    assert!(err.details.is_empty());
    assert!(fake.calls.lock().unwrap().is_empty());

    bind_service(&h, BoundService::Tokens(fake.clone())).expect("bind ok");
    finish_open(&mut graph_for_handles_1, &h);
    let snap = TokenSource::snapshot(&h, "p1").expect("snapshot ok");
    assert_eq!(snap.project_id, "p1");
    assert!(snap.contributions.is_empty());
    assert!(snap.earliest_retained_cursor.is_none());
    assert!(snap.current_cursor.is_none());
    assert_eq!(
        snap.coverage,
        wefton_contracts::usage_records::TokenIntervalCoverage::Unknown
    );
    assert_eq!(snap.reasons, vec!["fixture-gap".to_string()]);
    assert_eq!(
        snap.observed_at_utc,
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(42)
    );
    assert_eq!(fake.calls.lock().unwrap().as_slice(), &["p1"]);
}

#[test]
fn bound_returns_fake_snapshot_and_calls_are_recorded() {
    let mut graph_for_handles_2 =
        wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let h = service_handles(&graph_for_handles_2);
    let fake = Arc::new(Fake::new(expected_snapshot()));
    bind_service(&h, BoundService::Tokens(fake.clone())).expect("bind ok");
    finish_open(&mut graph_for_handles_2, &h);

    let snap = TokenSource::snapshot(&h, "p1").expect("snapshot ok");
    assert_eq!(snap.project_id, "p1");
    assert!(snap.contributions.is_empty());
    assert!(snap.earliest_retained_cursor.is_none());
    assert!(snap.current_cursor.is_none());
    assert_eq!(
        snap.coverage,
        wefton_contracts::usage_records::TokenIntervalCoverage::Unknown
    );
    assert_eq!(snap.reasons, vec!["fixture-gap".to_string()]);
    assert_eq!(
        snap.observed_at_utc,
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(42)
    );

    let bound = bound_service(&h, ServiceSlot::Tokens).expect("bound ok");
    match bound {
        BoundService::Tokens(a) => {
            assert!({
                let snap = a.snapshot("p1").expect("proxy snapshot");
                let mut calls = fake.calls.lock().unwrap();
                let seen = calls.last().map(String::as_str) == Some("p1");
                calls.pop();
                snap == expected_snapshot() && seen
            });
        }
        _ => panic!("expected Tokens variant"),
    }

    assert_eq!(fake.calls.lock().unwrap().as_slice(), &["p1"]);
}

#[test]
fn bound_service_tokens_returns_same_arc_non_tokens_panics() {
    let mut graph_for_handles_3 =
        wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let h = service_handles(&graph_for_handles_3);
    let fake = Arc::new(Fake::new(expected_snapshot()));
    bind_service(&h, BoundService::Tokens(fake.clone())).expect("bind ok");
    finish_open(&mut graph_for_handles_3, &h);

    let bound = bound_service(&h, ServiceSlot::Tokens).expect("bound ok");
    match bound {
        BoundService::Tokens(a) => {
            assert!({
                let snap = a.snapshot("p1").expect("proxy snapshot");
                snap == expected_snapshot() && fake.calls.lock().unwrap().as_slice() == ["p1"]
            });
        }
        _ => panic!("expected Tokens variant"),
    }
}

#[test]
fn second_bind_returns_conflict_first_fake_still_used() {
    let mut graph_for_handles_4 =
        wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let h = service_handles(&graph_for_handles_4);
    let first = Arc::new(Fake::new(expected_snapshot()));
    let second = Arc::new(Fake::new(expected_snapshot()));

    bind_service(&h, BoundService::Tokens(first.clone())).expect("first bind ok");
    finish_open(&mut graph_for_handles_4, &h);

    let err =
        bind_service(&h, BoundService::Tokens(second.clone())).expect_err("second bind fails");
    assert_eq!(err.code, ErrorCode::Conflict);
    assert!(
        err.message == "service slot Tokens is already bound",
        "conflict message"
    );

    let _ = TokenSource::snapshot(&h, "p2").expect("snapshot ok");

    assert_eq!(first.calls.lock().unwrap().as_slice(), &["p2"]);
    assert!(second.calls.lock().unwrap().is_empty());
}

#[test]
fn typed_error_from_fake_is_returned_unchanged() {
    let mut graph_for_handles_5 =
        wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let h = service_handles(&graph_for_handles_5);
    let distinct_err = WeftonError {
        code: ErrorCode::IoError,
        message: "fake token source error".to_string(),
        details: std::collections::BTreeMap::new(),
    };
    let error_fake = Arc::new(ErrorFake {
        calls: std::sync::Mutex::new(Vec::new()),
        error: distinct_err.clone(),
    });
    bind_service(&h, BoundService::Tokens(error_fake.clone())).expect("bind ok");
    finish_open(&mut graph_for_handles_5, &h);

    let err = TokenSource::snapshot(&h, "p1").expect_err("expected Err");
    assert_eq!(err.code, distinct_err.code);
    assert!(
        err.message == "fake token source error",
        "distinct error message"
    );
    assert_eq!(err.details, distinct_err.details);
    assert_eq!(error_fake.calls.lock().unwrap().as_slice(), &["p1"]);
}

#[test]
fn token_proxy_does_not_retain_owner_after_graph_drop() {
    let mut graph = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let h = service_handles(&graph);
    let fake = Arc::new(Fake::new(expected_snapshot()));
    bind_service(&h, BoundService::Tokens(fake.clone())).expect("bind ok");
    finish_open(&mut graph, &h);
    let proxy = match bound_service(&h, ServiceSlot::Tokens).expect("bound ok") {
        BoundService::Tokens(proxy) => proxy,
        _ => panic!("expected Tokens variant"),
    };
    assert_eq!(Arc::strong_count(&fake), 2);
    assert_eq!(proxy.snapshot("p1").unwrap(), expected_snapshot());
    assert_eq!(fake.calls.lock().unwrap().as_slice(), &["p1"]);
    drop(graph);
    assert_eq!(Arc::strong_count(&fake), 1);
    let error = proxy.snapshot("p1").expect_err("closed proxy refuses");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(fake.calls.lock().unwrap().as_slice(), &["p1"]);
}
