#[path = "u_c4_usage_a_pool_sources/fs_stub.rs"]
mod fs_stub;

use crate::budget_fakes;

include!("common/pool_sources_fakes.rs");

use wefton_usage::budget::reset_budget;

fn field<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    match value {
        JsonValue::Object(map) => map.get(key),
        _ => None,
    }
}

fn text(value: &JsonValue, key: &str) -> Option<String> {
    match field(value, key) {
        Some(JsonValue::String(s)) => Some(s.clone()),
        _ => None,
    }
}

fn number(value: &JsonValue, key: &str) -> Option<u64> {
    match field(value, key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => Some(*n),
        _ => None,
    }
}

fn agents_with_roles(roles: &[(&str, &str)]) -> Arc<budget_fakes::MemAgents> {
    let mut agents = budget_fakes::agents(Vec::new(), None);
    for (id, role) in roles {
        agents.roles.insert((*id).into(), (*role).into());
    }
    Arc::new(agents)
}

fn bound_sources(roles: &[(&str, &str)]) -> wefton_usage::pool_sources::PoolSources {
    fixture().with_agents(agents_with_roles(roles))
}

fn set_request(actor: &str) -> PoolSourcesRequest {
    PoolSourcesRequest {
        pool: "openai".into(),
        data_dir: vec![PathBuf::from("/tmp/source")],
        state_dir: None,
        actor: actor.into(),
    }
}

fn calibrate_request(actor: &str) -> CalibrateRequest {
    CalibrateRequest {
        pool: "openai".into(),
        window: "weekly".into(),
        used_percent: 50.0,
        model: None,
        resets_at: None,
        actor: actor.into(),
    }
}

fn budget_reset_events(audit: &budget_fakes::MemAudit) -> Vec<AuditRecord> {
    audit
        .records()
        .into_iter()
        .filter(|r| r.action == "budget.reset")
        .collect()
}

fn quota_reset_by(actor: &str) {
    let (ledger, _, _, audit) = budget_fakes::fixture(budget_fakes::agents(
        vec![budget_fakes::binding("subscription.codex")],
        Some("lead1".into()),
    ));
    let first = reset_budget(
        &ledger,
        "p",
        "subscription.codex",
        actor,
        budget_fakes::ms(1),
    )
    .expect("quota pool reset passes");
    assert_eq!(first.epoch, 1);
    let events = budget_reset_events(&audit);
    assert_eq!(events.len(), 1);
    let event = &events[0];
    assert_eq!(event.actor, actor);
    assert_eq!(text(&event.data, "gate").as_deref(), Some("B4"));
    assert_eq!(text(&event.data, "actor").as_deref(), Some(actor));
    let before = field(&event.data, "before").expect("before");
    let after = field(&event.data, "after").expect("after");
    assert_eq!(number(before, "epoch"), Some(0));
    assert_eq!(number(before, "used"), Some(0));
    assert_eq!(number(after, "epoch"), Some(1));
    assert_eq!(number(after, "used"), Some(0));
}

#[test]
fn guse_reset_quota_pool_leader_passes() {
    let (ledger, _, _, audit) = budget_fakes::fixture(budget_fakes::agents(
        vec![budget_fakes::binding("subscription.codex")],
        Some("lead1".into()),
    ));
    let first = reset_budget(
        &ledger,
        "p",
        "subscription.codex",
        "agent:lead1",
        budget_fakes::ms(1),
    )
    .expect("live leader resets the quota pool");
    assert_eq!(first.epoch, 1);
    assert_eq!(budget_reset_events(&audit)[0].actor, "agent:lead1");
    let err = reset_budget(
        &ledger,
        "p",
        "subscription.codex",
        "agent:w1",
        budget_fakes::ms(2),
    )
    .expect_err("worker refused");
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert_eq!(reason(&err), Some("leader_required"));
    quota_reset_by("human:alice");
}

#[test]
fn guse_reset_api_credit_pool_leader_passes() {
    for runtime in ["api.pi", "example.secondary"] {
        let (ledger, store, _, audit) = budget_fakes::fixture(budget_fakes::agents(
            vec![budget_fakes::binding(runtime)],
            Some("lead1".into()),
        ));
        let rows_before = store.rows.lock().unwrap().len();
        let err = reset_budget(&ledger, "p", runtime, "agent:w1", budget_fakes::ms(1))
            .expect_err("worker refused");
        assert_eq!(err.code, ErrorCode::Forbidden);
        assert_eq!(reason(&err), Some("leader_required"));
        assert_eq!(store.rows.lock().unwrap().len(), rows_before);
        assert!(budget_reset_events(&audit).is_empty());
        // Resetting is accounting, not spending: the live leader resets money
        // pools too, with the real actor in the audit.
        let lead = reset_budget(&ledger, "p", runtime, "agent:lead1", budget_fakes::ms(1))
            .expect("leader resets the money pool");
        assert_eq!(lead.epoch, 1);
        assert_eq!(budget_reset_events(&audit)[0].actor, "agent:lead1");
        let human = reset_budget(&ledger, "p", runtime, "human:alice", budget_fakes::ms(2))
            .expect("human resets the money pool");
        assert_eq!(human.epoch, 2);
        assert_eq!(budget_reset_events(&audit)[1].actor, "human:alice");
    }
}

#[test]
fn guse_calibrate_leader_refused() {
    let src = bound_sources(&[("lead1", "leader")]);
    {
        let actor = "human:alice";
        let err = calibrate(
            &src,
            &calibrate_request(actor),
            std::time::SystemTime::UNIX_EPOCH,
        )
        .expect_err("empty catalog");
        assert_eq!(err.code, ErrorCode::InvalidInput);
        assert!(reason(&err).is_none());
    }
    assert_eq!(
        calibrate(
            &src,
            &calibrate_request("agent:lead1"),
            std::time::SystemTime::UNIX_EPOCH
        )
        .unwrap_err()
        .code,
        ErrorCode::Forbidden
    );
    assert!(audit_events().is_empty());
}

#[test]
fn guse_pool_sources_set_leader_refused() {
    let src = bound_sources(&[("lead1", "leader")]);
    assert_eq!(
        set_pool_sources(&src, &set_request("agent:lead1"))
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    assert_eq!(
        unset_pool_sources(&src, "openai", "agent:lead1")
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    {
        let actor = "human:alice";
        let src = bound_sources(&[("lead1", "leader")]);
        let start = audit_events().len();
        let view = set_pool_sources(&src, &set_request(actor)).expect("set passes");
        assert_eq!(view.sources, vec![PathBuf::from("/tmp/source")]);
        let unset = unset_pool_sources(&src, "openai", actor).expect("unset passes");
        assert!(unset.sources.is_empty());
        let events = audit_events();
        assert_eq!(events.len(), start + 2);
        let set = &events[start];
        assert_eq!(text(set, "actor").as_deref(), Some(actor));
        assert_eq!(
            text(set, "action").as_deref(),
            Some("usage.pool_sources.set")
        );
        let data = field(set, "data").expect("data");
        assert_eq!(text(data, "gate").as_deref(), Some("B5"));
        assert_eq!(text(data, "actor").as_deref(), Some(actor));
        assert_eq!(field(data, "before"), Some(&JsonValue::Array(Vec::new())));
        assert_eq!(
            field(data, "after"),
            Some(&JsonValue::Array(vec![JsonValue::String(
                "/tmp/source".into()
            )]))
        );
        let removed = &events[start + 1];
        assert_eq!(
            text(removed, "action").as_deref(),
            Some("usage.pool_sources.unset")
        );
        let data = field(removed, "data").expect("data");
        assert_eq!(text(data, "gate").as_deref(), Some("B5"));
        assert_eq!(
            field(data, "before"),
            Some(&JsonValue::Array(vec![JsonValue::String(
                "/tmp/source".into()
            )]))
        );
        assert_eq!(field(data, "after"), Some(&JsonValue::Array(Vec::new())));
    }
}

#[test]
fn guse_worker_agent_refused() {
    let src = bound_sources(&[("lead1", "leader"), ("w1", "worker")]);
    for actor in ["agent:w1", "agent:unknown"] {
        let err = set_pool_sources(&src, &set_request(actor)).expect_err("worker refused");
        assert_eq!(err.code, ErrorCode::Forbidden);
        assert_eq!(reason(&err), Some("leader_required"));
        let err = unset_pool_sources(&src, "openai", actor).expect_err("worker refused");
        assert_eq!(reason(&err), Some("leader_required"));
        let err = calibrate(
            &src,
            &calibrate_request(actor),
            std::time::SystemTime::UNIX_EPOCH,
        )
        .expect_err("worker refused");
        assert_eq!(err.code, ErrorCode::Forbidden);
        assert_eq!(reason(&err), Some("leader_required"));
    }
    assert!(audit_events().is_empty());
    let (ledger, _, _, audit) = budget_fakes::fixture(budget_fakes::agents(
        vec![budget_fakes::binding("subscription.codex")],
        Some("lead1".into()),
    ));
    let err = reset_budget(
        &ledger,
        "p",
        "subscription.codex",
        "agent:w1",
        budget_fakes::ms(1),
    )
    .expect_err("non-leader agent refused");
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert_eq!(reason(&err), Some("leader_required"));
    assert!(budget_reset_events(&audit).is_empty());
}

#[test]
fn guse_blank_human_refused() {
    let src = bound_sources(&[("lead1", "leader")]);
    for actor in [
        "human:",
        "human: ",
        "agent:",
        "agent: ",
        "",
        "robot:x",
        "model:atlas",
        "model:",
    ] {
        let err = set_pool_sources(&src, &set_request(actor)).expect_err("blank refused");
        assert_eq!(reason(&err), Some("leader_required"));
        let err = unset_pool_sources(&src, "openai", actor).expect_err("blank refused");
        assert_eq!(reason(&err), Some("leader_required"));
        let err = wefton_usage::pool_sources::show_pool_sources(&src, "openai", actor)
            .expect_err("blank refused");
        assert_eq!(reason(&err), Some("leader_required"));
        let err = calibrate(
            &src,
            &calibrate_request(actor),
            std::time::SystemTime::UNIX_EPOCH,
        )
        .expect_err("blank refused");
        assert_eq!(reason(&err), Some("leader_required"));
        let (ledger, _, _, audit) = budget_fakes::fixture(budget_fakes::agents(
            vec![budget_fakes::binding("subscription.codex")],
            Some("lead1".into()),
        ));
        let err = reset_budget(
            &ledger,
            "p",
            "subscription.codex",
            actor,
            budget_fakes::ms(1),
        )
        .expect_err("blank refused");
        assert_eq!(reason(&err), Some("leader_required"));
        assert!(budget_reset_events(&audit).is_empty());
    }
    assert!(audit_events().is_empty());
}

#[test]
fn safe_budget_reset_human_passes_and_audits() {
    quota_reset_by("human:alice");
}

#[test]
fn safe_budget_reset_non_leader_refused_all_pools() {
    for runtime in ["subscription.codex", "api.pi"] {
        let (ledger, _, _, audit) = budget_fakes::fixture(budget_fakes::agents(
            vec![budget_fakes::binding(runtime)],
            Some("lead1".into()),
        ));
        for actor in ["agent:w1", "agent:old", "agent:lead2"] {
            let err = reset_budget(&ledger, "p", runtime, actor, budget_fakes::ms(1)).unwrap_err();
            assert_eq!(err.code, ErrorCode::Forbidden, "{actor}");
            assert_eq!(reason(&err), Some("leader_required"), "{actor}");
            assert!(err.message.contains("lead1"), "{actor}");
        }
        assert!(budget_reset_events(&audit).is_empty());
        reset_budget(&ledger, "p", runtime, "agent:lead1", budget_fakes::ms(2))
            .expect("live leader resets");
    }
}

#[test]
fn safe_calibrate_and_sources_human_pass_and_audit() {
    let src = bound_sources(&[("lead1", "leader")]);
    let err = calibrate(
        &src,
        &calibrate_request("human:alice"),
        std::time::SystemTime::UNIX_EPOCH,
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    set_pool_sources(&src, &set_request("human:alice")).unwrap();
    unset_pool_sources(&src, "openai", "human:alice").unwrap();
    let events = audit_events();
    assert_eq!(events.len(), 2);
    for event in events {
        assert_eq!(text(&event, "actor").as_deref(), Some("human:alice"));
        assert_eq!(
            text(field(&event, "data").unwrap(), "gate").as_deref(),
            Some("B5")
        );
    }
}
