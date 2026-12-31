use super::*;

#[test]
fn exited_child_descendant_stops() {
    let Some(f) = Fixture::new() else { return };
    println!("data directory: {}", f.data.display());
    let store = store(&f);
    let agent_id = "agent_10000000000000000000000000000001";
    agent(&f, &store, agent_id, "worker", false);
    message(
        &store,
        agent_id,
        "msg_00000000000000000000000000000071",
        "TASK_ASSIGN",
        "",
        1,
    );
    let script = f.data.join("wake-child");
    // Keep the exit watcher's output drain open until the daemon stops the
    // descendant. Otherwise the watcher can reap the root before we see it.
    wefton_testkit::exec_fixture::write_executable(
        &script,
        b"#!/bin/sh\necho $$ > root.pid\n/bin/sleep 300 &\necho $! > sleeper.pid\nexit 0\n",
        0o700,
    )
    .unwrap();
    let context = wefton_feature_ports::commands::GlobalContext {
        data_dir: f.data.clone(),
        data_source: "test".into(),
        actor: Some("human:test".into()),
        project: Some(f.project.clone()),
        json_output: false,
        platform: "linux".into(),
    };
    let factories =
        crate::app_entry::n01_compose::factories(crate::app_entry::execution_inputs::create);
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|error| panic!("compose: {:?}", error.cause));
    let state = set.state_inputs().unwrap();
    let execution = set.execution_inputs().unwrap();
    let scoped = std::sync::Arc::new(ScopedState {
        base: state.state.clone(),
        project: f.project.clone(),
    });
    let host = std::sync::Arc::new(wefton_process::native_runner_host(None).unwrap());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    store
        .insert(
            "runner-maintenance",
            &InsertRecord {
                id: f.project.clone(),
                fields: [(
                    "last_ok".into(),
                    JsonValue::Number(JsonNumber::Unsigned(now)),
                )]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
    let service = wefton_agents::runner_svc::runner_service(
        scoped,
        execution.backend.clone(),
        set.handles(),
        execution.clock.clone(),
        execution.probe.clone(),
        host,
        execution.process.clone(),
    )
    .with_maintenance(std::sync::Arc::new(|_| {
        panic!("maintenance should not be due")
    }))
    .with_wake(wefton_agents::runner_svc::wake::WakeConfig {
        memory_floor_mb: Some(0),
        exe: script,
        cwd: f.data.clone(),
        data_dir: f.data.clone(),
        environment: Default::default(),
        actor: "human:test".into(),
        max_concurrent: 8,
        per_runtime: Default::default(),
        max_starts_per_round: 20,
        turn_timeout_ms: 30000,
    });
    let request = wefton_agents::runner_svc::RunnerRequest {
        project_id: f.project.clone(),
        actor: "human:test".into(),
        once: false,
        interval: Some(Duration::from_millis(100)),
        grace: None,
        paused: false,
        restart: None,
    };
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let result = wefton_agents::runner_svc::run_daemon(&service, &request);
        let _ = tx.send(result);
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    let (pid, descendant) = loop {
        if let Ok(root) = std::fs::read_to_string(f.data.join("root.pid"))
            && let Ok(pid) = root.trim().parse::<u64>()
            && let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status"))
            && status
                .lines()
                .any(|line| line.starts_with("State:") && line.contains('Z'))
            && let Ok(text) = std::fs::read_to_string(f.data.join("sleeper.pid"))
            && let Ok(descendant) = text.trim().parse::<u64>()
        {
            break (pid, descendant);
        }
        assert!(
            std::time::Instant::now() < deadline,
            "daemon did not start child tree"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    let _cleanup = ChildTreeCleanup::new(&f.data, [pid, descendant]);
    assert!(
        std::path::Path::new(&format!("/proc/{descendant}")).exists(),
        "descendant not alive before stop"
    );
    // What a person's stop writes first. The daemon runs on a thread of this
    // process, so the command itself, which ends the holder's process, cannot
    // be used here.
    store
        .update("runner-control", &f.project, None, &mut |record| {
            record
                .fields
                .insert("wanted".into(), JsonValue::String("stopped".into()));
            Ok(None)
        })
        .unwrap();
    rx.recv_timeout(Duration::from_secs(60))
        .expect("daemon stop timed out")
        .expect("daemon stop failed");
    assert_vanished(&[pid, descendant]);
}

#[test]
fn live_child_and_descendant_stop() {
    let Some(f) = Fixture::new() else { return };
    println!("data directory: {}", f.data.display());
    let store = store(&f);
    let agent_id = "agent_10000000000000000000000000000001";
    agent(&f, &store, agent_id, "worker", false);
    message(
        &store,
        agent_id,
        "msg_00000000000000000000000000000071",
        "TASK_ASSIGN",
        "",
        1,
    );
    let script = f.data.join("wake-child");
    wefton_testkit::exec_fixture::write_executable(&script, b"#!/bin/sh\necho $$ > root.pid\n/bin/sleep 300 >/dev/null 2>&1 &\necho $! > sleeper.pid\nwait\n", 0o700).unwrap();
    let context = wefton_feature_ports::commands::GlobalContext {
        data_dir: f.data.clone(),
        data_source: "test".into(),
        actor: Some("human:test".into()),
        project: Some(f.project.clone()),
        json_output: false,
        platform: "linux".into(),
    };
    let factories =
        crate::app_entry::n01_compose::factories(crate::app_entry::execution_inputs::create);
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|error| panic!("compose: {:?}", error.cause));
    let state = set.state_inputs().unwrap();
    let execution = set.execution_inputs().unwrap();
    let scoped = std::sync::Arc::new(ScopedState {
        base: state.state.clone(),
        project: f.project.clone(),
    });
    let host = std::sync::Arc::new(wefton_process::native_runner_host(None).unwrap());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    store
        .insert(
            "runner-maintenance",
            &InsertRecord {
                id: f.project.clone(),
                fields: [(
                    "last_ok".into(),
                    JsonValue::Number(JsonNumber::Unsigned(now)),
                )]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
    let service = wefton_agents::runner_svc::runner_service(
        scoped,
        execution.backend.clone(),
        set.handles(),
        execution.clock.clone(),
        execution.probe.clone(),
        host,
        execution.process.clone(),
    )
    .with_maintenance(std::sync::Arc::new(|_| {
        panic!("maintenance should not be due")
    }))
    .with_wake(wefton_agents::runner_svc::wake::WakeConfig {
        memory_floor_mb: Some(0),
        exe: script,
        cwd: f.data.clone(),
        data_dir: f.data.clone(),
        environment: Default::default(),
        actor: "human:test".into(),
        max_concurrent: 8,
        per_runtime: Default::default(),
        max_starts_per_round: 20,
        turn_timeout_ms: 30000,
    });
    let request = wefton_agents::runner_svc::RunnerRequest {
        project_id: f.project.clone(),
        actor: "human:test".into(),
        once: false,
        interval: Some(Duration::from_millis(100)),
        grace: None,
        paused: false,
        restart: None,
    };
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let result = wefton_agents::runner_svc::run_daemon(&service, &request);
        let _ = tx.send(result);
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    let (pid, descendant) = loop {
        if let Ok(root) = std::fs::read_to_string(f.data.join("root.pid"))
            && let Ok(pid) = root.trim().parse::<u64>()
            && let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status"))
            && status
                .lines()
                .any(|line| line.starts_with("State:") && !line.contains('Z'))
            && let Ok(text) = std::fs::read_to_string(f.data.join("sleeper.pid"))
            && let Ok(descendant) = text.trim().parse::<u64>()
        {
            break (pid, descendant);
        }
        assert!(
            std::time::Instant::now() < deadline,
            "daemon did not start child tree"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    let _cleanup = ChildTreeCleanup::new(&f.data, [pid, descendant]);
    assert!(
        std::path::Path::new(&format!("/proc/{descendant}")).exists(),
        "descendant not alive before stop"
    );
    // What a person's stop writes first. The daemon runs on a thread of this
    // process, so the command itself, which ends the holder's process, cannot
    // be used here.
    store
        .update("runner-control", &f.project, None, &mut |record| {
            record
                .fields
                .insert("wanted".into(), JsonValue::String("stopped".into()));
            Ok(None)
        })
        .unwrap();
    rx.recv_timeout(Duration::from_secs(60))
        .expect("daemon stop timed out")
        .expect("daemon stop failed");
    assert_vanished(&[pid, descendant]);
}

#[test]
fn status_displays_all_wake_reasons_in_json_and_bilingual_text() {
    let Some(f) = Fixture::new() else { return };
    println!("data directory: {}", f.data.display());
    let store = store(&f);
    for (i, reason) in ["agent_busy", "agent_retired", "message_failed"]
        .iter()
        .enumerate()
    {
        let agent = format!("agent_{i:032x}");
        store
            .insert(
                "runner-waiting",
                &InsertRecord {
                    id: format!("{}:{agent}", f.project),
                    fields: [
                        ("project_id".into(), text(&f.project)),
                        ("agent_id".into(), text(&agent)),
                        ("reason".into(), text(reason)),
                        (
                            "oldest_seq".into(),
                            JsonValue::Number(JsonNumber::Unsigned(i as u64)),
                        ),
                    ]
                    .into_iter()
                    .collect(),
                },
            )
            .unwrap();
    }
    let json = wefton_testkit::wefton_command_from(crate::app_entry_tests::installed_wefton())
        .args([
            "runner",
            "status",
            "--json",
            "--project",
            &f.project,
            "--data-dir",
        ])
        .arg(&f.data)
        .output()
        .unwrap();
    assert!(
        json.status.success(),
        "{}",
        String::from_utf8_lossy(&json.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    for reason in ["agent_busy", "agent_retired", "message_failed"] {
        assert!(
            json["waiting"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["reason"] == reason),
            "missing JSON reason {reason}: {json}"
        );
    }
    let human = wefton_testkit::wefton_command_from(crate::app_entry_tests::installed_wefton())
        .args(["runner", "status", "--project", &f.project, "--data-dir"])
        .arg(&f.data)
        .output()
        .unwrap();
    assert!(
        human.status.success(),
        "{}",
        String::from_utf8_lossy(&human.stderr)
    );
    let human = String::from_utf8(human.stdout).unwrap();
    for text in [
        "agent busy",
        "代理忙碌中",
        "agent retired",
        "代理已退役",
        "message failed",
        "訊息失敗",
    ] {
        assert!(
            human.contains(text),
            "missing bilingual status {text}: {human}"
        );
    }
}
