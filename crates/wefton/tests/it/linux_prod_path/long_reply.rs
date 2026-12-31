//! Long answer through the installed `wefton session run --once` binary with a stand-in program.
use super::*;

#[test]
#[cfg(feature = "test-runtime")]
fn real_iso_stopsafe_waits_for_answer_to_be_recorded() {
    use std::sync::{Arc, atomic::AtomicBool};
    use std::time::{Duration, Instant};
    use wefton::app_entry::host_service_ipc::{
        HostServiceClient, ServeOptions, WireResponse, serve,
    };
    use wefton_state_ports::host_work::WorkKind;

    let bwrap = fs::canonicalize("/usr/bin/bwrap").expect("native Bubblewrap is required");
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    let workspace = root.join("repo");
    fs::create_dir(&workspace).unwrap();
    seed(&root, &workspace, &bwrap, true);
    let answer = "STOPSAFE-ANSWER-KEPT";
    fs::write(workspace.join("extra-reply"), answer).unwrap();
    let ready = root.join("stopsafe-ready");
    let mut services = compose(&root);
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
    let scope = wefton_contracts::platform_records::PlatformScope {
        project_id: Some(PROJECT.into()),
        ..execution.platform_scope.clone()
    };
    use wefton_feature_ports::lifecycle::LifecycleService;
    let stop_revision = handles.stop_intent_revision(&scope).unwrap();
    let shutdown = Arc::new(AtomicBool::new(false));
    let client = HostServiceClient::new(&root);
    let wait_until = |label: &str, predicate: &mut dyn FnMut() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(8);
        while !predicate() {
            assert!(Instant::now() < deadline, "{label}");
            std::thread::sleep(Duration::from_millis(10));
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
                    idle_timeout: Some(Duration::from_secs(12)),
                    ready_file: Some(ready.clone()),
                    shutdown: shutdown.clone(),
                    parent_binding: None,
                    resume_stop_intent: false,
                },
            )
        });
        wait_until("host service never became ready", &mut || ready.is_file());
        let turn = threads.spawn(|| run(&root, None));
        wait_until("the runtime answer did not reach settlement", &mut || {
            store
                .get("retry-stop", "before-record")
                .unwrap()
                .is_some_and(|row| row.fields.get("fired") == Some(&JsonValue::Bool(true)))
        });
        assert!(
            store
                .list_page("reply-settlements", "", 1)
                .unwrap()
                .is_empty()
        );
        let stopped = threads.spawn(|| client.stop(PROJECT));
        wait_until("stop did not close admission", &mut || {
            store
                .begin_host_work(WorkKind::Turn, "late-turn")
                .err()
                .is_some_and(|error| {
                    error.details.get("reason") == Some(&text("host_work_admission_closed"))
                })
        });
        assert!(
            !stopped.is_finished(),
            "stop returned with the answer still in memory"
        );
        // The original stop path writes the stop intent immediately. The
        // paused turn must still own its revision until it records its answer.
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(handles.stop_intent_revision(&scope).unwrap(), stop_revision);
        store
            .update("retry-stop", "before-record", None, &mut |row| {
                row.fields.insert("paused".into(), JsonValue::Bool(false));
                Ok(None)
            })
            .unwrap();

        let turn = turn.join().unwrap();
        assert!(
            turn.status.success(),
            "{}",
            String::from_utf8_lossy(&turn.stderr)
        );
        assert!(matches!(
            stopped.join().unwrap().unwrap(),
            WireResponse::Stopped { .. }
        ));
        server.join().unwrap().unwrap();
    });
    let rows = store.list_page("reply-settlements", "", 2).unwrap();
    assert_eq!(rows.len(), 1, "the answer must be recorded exactly once");
    assert!(
        matches!(rows[0].fields.get("reply"), Some(JsonValue::String(body)) if body.contains(answer))
    );
    close(&mut services);
}

#[test]
fn real_iso_codex_token_usage_reaches_installed_cli_report() {
    let bwrap = fs::canonicalize("/usr/bin/bwrap").unwrap();
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    let workspace = root.join("repo");
    fs::create_dir(&workspace).unwrap();
    fs::write(workspace.join("token-usage"), "").unwrap();
    seed(&root, &workspace, &bwrap, true);
    let output = run(&root, None);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let args = [
        "usage",
        "report",
        "--project",
        PROJECT,
        "--actor",
        "human:test",
        "--group-by",
        "runtime",
        "--json",
        "--data-dir",
        root.to_str().unwrap(),
    ];
    let output = run_child(&root, args.into_iter().map(str::to_owned).collect(), 30);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let rows = report["rows"].as_array().expect("report rows");
    let row = rows
        .iter()
        .find(|row| row["group"] == RUNTIME)
        .expect("Codex row");
    assert_eq!(row["input_tokens"], 100, "{report}");
    assert_eq!(row["cache_read_tokens"], 50, "{report}");
    assert_eq!(row["output_tokens"], 10, "{report}");
}

#[test]
fn real_iso_session_run_once_settles_long_reply_and_keeps_full_evidence() {
    let bwrap =
        fs::canonicalize("/usr/bin/bwrap").expect("a working native Bubblewrap is required");
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    let workspace = root.join("repo");
    fs::create_dir(&workspace).unwrap();
    let padding = "中".repeat(105_000); // Above the worker channel's ordinary 256 KiB cap
    let end_marker = "LONGREPLY-END-MARKER-VERDICT-OK";
    let extra = format!("LONGREPLY-START-MARKER\n{padding}\n{end_marker}");
    fs::write(workspace.join("extra-reply"), &extra).unwrap();
    seed(&root, &workspace, &bwrap, true);

    let mut services = compose(&root);
    let state = &services.state_inputs().unwrap().state;
    let mut follow_up = state
        .project_store(PROJECT)
        .unwrap()
        .get("messages", MESSAGE)
        .unwrap()
        .unwrap()
        .fields;
    close(&mut services);
    let output = run(&root, None);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(0),
        "long reply through installed session run --once must succeed: {stderr}"
    );

    let mut services = compose(&root);
    let state = &services.state_inputs().unwrap().state;
    let project = state.project_store(PROJECT).unwrap();
    let settlements = project.list("reply-settlements", &|_| true).unwrap();
    assert_eq!(settlements.len(), 1);
    let Some(JsonValue::String(settled)) = settlements[0].fields.get("reply") else {
        panic!("settled reply text missing");
    };
    assert!(
        settled.len() <= wefton_feature_ports::messages::MAX_SETTLEMENT_REPLY_BYTES,
        "settled reply exceeded 64 KiB: {}",
        settled.len()
    );
    assert!(settled.contains("LONGREPLY-START-MARKER"), "{settled:.120}");
    assert!(settled.ends_with(end_marker));
    assert!(settled.contains("bytes omitted"));
    let command = settled
        .split_once("print full answer: ")
        .and_then(|(_, tail)| tail.split_once(']'))
        .map(|(command, _)| command.split_whitespace().collect::<Vec<_>>())
        .expect("print command in the settled answer");
    assert_eq!(&command[..3], ["wefton", "task", "reply"]);

    let saved_files: Vec<_> =
        fs::read_dir(root.join("evidence").join(PROJECT).join("reply-evidence"))
            .expect("evidence/<project> must exist")
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("reply-"))
            })
            .collect();
    assert_eq!(
        saved_files.len(),
        1,
        "expected 1 saved reply file: {saved_files:?}"
    );
    let saved = fs::read_to_string(&saved_files[0]).unwrap();
    assert!(
        saved.contains(&extra),
        "saved evidence file must contain the full answer"
    );
    let host = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args(&command[1..])
        .env("WEFTON_DATA_DIR", &root)
        .output()
        .unwrap();
    assert!(
        host.status.success(),
        "{}",
        String::from_utf8_lossy(&host.stderr)
    );
    assert_eq!(host.stdout, saved.as_bytes());
    let next_message = "msg_22222222222222222222222222222222";
    follow_up.insert("message_id".into(), text(next_message));
    follow_up.insert("seq".into(), number(2));
    follow_up.insert("idempotency_key".into(), text("longreply-read"));
    project
        .insert(
            "messages",
            &InsertRecord {
                id: next_message.into(),
                fields: follow_up,
            },
        )
        .unwrap();
    close(&mut services);

    fs::remove_file(workspace.join("extra-reply")).unwrap();
    fs::write(
        workspace.join("read-saved-reply"),
        json!({
            "command": command,
            "digest": wefton_foundation::sha256_hex(saved.as_bytes()),
            "other_project": D05_OTHER_PROJECT,
        })
        .to_string(),
    )
    .unwrap();
    let output = run_with_id(&root, Some("fixture-read-reply"), None);
    let trace = fs::read_to_string(workspace.join(TRACE)).unwrap();
    assert!(
        output.status.success() && trace.contains(r#""read-saved-reply": true"#),
        "{trace} {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn real_iso_rootfail_quota_draft_survives_host_exit_and_reaches_the_inbox_once() {
    use wefton_feature_ports::sessions::SessionService;
    let bwrap = fs::canonicalize("/usr/bin/bwrap").unwrap();
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    let workspace = root.join("repo");
    fs::create_dir(&workspace).unwrap();
    let answer = format!("ROOTFAIL-FIRST\n{}\nROOTFAIL-LAST", "中".repeat(35_000));
    let week = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 7 * 86_400;
    fs::write(workspace.join("rootfail-turn.json"), json!({
        "answer": answer,
        "windows": [
            {"primary":{"usedPercent":100,"resetsAt":week}},
            {"primary":{"usedPercent":null,"resetsAt":null}},
        ],
        "error": {"message":"The provider ended this answer at quota.", "codexErrorInfo":"usageLimitExceeded"},
    }).to_string()).unwrap();
    seed(&root, &workspace, &bwrap, true);
    let mut services = compose(&root);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    seat(store, LEADER, "leader");
    // Inbox delivery validates both agents against the production roster.
    for agent in [AGENT, LEADER] {
        store
            .update("agents", agent, None, &mut |row| {
                row.fields
                    .insert("createdAt".into(), text("2026-01-01T00:00:00.000Z"));
                row.fields.insert(
                    "modelSelection".into(),
                    object([("model", text("explicit")), ("effort", text("explicit"))]),
                );
                Ok(None)
            })
            .unwrap();
    }
    store
        .update("messages", MESSAGE, None, &mut |row| {
            row.fields.insert("from".into(), text(LEADER));
            Ok(None)
        })
        .unwrap();
    put(
        store,
        "retry-stop",
        "after-keep",
        [("armed", JsonValue::Bool(true))],
    );
    close(&mut services);

    let output = run(&root, None);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("retry-stop: exiting at after-keep"),
        "{stderr}"
    );

    let mut services = compose(&root);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    let checkpoints = store.list_page("turn-intents", "", 2).unwrap();
    assert_eq!(checkpoints.len(), 1);
    assert_eq!(checkpoints[0].fields["reply"], text(&answer));
    assert!(
        store
            .list_page("settled-replies", "", 2)
            .unwrap()
            .is_empty()
    );
    let run_records = store
        .find_by_fields(
            wefton_feature_ports::launch_judge::RUN_RECORDS,
            &[("failure_class", "quota_exhausted")],
        )
        .unwrap();
    assert_eq!(run_records.len(), 1);
    assert_eq!(
        run_records[0].fields.get("reset_after_ms"),
        Some(&number(
            wefton_session_rules::runtime_failure::QUOTA_HOLD_END_CAP_MS
        ))
    );

    let sessions = services.handles();
    sessions.register_pending_reports(PROJECT).unwrap();
    sessions.register_pending_reports(PROJECT).unwrap();
    let pending = store.list_page("turn-intents", "", 2).unwrap();
    assert_eq!(pending.len(), 1, "the original request can still run");
    assert_eq!(pending[0].id, checkpoints[0].id);
    assert_ne!(
        store
            .get("messages", MESSAGE)
            .unwrap()
            .unwrap()
            .fields
            .get("delivery_state"),
        Some(&text("ACKNOWLEDGED")),
    );
    assert!(
        store
            .list_page("settled-replies", "", 2)
            .unwrap()
            .is_empty()
    );
    let evidence_key = format!("early-answer:{}", checkpoints[0].id);
    let notes = store
        .find_by_fields("messages", &[("idempotency_key", &evidence_key)])
        .unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].fields.get("to"), Some(&text(LEADER)));
    let JsonValue::Object(body) = &notes[0].fields["body"] else {
        panic!("missing notice body")
    };
    let JsonValue::String(visible) = &body["text"] else {
        panic!("missing notice text")
    };
    assert!(visible.contains("ROOTFAIL-FIRST"));
    assert!(visible.contains("ROOTFAIL-LAST"));
    assert_eq!(
        visible
            .matches("The vendor ended this answer early:")
            .count(),
        1
    );
    assert_eq!(visible.matches("執行環境提早結束此回覆：").count(), 1);
    let command = visible
        .split_once("print full answer: ")
        .unwrap()
        .1
        .split_once(']')
        .unwrap()
        .0;
    let mut args = command.split_whitespace();
    assert_eq!(args.next(), Some("wefton"));
    drop(sessions);
    close(&mut services);
    let output = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args(args)
        .env("WEFTON_DATA_DIR", &root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, answer.as_bytes());
}

/// The reviewer's probe as a test: on the real stack, a dead turn's BLOCKER
/// draft settles as the raw text marked as early, the message is acknowledged,
/// and the BLOCKER line blocks nothing.
#[test]
fn real_iso_rvq6_dead_turn_draft_settles_early_and_blocks_nothing() {
    let bwrap = fs::canonicalize("/usr/bin/bwrap").unwrap();
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    let workspace = root.join("repo");
    fs::create_dir(&workspace).unwrap();
    let task = "task_cccccccccccccccccccccccccccccccc";
    let answer = "BLOCKER: draft of a dead turn, nobody said this as an answer";
    fs::write(
        workspace.join("rootfail-turn.json"),
        json!({
            "answer": answer,
            "windows": [],
            "error": {"message":"stream broke", "codexErrorInfo":"other"},
        })
        .to_string(),
    )
    .unwrap();
    seed(&root, &workspace, &bwrap, true);
    let mut services = compose(&root);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    seat(store, LEADER, "leader");
    for agent in [AGENT, LEADER] {
        store
            .update("agents", agent, None, &mut |row| {
                row.fields
                    .insert("createdAt".into(), text("2026-01-01T00:00:00.000Z"));
                row.fields.insert(
                    "modelSelection".into(),
                    object([("model", text("explicit")), ("effort", text("explicit"))]),
                );
                Ok(None)
            })
            .unwrap();
    }
    put(
        store,
        "tasks",
        task,
        [
            ("projectId", text(PROJECT)),
            ("state", text("IN_PROGRESS")),
            ("assignee", text(AGENT)),
            ("creator", text("human:test")),
            ("description", text("work")),
        ],
    );
    store
        .update("messages", MESSAGE, None, &mut |row| {
            row.fields.insert("from".into(), text(LEADER));
            row.fields.insert("task_id".into(), text(task));
            Ok(None)
        })
        .unwrap();
    close(&mut services);
    // The turn itself failed (the fixture ends it); the settlement below is
    // what the run must still have written.
    let _ = run(&root, None);
    let mut services = compose(&root);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    let settled = store.list_page("settled-replies", "", 10).unwrap();
    assert_eq!(settled.len(), 1, "one settled reply");
    assert_eq!(
        settled[0].fields.get("reply"),
        Some(&text(answer)),
        "the raw draft settles"
    );
    assert_eq!(
        settled[0].fields.get("early"),
        Some(&JsonValue::Bool(true)),
        "the draft settles marked as early"
    );
    let row = store.get("tasks", task).unwrap().unwrap();
    assert_eq!(row.fields.get("state"), Some(&text("IN_PROGRESS")));
    assert!(
        row.fields.get("blocked") != Some(&JsonValue::Bool(true)),
        "a dead turn's BLOCKER blocks nothing: {:?}",
        row.fields.get("lastBlocker")
    );
    assert_eq!(
        store
            .get("messages", MESSAGE)
            .unwrap()
            .unwrap()
            .fields
            .get("delivery_state"),
        Some(&text("ACKNOWLEDGED")),
        "the request is acknowledged"
    );
    close(&mut services);
}

#[test]
#[cfg(feature = "test-runtime")]
fn real_iso_known_codex_usage_does_not_reject_completed_turn_under_holds() {
    use std::time::{Duration, Instant};
    use wefton_usage::runtime_holds::{self, HoldKey, HoldKind, RuntimeHold};
    let bwrap = fs::canonicalize("/usr/bin/bwrap").unwrap();
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    let workspace = root.join("repo");
    fs::create_dir(&workspace).unwrap();
    fs::write(workspace.join("token-usage"), "").unwrap();
    seed(&root, &workspace, &bwrap, true);
    let mut services = compose(&root);
    let state = services.state_inputs().unwrap().state.clone();
    state
        .store()
        .update("projects", PROJECT, None, &mut |project| {
            let Some(JsonValue::Object(policy)) = project.fields.get_mut("policy") else {
                panic!("missing policy")
            };
            let Some(JsonValue::Object(limits)) = policy.get_mut("limits") else {
                panic!("missing limits")
            };
            limits.insert(
                "budget".into(),
                object([(
                    "default",
                    object([("max_turns", number(1)), ("window_minutes", number(60))]),
                )]),
            );
            project
                .fields
                .insert("policyRevision".into(), number(project.version + 1));
            Ok(Some(project.clone()))
        })
        .unwrap();
    let store = state.project_store(PROJECT).unwrap();
    put(
        store,
        "retry-stop",
        "before-record",
        [("paused", JsonValue::Bool(true))],
    );
    std::thread::scope(|threads| {
        let turn = threads.spawn(|| run(&root, None));
        let deadline = Instant::now() + Duration::from_secs(30);
        while !store
            .get("retry-stop", "before-record")
            .unwrap()
            .is_some_and(|row| row.fields.get("fired") == Some(&JsonValue::Bool(true)))
        {
            assert!(
                Instant::now() < deadline,
                "the completed turn did not reach settlement"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        for group in ["default", MODEL] {
            runtime_holds::set(
                state.store(),
                RuntimeHold {
                    key: HoldKey::new(RUNTIME, group).unwrap(),
                    set_at: now,
                    reason: "quota".into(),
                    kind: HoldKind::Quota {
                        reset_at: Some(now + 60_000),
                    },
                    notice_sent: false,
                },
                "human:test",
                &mut || Ok(()),
            )
            .unwrap();
        }
        store
            .update("retry-stop", "before-record", None, &mut |row| {
                row.fields.insert("paused".into(), JsonValue::Bool(false));
                Ok(None)
            })
            .unwrap();
        let output = turn.join().unwrap();
        assert!(
            output.status.success(),
            "completed turn was refused: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    });
    let runs = store
        .list_bounded(
            "host-run-records",
            &|row| {
                row.fields.get("kind") == Some(&text("native-rpc"))
                    && row.fields.get("result") == Some(&text("completed"))
            },
            32,
            1024,
        )
        .unwrap();
    assert!(
        matches!(runs, wefton_state_ports::store::Bounded::Complete(ref rows) if rows.len() == 1),
        "{runs:?}"
    );
    close(&mut services);
    let args = [
        "usage",
        "report",
        "--project",
        PROJECT,
        "--actor",
        "human:test",
        "--group-by",
        "runtime",
        "--json",
        "--data-dir",
        root.to_str().unwrap(),
    ];
    let output = run_child(&root, args.into_iter().map(str::to_owned).collect(), 30);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let row = report["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["group"] == RUNTIME)
        .unwrap();
    assert_eq!(row["input_tokens"], 100, "{report}");
    assert_eq!(row["cache_read_tokens"], 50, "{report}");
    assert_eq!(row["output_tokens"], 10, "{report}");
}
