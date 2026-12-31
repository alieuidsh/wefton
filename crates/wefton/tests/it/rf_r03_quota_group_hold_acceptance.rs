//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness;
use wefton_contracts::usage_records::{
    MeasurementBasis, QuotaIdentity, QuotaReading, ReadingCompleteness, ReadingValidity,
    ResetSemantics, UsageSourceEvidence,
};
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::StatePorts;

const PROJECT: &str = "project_6123456789abcdef0123456789abcdef";

fn exhausted_event(state: &dyn StatePorts, pool: &str, model_scope: &str) {
    let event = wefton_state_ports::audit::sanitize_audit_event(
        "system",
        "runtime.quota_exhausted",
        &JsonValue::Null,
        &JsonValue::Null,
        &JsonValue::Object(
            [
                ("runtime".into(), JsonValue::String("agy".into())),
                ("pool".into(), JsonValue::String(pool.into())),
                ("model_scope".into(), JsonValue::String(model_scope.into())),
                (
                    "resets_at".into(),
                    JsonValue::String("2030-01-01T00:00:00.000Z".into()),
                ),
            ]
            .into(),
        ),
        &wefton_foundation::redact::held_value_registry(),
    )
    .unwrap();
    state.audit().append(&event, &mut |_| {}).unwrap();
}

/// (1) Group A exhausted leaves group B of the same runtime runnable,
/// through the production quota_before_turn entry on the ask path.
/// (3) The hold clears at that group's own reset.
#[test]
fn group_a_exhausted_leaves_group_b_runnable_and_clears_at_own_reset() {
    let h = harness::Prod::new();
    h.seed_project(PROJECT);
    let state = h.state_inputs().state.clone();
    exhausted_event(state.as_ref(), "gemini", "gemini-2.5-pro");
    let now = std::time::SystemTime::now() + std::time::Duration::from_secs(1);

    // Group B (Claude models on the same agy runtime) stays runnable.
    assert_eq!(
        h.quota_before_turn(
            PROJECT,
            "agent:a1",
            &wefton_contracts::model_ids::SeatPool::new("agy", None, Some("claude-sonnet-4"), None),
            false,
            now
        )
        .expect("production quota_before_turn runs for group B"),
        None,
        "exhausted Gemini group must not hold the Claude group"
    );

    // Group A (Gemini) is held, naming its own quota group.
    let hold = h
        .quota_before_turn(
            PROJECT,
            "agent:a1",
            &wefton_contracts::model_ids::SeatPool::new("agy", None, Some("gemini-2.5-pro"), None),
            false,
            now,
        )
        .expect("production quota_before_turn runs for group A")
        .expect("exhausted Gemini group is held");
    assert_eq!(hold.pool, "gemini", "hold names the exhausted Gemini pool");

    // The hold clears at the group's own reset, not before.
    let after_reset =
        std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_893_456_000);
    assert_eq!(
        h.quota_before_turn(
            PROJECT,
            "agent:a1",
            &wefton_contracts::model_ids::SeatPool::new("agy", None, Some("gemini-2.5-pro"), None),
            false,
            after_reset,
        )
        .expect("production quota_before_turn runs after reset"),
        None,
        "Gemini hold clears at its own reset (2030-01-01)"
    );
}

fn reading(
    pool: &str,
    model_scope: &str,
    used: Option<f64>,
    completeness: ReadingCompleteness,
    observed_offset_secs: u64,
) -> QuotaReading {
    QuotaReading {
        quota: QuotaIdentity {
            project_id: PROJECT.into(),
            runtime_or_route_id: "agy".into(),
            opaque_source_id: "source".into(),
            pool: pool.into(),
            window: "weekly".into(),
            model_scope: Some(model_scope.into()),
        },
        record_id: format!("{pool}-record"),
        sequence: 1,
        observed_at_utc: std::time::UNIX_EPOCH
            + std::time::Duration::from_secs(observed_offset_secs),
        used_percent: used,
        remaining_percent: used.map(|value| 100.0 - value),
        reset_at_utc: Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_893_456_000)),
        reset_semantics: ResetSemantics::FixedReset,
        quota_episode_id: format!("{pool}-episode"),
        source_evidence: UsageSourceEvidence {
            source_id: "agy-usage".into(),
            source_version: None,
            runtime_version: None,
            probed_at: None,
            evidence_refs: vec![],
        },
        basis: Some(MeasurementBasis::Measured),
        completeness,
        validity: ReadingValidity::Valid,
        reason: None,
        history_incomplete: false,
    }
}

/// (2) An unknown reading for a group is reported as unknown for that
/// group, never as an available percent hidden behind another group.
#[test]
fn unknown_group_reading_is_reported_unknown_per_group() {
    let exhausted = reading(
        "gemini",
        "gemini-2.5-pro",
        Some(100.0),
        ReadingCompleteness::Complete,
        10,
    );
    // Newer, but completeness unknown: must not be shown as 10% available.
    let unknown = reading(
        "claude",
        "claude-sonnet-4",
        Some(10.0),
        ReadingCompleteness::Unknown,
        20,
    );
    let lines = wefton_usage::quota_summary::render_quota(&["agy".into()], &[exhausted, unknown]);
    assert!(
        lines.contains("agy group=gemini:gemini-2.5-pro used 100%"),
        "exhausted Gemini group reported per group: {lines}"
    );
    assert!(
        lines.contains("agy group=claude:claude-sonnet-4 used unknown"),
        "unknown Claude group reported as unknown: {lines}"
    );
    assert!(
        !lines.contains("used 10%"),
        "unknown reading must never be reported as available: {lines}"
    );
}

/// (5) Manifest validation fails for reviewer args that select a
/// planning mode, through the production registry loader used at probe
/// time; every shipped runtime manifest passes the same validation.
#[test]
fn manifest_validation_rejects_planning_reviewer_args() {
    let shipped = wefton_plugin_rules::manifest::load_embedded_runtime_registry()
        .expect("every shipped runtime manifest passes reviewer-args validation");
    assert!(
        !shipped.runtimes.is_empty(),
        "shipped registry is non-empty and validated as a whole"
    );

    let planning = r#"{"runtimes":[{"kind":"AgentRuntimePlugin","metadata":{"id":"google.agy"},"spec":{"transport":{"args":["--mode","plan"]}}}]}"#;
    let error = wefton_plugin_rules::manifest::RuntimeRegistry::from_json_text(planning)
        .expect_err("planning reviewer args must be refused");
    assert_eq!(
        error.details.get("reason").and_then(|value| match value {
            JsonValue::String(reason) => Some(reason.as_str()),
            _ => None,
        }),
        Some("registry_reviewer_planning_mode"),
        "planning reviewer args refused with a stable reason: {error:?}"
    );
    assert!(
        error.message.contains("planning mode") && error.message.contains('審'),
        "planning-mode refusal is bilingual (EN + zh-TW): {}",
        error.message
    );

    let equals_form = r#"{"runtimes":[{"kind":"AgentRuntimePlugin","metadata":{"id":"google.agy"},"spec":{"transport":{"args":["--mode=plan"]}}}]}"#;
    assert!(
        wefton_plugin_rules::manifest::RuntimeRegistry::from_json_text(equals_form).is_err(),
        "--mode=plan reviewer args must be refused"
    );

    let worker_only = r#"{"runtimes":[{"kind":"AgentRuntimePlugin","metadata":{"id":"google.agy"},"spec":{"transport":{"write_args":["--mode","plan"]}}}]}"#;
    assert!(
        wefton_plugin_rules::manifest::RuntimeRegistry::from_json_text(worker_only).is_ok(),
        "write_args are not reviewer args and are not held to this rule"
    );
}

/// (5) The same planning-mode ban applies to ACP runtime profiles
/// (the profile shape the agy transport loads on the production path).
#[test]
fn acp_profile_validation_rejects_planning_args() {
    let profile = |args: &str| {
        format!(
            r#"[{{"id":"agy","command":"agy_acp_server","args":{args},"env":{{"GEMINI_HOME":"<login dir>"}},"login_linux":"in_place","login_windows":"hands_on_host","second_prompt":"merge","steer":"none","effort":{{"kind":"set_config_option","key":"thinking_level"}},"model_switch":{{"kind":"set_config_option","key":"model"}},"mcp":"stdio","usage_fields":["result.usage"],"notes":"agy profile"}}]"#
        )
    };
    assert!(
        wefton_transports::acp_profiles::load_profiles(&profile(r#"["--mode","plan"]"#)).is_err(),
        "ACP profile with planning args must be refused"
    );
    let shipped = wefton_transports::acp_profiles::load_profiles(&profile(r#"["--uid=<uid>"]"#))
        .expect("non-planning ACP profile loads");
    assert_eq!(shipped.len(), 1);
    assert!(
        wefton_transports::acp_profiles::profile_for("agy").is_some(),
        "shipped agy ACP profile passes validation and is loadable"
    );
}
