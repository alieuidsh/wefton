use std::collections::BTreeMap;
use wefton_feature_ports::model_choice::*;
use wefton_foundation::core_error::ErrorCode::InvalidInput;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, error_code_text};

fn fixture() -> RoutingSnapshotV1 {
    RoutingSnapshotV1 {
        version: 1,
        routing_auto: true,
        automatic: Some(AutomaticScope {
            project_id: "project-a".into(),
            agent_id: "agent-a".into(),
            runtime_key: "runtime-a".into(),
        }),
        origin: ChoiceOrigin::Explicit,
        retained: EffectiveChoice {
            task_type: None,
            tier: Some(Tier::Mid),
            runtime_key: "runtime-a".into(),
            model: Some("model-a".into()),
            cli_id: None,
            catalog_identity_reason: None,
            effort: None,
        },
        human_dimensions: vec![],
        task_map: TaskTierMap {
            version: 1,
            entries: TaskTierMapEntries {
                design_draft: Tier::Top,
                review: Tier::Top,
                implementation: Tier::Working,
                test_run: Tier::Working,
                code_fix: Tier::Working,
                build: Tier::Working,
                mechanical_edit: Tier::Working,
            },
            provenance: None,
        },
        task_class: Some("B".into()),
        role: Some(RoutingRole::Author),
        audit_of: None,
        authors: vec![],
        effective_author: None,
        review_kind: RoutingReviewKind::Unit,
        verified_companion: None,
        class_map: BTreeMap::from([
            ("A".into(), (Tier::High, Tier::Top)),
            ("B".into(), (Tier::Mid, Tier::High)),
            ("C".into(), (Tier::Low, Tier::Mid)),
            ("D".into(), (Tier::Low, Tier::Mid)),
        ]),
        settings_revision: 1,
        decision_revision: Some(1),
        retained_request_ref: None,
        allowed_models: vec![],
        denied_models: vec![],
        restrictions_valid: true,
        allow_api_key_models: false,
        pins: vec![],
        tuning_pin_event_id: None,
        candidates: vec![],
        gate_expectations: vec![],
    }
}

fn pin(reason: Option<&str>) -> RoutingPin {
    RoutingPin {
        scope: RoutingPinScope::Project,
        model: Some(RoutingIdentity {
            runtime_key: "runtime-a".into(),
            model: Some("model-a".into()),
        }),
        effort: None,
        event_id: "pin-a".into(),
        reason: reason.map(str::to_string),
        expires_at: None,
    }
}

fn accepted(value: RoutingSnapshotV1) -> ValidatedRoutingSnapshot {
    match validate_routing_snapshot(value.clone()) {
        Ok(token) => {
            assert!(routing_snapshot(&token) == &value, "snapshot round trip");
            token
        }
        Err(error) => panic!(
            "accepted control refused: {} {}",
            error.message,
            error_code_text(error.code)
        ),
    }
}

fn refused(value: RoutingSnapshotV1, code: ErrorCode, reason: &str, message: &str) {
    let got = validate_routing_snapshot(value);
    let want = WeftonError {
        code,
        message: message.into(),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    };
    assert!(matches!(got, Err(error) if error == want), "fixed text");
}

fn invalid(value: RoutingSnapshotV1, code: ErrorCode, reason: &str, message: &str) {
    refused(value, code, reason, message);
}

#[test]
fn snapshot_round_trip() {
    let control = accepted(fixture());
    assert!(routing_snapshot(&control) == &fixture(), "accepted control");
    accepted(fixture());
}

#[test]
fn legacy_round_trip() {
    let mut value = fixture();
    value.automatic = None;
    value.role = None;
    value.decision_revision = None;
    let token = accepted(value.clone());
    assert!(routing_snapshot(&token) == &value, "snapshot round trip");
}

#[test]
fn version_refused() {
    let control = accepted(fixture());
    assert!(routing_snapshot(&control) == &fixture(), "accepted control");
    let mut value = fixture();
    value.version = 2;
    refused(
        value,
        ErrorCode::InvalidInput,
        "routing_snapshot_version",
        "Invalid routing snapshot version",
    );
}

#[test]
fn pin_legacy_reason_accepted() {
    let mut value = fixture();
    value.pins.push(pin(None));
    let token = accepted(value.clone());
    assert!(routing_snapshot(&token) == &value, "snapshot round trip");
}

#[test]
fn pin_text_reason_accepted() {
    let mut value = fixture();
    value.pins.push(pin(Some("reason")));
    let token = accepted(value.clone());
    assert!(routing_snapshot(&token) == &value, "snapshot round trip");
}

#[test]
fn pin_blank_reason_refused() {
    let control = accepted(fixture());
    assert!(routing_snapshot(&control) == &fixture(), "accepted control");
    let mut value = fixture();
    value.pins.push(pin(Some(" \t")));
    invalid(
        value,
        InvalidInput,
        "routing_snapshot_invalid",
        "Invalid routing snapshot",
    );
}

#[test]
fn pin_empty_dimensions_refused() {
    let control = accepted(fixture());
    assert!(routing_snapshot(&control) == &fixture(), "accepted control");
    let mut value = fixture();
    let mut entry = pin(None);
    entry.model = None;
    value.pins.push(entry);
    invalid(
        value,
        InvalidInput,
        "routing_snapshot_invalid",
        "Invalid routing snapshot",
    );
}

#[test]
fn pin_effort_only_accepted() {
    let mut value = fixture();
    let mut entry = pin(None);
    entry.model = None;
    entry.effort = Some("high".into());
    value.pins.push(entry);
    let token = accepted(value.clone());
    assert!(routing_snapshot(&token) == &value, "snapshot round trip");
}

#[test]
fn typed_invalid_fields_refused() {
    type Change = (&'static str, fn(&mut RoutingSnapshotV1));
    let changes: [Change; 12] = [
        ("map_version", |s| s.task_map.version = 2),
        ("class_missing", |s| {
            s.class_map.remove("A");
        }),
        ("class_extra", |s| {
            s.class_map.insert("E".into(), (Tier::Low, Tier::Mid));
        }),
        ("class_pair", |s| {
            s.class_map.insert("A".into(), (Tier::Low, Tier::Top));
        }),
        ("class_name", |s| s.task_class = Some("E".into())),
        ("role", |s| s.role = None),
        ("decision_revision", |s| s.decision_revision = None),
        ("effective_author", |s| s.effective_author = Some(0)),
        ("audit_of", |s| {
            s.review_kind = RoutingReviewKind::StrongerCompanion
        }),
        ("duplicate_dimension", |s| {
            s.human_dimensions = vec![ChoiceDimension::Model, ChoiceDimension::Model];
        }),
        ("duplicate_allow", |s| {
            s.allowed_models = vec!["model-a".into(), "model-a".into()];
        }),
        ("duplicate_deny", |s| {
            s.denied_models = vec!["model-a".into(), "model-a".into()];
        }),
    ];
    assert!(changes.len() == 12, "all mutations present");
    for (name, mutate) in changes {
        let control = fixture();
        accepted(control.clone());
        let mut value = control;
        mutate(&mut value);
        let got = validate_routing_snapshot(value);
        assert!(
            matches!(got, Err(error) if error.code == ErrorCode::InvalidInput
            && error.message == "Invalid routing snapshot"
            && error.details.get("reason")
                == Some(&JsonValue::String("routing_snapshot_invalid".into()))),
            "fixed text: {name}"
        );
    }
}

#[test]
fn identifier_bounds() {
    let control = accepted(fixture());
    assert!(routing_snapshot(&control) == &fixture(), "accepted control");
    let mut value = fixture();
    value.allowed_models = vec!["x".repeat(256)];
    accepted(value);
    let mut value = fixture();
    value.allowed_models = vec!["x".repeat(257)];
    invalid(
        value,
        InvalidInput,
        "routing_snapshot_invalid",
        "Invalid routing snapshot",
    );
}

#[test]
fn reason_bounds() {
    let control = accepted(fixture());
    assert!(routing_snapshot(&control) == &fixture(), "accepted control");
    let mut value = fixture();
    value.pins.push(pin(Some(&"x".repeat(2048))));
    accepted(value);
    let mut value = fixture();
    value.pins.push(pin(Some(&"x".repeat(2049))));
    invalid(
        value,
        InvalidInput,
        "routing_snapshot_invalid",
        "Invalid routing snapshot",
    );
}

#[test]
fn revision_bounds() {
    let control = accepted(fixture());
    assert!(routing_snapshot(&control) == &fixture(), "accepted control");
    let mut value = fixture();
    value.settings_revision = 9_007_199_254_740_991;
    accepted(value);
    let mut value = fixture();
    value.settings_revision = 9_007_199_254_740_992;
    invalid(
        value,
        InvalidInput,
        "routing_snapshot_invalid",
        "Invalid routing snapshot",
    );
}

fn candidate() -> RoutingCandidate {
    RoutingCandidate {
        identity: RoutingIdentity {
            runtime_key: "runtime-a".into(),
            model: Some("model-a".into()),
        },
        listing_revision: Some(1),
        available: Some(true),
        channel: Some(LaunchChannel::SubscriptionLogin),
        channel_revision: Some(1),
        vendor: None,
        efforts: None,
        effort_required: false,
        tier_provenance: None,
        prices_complete: true,
        sample_only: false,
        rank: 0,
        research_task_id: None,
    }
}

fn gate() -> ChoiceGateExpectation {
    ChoiceGateExpectation {
        identity: RoutingIdentity {
            runtime_key: "runtime-a".into(),
            model: Some("model-a".into()),
        },
        binding_id: "binding-a".into(),
        request_scope: "scope-a".into(),
        gate: GateKind::Authority,
        owner: "owner-a".into(),
        revision: 1,
    }
}

#[test]
fn candidate_and_gate_round_trip() {
    let mut value = fixture();
    value.candidates.push(candidate());
    value.gate_expectations.push(gate());
    let token = accepted(value.clone());
    assert!(routing_snapshot(&token) == &value, "snapshot round trip");
}

#[test]
fn duplicate_candidate_refused() {
    let control = accepted(fixture());
    assert!(routing_snapshot(&control) == &fixture(), "accepted control");
    let mut value = fixture();
    value.candidates = vec![candidate(), candidate()];
    invalid(
        value,
        InvalidInput,
        "routing_snapshot_invalid",
        "Invalid routing snapshot",
    );
}

#[test]
fn duplicate_gate_refused() {
    let control = accepted(fixture());
    assert!(routing_snapshot(&control) == &fixture(), "accepted control");
    let mut value = fixture();
    value.gate_expectations = vec![gate(), gate()];
    invalid(
        value,
        InvalidInput,
        "routing_snapshot_invalid",
        "Invalid routing snapshot",
    );
}

#[test]
fn invalid_candidate_identity_refused() {
    let control = accepted(fixture());
    assert!(routing_snapshot(&control) == &fixture(), "accepted control");
    let mut value = fixture();
    let mut entry = candidate();
    entry.identity.runtime_key.clear();
    value.candidates.push(entry);
    invalid(
        value,
        InvalidInput,
        "routing_snapshot_invalid",
        "Invalid routing snapshot",
    );
}

#[test]
fn invalid_gate_binding_refused() {
    let control = accepted(fixture());
    assert!(routing_snapshot(&control) == &fixture(), "accepted control");
    let mut value = fixture();
    let mut entry = gate();
    entry.binding_id.clear();
    value.gate_expectations.push(entry);
    invalid(
        value,
        InvalidInput,
        "routing_snapshot_invalid",
        "Invalid routing snapshot",
    );
}

#[test]
fn invalid_pin_class_refused() {
    let control = accepted(fixture());
    assert!(routing_snapshot(&control) == &fixture(), "accepted control");
    let mut value = fixture();
    let mut entry = pin(None);
    entry.scope = RoutingPinScope::Class("E".into());
    value.pins.push(entry);
    invalid(
        value,
        InvalidInput,
        "routing_snapshot_invalid",
        "Invalid routing snapshot",
    );
}

#[test]
fn retained_reference_preserves_long_model() {
    let mut value = fixture();
    value.retained.model = Some("x".repeat(257));
    value.retained_request_ref = Some("retained_request:record-a".into());
    let token = accepted(value.clone());
    assert!(routing_snapshot(&token) == &value, "snapshot round trip");
}

#[test]
fn retained_reference_required() {
    let control = accepted(fixture());
    assert!(routing_snapshot(&control) == &fixture(), "accepted control");
    let mut value = fixture();
    value.retained.model = Some("x".repeat(257));
    invalid(
        value,
        InvalidInput,
        "routing_snapshot_invalid",
        "Invalid routing snapshot",
    );
}

#[test]
fn automatic_model_missing_refused() {
    let control = accepted(fixture());
    assert!(routing_snapshot(&control) == &fixture(), "accepted control");
    let mut value = fixture();
    let mut entry = candidate();
    entry.identity.model = None;
    value.candidates.push(entry);
    invalid(
        value,
        InvalidInput,
        "routing_snapshot_invalid",
        "Invalid routing snapshot",
    );
}

#[test]
fn legacy_default_model_accepted() {
    let mut value = fixture();
    value.automatic = None;
    let mut entry = candidate();
    entry.identity.model = None;
    value.candidates.push(entry);
    let token = accepted(value.clone());
    assert!(routing_snapshot(&token) == &value, "snapshot round trip");
}

#[test]
fn pin_scope_variants_accepted() {
    let control = accepted(fixture());
    assert!(routing_snapshot(&control) == &fixture(), "accepted control");
    let mut agent = fixture();
    let mut entry = pin(None);
    entry.scope = RoutingPinScope::Agent("agent-a".into());
    agent.pins.push(entry);
    accepted(agent);
    let mut class = fixture();
    let mut entry = pin(None);
    entry.scope = RoutingPinScope::Class("B".into());
    class.pins.push(entry);
    accepted(class);
}

#[test]
fn candidate_evidence_round_trip() {
    let mut value = fixture();
    let mut entry = candidate();
    entry.efforts = Some(RoutingEffortEvidence {
        levels: vec!["high".into()],
        source: RoutingEffortSource::Cli,
        observed_at: std::time::UNIX_EPOCH,
        current: Some("high".into()),
        role_default: None,
    });
    entry.tier_provenance = Some(RoutingTierEvidence {
        value: Tier::Mid,
        source_kind: RoutingSourceKind::Shipped,
        source_ref: "release-a".into(),
        date: std::time::UNIX_EPOCH,
        verified: true,
        source_revision: "revision-a".into(),
    });
    value.candidates.push(entry);
    let token = accepted(value.clone());
    assert!(routing_snapshot(&token) == &value, "snapshot round trip");
}

#[test]
fn duplicate_effort_refused() {
    let control = accepted(fixture());
    assert!(routing_snapshot(&control) == &fixture(), "accepted control");
    let mut value = fixture();
    let mut entry = candidate();
    entry.efforts = Some(RoutingEffortEvidence {
        levels: vec!["high".into(), "high".into()],
        source: RoutingEffortSource::Cli,
        observed_at: std::time::UNIX_EPOCH,
        current: None,
        role_default: None,
    });
    value.candidates.push(entry);
    invalid(
        value,
        InvalidInput,
        "routing_snapshot_invalid",
        "Invalid routing snapshot",
    );
}

#[test]
fn duplicate_authors_refused() {
    let control = accepted(fixture());
    assert!(routing_snapshot(&control) == &fixture(), "accepted control");
    let mut value = fixture();
    let entry = RoutingAuthor {
        identity: RoutingIdentity {
            runtime_key: "runtime-a".into(),
            model: Some("model-a".into()),
        },
        tier: Tier::Mid,
        vendor: None,
    };
    value.authors = vec![entry.clone(), entry];
    invalid(
        value,
        InvalidInput,
        "routing_snapshot_invalid",
        "Invalid routing snapshot",
    );
}

#[test]
fn author_index_round_trip() {
    let mut value = fixture();
    value.authors.push(RoutingAuthor {
        identity: RoutingIdentity {
            runtime_key: "runtime-a".into(),
            model: Some("model-a".into()),
        },
        tier: Tier::Mid,
        vendor: None,
    });
    value.effective_author = Some(0);
    let token = accepted(value.clone());
    assert!(routing_snapshot(&token) == &value, "snapshot round trip");
}

#[test]
fn time_bounds() {
    let control = accepted(fixture());
    assert!(routing_snapshot(&control) == &fixture(), "accepted control");
    let seconds = [0, 4_102_444_800, 253_402_300_799];
    assert!(seconds.len() == 3, "epoch, 2100, and upper boundary");
    for second in seconds {
        if let Some(at) = std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_secs(second))
        {
            let mut value = fixture();
            let mut entry = pin(None);
            entry.expires_at = Some(at);
            value.pins.push(entry);
            let token = accepted(value.clone());
            assert!(routing_snapshot(&token) == &value, "accepted time");
        }
    }
    if let Some(at) = out_of_range_time() {
        let mut value = fixture();
        let mut entry = pin(None);
        entry.expires_at = Some(at);
        value.pins.push(entry);
        invalid(
            value,
            InvalidInput,
            "routing_snapshot_invalid",
            "Invalid routing snapshot",
        );
    }
}

#[test]
fn epoch_time_accepted() {
    let mut value = fixture();
    let mut entry = pin(None);
    entry.expires_at = Some(std::time::UNIX_EPOCH);
    value.pins.push(entry);
    let token = accepted(value.clone());
    assert!(routing_snapshot(&token) == &value, "epoch round trip");
}

fn inventory_control() -> RoutingSnapshotV1 {
    use wefton_feature_ports::model_tuning::{TuningRole, TuningSlot};

    let mut value = fixture();
    value.audit_of = Some("audit-a".into());
    value.tuning_pin_event_id = Some("pin-a".into());
    value.verified_companion = Some(RoutingIdentity {
        runtime_key: "runtime-a".into(),
        model: Some("model-a".into()),
    });
    value.task_map.provenance = Some(TaskTierMapProvenance {
        actor: "human:agent-a".into(),
        changed_at: std::time::UNIX_EPOCH,
        policy_revision: 1,
        event_id: "event-a".into(),
    });
    value.authors.push(RoutingAuthor {
        identity: RoutingIdentity {
            runtime_key: "runtime-a".into(),
            model: Some("model-a".into()),
        },
        tier: Tier::Mid,
        vendor: Some("vendor-a".into()),
    });
    let mut entry = pin(Some("reason"));
    entry.scope = RoutingPinScope::LegacySlot(TuningSlot {
        project_id: "project-a".into(),
        role: TuningRole::Worker,
        tier: Tier::Mid,
    });
    entry.effort = Some("high".into());
    value.pins.push(entry);
    let mut entry = candidate();
    entry.vendor = Some("vendor-a".into());
    entry.research_task_id = Some("task-a".into());
    entry.efforts = Some(RoutingEffortEvidence {
        levels: vec!["high".into()],
        source: RoutingEffortSource::Cli,
        observed_at: std::time::UNIX_EPOCH,
        current: Some("high".into()),
        role_default: Some("high".into()),
    });
    entry.tier_provenance = Some(RoutingTierEvidence {
        value: Tier::Mid,
        source_kind: RoutingSourceKind::Shipped,
        source_ref: "source-a".into(),
        date: std::time::UNIX_EPOCH,
        verified: true,
        source_revision: "revision-a".into(),
    });
    value.candidates.push(entry);
    value.gate_expectations.push(gate());
    value
}

fn out_of_range_time() -> Option<std::time::SystemTime> {
    std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_secs(253_402_300_800))
}

#[test]
fn remaining_guard_mutations() {
    type Change = (&'static str, fn(&mut RoutingSnapshotV1));
    let changes: [Change; 35] = [
        ("id_control_char", |s| {
            s.allowed_models.push("bad\u{7f}id".into())
        }),
        ("pin_slot_project", |s| {
            for p in &mut s.pins {
                if let RoutingPinScope::LegacySlot(slot) = &mut p.scope {
                    slot.project_id.clear();
                }
            }
        }),
        ("pin_model", |s| {
            for p in &mut s.pins {
                if let Some(identity) = &mut p.model {
                    identity.runtime_key.clear();
                }
            }
        }),
        ("pin_effort", |s| {
            for p in &mut s.pins {
                p.effort = Some(String::new());
            }
        }),
        ("pin_event", |s| {
            for p in &mut s.pins {
                p.event_id.clear();
            }
        }),
        ("decision_revision", |s| {
            s.decision_revision = Some(9_007_199_254_740_992)
        }),
        ("retained_ref", |s| {
            s.retained_request_ref = Some(String::new())
        }),
        ("audit", |s| s.audit_of = Some(String::new())),
        ("tuning_event", |s| {
            s.tuning_pin_event_id = Some(String::new())
        }),
        ("retained_runtime", |s| {
            s.retained.runtime_key = "x".repeat(257)
        }),
        ("retained_model", |s| {
            s.retained.model = Some("x".repeat(257))
        }),
        ("scope_project", |s| {
            if let Some(scope) = &mut s.automatic {
                scope.project_id.clear();
            }
        }),
        ("scope_agent", |s| {
            if let Some(scope) = &mut s.automatic {
                scope.agent_id.clear();
            }
        }),
        ("scope_runtime", |s| {
            if let Some(scope) = &mut s.automatic {
                scope.runtime_key.clear();
            }
        }),
        ("companion", |s| {
            if let Some(identity) = &mut s.verified_companion {
                identity.runtime_key.clear();
            }
        }),
        ("provenance_actor", |s| {
            if let Some(p) = &mut s.task_map.provenance {
                p.actor.clear();
            }
        }),
        ("provenance_event", |s| {
            if let Some(p) = &mut s.task_map.provenance {
                p.event_id.clear();
            }
        }),
        ("provenance_revision", |s| {
            if let Some(p) = &mut s.task_map.provenance {
                p.policy_revision = 9_007_199_254_740_992;
            }
        }),
        ("provenance_time", |s| {
            if let Some(p) = &mut s.task_map.provenance
                && let Some(at) = out_of_range_time()
            {
                p.changed_at = at;
            }
        }),
        ("author_vendor", |s| {
            for author in &mut s.authors {
                author.vendor = Some(String::new());
            }
        }),
        ("listing_revision", |s| {
            for c in &mut s.candidates {
                c.listing_revision = Some(9_007_199_254_740_992);
            }
        }),
        ("channel_revision", |s| {
            for c in &mut s.candidates {
                c.channel_revision = Some(9_007_199_254_740_992);
            }
        }),
        ("candidate_vendor", |s| {
            for c in &mut s.candidates {
                c.vendor = Some(String::new());
            }
        }),
        ("research_task", |s| {
            for c in &mut s.candidates {
                c.research_task_id = Some(String::new());
            }
        }),
        ("effort_time", |s| {
            for c in &mut s.candidates {
                if let Some(e) = &mut c.efforts
                    && let Some(at) = out_of_range_time()
                {
                    e.observed_at = at;
                }
            }
        }),
        ("effort_current", |s| {
            for c in &mut s.candidates {
                if let Some(e) = &mut c.efforts {
                    e.current = Some(String::new());
                }
            }
        }),
        ("effort_default", |s| {
            for c in &mut s.candidates {
                if let Some(e) = &mut c.efforts {
                    e.role_default = Some(String::new());
                }
            }
        }),
        ("tier_source", |s| {
            for c in &mut s.candidates {
                if let Some(t) = &mut c.tier_provenance {
                    t.source_ref.clear();
                }
            }
        }),
        ("tier_revision", |s| {
            for c in &mut s.candidates {
                if let Some(t) = &mut c.tier_provenance {
                    t.source_revision.clear();
                }
            }
        }),
        ("tier_time", |s| {
            for c in &mut s.candidates {
                if let Some(t) = &mut c.tier_provenance
                    && let Some(at) = out_of_range_time()
                {
                    t.date = at;
                }
            }
        }),
        ("gate_identity", |s| {
            for g in &mut s.gate_expectations {
                g.identity.runtime_key.clear();
            }
        }),
        ("gate_scope", |s| {
            for g in &mut s.gate_expectations {
                g.request_scope.clear();
            }
        }),
        ("gate_owner", |s| {
            for g in &mut s.gate_expectations {
                g.owner.clear();
            }
        }),
        ("gate_revision", |s| {
            for g in &mut s.gate_expectations {
                g.revision = 9_007_199_254_740_992;
            }
        }),
        ("id_c0_control", |s| {
            s.allowed_models.push("bad\u{1f}id".into())
        }),
    ];
    assert!(changes.len() == 35, "all guard mutations present");
    for (name, mutate) in changes {
        let control = inventory_control();
        accepted(control.clone());
        if matches!(name, "provenance_time" | "effort_time" | "tier_time")
            && out_of_range_time().is_none()
        {
            continue;
        }
        let mut value = control;
        mutate(&mut value);
        let got = validate_routing_snapshot(value);
        let want = WeftonError {
            code: ErrorCode::InvalidInput,
            message: "Invalid routing snapshot".into(),
            details: BTreeMap::from([(
                "reason".into(),
                JsonValue::String("routing_snapshot_invalid".into()),
            )]),
        };
        assert!(
            matches!(got, Err(error) if error == want),
            "fixed text: {name}"
        );
    }
}

#[test]
fn distinct_gate_keys_accepted() {
    type Change = (&'static str, fn(&mut ChoiceGateExpectation));
    let changes: [Change; 3] = [
        ("identity", |g| g.identity.runtime_key = "runtime-b".into()),
        ("gate", |g| g.gate = GateKind::Quota),
        ("owner", |g| g.owner = "owner-b".into()),
    ];
    assert!(changes.len() == 3, "all gate key alternatives present");
    for (_name, mutate) in changes {
        let mut control = inventory_control();
        accepted(control.clone());
        control.gate_expectations.push(gate());
        invalid(
            control.clone(),
            ErrorCode::InvalidInput,
            "routing_snapshot_invalid",
            "Invalid routing snapshot",
        );
        if let Some(entry) = control.gate_expectations.last_mut() {
            mutate(entry);
        }
        accepted(control);
    }
}

#[test]
fn inventory_control_round_trip() {
    let value = inventory_control();
    let got = validate_routing_snapshot(value.clone());
    assert!(
        matches!(got, Ok(token) if routing_snapshot(&token) == &value),
        "snapshot round trip"
    );
}

#[test]
fn structural_controls_round_trip() {
    let control = accepted(fixture());
    assert!(routing_snapshot(&control) == &fixture(), "accepted control");
    let mut value = fixture();
    value.candidates.push(candidate());
    accepted(value);
    let mut value = fixture();
    value.gate_expectations.push(gate());
    accepted(value);
    let mut value = fixture();
    value.authors.push(RoutingAuthor {
        identity: RoutingIdentity {
            runtime_key: "runtime-a".into(),
            model: Some("model-a".into()),
        },
        tier: Tier::Mid,
        vendor: None,
    });
    accepted(value);
    let mut value = fixture();
    let mut entry = candidate();
    entry.efforts = Some(RoutingEffortEvidence {
        levels: vec!["high".into()],
        source: RoutingEffortSource::Cli,
        observed_at: std::time::UNIX_EPOCH,
        current: None,
        role_default: None,
    });
    value.candidates.push(entry);
    accepted(value);
    let mut value = fixture();
    let mut entry = pin(None);
    entry.expires_at =
        std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_secs(253_402_300_799));
    value.pins.push(entry);
    accepted(value);
}

fn clear_identity_model(value: &mut RoutingSnapshotV1, occurrence: &str) {
    match occurrence {
        "author" => {
            if let Some(author) = value.authors.first_mut() {
                author.identity.model = None;
            }
        }
        "pin" => {
            if let Some(identity) = value.pins.first_mut().and_then(|pin| pin.model.as_mut()) {
                identity.model = None;
            }
        }
        "companion" => {
            if let Some(identity) = &mut value.verified_companion {
                identity.model = None;
            }
        }
        "candidate" => {
            if let Some(candidate) = value.candidates.first_mut() {
                candidate.identity.model = None;
            }
        }
        "gate" => {
            if let Some(gate) = value.gate_expectations.first_mut() {
                gate.identity.model = None;
            }
        }
        _ => panic!("unknown fixture occurrence"),
    }
}

#[test]
fn automatic_author_model_none_refused() {
    let mut value = inventory_control();
    let token = accepted(value.clone());
    assert!(routing_snapshot(&token) == &value, "accepted control");
    clear_identity_model(&mut value, "author");
    invalid(
        value,
        InvalidInput,
        "routing_snapshot_invalid",
        "Invalid routing snapshot",
    );
}

#[test]
fn legacy_author_model_none_accepted() {
    let mut value = inventory_control();
    value.automatic = None;
    clear_identity_model(&mut value, "author");
    let token = accepted(value.clone());
    assert!(
        routing_snapshot(&token) == &value,
        "legacy identity round trip"
    );
}

#[test]
fn automatic_pin_model_none_refused() {
    let mut value = inventory_control();
    let token = accepted(value.clone());
    assert!(routing_snapshot(&token) == &value, "accepted control");
    clear_identity_model(&mut value, "pin");
    invalid(
        value,
        InvalidInput,
        "routing_snapshot_invalid",
        "Invalid routing snapshot",
    );
}

#[test]
fn legacy_pin_model_none_accepted() {
    let mut value = inventory_control();
    value.automatic = None;
    clear_identity_model(&mut value, "pin");
    let token = accepted(value.clone());
    assert!(
        routing_snapshot(&token) == &value,
        "legacy identity round trip"
    );
}

#[test]
fn automatic_companion_model_none_refused() {
    let mut value = inventory_control();
    let token = accepted(value.clone());
    assert!(routing_snapshot(&token) == &value, "accepted control");
    clear_identity_model(&mut value, "companion");
    invalid(
        value,
        InvalidInput,
        "routing_snapshot_invalid",
        "Invalid routing snapshot",
    );
}

#[test]
fn legacy_companion_model_none_accepted() {
    let mut value = inventory_control();
    value.automatic = None;
    clear_identity_model(&mut value, "companion");
    let token = accepted(value.clone());
    assert!(
        routing_snapshot(&token) == &value,
        "legacy identity round trip"
    );
}

#[test]
fn automatic_gate_model_none_refused() {
    let mut value = inventory_control();
    let token = accepted(value.clone());
    assert!(routing_snapshot(&token) == &value, "accepted control");
    clear_identity_model(&mut value, "gate");
    invalid(
        value,
        InvalidInput,
        "routing_snapshot_invalid",
        "Invalid routing snapshot",
    );
}

#[test]
fn legacy_gate_model_none_accepted() {
    let mut value = inventory_control();
    value.automatic = None;
    clear_identity_model(&mut value, "gate");
    let token = accepted(value.clone());
    assert!(
        routing_snapshot(&token) == &value,
        "legacy identity round trip"
    );
}

#[test]
fn revision_optional_boundaries() {
    let mut value = inventory_control();
    value.decision_revision = Some(9_007_199_254_740_991);
    let token = accepted(value.clone());
    assert!(routing_snapshot(&token) == &value, "accepted control");
    value.decision_revision = Some(9_007_199_254_740_992);
    invalid(
        value,
        InvalidInput,
        "routing_snapshot_invalid",
        "Invalid routing snapshot",
    );
}

#[test]
fn lower_time_boundary() {
    let mut value = fixture();
    let mut entry = pin(None);
    entry.expires_at = Some(std::time::UNIX_EPOCH);
    value.pins.push(entry);
    let token = accepted(value.clone());
    assert!(routing_snapshot(&token) == &value, "accepted epoch control");
    if let Some(minimum) =
        std::time::UNIX_EPOCH.checked_sub(std::time::Duration::from_secs(62_167_219_200))
    {
        if let Some(entry) = value.pins.first_mut() {
            entry.expires_at = Some(minimum);
        }
        accepted(value.clone());
        if let Some(earlier) = minimum.checked_sub(std::time::Duration::from_millis(1)) {
            if let Some(entry) = value.pins.first_mut() {
                entry.expires_at = Some(earlier);
            }
            invalid(
                value,
                InvalidInput,
                "routing_snapshot_invalid",
                "Invalid routing snapshot",
            );
        }
    }
}

#[test]
fn additional_invalid_guards() {
    type Change = (&'static str, fn(&mut RoutingSnapshotV1));
    let cases: [Change; 6] = [
        ("model_id", |s| {
            if let Some(a) = s.authors.first_mut() {
                a.identity.model = Some(String::new());
            }
        }),
        ("agent_id", |s| {
            if let Some(p) = s.pins.first_mut() {
                p.scope = RoutingPinScope::Agent(String::new());
            }
        }),
        ("class_map_key", |s| {
            s.class_map.remove("A");
            s.class_map.insert("E".into(), (Tier::High, Tier::Top));
        }),
        ("author_runtime", |s| {
            if let Some(a) = s.authors.first_mut() {
                a.identity.runtime_key.clear();
            }
        }),
        ("effort_level", |s| {
            if let Some(e) = s.candidates.first_mut().and_then(|c| c.efforts.as_mut()) {
                e.levels = vec![String::new()];
            }
        }),
        ("model_control", |s| {
            if let Some(a) = s.authors.first_mut() {
                a.identity.model = Some("x\u{7f}".into());
            }
        }),
    ];
    assert!(cases.len() == 6, "all invalid guards");
    for (_name, mutate) in cases {
        let mut value = inventory_control();
        accepted(value.clone());
        mutate(&mut value);
        invalid(
            value,
            InvalidInput,
            "routing_snapshot_invalid",
            "Invalid routing snapshot",
        );
    }
}

#[test]
fn retained_optional_bounds() {
    type Change = fn(&mut EffectiveChoice, String);
    let fields: [Change; 2] = [|v, s| v.cli_id = Some(s), |v, s| v.effort = Some(s)];
    assert!(fields.len() == 2, "both inherited fields");
    for set in fields {
        let mut value = fixture();
        set(&mut value.retained, "x".repeat(256));
        accepted(value.clone());
        set(&mut value.retained, "x".repeat(257));
        invalid(
            value,
            InvalidInput,
            "routing_snapshot_invalid",
            "Invalid routing snapshot",
        );
    }
}

#[test]
fn additional_accepting_alternatives() {
    let classes = ["A", "C", "D"];
    assert!(classes.len() == 3, "all remaining classes");
    for class in classes {
        let mut value = fixture();
        value.task_class = Some(class.into());
        accepted(value);
    }
    let mut value = inventory_control();
    value.task_class = None;
    accepted(value.clone());
    value.human_dimensions = vec![ChoiceDimension::Model, ChoiceDimension::Tier];
    accepted(value.clone());
    let mut other = candidate();
    other.identity.model = Some("model-b".into());
    value.candidates.push(other);
    accepted(value.clone());
    if let Some(mut author) = value.authors.first().cloned() {
        author.identity.model = Some("model-b".into());
        value.authors.push(author);
    }
    accepted(value.clone());
    value.allowed_models = vec!["model-a".into(), "model-b".into()];
    accepted(value.clone());
    value.denied_models = vec!["model-c".into(), "model-d".into()];
    accepted(value.clone());
    if let Some(e) = value
        .candidates
        .first_mut()
        .and_then(|c| c.efforts.as_mut())
    {
        e.levels = vec!["low".into(), "high".into()];
    }
    accepted(value.clone());
    if let Some(e) = value
        .candidates
        .first_mut()
        .and_then(|c| c.efforts.as_mut())
    {
        e.levels.clear();
    }
    accepted(value.clone());
    value.review_kind = RoutingReviewKind::StrongerCompanion;
    let token = accepted(value.clone());
    assert!(routing_snapshot(&token) == &value, "accepted alternatives");
}
