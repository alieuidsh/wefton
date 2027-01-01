//! ACCEPTANCE: option A .
//!
//! After a runner crash or restart, recovery converges to exactly one visible
//! result per message through the production entry points: a staged reply is
//! committed once (or stays held with a reason), only unaddressed work is
//! requeued, an uncertain effect stays held, the task/report fence is never
//! lost, same-owner contention retries from a fresh snapshot, and an old
//! epoch gets one deduplicated `stale_epoch` rejection.
//!
//! Every test below enters through the production composed services and the
//! production [`RecoverySettlement`]; reverting only the production change in
//! `recovery_settlement.rs` / `recovery_journal.rs` turns each of them red.

#![cfg(target_os = "linux")]

use std::collections::BTreeMap;

use crate::harness::Prod;
use wefton_contracts::platform_recovery_records::{
    EffectEvidence, RecoveryDisposition, RecoveryFlushStatus,
};
use wefton_contracts::proto_envelope::Envelope;
use wefton_contracts::proto_vocab::{DeliveryState, MessagePriority, MessageType};
use wefton_feature_ports::messages::{MessageRecovery, ReplySettlement, reply_settlement_audit};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_messages::tasks_messages::recovery_journal::{
    DispatchIntent, RecoveryJournal, StagedReply, commit_dispatch_intent, finalize_staged_reply,
    record_effect, recovery_journal, stage_reply, staged_for_work,
};
use wefton_messages::tasks_messages::recovery_ops::{
    commit_staged_reply, replay_permitted, requeue_unaddressed,
};
use wefton_messages::tasks_messages::recovery_settlement::RecoverySettlement;
use wefton_state_ports::store::StoredRecord;

const PROJECT: &str = "project_1123456789abcdef0123456789abcdef";
const ALICE: &str = "agent_2123456789abcdef0123456789abcdef";
const BOB: &str = "agent_3123456789abcdef0123456789abcdef";

fn setup() -> Prod {
    let h = Prod::new();
    h.seed_project(PROJECT);
    h.seed_message_agents(PROJECT, ALICE, BOB);
    h
}

fn state_of(h: &Prod) -> std::sync::Arc<dyn wefton_state_ports::store::StatePorts> {
    h.state_inputs().state.clone()
}

fn pstore(h: &Prod) -> &dyn wefton_state_ports::store::StorePort {
    h.state_inputs()
        .state
        .project_store(PROJECT)
        .expect("production project store")
}

fn journal_of(h: &Prod) -> RecoveryJournal {
    recovery_journal(state_of(h))
        .scoped(PROJECT)
        .expect("production journal binds to the project")
}

fn settlement_of(h: &Prod) -> RecoverySettlement {
    h.production_settlement()
}

fn send_one(h: &Prod, key: &str) -> Envelope {
    h.send(&wefton_contracts::proto_envelope::EnvelopeInput {
        project_id: PROJECT.into(),
        from: ALICE.into(),
        to: BOB.into(),
        message_type: MessageType::Info,
        body: [("text".into(), JsonValue::String("hello production".into()))].into(),
        idempotency_key: key.into(),
        task_id: None,
        thread_id: None,
        correlation_id: None,
        priority: None,
        response_required: None,
        message_id: None,
        context_policy: None,
    })
    .expect("production send succeeds")
}

fn delivery_of(h: &Prod, message_id: &str) -> DeliveryState {
    let row = pstore(h)
        .get("messages", message_id)
        .expect("production message read")
        .expect("message row exists");
    wefton_messages::msg_send::message_from_record(&row)
        .expect("production message decodes")
        .delivery_state
}

fn settled_count(h: &Prod) -> usize {
    pstore(h)
        .list("settled-replies", &|_| true)
        .expect("production receipts read")
        .len()
}

fn stage_count(h: &Prod) -> usize {
    pstore(h)
        .list("reply-settlements", &|_| true)
        .expect("production stages read")
        .len()
}

fn unsettled_stages(h: &Prod) -> Vec<StoredRecord> {
    pstore(h)
        .list("reply-settlements", &|record| {
            !matches!(record.fields.get("settled"), Some(JsonValue::Bool(true)))
        })
        .expect("production stages read")
}

fn rejects(h: &Prod) -> Vec<StoredRecord> {
    pstore(h)
        .list("recovery-settlement-rejects", &|_| true)
        .expect("production rejects read")
}

fn staged_envelope(message_id: &str, text: &str) -> Envelope {
    Envelope {
        schema_version: "1".into(),
        message_id: message_id.into(),
        project_id: PROJECT.into(),
        from: format!("agent:{BOB}"),
        to: "human:reviewer".into(),
        message_type: MessageType::Answer,
        body: [("reply".into(), JsonValue::String(text.into()))].into(),
        idempotency_key: format!("idem-{message_id}"),
        task_id: None,
        thread_id: None,
        correlation_id: None,
        priority: MessagePriority::Normal,
        response_required: false,
        context_policy: None,
    }
}

fn staged_row(request_id: &str, run_id: &str, message_id: &str, text: &str) -> StagedReply {
    StagedReply {
        reply: staged_envelope(message_id, text),
        request_id: request_id.into(),
        run_id: run_id.into(),
        owner_epoch: 1,
        finalized: false,
    }
}

fn journal_stage(h: &Prod, request_id: &str, run_id: &str, message_id: &str, text: &str) {
    stage_reply(
        &journal_of(h),
        &staged_row(request_id, run_id, message_id, text),
    )
    .expect("journal staging succeeds");
}

fn intent(
    request_id: &str,
    run_id: &str,
    message_id: &str,
    effect: EffectEvidence,
) -> DispatchIntent {
    DispatchIntent {
        message_id: message_id.into(),
        request_id: request_id.into(),
        run_id: run_id.into(),
        turn_id: format!("turn-{request_id}"),
        attempt_id: format!("attempt-{request_id}"),
        owner_epoch: 1,
        revisions: Vec::new(),
        effect,
        requested: Default::default(),
    }
}

fn record_intent(
    h: &Prod,
    request_id: &str,
    run_id: &str,
    message_id: &str,
    effect: EffectEvidence,
) {
    let journal = journal_of(h);
    commit_dispatch_intent(
        &journal,
        &intent(request_id, run_id, message_id, EffectEvidence::NotSent),
    )
    .expect("intent commit succeeds");
    if effect != EffectEvidence::NotSent {
        record_effect(&journal, &format!("attempt-{request_id}"), effect)
            .expect("effect record succeeds");
    }
}

fn advance(h: &Prod, message_id: &str, to: DeliveryState, outcome: Option<&str>) {
    use wefton_feature_ports::messages::MessageService;
    MessageService::advance_delivery(
        h.handles().as_ref(),
        message_id,
        &format!("agent:{BOB}"),
        to,
        outcome,
    )
    .expect("production delivery advance succeeds");
}

fn production_stage(h: &Prod, message_id: &str, turn: &str, session: &str, text: &str) {
    let addressed = vec![message_id.to_string()];
    let audit = reply_settlement_audit(PROJECT, BOB, message_id, session, turn, &addressed)
        .expect("production audit builds");
    let settlement = ReplySettlement {
        project_id: PROJECT.into(),
        agent_id: BOB.into(),
        message_id: message_id.into(),
        turn_id: turn.into(),
        runtime_session_id: session.into(),
        reply: text.into(),
        early: false,
        addressed_message_ids: addressed,
        audit,
    };
    MessageRecovery::stage_reply(&settlement_of(h), &settlement)
        .expect("production stage succeeds");
}

fn reconcile_request(
    work: &[&str],
    owner_epoch: u64,
) -> wefton_contracts::platform_recovery_records::RecoveryReconcileRequest {
    use wefton_contracts::platform_records::{
        ClockEvidence, PlatformDeadline, PlatformScope, interface_revision, schema_version,
    };
    wefton_contracts::platform_recovery_records::RecoveryReconcileRequest {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: "n05-reconcile".into(),
        scope: PlatformScope {
            os: "linux".into(),
            user_identity: "test-user".into(),
            data_dir_identity: "test-data-dir".into(),
            project_id: None,
        },
        reason_code: "test".into(),
        recovery_id: "n05-recovery".into(),
        event_id: "event-test".into(),
        owner_epoch,
        work_ids: work.iter().map(|id| id.to_string()).collect(),
        checkpoint_revision: 0,
        stop_intent_revision: 0,
        deadline: PlatformDeadline {
            operation_id: "n05-reconcile".into(),
            phase: "reconcile".into(),
            remaining_ms: 2_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
        cancel_ref: "cancel-test".into(),
    }
}

fn reconcile(
    h: &Prod,
    work: &[&str],
    owner_epoch: u64,
) -> Vec<wefton_contracts::platform_recovery_records::RecoveryItem> {
    let request = reconcile_request(work, owner_epoch);
    MessageRecovery::reconcile_work(&settlement_of(h), &request).expect("reconcile succeeds")
}

fn reason_of(item: &wefton_contracts::platform_recovery_records::RecoveryItem) -> &str {
    item.reason_code.as_str()
}

fn assert_bilingual(error: &WeftonError, reason: &str) {
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(reason.into())),
        "stable reason code"
    );
    assert!(
        error.message.contains(" (") && error.message.ends_with(')'),
        "message carries EN + zh-TW, got: {}",
        error.message
    );
}

fn assert_en_zh(message: &str, english: &str, traditional: &str) {
    assert!(message.contains(english), "EN text present in: {message}");
    assert!(
        message.contains(traditional),
        "zh-TW text present in: {message}"
    );
}

// A. Fault before delivery intent: restart requeues nothing because the
// message never left QUEUED; it converges with exactly one queued row and no
// reply visible twice. Red on the base: the same entry refused with
// `tasks_messages_recovery_not_in_first_release`.
#[test]
fn n05_fault_before_intent_stays_queued_once() {
    let h = setup();
    let sent = send_one(&h, "n05-a-1");
    assert_eq!(delivery_of(&h, &sent.message_id), DeliveryState::Queued);

    let items = reconcile(&h, &[&sent.message_id], 1);
    assert_eq!(items.len(), 1, "one item per work id");
    assert_eq!(reason_of(&items[0]), "queued", "converged item");
    assert_eq!(
        items[0].disposition,
        Some(RecoveryDisposition::Resumed),
        "already queued work resumes"
    );

    assert_eq!(
        delivery_of(&h, &sent.message_id),
        DeliveryState::Queued,
        "no delivery change"
    );
    assert_eq!(settled_count(&h), 0, "no reply visible");
    assert_eq!(stage_count(&h), 0, "no stage rows");

    let again = reconcile(&h, &[&sent.message_id], 1);
    assert_eq!(reason_of(&again[0]), "queued", "replayed restart converges");
    assert_eq!(settled_count(&h), 0, "still no reply visible");
}

// B. Fault after delivery intent before commit: restart commits the staged
// production reply once; replaying the restart changes nothing. Red on the
// base: `settle_message` refused with
// `tasks_messages_recovery_not_in_first_release`, so no receipt ever existed.
#[test]
fn n05_fault_after_intent_commits_staged_once() {
    let h = setup();
    let sent = send_one(&h, "n05-b-1");
    advance(&h, &sent.message_id, DeliveryState::Routed, None);
    production_stage(&h, &sent.message_id, "turn-b", "sess-b", "reply bytes b");
    assert_eq!(unsettled_stages(&h).len(), 1, "one pending stage");

    let items = reconcile(&h, &[&sent.message_id], 1);
    assert_eq!(reason_of(&items[0]), "finalization:staged");
    assert_eq!(
        items[0].disposition,
        Some(RecoveryDisposition::Resumed),
        "committed work resumes"
    );
    assert_eq!(settled_count(&h), 1, "exactly one settlement receipt");
    assert!(
        unsettled_stages(&h).is_empty(),
        "no pending stage without its receipt"
    );

    let again = reconcile(&h, &[&sent.message_id], 1);
    assert_eq!(reason_of(&again[0]), "finalization:staged");
    assert_eq!(settled_count(&h), 1, "replay changes nothing");
}

#[test]
fn reconcile_keeps_corrupt_stages_and_settles_the_intact_neighbor_once() {
    let h = setup();
    let bad = send_one(&h, "damaged-production").message_id;
    let lost = send_one(&h, "damaged-journal").message_id;
    let empty = send_one(&h, "damaged-body").message_id;
    let good = send_one(&h, "intact").message_id;
    for message in [&bad, &lost, &empty, &good] {
        advance(&h, message, DeliveryState::Routed, None);
    }
    production_stage(&h, &bad, "bad", "session", "broken");
    journal_stage(&h, "lost", "run-lost", &lost, "unreadable");
    journal_stage(&h, "empty", "run-empty", &empty, " ");
    for (collection, id) in [
        ("reply-settlements", unsettled_stages(&h).pop().unwrap().id),
        ("tasks_messages_recovery", "staged:lost".into()),
    ] {
        pstore(&h)
            .update(collection, &id, None, &mut |row| {
                row.fields.remove("message_id");
                Ok(Some(row.clone()))
            })
            .unwrap();
    }
    production_stage(&h, &good, "good", "session", "intact");
    for _ in 0..2 {
        let items = reconcile(&h, &[&bad, &lost, &empty, &good], 1);
        assert_eq!(items.len(), 4);
        for item in &items[..3] {
            assert_eq!(reason_of(item), "recovery_evidence_missing");
            assert!(item.disposition.is_none());
        }
        assert_eq!(reason_of(&items[3]), "finalization:staged");
        assert_eq!(settled_count(&h), 1);
        assert_eq!(delivery_of(&h, &bad), DeliveryState::Routed);
        assert_eq!(delivery_of(&h, &lost), DeliveryState::Routed);
    }
}

#[test]
fn unreadable_route_stays_pending_without_blocking_the_next_message() {
    let h = setup();
    let bad = send_one(&h, "route-bad").message_id;
    let good = send_one(&h, "route-good").message_id;
    for message in [&bad, &good] {
        advance(&h, message, DeliveryState::Routed, None);
    }
    production_stage(&h, &bad, "bad", "session", "broken");
    let stage = unsettled_stages(&h).pop().unwrap();
    pstore(&h)
        .update(
            "reply-settlements",
            &stage.id,
            Some(stage.version),
            &mut |row| {
                row.fields.remove("reply");
                Ok(Some(row.clone()))
            },
        )
        .unwrap();
    production_stage(&h, &good, "good", "session", "intact");
    let host = wefton_process::native_runner_host(None).unwrap();
    for _ in 0..2 {
        assert!(
            wefton_agents::runner_svc::recover_routed_messages(
                state_of(&h),
                std::sync::Arc::new(wefton_process::clock::NativeClock),
                &host,
                PROJECT,
                None,
                false,
            )
            .unwrap()
        );
        assert_eq!(delivery_of(&h, &bad), DeliveryState::Routed);
        assert_eq!(delivery_of(&h, &good), DeliveryState::Acknowledged);
        assert_eq!(settled_count(&h), 1);
    }
}

// C. Fault after commit before settle/requeue: commit lands the receipt, and
// the restart neither requeues the addressed message nor writes a second
// receipt. Red on the base: `commit_staged_reply` refused, so the restart
// could neither commit nor converge.
#[test]
fn n05_fault_after_commit_neither_requeues_nor_duplicates() {
    let h = setup();
    let sent = send_one(&h, "n05-c-1");
    journal_stage(&h, "req-c", "run-c", &sent.message_id, "reply bytes c");

    commit_staged_reply(
        &settlement_of(&h),
        &staged_row("req-c", "run-c", &sent.message_id, "reply bytes c"),
    )
    .expect("direct commit succeeds");
    assert_eq!(settled_count(&h), 1, "one receipt from the commit");
    assert_eq!(
        delivery_of(&h, &sent.message_id),
        DeliveryState::Queued,
        "commit does not move the message itself"
    );

    let items = reconcile(&h, &[&sent.message_id], 1);
    assert_eq!(reason_of(&items[0]), "finalization:staged");
    assert_eq!(settled_count(&h), 1, "no second receipt");
    assert_eq!(
        delivery_of(&h, &sent.message_id),
        DeliveryState::Queued,
        "addressed message is never requeued"
    );

    MessageRecovery::settle_message(&settlement_of(&h), &sent.message_id)
        .expect("settle after commit is idempotent");
    assert_eq!(
        settled_count(&h),
        1,
        "settle after commit writes nothing new"
    );
}

// D. Uncertain effect with no remote idempotency evidence: the injected
// message stays held with a reason code; nothing is replayed and nothing
// panics. Red on the base: `replay_permitted` was a `todo!()` panic and
// every entry refused.
#[test]
fn n05_uncertain_effect_stays_held() {
    let h = setup();
    let sent = send_one(&h, "n05-d-1");
    advance(&h, &sent.message_id, DeliveryState::Routed, None);
    advance(&h, &sent.message_id, DeliveryState::Injected, None);
    record_intent(
        &h,
        "req-d",
        "run-d",
        &sent.message_id,
        EffectEvidence::Unknown,
    );

    assert!(!replay_permitted(EffectEvidence::Unknown, false));
    assert!(!replay_permitted(EffectEvidence::Unknown, true));

    let items = reconcile(&h, &[&sent.message_id], 1);
    assert_eq!(reason_of(&items[0]), "held:uncertain_effect");
    assert_eq!(
        items[0].disposition, None,
        "held items carry no disposition"
    );
    assert_eq!(
        items[0].human_action_key.as_deref(),
        Some("recovery.human.reconcile"),
        "held items name the human remedy"
    );
    assert_eq!(
        delivery_of(&h, &sent.message_id),
        DeliveryState::Injected,
        "held message is untouched"
    );
    assert_eq!(settled_count(&h), 0, "nothing committed blindly");

    let again = reconcile(&h, &[&sent.message_id], 1);
    assert_eq!(reason_of(&again[0]), "held:uncertain_effect");
    assert_eq!(
        delivery_of(&h, &sent.message_id),
        DeliveryState::Injected,
        "replay still touches nothing"
    );
}

// D (companion): the full replay-permission table. Replay is permitted only
// for effects that provably never ran, or that the remote side deduplicates.
#[test]
fn n05_replay_permission_table() {
    assert!(replay_permitted(EffectEvidence::NotSent, false));
    assert!(replay_permitted(EffectEvidence::NotSent, true));
    assert!(!replay_permitted(EffectEvidence::Accepted, false));
    assert!(replay_permitted(EffectEvidence::Accepted, true));
    assert!(!replay_permitted(EffectEvidence::Unknown, false));
    assert!(!replay_permitted(EffectEvidence::Unknown, true));
    assert!(!replay_permitted(EffectEvidence::Settled, false));
    assert!(!replay_permitted(EffectEvidence::Settled, true));
}

// D/E (companion): the permission table through the production entry. A
// routed message whose intent never ran is requeued; an accepted intent stays
// held unless cited remote idempotency evidence exists (a local key alone is
// never proof the remote exercised it), and an unknown or settled intent
// stays held.
#[test]
fn n05_replay_table_through_reconcile() {
    let h = setup();
    let cases: &[(&str, EffectEvidence, bool, &str)] = &[
        ("n05-t-notsent", EffectEvidence::NotSent, true, "requeued"),
        (
            "n05-t-idem",
            EffectEvidence::Accepted,
            true,
            "held:uncertain_effect",
        ),
        (
            "n05-t-noidem",
            EffectEvidence::Accepted,
            false,
            "held:uncertain_effect",
        ),
        (
            "n05-t-unknown",
            EffectEvidence::Unknown,
            true,
            "held:uncertain_effect",
        ),
        (
            "n05-t-settled",
            EffectEvidence::Settled,
            true,
            "held:uncertain_effect",
        ),
    ];
    for (key, effect, with_key, expected) in cases {
        let sent = send_one(&h, key);
        if !with_key {
            // Strip the idempotency key the send wrote, so no remote
            // deduplication evidence exists for this attempt.
            let store = pstore(&h);
            let row = store
                .get("messages", &sent.message_id)
                .expect("message read")
                .expect("message row");
            let mut fields = row.fields.clone();
            fields.insert("idempotency_key".into(), JsonValue::String(String::new()));
            let mut updated = row.clone();
            updated.fields = fields;
            store
                .commit_audited_at_head(
                    &[wefton_state_ports::store::AuditedChange::Replace {
                        collection: "messages".into(),
                        record: updated,
                    }],
                    &[audit_obligation(&sent.message_id)],
                )
                .expect("key strip commits");
        }
        advance(&h, &sent.message_id, DeliveryState::Routed, None);
        record_intent(&h, key, key, &sent.message_id, effect.clone());
        let items = reconcile(&h, &[&sent.message_id], 1);
        assert_eq!(
            reason_of(&items[0]),
            *expected,
            "permission for {key} with effect {effect:?}"
        );
    }
}

// The production trait entry wires the recovery implementation: calling
// `MessageRecovery::reconcile_work` reconciles instead of refusing with
// `Unsupported`. Red before the wiring: the default trait body refuses.
#[test]
fn n05_reconcile_through_production_trait_entry() {
    let h = setup();
    let request = reconcile_request(&["work-missing"], 1);
    let items = MessageRecovery::reconcile_work(&settlement_of(&h), &request)
        .expect("trait entry reconciles");
    assert_eq!(items.len(), 1, "one item per work id");
    assert_eq!(reason_of(&items[0]), "unknown_work");
    assert_eq!(
        items[0].disposition, None,
        "held items carry no disposition"
    );
}

// An accepted intent with a local key but no cited remote idempotency
// evidence stays held: the key alone never proves the remote exercised
// deduplication, so the effect is never replayed blindly. Red before the
// fix: the key counted as proof and the message was requeued.
#[test]
fn n05_accepted_with_key_but_no_remote_proof_stays_held() {
    let h = setup();
    let sent = send_one(&h, "n05-k-1");
    advance(&h, &sent.message_id, DeliveryState::Routed, None);
    record_intent(
        &h,
        "req-k",
        "run-k",
        &sent.message_id,
        EffectEvidence::Accepted,
    );

    let items = reconcile(&h, &[&sent.message_id], 1);
    assert_eq!(reason_of(&items[0]), "held:uncertain_effect");
    assert_eq!(
        items[0].disposition, None,
        "held items carry no disposition"
    );
    assert_eq!(
        items[0].human_action_key.as_deref(),
        Some("recovery.human.reconcile"),
        "held items name the human remedy"
    );
    assert_eq!(
        delivery_of(&h, &sent.message_id),
        DeliveryState::Routed,
        "held message is untouched"
    );
    assert_eq!(settled_count(&h), 0, "nothing committed blindly");

    let again = reconcile(&h, &[&sent.message_id], 1);
    assert_eq!(reason_of(&again[0]), "held:uncertain_effect");
    assert_eq!(
        delivery_of(&h, &sent.message_id),
        DeliveryState::Routed,
        "replay still touches nothing"
    );
}

// E. Whole-store enumeration after abort + retry: every message has exactly
// one settlement or one queued row, and no stale pending stage survives
// without its receipt. Red on the base: every entry refused, so nothing
// converged and the enumeration could not even run.
#[test]
fn n05_enumeration_after_abort_and_retry() {
    let h = setup();
    // m1: never left QUEUED.
    let m1 = send_one(&h, "n05-e-1");
    // m2: routed, then the runner died before any runtime saw it.
    let m2 = send_one(&h, "n05-e-2");
    advance(&h, &m2.message_id, DeliveryState::Routed, None);
    record_intent(
        &h,
        "req-e2",
        "run-e2",
        &m2.message_id,
        EffectEvidence::NotSent,
    );
    // m3: injected with an uncertain effect and no staged reply.
    let m3 = send_one(&h, "n05-e-3");
    advance(&h, &m3.message_id, DeliveryState::Routed, None);
    advance(&h, &m3.message_id, DeliveryState::Injected, None);
    record_intent(
        &h,
        "req-e3",
        "run-e3",
        &m3.message_id,
        EffectEvidence::Unknown,
    );
    // m4: reply staged before the crash. One turn stages through one path;
    // the production stage path is covered by the B test, so this seeds the
    // journal row.
    let m4 = send_one(&h, "n05-e-4");
    advance(&h, &m4.message_id, DeliveryState::Routed, None);
    journal_stage(&h, "req-e4", "run-e4", &m4.message_id, "reply bytes e4");

    let ids = [
        &m1.message_id,
        &m2.message_id,
        &m3.message_id,
        &m4.message_id,
    ];
    let refs: Vec<&str> = ids.iter().map(|id| id.as_str()).collect();
    let first = reconcile(&h, &refs, 1);
    assert_eq!(first.len(), 4, "one item per work id");
    let reasons: Vec<&str> = first.iter().map(reason_of).collect();
    assert_eq!(
        reasons,
        vec![
            "queued",
            "requeued",
            "held:uncertain_effect",
            "finalization:staged"
        ],
        "abort classification"
    );

    // Retry: the store must not change. The requeued message now reads as
    // queued, which is the same converged state under its new reason.
    let second = reconcile(&h, &refs, 1);
    let again: Vec<&str> = second.iter().map(reason_of).collect();
    assert_eq!(
        again,
        vec![
            "queued",
            "queued",
            "held:uncertain_effect",
            "finalization:staged"
        ],
        "retry converges on the same store state"
    );

    // Whole-store enumeration: each message has exactly one settlement or
    // one queued row, and every pending stage has its hold.
    assert_eq!(settled_count(&h), 1, "exactly one receipt in the store");
    assert!(
        unsettled_stages(&h).is_empty(),
        "no pending stage without its receipt"
    );
    for staged in staged_for_work(&journal_of(&h), &m4.message_id).expect("staged read") {
        assert!(staged.finalized, "committed journal row is finalized");
    }
    assert_eq!(delivery_of(&h, &m1.message_id), DeliveryState::Queued);
    assert_eq!(
        delivery_of(&h, &m2.message_id),
        DeliveryState::Queued,
        "routed work returns to QUEUED exactly once"
    );
    assert_eq!(
        delivery_of(&h, &m3.message_id),
        DeliveryState::Injected,
        "uncertain work stays exactly where it was"
    );
    let held: Vec<_> = second
        .iter()
        .filter(|item| item.disposition.is_none())
        .collect();
    assert_eq!(held.len(), 1, "exactly one held item");
    assert_eq!(reason_of(held[0]), "held:uncertain_effect");
}

// F. Stale epoch: an old owner stops, records one deduplicated `stale_epoch`
// audit, and commits nothing; the current owner proceeds. Red on the base:
// the fence check refused with `tasks_messages_recovery_not_in_first_release`.
#[test]
fn n05_stale_epoch_records_one_rejection() {
    let h = setup();
    let sent = send_one(&h, "n05-f-1");
    advance(&h, &sent.message_id, DeliveryState::Routed, None);
    journal_stage(&h, "req-f", "run-f", &sent.message_id, "reply bytes f");

    // A successor claimed the run at epoch 2.
    pstore(&h)
        .insert(
            "recovery_work_scope",
            &wefton_state_ports::store::InsertRecord {
                id: format!("{PROJECT}/{BOB}/run-f"),
                fields: [(
                    "ownerEpoch".into(),
                    JsonValue::Number(JsonNumber::Unsigned(2)),
                )]
                .into(),
            },
        )
        .expect("scope seed succeeds");

    let stale = reconcile(&h, &[&sent.message_id], 1);
    assert_eq!(reason_of(&stale[0]), "stale_epoch", "old owner stops");
    assert_eq!(
        stale[0].disposition, None,
        "stale items carry no disposition"
    );
    assert_eq!(
        stale[0].human_action_key.as_deref(),
        Some("recovery.human.retry"),
        "stale items name the retry remedy"
    );
    assert_eq!(rejects(&h).len(), 1, "one deduplicated rejection");
    assert_eq!(settled_count(&h), 0, "old owner commits nothing");
    assert_eq!(
        delivery_of(&h, &sent.message_id),
        DeliveryState::Routed,
        "old owner moves nothing"
    );

    // A replayed restart records nothing new.
    let replay = reconcile(&h, &[&sent.message_id], 1);
    assert_eq!(reason_of(&replay[0]), "stale_epoch");
    assert_eq!(rejects(&h).len(), 1, "replay adds no second rejection");

    // The current owner proceeds and commits exactly once.
    let current = reconcile(&h, &[&sent.message_id], 2);
    assert_eq!(reason_of(&current[0]), "finalization:staged");
    assert_eq!(settled_count(&h), 1, "current owner commits once");
    assert_eq!(rejects(&h).len(), 1, "success adds no rejection");
}

// The message's claim binds the run that owns the stage. The runtime
// session in the stage can differ from the run.
#[test]
fn n05_stale_epoch_stops_production_stage_without_journal() {
    use wefton_contracts::platform_records::{interface_revision, schema_version};
    use wefton_contracts::platform_tree_records::{WorkClaimStatus, WorkIdentity};
    use wefton_sessions::sessions::recovery_identity::claim_work;

    let h = setup();
    let sent = send_one(&h, "n05-f-2");
    advance(&h, &sent.message_id, DeliveryState::Routed, None);
    let mut scope = reconcile_request(&[&sent.message_id], 1).scope;
    scope.project_id = Some(PROJECT.into());
    let work = WorkIdentity {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: "turn-f2".into(),
        scope,
        reason_code: "claimed".into(),
        project_id: PROJECT.into(),
        agent_id: BOB.into(),
        run_id: "run-f2".into(),
        session_id: "session-f2".into(),
        turn_id: Some("turn-f2".into()),
        attempt_id: "attempt-f2".into(),
        request_message_ids: vec![sent.message_id.clone()],
        task_ids: Vec::new(),
        runtime_id: "runtime".into(),
        mode: "read".into(),
        context_identity_ref: "context".into(),
        owner_epoch: 1,
        checkpoint_ref: None,
        stop_intent_revision: 0,
        predecessor_attempt_id: None,
    };
    assert_eq!(
        claim_work(&work, pstore(&h)).unwrap().status,
        WorkClaimStatus::Claimed
    );
    production_stage(
        &h,
        &sent.message_id,
        "turn-f2",
        "session-f2",
        "reply bytes f2",
    );

    // The staged reply survived the owner's epoch advancing.
    pstore(&h)
        .update(
            "recovery_work_scope",
            &format!("{PROJECT}/{BOB}/run-f2"),
            None,
            &mut |record| {
                record.fields.insert(
                    "ownerEpoch".into(),
                    JsonValue::Number(JsonNumber::Unsigned(2)),
                );
                Ok(Some(record.clone()))
            },
        )
        .expect("scope epoch advances");

    let stale = reconcile(&h, &[&sent.message_id], 1);
    assert_eq!(reason_of(&stale[0]), "stale_epoch", "old owner stops");
    assert_eq!(
        stale[0].disposition, None,
        "stale items carry no disposition"
    );
    assert_eq!(rejects(&h).len(), 1, "one deduplicated rejection");
    assert_eq!(settled_count(&h), 0, "old owner settles nothing");
    assert_eq!(
        delivery_of(&h, &sent.message_id),
        DeliveryState::Routed,
        "old owner moves nothing"
    );
    assert_eq!(
        unsettled_stages(&h).len(),
        1,
        "the guarded stage is left pending"
    );

    // A replayed restart records nothing new.
    let replay = reconcile(&h, &[&sent.message_id], 1);
    assert_eq!(reason_of(&replay[0]), "stale_epoch");
    assert_eq!(rejects(&h).len(), 1, "replay adds no second rejection");

    // The current owner settles the guarded stage exactly once.
    let current = reconcile(&h, &[&sent.message_id], 2);
    assert_eq!(reason_of(&current[0]), "finalization:staged");
    assert_eq!(settled_count(&h), 1, "current owner settles once");
    assert!(
        unsettled_stages(&h).is_empty(),
        "guarded stage finally settled"
    );
}

// The journal flush entry now returns real durability results instead of
// refusing. Red on the base: `flush_journal` refused with
// `tasks_messages_recovery_not_in_first_release`.
#[test]
fn n05_flush_journal_reports_real_durability() {
    let h = setup();
    let request = flush_request(&["work-missing"]);
    let pending =
        MessageRecovery::flush_journal(&settlement_of(&h), &request).expect("flush succeeds");
    assert_eq!(pending.status, RecoveryFlushStatus::Pending);
    assert_eq!(
        pending.pending_operation_ids,
        vec!["work-missing".to_string()]
    );

    let sent = send_one(&h, "n05-fl-1");
    journal_stage(&h, "req-fl", "run-fl", &sent.message_id, "reply bytes fl");
    let request = flush_request(&[&sent.message_id]);
    let durable =
        MessageRecovery::flush_journal(&settlement_of(&h), &request).expect("flush succeeds");
    assert_eq!(durable.status, RecoveryFlushStatus::Durable);
    assert!(
        !durable.committed_revisions.is_empty(),
        "flush names the committed journal revisions"
    );
    assert!(
        durable.pending_operation_ids.is_empty(),
        "nothing pending for staged work"
    );
}

fn flush_request(
    work: &[&str],
) -> wefton_contracts::platform_recovery_records::RecoveryFlushRequest {
    use wefton_contracts::platform_records::{
        ClockEvidence, PlatformDeadline, PlatformScope, interface_revision, schema_version,
    };
    wefton_contracts::platform_recovery_records::RecoveryFlushRequest {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: "n05-flush".into(),
        scope: PlatformScope {
            os: "linux".into(),
            user_identity: "test-user".into(),
            data_dir_identity: "test-data-dir".into(),
            project_id: None,
        },
        reason_code: "test".into(),
        event_id: "event-test".into(),
        owner_epoch: 1,
        work_ids: work.iter().map(|id| id.to_string()).collect(),
        stop_intent_revision: 0,
        notice_deadline: None,
        deadline: PlatformDeadline {
            operation_id: "n05-flush".into(),
            phase: "flush".into(),
            remaining_ms: 2_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
        cancel_ref: "cancel-test".into(),
    }
}

fn audit_obligation(message_id: &str) -> wefton_state_ports::store::AuditObligation {
    let key = format!(
        "audit.obligation/{}",
        format!("test-strip:{message_id}")
            .as_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    let event = wefton_state_ports::audit::sanitize_audit_event(
        "human:reviewer",
        "test.strip_key",
        &JsonValue::String(format!("project:{PROJECT}")),
        &JsonValue::Null,
        &JsonValue::Object([("outboxKey".into(), JsonValue::String(key.clone()))].into()),
        &wefton_foundation::redact::held_value_registry(),
    )
    .expect("test audit builds");
    wefton_state_ports::store::AuditObligation {
        key,
        after_seq: 0,
        event,
    }
}

// `settle_message` converges one task through the production entry: staged
// work commits, receipts are left alone, unaddressed messages return to
// QUEUED, and uncertain work stays held with a bilingual reason. Red on the
// base: every call refused with
// `tasks_messages_recovery_not_in_first_release`.
#[test]
fn n05_settle_message_converges_one_task() {
    let h = setup();
    let sent = send_one(&h, "n05-s-1");
    advance(&h, &sent.message_id, DeliveryState::Routed, None);
    production_stage(&h, &sent.message_id, "turn-s", "sess-s", "reply bytes s");

    MessageRecovery::settle_message(&settlement_of(&h), &sent.message_id)
        .expect("settle commits the staged reply");
    assert_eq!(settled_count(&h), 1, "exactly one receipt");

    MessageRecovery::settle_message(&settlement_of(&h), &sent.message_id)
        .expect("settle after settle is idempotent");
    assert_eq!(settled_count(&h), 1, "no second receipt");
}

#[test]
fn n05_settle_message_requeues_unaddressed_routed() {
    let h = setup();
    let sent = send_one(&h, "n05-s-2");
    advance(&h, &sent.message_id, DeliveryState::Routed, None);

    MessageRecovery::settle_message(&settlement_of(&h), &sent.message_id)
        .expect("settle requeues unaddressed routed work");
    assert_eq!(
        delivery_of(&h, &sent.message_id),
        DeliveryState::Queued,
        "routed work returns to QUEUED"
    );
    assert_eq!(settled_count(&h), 0, "requeue writes no receipt");
}

#[test]
fn n05_settle_message_holds_uncertain_injected() {
    let h = setup();
    let sent = send_one(&h, "n05-s-3");
    advance(&h, &sent.message_id, DeliveryState::Routed, None);
    advance(&h, &sent.message_id, DeliveryState::Injected, None);

    let error = MessageRecovery::settle_message(&settlement_of(&h), &sent.message_id)
        .expect_err("uncertain injected work stays held");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_bilingual(&error, "message_held_uncertain_effect");
    assert_en_zh(&error.message, "stays held", "維持保留");
    assert_eq!(
        delivery_of(&h, &sent.message_id),
        DeliveryState::Injected,
        "held work is untouched"
    );
}

#[test]
fn n05_settle_message_unknown_task_is_not_found() {
    let h = setup();
    let error = MessageRecovery::settle_message(&settlement_of(&h), "task-missing")
        .expect_err("unknown task fails closed");
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_bilingual(&error, "task_message_not_found");
    assert_en_zh(&error.message, "not found", "找不到");
}

// `commit_staged_reply` fails closed when the staged envelope carries no
// reply bytes: recovery never invents content.
#[test]
fn n05_commit_without_reply_text_fails_closed() {
    let h = setup();
    let sent = send_one(&h, "n05-x-1");
    let mut envelope = staged_envelope(&sent.message_id, "bytes");
    envelope.body = BTreeMap::new();
    let staged = StagedReply {
        reply: envelope,
        request_id: "req-x".into(),
        run_id: "run-x".into(),
        owner_epoch: 1,
        finalized: false,
    };
    let error = commit_staged_reply(&settlement_of(&h), &staged)
        .expect_err("content-free commit fails closed");
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
    assert_bilingual(&error, "staged_reply_text_missing");
    assert_en_zh(&error.message, "unreadable", "無法讀取");
    assert_eq!(settled_count(&h), 0, "failed commit writes nothing");
}

// `requeue_unaddressed` guards its boundary: empty ids and actors fail
// closed, strangers are forbidden, addressed work conflicts, and the actor
// rule is bilingual.
#[test]
fn n05_requeue_guards_its_boundary() {
    let h = setup();
    let sent = send_one(&h, "n05-q-1");

    let error = requeue_unaddressed(&settlement_of(&h), "", "run-q", "human:reviewer")
        .expect_err("empty id fails closed");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_bilingual(&error, "message_id_required");

    let error = requeue_unaddressed(&settlement_of(&h), &sent.message_id, "run-q", "")
        .expect_err("empty actor fails closed");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_bilingual(&error, "actor_required");

    let error = requeue_unaddressed(
        &settlement_of(&h),
        &sent.message_id,
        "run-q",
        "agent:stranger",
    )
    .expect_err("stranger actor is forbidden");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_bilingual(&error, "requeue_actor_forbidden");
    assert_en_zh(&error.message, "recovery", "復原");
}

#[test]
fn n05_requeue_moves_routed_and_injected_once() {
    let h = setup();
    let routed = send_one(&h, "n05-q-2");
    advance(&h, &routed.message_id, DeliveryState::Routed, None);
    let record = requeue_unaddressed(
        &settlement_of(&h),
        &routed.message_id,
        "run-q-2",
        "human:reviewer",
    )
    .expect("routed requeues");
    assert_eq!(record.delivery_state, DeliveryState::Queued);
    let again = requeue_unaddressed(
        &settlement_of(&h),
        &routed.message_id,
        "run-q-2",
        "human:reviewer",
    )
    .expect("requeued requeue is a no-op");
    assert_eq!(again.delivery_state, DeliveryState::Queued);

    let injected = send_one(&h, "n05-q-3");
    advance(&h, &injected.message_id, DeliveryState::Routed, None);
    advance(&h, &injected.message_id, DeliveryState::Injected, None);
    let record = requeue_unaddressed(
        &settlement_of(&h),
        &injected.message_id,
        "run-q-3",
        &format!("agent:{ALICE}"),
    )
    .expect("sender requeues injected");
    assert_eq!(record.delivery_state, DeliveryState::Queued);
}

#[test]
fn n05_interrupted_injected_turn_waits_once_for_retry() {
    use wefton_messages::tasks_messages::recovery_ops::{
        InterruptedMessage, recover_interrupted_message,
    };
    let h = setup();
    let id = send_one(&h, "n05-injected-crash").message_id;
    advance(&h, &id, DeliveryState::Routed, None);
    advance(&h, &id, DeliveryState::Injected, None);
    let recover = || {
        recover_interrupted_message(&settlement_of(&h), &id, "run-injected", "human:reviewer")
            .unwrap()
    };
    assert_eq!(recover(), InterruptedMessage::Requeued);
    let request = || {
        wefton_feature_ports::request::load(pstore(&h), &id)
            .unwrap()
            .unwrap()
    };
    let waited = request();
    assert_eq!(waited.state, wefton_contracts::request::State::Waits);
    assert_eq!(waited.tries, 1);
    assert_eq!(waited.starts.len(), 1);
    assert_eq!(recover(), InterruptedMessage::Untouched);
    assert_eq!(request(), waited);
}

// A requeue that commits is reported once behind the store port for the
// composition exit; a no-op requeue (already QUEUED) reports nothing.
#[test]
fn n05_requeue_notes_the_project_only_on_commit() {
    let h = setup();
    let routed = send_one(&h, "n05-q-note");
    advance(&h, &routed.message_id, DeliveryState::Routed, None);
    let queue = std::sync::Arc::new(wefton_feature_ports::compose::QueueRecorder::default());
    let note_queue = queue.clone();
    state_of(&h).set_wake_note(Some(std::sync::Arc::new(move |project: &str| {
        note_queue.note_queued_work(project);
    })));
    let settlement = settlement_of(&h);
    let record = requeue_unaddressed(
        &settlement,
        &routed.message_id,
        "run-q-note",
        "human:reviewer",
    )
    .expect("routed requeues");
    assert_eq!(record.delivery_state, DeliveryState::Queued);
    assert_eq!(
        queue.take_queued_projects(),
        vec![PROJECT.to_string()],
        "a committed requeue notes the project"
    );
    requeue_unaddressed(
        &settlement,
        &routed.message_id,
        "run-q-note",
        "human:reviewer",
    )
    .expect("requeued requeue is a no-op");
    assert!(
        queue.take_queued_projects().is_empty(),
        "a no-op requeue notes nothing"
    );
}

#[test]
fn malformed_dispatch_commit_wakes_the_project() {
    let h = setup();
    let queue = std::sync::Arc::new(wefton_feature_ports::compose::QueueRecorder::default());
    let noted = queue.clone();
    state_of(&h).set_wake_note(Some(std::sync::Arc::new(move |project: &str| {
        noted.note_queued_work(project);
    })));
    pstore(&h)
        .insert(
            "stall-dispatches",
            &wefton_state_ports::store::InsertRecord {
                id: "malformed-dispatch".into(),
                fields: BTreeMap::from([("payload".into(), JsonValue::String("{".into()))]),
            },
        )
        .expect("commit dispatch");
    assert_eq!(queue.take_queued_projects(), vec![PROJECT.to_string()]);
    pstore(&h)
        .update("stall-dispatches", "malformed-dispatch", None, &mut |row| {
            row.fields.insert(
                "payload".into(),
                JsonValue::String("{\"dispatch\":{\"phase\":\"queued\"}}".into()),
            );
            Ok(Some(row.clone()))
        })
        .expect("repair dispatch");
    assert_eq!(queue.take_queued_projects(), vec![PROJECT.to_string()]);
    pstore(&h)
        .update("stall-dispatches", "malformed-dispatch", None, &mut |row| {
            Ok(Some(row.clone()))
        })
        .expect("rewrite queued dispatch");
    assert!(queue.take_queued_projects().is_empty());
}

#[test]
fn n05_requeue_refuses_addressed_work() {
    let h = setup();
    let sent = send_one(&h, "n05-q-4");
    journal_stage(&h, "req-q-4", "run-q-4", &sent.message_id, "reply bytes q4");

    let error = requeue_unaddressed(
        &settlement_of(&h),
        &sent.message_id,
        "run-q-4",
        "human:reviewer",
    )
    .expect_err("staged work is addressed");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_bilingual(&error, "message_has_staged_reply");

    commit_staged_reply(
        &settlement_of(&h),
        &staged_row("req-q-4", "run-q-4", &sent.message_id, "reply bytes q4"),
    )
    .expect("commit succeeds");
    let error = requeue_unaddressed(
        &settlement_of(&h),
        &sent.message_id,
        "run-q-4",
        "human:reviewer",
    )
    .expect_err("settled work is addressed");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_bilingual(&error, "message_already_addressed");
}

// Finalizing twice is harmless, and re-staging identical bytes after the
// finalize is an idempotent replay; different bytes conflict.
#[test]
fn n05_journal_finalize_and_restage_are_idempotent() {
    let h = setup();
    let sent = send_one(&h, "n05-j-1");
    journal_stage(&h, "req-j", "run-j", &sent.message_id, "reply bytes j");

    let journal = journal_of(&h);
    let first = finalize_staged_reply(&journal, "req-j").expect("finalize succeeds");
    let second = finalize_staged_reply(&journal, "req-j").expect("finalize replays");
    assert_eq!(first.revision, second.revision, "same revision");

    stage_reply(
        &journal,
        &staged_row("req-j", "run-j", &sent.message_id, "reply bytes j"),
    )
    .expect("identical re-stage replays");
    let changed = staged_row("req-j", "run-j", &sent.message_id, "different bytes");
    let error = stage_reply(&journal, &changed).expect_err("changed re-stage conflicts");
    assert_eq!(error.code, ErrorCode::Conflict);
}

// Unknown work stays held with a reason instead of failing the whole batch.
#[test]
fn n05_unknown_work_stays_held() {
    let h = setup();
    let items = reconcile(&h, &["work-missing"], 1);
    assert_eq!(reason_of(&items[0]), "unknown_work");
    assert_eq!(items[0].disposition, None);
}

// FAILED work returns to QUEUED through the same audited path, and terminal
// work is never revived.
#[test]
fn n05_failed_requeues_terminal_conflicts() {
    let h = setup();
    let failed = send_one(&h, "n05-t-1");
    advance(&h, &failed.message_id, DeliveryState::Routed, None);
    advance(&h, &failed.message_id, DeliveryState::Injected, None);
    advance(&h, &failed.message_id, DeliveryState::Failed, Some("boom"));
    let record = requeue_unaddressed(
        &settlement_of(&h),
        &failed.message_id,
        "run-t-1",
        &format!("agent:{ALICE}"),
    )
    .expect("failed requeues");
    assert_eq!(record.delivery_state, DeliveryState::Queued);

    let done = send_one(&h, "n05-t-2");
    advance(&h, &done.message_id, DeliveryState::Routed, None);
    advance(&h, &done.message_id, DeliveryState::Injected, None);
    advance(
        &h,
        &done.message_id,
        DeliveryState::Acknowledged,
        Some("done"),
    );
    let error = requeue_unaddressed(
        &settlement_of(&h),
        &done.message_id,
        "run-t-2",
        "human:reviewer",
    )
    .expect_err("acknowledged work never requeues");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_bilingual(&error, "message_already_addressed");
}
