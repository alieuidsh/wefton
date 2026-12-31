#![allow(dead_code)]

#[path = "../../../sessions/tests/it/run_host_launch_support/adapters.rs"]
mod adapters;
#[path = "../../../sessions/tests/it/run_host_launch_support/dispatch_test_owners.rs"]
mod dispatch_owners;
#[path = "../../../feature-ports/tests/it/u_n01_graph_owner_support/mod.rs"]
mod graph_support;
#[path = "../../../sessions/tests/it/run_host_launch_support/owners.rs"]
mod owners;
#[path = "../../../sessions/tests/it/run_host_launch_support/role_pack_retained.rs"]
mod retained;
#[path = "role_workflow_support/mod.rs"]
mod role_workflow_support;
#[path = "../../../sessions/tests/it/run_host_launch_support/mod.rs"]
mod run_host_launch_support;
use role_workflow_support::{
    E2eAgents, E2eRig, dispatch_fixture, e2e_dispatch_graph, e2e_request, e2e_resources, e2e_rig, s,
};
use run_host_launch_support::FixedClock;
use wefton_contracts::proto_vocab::MessageType;
use wefton_contracts::usage_records::UsageBinding;
use wefton_feature_ports::compose::compose_dispatch::{DispatchOutcome, apply_dispatch_reply};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_messages::msg_send::{SendRequest, send_message_with_id};
use wefton_messages::task_lifecycle::{TaskCreateRequest, create_task, delegate_task};
use wefton_state_ports::audit::AuditPort;
use wefton_state_ports::store::{InsertRecord, StatePorts, StorePort};

struct ProjectScoped {
    inner: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    project: String,
}
impl wefton_state_ports::store::StatePorts for ProjectScoped {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        self.inner
            .project_store(&self.project)
            .expect("project store exists")
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.inner.audit()
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.inner.filesystem()
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.inner.credentials()
    }
    fn project_store(
        &self,
        project_id: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, WeftonError> {
        self.inner.project_store(project_id)
    }
}

fn e2e_task_service(
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    agents: std::sync::Arc<E2eAgents>,
    project: &str,
) -> (
    wefton_messages::task_lifecycle::TaskLifecycle,
    wefton_messages::msg_send::MessageSender,
) {
    let scoped: std::sync::Arc<dyn wefton_state_ports::store::StatePorts> =
        std::sync::Arc::new(ProjectScoped {
            inner: state,
            project: project.into(),
        });
    let tasks = wefton_messages::task_lifecycle::task_lifecycle(
        scoped.clone(),
        agents.clone(),
        role_workflow_support::full_slot_fixture::new_mock(),
        std::sync::Arc::new(FixedClock::default()),
    );
    let sender = wefton_messages::msg_send::message_sender(
        scoped,
        agents,
        tasks.clone(),
        std::sync::Arc::new(FixedClock::default()),
    );
    (tasks, sender)
}

fn failure(code: ErrorCode, reason: &str) -> WeftonError {
    role_workflow_support::failure(code, reason)
}

fn e2e_seat(name: &str, id: &str, role: &str, state: &str, message: &str) -> InsertRecord {
    InsertRecord {
        id: id.into(),
        fields: [
            ("name".into(), s(name)),
            ("projectId".into(), s("p1")),
            ("role".into(), s(role)),
            ("status".into(), s(state)),
            (
                "currentTurn".into(),
                JsonValue::Object([("messageId".into(), s(message))].into()),
            ),
            ("runtimePluginId".into(), s("rt")),
            ("modelId".into(), s("model")),
        ]
        .into(),
    }
}

fn e2e_quota_setup(rig: &E2eRig) {
    use wefton_contracts::usage_records::{
        MeasurementBasis, QuotaIdentity, ReadingCompleteness, ResetSemantics, UsageBinding,
    };
    use wefton_usage_rules::read_parse::{NormalizedRead, NormalizedWindow};
    let binding = UsageBinding {
        project_id: "p1".into(),
        runtime_or_route_id: "rt".into(),
        opaque_source_binding: "source".into(),
        pool_model_associations: vec![],
        selected_at: std::time::UNIX_EPOCH,
        assigned_at: None,
        statuses: Default::default(),
        agent_id: Some("a1".into()),
        current_turn: None,
        latest_admitted_turn_start: None,
        configured: true,
    };
    let read = NormalizedRead {
        windows: vec![NormalizedWindow {
            quota: QuotaIdentity {
                project_id: "p1".into(),
                runtime_or_route_id: "rt".into(),
                opaque_source_id: "source".into(),
                pool: "main".into(),
                window: "week".into(),
                model_scope: None,
            },
            used_percent: Some(42.0),
            remaining_percent: Some(58.0),
            reset_at_utc: Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(86400)),
            reset_semantics: ResetSemantics::Unknown,
            basis: MeasurementBasis::Measured,
        }],
        completeness: ReadingCompleteness::Complete,
        missing: vec![],
        reason: None,
        stage: None,
    };
    wefton_usage::read_state::record_read(
        &wefton_usage::read_state::read_state(rig.state.clone()),
        &binding,
        &read,
        std::time::UNIX_EPOCH,
    )
    .unwrap();
    let mut roster_binding = binding;
    roster_binding.opaque_source_binding.clear();
    *rig.agents.bindings.lock().unwrap() = vec![roster_binding];
}

fn agent_binding(agent: &str) -> UsageBinding {
    UsageBinding {
        project_id: "p1".into(),
        runtime_or_route_id: "rt".into(),
        opaque_source_binding: "e2e".into(),
        pool_model_associations: vec![],
        selected_at: std::time::UNIX_EPOCH,
        assigned_at: None,
        statuses: std::collections::BTreeMap::new(),
        agent_id: Some(agent.into()),
        current_turn: None,
        latest_admitted_turn_start: None,
        configured: true,
    }
}

#[test]
fn e1_dispatcher_brief_check_pack() {
    const BRIEF: &str = "Restore the nightly backup before 06:00";
    const LEAD: &str = "agent:lead-1";
    let rig = e2e_rig(false, e2e_resources());
    *rig.agents.role.lock().unwrap() = "dispatcher".into();
    *rig.agents.leader.lock().unwrap() = Some("lead-1".into());
    *rig.agents.roster.lock().unwrap() = vec![agent_binding("a1"), agent_binding("lead-1")];
    let (tasks, sender) = e2e_task_service(rig.state.clone(), rig.agents.clone(), "p1");
    let created = create_task(
        &tasks,
        &TaskCreateRequest {
            tier: None,
            project_id: "p1".into(),
            actor: LEAD.into(),
            description: BRIEF.into(),
            acceptance_criteria: vec!["Brief is actionable".into()],
            dependencies: vec![],
            assignee_agent_id: None,
            directive_source: None,
            meta: None,
            hops_max: None,
            mod_snapshot: None,
        },
    )
    .unwrap();
    let id = created.id.clone();
    assert!(!id.is_empty());
    assert!(matches!(
        created.state,
        wefton_contracts::proto_vocab::TaskState::Ready
    ));
    assert_eq!(created.description, BRIEF);
    let assigned = delegate_task(&tasks, &id, LEAD, "a1", None).unwrap();
    assert!(matches!(
        assigned.state,
        wefton_contracts::proto_vocab::TaskState::Assigned
    ));
    assert_eq!(assigned.assignee.as_deref(), Some("a1"));
    let dispatched: Vec<_> = rig
        .state
        .audit
        .read_tail(50, &mut |_| {})
        .unwrap()
        .into_iter()
        .filter(|e| e.actor == LEAD)
        .map(|e| e.action.clone())
        .collect();
    assert!(
        dispatched.contains(&"task.create".to_string()),
        "{dispatched:?}"
    );
    assert!(
        dispatched.contains(&"task.delegate".to_string()),
        "{dispatched:?}"
    );
    rig.state.project.delete("messages", "m1", None).unwrap();
    send_message_with_id(
        &sender,
        &SendRequest {
            project_id: "p1".into(),
            from: "lead-1".into(),
            to: "a1".into(),
            message_type: MessageType::TaskAssign,
            body: [("text".into(), s(BRIEF))].into_iter().collect(),
            task_id: Some(id.clone()),
            response_required: false,
            idempotency_key: "e1-brief".into(),
            priority: None,
            context_policy: None,
            actor: LEAD.into(),
        },
        "m1",
    )
    .unwrap();
    let brief = rig.state.project.get("messages", "m1").unwrap().unwrap();
    assert_eq!(brief.fields.get("task_id"), Some(&s(id.as_str())));
    *rig.transport.reply.lock().unwrap() =
        format!("DISPATCH {id}: seat w1; tier T2; review full; reviewer any");
    rig.state
        .project
        .insert(
            "messages",
            &InsertRecord {
                id: "m_busy".into(),
                fields: [("task_id".into(), s("t9"))].into(),
            },
        )
        .unwrap();
    for seat in [
        e2e_seat("one", "a2", "worker", "IDLE", "m_busy"),
        e2e_seat("two", "a3", "worker", "BUSY", "m_busy"),
        e2e_seat("old", "a4", "worker", "RETIRED", ""),
        e2e_seat("boss", "a5", "leader", "IDLE", ""),
    ] {
        rig.state.project.insert("agents", &seat).unwrap();
    }
    e2e_quota_setup(&rig);
    let result = rig.session.run_host(&e2e_request("run1", false));
    assert!(result.is_ok(), "{result:?}");
    let text = rig
        .transport
        .sent
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .text
        .clone();
    let prompt = text.find("Role profile: dispatcher").unwrap();
    let pack = text.find("Context pack (role: dispatcher)").unwrap();
    let brief = text.rfind(BRIEF).unwrap();
    assert!(prompt < pack && pack < brief && text.ends_with(BRIEF));
    assert!(
        text.contains("one [a2] worker rt model - busy task=t9 (agent_busy)"),
        "{text}"
    );
    assert!(
        text.contains("two [a3] worker rt model - busy task=t9 (agent_busy)"),
        "{text}"
    );
    assert!(!text.contains("old [a4]") && !text.contains("boss [a5]"));
    let resources = text
        .lines()
        .find(|line| line.starts_with("resources:"))
        .unwrap();
    assert!(!resources.contains("unknown"), "{text}");
    assert!(resources.contains("ram 12034/32000 MB free"), "{text}");
    assert!(
        text.contains("quota: rt used 42% reset 1970-01-02T00:00:00.000Z"),
        "{text}"
    );
    let task = rig.state.project.get("tasks", &id).unwrap().unwrap();
    assert_eq!(task.fields.get("state"), Some(&s("ASSIGNED")));
    assert_eq!(task.fields.get("assignee"), Some(&s("w1")));
    let queue = rig.agents.queue.lock().unwrap();
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0].0, "w1");
    assert_eq!(queue[0].1, Some("a1".into()));
    assert_eq!(rig.recovery.staged.lock().unwrap().len(), 1);
    assert_eq!(rig.recovery.settled.lock().unwrap().len(), 1);
    assert!(rig.transport.drained.lock().unwrap().is_empty());
}

#[test]
fn e2_dispatch_assigns_worker() {
    use dispatch_fixture::{LEAD, PROJECT, WORKER_ID};
    let (f, id, _graph, h, _temp) = e2e_dispatch_graph(LEAD);
    // As in a real data folder: a project store refuses machine-wide records such as projects.
    f.state.strict_project_scope();
    let text = format!(
        "Brief: restore the backup\nDISPATCH {id}: seat worker-1; tier T2; review full; reviewer r1"
    );
    assert_eq!(
        apply_dispatch_reply(
            &h,
            PROJECT,
            "d1",
            &id,
            "m1",
            Some(&crate::said_final(&text))
        )
        .unwrap(),
        DispatchOutcome::Dispatched {
            seat: WORKER_ID.into()
        }
    );
    assert_eq!(
        dispatch_fixture::stored_field(&f, &id, "assignee"),
        s(WORKER_ID)
    );
    assert_eq!(
        dispatch_fixture::stored_field(&f, &id, "dispatchedBy"),
        s("d1")
    );
    assert_eq!(dispatch_fixture::stored_field(&f, &id, "tier"), s("T2"));
    let plan = dispatch_fixture::stored_field(&f, &id, "reviewPlan");
    assert!(
        matches!(plan, JsonValue::Object(m) if m.get("review") == Some(&s("full")) && m.get("reviewer") == Some(&s("r1")))
    );
    let queue = f.agents.queue.lock().unwrap();
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0].0, WORKER_ID);
    assert_eq!(queue[0].1, "agent:d1");
    assert_eq!(queue[0].4, Some("d1".into()));
    assert!(
        dispatch_fixture::audit_events(&f).iter().any(|e| matches!(e, JsonValue::Object(m)
            if m.get("action") == Some(&s("task.dispatched")) && m.get("actor") == Some(&s("agent:d1"))))
    );
}

#[test]
fn e3_return_reaches_leader() {
    use dispatch_fixture::{LEAD, PROJECT};
    let (f, id, _graph, h, _temp) = e2e_dispatch_graph(LEAD);
    let text = format!("RETURN {id}: the brief needs a deadline");
    assert_eq!(
        apply_dispatch_reply(
            &h,
            PROJECT,
            "d1",
            &id,
            "m2",
            Some(&crate::said_final(&text))
        )
        .unwrap(),
        DispatchOutcome::Returned { notified: true }
    );
    assert_eq!(dispatch_fixture::stored_field(&f, &id, "assignee"), s(LEAD));
    let rows = f.state.store().list("messages", &|_| true).unwrap();
    assert_eq!(rows.len(), 1);
    let body = format!("{:?}", rows[0].fields);
    assert!(body.contains("the brief needs a deadline"), "{body}");
    assert!(body.contains(dispatch_fixture::LEAD_ID), "{body}");
}

#[test]
fn e4_seats_needed_notifies_without_spawn() {
    use dispatch_fixture::{LEAD, PROJECT};
    use wefton_feature_ports::agents::AgentService;
    let (f, id, _graph, h, _temp) = e2e_dispatch_graph(LEAD);
    let before = AgentService::roster(f.agents.as_ref(), PROJECT)
        .unwrap()
        .len();
    let text = format!("SEATS_NEEDED {id}: worker x2");
    assert_eq!(
        apply_dispatch_reply(
            &h,
            PROJECT,
            "d1",
            &id,
            "m3",
            Some(&crate::said_final(&text))
        )
        .unwrap(),
        DispatchOutcome::SeatsNeeded { notified: true }
    );
    assert_eq!(
        AgentService::roster(f.agents.as_ref(), PROJECT)
            .unwrap()
            .len(),
        before
    );
    assert!(f.agents.queue.lock().unwrap().is_empty());
    assert!(dispatch_fixture::stored_has_field(&f, &id, "seatsNeeded"));
    let rows = f.state.store().list("messages", &|_| true).unwrap();
    assert_eq!(rows.len(), 1);
    let notice = format!("{:?}", rows[0].fields);
    assert!(notice.contains("worker x2"));
    assert!(
        notice.contains("seat suggestions are unavailable") && notice.contains("無法提供席次建議"),
        "{notice}"
    );
}
