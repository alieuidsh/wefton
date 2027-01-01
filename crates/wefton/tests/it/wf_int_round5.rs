use super::*;

fn worker(f: &Fixture, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(f.data.join("worktrees").join(PROJECT).join("worker"))
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", transcript(&out));
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}
fn reviewed() -> Fixture {
    let f = fixture("exit 0\n");
    f.make_passed_task(TASK_CLEAN, A, "worker", &[("ok", "old".into())]);
    configure_worker(&f, A);
    f.project
        .update("tasks", TASK_CLEAN, None, &mut |r| {
            r.fields.insert("reviews".into(), JsonValue::Array(vec![]));
            Ok(None)
        })
        .unwrap();
    setup_review(&f);
    pass(&f);
    f
}
fn configure_worker(f: &Fixture, id: &str) {
    f.project
        .update("agents", id, None, &mut |a| {
            a.fields.extend(fields(
                json!({"modelId":"gpt-5.6-terra","vendor":"openai","runtimePluginId":"test.cli"}),
            ));
            Ok(None)
        })
        .unwrap();
}
fn pass(f: &Fixture) {
    let assigned = ok(command(
        f,
        &[
            "assign",
            TASK_CLEAN,
            "--actor",
            HUMAN,
            "--reviewer",
            REVIEWER,
            "--json",
        ],
    ));
    ok(command(
        f,
        &[
            "record",
            TASK_CLEAN,
            "--actor",
            &format!("agent:{REVIEWER}"),
            "--reviewer",
            REVIEWER,
            "--request",
            assigned["review_request"]["message_id"].as_str().unwrap(),
            "--verdict",
            "PASS",
            "--summary",
            "verified",
        ],
    ));
}
fn still_queued(f: &Fixture) {
    assert!(
        f.project
            .get("integration-queue", TASK_CLEAN)
            .unwrap()
            .is_some()
    );
    assert!(
        !f.project
            .get("tasks", TASK_CLEAN)
            .unwrap()
            .unwrap()
            .fields
            .contains_key("integratedBatch")
    );
}

#[test]
fn real_iso_pending_parts_invalidate_an_older_pass() {
    for first in [0, 1] {
        let f = reviewed();
        let ready = ok(run(&f, &plan(&f), "gate"));
        let second = "agent_00000000000000000000000000000005";
        insert(
            &f.project,
            "agents",
            second,
            json!({"projectId":PROJECT,"role":"reviewer","name":"reviewer2","status":"IDLE","runtimePluginId":"test.cli","modelId":"claude-opus-4","vendor":"anthropic","effort":"high","createdAt":"2025-01-01T00:00:00.000Z","modelSelection":{"model":"explicit","effort":"explicit"}}),
        );
        let parts = [(REVIEWER, "p1", "lib"), (second, "p2", "docs")];
        let ids = parts.map(|(r, p, a)| {
            ok(command(
                &f,
                &[
                    "assign",
                    TASK_CLEAN,
                    "--actor",
                    HUMAN,
                    "--reviewer",
                    r,
                    "--part",
                    p,
                    "--area",
                    a,
                    "--json",
                ],
            ))["review_request"]["message_id"]
                .as_str()
                .unwrap()
                .to_owned()
        });
        let reviewer = parts[first].0;
        assert_eq!(
            ok(command(
                &f,
                &[
                    "record",
                    TASK_CLEAN,
                    "--actor",
                    &format!("agent:{reviewer}"),
                    "--reviewer",
                    reviewer,
                    "--request",
                    &ids[first],
                    "--verdict",
                    "FAIL",
                    "--summary",
                    "change required"
                ]
            ))["reason"],
            "review_parts_pending"
        );
        assert!(!promote(&f, &ready).status.success());
        assert!(
            !f.op(&json!({"v":1,"op":"plan","key":"again","expectMain":f.base}))
                .status
                .success()
        );
        still_queued(&f);
    }
}

#[test]
fn real_iso_recovery_keeps_a_later_approval() {
    let f = reviewed();
    let ready = ok(run(&f, &plan(&f), "gate"));
    waive_members_for_promote(&f, &[TASK_CLEAN]);
    f.git_repo(&["checkout", "--detach", "HEAD"]);
    let db = rusqlite::Connection::open(f.data.join("projects").join(PROJECT).join("wefton.db"))
        .unwrap();
    db.execute_batch("CREATE TRIGGER interrupt BEFORE DELETE ON records WHEN OLD.collection='integration-queue' BEGIN SELECT RAISE(ABORT,'interrupt'); END;").unwrap();
    assert!(!promote(&f, &ready).status.success());
    db.execute_batch("DROP TRIGGER interrupt").unwrap();
    fs::write(
        f.data.join("worktrees").join(PROJECT).join("worker/ok"),
        "new",
    )
    .unwrap();
    worker(&f, &["commit", "-am", "new work"]);
    pass(&f);
    assert_eq!(
        ok(f.op(&json!({"v":1,"op":"status","batch":ready["batch"]})))["state"],
        "promoted"
    );
    assert_eq!(f.git_repo(&["show", "main:ok"]), "old");
    still_queued(&f);
}

#[test]
fn net_delta_does_not_revert_main() {
    let f = fixture("exit 0\n");
    f.make_passed_task(
        TASK_CLEAN,
        A,
        "worker",
        &[
            ("extra", "yes".into()),
            ("base.txt", "main edit\n".into()),
            ("base.txt", "base\n".into()),
        ],
    );
    fs::write(f.repo.join("base.txt"), "main edit\n").unwrap();
    f.git_repo(&["commit", "-am", "advance"]);
    let main = f.git_repo(&["rev-parse", "main"]);
    let p = ok(f.op(&json!({"v":1,"op":"plan","key":"plan","expectMain":main})));
    let out = run(&f, &p, "run");
    assert_eq!(parse_json(&out)["reason"], "stack_tree_mismatch");
    assert_eq!(f.git_repo(&["show", "main:base.txt"]), "main edit");
    assert_eq!(
        ok(f.op(&json!({"v":1,"op":"status","batch":p["batch"]})))["state"],
        "superseded"
    );
    still_queued(&f);
}

#[test]
fn real_iso_identical_edits_keep_both_commit_histories() {
    let f = fixture("exit 0\n");
    for (id, agent, name) in [(TASK_CLEAN, A, "a"), (TASK_CONFLICT, B, "b")] {
        f.make_passed_task(
            id,
            agent,
            name,
            &[("shared", "same".into()), (name, "unique".into())],
        );
    }
    let ready = ok(run(&f, &plan(&f), "gate"));
    let review = f.op(&json!({"v":1,"op":"review","key":"review","batch":ready["batch"],"version":ready["version"]}));
    assert!(!review.status.success());
    let text = transcript(&review);
    assert!(
        text.contains("op=status") && text.contains("review assign"),
        "{text}"
    );
    let current = ok(f.op(&json!({"v":1,"op":"status","batch":ready["batch"]})));
    assert_eq!(current["state"], "ready");
    assert_eq!(current["version"], ready["version"]);
    assert_eq!(
        f.git_repo(&[
            "rev-list",
            "--count",
            &format!("main..{}", ready["tip"].as_str().unwrap())
        ]),
        "4"
    );
}

#[test]
fn real_iso_stale_source_and_checked_out_ref_block_publication() {
    for case in ["task", "batch", "occupied"] {
        let f = reviewed();
        let ready = ok(run(&f, &plan(&f), "gate"));
        let reference = format!(
            "refs/heads/integration/{}",
            ready["batch"].as_str().unwrap()
        );
        if case == "occupied" {
            f.git_repo(&["switch", reference.strip_prefix("refs/heads/").unwrap()]);
        } else {
            worker(&f, &["commit", "--allow-empty", "-m", "drift"]);
        }
        let out = if case == "task" {
            command(
                &f,
                &[
                    "promote",
                    "--task",
                    TASK_CLEAN,
                    "--actor",
                    HUMAN,
                    "--integration-ref",
                    &reference,
                    "--version",
                    &ready["version"].to_string(),
                    "--expect-main",
                    &f.base,
                ],
            )
        } else {
            promote(&f, &ready)
        };
        assert!(!out.status.success(), "{}", transcript(&out));
        assert_eq!(f.git_repo(&["rev-parse", "main"]), f.base);
        still_queued(&f);
    }
}

#[test]
fn real_iso_declared_list_union_gets_independent_review() {
    for verdict in ["PASS", "FAIL"] {
        let f = fixture("exit 0\n");
        let mut mod_files = wefton_mods::builtin::embedded_files();
        let manifest = String::from_utf8(mod_files.remove("mod.toml").unwrap())
            .unwrap()
            .replace("id = \"builtin\"", "id = \"integration-review-test\"")
            .replace("repair_files = 3", "repair_files = 4");
        mod_files.insert("mod.toml".into(), manifest.into_bytes());
        let loaded = wefton_mods::load_embedded(mod_files).unwrap();
        wefton_mods::install(
            &wefton_host_state::mod_store::FileModStore,
            &f.data,
            &loaded,
            std::time::SystemTime::now(),
            std::process::id(),
        )
        .unwrap();
        let selected_mod = loaded.selection().to_json();
        store(&f.data)
            .update("projects", PROJECT, None, &mut |p| {
                let Some(JsonValue::Object(policy)) = p.fields.get_mut("policy") else {
                    panic!()
                };
                policy.extend(fields(json!({"integration":{"listFiles":["base.txt"]}})));
                policy.insert("mod".into(), selected_mod.clone());
                Ok(None)
            })
            .unwrap();
        for (id, agent, name) in [(TASK_CLEAN, A, "cat"), (TASK_CONFLICT, B, "dog")] {
            f.make_passed_task(id, agent, name, &[("base.txt", format!("base\n{name}\n"))]);
            configure_worker(&f, agent);
        }
        let review = parse_json(&run(&f, &plan(&f), "stack"));
        assert_eq!(review["reason"], "resolution_review_required", "{review}");
        let resolution_id = review["resolutionTask"].as_str().unwrap();
        let resolution = f.project.get("tasks", resolution_id).unwrap().unwrap();
        assert_eq!(
            resolution.fields.get("mod"),
            Some(&selected_mod),
            "the integration review records the project's mod"
        );
        assert_eq!(
            f.git_repo(&[
                "show",
                &format!("{}:base.txt", review["tip"].as_str().unwrap())
            ]),
            "base\ncat\ndog"
        );
        resolution_verdict(&f, &review, verdict);
        if verdict == "PASS" {
            assert_eq!(ok(run(&f, &review, "gate"))["state"], "ready");
        } else {
            let status = ok(f.op(&json!({"op":"status","v":1,"batch":review["batch"]})));
            assert_eq!(status["state"], "superseded", "{status}");
            assert_eq!(
                ok(f.op(&json!({"op":"plan","v":1,"expectMain":f.base,"key":"new"})))["state"],
                "planned"
            );
        }
    }
}

#[test]
fn real_iso_missing_step_blocks_and_custom_name_is_allowed() {
    let missing = json!({"meta":{"checks":["smoke"]}});
    let f = Fixture::new(json!({
        "required_checks":["custom-check"],
        "sandbox_checks":{"custom-check":{"argv":["sh","./test.sh"]}}
    }));
    f.init_sandbox();
    let files = [
        ("README", "[workspace]\n".into()),
        ("test.sh", "exit 0\n".into()),
    ];
    f.make_inflight_task(TASK_CLEAN, A, "worker", &files, missing);
    let out = wefton_testkit::command_from(test_binary())
        .args(["task", "precheck", TASK_CLEAN, "--project", PROJECT])
        .args(["--actor", &format!("agent:{A}"), "--data-dir"])
        .arg(&f.data)
        .output()
        .unwrap();
    let result = transcript(&out);
    assert!(!out.status.success(), "{result}");
    assert!(result.contains("check_step_missing"), "{result}");

    // A Rust workspace no longer adds a built-in step that collides with a
    // project check using the old name.
    let f2 = Fixture::new(json!({
        "required_checks":["windows-cross-clippy"],
        "sandbox_checks":{"windows-cross-clippy":{"argv":["sh","./test.sh"]}}
    }));
    f2.init_sandbox();
    let files2 = [
        ("Cargo.toml", "[workspace]\n".into()),
        ("test.sh", "exit 0\n".into()),
    ];
    f2.make_inflight_task(TASK_CLEAN, A, "worker", &files2, json!({}));
    let out2 = wefton_testkit::command_from(test_binary())
        .args(["task", "precheck", TASK_CLEAN, "--project", PROJECT])
        .args(["--actor", &format!("agent:{A}"), "--data-dir"])
        .arg(&f2.data)
        .output()
        .unwrap();
    let result2 = transcript(&out2);
    assert!(out2.status.success(), "{result2}");
    assert!(!result2.contains("check_step_id_conflict"), "{result2}");
}

#[test]
fn check_collision_is_refused() {
    let f = Fixture::new(
        json!({"required_checks":["test","other"],"sandbox_checks":{"test":{"argv":["sh","test.sh"]},"other":{"argv":["sh","fail.sh"]}},"integration":{"owedChecks":[{"id":"other","argv":["sh","test.sh"],"platform":"linux"}]}}),
    );
    assert_eq!(
        parse_json(&f.op(&json!({"op":"plan","v":1,"expectMain":f.base,"key":"plan"})))["reason"],
        "gate_receipt_invalid"
    );
}

fn close(f: &Fixture) -> Output {
    wefton_testkit::command_from(test_binary())
        .args([
            "task",
            "close",
            TASK_CLEAN,
            "--actor",
            HUMAN,
            "--reason",
            "verified",
            "--data-dir",
        ])
        .arg(&f.data)
        .output()
        .unwrap()
}

// Closing a REPORTED task under a check policy needs passing checks or a
// leader waiver; these fixtures carry no task-level evidence, so the test
// seats a leader and waives first.
const WAIVE_LEAD: &str = "agent_00000000000000000000000000000004";

fn seed_lease(f: &Fixture) {
    insert(
        &f.project,
        "leases",
        PROJECT,
        json!({
            "leaderId": WAIVE_LEAD,
            "epoch": 1,
            "expiresAt": "2099-01-01T00:00:00.000Z"
        }),
    );
}

fn waive(f: &Fixture) {
    let out = wefton_testkit::command_from(test_binary())
        .args([
            "task",
            "waive-checks",
            TASK_CLEAN,
            "--actor",
            &format!("agent:{WAIVE_LEAD}"),
            "--reason",
            "review approved; batch gate ran the checks",
            "--data-dir",
        ])
        .arg(&f.data)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", transcript(&out));
}

#[test]
fn real_iso_close_preserves_current_approval_and_recognizes_landing() {
    for at in 0..3 {
        let f = reviewed();
        seed_lease(&f);
        if at == 0 {
            waive(&f);
            let out = close(&f);
            assert!(
                !out.status.success() && transcript(&out).contains("task_close_unmerged"),
                "{}",
                transcript(&out)
            );
        }
        let p = plan(&f);
        if at == 1 {
            waive(&f);
            assert!(transcript(&close(&f)).contains("task_close_unmerged"));
        }
        let ready = ok(run(&f, &p, "gate"));
        f.git_repo(&["checkout", "--detach", "HEAD"]);
        if at == 2 {
            // The promote gate needs the member waived before promoting.
            waive(&f);
        }
        let promoted = promote(&f, &ready);
        assert!(promoted.status.success(), "{}", transcript(&promoted));
        {
            let out = close(&f);
            assert!(out.status.success(), "{}", transcript(&out));
            assert!(
                transcript(&out).contains("merged=true"),
                "{}",
                transcript(&out)
            );
        }
    }
}

#[test]
fn real_iso_same_worker_restacks_and_reports() {
    let f = reviewed();
    worker(&f, &["remote", "remove", "origin"]);
    fs::write(f.repo.join("ok"), "upstream").unwrap();
    f.git_repo(&["add", "ok"]);
    f.git_repo(&["commit", "-m", "upstream"]);
    let main = f.git_repo(&["rev-parse", "main"]);
    let first = parse_json(&f.op(&json!({"op":"plan","v":1,"expectMain":main,"key":"restack"})));
    assert_eq!(first["deferred"][0]["reason"], "join_sent", "{first}");
    let status = ok(f.op(&json!({"op":"status","v":1})));
    assert_eq!(status["reason"], "restack_pending");
    assert_eq!(status["restacks"][0]["owner"], A);
    assert_eq!(worker(&f, &["cat-file", "-t", &main]), "commit");
    worker(&f, &["reset", "--hard", &main]);
    fs::write(
        f.data.join("worktrees").join(PROJECT).join("worker/ok"),
        "resolved",
    )
    .unwrap();
    worker(&f, &["commit", "-am", "restack"]);
    let tip = worker(&f, &["rev-parse", "HEAD"]);
    let precheck = wefton_testkit::command_from(test_binary())
        .args([
            "task",
            "precheck",
            TASK_CLEAN,
            "--project",
            PROJECT,
            "--actor",
            &format!("agent:{A}"),
            "--tip",
            &tip,
            "--data-dir",
        ])
        .arg(&f.data)
        .output()
        .unwrap();
    assert!(precheck.status.success(), "{}", transcript(&precheck));
    let out = wefton_testkit::command_from(test_binary())
        .args([
            "task",
            "report",
            TASK_CLEAN,
            "--actor",
            &format!("agent:{A}"),
            "--summary",
            &format!("done tip={tip}"),
            "--data-dir",
        ])
        .arg(&f.data)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", transcript(&out));
    pass(&f);
    let f = Fixture { base: main, ..f };
    let ready = ok(run(&f, &plan(&f), "gate"));
    f.git_repo(&["checkout", "--detach", "HEAD"]);
    assert!(promote(&f, &ready).status.success());
    assert_eq!(f.git_repo(&["show", "main:ok"]), "resolved");
}

#[test]
fn real_iso_interrupted_dequeue_recovers_the_whole_intent() {
    recover_published(true);
    recover_published(false);
}

fn recover_published(by_flag: bool) {
    let f = fixture("exit 0\n");
    f.make_passed_task(TASK_CLEAN, A, "worker", &[("ok", "ok".into())]);
    let ready = ok(run(&f, &plan(&f), "gate"));
    waive_members_for_promote(&f, &[TASK_CLEAN]);
    f.git_repo(&["checkout", "--detach", "HEAD"]);
    let batch = ready["batch"].as_str().unwrap();
    let db = rusqlite::Connection::open(f.data.join("projects").join(PROJECT).join("wefton.db"))
        .unwrap();
    db.execute_batch("CREATE TRIGGER interrupt BEFORE DELETE ON records WHEN OLD.collection='integration-queue' BEGIN SELECT RAISE(ABORT,'interrupt'); END;").unwrap();
    let req = json!({"v":1,"op":"promote","key":"publish","batch":batch,"version":ready["version"],"expectMain":f.base,"expectTip":ready["tip"]});
    let failed = f.op(&req);
    assert!(!failed.status.success());
    assert_eq!(
        f.git_repo(&["rev-parse", "main"]),
        ready["tip"].as_str().unwrap()
    );
    let task = || f.project.get("tasks", TASK_CLEAN).unwrap().unwrap();
    assert!(!task().fields.contains_key("integratedBatch"));
    assert!(
        f.project
            .get("integration-queue", TASK_CLEAN)
            .unwrap()
            .is_some()
    );
    let intent = f
        .project
        .get("integration-batches", batch)
        .unwrap()
        .unwrap();
    assert_eq!(
        intent.fields["state"],
        JsonValue::String("publishing".into())
    );
    db.execute_batch("DROP TRIGGER interrupt").unwrap();
    if !by_flag {
        ok(f.op(&json!({"v":1,"op":"priority","key":"priority","task":TASK_CLEAN,"version":0,"priority":true})));
    }
    f.git_repo(&["switch", "main"]);
    f.git_repo(&["commit", "--allow-empty", "-m", "advance"]);
    if by_flag {
        let mut retry = ready.clone();
        retry["version"] = json!(intent.version);
        let out = promote(&f, &retry);
        assert!(out.status.success(), "{}", transcript(&out));
    }
    let replay = ok(f.op(&req));
    assert_eq!(replay["reason"], "batch_promoted");
    assert_eq!(replay, ok(f.op(&req)));
    eprintln!(
        "plan {} gate {} publish failed {} retry {}",
        batch,
        ready["tip"],
        transcript(&failed),
        replay
    );
    let status = || ok(f.op(&json!({"op":"status","v":1,"batch":batch})));
    assert_eq!(status()["state"], "promoted");
    let done = task();
    assert_eq!(
        done.fields["integratedBatch"],
        JsonValue::String(batch.into())
    );
    assert!(
        f.project
            .get("integration-queue", TASK_CLEAN)
            .unwrap()
            .is_none()
    );
    assert_eq!(status()["state"], "promoted");
    assert_eq!(task().version, done.version);
}

#[test]
fn status_refuses_unknown_batches_and_incomplete_queue_scans() {
    let f = fixture("exit 0\n");
    let unknown = f.op(&json!({"v":1,"op":"status","batch":"batch_0000000000000000"}));
    assert_eq!(parse_json(&unknown)["reason"], "integrate_batch_unknown");
    let limit = wefton_review::integration_queue::MAX_QUEUE_ROWS;
    let changes = (0..=limit)
        .map(|i| {
            let id = format!("task_{i:032x}");
            wefton_state_ports::store::AuditedChange::Insert {
                collection: "integration-queue".into(),
                record: InsertRecord {
                    id: id.clone(),
                    fields: fields(
                        json!({"task":id,"projectId":PROJECT,"sequence":i+1,"priority":false}),
                    ),
                },
            }
        })
        .collect::<Vec<_>>();
    for chunk in changes.chunks(64) {
        f.project.commit_batch(chunk).unwrap();
    }
    let held = f.op(&json!({"v":1,"op":"status"}));
    assert!(!held.status.success(), "{}", transcript(&held));
    assert_eq!(parse_json(&held)["reason"], "integration_scan_incomplete");
}

#[test]
fn real_iso_promote_batch_names_member_missing_required_gate() {
    let f = reviewed();
    // Snapshot a required check the project policy no longer lists: the
    // batch gate runs the current-policy checks, but this member still owes
    // its snapshotted check, so the batch must stop naming this member.
    f.project
        .update("tasks", TASK_CLEAN, None, &mut |r| {
            r.fields.insert(
                "requiredCheckNames".into(),
                JsonValue::Array(vec![
                    JsonValue::String("test".into()),
                    JsonValue::String("extra-snapshotted-check".into()),
                ]),
            );
            Ok(None)
        })
        .unwrap();
    let ready = ok(run(&f, &plan(&f), "gate"));
    f.git_repo(&["checkout", "--detach", "HEAD"]);
    let refused = promote(&f, &ready);
    assert!(!refused.status.success(), "{}", transcript(&refused));
    let refused_text = transcript(&refused);
    assert!(
        refused_text.contains("Required checks pending"),
        "{refused_text}"
    );
    assert!(refused_text.contains(TASK_CLEAN), "{refused_text}");
    // The gate is the only blocker: waiving the member lets it promote.
    seed_lease(&f);
    waive(&f);
    let promoted = promote(&f, &ready);
    assert!(promoted.status.success(), "{}", transcript(&promoted));
}

const TASK_SAME_TIP: &str = "task_c5000000000000000000000000000005";
const TASK_SAME_TIP_CLI: &str = "task_c6000000000000000000000000000006";

/// Point a passed task's report at `tip`, as if its review covered that
/// commit: the shape of a report naming the tip main already holds.
fn repoint_at_tip(f: &Fixture, task: &str, tip: &str) {
    f.project
        .update("tasks", task, None, &mut |r| {
            r.fields.insert("tip".into(), JsonValue::String(tip.into()));
            if let Some(JsonValue::Array(reviews)) = r.fields.get_mut("reviews") {
                for review in reviews.iter_mut() {
                    if let JsonValue::Object(row) = review {
                        row.insert("reviewedOid".into(), JsonValue::String(tip.into()));
                    }
                }
            }
            Ok(None)
        })
        .unwrap();
}

fn json_promote(f: &Fixture, key: &str, ready: &Value, expect_main: &str) -> Output {
    f.op(&json!({"v":1,"op":"promote","key":key,"batch":ready["batch"],"version":ready["version"],"expectMain":expect_main,"expectTip":ready["tip"]}))
}

pub(in super::super) fn seed_skipped_report(f: &Fixture, tier: &str, reason: &str) {
    let tip = f.make_passed_task(TASK_CLEAN, A, "worker", &[("ok", "ok".into())]);
    f.project
        .update("tasks", TASK_CLEAN, None, &mut |row| {
            row.fields.extend(fields(json!({
                "tier": tier,
                "reviews": [],
                "reportDeliveries": {"1": {
                    "leaderSeat": "fixture-leader", "at": "2025-01-01T00:00:00.000Z",
                    "tier": tier, "tip": tip, "assignedBase": f.base, "reviewSkip": reason
                }}
            })));
            Ok(None)
        })
        .unwrap();
}

#[test]
fn real_iso_otherday_batch_promotes_sampled_out_delivery() {
    let f = fixture("exit 0\n");
    seed_skipped_report(&f, "T1", "not in the T1 sample");
    waive_members_for_promote(&f, &[TASK_CLEAN]);
    let ready = ok(run(&f, &plan(&f), "gate"));
    f.git_repo(&["checkout", "--detach", "HEAD"]);
    let out = promote(&f, &ready);
    assert!(out.status.success(), "{}", transcript(&out));
    assert!(transcript(&out).contains("not reviewed: not in the T1 sample"));
    assert_eq!(
        f.git_repo(&["rev-parse", "main"]),
        ready["tip"].as_str().unwrap()
    );
}

#[test]
fn real_iso_otherday_promote_and_retry_refuse_superseded_deliveries() {
    for change in [
        json!({"tier":"T2"}),
        json!({"reportRevision":2}),
        json!({"reviewerAgentId":"agent_open","reviewRequestMessageId":"request_open"}),
        json!({"reviews":[{"verdict":"FAIL","reportRevision":1}]}),
        json!({"reviewSeatWait":{"revision":1,"failed":true}}),
        json!({"reportDeliveries":{}}),
    ] {
        let f = fixture("exit 0\n");
        seed_skipped_report(&f, "T0", "T0");
        waive_members_for_promote(&f, &[TASK_CLEAN]);
        let ready = ok(run(&f, &plan(&f), "gate"));
        f.project
            .update("tasks", TASK_CLEAN, None, &mut |row| {
                row.fields.extend(fields(change.clone()));
                Ok(None)
            })
            .unwrap();
        f.git_repo(&["checkout", "--detach", "HEAD"]);
        for out in [
            promote(&f, &ready),
            json_promote(&f, "publish", &ready, &f.base),
            json_promote(&f, "publish", &ready, &f.base),
            command(
                &f,
                &[
                    "promote",
                    "--task",
                    TASK_CLEAN,
                    "--actor",
                    HUMAN,
                    "--expect-main",
                    &f.base,
                ],
            ),
        ] {
            assert!(!out.status.success(), "{change}: {}", transcript(&out));
        }
        assert_eq!(f.git_repo(&["rev-parse", "main"]), f.base);
    }
}

#[test]
fn real_iso_otherday_json_promote_replays_the_same_policy_skip() {
    let f = fixture("exit 0\n");
    seed_skipped_report(&f, "T2", "review mode off");
    waive_members_for_promote(&f, &[TASK_CLEAN]);
    let ready = ok(run(&f, &plan(&f), "gate"));
    f.git_repo(&["checkout", "--detach", "HEAD"]);
    let first = ok(json_promote(&f, "publish", &ready, &f.base));
    assert!(
        first["note"]
            .as_str()
            .unwrap()
            .contains("not reviewed: review mode off")
    );
    let status = ok(f.op(&json!({"v":1,"op":"status","batch":ready["batch"]})));
    let summary = first["checkSummary"].as_str().unwrap();
    assert!(
        summary.contains("project check") && summary.contains(ready["tip"].as_str().unwrap()),
        "{summary}"
    );
    assert!(!summary.contains("reviewed by"), "{summary}");
    assert_eq!(status["checkSummary"], first["checkSummary"]);
    assert_eq!(first, ok(json_promote(&f, "publish", &ready, &f.base)));
    assert_eq!(
        f.git_repo(&["rev-parse", "main"]),
        ready["tip"].as_str().unwrap()
    );
}

/// Move a fixture worker's branch to `tip`: it synced past its assignment
/// base without new work, so the branch, the report and the review name it.
fn worker_sync_to(f: &Fixture, leaf: &str, tip: &str) {
    let wt = f.data.join("worktrees").join(PROJECT).join(leaf);
    let git = |args: &[&str]| -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(&wt)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        assert!(out.status.success(), "worker git {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };
    let branch = git(&["branch", "--show-current"]);
    git(&["fetch", "origin", "--quiet"]);
    git(&["checkout", "--quiet", "-B", &branch, tip]);
}

#[test]
fn real_iso_json_promote_of_an_unchanged_tip_reports_already_promoted() {
    // Task 1 promotes C1 to main; task 2 reports the same tip. Its JSON
    // promote is a success of its own (reason already_promoted), never a
    // review_repo_unavailable after the commit, and a replay returns the
    // same committed bytes.
    let f = fixture("exit 0\n");
    f.make_passed_task(TASK_CLEAN, A, "worker", &[("ok", "ok".into())]);
    let ready = ok(run(&f, &plan(&f), "gate"));
    waive_members_for_promote(&f, &[TASK_CLEAN]);
    f.git_repo(&["checkout", "--detach", "HEAD"]);
    let first = ok(json_promote(&f, "publish1", &ready, &f.base));
    assert_eq!(first["reason"], "batch_promoted");
    let main = f.git_repo(&["rev-parse", "main"]);

    f.make_passed_task(TASK_SAME_TIP, B, "worker2", &[]);
    repoint_at_tip(&f, TASK_SAME_TIP, &main);
    worker_sync_to(&f, "worker2", &main);
    let f = Fixture { base: main, ..f };
    let planned = ok(f.op(&json!({"v":1,"op":"plan","key":"plan2","expectMain":f.base})));
    let ready2 = ok(run(&f, &planned, "gate2"));
    assert_eq!(ready2["tip"].as_str().unwrap(), f.base);
    waive_members_for_promote(&f, &[TASK_SAME_TIP]);
    let again = json_promote(&f, "publish2", &ready2, &f.base);
    assert!(again.status.success(), "{}", transcript(&again));
    let again = parse_json(&again);
    assert_eq!(again["reason"], "already_promoted");
    assert!(
        again["note"].as_str().unwrap().contains("already there"),
        "{again}"
    );
    let batch = ready2["batch"].as_str().unwrap();
    let done = f.project.get("tasks", TASK_SAME_TIP).unwrap().unwrap();
    assert_eq!(
        done.fields["integratedBatch"],
        JsonValue::String(batch.into())
    );
    assert_eq!(again, ok(json_promote(&f, "publish2", &ready2, &f.base)));
}

#[test]
fn real_iso_batch_promote_of_an_unchanged_tip_says_already_there() {
    // The command line says the same true sentence for a batch: `review
    // promote --batch` of a tip main already holds answers "already there"
    // instead of a move it did not make.
    let f = fixture("exit 0\n");
    f.make_passed_task(TASK_CLEAN, A, "worker", &[("ok", "ok".into())]);
    let ready = ok(run(&f, &plan(&f), "gate"));
    waive_members_for_promote(&f, &[TASK_CLEAN]);
    f.git_repo(&["checkout", "--detach", "HEAD"]);
    assert!(
        json_promote(&f, "publish1", &ready, &f.base)
            .status
            .success()
    );
    let main = f.git_repo(&["rev-parse", "main"]);

    f.make_passed_task(TASK_SAME_TIP_CLI, B, "worker2", &[]);
    repoint_at_tip(&f, TASK_SAME_TIP_CLI, &main);
    worker_sync_to(&f, "worker2", &main);
    let f = Fixture { base: main, ..f };
    let planned = ok(f.op(&json!({"v":1,"op":"plan","key":"plan2","expectMain":f.base})));
    let ready2 = ok(run(&f, &planned, "gate2"));
    waive_members_for_promote(&f, &[TASK_SAME_TIP_CLI]);
    let redo = promote(&f, &ready2);
    assert!(redo.status.success(), "{}", transcript(&redo));
    let text = transcript(&redo);
    assert!(text.contains("already there"), "{text}");
    assert!(!text.contains("Promoted batch main from"), "{text}");
}

#[path = "wf_int_merges.rs"]
mod merges;

#[path = "wf_int_invariants.rs"]
mod invariants;

// round4: same-tip promote answers

const MISSING_CARGO_TARGET: &str = "wefton-test-missing-rust-target";

fn missing_target_fixture() -> (Fixture, String) {
    let f = Fixture::new(json!({
        "required_checks":["cross"],
        "sandbox_checks":{
            "cross":{"argv":["cargo","check","--offline","--target",MISSING_CARGO_TARGET]}
        }
    }));
    f.init_sandbox();
    setup_review(&f);
    // This private home has a usable Rust toolchain and no copy of the requested target.
    // If the missing-target gate starts Cargo anyway, the stub fails the check.
    let rustup = f.data.join("target-workflow-home/.rustup");
    let toolchain = rustup.join("toolchains/stable-fixture");
    fs::create_dir_all(toolchain.join("lib/rustlib")).unwrap();
    fs::create_dir(toolchain.join("bin")).unwrap();
    fs::write(
        rustup.join("settings.toml"),
        "default_toolchain = \"stable-fixture\"",
    )
    .unwrap();
    for (tool, script) in [
        ("cargo", &b"#!/bin/sh\nexit 47\n"[..]),
        (
            "rustc",
            &b"#!/bin/sh\nprintf 'rustc 1.99.1 (fixture)\\n'\n"[..],
        ),
    ] {
        wefton_testkit::exec_fixture::write_executable(
            &toolchain.join("bin").join(tool),
            script,
            0o755,
        )
        .unwrap();
    }
    let tip = f.make_inflight_task(
        TASK_CLEAN,
        A,
        "worker",
        &[("Cargo.toml", "[workspace]\n".into())],
        json!({}),
    );
    configure_worker(&f, A);
    (f, tip)
}

fn target_workflow_cli(f: &Fixture, args: &[&str]) -> Output {
    let home = f.data.join("target-workflow-home");
    wefton_testkit::command_from(test_binary())
        .args(args)
        .args(["--project", PROJECT, "--data-dir"])
        .arg(&f.data)
        .env("HOME", &home)
        .env("CARGO_HOME", home.join(".cargo"))
        .env("RUSTUP_HOME", home.join(".rustup"))
        .output()
        .unwrap()
}

#[test]
fn real_iso_missing_required_target_report_verify_and_promote() {
    let (f, tip) = missing_target_fixture();
    let cli = |args: &[&str]| target_workflow_cli(&f, args);
    let actor = format!("agent:{A}");
    let precheck = ok(cli(&[
        "task", "precheck", TASK_CLEAN, "--actor", &actor, "--tip", &tip,
    ]));
    assert_eq!(precheck["status"], "not_run_here");
    assert_eq!(precheck["counts"]["passed"], 0);
    let cross = precheck["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|step| step["stepId"] == "cross")
        .unwrap();
    assert_eq!(cross["status"], "not_run_here");
    assert_eq!(cross["executed"], false);
    let remedy = format!("rustup target add {MISSING_CARGO_TARGET}");
    let reason = cross["unavailableReason"].as_str().unwrap();
    assert!(
        reason.contains(&remedy) && reason.contains("此處缺少 Rust 目標"),
        "{reason}"
    );

    let report = ok(cli(&[
        "task",
        "report",
        TASK_CLEAN,
        "--actor",
        &actor,
        "--summary",
        &format!("done tip={tip}"),
    ]));
    assert_eq!(report["state"], "REPORTED");
    assert_eq!(report["runnerEvidence"]["outcome"], "not_run_here");
    pass(&f);
    f.project
        .update("tasks", TASK_CLEAN, None, &mut |task| {
            task.fields.extend(fields(json!({
                "reportedChecks": ["cross: not run", "smoke: not run"]
            })));
            Ok(None)
        })
        .unwrap();
    let verified = command(&f, &["verify", "--task", TASK_CLEAN, "--actor", HUMAN]);
    let verify_output = transcript(&verified);
    assert!(
        verify_output.contains("not run by anyone: smoke"),
        "{verify_output}"
    );
    let guide = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/checks.zh-TW.md"
    ));
    let outcomes = guide
        .split_once("## 五種結果")
        .and_then(|(_, rest)| rest.split_once("\n## "))
        .expect("the Traditional Chinese guide names all five outcomes")
        .0;
    for word in [
        "`passed`",
        "`failed`",
        "`unfinished`",
        "`unavailable`",
        "`not_run_here`",
        "rustup target add",
        "--no-check-reason",
    ] {
        assert!(outcomes.contains(word), "the guide misses {word}");
    }
    let verify = ok(verified);
    assert_eq!(verify["state"], "fresh", "{verify}");

    let inbox = ok(cli(&["inbox", "--actor", HUMAN, "--json"]));
    assert!(
        inbox.to_string().contains("not run by anyone: smoke"),
        "{inbox}"
    );
    for display in [verify.to_string(), inbox.to_string()] {
        assert!(
            display.contains("`cross`")
                && display.contains(&remedy)
                && display.contains("--no-check-reason"),
            "{display}"
        );
    }

    let args = [
        "promote",
        "--task",
        TASK_CLEAN,
        "--actor",
        HUMAN,
        "--expect-main",
        &f.base,
    ];
    let hold = command(&f, &args);
    let shown = transcript(&hold);
    assert!(!hold.status.success(), "{shown}");
    for word in ["`cross`", &remedy, "--no-check-reason"] {
        assert!(shown.contains(word), "{shown}");
    }
    assert_eq!(f.git_repo(&["rev-parse", "main"]), f.base);

    let mut approved = args.to_vec();
    approved.extend([
        "--no-check-reason",
        "cross toolchain is unavailable on this host",
    ]);
    let promoted = command(&f, &approved);
    let shown = transcript(&promoted);
    assert!(promoted.status.success(), "{shown}");
    assert!(
        shown.contains("Required checks not run here: cross"),
        "{shown}"
    );
    assert_eq!(f.git_repo(&["rev-parse", "main"]), tip);
    let task = f.project.get("tasks", TASK_CLEAN).unwrap().unwrap();
    let batch_ref =
        wefton_feature_ports::required_checks::string(&task.fields, "integratedBatch").unwrap();
    let batch = f
        .project
        .get(
            "integration-batches",
            &wefton_review::integration_queue::batch_id(batch_ref),
        )
        .unwrap()
        .unwrap();
    let expected_reason = "cross toolchain is unavailable on this host";
    let Some(JsonValue::Object(waiver)) = batch.fields.get("unchecked") else {
        panic!("the batch must retain the leader's waiver");
    };
    assert_eq!(
        waiver.get("reason"),
        Some(&JsonValue::String(expected_reason.into()))
    );
    let Some(JsonValue::Object(promoted_waiver)) = task.fields.get("promotedUnchecked") else {
        panic!("the promoted task must retain the leader's waiver");
    };
    assert_eq!(
        promoted_waiver.get("reason"),
        Some(&JsonValue::String(expected_reason.into()))
    );
    let checks = batch.fields.get("checks").unwrap();
    let checks: Value =
        serde_json::from_str(&wefton_storage::st_audit_log::canonical_json(checks)).unwrap();
    assert_eq!(checks.as_array().unwrap().len(), 1);
    assert_eq!(checks[0]["id"], "cross");
    assert_eq!(checks[0]["outcome"], "not_run_here");
    assert_eq!(checks[0]["attempts"], 0);

    let repeated = command(&f, &args);
    assert!(repeated.status.success(), "{}", transcript(&repeated));
    let verified = ok(command(
        &f,
        &["verify", "--task", TASK_CLEAN, "--actor", HUMAN],
    ));
    assert!(verified.get("promotionHold").is_none(), "{verified}");
}

#[test]
fn real_iso_missing_required_target_report_without_precheck() {
    let (f, tip) = missing_target_fixture();
    let actor = format!("agent:{A}");
    let report = ok(target_workflow_cli(
        &f,
        &[
            "task",
            "report",
            TASK_CLEAN,
            "--actor",
            &actor,
            "--summary",
            &format!("done tip={tip}"),
        ],
    ));
    assert_eq!(report["state"], "REPORTED");
    let evidence = &report["runnerEvidence"];
    assert!(evidence.get("precheckVerified").is_none(), "{report}");
    assert_eq!(evidence["outcome"], "not_run_here", "{report}");
    assert_eq!(evidence["steps"][0]["status"], "not_run_here");
    assert_eq!(evidence["steps"][0]["executed"], false);
    assert!(
        evidence["steps"][0]["unavailableReason"]
            .as_str()
            .unwrap()
            .contains(&format!("rustup target add {MISSING_CARGO_TARGET}"))
    );
    pass(&f);
    let verify = ok(command(
        &f,
        &["verify", "--task", TASK_CLEAN, "--actor", HUMAN],
    ));
    assert_eq!(verify["state"], "fresh", "{verify}");
    assert!(
        verify["promotionHold"]
            .as_str()
            .unwrap()
            .contains(MISSING_CARGO_TARGET),
        "{verify}"
    );
}
