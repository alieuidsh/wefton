use super::*;
#[test]
fn worker_check_same_manifest_before_report() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let data = root.join("data");
    let repo = root.join("repo");
    let wt = root.join("wt-worker");
    let wt_session = root.join("wt-worker-session");
    fs::create_dir_all(data.join("locks")).unwrap();
    fs::create_dir_all(data.join("logs/verify")).unwrap();
    fs::create_dir_all(data.join("tmp")).unwrap();
    fs::create_dir_all(data.join("projects").join(PROJECT).join("locks")).unwrap();
    fs::create_dir_all(data.join("projects").join(OTHER_PROJECT).join("locks")).unwrap();

    setup_git_repo(&repo);
    fs::write(repo.join("lint.sh"), "#!/bin/sh\necho 'lint ok'\nexit 0\n").unwrap();
    fs::write(
        repo.join("test.sh"),
        "#!/bin/sh\necho 'test result: ok. ✓2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out'\nexit 3\n",
    )
    .unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "initial"]);

    let branch = format!("wefton/{}/worker", &PROJECT[..16]);
    clone_worker_copy(&repo, &wt, &branch);

    let root_store = open_store(&data);
    let policy = json!({
        "required_checks": ["lint", "test"],
        "sandbox_checks": {
            "lint": { "argv": ["sh", "lint.sh"] },
            "test": { "argv": ["sh", "test.sh"] }
        }
    });
    insert_json(
        &root_store,
        "projects",
        PROJECT,
        json!({
            "name": "wf-check-p1",
            "repo": repo,
            "baseBranch": "main",
            "openedBy": "human:operator",
            "policy": policy,
            "createdAt": "2026-01-01T00:00:00.000Z"
        }),
    );

    insert_json(
        &root_store,
        "effect-authorization",
        "current",
        json!({
            "authorizationRevision": 1,
            "roleGrants": {}
        }),
    );
    insert_json(
        &root_store,
        "model-policy",
        "policy",
        json!({
            "catalog": [{
                "model": "gpt-5.4",
                "cli": "openai.codex",
                "cliId": "gpt-5.4",
                "efforts": ["low"]
            }]
        }),
    );
    insert_json(
        &root_store,
        "projects",
        OTHER_PROJECT,
        json!({
            "name": "other",
            "repo": repo,
            "createdAt": "2026-01-01T00:00:00.000Z"
        }),
    );

    let pstore = open_store(&data.join("projects").join(PROJECT));
    insert_json(
        &pstore,
        "leader-record",
        PROJECT,
        json!({ "leaderId": LEADER }),
    );
    insert_json(
        &pstore,
        "agents",
        LEADER,
        json!({
            "projectId": PROJECT, "name": "leader", "role": "leader",
            "runtimePluginId": "openai.codex", "status": "IDLE",
            "createdAt": "2026-01-01T00:00:00.000Z",
            "modelSelection": { "model": "route", "effort": "route" }
        }),
    );
    insert_json(
        &pstore,
        "agents",
        WORKER,
        json!({
            "projectId": PROJECT, "name": "worker", "role": "worker",
            "runtimePluginId": "openai.codex", "status": "IDLE",
            "createdAt": "2026-01-01T00:00:00.000Z",
            "modelSelection": { "model": "route", "effort": "route" },
            "worktree": wt
        }),
    );
    insert_json(
        &pstore,
        "agents",
        REVIEWER,
        json!({
            "projectId": PROJECT, "name": "reviewer", "role": "reviewer",
            "runtimePluginId": "anthropic.claude", "status": "IDLE",
            "createdAt": "2026-01-01T00:00:00.000Z",
            "modelSelection": { "model": "route", "effort": "route" }
        }),
    );
    insert_json(
        &pstore,
        "agents",
        WORKER_SESSION,
        json!({
            "projectId": PROJECT, "name": "worker-session", "role": "worker",
            "runtimePluginId": "openai.codex", "status": "IDLE",
            "createdAt": "2026-01-01T00:00:00.000Z",
            "modelSelection": { "model": "route", "effort": "route" },
            "worktree": wt_session
        }),
    );
    insert_json(
        &pstore,
        "tasks",
        "t-cli",
        json!({
            "projectId": PROJECT,
            "state": "ASSIGNED",
            "assignee": WORKER,
            "description": "WF-CHECK test task",
            "assignedBase":git(&wt,&["rev-parse","HEAD"]),"base":"ignored",
            "tier": "T2"
        }),
    );
    insert_json(
        &pstore,
        "tasks",
        "t-session",
        json!({
            "projectId": PROJECT,
            "state": "ASSIGNED",
            "assignee": WORKER_SESSION,
            "description": "WF-CHECK scripted session task",
            "tier": "T2"
        }),
    );

    let worker_prompt = wefton_session_rules::role_prompts::prompt("worker").unwrap();
    assert!(
        worker_prompt.contains("wefton task precheck <task-id>"),
        "worker.md must instruct workers to run task precheck"
    );

    let backend = Arc::new(RecordingCmdBackend::new());
    let factory = env_factory(backend.clone());
    let bad_tip = git(&wt, &["rev-parse", "HEAD"]);

    let human_err = run_task_cli(
        &data,
        &factory,
        &[
            "task",
            "precheck",
            "t-cli",
            "--project",
            PROJECT,
            "--actor",
            "human:alice",
        ],
        None,
    )
    .expect_err("humans cannot self-check");
    assert_eq!(human_err.code, ErrorCode::Forbidden);

    let cross_err = run_task_cli(
        &data,
        &factory,
        &[
            "task",
            "precheck",
            "t-cli",
            "--project",
            OTHER_PROJECT,
            "--actor",
            WORKER_ACTOR,
        ],
        None,
    )
    .expect_err("cross-project precheck must fail");
    assert_eq!(cross_err.code, ErrorCode::Forbidden);
    assert_eq!(
        cross_err.details.get("reason"),
        Some(&JsonValue::String("cross_project_task_rejected".into()))
    );

    let unknown_err = run_task_cli(
        &data,
        &factory,
        &[
            "task",
            "precheck",
            "--project",
            PROJECT,
            "--actor",
            WORKER_ACTOR,
            "--json",
        ],
        Some(br#"{"v":1,"task":"t-cli","extra":true}"#),
    )
    .expect_err("unknown JSON field rejected");
    assert_eq!(
        unknown_err.details.get("reason"),
        Some(&JsonValue::String("unknown_json_field".into()))
    );

    let ver_err = run_task_cli(
        &data,
        &factory,
        &[
            "task",
            "precheck",
            "--project",
            PROJECT,
            "--actor",
            WORKER_ACTOR,
            "--json",
        ],
        Some(
            json!({"v":1,"task":"t-cli","tip":bad_tip,"version":99,"key":"k-badver"})
                .to_string()
                .as_bytes(),
        ),
    )
    .expect_err("wrong version must conflict");
    assert_eq!(ver_err.code, ErrorCode::Conflict);

    let ver_now = pstore.get("tasks", "t-cli").unwrap().unwrap().version;
    let payload_fail = json!({"v":1,"task":"t-cli","tip":bad_tip,"version":ver_now,"key":"k-fail"});
    let (code, out_fail) = run_task_cli(
        &data,
        &factory,
        &[
            "task",
            "precheck",
            "--project",
            PROJECT,
            "--actor",
            WORKER_ACTOR,
            "--json",
        ],
        Some(payload_fail.to_string().as_bytes()),
    )
    .expect("failing check still prints structured JSON and returns RuntimeFailure");
    assert_eq!(code, wefton_cli::cli_output::ExitCode::RuntimeFailure);
    let parsed_fail: Value = serde_json::from_str(out_fail.trim()).unwrap();
    assert_eq!(parsed_fail["status"], "failed");
    assert_eq!(parsed_fail["reason"], "precheck_failed");
    assert_eq!(parsed_fail["failingStep"], "test");
    assert!(parsed_fail["counts"]["passed"].as_u64() >= Some(1));

    // A red precheck only tells the worker: the task is where it was.
    assert_eq!(
        pstore
            .get("tasks", "t-cli")
            .unwrap()
            .unwrap()
            .fields
            .get("state"),
        Some(&JsonValue::String("ASSIGNED".into()))
    );

    fs::write(
        wt.join("test.sh"),
        "#!/bin/sh\necho 'test result: ok. ✓2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out'\nexit 0\n",
    )
    .unwrap();
    git(&wt, &["add", "test.sh"]);
    git(&wt, &["commit", "-q", "-m", "fix test"]);
    let tip1 = git(&wt, &["rev-parse", "HEAD"]);
    let ver1 = pstore.get("tasks", "t-cli").unwrap().unwrap().version;
    let pass_payload = json!({"v":1,"task":"t-cli","tip":tip1,"version":ver1,"key":"k-pass-1"});

    let before_calls = backend.calls.lock().unwrap().len();
    let (code, out_pass) = run_task_cli(
        &data,
        &factory,
        &[
            "task",
            "precheck",
            "--project",
            PROJECT,
            "--actor",
            WORKER_ACTOR,
            "--json",
        ],
        Some(pass_payload.to_string().as_bytes()),
    )
    .unwrap();
    assert_eq!(code, wefton_cli::cli_output::ExitCode::Success);
    let j1: Value = serde_json::from_str(out_pass.trim()).unwrap();
    let receipt = pstore
        .get("check-receipts", j1["receiptId"].as_str().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(
        receipt.fields.get("base"),
        Some(&JsonValue::String(bad_tip.clone()))
    );
    assert_eq!(j1["ok"], true);
    assert_eq!(j1["status"], "passed");
    assert_eq!(j1["replayed"], false);
    assert_eq!(j1["invocationCount"], 2);
    assert_eq!(backend.calls.lock().unwrap().len(), before_calls + 2);

    let (code_rep, out_rep) = run_task_cli(
        &data,
        &factory,
        &[
            "task",
            "precheck",
            "--project",
            PROJECT,
            "--actor",
            WORKER_ACTOR,
            "--json",
        ],
        Some(pass_payload.to_string().as_bytes()),
    )
    .unwrap();
    assert_eq!(code_rep, wefton_cli::cli_output::ExitCode::Success);
    let j_rep: Value = serde_json::from_str(out_rep.trim()).unwrap();
    assert_eq!(j_rep["replayed"], true);
    assert_eq!(j_rep["receiptId"], j1["receiptId"]);
    assert_eq!(
        backend.calls.lock().unwrap().len(),
        before_calls + 2,
        "idempotent replay must not re-run checks"
    );

    let conflict_payload =
        json!({"v":1,"task":"t-cli","tip":bad_tip,"version":ver1,"key":"k-pass-1"});
    let conflict_err = run_task_cli(
        &data,
        &factory,
        &[
            "task",
            "precheck",
            "--project",
            PROJECT,
            "--actor",
            WORKER_ACTOR,
            "--json",
        ],
        Some(conflict_payload.to_string().as_bytes()),
    )
    .expect_err("reused key with different payload must conflict");
    assert_eq!(conflict_err.code, ErrorCode::Conflict);
    assert_eq!(
        conflict_err.details.get("reason"),
        Some(&JsonValue::String("idempotency_conflict".into()))
    );

    pstore
        .update("tasks", "t-cli", None, &mut |r| {
            r.fields.remove("assignedBase");
            Ok(None)
        })
        .unwrap();
    let cleared = run_task_cli(
        &data,
        &factory,
        &[
            "task",
            "precheck",
            "--project",
            PROJECT,
            "--actor",
            WORKER_ACTOR,
            "--json",
        ],
        Some(pass_payload.to_string().as_bytes()),
    )
    .expect_err("a cleared pin invalidates replay");
    assert_eq!(cleared.code, ErrorCode::Conflict);
    pstore
        .update("tasks", "t-cli", None, &mut |r| {
            r.fields
                .insert("assignedBase".into(), JsonValue::String(bad_tip.clone()));
            Ok(None)
        })
        .unwrap();
    let prod_proj = root_store.get("projects", PROJECT).unwrap().unwrap();
    root_store
        .update("projects", PROJECT, Some(prod_proj.version), &mut |rec| {
            rec.fields.insert(
                "policy".into(),
                wefton_storage::st_state_files::parse_json_text(
                    &json!({
                        "required_checks": ["lint", "test"],
                        "check_filters": ["only-ci"],
                        "sandbox_checks": {
                            "lint": { "argv": ["sh", "lint.sh"] },
                            "test": { "argv": ["sh", "test.sh"] }
                        }
                    })
                    .to_string(),
                )
                .unwrap(),
            );
            Ok(Some(rec.clone()))
        })
        .unwrap();

    fs::write(wt.join("note.txt"), "clean\n").unwrap();
    git(&wt, &["add", "note.txt"]);
    git(&wt, &["commit", "-q", "-m", "clean tip2"]);
    let tip2 = git(&wt, &["rev-parse", "HEAD"]);
    clone_worker_copy(
        &wt,
        &wt_session,
        &format!("wefton/{}/worker-session", &PROJECT[..16]),
    );
    git(
        &wt_session,
        &["remote", "set-url", "origin", repo.to_str().unwrap()],
    );
    backend.calls.lock().unwrap().clear();

    let (code2, out2) = run_task_cli(
        &data,
        &factory,
        &[
            "task",
            "precheck",
            "t-cli",
            "--project",
            PROJECT,
            "--actor",
            WORKER_ACTOR,
            "--tip",
            &tip2,
        ],
        None,
    )
    .unwrap();
    assert_eq!(code2, wefton_cli::cli_output::ExitCode::Success);
    let pre2: Value = serde_json::from_str(out2.trim()).unwrap();
    assert_eq!(backend.count("sh", "lint.sh"), 1);
    assert_eq!(backend.count("sh", "test.sh"), 1);

    let (rep_code, rep_out) = run_task_cli(
        &data,
        &factory,
        &[
            "task",
            "report",
            "t-cli",
            "--summary",
            &format!("done tip={tip2}"),
            "--actor",
            WORKER_ACTOR,
        ],
        None,
    )
    .unwrap();
    assert_eq!(rep_code, wefton_cli::cli_output::ExitCode::Success);
    assert_eq!(backend.count("sh", "lint.sh"), 2);
    assert_eq!(backend.count("sh", "test.sh"), 2);

    let rep_json: Value = serde_json::from_str(rep_out.trim()).unwrap();
    assert_eq!(rep_json["state"], "REPORTED");
    assert_eq!(rep_json["runnerEvidence"]["checkedCommit"], tip2);
    assert_eq!(rep_json["runnerEvidence"]["precheckVerified"], true);
    assert_eq!(
        rep_json["runnerEvidence"]["manifestDigest"],
        pre2["manifestDigest"]
    );
    assert_eq!(
        rep_json["runnerEvidence"]["profileDigest"],
        pre2["profileDigest"]
    );
    assert_eq!(
        rep_json["runnerEvidence"]["steps"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    use wefton_feature_ports::messages::MessageService as _;
    let scripted_reply = Arc::new(Mutex::new(format!(
        "Implemented.\nTASK_REPORT t-session: COMPLETE tip={tip2}\n  CHECK lint: exit 0\n  CHECK test: exit 0"
    )));
    type ReplySlot = Option<(Arc<Mutex<String>>, Arc<Mutex<Vec<String>>>)>;
    static REPLY_SLOT: Mutex<ReplySlot> = Mutex::new(None);
    let transport_calls = Arc::new(Mutex::new(Vec::new()));
    *REPLY_SLOT.lock().unwrap() = Some((scripted_reply, transport_calls.clone()));
    fn make_transports(_: &GlobalContext) -> wefton::HarnessTransports {
        let (reply, calls) = REPLY_SLOT.lock().unwrap().clone().unwrap();
        vec![Arc::new(ScriptedReplyTransport { reply, calls })]
    }
    let factories = wefton::n01_service_factories_with_check_override(
        Some(make_transports),
        backend.clone(),
        supported_probe("wf-check-img-v1"),
    );
    let set = wefton_cli::compose::compose(
        &factories,
        &global_ctx(&data, Some("human:operator"), Some(PROJECT)),
        None,
    )
    .unwrap_or_else(|failure| panic!("compose service set: {}", failure.cause.message));
    wefton::n01_commands::imp::ensure_bootstrap_directories(&set, None).unwrap();
    let manifest = wefton_plugin_rules::manifest::parse_manifest_text(
        r#"{"apiVersion":"agentmesh.dev/v1alpha1","kind":"AgentRuntimePlugin","metadata":{"id":"openai.codex"},"spec":{"transport":{"driver":"native-rpc"}}}"#,
        wefton_plugin_rules::manifest::ManifestFormat::Json,
    )
    .expect("manifest parses");
    wefton_plugins::registry::n01_runtime_ready::mark_ready(
        set.state_inputs().unwrap().state.filesystem(),
        &wefton_plugins::registry::n01_runtime_ready::ReadyRuntime {
            id: "openai.codex",
            plugin_version: "0.163.0",
            binary_path: "/opt/codex/bin/codex",
            digest: "abc123",
            manifest: &manifest,
            actor: "human:operator",
            tested_at: std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000),
            data_dir_identity: "",
            schema_hash: None,
            source_path: None,
            outside_sandbox: true,
        },
    )
    .expect("mark_ready");
    let handles: Arc<ServiceHandles> = set.handles();

    handles
        .send(&wefton_contracts::proto_envelope::EnvelopeInput {
            project_id: PROJECT.into(),
            from: LEADER.into(),
            to: WORKER_SESSION.into(),
            message_type: wefton_contracts::proto_vocab::MessageType::Info,
            body: BTreeMap::from([(
                "text".into(),
                JsonValue::String("implement t-session".into()),
            )]),
            idempotency_key: "wf-session-forged-1".into(),
            task_id: Some("t-session".into()),
            thread_id: None,
            correlation_id: None,
            priority: None,
            response_required: None,
            message_id: None,
            context_policy: None,
        })
        .expect("send forged turn request");
    let outcome1 = handles
        .run_host(&SessionHostRequest {
            agent: WORKER_SESSION.into(),
            project: Some(PROJECT.into()),
            write: false,
            actor: Some("human:operator".into()),
            model: Some("gpt-5.4".into()),
            effort: Some("low".into()),
            poll_ms: Some(10),
            max_hops: Some(1),
            idle_exit_ms: Some(100),
            instructions: None,
            no_instructions: true,
            once: false,
            fresh: false,
            context: None,
            ignore_quota: true,
            operation_budget_ms: Some(5000),
            run_id: None,
            data_dir: None,
        })
        .expect("session run_host");
    let pstore_via_set = set
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    let blocked_session_task = pstore_via_set.get("tasks", "t-session").unwrap().unwrap();
    let audit_tail = set
        .state_inputs()
        .unwrap()
        .state
        .audit()
        .read_tail(20, &mut |_| {})
        .unwrap_or_default();
    // The report is taken without a precheck, but the lines a session writes
    // about its own checks prove nothing: no evidence until the host runs them.
    assert_eq!(
        blocked_session_task.fields.get("state"),
        Some(&JsonValue::String("REPORTED".into())),
        "outcome1={outcome1:?} transport_calls={:?} task={:?} audit={:?}",
        transport_calls.lock().unwrap(),
        blocked_session_task.fields,
        audit_tail
    );
    assert!(
        !matches!(
            blocked_session_task.fields.get("runnerEvidence"),
            Some(JsonValue::Object(evidence))
                if evidence.get("outcome") == Some(&JsonValue::String("passed".into()))
        ),
        "{:?}",
        blocked_session_task.fields
    );
    // The precheck-first order, which stays open to a worker, from the start.
    pstore_via_set
        .update("tasks", "t-session", None, &mut |row| {
            row.fields
                .insert("state".into(), JsonValue::String("ASSIGNED".into()));
            Ok(Some(row.clone()))
        })
        .unwrap();

    backend.calls.lock().unwrap().clear();
    let (code_s, _) = run_task_cli_as(
        &data,
        &factory,
        WORKER_SESSION_ACTOR,
        &[
            "task",
            "precheck",
            "t-session",
            "--project",
            PROJECT,
            "--actor",
            WORKER_SESSION_ACTOR,
            "--tip",
            &tip2,
        ],
        None,
    )
    .unwrap();
    assert_eq!(code_s, wefton_cli::cli_output::ExitCode::Success);
    handles
        .send(&wefton_contracts::proto_envelope::EnvelopeInput {
            project_id: PROJECT.into(),
            from: LEADER.into(),
            to: WORKER_SESSION.into(),
            message_type: wefton_contracts::proto_vocab::MessageType::Info,
            body: BTreeMap::from([(
                "text".into(),
                JsonValue::String("retry t-session after precheck".into()),
            )]),
            idempotency_key: "wf-session-valid-2".into(),
            task_id: Some("t-session".into()),
            thread_id: None,
            correlation_id: None,
            priority: None,
            response_required: None,
            message_id: None,
            context_policy: None,
        })
        .expect("send valid turn request");
    let _ = handles
        .run_host(&SessionHostRequest {
            agent: WORKER_SESSION.into(),
            project: Some(PROJECT.into()),
            write: false,
            actor: Some("human:operator".into()),
            model: Some("gpt-5.4".into()),
            effort: Some("low".into()),
            poll_ms: Some(10),
            max_hops: Some(4),
            idle_exit_ms: Some(100),
            instructions: None,
            no_instructions: true,
            once: false,
            fresh: false,
            context: None,
            ignore_quota: true,
            operation_budget_ms: Some(5000),
            run_id: None,
            data_dir: None,
        })
        .expect("session run_host after precheck");

    let session_task = pstore_via_set.get("tasks", "t-session").unwrap().unwrap();
    let msgs: Vec<_> = pstore_via_set
        .list("messages", &|r| {
            r.fields.get("task_id") == Some(&JsonValue::String("t-session".into()))
        })
        .unwrap()
        .into_iter()
        .map(|r| (r.id, r.fields))
        .collect();
    assert_eq!(
        session_task.fields.get("state"),
        Some(&JsonValue::String("REPORTED".into())),
        "task fields={:?} msgs={:?} backend_calls={:?}",
        session_task.fields,
        msgs,
        backend.calls.lock().unwrap()
    );
    assert_eq!(backend.count("sh", "lint.sh"), 2);
    assert_eq!(backend.count("sh", "test.sh"), 2);
    round4::restack_report(&wt, &data, &factory, &pstore);
    round4::restack_report_with_a_merge(&wt, &data, &factory, &pstore);
    round4::precheck_races(&data, &wt, &pstore);
}
