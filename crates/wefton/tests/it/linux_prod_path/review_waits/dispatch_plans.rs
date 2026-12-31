use super::*;
use serde_json::Value;
use std::io::Write as _;

fn journal_plan(run: &Run, plan: &str) -> Value {
    fs::read_to_string(run.root.join("dispatcher/plans.jsonl"))
        .unwrap()
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|row| row["plan_id"] == plan)
        .unwrap_or(Value::Null)
}

fn append_plan(run: &Run, plan: &Value) {
    let root = fs::File::open(&run.root).unwrap();
    root.lock().unwrap();
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(run.root.join("dispatcher/plans.jsonl"))
        .unwrap();
    writeln!(file, "{plan}").unwrap();
    file.sync_data().unwrap();
}

fn until_plan_settles(run: &Run, plan: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let latest = journal_plan(run, plan);
        if latest["status"] == "completed" {
            return latest;
        }
        assert!(Instant::now() < deadline, "{latest}{}", run.picture());
        std::thread::sleep(Duration::from_millis(150));
    }
}

pub(super) fn completed(run: &Run, plan: &str, task: &str, reviewer: &str) -> Value {
    // Read before dispatch show, which also reconciles the journal.
    let latest = until_plan_settles(run, plan);
    assert_eq!(latest["reviewer_agent_id"], reviewer, "{latest}");
    assert_eq!(latest["verdict"], "PASS", "{latest}");
    let request = run.field("tasks", task, "reviewRequestMessageId").unwrap();
    let binding = &latest["review_runs"][0];
    assert_eq!(binding["task_id"], task, "{latest}");
    assert_eq!(binding["reviewer_agent_id"], reviewer, "{latest}");
    assert_eq!(binding["request_message_id"], request, "{latest}");
    let run_id = binding["run_id"].as_str().unwrap();
    assert!(
        run.rows("runs")
            .iter()
            .any(|row| row.contains(run_id) && row.contains(&request))
    );
    let shown = run.typed(&["dispatch", "show", "--plan", plan, "--json"]);
    let shown: Value = serde_json::from_str(shown.trim()).unwrap();
    assert_eq!(shown["status"], "completed", "{shown}");
    assert_eq!(shown["review_runs"], latest["review_runs"]);
    latest
}

pub(super) fn runner(run: &Run, actor: &str, start: bool) {
    let mut args = vec!["runner", if start { "start" } else { "stop" }];
    args.extend(["--project", PROJECT, "--actor", actor]);
    if start {
        args.extend(["--interval", "0.5", "--daemon"]);
    }
    run.typed(&args);
}

fn diversity(run: &Run, actor: &str, value: &str) {
    run.typed(&[
        "settings",
        "set",
        "review.diversity",
        value,
        "--project",
        PROJECT,
        "--actor",
        actor,
    ]);
}

#[test]
fn real_iso_dispatch_review_assign_takes_over_wait() {
    let mut run = start();
    sign_out_muse(&run);
    let actor = leader(&mut run);
    lift(&run, &actor);
    let (plan, task, reviewer) = dispatch_seat_wait(&run, &actor, "standard", "auto");
    check_dispatch_wait(&run, &actor, &plan, &task, "waits for the leader's answer");
    runner(&run, &actor, false);
    diversity(&run, &actor, "prefer");
    run.typed(&[
        "review",
        "assign",
        "--task",
        &task,
        "--reviewer",
        &reviewer,
        "--project",
        PROJECT,
        "--actor",
        &actor,
    ]);
    runner(&run, &actor, true);
    run.passed(&task);
    check_one_dispatched_review(&run, &task, &reviewer, 1);
    completed(&run, &plan, &task, &reviewer);
}

#[test]
fn real_iso_dispatch_auto_review_takes_over_wait() {
    let mut run = start();
    sign_out_muse(&run);
    let actor = leader(&mut run);
    lift(&run, &actor);
    let reviewer = seat(
        &run,
        &["--project", PROJECT, "--actor", &actor, "--from", &run.lead],
        ["crev", "reviewer", RUNTIME, MODEL, "medium"],
    );
    let (plan, task) = launch_dispatch_worker(&run, &actor, "standard", "auto");
    // A dispatcher can arrange a managed review on the task. The worker's
    // real report and the installed runner then drive the automatic path.
    let mut services = compose(&run.root);
    let state = services.state_inputs().unwrap();
    let store = state.state.project_store(PROJECT).unwrap();
    store
        .update("tasks", &task, None, &mut |row| {
            row.fields.extend([
                ("dispatchedBy".into(), JsonValue::String(run.lead.clone())),
                (
                    "reviewPlan".into(),
                    JsonValue::Object(std::collections::BTreeMap::from([
                        ("review".into(), JsonValue::String("full".into())),
                        ("reviewer".into(), JsonValue::String("any".into())),
                    ])),
                ),
            ]);
            Ok(None)
        })
        .unwrap();
    close(&mut services);
    runner(&run, &actor, true);
    let deadline = Instant::now() + Duration::from_secs(30);
    while !run
        .task(&task)
        .is_some_and(|row| row.fields.contains_key("reviewSeatWait"))
    {
        assert!(
            Instant::now() < deadline,
            "automatic review never waited{}",
            run.picture()
        );
        std::thread::sleep(Duration::from_millis(150));
    }
    diversity(&run, &actor, "prefer");
    run.passed(&task);
    check_one_dispatched_review(&run, &task, &reviewer, 1);
    completed(&run, &plan, &task, &reviewer);
}

#[test]
fn real_iso_dispatch_saved_review_launch_reuses_binding() {
    let mut run = start();
    sign_out_muse(&run);
    let actor = leader(&mut run);
    lift(&run, &actor);
    let (plan, task) = dispatch_report(&run, &actor, "t3-only", "prefer");
    runner(&run, &actor, false);
    let before = journal_plan(&run, &plan);
    let launch = [
        "dispatch",
        "launch",
        "--plan",
        &plan,
        "--role",
        "reviewer",
        "--project",
        PROJECT,
        "--actor",
        &actor,
        "--json",
    ];
    let started: Value = serde_json::from_str(run.typed(&launch).trim()).unwrap();
    let reviewer = started["reviewer_agent_id"].as_str().unwrap();
    // Simulate losing the journal publication after the committed assignment.
    append_plan(&run, &before);
    let replayed: Value = serde_json::from_str(run.typed(&launch).trim()).unwrap();
    assert_eq!(replayed["review_runs"], started["review_runs"]);
    check_one_dispatched_review(&run, &task, reviewer, 1);
    runner(&run, &actor, true);
    run.passed(&task);
    completed(&run, &plan, &task, reviewer);
}

#[test]
fn real_iso_dispatch_settles_old_verdict_and_closed_plans() {
    let mut run = start();
    sign_out_muse(&run);
    let actor = leader(&mut run);
    lift(&run, &actor);
    let (plan, task, reviewer) = dispatch_seat_wait(&run, &actor, "t3-only", "prefer");
    let mut old = journal_plan(&run, &plan);
    run.typed(&[
        "review",
        "assign",
        "--task",
        &task,
        "--reviewer",
        &reviewer,
        "--project",
        PROJECT,
        "--actor",
        &actor,
    ]);
    run.passed(&task);
    completed(&run, &plan, &task, &reviewer);
    let (other, closed) = dispatch_report(&run, &actor, "t3-only", "prefer");
    runner(&run, &actor, false);
    old.as_object_mut().unwrap().remove("review_runs");
    append_plan(&run, &old);
    run.typed(&[
        "task",
        "close",
        &closed,
        "--actor",
        "human:test",
        "--drop",
        "--reason",
        "test closure without a verdict",
        "--project",
        PROJECT,
    ]);
    runner(&run, &actor, true);
    let mut retired = completed(&run, &plan, &task, &reviewer);
    let mut closed = until_plan_settles(&run, &other);
    assert!(closed["verdict"].is_null(), "{closed}");

    // The normal retention job now accepts both rows as retired.
    runner(&run, &actor, false);
    for row in [&mut retired, &mut closed] {
        row["updated_at_ms"] = Value::from(1);
        append_plan(&run, row);
    }
    run.typed(&["maintenance", "--only", "storage", "--actor", "human:test"]);
    assert!(journal_plan(&run, &plan).is_null());
    assert!(journal_plan(&run, &other).is_null());
}

#[test]
fn real_iso_dispatch_retry_seat_wait_reports_each_cause_once() {
    let mut run = start();
    sign_out_muse(&run);
    let actor = leader(&mut run);
    lift(&run, &actor);
    let (plan, task) = dispatch_report(&run, &actor, "standard", "auto");
    check_dispatch_wait(&run, &actor, &plan, &task, "waits for the leader's answer");
    runner(&run, &actor, false);
    run.typed(&[
        "project",
        "limits",
        "set",
        "review.start_retry_s=1",
        "--project",
        PROJECT,
        "--actor",
        &actor,
    ]);
    let saved = journal_plan(&run, &plan);
    let mut broken = saved.clone();
    broken["brief_sha256"] = Value::String("bad digest".into());
    append_plan(&run, &broken);
    diversity(&run, &actor, "prefer");
    runner(&run, &actor, true);
    let notices = || {
        run.rows("messages")
            .into_iter()
            .filter(|row| row.starts_with(&format!("review-start-failed:{task}:")))
            .collect::<Vec<_>>()
    };
    let wait_for = |count| {
        let deadline = Instant::now() + Duration::from_secs(45);
        loop {
            let told = notices();
            if told.len() >= count {
                break told;
            }
            assert!(Instant::now() < deadline, "{told:?}{}", run.picture());
            std::thread::sleep(Duration::from_millis(150));
        }
    };
    let first = wait_for(1);
    let tries = wish_tries(&run, &task);
    let deadline = Instant::now() + Duration::from_secs(30);
    // The next report deadline confirms that the same failure happened again.
    let next = |run: &Run| {
        run.task(&task).and_then(|task| {
            wefton_contracts::review_wait::start_failure(&task.fields).map(|(_, next)| next)
        })
    };
    let due = next(&run);
    while next(&run) == due {
        assert!(
            Instant::now() < deadline,
            "retry did not run again{}",
            run.picture()
        );
        std::thread::sleep(Duration::from_millis(150));
    }
    assert!(wish_tries(&run, &task) > tries);
    assert_eq!(notices(), first);

    let mut broken = saved.clone();
    broken["tier"] = Value::String("bad tier".into());
    append_plan(&run, &broken);
    let told = wait_for(2);
    assert_eq!(told.len(), 2, "{told:?}");
    assert!(told.iter().any(|row| row.contains("bad tier")));
    for notice in &told {
        assert!(notice.contains("tries again by itself"), "{notice}");
        assert!(notice.contains("wefton task show"), "{notice}");
        let id = notice.split_once(' ').unwrap().0;
        assert_eq!(
            run.field("messages", id, "to").as_deref(),
            Some(run.lead.as_str())
        );
    }
    append_plan(&run, &saved);
    run.passed(&task);
    let reviewer = run.field("tasks", &task, "reviewerAgentId").unwrap();
    completed(&run, &plan, &task, &reviewer);
    assert_eq!(notices(), told);
}
