use super::*;

#[test]
fn int_r3_bound_integrator_spawn_and_auth() {
    let fixture = Fixture::new(json!({
        "sandbox": {"network": "full"}
    }));
    // Seed a READY runtime plugin and a leader so `agent spawn --role integrator`
    // exercises the real spawn + begin_ask path through the installed binary.
    fs::write(
        fixture.data.join("sandbox.json"),
        r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#,
    )
    .unwrap();
    fs::create_dir_all(fixture.data.join("runtimes")).unwrap();
    let binary = fixture.data.join("fake-runtime");
    wefton_testkit::exec_fixture::write_executable(
        &binary,
        b"#!/bin/sh\nprintf '%s' '{\"models\":[{\"slug\":\"muse-spark-1.3\",\"display_name\":\"Muse Spark 1.3\"}]}'\n",
        0o755,
    )
    .unwrap();
    fs::write(
        fixture.data.join("runtimes/registry.json"),
        format!(
            r#"{{"version":1,"runtimes":[{{"id":"meta.muse","state":"READY","path":"{}","spec":{{"model":{{"discover":{{"command":["ignored"],"parser":"slug-json-models"}}}}}}}}]}}"#,
            binary.display()
        ),
    )
    .unwrap();
    let maint = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args([
            "maintenance",
            "--only",
            "models",
            "--actor",
            HUMAN,
            "--data-dir",
        ])
        .arg(&fixture.data)
        .env_remove("META_API_KEY")
        .output()
        .unwrap();
    assert!(
        maint.status.success(),
        "maintenance models failed: {}",
        transcript(&maint)
    );
    let leader_id = "agent_r3_leader000000000000000000001";
    insert(
        &fixture.project,
        "agents",
        leader_id,
        json!({
            "projectId": PROJECT,
            "role": "leader",
            "status": "IDLE",
            "name": "lead",
            "runtimePluginId": "meta.muse",
            "modelSelection": {"model": "explicit", "effort": "cell"},
            "permissions": [],
            "refs": [],
            "createdAt": "2025-01-01T00:00:00.000Z"
        }),
    );

    // 1. Spawning a bound integrator must succeed and queue a READ-ONLY run (write=false).
    let spawn = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args([
            "agent",
            "spawn",
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
            "--name",
            "integrator-1",
            "--role",
            "integrator",
            "--runtime",
            "meta.muse",
            "--model",
            "muse-spark-1.3",
            "--task-title",
            "Integrate reviewed batch",
            // A title alone queues no turn.
            "--task-text",
            "Integrate the reviewed batch",
            "--data-dir",
        ])
        .arg(&fixture.data)
        .env_remove("META_API_KEY")
        .output()
        .unwrap();
    assert!(
        spawn.status.success(),
        "integrator spawn failed: {}",
        transcript(&spawn)
    );
    let spawned = parse_json(&spawn);
    let int_id = spawned["agentId"].as_str().unwrap().to_string();
    let run_id = spawned["runId"].as_str().unwrap().to_string();
    let run_rec = fixture
        .project
        .list("runs", &|r| {
            r.fields.get("runId") == Some(&JsonValue::String(run_id.clone()))
        })
        .unwrap();
    assert_eq!(run_rec.len(), 1, "expected queued run for integrator");
    assert_eq!(
        run_rec[0].fields.get("write"),
        Some(&JsonValue::Bool(false)),
        "integrator spawn must queue a read-only turn (write=false), got: {:?}",
        run_rec[0].fields.get("write")
    );

    #[cfg(feature = "test-runtime")]
    {
        fixture.make_passed_task(
            TASK_CLEAN,
            "agent_00000000000000000000000000000001",
            "worker",
            &[("ok", "ok".into())],
        );
        let (id, _lease) = wefton_sessions::session_command::issue_assignment(
            &fixture.project,
            PROJECT,
            &int_id,
            "turn-7",
            5,
        )
        .unwrap();
        let out=fixture.op_as(&format!("agent:{int_id}"),&[("WEFTON_AGENT_ID",&int_id)],&json!({"v":1,"op":"plan","key":"granted","expectMain":fixture.base,"assignmentId":id,"generation":5,"turnId":"turn-7"}));
        assert!(out.status.success(), "{}", transcript(&out));
    }
    // 2. Trying to run the integrator with `--write` must be refused with
    //    `agent_role_write_unconfirmed`.
    let write_run = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args([
            "session",
            "run",
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
            "--once",
            "--write",
            "--agent",
            &int_id,
            "--data-dir",
        ])
        .arg(&fixture.data)
        .env_remove("META_API_KEY")
        .output()
        .unwrap();
    assert!(
        !write_run.status.success(),
        "integrator --write must be refused: {}",
        transcript(&write_run)
    );
    assert!(
        transcript(&write_run).contains("agent_role_write_unconfirmed"),
        "expected agent_role_write_unconfirmed, got: {}",
        transcript(&write_run)
    );

    // 3. Bound integrator can run status through the JSON bridge, cannot set priority,
    //    and an actor mismatch or cross-project integrator is refused.
    let int_actor = format!("agent:{int_id}");
    let env = [
        ("WEFTON_AGENT_ID", int_id.as_str()),
        ("WEFTON_AGENT", int_id.as_str()),
        ("WEFTON_PRINCIPAL", int_actor.as_str()),
    ];
    let st = fixture.op_as(&int_actor, &env, &json!({"v": 1, "op": "status"}));
    assert!(
        st.status.success(),
        "bound integrator status failed: {}",
        transcript(&st)
    );
    assert_eq!(parse_json(&st)["reason"], "queue_status");

    // Actor mismatch (bound env names integrator, CLI actor spoofs human) refused.
    let spoof = fixture.op_as(HUMAN, &env, &json!({"v": 1, "op": "status"}));
    assert!(!spoof.status.success());
    // An agent claiming a person's name is refused before the command.
    assert!(transcript(&spoof).contains("identity_actor_forbidden"));

    // Cross-project integrator refused even when bound env matches its own id.
    let other_path = fixture.data.join("projects").join(OTHER_PROJECT);
    fs::create_dir_all(other_path.join("locks")).unwrap();
    let other_store = store(&other_path);
    insert(
        &store(&fixture.data),
        "projects",
        OTHER_PROJECT,
        json!({
            "name": "Other project",
            "repo": fixture.repo.to_string_lossy(),
            "openedBy": HUMAN,
            "createdAt": "2025-01-01T00:00:00.000Z"
        }),
    );
    let foreign_id = "agent_r3_foreign00000000000000000001";
    insert(
        &other_store,
        "agents",
        foreign_id,
        json!({
            "projectId": OTHER_PROJECT,
            "role": "integrator",
            "status": "IDLE",
            "name": "foreign-int",
            "runtimePluginId": "meta.muse",
            "modelSelection": {"model": "explicit", "effort": "cell"},
            "permissions": [],
            "refs": [],
            "createdAt": "2025-01-01T00:00:00.000Z"
        }),
    );
    let foreign_actor = format!("agent:{foreign_id}");
    let foreign_env = [
        ("WEFTON_AGENT_ID", foreign_id),
        ("WEFTON_AGENT", foreign_id),
        ("WEFTON_PRINCIPAL", foreign_actor.as_str()),
    ];
    let cross = fixture.op_as(
        &foreign_actor,
        &foreign_env,
        &json!({"v": 1, "op": "status"}),
    );
    assert!(
        !cross.status.success(),
        "cross-project integrator must be refused: {}",
        transcript(&cross)
    );
    assert!(transcript(&cross).contains("integrate_actor_forbidden"));

    // 4. Channel wire validation allows `review integrate --json` and refuses `review promote`.
    assert!(wefton::worker_cli_wire::valid_integrator_request(&[
        "review".into(),
        "integrate".into(),
        "--project".into(),
        PROJECT.into(),
        "--json".into(),
    ]));
    assert!(!wefton::worker_cli_wire::valid_integrator_request(&[
        "review".into(),
        "promote".into(),
        "--project".into(),
        PROJECT.into(),
        "--batch".into(),
        "batch_1".into(),
    ]));

    // 5. Host-bound broker dispatch (through the verified channel) runs
    //    `review integrate --json` as the bound integrator and refuses
    //    spoofed `--project`.
    let invoke_broker = |args: &[&str], stdin_json: &str| -> Output {
        let frame = serde_json::to_vec(&json!({
            "args": args,
            "stdin": stdin_json,
        }))
        .unwrap();
        crate::role_boundary_acceptance::ChannelBroker::ask_or_refuse(
            &fixture.data,
            PROJECT,
            &int_id,
            "integrator",
            &frame,
            true,
        )
    };
    let broker_ok = invoke_broker(
        &["review", "integrate", "--project", PROJECT, "--json"],
        r#"{"v":1,"op":"status"}"#,
    );
    assert!(
        broker_ok.status.success(),
        "host-bound broker status failed: {}",
        transcript(&broker_ok)
    );
    assert_eq!(parse_json(&broker_ok)["reason"], "queue_status");

    let idle = invoke_broker(
        &["review", "integrate", "--project", PROJECT, "--json"],
        r#"{"v":1,"op":"plan","key":"idle"}"#,
    );
    assert!(
        !idle.status.success() && transcript(&idle).contains("integrate_assignment_required"),
        "{}",
        transcript(&idle)
    );
    let broker_spoof = invoke_broker(
        &["review", "integrate", "--project", OTHER_PROJECT, "--json"],
        r#"{"v":1,"op":"status"}"#,
    );
    assert!(
        !broker_spoof.status.success(),
        "spoofed project via broker must fail: {}",
        transcript(&broker_spoof)
    );
}

#[test]
fn real_iso_grant_cannot_prioritize_or_promote_ready_batch() {
    for skipped in [false, true] {
        integrator_prepares_but_cannot_publish(skipped);
    }
}

fn integrator_prepares_but_cannot_publish(skipped: bool) {
    let fixture = round4::fixture("exit 0\n");
    if skipped {
        round4::round5::seed_skipped_report(&fixture, "T0", "T0");
    } else {
        fixture.make_passed_task(
            TASK_CLEAN,
            "agent_00000000000000000000000000000001",
            "worker",
            &[("ok", "ok".into())],
        );
    }
    let int_id = "agent_00000000000000000000000000000099";
    insert(
        &fixture.project,
        "agents",
        int_id,
        json!({"projectId":PROJECT,"role":"integrator","name":"integrator","status":"BUSY","runtimePluginId":"meta.muse","effort":"high","modelSelection":{"model":"explicit","effort":"explicit"},"permissions":[],"refs":[],"createdAt":"2025-01-01T00:00:00.000Z"}),
    );
    let int_actor = format!("agent:{int_id}");
    let (id, _lease) = wefton_sessions::session_command::issue_assignment(
        &fixture.project,
        PROJECT,
        int_id,
        "turn-7",
        5,
    )
    .unwrap();
    let granted = |mut req: Value| {
        req["assignmentId"] = json!(id);
        req["generation"] = json!(5);
        req["turnId"] = json!("turn-7");
        fixture.op_as(&int_actor, &[("WEFTON_AGENT_ID", int_id)], &req)
    };
    let planned = granted(json!({"v":1,"op":"plan","key":"live","expectMain":fixture.base}));
    assert!(planned.status.success(), "{}", transcript(&planned));
    assert_eq!(parse_json(&planned)["members"][0], TASK_CLEAN);
    let prio = granted(
        json!({"v":1,"op":"priority","task":TASK_CLEAN,"version":0,"priority":true,"key":"k1"}),
    );
    assert!(!prio.status.success());
    assert!(
        transcript(&prio).contains("integrate_actor_forbidden"),
        "{}",
        transcript(&prio)
    );
    let ready = round4::run(&fixture, &parse_json(&planned), "gate");
    assert!(ready.status.success(), "{}", transcript(&ready));
    let ready = parse_json(&ready);
    fixture.git_repo(&["checkout", "--detach", "HEAD"]);
    let promote = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args([
            "review",
            "promote",
            "--project",
            PROJECT,
            "--actor",
            &int_actor,
            "--batch",
            ready["batch"].as_str().unwrap(),
            "--version",
            &ready["version"].to_string(),
            "--expect-main",
            &fixture.base,
            "--expect-tip",
            ready["tip"].as_str().unwrap(),
            "--data-dir",
        ])
        .arg(&fixture.data)
        .env("WEFTON_AGENT_ID", int_id)
        .env("WEFTON_AGENT", int_id)
        .env("WEFTON_PRINCIPAL", &int_actor)
        .env_remove("META_API_KEY")
        .output()
        .unwrap();
    assert!(
        !promote.status.success(),
        "bound integrator must never be able to promote: {}",
        transcript(&promote)
    );
    assert!(
        transcript(&promote).contains("promote_actor_forbidden"),
        "{}",
        transcript(&promote)
    );
    assert_eq!(fixture.git_repo(&["rev-parse", "main"]), fixture.base);
}

#[test]
fn agy_reviewer_seat_follows_platform_policy() {
    let f = Fixture::new(json!({"sandbox":{"network":"full"}}));
    f.init_sandbox();
    fs::create_dir_all(f.data.join("runtimes")).unwrap();
    let binary = f.data.join("fake-agy");
    wefton_testkit::exec_fixture::write_executable(&binary, b"#!/bin/sh\nexit 0\n", 0o755).unwrap();
    let registry: Value =
        serde_json::from_str(include_str!("../../../../assets/runtimes/registry.json")).unwrap();
    let agy = registry["runtimes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["metadata"]["id"] == "google.agy")
        .unwrap();
    fs::write(f.data.join("runtimes/registry.json"),json!({"version":1,"runtimes":[{"id":"google.agy","state":"READY","path":binary,"spec":agy["spec"]}]}).to_string()).unwrap();
    let sync = wefton_testkit::command_from(test_binary())
        .args([
            "maintenance",
            "--only",
            "models",
            "--actor",
            HUMAN,
            "--data-dir",
        ])
        .arg(&f.data)
        .env_remove("META_API_KEY")
        .output()
        .unwrap();
    assert!(sync.status.success(), "{}", transcript(&sync));
    let leader = "agent_00000000000000000000000000000004";
    insert(
        &f.project,
        "agents",
        leader,
        json!({"projectId":PROJECT,"role":"leader","status":"IDLE","name":"lead","runtimePluginId":"openai.codex","modelSelection":{"model":"explicit","effort":"cell"},"permissions":[],"refs":[],"createdAt":"2025-01-01T00:00:00.000Z"}),
    );
    let spawn = wefton_testkit::command_from(test_binary())
        .args([
            "agent",
            "spawn",
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
            "--from",
            leader,
            "--name",
            "agy-review",
            "--role",
            "reviewer",
            "--runtime",
            "google.agy",
            "--data-dir",
        ])
        .arg(&f.data)
        .env_remove("META_API_KEY")
        .output()
        .unwrap();
    // On Linux, google.agy serves reviewer in write mode inside a disposable
    // review copy (the onevendor2). On other platforms it stays refused.
    #[cfg(target_os = "linux")]
    {
        assert!(spawn.status.success(), "{}", transcript(&spawn));
        assert_eq!(f.project.list("agents", &|_| true).unwrap().len(), 2);
        assert!(f.project.list("runs", &|_| true).unwrap().is_empty());
    }
    #[cfg(not(target_os = "linux"))]
    {
        assert!(!spawn.status.success(), "{}", transcript(&spawn));
        assert!(
            transcript(&spawn).contains("role file does not allow"),
            "{}",
            transcript(&spawn)
        );
        assert_eq!(f.project.list("agents", &|_| true).unwrap().len(), 1);
        assert!(f.project.list("runs", &|_| true).unwrap().is_empty());
    }
}
