//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness;

use std::collections::BTreeMap;
use std::time::{Duration, UNIX_EPOCH};
use wefton_contracts::usage_records::{ReadAttemptStatus, ReadingValidity, UsageBinding};
use wefton_usage::read_state::{read_state, record_read};
use wefton_usage_rules::read_parse::{
    normalize_read, parse_source_output, select_family, source_families,
};

#[test]
fn cached_and_uncached_failed_codex_reads() {
    let h = harness::Prod::new();
    let project = "project_6123456789abcdef0123456789abcdef";
    h.seed_project(project);
    let observed = UNIX_EPOCH + Duration::from_secs(1_796_000_000);
    let binding = |source: &str| UsageBinding {
        project_id: project.into(),
        runtime_or_route_id: "openai.codex".into(),
        opaque_source_binding: source.into(),
        pool_model_associations: vec![],
        selected_at: observed,
        assigned_at: None,
        statuses: BTreeMap::new(),
        agent_id: None,
        current_turn: None,
        latest_admitted_turn_start: None,
        configured: true,
    };
    let state = read_state(h.state_inputs().state.clone());
    let family = select_family(&source_families().unwrap(), "openai.codex").unwrap();
    let good = r#"{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":51,"windowDurationMins":10080,"resetsAt":1796381270},"secondary":null,"planType":"pro"}}}"#;
    let failure = r#"{"id":2,"error":{"code":-32603,"message":"fixture"}}"#;
    let cached = binding("cached");
    let good_read = normalize_read(&cached, &[], &parse_source_output(&family, good));
    let initial = record_read(&state, &cached, &good_read, observed).unwrap();
    assert_eq!(initial.readings.len(), 1);
    assert_eq!(initial.readings[0].used_percent, Some(51.0));
    let bad_read = normalize_read(&cached, &[], &parse_source_output(&family, failure));
    let stale = record_read(
        &state,
        &cached,
        &bad_read,
        observed + Duration::from_secs(60),
    )
    .unwrap();
    assert_eq!(stale.readings.len(), 1);
    assert_eq!(stale.readings[0].used_percent, Some(51.0));
    assert_eq!(stale.readings[0].observed_at_utc, observed);
    assert_eq!(stale.readings[0].validity, ReadingValidity::Valid);
    let empty = binding("empty");
    let bad_read = normalize_read(&empty, &[], &parse_source_output(&family, failure));
    let failed = record_read(&state, &empty, &bad_read, observed).unwrap();
    assert!(failed.readings.is_empty());
    assert!(failed.last_good_readings.is_empty());
    assert_eq!(failed.health.last_success_at, None);
    assert_eq!(
        failed.health.latest_attempt.status,
        ReadAttemptStatus::Failed
    );
}

#[test]
fn failed_query_preserves_real_cached_reading() {
    let h = harness::Prod::new();
    let project = "project_6123456789abcdef0123456789abcdef";
    h.seed_project(project);
    let observed = UNIX_EPOCH + Duration::from_secs(1_796_000_000);
    let binding = UsageBinding {
        project_id: project.into(),
        runtime_or_route_id: "openai.codex".into(),
        opaque_source_binding: "cached".into(),
        pool_model_associations: vec![],
        selected_at: observed,
        assigned_at: None,
        statuses: BTreeMap::new(),
        agent_id: None,
        current_turn: None,
        latest_admitted_turn_start: None,
        configured: true,
    };
    let family = select_family(&source_families().unwrap(), "openai.codex").unwrap();
    let state = read_state(h.state_inputs().state.clone());
    let good = r#"{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":51,"windowDurationMins":10080,"resetsAt":1796381270},"secondary":null,"planType":"pro"}}}"#;
    let bad = r#"{"id":2,"error":{"code":-32603,"message":"fixture"}}"#;
    let initial = record_read(
        &state,
        &binding,
        &normalize_read(&binding, &[], &parse_source_output(&family, good)),
        observed,
    )
    .unwrap();
    let stale = record_read(
        &state,
        &binding,
        &normalize_read(&binding, &[], &parse_source_output(&family, bad)),
        observed + Duration::from_secs(60),
    )
    .unwrap();
    assert_eq!(stale.readings.len(), 1);
    assert_eq!(
        stale.readings[0].used_percent,
        initial.readings[0].used_percent
    );
    assert_eq!(stale.readings[0].observed_at_utc, observed);
    assert_eq!(stale.readings[0].validity, ReadingValidity::Valid);
}

#[test]
fn failed_query_without_real_cache_is_invalid() {
    let h = harness::Prod::new();
    let project = "project_6123456789abcdef0123456789abcdef";
    h.seed_project(project);
    let observed = UNIX_EPOCH + Duration::from_secs(1_796_000_000);
    let make_binding = |source: &str| UsageBinding {
        project_id: project.into(),
        runtime_or_route_id: "openai.codex".into(),
        opaque_source_binding: source.into(),
        pool_model_associations: vec![],
        selected_at: observed,
        assigned_at: None,
        statuses: BTreeMap::new(),
        agent_id: None,
        current_turn: None,
        latest_admitted_turn_start: None,
        configured: true,
    };
    let state = read_state(h.state_inputs().state.clone());
    let family = select_family(&source_families().unwrap(), "openai.codex").unwrap();
    let cached = make_binding("other");
    let good = r#"{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":51,"windowDurationMins":10080,"resetsAt":1796381270},"secondary":null,"planType":"pro"}}}"#;
    let reading = record_read(
        &state,
        &cached,
        &normalize_read(&cached, &[], &parse_source_output(&family, good)),
        observed,
    )
    .unwrap()
    .readings
    .remove(0);
    let binding = make_binding("empty");
    let bad = r#"{"id":2,"error":{"code":-32603,"message":"fixture"}}"#;
    let failed = record_read(
        &state,
        &binding,
        &normalize_read(&binding, &[], &parse_source_output(&family, bad)),
        observed,
    )
    .unwrap();
    assert!(failed.readings.is_empty());
    assert!(failed.last_good_readings.is_empty());
    assert_eq!(failed.health.last_success_at, None);
    assert_eq!(
        failed.health.latest_attempt.status,
        ReadAttemptStatus::Failed
    );
    assert_eq!(
        wefton_usage::read_state::reading_validity(&reading, &failed.health, 30, observed),
        ReadingValidity::Invalid
    );
}

#[test]
fn production_usage_launcher_reports_unavailable() {
    use std::sync::Arc;
    use wefton_contracts::usage_records::UsageLaunchContext;
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    use wefton_usage::health::health_episodes;
    use wefton_usage::read_query::{read_query, run_scoped_query};

    let h = harness::Prod::new();
    let project = "project_6123456789abcdef0123456789abcdef";
    h.seed_project(project);
    let now = UNIX_EPOCH + Duration::from_secs(1_796_000_000);
    let state = h.state_inputs().state.clone();
    let query = read_query(
        h.handles(),
        h.execution_inputs().backend.clone(),
        Arc::new(read_state(state.clone())),
        Arc::new(health_episodes(state, h.handles())),
    );
    let launch = UsageLaunchContext {
        effective_os_identity: "fixture".into(),
        launch_context_ref: "fixture".into(),
        credential_reference: None,
        access_requirements: vec![],
    };
    for runtime in ["meta.muse", "xai.grok"] {
        let binding = UsageBinding {
            project_id: project.into(),
            runtime_or_route_id: runtime.into(),
            opaque_source_binding: "fixture".into(),
            pool_model_associations: vec![],
            selected_at: now,
            assigned_at: None,
            statuses: BTreeMap::new(),
            agent_id: None,
            current_turn: None,
            latest_admitted_turn_start: None,
            configured: true,
        };
        let family = select_family(&source_families().unwrap(), runtime).unwrap();
        let error = run_scoped_query(&query, &launch, &binding, &family).unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String(
                "usage_scoped_launcher_unavailable".into()
            ))
        );
    }
}
