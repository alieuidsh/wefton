use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_model_rules::model_policy::{
    CatalogEntry, ChangedPolicyKeys, ModelAssignment, ModelAssignments, ModelPolicy,
    ModelRole as R, RoleAssignments, TurnChoice, changed_policy_keys as ck,
    default_model_policy as dp, policy_turn_choice as tc, resolve_assignment as ra,
    validate_model_policy as vp,
};

fn policy() -> ModelPolicy {
    ModelPolicy {
        catalog: Vec::new(),
        assignments: ModelAssignments {
            leader: None,
            runtimes: BTreeMap::new(),
        },
        leader_agent_id: None,
        agent_overrides: BTreeMap::new(),
        task_tier_map: None,
        revision: 0,
        allowed_models: Vec::new(),
        denied_models: Vec::new(),
    }
}
#[test]
fn assignment_worker_cell() {
    let mut value = policy();
    let cell = ModelAssignment {
        model: "model-a".into(),
        effort: None,
    };
    value.assignments.runtimes.insert(
        "rt-a".into(),
        RoleAssignments {
            leader: None,
            worker: Some(cell.clone()),
            reviewer: None,
        },
    );
    assert!(
        ra(&value, "rt-a", R::Worker) == Some(cell),
        "worker cell is returned"
    );
}
#[test]
fn equal_policy_keys() {
    let value = policy();
    assert!(
        ck(&value, &value)
            == ChangedPolicyKeys {
                assignments: Vec::new(),
                catalog: Vec::new(),
                leader_agent_id: false,
            },
        "equal policies have no changed keys"
    );
}

fn c(model: &str, effort: Option<&str>) -> ModelAssignment {
    ModelAssignment {
        model: model.into(),
        effort: effort.map(str::to_string),
    }
}

fn row(runtime: &str, model: &str, id: Option<&str>) -> CatalogEntry {
    CatalogEntry {
        cli: runtime.into(),
        model: model.into(),
        efforts: vec!["low".into()],
        cli_id: id.map(str::to_string),
        price: None,
        effort_multipliers: None,
        tier_evidence: None,
        tier_override: None,
        available: None,
        discovery_source: None,
        raw_ids: Vec::new(),
        tier_provenance: None,
        price_provenance: None,
        usage_provenance: None,
        research_state: None,
        alias_for: None,
        probed_at: None,
        probed_binary_hash: None,
        probed_sign_in: None,
    }
}

fn fixture() -> ModelPolicy {
    let mut value = policy();
    let mut leader = row("rt-a", "model-b", None);
    leader.efforts = vec!["medium".into()];
    let mut reviewer = row("rt-a", "model-c", None);
    reviewer.efforts = vec!["high".into()];
    value.catalog = vec![row("rt-a", "model-a", Some("id-a")), leader, reviewer];
    value.assignments.runtimes.insert(
        "rt-a".into(),
        RoleAssignments {
            leader: Some(c("model-b", Some("medium"))),
            worker: Some(c("model-a", Some("low"))),
            reviewer: Some(c("model-c", Some("high"))),
        },
    );
    value
}

fn ch(model: Option<&str>, effort: Option<&str>, catalog: Option<&str>) -> TurnChoice {
    TurnChoice {
        model: model.map(str::to_string),
        effort: effort.map(str::to_string),
        catalog_model: catalog.map(str::to_string),
    }
}
#[test]
fn assignment_leader_cell() {
    let p = fixture();
    assert!(
        ra(&p, "rt-a", R::Leader) == Some(c("model-b", Some("medium"))),
        "assignment_leader_cell"
    );
}
#[test]
fn assignment_reviewer_cell() {
    let p = fixture();
    assert!(
        ra(&p, "rt-a", R::Reviewer) == Some(c("model-c", Some("high"))),
        "assignment_reviewer_cell"
    );
}
#[test]
fn assignment_top_leader() {
    let mut p = fixture();
    p.assignments.leader = Some(c("model-b", None));
    assert!(
        ra(&p, "leader", R::Reviewer) == Some(c("model-b", None)),
        "assignment_top_leader"
    );
}
#[test]
fn assignment_unknown() {
    let p = fixture();
    assert!(ra(&p, "rt-b", R::Worker).is_none(), "assignment_unknown");
}
#[test]
fn assignment_empty() {
    let p = policy();
    assert!(ra(&p, "rt-a", R::Worker).is_none(), "assignment_empty");
}
#[test]
fn assignment_null_role() {
    let mut p = fixture();
    if let Some(roles) = p.assignments.runtimes.get_mut("rt-a") {
        roles.worker = None;
    }
    assert!(ra(&p, "rt-a", R::Worker).is_none(), "assignment_null_role");
    assert!(
        ra(&p, "rt-a", R::Leader) == Some(c("model-b", Some("medium"))),
        "leader remains"
    );
    assert!(
        ra(&p, "rt-a", R::Reviewer) == Some(c("model-c", Some("high"))),
        "reviewer remains"
    );
}
#[test]
fn assignment_copy() {
    let p = fixture();
    let mut got = ra(&p, "rt-a", R::Worker);
    if let Some(ref mut v) = got {
        v.model.clear();
    }
    assert!(
        ra(&p, "rt-a", R::Worker) == Some(c("model-a", Some("low"))),
        "assignment_copy"
    );
}
#[test]
fn turn_assignment() {
    let p = fixture();
    assert!(
        tc(&p, "rt-a", R::Worker, None, None)
            == Ok(ch(Some("model-a"), Some("low"), Some("model-a"))),
        "turn_assignment"
    );
}
#[test]
fn turn_explicit() {
    let p = fixture();
    let x = c("model-b", None);
    let y = c("model-a", Some("low"));
    let expected = ch(Some("model-b"), None, Some("model-b"));
    assert!(
        tc(&p, "rt-a", R::Worker, Some(&x), Some(&y)) == Ok(expected),
        "turn_explicit"
    );
}
#[test]
fn turn_override() {
    let p = fixture();
    let x = c("model-b", None);
    let expected = ch(Some("model-b"), None, Some("model-b"));
    assert!(
        tc(&p, "rt-a", R::Worker, None, Some(&x)) == Ok(expected),
        "turn_override"
    );
}
#[test]
fn turn_nothing() {
    let p = policy();
    assert!(
        tc(&p, "rt-a", R::Worker, None, None) == Ok(ch(None, None, None)),
        "turn_nothing"
    );
}
#[test]
fn turn_normalize() {
    let p = fixture();
    let x = c(" Model_A ", None);
    assert!(
        tc(&p, "rt-a", R::Worker, Some(&x), None)
            == Ok(ch(Some(" Model_A "), None, Some("model-a"))),
        "turn_normalize"
    );
}
#[test]
fn turn_effort_none() {
    let p = fixture();
    let x = c("model-a", None);
    assert!(
        tc(&p, "rt-a", R::Worker, Some(&x), None) == Ok(ch(Some("model-a"), None, Some("model-a"))),
        "turn_effort_none"
    );
}
#[test]
fn turn_cli_id() {
    let p = fixture();
    let x = c("id-a", Some("low"));
    assert!(
        tc(&p, "rt-a", R::Worker, Some(&x), None)
            == Ok(ch(Some("id-a"), Some("low"), Some("model-a"))),
        "turn_cli_id"
    );
}
#[test]
fn default_fields() {
    let expected = policy();
    assert!(dp() == expected, "default_fields");
}
#[test]
fn default_twice() {
    let first = dp();
    assert!(dp() == first, "default_twice");
}
#[test]
fn changed_top() {
    let a = policy();
    let mut b = policy();
    b.assignments.leader = Some(c("model-a", None));
    assert!(
        ck(&a, &b).assignments == vec!["leader".to_string()],
        "changed_top"
    );
}
#[test]
fn changed_add() {
    let a = policy();
    let mut b = policy();
    b.assignments.leader = Some(c("model-a", None));
    assert!(
        ck(&a, &b).assignments == vec!["leader".to_string()],
        "changed_add"
    );
}
#[test]
fn changed_runtime() {
    let a = policy();
    let mut b = policy();
    b.assignments.runtimes.insert(
        "rt-a".into(),
        RoleAssignments {
            leader: None,
            worker: Some(c("model-a", None)),
            reviewer: None,
        },
    );
    assert!(
        ck(&a, &b).assignments == vec!["rt-a.worker".to_string()],
        "changed_runtime"
    );
}
#[test]
fn changed_removed() {
    let a = fixture();
    let mut b = a.clone();
    if let Some(r) = b.assignments.runtimes.get_mut("rt-a") {
        r.worker = None;
    }
    assert!(
        ck(&a, &b).assignments == vec!["rt-a.worker".to_string()],
        "changed_removed"
    );
}
#[test]
fn changed_value() {
    let a = fixture();
    let mut b = a.clone();
    if let Some(r) = b.assignments.runtimes.get_mut("rt-a") {
        r.worker = Some(c("model-b", None));
    }
    assert!(
        ck(&a, &b).assignments == vec!["rt-a.worker".to_string()],
        "changed_value"
    );
}
#[test]
fn catalog_added() {
    let a = policy();
    let mut b = a.clone();
    b.catalog.push(row("rt-a", "model-a", None));
    assert!(
        ck(&a, &b).catalog == vec!["rt-a/model-a".to_string()],
        "catalog_added"
    );
}
#[test]
fn catalog_removed() {
    let mut a = policy();
    a.catalog.push(row("rt-a", "model-a", None));
    let b = policy();
    assert!(
        ck(&a, &b).catalog == vec!["rt-a/model-a".to_string()],
        "catalog_removed"
    );
}
#[test]
fn catalog_changed() {
    let mut a = policy();
    a.catalog.push(row("rt-a", "model-a", None));
    let mut b = a.clone();
    if let Some(first) = b.catalog.first_mut() {
        first.efforts.push("high".into());
    }
    assert!(
        ck(&a, &b).catalog == vec!["rt-a/model-a".to_string()],
        "catalog_changed"
    );
}
#[test]
fn leader_changed() {
    let a = policy();
    let mut b = a.clone();
    b.leader_agent_id = Some("agent".into());
    assert!(ck(&a, &b).leader_agent_id, "leader_changed");
}
#[test]
fn changes_order() {
    let a = fixture();
    let mut b = a.clone();
    b.assignments.leader = Some(c("model-b", None));
    if let Some(r) = b.assignments.runtimes.get_mut("rt-a") {
        r.worker = None;
        r.reviewer = None;
    }
    assert!(
        ck(&a, &b).assignments
            == vec![
                "leader".to_string(),
                "rt-a.worker".to_string(),
                "rt-a.reviewer".to_string()
            ],
        "changes_order"
    );
}
#[test]
fn turn_missing_model() {
    let x = c(&"x".repeat(8192), None);
    let result = tc(&fixture(), "rt-a", R::Worker, None, Some(&x));
    assert!(
        edge_hint(result, "model_not_in_catalog"),
        "missing model code, reason and hint"
    );
}
#[test]
fn turn_other_runtime() {
    let mut p = fixture();
    p.catalog.push(row("rt-b", "model-d", None));
    let x = c("model-d", None);
    let result = tc(&p, "rt-a", R::Worker, None, Some(&x));
    assert!(
        edge_hint(result, "model_not_in_catalog"),
        "runtime code, reason and hint"
    );
}
#[test]
fn turn_bad_effort() {
    let x = c("model-a", Some("high"));
    let result = tc(&fixture(), "rt-a", R::Worker, Some(&x), None);
    assert!(
        edge_error(result, "effort_not_in_model"),
        "effort code and reason"
    );
}
#[test]
fn resolve_assignment_runtime_cases() {
    for (name, runtime, message) in [
        ("resolve_assignment_runtime_empty", "", "runtime empty"),
        (
            "resolve_assignment_runtime_whitespace",
            "  ",
            "runtime whitespace",
        ),
        (
            "resolve_assignment_runtime_unicode",
            "运行",
            "runtime unicode",
        ),
    ] {
        let _case_name = crate::CaseName(name);
        let p = fixture();
        assert!(
            ra(&p, runtime, R::Worker).is_none(),
            "{message} (case {name})"
        );
    }
}
#[test]
fn resolve_assignment_runtime_long() {
    let p = fixture();
    assert!(
        ra(&p, &"x".repeat(8192), R::Worker).is_none(),
        "runtime long"
    );
}
#[test]
fn policy_turn_choice_runtime_cases() {
    for (name, runtime, message) in [
        ("policy_turn_choice_runtime_empty", "", "runtime empty"),
        (
            "policy_turn_choice_runtime_whitespace",
            "  ",
            "runtime whitespace",
        ),
        (
            "policy_turn_choice_runtime_unicode",
            "运行",
            "runtime unicode",
        ),
        ("turn_unknown_runtime", "rt-b", "none"),
    ] {
        let _case_name = crate::CaseName(name);
        let p = fixture();
        assert!(
            tc(&p, runtime, R::Worker, None, None) == Ok(ch(None, None, None)),
            "{message} (case {name})"
        );
    }
}
#[test]
fn policy_turn_choice_runtime_long() {
    let p = fixture();
    assert!(
        tc(&p, &"x".repeat(8192), R::Worker, None, None) == Ok(ch(None, None, None)),
        "runtime long"
    );
}
#[test]
fn turn_explicit_unlisted() {
    let p = fixture();
    let name = "x".repeat(8192);
    let x = c(&name, None);
    assert!(
        tc(&p, "rt-a", R::Worker, Some(&x), None) == Ok(ch(Some(&name), None, Some(&name))),
        "explicit unlisted model passes through"
    );
    let x = c(&name, Some("high"));
    assert!(
        tc(&p, "rt-a", R::Worker, Some(&x), None) == Ok(ch(Some(&name), Some("high"), Some(&name))),
        "an unlisted model does not validate effort"
    );
}
#[test]
fn turn_other_runtime_control() {
    let mut p = fixture();
    p.catalog.push(row("rt-b", "model-d", None));
    let x = c("model-d", None);
    assert!(
        tc(&p, "rt-b", R::Worker, None, Some(&x)) == Ok(ch(Some("model-d"), None, Some("model-d"))),
        "runtime containing model accepts override"
    );
}
#[test]
fn turn_role_leader() {
    let p = fixture();
    let expected = ch(Some("model-b"), Some("medium"), Some("model-b"));
    assert!(
        tc(&p, "rt-a", R::Leader, None, None) == Ok(expected),
        "leader role choice"
    );
}
#[test]
fn turn_role_reviewer() {
    let p = fixture();
    assert!(
        tc(&p, "rt-a", R::Reviewer, None, None)
            == Ok(ch(Some("model-c"), Some("high"), Some("model-c"))),
        "reviewer role choice"
    );
}
#[test]
fn turn_override_control() {
    let p = fixture();
    let x = c("model-a", None);
    assert!(
        tc(&p, "rt-a", R::Worker, None, Some(&x)) == Ok(ch(Some("model-a"), None, Some("model-a"))),
        "valid override choice"
    );
}
#[test]
fn default_copies_independent() {
    let mut first = dp();
    first.assignments.leader = Some(c("model-a", None));
    assert!(dp() == policy(), "default is independent");
}
fn edge_policy(kind: &str) -> ModelPolicy {
    let mut p = fixture();
    match kind {
        "duplicate" => p.catalog.push(row("rt-a", "model-a", Some("id-b"))),
        "negative" => {
            if let Some(r) = p.catalog.first_mut() {
                r.effort_multipliers = Some(BTreeMap::from([("low".into(), -1.0)]));
            }
        }
        _ => {
            if let Some(r) = p.assignments.runtimes.get_mut("rt-a") {
                r.worker = Some(match kind {
                    "effort" => c("model-a", Some("missing")),
                    "missing" => c(&"x".repeat(8192), Some("low")),
                    _ => c(kind, Some("low")),
                });
            }
        }
    }
    p
}
fn edge_resolve(kind: &str) -> Option<ModelAssignment> {
    ra(&edge_policy(kind), "rt-a", R::Worker)
}
fn edge_keys(kind: &str, before: bool) -> Vec<String> {
    let original = fixture();
    let changed = edge_policy(kind);
    let keys = if before {
        ck(&changed, &original)
    } else {
        ck(&original, &changed)
    };
    match kind {
        "negative" | "duplicate" => keys.catalog,
        _ => keys.assignments,
    }
}
fn edge_error(result: Result<TurnChoice, WeftonError>, why: &str) -> bool {
    match result {
        Err(e) => {
            e.code == ErrorCode::InvalidInput
                && e.details.get("reason") == Some(&JsonValue::String(why.into()))
        }
        Ok(_) => false,
    }
}
fn edge_choice(kind: &str) -> Result<TurnChoice, WeftonError> {
    tc(&edge_policy(kind), "rt-a", R::Worker, None, None)
}
#[test]
fn edge_resolve_cases() {
    for (name, kind, expected, message) in [
        (
            "edge_resolve_empty",
            "",
            c("", Some("low")),
            "edge_resolve_empty",
        ),
        (
            "edge_resolve_space",
            " ",
            c(" ", Some("low")),
            "edge_resolve_space",
        ),
        (
            "edge_resolve_unicode",
            "模型",
            c("模型", Some("low")),
            "edge_resolve_unicode",
        ),
        (
            "edge_resolve_unknown",
            "missing",
            c(&"x".repeat(8192), Some("low")),
            "unknown",
        ),
        (
            "edge_resolve_effort",
            "effort",
            c("model-a", Some("missing")),
            "effort",
        ),
        (
            "edge_resolve_duplicate",
            "duplicate",
            c("model-a", Some("low")),
            "duplicate",
        ),
        (
            "edge_resolve_negative",
            "negative",
            c("model-a", Some("low")),
            "negative",
        ),
    ] {
        let _case_name = crate::CaseName(name);
        assert!(
            edge_resolve(kind) == Some(expected),
            "{message} (case {name})"
        );
    }
}
#[test]
fn edge_policy_turn_hint_cases() {
    for (name, kind, message) in [
        ("edge_policy_turn_empty", "", "edge_policy_turn_empty"),
        ("edge_policy_turn_space", " ", "edge_policy_turn_space"),
        (
            "edge_policy_turn_unicode",
            "模型",
            "edge_policy_turn_unicode",
        ),
        (
            "edge_policy_turn_unknown",
            "missing",
            "edge_policy_turn_unknown",
        ),
    ] {
        let _case_name = crate::CaseName(name);
        assert!(
            edge_hint(edge_choice(kind), "model_not_in_catalog"),
            "{message} (case {name})"
        );
    }
}
#[test]
fn edge_before_cases() {
    for (name, kind, expected, message) in [
        ("edge_before_empty", "", "rt-a.worker", "edge_before_empty"),
        ("edge_before_space", " ", "rt-a.worker", "edge_before_space"),
        (
            "edge_before_unicode",
            "模型",
            "rt-a.worker",
            "edge_before_unicode",
        ),
        (
            "edge_before_unknown",
            "missing",
            "rt-a.worker",
            "edge_before_unknown",
        ),
        (
            "edge_before_effort",
            "effort",
            "rt-a.worker",
            "edge_before_effort",
        ),
        (
            "edge_before_duplicate",
            "duplicate",
            "rt-a/model-a",
            "duplicate",
        ),
        (
            "edge_before_negative",
            "negative",
            "rt-a/model-a",
            "negative",
        ),
    ] {
        let _case_name = crate::CaseName(name);
        assert!(
            edge_keys(kind, true) == vec![expected.to_string()],
            "{message} (case {name})"
        );
    }
}
#[test]
fn edge_after_cases() {
    for (name, kind, expected, message) in [
        ("edge_after_empty", "", "rt-a.worker", "edge_after_empty"),
        ("edge_after_space", " ", "rt-a.worker", "edge_after_space"),
        (
            "edge_after_unicode",
            "模型",
            "rt-a.worker",
            "edge_after_unicode",
        ),
        (
            "edge_after_unknown",
            "missing",
            "rt-a.worker",
            "edge_after_unknown",
        ),
        (
            "edge_after_effort",
            "effort",
            "rt-a.worker",
            "edge_after_effort",
        ),
        (
            "edge_after_duplicate",
            "duplicate",
            "rt-a/model-a",
            "duplicate",
        ),
        (
            "edge_after_negative",
            "negative",
            "rt-a/model-a",
            "negative",
        ),
    ] {
        let _case_name = crate::CaseName(name);
        assert!(
            edge_keys(kind, false) == vec![expected.to_string()],
            "{message} (case {name})"
        );
    }
}
#[test]
fn edge_policy_turn_effort() {
    assert!(
        edge_error(edge_choice("effort"), "effort_not_in_model"),
        "edge_policy_turn_effort"
    );
}
#[test]
fn edge_policy_turn_duplicate() {
    assert!(
        edge_error(edge_choice("duplicate"), "model_ambiguous"),
        "edge_policy_turn_duplicate"
    );
}
#[test]
fn edge_policy_turn_negative() {
    assert!(
        edge_choice("negative") == Ok(ch(Some("model-a"), Some("low"), Some("model-a"))),
        "ok"
    );
}
fn edge_hint(result: Result<TurnChoice, WeftonError>, why: &str) -> bool {
    match result {
        Err(e) => {
            e.code == ErrorCode::InvalidInput
                && e.details.get("reason") == Some(&JsonValue::String(why.into()))
                && e.message.contains("wefton maintenance")
        }
        Ok(_) => false,
    }
}
fn ex(value: ModelAssignment) -> Result<TurnChoice, WeftonError> {
    tc(&fixture(), "rt-a", R::Worker, Some(&value), None)
}
fn ov(value: ModelAssignment) -> Result<TurnChoice, WeftonError> {
    tc(&fixture(), "rt-a", R::Worker, None, Some(&value))
}
#[test]
fn edge_explicit_empty() {
    assert!(
        edge_hint(ex(c("", None)), "model_not_in_catalog"),
        "empty explicit"
    );
}
#[test]
fn edge_explicit_space() {
    assert!(
        edge_hint(ex(c(" ", None)), "model_not_in_catalog"),
        "space explicit"
    );
}
#[test]
fn edge_explicit_unicode() {
    assert!(
        ex(c("模型", None)) == Ok(ch(Some("模型"), None, Some("模型"))),
        "unicode"
    );
}
#[test]
fn edge_override_empty() {
    assert!(
        edge_hint(ov(c("", None)), "model_not_in_catalog"),
        "empty override"
    );
}
#[test]
fn edge_override_space() {
    assert!(
        edge_hint(ov(c(" ", None)), "model_not_in_catalog"),
        "space override"
    );
}
#[test]
fn edge_override_unicode() {
    assert!(
        edge_hint(ov(c("模型", None)), "model_not_in_catalog"),
        "unicode override"
    );
}
#[test]
fn edge_override_effort() {
    assert!(
        edge_error(ov(c("model-a", Some("high"))), "effort_not_in_model"),
        "effort"
    );
}
#[test]
fn edge_resolve_bad_runtime() {
    assert!(
        ra(&fixture(), "unknown", R::Worker).is_none(),
        "unknown runtime"
    );
}
#[test]
fn edge_choice_bad_runtime() {
    assert!(
        tc(&fixture(), "unknown", R::Worker, None, None) == Ok(ch(None, None, None)),
        "none"
    );
}
#[test]
fn override_blank_effort() {
    assert!(
        edge_error(ov(c("model-a", Some(""))), "effort_not_in_model"),
        "blank effort reason and code"
    );
}
#[test]
fn override_bom_normalizes() {
    let name = "model\u{feff}-a";
    assert!(
        ov(c(name, None)) == Ok(ch(Some(name), None, Some("model-a"))),
        "BOM is ECMAScript whitespace"
    );
}
#[test]
fn override_nel_is_not_space() {
    assert!(
        edge_hint(ov(c("model\u{85}-a", None)), "model_not_in_catalog"),
        "NEL is not ECMAScript whitespace"
    );
}
#[test]
fn validate_bom_assignment() {
    let mut p = fixture();
    if let Some(roles) = p.assignments.runtimes.get_mut("rt-a") {
        roles.worker = Some(c("model\u{feff}-a", Some("low")));
    }
    assert!(vp(&p) == Ok(()), "BOM validates");
}
fn rej(kind: &str, reason: &str) -> bool {
    let mut p = fixture();
    match kind {
        "empty" => p.leader_agent_id = Some("".into()),
        "space" => p.leader_agent_id = Some(" ".into()),
        "empty_catalog" => p.catalog.clear(),
        "duplicate" => p.catalog.push(row("rt-a", "model-a", Some("id-a"))),
        "negative" => {
            if let Some(row) = p.catalog.first_mut() {
                row.effort_multipliers = Some(BTreeMap::from([("low".into(), -1.0)]));
            }
        }
        _ => {
            if let Some(roles) = p.assignments.runtimes.get_mut("rt-a") {
                roles.worker = Some(if kind == "effort" {
                    c("model-a", Some("missing"))
                } else {
                    c("missing", Some("low"))
                });
            }
        }
    }
    match vp(&p) {
        Err(error) => {
            error.code == ErrorCode::InvalidInput
                && error.details.get("reason") == Some(&JsonValue::String(reason.into()))
                && (reason != "model_not_in_catalog"
                    || error.message.contains("wefton maintenance"))
        }
        Ok(()) => false,
    }
}
#[test]
fn validation_control() {
    assert!(vp(&fixture()) == Ok(()), "valid policy");
}
#[test]
fn validation_zero_revision() {
    let p = ModelPolicy {
        revision: 0,
        ..fixture()
    };
    assert!(vp(&p) == Ok(()), "zero");
}
#[test]
fn validation_absent_leader() {
    let p = ModelPolicy {
        leader_agent_id: None,
        ..fixture()
    };
    assert!(vp(&p) == Ok(()), "absent");
}
#[test]
fn validation_empty_text() {
    assert!(rej("empty", "policy_invalid"), "empty");
}
#[test]
fn validation_space_text() {
    assert!(rej("space", "policy_invalid"), "space");
}
#[test]
fn validation_empty_list() {
    assert!(rej("empty_catalog", "assignment_cli_unknown"), "empty");
}
#[test]
fn validation_bad_effort() {
    assert!(rej("effort", "effort_not_in_model"), "effort");
}
#[test]
fn validation_negative() {
    assert!(rej("negative", "catalog_entry_invalid"), "negative");
}
#[test]
fn validation_duplicate() {
    assert!(rej("duplicate", "catalog_duplicate"), "duplicate");
}
#[test]
fn validation_missing() {
    assert!(rej("missing", "model_not_in_catalog"), "missing");
}
