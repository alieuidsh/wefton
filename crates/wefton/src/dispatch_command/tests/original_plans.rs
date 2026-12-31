use super::*;

#[test]
fn cli_plan_orders_dependent_slices_and_queues_only_conflicting_parts() {
    let root = test_root("plan-order");
    let context = test_context(&root);
    seed_catalog(&context);
    // Parts are supplied dependent-first; slices must come out in
    // dependency order (base before dependent).
    let value = plan_json_output(
        &context,
        &[
            "--part",
            "dependent|dependent work|src/b.rs|base",
            "--part",
            "base|base work|src/a.rs|",
            "--part",
            "docs|docs work|README.md|",
        ],
    );
    assert_eq!(
        value["slices"],
        serde_json::json!(["base", "docs", "dependent"])
    );
    assert_eq!(value["status"], "routed");
    // With base in flight, base and its dependent queue while the
    // independent docs part stays runnable and persisted as such.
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
    assert_eq!(value["runnable_parts"], serde_json::json!(["docs"]));
    assert_eq!(
        value["queued_parts"],
        serde_json::json!(["base", "dependent"])
    );
    let plan_id = value["plan_id"].as_str().unwrap().to_string();
    let shown =
        run_dispatch(&context, &["show", "--plan", &plan_id, "--json"]).expect("show succeeds");
    let shown: serde_json::Value = serde_json::from_str(&shown).unwrap();
    // A partially conflicted plan stays launchable (planned), and
    // each part's persisted state survives the round trip.
    assert_eq!(shown["status"], "planned");
    let states: Vec<(&str, &str)> = shown["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|part| {
            (
                part["id"].as_str().unwrap(),
                part["state"].as_str().unwrap(),
            )
        })
        .collect();
    assert!(states.contains(&("docs", "runnable")), "{states:?}");
    assert!(states.contains(&("base", "queued_conflict")), "{states:?}");
    assert!(
        states.contains(&("dependent", "queued_conflict")),
        "{states:?}"
    );
}

#[test]
fn cli_plan_file_and_part_paths_both_feed_conflict_detection() {
    let root = test_root("file-part");
    let context = test_context(&root);
    seed_catalog(&context);
    // The --file path overlaps in-flight work while the --part
    // path does not: the conflict must still be detected.
    let value = plan_json_output(
        &context,
        &[
            "--file",
            "crates/a/src/lib.rs",
            "--part",
            "fix|fix work|crates/b/src/lib.rs|",
            "--inflight-file",
            "crates/a/src/lib.rs",
        ],
    );
    assert!(
        !value["conflicts"].as_array().unwrap().is_empty(),
        "{value}"
    );
    assert_eq!(value["queued_parts"], serde_json::json!(["__files"]));
    assert_eq!(value["runnable_parts"], serde_json::json!(["fix"]));
}

#[test]
fn cli_record_never_completes_a_plan_and_rejects_unknown_plan_ids() {
    let root = test_root("record");
    let context = test_context(&root);
    seed_catalog(&context);
    let value = plan_json_output(&context, &["--tier", "T1", "--file", "src/lib.rs"]);
    let plan_id = value["plan_id"].as_str().unwrap().to_string();
    // A manually supplied conclusive review verdict for a task
    // the plan never dispatched is refused, and never completes
    // the plan.
    let error = run_dispatch(
        &context,
        &[
            "record",
            "--goal-id",
            "g1",
            "--task-id",
            "task-whatever",
            "--attempt-id",
            "a1",
            "--kind",
            "review",
            "--plan-id",
            &plan_id,
            "--runtime",
            "google.agy",
            "--model",
            "gemini-4-hydrogen",
            "--tier",
            "T1",
            "--wall-seconds",
            "10",
            "--verdict",
            "PASS",
        ],
    )
    .expect_err("an undispatched task must be refused");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("dispatch_record_task_mismatch".into())),
        "{error:?}"
    );
    let shown = run_dispatch(&context, &["show", "--plan", &plan_id, "--json"]).unwrap();
    let shown: serde_json::Value = serde_json::from_str(&shown).unwrap();
    assert_eq!(shown["status"], "planned");
    assert_eq!(shown["verdict"], serde_json::Value::Null);
    // An unknown plan id is an explicit error, never silent.
    let error = run_dispatch(
        &context,
        &[
            "record",
            "--goal-id",
            "g1",
            "--task-id",
            "task-whatever",
            "--attempt-id",
            "a2",
            "--kind",
            "review",
            "--plan-id",
            "plan-does-not-exist",
            "--runtime",
            "google.agy",
            "--model",
            "gemini-4-hydrogen",
            "--tier",
            "T1",
            "--wall-seconds",
            "10",
            "--verdict",
            "PASS",
        ],
    )
    .expect_err("unknown plan id must fail");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("dispatch_plan_not_found".into()))
    );
}

#[test]
fn cli_telemetry_first_pass_counts_only_review_verdicts() {
    let root = test_root("telemetry");
    let context = test_context(&root);
    for (attempt, kind, verdict) in [
        ("w1", "worker", "PASS"),
        ("r1", "review", "FAIL"),
        ("w2", "worker", "INCONCLUSIVE"),
    ] {
        run_dispatch(
            &context,
            &[
                "record",
                "--goal-id",
                "g1",
                "--task-id",
                "task-1",
                "--attempt-id",
                attempt,
                "--kind",
                kind,
                "--runtime",
                "google.agy",
                "--model",
                "gemini-4-hydrogen",
                "--tier",
                "T1",
                "--wall-seconds",
                "10",
                "--verdict",
                verdict,
            ],
        )
        .unwrap();
    }
    let out = run_dispatch(&context, &["telemetry", "--json"]).unwrap();
    let value: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(value["first_pass"]["pass"], 0);
    assert_eq!(value["first_pass"]["fail"], 1);
    assert_eq!(value["first_pass"]["rate_percent"], 0.0);
    // The worker INCONCLUSIVE row is not a review attempt.
    assert_eq!(value["first_pass"]["inconclusive_attempts"], 0);
}

#[test]
fn cli_plan_fails_closed_when_the_hold_store_is_unreadable() {
    use wefton_state_ports::store::InsertRecord;
    let root = test_root("hold-fail");
    let context = test_context(&root);
    seed_catalog(&context);
    // Corrupt the runtime-holds collection: a row whose fields
    // cannot decode as a hold.
    crate::n01_commands::imp::with_services(&context, None, |set, _handles| {
        let (state, _execution) = crate::n01_commands::imp::inputs_of(set)?;
        state.state.store().insert(
            "runtime-holds",
            &InsertRecord {
                id: "hold-broken".into(),
                fields: std::collections::BTreeMap::from([(
                    "pool".into(),
                    JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(7)),
                )]),
            },
        )?;
        Ok(())
    })
    .unwrap();
    let error = run_dispatch(
        &context,
        &[
            "plan",
            "--project",
            TEST_PROJECT,
            "--actor",
            "human:test",
            "--goal",
            "goal: fix the add helper\nacceptance: test\nconstraints: local\n",
            "--file",
            "src/lib.rs",
        ],
    )
    .expect_err("an unreadable hold store must refuse the plan");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("hold_read_failed".into())),
        "{error:?}"
    );
}

#[test]
fn cli_show_completes_plan_only_from_a_recorded_review_by_the_reviewer() {
    use wefton_state_ports::store::InsertRecord;
    let root = test_root("complete");
    let context = test_context(&root);
    seed_catalog(&context);
    let value = plan_json_output(&context, &["--file", "src/lib.rs"]);
    let plan_id = value["plan_id"].as_str().unwrap().to_string();
    // Seed the lifecycle the launch would have produced: a
    // dispatched task, a launched reviewer, and — only in the
    // second half — a review recorded on the task by that
    // reviewer agent.
    let task_id = "task_dispatch_complete";
    let mut launched = super::super::find_plan(&context, &plan_id).unwrap();
    launched.status = "reviewing".into();
    launched.task_id = Some(task_id.into());
    launched.worker_agent_id = Some("agent_worker_test".into());
    launched.reviewer_agent_id = Some("agent_reviewer_test".into());
    for part in launched.parts.iter_mut() {
        part.state = "launched".into();
        part.task_id = Some(task_id.into());
        part.agent_id = Some("agent_worker_test".into());
    }
    super::super::save_plan(&context, &launched).unwrap();
    let seed_task = |reviews: JsonValue| {
        crate::n01_commands::imp::with_services(&context, None, |set, _handles| {
            let (state, _execution) = crate::n01_commands::imp::inputs_of(set)?;
            let store = state.state.project_store(TEST_PROJECT)?;
            let record = InsertRecord {
                id: task_id.into(),
                fields: std::collections::BTreeMap::from([
                    ("projectId".into(), JsonValue::String(TEST_PROJECT.into())),
                    ("state".into(), JsonValue::String("REPORTED".into())),
                    ("reviews".into(), reviews),
                ]),
            };
            // Insert once, replace on the second seeding.
            if store.get("tasks", task_id)?.is_some() {
                let existing = store.get("tasks", task_id)?.unwrap();
                store.update("tasks", task_id, Some(existing.version), &mut |_| {
                    Ok(Some(wefton_state_ports::store::StoredRecord {
                        id: task_id.into(),
                        version: existing.version,
                        fields: record.fields.clone(),
                    }))
                })?;
            } else {
                store.insert("tasks", &record)?;
            }
            Ok(())
        })
        .unwrap();
    };
    seed_task(JsonValue::Array(Vec::new()));
    let shown = run_dispatch(&context, &["show", "--plan", &plan_id, "--json"]).unwrap();
    let shown: serde_json::Value = serde_json::from_str(&shown).unwrap();
    assert_eq!(
        shown["status"], "reviewing",
        "no review recorded yet: {shown}"
    );
    // A review by a different agent does not complete the plan.
    seed_task(JsonValue::Array(vec![JsonValue::Object(
        std::collections::BTreeMap::from([
            (
                "reviewerAgentId".into(),
                JsonValue::String("agent_someone_else".into()),
            ),
            ("verdict".into(), JsonValue::String("PASS".into())),
        ]),
    )]));
    let shown = run_dispatch(&context, &["show", "--plan", &plan_id, "--json"]).unwrap();
    let shown: serde_json::Value = serde_json::from_str(&shown).unwrap();
    assert_eq!(shown["status"], "reviewing", "wrong reviewer: {shown}");
    use wefton_foundation::core_error::JsonNumber;
    seed_task(JsonValue::Array(vec![JsonValue::Object(
        [
            (
                "reviewerAgentId".into(),
                JsonValue::String("agent_reviewer_test".into()),
            ),
            ("verdict".into(), JsonValue::String("PASS".into())),
            (
                "reportRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(2)),
            ),
        ]
        .into(),
    )]));
    assert_eq!(show_plan(&context, &plan_id)["status"], "reviewing");
    // The launched reviewer's recorded verdict completes it.
    seed_task(JsonValue::Array(vec![JsonValue::Object(
        std::collections::BTreeMap::from([
            (
                "reviewerAgentId".into(),
                JsonValue::String("agent_reviewer_test".into()),
            ),
            ("verdict".into(), JsonValue::String("PASS".into())),
        ]),
    )]));
    let shown = run_dispatch(&context, &["show", "--plan", &plan_id, "--json"]).unwrap();
    let shown: serde_json::Value = serde_json::from_str(&shown).unwrap();
    assert_eq!(shown["status"], "completed", "{shown}");
    assert_eq!(shown["verdict"], "PASS");
}

#[test]
fn cli_plan_user_part_named_files_is_not_queued_by_the_implicit_part() {
    let root = test_root("files-name");
    let context = test_context(&root);
    seed_catalog(&context);
    // A user part literally named "files" plus an uncovered
    // --file path that conflicts: the implicit part must use the
    // reserved name, queue only itself, and leave the user's
    // "files" part runnable with its own file.
    let value = plan_json_output(
        &context,
        &[
            "--file",
            "src/x.rs",
            "--part",
            "files|existing part|src/y.rs|",
            "--inflight-file",
            "src/x.rs",
        ],
    );
    assert_eq!(value["queued_parts"], serde_json::json!(["__files"]));
    assert_eq!(value["runnable_parts"], serde_json::json!(["files"]));
    let parts = value["parts"].as_array().unwrap();
    let user = parts.iter().find(|p| p["id"] == "files").unwrap();
    assert_eq!(user["files"], serde_json::json!(["src/y.rs"]));
    assert_eq!(user["state"], "runnable");
    let implicit = parts.iter().find(|p| p["id"] == "__files").unwrap();
    assert_eq!(implicit["files"], serde_json::json!(["src/x.rs"]));
    assert_eq!(implicit["state"], "queued_conflict");
}

#[test]
fn cli_plan_refuses_a_user_part_with_a_reserved_prefix() {
    let root = test_root("reserved-prefix");
    let context = test_context(&root);
    seed_catalog(&context);
    // The "__" prefix is reserved for the implicit part built
    // from --file paths: a user part claiming "__files" must be
    // refused instead of colliding with it and dropping files.
    for id in ["__files", "__custom"] {
        let spec = format!("{id}|existing part|src/y.rs|");
        let error = run_dispatch(
            &context,
            &[
                "plan",
                "--project",
                TEST_PROJECT,
                "--actor",
                "human:test",
                "--goal",
                "goal: fix the add helper so it handles overflow\nacceptance: test\nconstraints: local\n",
                "--file",
                "src/x.rs",
                "--part",
                &spec,
                "--inflight-file",
                "src/x.rs",
            ],
        )
        .expect_err(&format!("a user part named {id} must be refused"));
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("usage_error".into())),
            "{error:?}"
        );
        assert!(
            error.message.contains("__"),
            "error names the reserved prefix: {error:?}"
        );
    }
}

#[test]
fn cli_record_accepts_every_task_of_a_parallel_plan() {
    let root = test_root("record-parallel");
    let context = test_context(&root);
    seed_catalog(&context);
    let value = plan_json_output(
        &context,
        &[
            "--tier",
            "T1",
            "--part",
            "alpha|alpha work|src/a.rs|",
            "--part",
            "beta|beta work|src/b.rs|",
        ],
    );
    let plan_id = value["plan_id"].as_str().unwrap().to_string();
    // Seed the launched state a parallel launch produces: one
    // dispatched task per part, plan.task_id holding only the
    // first.
    let mut launched = super::super::find_plan(&context, &plan_id).unwrap();
    launched.status = "launched".into();
    launched.task_id = Some("task_alpha".into());
    for (part, task) in launched.parts.iter_mut().zip(["task_alpha", "task_beta"]) {
        part.state = "launched".into();
        part.task_id = Some(task.into());
    }
    super::super::save_plan(&context, &launched).unwrap();
    let record_for = |task_id: &str, attempt: &str| {
        run_dispatch(
            &context,
            &[
                "record",
                "--goal-id",
                "g1",
                "--task-id",
                task_id,
                "--attempt-id",
                attempt,
                "--kind",
                "worker",
                "--plan-id",
                &plan_id,
                "--runtime",
                "google.agy",
                "--model",
                "gemini-4-hydrogen",
                "--tier",
                "T1",
                "--wall-seconds",
                "10",
                "--verdict",
                "PASS",
            ],
        )
    };
    record_for("task_alpha", "a1").expect("first task records");
    record_for("task_beta", "a2").expect("second task records too");
    let error = record_for("task_other", "a3").expect_err("an undispatched task must be refused");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("dispatch_record_task_mismatch".into())),
        "{error:?}"
    );
}
