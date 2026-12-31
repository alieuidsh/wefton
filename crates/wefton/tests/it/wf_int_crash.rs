use super::*;
const TASK_CRASH_1: &str = "task_e1000000000000000000000000000001";
const TASK_CRASH_2: &str = "task_e2000000000000000000000000000002";

#[test]
fn real_iso_task_promote_retry_after_post_cas_crash_says_already_promoted() {
    let fixture = Fixture::new(json!({
        "required_checks": ["test"],
        "sandbox_checks": {
            "test": {"argv": ["sh", "./test.sh"], "wall_s": 30}
        }
    }));
    fs::write(fixture.repo.join("test.sh"), "#!/bin/sh\nexit 0\n").unwrap();
    fixture.git_repo(&["add", "--all"]);
    fixture.git_repo(&["commit", "--message", "add passing gate"]);
    let main_base = fixture.git_repo(&["rev-parse", "main"]);
    let fixture = Fixture {
        base: main_base,
        ..fixture
    };
    fixture.init_sandbox();
    fixture.make_passed_task(
        TASK_CRASH_1,
        "agent_r3_crashretry_w1",
        "worker-crash-retry-1",
        &[("r1.txt", "retry commit 1\n".into())],
    );
    waive_members_for_promote(&fixture, &[TASK_CRASH_1]);
    fixture.git_repo(&["checkout", "--detach", "HEAD"]);

    // A PATH `git` shim that lets the promote CAS land, then hangs so the
    // test can SIGKILL the real `wefton` after refs/heads/main moved but
    // before the promoted record was persisted.
    let shim_dir = fixture._dir.path().join("shim");
    // Inside the repository (outside `.git`, ignored via info/exclude): the
    // confined shim sees its own folder read-only, and Wall 2 keeps `.git`
    // restricted to plain git data.
    let markers_dir = fixture.repo.canonicalize().unwrap().join(".shim-markers");
    let exclude = fixture.repo.join(".git/info/exclude");
    fs::create_dir_all(exclude.parent().unwrap()).unwrap();
    {
        use std::io::Write as _;
        let mut ef = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&exclude)
            .unwrap();
        writeln!(ef, ".shim-markers").unwrap();
    }
    fs::create_dir_all(&shim_dir).unwrap();
    fs::create_dir_all(&markers_dir).unwrap();
    let shim_script = format!(
        r#"#!/bin/sh
MARKERS="{}"
hold() {{
  exec 9>"$MARKERS/lock-$1"
  flock -x 9 || exit 1
  touch "$MARKERS/hit-$1"
  n=0
  while [ -d "$MARKERS" ] && [ ! -f "$MARKERS/release-$1" ] && [ "$n" -lt 6000 ]; do sleep 0.1; n=$((n + 1)); done
}}
if [ -f "$MARKERS/arm-promote-after" ] && printf '%s\n' "$@" | grep -qx 'update-ref' && printf '%s\n' "$@" | grep -qx -- '--stdin'; then
  rm -f "$MARKERS/arm-promote-after"
  "/usr/bin/git" "$@"
  rc=$?
  hold promote-after
  exit $rc
fi
exec "/usr/bin/git" "$@"
"#,
        markers_dir.display()
    );
    wefton_testkit::exec_fixture::write_executable(
        &shim_dir.join("git"),
        shim_script.as_bytes(),
        0o755,
    )
    .unwrap();
    let shim_path = format!(
        "{}:{}",
        shim_dir.display(),
        std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into())
    );

    let promote_args = [
        "review",
        "promote",
        "--project",
        PROJECT,
        "--actor",
        HUMAN,
        "--task",
        TASK_CRASH_1,
        "--expect-main",
        fixture.base.as_str(),
        "--data-dir",
    ];
    fs::write(markers_dir.join("arm-promote-after"), "1").unwrap();
    let mut killed = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args(promote_args)
        .arg(&fixture.data)
        .env("PATH", &shim_path)
        .env_remove("META_API_KEY")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    assert!(
        wait_for_file(
            &markers_dir.join("hit-promote-after"),
            Duration::from_secs(120)
        ),
        "expected task promote to complete CAS before kill"
    );
    assert!(killed.id() > 1);
    killed.kill().unwrap();
    let _ = killed.wait().unwrap();
    release_shim(&markers_dir, "promote-after");
    assert_ne!(
        fixture.git_repo(&["rev-parse", "refs/heads/main"]),
        fixture.base,
        "main must have moved past the CAS"
    );
    // The crash hit before the record landed: the batch is still publishing.
    let single = JsonValue::Array(vec![JsonValue::String(TASK_CRASH_1.into())]);
    let batches = fixture
        .project
        .list("integration-batches", &|row| {
            row.fields.get("projectId") == Some(&JsonValue::String(PROJECT.into()))
                && row.fields.get("members") == Some(&single)
        })
        .unwrap();
    assert_eq!(batches.len(), 1, "one batch of one must exist");
    assert_eq!(
        batches[0].fields.get("state"),
        Some(&JsonValue::String("publishing".into())),
        "batch must still be publishing after the post-CAS crash"
    );

    // The same command again says already promoted instead of wedging.
    let retry = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args(promote_args)
        .arg(&fixture.data)
        .env_remove("META_API_KEY")
        .output()
        .unwrap();
    assert!(
        retry.status.success(),
        "post-CAS task-promote retry must succeed: {}",
        transcript(&retry)
    );
    let text = transcript(&retry);
    assert!(
        text.contains("already promoted"),
        "retry must say already promoted: {text}"
    );

    // Record and ref agree: promoted, queue empty, commit landed exactly once.
    let batches = fixture
        .project
        .list("integration-batches", &|row| {
            row.fields.get("projectId") == Some(&JsonValue::String(PROJECT.into()))
                && row.fields.get("members") == Some(&single)
        })
        .unwrap();
    assert_eq!(
        batches[0].fields.get("state"),
        Some(&JsonValue::String("promoted".into()))
    );
    assert!(
        fixture
            .project
            .get("integration-queue", TASK_CRASH_1)
            .unwrap()
            .is_none(),
        "queue must be empty after reconciliation"
    );
    let log = fixture.git_repo(&["log", "--format=%s", "refs/heads/main"]);
    assert_eq!(
        log.lines().filter(|l| *l == "edit r1.txt").count(),
        1,
        "r1.txt commit must appear exactly once:\n{log}"
    );
}

fn wait_for_file(path: &Path, timeout: Duration) -> bool {
    let start = std::time::Instant::now();
    while start.elapsed() < timeout {
        if path.exists() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

fn release_shim(dir: &Path, point: &str) {
    fs::write(dir.join(format!("release-{point}")), b"release").unwrap();
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(dir.join(format!("lock-{point}")))
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        match rustix::fs::flock(&lock, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => break,
            Err(rustix::io::Errno::WOULDBLOCK | rustix::io::Errno::INTR) => {
                assert!(
                    std::time::Instant::now() < deadline,
                    "git shim did not leave {point}"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("cannot check git shim lock for {point}: {error}"),
        }
    }
}

fn wait_for_gate(dir: &Path) -> std::path::PathBuf {
    let start = std::time::Instant::now();
    while start.elapsed() < Duration::from_secs(60) {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.join(".gate-running").exists() && !path.join(".gate-release").exists() {
                    return path;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("expected gate check to start")
}

#[test]
fn real_iso_int_r3_batch_crash_recovery_plan_gate_promote() {
    let fixture = Fixture::new(json!({
        "required_checks": ["test"],
        "sandbox_checks": {
            "test": {"argv": ["sh", "./test.sh"], "wall_s": 120}
        }
    }));
    // Only shell builtins are available. The sandbox timeout bounds the wait.
    // Keep the gate running until the test has observed it and killed the host.
    fs::write(
        fixture.repo.join("test.sh"),
        "#!/bin/sh\necho running > .gate-running\nwhile [ ! -f .gate-release ]; do :; done\n",
    )
    .unwrap();
    fixture.git_repo(&["add", "--all"]);
    fixture.git_repo(&["commit", "--message", "add crash test gate"]);
    let main_base = fixture.git_repo(&["rev-parse", "main"]);
    let fixture = Fixture {
        base: main_base,
        ..fixture
    };
    fixture.init_sandbox();

    fixture.make_passed_task(
        TASK_CRASH_1,
        "agent_r3_crash_w1",
        "worker-crash-1",
        &[("c1.txt", "crash commit 1\n".into())],
    );
    fixture.make_passed_task(
        TASK_CRASH_2,
        "agent_r3_crash_w2",
        "worker-crash-2",
        &[("c2.txt", "crash commit 2\n".into())],
    );
    waive_members_for_promote(&fixture, &[TASK_CRASH_1, TASK_CRASH_2]);

    // Prepare a real PATH `git` wrapper script that delegates to `/usr/bin/git`
    // and can pause at exact durable points so the test can SIGKILL the real
    // `wefton` process mid-plan and mid-promote (both before and after CAS).
    let shim_dir = fixture._dir.path().join("shim");
    // Inside the repository (outside `.git`, ignored via info/exclude): the
    // confined shim sees its own folder read-only, and Wall 2 keeps `.git`
    // restricted to plain git data.
    let markers_dir = fixture.repo.canonicalize().unwrap().join(".shim-markers");
    let exclude = fixture.repo.join(".git/info/exclude");
    fs::create_dir_all(exclude.parent().unwrap()).unwrap();
    {
        use std::io::Write as _;
        let mut ef = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&exclude)
            .unwrap();
        writeln!(ef, ".shim-markers").unwrap();
    }
    fs::create_dir_all(&shim_dir).unwrap();
    fs::create_dir_all(&markers_dir).unwrap();
    let shim_git = shim_dir.join("git");
    let real_git = "/usr/bin/git";
    let shim_script = format!(
        r#"#!/bin/sh
MARKERS="{}"
hold() {{
  exec 9>"$MARKERS/lock-$1"
  flock -x 9 || exit 1
  touch "$MARKERS/hit-$1"
  n=0
  while [ -d "$MARKERS" ] && [ ! -f "$MARKERS/release-$1" ] && [ "$n" -lt 6000 ]; do sleep 0.1; n=$((n + 1)); done
}}
if [ -f "$MARKERS/arm-plan" ] && printf '%s\n' "$@" | grep -qx 'merge-tree'; then
  rm -f "$MARKERS/arm-plan"
  hold plan
  exit 1
fi
if [ -f "$MARKERS/arm-stack" ] && printf '%s\n' "$@" | grep -qx 'update-ref' && printf '%s\n' "$@" | grep -q '^refs/heads/integration/'; then
  rm -f "$MARKERS/arm-stack"
  "{real_git}" "$@" || exit 2
  hold stack
  exit 0
fi
if [ -f "$MARKERS/arm-promote-before" ] && printf '%s\n' "$@" | grep -qx 'update-ref' && printf '%s\n' "$@" | grep -qx -- '--stdin'; then
  rm -f "$MARKERS/arm-promote-before"
  hold promote-before
  exit 1
fi
if [ -f "$MARKERS/arm-promote-after" ] && printf '%s\n' "$@" | grep -qx 'update-ref' && printf '%s\n' "$@" | grep -qx -- '--stdin'; then
  rm -f "$MARKERS/arm-promote-after"
  "{real_git}" "$@"
  rc=$?
  hold promote-after
  exit $rc
fi
exec "{real_git}" "$@"
"#,
        markers_dir.display()
    );
    wefton_testkit::exec_fixture::write_executable(&shim_git, shim_script.as_bytes(), 0o755)
        .unwrap();
    let shim_path = format!(
        "{}:{}",
        shim_dir.display(),
        std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into())
    );

    // --- 1. Kill during PLAN ---
    fs::write(markers_dir.join("arm-plan"), "1").unwrap();
    let mut plan_child = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args([
            "review",
            "integrate",
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
            "--json",
            "--data-dir",
        ])
        .arg(&fixture.data)
        .env("PATH", &shim_path)
        .env_remove("META_API_KEY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    plan_child
        .stdin
        .take()
        .unwrap()
        .write_all(
            json!({"v": 1, "op": "plan", "expectMain": fixture.base, "key": "crash-plan-1"})
                .to_string()
                .as_bytes(),
        )
        .unwrap();
    assert!(
        wait_for_file(&markers_dir.join("hit-plan"), Duration::from_secs(60)),
        "expected plan to hit merge-tree before kill"
    );
    assert!(plan_child.id() > 1);
    plan_child.kill().unwrap();
    let _ = plan_child.wait().unwrap();
    release_shim(&markers_dir, "plan");

    // Next plan recovers cleanly with both members intact.
    let plan_out = fixture.op(&json!({
        "v": 1, "op": "plan", "expectMain": fixture.base, "key": "crash-plan-2"
    }));
    assert!(
        plan_out.status.success(),
        "resumed plan failed: {}",
        transcript(&plan_out)
    );
    let plan = parse_json(&plan_out);
    assert_eq!(plan["reason"], "batch_planned", "{plan}");
    assert_eq!(plan["members"].as_array().unwrap().len(), 2, "{plan}");
    let batch = plan["batch"].as_str().unwrap().to_string();
    let version = plan["version"].as_u64().unwrap();

    // Stop after Git publishes the stack, before the host can record gating.
    fs::write(markers_dir.join("arm-stack"), "1").unwrap();
    let mut stack = wefton_testkit::command_from(test_binary())
        .args([
            "review",
            "integrate",
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
            "--json",
            "--data-dir",
        ])
        .arg(&fixture.data)
        .env_remove("META_API_KEY")
        .env("PATH", &shim_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Resume the request the leader actually received, including its key.
    let printed = plan["command"].as_str().unwrap();
    let request: Value = serde_json::from_str(
        printed
            .split_once("'{")
            .and_then(|(_, tail)| tail.split_once("}'"))
            .map(|(body, _)| format!("{{{body}}}"))
            .as_deref()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(request["batch"], batch);
    assert_eq!(request["version"], version);
    stack
        .stdin
        .take()
        .unwrap()
        .write_all(request.to_string().as_bytes())
        .unwrap();
    assert!(wait_for_file(
        &markers_dir.join("hit-stack"),
        Duration::from_secs(60)
    ));
    assert!(stack.id() > 1);
    stack.kill().unwrap();
    stack.wait().unwrap();
    release_shim(&markers_dir, "stack");
    let stacked = parse_json(&fixture.op(&json!({"v":1,"op":"status","batch":batch})));
    assert_eq!(stacked["state"], "stacked");
    assert_eq!(
        fixture.git_repo(&["rev-parse", &format!("refs/heads/integration/{batch}")]),
        stacked["tip"]
    );
    // With no recorded result, the original key resumes at the saved checkpoint.
    // --- 2. Kill during GATE RUNNING ---
    let tmp_dir = fixture.data.join("tmp");
    let mut run_child = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args([
            "review",
            "integrate",
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
            "--json",
            "--data-dir",
        ])
        .arg(&fixture.data)
        .env_remove("META_API_KEY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    run_child
        .stdin
        .take()
        .unwrap()
        .write_all(request.to_string().as_bytes())
        .unwrap();
    let interrupted_gate = wait_for_gate(&tmp_dir);
    let live = parse_json(&fixture.op(&json!({"v":1,"op":"status","batch":batch})));
    assert_eq!(live["reason"], "batch_gate_running");
    let second = fixture.op(
        &json!({"v":1,"op":"run","batch":batch,"version":live["version"],"key":"duplicate-gate"}),
    );
    assert!(!second.status.success());
    assert!(run_child.id() > 1);
    run_child.kill().unwrap();
    let _ = run_child.wait().unwrap();
    if let Err(error) = fs::write(interrupted_gate.join(".gate-release"), "go") {
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    }

    // Status must truthfully report the interrupted gating state and saved tip.
    let st_after_gate_kill =
        parse_json(&fixture.op(&json!({"v": 1, "op": "status", "batch": batch})));
    assert_eq!(
        st_after_gate_kill["state"], "gating",
        "expected durable gating state after mid-gate kill: {st_after_gate_kill}"
    );
    let saved_tip = st_after_gate_kill["tip"].as_str().unwrap().to_string();
    assert_eq!(saved_tip, stacked["tip"]);
    assert_eq!(saved_tip.len(), 40, "{st_after_gate_kill}");

    // Resume a second time with the same key and version, then replay its receipt.
    let run_resumed = std::thread::scope(|scope| {
        scope.spawn(|| {
            let gate = wait_for_gate(&tmp_dir);
            fs::write(gate.join(".gate-release"), "go").unwrap();
        });
        fixture.op(&request)
    });
    assert!(
        run_resumed.status.success(),
        "resumed run after gate kill failed: {}",
        transcript(&run_resumed)
    );
    assert_eq!(fixture.op(&request).stdout, run_resumed.stdout);
    let run_body = parse_json(&run_resumed);
    assert_eq!(run_body["reason"], "batch_ready", "{run_body}");
    assert_eq!(
        run_body["tip"].as_str().unwrap(),
        saved_tip,
        "resumed run must keep the exact same stackedTip"
    );

    // Detach main so promote can move refs/heads/main.
    fixture.git_repo(&["checkout", "--detach", "HEAD"]);

    // --- 3A. Kill during PROMOTE (before CAS of refs/heads/main) ---
    fs::write(markers_dir.join("arm-promote-before"), "1").unwrap();
    let mut prom1 = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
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
            &run_body["version"].to_string(),
            "--expect-tip",
            &saved_tip,
            "--data-dir",
        ])
        .arg(&fixture.data)
        .env("PATH", &shim_path)
        .env_remove("META_API_KEY")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    assert!(
        wait_for_file(
            &markers_dir.join("hit-promote-before"),
            Duration::from_secs(60)
        ),
        "expected promote to reach CAS before kill"
    );
    assert!(prom1.id() > 1);
    prom1.kill().unwrap();
    let _ = prom1.wait().unwrap();
    release_shim(&markers_dir, "promote-before");
    assert_eq!(
        fixture.git_repo(&["rev-parse", "refs/heads/main"]),
        fixture.base,
        "main must not have moved when killed before CAS"
    );
    let st_before_cas = parse_json(&fixture.op(&json!({"v": 1, "op": "status", "batch": batch})));
    assert_eq!(
        st_before_cas["state"], "ready",
        "status must reconcile interrupted pre-CAS promotion back to ready: {st_before_cas}"
    );

    // --- 3B. Kill during PROMOTE (AFTER CAS moved refs/heads/main, BEFORE persisting promoted) ---
    fs::write(markers_dir.join("arm-promote-after"), "1").unwrap();
    let mut prom2 = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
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
            &st_before_cas["version"].to_string(),
            "--expect-tip",
            &saved_tip,
            "--data-dir",
        ])
        .arg(&fixture.data)
        .env("PATH", &shim_path)
        .env_remove("META_API_KEY")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    assert!(
        wait_for_file(
            &markers_dir.join("hit-promote-after"),
            Duration::from_secs(60)
        ),
        "expected promote to complete CAS before kill"
    );
    assert!(prom2.id() > 1);
    prom2.kill().unwrap();
    let _ = prom2.wait().unwrap();
    release_shim(&markers_dir, "promote-after");
    // Main HAS moved, while the process died before marking promoted/dequeueing.
    assert_eq!(
        fixture.git_repo(&["rev-parse", "refs/heads/main"]),
        saved_tip,
        "main must be at saved_tip after CAS"
    );

    // Retrying promote reconciles the durable promoting intent cleanly (idempotent success).
    let prom_retry = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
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
            &(st_before_cas["version"].as_u64().unwrap() + 1).to_string(),
            "--expect-tip",
            &saved_tip,
            "--data-dir",
        ])
        .arg(&fixture.data)
        .env_remove("META_API_KEY")
        .output()
        .unwrap();
    assert!(
        prom_retry.status.success(),
        "reconciling post-CAS promote must succeed idempotently: {}",
        transcript(&prom_retry)
    );

    // Status shows promoted and empty queue; main has each commit exactly once.
    let final_status = parse_json(&fixture.op(&json!({"v": 1, "op": "status", "batch": batch})));
    assert_eq!(final_status["state"], "promoted", "{final_status}");
    assert_eq!(
        final_status["queue"].as_array().unwrap().len(),
        0,
        "queue must be empty after reconciliation: {final_status}"
    );
    let log = fixture.git_repo(&["log", "--format=%s", "refs/heads/main"]);
    assert_eq!(
        log.lines().filter(|l| *l == "edit c1.txt").count(),
        1,
        "c1.txt commit must appear exactly once:\n{log}"
    );
    assert_eq!(
        log.lines().filter(|l| *l == "edit c2.txt").count(),
        1,
        "c2.txt commit must appear exactly once:\n{log}"
    );
}
