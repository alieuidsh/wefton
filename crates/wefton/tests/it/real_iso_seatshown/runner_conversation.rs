//! ACCEPTANCE: the installed runner preserves a worker's vendor conversation.
use super::*;
use serde_json::Value;
use std::io::Read as _;
use std::time::Instant;

const LOG: &str = ".ctxkeep-turns";
const COMPACTIONS: &str = ".ctxkeep-compactions";
const RELEASE_COMPACTION: &str = ".ctxkeep-release-compaction";
const SKILLS: &str = ".ctxkeep-skills";
const BRIEF: &str = "CTXKEEP_TASK_BRIEF";
const REPORT: &str = "CTXKEEP_LAST_REPORT";
const FINDING: &str = "CTXKEEP_OPEN_FINDING";
const QUESTION: &str = "Which fixture format should I use?";

fn open_project_store(dir: PathBuf) -> Box<dyn StorePort> {
    Box::new(crate::harness::review_loop::bind(&dir))
}

struct Worker {
    _runner: wefton_testkit::RunnerStopGuard,
    rig: Rig,
    id: String,
    task: String,
    worktree: PathBuf,
}

impl Worker {
    fn new() -> Self {
        Self::with_compaction("complete")
    }

    fn with_compaction(mode: &str) -> Self {
        // Capture the vendor RPC method and ID at turn/start, when the
        // preceding thread/start or thread/resume has actually taken effect.
        let program = VENDOR_PY
            .replace(
                "thread = params.get(\"threadId\", thread)",
                "opened_with = method\n            thread = params.get(\"threadId\", thread)",
            )
            .replace(
                "        elif method == \"turn/start\":",
                &format!(
                    r#"        elif method == "thread/compact/start":
            assert params["threadId"] == thread
            with open({COMPACTIONS:?}, "a", encoding="utf-8") as f:
                f.write(thread + "\n")
            if {mode:?} == "refuse":
                send({{"jsonrpc": "2.0", "id": request["id"], "error": {{"code": -32601, "message": "compaction refused"}}}})
                continue
            if {mode:?} == "no-ack":
                continue
            send({{"jsonrpc": "2.0", "id": request["id"], "result": {{}}}})
            send({{"method": "turn/started", "params": {{"threadId": thread, "turn": {{"id": "compact-turn", "status": "inProgress", "items": []}}}}}})
            if {mode:?} == "hang":
                send({{"method": "thread/compacted", "params": {{"threadId": "another-thread", "turnId": "compact-turn"}}}})
            if {mode:?} == "slow":
                import time
                deadline = time.monotonic() + 7
                while not os.path.isfile({RELEASE_COMPACTION:?}) and time.monotonic() < deadline:
                    time.sleep(0.05)
                assert os.path.isfile({RELEASE_COMPACTION:?}), "compaction never released by the test"
            if {mode:?} in ("complete", "slow"):
                send({{"method": "thread/tokenUsage/updated", "params": {{"threadId": thread, "turnId": "compact-turn", "tokenUsage": {{"last": {{"inputTokens": 123, "cachedInputTokens": 23, "outputTokens": 7, "totalTokens": 130}}}}}}}})
                send({{"method": "thread/compacted", "params": {{"threadId": thread, "turnId": "compact-turn"}}}})
                send({{"method": "turn/completed", "params": {{"threadId": thread, "turn": {{"id": "compact-turn", "status": "completed", "items": []}}}}}})
            continue
        elif method == "turn/start":"#,
                ),
            )
            .replace(
                "            text = choose_reply(turn)",
                &format!(
                    r#"            if os.path.isfile("brief.md"):
                with open("brief.md", encoding="utf-8") as f:
                    brief = f.read(16384)
                line = re.search(r"(?m)^\s*SEATSHOWN_REPLY:[ \t]*(DISPATCH:[^\n]+)$", brief)
                assert line is not None, brief
                text = "BRIEF: PASS\nDONE: checked\n" + line.group(1)
            else:
                with open({LOG:?}, "a", encoding="utf-8") as f:
                    f.write(json.dumps([opened_with, thread, turn]) + "\n")
                skills = "/opt/wefton/skills"
                with open({SKILLS:?}, "a", encoding="utf-8") as f:
                    names = sorted(os.listdir(skills)) if os.path.isdir(skills) else []
                    f.write(json.dumps(names) + "\n")
                text = {question:?}"#,
                    question = format!("QUESTION: {QUESTION}")
                ),
            );
        let rig = Rig::with_vendor(false, None, &program);
        fs::write(
            rig.repo.join(".gitignore"),
            format!("{LOG}\n{COMPACTIONS}\n{RELEASE_COMPACTION}\n{SKILLS}\n"),
        )
        .unwrap();
        git_commit(&rig.repo, "ignore fixture transcript");
        let id = rig.spawn_seat("worker", "worker", CODEX, CODEX_MODEL, "low");
        let worktree = match &rig.agent_record(&id).fields["worktree"] {
            JsonValue::String(path) => PathBuf::from(path),
            other => panic!("worker worktree: {other:?}"),
        };
        let task = create_task(&rig, BRIEF);
        ask(&rig, &id, &task, None);
        let runner = wefton_testkit::RunnerStopGuard::new(
            env!("CARGO_BIN_EXE_wefton"),
            rig.root.clone(),
            PROJECT,
            "human:test",
            open_project_store,
        );
        Self {
            _runner: runner,
            rig,
            id,
            task,
            worktree,
        }
    }

    fn runner(&self, verb: &str) {
        self.rig.ok(&[
            "runner",
            verb,
            "--project",
            PROJECT,
            "--actor",
            "human:test",
        ]);
    }

    fn send(&self, text: &str, task: Option<&str>) {
        let actor = self.rig.lead_actor();
        let mut args = vec![
            "message",
            "send",
            &self.id,
            text,
            "--actor",
            &actor,
            "--project",
            PROJECT,
        ];
        if let Some(task) = task {
            args.extend(["--task", task]);
        }
        self.rig.ok(&args);
    }

    fn turn(&self, index: usize) -> [String; 3] {
        self.turn_with_budget(index, Duration::from_secs(60))
    }

    fn turn_with_budget(&self, index: usize, budget: Duration) -> [String; 3] {
        let deadline = Instant::now() + budget;
        let store = open_project_store(self.rig.root.join("projects").join(PROJECT));
        let worker = s(&self.id);
        loop {
            // A blocker is a settled reply even when the run does not
            // finish as a completed task report.
            let rows = store
                .list_bounded(
                    "settled-replies",
                    &|row| {
                        row.fields.get("project_id") == Some(&s(PROJECT))
                            && row.fields.get("agent_id") == Some(&worker)
                    },
                    12,
                    100,
                )
                .unwrap();
            let wefton_state_ports::store::Bounded::Complete(completed) = rows else {
                panic!("too many settled replies in the fixture");
            };
            if completed.len() > index {
                let mut transcript = String::new();
                fs::File::open(self.worktree.join(LOG))
                    .unwrap()
                    .take(512 * 1024)
                    .read_to_string(&mut transcript)
                    .unwrap();
                if let Some(line) = transcript.lines().nth(index) {
                    return serde_json::from_str(line).unwrap();
                }
            }
            assert!(
                Instant::now() < deadline,
                "worker turn {index} did not settle its reply. Runner status:\n{}",
                self.rig.ok(&[
                    "runner",
                    "status",
                    "--project",
                    PROJECT,
                    "--actor",
                    "human:test"
                ])
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn ask_turn(&self) -> String {
        eprintln!("runner binary: {}", env!("CARGO_BIN_EXE_wefton"));
        self.runner("start");
        let [method, thread, prompt] = self.turn(0);
        assert_eq!(method, "thread/start");
        assert!(
            prompt.contains(BRIEF),
            "first ask did not deliver the brief"
        );
        thread
    }

    fn assert_resumed(&self, index: usize, thread: &str, marker: &str) {
        let [method, id, prompt] = self.turn(index);
        assert!(prompt.contains(marker), "worker did not receive {marker}");
        assert_eq!((method.as_str(), id.as_str()), ("thread/resume", thread));
    }

    fn compactions(&self) -> Vec<String> {
        match fs::File::open(self.worktree.join(COMPACTIONS)) {
            Ok(file) => {
                let mut text = String::new();
                file.take(16 * 1024).read_to_string(&mut text).unwrap();
                text.lines().map(str::to_owned).collect()
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => panic!("compaction transcript: {error}"),
        }
    }

    fn close_first_task(&self) {
        self.rig.ok(&[
            "task",
            "close",
            &self.task,
            "--drop",
            "--project",
            PROJECT,
            "--actor",
            &self.rig.lead_actor(),
            "--reason",
            "fixture moves the seat",
        ]);
    }

    fn dispatch(&self, context: Option<&str>) -> String {
        self.dispatch_with_skills(context, None)
    }

    fn dispatch_with_skills(&self, context: Option<&str>, skills: Option<&str>) -> String {
        let mut line = "DISPATCH: seat worker; tier T2; review full; reviewer any".to_string();
        if let Some(skills) = skills {
            line.push_str(&format!("; skills {skills}"));
        }
        if let Some(context) = context {
            line.push_str(&format!("; context {context}"));
        }
        let task = create_task_with_preamble(
            &self.rig,
            "CTXKEEP_DISPATCHED_TASK",
            &format!("SEATSHOWN_REPLY: {line}\n"),
        );
        ask(&self.rig, &self.rig.disp, &task, None);
        self.rig.ok(&[
            "session",
            "run",
            "--agent",
            &self.rig.disp,
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--once",
        ]);
        let expected = match context {
            Some("compact") => s("compact"),
            Some("new") => s("fresh"),
            _ => JsonValue::Null,
        };
        self.rig.with_project_store(|store| {
            let found = store
                .list_bounded(
                    "messages",
                    &|row| {
                        row.fields.get("task_id") == Some(&s(&task))
                            && [s(&self.id), s(&format!("agent:{}", self.id))]
                                .contains(row.fields.get("to").unwrap_or(&JsonValue::Null))
                    },
                    4,
                    100,
                )
                .unwrap();
            let wefton_state_ports::store::Bounded::Complete(rows) = found else {
                panic!("unexpected number of dispatch messages");
            };
            let [row] = rows.as_slice() else {
                panic!("the dispatcher must queue one request: {rows:?}");
            };
            assert_eq!(row.fields.get("contextPolicy"), Some(&expected), "{row:?}");
            if expected != JsonValue::Null {
                assert!(
                    matches!(&row.fields["body"], JsonValue::Object(body)
                    if body.get("dispatchDecision") == Some(&JsonValue::Bool(true))),
                    "{row:?}"
                );
            }
        });
        task
    }

    fn context(&self, task: &str) -> Value {
        serde_json::from_str(&self.rig.ok(&[
            "context",
            "show",
            "--project",
            PROJECT,
            "--agent",
            &self.id,
            "--task",
            task,
            "--json",
        ]))
        .unwrap()
    }

    fn set_context(&self, value: &str) {
        self.rig.ok(&[
            "context",
            "set",
            "--project",
            PROJECT,
            "--agent",
            &self.id,
            "--context",
            value,
        ]);
    }
}

fn create_task(rig: &Rig, goal: &str) -> String {
    create_task_with_preamble(rig, goal, "")
}

fn create_task_with_preamble(rig: &Rig, goal: &str, preamble: &str) -> String {
    let brief = rig.root.join(format!("{goal}.md"));
    fs::write(
        &brief,
        format!("{preamble}goal: {goal}\nacceptance: checked\nconstraints: local\n"),
    )
    .unwrap();
    extract_id(
        &rig.ok(&[
            "task",
            "create",
            "--project",
            PROJECT,
            "--actor",
            &rig.lead_actor(),
            "--brief-file",
            brief.to_str().unwrap(),
            "--tier",
            "T2",
        ]),
        "task_",
    )
}

fn ask(rig: &Rig, worker: &str, task: &str, policy: Option<&str>) {
    let actor = rig.lead_actor();
    let mut args = vec![
        "agent",
        "ask",
        "--project",
        PROJECT,
        "--actor",
        &actor,
        "--agent",
        worker,
        "--task",
        task,
    ];
    if let Some(policy) = policy {
        args.extend(["--context", policy]);
    }
    rig.ok(&args);
}

fn git_commit(repo: &Path, message: &str) -> String {
    let git = |args: &[&str]| {
        let output = wefton_testkit::command_from("git")
            .args(args)
            .current_dir(repo)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {:?}", output);
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    git(&["add", "-A"]);
    git(&[
        "-c",
        "user.email=fixture@example.invalid",
        "-c",
        "user.name=fixture",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "-qm",
        message,
    ]);
    git(&["rev-parse", "HEAD"])
}

#[test]
fn real_iso_runner_conversation_same_task() {
    let worker = Worker::new();
    let thread = worker.ask_turn();
    worker.set_context("compact");
    worker.send("CTXKEEP_FOLLOWUP", Some(&worker.task));
    worker.assert_resumed(1, &thread, "CTXKEEP_FOLLOWUP");
    let [_, _, first] = worker.turn(0);
    let [_, _, followup] = worker.turn(1);
    let stable_end = first.find("\nproject_id:").expect("project field");
    assert!(followup.starts_with(&first[..stable_end]));
    // An explicit compact request wins even within the same task.
    assert_eq!(worker.compactions(), [thread]);
}

#[test]
fn real_iso_runner_conversation_leader_answer() {
    let worker = Worker::new();
    let thread = worker.ask_turn();
    // QUESTION is applied by the worker report intent after the reply
    // settles. Wait for the task to expose it before the leader answers.
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let row = worker.rig.task_record(&worker.task);
        let blocker = row.fields.get("lastBlocker");
        if row.fields.get("blocked") == Some(&JsonValue::Bool(true))
            && let Some(JsonValue::Object(fields)) = blocker
            && matches!(fields.get("text"), Some(JsonValue::String(text)) if text.contains(QUESTION))
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "task {} did not block on {QUESTION:?}: {blocker:?}",
            worker.task
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    worker.send("Use format CTXKEEP_ANSWER", Some(&worker.task));
    worker.assert_resumed(1, &thread, "CTXKEEP_ANSWER");
    worker.send("CTXKEEP_UNBOUND_MESSAGE", None);
    worker.assert_resumed(2, &thread, "CTXKEEP_UNBOUND_MESSAGE");
}

#[test]
fn real_iso_runner_conversation_rework() {
    let worker = Worker::new();
    let thread = worker.ask_turn();
    worker.runner("stop");
    let rig = &worker.rig;
    let task = &worker.task;
    fs::write(worker.worktree.join("work.txt"), "checkpoint\n").unwrap();
    let tip = git_commit(&worker.worktree, "worker checkpoint");
    rig.ok(&[
        "task",
        "report",
        task,
        "--actor",
        &format!("agent:{}", worker.id),
        "--project",
        PROJECT,
        "--summary",
        &format!("TASK_REPORT {task}: COMPLETE tip={tip} {REPORT}"),
    ]);
    let reviewer = rig.spawn_seat("critic", "reviewer", CODEX, CODEX_MODEL, "low");
    rig.ok(&[
        "review",
        "assign",
        task,
        "--project",
        PROJECT,
        "--actor",
        &rig.lead_actor(),
        "--reviewer",
        &reviewer,
        "--override-diversity",
    ]);
    let request = match &rig.task_record(task).fields["reviewRequestMessageId"] {
        JsonValue::String(request) => request.clone(),
        other => panic!("review request: {other:?}"),
    };
    rig.ok(&[
        "review",
        "record",
        task,
        "--project",
        PROJECT,
        "--actor",
        &format!("agent:{reviewer}"),
        "--reviewer",
        &reviewer,
        "--request",
        &request,
        "--verdict",
        "FAIL",
        "--summary",
        FINDING,
    ]);
    worker.runner("start");
    worker.assert_resumed(1, &thread, FINDING);

    worker.set_context("compact");
    worker.send("CTXKEEP_REWORK_FOLLOWUP", Some(task));
    worker.assert_resumed(2, &thread, "CTXKEEP_REWORK_FOLLOWUP");
    // An explicit compact request wins even within the same task.
    assert_eq!(worker.compactions(), [thread]);
}

#[test]
fn real_iso_runner_conversation_task_switch_and_overrides() {
    let worker = Worker::new();
    let prior_thread = worker.ask_turn();
    let view = worker.context(&worker.task);
    assert_eq!(view["policy"], "continue");
    assert_eq!(view["reason"], "same-task");
    assert_eq!(view["priorTaskId"], worker.task);
    worker.rig.ok(&[
        "task",
        "close",
        &worker.task,
        "--drop",
        "--project",
        PROJECT,
        "--actor",
        &worker.rig.lead_actor(),
        "--reason",
        "fixture moves the seat",
    ]);
    let next = create_task(&worker.rig, "CTXKEEP_NEXT_TASK");
    let view = worker.context(&next);
    assert_eq!(view["state"], "new");
    assert_eq!(view["reason"], "new-task");
    assert_eq!(view["priorTaskId"], worker.task);
    ask(&worker.rig, &worker.id, &next, None);
    let [method, new_thread, prompt] = worker.turn(1);
    assert_eq!(method, "thread/start");
    assert_ne!(new_thread, prior_thread);
    assert!(prompt.contains("CTXKEEP_NEXT_TASK"));
    worker.set_context("compact");
    ask(&worker.rig, &worker.id, &next, Some("continue"));
    worker.assert_resumed(2, &new_thread, "CTXKEEP_NEXT_TASK");
}

#[test]
fn real_iso_runner_conversation_dispatch_compact() {
    let worker = Worker::new();
    let thread = worker.ask_turn();
    worker.runner("stop");
    worker.close_first_task();
    let next = worker.dispatch(Some("compact"));
    let view = worker.context(&next);
    assert_eq!(view["state"], "compact");
    assert_eq!(view["decidedBy"], "dispatcher");
    worker.runner("start");
    worker.assert_resumed(1, &thread, "CTXKEEP_DISPATCHED_TASK");
    assert_eq!(worker.compactions(), [thread]);
    let view = worker.context(&next);
    assert_eq!(view["lastDecision"]["state"], "compact");
    assert_eq!(view["lastDecision"]["shortening"], "completed");
    assert_eq!(view["lastDecision"]["decidedBy"], "dispatcher");
    worker.rig.with_project_store(|store| {
        let found = store
            .list_bounded(
                "accounting-receipts",
                &|row| {
                    row.fields.get("agent_id") == Some(&s(&worker.id))
                        && row.fields.get("purpose") == Some(&s("compaction"))
                        && row.fields.get("outcome") == Some(&s("success"))
                },
                1,
                100,
            )
            .unwrap();
        let wefton_state_ports::store::Bounded::Complete(receipts) = found else {
            panic!("compaction was accounted more than once");
        };
        let [receipt] = receipts.as_slice() else {
            panic!("missing compaction receipt");
        };
        let observed = format!("{:?}", receipt.fields["observations"]);
        assert!(
            observed.contains("123") && observed.contains("23"),
            "{observed}"
        );
    });
}

#[test]
fn real_iso_runner_conversation_changes_skills_only_when_shortened() {
    for (mode, selected) in [("complete", "new-skill"), ("refuse", "old-skill")] {
        let worker = Worker::with_compaction(mode);
        for name in ["old-skill", "new-skill"] {
            let path = worker.rig.repo.join(name);
            fs::create_dir(&path).unwrap();
            fs::write(
                path.join("SKILL.md"),
                format!(
                    "---\nname: {name}\ndescription: Fixture instructions\n---\nRead the fixture.\n"
                ),
            )
            .unwrap();
            worker.rig.ok(&[
                "skill",
                "add",
                name,
                "--project",
                PROJECT,
                "--actor",
                &worker.rig.lead_actor(),
            ]);
        }
        let choose_old = |task: &str| {
            worker.rig.with_project_store(|store| {
                store
                    .update("tasks", task, None, &mut |row| {
                        row.fields
                            .insert("skills".into(), JsonValue::Array(vec![s("old-skill")]));
                        Ok(None)
                    })
                    .unwrap();
            })
        };
        choose_old(&worker.task);
        let thread = worker.ask_turn();
        worker.runner("stop");
        worker.close_first_task();
        let next = worker.dispatch_with_skills(Some("compact"), Some("new-skill"));
        worker.runner("start");
        worker.assert_resumed(1, &thread, "CTXKEEP_DISPATCHED_TASK");
        choose_old(&next);
        worker.send("CTXKEEP_SKILLS_FOLLOWUP", Some(&next));
        worker.assert_resumed(2, &thread, "CTXKEEP_SKILLS_FOLLOWUP");

        let mut transcript = String::new();
        fs::File::open(worker.worktree.join(SKILLS))
            .unwrap()
            .take(16 * 1024)
            .read_to_string(&mut transcript)
            .unwrap();
        let placed: Vec<Vec<String>> = transcript
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(placed, [["old-skill"], [selected], [selected]]);
    }
}

#[test]
fn real_iso_runner_conversation_compaction_stays_working_and_stops() {
    for mode in ["slow", "no-ack"] {
        let worker = Worker::with_compaction(mode);
        let thread = worker.ask_turn();
        worker.runner("stop");
        worker.close_first_task();
        let next = worker.dispatch(Some("compact"));
        worker.runner("start");
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let status = worker.rig.ok(&[
                "runner",
                "status",
                "--project",
                PROJECT,
                "--actor",
                "human:test",
            ]);
            if status.contains(&format!(
                "{}: working, shortening the conversation",
                worker.id
            )) && worker.compactions().as_slice() == [thread.as_str()]
            {
                break;
            }
            assert!(Instant::now() < deadline, "{status}");
            std::thread::sleep(Duration::from_millis(100));
        }
        if mode == "slow" {
            fs::write(worker.worktree.join(RELEASE_COMPACTION), b"").unwrap();
            worker.assert_resumed(1, &thread, "CTXKEEP_DISPATCHED_TASK");
            assert_eq!(
                worker.context(&next)["lastDecision"]["shortening"],
                "completed"
            );
        } else {
            let start = Instant::now();
            worker.runner("stop");
            assert!(start.elapsed() < Duration::from_secs(15));
            assert_eq!(worker.compactions(), [thread]);
            assert_eq!(
                fs::read_to_string(worker.worktree.join(LOG))
                    .unwrap()
                    .lines()
                    .count(),
                1
            );
        }
    }
}

#[test]
fn real_iso_runner_conversation_compaction_refusal_and_timeout() {
    for (mode, outcome) in [("refuse", "refused"), ("hang", "timed-out")] {
        let worker = Worker::with_compaction(mode);
        let thread = worker.ask_turn();
        worker.runner("stop");
        worker.close_first_task();
        let next = worker.dispatch(Some("compact"));
        worker.runner("start");
        let [method, resumed, prompt] = worker.turn(1);
        assert_eq!(method, "thread/resume");
        assert_eq!(resumed, thread);
        assert!(prompt.contains("CTXKEEP_DISPATCHED_TASK"));
        assert_eq!(worker.compactions(), [thread]);
        let view = worker.context(&next);
        assert_eq!(view["lastDecision"]["state"], "continue");
        assert_eq!(view["lastDecision"]["shortening"], outcome);
    }
}

#[test]
fn real_iso_runner_conversation_dispatch_new_default_and_leader() {
    for (directive, leader, expected, source) in [
        (Some("new"), None, "new", "dispatcher"),
        (None, None, "new", "host"),
        (Some("unknown"), None, "new", "host"),
        (Some("compact"), Some("continue"), "continue", "leader"),
    ] {
        let worker = Worker::new();
        let thread = worker.ask_turn();
        worker.runner("stop");
        worker.close_first_task();
        if let Some(leader) = leader {
            worker.set_context(leader);
        }
        let next = worker.dispatch(directive);
        // Plant the sentinel after assignment, before the host chooses how to
        // launch this conversation.
        fs::write(worker.worktree.join("locally-kept.txt"), "keep").unwrap();
        worker.runner("start");
        let [method, next_thread, _] = worker.turn(1);
        if expected == "new" {
            assert_eq!(method, "thread/start");
            assert_ne!(thread, next_thread);
        } else {
            assert_eq!(method, "thread/resume");
            assert_eq!(thread, next_thread);
        }
        assert!(worker.worktree.join("locally-kept.txt").is_file());
        assert!(worker.compactions().is_empty());
        let view = worker.context(&next);
        assert_eq!(view["lastDecision"]["state"], expected);
        assert_eq!(view["lastDecision"]["decidedBy"], source);
    }
}

#[test]
fn real_iso_runner_conversation_recovers_after_compaction() {
    let worker = Worker::new();
    let thread = worker.ask_turn();
    worker.runner("stop");
    worker.close_first_task();
    let next = worker.dispatch(Some("compact"));
    worker.rig.with_project_store(|store| {
        store
            .insert(
                "retry-stop",
                &InsertRecord {
                    id: "after-context-compaction".into(),
                    fields: [("armed".into(), JsonValue::Bool(true))].into(),
                },
            )
            .unwrap();
    });
    worker.runner("start");
    worker.assert_resumed(1, &thread, "CTXKEEP_DISPATCHED_TASK");
    assert_eq!(worker.compactions(), [thread]);
    worker.rig.with_project_store(|store| {
        let crash = store
            .get("retry-stop", "after-context-compaction")
            .unwrap()
            .unwrap();
        assert_eq!(crash.fields.get("fired"), Some(&JsonValue::Bool(true)));
    });
    let view = worker.context(&next);
    assert_eq!(view["lastDecision"]["shortening"], "already-attempted");
}

#[test]
fn real_iso_runner_conversation_dispatch_pack_shows_recent_work() {
    let worker = Worker::new();
    worker.ask_turn();
    worker.runner("stop");
    let folder = worker.worktree.join("recent/subdir");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("file.txt"), "completed fixture work").unwrap();
    let tip = git_commit(&worker.worktree, "recent work");
    let task = &worker.task;
    worker.rig.ok(&[
        "task",
        "report",
        task,
        "--actor",
        &format!("agent:{}", worker.id),
        "--project",
        PROJECT,
        "--summary",
        &format!("TASK_REPORT {task}: COMPLETE tip={tip} recorded recent work"),
    ]);
    worker.close_first_task();
    worker.dispatch(Some("new"));
    let directory = wefton_foundation::core_path_key::checked_dispatch_pack_dir(
        &worker.rig.root,
        PROJECT,
        &worker.rig.disp,
    )
    .unwrap();
    let mut pack = String::new();
    fs::File::open(directory.join("pack.md"))
        .unwrap()
        .take(256 * 1024)
        .read_to_string(&mut pack)
        .unwrap();
    assert!(
        pack.lines()
            .any(|line| line.contains(BRIEF) && line.contains("folders: recent/subdir")),
        "{pack}"
    );
}

#[test]
fn real_iso_runner_conversation_legacy_run_id() {
    let worker = Worker::new();
    let thread = worker.ask_turn();
    worker.runner("stop");
    let project = open_project_store(worker.rig.root.join("projects").join(PROJECT));
    let run = project
        .list_bounded(
            "runs",
            &|row| row.fields.get("agentId") == Some(&s(&worker.id)),
            2,
            100,
        )
        .unwrap();
    let wefton_state_ports::store::Bounded::Complete(runs) = run else {
        panic!("too many fixture runs");
    };
    let [run] = runs.as_slice() else {
        panic!("expected one run")
    };
    put(
        &crate::harness::review_loop::bind(&worker.rig.root),
        "context-state",
        &worker.id,
        [
            ("priorTaskId", run.fields["runId"].clone()),
            ("priorTurnCount", num(1)),
        ],
    );
    project
        .update("runtime-sessions", &worker.id, None, &mut |row| {
            assert!(row.fields.remove("contextMessageId").is_some());
            Ok(None)
        })
        .unwrap();
    let view = worker.context(&worker.task);
    assert_eq!(view["priorTaskId"], worker.task);
    worker.send("CTXKEEP_LEGACY_FOLLOWUP", Some(&worker.task));
    worker.runner("start");
    worker.assert_resumed(1, &thread, "CTXKEEP_LEGACY_FOLLOWUP");
}
