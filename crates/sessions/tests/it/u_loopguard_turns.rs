//! Worker turns carry a machine outcome on
//! the dispatch ledger beside the transport status, registered partials
//! enqueue a same-session follow-up, and a lock-timeout turn consumes no hop
//! while the next turn still proceeds. Every turn enters through the
//! production `run_host` entry with the production message service over the
//! rig store; only the vendor transport is the suite's scripted stub and only
//! the filesystem is inert (worker turns never touch it).

use std::collections::BTreeMap;
use std::sync::Arc;

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

use crate::u_role_dispatch_host::{
    research_claimed_report_turns, research_claimed_report_turns_with_read_fault,
    research_polled_report_turns, research_production_report_turns,
    research_production_report_turns_described,
    research_production_report_turns_described_with_peers,
    research_production_report_turns_described_with_same_seat_peers,
    research_production_report_turns_lenient,
    research_production_report_turns_with_cross_project_peer,
};

// ---------- fixture: inert filesystem (worker turns never touch it) ----------

fn fs_error(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: format!("fixture filesystem: {reason}"),
        details: BTreeMap::new(),
    }
}

struct FsStub;

impl wefton_state_ports::filesystem::FilesystemPort for FsStub {
    fn allocate_disposable_copy(
        &self,
        _source: &wefton_state_ports::filesystem::AcquisitionRequest,
        _cwd: &std::path::Path,
        _parent: &std::path::Path,
    ) -> Result<
        wefton_state_ports::filesystem::DisposableCopy,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fs_error("allocate_disposable_copy"))
    }

    fn entry_stat(
        &self,
        path: &std::path::Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, wefton_foundation::core_error::WeftonError>
    {
        let metadata = std::fs::metadata(path).map_err(|_| fs_error("entry_stat"))?;
        Ok(wefton_state_ports::filesystem::EntryStat {
            link_count: 1,
            modified: metadata.modified().map_err(|_| fs_error("entry_stat"))?,
        })
    }

    fn real_path(
        &self,
        path: &std::path::Path,
    ) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
        std::fs::canonicalize(path).map_err(|_| fs_error("real_path"))
    }

    fn readable_dir(
        &self,
        _path: &std::path::Path,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        Err(fs_error("readable_dir"))
    }

    fn checked_path(
        &self,
        _path: &std::path::Path,
        _allow_missing: bool,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::PinnedEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fs_error("checked_path"))
    }

    fn acquire(
        &self,
        _request: &wefton_state_ports::filesystem::AcquisitionRequest,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fs_error("acquire"))
    }
}

// ---------- fixture: production message service over the rig store ----------

fn unsupported(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: format!("fixture: {reason}"),
        details: BTreeMap::new(),
    }
}

struct ReviewStub;

impl wefton_feature_ports::review::ReviewService for ReviewStub {
    fn assign(
        &self,
        _target_ref: &str,
    ) -> Result<wefton_feature_ports::review::ReviewAssignment, WeftonError> {
        Err(unsupported("review assign"))
    }

    fn evidence(
        &self,
        _review_id: &str,
    ) -> Result<Vec<wefton_feature_ports::review::EvidenceRef>, WeftonError> {
        Err(unsupported("review evidence"))
    }

    fn packet(
        &self,
        _review_id: &str,
    ) -> Result<wefton_feature_ports::review::ReviewPacket, WeftonError> {
        Err(unsupported("review packet"))
    }

    fn verdict(
        &self,
        _review_id: &str,
    ) -> Result<wefton_feature_ports::review::Verdict, WeftonError> {
        Err(unsupported("review verdict"))
    }

    fn assign_review(
        &self,
        _task_id: &str,
        _actor: &str,
        _reviewer_agent_id: &str,
        _focus: Option<&str>,
        _override_diversity: bool,
        _audit_of: Option<&str>,
    ) -> Result<JsonValue, WeftonError> {
        Err(unsupported("assign_review"))
    }

    fn record_review(
        &self,
        _task_id: &str,
        _actor: &str,
        _reviewer_agent_id: &str,
        _verdict: &str,
        _summary: Option<&str>,
        _request_message_id: Option<&str>,
    ) -> Result<JsonValue, WeftonError> {
        Err(unsupported("record_review"))
    }

    fn run_task_checks(
        &self,
        _task_id: &str,
        _report_revision: Option<u64>,
        _log_dir: &std::path::Path,
        _check_names: &[String],
        _worktree_path: &std::path::Path,
    ) -> Result<JsonValue, WeftonError> {
        Err(unsupported("run_task_checks"))
    }
}

struct TokensStub;

impl wefton_feature_ports::usage_reading::TokenSource for TokensStub {
    fn snapshot(
        &self,
        project_id: &str,
    ) -> Result<wefton_contracts::usage_records::TokenSnapshot, WeftonError> {
        Ok(wefton_contracts::usage_records::TokenSnapshot {
            project_id: project_id.into(),
            contributions: Vec::new(),
            earliest_retained_cursor: None,
            current_cursor: None,
            coverage: wefton_contracts::usage_records::TokenIntervalCoverage::Unknown,
            reasons: Vec::new(),
            observed_at_utc: std::time::UNIX_EPOCH,
        })
    }
}

/// The production message-service composition over the rig's store, agents
/// and clock: `report_task` and `send` run the real task-lifecycle and
/// dispatch logic, so worker registration and follow-up writes are the code
/// the product ships.
fn real_sink(
    state: Arc<dyn wefton_state_ports::store::StatePorts>,
    agents: Arc<dyn wefton_feature_ports::agents::AgentService>,
    clock: Arc<dyn wefton_execution_ports::clock::ClockPort>,
) -> Arc<dyn wefton_feature_ports::messages::MessageService> {
    let tasks = wefton_messages::task_lifecycle::task_lifecycle(
        state.clone(),
        agents.clone(),
        Arc::new(ReviewStub),
        clock.clone(),
    );
    let sender = wefton_messages::msg_send::message_sender(
        state.clone(),
        agents.clone(),
        tasks.clone(),
        clock.clone(),
    );
    let query = wefton_messages::msg_query::message_query(
        state.clone(),
        agents.clone(),
        Arc::new(TokensStub),
    );
    let waiter = wefton_messages::wait_events::event_waiter(
        state.clone(),
        agents.clone(),
        wefton_messages::msg_query::message_query(
            state.clone(),
            agents.clone(),
            Arc::new(TokensStub),
        ),
        clock.clone(),
    );
    let settle = wefton_messages::tasks_messages::recovery_settlement::production_settlement(
        state.clone(),
        clock.clone(),
    );
    Arc::new(wefton_messages::message_service::message_service_facade(
        sender, query, tasks, waiter, settle, agents,
    ))
}

// ---------- assertions ----------

fn str_field(row: &BTreeMap<String, JsonValue>, key: &str) -> String {
    match row.get(key) {
        Some(JsonValue::String(value)) => value.clone(),
        other => panic!("{key} is a string: {other:?}"),
    }
}

fn bool_field(row: &BTreeMap<String, JsonValue>, key: &str) -> bool {
    match row.get(key) {
        Some(JsonValue::Bool(value)) => *value,
        other => panic!("{key} is a bool: {other:?}"),
    }
}

fn guard_u64(task: &BTreeMap<String, JsonValue>, key: &str) -> u64 {
    let Some(JsonValue::Object(guard)) = task.get("loopguard") else {
        panic!("task carries the loopguard record: {task:?}");
    };
    match guard.get(key) {
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(value))) => {
            *value
        }
        other => panic!("loopguard.{key} is a counter: {other:?}"),
    }
}

// NOTE: `run_host` never takes the dispatch-claim branch, so the claim-path
// ledger end (host_turn.rs, `turn_outcome` on `TurnEndEvidenceV1`) is not
// written here; asserting it needs a stall-zero grant rig (see NEXT in the
// row report). The machine outcome on this path lands on the task row
// (`lastTurnOutcome`), asserted below per turn.
fn partial(check: &str, note: &str) -> String {
    format!("TASK_REPORT t1: PARTIAL {note}\n  CHECK {check}: exit 0")
}

fn followup_shape(row: &JsonValue) -> (String, String, String, u64) {
    let JsonValue::Object(fields) = row else {
        panic!("follow-up is a message row: {row:?}");
    };
    let id = match fields.get("message_id") {
        Some(JsonValue::String(id)) => id.clone(),
        other => panic!("follow-up has a message id: {other:?}"),
    };
    let to = match fields.get("to") {
        Some(JsonValue::String(to)) => to.clone(),
        other => panic!("follow-up has a recipient: {other:?}"),
    };
    let Some(JsonValue::Object(body)) = fields.get("body") else {
        panic!("follow-up has a body: {row:?}");
    };
    assert_eq!(
        body.get("kind"),
        Some(&JsonValue::String("loopguard_followup".into())),
        "follow-up carries the stable kind"
    );
    let revision = match body.get("reportRevision") {
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(revision))) => {
            *revision
        }
        other => panic!("follow-up names a report revision: {other:?}"),
    };
    assert_eq!(
        fields.get("delivery_state"),
        Some(&JsonValue::String("QUEUED".into())),
        "follow-up waits as QUEUED"
    );
    (id, to, str_field_body(body), revision)
}

fn str_field_body(body: &BTreeMap<String, JsonValue>) -> String {
    match body.get("taskId") {
        Some(JsonValue::String(task)) => task.clone(),
        other => panic!("follow-up body names the task: {other:?}"),
    }
}

#[test]
fn three_progress_partials_then_done_drive_four_turns() {
    let dir = wefton_testkit::TempDir::new("wf-loopguard-turns");
    let outcome = research_production_report_turns(
        Arc::new(FsStub),
        dir.join("data"),
        "worker",
        "t1",
        &[
            partial("build-one", "scaffolding up"),
            partial("build-two", "half the cases pass"),
            partial("build-three", "all but one pass"),
            format!(
                "TASK_REPORT t1: COMPLETE tip={}\n  CHECK final: exit 0",
                "a".repeat(40)
            ),
        ],
        real_sink,
    );
    assert_eq!(outcome.tasks.len(), 4, "four worker turns ran");
    if !cfg!(target_os = "linux") {
        // Only Linux classifies worker replies on this path (the native
        // Windows flow owns registration there), so `run_host` leaves the
        // task row alone here; the turns still run and settle.
        for (index, task) in outcome.tasks.iter().enumerate() {
            assert_eq!(
                str_field(task, "state"),
                "ASSIGNED",
                "turn {index} registers nothing off Linux"
            );
            assert!(
                task.get("loopguard").is_none(),
                "turn {index} records no guard off Linux: {task:?}"
            );
            assert!(
                task.get("lastTurnOutcome").is_none(),
                "turn {index} records no outcome off Linux: {task:?}"
            );
        }
    } else {
        for (index, task) in outcome.tasks.iter().enumerate().take(3) {
            assert_eq!(
                str_field(task, "state"),
                "ASSIGNED",
                "turn {index} stays open"
            );
            assert!(
                !bool_field(task, "blocked"),
                "turn {index} names no blocker, so the task stays unblocked"
            );
            assert_eq!(
                str_field(task, "lastTurnOutcome"),
                "partial",
                "turn {index} records the partial outcome"
            );
            assert_eq!(
                guard_u64(task, "hopsUsed"),
                (index + 1) as u64,
                "turn {index} consumes one hop"
            );
            assert_eq!(
                guard_u64(task, "noProgressTurns"),
                0,
                "turn {index} showed progress"
            );
        }
        let done = &outcome.tasks[3];
        assert_eq!(
            str_field(done, "state"),
            "REPORTED",
            "the done turn reports"
        );
        assert_eq!(str_field(done, "lastTurnOutcome"), "done");
        assert_eq!(guard_u64(done, "hopsUsed"), 4);
        assert!(
            !bool_field(done, "blocked"),
            "completion never parks the task as blocked"
        );
    }

    // Every turn settles exactly one reply through the production recovery
    // path: four staged, four settled, with the reply text of each turn.
    assert_eq!(outcome.staged_replies.len(), 4, "four staged replies");
    assert_eq!(outcome.settled_replies.len(), 4, "four settled replies");

    // One follow-up per registered partial, none for the completion: the
    // runner (or the same session) picks each one back up. Only Linux
    // registers worker partials on this path, so only Linux enqueues.
    let expected_followups = if cfg!(target_os = "linux") { 3 } else { 0 };
    assert_eq!(
        outcome.followups.len(),
        expected_followups,
        "partials enqueue follow-ups, completion does not: {:?}",
        outcome.followups
    );
    let mut seen = std::collections::BTreeSet::new();
    for row in &outcome.followups {
        let (id, to, task, _revision) = followup_shape(row);
        assert_eq!(to, "a1", "the follow-up returns to the worker");
        assert_eq!(task, "t1");
        assert!(id.starts_with("loopguard:t1:r"), "stable id {id}");
        assert!(seen.insert(id), "no duplicate follow-up");
    }

    assert_eq!(
        outcome.sent_sessions.len(),
        4,
        "four vendor turns ran with no leader step"
    );
    let expected_notices = if cfg!(target_os = "linux") { 3 } else { 0 };
    assert_eq!(
        outcome
            .partial_notices
            .iter()
            .filter(|notice| match notice {
                JsonValue::Object(fields) =>
                    fields.get("to") == Some(&JsonValue::String("lead".into())),
                _ => false,
            })
            .count(),
        expected_notices,
        "each registered partial notifies the leader once"
    );
}

#[test]
fn polled_followups_resume_the_same_vendor_session() {
    // One `run_host` with a turn budget: the poller picks each enqueued
    // follow-up back up inside the same call, so all four turns resume one
    // vendor session instead of opening a fresh session per hop. Reverting
    // the keep-open change (host_poll.rs `close_unless_followup` back to
    // `close_hop_session`) drains between hops and fails the session
    // continuity assertion below.
    let dir = wefton_testkit::TempDir::new("wf-loopguard-polled");
    let outcome = research_polled_report_turns(
        Arc::new(FsStub),
        dir.join("data"),
        "worker",
        "t1",
        &[
            partial("build-one", "scaffolding up"),
            partial("build-two", "half the cases pass"),
            partial("build-three", "all but one pass"),
            format!(
                "TASK_REPORT t1: COMPLETE tip={}\n  CHECK final: exit 0",
                "a".repeat(40)
            ),
        ],
        real_sink,
    );
    if !cfg!(target_os = "linux") {
        // Only Linux registers worker reports on this path, so no follow-up
        // is ever enqueued and polling drives exactly the first turn.
        assert_eq!(
            outcome.sent_sessions.len(),
            1,
            "one vendor turn with no follow-up off Linux"
        );
        assert_eq!(str_field(&outcome.tasks[0], "state"), "ASSIGNED");
        assert!(!outcome.tasks[0].contains_key("loopguard"));
        return;
    }
    assert_eq!(
        outcome.sent_sessions.len(),
        4,
        "four vendor turns ran with no leader step"
    );
    let first = &outcome.sent_sessions[0];
    assert!(!first.is_empty(), "session ids are real");
    for session in &outcome.sent_sessions[1..] {
        assert_eq!(
            session, first,
            "every polled hop resumes the same vendor session: {:?}",
            outcome.sent_sessions
        );
    }
    let done = &outcome.tasks[0];
    assert_eq!(str_field(done, "state"), "REPORTED", "the run finishes");
    assert_eq!(str_field(done, "lastTurnOutcome"), "done");
    assert_eq!(guard_u64(done, "hopsUsed"), 4, "four hops consumed");
    assert!(
        !bool_field(done, "blocked"),
        "completion never parks the task as blocked"
    );
    assert_eq!(
        outcome.followups.len(),
        3,
        "three follow-ups were enqueued and consumed: {:?}",
        outcome.followups
    );
}

#[test]
fn claimed_turns_record_ledger_outcomes_per_turn() {
    // Every turn settles through the installed claim path, so each ledger
    // end carries the machine outcome next to the transport-level Done.
    // Reverting the outcome recording (host_turn.rs `turn_outcome`) leaves
    // the ends unset and fails the assertions below.
    use wefton_contracts::stall_zero::TurnOutcomeV1;
    let dir = wefton_testkit::TempDir::new("wf-loopguard-claimed");
    let outcome = research_claimed_report_turns(
        Arc::new(FsStub),
        dir.join("data"),
        "worker",
        "t1",
        &[
            partial("build-one", "scaffolding up"),
            partial("build-two", "half the cases pass"),
            partial("build-three", "all but one pass"),
            format!(
                "TASK_REPORT t1: COMPLETE tip={}\n  CHECK final: exit 0",
                "a".repeat(40)
            ),
        ],
        real_sink,
    );
    assert_eq!(outcome.turns.len(), 4, "four claimed turns ran");
    assert_eq!(
        outcome.sent_sessions.len(),
        4,
        "four vendor turns ran with no leader step"
    );
    let expected = [
        TurnOutcomeV1::Partial,
        TurnOutcomeV1::Partial,
        TurnOutcomeV1::Partial,
        TurnOutcomeV1::Done,
    ];
    for (index, turn) in outcome.turns.iter().enumerate() {
        assert_eq!(
            turn.end.evidence.turn_outcome,
            Some(expected[index]),
            "turn {index} records its outcome on the ledger end",
        );
        assert!(
            turn.end.evidence.reply_ref.is_some(),
            "turn {index} links its settled reply"
        );
    }
    if cfg!(target_os = "linux") {
        for (index, turn) in outcome.turns.iter().enumerate().take(3) {
            assert_eq!(
                str_field(&turn.task, "lastTurnOutcome"),
                "partial",
                "turn {index} records the partial outcome on the task row"
            );
            assert_eq!(
                guard_u64(&turn.task, "hopsUsed"),
                (index + 1) as u64,
                "turn {index} consumes one hop"
            );
        }
        assert_eq!(str_field(&outcome.turns[3].task, "state"), "REPORTED");
    } else {
        for (index, turn) in outcome.turns.iter().enumerate() {
            assert_eq!(
                str_field(&turn.task, "state"),
                "ASSIGNED",
                "turn {index} registers nothing off Linux"
            );
        }
    }
}

fn read_fault_claimed_turns(fault: u8, name: &str) {
    let dir = wefton_testkit::TempDir::new("wf-read-fault-claimed");
    let reply = "TASK_REPORT other: PARTIAL still working".to_string();
    let outcome = research_claimed_report_turns_with_read_fault(
        Arc::new(FsStub),
        dir.join("data"),
        "worker",
        "t1",
        &[reply.clone(), reply.clone()],
        real_sink,
        fault,
    );
    assert_eq!(
        outcome.sent_sessions.len(),
        2,
        "a persistent fault must not block the next vendor turn"
    );
    assert_eq!(
        outcome.read_fault_hits, 2,
        "fault was injected after each answer"
    );
    assert_eq!(
        outcome.settled_replies.len(),
        2,
        "one settled reply per turn"
    );
    for row in &outcome.settled_replies {
        assert_eq!(
            row.fields.get("reply"),
            Some(&JsonValue::String(reply.clone()))
        );
    }
    assert_eq!(outcome.read_audits.len(), 2, "one audit per failed read");
    for row in &outcome.read_audits {
        let JsonValue::Object(data) = row else {
            panic!("audit data")
        };
        assert_eq!(data.get("read"), Some(&JsonValue::String(name.into())));
        assert_eq!(
            data.get("status"),
            Some(&JsonValue::String("not known".into()))
        );
    }
    assert!(
        outcome
            .turns
            .iter()
            .all(|turn| turn.end.evidence.turn_outcome.is_none())
    );
}

#[test]
fn read_fault_host_turn_open_task_count_settles_and_starts_next() {
    read_fault_claimed_turns(1, "open_task_count");
}

#[test]
fn read_fault_host_turn_task_description_settles_and_starts_next() {
    read_fault_claimed_turns(2, "task_description");
}

#[test]
fn read_fault_host_turn_task_exists_settles_and_starts_next() {
    read_fault_claimed_turns(3, "task_exists");
}

#[test]
fn lock_timeout_consumes_no_hop_and_the_next_turn_retries() {
    let dir = wefton_testkit::TempDir::new("wf-loopguard-lock");
    let outcome = research_production_report_turns_lenient(
        Arc::new(FsStub),
        dir.join("data"),
        "worker",
        "t1",
        &[
            partial("build-one", "scaffolding up"),
            partial("build-two", "half the cases pass"),
            partial("build-three", "all but one pass"),
            format!(
                "TASK_REPORT t1: COMPLETE tip={}\n  CHECK final: exit 0",
                "a".repeat(40)
            ),
        ],
        &[false, true, false, false],
        real_sink,
        "research brief",
    );
    assert_eq!(outcome.turns.len(), 4);
    assert!(outcome.turns[0].ok);
    assert!(
        !outcome.turns[1].ok,
        "the lock-timeout turn fails instead of recording"
    );
    assert!(outcome.turns[2].ok, "the next turn retries without reset");
    assert!(outcome.turns[3].ok);
    assert_eq!(outcome.sent_sessions.len(), 4, "four vendor turns ran");
    if !cfg!(target_os = "linux") {
        // Only Linux registers worker reports on this path, so there is no
        // hop record to advance; the turns still run, fail, and retry.
        for (index, turn) in outcome.turns.iter().enumerate() {
            assert_eq!(
                str_field(&turn.task, "state"),
                "ASSIGNED",
                "turn {index} registers nothing off Linux"
            );
            assert!(
                !turn.task.contains_key("loopguard"),
                "no guard record off Linux: {:?}",
                turn.task
            );
        }
        assert!(
            outcome.followups.is_empty(),
            "no follow-ups off Linux: {:?}",
            outcome.followups
        );
        return;
    }
    let hops: Vec<u64> = outcome
        .turns
        .iter()
        .map(|turn| guard_u64(&turn.task, "hopsUsed"))
        .collect();
    assert_eq!(
        hops,
        [1, 1, 2, 3],
        "the failed environment turn consumes no hop"
    );
    assert_eq!(
        str_field(&outcome.turns[1].task, "lastTurnOutcome"),
        "partial",
        "the failed turn leaves the recorded outcome alone"
    );
    assert_eq!(
        str_field(&outcome.turns[3].task, "state"),
        "REPORTED",
        "the retried task still completes"
    );
    // Only the recorded turns enqueue follow-ups: the lock-timeout turn
    // leaves no follow-up behind, the two partials do, the completion ends it.
    assert_eq!(
        outcome.followups.len(),
        2,
        "the failed turn enqueues no follow-up: {:?}",
        outcome.followups
    );
}

#[test]
fn a_mistyped_label_is_admitted_through_a_real_turn() {
    // The typo path end to end: the session caller derives the scope from
    // the store (the label names no other task, the seat holds exactly the
    // bound task), the classifier admits the reply, the stored task state
    // carries the normalized bound id, and the audit keeps the label as it
    // was written. Breaking the seat count or the other-task lookup in the
    // session caller fails the assertions below.
    let dir = wefton_testkit::TempDir::new("wf-loopguard-typo-turn");
    let tip = "b".repeat(40);
    let bound = "task_0123456789abcdef0123456789abcdef";
    let typo = "task_0123456789abcdef0123456789abcdee";
    let reply = format!("work\nTASK_REPORT {typo}: COMPLETE done tip={tip}\n  CHECK cargo: exit 0");
    let outcome = research_production_report_turns(
        Arc::new(FsStub),
        dir.join("data"),
        "worker",
        bound,
        &[reply],
        real_sink,
    );
    assert_eq!(outcome.tasks.len(), 1, "one worker turn ran");
    assert_eq!(
        outcome.settled_replies.len(),
        1,
        "the turn settled the scripted reply"
    );
    assert!(
        outcome.settled_replies[0].contains(&format!("TASK_REPORT {typo}:")),
        "the settled reply is the scripted one: {:?}",
        outcome.settled_replies
    );
    if !cfg!(target_os = "linux") {
        // Only Linux classifies worker replies on this path, so `run_host`
        // leaves the task row alone here; the turn still runs and settles.
        assert_eq!(str_field(&outcome.tasks[0], "state"), "ASSIGNED");
        return;
    }
    let task = &outcome.tasks[0];
    assert_eq!(
        str_field(task, "state"),
        "REPORTED",
        "the mistyped report is filed against the bound task: {task:?}"
    );
    let summary = str_field(task, "summary");
    assert!(
        summary.contains(&format!("TASK_REPORT {bound}:")),
        "the stored report names the bound task: {summary}"
    );
    assert!(
        !summary.contains(&format!("TASK_REPORT {typo}:")),
        "the mistyped label is replaced before downstream reads it: {summary}"
    );
    assert!(
        !summary.contains("wefton-written-label:"),
        "the stored report carries no label trailer: {summary}"
    );
    assert!(
        outcome.audits.iter().any(|action| action == "task.report"),
        "the filing is audited: {:?}",
        outcome.audits
    );
    let written = outcome.audit_data.iter().find_map(|(action, data)| {
        if action == "task.report" {
            match data {
                JsonValue::Object(fields) => match fields.get("writtenLabel") {
                    Some(JsonValue::String(label)) => Some(label.clone()),
                    _ => None,
                },
                _ => None,
            }
        } else {
            None
        }
    });
    assert_eq!(
        written.as_deref(),
        Some(typo),
        "the task.report audit carries the label as written: {:?}",
        outcome.audit_data
    );
    assert!(
        !outcome
            .audits
            .iter()
            .any(|action| action == "worker.report_unregistered"),
        "nothing about the admitted typo is refused: {:?}",
        outcome.audits
    );
    assert!(
        outcome.followups.is_empty(),
        "a completion enqueues no follow-up: {:?}",
        outcome.followups
    );
}

#[test]
fn a_report_naming_another_task_is_refused_through_a_real_turn() {
    // Cross-task filing is refused end to end: the store holds the bound
    // task (whose description names the peer) and the peer task, the reply
    // names the peer, and the session refuses it before any filing. Neither
    // task row moves to REPORTED and the refusal is recorded.
    let dir = wefton_testkit::TempDir::new("wf-loopguard-cross-task");
    let peer = "t2";
    let description = format!("Coordinate with {peer}, then finish.");
    let tip = "b".repeat(40);
    let reply = format!("work\nTASK_REPORT {peer}: COMPLETE done tip={tip}\n  CHECK cargo: exit 0");
    let outcome = research_production_report_turns_described_with_peers(
        Arc::new(FsStub),
        dir.join("data"),
        "worker",
        "t1",
        &description,
        &[peer],
        &[reply],
        real_sink,
    );
    assert_eq!(outcome.tasks.len(), 1, "one worker turn ran");
    assert_eq!(
        outcome.settled_replies.len(),
        1,
        "the turn settled the scripted reply"
    );
    if !cfg!(target_os = "linux") {
        // Only Linux classifies worker replies on this path, so `run_host`
        // leaves the task rows alone here; the turn still runs and settles.
        assert_eq!(str_field(&outcome.tasks[0], "state"), "ASSIGNED");
        return;
    }
    let task = &outcome.tasks[0];
    assert_eq!(
        str_field(task, "state"),
        "ASSIGNED",
        "the report for another task is not filed against the bound task: {task:?}"
    );
    assert!(
        !task.contains_key("summary"),
        "no report summary is stored on the bound task: {task:?}"
    );
    assert_eq!(outcome.peer_tasks.len(), 1, "the peer task is still stored");
    assert_eq!(
        str_field(&outcome.peer_tasks[0], "state"),
        "ASSIGNED",
        "the peer task is untouched: {:?}",
        outcome.peer_tasks[0]
    );
    assert!(
        !outcome.peer_tasks[0].contains_key("summary"),
        "no report summary is stored on the peer task: {:?}",
        outcome.peer_tasks[0]
    );
    // Routing stays as on main: the report line names its task, so the turn
    // is about the peer; the peer belongs to another seat, so the guard
    // refuses it with a turn-continuation for the peer, never booked on it.
    assert_eq!(
        outcome.continuations.len(),
        1,
        "the cross-task refusal is recorded once: {:?}",
        outcome.continuations
    );
    assert!(
        !outcome
            .audits
            .iter()
            .any(|action| action == "worker.report_unregistered"),
        "a named-task refusal leaves no worker unregistered record: {:?}",
        outcome.audits
    );
    assert!(
        !outcome.audits.iter().any(|action| action == "task.report"),
        "no completion is registered for the cross-task report: {:?}",
        outcome.audits
    );
    assert!(
        outcome.followups.is_empty(),
        "a refused report enqueues no follow-up: {:?}",
        outcome.followups
    );
}

#[test]
fn a_mistyped_partial_stays_open_through_a_real_turn() {
    // A mistyped PARTIAL is admitted for the bound task and filed as a
    // partial, not a completion: the task stays open, the stored partial
    // carries the normalized bound id, and the written label is retained
    // separately.
    let dir = wefton_testkit::TempDir::new("wf-loopguard-typo-partial");
    let bound = "task_0123456789abcdef0123456789abcdef";
    let typo = "task_0123456789abcdef0123456789abcdee";
    let reply =
        format!("half done\nTASK_REPORT {typo}: PARTIAL no toolchain\n  CHECK cargo: exit 0");
    let outcome = research_production_report_turns(
        Arc::new(FsStub),
        dir.join("data"),
        "worker",
        bound,
        &[reply],
        real_sink,
    );
    assert_eq!(outcome.tasks.len(), 1, "one worker turn ran");
    if !cfg!(target_os = "linux") {
        assert_eq!(str_field(&outcome.tasks[0], "state"), "ASSIGNED");
        return;
    }
    let task = &outcome.tasks[0];
    assert_eq!(
        str_field(task, "state"),
        "ASSIGNED",
        "a mistyped PARTIAL leaves the task open: {task:?}"
    );
    let partial = task
        .get("partialReport")
        .and_then(|value| match value {
            JsonValue::Object(fields) => fields.get("summary").cloned(),
            _ => None,
        })
        .and_then(|value| match value {
            JsonValue::String(summary) => Some(summary),
            _ => None,
        })
        .unwrap_or_default();
    assert!(
        partial.contains(&format!("TASK_REPORT {bound}:")),
        "the stored partial names the bound task: {partial}"
    );
    assert!(
        !partial.contains(&format!("TASK_REPORT {typo}:")),
        "the mistyped label is replaced before downstream reads it: {partial}"
    );
    assert!(
        !partial.contains("wefton-written-label:"),
        "the stored partial carries no label trailer: {partial}"
    );
    assert!(
        outcome
            .audits
            .iter()
            .any(|action| action == "task.report_partial"),
        "the partial filing is audited: {:?}",
        outcome.audits
    );
    assert!(
        !outcome.audits.iter().any(|action| action == "task.report"),
        "no completion is registered for the partial: {:?}",
        outcome.audits
    );
}

#[test]
fn a_mistyped_complete_audit_carries_the_written_label_through_a_real_turn() {
    // The accepted COMPLETE is stored normalized to the bound task id while
    // the task.report audit event's writtenLabel keeps the typo.
    let dir = wefton_testkit::TempDir::new("wf-loopguard-typo-audit");
    let tip = "c".repeat(40);
    let bound = "task_0123456789abcdef0123456789abcdef";
    let typo = "task_0123456789abcdef0123456789abcdee";
    let reply = format!("work\nTASK_REPORT {typo}: COMPLETE done tip={tip}\n  CHECK cargo: exit 0");
    let outcome = research_production_report_turns(
        Arc::new(FsStub),
        dir.join("data"),
        "worker",
        bound,
        &[reply],
        real_sink,
    );
    assert_eq!(outcome.tasks.len(), 1, "one worker turn ran");
    if !cfg!(target_os = "linux") {
        assert_eq!(str_field(&outcome.tasks[0], "state"), "ASSIGNED");
        return;
    }
    assert_eq!(str_field(&outcome.tasks[0], "state"), "REPORTED");
    let summary = str_field(&outcome.tasks[0], "summary");
    assert!(
        summary.contains(&format!("TASK_REPORT {bound}:")),
        "the stored report names the bound task: {summary}"
    );
    assert!(
        !summary.contains(&format!("TASK_REPORT {typo}:")),
        "the mistyped label is replaced before downstream reads it: {summary}"
    );
    let written = outcome.audit_data.iter().find_map(|(action, data)| {
        if action == "task.report" {
            match data {
                JsonValue::Object(fields) => match fields.get("writtenLabel") {
                    Some(JsonValue::String(label)) => Some(label.clone()),
                    _ => None,
                },
                _ => None,
            }
        } else {
            None
        }
    });
    assert_eq!(
        written.as_deref(),
        Some(typo),
        "the task.report audit carries the label as written: {:?}",
        outcome.audit_data
    );
}

#[test]
fn a_mistyped_label_with_two_open_tasks_is_refused_through_a_real_turn() {
    // Both tasks belong to the same seat, so the seat holds two open tasks.
    // The reply carries a one-character typo of the bound id: with two open
    // tasks the typo rule refuses it and neither row moves to REPORTED.
    let dir = wefton_testkit::TempDir::new("wf-loopguard-cross-task-same-seat");
    let bound = "task_0123456789abcdef0123456789abcdef";
    let typo = "task_0123456789abcdef0123456789abcdee";
    let peer = "t2";
    let description = "Finish the bound work.";
    let tip = "d".repeat(40);
    let reply = format!("work\nTASK_REPORT {typo}: COMPLETE done tip={tip}\n  CHECK cargo: exit 0");
    let outcome = research_production_report_turns_described_with_same_seat_peers(
        Arc::new(FsStub),
        dir.join("data"),
        "worker",
        bound,
        description,
        &[peer],
        &[reply],
        real_sink,
    );
    assert_eq!(outcome.tasks.len(), 1, "one worker turn ran");
    if !cfg!(target_os = "linux") {
        assert_eq!(str_field(&outcome.tasks[0], "state"), "ASSIGNED");
        return;
    }
    assert_eq!(
        str_field(&outcome.tasks[0], "state"),
        "ASSIGNED",
        "the bound task stays open: {:?}",
        outcome.tasks[0]
    );
    assert!(
        !outcome.tasks[0].contains_key("summary"),
        "no report summary is stored on the bound task: {:?}",
        outcome.tasks[0]
    );
    assert_eq!(outcome.peer_tasks.len(), 1, "the peer task is still stored");
    assert_eq!(
        str_field(&outcome.peer_tasks[0], "state"),
        "ASSIGNED",
        "the same-seat peer is untouched: {:?}",
        outcome.peer_tasks[0]
    );
    assert!(
        !outcome.peer_tasks[0].contains_key("summary"),
        "no report summary is stored on the peer task: {:?}",
        outcome.peer_tasks[0]
    );
    assert!(
        outcome
            .audits
            .iter()
            .any(|action| action == "worker.report_unregistered"),
        "the typo with two open tasks is refused: {:?}",
        outcome.audits
    );
    assert!(
        !outcome.audits.iter().any(|action| action == "task.report"),
        "no completion is registered on either task: {:?}",
        outcome.audits
    );
}

fn audit_written_label(
    outcome: &crate::u_role_dispatch_host::ProductionReportOutcome,
    action: &str,
) -> Option<String> {
    outcome.audit_data.iter().find_map(|(act, data)| {
        if act == action {
            match data {
                JsonValue::Object(fields) => match fields.get("writtenLabel") {
                    Some(JsonValue::String(label)) => Some(label.clone()),
                    _ => None,
                },
                _ => None,
            }
        } else {
            None
        }
    })
}

fn audit_has_written_label_key(
    outcome: &crate::u_role_dispatch_host::ProductionReportOutcome,
    action: &str,
) -> bool {
    outcome.audit_data.iter().any(|(act, data)| {
        act == action
            && matches!(data, JsonValue::Object(fields) if fields.contains_key("writtenLabel"))
    })
}

#[test]
fn a_mistyped_partial_audit_carries_the_written_label_through_a_real_turn() {
    // A mistyped PARTIAL is filed open against the bound task while the
    // task.report_partial audit event keeps the label as it was written.
    let dir = wefton_testkit::TempDir::new("wf-loopguard-partial-audit");
    let bound = "task_0123456789abcdef0123456789abcdef";
    let typo = "task_0123456789abcdef0123456789abcdee";
    let reply =
        format!("half done\nTASK_REPORT {typo}: PARTIAL no toolchain\n  CHECK cargo: exit 0");
    let outcome = research_production_report_turns(
        Arc::new(FsStub),
        dir.join("data"),
        "worker",
        bound,
        &[reply],
        real_sink,
    );
    assert_eq!(outcome.tasks.len(), 1, "one worker turn ran");
    if !cfg!(target_os = "linux") {
        assert_eq!(str_field(&outcome.tasks[0], "state"), "ASSIGNED");
        return;
    }
    assert_eq!(str_field(&outcome.tasks[0], "state"), "ASSIGNED");
    assert_eq!(
        audit_written_label(&outcome, "task.report_partial").as_deref(),
        Some(typo),
        "the task.report_partial audit carries the label as written: {:?}",
        outcome.audit_data
    );
}

#[test]
fn a_mistyped_blocked_audit_carries_the_written_label_through_a_real_turn() {
    // A mistyped PARTIAL BLOCKED is filed as the bound task's blocker while
    // the task.report_partial audit event keeps the label as it was written.
    let dir = wefton_testkit::TempDir::new("wf-loopguard-blocked-audit");
    let bound = "task_0123456789abcdef0123456789abcdef";
    let typo = "task_0123456789abcdef0123456789abcdee";
    let reply = format!(
        "waiting on access\nTASK_REPORT {typo}: PARTIAL BLOCKED need a decision\n  CHECK cargo: exit 0"
    );
    let outcome = research_production_report_turns(
        Arc::new(FsStub),
        dir.join("data"),
        "worker",
        bound,
        &[reply],
        real_sink,
    );
    assert_eq!(outcome.tasks.len(), 1, "one worker turn ran");
    if !cfg!(target_os = "linux") {
        assert_eq!(str_field(&outcome.tasks[0], "state"), "ASSIGNED");
        return;
    }
    assert_eq!(str_field(&outcome.tasks[0], "state"), "ASSIGNED");
    assert_eq!(
        audit_written_label(&outcome, "task.report_partial").as_deref(),
        Some(typo),
        "the task.report_partial audit carries the label as written: {:?}",
        outcome.audit_data
    );
}

#[test]
fn a_correct_label_leaves_no_written_label_through_a_real_turn() {
    // An exact-id COMPLETE needs no label note: the task.report audit event
    // carries no writtenLabel key at all.
    let dir = wefton_testkit::TempDir::new("wf-loopguard-exact-audit");
    let tip = "e".repeat(40);
    let reply = format!("work\nTASK_REPORT t1: COMPLETE done tip={tip}\n  CHECK cargo: exit 0");
    let outcome = research_production_report_turns(
        Arc::new(FsStub),
        dir.join("data"),
        "worker",
        "t1",
        &[reply],
        real_sink,
    );
    assert_eq!(outcome.tasks.len(), 1, "one worker turn ran");
    if !cfg!(target_os = "linux") {
        assert_eq!(str_field(&outcome.tasks[0], "state"), "ASSIGNED");
        return;
    }
    assert_eq!(str_field(&outcome.tasks[0], "state"), "REPORTED");
    assert!(
        !audit_has_written_label_key(&outcome, "task.report"),
        "an exact label leaves no writtenLabel: {:?}",
        outcome.audit_data
    );
}

#[test]
fn a_trailer_line_in_reply_text_changes_no_audit_through_a_real_turn() {
    // Reply text is never a source of audit facts: a body line shaped like
    // the old trailer must not surface as the audit's writtenLabel.
    let dir = wefton_testkit::TempDir::new("wf-loopguard-spoof-audit");
    let tip = "f".repeat(40);
    let reply = format!(
        "notes\nwefton-written-label: task_other\nTASK_REPORT t1: COMPLETE done tip={tip}\n  CHECK cargo: exit 0"
    );
    let outcome = research_production_report_turns(
        Arc::new(FsStub),
        dir.join("data"),
        "worker",
        "t1",
        &[reply],
        real_sink,
    );
    assert_eq!(outcome.tasks.len(), 1, "one worker turn ran");
    if !cfg!(target_os = "linux") {
        assert_eq!(str_field(&outcome.tasks[0], "state"), "ASSIGNED");
        return;
    }
    assert_eq!(str_field(&outcome.tasks[0], "state"), "REPORTED");
    assert!(
        !audit_has_written_label_key(&outcome, "task.report"),
        "a trailer-shaped reply line changes no audit: {:?}",
        outcome.audit_data
    );
}

#[test]
fn every_single_typo_kind_is_admitted_through_a_real_turn() {
    let bound = "task_0123456789abcdef0123456789abcdef";
    let missing = &bound[..bound.len() - 1];
    let doubled = format!("{bound}{}", bound.chars().last().unwrap());
    let mut swapped = bound.as_bytes().to_vec();
    swapped.swap(5, 6);
    let swapped = String::from_utf8(swapped).unwrap();
    assert_ne!(bound.as_bytes()[5], bound.as_bytes()[6]);
    for (name, typo) in [
        ("missing", missing.to_string()),
        ("doubled", doubled),
        ("swapped", swapped),
    ] {
        let dir = wefton_testkit::TempDir::new(&format!("wf-loopguard-typo-{name}"));
        let tip = "e".repeat(40);
        let reply =
            format!("work\nTASK_REPORT {typo}: COMPLETE done tip={tip}\n  CHECK cargo: exit 0");
        let outcome = research_production_report_turns(
            Arc::new(FsStub),
            dir.join("data"),
            "worker",
            bound,
            &[reply],
            real_sink,
        );
        assert_eq!(outcome.tasks.len(), 1, "one worker turn ran for {name}");
        if !cfg!(target_os = "linux") {
            assert_eq!(str_field(&outcome.tasks[0], "state"), "ASSIGNED");
            continue;
        }
        assert_eq!(
            str_field(&outcome.tasks[0], "state"),
            "REPORTED",
            "a {name} typo is filed against the bound task: {:?}",
            outcome.tasks[0]
        );
        assert_eq!(
            audit_written_label(&outcome, "task.report").as_deref(),
            Some(typo.as_str()),
            "the {name} audit carries the label as written: {:?}",
            outcome.audit_data
        );
    }
}

#[test]
fn two_changes_and_other_forms_are_refused_through_a_real_turn() {
    let bound = "task_0123456789abcdef0123456789abcdef";
    let mut two = bound.as_bytes().to_vec();
    for at in [10usize, 20usize] {
        two[at] = if two[at] == b'0' { b'1' } else { b'0' };
    }
    let two = String::from_utf8(two).unwrap();
    for (name, label) in [
        ("two-changes", two),
        ("other-form", "other-row".to_string()),
        ("short", "task_short".to_string()),
        ("trailing-space", format!("{bound} ")),
        ("trailing-tab", format!("{bound}\t")),
    ] {
        let dir = wefton_testkit::TempDir::new(&format!("wf-loopguard-refuse-{name}"));
        let tip = "e".repeat(40);
        let reply =
            format!("work\nTASK_REPORT {label}: COMPLETE done tip={tip}\n  CHECK cargo: exit 0");
        let outcome = research_production_report_turns(
            Arc::new(FsStub),
            dir.join("data"),
            "worker",
            bound,
            &[reply],
            real_sink,
        );
        assert_eq!(outcome.tasks.len(), 1, "one worker turn ran for {name}");
        if !cfg!(target_os = "linux") {
            assert_eq!(str_field(&outcome.tasks[0], "state"), "ASSIGNED");
            continue;
        }
        assert_eq!(
            str_field(&outcome.tasks[0], "state"),
            "ASSIGNED",
            "{name} {label:?} stays assigned: {:?}",
            outcome.tasks[0]
        );
        assert!(
            outcome
                .audits
                .iter()
                .any(|action| action == "worker.report_unregistered"),
            "{name} leaves a visible refusal: {:?}",
            outcome.audits
        );
        assert!(
            !outcome.audits.iter().any(|action| action == "task.report"),
            "{name} registers no completion: {:?}",
            outcome.audits
        );
    }
}

// ===== Killer and gap-fill tests (review handover) =====

fn breakp1_flip_last(id: &str) -> String {
    let mut typo = id.to_string();
    let last = typo.pop().unwrap();
    typo.push(if last == '0' { '1' } else { '0' });
    typo
}

#[test]
fn breakp1_task_form_peer_one_away_is_refused_through_a_real_turn() {
    // The label is one typo away from the bound id AND the exact id of a
    // peer task on another seat: the global lookup must refuse it.
    let dir = wefton_testkit::TempDir::new("wf-loopguard-probe-collision");
    let bound = "task_0123456789abcdef0123456789abcdef";
    let peer = breakp1_flip_last(bound);
    let tip = "b".repeat(40);
    for (kind, reply) in [
        (
            "COMPLETE",
            format!("work\nTASK_REPORT {peer}: COMPLETE done tip={tip}\n  CHECK cargo: exit 0"),
        ),
        (
            "PARTIAL",
            format!("half\nTASK_REPORT {peer}: PARTIAL halfway\n  CHECK cargo: exit 0"),
        ),
        (
            "BLOCKED",
            format!("half\nTASK_REPORT {peer}: PARTIAL BLOCKED waiting\n  CHECK cargo: exit 0"),
        ),
    ] {
        let idir = dir.join(kind);
        let outcome = research_production_report_turns_described_with_peers(
            Arc::new(FsStub),
            idir.join("data"),
            "worker",
            bound,
            "Finish the bound work.",
            &[&peer],
            &[reply],
            real_sink,
        );
        assert_eq!(outcome.tasks.len(), 1, "one worker turn ran for {kind}");
        if !cfg!(target_os = "linux") {
            continue;
        }
        assert_eq!(
            str_field(&outcome.tasks[0], "state"),
            "ASSIGNED",
            "{kind} collision must stay assigned: {:?}",
            outcome.tasks[0]
        );
        assert!(
            !outcome.audits.iter().any(|action| action == "task.report"),
            "{kind} collision registers no completion: {:?}",
            outcome.audits
        );
        assert!(
            !outcome
                .audits
                .iter()
                .any(|action| action == "task.report_partial"),
            "{kind} collision registers no partial: {:?}",
            outcome.audits
        );
    }
}

#[test]
fn breakp1_partial_and_blocked_refusals_through_a_real_turn() {
    let bound = "task_0123456789abcdef0123456789abcdef";
    let mut two = bound.as_bytes().to_vec();
    for at in [10usize, 20usize] {
        two[at] = if two[at] == b'0' { b'1' } else { b'0' };
    }
    let two = String::from_utf8(two).unwrap();
    for (name, label) in [
        ("two-changes", two),
        ("other-form", "other-row".to_string()),
        ("trailing-space", format!("{bound} ")),
        ("trailing-tab", format!("{bound}\t")),
    ] {
        for kind in ["PARTIAL", "BLOCKED"] {
            let dir = wefton_testkit::TempDir::new(&format!("wf-loopguard-probe-{name}-{kind}"));
            let summary = if kind == "PARTIAL" {
                format!("half\nTASK_REPORT {label}: PARTIAL halfway\n  CHECK cargo: exit 0")
            } else {
                format!("half\nTASK_REPORT {label}: PARTIAL BLOCKED waiting\n  CHECK cargo: exit 0")
            };
            let outcome = research_production_report_turns(
                Arc::new(FsStub),
                dir.join("data"),
                "worker",
                bound,
                &[summary],
                real_sink,
            );
            assert_eq!(
                outcome.tasks.len(),
                1,
                "one worker turn ran for {name} {kind}"
            );
            if !cfg!(target_os = "linux") {
                continue;
            }
            assert_eq!(
                str_field(&outcome.tasks[0], "state"),
                "ASSIGNED",
                "{name} {kind} stays assigned: {:?}",
                outcome.tasks[0]
            );
            assert!(
                !outcome.tasks[0].contains_key("partialReport"),
                "{name} {kind} stores no partial: {:?}",
                outcome.tasks[0]
            );
            assert!(
                outcome
                    .audits
                    .iter()
                    .any(|action| action == "worker.report_unregistered"),
                "{name} {kind} leaves a visible refusal: {:?}",
                outcome.audits
            );
        }
    }
}

#[test]
fn breakp1_second_typo_turn_does_not_double_count() {
    // First run books the typo; the identical second run must not book again
    // (the seat holds no open task then) and revision stays 1.
    let dir = wefton_testkit::TempDir::new("wf-loopguard-probe-second-run");
    let bound = "task_0123456789abcdef0123456789abcdef";
    let typo = breakp1_flip_last(bound);
    let tip = "c".repeat(40);
    let reply = format!("work\nTASK_REPORT {typo}: COMPLETE done tip={tip}\n  CHECK cargo: exit 0");
    let outcome = research_production_report_turns(
        Arc::new(FsStub),
        dir.join("data"),
        "worker",
        bound,
        &[reply.clone(), reply],
        real_sink,
    );
    assert_eq!(outcome.tasks.len(), 2, "two worker turns ran");
    if !cfg!(target_os = "linux") {
        return;
    }
    assert_eq!(str_field(&outcome.tasks[0], "state"), "REPORTED");
    assert_eq!(
        str_field(&outcome.tasks[1], "state"),
        "REPORTED",
        "the second run books nothing new: {:?}",
        outcome.tasks[1]
    );
    let reports = outcome
        .audits
        .iter()
        .filter(|action| *action == "task.report")
        .count();
    assert_eq!(
        reports, 1,
        "exactly one completion is registered: {:?}",
        outcome.audits
    );
}

#[test]
fn breakp1_typo_turn_records_ledger_outcome() {
    // The host_turn runner path (claimed turns) derives the same scope: a
    // typo COMPLETE/PARTIAL must carry Done/Partial on its ledger end.
    use wefton_contracts::stall_zero::TurnOutcomeV1;
    let dir = wefton_testkit::TempDir::new("wf-loopguard-probe-ledger");
    let bound = "task_0123456789abcdef0123456789abcdef";
    let typo = breakp1_flip_last(bound);
    let tip = "d".repeat(40);
    let outcome = research_claimed_report_turns(
        Arc::new(FsStub),
        dir.join("data"),
        "worker",
        bound,
        &[
            format!("half\nTASK_REPORT {typo}: PARTIAL halfway\n  CHECK cargo: exit 0"),
            format!("work\nTASK_REPORT {typo}: COMPLETE done tip={tip}\n  CHECK cargo: exit 0"),
        ],
        real_sink,
    );
    assert_eq!(outcome.turns.len(), 2, "two claimed turns ran");
    assert_eq!(
        outcome.turns[0].end.evidence.turn_outcome,
        Some(TurnOutcomeV1::Partial),
        "typo partial records Partial on the ledger end"
    );
    assert_eq!(
        outcome.turns[1].end.evidence.turn_outcome,
        Some(TurnOutcomeV1::Done),
        "typo complete records Done on the ledger end"
    );
}

#[test]
fn breakp1_cross_project_peer_one_away_is_refused_through_a_real_turn() {
    // The label is one typo away from the bound id AND the exact id of a
    // task in ANOTHER project: routing (same-project only) keeps the bound
    // task, so only the global any-project lookup refuses it.
    let dir = wefton_testkit::TempDir::new("wf-loopguard-probe-xproj");
    let bound = "task_0123456789abcdef0123456789abcdef";
    let peer = breakp1_flip_last(bound);
    let tip = "b".repeat(40);
    for (kind, reply) in [
        (
            "COMPLETE",
            format!("work\nTASK_REPORT {peer}: COMPLETE done tip={tip}\n  CHECK cargo: exit 0"),
        ),
        (
            "PARTIAL",
            format!("half\nTASK_REPORT {peer}: PARTIAL halfway\n  CHECK cargo: exit 0"),
        ),
        (
            "BLOCKED",
            format!("half\nTASK_REPORT {peer}: PARTIAL BLOCKED waiting\n  CHECK cargo: exit 0"),
        ),
    ] {
        let outcome = research_production_report_turns_with_cross_project_peer(
            Arc::new(FsStub),
            dir.join(kind).join("data"),
            "worker",
            bound,
            "Finish the bound work.",
            &[],
            &[&peer],
            &[reply],
            real_sink,
        );
        assert_eq!(outcome.tasks.len(), 1, "one worker turn ran for {kind}");
        if !cfg!(target_os = "linux") {
            continue;
        }
        assert_eq!(
            str_field(&outcome.tasks[0], "state"),
            "ASSIGNED",
            "{kind} cross-project collision must stay assigned: {:?}",
            outcome.tasks[0]
        );
        assert!(
            !outcome.audits.iter().any(|action| action == "task.report"),
            "{kind} cross-project collision registers no completion: {:?}",
            outcome.audits
        );
        assert!(
            !outcome
                .audits
                .iter()
                .any(|action| action == "task.report_partial"),
            "{kind} cross-project collision registers no partial: {:?}",
            outcome.audits
        );
    }
}

#[test]
fn breakp1_row_label_and_blank_column_book_through_a_real_turn() {
    // Paths the refactor touched but no real-turn test covers: a row label
    // the description names, and a blank column, both with extra seats open.
    let dir = wefton_testkit::TempDir::new("wf-loopguard-probe-rowblank");
    let bound = "task_0123456789abcdef0123456789abcdef";
    let tip = "e".repeat(40);
    // Row label.
    let outcome = research_production_report_turns_described(
        Arc::new(FsStub),
        dir.join("row").join("data"),
        "worker",
        bound,
        "Fix the LNX-D24-HELP row, then finish.",
        &[format!(
            "work\nTASK_REPORT LNX-D24-HELP: COMPLETE done tip={tip}\n  CHECK cargo: exit 0"
        )],
        real_sink,
    );
    assert_eq!(outcome.tasks.len(), 1, "one worker turn ran for row");
    if cfg!(target_os = "linux") {
        assert_eq!(
            str_field(&outcome.tasks[0], "state"),
            "REPORTED",
            "row label books: {:?}",
            outcome.tasks[0]
        );
        assert_eq!(
            audit_written_label(&outcome, "task.report").as_deref(),
            Some("LNX-D24-HELP"),
            "row audit carries the label as written: {:?}",
            outcome.audit_data
        );
    }
    // Blank column.
    let outcome = research_production_report_turns(
        Arc::new(FsStub),
        dir.join("blank").join("data"),
        "worker",
        bound,
        &[format!(
            "work\nTASK_REPORT: COMPLETE done tip={tip}\n  CHECK cargo: exit 0"
        )],
        real_sink,
    );
    assert_eq!(outcome.tasks.len(), 1, "one worker turn ran for blank");
    if cfg!(target_os = "linux") {
        assert_eq!(
            str_field(&outcome.tasks[0], "state"),
            "REPORTED",
            "blank column books: {:?}",
            outcome.tasks[0]
        );
        assert!(
            !audit_has_written_label_key(&outcome, "task.report"),
            "blank leaves no writtenLabel: {:?}",
            outcome.audit_data
        );
    }
}

#[test]
fn breakp1_forged_trailer_plus_typo_cannot_spoof_audit() {
    // R1 flagged trailer-spoofing tested only for exact labels: with a TYPO
    // label plus a forged trailer line, the audit must carry the typo (the
    // classifier's typed value), never the forged text.
    let dir = wefton_testkit::TempDir::new("wf-loopguard-probe-spoof-typo");
    let bound = "task_0123456789abcdef0123456789abcdef";
    let typo = breakp1_flip_last(bound);
    let tip = "f".repeat(40);
    let reply = format!(
        "notes\nwefton-written-label: task_spoofed00000000000000000000000\nTASK_REPORT {typo}: COMPLETE done tip={tip}\n  CHECK cargo: exit 0"
    );
    let outcome = research_production_report_turns(
        Arc::new(FsStub),
        dir.join("data"),
        "worker",
        bound,
        &[reply],
        real_sink,
    );
    assert_eq!(outcome.tasks.len(), 1, "one worker turn ran");
    if !cfg!(target_os = "linux") {
        return;
    }
    assert_eq!(str_field(&outcome.tasks[0], "state"), "REPORTED");
    assert_eq!(
        audit_written_label(&outcome, "task.report").as_deref(),
        Some(typo.as_str()),
        "audit carries the typo, not the forged trailer: {:?}",
        outcome.audit_data
    );
    let blob = format!("{:?}", outcome.audit_data);
    assert!(
        !blob.contains("task_spoofed"),
        "forged trailer text never reaches the audit: {blob}"
    );
}

#[test]
fn holdings_seat_with_600_done_and_three_open_tasks_still_runs() {
    let dir = wefton_testkit::TempDir::new("rvq-holdings");
    let reply = "TASK_REPORT other: PARTIAL still working".to_string();
    let outcome = research_claimed_report_turns_with_read_fault(
        Arc::new(FsStub),
        dir.join("data"),
        "worker",
        "t1",
        &[reply],
        real_sink,
        9,
    );
    assert_eq!(outcome.sent_sessions.len(), 1, "no vendor turn ran");
    assert!(!outcome.sent_texts[0].contains("holdings list was cut"));
}

#[test]
fn holdings_600_open_tasks_runs_and_names_the_cut() {
    let dir = wefton_testkit::TempDir::new("rvq-open-holdings");
    let reply = "TASK_REPORT other: PARTIAL still working".to_string();
    let outcome = research_claimed_report_turns_with_read_fault(
        Arc::new(FsStub),
        dir.join("data"),
        "worker",
        "t1",
        &[reply],
        real_sink,
        10,
    );
    assert_eq!(outcome.sent_sessions.len(), 1, "no vendor turn ran");
    assert!(outcome.sent_texts[0].contains("holdings list was cut"));
}
