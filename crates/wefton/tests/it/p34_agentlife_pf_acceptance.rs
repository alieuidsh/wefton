//! ACCEPTANCE:
#![cfg(target_os = "linux")]
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use wefton_agents::{agent_lifecycle as al, leadership as ld, lease_store as ls};
use wefton_foundation::core_error::{ErrorCode, JsonValue};

use crate::harness;

#[rustfmt::skip]
fn setup() -> (harness::Prod, ld::Leadership, al::AgentLifecycle, ls::LeaseStore, Arc<dyn wefton_state_ports::store::StatePorts>) {
    use wefton_feature_ports::compose::{bound_service, BoundService, ServiceSlot};
    let h = harness::Prod::new();
    let project = "proj_00000000000000000000000000000001";
    h.seed_project(project);
    let ports = h.state_inputs().state.clone();
    let clock = h.execution_inputs().clock.clone();
    let handles = h.handles();
    let projects = match bound_service(&handles, ServiceSlot::Projects).unwrap() { BoundService::Projects(service) => service, _ => panic!("projects") };
    let models = match bound_service(&handles, ServiceSlot::Models).unwrap() { BoundService::Models(service) => service, _ => panic!("models") };
    let plugins = match bound_service(&handles, ServiceSlot::Plugins).unwrap() { BoundService::Plugins(service) => service, _ => panic!("plugins") };
    let registry = Arc::new(wefton_agents::agent_registry::agent_registry(ports.clone(), clock.clone()));
    let lifecycle = al::agent_lifecycle(ports.clone(), projects, models, plugins, registry, clock);
    let lease = ls::lease_store(ports.clone(), Duration::from_secs(1)).unwrap();
    (h, ld::leadership(ports.clone(), lease.clone()), lifecycle, lease, ports)
}
#[rustfmt::skip]
fn insert_agent(ports: &dyn wefton_state_ports::store::StatePorts, id: &str, role: &str) {
    let text = |s: &str| JsonValue::String(s.into());
    let fields = [
        ("projectId".into(), text("proj_00000000000000000000000000000001")), ("role".into(), text(role)),
        ("runtimePluginId".into(), text("runtime")), ("status".into(), text("IDLE")),
        ("createdAt".into(), text("2024-01-01T00:00:00.000Z")),
        ("modelSelection".into(), JsonValue::Object([("model".into(), text("cell")), ("effort".into(), text("cell"))].into())),
    ].into();
    ports.project_store("proj_00000000000000000000000000000001").unwrap().insert("agents", &wefton_state_ports::store::InsertRecord { id: id.into(), fields }).unwrap();
}
#[test]
#[rustfmt::skip]
fn renew_holder_and_expiry() {
    let (_h, leader, _, lease, ports) = setup();
    let now = SystemTime::UNIX_EPOCH;
    ls::acquire_lease(&lease, "proj_00000000000000000000000000000001", "agent_00000000000000000000000000000001", "human:h", Duration::from_secs(10), now).unwrap();
    assert_eq!(ld::renew_leadership(&leader, "proj_00000000000000000000000000000001", "agent:agent_00000000000000000000000000000001", Duration::from_secs(20), now).unwrap().epoch, 1);
    assert_eq!(ld::renew_leadership(&leader, "proj_00000000000000000000000000000001", "human:other", Duration::from_secs(1), now).unwrap_err().code, ErrorCode::Forbidden);
    assert_eq!(ld::renew_leadership(&leader, "proj_00000000000000000000000000000001", "human:h", Duration::from_secs(1), now).unwrap_err().code, ErrorCode::Forbidden);
    // The holder may renew a lease that ran out while nobody took it: the
    // lease revives at the same epoch instead of going stale.
    assert_eq!(ld::renew_leadership(&leader, "proj_00000000000000000000000000000001", "agent:agent_00000000000000000000000000000001", Duration::from_secs(1), now + Duration::from_secs(20)).unwrap().epoch, 1);
    // Once another agent has taken the seat, the old holder is refused.
    insert_agent(ports.as_ref(), "agent_00000000000000000000000000000002", "leader");
    ls::acquire_lease(&lease, "proj_00000000000000000000000000000001", "agent_00000000000000000000000000000002", "human:h", Duration::from_secs(10), now + Duration::from_secs(30)).unwrap();
    assert_eq!(ld::renew_leadership(&leader, "proj_00000000000000000000000000000001", "agent:agent_00000000000000000000000000000001", Duration::from_secs(1), now + Duration::from_secs(30)).unwrap_err().code, ErrorCode::Forbidden);
    // After a release the seat needs a fresh acquire: even the last holder's
    // renew is stale, and an old epoch no longer fences.
    ld::release_leadership(&leader, "proj_00000000000000000000000000000001", "agent:agent_00000000000000000000000000000002", now + Duration::from_secs(30)).unwrap();
    assert_eq!(ld::renew_leadership(&leader, "proj_00000000000000000000000000000001", "agent:agent_00000000000000000000000000000002", Duration::from_secs(1), now + Duration::from_secs(30)).unwrap_err().code, ErrorCode::StaleEpoch);
    assert_eq!(ld::require_leader(&leader, "proj_00000000000000000000000000000001", 1, now + Duration::from_secs(30)).unwrap_err().code, ErrorCode::StaleEpoch);
}
#[test]
#[rustfmt::skip]
fn release_retains_epoch() {
    let (_h, leader, _, lease, _) = setup();
    let now = SystemTime::UNIX_EPOCH;
    ls::acquire_lease(&lease, "proj_00000000000000000000000000000001", "agent_00000000000000000000000000000001", "human:h", Duration::from_secs(10), now).unwrap();
    assert_eq!(ld::release_leadership(&leader, "proj_00000000000000000000000000000001", "human:other", now).unwrap_err().code, ErrorCode::Forbidden);
    assert_eq!(ld::release_leadership(&leader, "proj_00000000000000000000000000000001", "agent:agent_00000000000000000000000000000001", now).unwrap().epoch, 1);
    assert_eq!(ld::leader_status(&leader, "proj_00000000000000000000000000000001", now).unwrap().state, ld::LeaderState::Expired);
    assert_eq!(ls::acquire_lease(&lease, "proj_00000000000000000000000000000001", "agent_00000000000000000000000000000002", "human:h", Duration::from_secs(10), now).unwrap().epoch, 2);
}
#[test]
#[rustfmt::skip]
fn transfer_fences_and_changes_holder() {
    let (_h, leader, _, lease, ports) = setup();
    let now = SystemTime::UNIX_EPOCH;
    insert_agent(ports.as_ref(), "agent_00000000000000000000000000000001", "leader");
    insert_agent(ports.as_ref(), "agent_00000000000000000000000000000002", "worker");
    ls::acquire_lease(&lease, "proj_00000000000000000000000000000001", "agent_00000000000000000000000000000001", "human:h", Duration::from_secs(10), now).unwrap();
    let mut request = ls::TransferRequest { actor: "agent:agent_00000000000000000000000000000001".into(), target_agent_id: "agent_00000000000000000000000000000002".into(), expected_epoch: 2 };
    assert_eq!(ld::transfer_leadership(&leader, "proj_00000000000000000000000000000001", &request, now).unwrap_err().code, ErrorCode::StaleEpoch);
    request.expected_epoch = 1;
    let transferred = ld::transfer_leadership(&leader, "proj_00000000000000000000000000000001", &request, now).unwrap();
    assert_eq!(transferred.epoch, 2);
    assert_eq!(transferred.leader_id, "agent_00000000000000000000000000000002");
    assert_eq!(ld::release_leadership(&leader, "proj_00000000000000000000000000000001", "agent:agent_00000000000000000000000000000001", now).unwrap_err().code, ErrorCode::Forbidden);
}
#[test]
#[rustfmt::skip]
fn current_lease_and_missing_holder() {
    let (_h, leader, _, lease, ports) = setup();
    let now = SystemTime::UNIX_EPOCH;
    assert!(ld::current_leader_of(&leader, "proj_00000000000000000000000000000001", true, true, now).unwrap().is_none());
    insert_agent(ports.as_ref(), "agent_00000000000000000000000000000001", "leader");
    ls::acquire_lease(&lease, "proj_00000000000000000000000000000001", "agent_00000000000000000000000000000001", "human:h", Duration::from_secs(10), now).unwrap();
    assert_eq!(ld::current_leader_of(&leader, "proj_00000000000000000000000000000001", true, true, now).unwrap().unwrap().leader_id, "agent_00000000000000000000000000000001");
    assert_eq!(ld::current_leader_of(&leader, "proj_00000000000000000000000000000001", true, true, now + Duration::from_secs(10)).unwrap().unwrap().leader_id, "agent_00000000000000000000000000000001");
}
#[test]
#[rustfmt::skip]
fn assert_leader_fences_actor() {
    let (_h, leader, _, lease, ports) = setup();
    let now = SystemTime::UNIX_EPOCH;
    insert_agent(ports.as_ref(), "agent_00000000000000000000000000000001", "leader");
    ls::acquire_lease(&lease, "proj_00000000000000000000000000000001", "agent_00000000000000000000000000000001", "human:h", Duration::from_secs(10), now).unwrap();
    insert_agent(ports.as_ref(), "agent_00000000000000000000000000000002", "leader");
    ld::assert_current_leader(&leader, "human:h", "proj_00000000000000000000000000000001", "act", now).unwrap();
    let expired = now + Duration::from_secs(10);
    assert_eq!(ld::assert_current_leader(&leader, "agent:agent_00000000000000000000000000000002", "proj_00000000000000000000000000000001", "act", expired).unwrap_err().code, ErrorCode::Forbidden);
    ld::assert_current_leader(&leader, "agent:agent_00000000000000000000000000000001", "proj_00000000000000000000000000000001", "act", now).unwrap();
    let error = ld::assert_current_leader(&leader, "agent:agent_00000000000000000000000000000002", "proj_00000000000000000000000000000001", "act", now).unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(error.details.get("currentLeaderId"), Some(&JsonValue::String("agent_00000000000000000000000000000001".into())));
    assert!(ports.audit().read_tail(10, &mut |_| {}).unwrap().iter().any(|event| event.action == "leadership.refused"));
}
#[test]
#[rustfmt::skip]
fn require_checks_epoch() {
    let (_h, leader, _, lease, _) = setup();
    let now = SystemTime::UNIX_EPOCH;
    ls::acquire_lease(&lease, "proj_00000000000000000000000000000001", "agent_00000000000000000000000000000001", "agent:agent_00000000000000000000000000000001", Duration::from_secs(10), now).expect("acquire");
    ld::require_leader(&leader, "proj_00000000000000000000000000000001", 1, now).expect("current");
    assert_eq!(ld::require_leader(&leader, "proj_00000000000000000000000000000001", 2, now).expect_err("stale").code, ErrorCode::StaleEpoch);
    assert_eq!(ld::require_leader(&leader, "proj_00000000000000000000000000000001", 1, now + Duration::from_secs(10)).expect_err("expired").code, ErrorCode::StaleEpoch);
}
#[test]
#[rustfmt::skip]
fn set_model_rejects_invalid_request() {
    let (_h, _, lifecycle, _, _) = setup();
    let request = al::SetModelRequest { agent: "agent_00000000000000000000000000000001".into(), model: None, route_default: false, effort: None, actor: "human:h".into(), project_id: None };
    assert_eq!(al::set_agent_model(&lifecycle, &request).unwrap_err().code, ErrorCode::InvalidInput);
}
#[test]
#[rustfmt::skip]
fn resume_clears_pause() {
    let (_h, _, lifecycle, _, ports) = setup();
    let id = "agent_00000000000000000000000000000001";
    let project = "proj_00000000000000000000000000000001";
    insert_agent(ports.as_ref(), id, "worker");
    ports.project_store(project).unwrap().update("agents", id, None, &mut |row| {
        row.fields.insert("paused".into(), JsonValue::Bool(true));
        row.fields.insert("consecutiveFailures".into(), JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(3)));
        Ok(None)
    }).unwrap();
    let health = al::resume_agent(&lifecycle, id, "human:h", Some(project)).unwrap();
    assert!(health.was_paused);
    assert!(!health.paused);
    assert!(!al::resume_agent(&lifecycle, id, "human:h", Some(project)).unwrap().was_paused);
    assert_eq!(health.consecutive_failures, 0);
    let saved = ports.project_store(project).unwrap().get("agents", id).unwrap().unwrap();
    assert_eq!(saved.fields.get("paused"), Some(&JsonValue::Bool(false)));
    assert_eq!(al::resume_agent(&lifecycle, id, "agent:someone", Some(project)).unwrap_err().code, ErrorCode::Forbidden);
}
#[test]
#[rustfmt::skip]
fn batch_reports_partial_failures_in_order() {
    let (_h, _, lifecycle, _, _) = setup();
    let report = al::spawn_batch(&lifecycle, &JsonValue::Array(vec![JsonValue::Null, JsonValue::Object(Default::default())])).unwrap();
    assert_eq!(report.counts.failed, 2);
    assert_eq!(report.counts.total, 2);
    assert_eq!(report.results[0].index, 0);
    assert_eq!(report.results[1].index, 1);
    assert!(report.results.iter().all(|entry| entry.status == al::BatchSpawnStatus::Failed));
}
#[test]
#[rustfmt::skip]
fn missing_project_read_is_not_treated_as_no_lease() {
    let (_h, leader, _, _, _) = setup();
    let missing = "proj_00000000000000000000000000000002";
    assert_eq!(ld::current_leader_of(&leader, missing, true, true, SystemTime::UNIX_EPOCH).unwrap_err().code, ErrorCode::NotFound);
}

#[test]
#[rustfmt::skip]
fn missing_holder_is_not_live() {
    let (_h, leader, _, lease, _) = setup();
    let project = "proj_00000000000000000000000000000001";
    let id = "agent_00000000000000000000000000000001";
    let now = SystemTime::UNIX_EPOCH;
    ls::acquire_lease(&lease, project, id, "human:h", Duration::from_secs(10), now).unwrap();
    assert!(ld::current_leader_of(&leader, project, true, true, now).unwrap().is_none());
}
#[test]
#[rustfmt::skip]
fn policy_leader_precedes_fallback() {
    let (_h, leader, _, _, ports) = setup();
    let project = "proj_00000000000000000000000000000001";
    let first = "agent_00000000000000000000000000000001";
    let chosen = "agent_00000000000000000000000000000002";
    insert_agent(ports.as_ref(), first, "leader");
    insert_agent(ports.as_ref(), chosen, "leader");
    if ports.store().get("model-policy", "policy").unwrap().is_some() {
        ports.store().update("model-policy", "policy", None, &mut |row| { row.fields.insert("leaderAgentId".into(), JsonValue::String(chosen.into())); Ok(None) }).unwrap();
    } else {
        ports.store().insert("model-policy", &wefton_state_ports::store::InsertRecord { id: "policy".into(), fields: [("leaderAgentId".into(), JsonValue::String(chosen.into()))].into() }).unwrap();
    }
    let current = ld::current_leader_of(&leader, project, true, false, SystemTime::UNIX_EPOCH).unwrap().unwrap();
    assert_eq!(current.leader_id, chosen);
    assert_eq!(current.source, ld::LeaderSource::Policy);
}

#[test]
#[rustfmt::skip]
fn current_main_does_not_fence_nonleaders_or_department_leaders() {
    let (_h, leader, _, lease, ports) = setup();
    let project = "proj_00000000000000000000000000000001";
    let main = "agent_00000000000000000000000000000001";
    let worker = "agent_00000000000000000000000000000002";
    let supervisor = "agent_00000000000000000000000000000003";
    insert_agent(ports.as_ref(), main, "leader");
    insert_agent(ports.as_ref(), worker, "worker");
    insert_agent(ports.as_ref(), supervisor, "leader");
    ports.project_store(project).unwrap().update("agents", supervisor, None, &mut |row| {
        row.fields.insert("department".into(), JsonValue::String("engineering".into()));
        Ok(None)
    }).unwrap();
    ls::acquire_lease(&lease, project, main, "human:h", Duration::from_secs(10), SystemTime::UNIX_EPOCH).unwrap();
    ld::assert_current_leader(&leader, &format!("agent:{worker}"), project, "act", SystemTime::UNIX_EPOCH).unwrap();
    ld::assert_current_leader(&leader, &format!("agent:{supervisor}"), project, "act", SystemTime::UNIX_EPOCH).unwrap();
}
#[test]
#[rustfmt::skip]
fn transfer_through_composed_agent_service() {
    use wefton_feature_ports::compose::{bound_service, BoundService, ServiceSlot};
    let (h, _, _, lease, ports) = setup();
    let project = "proj_00000000000000000000000000000001";
    let first = "agent_00000000000000000000000000000001";
    let second = "agent_00000000000000000000000000000002";
    insert_agent(ports.as_ref(), first, "leader");
    insert_agent(ports.as_ref(), second, "worker");
    ls::acquire_lease(&lease, project, first, "human:h", Duration::from_secs(60), SystemTime::now()).unwrap();
    let agents = match bound_service(&h.handles(), ServiceSlot::Agents).unwrap() { BoundService::Agents(service) => service, _ => panic!("agents") };
    let result = agents.transfer_leadership_as_operator(project, "human:h", second, 1).unwrap();
    let JsonValue::Object(fields) = result else { panic!("transfer result") };
    assert_eq!(fields.get("leaderId"), Some(&JsonValue::String(second.into())));
}
#[test]
#[rustfmt::skip]
fn installed_resume_clears_runner_pause() {
    let (h, _, _, _, ports) = setup();
    let project = "proj_00000000000000000000000000000001";
    let id = "agent_00000000000000000000000000000001";
    insert_agent(ports.as_ref(), id, "worker");
    ports.project_store(project).unwrap().update("agents", id, None, &mut |row| {
        row.fields.insert("paused".into(), JsonValue::Bool(true));
        Ok(None)
    }).unwrap();
    let result = h.run_cli(&["agent", "resume", id, "--actor", "human:h", "--project", project]);
    assert!(result.status.success(), "{}", result.stderr_str());
    assert_eq!(ports.project_store(project).unwrap().get("agents", id).unwrap().unwrap().fields.get("paused"), Some(&JsonValue::Bool(false)));
}
#[test]
#[rustfmt::skip]
fn batch_reuses_matching_name_without_request_id() {
    let (h, _, lifecycle, _, _) = setup();
    h.seed_runtime("openai.codex");
    let entry = JsonValue::Object([
        ("projectId".into(), JsonValue::String("proj_00000000000000000000000000000001".into())),
        ("actor".into(), JsonValue::String("human:h".into())),
        ("role".into(), JsonValue::String("leader".into())),
        ("runtimePluginId".into(), JsonValue::String("openai.codex".into())),
        ("name".into(), JsonValue::String("p34-batch".into())),
    ].into());
    let report = al::spawn_batch(&lifecycle, &JsonValue::Array(vec![entry.clone(), entry])).unwrap();
    assert_eq!(report.counts.created, 1);
    assert_eq!(report.counts.skipped, 1);
    assert_eq!(report.results[0].agent, report.results[1].agent);
}
#[test]
#[rustfmt::skip]
fn installed_leader_renew_and_release() {
    let (h, _, _, lease, ports) = setup();
    let project = "proj_00000000000000000000000000000001";
    let id = "agent_00000000000000000000000000000001";
    let actor = "agent:agent_00000000000000000000000000000001";
    insert_agent(ports.as_ref(), id, "leader");
    ls::acquire_lease(&lease, project, id, "human:h", Duration::from_secs(60), SystemTime::now()).unwrap();
    let renewed = h.run_cli(&["leader", "renew", "--actor", actor, "--project", project, "--ttl", "120"]);
    assert!(renewed.status.success(), "{}", renewed.stderr_str());
    let released = h.run_cli(&["leader", "release", "--actor", actor, "--project", project]);
    assert!(released.status.success(), "{}", released.stderr_str());
    assert!(!ls::current_lease(&lease, project, SystemTime::now()).unwrap().unwrap().live);
}
#[test]
#[rustfmt::skip]
fn installed_leader_operator_release() {
    let (h, _, _, lease, ports) = setup();
    let project = "proj_00000000000000000000000000000001";
    let id = "agent_00000000000000000000000000000001";
    insert_agent(ports.as_ref(), id, "leader");
    ls::acquire_lease(&lease, project, id, "human:h", Duration::from_secs(60), SystemTime::now()).unwrap();
    let refused = h.run_cli(&["leader", "release", "--actor", "human:h", "--project", project]);
    assert!(!refused.status.success());
    assert!(refused.stderr_str().contains("not_lease_holder"), "{}", refused.stderr_str());
    assert!(refused.stderr_str().contains("--force"), "{}", refused.stderr_str());
    let worker_force = h.run_cli(&["leader", "release", "--actor", "agent:agent_00000000000000000000000000000009", "--project", project, "--force"]);
    assert!(!worker_force.status.success());
    assert!(worker_force.stderr_str().contains("leader_required"), "{}", worker_force.stderr_str());
    assert!(worker_force.stderr_str().contains(id), "{}", worker_force.stderr_str());
    let holder_force = h.run_cli(&["leader", "release", "--actor", &format!("agent:{id}"), "--project", project, "--force"]);
    assert!(holder_force.status.success(), "{}", holder_force.stderr_str());
    assert!(!ls::current_lease(&lease, project, SystemTime::now()).unwrap().unwrap().live);
    let reacquired = h.run_cli(&["leader", "acquire", "--actor", "human:h", "--project", project, "--agent", id]);
    assert!(reacquired.status.success(), "{}", reacquired.stderr_str());
    let released = h.run_cli(&["leader", "release", "--actor", "human:h", "--project", project, "--force"]);
    assert!(released.status.success(), "{}", released.stderr_str());
    assert!(released.stderr_str().contains("released the leader seat"), "{}", released.stderr_str());
    assert!(released.stderr_str().contains("釋放"), "{}", released.stderr_str());
    assert!(!ls::current_lease(&lease, project, SystemTime::now()).unwrap().unwrap().live);
}
#[test]
#[rustfmt::skip]
fn installed_leader_operator_transfer() {
    let (h, _, _, lease, ports) = setup();
    let project = "proj_00000000000000000000000000000001";
    let first = "agent_00000000000000000000000000000001";
    let second = "agent_00000000000000000000000000000002";
    insert_agent(ports.as_ref(), first, "leader");
    insert_agent(ports.as_ref(), second, "worker");
    ls::acquire_lease(&lease, project, first, "human:h", Duration::from_secs(60), SystemTime::now()).unwrap();
    let refused = h.run_cli(&["leader", "transfer", "--actor", "human:h", "--project", project, "--to", second]);
    assert!(!refused.status.success());
    assert!(refused.stderr_str().contains("only the seat holder or a human operator may transfer"), "{}", refused.stderr_str());
    assert!(refused.stderr_str().contains("--force"), "{}", refused.stderr_str());
    let worker = h.run_cli(&["leader", "transfer", "--actor", "agent:agent_00000000000000000000000000000009", "--project", project, "--to", second, "--force"]);
    assert!(!worker.status.success());
    assert!(worker.stderr_str().contains("leader_required"), "{}", worker.stderr_str());
    assert!(worker.stderr_str().contains(first), "{}", worker.stderr_str());
    let transferred = h.run_cli(&["leader", "transfer", "--actor", &format!("agent:{first}"), "--project", project, "--to", second, "--force"]);
    assert!(transferred.status.success(), "{}", transferred.stderr_str());
    assert!(transferred.stderr_str().contains("transferred the leader seat"), "{}", transferred.stderr_str());
    assert!(transferred.stderr_str().contains("移交"), "{}", transferred.stderr_str());
    assert_eq!(ls::current_lease(&lease, project, SystemTime::now()).unwrap().unwrap().leader_id, second);
    let back = h.run_cli(&["leader", "transfer", "--actor", "human:h", "--project", project, "--to", first, "--force"]);
    assert!(back.status.success(), "{}", back.stderr_str());
    assert_eq!(ls::current_lease(&lease, project, SystemTime::now()).unwrap().unwrap().leader_id, first);
    let audited = ports.audit().read_tail(10, &mut |_| {}).unwrap().into_iter().any(|event| {
        event.action == "leadership.transfer" && matches!(&event.data, JsonValue::Object(data) if data.get("operator") == Some(&JsonValue::Bool(true)))
    });
    assert!(audited, "the operator transfer leaves one audit record");
}
#[test]
#[rustfmt::skip]
fn route_default_clears_model_override() {
    let (_h, _, lifecycle, _, ports) = setup();
    let project = "proj_00000000000000000000000000000001";
    let id = "agent_00000000000000000000000000000001";
    insert_agent(ports.as_ref(), id, "worker");
    ports.project_store(project).unwrap().update("agents", id, None, &mut |row| {
        row.fields.insert("modelId".into(), JsonValue::String("old".into()));
        Ok(None)
    }).unwrap();
    let request = al::SetModelRequest { agent: id.into(), model: None, route_default: true, effort: None, actor: "human:h".into(), project_id: Some(project.into()) };
    let updated = al::set_agent_model(&lifecycle, &request).unwrap();
    assert_eq!(updated.model_id, None);
    assert_eq!(ports.project_store(project).unwrap().get("agents", id).unwrap().unwrap().fields.get("modelId"), Some(&JsonValue::Null));
}

#[rustfmt::skip]
fn seed_model_agent(h: &harness::Prod, ports: &dyn wefton_state_ports::store::StatePorts) {
    let project = "proj_00000000000000000000000000000001";
    let id = "agent_00000000000000000000000000000001";
    insert_agent(ports, id, "worker");
    ports.project_store(project).unwrap().update("agents", id, None, &mut |row| {
        row.fields.insert("modelId".into(), JsonValue::String("old-model".into()));
        Ok(None)
    }).unwrap();
    let catalog = JsonValue::Array(vec![JsonValue::Object([
        ("model".into(), JsonValue::String("model-one".into())),
        ("cli".into(), JsonValue::String("runtime".into())),
        ("cliId".into(), JsonValue::String("model/1".into())),
        ("efforts".into(), JsonValue::Array(vec![JsonValue::String("high".into())])),
    ].into())]);
    if ports.store().get("model-policy", "policy").unwrap().is_some() {
        ports.store().update("model-policy", "policy", None, &mut |row| { row.fields.insert("catalog".into(), catalog.clone()); Ok(None) }).unwrap();
    } else {
        ports.store().insert("model-policy", &wefton_state_ports::store::InsertRecord { id: "policy".into(), fields: [("catalog".into(), catalog)].into() }).unwrap();
    }
    assert!(h.data_dir().join("projects").join(project).join("wefton.db").exists());
}

#[rustfmt::skip]
fn model_request() -> al::SetModelRequest {
    al::SetModelRequest { agent: "agent_00000000000000000000000000000001".into(), model: None,
        route_default: true, effort: None, actor: "human:h".into(),
        project_id: Some("proj_00000000000000000000000000000001".into()) }
}

#[test]
#[rustfmt::skip]
fn set_model_persists_validated_effort() {
    let (h, _, lifecycle, _, ports) = setup();
    seed_model_agent(&h, ports.as_ref());
    let mut request = model_request();
    request.model = Some("model/1".into());
    request.route_default = false;
    request.effort = Some("high".into());
    let updated = al::set_agent_model(&lifecycle, &request).unwrap();
    assert_eq!(updated.model_id.as_deref(), Some("model/1"));
    assert_eq!(updated.effort.as_deref(), Some("high"));
    let saved = ports.project_store(request.project_id.as_deref().unwrap()).unwrap().get("agents", &request.agent).unwrap().unwrap();
    assert_eq!(saved.fields.get("modelId"), Some(&JsonValue::String("model/1".into())));
    let invalid = al::SetModelRequest { effort: Some("bad".into()), ..request.clone() };
    assert_eq!(al::set_agent_model(&lifecycle, &invalid).unwrap_err().code, ErrorCode::InvalidInput);
    let updated = al::set_agent_model(&lifecycle, &model_request()).unwrap();
    assert_eq!(updated.model_id, None);
    // Route default means nobody chose: the model and the level are
    // both cleared, in one write; the next turn takes the launch
    // default instead of tripping over a stale level.
    assert_eq!(updated.effort.as_deref(), None);
}

#[test]
#[rustfmt::skip]
fn batch_reuses_matching_agent() {
    let (h, _, lifecycle, _, _) = setup();
    h.seed_runtime("openai.codex");
    let entry = JsonValue::Object([
        ("projectId".into(), JsonValue::String("proj_00000000000000000000000000000001".into())),
        ("actor".into(), JsonValue::String("human:h".into())),
        ("role".into(), JsonValue::String("leader".into())),
        ("runtimePluginId".into(), JsonValue::String("openai.codex".into())),
        ("name".into(), JsonValue::String("p34-reuse".into())),
    ].into());
    let report = al::spawn_batch(&lifecycle, &JsonValue::Array(vec![entry.clone(), entry.clone()])).unwrap();
    assert_eq!((report.counts.created, report.counts.skipped), (1, 1));
    assert_eq!(report.results[0].agent, report.results[1].agent);
    let JsonValue::Object(mut conflict) = entry else { panic!("batch object") };
    conflict.insert("role".into(), JsonValue::String("worker".into()));
    let report = al::spawn_batch(&lifecycle, &JsonValue::Array(vec![JsonValue::Object(conflict)])).unwrap();
    assert_eq!(report.counts.failed, 1);
    assert_eq!(report.results[0].error.as_ref().unwrap().code, ErrorCode::Conflict);
}

#[test]
#[rustfmt::skip]
fn model_commit_failure_preserves_record() {
    let (h, _, lifecycle, _, ports) = setup();
    seed_model_agent(&h, ports.as_ref());
    let request = model_request();
    let db_path = h.data_dir().join("projects").join(request.project_id.as_deref().unwrap()).join("wefton.db");
    let db = rusqlite::Connection::open(db_path).unwrap();
    db.execute_batch("CREATE TRIGGER p34_reject BEFORE UPDATE ON records WHEN OLD.collection = 'agents' BEGIN SELECT RAISE(ABORT, 'p34 commit refused'); END;").unwrap();
    let error = al::set_agent_model(&lifecycle, &request).unwrap_err();
    assert_eq!(error.code, ErrorCode::IoError);
    db.execute_batch("DROP TRIGGER p34_reject;").unwrap();
    let saved = ports.project_store(request.project_id.as_deref().unwrap()).unwrap().get("agents", &request.agent).unwrap().unwrap();
    assert_eq!(saved.fields.get("modelId"), Some(&JsonValue::String("old-model".into())));
    assert_eq!(al::set_agent_model(&lifecycle, &request).unwrap().model_id, None);
}

#[test]
#[rustfmt::skip]
fn leadership_lock_timeout_refuses_mutation() {
    let (_h, _, _, lease, ports) = setup();
    let project = "proj_00000000000000000000000000000001";
    let id = "agent_00000000000000000000000000000001";
    let actor = format!("agent:{id}");
    let now = SystemTime::now();
    ls::acquire_lease(&lease, project, id, "human:h", Duration::from_secs(60), now).unwrap();
    let before = ls::current_lease(&lease, project, now).unwrap().unwrap();
    let lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(ports.store(), project).unwrap();
    let worker = Arc::new(std::sync::OnceLock::new());
    let (events, _observed) = std::sync::mpsc::channel();
    let observed = Arc::new(crate::r5_begin_ask_real::spawn_lock::Observed { inner: ports.clone(), worker: worker.clone(), events, first: std::sync::atomic::AtomicBool::new(true), path: format!("locks/project-{project}.lock").into(), timer: None });
    let leader = ld::leadership(observed, lease.clone());
    let error = std::thread::scope(|scope| scope.spawn(|| { worker.set(std::thread::current().id()).unwrap(); ld::renew_leadership(&leader, project, &actor, Duration::from_secs(90), now) }).join().unwrap().unwrap_err());
    lock.release().unwrap();
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(error.details.get("reason"), Some(&JsonValue::String("lock_timeout".into())));
    assert_eq!(ls::current_lease(&lease, project, now).unwrap().unwrap().expires_at, before.expires_at);
}

#[test]
#[rustfmt::skip]
fn leadership_read_failure_is_propagated() {
    let (h, leader, _, lease, ports) = setup();
    let project = "proj_00000000000000000000000000000001";
    let id = "agent_00000000000000000000000000000001";
    let now = SystemTime::now();
    insert_agent(ports.as_ref(), id, "leader");
    ls::acquire_lease(&lease, project, id, "human:h", Duration::from_secs(60), now).unwrap();
    let db = rusqlite::Connection::open(h.data_dir().join("projects").join(project).join("wefton.db")).unwrap();
    db.execute_batch("ALTER TABLE records RENAME TO p34_saved_records;").unwrap();
    let error = ld::current_leader_of(&leader, project, true, true, now).unwrap_err();
    db.execute_batch("ALTER TABLE p34_saved_records RENAME TO records;").unwrap();
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(ld::current_leader_of(&leader, project, true, true, now).unwrap().unwrap().leader_id, id);
}

#[test]
#[rustfmt::skip]
fn model_crash_before_commit_preserves_record() {
    let (h, _, _, _, ports) = setup();
    seed_model_agent(&h, ports.as_ref());
    let request = model_request();
    let db_path = h.data_dir().join("projects").join(request.project_id.as_deref().unwrap()).join("wefton.db");
    let barrier_path = h.data_dir().join("locks/audit-obligations.lock");
    assert!(std::fs::metadata(&barrier_path).ok().is_none_or(|metadata| metadata.len() == 0));
    let gate = rusqlite::Connection::open(&db_path).unwrap();
    let pending: i64 = gate.query_row("SELECT COUNT(*) FROM records WHERE collection = 'audit-obligations'", [], |row| row.get(0)).unwrap();
    assert_eq!(pending, 0);
    // Keep the child inside its write transaction after the agent and outbox
    // inserts/updates. A bounded SQL loop gives the parent time to observe
    // the writer without waiting on any advisory lock inside a transaction.
    gate.execute_batch("
        CREATE TRIGGER pause_outbox AFTER INSERT ON records
        WHEN NEW.collection = 'audit-obligations'
        BEGIN
            SELECT (WITH RECURSIVE ticks(n) AS (
                VALUES(0) UNION ALL SELECT n+1 FROM ticks WHERE n < 100000000
            ) SELECT max(n) FROM ticks);
        END;
    ").unwrap();
    let mut child = crate::harness::ext::wefton_command()
        .args(["agent", "set-model", &request.agent, "--route-default", "--actor", "human:h", "--project", request.project_id.as_deref().unwrap(), "--data-dir"])
        .arg(h.data_dir()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped()).spawn().unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    let mut waiting_for_write = false;
    while std::time::Instant::now() < deadline && child.try_wait().unwrap().is_none() {
        if std::fs::metadata(&barrier_path).is_ok_and(|metadata| metadata.len() == 64) {
            waiting_for_write = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    let mut in_transaction = false;
    while waiting_for_write && std::time::Instant::now() < deadline && child.try_wait().unwrap().is_none() {
        let db = rusqlite::Connection::open(&db_path).unwrap();
        db.busy_timeout(Duration::ZERO).unwrap();
        match db.execute_batch("BEGIN IMMEDIATE;") {
            Ok(()) => db.execute_batch("ROLLBACK;").unwrap(),
            Err(rusqlite::Error::SqliteFailure(code, _)) if matches!(code.code, rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked) => { in_transaction = true; break; },
            Err(error) => panic!("transaction probe: {error}"),
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    if child.try_wait().unwrap().is_none() { child.kill().unwrap(); }
    let output = child.wait_with_output().unwrap();
    gate.execute_batch("DROP TRIGGER pause_outbox;").unwrap();
    let remaining: i64 = gate.query_row("SELECT COUNT(*) FROM records WHERE collection = 'audit-obligations'", [], |row| row.get(0)).unwrap();
    assert_eq!(remaining, 0);
    assert!(in_transaction, "installed set-model did not enter the audited transaction before interruption; status={:?}; stderr={}; barrier_seen={}", output.status, String::from_utf8_lossy(&output.stderr), waiting_for_write);
    let saved = ports.project_store(request.project_id.as_deref().unwrap()).unwrap().get("agents", &request.agent).unwrap().unwrap();
    assert_eq!(saved.fields.get("modelId"), Some(&JsonValue::String("old-model".into())));
    let output = h.run_cli(&["agent", "set-model", &request.agent, "--route-default", "--actor", "human:h", "--project", request.project_id.as_deref().unwrap()]);
    assert!(output.status.success(), "{}", output.stderr_str());
}
#[test]
#[rustfmt::skip]
fn d29_set_model_cli_id_and_label_share_stored_identity() {
    let (h, _, lifecycle, _, ports) = setup();
    let project = "proj_00000000000000000000000000000001";
    let id = "agent_00000000000000000000000000000001";
    insert_agent(ports.as_ref(), id, "worker");
    let text = |s: &str| JsonValue::String(s.into());
    let catalog = JsonValue::Array(vec![JsonValue::Object([
        ("model".into(), text("gpt 6 luna")),
        ("cli".into(), text("runtime")),
        ("cliId".into(), text("gpt-6-luna")),
        ("efforts".into(), JsonValue::Array(vec![text("high")])),
    ].into())]);
    let assignments = JsonValue::Object([("runtime".into(), JsonValue::Object([("worker".into(), JsonValue::Object([("model".into(), text("gpt 6 luna")), ("effort".into(), text("high"))].into()))].into()))].into());
    if ports.store().get("model-policy", "policy").unwrap().is_some() {
        ports.store().update("model-policy", "policy", None, &mut |row| { row.fields.insert("catalog".into(), catalog.clone()); row.fields.insert("assignments".into(), assignments.clone()); Ok(None) }).unwrap();
    } else {
        ports.store().insert("model-policy", &wefton_state_ports::store::InsertRecord { id: "policy".into(), fields: [("catalog".into(), catalog), ("assignments".into(), assignments)].into() }).unwrap();
    }
    let base = al::SetModelRequest { agent: id.into(), model: None, route_default: false, effort: None, actor: "human:h".into(), project_id: Some(project.into()) };
    let by_cli = al::set_agent_model(&lifecycle, &al::SetModelRequest { model: Some("gpt-6-luna".into()), ..base.clone() }).unwrap();
    let by_label = al::set_agent_model(&lifecycle, &al::SetModelRequest { model: Some("gpt 6 luna".into()), ..base.clone() }).unwrap();
    assert_eq!(by_cli.model_id.as_deref(), Some("gpt-6-luna"));
    assert_eq!(by_label.model_id, by_cli.model_id);
    let saved = ports.project_store(project).unwrap().get("agents", id).unwrap().unwrap();
    assert_eq!(saved.fields.get("modelId"), Some(&text("gpt-6-luna")));
    let routed = al::set_agent_model(&lifecycle, &al::SetModelRequest { route_default: true, ..base }).unwrap();
    assert_eq!(routed.model_id, None);
    let saved = ports.project_store(project).unwrap().get("agents", id).unwrap().unwrap();
    assert_eq!(saved.fields.get("modelId"), Some(&JsonValue::Null));
    let selection = saved.fields.get("modelSelection").unwrap();
    assert_eq!(match selection { JsonValue::Object(o) => o.get("model"), _ => None }, Some(&text("route")));
    let _ = h;
}
