//! Reviewer startup checks the assigned copy while a worker can keep building.

use super::*;

struct ReviewStart {
    rig: Rig,
    copy: PathBuf,
    worker: PathBuf,
    reviewer: String,
    request: String,
    task: String,
}

impl ReviewStart {
    fn new() -> Self {
        Self::for_report(0)
    }

    fn for_report(index: usize) -> Self {
        Self::in_repo(setup(), index)
    }

    fn in_repo(rig: Rig, index: usize) -> Self {
        let (task, worker, reviewer, request, copy) = assign_review(&rig, index);
        Self {
            rig,
            copy,
            worker,
            reviewer,
            request,
            task,
        }
    }

    fn command(&self, args: &[&str]) -> (bool, String) {
        command(&self.rig.root, &self.rig.home, args)
    }

    fn run_session(&self) -> (bool, String) {
        self.command(&[
            "session",
            "run",
            "--agent",
            &self.reviewer,
            "--project",
            PROJECT,
            "--actor",
            "human:test",
        ])
    }

    fn runner(&self, args: &[&str]) -> String {
        let mut args = args.to_vec();
        let actor = format!("agent:{}", self.rig.lead);
        args.extend(["--project", PROJECT, "--actor", &actor]);
        must(&self.rig.root, &self.rig.home, &args)
    }
}

fn assign_review(rig: &Rig, index: usize) -> (String, PathBuf, String, String, PathBuf) {
    let (task, worker) = report_for_review(rig, index);
    let reviewer = spawn_seat(rig, &format!("reviewer{index}"), "reviewer");
    let out = must(
        &rig.root,
        &rig.home,
        &[
            "review",
            "assign",
            &task,
            "--project",
            PROJECT,
            "--actor",
            &format!("agent:{}", rig.lead),
            "--reviewer",
            &reviewer,
        ],
    );
    let request = request_id(&out, &rig.root, PROJECT, &reviewer, &task);
    let copy = review_copy_dir(&rig.root, &request);
    (task, seat_of(rig, &worker), reviewer, request, copy)
}

fn confirmation_questions(review: &ReviewStart) -> Vec<Value> {
    rows(&review.rig.root, PROJECT, "messages")
        .into_iter()
        .filter(|row| {
            row["id"]
                .as_str()
                .is_some_and(|id| id.starts_with("repair-confirm:"))
        })
        .collect()
}

fn confirmation_task(review: &ReviewStart) -> wefton_state_ports::store::StoredRecord {
    let mut services = compose(&review.rig.root);
    let row = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap()
        .get("tasks", &review.task)
        .unwrap()
        .unwrap();
    close(&mut services);
    row
}

fn record_scripted_repair(review: &ReviewStart, index: usize) {
    eprintln!(
        "review confirmation program {}",
        env!("CARGO_BIN_EXE_wefton")
    );
    fs::write(
        review.copy.join("confirmfix-review"),
        format!("retry-review-{index}.txt"),
    )
    .unwrap();
    let (ok, output) = review.run_session();
    assert!(ok, "{output}");
    let task = confirmation_task(review);
    assert!(task.fields.contains_key("repairCommit"), "{task:?}");
    assert!(
        wefton_feature_ports::review_freshness::selected_pass(&task.fields).is_none(),
        "a repaired PASS must wait for the worker: {task:?}"
    );
}

fn confirmation_sweep(review: &ReviewStart) -> String {
    review.runner(&["runner", "run", "--once", "--paused"])
}

fn run_confirmation_worker(review: &ReviewStart, worker: &str) {
    let (ok, output) = review.command(&[
        "session",
        "run",
        "--agent",
        worker,
        "--project",
        PROJECT,
        "--actor",
        "human:test",
        "--write",
        "--once",
    ]);
    assert!(ok, "{output}");
}

fn open_worker_conversation(review: &ReviewStart, worker: &str) {
    let (ok, output) = review.command(&[
        "message",
        "send",
        worker,
        "Keep this conversation for the review",
        "--project",
        PROJECT,
        "--actor",
        &format!("agent:{}", review.rig.lead),
    ]);
    assert!(ok, "{output}");
    run_confirmation_worker(review, worker);
}

fn set_repair_mod(review: &ReviewStart, confirm: bool, files: u32, lines: u32) {
    let mut files_in_mod = wefton_mods::builtin::embedded_files();
    let manifest = String::from_utf8(files_in_mod.remove("mod.toml").unwrap())
        .unwrap()
        .replace("id = \"builtin\"", "id = \"repair-test\"")
        .replace(
            "confirm_repair = true",
            &format!("confirm_repair = {confirm}"),
        )
        .replace("repair_files = 3", &format!("repair_files = {files}"))
        .replace("repair_lines = 60", &format!("repair_lines = {lines}"));
    files_in_mod.insert("mod.toml".into(), manifest.into_bytes());
    let loaded = wefton_mods::load_embedded(files_in_mod).unwrap();
    wefton_mods::install(
        &wefton_host_state::mod_store::FileModStore,
        &review.rig.root,
        &loaded,
        std::time::SystemTime::now(),
        std::process::id(),
    )
    .unwrap();
    let mut services = compose(&review.rig.root);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    store
        .update("tasks", &review.task, None, &mut |row| {
            row.fields
                .insert("mod".into(), loaded.selection().to_json());
            Ok(Some(row.clone()))
        })
        .unwrap();
    close(&mut services);
}

#[test]
fn real_iso_repair_uses_task_mod_limits_and_confirmation_choice() {
    let rejected = ReviewStart::for_report(36);
    set_repair_mod(&rejected, true, 0, 60);
    fs::write(
        rejected.copy.join("confirmfix-review"),
        "retry-review-36.txt",
    )
    .unwrap();
    let (ok, output) = rejected.run_session();
    assert!(ok, "{output}");
    let task = confirmation_task(&rejected);
    let JsonValue::Array(reviews) = &task.fields["reviews"] else {
        panic!("missing review")
    };
    assert!(reviews.iter().any(|row| matches!(row, JsonValue::Object(fields) if fields.get("repairRefused") == Some(&text("files")))), "{reviews:?}");
    assert!(!task.fields.contains_key("repairCommit"));

    let accepted = ReviewStart::for_report(37);
    set_repair_mod(&accepted, false, 1, 20);
    record_scripted_repair(&accepted, 37);
    for _ in 0..4 {
        confirmation_sweep(&accepted);
    }
    let task = confirmation_task(&accepted);
    assert!(
        wefton_feature_ports::review_freshness::selected_pass(&task.fields).is_some(),
        "{task:?}"
    );
    assert!(confirmation_questions(&accepted).is_empty());
}

#[test]
fn real_iso_repair_confirmation_uses_the_original_worker_and_session() {
    let review = ReviewStart::for_report(30);
    let task = confirmation_task(&review);
    let JsonValue::String(worker) = &task.fields["assignee"] else {
        panic!("worker missing");
    };
    open_worker_conversation(&review, worker);
    let worker_replies = || {
        rows(&review.rig.root, PROJECT, "settled-replies")
            .into_iter()
            .filter(|row| row["fields"]["agent_id"] == worker.as_str())
            .collect::<Vec<_>>()
    };
    let prior = worker_replies();
    assert_eq!(prior.len(), 1, "{prior:?}");

    record_scripted_repair(&review, 30);
    let repair = confirmation_task(&review);
    let JsonValue::String(tip) = &repair.fields["tip"] else {
        panic!("repair tip missing")
    };
    assert!(confirmation_questions(&review).is_empty());
    let replacement = spawn_seat(&review.rig, "confirmation-rotation-target", "reviewer");
    let rotations = "review-rotation-pending";
    {
        let mut services = compose(&review.rig.root);
        let store = services
            .state_inputs()
            .unwrap()
            .state
            .project_store(PROJECT)
            .unwrap();
        store
            .insert(
                rotations,
                &wefton_state_ports::store::InsertRecord {
                    id: review.request.clone(),
                    fields: [
                        ("task_id".into(), text(&review.task)),
                        ("from_request".into(), text(&review.request)),
                        ("from_reviewer".into(), text(&review.reviewer)),
                        ("to_reviewer".into(), text(&replacement)),
                        ("revision".into(), repair.fields["reportRevision"].clone()),
                    ]
                    .into(),
                },
            )
            .unwrap();
        close(&mut services);
    }
    // The persisted state if Git wrote its checkout and index before the
    // host died updating the branch. No prompt was sent.
    let old = local_git(&review.worker, &["rev-parse", "HEAD"]);
    local_git(&review.worker, &["read-tree", "-m", "-u", &old, tip]);
    assert_eq!(local_git(&review.worker, &["rev-parse", "HEAD"]), old);
    confirmation_sweep(&review);
    confirmation_sweep(&review);
    let questions = confirmation_questions(&review);
    assert_eq!(questions.len(), 1, "{questions:?}");
    assert_eq!(questions[0]["fields"]["to"], worker.as_str());
    assert_eq!(questions[0]["fields"]["task_id"], review.task);
    let task = confirmation_task(&review);
    assert_eq!(task.fields["reviewRequestMessageId"], text(&review.request));
    let rotations = rows(&review.rig.root, PROJECT, rotations);
    assert_eq!(rotations.len(), 1, "{rotations:?}");
    assert_eq!(rotations[0]["fields"]["done"], "true", "{rotations:?}");
    assert_eq!(
        task.fields["tip"],
        text(&local_git(&review.worker, &["rev-parse", "HEAD"]))
    );
    assert_eq!(
        fs::read_to_string(review.worker.join("retry-review-30.txt")).unwrap(),
        "reviewer repair\n"
    );
    let hops = wefton_messages::task_lifecycle::loopguard::read(&task.fields).hops_used;
    run_confirmation_worker(&review, worker);
    let after_answer = confirmation_task(&review);
    assert!(wefton_feature_ports::review_freshness::selected_pass(&after_answer.fields).is_none());
    confirmation_sweep(&review);
    confirmation_sweep(&review);

    let replies = worker_replies();
    let confirmed = replies
        .iter()
        .find(|row| row["fields"]["message_id"] == questions[0]["id"])
        .unwrap();
    assert_eq!(confirmed["fields"]["reply"], "CONFIRM");
    let receipts = rows(&review.rig.root, PROJECT, "repair-answers");
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0]["id"], questions[0]["id"]);
    assert_eq!(receipts[0]["fields"]["reply"], confirmed["id"]);
    assert!(rows(&review.rig.root, PROJECT, "open-repairs").is_empty());
    assert_eq!(
        confirmed["fields"]["session_id"],
        prior[0]["fields"]["session_id"]
    );
    assert!(
        !confirmed["fields"]["session_id"]
            .as_str()
            .unwrap_or_default()
            .is_empty()
    );
    let task = confirmation_task(&review);
    let pass = wefton_feature_ports::review_freshness::selected_pass(&task.fields).unwrap();
    assert_eq!(pass["repairConfirmedBy"], text(&format!("agent:{worker}")));
    assert_eq!(
        wefton_messages::task_lifecycle::loopguard::read(&task.fields).hops_used,
        hops + 1
    );
    assert_eq!(confirmation_questions(&review).len(), 1);
    assert_eq!(rows(&review.rig.root, PROJECT, "review-records").len(), 1);
}

#[test]
fn real_iso_sampled_repair_waits_for_confirmation_in_every_review_mode() {
    use wefton_feature_ports::compose::compose_dispatch::compose_auto_review::{
        AutoReviewOutcome, after_report,
    };
    let review = ReviewStart::for_report(40);
    let task = confirmation_task(&review);
    assert_eq!(task.fields["tier"], text("T1"));
    let JsonValue::String(worker) = &task.fields["assignee"] else {
        panic!("worker missing")
    };
    open_worker_conversation(&review, worker);
    record_scripted_repair(&review, 40);
    let mut services = compose(&review.rig.root);
    let state = services.state_inputs().unwrap().state.clone();
    let store = state.project_store(PROJECT).unwrap();
    store
        .update("tasks", &review.task, None, &mut |row| {
            row.fields.insert(
                "reviewPlan".into(),
                object([("review", text("sampled")), ("reviewer", text("any"))]),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    if let Some(sampling) = store.get("review-sampling", PROJECT).unwrap() {
        store
            .update(
                "review-sampling",
                PROJECT,
                Some(sampling.version),
                &mut |row| {
                    row.fields.insert("count".into(), number(4));
                    Ok(Some(row.clone()))
                },
            )
            .unwrap();
    } else {
        put(
            store,
            "review-sampling",
            PROJECT,
            [("count", number(4)), ("decisions", object([]))],
        );
    }
    for mode in ["standard", "t3-only", "off"] {
        state
            .store()
            .update("projects", PROJECT, None, &mut |row| {
                let Some(JsonValue::Object(policy)) = row.fields.get_mut("policy") else {
                    panic!("missing policy")
                };
                let Some(JsonValue::Object(review)) = policy.get_mut("review") else {
                    panic!("missing review policy")
                };
                review.insert("mode".into(), text(mode));
                row.fields
                    .insert("policyRevision".into(), number(row.version + 1));
                Ok(Some(row.clone()))
            })
            .unwrap();
        let outcome = after_report(
            &services.handles(),
            PROJECT,
            &review.task,
            &format!("agent:{worker}"),
        )
        .unwrap();
        assert!(
            matches!(outcome, AutoReviewOutcome::Waiting(_)),
            "{mode}: {outcome:?}"
        );
        let task = store.get("tasks", &review.task).unwrap().unwrap();
        assert!(
            wefton_feature_ports::review_freshness::repair_confirmation_pending(&task.fields),
            "{mode}: {task:?}"
        );
        assert!(wefton_feature_ports::review_freshness::selected_pass(&task.fields).is_none());
        assert_eq!(
            store
                .get("review-sampling", PROJECT)
                .unwrap()
                .unwrap()
                .fields["count"],
            number(4)
        );
    }
    close(&mut services);
    confirmation_sweep(&review);
    assert_eq!(confirmation_questions(&review).len(), 1);
    run_confirmation_worker(&review, worker);
    confirmation_sweep(&review);
    assert!(
        wefton_feature_ports::review_freshness::selected_pass(&confirmation_task(&review).fields)
            .is_some()
    );
}

#[test]
#[cfg(feature = "test-runtime")]
fn real_iso_stopsafe_keeps_repair_confirmation_once() {
    use std::sync::{Arc, atomic::AtomicBool};
    use wefton::app_entry::host_service_ipc::{
        HostServiceClient, ServeOptions, WireResponse, serve,
    };
    use wefton_state_ports::host_work::WorkKind;

    let review = ReviewStart::for_report(39);
    let task = confirmation_task(&review);
    let JsonValue::String(worker) = &task.fields["assignee"] else {
        panic!("worker missing")
    };
    open_worker_conversation(&review, worker);
    record_scripted_repair(&review, 39);
    confirmation_sweep(&review);
    let question = confirmation_questions(&review);
    assert_eq!(question.len(), 1);
    let question_id = question[0]["id"].as_str().unwrap().to_owned();
    let root = &review.rig.root;
    let ready = root.join("stopsafe-repair-ready");
    let mut services = compose(root);
    let state = services.state_inputs().unwrap();
    let execution = services.execution_inputs().unwrap();
    let handles = services.handles();
    let store = state.state.project_store(PROJECT).unwrap();
    put(
        store,
        "retry-stop",
        "before-record",
        [("paused", JsonValue::Bool(true))],
    );
    let shutdown = Arc::new(AtomicBool::new(false));
    let client = HostServiceClient::new(root);
    let wait_until = |label: &str, predicate: &mut dyn FnMut() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !predicate() {
            assert!(Instant::now() < deadline, "{label}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    std::thread::scope(|threads| {
        let server = threads.spawn(|| {
            serve(
                state,
                execution,
                &handles,
                ServeOptions {
                    project_id: PROJECT.into(),
                    idle_timeout: Some(Duration::from_secs(45)),
                    ready_file: Some(ready.clone()),
                    shutdown: shutdown.clone(),
                    parent_binding: None,
                    resume_stop_intent: false,
                },
            )
        });
        wait_until("host service never became ready", &mut || ready.is_file());
        let turn = threads.spawn(|| run_confirmation_worker(&review, worker));
        wait_until("confirmation did not reach settlement", &mut || {
            store
                .get("retry-stop", "before-record")
                .unwrap()
                .is_some_and(|row| row.fields.get("fired") == Some(&JsonValue::Bool(true)))
        });
        let stopped = threads.spawn(|| client.stop(PROJECT));
        wait_until("stop did not close admission", &mut || {
            store
                .begin_host_work(WorkKind::Turn, "late-repair-turn")
                .err()
                .is_some_and(|error| {
                    error.details.get("reason") == Some(&text("host_work_admission_closed"))
                })
        });
        assert!(
            !stopped.is_finished(),
            "stop must wait for the confirmation answer"
        );
        store
            .update("retry-stop", "before-record", None, &mut |row| {
                row.fields.insert("paused".into(), JsonValue::Bool(false));
                Ok(None)
            })
            .unwrap();
        turn.join().unwrap();
        assert!(matches!(
            stopped.join().unwrap().unwrap(),
            WireResponse::Stopped { .. }
        ));
        server.join().unwrap().unwrap();
    });
    close(&mut services);
    confirmation_sweep(&review);
    confirmation_sweep(&review);
    let replies = rows(root, PROJECT, "settled-replies");
    assert_eq!(
        replies
            .iter()
            .filter(|row| row["fields"]["message_id"] == question_id)
            .count(),
        1,
        "{replies:?}"
    );
    let task = confirmation_task(&review);
    assert!(
        wefton_feature_ports::review_freshness::selected_pass(&task.fields).is_some(),
        "{task:?}"
    );
    assert_eq!(confirmation_questions(&review).len(), 1);
}

#[test]
fn real_iso_repair_correction_requests_only_the_delta_from_the_same_reviewer() {
    let review = ReviewStart::for_report(31);
    let original = confirmation_task(&review);
    let JsonValue::String(worker) = &original.fields["assignee"] else {
        panic!("worker missing");
    };
    open_worker_conversation(&review, worker);
    fs::write(review.worker.join("confirmfix-counter"), "").unwrap();
    record_scripted_repair(&review, 31);
    confirmation_sweep(&review);
    let repaired = confirmation_task(&review).fields["tip"].clone();
    assert_eq!(confirmation_questions(&review).len(), 1);
    run_confirmation_worker(&review, worker);
    let sweep = confirmation_sweep(&review);
    let task = confirmation_task(&review);
    assert_ne!(task.fields["tip"], repaired);
    assert_eq!(
        task.fields["reviewerAgentId"],
        text(&review.reviewer),
        "{task:?}\n{sweep}"
    );
    let JsonValue::String(request) = &task.fields["reviewRequestMessageId"] else {
        panic!("follow-up was not assigned {task:?}");
    };
    assert_ne!(request, &review.request);
    assert!(wefton_feature_ports::review_freshness::selected_pass(&task.fields).is_none());
    let copy = review_copy_dir(&review.rig.root, request);
    let patch = fs::read_to_string(
        copy.ancestors()
            .nth(2)
            .unwrap()
            .join("scratch/files/worker-review.diff"),
    )
    .unwrap();
    assert!(
        patch.contains("-reviewer repair\n+worker correction"),
        "{patch}"
    );
    assert!(!patch.contains("retry review 31"), "{patch}");
    fs::write(copy.join("confirmfix-review"), "retry-review-31.txt").unwrap();
    let (ok, output) = review.run_session();
    assert!(ok, "{output}");
    confirmation_sweep(&review);
    let task = confirmation_task(&review);
    assert!(task.fields.contains_key("repairConfirmLeader"), "{task:?}");
    assert_eq!(confirmation_questions(&review).len(), 1);
}

#[test]
fn real_iso_repair_confirmation_preserves_dirty_work_and_explains_the_hold() {
    let review = ReviewStart::for_report(44);
    let task = confirmation_task(&review);
    let JsonValue::String(worker) = &task.fields["assignee"] else {
        panic!("worker missing")
    };
    open_worker_conversation(&review, worker);
    record_scripted_repair(&review, 44);
    let file = review.worker.join("retry-review-44.txt");
    fs::write(&file, "uncommitted worker edit").unwrap();
    confirmation_sweep(&review);
    confirmation_sweep(&review);
    assert_eq!(fs::read_to_string(file).unwrap(), "uncommitted worker edit");
    assert!(confirmation_questions(&review).is_empty());
    let task = confirmation_task(&review);
    assert!(
        matches!(task.fields.get("repairConfirmLeader"), Some(JsonValue::String(reason)) if reason.contains("uncommitted")),
        "{task:?}"
    );
    assert!(wefton_feature_ports::review_freshness::selected_pass(&task.fields).is_none());
}

#[test]
fn real_iso_repair_confirmation_silence_transfers_once() {
    let review = ReviewStart::for_report(45);
    let task = confirmation_task(&review);
    let JsonValue::String(worker) = &task.fields["assignee"] else {
        panic!("worker missing")
    };
    open_worker_conversation(&review, worker);
    record_scripted_repair(&review, 45);
    confirmation_sweep(&review);
    assert_eq!(confirmation_questions(&review).len(), 1);
    let mut services = compose(&review.rig.root);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    store
        .update("tasks", &review.task, None, &mut |row| {
            assert!(row.fields.contains_key("repairConfirmBy"));
            row.fields.insert(
                "repairConfirmBy".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    close(&mut services);
    confirmation_sweep(&review);
    confirmation_sweep(&review);
    let task = confirmation_task(&review);
    assert!(
        matches!(task.fields.get("repairConfirmLeader"), Some(JsonValue::String(reason)) if reason.contains("expired")),
        "{task:?}"
    );
    assert!(wefton_feature_ports::review_freshness::selected_pass(&task.fields).is_none());
    assert_eq!(
        rows(&review.rig.root, PROJECT, "messages")
            .iter()
            .filter(|row| row["fields"]["idempotency_key"]
                .as_str()
                .is_some_and(|key| key.starts_with("repair-leader:")))
            .count(),
        1
    );
}

#[test]
fn real_iso_repair_scope_refusal_asks_for_the_assigned_commit() {
    let review = ReviewStart::for_report(46);
    let mut services = compose(&review.rig.root);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    store
        .update("tasks", &review.task, None, &mut |row| {
            row.fields.insert(
                "restack".into(),
                JsonValue::Object(
                    [
                        ("kind".into(), text("join")),
                        ("state".into(), text("reported")),
                        ("joinTip".into(), row.fields["tip"].clone()),
                    ]
                    .into(),
                ),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    close(&mut services);
    fs::write(review.copy.join("confirmfix-review"), "retry-review-46.txt").unwrap();
    let (ok, output) = review.run_session();
    assert!(ok, "{output}");
    let mut services = compose(&review.rig.root);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    let wefton_state_ports::store::Bounded::Complete(corrections) = store.list_bounded("messages", &|row| {
        matches!(row.fields.get("body"), Some(JsonValue::Object(body)) if body.get("kind") == Some(&text("verdict_correction")))
    }, 8, 256).unwrap() else { panic!("too many messages") };
    assert_eq!(corrections.len(), 1, "{output} {corrections:?}");
    assert_eq!(
        corrections[0].fields["correlation_id"],
        text(&review.request)
    );
    let JsonValue::Object(body) = &corrections[0].fields["body"] else {
        panic!("no question body")
    };
    assert!(
        matches!(&body["text"], JsonValue::String(words) if words.contains("exact assigned commit"))
    );
    close(&mut services);
    assert!(
        !confirmation_task(&review)
            .fields
            .contains_key("repairCommit")
    );
}

#[test]
fn real_iso_dirty_worker_confirmation_reports_unsent_question() {
    let review = ReviewStart::for_report(41);
    let task = confirmation_task(&review);
    let JsonValue::String(worker) = &task.fields["assignee"] else {
        panic!("worker missing");
    };
    open_worker_conversation(&review, worker);
    let draft = review.worker.join("retry-review-41.txt");
    fs::write(&draft, "worker draft").unwrap();
    record_scripted_repair(&review, 41);
    // Simulate a stop after saving the deadline, before checkout or delivery.
    let mut services = compose(&review.rig.root);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    store
        .update("tasks", &review.task, None, &mut |row| {
            row.fields.insert(
                wefton_feature_ports::review_freshness::REPAIR_DEADLINE.into(),
                number(1),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    close(&mut services);
    confirmation_sweep(&review);
    assert!(confirmation_questions(&review).is_empty());
    let task = confirmation_task(&review);
    assert!(
        matches!(&task.fields["repairConfirmLeader"], JsonValue::String(reason)
        if reason.contains("never sent") && reason.contains("uncommitted changes")),
        "{task:?}"
    );
    assert_eq!(fs::read_to_string(draft).unwrap(), "worker draft");
}

#[test]
fn real_iso_repair_confirmation_goes_to_leader_when_worker_is_gone() {
    let review = ReviewStart::for_report(32);
    let task = confirmation_task(&review);
    let JsonValue::String(worker) = &task.fields["assignee"] else {
        panic!("worker missing");
    };
    record_scripted_repair(&review, 32);
    {
        let mut services = compose(&review.rig.root);
        let store = services
            .state_inputs()
            .unwrap()
            .state
            .project_store(PROJECT)
            .unwrap();
        let seat = store.get("agents", worker).unwrap().unwrap();
        store.delete("agents", worker, Some(seat.version)).unwrap();
        close(&mut services);
    }
    confirmation_sweep(&review);
    let task = confirmation_task(&review);
    assert!(
        matches!(&task.fields["repairConfirmLeader"], JsonValue::String(reason)
        if reason.starts_with("original worker is unavailable")),
        "{task:?}"
    );
    assert!(confirmation_questions(&review).is_empty());

    let (ok, output) = review.command(&[
        "review",
        "record",
        "--task",
        &review.task,
        "--project",
        PROJECT,
        "--actor",
        &format!("agent:{}", review.reviewer),
        "--reviewer",
        &review.reviewer,
        "--verdict",
        "PASS",
        "--summary",
        "CONFIRM",
    ]);
    assert!(!ok, "reviewer cannot confirm for the worker: {output}");
    assert!(
        confirmation_task(&review)
            .fields
            .contains_key("repairConfirmLeader")
    );

    for _ in 0..2 {
        let (ok, output) = review.command(&[
            "review",
            "record",
            "--task",
            &review.task,
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--reviewer",
            &review.reviewer,
            "--verdict",
            "PASS",
            "--summary",
            "CONFIRM",
        ]);
        assert!(ok, "{output}");
    }
    let task = confirmation_task(&review);
    let pass = wefton_feature_ports::review_freshness::selected_pass(&task.fields).unwrap();
    assert_eq!(pass["repairConfirmedBy"], text("human:test"));
}

#[test]
fn real_iso_leader_returns_unconfirmed_repair_with_the_chosen_base() {
    for (index, before) in [(34, false), (35, true)] {
        let review = ReviewStart::for_report(index);
        let original = confirmation_task(&review);
        let JsonValue::String(worker) = &original.fields["assignee"] else {
            panic!("worker missing");
        };
        let receiver = if before {
            spawn_seat(&review.rig, "repair-replacement", "worker")
        } else {
            spawn_seat(&review.rig, "repair-dispatcher", "dispatcher")
        };
        record_scripted_repair(&review, index);
        let repaired = confirmation_task(&review).fields["tip"].clone();
        {
            let mut services = compose(&review.rig.root);
            let store = services
                .state_inputs()
                .unwrap()
                .state
                .project_store(PROJECT)
                .unwrap();
            let seat = store.get("agents", worker).unwrap().unwrap();
            store.delete("agents", worker, Some(seat.version)).unwrap();
            close(&mut services);
        }
        fs::rename(
            &review.worker,
            review.worker.with_extension("removed-fixture"),
        )
        .unwrap();
        let sweep = confirmation_sweep(&review);
        let pending = confirmation_task(&review);
        assert!(
            pending.fields.contains_key("repairConfirmLeader"),
            "{pending:?}\n{sweep}"
        );

        let actor = format!("agent:{}", review.rig.lead);
        let target = (!before).then(|| spawn_seat(&review.rig, "returned-rework", "worker"));
        let reason = target.as_ref().map_or_else(
            || "Repair needs rework".to_string(),
            |seat| {
                format!(
                    "Repair needs rework. FIXTURE_DISPATCH {} {}",
                    review.task, seat
                )
            },
        );
        let mut args = vec![
            "task",
            "return",
            &review.task,
            "--project",
            PROJECT,
            "--actor",
            &actor,
            "--reason",
            &reason,
        ];
        if before {
            args.extend(["--to", &receiver, "--base", "before-repair"]);
            let removed_seat = seat_of(&review.rig, &receiver);
            fs::remove_dir_all(&removed_seat).unwrap();
            let other = create_task(&review.rig, "repair-return-busy");
            {
                let mut services = compose(&review.rig.root);
                let store = services
                    .state_inputs()
                    .unwrap()
                    .state
                    .project_store(PROJECT)
                    .unwrap();
                store
                    .update("tasks", &other, None, &mut |row| {
                        row.fields.insert("assignee".into(), text(&receiver));
                        row.fields.insert(
                            "assignedBase".into(),
                            original.fields["assignedBase"].clone(),
                        );
                        row.fields.insert("state".into(), text("IN_PROGRESS"));
                        Ok(Some(row.clone()))
                    })
                    .unwrap();
                close(&mut services);
            }
            let (ok, output) = review.command(&args);
            assert!(!ok && output.contains("another open task"), "{output}");
            assert!(
                !removed_seat.exists(),
                "a refused return must not recreate the busy seat"
            );
            assert_eq!(confirmation_task(&review).fields["state"], text("REPORTED"));
            {
                let mut services = compose(&review.rig.root);
                let store = services
                    .state_inputs()
                    .unwrap()
                    .state
                    .project_store(PROJECT)
                    .unwrap();
                store
                    .update("tasks", &other, None, &mut |row| {
                        row.fields.insert("state".into(), text("DONE"));
                        Ok(Some(row.clone()))
                    })
                    .unwrap();
                close(&mut services);
            }
        }
        let (ok, output) = review.command(&args);
        assert!(ok, "{output}");
        {
            let mut services = compose(&review.rig.root);
            let store = services
                .state_inputs()
                .unwrap()
                .state
                .project_store(PROJECT)
                .unwrap();
            use wefton_state_ports::store::Bounded;
            let Bounded::Complete(notices) = store.list_bounded("messages", &|row| {
                matches!(row.fields.get("idempotency_key"), Some(JsonValue::String(key)) if key.starts_with("repair-leader:"))
            }, 8, 256).unwrap() else { panic!("too many messages") };
            assert_eq!(notices.len(), 1, "{sweep}");
            let JsonValue::Object(body) = &notices[0].fields["body"] else {
                panic!("notice has no body")
            };
            let JsonValue::String(words) = &body["text"] else {
                panic!("notice has no text")
            };
            assert!(
                words.contains("--verdict PASS --summary CONFIRM"),
                "{words}"
            );
            assert!(words.contains("wefton task return "), "{words}");
            close(&mut services);
        }
        let task = confirmation_task(&review);
        let expected_tip = if before {
            &original.fields["tip"]
        } else {
            &repaired
        };
        assert_eq!(&task.fields["tip"], expected_tip);
        assert_eq!(task.fields["assignee"], text(&receiver));
        assert_eq!(
            task.fields["state"],
            text(if before { "IN_PROGRESS" } else { "ASSIGNED" })
        );
        assert!(!wefton_feature_ports::review_freshness::repair_confirmation_pending(&task.fields));
        assert!(wefton_feature_ports::review_freshness::selected_pass(&task.fields).is_none());
        if before {
            assert_eq!(
                text(&head_of(&seat_of(&review.rig, &receiver))),
                *expected_tip
            );
        }
        assert!(
            !review.command(&args).0,
            "a completed return cannot open a second round"
        );
        let notices = rows(&review.rig.root, PROJECT, "messages");
        assert_eq!(
            notices
                .iter()
                .filter(|row| row["id"]
                    .as_str()
                    .is_some_and(|id| id.starts_with("leader-return:")))
                .count(),
            1
        );
        if !before {
            let target = target.as_ref().unwrap();
            runner_start(
                &review.rig.root,
                &review.rig.home,
                PROJECT,
                &review.rig.lead,
            );
            let deadline = Instant::now() + Duration::from_secs(120);
            loop {
                let task = confirmation_task(&review);
                if task.fields.get("assignee") == Some(&text(target)) {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "dispatcher did not pass on the repair: {task:?}"
                );
                std::thread::sleep(Duration::from_millis(200));
            }
            runner_stop(
                &review.rig.root,
                &review.rig.home,
                PROJECT,
                &review.rig.lead,
            );
        }
    }
}

#[test]
fn real_iso_repair_correction_goes_to_another_reviewer_when_the_first_is_retired() {
    let review = ReviewStart::for_report(33);
    let original = confirmation_task(&review);
    let JsonValue::String(worker) = &original.fields["assignee"] else {
        panic!("worker missing");
    };
    open_worker_conversation(&review, worker);
    fs::write(review.worker.join("confirmfix-counter"), "").unwrap();
    record_scripted_repair(&review, 33);
    let other = spawn_seat(&review.rig, "correction-substitute", "reviewer");
    confirmation_sweep(&review);
    {
        let mut services = compose(&review.rig.root);
        let store = services
            .state_inputs()
            .unwrap()
            .state
            .project_store(PROJECT)
            .unwrap();
        store
            .update("agents", &review.reviewer, None, &mut |row| {
                row.fields.insert("status".into(), text("RETIRED"));
                Ok(Some(row.clone()))
            })
            .unwrap();
        close(&mut services);
    }
    run_confirmation_worker(&review, worker);
    let output = confirmation_sweep(&review);
    let task = confirmation_task(&review);
    assert_eq!(
        task.fields.get("reviewerAgentId"),
        Some(&text(&other)),
        "{task:?}\n{output}"
    );
    confirmation_sweep(&review);
    assert_eq!(
        confirmation_task(&review).fields["reviewRequestMessageId"],
        task.fields["reviewRequestMessageId"]
    );
    assert_eq!(
        rows(&review.rig.root, PROJECT, "messages")
            .into_iter()
            .filter(|row| {
                row["id"].as_str().is_some_and(|id| {
                    id.starts_with(&format!("repair-correction-assigned:{}:", review.task))
                })
            })
            .count(),
        1
    );

    // A queued correction must not remain assigned to a seat removed later.
    let replacement = spawn_seat(&review.rig, "correction-later-replacement", "reviewer");
    let mut services = compose(&review.rig.root);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    let removed = store.get("agents", &other).unwrap().unwrap();
    store
        .delete("agents", &other, Some(removed.version))
        .unwrap();
    let outcome =
        wefton_feature_ports::compose::compose_dispatch::compose_auto_review::after_report(
            &services.handles(),
            PROJECT,
            &review.task,
            &format!("agent:{worker}"),
        )
        .unwrap();
    assert!(
        matches!(outcome, wefton_feature_ports::compose::compose_dispatch::compose_auto_review::AutoReviewOutcome::ReviewAssigned { reviewer } if reviewer == replacement)
    );
    close(&mut services);
    assert_eq!(
        confirmation_task(&review).fields["reviewerAgentId"],
        text(&replacement)
    );
}

#[test]
fn real_iso_reviewer_spawn_ignores_worker_build_hardlinks() {
    eprintln!("reviewer spawn program {}", env!("CARGO_BIN_EXE_wefton"));
    assert_review_starts_with_worker_build_links(ReviewStart::new());
}

#[test]
fn real_iso_pack6_linked_project_reviews_with_worker_build_links() {
    eprintln!("Pack 6 review program {}", env!("CARGO_BIN_EXE_wefton"));
    assert_review_starts_with_worker_build_links(ReviewStart::in_repo(setup_repository(true), 0));
}

pub(super) fn worker_build_links(worker: &Path) -> (PathBuf, PathBuf) {
    let build = worker.join("target/debug/build/fixture");
    fs::create_dir_all(&build).unwrap();
    let file = build.join("build-script-build");
    let second_name = build.join("build_script_build");
    fs::write(&file, b"worker artifact").unwrap();
    fs::hard_link(&file, &second_name).unwrap();
    (file, second_name)
}

fn assert_review_starts_with_worker_build_links(review: ReviewStart) {
    let (file, second_name) = worker_build_links(&review.worker);
    fs::write(review.copy.join("verdict-pass"), "pass\n").unwrap();

    let (ok, output) = review.run_session();
    assert!(ok, "{output}");
    assert_eq!(settlements_for(&review.rig.root, &review.request), 1);
    assert_eq!(rows(&review.rig.root, PROJECT, "review-records").len(), 1);
    assert_eq!(fs::read(&file).unwrap(), b"worker artifact");
    assert_eq!(fs::read(&second_name).unwrap(), b"worker artifact");
}

#[test]
fn real_iso_reviewer_restart_after_crash_discards_planted_files_and_uncaptured_repair() {
    eprintln!("reviewer restart program {}", env!("CARGO_BIN_EXE_wefton"));
    let review = ReviewStart::new();
    let rig = &review.rig;
    let version = run_child(&rig.root, vec!["version".into(), "--json".into()], 10);
    assert!(
        version.status.success(),
        "{}",
        String::from_utf8_lossy(&version.stderr)
    );
    eprintln!(
        "reviewer restart build {}",
        String::from_utf8_lossy(&version.stdout)
    );
    fs::write(review.copy.join("verdict-pass"), "pass\n").unwrap();
    fs::write(review.copy.join("reviewer-build-test"), "").unwrap();
    let hold = review.copy.join("review-hold");
    fs::write(&hold, "60\n").unwrap();
    runner_start(&rig.root, &rig.home, PROJECT, &rig.lead);
    let deadline = Instant::now() + Duration::from_secs(45);
    while !review.copy.join("reviewer-build/ready").is_file() {
        assert!(
            Instant::now() < deadline,
            "the reviewer did not finish its build"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    wait_review_turn(&rig.root, &review.copy, "reviewer build retry");
    assert_eq!(settlements_for(&rig.root, &review.request), 0);
    fs::set_permissions(&review.copy, fs::Permissions::from_mode(0o770)).unwrap();
    fs::remove_file(hold).unwrap();
    crash_restart(rig, &review.copy, &review.reviewer);

    wait_acked(&rig.root, &review.request, Duration::from_secs(70));
    wait_review_records(&rig.root, 1, Duration::from_secs(15));
    assert_eq!(settlements_for(&rig.root, &review.request), 1);
    assert_eq!(rows(&rig.root, PROJECT, "review-records").len(), 1);
    assert!(settled_replies(&rig.root, &review.request)[0].contains("VERDICT PASS"));
    let mut services = compose(&rig.root);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    let task = store.get("tasks", &review.task).unwrap().unwrap();
    close(&mut services);
    let JsonValue::Array(reviews) = &task.fields["reviews"] else {
        panic!("review missing from task");
    };
    let [JsonValue::Object(verdict)] = reviews.as_slice() else {
        panic!("expected one verdict");
    };
    assert!(
        matches!(verdict.get("repair"), None | Some(JsonValue::Null)),
        "{verdict:?}"
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while review.copy.exists() {
        assert!(
            Instant::now() < deadline,
            "the settled copy was left on disk"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn real_iso_reviewer_verdict_correction_replays_only_the_repair() {
    eprintln!(
        "reviewer correction program {}",
        env!("CARGO_BIN_EXE_wefton")
    );
    let rig = setup_repo(false, |repo| {
        let bulk = repo.join("a-bulk");
        fs::create_dir(&bulk).unwrap();
        let megabyte = "x".repeat(1023) + "\n";
        let megabyte = megabyte.repeat(1024);
        for index in 0..70 {
            fs::write(bulk.join(format!("{index:02}.txt")), &megabyte).unwrap();
        }
    });
    let review = ReviewStart::in_repo(rig, 21);
    let rig = &review.rig;
    for (name, contents) in [
        ("reviewer-build-test", ""),
        ("review-missing-verdict", ""),
        ("review-hold", "0\n"),
    ] {
        fs::write(review.copy.join(name), contents).unwrap();
    }
    runner_start(&rig.root, &rig.home, PROJECT, &rig.lead);
    wait_review_records(&rig.root, 1, Duration::from_secs(80));
    runner_stop(&rig.root, &rig.home, PROJECT, &rig.lead);
    assert_no_wefton_left(&rig.root);
    let mut services = compose(&rig.root);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    let task = store.get("tasks", &review.task).unwrap().unwrap();
    close(&mut services);
    let JsonValue::Array(reviews) = &task.fields["reviews"] else {
        panic!("review missing from task");
    };
    let [JsonValue::Object(verdict)] = reviews.as_slice() else {
        panic!("expected one corrected verdict");
    };
    // The sandbox checks the repair before it can answer PASS.
    assert_eq!(verdict["verdict"], text("PASS"));
    assert!(!review.copy.exists(), "previous review copy still exists");
}

#[test]
fn real_iso_review_copy_sweep_on_runner_restart_keeps_open_review() {
    eprintln!("review copy sweep program {}", env!("CARGO_BIN_EXE_wefton"));
    let open = ReviewStart::new();
    let rig = &open.rig;
    let (task, _, _, _, orphan) = assign_review(rig, 22);
    let orphan = orphan.ancestors().nth(2).unwrap();
    let live = open.copy.ancestors().nth(2).unwrap();
    runner_stop(&rig.root, &rig.home, PROJECT, &rig.lead);
    let actor = format!("agent:{}", rig.lead);
    let start = [
        "runner",
        "start",
        "--paused",
        "--interval",
        "1",
        "--project",
        PROJECT,
        "--actor",
        &actor,
    ];
    // Reproduce the durable state between replacing an attachment and deleting
    // its previous envelope. The published binding and files are real.
    let mut services = compose(&rig.root);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    store
        .update("tasks", &task, None, &mut |row| {
            assert!(row.fields.remove("reviewCopy").is_some());
            Ok(None)
        })
        .unwrap();
    close(&mut services);
    let old = std::time::SystemTime::now() - Duration::from_secs(25 * 3600);
    for envelope in [orphan, live] {
        fs::File::open(envelope).unwrap().set_modified(old).unwrap();
    }
    assert!(orphan.exists());
    let (ok, output) = open.command(&start);
    assert!(ok, "runner restart: {output}");
    let deadline = Instant::now() + Duration::from_secs(30);
    while daemon_identity(&rig.root).is_none() {
        assert!(Instant::now() < deadline, "runner restart timed out");
        std::thread::sleep(Duration::from_millis(50));
    }
    runner_stop(&rig.root, &rig.home, PROJECT, &rig.lead);
    assert!(orphan.exists(), "runner must leave even stale copies");
    assert!(
        !rows(&rig.root, PROJECT, "runner-maintenance")
            .iter()
            .any(|row| row["id"] == "review-copies")
    );
    let manual = [
        "maintenance",
        "--project",
        PROJECT,
        "--actor",
        "human:test",
        "--only",
        "review-copies",
    ];
    let mut preview = manual.to_vec();
    preview.push("--dry-run");
    let (ok, output) = open.command(&preview);
    assert!(ok, "review preview: {output}");
    assert!(orphan.exists());
    let (ok, output) = open.command(&manual);
    assert!(ok, "manual review sweep: {output}");
    assert!(!orphan.exists(), "manual sweep removes the detached copy");
    assert!(open.copy.join("retry-review-0.txt").is_file());
}

#[test]
fn real_iso_reviewer_start_limit_names_exchanged_copy_once() {
    use wefton_state_ports::store::Bounded;

    eprintln!(
        "reviewer start-limit program {}",
        env!("CARGO_BIN_EXE_wefton")
    );
    let review = ReviewStart::new();
    fs::rename(&review.copy, review.copy.with_extension("original")).unwrap();
    fs::create_dir(&review.copy).unwrap();
    fs::set_permissions(&review.copy, fs::Permissions::from_mode(0o700)).unwrap();

    for _ in 0..5 {
        review.runner(&["runner", "run", "--once"]);
    }
    let mut services = compose(&review.rig.root);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    let request = store.get("messages", &review.request).unwrap().unwrap();
    assert_eq!(request.fields["delivery_state"], text("FAILED"));
    assert_eq!(request.fields["outcome"], text("start_failed_repeatedly"));
    let Bounded::Complete(runs) = store
        .list_bounded(
            "runs",
            &|run| run.fields.get("requestMessageId") == Some(&text(&review.request)),
            2,
            1_000,
        )
        .unwrap()
    else {
        panic!("too many runs for the refused review");
    };
    let [run] = runs.as_slice() else {
        panic!("expected the assigned run");
    };
    assert_eq!(run.fields["status"], text("interrupted"));
    assert_eq!(run.fields["endReason"], text("start_failed_repeatedly"));
    let seat = store.get("agents", &review.reviewer).unwrap().unwrap();
    assert_eq!(seat.fields["status"], text("IDLE"));
    let Bounded::Complete(notices) = store
        .list_bounded(
            "messages",
            &|row| {
                matches!(row.fields.get("body"), Some(JsonValue::Object(body))
            if body.get("kind") == Some(&text("wake_failed"))
                && body.get("messageId") == Some(&text(&review.request)))
            },
            2,
            1_000,
        )
        .unwrap()
    else {
        panic!("too many notices for the refused review");
    };
    let [notice] = notices.as_slice() else {
        panic!("expected one notice, got {notices:?}");
    };
    let JsonValue::Object(body) = &notice.fields["body"] else {
        panic!("notice body missing");
    };
    let JsonValue::String(notice_text) = &body["text"] else {
        panic!("notice text missing");
    };
    assert!(
        notice_text.contains(&*review.copy.to_string_lossy()),
        "{notice_text}"
    );
    assert!(notice_text.contains("the entry changed"), "{notice_text}");
    assert_eq!(notice.fields["to"], text(&review.rig.lead));
    close(&mut services);
    assert_eq!(settlements_for(&review.rig.root, &review.request), 0);
}

#[test]
fn real_iso_reviewer_spawn_names_changed_folder() {
    let review = ReviewStart::new();
    let envelope = review.copy.ancestors().nth(2).unwrap();
    fs::rename(envelope, envelope.with_extension("original")).unwrap();
    fs::create_dir(envelope).unwrap();
    fs::set_permissions(envelope, fs::Permissions::from_mode(0o700)).unwrap();
    let (ok, output) = review.run_session();
    assert_refusal(ok, &output, envelope, "changed");
}

#[test]
fn real_iso_reviewer_spawn_refuses_a_group_writable_copy_root() {
    let review = ReviewStart::new();
    fs::set_permissions(&review.copy, fs::Permissions::from_mode(0o770)).unwrap();
    let (ok, output) = review.run_session();
    assert_refusal(ok, &output, &review.copy, "mode");
}

fn assert_refusal(ok: bool, output: &str, path: &Path, cause: &str) {
    assert!(!ok, "{output}");
    assert!(output.contains(&*path.to_string_lossy()), "{output}");
    assert!(
        output.contains(&format!("reason=EUNSAFE cause={cause})")),
        "{output}"
    );
    assert!(output.contains("檔案系統邊界拒絕此路徑"), "{output}");
}

// The test host may itself have a TMPDIR named after the feature. Only
// normalize that fixed parent. Check the full data-root name and every
// folder the application created below it, including the copy's envelope.
fn sample_text(text: &str) -> String {
    let parent = std::env::temp_dir().canonicalize().unwrap();
    text.replace(&format!("{}/", parent.display()), "$TMPDIR/")
}

fn inspect_sample(root: &Path, forbidden: &[&str]) -> bool {
    let mut blind = true;
    use std::io::Read;
    let mut left = vec![root.to_owned()];
    let mut budget = 128;
    let mut prompt = false;
    while let Some(folder) = left.pop() {
        for entry in fs::read_dir(&folder).unwrap().take(129) {
            assert!(budget > 0);
            budget -= 1;
            let entry = entry.unwrap();
            let path = entry.path();
            let relative = path.strip_prefix(root).unwrap().to_string_lossy();
            let mut content = String::new();
            if entry.file_type().unwrap().is_dir() {
                left.push(path.clone());
            } else {
                let file = fs::File::open(&path).unwrap();
                assert!(file.metadata().unwrap().len() <= 1_048_576);
                let mut bytes = Vec::new();
                file.take(1_048_577).read_to_end(&mut bytes).unwrap();
                content = sample_text(&String::from_utf8_lossy(&bytes));
                if entry.file_name() == TRACE {
                    assert!(content.contains("thread/start") && !content.contains("thread/resume"));
                    prompt = content.contains("turn/start") && content.contains("Review task");
                }
            }
            for needle in forbidden {
                assert!(!relative.contains(needle), "leak in {relative}");
                if let Some(at) = content.find(needle) {
                    let start = content.floor_char_boundary(at.saturating_sub(80));
                    let snippet: String = content[start..].chars().take(160).collect();
                    eprintln!("leaked {needle} in {relative}: {snippet:?}");
                    blind = false;
                }
            }
        }
    }
    assert!(
        prompt,
        "the fake runtime must observe the full reviewer prompt"
    );
    blind
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sample {
    Agree,
    Miss,
    Disabled,
    Cancel,
    Expire,
    Gone,
}

fn sampled_review(scenario: Sample) {
    let agree = scenario == Sample::Agree;
    let enabled = scenario != Sample::Disabled;
    eprintln!("review program {}", env!("CARGO_BIN_EXE_wefton"));
    let rig = setup_repo(false, |root| {
        if agree {
            fs::write(root.join("verdict-pass"), "pass\n").unwrap();
        }
    });
    let review = ReviewStart::in_repo(rig, 31);
    let other = spawn_seat(&review.rig, "checker", "reviewer");
    if enabled {
        review.runner(&["settings", "set", "review.second_look_percent", "100"]);
    }
    if !agree {
        fs::write(review.copy.join("verdict-pass"), "pass\n").unwrap();
    }
    let (ok, out) = review.run_session();
    assert!(ok, "{out}");
    let first = confirmation_task(&review);
    assert!(
        wefton_feature_ports::review_freshness::selected_pass(&first.fields).is_some(),
        "{first:?}"
    );
    let looks = || {
        rows(&review.rig.root, PROJECT, "tasks")
            .into_iter()
            .filter(|r| r["fields"]["second_look_of"] == review.task)
            .collect::<Vec<_>>()
    };
    if !enabled {
        assert!(rows(&review.rig.root, PROJECT, "review-sample-pending").is_empty());
        assert!(rows(&review.rig.root, PROJECT, "review-sample-active").is_empty());
        assert_eq!(rows(&review.rig.root, PROJECT, "review-records").len(), 1);
    }
    if scenario == Sample::Gone {
        review.runner(&["agent", "retire", &other]);
    }
    let round = review.runner(&["runner", "run", "--once"]);
    if !enabled || scenario == Sample::Gone {
        assert!(rows(&review.rig.root, PROJECT, "review-sample-pending").is_empty());
        if scenario == Sample::Gone {
            spawn_seat(&review.rig, "late", "reviewer");
            review.runner(&["runner", "run", "--once"]);
        }
        assert!(looks().is_empty());
        return;
    }
    let tasks = looks();
    assert_eq!(
        tasks.len(),
        1,
        "runner must create one independent review: {round} {first:?}"
    );
    assert_eq!(tasks[0]["fields"]["reviewerAgentId"], other);
    let id = tasks[0]["id"].as_str().unwrap();
    let request = tasks[0]["fields"]["reviewRequestMessageId"]
        .as_str()
        .unwrap();
    let copy = review_copy_dir(&review.rig.root, request);
    let envelope = copy.ancestors().nth(2).unwrap();
    let forbidden = [
        review.task.as_str(),
        review.request.as_str(),
        review.reviewer.as_str(),
        "reviewer31",
        "second",
        "msg2",
        "prior-verdicts",
    ];
    // The compact rows helper shortens nested values at 200 characters.
    // Inspect the complete envelope, including the text and artifact paths.
    let mut services = compose(&review.rig.root);
    let message = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap()
        .get("messages", request)
        .unwrap()
        .unwrap();
    close(&mut services);
    let body = sample_text(&wefton_storage::st_audit_log::canonical_json(
        &wefton_foundation::core_error::JsonValue::Object(message.fields),
    ));
    assert!(
        body.contains("Review round 1."),
        "first-round instructions missing"
    );
    for needle in forbidden {
        assert!(!body.contains(needle), "leak in request: {needle}");
    }
    assert_eq!(
        tasks[0]["fields"]["tip"],
        rows(&review.rig.root, PROJECT, "tasks")
            .into_iter()
            .find(|row| row["id"] == review.task)
            .unwrap()["fields"]["tip"]
    );
    if matches!(scenario, Sample::Cancel | Sample::Expire) {
        if scenario == Sample::Expire {
            let mut services = compose(&review.rig.root);
            let store = services
                .state_inputs()
                .unwrap()
                .state
                .project_store(PROJECT)
                .unwrap();
            store
                .update("review-sample-active", &other, None, &mut |row| {
                    use wefton_foundation::core_error::{JsonNumber, JsonValue};
                    row.fields
                        .insert("at".into(), JsonValue::Number(JsonNumber::Unsigned(0)));
                    Ok(Some(row.clone()))
                })
                .unwrap();
            close(&mut services);
        } else {
            review.runner(&["settings", "set", "review.second_look_percent", "0"]);
        }
        review.runner(&["runner", "run", "--once"]);
        assert_eq!(looks()[0]["fields"]["state"], "CANCELLED");
        assert!(
            rows(
                &review.rig.root,
                PROJECT,
                wefton_contracts::request::COLLECTION
            )
            .iter()
            .any(|r| r["id"] == request && r["fields"]["state"] == "unwanted")
        );
        assert!(rows(&review.rig.root, PROJECT, "review-sample-active").is_empty());
        assert!(
            !rows(&review.rig.root, PROJECT, "runs")
                .iter()
                .any(|r| r["fields"]["taskId"] == id && r["fields"]["status"] == "queued")
        );
        review.runner(&["project", "limits", "set", "review.second_look_percent=100"]);
        review.runner(&["runner", "run", "--once"]);
        assert_eq!(looks().len(), 1);
        assert_eq!(rows(&review.rig.root, PROJECT, "review-records").len(), 1);
        return;
    }
    let open = review.runner(&["inbox", "--json"]);
    assert!(!open.contains(id), "{open}");
    let mut hold = fs::File::create_new(copy.join("review-hold")).unwrap();
    std::io::Write::write_all(&mut hold, b"until-sampled\n").unwrap();
    hold.lock().unwrap();
    let rig = &review.rig;
    runner_start(&rig.root, &rig.home, PROJECT, &rig.lead);
    let start = Instant::now();
    while !envelope.join("scratch/files/hold-ready").is_file() {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "reviewer never started: {:?}",
            rows(&rig.root, PROJECT, "runs")
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    let blind = inspect_sample(envelope, &forbidden);
    drop(hold);
    wait_review_records(&review.rig.root, 2, Duration::from_secs(50));
    runner_stop(&rig.root, &rig.home, PROJECT, &rig.lead);
    assert_eq!(looks().len(), 1);
    assert_eq!(looks()[0]["fields"]["state"], "DONE");
    let stats = review.runner(&["optimize", "stats", "--json"]);
    let data: Value = serde_json::from_str(stats.trim()).unwrap();
    let counts = &data["reviewers"][MODEL];
    assert_eq!(counts["second_looks"], 1, "{data:?}");
    assert_eq!(counts["agreed"], u64::from(agree));
    assert_eq!(counts["missed"], u64::from(!agree));
    assert!(counts.get("weighted_tokens").is_some());
    let mut services = compose(&rig.root);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    let notices = wefton_state_ports::leader_inbox::peek(store, PROJECT).0;
    let missed: Vec<_> = notices
        .iter()
        .filter(|n| n.kind == "advisory_review_disagreement")
        .collect();
    assert_eq!(missed.len(), usize::from(!agree), "{notices:?}");
    if let Some(n) = missed.first() {
        for needle in [&review.task, "PASS by", "FAIL by", "msg2", "task return"] {
            assert!(n.text.contains(needle), "{n:?}");
        }
    }
    close(&mut services);
    assert_eq!(rows(&review.rig.root, PROJECT, "review-records").len(), 2);
    assert!(
        wefton_feature_ports::review_freshness::selected_pass(&confirmation_task(&review).fields)
            .is_some()
    );
    if !agree {
        review.runner(&[
            "task",
            "return",
            &review.task,
            "--reason",
            "Independent review findings",
        ]);
        let returned = confirmation_task(&review);
        assert!(
            matches!(returned.fields.get("state"),Some(wefton_foundation::core_error::JsonValue::String(state)) if state=="IN_PROGRESS")
        );
        assert!(!wefton_review::integration_queue::admission_eligible(
            &returned, PROJECT
        ));
    }
    assert!(blind, "reviewer could see an earlier review");
}

#[test]
fn real_iso_second_look_cancelled_before_wake() {
    sampled_review(Sample::Cancel);
}

#[test]
fn real_iso_second_look_missed() {
    sampled_review(Sample::Miss);
}

#[test]
fn real_iso_second_look_agrees() {
    sampled_review(Sample::Agree);
}

#[test]
fn real_iso_second_look_off() {
    sampled_review(Sample::Disabled);
}

#[test]
fn real_iso_second_look_reviewer_gone() {
    sampled_review(Sample::Gone);
}
#[test]
fn real_iso_second_look_expired_during_restart() {
    sampled_review(Sample::Expire);
}
