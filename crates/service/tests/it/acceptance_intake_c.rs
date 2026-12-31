use crate::harness::CaseOnPanic;
use crate::harness::intake::*;
use std::collections::BTreeMap;
use std::sync::Arc;
use wefton_feature_ports::intake::IntakeState;
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_service::intake_core::DecisionAudit;
use wefton_state_ports::store;

#[test]
fn eb_complete_collection_skills() {
    let (_, core) = fixture(false);
    let r = record();
    assert_eq!(
        wefton_service::intake_core::complete_decision_evidence(
            &core,
            wefton_service::intake_core::IntakeCollection::Skills,
            &r
        ),
        Ok(r)
    );
}

#[test]
fn eb_decider_core_error() {
    let (fake, core) = fixture(true);
    let err =
        wefton_service::intake_core::require_decider(&core, "p1", "agent:leader", "skill.decide")
            .unwrap_err();
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(fake.events.lock().unwrap().len(), 0);
    assert_eq!(*fake.stored.lock().unwrap(), None);
}

#[test]
fn eb_complete_core_error() {
    use wefton_service::intake_core::{IntakeCollection, complete_decision_evidence, intake_core};
    let mut r = record();
    r.decision = IntakeState::Approved;
    r.decided_by = Some("human:A".into());
    r.decision_audit = Some(DecisionAudit::Pending);
    r.decision_event_id = Some("evt_1".into());
    r.decision_action = Some("skill.decide".into());
    let string = |s: &str| JsonValue::String(s.into());
    let fields = BTreeMap::from([
        ("projectId".into(), string("p1")),
        ("name".into(), string("skill")),
        ("decision".into(), string("APPROVED")),
        ("proposedBy".into(), string("agent:a")),
        ("decidedBy".into(), string("human:A")),
        ("expiresAt".into(), string("1970-01-12T13:46:40.000Z")),
        ("createdAt".into(), string("1970-01-12T13:46:40.000Z")),
        ("updatedAt".into(), string("1970-01-12T13:46:40.000Z")),
        ("decisionEventId".into(), string("evt_1")),
        ("decisionAction".into(), string("skill.decide")),
        ("decisionAudit".into(), string("pending")),
    ]);
    let fake = Arc::new(Fake::default());
    *fake.stored.lock().unwrap() = Some(store::StoredRecord {
        id: r.id.clone(),
        version: 1,
        fields,
    });
    let core = intake_core(
        fake.clone(),
        Arc::new(FakeAgents(false)),
        Arc::new(wefton_foundation::redact::held_value_registry()),
    );
    let before = fake.stored.lock().unwrap().clone();
    *fake.fail_get.lock().unwrap() = true;
    let err = complete_decision_evidence(&core, IntakeCollection::Skills, &r).unwrap_err();
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(fake.events.lock().unwrap().len(), 0);
    assert_eq!(*fake.stored.lock().unwrap(), before);
}

#[test]
fn eb_replay_cases() {
    struct Case {
        name: &'static str,
        project: &'static str,
        actor: &'static str,
    }
    let cases: &[Case] = &[
        Case {
            name: "eb_replay_project_id_ordinary",
            project: "p1",
            actor: "human:A",
        },
        Case {
            name: "eb_replay_project_id_empty",
            project: "",
            actor: "human:A",
        },
        Case {
            name: "eb_replay_project_id_whitespace",
            project: "   ",
            actor: "human:A",
        },
        Case {
            name: "eb_replay_project_id_unknown",
            project: "unknown",
            actor: "human:A",
        },
        Case {
            name: "eb_replay_project_id_punctuation",
            project: "!@#",
            actor: "human:A",
        },
        Case {
            name: "eb_replay_project_id_nonascii",
            project: "é",
            actor: "human:A",
        },
        Case {
            name: "eb_replay_actor_ordinary",
            project: "p1",
            actor: "human:A",
        },
        Case {
            name: "eb_replay_actor_punctuation",
            project: "p1",
            actor: "human:!@#",
        },
        Case {
            name: "eb_replay_actor_nonascii",
            project: "p1",
            actor: "human:é",
        },
    ];
    for case in cases {
        let _case_on_panic = CaseOnPanic(case.name);
        let (fake, core) = fixture(false);
        let project = case.project.to_string();
        let result = wefton_service::intake_core::replay_intake(
            &core,
            wefton_service::intake_core::IntakeCollection::Skills,
            &project,
            case.actor,
        );
        let result = result.unwrap();
        assert_eq!(result.project_id, project, "case {}", case.name);
        assert_eq!(result.replayed, Vec::<String>::new(), "case {}", case.name);
        assert_eq!(fake.events.lock().unwrap().len(), 0, "case {}", case.name);
    }
}

#[test]
fn eb_replay_project_id_long() {
    let (fake, core) = fixture(false);
    let project = "x".repeat(4096);
    let result = wefton_service::intake_core::replay_intake(
        &core,
        wefton_service::intake_core::IntakeCollection::Skills,
        &project,
        "human:A",
    );
    let result = result.unwrap();
    assert_eq!(result.project_id, project);
    assert_eq!(result.replayed, Vec::<String>::new());
    assert_eq!(fake.events.lock().unwrap().len(), 0);
}

#[test]
fn eb_replay_actor_empty() {
    let (fake, core) = fixture(false);
    let project = "p1".to_string();
    let result = wefton_service::intake_core::replay_intake(
        &core,
        wefton_service::intake_core::IntakeCollection::Skills,
        &project,
        "",
    );
    assert_eq!(result.unwrap_err().code, ErrorCode::InvalidInput);
    assert_eq!(fake.events.lock().unwrap().len(), 0);
    assert_eq!(*fake.stored.lock().unwrap(), None);
}

#[test]
fn eb_replay_actor_whitespace() {
    let (fake, core) = fixture(false);
    let project = "p1".to_string();
    let result = wefton_service::intake_core::replay_intake(
        &core,
        wefton_service::intake_core::IntakeCollection::Skills,
        &project,
        "   ",
    );
    assert_eq!(result.unwrap_err().code, ErrorCode::InvalidInput);
    assert_eq!(fake.events.lock().unwrap().len(), 0);
    assert_eq!(*fake.stored.lock().unwrap(), None);
}

#[test]
fn eb_replay_actor_unknown() {
    let (fake, core) = fixture(false);
    let project = "p1".to_string();
    let result = wefton_service::intake_core::replay_intake(
        &core,
        wefton_service::intake_core::IntakeCollection::Skills,
        &project,
        "agent:worker",
    );
    assert_eq!(result.unwrap_err().code, ErrorCode::Forbidden);
    assert_eq!(fake.events.lock().unwrap().len(), 0);
    assert_eq!(*fake.stored.lock().unwrap(), None);
}

#[test]
fn eb_replay_actor_long() {
    let (fake, core) = fixture(false);
    let project = "p1".to_string();
    let result = wefton_service::intake_core::replay_intake(
        &core,
        wefton_service::intake_core::IntakeCollection::Skills,
        &project,
        &format!("human:{}", "x".repeat(4096)),
    );
    let result = result.unwrap();
    assert_eq!(result.project_id, project);
    assert_eq!(result.replayed, Vec::<String>::new());
    assert_eq!(fake.events.lock().unwrap().len(), 0);
}

#[test]
fn eb_replay_collection_skills() {
    let (_, core) = fixture(false);
    let result = wefton_service::intake_core::replay_intake(
        &core,
        wefton_service::intake_core::IntakeCollection::Skills,
        "p1",
        "human:A",
    )
    .unwrap();
    assert_eq!(result.project_id, "p1");
    assert_eq!(result.replayed, Vec::<String>::new());
}

#[test]
fn eb_replay_core_error() {
    let (fake, core) = fixture(false);
    *fake.fail_list.lock().unwrap() = true;
    let err = wefton_service::intake_core::replay_intake(
        &core,
        wefton_service::intake_core::IntakeCollection::Skills,
        "p1",
        "human:A",
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(fake.events.lock().unwrap().len(), 0);
    assert_eq!(*fake.stored.lock().unwrap(), None);
}

#[test]
fn ic_constructor_held_registry_redacts() {
    let mut held = wefton_foundation::redact::held_value_registry();
    wefton_foundation::redact::register_held_value(&mut held, "worker");
    let core = wefton_service::intake_core::intake_core(
        Arc::new(Fake::default()),
        Arc::new(FakeAgents(false)),
        Arc::new(held),
    );
    let err =
        wefton_service::intake_core::require_decider(&core, "p1", "agent:worker", "skill.decide")
            .unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert!(err.details.contains_key("agentId"));
    assert!(
        !matches!(err.details.get("agentId"), Some(JsonValue::String(s)) if s.contains("worker"))
    );
}
