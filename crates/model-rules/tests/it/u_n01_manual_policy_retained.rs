use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_model_rules::model_policy::{
    CatalogEntry, ChangedPolicyKeys, ModelAssignment, ModelPolicy, ModelRole, RoleAssignments,
    TurnChoice, changed_policy_keys, default_model_policy, policy_turn_choice, resolve_assignment,
};

fn cell(model: &str, effort: Option<&str>) -> ModelAssignment {
    ModelAssignment {
        model: model.into(),
        effort: effort.map(str::to_owned),
    }
}

fn row(runtime: &str, model: &str, efforts: &[&str], alias: Option<&str>) -> CatalogEntry {
    CatalogEntry {
        cli: runtime.into(),
        model: model.into(),
        efforts: efforts.iter().map(|s| (*s).to_owned()).collect(),
        cli_id: alias.map(str::to_owned),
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

fn base() -> ModelPolicy {
    let mut p = default_model_policy();
    p.catalog = vec![
        row("runtime-a", "model-a", &["high"], None),
        row("runtime-a", "model-b", &["medium"], None),
        row("runtime-a", "model-c", &[], None),
    ];
    p.assignments.runtimes.insert(
        "runtime-a".into(),
        RoleAssignments {
            leader: None,
            worker: Some(cell("model-a", Some("high"))),
            reviewer: Some(cell("model-b", Some("medium"))),
        },
    );
    p
}

fn choice(model: Option<&str>, effort: Option<&str>, catalog: Option<&str>) -> TurnChoice {
    TurnChoice {
        model: model.map(str::to_owned),
        effort: effort.map(str::to_owned),
        catalog_model: catalog.map(str::to_owned),
    }
}

fn error(reason: &str, message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.into(),
        details: [("reason".into(), JsonValue::String(reason.into()))]
            .into_iter()
            .collect(),
    }
}

#[test]
fn retained_assignment_roles() {
    let p = base();
    assert!(
        resolve_assignment(&p, "runtime-a", ModelRole::Worker)
            == Some(cell("model-a", Some("high"))),
        "worker"
    );
    assert!(
        resolve_assignment(&p, "runtime-a", ModelRole::Reviewer)
            == Some(cell("model-b", Some("medium"))),
        "reviewer"
    );
    assert!(
        resolve_assignment(&p, "runtime-b", ModelRole::Worker).is_none(),
        "absent"
    );
}

#[test]
fn retained_leader_sentinel() {
    let mut p = base();
    p.assignments.leader = Some(cell("model-b", Some("medium")));
    let roles = [ModelRole::Leader, ModelRole::Worker, ModelRole::Reviewer];
    assert!(roles.len() == 3, "role count");
    for role in roles {
        assert!(
            resolve_assignment(&p, "leader", role) == Some(cell("model-b", Some("medium"))),
            "leader sentinel"
        );
    }
}

#[test]
fn retained_explicit_precedence() {
    let p = base();
    let explicit = cell("model-b", Some("medium"));
    let agent = cell("model-a", Some("high"));
    assert!(
        policy_turn_choice(
            &p,
            "runtime-a",
            ModelRole::Worker,
            Some(&explicit),
            Some(&agent)
        ) == Ok(choice(Some("model-b"), Some("medium"), Some("model-b"))),
        "explicit"
    );
}

#[test]
fn retained_override_and_assignment() {
    let p = base();
    let agent = cell("model-b", Some("medium"));
    assert!(
        policy_turn_choice(&p, "runtime-a", ModelRole::Worker, None, Some(&agent))
            == Ok(choice(Some("model-b"), Some("medium"), Some("model-b"))),
        "override"
    );
    assert!(
        policy_turn_choice(&p, "runtime-a", ModelRole::Worker, None, None)
            == Ok(choice(Some("model-a"), Some("high"), Some("model-a"))),
        "assignment"
    );
}

#[test]
fn retained_no_cell() {
    assert!(
        policy_turn_choice(&base(), "runtime-b", ModelRole::Worker, None, None)
            == Ok(choice(None, None, None)),
        "runtime default"
    );
}

#[test]
fn retained_original_spelling() {
    let explicit = cell("Model A", Some("high"));
    assert!(
        policy_turn_choice(
            &base(),
            "runtime-a",
            ModelRole::Worker,
            Some(&explicit),
            None
        ) == Ok(choice(Some("Model A"), Some("high"), Some("model-a"))),
        "spelling"
    );
}

#[test]
fn retained_unsupported_effort() {
    let explicit = cell("model-a", Some("medium"));
    let want = error(
        "effort_not_in_model",
        "policy uses an effort not allowed for the selected model",
    );
    assert!(
        policy_turn_choice(
            &base(),
            "runtime-a",
            ModelRole::Worker,
            Some(&explicit),
            None
        ) == Err(want),
        "unsupported effort"
    );
}

#[test]
fn retained_wrong_runtime() {
    let mut p = base();
    p.catalog[1].cli = "runtime-b".into();
    let agent = cell("model-b", Some("medium"));
    let want = error(
        "model_not_in_catalog",
        concat!(
            "policy uses a model name which runtime-a does not list; valid names: model-a, model-c; ",
            "run wefton maintenance --project <id> --actor human:<name>, ",
            "then set assignments"
        ),
    );
    assert!(
        policy_turn_choice(&p, "runtime-a", ModelRole::Worker, None, Some(&agent)) == Err(want),
        "wrong runtime"
    );
}

#[test]
fn retained_explicit_raw() {
    let explicit = cell("model-d", None);
    assert!(
        policy_turn_choice(
            &base(),
            "runtime-a",
            ModelRole::Worker,
            Some(&explicit),
            None
        ) == Ok(choice(Some("model-d"), None, Some("model-d"))),
        "raw selection"
    );
}

#[test]
fn retained_ambiguous_alias() {
    let mut p = base();
    p.catalog[0].cli_id = Some("shared-a".into());
    p.catalog[1].cli_id = Some("shared-a".into());
    let explicit = cell("shared-a", None);
    let want = error(
        "model_ambiguous",
        concat!(
            "policy model name matches more than one catalog entry (runtime-a model-a, ",
            "runtime-a model-b); name it by the exact id of one of them (reason: model_ambiguous)"
        ),
    );
    assert!(
        policy_turn_choice(&p, "runtime-a", ModelRole::Worker, Some(&explicit), None) == Err(want),
        "ambiguous alias"
    );
}

#[test]
fn retained_changed_keys() {
    let p = base();
    let empty = ChangedPolicyKeys {
        assignments: vec![],
        catalog: vec![],
        leader_agent_id: false,
    };
    assert!(changed_policy_keys(&p, &p) == empty, "unchanged");
    let mut next = p.clone();
    next.assignments.runtimes.insert(
        "runtime-a".into(),
        RoleAssignments {
            leader: None,
            worker: Some(cell("model-b", Some("medium"))),
            reviewer: Some(cell("model-b", Some("medium"))),
        },
    );
    let want = ChangedPolicyKeys {
        assignments: vec!["runtime-a.worker".into()],
        catalog: vec![],
        leader_agent_id: false,
    };
    assert!(changed_policy_keys(&p, &next) == want, "worker changed");
}

#[test]
fn retained_empty_efforts_none() {
    let explicit = cell("model-c", None);
    assert!(
        policy_turn_choice(
            &base(),
            "runtime-a",
            ModelRole::Worker,
            Some(&explicit),
            None
        ) == Ok(choice(Some("model-c"), None, Some("model-c"))),
        "no effort"
    );
}

#[test]
fn retained_empty_efforts_high() {
    let explicit = cell("model-c", Some("high"));
    let want = error(
        "effort_not_in_model",
        "policy uses an effort not allowed for the selected model",
    );
    assert!(
        policy_turn_choice(
            &base(),
            "runtime-a",
            ModelRole::Worker,
            Some(&explicit),
            None
        ) == Err(want),
        "empty efforts"
    );
}

#[test]
fn retained_long_runtime() {
    let runtime = "runtime-a".repeat(4096);
    assert!(
        resolve_assignment(&base(), &runtime, ModelRole::Worker).is_none(),
        "long key"
    );
}

#[test]
fn retained_known_effort_control() {
    let explicit = cell("model-a", Some("high"));
    assert!(
        policy_turn_choice(
            &base(),
            "runtime-a",
            ModelRole::Worker,
            Some(&explicit),
            None
        ) == Ok(choice(Some("model-a"), Some("high"), Some("model-a"))),
        "known effort"
    );
}

#[test]
fn retained_unique_alias_control() {
    let mut p = base();
    p.catalog[0].cli_id = Some("shared-a".into());
    let explicit = cell("shared-a", None);
    assert!(
        policy_turn_choice(&p, "runtime-a", ModelRole::Worker, Some(&explicit), None)
            == Ok(choice(Some("shared-a"), None, Some("model-a"))),
        "unique alias"
    );
}

#[test]
fn retained_revision_one() {
    let p = base();
    let mut next = p.clone();
    next.revision = 1;
    let want = ChangedPolicyKeys {
        assignments: vec![],
        catalog: vec![],
        leader_agent_id: false,
    };
    assert!(changed_policy_keys(&p, &next) == want, "revision ignored");
}

#[test]
fn retained_worker_removed() {
    let p = base();
    let mut next = p.clone();
    next.assignments
        .runtimes
        .get_mut("runtime-a")
        .unwrap()
        .worker = None;
    let want = ChangedPolicyKeys {
        assignments: vec!["runtime-a.worker".into()],
        catalog: vec![],
        leader_agent_id: false,
    };
    assert!(changed_policy_keys(&p, &next) == want, "worker removed");
}

#[test]
fn retained_revision_zero() {
    let p = base();
    let want = ChangedPolicyKeys {
        assignments: vec![],
        catalog: vec![],
        leader_agent_id: false,
    };
    assert!(
        changed_policy_keys(&p, &p) == want,
        "zero revision unchanged"
    );
}
