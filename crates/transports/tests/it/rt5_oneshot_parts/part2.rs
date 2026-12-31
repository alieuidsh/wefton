use super::*;

fn mapped_output_transport(
    output: J,
    stdout: &str,
) -> wefton_transports::session_oneshot::OneShotTransport {
    let J::Object(mut fields) = manifest() else {
        unreachable!();
    };
    fields.insert("output".into(), output);
    open_one_shot_transport(
        Arc::new(Script {
            stdout: stdout.into(),
            stderr: String::new(),
            exit: 0,
            count: AtomicUsize::new(0),
            limit: None,
        }),
        Default::default(),
        J::Object(fields),
        options(),
    )
    .expect("valid output map opens")
}

#[test]
fn rt6a_turn_uses_nested_event_map() {
    let transport = mapped_output_transport(
        jv(json!({
            "format": "events",
            "event_map": {"result_event": "result", "result_text_field": "answer"}
        })),
        "{\"type\":\"result\",\"answer\":\"mapped event reply\"}\n",
    );
    let result = transport
        .send_turn(&turn(), &mut |_| {})
        .expect("valid nested event map reaches turn");
    assert!(result.ok, "{result:?}");
    assert_eq!(result.reply.as_deref(), Some("mapped event reply"));
}

#[test]
fn rt6a_turn_uses_nested_json_map() {
    let transport = mapped_output_transport(
        jv(json!({
            "format": "json",
            "json_map": {"reply_field": "answer", "status_field": "state"}
        })),
        "{\"answer\":\"mapped JSON reply\",\"state\":\"SUCCESS\"}\n",
    );
    let result = transport.send_turn(&turn(), &mut |_| {}).unwrap();
    assert!(result.ok, "{result:?}");
    assert_eq!(result.reply.as_deref(), Some("mapped JSON reply"));
}

#[test]
fn rt6a_turn_preserves_inline_output_maps() {
    for (output, stdout, reply) in [
        (
            json!({
                "format": "events", "event_field": "kind", "result_event": "done",
                "result_text_field": "answer"
            }),
            "{\"kind\":\"done\",\"answer\":\"inline event reply\"}\n",
            "inline event reply",
        ),
        (
            json!({"format": "json", "reply_field": "answer"}),
            "{\"answer\":\"inline JSON reply\"}\n",
            "inline JSON reply",
        ),
    ] {
        let transport = mapped_output_transport(jv(output), stdout);
        let result = transport.send_turn(&turn(), &mut |_| {}).unwrap();
        assert!(result.ok, "{result:?}");
        assert_eq!(result.reply.as_deref(), Some(reply));
    }
}

#[test]
fn rt5_missing_session_no_recap_and_cancelled_recovery() {
    for cancel in [false, true] {
        let port = Arc::new(BlockingPort::new(true));
        port.cancel_on_close.store(cancel, Ordering::SeqCst);
        let mut opts = resume_options();
        opts.instructions = Some("instructions".into());
        let transport = blocking_transport(port.clone(), opts);
        let result = transport.send_turn(&turn(), &mut |_| {}).unwrap();
        let req = port.requests.lock().unwrap();
        if cancel {
            assert_eq!(result.status, TurnStatus::Cancelled);
            assert_eq!(req.len(), 1);
        } else {
            assert!(result.ok);
            assert_eq!(req.len(), 2);
            assert!(req[1].argv.contains(&"instructions\n\nhello".into()));
        }
    }
}

#[test]
fn rt5_missing_session_unconfirmed_cleanup_does_not_restart() {
    let port = Arc::new(BlockingPort::new(true));
    port.unconfirmed.store(true, Ordering::SeqCst);
    let opts = resume_options();
    let transport = blocking_transport(port.clone(), opts);
    let result = transport.send_turn(&turn(), &mut |_| {}).unwrap();
    assert!(!result.ok);
    assert_eq!(
        result.cleanup,
        wefton_contracts::turn_contract::CleanupStatus::CleanupUnconfirmed
    );
    assert!(result.reason.unwrap().starts_with("ResumeMissing"));
    assert_eq!(port.requests.lock().unwrap().len(), 1);
    let error = transport.send_turn(&turn(), &mut |_| {}).unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        error.details.get("reason"),
        Some(&J::String("cleanup_unconfirmed".into()))
    );
}

#[test]
fn rt5_missing_session_after_output_does_not_restart() {
    let port = Arc::new(BlockingPort::new(true));
    port.after_output.store(true, Ordering::SeqCst);
    let opts = resume_options();
    let transport = blocking_transport(port.clone(), opts);
    let mut t = turn();
    t.deadline.expires_at = std::time::Instant::now() + Duration::from_millis(200);
    let mut events = vec![];
    let result = transport
        .send_turn(&t, &mut |e| events.push(e.event))
        .unwrap();
    assert_eq!(result.status, TurnStatus::TimedOut);
    assert_eq!(port.requests.lock().unwrap().len(), 1);
    assert_eq!(port.closes.load(Ordering::SeqCst), 1);
    assert!(events.iter().any(|event| matches!(event, TurnEventKind::Progress { detail: J::Object(map) } if map.get("resumeState") == Some(&J::String("stale".into())))));
}

#[test]
fn rt5_open_validation() {
    let port = Arc::new(RecordingPort::new("test"));
    for case in ["driver", "executable", "output", "placeholder"] {
        let mut m = event_manifest();
        if let J::Object(fields) = &mut m {
            match case {
                "driver" => {
                    fields.insert("driver".into(), J::String("unknown".into()));
                }
                "executable" => {
                    fields.insert("executable".into(), J::String("".into()));
                }
                "output" => {
                    fields.insert(
                        "output".into(),
                        J::Object(BTreeMap::from([("format".into(), J::String("bad".into()))])),
                    );
                }
                _ => {
                    fields.insert("args".into(), strings(&["__X__"]));
                }
            }
        }
        let error = match open_one_shot_transport(port.clone(), Default::default(), m, options()) {
            Ok(_) => panic!("accepted {case}"),
            Err(error) => error,
        };
        assert_eq!(error.code, ErrorCode::InvalidInput);
        if case == "placeholder" {
            assert!(
                error.message.contains("placeholder"),
                "unexpected message: {}",
                error.message
            );
            assert!(
                !error.message.contains("__X__"),
                "message echoes placeholder value"
            );
            assert!(
                !format!("{error:?}").contains("__X__"),
                "debug echoes placeholder value"
            );
        } else {
            assert!(
                error.message.contains(case),
                "unexpected message: {}",
                error.message
            );
        }
    }
    assert!(port.seen().is_empty());
}

#[test]
fn rt5_command_length() {
    use wefton_transports::session_oneshot::{check_command_length, windows_command_line_limit};
    let limit = windows_command_line_limit();
    assert_eq!(limit, 32767);
    assert!(check_command_length(&["x".repeat(limit - 1)], limit).is_ok());
    let prompt = "SECRET_PROMPT";
    let error =
        check_command_length(&[format!("{prompt}{}", "x".repeat(limit))], limit).unwrap_err();
    assert_eq!(error.code, ErrorCode::LimitExceeded);
    assert!(error.message.contains("32781") && error.message.contains("32767"));
    assert!(!format!("{error:?}").contains(prompt));
    assert!(check_command_length(&["😀".into()], 3).is_ok());
    assert!(check_command_length(&["😀".into()], 2).is_err());
    assert!(check_command_length(&["a b\\".into()], 8).is_ok());
    assert!(check_command_length(&["a b\\".into()], 7).is_err());
    assert!(check_command_length(&["a\"b".into()], 5).is_ok());
    assert!(check_command_length(&["a\"b".into()], 4).is_err());
}

#[test]
fn rt5_option_values_one_element() {
    for model in ["a b", "\"q\"", "-x"] {
        let mut opts = options();
        opts.model = Some(model.into());
        opts.effort = Some("--high x".into());
        let launch = map_one_shot_launch(&event_manifest(), &opts, "hello", request()).unwrap();
        let args = &launch.request.argv;
        let m = args.iter().position(|arg| arg == "--model").unwrap();
        let e = args.iter().position(|arg| arg == "--thinking").unwrap();
        assert_eq!(args[m + 1], model);
        assert_eq!(args[e + 1], "--high x");
        assert_eq!(e, m + 2);
        assert_eq!(args.len(), e + 2);
    }
}

#[test]
fn rt5_no_secret_env_resolved() {
    const MARKER: &str = "RT5_ENV_TEST_SECRET";
    if let Ok(secret) = std::env::var(MARKER) {
        let port = Arc::new(RecordingPort::new("ENOENT"));
        let mut m = event_manifest();
        if let J::Object(fields) = &mut m {
            fields.insert(
                "env_from".into(),
                J::Object(BTreeMap::from([(
                    "DEMO_API_KEY".into(),
                    J::String("KEY_REF".into()),
                )])),
            );
        }
        let parent = BTreeMap::from([
            ("DEMO_API_KEY".into(), secret.clone()),
            ("KEY_REF".into(), secret.clone()),
            ("PATH".into(), "/bin".into()),
        ]);
        let transport = open_one_shot_transport(port.clone(), parent, m, options()).unwrap();
        let result = transport.send_turn(&turn(), &mut |_| {}).unwrap();
        let requests = port.seen();
        assert_eq!(requests.len(), 1);
        assert!(!requests[0].environment.contains_key("DEMO_API_KEY"));
        assert!(!requests[0].environment.contains_key("KEY_REF"));
        assert_eq!(
            requests[0].environment.get("PATH").map(String::as_str),
            Some("/bin")
        );
        assert!(!requests[0].argv.iter().any(|arg| arg.contains(&secret)));
        assert!(!format!("{result:?}").contains(&secret));
    } else {
        let secret = format!(
            "test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "rt5_oneshot::part2::rt5_no_secret_env_resolved"])
            .envs([(MARKER, &secret), ("KEY_REF", &secret)])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "child test failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!String::from_utf8_lossy(&output.stdout).contains(&secret));
        assert!(!String::from_utf8_lossy(&output.stderr).contains(&secret));
    }
}

#[test]
fn rt5_open_runtime() {
    let port = Arc::new(RecordingPort::new("ENOENT"));
    let mut opts = options();
    opts.placeholders
        .insert("{session_id}".into(), String::new());
    let transport =
        open_one_shot_transport(port.clone(), Default::default(), event_manifest(), opts).unwrap();
    let id = transport.open_runtime(&open_request()).unwrap();
    assert!(!id.is_empty());
    assert_eq!(transport.open_runtime(&open_request()).unwrap(), id);
    assert!(port.seen().is_empty());
}

#[test]
fn rt5_steer_unsupported() {
    let port = Arc::new(RecordingPort::new("ENOENT"));
    let transport = open_one_shot_transport(
        port.clone(),
        Default::default(),
        event_manifest(),
        options(),
    )
    .unwrap();
    let request = wefton_contracts::steer::SteerRequest {
        runtime_session_id: "s".into(),
        text: "hello".into(),
        expected_turn_id: None,
    };
    let error = transport.steer(&request).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(
        error.details.get("reason"),
        Some(&J::String("steer_unsupported".into()))
    );
    assert!(port.seen().is_empty());
}

#[test]
fn rt5_resume_runtime() {
    let port = Arc::new(RecordingPort::new("ENOENT"));
    let mut opts = options();
    opts.conversation = true;
    let transport =
        open_one_shot_transport(port.clone(), Default::default(), event_manifest(), opts).unwrap();
    assert_eq!(
        transport
            .resume_runtime("stored-id", &open_request())
            .unwrap(),
        "stored-id"
    );
    assert!(port.seen().is_empty());
    let _ = transport.send_turn(&turn(), &mut |_| {}).unwrap();
    let requests = port.seen();
    let idx = requests[0]
        .argv
        .iter()
        .position(|a| a == "--session-id")
        .unwrap();
    assert_eq!(requests[0].argv[idx + 1], "stored-id");
    assert_eq!(
        transport
            .resume_runtime("", &open_request())
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    let port = Arc::new(BlockingPort::new(true));
    let mut opts = options();
    opts.conversation = true;
    let transport = blocking_transport(port.clone(), opts);
    transport
        .resume_runtime("session-1", &open_request())
        .unwrap();
    assert!(transport.send_turn(&turn(), &mut |_| {}).unwrap().ok);
    assert_eq!(port.requests.lock().unwrap().len(), 2);
}

#[test]
fn rt5_drain() {
    use wefton_contracts::{
        platform_tree_records::TreeCloseMode,
        turn_contract::{CleanupStatus, CloseRequest},
    };
    let port = Arc::new(BlockingPort::new(false));
    let transport = blocking_transport(port.clone(), options());
    let req = CloseRequest {
        runtime_session_id: "s".into(),
        mode: TreeCloseMode::Drain,
        deadline: turn().deadline,
    };
    assert_eq!(
        transport.drain(&req).cleanup,
        CleanupStatus::VerifiedStopped
    );
    let thread_transport = transport.clone();
    let worker =
        std::thread::spawn(move || thread_transport.send_turn(&turn(), &mut |_| {}).unwrap());
    port.wait_for_spawn();
    assert_eq!(
        transport.drain(&req).cleanup,
        CleanupStatus::CleanupUnconfirmed
    );
    port.cancelled.store(true, Ordering::SeqCst);
    worker.join().unwrap();
    assert_eq!(
        transport.drain(&req).cleanup,
        CleanupStatus::VerifiedStopped
    );
}

#[test]
fn rt5_stderr_redacts() {
    let mut held = wefton_foundation::redact::held_value_registry();
    wefton_foundation::redact::register_held_value(&mut held, "held-private-value");
    let port = Arc::new(Script {
        stdout: String::new(),
        stderr: "Authorization: \x42earer token-value api_key=api-secret held-private-value exit 1"
            .into(),
        exit: 3,
        count: AtomicUsize::new(0),
        limit: None,
    });
    let parent = BTreeMap::from([("SHLVL".into(), "1".into())]);
    let transport = open_one_shot_transport(port, parent, event_manifest(), options())
        .unwrap()
        .with_held_values(Arc::new(held));
    let result = transport.send_turn(&turn(), &mut |_| {}).unwrap();
    assert_eq!(result.reason.as_deref(), Some("ExitCode"));
    let detail = result.failure_detail.unwrap();
    assert!(!detail.contains("token-value"));
    assert!(!detail.contains("api-secret"));
    assert!(!detail.contains("held-private-value"));
    assert!(detail.contains("exit 1"));
}
#[test]
fn rt5_write_args_and_manifest_env() {
    let port = Arc::new(RecordingPort::new("ENOENT"));
    let mut m = event_manifest();
    let mut opts = options();
    opts.write = true;
    if let J::Object(fields) = &mut m {
        fields.insert("write_args".into(), strings(&["--write", "{prompt}"]));
        fields.insert(
            "env".into(),
            J::Object(BTreeMap::from([
                ("FOO".into(), J::String("bar".into())),
                ("WEFTON_SECRET".into(), J::String("bad".into())),
                ("DEMO_API_KEY".into(), J::String("bad".into())),
            ])),
        );
        fields.insert(
            "env_from".into(),
            J::Object(BTreeMap::from([(
                "DEMO_API_KEY".into(),
                J::String("KEY_REF".into()),
            )])),
        );
        if let Some(J::Object(continuity)) = fields.get_mut("continuity") {
            continuity.insert(
                "write_args".into(),
                strings(&["--continuous-write", "{prompt}"]),
            );
        }
    }
    let transport =
        open_one_shot_transport(port.clone(), Default::default(), m.clone(), opts.clone()).unwrap();
    transport.send_turn(&turn(), &mut |_| {}).unwrap();
    let requests = port.seen();
    assert_eq!(&requests[0].argv[0..2], ["--write", "hello"]);
    assert_eq!(
        requests[0].environment.get("FOO").map(String::as_str),
        Some("bar")
    );
    assert!(!requests[0].environment.contains_key("WEFTON_SECRET"));
    assert!(!requests[0].environment.contains_key("DEMO_API_KEY"));
    opts.conversation = true;
    let launch = map_one_shot_launch(&m, &opts, "hello", request()).unwrap();
    assert_eq!(&launch.request.argv[0..2], ["--continuous-write", "hello"]);
    opts.resume = Some(wefton_transports::session_oneshot::OneShotResume {
        runtime_session_id: "".into(),
        send_instructions: false,
    });
    assert!(
        matches!(open_one_shot_transport(port, Default::default(), m, opts), Err(error) if error.code == ErrorCode::InvalidInput)
    );
}

#[test]
fn rt5_interrupt_deadline_is_bounded() {
    let port = Arc::new(BlockingPort::new(false));
    port.close_delay_ms.store(200, Ordering::SeqCst);
    let transport = blocking_transport(port.clone(), options());
    let worker_transport = transport.clone();
    let worker =
        std::thread::spawn(move || worker_transport.send_turn(&turn(), &mut |_| {}).unwrap());
    port.wait_for_spawn();
    let t = turn();
    let mut deadline = t.deadline;
    deadline.expires_at = std::time::Instant::now() + Duration::from_millis(30);
    let request = wefton_contracts::turn_contract::CancellationRequest {
        caller: None,
        turn_id: t.turn_id,
        revision: 1,
        reason: wefton_contracts::turn_contract::CancellationReason {
            reason: "cancel".into(),
        },
        deadline,
    };
    let result = transport.interrupt(&request).unwrap();
    assert_eq!(result.runtime_session_id, "s");
    assert_eq!(
        result.cleanup,
        wefton_contracts::turn_contract::CleanupStatus::CleanupUnconfirmed
    );
    assert_eq!(
        worker.join().unwrap().cleanup,
        wefton_contracts::turn_contract::CleanupStatus::VerifiedStopped
    );
}
