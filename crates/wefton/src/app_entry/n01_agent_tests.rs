use super::*;
use std::cell::RefCell;
use std::collections::BTreeMap;

include!("dispatch_choice_tests.rs");

#[derive(Default)]
struct Fake {
    log: RefCell<Vec<String>>,
    spawned: RefCell<Option<SpawnRequest>>,
    asked: RefCell<Option<AskRequest>>,
    fail_ask: bool,
    name_taken: bool,
    claimed: Option<String>,

    claims: RefCell<Vec<(String, String)>>,
    lead_on: bool,
    fail_lead: bool,
    record: Option<JsonValue>,
    choice: Option<ChoiceInputs>,
    tty: bool,
}

fn object(key: &str, value: &str) -> JsonValue {
    JsonValue::Object(BTreeMap::from([(
        key.to_string(),
        JsonValue::String(value.to_string()),
    )]))
}

impl Steps for Fake {
    fn spawn(
        &self,
        request: &SpawnRequest,
        request_id: Option<&str>,
    ) -> Result<JsonValue, WeftonError> {
        self.log.borrow_mut().push("spawn".into());
        if self.name_taken
            && request_id == Some("req-fixed")
            && let Some(id) = &self.claimed
        {
            return Ok(object("id", id));
        }
        if self.name_taken {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "the name worker-1 is already used in this project".into(),
                details: BTreeMap::from([(
                    "reason".to_string(),
                    JsonValue::String("name_in_use".into()),
                )]),
            });
        }
        *self.spawned.borrow_mut() = Some(SpawnRequest {
            project_id: request.project_id.clone(),
            role: request.role.clone(),
            actor: request.actor.clone(),
            runtime: request.runtime.clone(),
            parent: request.parent.clone(),
            model: request.model.clone(),
            effort: request.effort.clone(),
            worktree: request.worktree.clone(),
            worktree_of: request.worktree_of.clone(),
            refs: request.refs.clone(),
            options: request.options.clone(),
            no_create_worktree: request.no_create_worktree,
            purpose: request.purpose.clone(),
            name: request.name.clone(),
            task_class: request.task_class.clone(),
        });
        if let Some(id) = request_id {
            self.claims
                .borrow_mut()
                .push((id.to_string(), "agent-w1".to_string()));
        }
        Ok(object("id", "agent-w1"))
    }
    fn choice_inputs(&self) -> Option<&ChoiceInputs> {
        self.choice.as_ref()
    }
    fn tty(&self) -> bool {
        self.tty
    }
    fn after_spawn(&self, _request: &SpawnRequest, _agent_id: &str) -> Result<(), WeftonError> {
        if self.lead_on {
            self.log.borrow_mut().push("lead".into());
        }
        if self.fail_lead {
            return Err(invalid("lease refused".into()));
        }
        Ok(())
    }
    fn actor_record(&self, _agent_id: &str, _project: &str) -> Option<JsonValue> {
        self.record.clone()
    }
    fn begin_ask(&self, request: &AskRequest) -> Result<JsonValue, WeftonError> {
        self.log.borrow_mut().push("ask".into());
        *self.asked.borrow_mut() = Some(AskRequest {
            routing: request.routing.clone(),
            agent: request.agent.clone(),
            text: request.text.clone(),
            actor: request.actor.clone(),
            project_id: request.project_id.clone(),
            from: request.from.clone(),
            request_id: request.request_id.clone(),
            task: request.task.clone(),
            task_assign: request.task_assign,
            task_tier: request.task_tier.clone(),
            write: request.write,
            model: None,
            effort: None,
            named_choice: Default::default(),
            timeout_min: None,
            context: None,
            ignore_quota: false,
            kind: None,
            files: Vec::new(),
        });
        if self.fail_ask {
            return Err(invalid("ask refused".into()));
        }
        Ok(JsonValue::Object(BTreeMap::from([
            ("runId".to_string(), JsonValue::String("run-r1".into())),
            ("taskId".to_string(), JsonValue::String("task-t1".into())),
        ])))
    }
}

fn context(actor: Option<&str>) -> GlobalContext {
    GlobalContext {
        data_dir: "/selected".into(),
        data_source: "test".into(),
        actor: actor.map(str::to_owned),
        project: Some("proj-1".into()),
        json_output: true,
        platform: "linux".into(),
    }
}

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|item| (*item).to_owned()).collect()
}

#[test]
fn spawn_preserves_task_request_intent() {
    let fake = Fake::default();
    let mut lines = Vec::new();
    let code = run(
        &args(&[
            "--name",
            "worker-1",
            "--task-title",
            "write the report",
            "--task-text",
            "write the report",
            "--request-id",
            "req-fixed",
            "--runtime",
            "codex",
        ]),
        &context(Some("human:owner")),
        &fake,
        &mut |line| lines.push(line),
    )
    .expect("handler succeeds");
    assert_eq!(code, 0);
    assert_eq!(
        *fake.log.borrow(),
        vec!["spawn".to_string(), "ask".to_string()]
    );
    let spawned = fake.spawned.borrow();
    let spawned = spawned.as_ref().expect("spawn request recorded");
    assert_eq!(spawned.project_id, "proj-1");
    assert_eq!(spawned.actor, "human:owner");
    assert_eq!(spawned.role, "worker");
    assert_eq!(spawned.name.as_deref(), Some("worker-1"));
    assert_eq!(spawned.runtime.as_deref(), Some("codex"));
    let asked = fake.asked.borrow();
    let asked = asked.as_ref().expect("ask request recorded");
    assert_eq!(asked.agent, "agent-w1");
    assert_eq!(asked.task, None, "the ask creates the task itself");
    assert!(asked.task_assign);
    assert_eq!(asked.request_id.as_deref(), Some("req-fixed"));
    assert_eq!(asked.project_id.as_deref(), Some("proj-1"));
    assert_eq!(asked.actor, "human:owner");
    assert_eq!(asked.text, "write the report");
    assert_eq!(lines.len(), 1, "one JSON line");
    let printed: serde_json::Value = serde_json::from_str(&lines[0]).expect("JSON line");
    assert_eq!(
        printed,
        serde_json::json!({
            "agentId": "agent-w1",
            "taskId": "task-t1",
            "requestId": "req-fixed",
            "runId": "run-r1",
        })
    );
}

#[test]
fn spawn_later_failure_names_existing_ids() {
    let fake = Fake {
        fail_ask: true,
        ..Fake::default()
    };
    let mut lines = Vec::new();
    let error = run(
        &args(&["--name", "w", "--task-title", "t", "--task-text", "t"]),
        &context(Some("human:owner")),
        &fake,
        &mut |line| lines.push(line),
    )
    .expect_err("ask failure surfaces");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message.contains("agentId=agent-w1"));
    assert_eq!(
        error.details.get("agentId"),
        Some(&JsonValue::String("agent-w1".into()))
    );
    assert!(lines.is_empty(), "nothing printed on failure");
}

#[test]
fn spawn_refuses_agent_and_blank_human_actor() {
    for actor in ["agent:worker", "human:   "] {
        let fake = Fake::default();
        let mut lines = Vec::new();
        let error = run(
            &args(&["--name", "worker-1", "--task-title", "t"]),
            &context(Some(actor)),
            &fake,
            &mut |line| lines.push(line),
        )
        .expect_err("non-human actor refused");
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(fake.log.borrow().is_empty());
        assert!(lines.is_empty());
    }
}

fn agent_record(role: &str, project: &str) -> JsonValue {
    JsonValue::Object(BTreeMap::from([
        ("role".to_string(), JsonValue::String(role.into())),
        ("projectId".to_string(), JsonValue::String(project.into())),
        ("status".to_string(), JsonValue::String("IDLE".into())),
    ]))
}

fn spawn_as(fake: &Fake, actor: &str) -> Result<i32, WeftonError> {
    run(
        // A title alone queues no turn; the text is the work.
        &args(&[
            "--name",
            "worker-1",
            "--task-title",
            "t",
            "--task-text",
            "t",
        ]),
        &context(Some(actor)),
        fake,
        &mut |_| {},
    )
}

#[test]
fn gag_spawn_site_leader_agent_passes() {
    let fake = Fake {
        record: Some(agent_record("leader", "proj-1")),
        ..Fake::default()
    };
    assert_eq!(
        spawn_as(&fake, "agent:agent_lead").expect("leader passes"),
        0
    );
    let spawned = fake.spawned.borrow();
    assert_eq!(
        spawned.as_ref().map(|s| s.actor.as_str()),
        Some("agent:agent_lead"),
        "the real actor string reaches the spawn"
    );
}

#[test]
fn gag_spawn_worker_agent_refused() {
    for record in [
        agent_record("worker", "proj-1"),
        agent_record("reviewer", "proj-1"),
        agent_record("leader", "proj-other"),
    ] {
        let fake = Fake {
            record: Some(record),
            ..Fake::default()
        };
        let error = spawn_as(&fake, "agent:agent_x").expect_err("refused");
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(
            error.message,
            if cfg!(windows) {
                "actor must be a human principal / 操作者必須是人類"
            } else {
                "actor must be a human principal"
            }
        );
        assert!(fake.log.borrow().is_empty(), "no service call");
    }
}

#[test]
fn gag_spawn_site_human_still_passes() {
    let fake = Fake::default();
    assert_eq!(spawn_as(&fake, "human:owner").expect("human passes"), 0);
    assert_eq!(
        *fake.log.borrow(),
        vec!["spawn".to_string(), "ask".to_string()]
    );
}

#[test]
fn spawn_missing_actor_refused() {
    let fake = Fake::default();
    let mut lines = Vec::new();
    let error = run(
        &args(&["--name", "worker-1", "--task-title", "t"]),
        &context(None),
        &fake,
        &mut |line| lines.push(line),
    )
    .expect_err("missing actor refused");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message.contains("actor"), "{}", error.message);
    assert!(fake.log.borrow().is_empty(), "no service call");
    assert!(lines.is_empty());
}

fn retry_args(with_request_id: bool) -> Vec<String> {
    let mut list = vec![
        "--name",
        "worker-1",
        "--task-title",
        "write the report",
        "--task-text",
        "write the report",
    ];
    if with_request_id {
        list.extend(["--request-id", "req-fixed"]);
    }
    args(&list)
}

#[test]
fn spawn_name_in_use_reuses_the_agent_of_this_request() {
    let fake = Fake {
        name_taken: true,
        claimed: Some("agent-old".into()),
        ..Fake::default()
    };
    let mut lines = Vec::new();
    let code = run(
        &retry_args(true),
        &context(Some("human:owner")),
        &fake,
        &mut |line| lines.push(line),
    )
    .expect("the retry goes on with the existing agent");
    assert_eq!(code, 0);
    assert_eq!(
        *fake.log.borrow(),
        vec!["spawn".to_string(), "ask".to_string()]
    );
    let asked = fake.asked.borrow();
    let asked = asked.as_ref().expect("ask request recorded");
    assert_eq!(
        asked.agent, "agent-old",
        "the ask goes to the existing agent"
    );
    assert_eq!(asked.request_id.as_deref(), Some("req-fixed"));
    let printed: serde_json::Value = serde_json::from_str(&lines[0]).expect("JSON line");
    assert_eq!(printed["agentId"], "agent-old");
}

#[test]
fn spawn_name_in_use_without_request_id_or_agent_is_refused() {
    let fake = Fake {
        name_taken: true,
        claimed: Some("agent-old".into()),
        ..Fake::default()
    };
    let error = run(
        &retry_args(false),
        &context(Some("human:owner")),
        &fake,
        &mut |_| {},
    )
    .expect_err("name taken");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(*fake.log.borrow(), vec!["spawn".to_string()]);
    let fake = Fake {
        name_taken: true,
        ..Fake::default()
    };
    let error = run(
        &retry_args(true),
        &context(Some("human:owner")),
        &fake,
        &mut |_| {},
    )
    .expect_err("no such live agent");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(*fake.log.borrow(), vec!["spawn".to_string()]);
}

#[test]
fn spawn_name_in_use_by_an_unclaimed_agent_is_refused() {
    for claimed in [None, Some("agent-of-req-other".to_string())] {
        let fake = Fake {
            name_taken: true,
            claimed: claimed.clone(),
            ..Fake::default()
        };
        let retry = args(&[
            "--name",
            "worker-1",
            "--task-title",
            "write the report",
            "--request-id",
            if claimed.is_some() {
                "req-other"
            } else {
                "req-fixed"
            },
        ]);
        let mut lines = Vec::new();
        let error = run(&retry, &context(Some("human:owner")), &fake, &mut |line| {
            lines.push(line)
        })
        .expect_err("an unclaimed agent is not reused");
        assert_eq!(error.code, ErrorCode::Conflict);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("name_in_use".into()))
        );
        assert_eq!(
            *fake.log.borrow(),
            vec!["spawn".to_string()],
            "no ask goes to the stranger"
        );
        assert!(fake.asked.borrow().is_none());
        assert!(lines.is_empty());
    }
}

#[test]
fn spawn_claims_the_agent_right_after_the_spawn() {
    let fake = Fake::default();
    run(
        &retry_args(true),
        &context(Some("human:owner")),
        &fake,
        &mut |_| {},
    )
    .expect("spawn, claim and ask");
    assert_eq!(
        *fake.log.borrow(),
        vec!["spawn".to_string(), "ask".to_string()]
    );
    assert_eq!(
        *fake.claims.borrow(),
        vec![("req-fixed".to_string(), "agent-w1".to_string())]
    );

    assert_eq!(
        fake.spawned
            .borrow()
            .as_ref()
            .and_then(|s| s.purpose.clone()),
        None
    );
    let fake = Fake::default();
    run(
        &retry_args(false),
        &context(Some("human:owner")),
        &fake,
        &mut |_| {},
    )
    .expect("spawn and ask");
    assert_eq!(
        *fake.log.borrow(),
        vec!["spawn".to_string(), "ask".to_string()]
    );
    assert!(fake.claims.borrow().is_empty());
}

#[test]
fn lead_step_runs_between_spawn_and_ask() {
    let fake = Fake {
        lead_on: true,
        ..Fake::default()
    };
    run(
        &args(&[
            "--name",
            "lead-1",
            "--task-title",
            "t",
            "--task-text",
            "t",
            "--role",
            "leader",
        ]),
        &context(Some("human:owner")),
        &fake,
        &mut |_| {},
    )
    .expect("spawn, lead step and ask");
    assert_eq!(
        *fake.log.borrow(),
        vec!["spawn".to_string(), "lead".to_string(), "ask".to_string()]
    );
}

#[test]
fn a_reviewer_or_a_seat_is_created_without_a_turn() {
    for words in [
        &["--name", "rv", "--role", "reviewer"][..],
        &[
            "--name",
            "rv",
            "--role",
            "reviewer",
            "--task-title",
            "rv seat",
        ][..],
        &["--name", "w", "--seat"][..],
    ] {
        let fake = Fake::default();
        let mut lines = Vec::new();
        let code = run(
            &args(words),
            &context(Some("human:owner")),
            &fake,
            &mut |line| lines.push(line),
        )
        .expect("spawn of a seat");
        assert_eq!(code, 0);
        assert_eq!(*fake.log.borrow(), vec!["spawn".to_string()], "{words:?}");
        assert!(lines[0].contains("\"seat\":true"), "{}", lines[0]);
    }
}

#[test]
fn a_reviewers_task_text_is_said_not_queued() {
    let fake = Fake::default();
    let mut lines = Vec::new();
    run(
        &args(&[
            "--name",
            "rv",
            "--role",
            "reviewer",
            "--task-text",
            "check it",
        ]),
        &context(Some("human:owner")),
        &fake,
        &mut |line| lines.push(line),
    )
    .expect("reviewer spawn");
    assert_eq!(*fake.log.borrow(), vec!["spawn".to_string()]);
    assert!(lines[0].contains("was not queued"), "{}", lines[0]);
}

#[test]
fn reviewer_default_text_has_both_languages() {
    use wefton_cli::cli_output::Language;
    assert_eq!(
        reviewer_default_task_text(Language::En),
        "Review the assigned work and report the result."
    );
    assert_eq!(
        reviewer_default_task_text(Language::ZhTw),
        "審查指派的工作並回報結果。"
    );
}

#[test]
fn worker_spawn_without_task_title_still_fails_with_same_message() {
    for argv in [
        args(&["--name", "w"]),
        args(&["--name", "w", "--role", "worker"]),
        args(&["--name", "w", "--task-text", "do it"]),
    ] {
        let fake = Fake::default();
        let mut lines = Vec::new();
        let error = run(&argv, &context(Some("human:owner")), &fake, &mut |line| {
            lines.push(line)
        })
        .expect_err("worker without a task title is refused");
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(error.message, "missing input: task title (--task-title)");
        assert!(fake.log.borrow().is_empty(), "no service call");
        assert!(lines.is_empty());
    }
}

#[test]
fn lead_step_failure_names_the_agent_and_sends_no_ask() {
    let fake = Fake {
        lead_on: true,
        fail_lead: true,
        ..Fake::default()
    };
    let error = run(
        &args(&["--name", "lead-1", "--task-title", "t", "--role", "leader"]),
        &context(Some("human:owner")),
        &fake,
        &mut |_| {},
    )
    .expect_err("the lease step refuses");
    assert_eq!(
        error.details.get("agentId"),
        Some(&JsonValue::String("agent-w1".into()))
    );
    assert!(error.message.contains("agent-w1"), "{}", error.message);
    assert_eq!(
        *fake.log.borrow(),
        vec!["spawn".to_string(), "lead".to_string()]
    );
}

#[test]
fn a_seat_names_its_assignment_on_the_tty() {
    // TTY-only readers learn the assignment from a seat like
    // they do from the task flow; without a TTY only JSON prints.
    let (_dir, ready) = ready_ids(&["openai.codex"]);
    let policy = || SpawnModelPolicy {
        catalog: vec![row("codex", "gpt 6.1 terra", &["low"])],
        assignments: BTreeMap::new(),
    };
    let spawn = |tty: bool| {
        let fake = Fake {
            choice: Some(ChoiceInputs {
                policy: policy(),
                ready: ready.clone(),
                admissions: Default::default(),
            }),
            tty,
            ..Fake::default()
        };
        let mut lines = Vec::new();
        run(
            &args(&["--name", "w", "--seat"]),
            &context(Some("human:owner")),
            &fake,
            &mut |line| lines.push(line),
        )
        .expect("seat spawn");
        lines
    };
    let lines = spawn(true);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(
        lines[0].contains("openai.codex") && lines[0].contains("vendor default (not told)"),
        "{}",
        lines[0]
    );
    assert!(lines[1].contains("\"seat\":true"), "{}", lines[1]);
    let lines = spawn(false);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("\"seat\":true"), "{}", lines[0]);
}

#[test]
fn replay_carries_the_model_effort_ledger() {
    // A re-read sees what the run chose, not only the admission
    // snapshot.
    let record = BTreeMap::from([
        (
            "model".to_string(),
            JsonValue::String("gpt 6.1 terra".into()),
        ),
        ("effort".to_string(), JsonValue::String("low".into())),
        (
            "reason".to_string(),
            JsonValue::String("route default".into()),
        ),
        ("tier".to_string(), JsonValue::String("T1".into())),
    ]);
    let mut replay = serde_json::json!({"agentId": "agent-w1"});
    replay_choice_fields(&record, &mut replay);
    assert_eq!(replay["model"], "gpt 6.1 terra");
    assert_eq!(replay["effort"], "low");
    assert_eq!(replay["reason"], "route default");
    assert!(replay.get("tier").is_none());
}

#[test]
fn tty_spawn_reports_unchecked_model() {
    let (_dir, ready) = ready_ids(&["openai.codex"]);
    let fake = Fake {
        choice: Some(ChoiceInputs {
            policy: SpawnModelPolicy {
                catalog: vec![],
                assignments: BTreeMap::new(),
            },
            ready,
            admissions: Default::default(),
        }),
        tty: true,
        ..Fake::default()
    };
    let mut lines = Vec::new();
    run(
        &args(&[
            "--name",
            "w",
            "--seat",
            "--runtime",
            "openai.codex",
            "--model",
            "future-model",
        ]),
        &context(Some("human:owner")),
        &fake,
        &mut |line| lines.push(line),
    )
    .expect("seat spawn");
    assert!(
        lines[0].contains("not checked") && lines[0].contains("未檢查"),
        "{lines:?}"
    );
}
