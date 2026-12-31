use wefton_policy_rules::lead::{LeadProof, leader_required, may_lead, may_lead_any};

fn proof<'a>(actor: &'a str, leader_id: Option<&'a str>) -> LeadProof<'a> {
    LeadProof { actor, leader_id }
}

#[test]
fn s_lead_person_passes_with_or_without_a_leader() {
    assert!(may_lead(&proof("human:alice", None)));
    assert!(may_lead(&proof("human:alice", Some("L1"))));
}

#[test]
fn s_lead_current_leader_passes() {
    assert!(may_lead(&proof("agent:L1", Some("L1"))));
}

#[test]
fn s_lead_everyone_else_is_refused() {
    let leader = Some("L1");
    // Worker, reviewer, researcher, dispatcher, integrator: none of them is
    // the live holder, so none matches, whatever their role is.
    for actor in ["agent:W1", "agent:R1", "agent:D1", "agent:res1", "agent:I1"] {
        assert!(!may_lead(&proof(actor, leader)), "{actor}");
    }
    // A former leader: the live holder moved on.
    assert!(!may_lead(&proof("agent:OLD", leader)));
    // The leader of another project: the caller passes THIS scope's holder.
    assert!(!may_lead(&proof("agent:L2", leader)));
    // Malformed actors never pass.
    for actor in ["", "nobody", "human:", "agent:", "system:runner"] {
        assert!(!may_lead(&proof(actor, leader)), "{actor}");
        assert!(!may_lead(&proof(actor, None)), "{actor}");
    }
    // No live leader: no agent passes, not even a leader-role one.
    assert!(!may_lead(&proof("agent:L1", None)));
}

#[test]
fn s_lead_global_scope_needs_a_live_lease_somewhere() {
    let holders = vec!["L1".to_string(), "L2".to_string()];
    assert!(may_lead_any("human:alice", &holders));
    assert!(may_lead_any("human:alice", &[]));
    assert!(may_lead_any("agent:L1", &holders));
    assert!(may_lead_any("agent:L2", &holders));
    assert!(!may_lead_any("agent:W1", &holders));
    assert!(!may_lead_any("agent:L1", &[]));
    assert!(!may_lead_any("nobody", &holders));
}

#[test]
fn s_lead_refusal_names_the_leader_and_how_to_ask() {
    let error = leader_required("budget reset", Some("p1"), Some("L1"));
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::Forbidden
    );
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "leader_required".into()
        ))
    );
    assert!(error.message.contains("agent:L1"), "{}", error.message);
    assert!(
        error.message.contains("wefton message send"),
        "{}",
        error.message
    );
    // Traditional Chinese half, like the neighbouring refusals.
    assert!(error.message.contains("負責人"), "{}", error.message);
    let leaderless = leader_required("budget reset", Some("p1"), None);
    assert!(
        leaderless.message.contains("leader acquire"),
        "{}",
        leaderless.message
    );
}
