#[path = "../../../testkit/src/slot_fixture.rs"]
mod full_slot_fixture;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use wefton_contracts::{platform_records as pf, platform_recovery_records as prr};
use wefton_feature_ports::compose::{
    BoundService, ServiceGraph, ServiceHandles, ServiceSlot, bind_service, service_handles,
};
use wefton_feature_ports::messages::{self as me, MessageRecovery as _};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

type R<T> = Result<T, WeftonError>;

struct Mock;

fn new_mock() -> Arc<Mock> {
    Arc::new(Mock)
}

impl me::MessageRecovery for Mock {
    fn flush_journal(&self, _: &prr::RecoveryFlushRequest) -> R<prr::RecoveryFlushResult> {
        unreachable!()
    }
    fn settle_message(&self, _: &str) -> R<me::SettlementResult> {
        unreachable!()
    }
}

#[derive(Default)]
struct RecordingRecovery {
    replies: Mutex<Vec<me::ReplySettlement>>,
}

impl me::MessageRecovery for RecordingRecovery {
    fn flush_journal(&self, _: &prr::RecoveryFlushRequest) -> R<prr::RecoveryFlushResult> {
        unreachable!()
    }
    fn settle_message(&self, _: &str) -> R<me::SettlementResult> {
        unreachable!()
    }
    fn settle_reply(&self, reply: &me::ReplySettlement) -> R<me::SettlementResult> {
        self.replies.lock().unwrap().push(reply.clone());
        Ok(me::SettlementResult)
    }
}

fn handles_with(b: BoundService) -> (ServiceGraph, ServiceHandles) {
    let mut graph = wefton_feature_ports::compose::service_graph(1).unwrap();
    let handles = service_handles(&graph);
    bind_service(&handles, b).unwrap();
    full_slot_fixture::fill(&handles, Some(ServiceSlot::MessageRecovery));
    let hook: wefton_feature_ports::compose::ServiceOpenRecoveryAction = Arc::new(|_| Ok(()));
    wefton_feature_ports::compose::register_service_open_recovery(&handles, &hook).unwrap();
    let deadline = pf::PlatformDeadline {
        operation_id: "fixture".into(),
        phase: "open".into(),
        remaining_ms: 1,
        absolute_not_after_utc: None,
        clock_evidence: pf::ClockEvidence::Unconfirmed,
    };
    wefton_feature_ports::compose::open_service_graph(&mut graph, &deadline).unwrap();
    (graph, handles)
}

fn err_of<T>(r: R<T>) -> WeftonError {
    r.err().unwrap_or_else(|| panic!("expected an Err, got Ok"))
}

fn assert_refusal(error: WeftonError, message: &str, reason: &str) {
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, message);
    assert_eq!(
        error.details,
        BTreeMap::from([("reason".to_string(), JsonValue::String(reason.to_string()))])
    );
}

#[test]
fn reply_settlement_validates_and_defaults_to_unsupported_through_handles() {
    let mut reply = me::ReplySettlement {
        project_id: "project".into(),
        agent_id: "agent".into(),
        message_id: "message".into(),
        turn_id: "turn".into(),
        runtime_session_id: "session".into(),
        reply: "answer".into(),
        early: false,
        addressed_message_ids: vec!["message".into()],
        audit: wefton_feature_ports::messages::reply_settlement_audit(
            "project",
            "agent",
            "message",
            "session",
            "turn",
            &["message".into()],
        )
        .unwrap(),
    };
    assert!(reply.validate().is_ok());
    let (_graph, handles) = handles_with(BoundService::MessageRecovery(new_mock()));
    assert_refusal(
        err_of(handles.settle_reply(&reply)),
        "Reply settlement is unavailable",
        "message_recovery_unavailable",
    );
    reply.addressed_message_ids.push("message".into());
    assert_eq!(reply.validate().unwrap_err().code, ErrorCode::InvalidInput);
    reply.addressed_message_ids.pop();
    reply.reply = "x".repeat(me::MAX_SETTLEMENT_REPLY_BYTES + 1);
    assert_eq!(reply.validate().unwrap_err().code, ErrorCode::InvalidInput);
    reply.reply.clear();
    assert_eq!(reply.validate().unwrap_err().code, ErrorCode::InvalidInput);
    reply.reply = "answer".into();
    reply.addressed_message_ids[0].clear();
    assert_eq!(reply.validate().unwrap_err().code, ErrorCode::InvalidInput);
}

#[test]
fn reply_settlement_validate_gives_distinct_reason_and_message_per_cause() {
    use wefton_foundation::core_error::JsonValue as V;
    let base = || me::ReplySettlement {
        project_id: "project".into(),
        agent_id: "agent".into(),
        message_id: "message".into(),
        turn_id: "turn".into(),
        runtime_session_id: "session".into(),
        reply: "answer".into(),
        early: false,
        addressed_message_ids: vec!["message".into()],
        audit: wefton_feature_ports::messages::reply_settlement_audit(
            "project",
            "agent",
            "message",
            "session",
            "turn",
            &["message".into()],
        )
        .unwrap(),
    };
    fn rebuild_audit(r: &mut me::ReplySettlement) {
        r.audit = wefton_feature_ports::messages::reply_settlement_audit(
            &r.project_id,
            &r.agent_id,
            &r.message_id,
            &r.runtime_session_id,
            &r.turn_id,
            &r.addressed_message_ids,
        )
        .unwrap();
    }
    type Mutator = fn(&mut me::ReplySettlement);
    let cases: &[(&str, Mutator)] = &[
        ("settlement_project_id_empty", |r| {
            r.project_id = " ".into();
            rebuild_audit(r);
        }),
        ("settlement_agent_id_empty", |r| {
            r.agent_id = " ".into();
            rebuild_audit(r);
        }),
        ("settlement_message_id_empty", |r| {
            r.message_id = " ".into();
            rebuild_audit(r);
        }),
        ("settlement_turn_id_empty", |r| {
            r.turn_id = " ".into();
            rebuild_audit(r);
        }),
        ("settlement_runtime_session_id_empty", |r| {
            r.runtime_session_id = " ".into();
            rebuild_audit(r);
        }),
        ("settlement_reply_empty", |r| {
            r.reply = "  \n ".into();
        }),
        ("settlement_reply_too_large", |r| {
            r.reply = "x".repeat(me::MAX_SETTLEMENT_REPLY_BYTES + 1);
        }),
        ("settlement_addressed_messages_empty", |r| {
            r.addressed_message_ids.clear();
            rebuild_audit(r);
        }),
        ("settlement_addressed_message_id_empty", |r| {
            r.addressed_message_ids = vec![" ".into()];
            rebuild_audit(r);
        }),
        ("settlement_addressed_message_id_duplicate", |r| {
            r.addressed_message_ids = vec!["m1".into(), "m1".into()];
            rebuild_audit(r);
        }),
        ("settlement_audit_binding_mismatch", |r| {
            r.audit.key.push('x');
        }),
    ];
    let mut seen_messages = std::collections::BTreeSet::new();
    for (expected_reason, mutate) in cases {
        let mut r = base();
        mutate(&mut r);
        let err = r.validate().expect_err(expected_reason);
        assert_eq!(err.code, ErrorCode::InvalidInput, "{expected_reason}");
        assert_eq!(
            err.details.get("reason"),
            Some(&V::String((*expected_reason).into())),
            "{expected_reason}: {err:?}"
        );
        assert!(
            seen_messages.insert(err.message.clone()),
            "duplicate error message for {expected_reason}: {}",
            err.message
        );
        if *expected_reason == "settlement_reply_too_large" {
            let expected_len = (me::MAX_SETTLEMENT_REPLY_BYTES + 1).to_string();
            assert!(
                err.message.contains(&expected_len),
                "too-large message must include byte count: {}",
                err.message
            );
            assert!(
                err.message
                    .contains(&me::MAX_SETTLEMENT_REPLY_BYTES.to_string()),
                "too-large message must include limit: {}",
                err.message
            );
        }
    }
}

#[test]
fn reply_settlement_reaches_the_bound_owner() {
    let owner = Arc::new(RecordingRecovery::default());
    let (_graph, handles) = handles_with(BoundService::MessageRecovery(owner.clone()));
    let reply = me::ReplySettlement {
        project_id: "project".into(),
        agent_id: "agent".into(),
        message_id: "message".into(),
        turn_id: "turn".into(),
        runtime_session_id: "session".into(),
        reply: "answer".into(),
        early: false,
        addressed_message_ids: vec!["message".into()],
        audit: wefton_feature_ports::messages::reply_settlement_audit(
            "project",
            "agent",
            "message",
            "session",
            "turn",
            &["message".into()],
        )
        .unwrap(),
    };
    assert!(handles.settle_reply(&reply).is_ok());
    assert!(owner.replies.lock().unwrap().as_slice() == [reply]);
}
