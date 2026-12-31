use super::*;

fn spawn_as(f: &Fixture, name: &str, role: &str, actor: &str) -> Res<String> {
    let mut request = request_spawn(name, actor);
    request.role = role.into();
    request.no_create_worktree = true;
    f.handles
        .spawn_agent(&request)
        .map(|made| result_text(&made, "id"))
}

fn audited(f: &Fixture, action: &str) -> Vec<(String, V)> {
    f.state
        .audit()
        .read_since(0, &mut |_| {})
        .expect("read audit")
        .into_iter()
        .filter(|record| record.action == action)
        .map(|record| (record.actor, record.data))
        .collect()
}

fn data_text(data: &V, key: &str) -> Option<String> {
    match data {
        V::Object(fields) => match fields.get(key) {
            Some(V::String(value)) => Some(value.clone()),
            _ => None,
        },
        _ => None,
    }
}

fn reason(error: &WeftonError) -> Option<String> {
    match error.details.get("reason") {
        Some(V::String(value)) => Some(value.clone()),
        _ => None,
    }
}

fn assert_gate_event(f: &Fixture, action: &str, gate: &str, actor: &str) {
    let events: Vec<_> = audited(f, action)
        .into_iter()
        .filter(|(who, _)| who == actor)
        .collect();
    assert_eq!(events.len(), 1, "one {action} event by {actor}");
    let (_, data) = &events[0];
    assert_eq!(data_text(data, "gate").as_deref(), Some(gate));
    assert_eq!(data_text(data, "actor").as_deref(), Some(actor));
}

#[test]
fn gag_spawn_leader_agent_passes_and_audits() {
    let f = Fixture::new();
    let lead = spawn_as(&f, "lead", "leader", "human:owner").expect("leader spawn");
    let actor = format!("agent:{lead}");
    let worker = spawn_as(&f, "worker", "worker", &actor).expect("leader agent spawns");
    assert!(!worker.is_empty());
    assert_gate_event(&f, "agent.spawn", "B8", &actor);
}

#[test]
fn gag_spawn_human_still_passes_and_audits() {
    let f = Fixture::new();
    spawn_as(&f, "worker", "worker", "human:owner").expect("human spawn");
    assert_gate_event(&f, "agent.spawn", "B8", "human:owner");
}

#[test]
fn gag_spawn_worker_agent_refused_by_service() {
    let f = Fixture::new();
    spawn_as(&f, "lead", "leader", "human:owner").expect("leader spawn");
    let worker = spawn_as(&f, "worker", "worker", "human:owner").expect("worker spawn");
    let error = spawn_as(&f, "other", "worker", &format!("agent:{worker}"))
        .expect_err("a worker agent may not spawn");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(reason(&error).as_deref(), Some("agent_spawn_forbidden"));
    assert_eq!(
        audited(&f, "agent.spawn").len(),
        2,
        "no spawn event for the refusal"
    );
}

/// `lead` takes the project's live leader lease.
fn hold_lease(f: &Fixture, lead: &str) {
    let ttl = Duration::from_millis(wefton_agents::lease_store::default_lease_ttl_ms());
    let leases = wefton_agents::lease_store::lease_store(f.state.clone(), ttl).unwrap();
    wefton_agents::lease_store::acquire_lease(
        &leases,
        PROJECT,
        lead,
        "human:owner",
        ttl,
        SystemTime::now(),
    )
    .expect("leader lease");
}

#[test]
fn gag_ask_leader_agent_passes_and_audits() {
    let f = Fixture::new();
    let lead = spawn_as(&f, "lead", "leader", "human:owner").unwrap();
    let worker = spawn_as(&f, "worker", "worker", "human:owner").unwrap();
    let actor = format!("agent:{lead}");
    hold_lease(&f, &lead);
    let result = f
        .handles
        .begin_ask(&f.ask(&worker, &lead, &actor, "req-gag-lead"))
        .expect("the leader agent asks its own project's worker");
    assert_eq!(result_text(&result, "agentId"), worker);
    let runs = f.rows("runs");
    assert_eq!(runs.len(), 1);
    assert_eq!(text(&runs[0], "actor").as_deref(), Some(actor.as_str()));
    assert_eq!(text(&runs[0], "status").as_deref(), Some("queued"));
    assert_gate_event(&f, "run.reserve", "B9", &actor);
}

#[test]
fn gag_ask_worker_agent_refused() {
    let f = Fixture::new();
    let lead = spawn_as(&f, "lead", "leader", "human:owner").unwrap();
    let worker = spawn_as(&f, "worker", "worker", "human:owner").unwrap();
    let other = spawn_as(&f, "other", "worker", "human:owner").unwrap();
    let request = f.ask(&other, &lead, &format!("agent:{worker}"), "req-gag-worker");
    let error = f.handles.begin_ask(&request).expect_err("worker refused");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(reason(&error).as_deref(), Some("ask_actor_not_human"));
    assert!(f.rows("runs").is_empty(), "no run row");
    assert!(f.rows("messages").is_empty(), "no message");
}

#[test]
fn gag_ask_human_still_passes_and_audits() {
    let f = Fixture::new();
    let lead = spawn_as(&f, "lead", "leader", "human:owner").unwrap();
    let worker = spawn_as(&f, "worker", "worker", "human:owner").unwrap();
    f.handles
        .begin_ask(&f.ask(&worker, &lead, "human:alice", "req-gag-human"))
        .expect("human ask");
    assert_gate_event(&f, "run.reserve", "B9", "human:alice");
}

#[test]
fn gag_ask_leader_without_live_lease_refused() {
    let f = Fixture::new();
    let lead = spawn_as(&f, "lead", "leader", "human:owner").unwrap();
    let worker = spawn_as(&f, "worker", "worker", "human:owner").unwrap();
    // No lease: a leader-role agent acts as the leader only while it holds
    // the project's live lease.
    let request = f.ask(&worker, &lead, &format!("agent:{lead}"), "req-gag-nolease");
    let error = f
        .handles
        .begin_ask(&request)
        .expect_err("unleased leader refused");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(reason(&error).as_deref(), Some("leader_lease_not_live"));
    assert!(
        error.message.contains("live leader lease"),
        "{}",
        error.message
    );
    assert!(error.message.contains("領導者租約"), "{}", error.message);
    assert!(f.rows("runs").is_empty(), "no run row");
    assert!(f.rows("messages").is_empty(), "no message");
}

#[test]
fn gag_ask_self_refused() {
    let f = Fixture::new();
    let lead = spawn_as(&f, "lead", "leader", "human:owner").unwrap();
    hold_lease(&f, &lead);
    let request = f.ask(&lead, &lead, &format!("agent:{lead}"), "req-gag-self");
    let error = f.handles.begin_ask(&request).expect_err("self ask refused");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(reason(&error).as_deref(), Some("ask_self"));
    assert!(f.rows("runs").is_empty(), "no run row");
}
