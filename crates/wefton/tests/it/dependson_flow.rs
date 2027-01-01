//! A task waits for what it depends on, and a result reaches the leader.
//! Real entries: `task create`, `agent ask`, `task close`, `leader acquire`.

#![cfg(target_os = "linux")]

use crate::harness::{
    Prod,
    ext::run_wefton,
    review_loop::{AUTHOR, FRESH, LEADER, PROJECT, REVIEWER, text},
};
use wefton_feature_ports::messages::MessageService;
use wefton_foundation::core_error::JsonValue as V;
use wefton_state_ports::store::{InsertRecord, StorePort};

const BRIEF: &str = "goal: do the work\nacceptance: done\nconstraints: local\n";

struct Rig {
    h: Prod,
    briefs: std::cell::Cell<u32>,
}

impl Rig {
    fn new() -> Self {
        let h = Prod::new_with_scripted_runtime();
        h.seed_project(PROJECT);
        let catalog = V::Array(vec![V::Object(
            [
                ("model".into(), text("gpt-5.6-sol")),
                ("cli".into(), text("openai.codex")),
                ("cliId".into(), text("openai.codex")),
                ("efforts".into(), V::Array(vec![text("low")])),
            ]
            .into(),
        )]);
        h.state_inputs()
            .state
            .store()
            .insert(
                "model-policy",
                &InsertRecord {
                    id: "policy".into(),
                    fields: [("catalog".into(), catalog)].into(),
                },
            )
            .unwrap();
        h.seed_message_agents(PROJECT, LEADER, AUTHOR);
        h.seed_message_agents(PROJECT, REVIEWER, FRESH);
        h.state_inputs()
            .state
            .project_store(PROJECT)
            .unwrap()
            .update("agents", LEADER, None, &mut |record| {
                record.fields.insert("role".into(), text("leader"));
                record.fields.insert("name".into(), text("lead"));
                Ok(Some(record.clone()))
            })
            .unwrap();
        Self {
            h,
            briefs: std::cell::Cell::new(0),
        }
    }

    fn store(&self) -> &dyn StorePort {
        self.h.state_inputs().state.project_store(PROJECT).unwrap()
    }

    fn create(&self, depends_on: Option<&str>) -> String {
        self.create_with_dependencies(&depends_on.into_iter().collect::<Vec<_>>())
    }

    fn create_with_dependencies(&self, dependencies: &[&str]) -> String {
        let n = self.briefs.get() + 1;
        self.briefs.set(n);
        let brief = self.h.data_dir().join(format!("brief-{n}.md"));
        std::fs::write(
            &brief,
            format!("goal: do the work {n}\nacceptance: done\nconstraints: local\n"),
        )
        .unwrap();
        let brief_text = brief.to_str().unwrap();
        let request = format!("create-{n}");
        let mut args = vec![
            "task",
            "create",
            "--brief-file",
            brief_text,
            "--project",
            PROJECT,
            "--actor",
            "human:alice",
            "--request-id",
            &request,
            "--json",
        ];
        for id in dependencies {
            args.extend(["--depends-on", id]);
        }
        let result = run_wefton(self.h.data_dir(), &args);
        assert!(
            result.status.success(),
            "{} {}",
            result.stderr_str(),
            result.stdout_str()
        );
        let parsed: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        parsed["taskId"].as_str().unwrap().to_string()
    }

    fn ask(&self, task: &str, to: &str, request: &str) -> serde_json::Value {
        let result = run_wefton(
            self.h.data_dir(),
            &[
                "agent",
                "ask",
                "--project",
                PROJECT,
                "--actor",
                "human:alice",
                "--agent",
                to,
                "--from",
                LEADER,
                "--task",
                task,
                "--request-id",
                request,
                "--model",
                "gpt-5.6-sol",
            ],
        );
        let stdout = result.stdout_str();
        let stderr = result.stderr_str();
        assert!(result.status.success(), "{stderr} {stdout}");
        let line = stdout
            .lines()
            .find(|line| line.starts_with('{'))
            .unwrap_or("");
        serde_json::from_str(line).unwrap()
    }

    fn report_without_change(&self, task: &str, worker: &str) {
        let row = self.store().get("tasks", task).unwrap().unwrap();
        let epoch =
            wefton_messages::task_lifecycle::owner_epoch(row.fields.get("ownerEpoch")).unwrap();
        self.h
            .handles()
            .report_task_at_epoch(
                task,
                &format!("agent:{worker}"),
                &[],
                &[],
                Some("finished"),
                epoch,
            )
            .unwrap();
    }

    fn close(&self, task: &str, force: bool) {
        let mut args = vec!["task", "close", task, "--actor", "human:alice"];
        if force {
            args.push("--force");
        } else {
            args.push("--waive-review");
            args.push("test");
        }
        let result = run_wefton(self.h.data_dir(), &args);
        let stdout = result.stdout_str();
        let stderr = result.stderr_str();
        assert!(result.status.success(), "{stderr} {stdout}");
    }

    fn state(&self, task: &str) -> String {
        match self
            .store()
            .get("tasks", task)
            .unwrap()
            .unwrap()
            .fields
            .get("state")
        {
            Some(V::String(state)) => state.clone(),
            other => panic!("state {other:?}"),
        }
    }
}

#[test]
fn runner_status_counts_pending_even_when_its_predecessor_is_cancelled() {
    let rig = Rig::new();
    let upstream = rig.create(None);
    let dependent = rig.create(Some(&upstream));
    rig.close(&upstream, true);
    assert_eq!(rig.state(&dependent), "PENDING");
    let read = |args: &[&str]| {
        let out = run_wefton(rig.h.data_dir(), args);
        assert!(out.status.success(), "{}", out.stderr_str());
        out.stdout_str()
    };
    let report = read(&[
        "runner",
        "status",
        "--project",
        PROJECT,
        "--actor",
        "human:alice",
        "--json",
    ]);
    let value: serde_json::Value = serde_json::from_str(&report).unwrap();
    assert_eq!(value["tasks"]["open"], 1, "{report}");
    assert_eq!(
        value["tasks"]["by_state"],
        serde_json::json!({"PENDING": 1})
    );
    assert!(value["tasks"]["oldest_open_task_idle_minutes"].is_u64());
    let text = read(&["status", "--project", PROJECT, "--actor", "human:alice"]);
    assert!(
        text.contains("tasks: 1 open") && text.contains("PENDING 1"),
        "{text}"
    );
}

#[test]
fn task_show_follows_pending_dependencies_before_and_after_assignment() {
    let rig = Rig::new();
    let a = rig.create(None);
    let b = rig.create(None);
    let task = rig.create_with_dependencies(&[&a, &b]);
    let show = || {
        let out = run_wefton(
            rig.h.data_dir(),
            &[
                "task",
                "show",
                &task,
                "--project",
                PROJECT,
                "--actor",
                "human:alice",
                "--json",
            ],
        );
        assert!(out.status.success(), "{}", out.stderr_str());
        let row: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let lines = row["nextLines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|line| line.as_str().unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !lines.contains("task report") && !lines.contains("hand-over"),
            "{lines}"
        );
        lines
    };
    let waiting = show();
    assert!(
        waiting.contains(&format!("task show {a}")) && waiting.contains(&format!("task show {b}")),
        "{waiting}"
    );
    assert!(!waiting.contains("waive-dependency"), "{waiting}");
    rig.ask(&task, FRESH, "held");
    assert_eq!(rig.state(&task), "PENDING");
    rig.close(&a, true);
    let mixed = show();
    assert!(mixed.contains(&format!("task show {b}")), "{mixed}");
    assert!(!mixed.contains(&format!("--depends-on {b}")), "{mixed}");
    let waive = |lines: &str, upstream: &str| {
        let line = lines
            .lines()
            .find(|line| {
                line.contains(&format!(
                    "task waive-dependency {task} --depends-on {upstream}"
                ))
            })
            .unwrap_or_else(|| panic!("{lines}"));
        let words = shlex::split(line.strip_prefix("also: wefton ").unwrap()).unwrap();
        let mut cmd = crate::harness::ext::wefton_command();
        cmd.args(words);
        let out =
            crate::harness::ext::run_command_timeout(&mut cmd, std::time::Duration::from_secs(30))
                .unwrap();
        assert!(out.status.success(), "{out:?}");
    };
    waive(&mixed, &a);
    assert!(!show().contains(&a));
    rig.close(&b, true);
    let human = run_wefton(
        rig.h.data_dir(),
        &[
            "task",
            "show",
            &task,
            "--project",
            PROJECT,
            "--actor",
            "human:alice",
        ],
    );
    assert!(human.status.success(), "{}", human.stderr_str());
    let text = human.stdout_str();
    assert!(text.contains("closed without reaching main"), "{text}");
    waive(&text, &b);
    let released = show();
    assert!(
        released.contains("runner status") && !released.contains("waive-dependency"),
        "{released}"
    );
}

#[test]
fn dependson_cli_open_waiver_explains_next_step() {
    let rig = Rig::new();
    let upstream = rig.create(None);
    let dependent = rig.create(Some(&upstream));
    let before = rig.store().get("tasks", &dependent).unwrap().unwrap();
    let output = run_wefton(
        rig.h.data_dir(),
        &[
            "task",
            "waive-dependency",
            &dependent,
            "--depends-on",
            &upstream,
            "--project",
            PROJECT,
            "--actor",
            "human:alice",
        ],
    );
    assert!(!output.status.success());
    let text = output.stderr_str();
    for expected in ["wait", "retry", "等待", "重試"] {
        assert!(text.contains(expected), "{text}");
    }
    assert_eq!(
        rig.store().get("tasks", &dependent).unwrap().unwrap(),
        before
    );
}

#[test]
fn dependson_close_without_promotion_does_not_start_a_chain() {
    let rig = Rig::new();
    let a = rig.create(None);
    let asked_a = rig.ask(&a, AUTHOR, "ask-a");
    assert_eq!(asked_a["waitingFor"], serde_json::json!([]));
    let b = rig.create(Some(&a));
    let c = rig.create(Some(&b));
    assert_eq!(rig.state(&b), "PENDING");
    assert_eq!(rig.state(&c), "PENDING");

    let asked_b = rig.ask(&b, FRESH, "ask-b");
    assert_eq!(asked_b["waitingFor"], serde_json::json!([a.clone()]));
    let asked_c = rig.ask(&c, AUTHOR, "ask-c");
    assert_eq!(asked_c["waitingFor"], serde_json::json!([b.clone()]));
    assert_eq!(rig.state(&b), "PENDING");
    assert_eq!(rig.state(&c), "PENDING");

    rig.report_without_change(&a, AUTHOR);
    rig.close(&a, false);
    assert_eq!(rig.state(&a), "DONE");
    assert_eq!(rig.state(&b), "PENDING");
    assert_eq!(rig.state(&c), "PENDING");
    let answer = rig.ask(&b, FRESH, "ask-b-again");
    assert_eq!(answer["waitingFor"], serde_json::json!([a]));
}

// A person can inspect the same pending notices repeatedly. Delivery
// and acknowledgement in these tests exercise the live leader's wait.
fn acquire_leader(rig: &Rig) -> String {
    let result = run_wefton(
        rig.h.data_dir(),
        &[
            "leader",
            "acquire",
            "--project",
            PROJECT,
            "--agent",
            LEADER,
            "--actor",
            "human:alice",
        ],
    );
    assert!(
        result.status.success(),
        "{} {}",
        result.stderr_str(),
        result.stdout_str()
    );
    format!("agent:{LEADER}")
}

#[test]
fn dependson_predecessor_closed_without_merge_tells_leader() {
    let rig = Rig::new();
    let a = rig.create(None);
    rig.ask(&a, AUTHOR, "ask-a");
    let b = rig.create(Some(&a));
    let asked = rig.ask(&b, FRESH, "ask-held");
    assert_eq!(asked["waitingFor"], serde_json::json!([a.clone()]));
    rig.close(&a, true);
    assert_eq!(rig.state(&a), "CANCELLED");
    assert_eq!(rig.state(&b), "PENDING");
    let holder = acquire_leader(&rig);
    let wait = || {
        run_wefton(
            rig.h.data_dir(),
            &[
                "wait",
                "--project",
                PROJECT,
                "--actor",
                &holder,
                "--timeout",
                "1",
                "--json",
            ],
        )
    };
    let first = wait();
    assert!(first.status.success(), "{}", first.stderr_str());
    assert!(
        first.stdout_str().contains("upstream_closed"),
        "{}",
        first.stdout_str()
    );
    let again = wait();
    let output = again.stdout_str();
    assert!(!output.contains("upstream_closed"), "{output}");
    assert!(output.contains("\"timeout\":false"), "{output}");
    assert!(
        output.contains("waive-dependency") && output.contains(&a) && output.contains(&b),
        "{output}"
    );
    let status = run_wefton(rig.h.data_dir(), &["status", "--json"]);
    assert!(status.status.success(), "{}", status.stderr_str());
    assert!(
        status.stdout_str().contains("waive-dependency"),
        "{}",
        status.stdout_str()
    );
    let waive = run_wefton(
        rig.h.data_dir(),
        &[
            "task",
            "waive-dependency",
            &b,
            "--depends-on",
            &a,
            "--project",
            PROJECT,
            "--actor",
            "human:alice",
        ],
    );
    assert!(waive.status.success(), "{}", waive.stderr_str());
    assert!(
        rig.ask(&b, FRESH, "ask-waived")["waitingFor"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn dependson_full_inbox_keeps_the_live_decision_and_retries_notice() {
    use wefton_state_ports::leader_inbox::{Notice, enqueue, enqueue_payload};
    let rig = Rig::new();
    let a = rig.create(None);
    let b = rig.create(Some(&a));
    for i in 0..64 {
        let notice = enqueue(
            rig.store(),
            PROJECT,
            Notice {
                id: format!("fixture-{i}"),
                kind: "inbox_fixture".into(),
                agent: String::new(),
                text: "fixture notice".into(),
                at_ms: 1,
            },
        )
        .unwrap();
        rig.store().commit_batch(&[notice]).unwrap();
    }
    // The store keeps every notice past the page; the
    // payload is retained and the next wait delivers it.
    let plan = enqueue_payload(
        rig.store(),
        PROJECT,
        Notice {
            id: "after-last-slot".into(),
            kind: "inbox_fixture".into(),
            agent: String::new(),
            text: "additional notice".into(),
            at_ms: 1,
        },
    )
    .unwrap();
    let plan = plan.expect("past the page the payload is retained");
    rig.store().commit_batch(&[plan]).unwrap();
    rig.close(&a, true);
    let holder = acquire_leader(&rig);
    let wait = || {
        run_wefton(
            rig.h.data_dir(),
            &[
                "wait",
                "--project",
                PROJECT,
                "--actor",
                &holder,
                "--timeout",
                "1",
                "--json",
            ],
        )
    };
    let status = run_wefton(rig.h.data_dir(), &["status", "--json"]);
    assert!(
        status
            .stdout_str()
            .contains(&format!("waive-dependency {b} --depends-on {a}"))
    );
    assert!(!wait().stdout_str().contains("upstream_closed"));
    // The 64 original notices take several bounded pages. The deferred
    // notice must appear once as soon as its turn in the queue arrives.
    let mut delivered = 0;
    for _ in 0..5 {
        let page = wait();
        assert!(page.status.success(), "{}", page.stderr_str());
        delivered += usize::from(page.stdout_str().contains("upstream_closed"));
    }
    assert_eq!(delivered, 1);
}

#[test]
fn dependson_two_closed_predecessors_each_need_one_decision() {
    let rig = Rig::new();
    let a = rig.create(None);
    let b = rig.create(None);
    let c = rig.create_with_dependencies(&[&a, &b]);
    let d = rig.create(Some(&c));
    rig.close(&a, true);
    rig.close(&b, true);
    let wait = || {
        run_wefton(
            rig.h.data_dir(),
            &[
                "wait",
                "--project",
                PROJECT,
                "--actor",
                "human:alice",
                "--timeout",
                "1",
                "--json",
            ],
        )
    };
    let first = wait();
    let output = first.stdout_str();
    assert!(
        output.contains(&format!("upstream-closed:{c}:{a}")),
        "{output}"
    );
    assert!(
        output.contains(&format!("upstream-closed:{c}:{b}")),
        "{output}"
    );
    assert!(
        !output.contains(&format!("upstream-closed:{d}:{c}")),
        "{output}"
    );
    assert!(!wait().stdout_str().contains("upstream_closed"));
}

#[test]
fn dependson_cycle_refused_at_cli_create() {
    let rig = Rig::new();
    let a = rig.create(None);
    let b = rig.create(Some(&a));
    rig.store()
        .update("tasks", &a, None, &mut |record| {
            record
                .fields
                .insert("dependencies".into(), V::Array(vec![V::String(b.clone())]));
            Ok(Some(record.clone()))
        })
        .unwrap();
    let brief = rig.h.data_dir().join("brief-cycle.md");
    std::fs::write(&brief, BRIEF).unwrap();
    let result = run_wefton(
        rig.h.data_dir(),
        &[
            "task",
            "create",
            "--brief-file",
            brief.to_str().unwrap(),
            "--project",
            PROJECT,
            "--actor",
            "human:alice",
            "--depends-on",
            &a,
            "--json",
        ],
    );
    assert!(
        !result.status.success(),
        "cycle must be refused: {} {}",
        result.stderr_str(),
        result.stdout_str()
    );
}

#[test]
fn dependson_result_kept_until_a_leader_takes_the_lease() {
    let rig = Rig::new();
    let first = "agent_0000000000000000000000000000aa10";
    let second = "agent_0000000000000000000000000000aa20";
    for (id, name) in [(first, "lead-a"), (second, "lead-b")] {
        rig.store()
            .insert(
                "agents",
                &InsertRecord {
                    id: id.into(),
                    fields: [
                        ("projectId".into(), text(PROJECT)),
                        ("role".into(), text("leader")),
                        ("name".into(), text(name)),
                        ("status".into(), text("IDLE")),
                        ("runtimePluginId".into(), text("openai.codex")),
                        ("createdAt".into(), text("2025-01-01T00:00:00.000Z")),
                        (
                            "modelSelection".into(),
                            V::Object(
                                [
                                    ("model".into(), text("explicit")),
                                    ("effort".into(), text("explicit")),
                                ]
                                .into(),
                            ),
                        ),
                    ]
                    .into(),
                },
            )
            .unwrap();
    }
    let task = rig.create(None);
    rig.ask(&task, AUTHOR, "ask-work");
    rig.store()
        .update("tasks", &task, None, &mut |record| {
            record.fields.insert("tier".into(), text("T0"));
            record.fields.insert(
                "reviewPlan".into(),
                V::Object(
                    [
                        ("review".into(), text("none")),
                        ("reviewer".into(), text("any")),
                    ]
                    .into(),
                ),
            );
            Ok(Some(record.clone()))
        })
        .unwrap();
    let row = rig.store().get("tasks", &task).unwrap().unwrap();
    let epoch = wefton_messages::task_lifecycle::owner_epoch(row.fields.get("ownerEpoch")).unwrap();
    rig.h
        .handles()
        .report_task_at_epoch(
            &task,
            &format!("agent:{AUTHOR}"),
            &[],
            &[],
            Some("finished"),
            epoch,
        )
        .unwrap();
    let row = rig.store().get("tasks", &task).unwrap().unwrap();
    assert!(!row.fields.contains_key("reportDeliveries"));
    let handover = run_wefton(
        rig.h.data_dir(),
        &[
            "task",
            "hand-over",
            &task,
            "--agent",
            FRESH,
            "--actor",
            "human:alice",
        ],
    );
    assert!(handover.status.success(), "{}", handover.stderr_str());
    let row = rig.store().get("tasks", &task).unwrap().unwrap();
    let epoch = wefton_messages::task_lifecycle::owner_epoch(row.fields.get("ownerEpoch")).unwrap();
    rig.h
        .handles()
        .report_task_at_epoch(
            &task,
            &format!("agent:{FRESH}"),
            &[],
            &[],
            Some("newest report"),
            epoch,
        )
        .unwrap();
    let drop = run_wefton(
        rig.h.data_dir(),
        &[
            "task",
            "close",
            &task,
            "--drop",
            "--reason",
            "acceptance fixture",
            "--actor",
            "human:alice",
        ],
    );
    assert!(drop.status.success(), "{}", drop.stderr_str());
    let before = rig.store().list("messages", &|_| true).unwrap();
    assert!(
        !before.iter().any(|message| {
            message.fields.get("to") == Some(&text(first))
                && message.fields.get("task_id") == Some(&text(&task))
        }),
        "result is not sent to the first leader id"
    );
    let db = rusqlite::Connection::open(
        rig.h
            .data_dir()
            .join("projects")
            .join(PROJECT)
            .join("wefton.db"),
    )
    .unwrap();
    db.execute_batch(
        "CREATE TRIGGER interrupt_result BEFORE UPDATE OF body ON records
         WHEN NEW.collection='tasks' AND json_type(NEW.body,'$.reportDeliveries')='object'
         BEGIN SELECT RAISE(ABORT,'interrupted result receipt'); END;",
    )
    .unwrap();
    let sequence = || rig.store().get("message-sequences", PROJECT).unwrap();
    let before_sequence = sequence();
    let acquire = run_wefton(
        rig.h.data_dir(),
        &[
            "leader",
            "acquire",
            "--project",
            PROJECT,
            "--agent",
            second,
            "--actor",
            "human:alice",
        ],
    );
    let stdout = acquire.stdout_str();
    let stderr = acquire.stderr_str();
    assert!(acquire.status.success(), "{stderr} {stdout}");
    let interrupted = rig.store().get("tasks", &task).unwrap().unwrap();
    assert!(!interrupted.fields.contains_key("reportDeliveries"));
    assert_eq!(
        sequence().map(|row| row.fields),
        before_sequence.map(|row| row.fields)
    );
    let delivery_id = format!("auto-review:{task}:2:delivery");
    assert!(rig.store().get("messages", &delivery_id).unwrap().is_none());
    db.execute_batch("DROP TRIGGER interrupt_result").unwrap();
    let retry = run_wefton(
        rig.h.data_dir(),
        &[
            "leader",
            "renew",
            "--project",
            PROJECT,
            "--actor",
            &format!("agent:{second}"),
        ],
    );
    assert!(retry.status.success(), "{}", retry.stderr_str());
    let after = rig.store().get("tasks", &task).unwrap().unwrap();
    let V::Object(deliveries) = &after.fields["reportDeliveries"] else {
        panic!("missing delivery receipt");
    };
    let V::Object(receipt) = &deliveries["2"] else {
        panic!("missing newest result receipt");
    };
    assert_eq!(receipt["leaderSeat"], text(second));
    assert_eq!(deliveries.len(), 1);
    let messages = rig.store().list("messages", &|_| true).unwrap();
    assert!(
        messages.iter().any(|message| {
            message.fields.get("to") == Some(&text(second))
                && message.fields.get("from") == Some(&text("system:wefton"))
                && message.fields.get("task_id") == Some(&text(&task))
        }),
        "result addressed to the lease holder, not the first leader id"
    );
    assert!(messages.iter().any(|message| {
        matches!(message.fields.get("body"), Some(V::Object(body)) if matches!(
            body.get("text"), Some(V::String(text)) if text.contains("newest report")
                && text.contains("Earlier report revisions never given / 未傳送的先前報告版本：1")
        ))
    }));
    assert!(
        !messages.iter().any(|message| {
            message.fields.get("to") == Some(&text(first))
                && message.fields.get("task_id") == Some(&text(&task))
        }),
        "first leader id does not receive the result"
    );
}
