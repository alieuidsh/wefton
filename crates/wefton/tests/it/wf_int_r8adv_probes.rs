//! Permanent adversarial probes.
//!
//! Each test names the behaviour it locks in. The batch-less promote,
//! TOCTOU, race-lost, lease-release, restack-divergence, and identity
//! edge-case tests fail on the pre-fix tree and pass with the fixes;
//! the batch-promote enforcement and status read-only tests guard
//! behaviour that already held.

use super::*;
use std::collections::BTreeMap;

const LEAD: &str = "agent_00000000000000000000000000000004";
const INT: &str = "agent_00000000000000000000000000000099";

fn seed_agent(f: &Fixture, id: &str, role: &str, status: &str, project_id: &str) {
    if f.project.get("agents", id).unwrap().is_some() {
        f.project
            .update("agents", id, None, &mut |r| {
                r.fields.extend(fields(json!({
                    "projectId": project_id,
                    "role": role,
                    "status": status,
                })));
                Ok(None)
            })
            .unwrap();
        return;
    }
    insert(
        &f.project,
        "agents",
        id,
        json!({
            "projectId": project_id,
            "role": role,
            "name": format!("{role}-{id}"),
            "status": status,
            "runtimePluginId": "meta.muse",
            "effort": "high",
            "modelSelection": {"model": "explicit", "effort": "explicit"},
            "permissions": [],
            "refs": [],
            "createdAt": "2025-01-01T00:00:00.000Z"
        }),
    );
}

fn seed_leader_lease(f: &Fixture, leader_id: &str, expires_at: &str) {
    if f.project.get("leases", PROJECT).unwrap().is_some() {
        f.project
            .update("leases", PROJECT, None, &mut |r| {
                r.fields.extend(fields(json!({
                    "leaderId": leader_id,
                    "epoch": 2,
                    "expiresAt": expires_at
                })));
                Ok(None)
            })
            .unwrap();
    } else {
        insert(
            &f.project,
            "leases",
            PROJECT,
            json!({
                "leaderId": leader_id,
                "epoch": 1,
                "expiresAt": expires_at
            }),
        );
    }
}

fn fetch_worker_to_bare_integration(f: &Fixture, worker_leaf: &str) -> String {
    let wt = f.data.join("worktrees").join(PROJECT).join(worker_leaf);
    let branch =
        wefton_projects::worktree_alloc::branch_name_for(Some(worker_leaf), PROJECT).unwrap();
    f.git_repo(&[
        "fetch",
        "--quiet",
        wt.to_str().unwrap(),
        &format!("refs/heads/{branch}:refs/heads/integration"),
    ]);
    f.git_repo(&["rev-parse", "refs/heads/integration"])
}

fn run_cli(
    f: &Fixture,
    args: &[&str],
    env: &[(&str, &str)],
    stdin_bytes: Option<&[u8]>,
) -> std::process::Output {
    let mut cmd = wefton_testkit::command_from(test_binary());
    cmd.args(args)
        .arg("--data-dir")
        .arg(&f.data)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_remove("META_API_KEY");
    for name in [
        "WEFTON_AGENT",
        "WEFTON_AGENT_ID",
        "WEFTON_PRINCIPAL",
        "WEFTON_ACTOR",
    ] {
        cmd.env_remove(name);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    if let Some(bytes) = stdin_bytes {
        cmd.stdin(Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        child.stdin.as_mut().unwrap().write_all(bytes).unwrap();
        child.wait_with_output().unwrap()
    } else {
        cmd.stdin(Stdio::null());
        cmd.output().unwrap()
    }
}

fn wait_for_gate_dir(tmp: &Path) -> PathBuf {
    let start = std::time::Instant::now();
    while start.elapsed() < Duration::from_secs(60) {
        if let Ok(entries) = fs::read_dir(tmp) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.join(".gate-running").exists() && !path.join(".gate-release").exists() {
                    return path;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    panic!("expected gate check to start in {}", tmp.display());
}

#[test]
fn real_iso_r8adv_bare_ref_promote_refused_after_gate_failure() {
    // Even after batch_gate_failed, a bare refs/heads/integration promote is
    // a usage refusal: main stays put.
    let f = fixture("exit 1\n");
    let tip = f.make_passed_task(TASK_CLEAN, A, "worker", &[("ok", "bad\n".into())]);
    let p = op(&f, plan_request(&f)).unwrap();
    let failed = gate(&f, &p, "fail-gate").unwrap_err();
    assert!(failed.contains("batch_gate_failed"), "{failed}");
    let batch_ref = format!("refs/heads/integration/{}", p["batch"].as_str().unwrap());
    f.git_repo(&["checkout", "--detach", "HEAD"]);
    f.git_repo(&["update-ref", "-d", &batch_ref]);
    let fetched = fetch_worker_to_bare_integration(&f, "worker");
    assert_eq!(fetched, tip);

    let out = run_cli(
        &f,
        &[
            "review",
            "promote",
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
            "--task",
            TASK_CLEAN,
            "--integration-ref",
            "refs/heads/integration",
            "--expect-main",
            &f.base,
        ],
        &[],
        None,
    );
    let main_after = f.git_repo(&["rev-parse", "main"]);
    assert!(
        !out.status.success() && main_after == f.base,
        "bare refs/heads/integration promoted a gate-failing task to main! {}",
        transcript(&out)
    );
    assert!(
        transcript(&out).contains("review_ref_usage"),
        "{}",
        transcript(&out)
    );
}

#[test]
fn real_iso_r8adv_bare_ref_promote_refused_queue_and_guards_intact() {
    // A bare-ref promote with wrong --expect-tip/--version is refused; the
    // priority queue is untouched and no integratedBatch is stamped.
    let f = basic();
    let tip2 = f.make_passed_task(
        TASK_CONFLICT,
        B,
        "second",
        &[("second.txt", "second\n".into())],
    );
    let _ = op(&f, json!({"v":1,"op":"status"})).unwrap();
    let _ = op(
        &f,
        json!({"v":1,"op":"priority","key":"prio-1","task":TASK_CLEAN,"priority":true,"version":0}),
    )
    .unwrap();
    let _ = op(&f, plan_request(&f)).unwrap();
    f.git_repo(&["checkout", "--detach", &f.base]);
    let fetched = fetch_worker_to_bare_integration(&f, "second");
    assert_eq!(fetched, tip2);

    let out = run_cli(
        &f,
        &[
            "review",
            "promote",
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
            "--task",
            TASK_CONFLICT,
            "--integration-ref",
            "refs/heads/integration",
            "--expect-main",
            &f.base,
            "--expect-tip",
            "0000000000000000000000000000000000000000",
            "--version",
            "99999",
        ],
        &[],
        None,
    );
    let main_after = f.git_repo(&["rev-parse", "main"]);
    let q_still = f
        .project
        .get("integration-queue", TASK_CONFLICT)
        .unwrap()
        .is_some();
    let has_int_batch = f
        .project
        .get("tasks", TASK_CONFLICT)
        .unwrap()
        .unwrap()
        .fields
        .contains_key("integratedBatch");
    assert!(
        !out.status.success() && main_after == f.base && !has_int_batch,
        "bare refs/heads/integration skipped the queue or stamped integratedBatch! {}",
        transcript(&out)
    );
    assert!(q_still, "queue row must survive a refused promote");
}

#[test]
fn real_iso_r8adv_bare_ref_promote_refused_for_cancelled_and_checked_out() {
    // A CANCELLED task whose bare integration ref is checked out is refused.
    let f = fixture("exit 0\n");
    let tip = f.make_passed_task(TASK_CLEAN, A, "worker", &[("ok", "ok\n".into())]);
    f.project
        .update("tasks", TASK_CLEAN, None, &mut |r| {
            r.fields
                .insert("state".into(), JsonValue::String("CANCELLED".into()));
            Ok(None)
        })
        .unwrap();
    f.git_repo(&["checkout", "--detach", "HEAD"]);
    let fetched = fetch_worker_to_bare_integration(&f, "worker");
    assert_eq!(fetched, tip);
    f.git_repo(&["checkout", "integration"]);

    let out = run_cli(
        &f,
        &[
            "review",
            "promote",
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
            "--task",
            TASK_CLEAN,
            "--integration-ref",
            "refs/heads/integration",
            "--expect-main",
            &f.base,
        ],
        &[],
        None,
    );
    let main_after = f.git_repo(&["rev-parse", "main"]);
    assert!(
        !out.status.success() && main_after == f.base,
        "bare refs/heads/integration promoted a CANCELLED task! {}",
        transcript(&out)
    );
}

fn batch_promote_args(
    f: &Fixture,
    actor: &str,
    batch: &str,
    version: u64,
    extra: &[&str],
) -> Vec<String> {
    let mut args = vec![
        "review".to_string(),
        "promote".to_string(),
        "--project".to_string(),
        PROJECT.to_string(),
        "--actor".to_string(),
        actor.to_string(),
        "--task".to_string(),
        TASK_CLEAN.to_string(),
        "--integration-ref".to_string(),
        format!("refs/heads/integration/{batch}"),
        "--version".to_string(),
        version.to_string(),
        "--expect-main".to_string(),
        f.base.clone(),
    ];
    args.extend(extra.iter().map(|s| s.to_string()));
    args
}

#[test]
fn real_iso_r8adv_batch_promote_enforces_identity_project_freshness() {
    // On the surviving batch path, an integrator is forbidden, a wrong tip
    // mismatches, and an unreviewed task cannot promote.
    let f = fixture("exit 0\n");
    let tip = f.make_passed_task(TASK_CLEAN, A, "worker", &[("ok", "ok\n".into())]);
    seed_agent(&f, INT, "integrator", "BUSY", PROJECT);
    let rdy = ready(&f);
    let batch = rdy["batch"].as_str().unwrap().to_owned();
    let version = f
        .project
        .get("integration-batches", &batch)
        .unwrap()
        .unwrap()
        .version;

    // Integrator refused, even bound.
    let args = batch_promote_args(&f, &format!("agent:{INT}"), &batch, version, &[]);
    let out_int = run_cli(
        &f,
        &args.iter().map(String::as_str).collect::<Vec<_>>(),
        &[("WEFTON_AGENT_ID", INT)],
        None,
    );
    assert!(!out_int.status.success(), "{}", transcript(&out_int));
    assert!(
        transcript(&out_int).contains("promote_actor_forbidden"),
        "{}",
        transcript(&out_int)
    );

    // Wrong tip refused.
    let args = batch_promote_args(
        &f,
        HUMAN,
        &batch,
        version,
        &["--expect-tip", "0000000000000000000000000000000000000000"],
    );
    let out_tip = run_cli(
        &f,
        &args.iter().map(String::as_str).collect::<Vec<_>>(),
        &[],
        None,
    );
    assert!(!out_tip.status.success(), "{}", transcript(&out_tip));
    assert!(
        transcript(&out_tip).contains("promote_review_mismatch"),
        "{}",
        transcript(&out_tip)
    );

    // Unreviewed task refused.
    f.project
        .update("tasks", TASK_CLEAN, None, &mut |r| {
            r.fields.insert("reviews".into(), JsonValue::Array(vec![]));
            Ok(None)
        })
        .unwrap();
    let args = batch_promote_args(&f, HUMAN, &batch, version, &["--expect-tip", &tip]);
    let out_unrev = run_cli(
        &f,
        &args.iter().map(String::as_str).collect::<Vec<_>>(),
        &[],
        None,
    );
    assert!(!out_unrev.status.success(), "{}", transcript(&out_unrev));

    // A bare ref is a usage refusal even for a bound integrator.
    let out_bare = run_cli(
        &f,
        &[
            "review",
            "promote",
            "--project",
            PROJECT,
            "--actor",
            &format!("agent:{INT}"),
            "--task",
            TASK_CLEAN,
            "--integration-ref",
            "refs/heads/integration",
            "--expect-main",
            &f.base,
        ],
        &[("WEFTON_AGENT_ID", INT)],
        None,
    );
    // Refused before any batch logic: a bound integrator fails the owner
    // check, a human fails the usage check; both leave main alone.
    assert!(!out_bare.status.success(), "{}", transcript(&out_bare));

    let out_bare_human = run_cli(
        &f,
        &[
            "review",
            "promote",
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
            "--task",
            TASK_CLEAN,
            "--integration-ref",
            "refs/heads/integration",
            "--expect-main",
            &f.base,
        ],
        &[],
        None,
    );
    assert!(
        !out_bare_human.status.success(),
        "{}",
        transcript(&out_bare_human)
    );
    assert!(
        transcript(&out_bare_human).contains("review_ref_usage"),
        "{}",
        transcript(&out_bare_human)
    );

    let main_after = f.git_repo(&["rev-parse", "main"]);
    assert_eq!(main_after, f.base, "no refused promote may move main");
}

#[test]
fn real_iso_r8adv_blank_binding_and_actor_fail_closed() {
    // Set-but-empty binding vars and a present-but-blank --actor are coded
    // refusals, never silent absence.
    let f = basic();
    seed_agent(&f, LEAD, "leader", "BUSY", PROJECT);
    seed_leader_lease(&f, LEAD, "2099-01-01T00:00:00.000Z");
    let prio =
        json!({"v":1,"op":"priority","key":"edge-1","task":TASK_CLEAN,"priority":true,"version":0})
            .to_string();

    for key in ["WEFTON_AGENT_ID", "WEFTON_AGENT", "WEFTON_PRINCIPAL"] {
        let out = run_cli(
            &f,
            &[
                "review",
                "integrate",
                "--project",
                PROJECT,
                "--actor",
                "human:attacker",
                "--json",
            ],
            &[(key, "")],
            Some(prio.as_bytes()),
        );
        assert!(
            !out.status.success() && transcript(&out).contains("identity_binding_invalid"),
            "set-but-empty {key} must fail closed: {}",
            transcript(&out)
        );
    }

    let out_ws = run_cli(
        &f,
        &[
            "review",
            "integrate",
            "--project",
            PROJECT,
            "--actor",
            "   ",
            "--json",
        ],
        &[("WEFTON_AGENT_ID", LEAD)],
        Some(br#"{"v":1,"op":"status"}"#),
    );
    assert!(
        !out_ws.status.success() && transcript(&out_ws).contains("identity_actor_forbidden"),
        "blank --actor must fail closed: {}",
        transcript(&out_ws)
    );

    let out_mixed = run_cli(
        &f,
        &["review", "integrate", "--project", PROJECT, "--json"],
        &[
            ("WEFTON_PRINCIPAL", &format!("AGENT:{LEAD}")),
            ("WEFTON_ACTOR", "human:attacker"),
        ],
        Some(br#"{"v":1,"op":"status"}"#),
    );
    assert!(
        !out_mixed.status.success(),
        "mixed-case WEFTON_PRINCIPAL must fail closed"
    );
}

#[test]
fn real_iso_r8adv_demoted_leader_promote_refused_under_lock() {
    // Authority is re-resolved under ProjectLock: a leader demoted while
    // stdin is open or while waiting for the lock is refused.
    let f = basic();
    seed_agent(&f, LEAD, "leader", "BUSY", PROJECT);
    seed_leader_lease(&f, LEAD, "2099-01-01T00:00:00.000Z");
    let r = ready(&f);
    f.git_repo(&["checkout", "--detach", "HEAD"]);
    let tip = r["tip"].as_str().unwrap().to_owned();

    let prom_req = json!({
        "v": 1,
        "op": "promote",
        "key": "toctou-prom",
        "batch": r["batch"],
        "version": r["version"],
        "expectMain": f.base,
        "expectTip": tip,
    })
    .to_string();

    let mut cmd = wefton_testkit::command_from(test_binary());
    cmd.args([
        "review",
        "integrate",
        "--project",
        PROJECT,
        "--json",
        "--data-dir",
    ])
    .arg(&f.data)
    .env("WEFTON_AGENT_ID", LEAD)
    .env("WEFTON_AGENT", LEAD)
    .env("WEFTON_PRINCIPAL", format!("agent:{LEAD}"))
    .env_remove("WEFTON_ACTOR")
    .env_remove("META_API_KEY")
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());

    let mut child = cmd.spawn().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    seed_leader_lease(&f, LEAD, "2000-01-01T00:00:00.000Z");
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(prom_req.as_bytes()).unwrap();
    drop(stdin);

    let out = child.wait_with_output().unwrap();
    let main_after = f.git_repo(&["rev-parse", "main"]);
    assert!(
        !out.status.success() && main_after == f.base,
        "demoted leader minted OwnerCap and promoted main after lease expiry! {}",
        transcript(&out)
    );
}

#[test]
fn real_iso_r8adv_race_lost_on_ready_seals_mismatch_without_retire() {
    // A post-gate version race against a ready batch seals
    // batch_version_mismatch / next=status and never retires the ready
    // batch's resolution task.
    let f = fixture(
        "#!/bin/sh\necho running > .gate-running\nwhile [ ! -f .gate-release ]; do :; done\nexit 0\n",
    );
    for (task, agent, leaf) in [(TASK_CLEAN, A, "one"), (TASK_CONFLICT, B, "two")] {
        f.make_passed_task(task, agent, leaf, &[("base.txt", format!("{leaf}\n"))]);
        configure_worker(&f, agent);
    }
    let p = op(&f, plan_request(&f)).unwrap();
    let conflict: Value = serde_json::from_str(&gate(&f, &p, "c1").unwrap_err()).unwrap();
    assert_eq!(conflict["reason"], "awaiting_resolution");
    let resolved = op(
        &f,
        json!({
            "v": 1, "op": "resolve", "key": "res1",
            "batch": p["batch"], "version": conflict["version"],
            "conflict": conflict["conflicts"][0]["id"], "content": "merged\n"
        }),
    )
    .unwrap();
    let rev: Value = serde_json::from_str(&gate(&f, &resolved, "rev1").unwrap_err()).unwrap();
    assert_eq!(rev["reason"], "resolution_review_required");
    setup_review(&f);
    let rtask = rev["resolutionTask"].as_str().unwrap().to_owned();
    let mid = assign(&f, &rtask, REVIEWER, &[]);
    record(&f, &rtask, REVIEWER, &mid).unwrap();

    let run_req = json!({"v":1,"op":"run","key":"k1","batch":p["batch"],"version":rev["version"]});
    let mut child = wefton_testkit::command_from(test_binary())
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
        .arg(&f.data)
        .env_remove("META_API_KEY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(run_req.to_string().as_bytes())
        .unwrap();
    let gate_dir = wait_for_gate_dir(&f.data.join("tmp"));

    for entry in fs::read_dir(f.data.join("locks")).unwrap().flatten() {
        if entry.file_name().to_string_lossy().starts_with("gate-") {
            let _ = fs::remove_file(entry.path());
        }
    }
    let st = op(&f, json!({"v":1,"op":"status","batch":p["batch"]})).unwrap();
    assert_eq!(st["reason"], "batch_gating_interrupted");
    let tmp_k2 = f.data.join("tmp");
    let gate_dir_clone = gate_dir.clone();
    let rel_k2 = std::thread::spawn(move || {
        let start = std::time::Instant::now();
        while start.elapsed() < Duration::from_secs(60) {
            if let Ok(entries) = fs::read_dir(&tmp_k2) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path != gate_dir_clone
                        && path.join(".gate-running").exists()
                        && !path.join(".gate-release").exists()
                    {
                        fs::write(path.join(".gate-release"), "go\n").unwrap();
                        return;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    });
    let k2_ready = gate(&f, &st, "k2").unwrap();
    rel_k2.join().unwrap();
    assert_eq!(k2_ready["reason"], "batch_ready");

    fs::write(gate_dir.join(".gate-release"), "go\n").unwrap();
    let out1 = child.wait_with_output().unwrap();
    let body: Value = serde_json::from_str(&String::from_utf8_lossy(&out1.stdout)).unwrap();
    assert_eq!(body["reason"], "batch_version_mismatch");
    assert_eq!(body["next"], "status");
    let rtask_after = f.project.get("tasks", &rtask).unwrap().unwrap();
    assert_ne!(
        rtask_after.fields["state"],
        JsonValue::String("DONE".into()),
        "commit_race_lost retired the active READY batch's resolutionTask! out1={}",
        transcript(&out1)
    );
}

#[test]
fn real_iso_r8adv_run_err_releases_lease_for_other_process() {
    // When op_run fails after reserve(), the lease is released: a second
    // process replaying the key is never wedged with integrate_request_busy.
    let f = basic();
    let p = op(&f, plan_request(&f)).unwrap();
    let db = database(&f.data, PROJECT);
    db.execute_batch(
        "CREATE TRIGGER fail_k1 BEFORE UPDATE ON records \
         WHEN OLD.collection='integration-idempotency' \
         BEGIN SELECT RAISE(ABORT,'fail_k1'); END;",
    )
    .unwrap();
    assert!(gate(&f, &p, "k1").is_err());
    db.execute_batch("DROP TRIGGER fail_k1").unwrap();
    f.project
        .update("integration-idempotency", "k1", None, &mut |r| {
            r.fields
                .insert("start".into(), JsonValue::String("dead-process".into()));
            Ok(None)
        })
        .unwrap();
    let st = op(&f, json!({"v":1,"op":"status","batch":p["batch"]})).unwrap();
    let rdy = gate(&f, &st, "k2").unwrap();
    assert_eq!(rdy["reason"], "batch_ready");

    db.execute_batch(
        "CREATE TRIGGER fail_seal BEFORE UPDATE ON records \
         WHEN NEW.collection='integration-idempotency' AND json_extract(NEW.body,'$.response') IS NOT NULL \
         BEGIN SELECT RAISE(ABORT,'fail_seal'); END;",
    )
    .unwrap();
    let err_a = gate(&f, &p, "k1").unwrap_err();
    assert!(err_a.contains("sqlite_error"), "{err_a}");
    db.execute_batch("DROP TRIGGER fail_seal").unwrap();

    let k1_req =
        json!({"v":1,"op":"run","key":"k1","batch":p["batch"],"version":p["version"]}).to_string();
    let out_b = run_cli(
        &f,
        &[
            "review",
            "integrate",
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
            "--json",
        ],
        &[],
        Some(k1_req.as_bytes()),
    );
    assert!(
        !transcript(&out_b).contains("integrate_request_busy"),
        "op_run swallowed Err and wedged the second process! {}",
        transcript(&out_b)
    );
}

#[test]
fn real_iso_r8adv_restack_reported_excluded_from_run() {
    // admission and the unqueued scan agree: a restack.state == "reported"
    // task is never queued and never breaks op_run.
    let f = basic();
    let _tip2 = f.make_passed_task(TASK_CONFLICT, B, "restacked", &[("r.txt", "r\n".into())]);
    f.project
        .update("tasks", TASK_CONFLICT, None, &mut |r| {
            r.fields.insert(
                "restack".into(),
                JsonValue::Object(BTreeMap::from([(
                    "state".into(),
                    JsonValue::String("reported".into()),
                )])),
            );
            Ok(None)
        })
        .unwrap();
    let p = op(&f, plan_request(&f)).unwrap();
    assert_eq!(p["reason"], "batch_planned");
    assert!(
        f.project
            .get("integration-queue", TASK_CONFLICT)
            .unwrap()
            .is_none(),
        "admission must skip restack.state=reported"
    );
    let run_res = gate(&f, &p, "run-with-restacked");
    assert!(
        run_res.is_ok(),
        "has_unqueued_passed_task disagrees with admission on restack.state=reported! {run_res:?}"
    );
}

#[test]
fn real_iso_r8adv_integrator_status_performs_zero_sqlite_writes() {
    // A bound integrator's read-only op=status performs zero SQLite writes,
    // even with an in-flight large worker holding a new commit.
    let f = basic();
    seed_agent(&f, INT, "integrator", "BUSY", PROJECT);
    let wt = f.data.join("worktrees").join(PROJECT).join("inflight");
    let branch =
        wefton_projects::worktree_alloc::branch_name_for(Some("inflight"), PROJECT).unwrap();
    f.git_repo(&[
        "clone",
        "--quiet",
        f.repo.to_str().unwrap(),
        wt.to_str().unwrap(),
    ]);
    let run_wt = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(&wt)
            .args(args)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        assert!(out.status.success(), "{:?}", out);
    };
    run_wt(&["checkout", "-B", &branch, &f.base]);
    fs::write(wt.join("big.txt"), "line\n".repeat(10)).unwrap();
    run_wt(&["add", "big.txt"]);
    run_wt(&["commit", "-m", "inflight checkpoint"]);
    let inflight_worker = "agent_00000000000000000000000000000077";
    insert(
        &f.project,
        "agents",
        inflight_worker,
        json!({
            "projectId": PROJECT, "role": "worker", "name": "inflight",
            "status": "BUSY", "base": f.base, "worktree": wt
        }),
    );
    insert(
        &f.project,
        "tasks",
        "task_00000000000000000000000000000077",
        json!({
            "projectId": PROJECT, "state": "ASSIGNED",
            "assignee": inflight_worker, "assignedBase": f.base,
            "largeWork": true
        }),
    );

    let db = database(&f.data, PROJECT);
    let before = snapshot(&db);
    let out = run_cli(
        &f,
        &["review", "integrate", "--project", PROJECT, "--json"],
        &[("WEFTON_AGENT_ID", INT)],
        Some(br#"{"v":1,"op":"status"}"#),
    );
    assert!(out.status.success(), "{}", transcript(&out));
    let after = snapshot(&db);
    assert_eq!(
        before, after,
        "integrator op=status must perform zero SQLite writes"
    );
}
