use super::*;

fn spawn_role(f: &Fixture, name: &str, role: AgentRole) -> String {
    let mut request = f.request();
    request.role = role;
    request.name = Some(name.into());
    agent_lifecycle::spawn_agent(&f.lifecycle, &request)
        .unwrap()
        .agent
        .id
}

fn assert_retire_event(f: &Fixture, actor: &str) {
    let events: Vec<_> = f
        .state
        .audit()
        .read_since(0, &mut |_| {})
        .expect("read audit")
        .into_iter()
        .filter(|record| record.action == "agent.retire" && record.actor == actor)
        .collect();
    assert_eq!(events.len(), 1, "one agent.retire event by {actor}");
    let V::Object(data) = &events[0].data else {
        panic!("event data is an object");
    };
    assert_eq!(data.get("gate"), Some(&V::String("B7".into())));
    assert_eq!(data.get("actor"), Some(&V::String(actor.into())));
    assert_eq!(data.get("before"), Some(&V::String("IDLE".into())));
    assert_eq!(data.get("after"), Some(&V::String("RETIRED".into())));
}

/// `lead` takes the project's live leader lease.
fn hold_lease(f: &Fixture, lead: &str) {
    let ttl = Duration::from_millis(wefton_agents::lease_store::default_lease_ttl_ms());
    let state: Arc<dyn StatePorts> = f.state.clone();
    let leases = wefton_agents::lease_store::lease_store(state, ttl).unwrap();
    wefton_agents::lease_store::acquire_lease(
        &leases,
        PROJECT,
        lead,
        "human:owner",
        ttl,
        std::time::SystemTime::now(),
    )
    .expect("leader lease");
}

#[test]
fn gag_retire_leader_without_live_lease_refused() {
    let f = Fixture::new();
    let lead = spawn_role(&f, "lead", AgentRole::Leader);
    let worker = spawn_role(&f, "worker", AgentRole::Worker);
    let mut request = retire(&worker, Some(PROJECT));
    request.actor = format!("agent:{lead}");
    let err = retire_agent(&f.lifecycle, &request).unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert_eq!(reason(&err), Some(&V::String("leader_required".into())));
    assert_eq!(
        project_row(&f, &worker).fields.get("status"),
        Some(&V::String("IDLE".into()))
    );
}

#[test]
fn gag_retire_leader_agent_passes_and_audits() {
    let f = Fixture::new();
    let lead = spawn_role(&f, "lead", AgentRole::Leader);
    let worker = spawn_role(&f, "worker", AgentRole::Worker);
    hold_lease(&f, &lead);
    let actor = format!("agent:{lead}");
    let mut request = retire(&worker, Some(PROJECT));
    request.actor = actor.clone();
    let result = retire_agent(&f.lifecycle, &request).expect("leader agent retires");
    assert_eq!(result[0].agent.status, agent_registry::AgentStatus::Retired);
    assert_eq!(
        project_row(&f, &worker).fields.get("retiredBy"),
        Some(&V::String(actor.clone()))
    );
    assert_retire_event(&f, &actor);
}

#[test]
fn gag_retire_worker_agent_refused() {
    let f = Fixture::new();
    spawn_role(&f, "lead", AgentRole::Leader);
    let worker = spawn_role(&f, "worker", AgentRole::Worker);
    let other = spawn_role(&f, "other", AgentRole::Worker);
    let mut request = retire(&other, Some(PROJECT));
    request.actor = format!("agent:{worker}");
    let err = retire_agent(&f.lifecycle, &request).unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert_eq!(reason(&err), Some(&V::String("leader_required".into())));
    assert_eq!(
        project_row(&f, &other).fields.get("status"),
        Some(&V::String("IDLE".into()))
    );
}

#[test]
fn gag_retire_human_still_passes_and_audits() {
    let f = Fixture::new();
    let worker = spawn_role(&f, "worker", AgentRole::Worker);
    retire_agent(&f.lifecycle, &retire(&worker, Some(PROJECT))).expect("human retires");
    assert_retire_event(&f, "human:alice");
}
