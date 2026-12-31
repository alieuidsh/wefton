use super::*;

#[test]
fn rt5_argv_from_manifest() {
    let mut m = manifest();
    let result = map_one_shot_launch(&m, &options(), "PROMPT_TEXT", request()).unwrap();
    assert_eq!(result.request.command, "pi");
    assert_eq!(
        result.request.argv,
        [
            "-p",
            "--mode",
            "json",
            "--provider",
            "openrouter",
            "--tools",
            "tools",
            "--no-session",
            "--no-context-files",
            "--extension",
            "/opt/mesh-core/mesh-extension/index.ts",
            "--skill",
            "/opt/mesh-core/mesh-skills/mesh-reviewer",
            "--skill",
            "/opt/mesh-core/mesh-skills/mesh-teammate",
            "PROMPT_TEXT",
            "--model",
            "m1",
            "--thinking",
            "high"
        ]
    );
    assert_eq!(result.input, None);
    if let J::Object(ref mut fields) = m {
        fields.insert("args".into(), strings(&["-p"]));
    }
    let result = map_one_shot_launch(&m, &options(), "PROMPT_TEXT", request()).unwrap();
    assert_eq!(result.input.as_deref(), Some("PROMPT_TEXT"));
    assert!(!result.request.argv.iter().any(|a| a == "PROMPT_TEXT"));
}

#[test]
fn rt5_conversation_argv() {
    let mut opts = options();
    opts.conversation = true;
    let result = map_one_shot_launch(&manifest(), &opts, "hello", request()).unwrap();
    let pos = result
        .request
        .argv
        .iter()
        .position(|a| a == "--session-id")
        .unwrap();
    assert_eq!(result.request.argv[pos + 1], "session-1");
    assert!(!result.request.argv.contains(&"--no-session".into()));
}

#[test]
fn rt5_prompt_argv_not_logged() {
    let prompt = "PROMPT_TEXT";
    let result = map_one_shot_launch(&manifest(), &options(), prompt, request()).unwrap();
    assert_eq!(
        result.request.argv.iter().filter(|a| *a == prompt).count(),
        1
    );
    assert!(!format!("{result:?}").contains(prompt));
    let mut opts = options();
    opts.placeholders.clear();
    let error = map_one_shot_launch(&manifest(), &opts, prompt, request()).unwrap_err();
    assert!(!format!("{error:?}").contains(prompt));
}

#[test]
fn rt5_send_turn_ok() {
    let output = "{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",\"usage\":{\"input\":12,\"output\":5},\"content\":[{\"type\":\"text\",\"text\":\"answer\"}]}}\n{\"type\":\"agent_settled\"}\n";
    let (result, events, count) = run_script(output, "", 0);
    assert!(result.ok);
    assert_eq!(
        result.cleanup,
        wefton_contracts::turn_contract::CleanupStatus::VerifiedStopped
    );
    assert_eq!(result.reply.as_deref(), Some("answer"));
    assert_eq!(result.exit_code, Some(0));
    assert_eq!(count, 1);
    assert_eq!(events.len(), 4);
    assert_eq!(
        events[0],
        TurnEventKind::Progress {
            detail: jv(json!({"tool_activity": "unobservable"}))
        }
    );
    assert_eq!(
        events[1],
        TurnEventKind::Progress {
            detail: jv(
                json!({"type":"message_end","message":{"role":"assistant","usage":{"input":12,"output":5},"content":[{"type":"text","text":"answer"}]}})
            )
        }
    );
    assert_eq!(
        events[2],
        TurnEventKind::Progress {
            detail: jv(json!({"type":"agent_settled"}))
        }
    );
    // This script carries no tool lifecycle records, so the
    // turn closes with the unknown marker (never 0).
    assert_eq!(
        events[3],
        TurnEventKind::Progress {
            detail: jv(json!({
                "tool_activity": "unknown",
                "reason": "tool_activity_not_reported",
                "message": "tool activity: not reported by this runtime / 工具活動：此執行環境不回報"
            }))
        }
    );
}

#[test]
fn rt5_exit_code_failure() {
    let (result, _, count) = run_script("", "bad stderr", 3);
    assert!(!result.ok);
    assert_eq!(result.exit_code, Some(3));
    assert_eq!(result.reason.as_deref(), Some("ExitCode"));
    assert_eq!(result.failure_class, None);
    assert!(
        result
            .failure_detail
            .as_deref()
            .unwrap()
            .contains("bad stderr"),
        "the vendor tail travels apart from the reason"
    );
    assert_eq!(count, 1);
    let (result, _, _) = run_script(
        "",
        &format!("HEAD_MARKER{}TAIL_MARKER", "x".repeat(3000)),
        3,
    );
    assert_eq!(result.reason.as_deref(), Some("ExitCode"));
    let detail = result.failure_detail.unwrap();
    assert!(!detail.contains("HEAD_MARKER"));
    assert!(detail.ends_with("TAIL_MARKER"));
    assert_eq!(detail.len(), 2048);
}

#[test]
fn rt5_spawn_error_not_retried() {
    let port = Arc::new(RecordingPort::new("ENOENT"));
    let transport = open_one_shot_transport(
        port.clone(),
        Default::default(),
        event_manifest(),
        options(),
    )
    .unwrap();
    let result = transport.send_turn(&turn(), &mut |_| {}).unwrap();
    assert_eq!(result.reason.as_deref(), Some("SpawnError"));
    assert_eq!(result.os_error_code.as_deref(), Some("ENOENT"));
    assert_eq!(port.seen().len(), 1);
}

#[test]
fn rt5_empty_reply_not_ok() {
    for output in [
        "",
        "{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"answer\"}]}}\n",
    ] {
        let (result, _, count) = run_script(output, "", 0);
        assert!(!result.ok);
        assert_eq!(result.reason.as_deref(), Some("IncompleteReply"));
        assert_eq!(count, 1);
    }
}

#[test]
fn rt5_missing_session_restarts_once() {
    let port = Arc::new(BlockingPort::new(true));
    port.warn_again.store(true, Ordering::SeqCst);
    let mut opts = resume_options();
    opts.instructions = Some("instructions".into());
    opts.recap = Some("recap".into());
    let transport = blocking_transport(port.clone(), opts);
    let mut events = vec![];
    let result = transport
        .send_turn(&turn(), &mut |event| events.push(event.event))
        .unwrap();
    assert!(result.ok);
    assert_eq!(port.closes.load(Ordering::SeqCst), 2);
    let req = port.requests.lock().unwrap();
    assert_eq!(req.len(), 2);
    let idx = req[1]
        .argv
        .iter()
        .position(|s| s == "--session-id")
        .unwrap();
    assert_ne!(req[1].argv[idx + 1], "session-1");
    assert_eq!(result.runtime_session_id, req[1].argv[idx + 1]);
    assert!(
        req[1]
            .argv
            .contains(&"instructions\n\nrecap\n\nhello".into())
    );
    assert!(events.iter().any(|event| matches!(event, TurnEventKind::Progress { detail: J::Object(map) } if map.get("resumeState") == Some(&J::String("stale".into())))));
    drop(req);
    let second = transport.send_turn(&turn(), &mut |_| {}).unwrap();
    assert!(!second.ok);
    assert_eq!(port.requests.lock().unwrap().len(), 3);
}

#[test]
fn rt5_timeout_kills_tree() {
    let port = Arc::new(BlockingPort::new(false));
    let transport = blocking_transport(port.clone(), options());
    let mut t = turn();
    t.deadline.expires_at = std::time::Instant::now() + Duration::from_millis(80);
    let result = transport.send_turn(&t, &mut |_| {}).unwrap();
    assert_eq!(result.status, TurnStatus::TimedOut);
    assert_eq!(result.reason.as_deref(), Some("Timeout"));
    assert_eq!(port.closes.load(Ordering::SeqCst), 1);
}

#[test]
fn rt5_cancel_before_spawn() {
    let port = Arc::new(BlockingPort::new(false));
    port.cancelled.store(true, Ordering::SeqCst);
    let transport = blocking_transport(port.clone(), options());
    let result = transport.send_turn(&turn(), &mut |_| {}).unwrap();
    assert_eq!(result.status, TurnStatus::Cancelled);
    assert_eq!(
        result.cleanup,
        wefton_contracts::turn_contract::CleanupStatus::VerifiedStopped
    );
    assert_eq!(port.requests.lock().unwrap().len(), 0);
    port.cancelled.store(false, Ordering::SeqCst);
    port.close_delay_ms.store(80, Ordering::SeqCst);
    let thread_transport = transport.clone();
    let worker =
        std::thread::spawn(move || thread_transport.send_turn(&turn(), &mut |_| {}).unwrap());
    port.wait_for_spawn();
    let t = turn();
    let interrupt = wefton_contracts::turn_contract::CancellationRequest {
        caller: None,
        turn_id: t.turn_id,
        revision: 1,
        reason: wefton_contracts::turn_contract::CancellationReason {
            reason: "cancel".into(),
        },
        deadline: t.deadline,
    };
    let mut wrong = interrupt.clone();
    wrong.turn_id = "different".into();
    assert_eq!(
        transport.interrupt(&wrong).unwrap_err().code,
        ErrorCode::NotFound
    );
    let start = std::time::Instant::now();
    let interrupted = transport.interrupt(&interrupt).unwrap();
    assert!(start.elapsed() >= Duration::from_millis(70));
    assert_eq!(interrupted.runtime_session_id, "s");
    assert_eq!(
        interrupted.cleanup,
        wefton_contracts::turn_contract::CleanupStatus::VerifiedStopped
    );
    assert_eq!(port.closes.load(Ordering::SeqCst), 1);
    let result = worker.join().unwrap();
    assert_eq!(result.status, TurnStatus::Cancelled);
    assert_eq!(port.closes.load(Ordering::SeqCst), 1);
}

#[test]
fn rt5_one_child_per_conversation() {
    let port = Arc::new(BlockingPort::new(false));
    let transport = blocking_transport(port.clone(), options());
    let thread_transport = transport.clone();
    let worker =
        std::thread::spawn(move || thread_transport.send_turn(&turn(), &mut |_| {}).unwrap());
    port.wait_for_spawn();
    let error = transport.send_turn(&turn(), &mut |_| {}).unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        error.details.get("reason"),
        Some(&J::String("turn_in_progress".into()))
    );
    assert_eq!(port.requests.lock().unwrap().len(), 1);
    port.cancelled.store(true, Ordering::SeqCst);
    assert_eq!(worker.join().unwrap().status, TurnStatus::Cancelled);
}

#[test]
fn noisy_failure_retains_first_error_and_tail_after_capture_rollover() {
    let log = format!(
        "starting\n{}\nERROR: permission denied on workspace\nERROR: later\n{}\nlast line",
        "processing\n".repeat(9000),
        "界".repeat(30000)
    );
    let (result, _, _) = run_script("", &log, 3);
    assert_eq!(result.reason.as_deref(), Some("ExitCode"));
    let detail = result.failure_detail.unwrap();
    assert!(
        detail.contains("ERROR: permission denied on workspace"),
        "{detail}"
    );
    assert!(detail.ends_with("last line"));
    assert!(detail.len() <= 2048);
}
