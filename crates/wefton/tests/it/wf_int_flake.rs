use super::*;
const TASK_FLAKE_1: &str = "task_f1000000000000000000000000000001";
const TASK_FLAKE_2: &str = "task_f2000000000000000000000000000002";

#[test]
fn real_iso_int_r3_scoped_flake_waiver_per_check_and_tip() {
    // Part 1: Flaky check fails on attempt 1, passes on attempt 2 -> scoped `flake_passed`
    // only for that check and tip; stable check stays `passed`.
    let fixture = Fixture::new(json!({
        "required_checks": ["flaky", "stable"],
        "sandbox_checks": {
            "flaky": {"argv": ["sh", "./flaky.sh"], "wall_s": 30},
            "stable": {"argv": ["sh", "./stable.sh"], "wall_s": 30}
        }
    }));
    // Inject a transient failure only into the first running sandbox.
    // Both attempts start from the same source tree.
    fs::write(
        fixture.repo.join("flaky.sh"),
        r#"#!/bin/sh
echo 1 > .flaky-running
i=0
while [ "$i" -lt 150000 ]; do
    [ -f .flaky-running ] || exit 1
    i=$((i+1))
done
exit 0
"#,
    )
    .unwrap();
    fs::write(fixture.repo.join("stable.sh"), "#!/bin/sh\nexit 0\n").unwrap();
    fixture.git_repo(&["add", "--all"]);
    fixture.git_repo(&["commit", "--message", "add flaky and stable checks"]);
    let main_base = fixture.git_repo(&["rev-parse", "main"]);
    let fixture = Fixture {
        base: main_base,
        ..fixture
    };
    fixture.init_sandbox();

    fixture.make_passed_task(
        TASK_FLAKE_1,
        "agent_r3_flake_w1",
        "worker-flake-1",
        &[("f1.txt", "flake feature\n".into())],
    );
    let plan = parse_json(&fixture.op(&json!({
        "v": 1, "op": "plan", "expectMain": fixture.base, "key": "flake-plan-1"
    })));
    assert_eq!(plan["reason"], "batch_planned", "{plan}");
    let batch = plan["batch"].as_str().unwrap().to_string();
    let version = plan["version"].as_u64().unwrap();

    let tmp_watch = fixture.data.join("tmp");
    let files = fixture.git_repo(&["ls-files"]) + "\nf1.txt";
    let digest = move |dir: &Path| {
        let mut data = Vec::new();
        for name in files.lines() {
            let contents = fs::read(dir.join(name)).unwrap();
            data.extend_from_slice(&(contents.len() as u64).to_be_bytes());
            data.extend(contents);
        }
        wefton_foundation::sha256_hex(&data)
    };
    let source = digest(
        &fixture
            .data
            .join("worktrees")
            .join(PROJECT)
            .join("worker-flake-1"),
    );
    let watcher = std::thread::spawn(move || {
        let mut seen = std::collections::BTreeSet::new();
        let start = std::time::Instant::now();
        while seen.len() < 2 {
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "missing check attempt"
            );
            if let Ok(entries) = fs::read_dir(&tmp_watch) {
                for copy in entries.flatten().map(|e| e.path()) {
                    if copy.join(".flaky-running").exists() && seen.insert(copy.clone()) {
                        assert!(
                            !copy
                                .file_name()
                                .unwrap()
                                .to_string_lossy()
                                .starts_with("wefton-integrate-")
                        );
                        assert_eq!(digest(&copy), source);
                        if seen.len() == 1 {
                            fs::remove_file(copy.join(".flaky-running")).unwrap();
                        }
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    });
    let run_out = fixture.op(&json!({
        "v": 1, "op": "run", "batch": batch, "version": version, "key": "flake-run-1"
    }));
    watcher.join().unwrap();
    assert!(
        run_out.status.success(),
        "flaky retry pass should succeed: {}",
        transcript(&run_out)
    );
    let run = parse_json(&run_out);
    assert_eq!(run["reason"], "batch_ready", "{run}");
    let tip1 = run["tip"].as_str().unwrap().to_string();

    let checks = run["checks"].as_array().expect("run must return checks");
    let flaky_ev = checks.iter().find(|c| c["id"] == "flaky").unwrap();
    assert_eq!(flaky_ev["outcome"], "flake_passed", "{run}");
    assert_eq!(flaky_ev["attempts"], 2, "{run}");
    assert_eq!(
        flaky_ev["tip"], tip1,
        "flake_passed must be scoped to exact tip: {run}"
    );
    assert_eq!(flaky_ev["waivedForTip"], tip1, "{run}");

    let stable_ev = checks.iter().find(|c| c["id"] == "stable").unwrap();
    assert_eq!(stable_ev["outcome"], "passed", "{run}");
    assert_eq!(stable_ev["attempts"], 1, "{run}");

    let waivers = run["flakeWaivers"]
        .as_array()
        .expect("run must return flakeWaivers");
    assert_eq!(
        waivers.len(),
        1,
        "waiver must be recorded only for the flaky check: {run}"
    );
    assert_eq!(waivers[0]["id"], "flaky");
    assert_eq!(waivers[0]["tip"], tip1);

    // Status exposes the scoped flake waiver.
    let status = parse_json(&fixture.op(&json!({"v": 1, "op": "status", "batch": batch})));
    assert_eq!(
        status["flakeWaivers"].as_array().map(|a| a.len()),
        Some(1),
        "status must surface scoped flakeWaivers: {status}"
    );
    assert_eq!(status["flakeWaivers"][0]["tip"], tip1);

    // A flake_passed waiver from a DIFFERENT tip must NOT authorize promotion of tip1.
    let mut stored_batch = fixture
        .project
        .get("integration-batches", &batch)
        .unwrap()
        .unwrap();
    let batch_v = stored_batch.version;
    let fake_tip = "1111111111111111111111111111111111111111";
    if let Some(JsonValue::Array(items)) = stored_batch.fields.get_mut("checks") {
        for item in items.iter_mut() {
            if let JsonValue::Object(obj) = item
                && obj.get("id") == Some(&JsonValue::String("flaky".into()))
            {
                obj.insert("tip".into(), JsonValue::String(fake_tip.into()));
                obj.insert("waivedForTip".into(), JsonValue::String(fake_tip.into()));
            }
        }
    }
    let tampered_checks = stored_batch.fields.get("checks").cloned().unwrap();
    fixture
        .project
        .update("integration-batches", &batch, Some(batch_v), &mut |rec| {
            rec.fields.insert("checks".into(), tampered_checks.clone());
            Ok(Some(rec.clone()))
        })
        .unwrap();
    fixture.git_repo(&["checkout", "--detach", "HEAD"]);
    let bad_promote = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args([
            "review",
            "promote",
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
            "--batch",
            &batch,
            "--expect-main",
            &fixture.base,
            "--version",
            &(batch_v + 1).to_string(),
            "--expect-tip",
            &tip1,
            "--data-dir",
        ])
        .arg(&fixture.data)
        .env_remove("META_API_KEY")
        .output()
        .unwrap();
    assert!(
        !bad_promote.status.success(),
        "stale-tip flake_passed waiver must never authorize promotion: {}",
        transcript(&bad_promote)
    );

    // Part 2: A second failure of the same check is a real failure (never waived).
    let fixture2 = Fixture::new(json!({
        "required_checks": ["always-fail"],
        "sandbox_checks": {
            "always-fail": {"argv": ["sh", "./fail.sh"], "wall_s": 30}
        }
    }));
    fs::write(fixture2.repo.join("fail.sh"), "#!/bin/sh\nexit 1\n").unwrap();
    fixture2.git_repo(&["add", "--all"]);
    fixture2.git_repo(&["commit", "--message", "add always-failing check"]);
    let base2 = fixture2.git_repo(&["rev-parse", "main"]);
    let fixture2 = Fixture {
        base: base2,
        ..fixture2
    };
    fixture2.init_sandbox();
    fixture2.make_passed_task(
        TASK_FLAKE_2,
        "agent_r3_flake_w2",
        "worker-flake-2",
        &[("f2.txt", "failing change\n".into())],
    );
    let plan2 = parse_json(&fixture2.op(&json!({
        "v": 1, "op": "plan", "expectMain": fixture2.base, "key": "flake-plan-2"
    })));
    let batch2 = plan2["batch"].as_str().unwrap().to_string();
    let v2 = plan2["version"].as_u64().unwrap();
    let run2 = fixture2.op(&json!({
        "v": 1, "op": "run", "batch": batch2, "version": v2, "key": "flake-run-2"
    }));
    assert!(!run2.status.success(), "double failure must fail the gate");
    let body2 = parse_json(&run2);
    assert_eq!(body2["reason"], "batch_gate_failed", "{body2}");
    let checks2 = body2["checks"]
        .as_array()
        .expect("failed run must return checks");
    assert_eq!(checks2[0]["id"], "always-fail");
    assert_eq!(checks2[0]["outcome"], "failed");
    assert_eq!(checks2[0]["attempts"], 2);
    assert_eq!(body2["flakeWaivers"].as_array().unwrap().len(), 0);
}
