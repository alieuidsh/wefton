use super::*;
const A: &str = "agent_00000000000000000000000000000001";
const B: &str = "agent_00000000000000000000000000000002";
const REVIEWER: &str = "agent_00000000000000000000000000000003";
pub(super) fn fixture(script: &str) -> Fixture {
    let f = Fixture::new(
        json!({"required_checks":["test"],"sandbox_checks":{"test":{"argv":["sh","./test.sh"],"wall_s":30}}}),
    );
    fs::write(f.repo.join("test.sh"), script).unwrap();
    for file in ["second.txt", ".npmrc"] {
        fs::write(f.repo.join(file), "base\n").unwrap();
    }
    f.git_repo(&["add", "--all"]);
    f.git_repo(&["commit", "-m", "gate"]);
    let base = f.git_repo(&["rev-parse", "main"]);
    f.init_sandbox();
    Fixture { base, ..f }
}
fn ok(out: Output) -> Value {
    assert!(out.status.success(), "{}", transcript(&out));
    parse_json(&out)
}
fn plan(f: &Fixture) -> Value {
    ok(f.op(&json!({"v":1,"op":"plan","key":"plan","expectMain":f.base})))
}
pub(super) fn run(f: &Fixture, p: &Value, key: &str) -> Output {
    f.op(&json!({"v":1,"op":"run","batch":p["batch"],"version":p["version"],"key":key}))
}
fn command(f: &Fixture, args: &[&str]) -> Output {
    wefton_testkit::command_from(test_binary())
        .args(["review"])
        .args(args)
        .args(["--project", PROJECT, "--data-dir"])
        .arg(&f.data)
        .env_remove("META_API_KEY")
        .output()
        .unwrap()
}
fn promote(f: &Fixture, p: &Value) -> Output {
    command(
        f,
        &[
            "promote",
            "--actor",
            HUMAN,
            "--batch",
            p["batch"].as_str().unwrap(),
            "--version",
            &p["version"].to_string(),
            "--expect-main",
            &f.base,
            "--expect-tip",
            p["tip"].as_str().unwrap(),
        ],
    )
}
fn setup_review(f: &Fixture) {
    insert(
        &store(&f.data),
        "model-policy",
        "policy",
        json!({"catalog":[{"model":"gpt-5.6-terra","cli":"test.cli","cliId":"gpt-5.6-terra","efforts":["low","high"]},{"model":"claude-opus-4","cli":"test.cli","cliId":"claude-opus-4","efforts":["low","high"]}]}),
    );
    insert(
        &f.project,
        "agents",
        REVIEWER,
        json!({"projectId":PROJECT,"role":"reviewer","name":"reviewer","status":"IDLE","runtimePluginId":"test.cli","modelId":"claude-opus-4","vendor":"anthropic","effort":"high","createdAt":"2025-01-01T00:00:00.000Z","modelSelection":{"model":"explicit","effort":"explicit"}}),
    );
    // The promote-gate waiver helper may have seeded the leader already
    // (e.g. via `unpaid`); keep that row instead of conflicting.
    if f.project
        .get("agents", "agent_00000000000000000000000000000004")
        .unwrap()
        .is_none()
    {
        insert(
            &f.project,
            "agents",
            "agent_00000000000000000000000000000004",
            json!({"projectId":PROJECT,"role":"leader","name":"leader","status":"IDLE","runtimePluginId":"test.cli","modelId":"gpt-5.6-terra","vendor":"openai","effort":"high","createdAt":"2025-01-01T00:00:00.000Z","modelSelection":{"model":"explicit","effort":"explicit"}}),
        );
    }
}
fn approve(f: &Fixture, p: &Value) {
    resolution_verdict(f, p, "PASS");
}
fn resolution_verdict(f: &Fixture, p: &Value, verdict: &str) {
    setup_review(f);
    let t = p["resolutionTask"].as_str().unwrap();
    let assign = ok(command(
        f,
        &[
            "assign",
            t,
            "--actor",
            HUMAN,
            "--reviewer",
            REVIEWER,
            "--json",
        ],
    ));
    let id = assign["review_request"]["message_id"].as_str().unwrap();
    let sign = || {
        command(
            f,
            &[
                "record",
                t,
                "--actor",
                &format!("agent:{REVIEWER}"),
                "--reviewer",
                REVIEWER,
                "--request",
                id,
                "--verdict",
                verdict,
                "--summary",
                "reviewed both resolved paths",
            ],
        )
    };
    let signed = sign();
    if verdict == "PASS" {
        let replay = sign();
        assert!(replay.status.success(), "{}", transcript(&replay));
    }
    assert!(signed.status.success(), "{}", transcript(&signed));
}
#[test]
fn real_iso_resolution_review_then_gate_and_promote() {
    let f = fixture("exit 0\n");
    for (task, agent, leaf) in [(TASK_CONFLICT, A, "left"), (TASK_CLEAN, B, "right")] {
        f.make_passed_task(
            task,
            agent,
            leaf,
            &[
                ("base.txt", format!("{leaf} 1\n")),
                (".npmrc", format!("{leaf} 2\n")),
            ],
        );
        f.project.update("agents",agent,None,&mut|a|{a.fields.extend(fields(json!({"modelId":"gpt-5.6-terra","vendor":"openai","runtimePluginId":"test.cli"})));Ok(Some(a.clone()))}).unwrap();
    }
    let mut p = plan(&f);
    let competing = f.op(&json!({"op":"plan","v":1,"expectMain":f.base,"key":"compete"}));
    assert!(!competing.status.success());
    assert_eq!(parse_json(&competing)["reason"], "batch_active");
    assert_eq!(p["members"].as_array().unwrap().len(), 2);
    let mut ids = vec![];
    for n in 1..=2 {
        let out = run(&f, &p, &format!("stack-{n}"));
        assert!(!out.status.success(), "{}", transcript(&out));
        let held = parse_json(&out);
        assert_eq!(held["reason"], "awaiting_resolution", "{held}");
        let id = held["conflicts"][0]["id"].clone();
        assert!(!ids.contains(&id));
        // The resolver sees the three sides as blob ids it can read in the
        // repository, never the path; status shows the same view.
        let view = &held["conflicts"][0];
        assert!(view.get("path").is_none(), "{view}");
        let side = |name: &str| f.git_repo(&["cat-file", "-p", view[name].as_str().unwrap()]);
        let mut sides = vec![side("current"), side("incoming")];
        sides.sort();
        assert_eq!(sides, [format!("left {n}"), format!("right {n}")], "{view}");
        assert!(!sides.contains(&side("base")), "{view}");
        let status = ok(f.op(&json!({"v":1,"op":"status","batch":p["batch"]})));
        assert_eq!(&status["conflicts"][0], view, "{status}");
        ids.push(id.clone());
        p=ok(f.op(&json!({"v":1,"op":"resolve","batch":p["batch"],"version":held["version"],"key":format!("resolve-{n}"),"conflict":id,"content":format!("resolved {n}\n")})));
    }
    let review = parse_json(&run(&f, &p, "inspect"));
    assert_eq!(review["reason"], "resolution_review_required", "{review}");
    assert!(!promote(&f, &review).status.success());
    approve(&f, &review);
    // The resolved text came after the members' own reviews: its review and the promotion
    // name the file that the package manager obeys by itself.
    let request = f.project.list("messages", &|_| true).unwrap();
    assert!(
        request.iter().any(|row| {
            let text = format!("{:?}", row.fields);
            text.contains(".npmrc") && text.contains("the package manager obeys it")
        }),
        "{request:?}"
    );
    let ready = ok(run(&f, &review, "gate"));
    assert_eq!(ready["reason"], "batch_ready");
    let replay=ok(f.op(&json!({"v":1,"op":"resolve","batch":p["batch"],"version":ready["version"],"key":"again","conflict":ids[0],"content":"resolved 1\n"})));
    assert_eq!(replay["state"], "ready");
    assert_eq!(replay["version"], ready["version"]);
    let replaced=f.op(&json!({"v":1,"op":"resolve","batch":p["batch"],"version":ready["version"],"key":"replace","conflict":ids[0],"content":"different"}));
    assert!(!replaced.status.success());
    assert_eq!(
        parse_json(&replaced)["reason"],
        "integrate_conflict_unknown"
    );
    f.git_repo(&["checkout", "--detach", "HEAD"]);
    waive_members_for_promote(&f, &[TASK_CONFLICT, TASK_CLEAN]);
    let out = promote(&f, &ready);
    assert!(out.status.success(), "{}", transcript(&out));
    let answer = transcript(&out);
    assert!(
        answer.contains(&format!("reviewed by {REVIEWER}")),
        "{answer}"
    );
    assert!(
        !answer.contains("no review recorded for the landed commit"),
        "{answer}"
    );
    let (told, _) = wefton_state_ports::leader_inbox::peek(&f.project, PROJECT);
    assert!(
        told.iter()
            .any(|notice| notice.text.contains(".npmrc (the package manager obeys it")),
        "{:?} {}",
        told.iter().map(|notice| &notice.text).collect::<Vec<_>>(),
        transcript(&out)
    );
    let resolution = f
        .project
        .get("tasks", review["resolutionTask"].as_str().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(resolution.fields["state"], JsonValue::String("DONE".into()));
    assert_eq!(f.git_repo(&["show", "main:base.txt"]), "resolved 1");
    assert_eq!(f.git_repo(&["show", "main:.npmrc"]), "resolved 2");
    eprintln!(
        "{} {} {}",
        test_binary().display(),
        review["resolutionTask"],
        transcript(&out)
    );
}
#[test]
fn real_iso_failed_gate_cannot_promote_by_alias_or_batch() {
    let f = fixture("exit 1\n");
    let tip = f.make_passed_task(TASK_CLEAN, A, "left", &[("x", "x".into())]);
    let p = plan(&f);
    let out = run(&f, &p, "fail");
    let reused = f.op(&json!({"op":"plan","v":1,"expectMain":f.base,"key":"fail"}));
    assert!(!reused.status.success());
    assert!(transcript(&reused).contains("integrate_idempotency_reuse"));
    let retry = run(&f, &p, "fail");
    assert_eq!(out.status, retry.status);
    assert_eq!(out.stdout, retry.stdout);
    assert!(!out.status.success());
    let held = parse_json(&out);
    assert_eq!(held["reason"], "batch_gate_failed", "{held}");
    let status = ok(f.op(&json!({"v":1,"op":"status","batch":p["batch"]})));
    f.git_repo(&["checkout", "--detach", "HEAD"]);
    f.git_repo(&["branch", "reviewed", &tip]);
    assert!(!promote(&f, &status).status.success());
    let alias = command(
        &f,
        &[
            "promote",
            "--task",
            TASK_CLEAN,
            "--actor",
            HUMAN,
            "--integration-ref",
            "refs/heads/reviewed",
            "--expect-main",
            &f.base,
            "--version",
            &held["version"].to_string(),
        ],
    );
    assert!(!alias.status.success());
    assert_eq!(f.git_repo(&["rev-parse", "main"]), f.base);
    let reference = format!("refs/heads/integration/{}", p["batch"].as_str().unwrap());
    let single = command(
        &f,
        &[
            "promote",
            "--actor",
            HUMAN,
            "--task",
            TASK_CLEAN,
            "--integration-ref",
            &reference,
            "--expect-main",
            &f.base,
            "--version",
            &held["version"].to_string(),
        ],
    );
    assert!(!single.status.success());
    assert!(transcript(&single).contains("promote_review_mismatch"));
    assert_eq!(f.git_repo(&["rev-parse", "main"]), f.base);
    std::thread::sleep(Duration::from_millis(1100));
    let again = parse_json(&run(&f, &held, "fail2"));
    assert_eq!(again["reason"], "batch_gate_failed", "{again}");
    eprintln!(
        "{} gate failed twice, both promotions refused, main {}",
        test_binary().display(),
        f.base
    );
}
#[test]
fn priority_and_membership_fence_an_unpublished_ref() {
    let f = fixture("exit 0\n");
    f.make_passed_task(TASK_CLEAN, A, "left", &[("x", "x".into())]);
    let p = plan(&f);
    let reference = format!("refs/heads/integration/{}", p["batch"].as_str().unwrap());
    f.git_repo(&["update-ref", &reference, &f.base]);
    let replan = f.op(&json!({"v":1,"op":"plan","key":"plan2","expectMain":f.base}));
    assert!(!replan.status.success());
    assert_eq!(f.git_repo(&["rev-parse", &reference]), f.base);
    let priority = |version| {
        f.op(&json!({"v":1,"op":"priority","version":version,"key":format!("priority-{version}"),"task":TASK_CLEAN,"priority":true}))
    };
    assert!(!priority(999999).status.success());
    assert!(priority(0).status.success());
    let stale = run(&f, &p, "old");
    assert!(!stale.status.success());
    assert!(transcript(&stale).contains("batch_snapshot_changed"));
}
#[test]
fn real_iso_wrong_tip_and_policy_change_block_promotion() {
    let f = fixture("exit 0\n");
    f.make_passed_task(TASK_CLEAN, A, "left", &[("x", "x".into())]);
    let mut ready = ok(run(&f, &plan(&f), "ready"));
    f.git_repo(&["checkout", "--detach", "HEAD"]);
    let batch = ready["batch"].as_str().unwrap().to_owned();
    let orig = f
        .project
        .get("integration-batches", &batch)
        .unwrap()
        .unwrap();
    let checks = ready["checks"].clone();
    let mut corrupt = vec![json!([]), json!([checks[0], checks[0]])];
    for (field, value) in [
        ("tip", json!(f.base)),
        ("outcome", json!("other")),
        ("id", json!("unknown")),
        ("attempts", json!(0)),
    ] {
        let mut c = checks.clone();
        c[0][field] = value;
        corrupt.push(c);
    }
    for (field, value) in [
        ("infraError", json!(true)),
        ("truncated", json!(true)),
        ("success", json!(false)),
        ("complete", Value::Null),
        ("digest", json!("wrong")),
    ] {
        let mut c = checks.clone();
        c[0]["evidence"][0][field] = value;
        corrupt.push(c);
    }
    for bad in corrupt {
        let row = f
            .project
            .update("integration-batches", &batch, None, &mut |row| {
                row.fields.extend(fields(json!({"checks":bad})));
                Ok(Some(row.clone()))
            })
            .unwrap()
            .value;
        ready["version"] = json!(row.version);
        assert!(!promote(&f, &ready).status.success());
    }
    let row = f
        .project
        .update("integration-batches", &batch, None, &mut |row| {
            row.fields = orig.fields.clone();
            Ok(Some(row.clone()))
        })
        .unwrap()
        .value;
    ready["version"] = json!(row.version);
    store(&f.data)
        .update("projects", PROJECT, None, &mut |row| {
            row.fields.extend(fields(json!({"policyRevision":2})));
            Ok(Some(row.clone()))
        })
        .unwrap();
    assert!(!promote(&f, &ready).status.success());
    assert_eq!(f.git_repo(&["rev-parse", "main"]), f.base);
}

#[test]
fn valid_project_open_stdin_expires() {
    let f = fixture("exit 0\n");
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
    let _noted = wefton_testkit::testproc::NotedSpawn::note(&child);
    let _pipe = child.stdin.take().unwrap();
    let start = std::time::Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > Duration::from_secs(60) {
            assert!(child.id() > 1);
            let _ = child.kill();
            let _ = child.wait();
            panic!("unbounded stdin read")
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let out = child.wait_with_output().unwrap();
    assert!(!out.status.success());
    assert!(
        transcript(&out).contains("integrate_input_timeout"),
        "{}",
        transcript(&out)
    );
}

#[test]
fn page_all_tasks_and_supersede_new_protection() {
    let f = fixture("exit 0\n");
    for i in 0..270 {
        insert(
            &f.project,
            "tasks",
            &format!("task_{i:032x}"),
            json!({"projectId":PROJECT,"state":"CANCELLED"}),
        );
    }
    f.make_passed_task(TASK_CLEAN, A, "clean", &[("file", "different\n".into())]);
    let p = plan(&f);
    f.make_inflight_task(
        TASK_LARGE,
        B,
        "protected",
        &[("big", "changed\n".into())],
        json!({"largeWork":true}),
    );
    let status = ok(f.op(&json!({"v":1,"op":"status"})));
    assert_eq!(status["protectedLarge"], json!([TASK_LARGE]));
    let stale = run(&f, &p, "stale");
    assert!(!stale.status.success());
    assert!(transcript(&stale).contains("batch_snapshot_changed"));
    f.project
        .update("agents", B, None, &mut |row| {
            row.fields.extend(fields(json!({"worktree":f.repo})));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let unknown = f.op(&json!({"v":1,"op":"plan","expectMain":f.base,"key":"unknown"}));
    assert!(!unknown.status.success());
    assert_eq!(parse_json(&unknown)["reason"], "large_tip_unknown");
}

fn amend(f: &Fixture, task: &str, leaf: &str, edit: impl FnOnce(&Path)) {
    let dir = f.data.join("worktrees").join(PROJECT).join(leaf);
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&dir)
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", transcript(&out));
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };
    edit(&dir);
    git(&["add", "--all"]);
    git(&["commit", "--amend", "--no-gpg-sign", "--no-edit"]);
    let tip = git(&["rev-parse", "HEAD"]);
    f.project.update("tasks",task,None,&mut |r|{
        r.fields.extend(fields(json!({"tip":tip,"reviews":[{"id":"review-mode","verdict":"PASS","reportRevision":1,"reviewedOid":tip,"reviewerAgentId":REVIEWER}]})));
        Ok(Some(r.clone()))
    }).unwrap();
}

#[test]
fn mode_only_is_a_singleton() {
    use std::os::unix::fs::PermissionsExt;
    let f = fixture("exit 0\n");
    f.make_passed_task(TASK_CONFLICT, A, "mode", &[("dummy", "tmp".into())]);
    amend(&f, TASK_CONFLICT, "mode", |w| {
        fs::remove_file(w.join("dummy")).unwrap();
        fs::set_permissions(w.join("base.txt"), fs::Permissions::from_mode(0o755)).unwrap();
    });
    f.make_passed_task(TASK_CLEAN, B, "other", &[("other", "another".into())]);
    let p = plan(&f);
    assert_eq!(p["members"], json!([TASK_CONFLICT]), "{p}");
}

#[test]
fn missing_stages_and_symlinks_cannot_be_resolved() {
    for links in [false, true] {
        let f = fixture("exit 0\n");
        let sentinel = f.data.join("sentinel");
        fs::write(&sentinel, "unchanged").unwrap();
        let name = if links { "base.txt" } else { "new.txt" };
        for (task, agent, leaf) in [(TASK_CONFLICT, A, "left"), (TASK_CLEAN, B, "right")] {
            f.make_passed_task(task, agent, leaf, &[(name, leaf.into())]);
            if links {
                amend(&f, task, leaf, |w| {
                    fs::remove_file(w.join(name)).unwrap();
                    let target = if agent == A {
                        sentinel.clone()
                    } else {
                        f.data.join("other")
                    };
                    std::os::unix::fs::symlink(target, w.join(name)).unwrap();
                });
            }
        }
        let p = plan(&f);
        let out = run(&f, &p, "stack");
        assert!(!out.status.success(), "{}", transcript(&out));
        assert!(
            transcript(&out).contains("integrate_conflict_unsupported"),
            "{}",
            transcript(&out)
        );
        assert_eq!(fs::read_to_string(&sentinel).unwrap(), "unchanged");
    }
}

#[test]
fn real_iso_actual_check_logs_are_required_at_publication() {
    let f = fixture("exit 0\n");
    f.make_passed_task(TASK_CLEAN, A, "worker", &[("ok", "ok".into())]);
    let ready = ok(run(&f, &plan(&f), "gate"));
    f.git_repo(&["checkout", "--detach", "HEAD"]);
    fs::remove_file(ready["checks"][0]["evidence"][0]["log"].as_str().unwrap()).unwrap();
    assert!(!promote(&f, &ready).status.success());
    assert_eq!(f.git_repo(&["rev-parse", "main"]), f.base);
}

#[test]
fn real_iso_live_host_grant_can_plan_and_run_but_only_owner_can_publish() {
    let f = fixture("exit 0\n");
    f.make_passed_task(TASK_CLEAN, A, "worker", &[("file", "ok".into())]);
    insert(
        &f.project,
        "agents",
        B,
        json!({"projectId":PROJECT,"role":"integrator","name":"integrator","status":"BUSY","runtimePluginId":"meta.muse","effort":"high","modelSelection":{"model":"explicit","effort":"explicit"},"permissions":[],"refs":[],"createdAt":"2025-01-01T00:00:00.000Z"}),
    );
    let (id, lease) =
        wefton_sessions::session_command::issue_assignment(&f.project, PROJECT, B, "turn-7", 5)
            .unwrap();
    let op = |mut req: Value, generation: u64| {
        req["assignmentId"] = json!(id);
        req["turnId"] = json!("turn-7");
        req["generation"] = json!(generation);
        f.op_as(&format!("agent:{B}"), &[("WEFTON_AGENT_ID", B)], &req)
    };
    let request = json!({"op":"plan","v":1,"key":"assigned","expectMain":f.base});
    assert!(transcript(&op(request.clone(), 4)).contains("integrate_assignment_required"));
    let broker = |mut req: Value, generation: u64| {
        req["assignmentId"] = json!(id);
        req["turnId"] = json!("turn-7");
        req["generation"] = json!(generation);
        let frame =
            json!({"args":["review","integrate","--json"],"stdin":req.to_string()}).to_string();
        // The broker path runs through the verified channel now: a direct
        // helper spawn carries no nonce and runs nothing.
        crate::role_boundary_acceptance::ChannelBroker::ask_or_refuse(
            &f.data,
            PROJECT,
            B,
            "integrator",
            frame.as_bytes(),
            true,
        )
    };
    assert!(transcript(&broker(request.clone(), 4)).contains("integrate_assignment_required"));
    let planned = ok(broker(request.clone(), 5));
    assert_eq!(planned, ok(op(request.clone(), 5)));
    let ready = ok(op(
        json!({"op":"run","v":1,"batch":planned["batch"],"version":planned["version"],"key":"run-granted"}),
        5,
    ));
    let publish = json!({"op":"promote","v":1,"key":"publish","batch":ready["batch"],"version":ready["version"],"expectTip":ready["tip"],"expectMain":f.base});
    for denied in [op(publish.clone(), 5), broker(publish.clone(), 5)] {
        assert!(!denied.status.success());
        assert!(
            transcript(&denied).contains("integrate_actor_forbidden"),
            "{}",
            transcript(&denied)
        );
    }
    waive_members_for_promote(&f, &[TASK_CLEAN]);
    let committed = ok(f.op(&publish));
    assert_eq!(committed["tip"], ready["tip"]);
    assert_eq!(ok(f.op(&publish)), committed);
    assert_eq!(f.git_repo(&["rev-parse", "main"]), ready["tip"]);
    assert!(f.git_repo(&["status", "--porcelain"]).is_empty());
    drop(lease);
    assert!(transcript(&broker(request.clone(), 5)).contains("integrate_assignment_required"));
    assert!(transcript(&op(request, 5)).contains("integrate_assignment_required"));
}

#[test]
fn real_iso_integration_ref_change_at_git_commit_is_fenced() {
    let f = fixture("exit 0\n");
    f.make_passed_task(TASK_CLEAN, A, "worker", &[("ok", "ok".into())]);
    let ready = ok(run(&f, &plan(&f), "gate"));
    f.git_repo(&["checkout", "--detach", "HEAD"]);
    let batch = ready["batch"].as_str().unwrap();
    let reference = format!("refs/heads/integration/{batch}");
    let dir = f.data.join("race");
    fs::create_dir_all(&dir).unwrap();
    let shim = format!(
        r#"#!/bin/sh
if printf '%s\n' "$@" | grep -qx 'update-ref' && printf '%s\n' "$@" | grep -qx -- '--stdin'; then
    /usr/bin/git update-ref {reference} {} || exit 2
fi
exec /usr/bin/git "$@"
"#,
        f.base
    );
    wefton_testkit::exec_fixture::write_executable(&dir.join("git"), shim.as_bytes(), 0o755)
        .unwrap();
    waive_members_for_promote(&f, &[TASK_CLEAN]);
    let out = wefton_testkit::command_from(test_binary())
        .args([
            "review",
            "promote",
            "--actor",
            HUMAN,
            "--project",
            PROJECT,
            "--batch",
            batch,
            "--expect-main",
            &f.base,
            "--expect-tip",
            ready["tip"].as_str().unwrap(),
            "--version",
            &ready["version"].to_string(),
            "--data-dir",
        ])
        .arg(&f.data)
        .env("PATH", format!("{}:/usr/bin:/bin", dir.display()))
        .env_remove("META_API_KEY")
        .output()
        .unwrap();
    assert!(!out.status.success(), "{}", transcript(&out));
    assert_eq!(f.git_repo(&["rev-parse", &reference]), f.base);
    assert_eq!(f.git_repo(&["rev-parse", "main"]), f.base);
    let status = ok(f.op(&json!({"op":"status","v":1,"batch":batch})));
    assert_eq!(status["state"], "superseded");
    assert!(
        f.project
            .get("integration-queue", TASK_CLEAN)
            .unwrap()
            .is_some()
    );
}

// Both halves of an owed entry for the platform we are on, side by side.
#[test]
fn real_iso_owed_entry_for_this_platform_keeps_the_gate_and_its_own_row() {
    let f = fixture("exit 0\n");
    store(&f.data).update("projects",PROJECT,None,&mut|p|{
        p.fields.extend(fields(json!({"policy":{
            "required_checks":["test","other"],
            "sandbox_checks":{"test":{"argv":["sh","./test.sh"],"wall_s":30},"other":{"argv":["sh","./test.sh"],"wall_s":30}},
            "integration":{"owedChecks":[
                {"id":"other","platform":"linux"},
                {"id":"after","platform":"linux","postPromotion":true,"argv":["sh","./test.sh"],"timeout_s":30}
            ]}
        }})));
        Ok(Some(p.clone()))
    }).unwrap();
    f.make_passed_task(TASK_CLEAN, A, "worker", &[("more.txt", "more\n".into())]);
    let ready = ok(run(&f, &plan(&f), "gate"));
    // The required check runs before main moves: nothing is taken out.
    let ran: Vec<&str> = ready["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|check| check["id"].as_str().unwrap())
        .collect();
    assert!(ran.contains(&"test") && ran.contains(&"other"), "{ready}");
    let after = ready["owedChecks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["checkId"] == "after")
        .unwrap_or_else(|| panic!("{ready}"))["id"]
        .clone();
    f.git_repo(&["checkout", "--detach", "HEAD"]);
    waive_members_for_promote(&f, &[TASK_CLEAN]);
    let out = promote(&f, &ready);
    assert!(out.status.success(), "{}", transcript(&out));
    // The post-promotion row stands and runs afterwards.
    let owed = f.op(&json!({"op":"run_owed","v":1,"key":"after","owed":after}));
    assert!(owed.status.success(), "{}", transcript(&owed));
}

#[test]
fn real_iso_required_nonblocking_check_is_owed_until_it_actually_runs() {
    let f = fixture("exit 0\n");
    store(&f.data).update("projects",PROJECT,None,&mut|p|{
        p.fields.extend(fields(json!({"policy":{
            "required_checks":["test"],
            "sandbox_checks":{"test":{"argv":["sh","./test.sh"],"wall_s":30}},
            "integration":{"owedChecks":[{"id":"other","platform":"linux","argv":["sh","./fail.sh"],"timeout_s":30}]}
        }})));
        Ok(Some(p.clone()))
    }).unwrap();
    f.make_passed_task(TASK_CLEAN, A, "worker", &[("fail.sh", "exit 9\n".into())]);
    let ready = ok(run(&f, &plan(&f), "gate"));
    assert_eq!(ready["checks"].as_array().unwrap().len(), 1);
    assert_eq!(ready["checks"][0]["id"], "test");
    assert_eq!(ready["owedChecks"][0]["checkId"], "other");
    f.git_repo(&["checkout", "--detach", "HEAD"]);
    waive_members_for_promote(&f, &[TASK_CLEAN]);
    let out = promote(&f, &ready);
    assert!(out.status.success(), "{}", transcript(&out));
    let owed =
        f.op(&json!({"op":"run_owed","v":1,"key":"other","owed":ready["owedChecks"][0]["id"]}));
    assert!(!owed.status.success());
    assert_eq!(parse_json(&owed)["state"], "failed");
    store(&f.data)
        .update("projects", PROJECT, None, &mut |p| {
            let Some(JsonValue::Object(policy)) = p.fields.get_mut("policy") else {
                panic!()
            };
            let Some(JsonValue::Object(integration)) = policy.get_mut("integration") else {
                panic!()
            };
            let Some(JsonValue::Array(owed)) = integration.get_mut("owedChecks") else {
                panic!()
            };
            let Some(JsonValue::Object(entry)) = owed.first_mut() else {
                panic!()
            };
            entry.insert(
                "argv".into(),
                JsonValue::Array(vec![
                    JsonValue::String("sh".into()),
                    JsonValue::String("./test.sh".into()),
                ]),
            );
            Ok(None)
        })
        .unwrap();
    let changed =
        f.op(&json!({"op":"run_owed","v":1,"key":"changed","owed":ready["owedChecks"][0]["id"]}));
    assert_eq!(parse_json(&changed)["reason"], "owed_policy_changed");
}

#[test]
fn real_iso_exit_zero_with_truncated_output_or_missing_artifact_is_held() {
    for truncate in [true, false] {
        let f = fixture(if truncate {
            "printf '%2097152s' x\nexit 0\n"
        } else {
            "exit 0\n"
        });
        f.make_passed_task(TASK_CLEAN, A, "worker", &[("ok", "ok".into())]);
        let planned = plan(&f);
        if !truncate {
            let logs = f.data.join("logs/verify");
            fs::create_dir_all(&logs).unwrap();
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&logs, fs::Permissions::from_mode(0o500)).unwrap();
        }
        let output = run(&f, &planned, "gate");
        assert!(!output.status.success(), "{}", transcript(&output));
        let held = parse_json(&output);
        assert_eq!(held["reason"], "batch_gate_failed", "{held}");
        let evidence = &held["checks"][0]["evidence"][0];
        assert_eq!(evidence["complete"], false);
        assert_eq!(
            evidence[if truncate { "truncated" } else { "infraError" }],
            true
        );
        assert_eq!(f.git_repo(&["rev-parse", "main"]), f.base);
    }
}

#[test]
fn real_iso_gate_receipt_expires_on_queue_or_protection_change() {
    for protection in [false, true] {
        let f = fixture("exit 0\n");
        f.make_passed_task(TASK_CLEAN, A, "worker", &[("ok", "ok".into())]);
        let ready = ok(run(&f, &plan(&f), "gate"));
        if protection {
            f.make_inflight_task(
                TASK_LARGE,
                B,
                "large",
                &[("ok", "changed\n".into())],
                json!({"largeWork":true}),
            );
        } else {
            f.make_passed_task(TASK_CONFLICT, B, "new", &[("new", "added".into())]);
        }
        let out = promote(&f, &ready);
        assert!(!out.status.success());
        assert!(
            transcript(&out).contains("batch_snapshot_changed"),
            "{}",
            transcript(&out)
        );
        assert_eq!(f.git_repo(&["rev-parse", "main"]), f.base);
    }
}

#[test]
fn real_iso_moved_integration_ref_supersedes_ready_without_deleting_foreign_tip() {
    let f = fixture("exit 0\n");
    f.make_passed_task(TASK_CLEAN, A, "worker", &[("ok", "ok".into())]);
    let ready = ok(run(&f, &plan(&f), "gate"));
    let reference = format!(
        "refs/heads/integration/{}",
        ready["batch"].as_str().unwrap()
    );
    f.git_repo(&["update-ref", &reference, &f.base]);
    assert!(transcript(&promote(&f, &ready)).contains("batch_snapshot_changed"));
    let replanned = ok(f.op(&json!({"op":"plan","v":1,"expectMain":f.base,"key":"another"})));
    assert_ne!(replanned["batch"], ready["batch"]);
    assert_eq!(f.git_repo(&["rev-parse", &reference]), f.base);
}

#[test]
fn literal_conflict_name_survives_resolution() {
    let mut f = fixture("exit 0\n");
    let name = "file[1],test.txt";
    fs::write(f.repo.join(name), "base\n").unwrap();
    fs::write(f.repo.join("file1,test.txt"), "decoy\n").unwrap();
    f.git_repo(&["add", "--all"]);
    f.git_repo(&["commit", "-m", "literal paths"]);
    f.base = f.git_repo(&["rev-parse", "HEAD"]);
    for (task, agent, leaf) in [(TASK_CONFLICT, A, "left"), (TASK_CLEAN, B, "right")] {
        f.make_passed_task(task, agent, leaf, &[(name, leaf.into())]);
    }
    let held = parse_json(&run(&f, &plan(&f), "stack"));
    assert_eq!(held["reason"], "awaiting_resolution", "{held}");
    let saved=ok(f.op(&json!({"v":1,"op":"resolve","batch":held["batch"],"version":held["version"],"key":"literal","conflict":held["conflicts"][0]["id"],"content":"merged"})));
    let review = parse_json(&run(&f, &saved, "review"));
    assert_eq!(review["reason"], "resolution_review_required", "{review}");
    let tip = review["tip"].as_str().unwrap();
    assert_eq!(f.git_repo(&["show", &format!("{tip}:{name}")]), "merged");
    assert_eq!(
        f.git_repo(&["show", &format!("{tip}:file1,test.txt")]),
        "decoy"
    );
}

#[path = "wf_int_round5.rs"]
pub(super) mod round5;

#[test]
fn real_iso_forceclose_r4_expired_leader_cannot_integrate_promote() {
    let f = fixture("exit 0\n");
    f.make_passed_task(TASK_CLEAN, A, "worker", &[("ok", "new\n".into())]);
    waive_members_for_promote(&f, &[TASK_CLEAN]);
    let ready = ok(run(&f, &plan(&f), "gate"));
    f.project
        .update("leases", PROJECT, None, &mut |row| {
            row.fields
                .extend(fields(json!({"expiresAt":"2025-01-01T00:00:00.000Z"})));
            Ok(None)
        })
        .unwrap();
    if !f.data.join("audit.log").exists() {
        fs::write(f.data.join("audit.log"), "").unwrap();
    }
    let out = f.op_as(&format!("agent:{GATE_WAIVE_LEADER}"), &[("WEFTON_AGENT_ID",GATE_WAIVE_LEADER)],
        &json!({"v":1,"op":"promote","batch":ready["batch"],"version":ready["version"],"expectMain":f.base,"expectTip":ready["tip"],"key":"expired-promote"}));
    assert!(
        !out.status.success() && transcript(&out).contains("leader renew"),
        "{}",
        transcript(&out)
    );
    assert_eq!(f.git_repo(&["rev-parse", "main"]), f.base);
}
