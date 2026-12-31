use super::*;
#[test]
fn ask_agent_own_model_wins_over_policy_and_catalog_default() {
    let f = Fixture::new();
    let lead = f.spawn("lead");
    // An agent spawned with its own explicit model/effort (records those
    // settings on the agent row, like the VM worker).
    let V::Object(made) = f
        .handles
        .spawn_agent(&SpawnRequest {
            project_id: PROJECT.into(),
            role: "worker".into(),
            actor: "human:test".into(),
            runtime: None,
            parent: None,
            model: Some("model-one".into()),
            effort: Some("high".into()),
            worktree: None,
            worktree_of: None,
            refs: vec![],
            options: vec![],
            no_create_worktree: false,
            purpose: None,
            name: Some("w-own".into()),
            task_class: None,
        })
        .unwrap()
    else {
        panic!("spawn result");
    };
    let own_agent = field(&V::Object(made), "id");
    let began = f
        .handles
        .begin_ask(&AskRequest {
            routing: None,
            agent: own_agent.clone(),
            text: "write the report".into(),
            actor: "human:test".into(),
            project_id: Some(PROJECT.into()),
            from: Some(lead.clone()),
            request_id: Some("req-own-first".into()),
            task: None,
            task_assign: true,
            task_tier: None,
            write: true,
            model: None,
            effort: None,
            named_choice: Default::default(),
            timeout_min: None,
            context: None,
            ignore_quota: false,
            kind: None,
            files: Vec::new(),
        })
        .expect("first ask");
    let own_task = field(&began, "taskId");

    // Routing would pick the policy assignment, else the catalog default;
    // the turn itself runs the agent's own model/effort, so the output must
    // name those, and the stored run must carry the same values.
    let choice = ChoiceInputs {
        admissions: Default::default(),
        policy: SpawnModelPolicy {
            catalog: vec![
                SpawnCatalogEntry {
                    model: "model-route".into(),
                    runtime: "openai.codex".into(),
                    cli_id: None,
                    efforts: vec!["low".into()],
                    tier: None,
                },
                // One function: the agent's own setting resolves
                // against a catalog row the launch serves.
                SpawnCatalogEntry {
                    model: "model-one".into(),
                    runtime: "openai.codex".into(),
                    cli_id: Some("model/1".into()),
                    efforts: vec!["high".into()],
                    tier: None,
                },
            ],
            assignments: worker_assignment("model-policy", "low"),
        },
        ready: vec!["openai.codex".into()],
    };
    let (code, lines) = f
        .run_choice(
            &ask_args(&own_agent, &own_task, &lead, &["--request-id", "req-own"]),
            &choice,
        )
        .expect("ask agent with its own model");
    assert_eq!(code, 0);
    let out = parsed(&lines[0]);
    assert_eq!(out["model"], "model/1", "{out}");
    assert_eq!(out["effort"], "high", "{out}");
    assert_eq!(out["source"]["model"], "agent", "{out}");
    assert_eq!(out["source"]["effort"], "agent", "{out}");
    let stored = stored_run(&f, out["runId"].as_str().expect("runId"));
    assert_eq!(text(&stored, "model").as_deref(), Some("model/1"));
    assert_eq!(text(&stored, "effort").as_deref(), Some("high"));

    // No agent setting and no policy assignment: the vendor's own default decides.
    let plain_choice = ChoiceInputs {
        admissions: Default::default(),
        policy: SpawnModelPolicy {
            catalog: vec![
                SpawnCatalogEntry {
                    model: "model-route".into(),
                    runtime: "openai.codex".into(),
                    cli_id: None,
                    efforts: vec!["low".into()],
                    tier: None,
                },
                // One function: the agent's own setting resolves
                // against a catalog row the launch serves.
                SpawnCatalogEntry {
                    model: "model-one".into(),
                    runtime: "openai.codex".into(),
                    cli_id: Some("model/1".into()),
                    efforts: vec!["high".into()],
                    tier: None,
                },
            ],
            assignments: BTreeMap::new(),
        },
        ready: vec!["openai.codex".into()],
    };
    let f = Fixture::new();
    let (plain_agent, plain_task, lead) = f.spawn_with_first_ask();
    let (_, lines) = f
        .run_choice(
            &ask_args(
                &plain_agent,
                &plain_task,
                &lead,
                &["--request-id", "req-plain"],
            ),
            &plain_choice,
        )
        .expect("ask agent without its own model");
    let out = parsed(&lines[0]);
    assert_eq!(out["model"], "vendor default (not told)", "{out}");
    assert_eq!(out["effort"], serde_json::Value::Null, "{out}");
    assert_eq!(out["source"]["model"], "default", "{out}");
    assert_eq!(out["source"]["effort"], "default", "{out}");
}

fn spawn_choice(
    fixture: &Fixture,
    args: &[&str],
    choice: &ChoiceInputs,
) -> Result<(i32, Vec<String>), WeftonError> {
    let argv: Vec<String> = args.iter().map(|a| (*a).to_string()).collect();
    let mut lines = Vec::new();
    let code = dispatch_spawn_with_choice(
        &argv,
        &fixture.context,
        fixture.handles.as_ref(),
        &|request, request_id| match request_id {
            Some(id) => fixture.handles.spawn_agent_for_request(request, id),
            None => fixture.handles.spawn_agent(request),
        },
        None,
        choice,
        &mut |l| lines.push(l),
    )?;
    Ok((code, lines))
}

fn spawn_args<'a>(lead: &'a str, name: &'a str, extra: &[&'a str]) -> Vec<&'a str> {
    let mut args = vec![
        "--project",
        PROJECT,
        "--actor",
        "human:test",
        "--name",
        name,
        "--task-title",
        "first turn",
        "--task-text",
        "do the first thing",
        "--from",
        lead,
    ];
    args.extend_from_slice(extra);
    args
}

#[test]
fn spawn_first_turn_stores_flag_choice() {
    let f = Fixture::new();
    let lead = f.spawn("lead");

    let choice = choice_inputs(BTreeMap::new());
    let (code, lines) = spawn_choice(
        &f,
        &spawn_args(
            &lead,
            "w-flag",
            &[
                "--request-id",
                "req-spawn-flag",
                "--model",
                "model-one",
                "--effort",
                "high",
            ],
        ),
        &choice,
    )
    .expect("spawn with flags");
    assert_eq!(code, 0);
    assert_eq!(lines.len(), 1, "one JSON line");
    let out = parsed(&lines[0]);
    assert_eq!(out["model"], "model-one");
    assert_eq!(out["effort"], "high");
    assert_eq!(out["source"]["model"], "flag");
    assert_eq!(out["source"]["effort"], "flag");
    let run_id = out["runId"].as_str().expect("runId");
    let stored = stored_run(&f, run_id);
    assert_eq!(text(&stored, "status").as_deref(), Some("queued"));
    assert_eq!(text(&stored, "model").as_deref(), Some("model-one"));
    assert_eq!(text(&stored, "effort").as_deref(), Some("high"));
}

#[test]
fn spawn_first_turn_stores_policy_choice() {
    let f = Fixture::new();
    let lead = f.spawn("lead");
    let choice = choice_inputs(worker_assignment("model-one", "high"));
    let (code, lines) = spawn_choice(
        &f,
        &spawn_args(&lead, "w-pol", &["--request-id", "req-spawn-pol"]),
        &choice,
    )
    .expect("spawn without flags");
    assert_eq!(code, 0);
    assert_eq!(lines.len(), 1, "one JSON line");
    let out = parsed(&lines[0]);
    assert_eq!(out["model"], "model-one");
    assert_eq!(out["effort"], "high");
    assert_eq!(out["source"]["model"], "policy");
    assert_eq!(out["source"]["effort"], "policy");
    let run_id = out["runId"].as_str().expect("runId");
    let stored = stored_run(&f, run_id);
    assert_eq!(text(&stored, "status").as_deref(), Some("queued"));
    assert_eq!(text(&stored, "model").as_deref(), Some("model-one"));
    assert_eq!(text(&stored, "effort").as_deref(), Some("high"));
}

#[test]
fn spawn_without_sender_creates_no_agent_and_retry_succeeds() {
    let f = Fixture::new();
    let choice = choice_inputs(BTreeMap::new());
    let before = f.rows("agents");
    let no_sender = [
        "--project",
        PROJECT,
        "--actor",
        "human:test",
        "--name",
        "cx-demo",
        "--task-title",
        "CX-DEMO",
        "--task-text",
        "noop",
        "--request-id",
        "req-no-sender",
    ];
    let error = spawn_choice(&f, &no_sender, &choice).expect_err("no sender refuses");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message.contains("--from"), "{}", error.message);
    assert!(
        error.message.contains("seat a leader first"),
        "{}",
        error.message
    );
    assert!(
        error.message.contains(&format!(
            "wefton agent spawn --role leader --project {PROJECT} --actor human:test"
        )),
        "{}",
        error.message
    );
    assert!(error.message.contains("沒有寄件者"), "{}", error.message);
    assert!(error.message.contains("尚未建立"), "{}", error.message);
    assert_eq!(
        error.details.get("reason"),
        Some(&V::String("ask_sender_unresolved".into()))
    );
    let after = f.rows("agents");
    assert_eq!(after.len(), before.len(), "no agent was created: {after:?}");
    assert!(
        after
            .iter()
            .all(|row| text(row, "name").as_deref() != Some("cx-demo")),
        "cx-demo must not exist after the refused spawn"
    );
    // Retry with the same name and a --from sender succeeds (not blocked by
    // a leftover agent) and sends the task.
    let lead = f.spawn("lead");
    let retry = [
        "--project",
        PROJECT,
        "--actor",
        "human:test",
        "--name",
        "cx-demo",
        "--task-title",
        "CX-DEMO",
        "--task-text",
        "noop",
        "--from",
        lead.as_str(),
        "--request-id",
        "req-with-sender",
    ];
    let (code, lines) = spawn_choice(&f, &retry, &choice).expect("spawn with --from");
    assert_eq!(code, 0);
    assert_eq!(lines.len(), 1, "one JSON line");
    let out = parsed(&lines[0]);
    assert!(out["agentId"].as_str().is_some_and(|id| !id.is_empty()));
    assert!(out["taskId"].as_str().is_some_and(|id| !id.is_empty()));
    assert!(out["runId"].as_str().is_some_and(|id| !id.is_empty()));
}

#[test]
fn ask_by_agent_name_with_choice() {
    let f = Fixture::new();
    let (_agent, task, lead) = f.spawn_with_first_ask();

    let choice = choice_inputs(worker_assignment("model-one", "high"));
    let (code, lines) = f
        .run_choice(
            &ask_args("worker", &task, &lead, &["--request-id", "req-by-name"]),
            &choice,
        )
        .expect("ask by agent name");
    assert_eq!(code, 0);
    assert_eq!(lines.len(), 1, "one JSON line");
    let out = parsed(&lines[0]);
    assert_eq!(out["source"]["model"], "policy");
    assert_eq!(out["source"]["effort"], "policy");
    let run_id = out["runId"].as_str().expect("runId");
    let stored = stored_run(&f, run_id);
    assert_eq!(text(&stored, "status").as_deref(), Some("queued"));
    assert_eq!(text(&stored, "model").as_deref(), Some("model-one"));
    assert_eq!(text(&stored, "effort").as_deref(), Some("high"));
}
