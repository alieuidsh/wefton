//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use std::sync::Arc;
use wefton_feature_ports::compose::{BoundService, ServiceSlot, bound_service};
use wefton_foundation::core_error::{ErrorCode, JsonValue};

use crate::harness;

fn lifecycle_of(h: &harness::Prod) -> wefton_agents::agent_lifecycle::AgentLifecycle {
    let handles = h.handles();
    let projects = match bound_service(&handles, ServiceSlot::Projects).unwrap() {
        BoundService::Projects(service) => service,
        _ => panic!("production projects service"),
    };
    let models = match bound_service(&handles, ServiceSlot::Models).unwrap() {
        BoundService::Models(service) => service,
        _ => panic!("production models service"),
    };
    let plugins = match bound_service(&handles, ServiceSlot::Plugins).unwrap() {
        BoundService::Plugins(service) => service,
        _ => panic!("production plugins service"),
    };
    let state = h.state_inputs().state.clone();
    let clock = h.execution_inputs().clock.clone();
    let registry = Arc::new(wefton_agents::agent_registry::agent_registry(
        state.clone(),
        clock.clone(),
    ));
    wefton_agents::agent_lifecycle::agent_lifecycle(
        state, projects, models, plugins, registry, clock,
    )
}

#[test]
#[rustfmt::skip]
fn f43_spawn_batch_validates_input() {
    let h = harness::Prod::new();
    let lifecycle = lifecycle_of(&h);
    let report = wefton_agents::agent_lifecycle::spawn_batch(&lifecycle, &JsonValue::Array(vec![])).unwrap();
    assert_eq!(report.counts.total, 0);
    assert!(report.results.is_empty());
    let malformed = JsonValue::Array(vec![JsonValue::Null, JsonValue::Array(vec![]), JsonValue::Object(Default::default()), JsonValue::Object([("name".into(), JsonValue::String("  ".into()))].into())]);
    let report = wefton_agents::agent_lifecycle::spawn_batch(&lifecycle, &malformed).unwrap();
    assert_eq!(report.counts.failed, 4);
    for entries in [
        JsonValue::Null,
        JsonValue::Object([("name".to_string(), JsonValue::String("worker".to_string()))].into()),
    ] {
        let error = wefton_agents::agent_lifecycle::spawn_batch(&lifecycle, &entries).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(error.details.get("reason"), Some(&JsonValue::String("batch_invalid".into())));
    }
}
