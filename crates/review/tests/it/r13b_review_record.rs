use crate::r13b_agents as agents;
use crate::r13b_history as history;
#[path = "review_copy_fakes.rs"]
mod review_copy_fakes;
use crate::r13b_sessions as sessions;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use review_copy_fakes::extra::attach;
use review_copy_fakes::*;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_review::review_record::{
    RecordRequest, ReviewRecorder, StoredReview, record_review, review_recorder, route_fail,
};
use wefton_review::review_verify_cli::{
    ReviewFreshness, VerifyRequest, VerifyStatus, review_cli, verify_exit_code, verify_reviews,
};
use wefton_review_rules::review_directives::{CheckLine, Verdict, rework_request_key};
use wefton_state_ports::store::{InsertRecord, StatePorts, StorePort};

const PROJECT: &str = "test-project";
const TASK: &str = "task_1";

fn s(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn n(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn obj(pairs: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

fn artifact() -> JsonValue {
    obj(vec![
        ("format", n(2)),
        ("head", s("h1")),
        ("diffSha256", s("d1")),
    ])
}

fn reason_of(error: &WeftonError) -> String {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason.clone(),
        _ => String::new(),
    }
}

fn field(record: &wefton_state_ports::store::StoredRecord, key: &str) -> JsonValue {
    record.fields.get(key).cloned().unwrap_or(JsonValue::Null)
}

fn task_record(state: &Arc<FakeState>, id: &str) -> wefton_state_ports::store::StoredRecord {
    state
        .store
        .get("tasks", id)
        .expect("read")
        .expect("task exists")
}

fn seed_task(state: &Arc<FakeState>, round: u64, extra: Vec<(&str, JsonValue)>) {
    let mut fields: BTreeMap<String, JsonValue> = BTreeMap::new();
    for (key, value) in [
        ("projectId", s(PROJECT)),
        ("creator", s("lead")),
        ("assignee", s("worker")),
        ("state", s("REPORTED")),
        ("reportRevision", n(1)),
        ("mod", wefton_mods::core::builtin_selection().to_json()),
        ("reviewerAgentId", s("rev")),
        ("reworkRound", n(round)),
        ("reviews", JsonValue::Array(Vec::new())),
    ] {
        fields.insert(key.to_string(), value);
    }
    for (key, value) in extra {
        fields.insert(key.to_string(), value);
    }
    state
        .store
        .insert(
            "tasks",
            &InsertRecord {
                id: TASK.to_string(),
                fields,
            },
        )
        .expect("seed task");
}

struct Seed<'a> {
    id: &'a str,
    from: &'a str,
    seq: u64,
    model: &'a str,
    artifact: JsonValue,
}

fn seed_request_with(state: &Arc<FakeState>, seed: Seed<'_>) {
    let body = obj(vec![
        ("kind", s("review_request")),
        ("taskId", s(TASK)),
        ("reportRevision", n(1)),
        ("model", s(seed.model)),
        ("artifact", seed.artifact),
    ]);
    let fields: BTreeMap<String, JsonValue> = [
        ("project_id", s(PROJECT)),
        ("to", s("rev")),
        ("from", s(seed.from)),
        ("type", s("QUESTION")),
        ("body", body),
        ("seq", n(seed.seq)),
        ("delivery_state", s("DELIVERED")),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    state
        .store
        .insert(
            "messages",
            &InsertRecord {
                id: seed.id.to_string(),
                fields,
            },
        )
        .expect("seed request");
}

fn seed_request(state: &Arc<FakeState>) {
    seed_request_with(
        state,
        Seed {
            id: "msg_req1",
            from: "lead",
            seq: 1,
            model: "model-x",
            artifact: artifact(),
        },
    );
}

fn fake_agents(worktree: Option<&str>) -> Arc<agents::FakeAgents> {
    let mut map = BTreeMap::new();
    map.insert(
        "rev".to_string(),
        obj(vec![
            ("name", s("Reviewer")),
            ("model", s("model-x")),
            ("runtimePluginId", s("openai.codex")),
        ]),
    );
    let mut worker = vec![
        ("name", s("Worker")),
        ("runtimePluginId", s("anthropic.cli")),
    ];
    if let Some(path) = worktree {
        worker.push(("worktree", s(path)));
    }
    map.insert("worker".to_string(), obj(worker));
    Arc::new(agents::FakeAgents {
        agents: map,
        leader: Some("lead".to_string()),
        members: BTreeMap::new(),
    })
}

fn recorder_over(state: &Arc<FakeState>) -> ReviewRecorder {
    let ports: Arc<dyn StatePorts> = state.clone();
    let copies = Arc::new(copies_of(state));
    review_recorder(ports, fake_agents(None), copies).with_clock(Arc::new(FakeClock))
}

fn record_request(verdict: Verdict, summary: &str) -> RecordRequest {
    RecordRequest {
        task_id: TASK.to_string(),
        actor: "agent:rev".to_string(),
        reviewer_agent_id: "rev".to_string(),
        verdict,
        summary: Some(summary.to_string()),
        artifact: Some(artifact()),
        request_message_id: None,
        checks: Some(vec![CheckLine {
            name: "unit".to_string(),
            exit_code: 0,
        }]),
        findings: Vec::new(),
        read_only_review: Some(false),
    }
}

fn messages_to(state: &Arc<FakeState>, to: &str) -> Vec<wefton_state_ports::store::StoredRecord> {
    state
        .store
        .list(
            "messages",
            &|m| matches!(m.fields.get("to"), Some(JsonValue::String(t)) if t == to),
        )
        .expect("list")
}

fn first_review(task: &wefton_state_ports::store::StoredRecord) -> BTreeMap<String, JsonValue> {
    match task.fields.get("reviews") {
        Some(JsonValue::Array(items)) => match items.first() {
            Some(JsonValue::Object(map)) => map.clone(),
            _ => panic!("first review is not an object"),
        },
        _ => panic!("no reviews"),
    }
}

#[test]
fn r13b_record_pass_signed_and_copy_detached() {
    let state = make_state();
    seed_task(&state, 0, vec![]);
    seed_request(&state);
    let (_base, data, work) = setup_tree(&[("a.txt", "x")]);
    let copy = create_ok(&state, &data, &work, "tmp_copy", "rev", 1);
    attach(&state, "tmp_copy", &copy);
    let attached = field(&task_record(&state, "tmp_copy"), "reviewCopy");
    state
        .store
        .update("tasks", TASK, None, &mut |current| {
            current
                .fields
                .insert("reviewCopy".to_string(), attached.clone());
            Ok(Some(current.clone()))
        })
        .expect("attach copy");
    assert!(
        task_record(&state, TASK)
            .fields
            .get("reviewCopy")
            .is_some_and(|v| *v != JsonValue::Null)
    );

    let recorder = recorder_over(&state);
    let outcome =
        record_review(&recorder, &record_request(Verdict::Pass, "looks good")).expect("record");
    let _ = outcome;

    let task = task_record(&state, TASK);
    let review = first_review(&task);
    assert_eq!(review.get("signedBy"), Some(&s("agent:rev")));
    assert_eq!(review.get("model"), Some(&s("model-x")));
    assert_eq!(review.get("verdict"), Some(&s("PASS")));
    assert_eq!(review.get("requestMessageId"), Some(&s("msg_req1")));
    assert_eq!(review.get("reportRevision"), Some(&n(1)));
    assert_eq!(field(&task, "state"), s("REPORTED"));
    assert_eq!(
        field(&task, "reviewCopy"),
        JsonValue::Null,
        "copy detached on the PASS path"
    );
    assert!(!copy.dir.exists(), "copy directory removed");
    rm(&data);
    rm(&work);
}

#[test]
fn r13b_record_fail_routes_rework_round_plus_one() {
    let state = make_state();
    seed_task(
        &state,
        0,
        vec![(
            "description",
            s(
                "Brief\nLIMITS:\nUse only the local fixture.\n\n- Keep the network off.\n\n# DONE\ndeliver",
            ),
        )],
    );
    seed_request(&state);
    state
        .store
        .insert(
            "message-sequences",
            &InsertRecord {
                id: PROJECT.into(),
                fields: BTreeMap::from([("seq".into(), n(80))]),
            },
        )
        .unwrap();
    let recorder = recorder_over(&state);
    record_review(&recorder, &record_request(Verdict::Fail, "missing tests")).expect("record fail");

    let task = task_record(&state, TASK);
    assert_eq!(field(&task, "state"), s("IN_PROGRESS"));
    assert_eq!(field(&task, "reworkRound"), n(1));
    assert_eq!(field(&task, "lastReworkFindings"), s("missing tests"));
    assert_eq!(first_review(&task).get("verdict"), Some(&s("FAIL")));
    let rework = messages_to(&state, "worker");
    assert_eq!(rework.len(), 1, "one rework request");
    assert_eq!(field(&rework[0], "seq"), n(81));
    assert_eq!(
        field(
            &state
                .store
                .get("message-sequences", PROJECT)
                .unwrap()
                .unwrap(),
            "seq"
        ),
        n(81)
    );
    assert!(
        format!("{:?}", rework[0].fields).contains("Keep the network off."),
        "{:?}",
        rework[0].fields
    );
    let review_id = match first_review(&task).get("id") {
        Some(JsonValue::String(id)) => id.clone(),
        other => panic!("recorded review has no id: {other:?}"),
    };
    assert_eq!(
        field(&rework[0], "idempotency_key"),
        s(&rework_request_key(TASK, &review_id))
    );
    assert_eq!(field(&rework[0], "delivery_state"), s("QUEUED"));
    assert_eq!(field(&rework[0], "from"), s("lead"));
    match field(&rework[0], "body") {
        JsonValue::Object(body) => {
            assert_eq!(body.get("round"), Some(&n(1)));
            assert_eq!(body.get("kind"), Some(&s("task_rework")));
        }
        other => panic!("body is {other:?}"),
    }
}

#[test]
fn review_failure_carries_all_limit_list_items() {
    let state = make_state();
    seed_task(
        &state,
        0,
        vec![(
            "description",
            s(
                "Brief\nLIMITS:\n- NO NETWORK:\n  Keep every request local.\n1. KEEP DATA:\n# NEVER DELETE:\n# do not remove user files\n- Preserve the original data.\n\n# DONE\ndeliver",
            ),
        )],
    );
    seed_request(&state);
    record_review(
        &recorder_over(&state),
        &record_request(Verdict::Fail, "fix it"),
    )
    .expect("record fail");
    let rework = messages_to(&state, "worker");
    assert_eq!(rework.len(), 1);
    let text = format!("{:?}", rework[0].fields);
    assert!(text.contains("NO NETWORK:"), "{text}");
    assert!(text.contains("KEEP DATA:"), "{text}");
    assert!(text.contains("NEVER DELETE:"), "{text}");
    assert!(text.contains("do not remove user files"), "{text}");
    assert!(text.contains("Preserve the original data."), "{text}");
    assert!(!text.contains("# DONE"), "{text}");
}

#[test]
fn review_failure_carries_inline_limits_and_constraints() {
    for brief in [
        "GOAL: repair\nLIMITS: keep data safe\nREPORT: done",
        "goal: repair\nconstraints: keep data safe\nreport: done",
    ] {
        let state = make_state();
        seed_task(&state, 0, vec![("brief", s(brief))]);
        seed_request(&state);
        record_review(
            &recorder_over(&state),
            &record_request(Verdict::Fail, "fix it"),
        )
        .expect("record fail");
        let messages = messages_to(&state, "worker");
        assert_eq!(messages.len(), 1);
        let text = format!("{:?}", messages[0].fields);
        assert!(text.contains("keep data safe"), "{text}");
        assert!(!text.contains("REPORT: done"), "{text}");
    }
}

#[test]
fn r13b_route_fail_budget_exhausted_refused() {
    let state = make_state();
    seed_task(&state, 2, vec![]);
    let recorder = recorder_over(&state);
    let review = StoredReview {
        id: format!("{TASK}:rev:1"),
        reviewer_agent_id: "rev".to_string(),
        verdict: Verdict::Fail,
        summary: Some("still wrong".to_string()),
        artifact: None,
        report_revision: 1,
        at: std::time::SystemTime::UNIX_EPOCH,
        checks: Vec::new(),
        read_only_review: false,
    };
    let error = route_fail(&recorder, TASK, &review, 2).expect_err("budget exhausted");
    assert_eq!(error.code, ErrorCode::LimitExceeded);
    assert_eq!(reason_of(&error), "review_rework_limit");
    let task = task_record(&state, TASK);
    assert_eq!(field(&task, "state"), s("REPORTED"), "task stays reported");
    assert_eq!(field(&task, "reworkRound"), n(2), "round unchanged");
    assert_eq!(field(&task, "reworkLimitReached"), JsonValue::Bool(true));
    assert!(
        messages_to(&state, "worker").is_empty(),
        "no rework request sent"
    );
    let notices = messages_to(&state, "lead");
    assert_eq!(notices.len(), 1);
    assert_eq!(field(&notices[0], "type"), s("BLOCKER"));
    let again = route_fail(&recorder, TASK, &review, 2).expect_err("still refused");
    assert_eq!(again.code, ErrorCode::LimitExceeded);
    assert_eq!(messages_to(&state, "lead").len(), 1);
    assert_eq!(
        field(
            &state
                .store
                .get("message-sequences", PROJECT)
                .unwrap()
                .unwrap(),
            "seq"
        ),
        n(1)
    );
}

#[test]
fn r13b_record_idempotent_and_conflict_refused() {
    let state = make_state();
    seed_task(&state, 0, vec![]);
    seed_request(&state);
    let recorder = recorder_over(&state);

    let mut forged = record_request(Verdict::Pass, "fine");
    forged.actor = "agent:worker".to_string();
    let error = record_review(&recorder, &forged).expect_err("signature mismatch");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(reason_of(&error), "reviewer_signature_mismatch");

    record_review(&recorder, &record_request(Verdict::Pass, "fine")).expect("first");
    record_review(&recorder, &record_request(Verdict::Pass, "fine"))
        .expect("identical record is idempotent");
    let task = task_record(&state, TASK);
    match task.fields.get("reviews") {
        Some(JsonValue::Array(items)) => {
            assert_eq!(items.len(), 1, "one verdict per reviewer and revision")
        }
        other => panic!("reviews is {other:?}"),
    }

    let error = record_review(&recorder, &record_request(Verdict::Fail, "no, broken"))
        .expect_err("conflicting verdict");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(reason_of(&error), "review_conflict");
    assert_eq!(field(&task_record(&state, TASK), "state"), s("REPORTED"));

    let mut own = record_request(Verdict::Pass, "mine");
    own.actor = "agent:worker".to_string();
    own.reviewer_agent_id = "worker".to_string();
    let error = record_review(&recorder, &own).expect_err("assignee cannot review");
    assert_eq!(reason_of(&error), "reviewer_is_assignee");
}

fn git_route(diff: Arc<Mutex<String>>) -> history::Route {
    git_route_with(diff, "", None)
}

fn git_route_with(
    diff: Arc<Mutex<String>>,
    others: &'static str,
    commits: Option<String>,
) -> history::Route {
    Arc::new(move |command, argv| {
        let line = argv.join(" ");
        if command != "git" {
            return history::Reply::Exit(1, String::new());
        }
        if line.contains("rev-parse HEAD") {
            history::Reply::Exit(0, "abc123\n".to_string())
        } else if let Some(listed) = commits.as_ref()
            && line.contains("rev-list")
        {
            history::Reply::Exit(0, listed.clone())
        } else if line.contains("--name-only")
            || (commits.is_some()
                && ["clone", "checkout", "--quiet"]
                    .iter()
                    .any(|word| line.contains(word)))
        {
            history::Reply::Exit(0, String::new())
        } else if line.contains("--binary") {
            history::Reply::Exit(0, diff.lock().expect("diff").clone())
        } else if line.contains("ls-files") {
            history::Reply::Exit(0, others.to_string())
        } else {
            history::Reply::Exit(1, String::new())
        }
    })
}

fn verify_with(
    state: &Arc<FakeState>,
    worktree: Option<&str>,
    diff: Arc<Mutex<String>>,
) -> wefton_review::review_verify_cli::VerifyResult {
    verify_route(state, worktree, git_route(diff))
}

fn verify_route(
    state: &Arc<FakeState>,
    worktree: Option<&str>,
    route: history::Route,
) -> wefton_review::review_verify_cli::VerifyResult {
    let ports: Arc<dyn StatePorts> = state.clone();
    let cli = review_cli(
        ports,
        fake_agents(worktree),
        Arc::new(sessions::StubSessions),
        history::history_over(route),
        Arc::new(copies_of(state)),
    );
    verify_reviews(
        &cli,
        &VerifyRequest {
            task_id: TASK.to_string(),
            project_id: Some(PROJECT.to_string()),
            actor: "human:alex".to_string(),
        },
    )
    .expect("verify never errors on an unreadable tree")
}

#[test]
fn r13b_verify_fresh_stale_unavailable_exit_codes() {
    let tree = fresh_dir("r13b-verify");
    let tree_text = tree.to_string_lossy().into_owned();
    let diff = Arc::new(Mutex::new("diff one".to_string()));

    let probe = history::history_over(git_route(diff.clone()));
    let recorded = wefton_review::review_history::artifact_fingerprint(
        &probe,
        &tree,
        None,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("probe fingerprint");
    let review = obj(vec![
        ("id", s("task_1:rev:1")),
        ("reviewerAgentId", s("rev")),
        ("verdict", s("PASS")),
        ("reportRevision", n(1)),
        ("artifact", recorded),
    ]);
    let state = make_state();
    seed_task(&state, 0, vec![("reviews", JsonValue::Array(vec![review]))]);

    let fresh = verify_with(&state, Some(&tree_text), diff.clone());
    assert_eq!(fresh.status, VerifyStatus::Fresh);
    assert_eq!(fresh.reviews[0].status, ReviewFreshness::Fresh);
    assert_eq!(verify_exit_code(fresh.status), 0);

    *diff.lock().expect("diff") = "diff two".to_string();
    let stale = verify_with(&state, Some(&tree_text), diff.clone());
    assert_eq!(stale.status, VerifyStatus::Stale);
    assert_eq!(stale.reviews[0].status, ReviewFreshness::Stale);
    assert_eq!(verify_exit_code(stale.status), 3);

    let missing = tree.join("does-not-exist").to_string_lossy().into_owned();
    let unavailable = verify_with(&state, Some(&missing), diff.clone());
    assert_eq!(unavailable.status, VerifyStatus::Unverifiable);
    assert_eq!(unavailable.reviews[0].status, ReviewFreshness::Unavailable);
    assert_eq!(verify_exit_code(unavailable.status), 1);

    let no_tree = verify_with(&state, None, diff);
    assert_eq!(verify_exit_code(no_tree.status), 1);
    rm(&tree);
}

fn attach_copy_to_task(
    state: &Arc<FakeState>,
    name: &str,
) -> (
    FreshDir,
    std::path::PathBuf,
    std::path::PathBuf,
    std::path::PathBuf,
) {
    let (base, data, work) = setup_tree(&[("a.txt", "x")]);
    let copy = create_ok(state, &data, &work, name, "rev", 1);
    attach(state, name, &copy);
    let attached = field(&task_record(state, name), "reviewCopy");
    state
        .store
        .update("tasks", TASK, None, &mut |current| {
            current
                .fields
                .insert("reviewCopy".to_string(), attached.clone());
            Ok(Some(current.clone()))
        })
        .expect("attach copy");
    (base, copy.dir.clone(), data, work)
}

fn reviews_len(state: &Arc<FakeState>) -> usize {
    match task_record(state, TASK).fields.get("reviews") {
        Some(JsonValue::Array(items)) => items.len(),
        _ => 0,
    }
}

#[test]
fn r13b_record_requires_authorized_matching_request() {
    let state = make_state();
    seed_task(&state, 0, vec![]);
    let recorder = recorder_over(&state);
    let pass = record_request(Verdict::Pass, "fine");

    let error = record_review(&recorder, &pass).expect_err("no request");
    assert_eq!(reason_of(&error), "review_request_mismatch");

    seed_request_with(
        &state,
        Seed {
            id: "msg_intruder",
            from: "intruder",
            seq: 1,
            model: "model-x",
            artifact: artifact(),
        },
    );
    let error = record_review(&recorder, &pass).expect_err("unauthorized sender");
    assert_eq!(reason_of(&error), "review_request_mismatch");
    let mut explicit = record_request(Verdict::Pass, "fine");
    explicit.request_message_id = Some("msg_intruder".to_string());
    let error = record_review(&recorder, &explicit).expect_err("explicit unauthorized sender");
    assert_eq!(reason_of(&error), "review_request_mismatch");

    let other = obj(vec![
        ("format", n(2)),
        ("head", s("h9")),
        ("diffSha256", s("d9")),
    ]);
    seed_request_with(
        &state,
        Seed {
            id: "msg_other_artifact",
            from: "lead",
            seq: 2,
            model: "model-x",
            artifact: other,
        },
    );
    let error = record_review(&recorder, &pass).expect_err("artifact mismatch");
    assert_eq!(reason_of(&error), "review_artifact_mismatch");

    seed_request_with(
        &state,
        Seed {
            id: "msg_wrong_model",
            from: "lead",
            seq: 3,
            model: "model-other",
            artifact: artifact(),
        },
    );
    let error = record_review(&recorder, &pass).expect_err("model mismatch");
    assert_eq!(reason_of(&error), "review_model_mismatch");
    assert_eq!(
        reviews_len(&state),
        0,
        "nothing stored before every check passes"
    );

    seed_request_with(
        &state,
        Seed {
            id: "msg_good",
            from: "lead",
            seq: 4,
            model: "model-x",
            artifact: artifact(),
        },
    );
    record_review(&recorder, &pass).expect("recorded");
    let review = first_review(&task_record(&state, TASK));
    assert_eq!(review.get("requestMessageId"), Some(&s("msg_good")));
    assert_eq!(review.get("model"), Some(&s("model-x")));
}

#[test]
fn r13b_verdict_artifact_does_not_bind_request_without_artifact() {
    let state = make_state();
    seed_task(&state, 0, vec![]);
    seed_request_with(
        &state,
        Seed {
            id: "msg_without_artifact",
            from: "lead",
            seq: 1,
            model: "model-x",
            artifact: JsonValue::Null,
        },
    );
    let recorder = recorder_over(&state);
    let error = record_review(&recorder, &record_request(Verdict::Pass, "fine"))
        .expect_err("request without artifact");
    assert_eq!(reason_of(&error), "review_artifact_mismatch");
    assert_eq!(reviews_len(&state), 0, "nothing is stored");
}

#[test]
fn r13b_replay_validates_request_binding_and_compares_everything() {
    let state = make_state();
    seed_task(&state, 0, vec![]);
    seed_request(&state);
    let recorder = recorder_over(&state);
    let mut first = record_request(Verdict::Pass, "fine");
    first.request_message_id = Some("msg_req1".to_string());
    record_review(&recorder, &first).expect("first");
    record_review(&recorder, &first).expect("same binding replays");

    let mut checks = first.clone();
    checks.checks = Some(vec![CheckLine {
        name: "unit".to_string(),
        exit_code: 1,
    }]);
    let error = record_review(&recorder, &checks).expect_err("different checks");
    assert_eq!(reason_of(&error), "review_conflict");
    let mut no_checks = first.clone();
    no_checks.checks = None;
    let error = record_review(&recorder, &no_checks).expect_err("missing checks");
    assert_eq!(reason_of(&error), "review_conflict");
    let mut mode = first.clone();
    mode.read_only_review = Some(true);
    let error = record_review(&recorder, &mode).expect_err("different review mode");
    assert_eq!(reason_of(&error), "review_conflict");

    seed_request_with(
        &state,
        Seed {
            id: "msg_req2",
            from: "lead",
            seq: 2,
            model: "model-x",
            artifact: artifact(),
        },
    );
    let with_id = |id: &str| {
        let mut again = first.clone();
        again.request_message_id = Some(id.to_string());
        again
    };
    let error = record_review(&recorder, &with_id("msg_unrelated")).expect_err("unknown request");
    assert_eq!(reason_of(&error), "review_request_mismatch");
    let error = record_review(&recorder, &with_id("msg_req2")).expect_err("another request");
    assert_eq!(reason_of(&error), "review_request_mismatch");
    assert_eq!(reviews_len(&state), 1);
}

include!("review_record_replay.rs");

#[test]
fn fallback_review_evidence_stamps_both_agents_and_propagates_lookup_errors() {
    let state = make_state();
    seed_task(&state, 0, vec![]);
    seed_request(&state);
    let request = record_request(Verdict::Pass, "checked");
    for missing in ["rev", "worker"] {
        let mut map = fake_agents(None).agents.clone();
        map.remove(missing);
        let agents = Arc::new(agents::FakeAgents {
            agents: map,
            leader: None,
            members: BTreeMap::new(),
        });
        let recorder = review_recorder(state.clone(), agents, Arc::new(copies_of(&state)))
            .with_clock(Arc::new(FakeClock));
        let before = task_record(&state, TASK);
        let err = record_review(&recorder, &request).expect_err("missing participant");
        assert_eq!(err.code, ErrorCode::Unsupported);
        assert_eq!(task_record(&state, TASK), before);
    }
    state
        .store
        .insert(
            "agent-admissions",
            &InsertRecord {
                id: "worker".into(),
                fields: [
                    ("runtimeId".into(), s("anthropic.cli")),
                    ("runtime_admission".into(), s("signed")),
                ]
                .into(),
            },
        )
        .unwrap();
    record_review(&recorder_over(&state), &request).unwrap();
    let review = first_review(&task_record(&state, TASK));
    assert_eq!(review["author_tier"], s("verified"));
    assert_eq!(review["reviewer_tier"], s("legacy"));
    assert_eq!(review["advisory"], JsonValue::Bool(false));
}
