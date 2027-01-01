use super::*;

#[test]
fn held_reviewer_plan_names_how_to_continue() {
    let (_root, context) = project("held-reviewer-guidance");
    codex_only_registry(&context);
    set_diversity(&context, "require");
    let id = plan_id(&context, &["--file", "src/lib.rs"]);
    launch_worker(&context, &id);
    let error = launch_named(&context, &id, "reviewer", "reviewer")
        .expect_err("an empty reviewer route cannot launch");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("dispatch_route_unavailable".into()))
    );
    assert!(error.message.contains("make a new plan"), "{error:?}");
    assert!(error.message.contains("建立新計畫"), "{error:?}");
}

#[test]
fn cli_launch_dispatches_the_planned_slice_as_an_assigned_task() {
    let (_root, context) = project("launch");
    codex_only_registry(&context);
    // The reviewer leg routes, so the reviewer-before-worker refusal
    // below is about order, not the vendor question.
    set_diversity(&context, "off");
    let value = plan_json_output(
        &context,
        &[
            "--part",
            "dependent|dependent work|src/b.rs|base",
            "--part",
            "base|base work|src/a.rs|",
            "--part",
            "docs|docs work|README.md|",
            "--inflight-file",
            "src/a.rs",
        ],
    );
    let plan_id = value["plan_id"].as_str().unwrap().to_string();
    // Reviewer launch before any worker is refused.
    let error = run_dispatch(
        &context,
        &[
            "launch",
            "--project",
            TEST_PROJECT,
            "--actor",
            "human:test",
            "--plan",
            &plan_id,
            "--role",
            "reviewer",
        ],
    )
    .expect_err("reviewer launch needs a launched worker first");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("dispatch_worker_not_launched".into())),
        "{error:?}"
    );
    // Worker launch dispatches the runnable part (docs) as a task
    // assigned to the spawned worker; queued parts stay queued.
    let out = run_dispatch(
        &context,
        &[
            "launch",
            "--project",
            TEST_PROJECT,
            "--actor",
            "human:test",
            "--plan",
            &plan_id,
            "--role",
            "worker",
            "--json",
        ],
    )
    .expect("worker launch dispatches the runnable part");
    let launched: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(launched["status"], "launched");
    let task_id = launched["task_id"].as_str().unwrap_or_default().to_string();
    let agent_id = launched["worker_agent_id"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(!task_id.is_empty(), "{launched}");
    assert!(!agent_id.is_empty(), "{launched}");
    assert_eq!(
        launched["queued_parts"],
        serde_json::json!(["base", "dependent"])
    );
    // The plan records task and agent; the task itself names the
    // original brief and the assignment message names the slice.
    let shown = run_dispatch(&context, &["show", "--plan", &plan_id, "--json"]).unwrap();
    let shown: serde_json::Value = serde_json::from_str(&shown).unwrap();
    assert_eq!(shown["task_id"], task_id);
    assert_eq!(shown["worker_agent_id"], agent_id);
    crate::n01_commands::imp::with_services(&context, None, |set, _handles| {
        let (state, _execution) = crate::n01_commands::imp::inputs_of(set)?;
        let store = state.state.project_store(TEST_PROJECT)?;
        let task = store
            .get("tasks", &task_id)?
            .expect("dispatched task exists");
        let text = |key: &str| match task.fields.get(key) {
            Some(JsonValue::String(value)) => value.clone(),
            _ => String::new(),
        };
        assert_eq!(text("assignee"), agent_id);
        assert_eq!(text("tier"), "T2");
        assert_eq!(text("description"), shown["goal"].as_str().unwrap());
        let body = assignment_body(&context, &task_id);
        assert!(
            matches!(&body["routing"],JsonValue::String(routing) if routing.contains("Slice docs"))
        );
        assert!(
            matches!(text("state").as_str(), "ASSIGNED" | "IN_PROGRESS" | "READY"),
            "{}",
            text("state")
        );
        Ok(())
    })
    .unwrap();
    // Reviewer launch while the task is not REPORTED is refused.
    let error = run_dispatch(
        &context,
        &[
            "launch",
            "--project",
            TEST_PROJECT,
            "--actor",
            "human:test",
            "--plan",
            &plan_id,
            "--role",
            "reviewer",
        ],
    )
    .expect_err("reviewer launch needs a REPORTED task");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("dispatch_task_not_reported".into())),
        "{error:?}"
    );
}

#[test]
fn real_iso_dispatch_reviewer_launch_uses_yes_after_planning() {
    let (_root, ctx) = project("review-answered-yes");
    codex_only_registry(&ctx);
    let preview = plan_json_output(&ctx, &["--file", "src/lib.rs"]);
    let id = preview["plan_id"].as_str().unwrap();
    assert_eq!(preview["reviewer"]["model"], "");
    let reason = preview["reviewer"]["reason"].as_str().unwrap();
    for answer in ["prefer", "require"] {
        assert!(
            reason.contains(&format!("wefton settings set review.diversity {answer}")),
            "{reason}"
        );
    }
    let (task, _) = launch_worker(&ctx, id);
    set_task_field(&ctx, &task, "state", "REPORTED");
    answer_diversity(&ctx, "prefer");
    let before_launch = super::super::find_plan(&ctx, id).unwrap();
    let launched = launch_named(&ctx, id, "reviewer", "reader").unwrap();
    let run = &launched["review_runs"][0];
    assert_eq!(run["task_id"], task);
    let queued = rows(&ctx, "runs");
    assert!(queued.iter().any(|row| {
        row.fields.get("runId") == Some(&JsonValue::String(run["run_id"].as_str().unwrap().into()))
            && row.fields.get("agentId")
                == Some(&JsonValue::String(
                    launched["agent_id"].as_str().unwrap().into(),
                ))
    }));
    assert_eq!(show_plan(&ctx, id)["reviewer_same_vendor_fallback"], true);
    // Lose the final journal write after assigning and queuing the review.
    super::super::save_plan(&ctx, &before_launch).unwrap();
    let replay = launch_named(&ctx, id, "reviewer", "reader").unwrap();
    assert_eq!(replay["agent_id"], launched["agent_id"]);
    assert_eq!(replay["review_runs"], launched["review_runs"]);
    assert_eq!(rows(&ctx, "agents").len(), 3);
    assert_eq!(rows(&ctx, "runs").len(), queued.len());
}

#[test]
fn real_iso_dispatch_reviewer_launch_tells_no_once_after_planning() {
    for before in [None, Some("prefer")] {
        let (_root, ctx) = project("review-answered-no");
        codex_only_registry(&ctx);
        if let Some(answer) = before {
            answer_diversity(&ctx, answer);
        }
        let preview = plan_json_output(&ctx, &["--file", "src/lib.rs"]);
        let id = preview["plan_id"].as_str().unwrap();
        assert_eq!(preview["reviewer"]["model"] == "", before.is_none());
        let (task, _) = launch_worker(&ctx, id);
        set_task_field(&ctx, &task, "state", "REPORTED");
        answer_diversity(&ctx, "require");
        for attempt in 0..2 {
            let error = launch_named(&ctx, id, "reviewer", "reader").unwrap_err();
            assert!(error.message.contains("starts by itself"), "{error:?}");
            if attempt == 0 {
                assert!(
                    error.message.contains("until another vendor can review"),
                    "{error:?}"
                );
            }
        }
        let notices: Vec<_> = rows(&ctx, "messages")
            .into_iter()
            .filter(|row| row.id.starts_with(&format!("review-choice:{task}:")))
            .collect();
        assert_eq!(notices.len(), 1, "{notices:?}");
        let leader = rows(&ctx, "agents")
            .into_iter()
            .find(|row| row.fields.get("role") == Some(&JsonValue::String("leader".into())))
            .unwrap();
        assert_eq!(notices[0].fields["to"], JsonValue::String(leader.id));
        assert!(
            format!("{:?}", notices[0].fields["body"]).contains("until another vendor can review")
        );
        assert!(format!("{:?}", notices[0].fields["body"]).contains("starts by itself"));
        assert_eq!(rows(&ctx, "runs").len(), 1, "only the worker ran");
        assert_eq!(rows(&ctx, "agents").len(), 2, "no reviewer was spawned");
        assert_eq!(show_plan(&ctx, id)["status"], "launched");
    }
}

#[test]
fn real_iso_cli_end_to_end_reported_reviewer_launch_recorded_review_completes_plan() {
    let root = test_root("e2e");
    let repo = setup_repo(&root);
    let context = test_context(&root);
    seed_catalog_repo(&context, Some(&repo));
    elect_leader(&context);
    codex_only_registry(&context);
    // The vendor question is answered yes: this test is about the
    // launch mechanics, not the wait.
    set_diversity(&context, "off");
    let value = plan_json_output(&context, &["--file", "src/lib.rs"]);
    let plan_id = value["plan_id"].as_str().unwrap().to_string();
    let (task_id, _worker) = launch_worker(&context, &plan_id);
    // The worker reports: the task reaches REPORTED.
    set_task_field(&context, &task_id, "state", "REPORTED");
    // Reviewer launch through the real handler assigns the
    // planned reviewer on that task.
    let out = run_dispatch(
        &context,
        &[
            "launch",
            "--project",
            TEST_PROJECT,
            "--actor",
            "human:test",
            "--plan",
            &plan_id,
            "--role",
            "reviewer",
            "--json",
        ],
    )
    .expect("reviewer launch on a REPORTED task succeeds");
    let launched: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(launched["status"], "reviewing");
    let reviewer_agent_id = launched["reviewer_agent_id"].as_str().unwrap().to_string();
    assert!(!reviewer_agent_id.is_empty(), "{launched}");
    crate::n01_commands::imp::with_services(&context, None, |set, _handles| {
        let (state, _execution) = crate::n01_commands::imp::inputs_of(set)?;
        let store = state.state.project_store(TEST_PROJECT)?;
        let task = store.get("tasks", &task_id)?.expect("task exists");
        assert_eq!(
            super::super::json_text(&JsonValue::Object(task.fields.clone()), "reviewerAgentId")
                .as_deref(),
            Some(reviewer_agent_id.as_str())
        );
        Ok(())
    })
    .unwrap();
    // The assigned reviewer records its verdict through the real
    // review service; only then does the plan complete.
    crate::n01_commands::imp::with_services(&context, None, |_set, handles| {
        let review = super::super::review_of(handles)?;
        review.record_review(
            &task_id,
            &format!("agent:{reviewer_agent_id}"),
            &reviewer_agent_id,
            "PASS",
            Some("looks good"),
            None,
        )?;
        Ok(())
    })
    .unwrap();
    // Telemetry for the dispatched task is accepted.
    run_dispatch(
        &context,
        &[
            "record",
            "--goal-id",
            "g1",
            "--task-id",
            &task_id,
            "--attempt-id",
            "rev1",
            "--kind",
            "review",
            "--plan-id",
            &plan_id,
            "--runtime",
            "openai.codex",
            "--model",
            launched["model"].as_str().unwrap(),
            "--tier",
            value["tier"].as_str().unwrap(),
            "--wall-seconds",
            "10",
            "--verdict",
            "PASS",
        ],
    )
    .expect("record for the dispatched task succeeds");
    let shown = run_dispatch(&context, &["show", "--plan", &plan_id, "--json"]).unwrap();
    let shown: serde_json::Value = serde_json::from_str(&shown).unwrap();
    assert_eq!(shown["status"], "completed", "{shown}");
    assert_eq!(shown["verdict"], "PASS");
}

#[test]
fn real_iso_cli_reviewer_launch_refuses_a_substituted_reviewer() {
    let root = test_root("substitute");
    let repo = setup_repo(&root);
    let context = test_context(&root);
    seed_catalog_repo(&context, Some(&repo));
    elect_leader(&context);
    // The idle seat uses this installation's synthetic Copilot holder.
    let sign_in = wefton_execution_ports::person_login::wefton_login_primary_file(
        "github.copilot",
        &context.data_dir,
    )
    .unwrap();
    #[cfg(target_os = "linux")]
    wefton_isolation_backends::login_holder::ensure_private_dir(
        &context.data_dir,
        "github.copilot",
    )
    .unwrap();
    #[cfg(not(target_os = "linux"))]
    std::fs::create_dir_all(sign_in.parent().unwrap()).unwrap();
    std::fs::write(&sign_in, b"{}").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&sign_in, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    // An idle cross-vendor reviewer the review service would
    // prefer: assigning the planned same-vendor reviewer under a
    // prefer-diversity policy then substitutes it. Cross-vendor
    // review: the plan itself now prefers another vendor, so the
    // plan is made while only one vendor is ready with the vendor
    // question answered yes (a same-vendor fallback); the answer is
    // then taken back to prefer, and the cross-vendor seat appears
    // as an idle agent before the reviewer launch. One function: the
    // worker leg runs native codex (copilot needs a confirmed
    // admission on Linux), so the vendors swap sides: the worker
    // and planned reviewer are OpenAI, the idle seat is Google.
    crate::n01_commands::imp::with_services(&context, None, |set, handles| {
        let agents = crate::n01_commands::imp::agents_of(handles)?;
        agents.spawn_agent(&wefton_feature_ports::agents::SpawnRequest {
            project_id: TEST_PROJECT.into(),
            role: "reviewer".into(),
            actor: "human:test".into(),
            runtime: Some("github.copilot".into()),
            parent: None,
            model: Some("gemini-4-hydrogen".into()),
            effort: Some("high".into()),
            worktree: None,
            worktree_of: None,
            refs: Vec::new(),
            options: Vec::new(),
            no_create_worktree: true,
            purpose: None,
            name: Some("dispatch-test-alt-reviewer".into()),
            task_class: None,
        })?;
        std::fs::write(
            context.data_dir.join("runtimes/registry.json"),
            r#"{"version":1,"runtimes":[{"id":"openai.codex","state":"READY"}]}"#,
        )
        .unwrap();
        let (state, _execution) = crate::n01_commands::imp::inputs_of(set)?;
        let store = state.state.store();
        let existing = store
            .get("projects", TEST_PROJECT)?
            .expect("project exists");
        let mut fields = existing.fields.clone();
        fields.insert(
            "policy".into(),
            JsonValue::Object(std::collections::BTreeMap::from([(
                "review".into(),
                JsonValue::Object(std::collections::BTreeMap::from([(
                    "diversity".into(),
                    JsonValue::String("off".into()),
                )])),
            )])),
        );
        store.update(
            "projects",
            TEST_PROJECT,
            Some(existing.version),
            &mut |_| {
                Ok(Some(wefton_state_ports::store::StoredRecord {
                    id: TEST_PROJECT.into(),
                    version: existing.version,
                    fields: fields.clone(),
                }))
            },
        )?;
        // Makers, not runtimes, decide the fallback: only the
        // codex leg is ready, so the copilot/Google leg stays
        // unservable and the reviewer falls back announced. The
        // Anthropic row leaves the catalog too, as before.
        let policy = store.get("model-policy", "policy")?.expect("policy exists");
        if let Some(JsonValue::Array(catalog)) = policy.fields.get("catalog") {
            let catalog: Vec<JsonValue> = catalog
                .iter()
                .filter(|row| {
                    !matches!(row, JsonValue::Object(row) if matches!(row.get("model"), Some(JsonValue::String(model)) if model == "claude-opus-5-5"))
                })
                .cloned()
                .collect();
            let mut policy_fields = policy.fields.clone();
            policy_fields.insert("catalog".into(), JsonValue::Array(catalog));
            store.update(
                "model-policy",
                "policy",
                Some(policy.version),
                &mut |_| {
                    Ok(Some(wefton_state_ports::store::StoredRecord {
                        id: "policy".into(),
                        version: policy.version,
                        fields: policy_fields.clone(),
                    }))
                },
            )?;
        }
        Ok(())
    })
    .unwrap();
    let value = plan_json_output(&context, &["--file", "src/lib.rs"]);
    let plan_id = value["plan_id"].as_str().unwrap().to_string();
    // The planned reviewer is the same-vendor model: only one
    // maker was servable and the answer was yes, so the plan fell
    // back and said so.
    assert_eq!(value["reviewer"]["model"], "gpt 6.2 sol", "{value}");
    assert_eq!(value["reviewer_same_vendor_fallback"], true);
    // The answer is taken back before the reviewer launches: prefer
    // substitutes the idle cross-vendor seat, and the launch refuses
    // the silent substitution.
    set_diversity(&context, "prefer");
    let (task_id, _worker) = launch_worker(&context, &plan_id);
    set_task_field(&context, &task_id, "state", "REPORTED");
    let error = run_dispatch(
        &context,
        &[
            "launch",
            "--project",
            TEST_PROJECT,
            "--actor",
            "human:test",
            "--plan",
            &plan_id,
            "--role",
            "reviewer",
            "--json",
        ],
    )
    .expect_err("a substituted reviewer must refuse the launch");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("dispatch_reviewer_substituted".into())),
        "{error:?}"
    );
    // Refused before the send: nobody received a review request.
    crate::n01_commands::imp::with_services(&context, None, |set, _handles| {
        let (state, _execution) = crate::n01_commands::imp::inputs_of(set)?;
        let sent = state
            .state
            .project_store(TEST_PROJECT)?
            .list("messages", &|row| {
                matches!(
                    row.fields.get("body"),
                    Some(JsonValue::Object(body))
                        if body.get("kind") == Some(&JsonValue::String("review_request".into()))
                )
            })?;
        assert!(sent.is_empty(), "{sent:?}");
        Ok(())
    })
    .unwrap();
    // No completion deadlock state: the plan stays launched, so a
    // later launch with an eligible reviewer can still proceed.
    let shown = run_dispatch(&context, &["show", "--plan", &plan_id, "--json"]).unwrap();
    let shown: serde_json::Value = serde_json::from_str(&shown).unwrap();
    assert_eq!(shown["status"], "launched", "{shown}");
}

#[test]
fn launch_revalidation_refuses_quota_limit_and_agy_claude_workers() {
    let catalog = vec![
        CatalogModel {
            runtime: "openai.codex".into(),
            model: "gpt 6.2 sol".into(),
            efforts: vec!["high".into()],
            is_main_model: false,
            class: None,
            available: true,
            load_count: 0,
            quota_pct: Some(100),
            blocked_hours_left: None,
            effort_required: true,
            hold: Some(wefton_dispatcher_rules::route::CatalogHold {
                exhausted: true,
                reason: "quota exhausted".into(),
            }),
            cost_rank: 1,
            pace_allowance: None,
            pace_hours_left: None,
            pace_remaining: None,
            pace_window: None,
            pace_unknown_why: None,
        },
        CatalogModel {
            runtime: "google.agy".into(),
            model: "claude-opus-5-5".into(),
            efforts: vec!["high".into()],
            is_main_model: false,
            class: None,
            available: true,
            load_count: 0,
            quota_pct: Some(10),
            blocked_hours_left: None,
            effort_required: false,
            hold: None,
            cost_rank: 1,
            pace_allowance: None,
            pace_hours_left: None,
            pace_remaining: None,
            pace_window: None,
            pace_unknown_why: None,
        },
    ];
    // A pool at its line (quota 100%) is refused with the reading.
    let error = super::super::revalidate_route(
        &catalog,
        "worker",
        "openai.codex",
        "gpt 6.2 sol",
        &Some("high".into()),
    )
    .expect_err("quota at the limit must refuse launch");
    assert!(error.message.contains("quota=100%"), "{}", error.message);
    // Agy Claude may review but never works.
    let error = super::super::revalidate_route(
        &catalog,
        "worker",
        "google.agy",
        "claude-opus-5-5",
        &Some("high".into()),
    )
    .expect_err("agy Claude must refuse as worker");
    assert!(
        error.message.contains("reviewers only"),
        "{}",
        error.message
    );
    assert!(
        super::super::revalidate_route(
            &catalog,
            "reviewer",
            "google.agy",
            "claude-opus-5-5",
            &Some("high".into()),
        )
        .is_ok()
    );
}

#[test]
fn account_default_hold_blocks_only_its_unknown_pool() {
    assert!(hold_blocks(
        "google.agy#acct-1",
        "default",
        &wefton_contracts::model_ids::SeatPool::from_hold_pool("google.agy#acct-1", "default")
    ));
    assert!(!hold_blocks(
        "google.agy#acct-1",
        "default",
        &wefton_contracts::model_ids::SeatPool::from_hold_pool(
            "google.agy#acct-2",
            "gemini-4-neon"
        )
    ));
    assert!(!hold_blocks(
        "google.agy#acct-1",
        "default",
        &wefton_contracts::model_ids::SeatPool::from_hold_pool("google.agy", "gemini-4-neon")
    ));
    assert!(hold_blocks(
        "google.agy",
        "gemini-4-neon",
        &wefton_contracts::model_ids::SeatPool::from_hold_pool("google.agy", "gemini-4-neon")
    ));
    assert!(!hold_blocks(
        "google.agy#acct-1",
        "other-model",
        &wefton_contracts::model_ids::SeatPool::from_hold_pool("google.agy", "gemini-4-neon")
    ));
    assert!(!hold_blocks(
        "openai.codex#acct-1",
        "default",
        &wefton_contracts::model_ids::SeatPool::from_hold_pool("google.agy", "gemini-4-neon")
    ));
}

#[test]
fn launch_effort_overrules_the_planned_effort() {
    // The plan picks low and the launch used to refuse it with
    // nowhere to change it; --effort overrules the plan, and an
    // unoffered override refuses instead of substituting silently.
    let root = test_root("effort-override");
    let repo = setup_repo(&root);
    let context = test_context(&root);
    seed_catalog_repo(&context, Some(&repo));
    elect_leader(&context);
    codex_only_registry(&context);
    let args = ["--tier", "T1", "--file", "src/lib.rs"];
    let value = plan_json_output(&context, &args);
    let plan_id = value["plan_id"].as_str().unwrap().to_string();
    assert_eq!(value["worker"]["effort"], "low", "{value}");
    let out = run_dispatch(
        &context,
        &[
            "launch",
            "--project",
            TEST_PROJECT,
            "--actor",
            "human:test",
            "--plan",
            &plan_id,
            "--role",
            "worker",
            "--effort",
            "high",
            "--json",
        ],
    )
    .expect("an offered override launches");
    let launched: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(launched["effort"], "high", "{launched}");
    // The echo is not the proof: the worker is stored with the override.
    let stored: Vec<String> = rows(&context, "agents")
        .iter()
        .filter(|row| matches!(row.fields.get("role"), Some(JsonValue::String(r)) if r == "worker"))
        .filter_map(|row| match row.fields.get("effort") {
            Some(JsonValue::String(effort)) => Some(effort.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(stored, ["high"], "{launched}");
    let value = plan_json_output(&context, &args);
    let plan_id = value["plan_id"].as_str().unwrap().to_string();
    let error = run_dispatch(
        &context,
        &[
            "launch",
            "--project",
            TEST_PROJECT,
            "--actor",
            "human:test",
            "--plan",
            &plan_id,
            "--role",
            "worker",
            "--effort",
            "medium",
            "--json",
        ],
    )
    .expect_err("an unoffered override refuses");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("dispatch_route_unavailable".into())),
        "{error:?}"
    );
}

#[test]
fn launch_checks_all_worker_request_ids_before_spawning() {
    let (_root, ctx) = project("worker-id");
    codex_only_registry(&ctx);
    let id = plan_id(&ctx, &["--part", "a|A|a.rs|", "--part", "中文|B|b.rs|"]);
    let error = launch_named(&ctx, &id, "worker", "分工").expect_err("invalid part id");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("ask_request_id_invalid".into()))
    );
    assert!(error.message.contains("--part"));
    assert_eq!(rows(&ctx, "agents").len(), 1);
    assert!(rows(&ctx, "spawn-claims").is_empty());
    assert!(rows(&ctx, "tasks").is_empty());
    assert!(rows(&ctx, "runs").is_empty());
}

#[test]
fn launch_checks_unicode_name_collisions_before_pinning_the_launch() {
    let (_root, ctx) = project("worker-case");
    codex_only_registry(&ctx);
    let first = plan_id(&ctx, &["--file", "first.rs"]);
    launch_named(&ctx, &first, "worker", "測Ä-b").expect("existing seat");
    let id = plan_id(&ctx, &["--part", "a|A|a.rs|", "--part", "b|B|b.rs|"]);
    let error = launch_named(&ctx, &id, "worker", "測ä").expect_err("second name in use");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("name_in_use".into()))
    );
    assert_eq!(rows(&ctx, "agents").len(), 2);
    assert_eq!(rows(&ctx, "tasks").len(), 1);
    let launched = launch_named(&ctx, &id, "worker", "合法").expect("can correct the name");
    assert_eq!(launched["tasks"].as_array().unwrap().len(), 2);
}

#[test]
fn launch_name_accepts_any_language_like_spawn() {
    // Dispatch labels become agent names under the same one rule
    // spawn enforces, so a Chinese launch name works end to end.
    let root = test_root("unicode-name");
    let repo = setup_repo(&root);
    let context = test_context(&root);
    seed_catalog_repo(&context, Some(&repo));
    elect_leader(&context);
    codex_only_registry(&context);
    let value = plan_json_output(&context, &["--file", "src/lib.rs"]);
    let plan_id = value["plan_id"].as_str().unwrap().to_string();
    run_dispatch(
        &context,
        &[
            "launch",
            "--project",
            TEST_PROJECT,
            "--actor",
            "human:test",
            "--plan",
            &plan_id,
            "--role",
            "worker",
            "--name",
            "小工具",
            "--json",
        ],
    )
    .expect("a Chinese launch name launches");
    let names: Vec<String> = rows(&context, "agents")
        .iter()
        .filter_map(|row| match row.fields.get("name") {
            Some(JsonValue::String(name)) => Some(name.clone()),
            _ => None,
        })
        .collect();
    assert!(
        names.iter().any(|name| name == "小工具"),
        "worker named 小工具: {names:?}"
    );
}

fn plan_task_json_output(context: &GlobalContext, extra: &[&str]) -> serde_json::Value {
    let mut args = vec![
        "plan",
        "--project",
        TEST_PROJECT,
        "--actor",
        "human:test",
        "--json",
    ];
    args.extend_from_slice(extra);
    let out = run_dispatch(context, &args).expect("plan succeeds");
    serde_json::from_str(&out).expect("plan prints JSON")
}

#[test]
fn cli_launch_with_task_starts_that_task_and_makes_no_second_one() {
    let (_root, context) = project("launch-task");
    codex_only_registry(&context);
    let brief =
        "goal: fix the add helper so it handles overflow\nacceptance: test\nconstraints: local\n";
    let brief_task = "task_0123456789abcdef0123456789abcde0";
    crate::n01_commands::imp::with_services(&context, None, |set, _handles| {
        let (state, _execution) = crate::n01_commands::imp::inputs_of(set)?;
        let store = state.state.project_store(TEST_PROJECT)?;
        let mut fields = std::collections::BTreeMap::new();
        fields.insert(
            "projectId".to_string(),
            JsonValue::String(TEST_PROJECT.to_string()),
        );
        fields.insert(
            "description".to_string(),
            JsonValue::String(brief.to_string()),
        );
        fields.insert(
            "briefSha256".to_string(),
            JsonValue::String(wefton_foundation::sha256_hex(brief.as_bytes())),
        );
        fields.insert("state".to_string(), JsonValue::String("READY".into()));
        store.insert(
            "tasks",
            &wefton_state_ports::store::InsertRecord {
                id: brief_task.to_string(),
                fields,
            },
        )?;
        Ok(())
    })
    .unwrap();
    let value = plan_task_json_output(&context, &["--task", brief_task]);
    assert_eq!(value["tier"], "T2");
    assert_eq!(value["worker"]["effort"], "high");
    let plan_id = value["plan_id"].as_str().unwrap().to_string();
    let (task_id, worker) = launch_worker(&context, &plan_id);
    assert_eq!(
        task_id, brief_task,
        "launch --task starts that task: {task_id}"
    );
    crate::n01_commands::imp::with_services(&context, None, |set, _handles| {
        let (state, _execution) = crate::n01_commands::imp::inputs_of(set)?;
        let store = state.state.project_store(TEST_PROJECT)?;
        let tasks = store.list("tasks", &|_| true)?;
        assert_eq!(tasks.len(), 1, "no second task is made: {tasks:?}");
        let task = store
            .get("tasks", brief_task)?
            .expect("the brief task still exists");
        assert_eq!(task.fields["tier"], JsonValue::String("T2".into()));
        assert_eq!(
            task.fields.get("assignee"),
            Some(&JsonValue::String(worker.clone())),
            "the worker is assigned to it: {task:?}"
        );
        assert!(
            matches!(
                task.fields.get("state"),
                Some(JsonValue::String(state)) if state == "ASSIGNED" || state == "IN_PROGRESS"
            ),
            "it left READY: {task:?}"
        );
        Ok(())
    })
    .unwrap();
}

#[test]
fn cli_launch_with_task_and_many_parts_expands_into_worker_tasks() {
    let (_root, context) = project("launch-task-many");
    let brief =
        "goal: fix the add helper so it handles overflow\nacceptance: test\nconstraints: local\n";
    let brief_task = "task_0123456789abcdef0123456789abcde1";
    crate::n01_commands::imp::with_services(&context, None, |set, _handles| {
        let (state, _execution) = crate::n01_commands::imp::inputs_of(set)?;
        let store = state.state.project_store(TEST_PROJECT)?;
        let mut fields = std::collections::BTreeMap::new();
        fields.insert(
            "projectId".to_string(),
            JsonValue::String(TEST_PROJECT.to_string()),
        );
        fields.insert(
            "description".to_string(),
            JsonValue::String(brief.to_string()),
        );
        fields.insert(
            "briefSha256".to_string(),
            JsonValue::String(wefton_foundation::sha256_hex(brief.as_bytes())),
        );
        fields.insert("state".to_string(), JsonValue::String("READY".into()));
        store.insert(
            "tasks",
            &wefton_state_ports::store::InsertRecord {
                id: brief_task.to_string(),
                fields,
            },
        )?;
        Ok(())
    })
    .unwrap();
    let value = plan_task_json_output(
        &context,
        &[
            "--task",
            brief_task,
            "--tier",
            "T2",
            "--part",
            "a|a work|src/a.rs|",
            "--part",
            "b|b work|src/b.rs|",
        ],
    );
    let plan_id = value["plan_id"].as_str().unwrap().to_string();
    let out = run_dispatch(
        &context,
        &[
            "launch",
            "--project",
            TEST_PROJECT,
            "--actor",
            "human:test",
            "--plan",
            &plan_id,
            "--role",
            "worker",
            "--json",
        ],
    )
    .expect("many parts launch");
    let launched: serde_json::Value = serde_json::from_str(&out).expect("launch prints JSON");
    let tasks = launched["tasks"].as_array().unwrap();
    assert_eq!(
        tasks.len(),
        2,
        "each group becomes a worker task: {launched}"
    );
    let sha = wefton_foundation::sha256_hex(brief.as_bytes());
    crate::n01_commands::imp::with_services(&context, None, |set, _handles| {
        let (state, _execution) = crate::n01_commands::imp::inputs_of(set)?;
        let store = state.state.project_store(TEST_PROJECT)?;
        let parent = store
            .get("tasks", brief_task)?
            .expect("the brief task still exists");
        assert_eq!(
            parent.fields.get("state"),
            Some(&JsonValue::String("READY".into())),
            "the brief parent stays READY: {parent:?}"
        );
        for task in tasks {
            let worker_task = task["task_id"].as_str().unwrap();
            assert_ne!(worker_task, brief_task);
            let row = store
                .get("tasks", worker_task)?
                .expect("worker task stored");
            assert_eq!(
                row.fields.get("briefSha256"),
                Some(&JsonValue::String(sha.clone())),
                "workers carry the brief bytes: {row:?}"
            );
        }
        Ok(())
    })
    .unwrap();
}

/// One request, three places: the reviewer and dispatch pick, the spawn
/// and the opening of the launch answer it the same way, and a refusal
/// names only commands that exist.
#[test]
fn pick_spawn_and_opening_answer_one_request_alike() {
    use crate::app_entry::dispatch_choice::{Explicit, choose};
    use wefton_contracts::launch_answer::{
        CatalogRow, MachineFacts, StartAnswer, StartQuery, answer,
    };
    let commands = include_str!("../../../tests/it/data/command_catalog_linux.txt");
    let real_commands = |label: &str, message: &str| {
        for tail in message.split("wefton ").skip(1) {
            let words: Vec<&str> = tail
                .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
                .take(2)
                .collect();
            let known = [words.join(" "), words[0].to_owned()]
                .iter()
                .any(|command| commands.contains(&format!("usage {command}")));
            assert!(known, "{label}: unknown command in {message}");
        }
    };
    let text = |value: &str| JsonValue::String(value.into());
    let object = |fields: &[(&str, JsonValue)]| {
        JsonValue::Object(
            fields
                .iter()
                .map(|(key, value)| ((*key).to_owned(), value.clone()))
                .collect(),
        )
    };
    let entry = |model: &str, id: &str| {
        object(&[
            ("cli", text("openai.codex")),
            ("model", text(model)),
            ("cliId", text(id)),
            ("efforts", JsonValue::Array(vec![text("low"), text("high")])),
        ])
    };
    for assigned in [false, true] {
        let tag = if assigned { "order-cell" } else { "order" };
        let (_root, context) = project(tag);
        codex_only_registry(&context);
        with_services(&context, None, |set, _| {
            let store = inputs_of(set)?.0.state.store();
            store.update("model-policy", "policy", None, &mut |row| {
                row.fields.insert(
                    "catalog".into(),
                    JsonValue::Array(vec![
                        entry("gpt 6.2 sol", "gpt-6.2-sol"),
                        entry("gpt 6.1 terra", "gpt-6.1-terra"),
                    ]),
                );
                if assigned {
                    let cell =
                        object(&[("model", text("gpt 6.1 terra")), ("effort", text("high"))]);
                    row.fields.insert(
                        "assignments".into(),
                        object(&[(
                            "openai.codex",
                            object(&[("worker", cell.clone()), ("reviewer", cell)]),
                        )]),
                    );
                }
                Ok(None)
            })?;
            Ok(())
        })
        .unwrap();
        let mut row = 0;
        for role in ["worker", "reviewer"] {
            for written in [
                None,
                Some("gpt 6.2 sol"),
                Some("gpt-6.2-sol"),
                Some("GPT_6.2-Sol"),
                Some("gpt 9 nowhere"),
            ] {
                for effort in [None, Some("low"), Some("bogus")] {
                    row += 1;
                    let label =
                        format!("assigned={assigned} {role} model={written:?} effort={effort:?}");
                    with_services(&context, None, |set, handles| {
                        let inputs = crate::n01_commands::imp::choice_inputs_of(
                            set,
                            handles,
                            context.project.as_deref(),
                        )?;
                        let picked = choose(
                            &inputs,
                            role,
                            Explicit {
                                runtime: Some("openai.codex"),
                                model: written,
                                effort,
                            },
                            None,
                            wefton_feature_ports::skills::SkillLanguage::En,
                        );
                        let agents = crate::n01_commands::imp::agents_of(handles)?;
                        let spawned =
                            agents.spawn_agent(&wefton_feature_ports::agents::SpawnRequest {
                                project_id: TEST_PROJECT.into(),
                                role: role.into(),
                                actor: "human:test".into(),
                                runtime: Some("openai.codex".into()),
                                parent: None,
                                // As `agent spawn` hands the pick on.
                                model: picked
                                    .as_ref()
                                    .ok()
                                    .and_then(|pick| pick.model.clone())
                                    .or(written.map(str::to_owned)),
                                effort: picked
                                    .as_ref()
                                    .ok()
                                    .and_then(|pick| pick.effort.clone())
                                    .or(effort.map(str::to_owned)),
                                worktree: None,
                                worktree_of: None,
                                refs: Vec::new(),
                                options: Vec::new(),
                                no_create_worktree: true,
                                purpose: None,
                                name: Some(format!("seat{row}")),
                                task_class: None,
                            });
                        let (picked, spawned) = match (picked, spawned) {
                            (Ok(picked), Ok(spawned)) => (picked, spawned),
                            (Err(pick), Err(spawn)) => {
                                real_commands(&label, &pick.message);
                                real_commands(&label, &spawn.message);
                                // No seat was made, so none can be named.
                                assert!(
                                    !spawn.message.contains("set-model seat"),
                                    "{label}: {}",
                                    spawn.message
                                );
                                return Ok(());
                            }
                            (pick, spawn) => {
                                panic!("{label}: pick {pick:?}, spawn {spawn:?}")
                            }
                        };
                        let agent = super::super::spawn_id(&spawned)?;
                        let stored = agents.get_agent(&agent)?;
                        let field = |key: &str| super::super::json_text(&stored, key);
                        // What the seat stores, else what the pick hands on.
                        let model = field("modelId").or_else(|| picked.model.clone());
                        let level = field("effort").or_else(|| picked.effort.clone());
                        let policy = inputs.policy.clone();
                        assert_eq!(level, picked.effort, "{label}");
                        let catalog: Vec<CatalogRow> = policy
                            .catalog
                            .iter()
                            .map(|row| CatalogRow {
                                model: row.model.clone(),
                                cli_id: row.cli_id.clone(),
                                efforts: row.efforts.clone(),
                                namespace: row.runtime.clone(),
                            })
                            .collect();
                        let open = |selected: Option<&str>| {
                            answer(&StartQuery {
                                runtime: "openai.codex",
                                role,
                                os: std::env::consts::OS,
                                model: selected,
                                effort: level.as_deref(),
                                network: None,
                                machine: MachineFacts::default(),
                                catalog: &catalog,
                                acp: wefton_contracts::launch_answer::AcpInput::NotAcp,
                                agent: Some(&agent),
                            })
                        };
                        match (open(model.as_deref()), open(picked.model.as_deref())) {
                            (StartAnswer::Launch(stored), StartAnswer::Launch(pick)) => {
                                assert_eq!(stored.wire_id, pick.wire_id, "{label}");
                                assert_eq!(stored.effort, pick.effort, "{label}");
                            }
                            other => panic!("{label}: {other:?}"),
                        }
                        Ok(())
                    })
                    .unwrap();
                }
            }
        }
    }
}
