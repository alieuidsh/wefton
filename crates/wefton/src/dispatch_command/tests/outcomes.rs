use super::*;
#[test]
fn pmg38_attempt_replay() {
    struct Broken;
    impl std::io::Write for Broken {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let root = test_root("retry");
    let ctx = test_context(&root);
    use super::journal::attempt;
    let args = attempt("A", "one", "PASS");
    let argv = std::iter::once("dispatch")
        .chain(args.iter().copied())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    assert!(super::super::dispatch(&argv, &ctx, &mut Broken).is_err());
    std::thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| call(&ctx, &args));
        }
    });
    let query = || call(&ctx, &["telemetry", "--json"]);
    assert_eq!(query()["optimiser_table"][0]["total_cost_usd"], 1.25);
    assert!(run_dispatch(&ctx, &attempt("A", "one", "FAIL")).is_err());
    assert_eq!(query()["attempts"].as_array().unwrap().len(), 1);
    call(&ctx, &attempt("A", "two", "FAIL"));
    assert_eq!(query()["attempts"].as_array().unwrap().len(), 2);
}

#[test]
fn pmg38_overdue_event() {
    let root = test_root("check");
    let ctx = test_context(&root);
    let path = root.join("dispatcher/overdue.jsonl");
    for (index, (tier, limit)) in [("T1", 45), ("T2", 120), ("T3", 240)]
        .into_iter()
        .enumerate()
    {
        for elapsed in [limit, limit + 1] {
            let result = call(
                &ctx,
                &[
                    "check",
                    "--project",
                    "A",
                    "--tier",
                    tier,
                    "--elapsed-minutes",
                    &elapsed.to_string(),
                    "--json",
                ],
            );
            assert_eq!(result["overdue"], elapsed > limit);
        }
        let text = std::fs::read_to_string(&path).expect("missing overdue event");
        assert_eq!(text.lines().count(), index + 1);
        let row: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
        assert_eq!(row["project_id"], "A");
        assert_eq!(row["tier"], tier);
        assert_eq!(row["elapsed_minutes"], limit + 1);
        assert_eq!(row["limit_minutes"], limit);
    }
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    assert!(run_dispatch(&ctx, &["check", "--tier", "T1", "--elapsed-minutes", "46"]).is_err());
}

#[test]
fn pmg38_hold_explanation() {
    use wefton_usage::runtime_holds as holds;
    let root = test_root("hold");
    let ctx = test_context(&root);
    seed_catalog(&ctx);
    with_services(&ctx, None, |set, _| {
        inputs_of(set)?
            .0
            .state
            .store()
            .update("model-policy", "policy", None, &mut |row| {
                let JsonValue::Array(catalog) = row.fields.get_mut("catalog").unwrap() else {
                    panic!()
                };
                let JsonValue::Object(model) = catalog.last_mut().unwrap() else {
                    panic!()
                };
                model.insert("model".into(), JsonValue::String("gpt-astra".into()));
                if let Some(JsonValue::Object(over)) = model.get_mut("tier_override") {
                    over.insert("tier".into(), JsonValue::String("top".into()));
                }
                catalog.drain(0..2);
                Ok(Some(row.clone()))
            })?;
        // A hold is only for what ends by itself: the single top row
        // is blocked for an hour, so the plan holds with its end time.
        holds::set(
            inputs_of(set)?.0.state.store(),
            holds::RuntimeHold {
                key: holds::HoldKey::new("openai.codex", "default")?,
                set_at: super::super::now_ms(),
                kind: holds::HoldKind::Rate {
                    attempt: 0,
                    next_eligible: super::super::now_ms() + 3_600_000,
                    retry_after: None,
                },
                notice_sent: false,
                reason: "test".into(),
            },
            "human:test",
            &mut || Ok(()),
        )?;
        Ok(())
    })
    .unwrap();
    let plan = call(
        &ctx,
        &[
            "plan",
            "--project",
            TEST_PROJECT,
            "--actor",
            "human:test",
            "--goal",
            "goal: schema\nacceptance: test\nconstraints: local\n",
            "--tier",
            "T3",
            "--est-lines",
            "1500",
            "--json",
        ],
    );
    assert_eq!(plan["status"], "hold", "{plan}");
    let id = plan["plan_id"].as_str().unwrap();
    let cause = plan["worker"]["reason"].as_str().unwrap();
    assert!(cause.contains("retry after"), "{plan}");
    assert!(cause.contains("ends in"), "{plan}");
    // The worker holds, so no reviewer is chosen; both launches refuse
    // with the worker's reason.
    assert!(
        plan["reviewer"]["reason"]
            .as_str()
            .unwrap()
            .contains("no reviewer is chosen"),
        "{plan}"
    );
    let shown = show_plan(&ctx, id);
    for role in ["reviewer", "worker"] {
        assert_eq!(shown[role]["reason"], plan[role]["reason"]);
        assert!(
            launch_named(&ctx, id, role, "held")
                .unwrap_err()
                .message
                .contains(cause)
        );
    }
    assert_eq!(shown["cross_vendor"], true);
    assert_eq!(shown["needs_reassessment"], true);
}

#[test]
fn pmg38_setup_unwind() {
    let parent = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir_in(parent.path()).unwrap();
    let child = dir.path().to_path_buf();
    let sibling = parent.path().join("keep");
    std::fs::write(&sibling, "keep").unwrap();
    let failed = std::panic::catch_unwind(|| {
        let _root = init_test_root(dir, |path| {
            std::fs::create_dir(path.join("sandbox.json")).unwrap()
        });
    });
    assert!(failed.is_err());
    assert!(!child.exists(), "initial write leaked the scratch root");
    assert_eq!(std::fs::read_to_string(sibling).unwrap(), "keep");
}

#[test]
fn pmg38_components_mixed() {
    let (_root, ctx) = project("mixed");
    let id = plan_id(
        &ctx,
        &[
            "--tier", "T2", "--part", "b|B|e|a", "--part", "a|A|d|", "--part", "c|C|f|",
        ],
    );
    let human = run_dispatch(
        &ctx,
        &[
            "launch",
            "--project",
            TEST_PROJECT,
            "--actor",
            "human:test",
            "--plan",
            &id,
        ],
    )
    .unwrap();
    let shown = show_plan(&ctx, &id);
    assert_eq!(shown["runnable_parts"], json!([]));
    let parts = shown["parts"].as_array().unwrap();
    let task = |id: &str| {
        parts.iter().find(|p| p["id"] == id).unwrap()["task_id"]
            .as_str()
            .unwrap()
    };
    assert_eq!(task("a"), task("b"));
    assert_ne!(task("a"), task("c"));
    assert!(human.contains(task("a")) && human.contains(task("c")));
    let tasks = rows(&ctx, "tasks");
    let row = tasks.iter().find(|r| r.id == task("a")).unwrap();
    let JsonValue::String(brief) = &row.fields["description"] else {
        panic!()
    };
    assert_eq!(brief, shown["goal"].as_str().unwrap());
    let body = assignment_body(&ctx, task("a"));
    let JsonValue::String(routing) = &body["routing"] else {
        panic!()
    };
    assert!(routing.find("Slice a").unwrap() < routing.find("Slice b").unwrap());
    assert!(!routing.contains("Slice c"));
}

#[test]
fn pmg38_unready_reason() {
    let root = test_root("unready");
    let ctx = test_context(&root);
    seed_catalog(&ctx);
    std::fs::write(
        root.join("runtimes/registry.json"),
        r#"{"version":1,"runtimes":[]}"#,
    )
    .unwrap();
    let plan = plan_json_output(&ctx, &["--file", "lib.rs"]);
    let reason = plan["worker"]["reason"].as_str().unwrap();
    assert!(
        reason.contains("ready") && !reason.contains("quota"),
        "{reason}"
    );
    assert_eq!(
        show_plan(&ctx, plan["plan_id"].as_str().unwrap())["reason"],
        reason
    );
}
