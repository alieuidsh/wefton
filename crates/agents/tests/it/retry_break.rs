//! A restarted turn never starts from nothing.
//!
//! Each test below drives the production recovery entry
//! (`settle_stopped_turn`, the same function the live daemon calls after a
//! crash) with a seeded store. Red here means the rule fails.
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::{StorePort as _, StoredRecord};

#[allow(dead_code)]
#[path = "common/runner_svc_fakes.rs"]
mod runner_svc_fakes;
use runner_svc_fakes::{MemState, MemStore, TestClock};
use wefton_feature_ports::messages::{MessageRecovery, ReplySettlement, reply_settlement_audit};
use wefton_messages::tasks_messages::recovery_journal::{
    StagedReply, recovery_journal, stage_reply,
};
use wefton_messages::tasks_messages::recovery_ops::InterruptedMessage;
use wefton_messages::tasks_messages::recovery_settlement::production_settlement;

const MESSAGE: &str = "msg_break";
const AGENT: &str = "agent_break";

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn seed(store: &MemStore, collection: &str, id: &str, pairs: Vec<(&str, JsonValue)>) {
    store.put(
        collection,
        StoredRecord {
            id: id.to_string(),
            version: 1,
            fields: pairs
                .into_iter()
                .map(|(key, value)| (key.to_string(), value))
                .collect(),
        },
    );
}

/// A message the dead turn took, plus the running row, run and busy agent a
/// runner killed mid-turn leaves behind.
fn seed_dead_turn(store: &MemStore) {
    seed(
        store,
        "agents",
        AGENT,
        vec![
            ("projectId", text("p")),
            ("runtimePluginId", text("runtime_a")),
        ],
    );
    seed(
        store,
        "messages",
        MESSAGE,
        vec![
            ("project_id", text("p")),
            ("message_id", text(MESSAGE)),
            ("idempotency_key", text(MESSAGE)),
            ("delivery_state", text("ROUTED")),
            ("from", text("human:test")),
            ("to", text(AGENT)),
            ("type", text("TASK_ASSIGN")),
            ("priority", text("normal")),
            ("schema_version", text("1")),
            ("queued_at", text("2026-01-01T00:00:00.000Z")),
            ("response_required", JsonValue::Bool(false)),
            ("correlation_id", JsonValue::Null),
            ("thread_id", JsonValue::Null),
            ("outcome", JsonValue::Null),
            (
                "body",
                JsonValue::Object(BTreeMap::from([("text".into(), text("do the thing"))])),
            ),
            ("seq", JsonValue::Number(JsonNumber::Unsigned(1))),
        ],
    );
    seed(
        store,
        "runner-running",
        "p:agent_break",
        vec![
            ("project_id", text("p")),
            ("agent_id", text(AGENT)),
            ("message_id", text(MESSAGE)),
            ("run_id", text("wake-run-killed")),
            ("pid", JsonValue::Number(JsonNumber::Unsigned(7001))),
            ("started_ms", JsonValue::Number(JsonNumber::Unsigned(1))),
        ],
    );
    seed(
        store,
        "runs",
        "wake-run-killed",
        vec![
            ("runId", text("wake-run-killed")),
            ("projectId", text("p")),
            ("agentId", text(AGENT)),
            ("requestMessageId", text(MESSAGE)),
            ("status", text("queued")),
        ],
    );
    let agent = store.get_rec("agents", AGENT).unwrap();
    store
        .update("agents", AGENT, Some(agent.version), &mut |record| {
            record.fields.insert("status".into(), text("BUSY"));
            record.fields.insert(
                "currentTurn".into(),
                JsonValue::Object(BTreeMap::from([("messageId".into(), text(MESSAGE))])),
            );
            Ok(Some(record.clone()))
        })
        .unwrap();
}

/// A complete kept reply for the dead turn's message, as the current writer
/// keeps it. (Rows without `sessionId` are not settled: nothing is released,
/// so no code reads an older row shape.)
fn seed_kept_reply(store: &MemStore, turn: &str, reply: &str) {
    let pairs: Vec<(&str, JsonValue)> = vec![
        ("projectId", text("p")),
        ("agentId", text(AGENT)),
        ("role", text("worker")),
        ("messageId", text(MESSAGE)),
        ("turnId", text(turn)),
        ("sessionId", text("session_dead")),
        ("early", JsonValue::Bool(false)),
        ("reply", text(reply)),
        ("unanswered", text("")),
        ("canContinue", JsonValue::Bool(true)),
        ("atMs", JsonValue::Number(JsonNumber::Unsigned(1))),
    ];
    seed(store, "turn-intents", turn, pairs);
}

fn settle(
    state: &Arc<MemState>,
) -> Option<
    Result<
        Option<wefton_messages::tasks_messages::recovery_ops::InterruptedMessage>,
        wefton_foundation::core_error::WeftonError,
    >,
> {
    let row = state.store.get_rec("runner-running", "p:agent_break")?;
    Some(wefton_agents::runner_svc::settle_stopped_turn(
        state.clone(),
        Arc::new(TestClock {
            state: state.clone(),
            sleeps: Mutex::new(Vec::new()),
        }),
        "p",
        &row,
    ))
}

fn msg_state(store: &MemStore) -> Option<JsonValue> {
    store
        .get_rec("messages", MESSAGE)
        .and_then(|row| row.fields.get("delivery_state").cloned())
}

fn settled_for(store: &MemStore) -> Vec<StoredRecord> {
    store
        .coll("settled-replies")
        .values()
        .filter(|row| row.fields.get("message_id") == Some(&text(MESSAGE)))
        .cloned()
        .collect()
}

fn claimed(store: &MemStore) -> bool {
    store.get_rec("settled-messages", MESSAGE).is_some()
}

/// A live turn's reply: staged and settled through the production trait, as
/// the session host does.
fn live_reply(session: &str, turn: &str, reply: &str) -> ReplySettlement {
    let addressed = vec![MESSAGE.to_string()];
    let audit = reply_settlement_audit("p", AGENT, MESSAGE, session, turn, &addressed).unwrap();
    let settlement = ReplySettlement {
        project_id: "p".into(),
        agent_id: AGENT.into(),
        message_id: MESSAGE.into(),
        turn_id: turn.into(),
        runtime_session_id: session.into(),
        reply: reply.into(),
        early: false,
        addressed_message_ids: addressed,
        audit,
    };
    settlement.validate().unwrap();
    settlement
}

fn settlement_of(
    state: &Arc<MemState>,
) -> wefton_messages::tasks_messages::recovery_settlement::RecoverySettlement {
    let clock = Arc::new(TestClock {
        state: state.clone(),
        sleeps: Mutex::new(Vec::new()),
    });
    production_settlement(state.clone(), clock)
}

fn seed_stage(store: &MemStore, id: &str, turn: &str, session: &str, reply: &str) {
    seed(
        store,
        "reply-settlements",
        id,
        vec![
            ("project_id", text("p")),
            ("agent_id", text(AGENT)),
            ("message_id", text(MESSAGE)),
            ("turn_id", text(turn)),
            ("session_id", text(session)),
            ("early", JsonValue::Bool(false)),
            ("reply", text(reply)),
            (
                "addressed_message_ids",
                JsonValue::Array(vec![text(MESSAGE)]),
            ),
        ],
    );
}

fn seed_journal(state: &Arc<MemState>, request: &str, reply: &str) {
    use wefton_contracts::proto_envelope::Envelope;
    use wefton_contracts::proto_vocab::{MessagePriority, MessageType};
    let journal = recovery_journal(state.clone());
    // The row is staged through the production journal writer, so the test
    // seeds exactly what a runner wrote before it died.
    stage_reply(
        &journal,
        &StagedReply {
            request_id: request.into(),
            run_id: "run_dead".into(),
            owner_epoch: 1,
            finalized: false,
            reply: Envelope {
                schema_version: "1".into(),
                message_id: MESSAGE.into(),
                project_id: "p".into(),
                from: format!("agent:{AGENT}"),
                to: AGENT.into(),
                message_type: MessageType::Answer,
                body: BTreeMap::from([("reply".into(), text(reply))]),
                idempotency_key: format!("journal-{request}"),
                task_id: None,
                thread_id: None,
                correlation_id: None,
                priority: MessagePriority::Normal,
                response_required: false,
                context_policy: None,
            },
        },
    )
    .unwrap();
}

fn seed_leader(store: &MemStore) {
    seed(
        store,
        "leader-record",
        "p",
        vec![("leaderId", text("lead1"))],
    );
}

type SettleOutcome = Result<
    Option<wefton_messages::tasks_messages::recovery_ops::InterruptedMessage>,
    wefton_foundation::core_error::WeftonError,
>;

/// Like [`settle`], but keeps the clock so the test can read the pauses.
fn settle_timed(state: &Arc<MemState>) -> Option<(SettleOutcome, Vec<u64>)> {
    let row = state.store.get_rec("runner-running", "p:agent_break")?;
    let clock = Arc::new(TestClock {
        state: state.clone(),
        sleeps: Mutex::new(Vec::new()),
    });
    let result =
        wefton_agents::runner_svc::settle_stopped_turn(state.clone(), clock.clone(), "p", &row);
    let sleeps = clock.sleeps.lock().unwrap().clone();
    Some((result, sleeps))
}

/// Control: a complete kept reply settles the message with no new turn.
#[test]
fn break_control_kept_reply_settles() {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    seed_dead_turn(&state.store);
    seed_kept_reply(
        &state.store,
        "turn_dead",
        "TASK_REPORT t: COMPLETE done tip=abc",
    );
    settle(&state).expect("running row").expect("recovery runs");
    assert_eq!(msg_state(&state.store), Some(text("ACKNOWLEDGED")));
    assert_eq!(settled_for(&state.store).len(), 1);
}

/// BREAK B2 (half way): whatever single write the process dies after on the
/// kept-reply path, the next round settles exactly once: nothing lost,
/// nothing done or counted twice.
#[test]
fn break_kept_reply_dies_at_every_write_settles_once() {
    let mut bad = Vec::new();
    for writes in 0..16 {
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        seed_dead_turn(&state.store);
        seed_kept_reply(
            &state.store,
            "turn_dead",
            "TASK_REPORT t: COMPLETE done tip=abc",
        );
        state.store.die_after(Some(writes));
        let _ = settle(&state).expect("running row");
        state.store.die_after(None);
        let mut ok_round = true;
        if let Some(second) = settle(&state) {
            ok_round = second.is_ok();
        }
        let state_ok = msg_state(&state.store) == Some(text("ACKNOWLEDGED"));
        let once = settled_for(&state.store).len() == 1;
        if !(ok_round && state_ok && once) {
            bad.push(format!(
                "writes={writes}: round_ok={ok_round} state={:?} settled={}",
                msg_state(&state.store),
                settled_for(&state.store).len()
            ));
        }
    }
    assert!(bad.is_empty(), "lost or doubled:\n{}", bad.join("\n"));
}

/// BREAK B3 (planted fault): a production stage from an earlier attempt and
/// a kept reply from a later one for the same message settle exactly once,
/// not twice.
#[test]
fn break_stage_plus_kept_settles_once() {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    seed_dead_turn(&state.store);
    seed_stage(
        &state.store,
        "11:session_oneturn_one",
        "turn_one",
        "session_one",
        "first attempt reply",
    );
    seed_kept_reply(&state.store, "turn_two", "second attempt reply");
    settle(&state).expect("running row").expect("recovery runs");
    assert_eq!(msg_state(&state.store), Some(text("ACKNOWLEDGED")));
    assert_eq!(
        settled_for(&state.store).len(),
        1,
        "two attempts settled twice for one message"
    );
}

/// Two production stages from two attempts for one message settle exactly
/// once too: the second sees the first by the message id and does nothing.
#[test]
fn break_two_stages_settle_once() {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    seed_dead_turn(&state.store);
    for (id, turn, session) in [
        ("11:session_oneturn_one", "turn_one", "session_one"),
        ("11:session_twoturn_two", "turn_two", "session_two"),
    ] {
        seed_stage(&state.store, id, turn, session, "attempt reply");
    }
    settle(&state).expect("running row").expect("recovery runs");
    assert_eq!(msg_state(&state.store), Some(text("ACKNOWLEDGED")));
    assert_eq!(
        settled_for(&state.store).len(),
        1,
        "two stages settled twice for one message"
    );
}

/// A store error while a kept reply is settled: the message stays in
/// recovery (never requeued as new work while the complete reply lies
/// there), the round tries 5 times with growing pauses, and the leader
/// hears it once, with the reason and the command. When the store heals,
/// the next round settles.
#[test]
fn break_kept_failure_stays_in_recovery_and_notifies_once() {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    seed_dead_turn(&state.store);
    seed_kept_reply(
        &state.store,
        "turn_dead",
        "TASK_REPORT t: COMPLETE done tip=abc",
    );
    seed(
        &state.store,
        "leader-record",
        "p",
        vec![("leaderId", text("lead1"))],
    );
    // Steady state: the turn filed its open row when it kept the reply
    // (the production writer), and the history below is already walked,
    // so this round reads without walking and dies in the settle, like
    // the test names. Without this the death lands in the walk, which
    // since round 4 is an error, never a guess from the old scan.
    use wefton_state_ports::store::open_index;
    open_index::insert_if_absent(
        &state.store,
        open_index::KIND_TURN_INTENT,
        MESSAGE,
        "turn_dead",
        BTreeMap::from([
            ("messageId".into(), text(MESSAGE)),
            ("turnId".into(), text("turn_dead")),
        ]),
    )
    .unwrap();
    open_index::ensure_whole(
        &state.store,
        open_index::KIND_REPLY_STAGE,
        "reply-settlements",
        |_| Ok(()),
    )
    .unwrap();
    open_index::ensure_whole(
        &state.store,
        open_index::KIND_TURN_INTENT,
        "turn-intents",
        |_| Ok(()),
    )
    .unwrap();
    // The settle fails while the leader hears it: only the settle
    // batches are refused, so the notice batch still lands. A death at
    // every write would kill the notice too, which is what the death
    // fake now does (no leader-inbox exception).
    state.store.fail_batches_touching("settled-replies");
    let (first, sleeps) = settle_timed(&state).expect("running row");
    assert!(first.is_err(), "a failed settle must stay in recovery");
    assert_eq!(
        sleeps,
        vec![100, 200, 400, 800],
        "five tries with growing pauses, got {sleeps:?}"
    );
    assert_eq!(
        msg_state(&state.store),
        Some(text("ROUTED")),
        "the message must stay in recovery, not requeue as new work"
    );
    assert!(
        state
            .store
            .get_rec("runner-running", "p:agent_break")
            .is_some(),
        "the running row must bring the round back"
    );
    assert!(
        state
            .store
            .get_rec("turn-intents", "turn_dead")
            .and_then(|row| row.fields.get("reply").cloned())
            .is_some(),
        "the kept reply must be kept"
    );
    let (notices, _) = wefton_state_ports::leader_inbox::peek(&state.store, "p");
    assert_eq!(notices.len(), 1, "the leader hears it once");
    assert_eq!(notices[0].kind, "recovery_reply_unsettled");
    assert!(
        notices[0].text.contains("injected batch failure"),
        "the notice carries the reason: {}",
        notices[0].text
    );
    assert!(
        notices[0]
            .text
            .contains("wefton inbox --project p --actor agent:lead1"),
        "the notice carries the command: {}",
        notices[0].text
    );
    // A second failing round still tells the leader nothing new.
    let (second, _) = settle_timed(&state).expect("running row");
    assert!(second.is_err());
    let (notices, _) = wefton_state_ports::leader_inbox::peek(&state.store, "p");
    assert_eq!(notices.len(), 1, "the leader hears it once");
    // The store heals: the next round settles, with no second notice.
    state.store.heal_batches();
    settle(&state)
        .expect("running row")
        .expect("recovery runs after the heal");
    assert_eq!(msg_state(&state.store), Some(text("ACKNOWLEDGED")));
    assert_eq!(settled_for(&state.store).len(), 1);
    let (notices, _) = wefton_state_ports::leader_inbox::peek(&state.store, "p");
    assert_eq!(notices.len(), 1, "no second notice after the settle");
}

/// Two different live replies (different session and turn) for one message:
/// each saying is a new effect, so the door settles both — two receipts,
/// no message claim. Red when the live path claims the message (the second
/// saying is swallowed and the leader never hears it).
#[test]
fn break_two_live_replies_each_settle() {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    seed_dead_turn(&state.store);
    let settlement = settlement_of(&state);
    let first = live_reply("session_one", "turn_one", "first attempt reply");
    let second = live_reply("session_two", "turn_two", "second attempt reply");
    settlement.stage_reply(&first).unwrap();
    settlement.settle_reply(&first).expect("first settles");
    settlement.stage_reply(&second).unwrap();
    settlement
        .settle_reply(&second)
        .expect("a new saying settles");
    assert_eq!(
        settled_for(&state.store).len(),
        2,
        "the second live saying was swallowed"
    );
    assert!(
        !claimed(&state.store),
        "a live turn writes no message claim"
    );
    let stage_two = state
        .store
        .get_rec("reply-settlements", "11:session_twoturn_two")
        .unwrap();
    assert!(
        matches!(stage_two.fields.get("settled"), Some(JsonValue::Bool(true))),
        "the second saying did not settle"
    );
}

/// Two live sayings stuck on one message: the leader hears each saying
/// once — two notices, each naming its turn. Red when the once-flag is
/// keyed by the message (the second saying is swallowed).
#[test]
fn break_unsettled_second_saying_notifies_again() {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    seed_dead_turn(&state.store);
    seed_leader(&state.store);
    let settlement = settlement_of(&state);
    let first = live_reply("session_one", "turn_one", "first attempt reply");
    let second = live_reply("session_two", "turn_two", "second attempt reply");
    settlement.stage_reply(&first).unwrap();
    settlement.stage_reply(&second).unwrap();
    state.store.fail_batches_touching("settled-replies");
    assert!(
        settlement.settle_reply(&first).is_err(),
        "a failed settle stays unsettled"
    );
    assert!(
        settlement.settle_reply(&second).is_err(),
        "a failed settle stays unsettled"
    );
    let (notices, _) = wefton_state_ports::leader_inbox::peek(&state.store, "p");
    assert_eq!(
        notices.len(),
        2,
        "each stuck saying is heard once: {notices:?}"
    );
    assert!(
        notices
            .iter()
            .any(|notice| notice.text.contains("turn_one")),
        "the first saying names its turn: {notices:?}"
    );
    assert!(
        notices
            .iter()
            .any(|notice| notice.text.contains("turn_two")),
        "the second saying names its turn: {notices:?}"
    );
}

/// The same live reply settled twice: the stage flag converges the replay,
/// so one receipt exists and the second call does nothing. Red without the
/// flag check (two receipts for one saying).
#[test]
fn break_same_live_reply_settles_once() {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    seed_dead_turn(&state.store);
    let settlement = settlement_of(&state);
    let first = live_reply("session_one", "turn_one", "first attempt reply");
    settlement.stage_reply(&first).unwrap();
    settlement.settle_reply(&first).expect("first settles");
    settlement
        .settle_reply(&first)
        .expect("a repeated saying converges");
    assert_eq!(
        settled_for(&state.store).len(),
        1,
        "one saying settled twice"
    );
    assert!(
        !claimed(&state.store),
        "a live turn writes no message claim"
    );
}

/// The claim, not the receipt pre-check, decides: with the receipt detail
/// gone but the claim kept, a second stage still settles nothing. Red
/// without the claim (the blind pre-check lets it through).
#[test]
fn break_claim_decides_when_receipts_are_gone() {
    use wefton_messages::tasks_messages::recovery_ops::recover_interrupted_message;
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    seed_dead_turn(&state.store);
    seed_stage(
        &state.store,
        "11:session_oneturn_one",
        "turn_one",
        "session_one",
        "first attempt reply",
    );
    let settlement = settlement_of(&state);
    let outcome =
        recover_interrupted_message(&settlement, MESSAGE, "wake-run-killed", "recovery:runner")
            .expect("recovery runs");
    assert_eq!(outcome, InterruptedMessage::Settled);
    assert_eq!(settled_for(&state.store).len(), 1);
    assert!(claimed(&state.store), "the claim was not recorded");
    // The receipt detail is pruned; the claim stays.
    for row in settled_for(&state.store) {
        state
            .store
            .delete("settled-replies", &row.id, None)
            .unwrap();
    }
    assert!(settled_for(&state.store).is_empty());
    // A second stage with different bytes, and the message back in flight.
    seed_stage(
        &state.store,
        "11:session_twoturn_two",
        "turn_two",
        "session_two",
        "second attempt reply",
    );
    state
        .store
        .update("messages", MESSAGE, None, &mut |row| {
            row.fields.insert("delivery_state".into(), text("ROUTED"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let outcome =
        recover_interrupted_message(&settlement, MESSAGE, "wake-run-killed", "recovery:runner")
            .expect("recovery runs");
    assert_eq!(
        outcome,
        InterruptedMessage::Settled,
        "the claim converges the round although the detail is gone"
    );
    assert_eq!(
        settled_for(&state.store).len(),
        0,
        "the blind pre-check let a second settlement through"
    );
    let stage_two = state
        .store
        .get_rec("reply-settlements", "11:session_twoturn_two")
        .unwrap();
    assert!(
        !matches!(stage_two.fields.get("settled"), Some(JsonValue::Bool(true))),
        "the second call settled instead of doing nothing"
    );
}

/// An old store with more than one page of finished rows before the live
/// stage and the kept reply: the FIRST recovery finds both and settles,
/// it never queues the message again. (Requeued: the
/// first call answered from one page and saw nothing open).
#[test]
fn break_old_store_first_recovery_finds_unwalked_reply() {
    use wefton_messages::tasks_messages::recovery_ops::recover_interrupted_message;
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    seed_dead_turn(&state.store);
    for index in 0..600 {
        seed(
            &state.store,
            "reply-settlements",
            &format!("00-old-{index:06}"),
            vec![
                ("message_id", text(&format!("old-{index}"))),
                ("settled", JsonValue::Bool(true)),
            ],
        );
        seed(
            &state.store,
            "turn-intents",
            &format!("00-kept-{index:06}"),
            vec![
                ("projectId", text("p")),
                ("agentId", text(AGENT)),
                ("role", text("worker")),
                ("messageId", text(&format!("old-{index}"))),
                ("turnId", text(&format!("00-kept-{index:06}"))),
                ("sessionId", text("session_old")),
                ("early", JsonValue::Bool(false)),
                ("reply", text("old reply")),
                ("unanswered", text("")),
                ("canContinue", JsonValue::Bool(true)),
                ("atMs", JsonValue::Number(JsonNumber::Unsigned(1))),
            ],
        );
    }
    // Live rows WITHOUT open rows, sorting after the finished ones.
    seed_stage(
        &state.store,
        "11:session_oneturn_one",
        "turn_one",
        "session_one",
        "first attempt reply",
    );
    seed_kept_reply(&state.store, "turn_one", "first attempt reply");
    let settlement = settlement_of(&state);
    let outcome =
        recover_interrupted_message(&settlement, MESSAGE, "wake-run-killed", "recovery:runner")
            .expect("recovery runs");
    assert_eq!(outcome, InterruptedMessage::Settled);
}

/// A store error while a PRE-WRITTEN stage is settled: the round tries five
/// times with growing pauses, the leader hears it once, and the message
/// stays in recovery; when the store heals the next round settles.
#[test]
fn break_stage_failure_retries_and_notifies_once() {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    seed_dead_turn(&state.store);
    seed_stage(
        &state.store,
        "11:session_oneturn_one",
        "turn_one",
        "session_one",
        "first attempt reply",
    );
    seed_leader(&state.store);
    state.store.fail_batches_touching("settled-replies");
    let (first, sleeps) = settle_timed(&state).expect("running row");
    assert!(first.is_err(), "a failed settle must stay in recovery");
    assert_eq!(
        sleeps,
        vec![100, 200, 400, 800],
        "five tries with growing pauses, got {sleeps:?}"
    );
    assert_eq!(
        msg_state(&state.store),
        Some(text("ROUTED")),
        "the message must stay in recovery, not requeue as new work"
    );
    assert!(
        state
            .store
            .get_rec("runner-running", "p:agent_break")
            .is_some(),
        "the running row must bring the round back"
    );
    let (notices, _) = wefton_state_ports::leader_inbox::peek(&state.store, "p");
    assert_eq!(notices.len(), 1, "the leader hears it once");
    assert_eq!(notices[0].kind, "recovery_reply_unsettled");
    assert!(
        notices[0].text.contains("injected batch failure"),
        "the notice carries the reason: {}",
        notices[0].text
    );
    assert!(
        notices[0]
            .text
            .contains("wefton inbox --project p --actor agent:lead1"),
        "the notice carries the command: {}",
        notices[0].text
    );
    // A second failing round still tells the leader nothing new.
    let (second, _) = settle_timed(&state).expect("running row");
    assert!(second.is_err());
    let (notices, _) = wefton_state_ports::leader_inbox::peek(&state.store, "p");
    assert_eq!(notices.len(), 1, "the leader hears it once");
    // The store heals: the next round settles, with no second notice.
    state.store.heal_batches();
    settle(&state)
        .expect("running row")
        .expect("recovery runs after the heal");
    assert_eq!(msg_state(&state.store), Some(text("ACKNOWLEDGED")));
    assert_eq!(settled_for(&state.store).len(), 1);
    let (notices, _) = wefton_state_ports::leader_inbox::peek(&state.store, "p");
    assert_eq!(notices.len(), 1, "no second notice after the settle");
}

/// A store error while a journal-staged reply is committed: five tries with
/// growing pauses, one notice, the message stays in recovery; heal and the
/// next round settles.
#[test]
fn break_journal_failure_retries_and_notifies_once() {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    seed_dead_turn(&state.store);
    seed_journal(&state, "req_dead", "journal reply");
    seed_leader(&state.store);
    state.store.fail_batches_touching("settled-replies");
    let (first, sleeps) = settle_timed(&state).expect("running row");
    assert!(first.is_err(), "a failed settle must stay in recovery");
    assert_eq!(
        sleeps,
        vec![100, 200, 400, 800],
        "five tries with growing pauses, got {sleeps:?}"
    );
    assert_eq!(
        msg_state(&state.store),
        Some(text("ROUTED")),
        "the message must stay in recovery, not requeue as new work"
    );
    let (notices, _) = wefton_state_ports::leader_inbox::peek(&state.store, "p");
    assert_eq!(notices.len(), 1, "the leader hears it once");
    assert_eq!(notices[0].kind, "recovery_reply_unsettled");
    assert!(
        notices[0].text.contains("injected batch failure"),
        "the notice carries the reason: {}",
        notices[0].text
    );
    state.store.heal_batches();
    settle(&state)
        .expect("running row")
        .expect("recovery runs after the heal");
    assert_eq!(msg_state(&state.store), Some(text("ACKNOWLEDGED")));
    assert_eq!(settled_for(&state.store).len(), 1);
    let (notices, _) = wefton_state_ports::leader_inbox::peek(&state.store, "p");
    assert_eq!(notices.len(), 1, "no second notice after the settle");
}
