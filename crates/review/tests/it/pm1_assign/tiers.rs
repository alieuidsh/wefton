use super::*;
#[test]
fn community_pass_never_satisfies_required_review() {
    // Required review cannot be assigned to a community reviewer.
    let fx = fixture(Some("require"), &[("rev-x", "unverified")]);
    let err = assign(&fx, LEAD, "rev-x", false).expect_err("community reviewer refused");
    assert_eq!(reason(&err), "community_reviewer_not_gating");
    // Prefer mode substitutes a verified cross-vendor reviewer instead.
    let fx = fixture(
        Some("prefer"),
        &[("rev-x", "unverified"), ("rev-y", "anthropic")],
    );
    let outcome = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    assert_eq!(assigned_to(&outcome), "rev-y");
    let fx = fixture(None, &[("rev-x", "unverified")]);
    fx.ports.store.seed(
        "agent-admissions",
        "rev-x",
        obj(vec![
            ("runtimeId", s("unverified.cli")),
            ("runtime_admission", s("community")),
        ]),
    );
    assign(&fx, LEAD, "rev-x", false).expect("advisory assigned");
    record_review(&recorder(&fx), &pass_by_rev_x()).expect("recorded");
    let stored = task(&fx);
    let reviews = match stored.fields.get("reviews") {
        Some(JsonValue::Array(rows)) => rows.clone(),
        other => panic!("reviews stored: {other:?}"),
    };
    let row = &reviews[0];
    let JsonValue::Object(fields) = row else {
        panic!("row object")
    };
    assert_eq!(fields.get("reviewer_tier"), Some(&s("community")));
    assert_eq!(fields.get("advisory"), Some(&JsonValue::Bool(true)));
    assert!(
        wefton_feature_ports::review_freshness::selected_pass(&stored.fields).is_none(),
        "community PASS must remain advisory"
    );
    // A verified reviewer can satisfy required review.
    let fx = fixture(Some("off"), &[("rev-x", "openai")]);
    fx.ports.store.seed(
        "agent-admissions",
        "rev-x",
        obj(vec![
            ("runtimeId", s("openai.cli")),
            ("runtime_admission", s("signed")),
        ]),
    );
    assign(&fx, LEAD, "rev-x", false).expect("assigned");
    record_review(&recorder(&fx), &pass_by_rev_x()).expect("recorded");
    let stored = task(&fx);
    let selected = wefton_feature_ports::review_freshness::selected_pass(&stored.fields)
        .expect("verified PASS satisfies required review");
    assert_eq!(selected.get("reviewer_tier"), Some(&s("verified")));
    assert_eq!(selected.get("advisory"), Some(&JsonValue::Bool(false)));
}

#[test]
fn community_without_snapshot_stays_advisory() {
    let fx = fixture(None, &[("rev-x", "unverified")]);
    assign(&fx, LEAD, "rev-x", false).expect("advisory assigned");
    record_review(&recorder(&fx), &pass_by_rev_x()).expect("recorded");
    let stored = task(&fx);
    let Some(JsonValue::Array(rows)) = stored.fields.get("reviews") else {
        panic!("missing reviews")
    };
    let JsonValue::Object(fields) = &rows[0] else {
        panic!("missing row")
    };
    assert_eq!(fields.get("reviewer_tier"), Some(&s("community")));
    assert_eq!(fields.get("advisory"), Some(&JsonValue::Bool(true)));
    assert!(wefton_feature_ports::review_freshness::selected_pass(&stored.fields).is_none());
}

#[test]
fn tier_name_is_not_admission_evidence() {
    let fx = fixture(Some("off"), &[("rev-x", "openai")]);
    fx.ports.store.seed(
        "agent-admissions",
        "rev-x",
        obj(vec![
            ("runtimeId", s("openai.cli")),
            ("runtime_admission", s("verified")),
        ]),
    );
    refused_without_writes(&fx);
}

fn snapshot(fx: &Fixture, id: &str, runtime: &str, admission: &str, tier: Option<&str>) {
    let mut fields = vec![
        ("runtimeId", s(runtime)),
        ("runtime_admission", s(admission)),
    ];
    if let Some(label) = tier {
        fields.push(("runtime_tier", s(label)));
    }
    fx.ports.store.seed("agent-admissions", id, obj(fields));
}

fn refused_without_writes(fx: &Fixture) {
    let before = fx.ports.store.rows.lock().unwrap().clone();
    let audit_count = audits(fx).len();
    let copies = fx.data.join("review-copies");
    let result = assign(fx, LEAD, "rev-x", false);
    let Err(error) = result else {
        panic!("assigned with inconsistent evidence")
    };
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(reason(&error), "review_runtime_unconfirmed");
    assert_eq!(*fx.ports.store.rows.lock().unwrap(), before);
    assert_eq!(audits(fx).len(), audit_count);
    assert!(!copies.exists() || copies.read_dir().unwrap().next().is_none());
}

#[test]
fn conflicting_review_evidence_refuses_assignment_without_writes() {
    for (runtime, admission, tier) in [
        ("unverified.cli", "community", None),
        ("anthropic.cli", "community", None),
        ("anthropic.cli", "invalid", None),
        ("anthropic.cli", "signed", Some("community")),
    ] {
        let fx = fixture(Some("require"), &[("rev-x", "anthropic")]);
        snapshot(&fx, "rev-x", runtime, admission, tier);
        refused_without_writes(&fx);
    }
    let fx = fixture(Some("require"), &[("rev-x", "anthropic")]);
    snapshot(&fx, "worker", "openai.cli", "signed", Some("community"));
    refused_without_writes(&fx);
}

#[test]
fn substituted_review_evidence_is_checked_before_copy() {
    let fx = fixture(
        Some("prefer"),
        &[("rev-x", "openai"), ("rev-y", "anthropic")],
    );
    snapshot(&fx, "rev-y", "unverified.cli", "community", None);
    refused_without_writes(&fx);
}

#[test]
fn changed_review_evidence_refuses_record_without_writes() {
    for agent in ["worker", "rev-x"] {
        let fx = fixture(Some("require"), &[("rev-x", "anthropic")]);
        assign(&fx, LEAD, "rev-x", false).unwrap();
        snapshot(&fx, agent, "unverified.cli", "community", None);
        let before = fx.ports.store.rows.lock().unwrap().clone();
        let error = record_review(&recorder(&fx), &pass_by_rev_x()).expect_err("changed admission");
        assert_eq!(reason(&error), "review_runtime_unconfirmed");
        assert_eq!(*fx.ports.store.rows.lock().unwrap(), before);
    }
}

#[test]
fn legacy_review_evidence_counts_only_at_the_reviewed_commit() {
    use wefton_feature_ports::review_freshness::{compare, selected_pass};
    for (admission, tier) in [
        (None, "legacy"),
        (Some("signed"), "verified"),
        (Some("user_confirmed"), "verified"),
        (Some("local_verified"), "verified"),
    ] {
        let fx = fixture(Some("require"), &[("rev-x", "anthropic")]);
        if let Some(admission) = admission {
            snapshot(&fx, "rev-x", "anthropic.cli", admission, Some(tier));
        }
        let outcome = assign(&fx, LEAD, "rev-x", false).unwrap();
        let JsonValue::Object(fields) = outcome.task else {
            panic!("missing assignment")
        };
        assert_eq!(fields.get("reviewer_tier"), Some(&s(tier)));
        assert_eq!(fields.get("author_tier"), Some(&s("legacy")));
        record_review(&recorder(&fx), &pass_by_rev_x()).unwrap();
        let stored = task(&fx);
        let pass = selected_pass(&stored.fields).expect("eligible verdict");
        let ledger = fx.ports.store.list("review-records", &|_| true).unwrap();
        for entry in [pass, &ledger[0].fields] {
            assert_eq!(entry.get("reviewer_tier"), Some(&s(tier)));
            assert_eq!(entry.get("author_tier"), Some(&s("legacy")));
            assert_eq!(entry.get("advisory"), Some(&JsonValue::Bool(false)));
        }
        let Some(JsonValue::String(oid)) = pass.get("reviewedOid") else {
            panic!("missing reviewed commit")
        };
        assert_eq!(compare(&stored.fields, Some(oid)).state(), "fresh");
        assert_eq!(
            compare(&stored.fields, Some(&"0".repeat(40))).state(),
            "stale"
        );
    }
}
