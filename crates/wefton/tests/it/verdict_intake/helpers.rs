use super::*;
pub(crate) fn step_request(agent: &str, run: &str) -> SessionHostRequest {
    SessionHostRequest {
        agent: agent.into(),
        project: Some(PROJECT.into()),
        write: true,
        actor: Some("human:test".into()),
        model: None,
        effort: None,
        poll_ms: None,
        max_hops: None,
        idle_exit_ms: None,
        instructions: None,
        no_instructions: false,
        once: true,
        fresh: false,
        context: None,
        ignore_quota: false,
        operation_budget_ms: Some(1_234),
        run_id: Some(run.into()),
        data_dir: None,
    }
}

pub(crate) fn prepare_turn(rig: &Rig, agent: &str, run: &str, reply: &str) {
    *rig.transport.reply.lock().unwrap() = reply.into();
    if agent == REVIEWER
        && let Some(correction) = messages_with_kind(rig, "verdict_correction").first()
    {
        project_store(rig)
            .update("runs", run, None, &mut |row| {
                row.fields
                    .insert("requestMessageId".into(), text(&correction.id));
                Ok(None)
            })
            .unwrap();
    }
}

pub(crate) fn task_row(rig: &Rig) -> StoredRecord {
    project_store(rig).get("tasks", TASK).unwrap().unwrap()
}

pub(crate) fn task_state(rig: &Rig) -> String {
    match task_row(rig).fields.get("state") {
        Some(JsonValue::String(state)) => state.clone(),
        other => panic!("unexpected task state: {other:?}"),
    }
}

pub(crate) fn task_reviews(rig: &Rig) -> Vec<JsonValue> {
    match task_row(rig).fields.get("reviews") {
        Some(JsonValue::Array(reviews)) => reviews.clone(),
        None => Vec::new(),
        other => panic!("unexpected reviews: {other:?}"),
    }
}

pub(crate) fn rework_round(rig: &Rig) -> Option<u64> {
    match task_row(rig).fields.get("reworkRound") {
        Some(JsonValue::Number(JsonNumber::Unsigned(round))) => Some(*round),
        None => None,
        other => panic!("unexpected reworkRound: {other:?}"),
    }
}

pub(crate) fn messages_with_kind(rig: &Rig, kind: &str) -> Vec<StoredRecord> {
    project_store(rig)
        .list("messages", &|row| {
            matches!(&row.fields.get("body"), Some(JsonValue::Object(body)) if body.get("kind") == Some(&text(kind)))
        })
        .unwrap()
}

pub(crate) fn message_body(row: &StoredRecord) -> BTreeMap<String, JsonValue> {
    match row.fields.get("body") {
        Some(JsonValue::Object(body)) => body.clone(),
        other => panic!("message has no body: {other:?}"),
    }
}

pub(crate) fn intake_audits(rig: &Rig) -> Vec<wefton_state_ports::audit::AuditRecord> {
    rig.state
        .audit()
        .read_tail(200, &mut |_| {})
        .unwrap()
        .into_iter()
        .filter(|row| row.action == "review.verdict_intake")
        .collect()
}

pub(crate) fn correction_audits(rig: &Rig) -> Vec<wefton_state_ports::audit::AuditRecord> {
    rig.state
        .audit()
        .read_tail(200, &mut |_| {})
        .unwrap()
        .into_iter()
        .filter(|row| row.action == "review.verdict_correction")
        .collect()
}

pub(crate) fn correction_causes(rig: &Rig) -> Vec<Option<JsonValue>> {
    correction_audits(rig)
        .into_iter()
        .map(|row| match row.data {
            JsonValue::Object(mut data) => data.remove("cause"),
            other => panic!("audit has no data: {other:?}"),
        })
        .collect()
}

pub(crate) fn audit_outcome(row: &wefton_state_ports::audit::AuditRecord) -> String {
    match &row.data {
        JsonValue::Object(data) => match data.get("outcome") {
            Some(JsonValue::String(outcome)) => outcome.clone(),
            other => panic!("audit has no outcome: {other:?}"),
        },
        other => panic!("audit has no data: {other:?}"),
    }
}

pub(crate) fn review_verdict(review: &JsonValue) -> String {
    match review {
        JsonValue::Object(fields) => match fields.get("verdict") {
            Some(JsonValue::String(verdict)) => verdict.clone(),
            other => panic!("review has no verdict: {other:?}"),
        },
        other => panic!("review is not an object: {other:?}"),
    }
}

pub(crate) fn rig_root(rig: &Rig) -> std::path::PathBuf {
    rig._root.path().to_path_buf()
}

pub(crate) fn add_second_reviewer(rig: &Rig) {
    let store = rig.state.project_store(PROJECT).unwrap();
    put(
        store,
        "agents",
        REVIEWER2,
        BTreeMap::from([
            ("projectId".into(), text(PROJECT)),
            ("role".into(), text("reviewer")),
            ("status".into(), text("IDLE")),
            // A different vendor from REVIEWER (openai by runtime)
            // and WORKER (anthropic by model): the model names xai.
            // The runtime stays wired to the fake transport.
            ("runtimePluginId".into(), text(RUNTIME)),
            ("modelId".into(), text("grok-4.7")),
        ]),
    );
    for run in ["run4", "run5", "run6"] {
        put(
            store,
            "runs",
            run,
            BTreeMap::from([
                ("runId".into(), text(run)),
                ("projectId".into(), text(PROJECT)),
                ("agentId".into(), text(REVIEWER2)),
                ("status".into(), text("queued")),
                ("requestMessageId".into(), text(REQ)),
            ]),
        );
    }
}

pub(crate) fn ensure_worker_worktree(rig: &Rig) -> std::path::PathBuf {
    let root = rig_root(rig);
    let worktree = root.join("worker-worktree");
    std::fs::create_dir_all(&worktree).unwrap();
    std::fs::write(worktree.join("work.txt"), "initial").unwrap();
    let status = std::process::Command::new("git")
        .current_dir(&worktree)
        .args(["init", "-b", "worker-branch"])
        .status()
        .unwrap();
    assert!(status.success());
    let status = std::process::Command::new("git")
        .current_dir(&worktree)
        .args([
            "-c",
            "user.email=rig@example.invalid",
            "-c",
            "user.name=rig",
            "-c",
            "commit.gpgsign=false",
            "add",
            "-A",
        ])
        .status()
        .unwrap();
    assert!(status.success());
    let status = std::process::Command::new("git")
        .current_dir(&worktree)
        .args([
            "-c",
            "user.email=rig@example.invalid",
            "-c",
            "user.name=rig",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            "initial",
        ])
        .status()
        .unwrap();
    assert!(status.success());
    let store = rig.state.project_store(PROJECT).unwrap();
    store
        .update("agents", WORKER, None, &mut |row| {
            row.fields
                .insert("worktree".into(), text(worktree.to_str().unwrap()));
            Ok(None)
        })
        .unwrap();
    store
        .update("agents", REVIEWER, None, &mut |row| {
            row.fields
                .insert("worktree".into(), text(worktree.to_str().unwrap()));
            Ok(None)
        })
        .unwrap();
    if store.get("agents", REVIEWER2).unwrap().is_some() {
        store
            .update("agents", REVIEWER2, None, &mut |row| {
                row.fields
                    .insert("worktree".into(), text(worktree.to_str().unwrap()));
                Ok(None)
            })
            .unwrap();
    }
    worktree
}

pub(crate) fn rotation_audits(rig: &Rig) -> Vec<wefton_state_ports::audit::AuditRecord> {
    rig.state
        .audit()
        .read_tail(200, &mut |_| {})
        .unwrap()
        .into_iter()
        .filter(|row| row.action == "review.verdict_rotation")
        .collect()
}
