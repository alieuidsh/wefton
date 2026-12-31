use super::*;

#[test]
fn pmg38_invalid_graph() {
    let root = test_root("graph");
    let ctx = test_context(&root);
    seed_catalog(&ctx);
    for (left, right) in [
        ("a|A|a|missing", "b|B|b|"),
        ("a|A|a|a", "b|B|b|"),
        ("a|A|a|b", "b|B|b|a"),
        ("a|A|a|", " a |B|b|"),
    ] {
        let err = run_dispatch(
            &ctx,
            &[
                "plan",
                "--project",
                TEST_PROJECT,
                "--actor",
                "human:test",
                "--goal",
                "goal: fix\nacceptance: test\nconstraints: local\n",
                "--part",
                left,
                "--part",
                right,
                "--json",
            ],
        )
        .expect_err("invalid graph was persisted");
        assert!(
            err.message.contains('a') && err.message.contains('/'),
            "{err:?}"
        );
        assert!(!super::super::plans_path(&ctx).exists());
    }
    let plan = plan_json_output(&ctx, &["--part", "b|B|b|a", "--part", "a|A|a|"]);
    assert_eq!(plan["slices"], json!(["a", "b"]));
}

#[test]
fn pmg38_scope_identity() {
    let root = test_root("scope");
    let ctx = test_context(&root);
    seed_catalog(&ctx);
    for alias in ["src/./lib.rs", "src//lib.rs", "./src/lib.rs", r"src\lib.rs"] {
        let plan = plan_json_output(
            &ctx,
            &[
                "--file",
                "src/lib.rs",
                "--file",
                alias,
                "--part",
                "a|A|src/lib.rs|",
                "--inflight-file",
                alias,
            ],
        );
        assert_eq!(plan["queued_parts"], json!(["a"]), "{alias}");
        assert_eq!(plan["tier"], "T2");
        assert_eq!(plan["parts"].as_array().unwrap().len(), 1);
    }
    for other in ["src/Lib.rs", "src2"] {
        let plan = plan_json_output(&ctx, &["--file", "src/lib.rs", "--inflight-file", other]);
        assert_eq!(plan["runnable_parts"], json!(["main"]));
    }
    for invalid in ["../other", "src/../other", "/tmp/other", "C:/other", "."] {
        assert!(
            run_dispatch(
                &ctx,
                &[
                    "plan",
                    "--project",
                    TEST_PROJECT,
                    "--actor",
                    "human:test",
                    "--goal",
                    "goal: fix\nacceptance: test\nconstraints: local\n",
                    "--file",
                    invalid
                ]
            )
            .is_err()
        );
    }
}

#[test]
fn tierflag_plan_uses_caller_tier_without_inferring_from_the_brief() {
    let root = test_root("tier");
    let ctx = test_context(&root);
    seed_catalog(&ctx);
    for (goal, chosen, expected) in [
        ("delete a token schema", None, "T2"),
        ("cross-crate fix", Some("T3"), "T3"),
        ("cross crate fix", Some("T3"), "T3"),
        ("修正登入權限檢查", Some("T3"), "T3"),
        ("delete a token schema", Some("T0"), "T0"),
    ] {
        let brief = format!("goal: {goal}\nacceptance: test\nconstraints: local");
        let mut args = vec![
            "plan",
            "--project",
            TEST_PROJECT,
            "--actor",
            "human:test",
            "--goal",
            &brief,
            "--file",
            "crates/a/lib.rs",
            "--file",
            "crates/b/lib.rs",
            "--json",
        ];
        if let Some(tier) = chosen {
            args.extend(["--tier", tier]);
        }
        let plan = call(&ctx, &args);
        assert_eq!(plan["tier"], expected);
        let saved = super::super::find_plan(&ctx, plan["plan_id"].as_str().unwrap()).unwrap();
        assert_eq!(saved.tier, expected);
        if expected == "T3" {
            assert_eq!(plan["wall_clock_minutes"], 240);
            assert_eq!(plan["status"], "routed", "{plan}");
        }
    }
}

#[test]
fn tampered_plan_goal_refused_brief_hash_mismatch() {
    let (_root, ctx) = project("tampered");
    let id = plan_id(&ctx, &["--file", "a"]);
    let mut plan = super::super::find_plan(&ctx, &id).unwrap();
    plan.goal.push_str("annotation");
    super::super::save_plan(&ctx, &plan).unwrap();
    assert_launch_refused(&ctx, &id, "brief_hash_mismatch", None);
}

#[test]
fn incomplete_plan_and_launch_refused_before_writes() {
    let (root, ctx) = project("missing");
    let audit = || std::fs::read(root.join("audit.log")).unwrap_or_default();
    let before = audit();
    for (goal, reason) in [
        ("plain", "brief_missing_goal"),
        (
            "goal: build\nconstraints: local",
            "brief_missing_acceptance",
        ),
        ("goal: build\nacceptance: pass", "brief_missing_constraints"),
        ("\u{feff}goal: build", "brief_has_bom"),
    ] {
        let mut args = vec![
            "plan",
            "--actor",
            "human:test",
            "--project",
            TEST_PROJECT,
            "--goal",
            goal,
        ];
        for _ in 0..2 {
            let error = run_dispatch(&ctx, &args).unwrap_err();
            assert_eq!(error.details["reason"], JsonValue::String(reason.into()));
            assert!(!super::super::plans_path(&ctx).exists());
            assert_eq!(audit(), before);
            args.push("--json");
        }
    }
    let id = plan_id(&ctx, &["--file", "a"]);
    let mut plan = super::super::find_plan(&ctx, &id).unwrap();
    plan.brief_sha256 = None;
    super::super::save_plan(&ctx, &plan).unwrap();
    assert_launch_refused(&ctx, &id, "brief_original_unprovable", None);
    plan.goal = "goal: build\nconstraints: local".into();
    plan.brief_sha256 = Some(wefton_foundation::sha256_hex(plan.goal.as_bytes()));
    super::super::save_plan(&ctx, &plan).unwrap();
    assert_launch_refused(&ctx, &id, "brief_missing_acceptance", None);
}

/// Cross-vendor review: with a single vendor set up and the vendor
/// question unanswered, the work is planned and only the review waits,
/// naming the question and the commands that answer it. The leader's
/// yes (through the real `settings set` command) routes a same-vendor
/// reviewer and says so; the leader's no holds the review with its
/// reason.
#[test]
fn single_vendor_plan_waits_for_the_answer() {
    use wefton_state_ports::store::InsertRecord;
    let root = test_root("fallback");
    let ctx = test_context(&root);
    let data = &ctx.data_dir;
    std::fs::create_dir_all(data.join("runtimes")).unwrap();
    std::fs::write(
        data.join("runtimes/registry.json"),
        r#"{"version":1,"runtimes":[{"id":"github.copilot","state":"READY"}]}"#,
    )
    .unwrap();
    let text = |value: &str| JsonValue::String(value.into());
    let entry = |cli: &str, model: &str, efforts: &[&str]| {
        JsonValue::Object(std::collections::BTreeMap::from([
            ("cli".into(), text(cli)),
            ("model".into(), text(model)),
            (
                "efforts".into(),
                JsonValue::Array(efforts.iter().map(|e| text(e)).collect()),
            ),
        ]))
    };
    crate::n01_commands::imp::with_services(&ctx, None, |set, _handles| {
        let (state, _execution) = crate::n01_commands::imp::inputs_of(set)?;
        let store = state.state.store();
        store.insert(
            "projects",
            &InsertRecord {
                id: TEST_PROJECT.into(),
                fields: std::collections::BTreeMap::from([
                    ("name".into(), text("dispatch-test")),
                    ("createdAt".into(), text("2026-01-01T00:00:00.000Z")),
                ]),
            },
        )?;
        store.insert(
            "model-policy",
            &InsertRecord {
                id: "policy".into(),
                fields: std::collections::BTreeMap::from([(
                    "catalog".into(),
                    JsonValue::Array(vec![
                        entry("github.copilot", "gemini-4-hydrogen", &["low", "high"]),
                        entry("github.copilot", "gemini-4-vapor", &["low", "high"]),
                    ]),
                )]),
            },
        )?;
        Ok(())
    })
    .unwrap();
    // Unanswered: the work is planned, only the review waits.
    let plan = plan_json_output(&ctx, &[]);
    assert_eq!(plan["status"], "routed", "{plan}");
    assert_eq!(plan["worker"]["runtime"], "github.copilot");
    assert_eq!(plan["reviewer"]["runtime"], "", "{plan}");
    assert_eq!(plan["reviewer"]["model"], "", "{plan}");
    assert_eq!(plan["reviewer_same_vendor_fallback"], false);
    let reason = plan["reviewer"]["reason"].as_str().unwrap_or_default();
    for needle in [
        "may a vendor review its own work",
        "wefton settings set review.diversity prefer",
        "wefton login",
        "not independent",
        "可否由同廠商審查自己的工作",
    ] {
        assert!(reason.contains(needle), "question not named: {reason}");
    }
    // Yes, through the real command: a same-vendor reviewer routes,
    // another model than the worker's, and says so.
    let answer = answer_diversity(&ctx, "off");
    assert!(answer.contains("review.diversity"), "{answer}");
    let plan = plan_json_output(&ctx, &[]);
    assert_eq!(plan["status"], "routed", "{plan}");
    assert_eq!(plan["worker"]["runtime"], "github.copilot");
    assert_eq!(plan["reviewer"]["runtime"], "github.copilot");
    assert_ne!(
        plan["reviewer"]["model"], plan["worker"]["model"],
        "another model reviews: {plan}"
    );
    assert_eq!(plan["reviewer_same_vendor_fallback"], true);
    let reason = plan["reviewer"]["reason"].as_str().unwrap_or_default();
    assert!(
        reason.contains("same-vendor") || reason.contains("同廠商"),
        "fallback not announced: {reason}"
    );
    assert!(
        !reason.contains("cross-vendor") && !reason.contains("cross_vendor"),
        "same-vendor plan must not claim cross-vendor: {reason}"
    );
    // No, through the real command: the review is held with its reason.
    answer_diversity(&ctx, "require");
    let plan = plan_json_output(&ctx, &[]);
    assert_eq!(plan["status"], "routed", "{plan}");
    assert_eq!(plan["reviewer"]["model"], "", "{plan}");
    let reason = plan["reviewer"]["reason"].as_str().unwrap_or_default();
    assert!(reason.contains("review held"), "{reason}");
    assert!(reason.contains("review.diversity=require"), "{reason}");
}

/// Vendors x answers x tiers through the real `dispatch plan`
/// command: every vendor alone, the worker always routes; the review
/// waits unanswered, routes same-vendor (another model) on yes, and
/// holds on no. Each vendor serves one maker here, so the answer
/// always decides; cross-maker catalogs are covered at the rules
/// level.
#[test]
fn dispatch_plan_vendor_answer_table() {
    let vendors = [
        ("openai.codex", ["gpt-6.3-astra", "gpt-6.1-terra"]),
        ("xai.grok", ["grok-4.7", "grok-4.6"]),
        ("meta.muse", ["muse-spark-1.3", "muse-ember-1.1"]),
        ("github.copilot", ["gpt-6.1", "gpt-6"]),
        ("google.agy", ["gemini-4-neon", "gemini-4-carbon"]),
        ("pi.pi", ["local", "review"]),
    ];
    // One thread per vendor: each owns its temp project, so the six
    // answer tables run side by side with the same assertions.
    std::thread::scope(|scope| {
        for (runtime, models) in vendors {
            scope.spawn(move || {
                vendor_answer_table(runtime, &models);
            });
        }
    });
}

/// One vendor's answers-by-tier table, through the real `dispatch plan`
/// command: alone, the worker always routes; the review waits unanswered,
/// routes same-vendor (another model) on yes, and holds on no.
fn vendor_answer_table(runtime: &str, models: &[&str; 2]) {
    let tag = runtime.replace('.', "-");
    let (_root, ctx) = project(&format!("answer-table-{tag}"));
    seed_lone_vendor(
        &ctx,
        runtime,
        &[
            (models[0], &["low", "high"][..]),
            (models[1], &["low", "high"][..]),
        ],
    );
    let plan_for = |tier: &str| plan_json_output(&ctx, &["--tier", tier, "--file", "src/lib.rs"]);
    if runtime == "pi.pi" {
        let denied = plan_for("T1");
        assert_eq!(denied["status"], "hold", "{denied}");
        assert_eq!(denied["worker"]["runtime"], "", "{denied}");
        std::fs::write(
            ctx.data_dir.join("context.json"),
            br#"{"answers":{"allowApiKeyModels":"on"}}"#,
        )
        .unwrap();
    }
    for tier in ["T1", "T2", "T3"] {
        // Unanswered: the work routes, only the review waits.
        let plan = plan_for(tier);
        assert_eq!(plan["tier"], tier, "{runtime} {tier} tier");
        assert_eq!(plan["status"], "routed", "{runtime} {tier}: {plan}");
        assert_eq!(plan["worker"]["runtime"], runtime, "{runtime} {tier}");
        assert_eq!(plan["reviewer"]["model"], "", "{runtime} {tier}: {plan}");
        let reason = plan["reviewer"]["reason"].as_str().unwrap_or_default();
        for needle in [
            "may a vendor review its own work",
            "wefton settings set review.diversity prefer",
            "wefton login",
            "not independent",
        ] {
            assert!(reason.contains(needle), "{runtime} {tier}: {reason}");
        }
        // Yes: another model of the same vendor reviews, announced.
        set_diversity(&ctx, "prefer");
        let plan = plan_for(tier);
        assert_eq!(plan["tier"], tier, "{runtime} {tier} tier");
        assert_eq!(plan["status"], "routed", "{runtime} {tier}: {plan}");
        assert_eq!(plan["reviewer"]["runtime"], runtime, "{runtime} {tier}");
        assert_ne!(
            plan["reviewer"]["model"].as_str().unwrap_or_default(),
            plan["worker"]["model"].as_str().unwrap_or_default(),
            "{runtime} {tier}: another model reviews: {plan}"
        );
        assert_eq!(plan["reviewer_same_vendor_fallback"], true, "{plan}");
        let reason = plan["reviewer"]["reason"].as_str().unwrap_or_default();
        assert!(reason.contains("same-vendor"), "{runtime} {tier}: {reason}");
        assert!(
            !reason.contains("cross-vendor") && !reason.contains("cross_vendor"),
            "{runtime} {tier}: same-vendor plan must not claim cross-vendor: {reason}"
        );
        // No: the review is held with its reason.
        set_diversity(&ctx, "require");
        let plan = plan_for(tier);
        assert_eq!(plan["tier"], tier, "{runtime} {tier} tier");
        assert_eq!(plan["status"], "routed", "{runtime} {tier}: {plan}");
        assert_eq!(plan["reviewer"]["model"], "", "{runtime} {tier}: {plan}");
        let reason = plan["reviewer"]["reason"].as_str().unwrap_or_default();
        assert!(reason.contains("review held"), "{runtime} {tier}: {reason}");
        assert!(
            reason.contains("review.diversity=require"),
            "{runtime} {tier}: {reason}"
        );
        // Back to unanswered for the next tier (`auto` asks;
        // `prefer` is the leader's yes).
        set_diversity(&ctx, "auto");
    }
}

/// Cross-vendor review: with two vendors ready, the reviewer comes
/// from the vendor that did not write the work.
#[test]
fn two_vendor_plan_reviews_cross_vendor() {
    let root = test_root("cross");
    let ctx = test_context(&root);
    seed_catalog(&ctx);
    let plan = plan_json_output(&ctx, &[]);
    let worker = plan["worker"]["runtime"].as_str().unwrap_or_default();
    let reviewer = plan["reviewer"]["runtime"].as_str().unwrap_or_default();
    assert_ne!(worker, reviewer, "same-vendor review: {plan}");
    assert_eq!(plan["reviewer_same_vendor_fallback"], false);
}

/// A6/T16-light: the catalog offers ember (light), spark (main) and
/// wonder (top) on muse, and the launch serves every row: each tier
/// routes its own class with its preferred level, no hold, no
/// main-model fallback.
#[test]
fn plan_routes_each_tier_to_its_launchable_class() {
    let (_root, ctx) = project("main-model");
    seed_muse_only_catalog(&ctx);
    // Unanswered, the T2 review waits while the worker routes.
    let t2 = plan_json_output(&ctx, &["--tier", "T2", "--file", "a.rs", "--file", "b.rs"]);
    assert_eq!(t2["tier"], "T2", "{t2}");
    assert_eq!(t2["worker"]["model"], "muse-spark-1.3", "{t2}");
    assert_eq!(t2["worker"]["effort"], "high", "{t2}");
    assert_eq!(t2["reviewer"]["model"], "", "{t2}");
    assert_eq!(t2["reviewer_same_vendor_fallback"], false, "{t2}");
    // With the leader's yes, the same-vendor reviewer routes.
    set_diversity(&ctx, "prefer");
    let t2 = plan_json_output(&ctx, &["--tier", "T2", "--file", "a.rs", "--file", "b.rs"]);
    assert_eq!(t2["tier"], "T2", "{t2}");
    assert_eq!(t2["worker"]["model"], "muse-spark-1.3", "{t2}");
    assert_eq!(t2["worker"]["effort"], "high", "{t2}");
    assert_eq!(t2["reviewer"]["model"], "muse-spark-1.3", "{t2}");
    assert_eq!(t2["reviewer_same_vendor_fallback"], true, "{t2}");
    let t3 = call(
        &ctx,
        &[
            "plan",
            "--project",
            TEST_PROJECT,
            "--actor",
            "human:test",
            "--goal",
            "goal: fix the auth hole\nacceptance: test\nconstraints: local",
            "--tier",
            "T3",
            "--file",
            "lib.rs",
            "--json",
        ],
    );
    assert_eq!(t3["tier"], "T3", "{t3}");
    assert_eq!(t3["worker"]["model"], "muse-wonder-1.0", "{t3}");
    assert_eq!(t3["worker"]["effort"], "high", "{t3}");
    let reason = t3["worker"]["reason"].as_str().unwrap_or_default();
    assert!(
        !reason.contains("main model") && !reason.contains("主要模型"),
        "no fallback expected: {reason}"
    );
    let t1 = plan_json_output(&ctx, &["--tier", "T1", "--file", "src/lib.rs"]);
    assert_eq!(t1["tier"], "T1", "{t1}");
    assert_ne!(t1["status"], "hold", "{t1}");
    assert_eq!(t1["worker"]["model"], "muse-ember-1.1", "{t1}");
    assert_eq!(t1["worker"]["effort"], "low", "{t1}");
}

/// The same-vendor fallback lands on the audit trail, not
/// only in the plan JSON; a review that waits for the leader's answer
/// is audited the same way.
#[test]
fn same_vendor_fallback_is_audited() {
    let (root, ctx) = project("fallback-audit");
    codex_only_registry(&ctx);
    let plan = plan_json_output(&ctx, &["--file", "src/lib.rs"]);
    assert_eq!(plan["reviewer_same_vendor_fallback"], false, "{plan}");
    assert_eq!(plan["reviewer"]["model"], "", "{plan}");
    assert!(
        std::fs::read_to_string(root.join("audit.log"))
            .unwrap()
            .contains("dispatch.route.reviewer_waits_for_answer"),
        "wait audited"
    );
    set_diversity(&ctx, "prefer");
    let plan = plan_json_output(&ctx, &["--file", "src/lib.rs"]);
    assert_eq!(plan["reviewer_same_vendor_fallback"], true, "{plan}");
    assert!(
        std::fs::read_to_string(root.join("audit.log"))
            .unwrap()
            .contains("dispatch.route.same_vendor_fallback"),
        "fallback audited"
    );
}

fn seed_muse_only_catalog(context: &GlobalContext) {
    std::fs::write(
        context.data_dir.join("runtimes/registry.json"),
        r#"{"version":1,"runtimes":[{"id":"meta.muse","state":"READY"}]}"#,
    )
    .unwrap();
    let text = |value: &str| JsonValue::String(value.into());
    let entry = |model: &str, efforts: &[&str], tier: &str| {
        JsonValue::Object(std::collections::BTreeMap::from([
            ("cli".into(), text("meta.muse")),
            ("model".into(), text(model)),
            (
                "efforts".into(),
                JsonValue::Array(efforts.iter().map(|e| text(e)).collect()),
            ),
            (
                "tier_override".into(),
                JsonValue::Object(std::collections::BTreeMap::from([
                    ("tier".into(), text(tier)),
                    ("actor".into(), text("human:test")),
                    ("changed_at".into(), text("2026-12-26T00:00:00.000Z")),
                    ("reason".into(), text("seed")),
                    (
                        "policy_revision".into(),
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
                    ),
                    ("event_id".into(), text("seed-1")),
                ])),
            ),
        ]))
    };
    with_services(context, None, |set, _handles| {
        let (state, _execution) = crate::n01_commands::imp::inputs_of(set)?;
        let store = state.state.store();
        let policy = store.get("model-policy", "policy")?.expect("policy exists");
        let mut fields = policy.fields.clone();
        fields.insert(
            "catalog".into(),
            JsonValue::Array(vec![
                entry("muse-ember-1.1", &["low", "high"], "light"),
                entry("muse-spark-1.3", &["high"], "working"),
                entry("muse-wonder-1.0", &["high", "ultra"], "top"),
            ]),
        );
        store.update("model-policy", "policy", Some(policy.version), &mut |_| {
            Ok(Some(wefton_state_ports::store::StoredRecord {
                id: "policy".into(),
                version: policy.version,
                fields: fields.clone(),
            }))
        })?;
        Ok(())
    })
    .unwrap();
}
