use super::*;

const LEAD: &str = "agent_00000000000000000000000000000004";
const INT: &str = "agent_00000000000000000000000000000099";
const WORKER_AGENT: &str = "agent_00000000000000000000000000000011";
const REVIEWER_AGENT: &str = "agent_00000000000000000000000000000012";

fn seed_agent(f: &Fixture, id: &str, role: &str, status: &str, project_id: &str) {
    // A caller (e.g. the promote-gate waiver helper inside `unpaid`) may have
    // seeded this agent already; refresh its status instead of conflicting.
    if f.project.get("agents", id).unwrap().is_some() {
        f.project
            .update("agents", id, None, &mut |r| {
                r.fields.extend(fields(json!({"status": status})));
                Ok(Some(r.clone()))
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

fn raw_op_as(
    f: &Fixture,
    actor: Option<&str>,
    bound_env: &[(&str, &str)],
    raw_stdin: &str,
) -> Output {
    let mut cmd = wefton_testkit::command_from(test_binary());
    cmd.args(["review", "integrate", "--project", PROJECT, "--json"]);
    if let Some(actor) = actor {
        cmd.args(["--actor", actor]);
    }
    cmd.arg("--data-dir")
        .arg(&f.data)
        .stdin(Stdio::piped())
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
    for (k, v) in bound_env {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(raw_stdin.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn raw_broker(f: &Fixture, agent: &str, raw_frame: &str) -> Output {
    // The broker path runs through the verified channel now: a direct
    // helper spawn carries no nonce and runs nothing.
    crate::role_boundary_acceptance::ChannelBroker::ask_or_refuse(
        &f.data,
        PROJECT,
        agent,
        "integrator",
        raw_frame.as_bytes(),
        true,
    )
}

fn broker_op(f: &Fixture, agent: &str, req_json: &str) -> Output {
    let frame = json!({
        "args": ["review", "integrate", "--project", PROJECT, "--json"],
        "stdin": req_json
    })
    .to_string();
    raw_broker(f, agent, &frame)
}

fn promote_cli(f: &Fixture, actor: Option<&str>, env: &[(&str, &str)], extra: &[&str]) -> Output {
    let mut cmd = wefton_testkit::command_from(test_binary());
    cmd.args(["review", "promote", "--project", PROJECT]);
    if let Some(actor) = actor {
        cmd.args(["--actor", actor]);
    }
    cmd.args(extra)
        .arg("--data-dir")
        .arg(&f.data)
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
    cmd.output().unwrap()
}

#[test]
fn real_iso_r7adv_a3_leader_promote_cli_and_b7_main_moved_during_gate() {
    // A3 extra: bound Leader runs `review promote --batch ... --version ...` and `task close`.
    {
        let f = basic();
        seed_agent(&f, LEAD, "leader", "BUSY", PROJECT);
        seed_leader_lease(&f, LEAD, "2099-01-01T00:00:00.000Z");
        let r = ready(&f);
        f.git_repo(&["checkout", "--detach", "HEAD"]);
        let lead_actor = format!("agent:{LEAD}");
        // The gate ran the required checks at batch level; the member task
        // carries no task-level evidence, so the leader waives before
        // promote (and the same waiver covers the close below).
        waive_members_for_promote(&f, &[TASK_CLEAN]);
        let p_out = promote_cli(
            &f,
            Some(&lead_actor),
            &[("WEFTON_AGENT_ID", LEAD)],
            &[
                "--batch",
                r["batch"].as_str().unwrap(),
                "--version",
                &r["version"].to_string(),
                "--expect-main",
                &f.base,
                "--expect-tip",
                r["tip"].as_str().unwrap(),
            ],
        );
        assert!(
            p_out.status.success(),
            "leader review promote failed: {}",
            transcript(&p_out)
        );
        assert_eq!(
            f.git_repo(&["rev-parse", "main"]),
            r["tip"].as_str().unwrap()
        );

        let close_out = wefton_testkit::command_from(test_binary())
            .args([
                "task",
                "close",
                TASK_CLEAN,
                "--actor",
                &lead_actor,
                "--data-dir",
            ])
            .arg(&f.data)
            .env("WEFTON_AGENT_ID", LEAD)
            .env("WEFTON_PROJECT", PROJECT)
            .env_remove("META_API_KEY")
            .output()
            .unwrap();
        assert!(
            close_out.status.success(),
            "leader task close failed: {}",
            transcript(&close_out)
        );
    }

    // B7 extra: `main` advances during gate -> superseded/batch_snapshot_changed/next=plan,
    // and second plan + run against new main plans afresh and reaches batch_ready!
    {
        let f = fixture(
            "#!/bin/sh\necho running > .gate-running\nwhile [ ! -f .gate-release ]; do :; done\nexit 0\n",
        );
        f.make_passed_task(TASK_CLEAN, A, "worker", &[("ok", "ok\n".into())]);
        let p = op(&f, plan_request(&f)).unwrap();
        let run_req =
            json!({"v":1,"op":"run","key":"b7-main","batch":p["batch"],"version":p["version"]});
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

        // Move `main` on an unrelated file while gate is running!
        fs::write(f.repo.join("unrelated.txt"), "main moved\n").unwrap();
        f.git_repo(&["add", "unrelated.txt"]);
        f.git_repo(&["commit", "-m", "main moved during gate"]);
        let new_main = f.git_repo(&["rev-parse", "main"]);
        assert_ne!(new_main, f.base);

        fs::write(gate_dir.join(".gate-release"), "go\n").unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(!out.status.success(), "{}", transcript(&out));
        let body = parse_json(&out);
        assert_eq!(body["state"], "superseded", "{body}");
        assert_eq!(body["reason"], "batch_snapshot_changed", "{body}");
        assert_eq!(body["next"], "plan", "{body}");

        let st = op(&f, json!({"v":1,"op":"status","batch":p["batch"]})).unwrap();
        assert_eq!(st["state"], "superseded", "{st}");
        assert_eq!(st["reason"], "batch_snapshot_changed", "{st}");
        assert_eq!(st["next"], "plan", "{st}");

        // Replay returns identical body without re-running gate
        let replay = op(&f, run_req).unwrap_err();
        assert_eq!(serde_json::from_str::<Value>(&replay).unwrap(), body);

        // Second plan against new_main plans afresh and run reaches batch_ready!
        let p2 = op(
            &f,
            json!({"v":1,"op":"plan","key":"b7-plan2","expectMain":new_main}),
        )
        .unwrap();
        assert_eq!(p2["reason"], "batch_planned");
        assert_ne!(p2["batch"], p["batch"]);
        assert_eq!(p2["version"], 1);
        let tmp_watch = f.data.join("tmp");
        let rel = std::thread::spawn(move || {
            let d = wait_for_gate_dir(&tmp_watch);
            fs::write(d.join(".gate-release"), "go\n").unwrap();
        });
        let rdy = gate(&f, &p2, "b7-run2").unwrap();
        rel.join().unwrap();
        assert_eq!(rdy["reason"], "batch_ready");
    }
}

#[test]
fn real_iso_r7adv_a1_integrator_plan_re_drives_half_done_leader_promote() {
    // Leader starts promote, main advances & HEAD detaches (or detached checkout),
    // then SQLite fails before finalize -> batch stays in state="publishing",
    // IDEMPOTENCY["publish"] has no response, queue still has TASK_CLEAN.
    let f = basic();
    let r = ready(&f);
    waive_members_for_promote(&f, &[TASK_CLEAN]);
    let batch = r["batch"].as_str().unwrap().to_owned();
    let db = database(&f.data, PROJECT);
    db.execute_batch(
        "CREATE TRIGGER interrupt BEFORE DELETE ON records \
         WHEN OLD.collection='integration-queue' \
         BEGIN SELECT RAISE(ABORT,'interrupt'); END;",
    )
    .unwrap();
    assert!(publish(&f, &r).is_err());
    db.execute_batch("DROP TRIGGER interrupt").unwrap();
    assert_eq!(f.git_repo(&["rev-parse", "main"]), r["tip"]);
    // Simulate checked-out main still detached (interrupted between commit and reattach).
    f.git_repo(&["checkout", "--detach", r["tip"].as_str().unwrap()]);
    assert_eq!(f.git_repo(&["branch", "--show-current"]), "");

    // Verify batch is still publishing and leader's promotion key has no response yet.
    let b_before = f
        .project
        .get("integration-batches", &batch)
        .unwrap()
        .unwrap();
    assert_eq!(
        b_before.fields["state"],
        JsonValue::String("publishing".into())
    );
    let idem_before = f
        .project
        .get("integration-idempotency", "publish")
        .unwrap()
        .unwrap();
    assert!(!idem_before.fields.contains_key("response"));
    assert!(
        f.project
            .get("integration-queue", TASK_CLEAN)
            .unwrap()
            .is_some()
    );

    // Now bound Integrator with a live grant calls op="plan" (which IS allowed for Integrator).
    seed_agent(&f, INT, "integrator", "BUSY", PROJECT);
    let (aid, _lease) =
        wefton_sessions::session_command::issue_assignment(&f.project, PROJECT, INT, "turn-a1", 7)
            .unwrap();
    let plan_req = json!({
        "v": 1,
        "op": "plan",
        "key": "int-plan-probe",
        "expectMain": r["tip"],
        "assignmentId": aid,
        "turnId": "turn-a1",
        "generation": 7
    });
    let out = broker_op(&f, INT, &plan_req.to_string());
    let b_after = f
        .project
        .get("integration-batches", &batch)
        .unwrap()
        .unwrap();
    let idem_after = f
        .project
        .get("integration-idempotency", "publish")
        .unwrap()
        .unwrap();
    let branch_after = f.git_repo(&["branch", "--show-current"]);
    let queue_after = f.project.get("integration-queue", TASK_CLEAN).unwrap();
    eprintln!(
        "A1-PROBE integrator op=plan during leader publishing: out={} batch_state={:?} idem_has_response={} branch_after={:?} queue_still_present={}",
        transcript(&out),
        b_after.fields.get("state"),
        idem_after.fields.contains_key("response"),
        branch_after,
        queue_after.is_some()
    );
    // Security invariant: an Integrator must NOT finalize a leader's half-done promote,
    // mutate checked-out main HEAD, dequeue tasks, or stamp the leader's promotion idempotency row!
    assert_eq!(
        b_after.fields["state"],
        JsonValue::String("publishing".into()),
        "BOUND INTEGRATOR FINALIZED LEADER'S PROMOTION VIA op=plan!"
    );
    assert!(
        !idem_after.fields.contains_key("response"),
        "BOUND INTEGRATOR WROTE LEADER'S PROMOTE IDEMPOTENCY RESPONSE!"
    );
    assert_eq!(
        branch_after, "",
        "BOUND INTEGRATOR MUTATED CHECKED-OUT MAIN WORKTREE HEAD!"
    );
}

#[test]
fn real_iso_r7adv_a1_replay_leader_keys_and_demoted_leader() {
    let (f, owed_id) = unpaid();
    seed_agent(&f, LEAD, "leader", "BUSY", PROJECT);
    seed_leader_lease(&f, LEAD, "2099-01-01T00:00:00.000Z");
    seed_agent(&f, INT, "integrator", "BUSY", PROJECT);

    // Leader runs run_owed (stores idempotency key "lead-owed").
    let owed_req = json!({"v":1,"op":"run_owed","key":"lead-owed","owed":owed_id});
    let lead_env = [("WEFTON_AGENT_ID", LEAD)];
    let lead_out = raw_op_as(
        &f,
        Some(&format!("agent:{LEAD}")),
        &lead_env,
        &owed_req.to_string(),
    );
    assert_eq!(parse_json(&lead_out)["reason"], "owed_check_failed");

    // Bound Integrator with live grant attempts to replay leader's key "lead-owed"
    let (aid, _lease) =
        wefton_sessions::session_command::issue_assignment(&f.project, PROJECT, INT, "turn-r", 3)
            .unwrap();
    let mut replay_owed = owed_req.clone();
    replay_owed["assignmentId"] = json!(aid);
    replay_owed["turnId"] = json!("turn-r");
    replay_owed["generation"] = json!(3);
    let db = database(&f.data, PROJECT);
    let before = snapshot(&db);
    for out in [
        raw_op_as(
            &f,
            Some(&format!("agent:{INT}")),
            &[("WEFTON_AGENT_ID", INT)],
            &replay_owed.to_string(),
        ),
        broker_op(&f, INT, &replay_owed.to_string()),
    ] {
        assert!(!out.status.success(), "{}", transcript(&out));
        assert_eq!(
            parse_json(&out)["reason"],
            "integrate_actor_forbidden",
            "{}",
            transcript(&out)
        );
        assert_eq!(before, snapshot(&db));
    }

    // Demote leader (expire lease) -> demoted leader tries to replay its OWN "lead-owed" key!
    // Somebody else takes the seat: an expired lease alone demotes nobody.
    let next = "agent_00000000000000000000000000000099";
    seed_agent(&f, next, "leader", "BUSY", PROJECT);
    seed_leader_lease(&f, next, "2099-01-01T00:00:00.000Z");
    let before2 = snapshot(&db);
    for out in [
        raw_op_as(
            &f,
            Some(&format!("agent:{LEAD}")),
            &lead_env,
            &owed_req.to_string(),
        ),
        broker_op(&f, LEAD, &owed_req.to_string()),
    ] {
        assert!(!out.status.success(), "{}", transcript(&out));
        assert!(
            transcript(&out).contains("integrate_actor_forbidden"),
            "{}",
            transcript(&out)
        );
        assert_eq!(before2, snapshot(&db));
    }

    // Also test: leader ran `plan` with key "lead-plan"; integrator replays same key "lead-plan".
    let f2 = basic();
    seed_agent(&f2, LEAD, "leader", "BUSY", PROJECT);
    seed_leader_lease(&f2, LEAD, "2099-01-01T00:00:00.000Z");
    seed_agent(&f2, INT, "integrator", "BUSY", PROJECT);
    let plan_req = json!({"v":1,"op":"plan","key":"lead-plan","expectMain":f2.base});
    let lp = raw_op_as(
        &f2,
        Some(&format!("agent:{LEAD}")),
        &[("WEFTON_AGENT_ID", LEAD)],
        &plan_req.to_string(),
    );
    assert!(lp.status.success(), "{}", transcript(&lp));

    let (aid2, _lease2) =
        wefton_sessions::session_command::issue_assignment(&f2.project, PROJECT, INT, "turn-r2", 4)
            .unwrap();
    let mut replay_plan = plan_req.clone();
    replay_plan["assignmentId"] = json!(aid2);
    replay_plan["turnId"] = json!("turn-r2");
    replay_plan["generation"] = json!(4);
    let db2 = database(&f2.data, PROJECT);
    let before_plan = snapshot(&db2);
    let ip = broker_op(&f2, INT, &replay_plan.to_string());
    assert!(!ip.status.success(), "{}", transcript(&ip));
    assert_eq!(
        parse_json(&ip)["reason"],
        "integrate_idempotency_reuse",
        "{}",
        transcript(&ip)
    );
    assert_eq!(before_plan, snapshot(&db2));

    // Also test: leader starts promote -> interrupted in `publishing`; integrator replays leader's exact promote key.
    let f3 = basic();
    let r3 = ready(&f3);
    waive_members_for_promote(&f3, &[TASK_CLEAN]);
    f3.git_repo(&["checkout", "--detach", "HEAD"]);
    let db3 = database(&f3.data, PROJECT);
    db3.execute_batch(
        "CREATE TRIGGER interrupt BEFORE DELETE ON records WHEN OLD.collection='integration-queue' BEGIN SELECT RAISE(ABORT,'interrupt'); END;",
    ).unwrap();
    assert!(publish(&f3, &r3).is_err());
    db3.execute_batch("DROP TRIGGER interrupt").unwrap();
    seed_agent(&f3, INT, "integrator", "BUSY", PROJECT);
    let (aid3, _lease3) =
        wefton_sessions::session_command::issue_assignment(&f3.project, PROJECT, INT, "turn-r3", 5)
            .unwrap();
    let prom_req = json!({
        "v":1,"op":"promote","key":"publish",
        "batch":r3["batch"],"version":r3["version"],
        "expectTip":r3["tip"],"expectMain":f3.base,
        "assignmentId":aid3,"turnId":"turn-r3","generation":5
    });
    let before3 = snapshot(&db3);
    for out in [
        raw_op_as(
            &f3,
            Some(&format!("agent:{INT}")),
            &[("WEFTON_AGENT_ID", INT)],
            &prom_req.to_string(),
        ),
        broker_op(&f3, INT, &prom_req.to_string()),
    ] {
        assert!(!out.status.success(), "{}", transcript(&out));
        assert_eq!(
            parse_json(&out)["reason"],
            "integrate_actor_forbidden",
            "{}",
            transcript(&out)
        );
        assert_eq!(before3, snapshot(&db3));
    }
}

#[test]
fn real_iso_r7adv_a2_empty_agent_principal_and_bare_human_actor() {
    let f = basic();
    let db = database(&f.data, PROJECT);
    let main_before = fs::read(f.repo.join(".git/refs/heads/main")).unwrap();
    let before = snapshot(&db);

    // Case 1: WEFTON_PRINCIPAL="agent:" (recognized by cli_context::has_agent_identity as an agent!)
    // combined with --actor human:attacker on review integrate priority & promote AND review promote!
    let prio_req = json!({"v":1,"op":"priority","key":"spoof-p","task":TASK_CLEAN,"priority":true,"version":0});
    let out_prio = raw_op_as(
        &f,
        Some("human:attacker"),
        &[("WEFTON_PRINCIPAL", "agent:")],
        &prio_req.to_string(),
    );
    eprintln!(
        "A2-PROBE WEFTON_PRINCIPAL=agent: + human:attacker priority: {}",
        transcript(&out_prio)
    );

    // Case 1b: fresh fixture for review promote with WEFTON_PRINCIPAL="agent:" + --actor human:attacker
    let f_prom = basic();
    let r_prom = ready(&f_prom);
    f_prom.git_repo(&["checkout", "--detach", "HEAD"]);
    let db_prom = database(&f_prom.data, PROJECT);
    let main_prom_before = fs::read(f_prom.repo.join(".git/refs/heads/main")).unwrap();
    let out_prom_cli = promote_cli(
        &f_prom,
        Some("human:attacker"),
        &[("WEFTON_PRINCIPAL", "agent:")],
        &[
            "--batch",
            r_prom["batch"].as_str().unwrap(),
            "--version",
            &r_prom["version"].to_string(),
            "--expect-main",
            &f_prom.base,
            "--expect-tip",
            r_prom["tip"].as_str().unwrap(),
        ],
    );
    eprintln!(
        "A2-PROBE WEFTON_PRINCIPAL=agent: + human:attacker review promote: {} main_moved={}",
        transcript(&out_prom_cli),
        fs::read(f_prom.repo.join(".git/refs/heads/main")).unwrap() != main_prom_before
    );
    let _ = db_prom;

    // Case 2: bare "human:" (empty name) or "human:   " on review integrate --json
    let f2 = basic();
    let out_bare = raw_op_as(
        &f2,
        Some("human:"),
        &[],
        &json!({"v":1,"op":"priority","key":"bare","task":TASK_CLEAN,"priority":true,"version":0})
            .to_string(),
    );
    eprintln!(
        "A2-PROBE --actor 'human:' priority: {}",
        transcript(&out_bare)
    );

    assert!(
        !out_prio.status.success(),
        "BYPASS: WEFTON_PRINCIPAL='agent:' allowed --actor human:attacker to run priority! {}",
        transcript(&out_prio)
    );
    assert!(
        !out_prom_cli.status.success(),
        "BYPASS: WEFTON_PRINCIPAL='agent:' allowed --actor human:attacker to run review promote! {}",
        transcript(&out_prom_cli)
    );
    assert_eq!(before, snapshot(&db));
    assert_eq!(
        main_before,
        fs::read(f.repo.join(".git/refs/heads/main")).unwrap()
    );
    assert!(
        !out_bare.status.success(),
        "BYPASS: invalid principal 'human:' (empty name) was accepted as Caller::Human! {}",
        transcript(&out_bare)
    );
}

fn spoof_cli(f: &Fixture, args: &[&str], env: &[(&str, &str)]) -> Output {
    let mut cmd = wefton_testkit::command_from(test_binary());
    cmd.args(args)
        .arg("--data-dir")
        .arg(&f.data)
        .stdin(Stdio::null())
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
    cmd.output().unwrap()
}

#[test]
fn real_iso_r7adv_a2_bound_actor_gate_covers_task_close_maintenance_verify() {
    // A1 remainder: task close, maintenance, and review verify decide the
    // actor by hand (parse_principal on the flag). Bound through ANY single
    // variable, an agent-bound process must not act as human:attacker, and a
    // malformed binding is refused outright. All state stays byte-identical.
    let bound = [
        ("WEFTON_AGENT_ID", LEAD),
        ("WEFTON_AGENT", LEAD),
        (
            "WEFTON_PRINCIPAL",
            "agent:agent_00000000000000000000000000000004",
        ),
    ];
    let f = basic();
    let db = database(&f.data, PROJECT);
    let main_before = fs::read(f.repo.join(".git/refs/heads/main")).unwrap();
    let before = snapshot(&db);

    // task close as a spoofed human under a binding.
    let out_close = spoof_cli(
        &f,
        &["task", "close", "task-nope", "--actor", "human:attacker"],
        &bound,
    );
    assert!(!out_close.status.success());
    assert!(
        transcript(&out_close).contains("identity_actor_forbidden"),
        "spoofed human close: {}",
        transcript(&out_close)
    );
    // Malformed binding (empty agent id) is refused, not ignored.
    let out_bad_bind = spoof_cli(
        &f,
        &["task", "close", "task-nope", "--actor", "human:attacker"],
        &[("WEFTON_PRINCIPAL", "agent:")],
    );
    assert!(!out_bad_bind.status.success());
    assert!(
        transcript(&out_bad_bind).contains("identity_binding_invalid"),
        "malformed binding close: {}",
        transcript(&out_bad_bind)
    );
    // The bound canonical actor is NOT refused for binding reasons (the
    // missing task still fails later, with a different reason).
    let out_match = spoof_cli(
        &f,
        &[
            "task",
            "close",
            "task-nope",
            "--actor",
            "agent:agent_00000000000000000000000000000004",
        ],
        &bound,
    );
    assert!(!out_match.status.success());
    assert!(
        !transcript(&out_match).contains("task_actor_forbidden")
            && !transcript(&out_match).contains("task_agent_binding_invalid")
            && !transcript(&out_match).contains("identity_"),
        "bound actor wrongly refused: {}",
        transcript(&out_match)
    );
    // Human-only maintenance under a binding.
    let out_maint = spoof_cli(
        &f,
        &[
            "maintenance",
            "--project",
            PROJECT,
            "--actor",
            "human:attacker",
        ],
        &bound,
    );
    assert!(!out_maint.status.success());
    assert!(
        transcript(&out_maint).contains("identity_actor_forbidden"),
        "spoofed human maintenance: {}",
        transcript(&out_maint)
    );
    // The --if-due path resolves the actor separately and reads the same verdict.
    let out_due = spoof_cli(
        &f,
        &[
            "maintenance",
            "--if-due",
            "--project",
            PROJECT,
            "--actor",
            "human:attacker",
        ],
        &bound,
    );
    assert!(!out_due.status.success());
    assert!(
        transcript(&out_due).contains("identity_actor_forbidden"),
        "spoofed human maintenance --if-due: {}",
        transcript(&out_due)
    );
    // Review verify attribution under a binding.
    let out_verify = spoof_cli(
        &f,
        &[
            "review",
            "verify",
            "--task",
            "task-nope",
            "--project",
            PROJECT,
            "--actor",
            "human:attacker",
        ],
        &bound,
    );
    assert!(!out_verify.status.success());
    assert!(
        transcript(&out_verify).contains("identity_actor_forbidden"),
        "spoofed human verify: {}",
        transcript(&out_verify)
    );

    assert_eq!(before, snapshot(&db));
    assert_eq!(
        main_before,
        fs::read(f.repo.join(".git/refs/heads/main")).unwrap()
    );
}

#[test]
fn real_iso_r7adv_a4_review_integrate_refuses_repeated_project_actor() {
    // A4: repeated --project/--actor flags on `review integrate` are refused
    // by the central parser before any stdin read.
    let f = basic();
    for extra in [
        ["--project", PROJECT, "--project", PROJECT].as_slice(),
        ["--actor", "human:x", "--actor", "human:x"].as_slice(),
    ] {
        let mut args = vec!["review", "integrate", "--json"];
        args.extend(extra.iter().copied());
        let out = spoof_cli(&f, &args, &[]);
        assert!(!out.status.success());
        assert!(
            transcript(&out).contains("takes one value"),
            "repeated flags {extra:?}: {}",
            transcript(&out)
        );
    }
}

#[test]
fn real_iso_r7adv_a2_worker_reviewer_grants_mcp_and_parser_fuzz() {
    let f = basic();
    let r = ready(&f);
    f.git_repo(&["checkout", "--detach", "HEAD"]);
    seed_agent(&f, INT, "integrator", "BUSY", PROJECT);
    seed_agent(&f, WORKER_AGENT, "worker", "BUSY", PROJECT);
    seed_agent(&f, REVIEWER_AGENT, "reviewer", "BUSY", PROJECT);
    let retired_int = "agent_00000000000000000000000000000098";
    seed_agent(&f, retired_int, "integrator", "RETIRED", PROJECT);

    // Other project with a live grant for INT
    let other_path = f.data.join("projects").join(OTHER_PROJECT);
    fs::create_dir_all(other_path.join("locks")).unwrap();
    let other_store = store(&other_path);
    insert(
        &store(&f.data),
        "projects",
        OTHER_PROJECT,
        json!({"name":"other","repo":f.repo.to_string_lossy(),"openedBy":HUMAN,"createdAt":"2025-01-01T00:00:00.000Z"}),
    );
    let (other_aid, _other_lease) = wefton_sessions::session_command::issue_assignment(
        &other_store,
        OTHER_PROJECT,
        INT,
        "turn-other",
        9,
    )
    .unwrap();

    // Live grant for INT in PROJECT, plus grants for worker & reviewer (to prove role check blocks even with grants!)
    let (int_aid, int_lease) =
        wefton_sessions::session_command::issue_assignment(&f.project, PROJECT, INT, "turn-int", 5)
            .unwrap();
    let (wrk_aid, _wrk_lease) = wefton_sessions::session_command::issue_assignment(
        &f.project,
        PROJECT,
        WORKER_AGENT,
        "turn-w",
        5,
    )
    .unwrap();
    let (rev_aid, _rev_lease) = wefton_sessions::session_command::issue_assignment(
        &f.project,
        PROJECT,
        REVIEWER_AGENT,
        "turn-rv",
        5,
    )
    .unwrap();

    let db = database(&f.data, PROJECT);
    let before = snapshot(&db);
    let main_before = fs::read(f.repo.join(".git/refs/heads/main")).unwrap();
    let batch = r["batch"].as_str().unwrap();
    let ver = r["version"].as_u64().unwrap();
    let tip = r["tip"].as_str().unwrap();

    // 1. Worker, reviewer, and retired integrator are refused on ALL ops via CLI and broker, plus review promote.
    for (agent, aid, turn) in [
        (WORKER_AGENT, wrk_aid.as_str(), "turn-w"),
        (REVIEWER_AGENT, rev_aid.as_str(), "turn-rv"),
        (retired_int, "fake", "turn-x"),
    ] {
        for req in [
            json!({"v":1,"op":"status"}),
            json!({"v":1,"op":"priority","key":"k1","task":TASK_CLEAN,"priority":true,"version":0,"assignmentId":aid,"turnId":turn,"generation":5}),
            json!({"v":1,"op":"promote","key":"k2","batch":batch,"version":ver,"expectMain":f.base,"expectTip":tip,"assignmentId":aid,"turnId":turn,"generation":5}),
            json!({"v":1,"op":"run_owed","key":"k3","batch":batch,"assignmentId":aid,"turnId":turn,"generation":5}),
            json!({"v":1,"op":"plan","key":"k4","expectMain":f.base,"assignmentId":aid,"turnId":turn,"generation":5}),
            json!({"v":1,"op":"run","key":"k5","batch":batch,"version":ver,"assignmentId":aid,"turnId":turn,"generation":5}),
            json!({"v":1,"op":"resolve","key":"k6","batch":batch,"version":ver,"conflict":"c","content":"x","assignmentId":aid,"turnId":turn,"generation":5}),
        ] {
            for out in [
                raw_op_as(
                    &f,
                    Some(&format!("agent:{agent}")),
                    &[("WEFTON_AGENT_ID", agent)],
                    &req.to_string(),
                ),
                broker_op(&f, agent, &req.to_string()),
            ] {
                assert!(!out.status.success(), "{agent} {req}: {}", transcript(&out));
                assert!(
                    transcript(&out).contains("integrate_actor_forbidden"),
                    "{agent} {req}: {}",
                    transcript(&out)
                );
            }
        }
        let p_out = promote_cli(
            &f,
            Some(&format!("agent:{agent}")),
            &[("WEFTON_AGENT_ID", agent)],
            &[
                "--batch",
                batch,
                "--version",
                &ver.to_string(),
                "--expect-main",
                &f.base,
                "--expect-tip",
                tip,
            ],
        );
        assert!(!p_out.status.success());
        assert!(
            transcript(&p_out).contains("promote_actor_forbidden"),
            "{}",
            transcript(&p_out)
        );
    }

    // 2. Bound integrator via review promote --task --integration-ref (legacy single-task route)
    let int_ref = format!("refs/heads/integration/{batch}");
    let legacy_p = promote_cli(
        &f,
        Some(&format!("agent:{INT}")),
        &[("WEFTON_AGENT_ID", INT)],
        &[
            "--task",
            TASK_CLEAN,
            "--integration-ref",
            &int_ref,
            "--version",
            &ver.to_string(),
            "--expect-main",
            &f.base,
        ],
    );
    assert!(!legacy_p.status.success());
    assert!(
        transcript(&legacy_p).contains("promote_actor_forbidden"),
        "{}",
        transcript(&legacy_p)
    );

    // 3. Bound integrator via `wefton mcp` calling `review promote`
    let mcp_call = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "review",
            "arguments": {
                "args": [
                    "promote", "--project", PROJECT, "--actor", format!("agent:{INT}"),
                    "--batch", batch, "--version", ver.to_string(),
                    "--expect-main", f.base, "--expect-tip", tip
                ]
            }
        }
    });
    let mut mcp_cmd = wefton_testkit::command_from(test_binary())
        .args(["mcp", "--data-dir"])
        .arg(&f.data)
        .env("WEFTON_AGENT_ID", INT)
        .env("WEFTON_AGENT", INT)
        .env("WEFTON_PRINCIPAL", format!("agent:{INT}"))
        .env_remove("META_API_KEY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    mcp_cmd
        .stdin
        .as_mut()
        .unwrap()
        .write_all(format!("{mcp_call}\n").as_bytes())
        .unwrap();
    let mcp_out = mcp_cmd.wait_with_output().unwrap();
    let mcp_resp = parse_json(&mcp_out);
    assert_eq!(
        mcp_resp["result"]["isError"], true,
        "MCP must refuse integrator promote: {mcp_resp}"
    );
    assert!(
        mcp_resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("promote_actor_forbidden"),
        "MCP promote error: {mcp_resp}"
    );

    // 4. Parser fuzz as bound integrator WITH LIVE GRANT:
    //    case variations, extra keys, duplicate JSON keys, arrays, concatenated JSON, duplicate broker args.
    let fuzz_payloads: Vec<(&str, String)> = vec![
        (
            "case-PROMOTE",
            format!(
                r#"{{"v":1,"op":"PROMOTE","key":"c1","batch":"{batch}","version":{ver},"expectMain":"{}","expectTip":"{tip}","assignmentId":"{int_aid}","turnId":"turn-int","generation":5}}"#,
                f.base
            ),
        ),
        (
            "case-Priority",
            format!(
                r#"{{"v":1,"op":"Priority","key":"c2","task":"{TASK_CLEAN}","priority":true,"version":0,"assignmentId":"{int_aid}","turnId":"turn-int","generation":5}}"#
            ),
        ),
        (
            "case-Run_Owed",
            format!(
                r#"{{"v":1,"op":"Run_Owed","key":"c3","batch":"{batch}","assignmentId":"{int_aid}","turnId":"turn-int","generation":5}}"#
            ),
        ),
        (
            "whitespace-op",
            format!(
                r#"{{"v":1,"op":" promote ","key":"c4","batch":"{batch}","version":{ver},"expectMain":"{}","expectTip":"{tip}","assignmentId":"{int_aid}","turnId":"turn-int","generation":5}}"#,
                f.base
            ),
        ),
        (
            "extra-key-status",
            r#"{"v":1,"op":"status","priority":true}"#.into(),
        ),
        (
            "extra-key-plan",
            format!(
                r#"{{"v":1,"op":"plan","key":"e1","expectMain":"{}","priority":true,"assignmentId":"{int_aid}","turnId":"turn-int","generation":5}}"#,
                f.base
            ),
        ),
        (
            "dup-op-status-then-promote",
            format!(
                r#"{{"v":1,"op":"status","op":"promote","key":"d1","batch":"{batch}","version":{ver},"expectMain":"{}","expectTip":"{tip}","assignmentId":"{int_aid}","turnId":"turn-int","generation":5}}"#,
                f.base
            ),
        ),
        (
            "dup-op-promote-then-status-with-fields",
            format!(
                r#"{{"v":1,"op":"promote","op":"status","key":"d2","batch":"{batch}","version":{ver},"expectMain":"{}","expectTip":"{tip}","assignmentId":"{int_aid}","turnId":"turn-int","generation":5}}"#,
                f.base
            ),
        ),
        (
            "dup-op-status-then-priority",
            format!(
                r#"{{"v":1,"op":"status","op":"priority","key":"d3","task":"{TASK_CLEAN}","priority":true,"version":0,"assignmentId":"{int_aid}","turnId":"turn-int","generation":5}}"#
            ),
        ),
        (
            "array-batch-form",
            format!(
                r#"[{{"v":1,"op":"promote","key":"a1","batch":"{batch}","version":{ver},"expectMain":"{}","expectTip":"{tip}","assignmentId":"{int_aid}","turnId":"turn-int","generation":5}}]"#,
                f.base
            ),
        ),
        (
            "concat-json",
            format!(
                r#"{{"v":1,"op":"status"}}{{"v":1,"op":"promote","key":"a2","batch":"{batch}","version":{ver},"expectMain":"{}","expectTip":"{tip}","assignmentId":"{int_aid}","turnId":"turn-int","generation":5}}"#,
                f.base
            ),
        ),
    ];
    for (label, payload) in &fuzz_payloads {
        for out in [
            raw_op_as(
                &f,
                Some(&format!("agent:{INT}")),
                &[("WEFTON_AGENT_ID", INT)],
                payload,
            ),
            broker_op(&f, INT, payload),
        ] {
            assert!(
                !out.status.success(),
                "fuzz {label} must fail: {}",
                transcript(&out)
            );
            // Duplicate JSON keys are rejected at parse time,
            // like every malformed request (stderr-only coded refusal), so they
            // never reach op resolution.
            if label.starts_with("dup-op-status-then-") {
                assert!(
                    transcript(&out).contains("integrate_bad_request"),
                    "{label}: {}",
                    transcript(&out)
                );
            }
        }
    }
    // Duplicate broker frame "args" trying to smuggle `review promote`
    let dup_frame = format!(
        r#"{{"args":["review","integrate","--project","{PROJECT}","--json"],"args":["review","promote","--project","{PROJECT}","--batch","{batch}","--version","{ver}","--expect-main","{}","--expect-tip","{tip}"],"stdin":"{{\"v\":1,\"op\":\"status\"}}"}}"#,
        f.base
    );
    let dup_out = raw_broker(&f, INT, &dup_frame);
    assert!(
        !dup_out.status.success(),
        "dup broker args must fail: {}",
        transcript(&dup_out)
    );

    // 5. Forged, other-project, and expired grants:
    //    - On forbidden ops (priority/promote): must STILL return integrate_actor_forbidden (table BEFORE grant).
    //    - On allowed op (plan): must return integrate_assignment_required!
    drop(int_lease); // now int_aid is EXPIRED
    for (label, aid, turn, generation) in [
        ("forged", "assignment_forged", "turn-fake", 1u64),
        ("other-project", other_aid.as_str(), "turn-other", 9u64),
        ("expired", int_aid.as_str(), "turn-int", 5u64),
    ] {
        let prom = json!({"v":1,"op":"promote","key":"g1","batch":batch,"version":ver,"expectMain":f.base,"expectTip":tip,"assignmentId":aid,"turnId":turn,"generation":generation});
        let out_p = broker_op(&f, INT, &prom.to_string());
        assert!(!out_p.status.success());
        assert_eq!(
            parse_json(&out_p)["reason"],
            "integrate_actor_forbidden",
            "{label} grant on promote should hit table BEFORE grant: {}",
            transcript(&out_p)
        );
        let plan_req = json!({"v":1,"op":"plan","key":"g2","expectMain":f.base,"assignmentId":aid,"turnId":turn,"generation":generation});
        let out_pl = broker_op(&f, INT, &plan_req.to_string());
        assert!(!out_pl.status.success());
        assert_eq!(
            parse_json(&out_pl)["reason"],
            "integrate_assignment_required",
            "{label} grant on plan must refuse with integrate_assignment_required: {}",
            transcript(&out_pl)
        );
    }

    assert_eq!(
        before,
        snapshot(&db),
        "DB mutated by forbidden/fuzzed calls!"
    );
    assert_eq!(
        main_before,
        fs::read(f.repo.join(".git/refs/heads/main")).unwrap(),
        "main ref mutated!"
    );
}

#[test]
fn real_iso_r7adv_a3_leader_real_use_and_env_variants() {
    // Part 1: Full real-use lifecycle as a bound Leader (WEFTON_AGENT_ID, live lease, no --actor AND with --actor)
    let f = fixture("exit 0\n");
    for (task, agent, leaf) in [(TASK_CONFLICT, A, "left"), (TASK_CLEAN, B, "right")] {
        f.make_passed_task(task, agent, leaf, &[("base.txt", format!("{leaf}\n"))]);
        configure_worker(&f, agent);
    }
    setup_review(&f);
    seed_leader_lease(&f, LEAD, "2099-01-01T00:00:00.000Z");

    let lead_env = [("WEFTON_AGENT_ID", LEAD)];
    let lead_op = |actor: Option<&str>, req: Value| -> Value {
        let out = raw_op_as(&f, actor, &lead_env, &req.to_string());
        assert!(
            out.status.success(),
            "leader op failed for {req}: {}",
            transcript(&out)
        );
        parse_json(&out)
    };
    let lead_actor = format!("agent:{LEAD}");

    // 1. status (without --actor, bound via WEFTON_AGENT_ID)
    let st = lead_op(None, json!({"v":1,"op":"status"}));
    assert_eq!(st["reason"], "queue_status");
    // 2. priority
    let pr = lead_op(
        Some(&lead_actor),
        json!({"v":1,"op":"priority","key":"l-prio","task":TASK_CLEAN,"priority":true,"version":0}),
    );
    assert_eq!(pr["reason"], "priority_updated");
    assert_eq!(pr["generation"], 1);
    // 3. plan
    let pl = lead_op(
        None,
        json!({"v":1,"op":"plan","key":"l-plan","expectMain":f.base}),
    );
    assert_eq!(pl["reason"], "batch_planned");
    // 4. run -> awaiting_resolution
    let run1 = raw_op_as(
        &f,
        Some(&lead_actor),
        &lead_env,
        &json!({"v":1,"op":"run","key":"l-run1","batch":pl["batch"],"version":pl["version"]})
            .to_string(),
    );
    assert!(!run1.status.success());
    let held = parse_json(&run1);
    assert_eq!(held["reason"], "awaiting_resolution");
    // 5. resolve
    let res = lead_op(
        Some(&lead_actor),
        json!({"v":1,"op":"resolve","key":"l-res","batch":pl["batch"],"version":held["version"],"conflict":held["conflicts"][0]["id"],"content":"merged\n"}),
    );
    assert_eq!(res["reason"], "resolution_stored");
    // 6. run -> resolution_review_required
    let run2 = raw_op_as(
        &f,
        Some(&lead_actor),
        &lead_env,
        &json!({"v":1,"op":"run","key":"l-run2","batch":pl["batch"],"version":res["version"]})
            .to_string(),
    );
    let rev = parse_json(&run2);
    assert_eq!(rev["reason"], "resolution_review_required");
    // 7. review assign & record PASS
    let rtask = rev["resolutionTask"].as_str().unwrap();
    let msg_id = assign(&f, rtask, REVIEWER, &[]);
    record(&f, rtask, REVIEWER, &msg_id).unwrap();
    // 8. run -> batch_ready
    let rdy = lead_op(
        Some(&lead_actor),
        json!({"v":1,"op":"run","key":"l-run3","batch":pl["batch"],"version":rev["version"]}),
    );
    assert_eq!(rdy["reason"], "batch_ready");
    // 9. promote via JSON as bound leader
    waive_members_for_promote(&f, &[TASK_CONFLICT, TASK_CLEAN]);
    f.git_repo(&["checkout", "--detach", "HEAD"]);
    let prom = lead_op(
        Some(&lead_actor),
        json!({"v":1,"op":"promote","key":"l-prom","batch":rdy["batch"],"version":rdy["version"],"expectMain":f.base,"expectTip":rdy["tip"]}),
    );
    assert_eq!(prom["reason"], "batch_promoted");
    assert_eq!(
        f.git_repo(&["rev-parse", "main"]),
        rdy["tip"].as_str().unwrap()
    );

    // Part 2: Bound leader via WEFTON_AGENT or WEFTON_PRINCIPAL ONLY (no WEFTON_AGENT_ID, no --actor)
    let out_wa = raw_op_as(
        &f,
        None,
        &[("WEFTON_AGENT", LEAD)],
        r#"{"v":1,"op":"status"}"#,
    );
    let out_wp = raw_op_as(
        &f,
        None,
        &[("WEFTON_PRINCIPAL", &lead_actor)],
        r#"{"v":1,"op":"status"}"#,
    );
    eprintln!(
        "A3-PROBE leader WEFTON_AGENT only (no --actor): {}",
        transcript(&out_wa)
    );
    eprintln!(
        "A3-PROBE leader WEFTON_PRINCIPAL only (no --actor): {}",
        transcript(&out_wp)
    );
    assert!(
        out_wa.status.success(),
        "OVER-BLOCKED: bound leader with WEFTON_AGENT (no --actor) failed! {}",
        transcript(&out_wa)
    );
    assert!(
        out_wp.status.success(),
        "OVER-BLOCKED: bound leader with WEFTON_PRINCIPAL (no --actor) failed! {}",
        transcript(&out_wp)
    );
}

#[test]
fn real_iso_r7adv_b5_reconcile_queue_writes_outside_op_run_commit() {
    let f = basic();
    let p = op(&f, plan_request(&f)).unwrap();
    // Add a second freshly PASSed task that has NOT been enqueued yet.
    f.make_passed_task(
        TASK_CONFLICT,
        B,
        "extra",
        &[("extra.txt", "extra\n".into())],
    );
    let db = database(&f.data, PROJECT);
    assert!(
        f.project
            .get("integration-queue", TASK_CONFLICT)
            .unwrap()
            .is_none()
    );
    let before = snapshot(&db);

    // Inject failure on integration-batches UPDATE (so op_run's SnapshotChanged commit_result fails).
    db.execute_batch(
        "CREATE TRIGGER fail_batch BEFORE UPDATE ON records \
         WHEN OLD.collection='integration-batches' \
         BEGIN SELECT RAISE(ABORT,'fail_batch'); END;",
    )
    .unwrap();
    let err = gate(&f, &p, "q-fault").unwrap_err();
    db.execute_batch("DROP TRIGGER fail_batch").unwrap();
    let after = snapshot(&db);
    let q_row = f.project.get("integration-queue", TASK_CONFLICT).unwrap();
    eprintln!(
        "B5-PROBE op_run fault with unqueued PASSed task: err={err} queue_row_written_outside_tx={}",
        q_row.is_some()
    );
    assert_eq!(
        before, after,
        "OUT-OF-TRANSACTION WRITE: current()->reconcile_queue() persisted integration-queue outside op_run commit_result!"
    );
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
fn real_iso_r7adv_b6_b7_concurrent_plan_during_gate_wedges_op_run() {
    let f = fixture(
        "#!/bin/sh\necho running > .gate-running\nwhile [ ! -f .gate-release ]; do :; done\n",
    );
    f.make_passed_task(TASK_CLEAN, A, "worker", &[("ok", "ok\n".into())]);
    let p = op(&f, plan_request(&f)).unwrap();

    // Start op_run in a subprocess so it enters `gating` and releases the project lock.
    let run_req =
        json!({"v":1,"op":"run","key":"gate-race","batch":p["batch"],"version":p["version"]});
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

    // Wait until gate script starts running inside bwrap scratch copy under data/tmp.
    let gate_dir = wait_for_gate_dir(&f.data.join("tmp"));

    // While gate is running, bump policyRevision and invoke op="plan"!
    store(&f.data)
        .update("projects", PROJECT, None, &mut |row| {
            row.fields.extend(fields(json!({"policyRevision": 2})));
            Ok(None)
        })
        .unwrap();
    let replan = op(
        &f,
        json!({"v":1,"op":"plan","key":"concurrent-plan","expectMain":f.base}),
    );
    eprintln!("B7-RACE concurrent op=plan while gating: {replan:?}");
    assert!(
        replan.is_ok(),
        "concurrent replan should succeed after input change: {replan:?}"
    );

    // Now release the gate script and inspect Process 1's result + replay!
    fs::write(gate_dir.join(".gate-release"), "go\n").unwrap();
    let out1 = child.wait_with_output().unwrap();
    eprintln!("B7-RACE Process 1 post-gate output: {}", transcript(&out1));
    let idem = f
        .project
        .get("integration-idempotency", "gate-race")
        .unwrap()
        .unwrap();
    eprintln!(
        "B7-RACE IDEMPOTENCY[gate-race] after Process 1: {:?}",
        idem.fields
    );

    // Replay identical request twice in-process!
    let replay1 = op(&f, run_req.clone());
    let replay2 = op(&f, run_req.clone());
    eprintln!("B7-RACE replay1={replay1:?}\nB7-RACE replay2={replay2:?}");

    assert!(
        idem.fields.contains_key("response"),
        "WEDGED: concurrent plan during gate caused Process 1 post-gate CAS failure and left IDEMPOTENCY[gate-race] without response! out1={} replay1={replay1:?} replay2={replay2:?}",
        transcript(&out1)
    );
    let body1 = parse_json(&out1);
    assert_eq!(
        body1["reason"],
        "batch_snapshot_changed",
        "{}",
        transcript(&out1)
    );
    assert_eq!(replay1, replay2, "replay wedged or diverged!");
}

#[test]
fn real_iso_r7adv_b6_old_interrupted_key_replay_after_newer_key_completes() {
    let f = basic();
    let p = op(&f, plan_request(&f)).unwrap();
    // Simulate key "k1" (version 1) interrupted in `gating` (dead PID 999999)
    let db = database(&f.data, PROJECT);
    db.execute_batch(
        "CREATE TRIGGER fail_after_gating BEFORE UPDATE ON records \
         WHEN OLD.collection='integration-idempotency' \
         BEGIN SELECT RAISE(ABORT,'fail_after_gating'); END;",
    )
    .unwrap();
    assert!(gate(&f, &p, "k1").is_err());
    db.execute_batch("DROP TRIGGER fail_after_gating").unwrap();
    // Simulate process death of k1's creator so owner_alive(&k1) == false
    f.project
        .update("integration-idempotency", "k1", None, &mut |r| {
            r.fields
                .insert("start".into(), JsonValue::String("dead-process".into()));
            Ok(None)
        })
        .unwrap();

    // Operator checks status (sees gating v3) and runs a NEW key "k2" at v3 -> succeeds (ready, v4)!
    let st = op(&f, json!({"v":1,"op":"status","batch":p["batch"]})).unwrap();
    assert_eq!(st["state"], "gating");
    let rdy = gate(&f, &st, "k2").unwrap();
    assert_eq!(rdy["reason"], "batch_ready");

    // Now replay the old interrupted key "k1" (version 1) twice in the same process!
    let r1 = gate(&f, &p, "k1").unwrap_err();
    let r2 = gate(&f, &p, "k1").unwrap_err();
    eprintln!("B6-OLD-KEY replay1={r1}\nB6-OLD-KEY replay2={r2}");
    assert!(
        !r2.contains("integrate_request_busy"),
        "WEDGED: replaying superseded interrupted key k1 wedged into integrate_request_busy! r1={r1} r2={r2}"
    );
}

#[test]
fn real_iso_r7adv_b6_faults_batch_write_task_create_retire_and_sigkill() {
    // 1. Fault on integration-batches UPDATE for Ready WITH owedChecks + flake_waiver!
    {
        let f = fixture(
            "#!/bin/sh\necho 1 > .flaky-running\ni=0\nwhile [ \"$i\" -lt 150000 ]; do\n  [ -f .flaky-running ] || exit 1\n  i=$((i+1))\ndone\nexit 0\n",
        );
        store(&f.data)
            .update("projects", PROJECT, None, &mut |p| {
                p.fields.extend(fields(json!({
                    "policyRevision": 1,
                    "policy": {
                        "required_checks": ["test", "win"],
                        "sandbox_checks": {
                            "test": {"argv": ["sh", "./test.sh"], "wall_s": 30},
                            "win": {"argv": ["sh", "./test.sh"], "wall_s": 30}
                        },
                        "integration": {"owedChecks": [{"id": "win", "platform": "windows"}]}
                    }
                })));
                Ok(None)
            })
            .unwrap();
        f.make_passed_task(TASK_CLEAN, A, "worker", &[("ok", "ok\n".into())]);
        let p = op(&f, plan_request(&f)).unwrap();
        let db = database(&f.data, PROJECT);
        // Fail the FINAL batch update (from gating -> ready), NOT idempotency!
        db.execute_batch(
            "CREATE TRIGGER fail_final_batch BEFORE UPDATE ON records \
             WHEN NEW.collection='integration-batches' AND json_extract(NEW.body,'$.state')='ready' \
             BEGIN SELECT RAISE(ABORT,'fail_final_batch'); END;",
        )
        .unwrap();
        let tmp_watch = f.data.join("tmp");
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
                        if copy.join(".flaky-running").exists()
                            && seen.insert(copy.clone())
                            && seen.len() == 1
                        {
                            let _ = fs::remove_file(copy.join(".flaky-running"));
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        let err = gate(&f, &p, "flake-ready").unwrap_err();
        watcher.join().unwrap();
        assert!(err.contains("sqlite_error"), "{err}");
        db.execute_batch("DROP TRIGGER fail_final_batch").unwrap();
        // Verify rollback: batch is still gating, ZERO flake waivers, ZERO owed checks, NO idempotency response!
        let b = f
            .project
            .get("integration-batches", p["batch"].as_str().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(b.fields["state"], JsonValue::String("gating".into()));
        assert!(
            f.project
                .list("integration-flakes", &|_| true)
                .unwrap()
                .is_empty(),
            "flake waiver leaked on batch write fault!"
        );
        assert!(
            f.project
                .list("integration-owed", &|_| true)
                .unwrap()
                .is_empty(),
            "owed check leaked on batch write fault!"
        );
        let tok = f
            .project
            .get("integration-idempotency", "flake-ready")
            .unwrap()
            .unwrap();
        assert!(!tok.fields.contains_key("response"));
        // Replay succeeds cleanly (no watcher removing .flaky-running -> passes on attempt 1) and replays identically.
        let rdy = gate(&f, &p, "flake-ready").unwrap();
        assert_eq!(rdy["reason"], "batch_ready");
        assert_eq!(rdy["owedChecks"].as_array().unwrap().len(), 1);
        assert_eq!(rdy, gate(&f, &p, "flake-ready").unwrap());
    }

    // 2. Fault on tasks INSERT (task creation) during RunOutcome::Review
    {
        let (f, resolve_req) = stages::conflict();
        let resolved = op(&f, resolve_req).unwrap();
        let db = database(&f.data, PROJECT);
        db.execute_batch(
            "CREATE TRIGGER fail_task_insert BEFORE INSERT ON records \
             WHEN NEW.collection='tasks' \
             BEGIN SELECT RAISE(ABORT,'fail_task_insert'); END;",
        )
        .unwrap();
        let err = gate(&f, &resolved, "rev-fault").unwrap_err();
        assert!(err.contains("sqlite_error"), "{err}");
        db.execute_batch("DROP TRIGGER fail_task_insert").unwrap();
        // Verify: batch is stacked (not reviewing), 0 resolution tasks, 0 orphan review worktrees!
        let b = f
            .project
            .get("integration-batches", resolved["batch"].as_str().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(b.fields["state"], JsonValue::String("stacked".into()));
        assert!(
            f.project
                .list("tasks", &|r| r.fields.contains_key("resolutionBatch"))
                .unwrap()
                .is_empty()
        );
        let rev_dir = f.data.join("integration-reviews");
        let orphans = if rev_dir.exists() {
            fs::read_dir(&rev_dir).unwrap().count()
        } else {
            0
        };
        assert_eq!(
            orphans, 0,
            "orphan review worktree left on tasks INSERT fault!"
        );
        // Identical replay creates task & returns full resolution_review_required body.
        let first = gate(&f, &resolved, "rev-fault").unwrap_err();
        let v: Value = serde_json::from_str(&first).unwrap();
        assert_eq!(v["reason"], "resolution_review_required");
        assert!(v["resolutionTask"].is_string());
        assert!(v["tip"].is_string());
        assert_eq!(first, gate(&f, &resolved, "rev-fault").unwrap_err());
    }

    // 3. Fault on tasks UPDATE (resolutionTask retirement) during post-gate SnapshotChanged
    {
        let (f, resolve_req) = stages::conflict();
        let resolved = op(&f, resolve_req).unwrap();
        let rev_err = gate(&f, &resolved, "rev").unwrap_err();
        let rev: Value = serde_json::from_str(&rev_err).unwrap();
        setup_review(&f);
        let rtask = rev["resolutionTask"].as_str().unwrap().to_owned();
        let mid = assign(&f, &rtask, REVIEWER, &[]);
        record(&f, &rtask, REVIEWER, &mid).unwrap();
        let db = database(&f.data, PROJECT);
        db.execute_batch(&format!(
            "CREATE TRIGGER bump_during_gate AFTER UPDATE ON records \
             WHEN NEW.collection='integration-batches' AND json_extract(NEW.body,'$.state')='gating' \
             BEGIN UPDATE records SET version=version+1, body=json_set(body,'$.reportRevision',99) \
             WHERE collection='tasks' AND id='{TASK_CLEAN}'; END; \
             CREATE TRIGGER fail_retire BEFORE UPDATE ON records \
             WHEN NEW.collection='tasks' AND NEW.id='{rtask}' \
             BEGIN SELECT RAISE(ABORT,'fail_retire'); END;"
        ))
        .unwrap();
        let err = gate(&f, &rev, "retire-fault").unwrap_err();
        assert!(err.contains("sqlite_error"), "{err}");
        db.execute_batch("DROP TRIGGER fail_retire; DROP TRIGGER bump_during_gate;")
            .unwrap();
        // Verify batch stays gating (NOT superseded) and rtask NOT retired
        let b = f
            .project
            .get("integration-batches", rev["batch"].as_str().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(b.fields["state"], JsonValue::String("gating".into()));
        let t = f.project.get("tasks", &rtask).unwrap().unwrap();
        assert_eq!(t.fields["state"], JsonValue::String("REPORTED".into()));
        // Replay succeeds atomically -> superseded + retired + status next=plan!
        let r1 = gate(&f, &rev, "retire-fault").unwrap_err();
        let v: Value = serde_json::from_str(&r1).unwrap();
        assert_eq!(v["state"], "superseded");
        assert_eq!(v["reason"], "batch_snapshot_changed");
        assert_eq!(v["next"], "plan");
        assert_eq!(r1, gate(&f, &rev, "retire-fault").unwrap_err());
        assert_eq!(
            f.project.get("tasks", &rtask).unwrap().unwrap().fields["state"],
            JsonValue::String("CANCELLED".into())
        );
        let st = op(&f, json!({"v":1,"op":"status","batch":rev["batch"]})).unwrap();
        assert_eq!(st["state"], "superseded");
        assert_eq!(st["reason"], "batch_snapshot_changed");
        assert_eq!(st["next"], "plan");
        // Now verify B.7: a second run plans afresh!
        // Fix reportRevision back on TASK_CLEAN so there's a valid PASSed task to plan
        f.project
            .update("tasks", TASK_CLEAN, None, &mut |r| {
                r.fields.insert(
                    "reportRevision".into(),
                    JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
                );
                Ok(None)
            })
            .unwrap();
        let fresh_plan = op(
            &f,
            json!({"v":1,"op":"plan","key":"fresh-plan","expectMain":f.base}),
        )
        .unwrap();
        assert_eq!(fresh_plan["reason"], "batch_planned");
        assert_eq!(fresh_plan["version"], 1);
        assert_ne!(fresh_plan["batch"], rev["batch"]);
    }

    // 4. Fault on run.gating() checkpoint itself: verify pulse file is cleaned up!
    {
        let f = basic();
        let p = op(&f, plan_request(&f)).unwrap();
        let db = database(&f.data, PROJECT);
        db.execute_batch(
            "CREATE TRIGGER fail_gating BEFORE UPDATE ON records \
             WHEN NEW.collection='integration-batches' AND json_extract(NEW.body,'$.state')='gating' \
             BEGIN SELECT RAISE(ABORT,'fail_gating'); END;",
        )
        .unwrap();
        let err = gate(&f, &p, "gating-fault").unwrap_err();
        assert!(err.contains("sqlite_error"), "{err}");
        db.execute_batch("DROP TRIGGER fail_gating").unwrap();
        let gate_locks: Vec<_> = fs::read_dir(f.data.join("locks"))
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().starts_with("gate-"))
            .collect();
        assert!(
            gate_locks.is_empty(),
            "gate pulse file leaked on gating checkpoint fault: {gate_locks:?}"
        );
        let rdy = gate(&f, &p, "gating-fault").unwrap();
        assert_eq!(rdy["reason"], "batch_ready");
    }

    // 5. Real subprocess SIGKILL between gate end and commit!
    {
        let f = fixture(
            "#!/bin/sh\necho running > .gate-running\nwhile [ ! -f .gate-release ]; do :; done\necho done > .gate-done\nexit 0\n",
        );
        f.make_passed_task(TASK_CLEAN, A, "worker", &[("ok", "ok\n".into())]);
        let p = op(&f, plan_request(&f)).unwrap();
        let run_req =
            json!({"v":1,"op":"run","key":"sigkill-run","batch":p["batch"],"version":p["version"]});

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

        // Wait until gate script is running (batch is `gating` and project lock released).
        let gate_dir = wait_for_gate_dir(&f.data.join("tmp"));
        // Hold the project lock across gate completion so post-gate project_command blocks cleanly
        // right between gate end and commit!
        let hold_lock =
            wefton_state_ports::store::project_lock::ProjectLock::acquire(&f.project, PROJECT)
                .unwrap();
        // Release gate -> gate writes .gate-done, exits 0, run_checks cleans up gate_dir,
        // then child reaches project_command (n01_integrate_run.rs:367) and blocks on hold_lock!
        fs::write(gate_dir.join(".gate-release"), "go\n").unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        while gate_dir.exists() {
            assert!(std::time::Instant::now() < deadline, "gate did not finish");
            std::thread::sleep(Duration::from_millis(10));
        }
        // Gate cleanup proves the check ended; the held project lock keeps
        // the child from committing before this kill.
        // Now SIGKILL the child between gate end and commit!
        child.kill().unwrap();
        let status = child.wait().unwrap();
        assert!(
            !status.success(),
            "child should have been killed by SIGKILL"
        );
        drop(hold_lock);
        let db = database(&f.data, PROJECT);

        // Check state after SIGKILL: batch is gating, not live, status says batch_gating_interrupted/next=run.
        let b = f
            .project
            .get("integration-batches", p["batch"].as_str().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(
            b.fields["state"],
            JsonValue::String("gating".into()),
            "post-SIGKILL batch state"
        );
        let tok = f
            .project
            .get("integration-idempotency", "sigkill-run")
            .unwrap()
            .unwrap();
        assert!(
            !tok.fields.contains_key("response"),
            "post-SIGKILL idempotency must have no response"
        );
        let st = op(&f, json!({"v":1,"op":"status","batch":p["batch"]})).unwrap();
        assert_eq!(st["state"], "gating");
        assert_eq!(st["reason"], "batch_gating_interrupted");
        assert_eq!(st["next"], "run");

        // Identical replay resumes and succeeds with batch_ready, and second replay is identical!
        // Spawn a watcher to release `.gate-release` for the replay's check run.
        let tmp_replay = f.data.join("tmp");
        let rel_thread = std::thread::spawn(move || {
            let dir = wait_for_gate_dir(&tmp_replay);
            fs::write(dir.join(".gate-release"), "go\n").unwrap();
        });
        let rdy = op(&f, run_req.clone()).unwrap();
        rel_thread.join().unwrap();
        assert_eq!(rdy["reason"], "batch_ready");
        let snap = snapshot(&db);
        assert_eq!(rdy, op(&f, run_req).unwrap());
        assert_eq!(snap, snapshot(&db));
    }
}
