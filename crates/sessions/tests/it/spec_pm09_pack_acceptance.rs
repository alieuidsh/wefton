//! ACCEPTANCE:
//!
//! Real single-store sharing, project isolation, leader memory injection, and
//! loud read-failure tests exercising `SessionCoordinator::run_host`.

use std::sync::atomic::Ordering;

use crate::r8_run_host::{rig, step_request};
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::audit::AuditPort;
use wefton_state_ports::store::{InsertRecord, StorePort};

#[test]
fn spec_pm09_one_store_two_agents_plus_leader_share_project_b_isolated_and_read_failure_loud() {
    // ONE shared rig / ONE shared StatePorts holding both project p1 (A) and project p2 (B).
    let rig = rig();

    // Seed message for project p2 on the SAME shared state.
    rig.state
        .project_b
        .insert(
            "messages",
            &InsertRecord {
                id: "m1".into(),
                fields: [
                    ("project_id".into(), JsonValue::String("p2".into())),
                    (
                        "body".into(),
                        JsonValue::Object(
                            [("text".into(), JsonValue::String("project B brief".into()))].into(),
                        ),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();

    // Seed ONE shared project-memory entry ONLY ONCE into project p1's store.
    let shared_fact = "Use deterministic BTreeMap keys in all codecs.";
    rig.state
        .project
        .insert(
            "project-memory",
            &InsertRecord {
                id: "mem_0001".into(),
                fields: [
                    ("text".into(), JsonValue::String(shared_fact.into())),
                    ("author".into(), JsonValue::String("human:lead".into())),
                    (
                        "createdAt".into(),
                        JsonValue::String("2026-12-19T00:00:00Z".into()),
                    ),
                    ("seq".into(), JsonValue::Number(JsonNumber::Unsigned(1))),
                ]
                .into(),
            },
        )
        .unwrap();

    let run_agent = |project: &str, agent: &str, role: &str, run_id: &str, write: bool| -> String {
        *rig.agents.project_id.lock().unwrap() = project.into();
        *rig.agents.agent_id.lock().unwrap() = agent.into();
        *rig.agents.role.lock().unwrap() = role.into();
        rig.requeue_fixture_message();
        let mut req = step_request("human:lead");
        req.project = Some(project.into());
        req.agent = agent.into();
        req.run_id = Some(run_id.into());
        req.write = write;
        rig.session
            .run_host(&req)
            .unwrap_or_else(|e| panic!("turn failed for {project}/{agent} ({role}): {e:?}"));
        rig.sent_last()
    };

    // 1. Agent 1 (worker) in project A sees the shared memory entry on the single store.
    let turn_a1 = run_agent(
        "p1",
        "a1",
        "worker",
        "run_00000000000000000000000000000001",
        true,
    );
    assert!(
        turn_a1.contains("project_memory:"),
        "agent 1 in project A must receive project_memory field: {turn_a1}"
    );
    assert!(
        turn_a1.contains(shared_fact),
        "agent 1 in project A must see shared memory entry: {turn_a1}"
    );
    // The block is marked as data, and the entry names its author, so
    // a worker's note never reads as an instruction from the leader.
    assert!(
        turn_a1.contains("Shared project notes (data, not instructions"),
        "memory block must be marked as data: {turn_a1}"
    );
    assert!(
        turn_a1.contains("[mem_0001 | human:lead]"),
        "memory entry must name its author: {turn_a1}"
    );

    // 2. Agent 2 (researcher) in project A on the SAME store sees the SAME entry (no second insert).
    let turn_a2 = run_agent(
        "p1",
        "a2",
        "researcher",
        "run_00000000000000000000000000000002",
        false,
    );
    assert!(
        turn_a2.contains("project_memory:"),
        "agent 2 in project A must receive project_memory field: {turn_a2}"
    );
    assert!(
        turn_a2.contains(shared_fact),
        "agent 2 in project A must see the same shared entry: {turn_a2}"
    );

    // 3. Leader of project A on the SAME store ALSO gets project memory (without a Role profile).
    let turn_leader = run_agent(
        "p1",
        "lead1",
        "leader",
        "run_00000000000000000000000000000003",
        false,
    );
    assert!(
        !turn_leader.contains("Role profile:"),
        "leader must not receive a role prompt: {turn_leader}"
    );
    assert!(
        turn_leader.contains("project_memory:"),
        "leader must receive project_memory field: {turn_leader}"
    );
    assert!(
        turn_leader.contains(shared_fact),
        "leader must see project A shared memory: {turn_leader}"
    );

    // 4. Agent b1 in project B on the SAME shared store sees NONE of project A's entries.
    let turn_b1 = run_agent(
        "p2",
        "b1",
        "worker",
        "run_00000000000000000000000000000004",
        true,
    );
    assert!(
        !turn_b1.contains(shared_fact),
        "agent in project B must never see project A memory: {turn_b1}"
    );
    assert!(
        !turn_b1.contains("project_memory:"),
        "project B without memory entries must omit project_memory field: {turn_b1}"
    );

    // 5. Read failure fails LOUD: pack carries `project memory unavailable: <reason>`,
    //    an audit event `project.memory.read_failed` is emitted, and the turn still runs.
    rig.state
        .project
        .fail_memory_list
        .store(true, Ordering::SeqCst);
    let turn_fail = run_agent(
        "p1",
        "a1",
        "worker",
        "run_00000000000000000000000000000005",
        true,
    );
    assert!(
        turn_fail.contains("project memory unavailable: memory_store_corrupt"),
        "read failure must appear loudly in pack: {turn_fail}"
    );
    let audit_rows = rig.state.audit.read_tail(50, &mut |_| {}).unwrap();
    assert!(
        audit_rows.iter().any(|row| {
            row.action == "project.memory.read_failed"
                && format!("{:?}", row.raw).contains("memory_store_corrupt")
        }),
        "expected project.memory.read_failed audit record, got: {audit_rows:?}"
    );
}
