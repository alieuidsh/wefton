//! ACCEPTANCE:
use super::*;
use std::collections::BTreeMap;
use wefton_contracts::proto_envelope::Envelope;
use wefton_contracts::proto_vocab::{ContextPolicy, MessagePriority, MessageType};

use wefton_contracts::platform_tree_records::{WorkClaimStatus, WorkIdentity};
use wefton_messages::tasks_messages::recovery_journal::{
    StagedReply, recovery_journal, stage_reply,
};

fn envelope(request_id: &str) -> Envelope {
    Envelope {
        schema_version: "1".to_string(),
        message_id: format!("msg-{request_id}"),
        project_id: PROJECT.to_string(),
        from: "agent-a".to_string(),
        to: "agent-b".to_string(),
        message_type: MessageType::Answer,
        body: BTreeMap::new(),
        idempotency_key: format!("idem-{request_id}"),
        task_id: Some("task-1".to_string()),
        thread_id: None,
        correlation_id: Some(request_id.to_string()),
        priority: MessagePriority::Normal,
        response_required: false,
        context_policy: Some(ContextPolicy::Continue),
    }
}

#[test]
fn pmg17_journal_work() {
    check_journal(false);
}
#[test]
fn pmg17_journal_notice() {
    check_journal(true);
}

fn check_journal(notice: bool) {
    let h = harness::Prod::new();
    seed_leader(&h);
    let handles = h.handles();
    let mut scope = h.execution_inputs().platform_scope.clone();
    scope.project_id = Some(PROJECT.into());
    let state = h.state_inputs().state.clone();
    let store = state.project_store(PROJECT).unwrap();
    let work = WorkIdentity {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: "req-test".into(),
        scope: scope.clone(),
        reason_code: "session_run".into(),
        project_id: PROJECT.into(),
        agent_id: WORKER.into(),
        run_id: "run-test".into(),
        session_id: "s1".into(),
        turn_id: Some("t1".into()),
        attempt_id: "attempt_test".into(),
        request_message_ids: vec!["m1".into()],
        task_ids: vec![],
        runtime_id: "runtime.r".into(),
        mode: "agent".into(),
        context_identity_ref: "ctx".into(),
        owner_epoch: 1,
        checkpoint_ref: None,
        stop_intent_revision: 0,
        predecessor_attempt_id: None,
    };
    let claim = wefton_sessions::sessions::recovery_identity::claim_work(&work, store).unwrap();
    assert_eq!(claim.status, WorkClaimStatus::Claimed);
    let journal = recovery_journal(state.clone()).scoped(PROJECT).unwrap();
    let revision = stage_reply(
        &journal,
        &StagedReply {
            reply: envelope("req-test"),
            request_id: "req-test".into(),
            run_id: "run-test".into(),
            owner_epoch: 1,
            finalized: false,
        },
    )
    .unwrap();
    let mut req = RecoveryFlushRequest {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: "hsvc01-flush-1".into(),
        scope: scope.clone(),
        reason_code: "quiesce".into(),
        event_id: "ev-flush-1".into(),
        owner_epoch: 1,
        work_ids: vec!["run-test".into()],
        stop_intent_revision: 1,
        notice_deadline: None,
        deadline: PlatformDeadline {
            operation_id: "op-flush-1".into(),
            phase: "flush".into(),
            remaining_ms: 5_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Verified,
        },
        cancel_ref: "cancel-flush-1".into(),
    };

    let baseline = handles.flush(&req).unwrap();
    assert_eq!(baseline.status, RecoveryFlushStatus::Durable);
    assert_eq!(
        baseline.committed_revisions,
        std::slice::from_ref(&revision)
    );
    if notice {
        req.notice_deadline = Some(req.deadline.clone());
        let result = handles.flush(&req).unwrap();
        assert_eq!(result.status, RecoveryFlushStatus::Durable);
        assert_eq!(result.committed_revisions, [revision]);
        req.work_ids.push("missing".into());
        assert_eq!(
            handles.flush(&req).unwrap().status,
            RecoveryFlushStatus::Partial
        );
        req.work_ids.pop();
        req.notice_deadline.as_mut().unwrap().clock_evidence = ClockEvidence::Unconfirmed;
        assert_eq!(
            handles.flush(&req).unwrap().status,
            RecoveryFlushStatus::Partial
        );
        req.notice_deadline.as_mut().unwrap().clock_evidence = ClockEvidence::Verified;
        req.notice_deadline.as_mut().unwrap().remaining_ms = 0;
        assert_eq!(
            handles.flush(&req).unwrap().status,
            RecoveryFlushStatus::Pending
        );
    } else {
        for work in ["work:run-test/attempt_test", "attempt_test"] {
            req.work_ids = vec![work.into()];
            let result = handles.flush(&req).unwrap();
            assert_eq!(result.status, RecoveryFlushStatus::Durable, "{work}");
            assert_eq!(result.committed_revisions, std::slice::from_ref(&revision));
        }
        req.work_ids = vec!["work:run-test-2/attempt_test".into()];
        assert!(handles.flush(&req).is_err());
        req.work_ids = vec!["work:run-test/attempt_other".into()];
        assert!(
            !handles
                .flush(&req)
                .is_ok_and(|result| !result.committed_revisions.is_empty())
        );
    }
}
