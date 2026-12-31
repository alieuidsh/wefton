use super::*;

#[test]
fn pmg38_worker_resume_and_pmg38_components() {
    let root = test_root("resume");
    let ctx = test_context(&root);
    seed_catalog_repo(&ctx, Some(&setup_repo(&root)));
    let id = plan_id(
        &ctx,
        &[
            "--tier",
            "T2",
            "--part",
            "a|A|a.rs|",
            "--part",
            "b|B|b.rs|",
            "--part",
            "c|C|c.rs|",
            "--inflight-file",
            "c.rs",
        ],
    );
    assert!(launch_named(&ctx, &id, "worker", "pair").is_err());
    assert!(rows(&ctx, "agents").is_empty());
    elect_leader(&ctx);
    let bad = plan_id(
        &ctx,
        &[
            "--tier",
            "T2",
            "--part",
            "a|A|a.rs|",
            "--part",
            "bad id|B|b.rs|",
        ],
    );
    assert!(launch_named(&ctx, &bad, "worker", "pair").is_err());
    assert_eq!(
        rows(&ctx, "agents").len(),
        1,
        "invalid second name left a worker"
    );
    assert!(rows(&ctx, "tasks").is_empty());
    let collision = plan_id(
        &ctx,
        &["--tier", "T2", "--part", "a|A|a.rs|", "--part", "A|B|b.rs|"],
    );
    assert!(launch_named(&ctx, &collision, "worker", "pair").is_err());
    assert!(launch_named(&ctx, &id, "worker", &"x".repeat(64)).is_err());
    assert_eq!(rows(&ctx, "agents").len(), 1);
    super::super::INTERRUPT.with(|v| v.set(true));
    assert!(launch_named(&ctx, &id, "worker", "pair").is_err());
    let first = rows(&ctx, "tasks");
    assert_eq!(first.len(), 1);
    let result = launch_named(&ctx, &id, "worker", "pair").unwrap();
    assert_eq!(result["tasks"][0]["task_id"], first[0].id);
    assert_eq!(result["tasks"].as_array().unwrap().len(), 2);
    let shown = show_plan(&ctx, &id);
    assert_eq!(shown["queued_parts"], json!(["c"]));
    assert_eq!(shown["runnable_parts"], json!([]));
    assert_eq!(rows(&ctx, "agents").len(), 3);
    assert_eq!(rows(&ctx, "tasks").len(), 2);
    assert_eq!(rows(&ctx, "runs").len(), 2);
    for task in result["tasks"].as_array().unwrap() {
        run_dispatch(
            &ctx,
            &[
                "record",
                "--plan-id",
                &id,
                "--task-id",
                task["task_id"].as_str().unwrap(),
                "--goal-id",
                "g",
                "--attempt-id",
                "one",
                "--runtime",
                "rt",
                "--model",
                "m",
                "--tier",
                "T2",
                "--wall-seconds",
                "1",
                "--verdict",
                "PASS",
            ],
        )
        .unwrap();
    }
}

fn race<T: Send>(action: impl Fn(&str) -> T + Sync) -> [T; 2] {
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    std::thread::scope(|s| {
        ["alpha", "beta"]
            .map(|name| {
                s.spawn({
                    let barrier = barrier.clone();
                    let action = &action;
                    move || {
                        barrier.wait();
                        action(name)
                    }
                })
            })
            .map(|t| t.join().unwrap())
    })
}

#[test]
fn real_iso_pmg38_launch_race_and_pmg38_stale_pass() {
    let (_root, ctx) = project("race");
    codex_only_registry(&ctx);
    // The vendor question is answered yes: this test is about the
    // launch mechanics, not the wait.
    set_diversity(&ctx, "off");
    let id = plan_id(&ctx, &["--file", "a"]);
    let results = race(|name| launch_named(&ctx, &id, "worker", name));
    assert_eq!(
        results.iter().filter(|r| r.is_ok()).count(),
        1,
        "{results:?}"
    );
    assert_eq!(
        rows(&ctx, "agents").len(),
        2,
        "second launch spawned a worker"
    );
    assert_eq!(rows(&ctx, "tasks").len(), 1);
    assert_eq!(rows(&ctx, "runs").len(), 1);
    let task = show_plan(&ctx, &id)["task_id"].as_str().unwrap().to_owned();
    let worker = show_plan(&ctx, &id)["worker_agent_id"]
        .as_str()
        .unwrap()
        .to_string();
    super::reviews::report(&ctx, &task, &worker);
    let results = race(|name| launch_named(&ctx, &id, "reviewer", &format!("{name}-review")));
    assert_eq!(
        results.iter().filter(|r| r.is_ok()).count(),
        1,
        "{results:?}"
    );
    assert_eq!(rows(&ctx, "agents").len(), 3);
    let review = show_plan(&ctx, &id);
    assert_eq!(
        rows(&ctx, "tasks")[0].fields["reviewerAgentId"],
        JsonValue::String(review["reviewer_agent_id"].as_str().unwrap().into())
    );
    super::reviews::invalidate_pass(
        &ctx,
        &id,
        &task,
        review["reviewer_agent_id"].as_str().unwrap(),
    );
}

#[test]
fn pmg38_plan_race() {
    let root = test_root("plan-race");
    let ctx = test_context(&root);
    seed_catalog(&ctx);
    let ids = race(|name| plan_id(&ctx, &["--file", name]));
    assert_ne!(ids[0], ids[1]);
    for (id, file) in ids.iter().zip(["alpha", "beta"]) {
        assert_eq!(show_plan(&ctx, id)["parts"][0]["files"], json!([file]));
    }
}

#[test]
fn pmg38_live_overlap() {
    let (_root, ctx) = project("overlap");
    codex_only_registry(&ctx);
    let a = plan_id(&ctx, &["--file", "src/lib.rs"]);
    let b = plan_id(
        &ctx,
        &[
            "--part",
            "src|Src|src/lib.rs|",
            "--part",
            "docs|Docs|docs.md|",
        ],
    );
    let (first, _) = launch_worker(&ctx, &a);
    let second = launch_named(&ctx, &b, "worker", "next").unwrap();
    assert_eq!(second["queued_parts"], json!(["src"]));
    assert_eq!(second["tasks"].as_array().unwrap().len(), 1);
    assert_eq!(second["tasks"][0]["part"], "docs");
    assert_eq!(show_plan(&ctx, &b)["queued_parts"], json!(["src"]));

    set_task_field(&ctx, &first, "state", "DONE");
    let next = plan_id(&ctx, &["--file", "src/lib.rs"]);
    assert!(launch_named(&ctx, &next, "worker", "released").is_ok());
}
