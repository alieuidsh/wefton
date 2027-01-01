//! ACCEPTANCE: one project through dispatch, question, review, merge and retry.
#![cfg(feature = "test-runtime")]

use super::*;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use wefton_feature_ports::required_checks::object as fields_of;
use wefton_state_ports::store::{Bounded, StoredRecord};

const VENDOR: &str = include_str!("secondturn_vendor.py");
const NEXT_MODEL: &str = "gpt-5.6-sol";
const ANSWER: &str = "Use width seven. secondturn-answer-cobalt";
const LABEL_ANSWER: &str = "Use the fixture label. secondturn-answer-violet";
const FINDING: &str = "secondturn-finding-albatross";

struct Day {
    run: Run,
    actor: String,
    worker: String,
    dispatcher: String,
    reviewer: String,
}

fn seat(run: &Run, actor: &str, role: &str, name: &str, runtime: &str, model: &str) -> String {
    let mut args = vec![
        "agent",
        "spawn",
        "--project",
        PROJECT,
        "--actor",
        actor,
        "--role",
        role,
        "--name",
        name,
        "--runtime",
        runtime,
        "--model",
        model,
        "--effort",
        "high",
        "--seat",
    ];
    if role != "leader" {
        args.extend(["--from", &run.lead]);
    }
    id_in(&run.typed(&args), "agent_")
}

impl Day {
    fn new() -> Self {
        let mut run = start_with_vendor(VENDOR, Some(Duration::from_secs(45)));
        let mut services = compose(&run.root);
        services
            .state_inputs()
            .unwrap()
            .state
            .store()
            .update("model-policy", "policy", None, &mut |row| {
                let Some(JsonValue::Array(catalog)) = row.fields.get_mut("catalog") else {
                    panic!("rehearsal did not seed the runtime catalog");
                };
                catalog.push(object([
                    ("model", text(NEXT_MODEL)),
                    ("cli", text(RUNTIME)),
                    ("cliId", text(NEXT_MODEL)),
                    (
                        "efforts",
                        JsonValue::Array(vec![text("medium"), text("high")]),
                    ),
                ]));
                Ok(None)
            })
            .unwrap();
        close(&mut services);
        run.lead = seat(&run, "human:test", "leader", "lead", RUNTIME, MODEL);
        run.typed(&[
            "leader",
            "acquire",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--agent",
            &run.lead,
            "--ttl",
            "7200",
        ]);
        let actor = format!("agent:{}", run.lead);
        let worker = seat(&run, &actor, "worker", "eng", RUNTIME, MODEL);
        let dispatcher = seat(&run, &actor, "dispatcher", "disp", RUNTIME, MODEL);
        let reviewer = seat(&run, &actor, "reviewer", "rev", MUSE, MUSE_MODEL);
        let day = Self {
            run,
            actor,
            worker,
            dispatcher,
            reviewer,
        };
        for pool in [RUNTIME, MUSE] {
            day.cli(&["runtime-hold", "clear", "--pool", pool, "--for", "2h"]);
        }
        day.cli(&["project", "limits", "set", "review.start_retry_s=1"]);
        day.cli(&["runner", "stop"]);
        day.start_runner();
        day
    }

    fn cli(&self, args: &[&str]) -> String {
        self.run
            .typed(&[args, &["--project", PROJECT, "--actor", &self.actor]].concat())
    }

    fn start_runner(&self) {
        let output = self.cli(&["runner", "start", "--interval", "0.5", "--daemon"]);
        // Start says in one line that it runs and how to see it.
        assert!(
            output.contains("Runner started") && output.contains("runner status"),
            "SECONDTURN start-runner {output}"
        );
        let status_command = output.split('`').nth(1).expect("runner status command");
        assert!(
            status_command.contains(&format!("--actor {}", self.actor))
                && status_command.contains("--data-dir")
                && status_command.contains(self.run.root.to_str().unwrap()),
            "status command lost its caller or data directory: {status_command}"
        );
        eprintln!("SECONDTURN start-runner {output}");
    }

    fn wait_question(&self, marker: &str) {
        let notice = self.until("question to the leader", || {
            let inbox = self.cli(&["inbox"]);
            inbox.contains(marker).then_some(inbox)
        });
        assert!(!notice.contains("wefton wefton task show"));
        eprintln!("SECONDTURN leader-inbox {notice}");
    }

    fn change_worker_model(&self) {
        let output = self.cli(&[
            "agent",
            "set-model",
            &self.worker,
            "--model",
            NEXT_MODEL,
            "--effort",
            "medium",
        ]);
        eprintln!("SECONDTURN set-model {output}");
    }

    fn find_message(&self, predicate: impl Fn(&StoredRecord) -> bool) -> Option<StoredRecord> {
        let mut services = compose(&self.run.root);
        let found = services
            .state_inputs()
            .unwrap()
            .state
            .project_store(PROJECT)
            .unwrap()
            .list_bounded("messages", &predicate, 4, 256)
            .unwrap();
        close(&mut services);
        let Bounded::Complete(rows) = found else {
            panic!("message lookup exceeded the fixture's expected record counts");
        };
        rows.into_iter().next()
    }

    fn vendor_exit_notice(&self, message: &str) -> StoredRecord {
        let notice = self.until("terminal notice for the intercepted turn", || {
            self.find_message(|row| {
                row.fields.get("body").and_then(fields_of).is_some_and(|body| {
                    matches!(body.get("inReplyTo"), Some(JsonValue::String(id)) if id == message)
                        && matches!(body.get("text"), Some(JsonValue::String(text)) if text.contains("Exit code 42"))
                })
            })
        });
        eprintln!("SECONDTURN vendor-exit {} {:?}", notice.id, notice.fields);
        notice
    }

    fn recover_vendor_exit(&self, message: &str, task: &str) {
        self.vendor_exit_notice(message);
        let delivery = self.until("delivery state after the vendor exited", || {
            let delivery = self.message_delivery(message)?;
            matches!(delivery.0.as_str(), "ACKNOWLEDGED" | "FAILED").then_some(delivery)
        });
        let sent = if delivery.0 == "FAILED" {
            self.run
                .typed(&["message", "retry", message, "--actor", &self.actor])
        } else {
            self.cli(&[
                "message",
                "send",
                &self.worker,
                "Continue the interrupted label task.",
                "--task",
                task,
            ])
        };
        eprintln!("SECONDTURN recover-vendor-exit {delivery:?} {sent}");
    }

    fn message_delivery(&self, message: &str) -> Option<(String, Option<String>)> {
        let mut services = compose(&self.run.root);
        let row = services
            .state_inputs()
            .unwrap()
            .state
            .project_store(PROJECT)
            .unwrap()
            .get("messages", message)
            .unwrap();
        close(&mut services);
        let row = row?;
        let string = |name| match row.fields.get(name) {
            Some(JsonValue::String(value)) => Some(value.clone()),
            _ => None,
        };
        Some((string("delivery_state")?, string("outcome")))
    }

    fn copy_is_disposed(&self, task: &str, revision: u64) {
        let request = self
            .find_message(|row| {
                row.fields.get("task_id") == Some(&text(task))
                && row.fields.get("body").and_then(fields_of).is_some_and(|body| {
                    body.get("kind") == Some(&text("review_request"))
                        && matches!(body.get("reportRevision"), Some(JsonValue::Number(value))
                            if value.as_u64() == Some(revision))
                })
            })
            .expect("review request for the disposed copy");
        let copy = fields_of(&request.fields["body"])
            .unwrap()
            .get("artifact")
            .and_then(fields_of)
            .unwrap();
        let Some(JsonValue::String(path)) = copy.get("copyDir") else {
            panic!("review request has no host copy path");
        };
        let path = Path::new(path);
        assert!(path.starts_with(self.run.root.join("review-copies")));
        self.until("disposal of the review copy", || {
            match path.symlink_metadata() {
                Ok(_) => None,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(()),
                Err(error) => panic!("{}: {error}", path.display()),
            }
        });
    }

    fn approve_skill(&self, name: &str, description: &str) {
        let folder = self.run.sample.parent().unwrap().join(name);
        fs::create_dir(&folder).unwrap();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(
            folder.join("SKILL.md"),
            format!(
                "---\nname: {name}\ndescription: {description}\n---\nUse only for this fixture.\n"
            ),
        )
        .unwrap();
        self.cli(&["skill", "add", folder.to_str().unwrap(), "--for", "worker"]);
    }

    fn dispatch(&self, goal: &str, entry: &str) -> String {
        let brief = self.run.root.join("secondturn-brief.md");
        fs::write(
            &brief,
            format!(
                "TIER: T2\nGOAL: {goal}\nENTRIES: {entry}\nCHECKS: commit the result.\n\
             LIMITS: change only the entry file.\nREPORT: what changed and the commit id.\n"
            ),
        )
        .unwrap();
        let task = id_in(
            &self.cli(&["task", "create", "--brief-file", brief.to_str().unwrap()]),
            "task_",
        );
        self.cli(&["agent", "ask", "--agent", &self.dispatcher, "--task", &task]);
        task
    }

    fn until<T>(&self, what: &str, mut check: impl FnMut() -> Option<T>) -> T {
        let end = Instant::now() + Duration::from_secs(150);
        loop {
            if let Some(value) = check() {
                return value;
            }
            assert!(Instant::now() < end, "{what}{}", self.run.picture());
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    fn capture(&self, agent: &str, sessions: &str, index: usize, step: &str) -> Value {
        let dir = self.run.root.join("agent-state").join(agent).join(sessions);
        let value = self.until(step, || {
            let files = match fs::read_dir(&dir) {
                Ok(files) => files,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
                Err(error) => panic!("{}: {error}", dir.display()),
            };
            let mut records = Vec::new();
            for (position, file) in files.take(257).enumerate() {
                assert!(
                    position < 256,
                    "{} exceeded capture directory limit",
                    dir.display()
                );
                let file = file.unwrap();
                let name = file.file_name();
                let name = name.to_string_lossy();
                if name.starts_with("secondturn-") && name.ends_with(".json") {
                    records.push(file.path());
                }
            }
            records.sort_unstable();
            let path = records.get(index)?;
            let file = fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(path)
                .unwrap();
            assert!(file.metadata().unwrap().is_file(), "{}", path.display());
            let mut bytes = Vec::new();
            file.take(512 * 1024 + 1).read_to_end(&mut bytes).unwrap();
            assert!(
                bytes.len() <= 512 * 1024,
                "{} exceeded capture limit",
                path.display()
            );
            Some(serde_json::from_slice::<Value>(&bytes).expect("complete vendor capture"))
        });
        eprintln!("SECONDTURN {step} {value}");
        assert!(
            value["argv"]
                .as_array()
                .is_some_and(|argv| !argv.is_empty())
        );
        assert!(value["env"].as_array().is_some_and(|env| !env.is_empty()));
        assert!(
            value["cwd"]
                .as_str()
                .is_some_and(|cwd| cwd.starts_with('/'))
        );
        assert!(
            value["conversation"]
                .as_str()
                .is_some_and(|id| !id.is_empty())
        );
        assert!(value["skills"].is_object());
        assert!(!prompt(&value).is_empty());
        value
    }

    fn worker(&self, index: usize, step: &str) -> Value {
        self.capture(&self.worker, "codex/sessions", index, step)
    }

    fn reviewer(&self, index: usize, step: &str) -> Value {
        self.capture(
            &self.reviewer,
            "muse/.local/share/muse/sessions",
            index,
            step,
        )
    }

    fn dispatcher(&self, index: usize, step: &str) -> Value {
        self.capture(&self.dispatcher, "codex/sessions", index, step)
    }

    fn merge(&self, task: &str) -> String {
        let tip = self.run.passed(task);
        let verified = self.cli(&["review", "verify", "--task", task]);
        assert!(
            verified.contains(&tip),
            "verification did not name {tip}: {verified}"
        );
        let base = local_git(&self.run.sample, &["rev-parse", "main"]);
        self.cli(&[
            "review",
            "promote",
            "--task",
            task,
            "--expect-main",
            base.trim(),
        ]);
        assert_eq!(
            local_git(&self.run.sample, &["rev-parse", "main"]).trim(),
            tip
        );
        self.cli(&["task", "close", task]);
        self.run.until(task, "state", "DONE");
        eprintln!("SECONDTURN merged and closed {task} {tip}");
        tip
    }
}

fn prompt(capture: &Value) -> &str {
    capture["prompt"].as_str().expect("vendor prompt")
}

fn through_first_question(day: &Day) -> String {
    let task = day.dispatch(
        "Add the width conversion. secondturn-width",
        "textkit/size.py",
    );
    let dispatch = day.dispatcher(0, "dispatch-1");
    assert!(prompt(&dispatch).contains(&task));
    assert!(prompt(&dispatch).contains("Role L1 active (dispatcher)"));
    assert!(
        dispatch["native_role_instructions"]
            .as_str()
            .unwrap()
            .contains("# Dispatcher")
    );
    for name in ["brief.md", "pack.md"] {
        assert!(
            prompt(&dispatch).contains(dispatch["dispatch_files"][name].as_str().unwrap().trim()),
            "{name}"
        );
    }
    assert!(prompt(&dispatch).contains("Context pack (role: dispatcher)"));
    let first = day.worker(0, "worker-question");
    assert!(prompt(&first).contains("secondturn-width"));
    assert!(prompt(&first).contains("worktree: /work"));
    assert!(prompt(&first).contains("Role L1 active (worker)"));
    assert!(
        first["native_role_instructions"]
            .as_str()
            .unwrap()
            .contains("# Worker")
    );
    day.wait_question("secondturn-question");
    task
}

fn through_first_report(day: &Day) -> (String, Value) {
    let task = through_first_question(day);
    day.cli(&["message", "send", &day.worker, ANSWER, "--task", &task]);
    let report = day.worker(1, "worker-answer-report");
    assert!(prompt(&report).contains(ANSWER));
    (task, report)
}

fn through_first_review(day: &Day) -> (String, Value, Value) {
    let (task, _) = through_first_report(day);
    let review = day.reviewer(0, "review-fail");
    assert!(prompt(&review).contains(&task));
    let rework = day.worker(2, "worker-rework");
    assert!(
        prompt(&rework).contains(FINDING),
        "repair turn lacks the finding"
    );
    day.copy_is_disposed(&task, 1);
    (task, review, rework)
}

#[test]
fn real_iso_secondturn_day() {
    eprintln!(
        "SECONDTURN installed program {}",
        env!("CARGO_BIN_EXE_wefton")
    );
    let day = Day::new();
    day.approve_skill(
        "width-conversion",
        "Width conversion for width size and numerical units",
    );
    day.approve_skill(
        "inventory-labels",
        "Inventory labels and textual classification",
    );
    let (first, fail, _) = through_first_review(&day);
    let pass = day.reviewer(1, "review-pass");
    assert!(prompt(&pass).contains(&first));
    assert_eq!(pass["model"], MUSE_MODEL);
    assert!(prompt(&pass).contains("Role profile: reviewer"));
    assert!(pass.get("native_role_instructions").is_none());
    assert_eq!(pass["effort"], "high");
    assert_ne!(fail["conversation"], pass["conversation"]);
    assert!(fail["opened"]["resume"].is_null() && pass["opened"]["resume"].is_null());
    let first_tip = day.merge(&first);
    day.copy_is_disposed(&first, 2);
    assert_eq!(
        local_git(&day.run.sample, &["show", "main:textkit/size.py"]),
        "WIDTH = 7"
    );

    let second = day.dispatch(
        "Add a second width conversion. secondturn-width",
        "textkit/size_two.py",
    );
    assert_ne!(first, second);
    let dispatch_again = day.dispatcher(1, "dispatch-2");
    assert!(prompt(&dispatch_again).contains(&second));
    let again = day.worker(3, "worker-same-kind");
    assert!(prompt(&again).contains("textkit/size_two.py"));
    for capture in [&dispatch_again, &again] {
        assert!(prompt(capture).contains("similar_orders: (BM25 over closed tasks)"));
        assert!(prompt(capture).lines().any(|line| {
            line.trim_start().starts_with(&first) && line.contains("first pass FAIL | rework 1")
        }));
    }
    assert_ne!(first_tip, day.merge(&second));
    day.reviewer(2, "review-second");

    let third = day.dispatch(
        "Write textual inventory labels. secondturn-label",
        "textkit/labels.md",
    );
    assert!(prompt(&day.dispatcher(2, "dispatch-3")).contains(&third));
    let label_question = day.worker(4, "worker-different-kind");
    assert!(prompt(&label_question).contains("textkit/labels.md"));
    assert_eq!(label_question["model"], MODEL);
    day.wait_question("secondturn-label-question");

    day.change_worker_model();
    eprintln!("SECONDTURN stop-runner {}", day.cli(&["runner", "stop"]));
    let queued = day.cli(&[
        "message",
        "send",
        &day.worker,
        LABEL_ANSWER,
        "--task",
        &third,
    ]);
    eprintln!("SECONDTURN answer-while-stopped {queued}");
    day.start_runner();

    let died = day.worker(5, "worker-crash-after-restart");
    assert!(prompt(&died).contains(LABEL_ANSWER));
    assert_eq!(died["model"], NEXT_MODEL);
    assert_eq!(died["effort"], "medium");
    let message = id_in(&queued, "msg_");
    day.recover_vendor_exit(&message, &third);
    let retry = day.worker(6, "worker-retry");
    assert!(prompt(&retry).contains(&third));
    assert!(
        prompt(&retry).lines().any(|line| {
            line.starts_with("RETRY-COMMIT: ") && line.ends_with("secondturn textkit/labels.md")
        }),
        "the retry must recover the durable commit from Git"
    );
    day.reviewer(3, "review-third");
    let tip = day.merge(&third);
    let log = local_git(
        &day.run.sample,
        &["log", "--format=%s", &tip, "--", "textkit/labels.md"],
    );
    assert_eq!(log.trim(), "secondturn textkit/labels.md");
    day.cli(&["runner", "stop"]);
}

#[test]
fn real_iso_secondturn_rework_finding_once() {
    let day = Day::new();
    let (_, _, repair) = through_first_review(&day);
    assert!(prompt(&repair).contains("round 1/"));
    assert_eq!(
        prompt(&repair).matches(FINDING).count(),
        1,
        "repair prompt repeated the same finding"
    );
}

#[test]
fn real_iso_secondturn_reviewer_names_report_model() {
    let day = Day::new();
    day.cli(&["settings", "set", "review.mode", "off"]);
    let (task, reported) = through_first_report(&day);
    assert_eq!(reported["model"], MODEL);
    day.run.until(&task, "state", "REPORTED");
    day.change_worker_model();
    day.cli(&["settings", "set", "review.diversity", "require"]);
    let mut services = compose(&day.run.root);
    let state = services.state_inputs().unwrap();
    let store = state.state.project_store(PROJECT).unwrap();
    let accepted = store.get("tasks", &task).unwrap().unwrap();
    let source = fields_of(&accepted.fields["reportRunRefs"]).unwrap();
    let JsonValue::String(source) = &source[&day.worker] else {
        panic!("report did not save its source run");
    };
    let bound = store.get("host-run-records", source).unwrap().unwrap();
    assert_eq!(bound.fields["model"], text(MODEL));
    assert_eq!(bound.fields["runtimeId"], text(RUNTIME));
    // A newer observation for the same task cannot account for the report.
    // Give it the reviewer's vendor to exercise the diversity gate as well.
    store
        .insert(
            "host-run-records",
            &wefton_state_ports::store::InsertRecord {
                id: "secondturn-later-run-observation".into(),
                fields: [
                    ("kind".into(), text("native-rpc")),
                    ("at".into(), text("2099-01-01T00:00:00.000Z")),
                    ("projectId".into(), text(PROJECT)),
                    ("agentId".into(), text(&day.worker)),
                    ("taskIds".into(), JsonValue::Array(vec![text(&task)])),
                    ("model".into(), text(MUSE_MODEL)),
                    ("runtimeId".into(), text(MUSE)),
                ]
                .into(),
            },
        )
        .unwrap();
    close(&mut services);
    day.cli(&[
        "review",
        "assign",
        "--task",
        &task,
        "--reviewer",
        &day.reviewer,
    ]);
    let review = day.reviewer(0, "review-after-worker-model-change");
    let author = prompt(&review)
        .lines()
        .find(|line| line.starts_with("engineer: "))
        .expect("reviewer pack names the author");
    assert!(
        author.contains(MODEL)
            && author.contains("(vendor: openai)")
            && !author.contains(NEXT_MODEL),
        "worker ran {MODEL}, reviewer received {author}"
    );
}

#[test]
fn real_iso_secondturn_worker_only_skill_stays_in_worker() {
    let day = Day::new();
    day.approve_skill(
        "width-conversion",
        "Width conversion for width size and numerical units",
    );
    day.dispatch(
        "Add the width conversion. secondturn-width",
        "textkit/size.py",
    );
    let dispatch = day.dispatcher(0, "dispatch-worker-only-skill");
    let worker = day.worker(0, "worker-approved-skill");
    let mounted = |capture: &Value| {
        capture["skills"]["/opt/wefton/skills"]
            .as_array()
            .unwrap()
            .iter()
            .any(|name| name == "width-conversion")
    };
    assert!(
        mounted(&worker),
        "worker must receive the skill approved for it"
    );
    assert!(
        prompt(&dispatch).contains("width-conversion | Width conversion for width size and numerical units | catalog only | approved for worker"),
        "dispatcher is missing the worker skill's catalog entry"
    );
    assert!(
        !mounted(&dispatch),
        "dispatcher received a worker-only skill folder"
    );
    assert!(
        dispatch["skills"]["/var/lib/wefton-state/.agents/skills"]
            .as_array()
            .is_some_and(|skills| { skills.iter().all(|name| name != "width-conversion") })
    );
}

#[test]
fn real_iso_secondturn_review_copy_path_resolves() {
    let day = Day::new();
    through_first_report(&day);
    let review = day.reviewer(0, "review-copy-path");
    assert_eq!(review["cwd"], "/work");
    assert_eq!(
        review["copy"]["directory"].as_bool(),
        Some(true),
        "the review prompt's copy path is unavailable: {}",
        review["copy"]
    );
}

#[test]
fn real_iso_secondturn_review_author_stays_aliased() {
    let day = Day::new();
    let (task, _) = through_first_report(&day);
    let review = day.reviewer(0, "review-author-alias");
    let request = day.find_message(|row| {
        matches!(row.fields.get("task_id"), Some(JsonValue::String(id)) if id == &task)
            && row.fields.get("body").and_then(fields_of).is_some_and(|body| {
                matches!(body.get("authorAlias"), Some(JsonValue::String(alias)) if alias.starts_with("author-"))
            })
    }).expect("review request should seal the author alias");
    let Some(JsonValue::String(alias)) = fields_of(&request.fields["body"])
        .unwrap()
        .get("authorAlias")
    else {
        panic!("review request has no author alias");
    };
    let prompt = prompt(&review);
    assert!(prompt.contains(&format!("engineer: {alias}")));
    let seat = day.run.root.join("worktrees").join(PROJECT).join("eng");
    let branch = local_git(&seat, &["branch", "--show-current"]);
    assert!(!branch.is_empty());
    for identity in [day.worker.as_str(), seat.to_str().unwrap(), branch.as_str()] {
        assert!(!prompt.contains(identity), "review exposed {identity}");
    }
    assert!(!prompt.contains("engineer_worktree:"));
}

#[test]
fn real_iso_secondturn_model_change_carries_pending_brief() {
    let day = Day::new();
    let task = through_first_question(&day);
    day.change_worker_model();
    day.cli(&["message", "send", &day.worker, ANSWER, "--task", &task]);
    let next = day.worker(1, "answer-after-changing-model");
    assert_eq!(next["model"], NEXT_MODEL);
    assert_eq!(next["opened"]["method"], "thread/start");
    assert!(prompt(&next).contains(ANSWER));
    assert_eq!(
        prompt(&next)
            .matches("GOAL: Add the width conversion. secondturn-width")
            .count(),
        1,
        "the new model needs the pending task brief once"
    );
}

#[test]
fn real_iso_secondturn_crash_notice_names_committed_file() {
    let day = Day::new();
    let task = through_first_question(&day);
    let answer = format!("{ANSWER} secondturn-exit-after-commit");
    let sent = day.cli(&["message", "send", &day.worker, &answer, "--task", &task]);
    let message = id_in(&sent, "msg_");
    let notice = day.vendor_exit_notice(&message);
    let seat = day.run.root.join("worktrees").join(PROJECT).join("eng");
    assert_eq!(
        local_git(&seat, &["show", "HEAD:textkit/size.py"]),
        "UNFINISHED = 7"
    );
    let body = fields_of(&notice.fields["body"]).unwrap();
    let head = local_git(&seat, &["rev-parse", "HEAD"]);
    let details = fields_of(&body["failure_details"]).unwrap();
    assert_eq!(details["commits"], JsonValue::Array(vec![text(&head)]));
    let changed = body
        .get("changed_files")
        .and_then(fields_of)
        .and_then(|changed| changed.get("paths"));
    assert!(
        matches!(changed, Some(JsonValue::Array(paths)) if paths.contains(&text("textkit/size.py"))),
        "exit notice omitted the committed file: {changed:?}"
    );
}

#[test]
fn real_iso_secondturn_crashed_request_reaches_terminal_delivery() {
    let day = Day::new();
    let task = through_first_question(&day);
    day.cli(&["runner", "stop"]);
    let answer = format!("{ANSWER} secondturn-exit-after-commit");
    let sent = day.cli(&["message", "send", &day.worker, &answer, "--task", &task]);
    let message = id_in(&sent, "msg_");
    day.start_runner();
    let notice = day.vendor_exit_notice(&message);
    assert_eq!(notice.fields.get("to"), Some(&text(&day.run.lead)));
    day.run.wait_rounds(&day.actor, 6);
    let delivery = day
        .message_delivery(&message)
        .expect("the interrupted request");
    assert_eq!(delivery, ("FAILED".into(), Some("process_exited".into())));
    assert!(day.find_message(|row| {
        row.id != notice.id && row.fields.get("body").and_then(fields_of).is_some_and(|body| {
            body.get("inReplyTo") == Some(&text(&message))
                && matches!(body.get("text"), Some(JsonValue::String(text)) if text.contains("Exit code 42"))
        })
    }).is_none(), "leader received the exit notice twice");
}

#[test]
fn real_iso_secondturn_garbled_turn_ends_its_request() {
    let day = Day::new();
    let task = through_first_question(&day);
    let answer = format!("{ANSWER} secondturn-exit-after-commit secondturn-garble");
    let sent = day.cli(&["message", "send", &day.worker, &answer, "--task", &task]);
    let message = id_in(&sent, "msg_");
    day.until("an end for the request of the dead turn", || {
        day.message_delivery(&message)
            .filter(|delivery| delivery.0 == "FAILED")
    });
}

#[test]
fn real_iso_secondturn_retried_request_reports_second_death() {
    eprintln!(
        "SECONDTURN installed program {}",
        env!("CARGO_BIN_EXE_wefton")
    );
    let day = Day::new();
    let task = through_first_question(&day);
    let answer = format!("{ANSWER} secondturn-exit-after-commit");
    let sent = day.cli(&["message", "send", &day.worker, &answer, "--task", &task]);
    let message = id_in(&sent, "msg_");
    let first = day.vendor_exit_notice(&message);
    assert_eq!(first.fields.get("to"), Some(&text(&day.run.lead)));
    let failed = || {
        day.message_delivery(&message).filter(|(state, outcome)| {
            state == "FAILED" && outcome.as_deref() == Some("process_exited")
        })
    };
    day.until("first death settled the request", failed);
    day.run
        .typed(&["message", "retry", &message, "--actor", &day.actor]);
    day.until("second death settled the request", failed);
    day.run.wait_rounds(&day.actor, 6);
    let second = day.find_message(|row| {
        row.id != first.id
            && row.fields.get("body").and_then(fields_of).is_some_and(|body| {
                body.get("inReplyTo") == Some(&text(&message))
                    && matches!(body.get("text"), Some(JsonValue::String(text)) if text.contains("Exit code 42"))
            })
    }).expect("leader received no new notice after the retried request died");
    assert_eq!(second.fields.get("to"), Some(&text(&day.run.lead)));
}

#[test]
fn real_iso_secondturn_retried_request_reports_second_explicit_failure() {
    eprintln!(
        "SECONDTURN installed program {}",
        env!("CARGO_BIN_EXE_wefton")
    );
    let day = Day::new();
    let task = through_first_question(&day);
    let answer = format!("{ANSWER} secondturn-exit-after-commit secondturn-explicit-failure");
    let sent = day.cli(&["message", "send", &day.worker, &answer, "--task", &task]);
    let message = id_in(&sent, "msg_");
    let notice = |exclude: Option<&str>| {
        day.find_message(|row| {
            exclude != Some(row.id.as_str())
                && row.fields.get("body").and_then(fields_of).is_some_and(|body| {
                    body.get("inReplyTo") == Some(&text(&message))
                        && matches!(body.get("text"), Some(JsonValue::String(text)) if text.contains("secondturn explicit failure"))
                })
        })
    };
    let first = day.vendor_exit_notice(&message);
    day.until("first failed delivery", || {
        day.message_delivery(&message).filter(|(state, outcome)| {
            state == "FAILED" && outcome.as_deref() == Some("process_exited")
        })
    });
    day.run
        .typed(&["message", "retry", &message, "--actor", &day.actor]);
    let second = day.until("second failed turn notice", || notice(Some(&first.id)));
    assert_eq!(second.fields.get("to"), Some(&text(&day.run.lead)));
}

#[test]
fn real_iso_committed_partial_starts_next_turn_without_leader() {
    let day = Day::new();
    let task = day.dispatch(
        "Finish the width in steps. secondturn-committed-partial",
        "textkit/size.py",
    );
    let first = day.worker(0, "committed partial first turn");
    let second = day.worker(1, "automatic follow-up turn");
    assert!(prompt(&first).contains("secondturn-committed-partial"));
    assert!(prompt(&second).contains(&task));
    day.until("worker finishes after automatic follow-up", || {
        let state = day.run.field("tasks", &task, "state");
        matches!(state.as_deref(), Some("REPORTED" | "VERIFIED" | "DONE")).then_some(())
    });
}

#[test]
fn real_iso_secondturn_answer_only_closes_in_one_turn() {
    let day = Day::new();
    let task = day.dispatch(
        "Answer what the default width is. secondturn-answer-only",
        "textkit/size.py",
    );
    day.run.until(&task, "state", "DONE");
    let mut services = compose(&day.run.root);
    let shown = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap()
        .get("tasks", &task)
        .unwrap()
        .expect("answer-only task record");
    close(&mut services);
    assert_eq!(
        shown.fields.get("answerNoChange"),
        Some(&JsonValue::Bool(true)),
        "answer-only task must be marked answerNoChange: {:?}",
        shown.fields
    );
    let close_note = match shown.fields.get("closeNote") {
        Some(JsonValue::String(s)) => s.as_str(),
        _ => "",
    };
    assert!(
        close_note.contains("no change"),
        "closeNote must mark no change in plain sight: {close_note}"
    );
    let first_turn = day.worker(0, "answer-only-worker-turn");
    assert!(
        prompt(&first_turn).contains("Nothing to commit"),
        "worker brief must explain 'Nothing to commit': {}",
        prompt(&first_turn)
    );
    // Exactly one worker turn ran.
    let worker_sessions = day
        .run
        .root
        .join("agent-state")
        .join(&day.worker)
        .join("codex/sessions");
    let worker_turns = fs::read_dir(&worker_sessions)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with("secondturn-") && name.ends_with(".json")
        })
        .count();
    assert_eq!(worker_turns, 1, "expected exactly one worker turn");
    // The leader received a message plainly marked no change.
    let delivery = day
        .find_message(|row| {
            row.fields.get("to") == Some(&text(&day.run.lead))
                && row.fields.get("task_id") == Some(&text(&task))
                && row
                    .fields
                    .get("body")
                    .and_then(fields_of)
                    .and_then(|body| body.get("text"))
                    .is_some_and(|v| matches!(v, JsonValue::String(t) if t.contains("No change:")))
        })
        .expect("leader delivery message must mark no change");
    let body_text = fields_of(&delivery.fields["body"])
        .and_then(|body| body.get("text"))
        .unwrap();
    assert!(
        matches!(body_text, JsonValue::String(t) if t.contains("No change:")),
        "{body_text:?}"
    );
}

#[test]
fn real_iso_secondturn_answer_without_marker_reasks_then_closes() {
    answer_after_reask("prefer");
}

#[test]
fn real_iso_secondturn_strict_review_answer_after_reask_closes_without_promote() {
    answer_after_reask("require");
}

fn answer_after_reask(diversity: &str) {
    let day = Day::new();
    day.cli(&["settings", "set", "review.mode", "standard"]);
    day.cli(&["settings", "set", "review.diversity", diversity]);
    let task = day.dispatch(
        "Answer what the default width is. secondturn-answer-reask",
        "textkit/size.py",
    );
    let second_turn = day.worker(1, "answer-reask-worker-turn");
    eprintln!("SECONDTURN reached answer re-ask for {task}");
    day.until("answer-only task to close", || {
        (day.run.field("tasks", &task, "state").as_deref() == Some("DONE")).then_some(())
    });
    let mut services = compose(&day.run.root);
    let shown = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap()
        .get("tasks", &task)
        .unwrap()
        .expect("answer-only task record");
    close(&mut services);
    assert_eq!(
        shown.fields.get("answerNoChange"),
        Some(&JsonValue::Bool(true)),
        "answer-only task must be marked answerNoChange: {:?}",
        shown.fields
    );
    assert!(
        prompt(&second_turn).contains("Do not redo the task")
            && prompt(&second_turn).contains("Nothing to commit")
            && prompt(&second_turn).contains("PARTIAL <what is left>"),
        "second turn must be the short re-ask: {}",
        prompt(&second_turn)
    );
    let worker_sessions = day
        .run
        .root
        .join("agent-state")
        .join(&day.worker)
        .join("codex/sessions");
    let worker_turns = fs::read_dir(&worker_sessions)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with("secondturn-") && name.ends_with(".json")
        })
        .count();
    assert_eq!(worker_turns, 2, "expected one short re-ask then close");
    let delivery = day
        .find_message(|row| {
            row.fields.get("to") == Some(&text(&day.run.lead))
                && row.fields.get("task_id") == Some(&text(&task))
                && row
                    .fields
                    .get("body")
                    .and_then(fields_of)
                    .and_then(|body| body.get("text"))
                    .is_some_and(|v| matches!(v, JsonValue::String(t) if t.contains("No change:")))
        })
        .expect("leader delivery message must mark no change");
    let body_text = fields_of(&delivery.fields["body"])
        .and_then(|body| body.get("text"))
        .unwrap();
    assert!(
        matches!(body_text, JsonValue::String(t) if t.contains("No change:")),
        "{body_text:?}"
    );
    let view = day.cli(&["task", "show", &task]);
    assert!(
        view.contains("answer saved") && !view.contains("review promote"),
        "{view}"
    );
    let wait = day.cli(&["wait", "--since", "m0.a0.r0", "--timeout", "1"]);
    assert!(!wait.contains("review promote"), "{wait}");
}

#[test]
fn real_iso_livefind4_unregistered_answer_reaches_leader_and_can_be_closed() {
    unregistered_answer("prefer");
}

#[test]
fn real_iso_livefind4_strict_review_unregistered_answer_can_be_closed() {
    unregistered_answer("require");
}

fn unregistered_answer(diversity: &str) {
    let day = Day::new();
    day.cli(&["settings", "set", "review.mode", "standard"]);
    day.cli(&["settings", "set", "review.diversity", diversity]);
    let task = day.dispatch(
        "Answer what the default width is. secondturn-answer-unstructured",
        "textkit/size.py",
    );
    day.worker(1, "unstructured-answer-reask");
    let notice = day.until("the unregistered answer to reach the leader", || {
        day.find_message(|row| {
            row.fields.get("to") == Some(&text(&day.run.lead))
                && row.fields.get("task_id") == Some(&text(&task))
                && row.fields.get("body").and_then(fields_of).is_some_and(|body| {
                    matches!(body.get("kind"), Some(JsonValue::String(kind)) if kind == "worker_report_unregistered")
                })
        })
    });
    let body = fields_of(&notice.fields["body"]).unwrap();
    let JsonValue::String(shown) = &body["text"] else {
        panic!("missing notice text")
    };
    assert!(shown.contains("The default width is 7."), "{shown}");
    assert!(
        shown.contains(&format!("task close {task} --answered")),
        "{shown}"
    );
    let command = shown
        .split('`')
        .find(|part| part.starts_with("wefton task close "))
        .expect("notice has the complete close command");
    let words: Vec<_> = command.split_whitespace().collect();
    assert_eq!(words.first(), Some(&"wefton"));
    assert!(
        !words.iter().any(|word| word.contains('\'')),
        "fixture expects shell-safe ids: {command}"
    );
    let mut call = wefton_testkit::command_from("/bin/sh");
    call.args([
        "-c",
        "umask 0002\nexec \"$0\" \"$@\"",
        env!("CARGO_BIN_EXE_wefton"),
    ])
    .args(&words[1..])
    .env_clear()
    .env("PATH", "/usr/bin:/bin")
    .env("HOME", &day.run.home)
    .env("WEFTON_LANG", "en")
    .env("WEFTON_RUNNER_AUTO_START", "1")
    .current_dir(&day.run.sample);
    wefton_testkit::test_lang::pin_child_lang_after_clear(&mut call);
    let output =
        crate::harness::ext::run_command_timeout(&mut call, Duration::from_secs(30)).unwrap();
    assert!(output.status.success(), "{command}: {output:?}");
    let closed = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(closed.contains("nothing to merge"), "{closed}");
    assert!(!closed.contains("review promote"), "{closed}");
    let replay = day.cli(&["task", "close", &task, "--answered"]);
    assert!(
        replay.contains("answer saved") && !replay.contains("review promote"),
        "{replay}"
    );
    let shown = day.cli(&["task", "show", &task]);
    assert!(shown.contains("next: none"), "{shown}");
    assert!(!shown.contains("review promote"), "{shown}");
    assert_eq!(
        day.run.field("tasks", &task, "state").as_deref(),
        Some("DONE")
    );
    let row = day.run.task(&task).unwrap();
    assert_eq!(
        row.fields.get("answerNoChange"),
        Some(&JsonValue::Bool(true))
    );
}

#[test]
fn real_iso_livefind4_dirty_unregistered_answer_is_visible_but_not_closed() {
    let day = Day::new();
    let task = day.dispatch(
        "Answer the width. secondturn-answer-dirty",
        "textkit/size.py",
    );
    day.worker(1, "dirty-answer-reask");
    let notice = day.until("dirty answer reaches leader", || day.find_message(|row| {
        row.fields.get("to") == Some(&text(&day.run.lead))
            && row.fields.get("task_id") == Some(&text(&task))
            && row.fields.get("body").and_then(fields_of).is_some_and(|body| {
                matches!(body.get("kind"), Some(JsonValue::String(kind)) if kind == "worker_report_unregistered")
            })
    }));
    let body = fields_of(&notice.fields["body"]).unwrap();
    let JsonValue::String(shown) = &body["text"] else {
        panic!("missing notice text")
    };
    assert!(shown.contains("The default width is 7."), "{shown}");
    assert!(!shown.contains("--answered"), "{shown}");
    let (ok, output) = day.run.command(&[
        "task",
        "close",
        &task,
        "--answered",
        "--project",
        PROJECT,
        "--actor",
        &day.actor,
    ]);
    assert!(!ok, "dirty worktree must not be closed: {output}");
    assert_ne!(
        day.run.field("tasks", &task, "state").as_deref(),
        Some("DONE")
    );
}

#[test]
fn real_iso_livefind4_answer_close_waits_for_worker_seat_not_other_seats() {
    let day = Day::new();
    let task = day.dispatch(
        "Answer the width. secondturn-answer-held",
        "textkit/size.py",
    );
    day.worker(1, "held-answer-reask");
    let (ok, output) = day.run.command(&[
        "task",
        "close",
        &task,
        "--answered",
        "--project",
        PROJECT,
        "--actor",
        &day.actor,
    ]);
    assert!(!ok, "a live worker was closed: {output}");
    assert_ne!(
        day.run.field("tasks", &task, "state").as_deref(),
        Some("DONE")
    );
    fs::write(
        day.run
            .root
            .join("agent-state")
            .join(&day.worker)
            .join("codex/sessions/secondturn-release"),
        "go",
    )
    .unwrap();
    day.until("answer notice", || {
        day.find_message(|row| {
            row.fields.get("task_id") == Some(&text(&task))
                && row
                    .fields
                    .get("body")
                    .and_then(fields_of)
                    .is_some_and(|body| {
                        matches!(body.get("answerTurn"), Some(JsonValue::String(_)))
                    })
        })
    });
    let tree = wefton_host_state::run_locks::take_shared(
        &day.run.root,
        &wefton_host_state::run_locks::seat_key(PROJECT, &day.worker),
        Duration::ZERO,
    )
    .unwrap();
    let (ok, output) = day.run.command(&[
        "task",
        "close",
        &task,
        "--answered",
        "--project",
        PROJECT,
        "--actor",
        &day.actor,
    ]);
    assert!(!ok, "a retained worker tree was ignored: {output}");
    drop(tree);
    let mut services = compose(&day.run.root);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    let other = store
        .acquire_file_lock(
            &wefton_state_ports::store::seat_turn_lock_path(PROJECT, "other-seat"),
            &wefton_state_ports::store::default_lock_options(),
        )
        .unwrap();
    day.cli(&["task", "close", &task, "--answered"]);
    assert_eq!(
        day.run.field("tasks", &task, "state").as_deref(),
        Some("DONE")
    );
    drop(other);
    close(&mut services);
    day.cli(&["task", "close", &task, "--answered"]);
}

fn suspend(day: &Day) -> Value {
    let report = day.run.typed(&[
        "setup",
        "--operation",
        "suspend-effects",
        "--actor",
        "human:test",
        "--json",
    ]);
    serde_json::from_str(&report).unwrap_or_else(|_| panic!("{report}"))
}

fn turns(day: &Day, agent: &str) -> usize {
    let dir = day
        .run
        .root
        .join("agent-state")
        .join(agent)
        .join("codex/sessions");
    let files = match fs::read_dir(&dir) {
        Ok(files) => files,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return 0,
        Err(error) => panic!("{}: {error}", dir.display()),
    };
    files
        .take(257)
        .enumerate()
        .filter(|(i, item)| {
            assert!(*i < 256);
            let name = item.as_ref().unwrap().file_name();
            let name = name.to_string_lossy();
            name.starts_with("secondturn-") && name.ends_with(".json")
        })
        .count()
}

#[test]
fn real_iso_effect_suspension_ask_run_waits_for_human_resume() {
    let day = Day::new();
    let pause = suspend(&day);
    assert_eq!(pause["running"], 0);
    assert_eq!(pause["waiting"], 0);
    let brief = day.run.root.join("ask-brief.md");
    fs::write(&brief, "TIER: T2\nGOAL: Answer the width. secondturn-answer-only\nENTRIES: textkit/size.py\nCHECKS: read the width.\nLIMITS: no changes.\nREPORT: the width.\n").unwrap();
    let task = id_in(
        &day.cli(&["task", "create", "--brief-file", brief.to_str().unwrap()]),
        "task_",
    );
    let (ok, refusal) = day.run.command(&[
        "agent",
        "ask",
        "--agent",
        &day.worker,
        "--task",
        &task,
        "--run",
        "--project",
        PROJECT,
        "--actor",
        &day.actor,
    ]);
    assert!(!ok, "{refusal}");
    let resume = pause["resume"].as_str().unwrap();
    assert!(resume.contains("wefton setup --operation resume-effects --data-dir"));
    assert!(
        refusal.lines().any(|line| line.contains("suspended")
            && line.contains("human:test")
            && line.contains(pause["since"].as_str().unwrap())
            && line.contains(resume)),
        "{refusal}"
    );
    let status: Value = serde_json::from_str(&day.run.typed(&["status", "--json"])).unwrap();
    assert_eq!(status["effectSuspension"]["resume"], resume);
    assert_eq!(status["ready"], false);
    assert!(day.run.typed(&["status"]).contains(resume));
    let (ok, message) = day.run.command(&[
        "setup",
        "--operation",
        "resume-effects",
        "--actor",
        &day.actor,
    ]);
    assert!(!ok, "{message}");
    let (ok, message) = day.run.command(&[
        "session",
        "run",
        "--agent",
        &day.worker,
        "--once",
        "--write",
        "--project",
        PROJECT,
        "--actor",
        &day.actor,
    ]);
    assert!(!ok && message.contains("suspended"), "{message}");
    // A host MCP client can supply arbitrary actor strings. It can neither
    // send this queued turn nor impersonate the human who lifts the pause.
    let legacy = ["mcp", "--mcp-surface", "legacy"];
    let (ok, output) = day.run.command_with(&legacy, |command| {
        use std::io::{Seek, Write};
        let mut input = tempfile::tempfile_in(&day.run.root).unwrap();
        for (id, name, args) in [
            (
                1,
                "session",
                vec![
                    "run",
                    "--agent",
                    &day.worker,
                    "--once",
                    "--write",
                    "--project",
                    PROJECT,
                    "--actor",
                    &day.actor,
                ],
            ),
            (
                2,
                "setup",
                vec!["--operation", "resume-effects", "--actor", "human:test"],
            ),
        ] {
            let call = serde_json::json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
                "params":{"name":name,"arguments":{"args":args}}});
            writeln!(input, "{call}").unwrap();
        }
        input.rewind().unwrap();
        command.stdin(input);
    });
    assert!(
        ok && output.contains("effects_suspended") && output.contains("as a person at a terminal"),
        "{output}"
    );
    assert_eq!(output.matches("\"isError\":true").count(), 2, "{output}");
    day.run.wait_rounds(&day.actor, 2);
    let queued = day
        .find_message(|row| {
            row.fields.get("task_id") == Some(&text(&task))
                && row.fields.get("to") == Some(&text(&day.worker))
        })
        .expect("ask kept its request");
    assert_eq!(queued.fields.get("delivery_state"), Some(&text("QUEUED")));
    let shown: Value = serde_json::from_str(&day.cli(&["task", "show", &task, "--json"])).unwrap();
    assert_eq!(shown["workerTurnReplies"], serde_json::json!([]));
    assert_eq!(shown["budgetModelCallsSpent"], 0);
    let again = suspend(&day);
    assert_eq!(again["since"], pause["since"]);
    assert_eq!(again["waiting"], 1, "{again}");
    assert_eq!(turns(&day, &day.worker), 0);
    day.run.typed(&["setup", "--operation", "resume-effects"]);
    day.until("the same request acknowledged", || {
        day.message_delivery(&queued.id)
            .filter(|(state, _)| state == "ACKNOWLEDGED")
    });
    day.run.wait_rounds(&day.actor, 2);
    assert_eq!(turns(&day, &day.worker), 1);
}

#[test]
fn real_iso_effect_suspension_between_intent_and_dispatcher_send() {
    let day = Day::new();
    let arm = day.run.root.join("scratch/route-recovery-intent");
    fs::create_dir_all(arm.parent().unwrap()).unwrap();
    fs::write(&arm, b"").unwrap();
    let task = day.dispatch(
        "Answer the width. secondturn-answer-only",
        "textkit/size.py",
    );
    let marker = day.run.root.join("route-recovery-point");
    day.until("dispatcher send intent", || marker.exists().then_some(()));
    let pause = suspend(&day);
    assert_eq!(pause["running"], 0, "{pause}");
    assert_eq!(pause["waiting"], 1, "{pause}");
    fs::remove_file(arm).unwrap();
    day.until("request released to queue", || {
        day.find_message(|row| {
            row.fields.get("task_id") == Some(&text(&task))
                && row.fields.get("to") == Some(&text(&day.dispatcher))
                && row.fields.get("delivery_state") == Some(&text("QUEUED"))
        })
    });
    day.run.wait_rounds(&day.actor, 2);
    fs::remove_file(marker).unwrap();
    assert_eq!(turns(&day, &day.dispatcher), 0);
    assert_eq!(suspend(&day)["waiting"], 1);
    day.run.typed(&["setup", "--operation", "resume-effects"]);
    day.run.until(&task, "state", "DONE");
    assert_eq!(turns(&day, &day.dispatcher), 1);
    assert_eq!(turns(&day, &day.worker), 1);
}

#[test]
fn real_iso_effect_suspension_in_flight_worker_finishes() {
    let day = Day::new();
    let task = day.dispatch(
        "Answer the width. secondturn-answer-held",
        "textkit/size.py",
    );
    day.worker(1, "held-answer-reask");
    let report = suspend(&day);
    fs::write(
        day.run
            .root
            .join("agent-state")
            .join(&day.worker)
            .join("codex/sessions/secondturn-release"),
        "go",
    )
    .unwrap();
    assert_eq!(report["running"], 1, "{report}");
    assert_eq!(report["waiting"], 0, "{report}");
    day.until("held worker finished", || {
        day.find_message(|row| {
            row.fields.get("task_id") == Some(&text(&task))
                && row
                    .fields
                    .get("body")
                    .and_then(fields_of)
                    .and_then(|body| body.get("answerTurn"))
                    .is_some_and(|value| matches!(value, JsonValue::String(_)))
        })
    });
    assert_eq!(turns(&day, &day.worker), 2);
    assert_eq!(suspend(&day)["running"], 0);
}

#[test]
fn real_iso_splitfix_ask() {
    oversized("splitfix-ask");
}

#[test]
fn real_iso_splitfix_old_report() {
    oversized("splitfix-old");
}

fn oversized(marker: &str) {
    let day = Day::new();
    let task = day.dispatch(
        &format!("Add width conversion. {marker}"),
        "textkit/size.py",
    );
    let first = day.worker(0, "scope-question");
    assert!(
        prompt(&first).contains("Too big")
            || first["native_role_instructions"]
                .as_str()
                .unwrap()
                .contains("Too big")
    );
    day.until("blocked worker", || {
        let row = day.run.task(&task)?;
        (row.fields.get("blocked") == Some(&JsonValue::Bool(true))).then_some(())
    });
    for screen in [
        day.cli(&["inbox"]),
        day.cli(&["wait", "--since", "m0.a0.r0", "--timeout", "1"]),
    ] {
        for part in ["convert seven", "document units", "wefton task create"] {
            assert_eq!(screen.matches(part).count(), 1, "{screen}");
        }
        assert!(
            screen.contains(&format!("message send {}", day.worker)),
            "{screen}"
        );
        assert!(
            !screen.contains("split-") && !screen.contains("Worker filed a partial"),
            "{screen}"
        );
    }
    assert_eq!(turns(&day, &day.worker), 1);
    let answer = "Do only part one. Use width seven. splitfix-finish";
    day.cli(&["message", "send", &day.worker, answer, "--task", &task]);
    assert!(prompt(&day.worker(1, "scope-answer")).contains(answer));
    day.merge(&task);
    assert_eq!(turns(&day, &day.worker), 2);
    assert!(!day.cli(&["inbox"]).contains("convert seven"));
}

#[test]
fn real_iso_splitfix_stored_inbox() {
    let day = Day::new();
    let mut services = compose(&day.run.root);
    let state = services.state_inputs().unwrap();
    let store = state.state.project_store(PROJECT).unwrap();
    store.insert("leader-inbox", &wefton_state_ports::store::InsertRecord {
        id: PROJECT.into(),
        fields: [
            ("pending".into(), JsonValue::Array(vec![JsonValue::Object([
                ("id".into(), text("split:task_old:0123456789abcdef")),
                ("kind".into(), text("split_proposal")),
                ("agent".into(), text(&day.worker)),
                ("text".into(), text("task_split_proposed: Worker eng proposes splitting task task_old into 2 sub-tasks: width, labels. Accept with `task split-accept task_old` or reject with `task split-reject task_old`.")),
                ("at_ms".into(), JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1))),
            ].into())])),
            ("overflow".into(), JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(0))),
        ].into(),
    }).unwrap();
    close(&mut services);
    let inbox = day.cli(&["inbox"]);
    assert!(
        inbox.contains("width, labels") && !inbox.contains("split-accept"),
        "{inbox}"
    );
    let mut services = compose(&day.run.root);
    let state = services.state_inputs().unwrap();
    let store = state.state.project_store(PROJECT).unwrap();
    let change = wefton_state_ports::leader_inbox::enqueue(
        store,
        PROJECT,
        wefton_state_ports::leader_inbox::Notice {
            id: "after-repair".into(),
            kind: "warning".into(),
            agent: day.worker.clone(),
            text: "Check the new width".into(),
            at_ms: 2,
        },
    )
    .unwrap();
    store.commit_batch(&[change]).unwrap();
    let row = store.get("leader-inbox", PROJECT).unwrap().unwrap();
    assert!(row.fields.contains_key("payload") && !row.fields.contains_key("pending"));
    close(&mut services);
    let repaired = day.cli(&["inbox"]);
    assert_eq!(repaired.matches("width, labels").count(), 1, "{repaired}");
    assert!(repaired.contains("Check the new width"), "{repaired}");
    for word in ["split-accept", "split-reject"] {
        let (ok, output) = day.run.command(&["task", word, "task_old"]);
        assert!(!ok && output.contains("task ask"), "{output}");
    }
}
