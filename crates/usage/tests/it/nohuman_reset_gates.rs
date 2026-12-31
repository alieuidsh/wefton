//! Budget reset and pool sources answer to the project leader.
//! Actor matrix: the live leader and a person pass; worker, reviewer,
//! dispatcher, former leader and another project's leader are refused with
//! `leader_required`.

#[path = "u_c4_usage_a_pool_sources/fs_stub.rs"]
mod fs_stub;

use crate::budget_fakes;

include!("common/pool_sources_fakes.rs");

use wefton_usage::budget::reset_budget;

fn reset_agents() -> budget_fakes::MemAgents {
    let mut agents = budget_fakes::agents(
        vec![
            budget_fakes::binding("subscription.codex"),
            budget_fakes::binding("api.pi"),
        ],
        Some("lead1".into()),
    );
    for (id, role) in [
        ("w1", "worker"),
        ("r1", "reviewer"),
        ("d1", "dispatcher"),
        ("old", "leader"),
        ("lead2", "leader"),
    ] {
        agents.roles.insert(id.into(), role.into());
    }
    agents
}

fn reset_events(audit: &budget_fakes::MemAudit) -> Vec<AuditRecord> {
    audit
        .records()
        .into_iter()
        .filter(|r| r.action == "budget.reset")
        .collect()
}

#[test]
fn nohuman_reset_matrix_quota_pool() {
    let (ledger, _, _, audit) = budget_fakes::fixture(reset_agents());
    for (actor, what) in [
        ("agent:w1", "worker"),
        ("agent:r1", "reviewer"),
        ("agent:d1", "dispatcher"),
        ("agent:old", "former leader"),
        ("agent:lead2", "other project's leader"),
    ] {
        let err = reset_budget(
            &ledger,
            "p",
            "subscription.codex",
            actor,
            budget_fakes::ms(1),
        )
        .expect_err(what);
        assert_eq!(err.code, ErrorCode::Forbidden, "{what}");
        assert_eq!(reason(&err), Some("leader_required"), "{what}");
        assert!(err.message.contains("lead1"), "{what}: {}", err.message);
        assert!(
            err.message.contains("wefton message send"),
            "{what}: {}",
            err.message
        );
    }
    assert!(reset_events(&audit).is_empty());
    let first = reset_budget(
        &ledger,
        "p",
        "subscription.codex",
        "agent:lead1",
        budget_fakes::ms(1),
    )
    .expect("leader resets the quota pool");
    assert_eq!(first.epoch, 1);
    let second = reset_budget(
        &ledger,
        "p",
        "subscription.codex",
        "human:alice",
        budget_fakes::ms(2),
    )
    .expect("person resets the quota pool");
    assert_eq!(second.epoch, 2);
    let events = reset_events(&audit);
    assert_eq!(events.len(), 2);
    // The audit carries the real actor; the agent leader never appears as human.
    assert_eq!(events[0].actor, "agent:lead1");
    assert_eq!(events[1].actor, "human:alice");
}

#[test]
fn nohuman_reset_matrix_money_pool() {
    let (ledger, _, _, _) = budget_fakes::fixture(reset_agents());
    // A money pool reset is accounting, not spending: the leader may do it.
    let first = reset_budget(&ledger, "p", "api.pi", "agent:lead1", budget_fakes::ms(1))
        .expect("leader resets the money pool");
    assert_eq!(first.epoch, 1);
    let err =
        reset_budget(&ledger, "p", "api.pi", "agent:w1", budget_fakes::ms(2)).expect_err("worker");
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert_eq!(reason(&err), Some("leader_required"));
}
