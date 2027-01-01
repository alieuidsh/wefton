//! The one-shot runner sweep parks
//! no-progress and hop-exhausted tasks with exactly one leader notice each,
//! starts a follow-up turn itself for a progressing partial, skips the task
//! without consuming a hop while a quota hold applies, and never lets the
//! sweep reset the hop counter. The sweep is driven through the production
//! `run_runner_once` entry over the in-memory store.

use std::collections::BTreeMap;
use std::sync::Arc;

use wefton_agents::runner_svc::{RunnerRequest, run_runner_once, runner_service};
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_messages::task_lifecycle::loopguard;
use wefton_state_ports::store::StoredRecord;

#[allow(dead_code)]
#[path = "common/runner_svc_fakes.rs"]
mod runner_svc_fakes;
use runner_svc_fakes::{
    MemState, MemStore, NoBackend, NoProcess, NoSessions, TestClock, TestHost, TestProbe,
};

fn req(project: &str) -> RunnerRequest {
    RunnerRequest {
        project_id: project.into(),
        actor: "human:test".into(),
        once: true,
        interval: None,
        grace: None,
        paused: false,
        restart: None,
    }
}

fn seed_fields(pairs: &[(&str, JsonValue)]) -> BTreeMap<String, JsonValue> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), v.clone()))
        .collect()
}

fn seed(store: &MemStore, collection: &str, id: &str, fields: BTreeMap<String, JsonValue>) {
    store.put(
        collection,
        StoredRecord {
            id: id.to_string(),
            version: 1,
            fields,
        },
    );
}

fn uint(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn loopguard_fields(
    open: &[&str],
    hops_used: u32,
    hops_max: u32,
    no_progress: u32,
    continued_from: Option<u64>,
    attempts: u32,
) -> JsonValue {
    loopguard::encode(&loopguard::LoopguardState {
        open_conditions: open.iter().map(|c| c.to_string()).collect(),
        hops_used,
        hops_max,
        no_progress_turns: no_progress,
        last_fingerprint: None,
        base_fingerprint: loopguard::empty_fingerprint(),
        last_outcome: None,
        continued_from_revision: continued_from,
        followup_attempts: attempts,
        stalled: false,
        hop_exhausted: false,
    })
}

fn mk_runner(
    state: Arc<MemState>,
    holds: Option<Arc<wefton_agents::runner_svc::RunnerHolds>>,
) -> wefton_agents::runner_svc::RunnerService {
    let clock = Arc::new(TestClock {
        state: state.clone(),
        sleeps: std::sync::Mutex::new(Vec::new()),
    });
    let runner = runner_service(
        state.clone(),
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        clock,
        Arc::new(TestProbe {
            state: state.clone(),
            always_dead: false,
        }),
        Arc::new(TestHost { available: true }),
        Arc::new(NoProcess),
    )
    .with_maintenance(Arc::new(|_: &str| Ok(())));
    match holds {
        Some(holds) => runner.with_holds(holds),
        None => runner,
    }
}

fn seed_task(store: &MemStore, id: &str, outcome: &str, fields: BTreeMap<String, JsonValue>) {
    let mut task = seed_fields(&[
        ("projectId", text("p")),
        ("assignee", text("a1")),
        ("state", text("ASSIGNED")),
        ("reportRevision", uint(5)),
        ("lastTurnOutcome", text(outcome)),
    ]);
    task.extend(fields);
    seed(store, "tasks", id, task);
}

fn seed_leader(store: &MemStore) {
    seed(
        store,
        "leader-record",
        "p",
        seed_fields(&[("leaderId", text("lead"))]),
    );
}

fn seed_agent(store: &MemStore) {
    seed(
        store,
        "agents",
        "a1",
        seed_fields(&[
            ("projectId", text("p")),
            ("status", text("IDLE")),
            ("runtimePluginId", text("codex")),
            ("modelId", text("m1")),
        ]),
    );
}

fn guard(task: &StoredRecord) -> BTreeMap<String, JsonValue> {
    match task.fields.get("loopguard") {
        Some(JsonValue::Object(guard)) => guard.clone(),
        other => panic!("task carries the loopguard record: {other:?}"),
    }
}

fn inbox_notices(store: &MemStore) -> Vec<serde_json::Value> {
    let row = store
        .get_rec("leader-inbox", "p")
        .expect("leader inbox row exists");
    let payload = match row.fields.get("payload") {
        Some(JsonValue::String(payload)) => payload,
        other => panic!("inbox row is payload-encoded: {other:?}"),
    };
    let inbox: serde_json::Value = serde_json::from_str(payload).expect("inbox payload decodes");
    match inbox.get("pending") {
        Some(serde_json::Value::Array(pending)) => pending.clone(),
        other => panic!("inbox pending is a list: {other:?}"),
    }
}

fn notice<'a>(notices: &'a [serde_json::Value], kind: &str) -> &'a serde_json::Value {
    let found: Vec<_> = notices
        .iter()
        .filter(|notice| notice.get("kind").and_then(|kind| kind.as_str()) == Some(kind))
        .collect();
    assert_eq!(found.len(), 1, "exactly one {kind} notice: {notices:?}");
    found[0]
}

fn notice_text(notice: &serde_json::Value) -> String {
    match notice.get("text") {
        Some(serde_json::Value::String(body)) => body.clone(),
        other => panic!("notice carries text: {other:?}"),
    }
}

#[test]
fn interrupted_park_retries_its_notice_on_later_sweeps() {
    // A park interrupted between the task update and the notice leaves a
    // marked, blocked task with no leader notice. Later sweeps must retry
    // delivery instead of skipping the blocked task forever.
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    seed_leader(&state.store);
    seed_agent(&state.store);
    let marked = loopguard::encode(&loopguard::LoopguardState {
        open_conditions: vec!["finish tests".into()],
        hops_used: 2,
        hops_max: 8,
        no_progress_turns: 2,
        last_fingerprint: None,
        base_fingerprint: loopguard::empty_fingerprint(),
        last_outcome: Some(wefton_contracts::stall_zero::TurnOutcomeV1::Partial),
        continued_from_revision: None,
        followup_attempts: 0,
        stalled: true,
        hop_exhausted: false,
    });
    seed_task(
        &state.store,
        "t1",
        "partial",
        seed_fields(&[
            ("loopguard", marked),
            ("blocked", JsonValue::Bool(true)),
            ("dispatchedBy", text("lead")),
        ]),
    );
    let runner = mk_runner(state.clone(), None);
    run_runner_once(&runner, &req("p")).expect("first sweep retries the notice");
    run_runner_once(&runner, &req("p")).expect("second sweep stays quiet");

    let notices = inbox_notices(&state.store);
    let stalled = notice(&notices, "loopguard_stalled");
    let body = notice_text(stalled);
    assert!(body.contains(loopguard::REASON_NO_PROGRESS), "{body}");
    assert_eq!(
        state.store.coll("runner-escalation").len(),
        1,
        "one escalation for the retried notice"
    );
}

#[test]
fn two_quiet_partials_stall_with_one_notice() {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    seed_leader(&state.store);
    seed_agent(&state.store);
    seed_task(
        &state.store,
        "t1",
        "partial",
        seed_fields(&[
            (
                "loopguard",
                loopguard_fields(&["finish tests"], 2, 8, 2, None, 0),
            ),
            ("dispatchedBy", text("lead")),
        ]),
    );
    let runner = mk_runner(state.clone(), None);
    run_runner_once(&runner, &req("p")).expect("sweep parks the stalled task");
    run_runner_once(&runner, &req("p")).expect("a repeat sweep stays quiet");

    let task = state.store.get_rec("tasks", "t1").expect("task row");
    assert_eq!(
        task.fields.get("blocked"),
        Some(&JsonValue::Bool(true)),
        "STALLED parks the task as blocked"
    );
    assert_eq!(
        guard(&task).get("state"),
        Some(&text("stalled")),
        "the loopguard record says stalled"
    );
    let notices = inbox_notices(&state.store);
    let stalled = notice(&notices, "loopguard_stalled");
    let body = notice_text(stalled);
    assert!(body.contains(loopguard::REASON_NO_PROGRESS), "{body}");
    assert!(body.contains("made no progress"), "EN text: {body}");
    assert!(body.contains("沒有進展"), "zh-TW text: {body}");
    assert_eq!(
        state.store.coll("runner-escalation").len(),
        1,
        "one escalation for the stall"
    );
    assert_eq!(
        state
            .store
            .coll("runner-audit")
            .values()
            .filter(|row| row.fields.get("action") == Some(&text("loopguard.stalled")))
            .count(),
        1,
        "one stall audit"
    );
}

#[test]
fn hop_budget_exhausts_with_one_notice() {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    seed_leader(&state.store);
    seed_agent(&state.store);
    seed_task(
        &state.store,
        "t1",
        "partial",
        seed_fields(&[
            (
                "loopguard",
                loopguard_fields(&["finish tests"], 8, 8, 0, None, 0),
            ),
            ("dispatchedBy", text("lead")),
        ]),
    );
    let runner = mk_runner(state.clone(), None);
    run_runner_once(&runner, &req("p")).expect("sweep stops the exhausted task");
    run_runner_once(&runner, &req("p")).expect("a repeat sweep stays quiet");

    let task = state.store.get_rec("tasks", "t1").expect("task row");
    assert_eq!(
        task.fields.get("blocked"),
        Some(&JsonValue::Bool(true)),
        "hop exhaustion parks the task as blocked"
    );
    assert_eq!(
        guard(&task).get("state"),
        Some(&text("hop_exhausted")),
        "the loopguard record says hop_exhausted"
    );
    let notices = inbox_notices(&state.store);
    let exhausted = notice(&notices, "loopguard_hop_limit");
    let body = notice_text(exhausted);
    assert!(body.contains(loopguard::REASON_HOP_LIMIT), "{body}");
    assert!(body.contains("turn budget"), "EN text: {body}");
    assert!(body.contains("回合預算"), "zh-TW text: {body}");
    assert_eq!(
        state.store.coll("runner-escalation").len(),
        1,
        "one escalation for the hop limit"
    );
}

#[test]
fn committed_partial_with_named_rest_gets_a_followup_without_leader() {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    seed_leader(&state.store);
    seed_agent(&state.store);
    seed_task(
        &state.store,
        "t1",
        "partial",
        seed_fields(&[
            (
                "loopguard",
                loopguard_fields(&["finish tests"], 5, 8, 0, None, 0),
            ),
            ("dispatchedBy", text("lead")),
            (
                "partialReport",
                JsonValue::Object(seed_fields(&[
                    ("status", text("PARTIAL")),
                    (
                        "summary",
                        text("PARTIAL: committed parser; remaining: finish tests"),
                    ),
                ])),
            ),
        ]),
    );
    let runner = mk_runner(state.clone(), None);
    run_runner_once(&runner, &req("p")).expect("sweep continues the task");

    let expected_id = loopguard::followup_message_id("t1", 5);
    let message = state
        .store
        .get_rec("messages", &expected_id)
        .expect("one follow-up for the revision");
    assert_eq!(
        message.fields.get("delivery_state"),
        Some(&text("QUEUED")),
        "the follow-up waits as QUEUED"
    );
    assert_eq!(
        message.fields.get("to"),
        Some(&text("a1")),
        "the follow-up returns to the worker"
    );
    let Some(JsonValue::Object(body)) = message.fields.get("body") else {
        panic!("follow-up has a body: {message:?}");
    };
    assert_eq!(
        body.get("kind"),
        Some(&text(loopguard::FOLLOWUP_KIND)),
        "the follow-up carries the stable kind"
    );
    let task = state.store.get_rec("tasks", "t1").expect("task row");
    assert_eq!(
        task.fields.get("blocked"),
        None,
        "continuation never parks the task"
    );
    let stored = guard(&task);
    assert_eq!(
        stored.get("hopsUsed"),
        Some(&uint(5)),
        "the sweep never consumes or resets hops"
    );
    assert_eq!(
        stored.get("state"),
        Some(&text("open")),
        "the task stays open"
    );
    assert!(
        state.store.get_rec("leader-inbox", "p").is_none(),
        "continuation sends no leader notice"
    );
}

#[test]
fn quota_hold_skips_the_task_and_later_retries_without_a_hop() {
    use wefton_agents::runner_svc::{RunnerHold, RunnerHolds};
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    seed_leader(&state.store);
    seed_agent(&state.store);
    seed_task(
        &state.store,
        "t1",
        "partial",
        seed_fields(&[
            (
                "loopguard",
                loopguard_fields(&["finish tests"], 5, 8, 0, None, 0),
            ),
            ("dispatchedBy", text("lead")),
        ]),
    );
    let held: Arc<RunnerHolds> = Arc::new(|_| {
        Ok(vec![RunnerHold {
            pool: "codex".into(),
            quota_group: "default".into(),
            class: "quota".into(),
            next_eligible: None,
            agent: None,
            note: None,
        }])
    });
    let runner = mk_runner(state.clone(), Some(held));
    run_runner_once(&runner, &req("p")).expect("a held task is skipped");
    assert!(
        state.store.coll("messages").is_empty(),
        "no follow-up while the quota hold applies"
    );
    assert!(
        state.store.get_rec("leader-inbox", "p").is_none(),
        "no notice while the quota hold applies"
    );
    let task = state.store.get_rec("tasks", "t1").expect("task row");
    assert_eq!(
        guard(&task).get("hopsUsed"),
        Some(&uint(5)),
        "the hold consumes no hop"
    );

    let runner = mk_runner(state.clone(), None);
    run_runner_once(&runner, &req("p")).expect("the sweep retries after the hold");
    let expected_id = loopguard::followup_message_id("t1", 5);
    assert!(
        state.store.get_rec("messages", &expected_id).is_some(),
        "the follow-up lands once the hold clears"
    );
    assert_eq!(
        guard(&state.store.get_rec("tasks", "t1").expect("task row")).get("hopsUsed"),
        Some(&uint(5)),
        "the retry still consumes no hop"
    );
}

#[test]
fn blank_dispatcher_uses_the_leader_for_the_followup() {
    check_dispatcher_fallback("");
}

#[test]
fn blank_dispatcher_falls_back_to_leader_for_followup() {
    check_dispatcher_fallback("  ");
}

fn check_dispatcher_fallback(blank: &str) {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    seed_leader(&state.store);
    seed_agent(&state.store);
    seed_task(
        &state.store,
        "t1",
        "partial",
        seed_fields(&[
            (
                "loopguard",
                loopguard_fields(&["finish tests"], 5, 8, 0, None, 0),
            ),
            ("dispatchedBy", text(blank)),
        ]),
    );
    run_runner_once(&mk_runner(state.clone(), None), &req("p")).unwrap();
    let message = state
        .store
        .get_rec("messages", &loopguard::followup_message_id("t1", 5))
        .unwrap();
    assert_eq!(message.fields.get("from"), Some(&text("lead")));
}
