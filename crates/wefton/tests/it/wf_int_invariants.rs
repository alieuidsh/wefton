use super::*;
use crate::wf_review_parts::invariants::{
    self as harness, ResultRow, database, integrate, review, snapshot,
};

fn basic() -> Fixture {
    let f = fixture("exit 0\n");
    f.make_passed_task(TASK_CLEAN, A, "worker", &[("ok", "old".into())]);
    configure_worker(&f, A);
    f
}
fn op(f: &Fixture, v: Value) -> ResultRow {
    integrate(&f.data, PROJECT, v)
}
fn assign(f: &Fixture, task: &str, reviewer: &str, extra: &[&str]) -> String {
    let mut args = vec!["assign", task, "--reviewer", reviewer];
    args.extend(extra);
    let v = review(&f.data, PROJECT, HUMAN, &args).unwrap();
    v["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_owned()
}
fn record(f: &Fixture, task: &str, reviewer: &str, request: &str) -> ResultRow {
    review(
        &f.data,
        PROJECT,
        &format!("agent:{reviewer}"),
        &[
            "record",
            task,
            "--reviewer",
            reviewer,
            "--verdict",
            "PASS",
            "--request",
            request,
            "--summary",
            "verified",
        ],
    )
}
fn plan_request(f: &Fixture) -> Value {
    json!({"v":1,"op":"plan","key":"plan","expectMain":f.base})
}
fn gate(f: &Fixture, p: &Value, key: &str) -> ResultRow {
    op(
        f,
        json!({"v":1,"op":"run","batch":p["batch"],"version":p["version"],"key":key}),
    )
}
fn ready(f: &Fixture) -> Value {
    gate(f, &op(f, plan_request(f)).unwrap(), "gate").unwrap()
}
fn publish(f: &Fixture, r: &Value) -> ResultRow {
    op(
        f,
        json!({"v":1,"op":"promote","key":"publish","batch":r["batch"],"version":r["version"],"expectTip":r["tip"],"expectMain":f.base}),
    )
}
fn exactly_once(f: &Fixture, n: usize) {
    assert_eq!(
        f.git_repo(&["rev-list", "--count", &format!("{}..main", f.base)]),
        n.to_string()
    );
    assert_eq!(
        op(f, json!({"op":"status","v":1})).unwrap()["queue"],
        json!([])
    );
    harness::recover(&f.data, PROJECT);
}
#[test]
fn priority_and_enqueue() {
    harness::sweep(
        basic,
        |f| (&f.data, PROJECT),
        |f| {
            op(
                f,
                json!({"v":1,"op":"priority","task":TASK_CLEAN,"priority":true,"key":"urgent","version":0}),
            )
        },
        |f, v| {
            assert_eq!(v["generation"], 1);
            let db = database(&f.data, PROJECT);
            let err = harness::refused(&db, || {
                op(
                    f,
                    json!({"v":1,"op":"priority","task":TASK_CLEAN,"priority":false,"key":"stale","version":0}),
                )
            });
            assert!(err.contains("queue_generation_mismatch"), "{err}");
        },
    )
}

#[test]
fn real_iso_retry_despite_priority() {
    let f = basic();
    let r = ready(&f);
    waive_members_for_promote(&f, &[TASK_CLEAN]);
    f.git_repo(&["checkout", "--detach", "HEAD"]);
    let db = database(&f.data, PROJECT);
    db.execute_batch("CREATE TRIGGER interrupt BEFORE DELETE ON records WHEN OLD.collection='integration-queue' BEGIN SELECT RAISE(ABORT,'interrupt'); END;").unwrap();
    assert!(publish(&f, &r).is_err());
    assert_eq!(f.git_repo(&["rev-parse", "main"]), r["tip"]);
    db.execute_batch("DROP TRIGGER interrupt").unwrap();
    op(
        &f,
        json!({"v":1,"op":"priority","task":TASK_CLEAN,"priority":true,"key":"urgent","version":0}),
    )
    .unwrap();
    let published = publish(&f, &r).unwrap();
    let before = snapshot(&db);
    assert_eq!(published, publish(&f, &r).unwrap());
    assert_eq!(before, snapshot(&db));
    exactly_once(&f, 1);
    assert_eq!(f.git_repo(&["show", "main:ok"]), "old");
}

#[test]
fn real_iso_checkout_second_interruption() {
    interrupted_checkout(false)
}
#[test]
fn real_iso_checkout_advances_again() {
    interrupted_checkout(true)
}
fn interrupted_checkout(advance: bool) {
    let f = basic();
    let r = ready(&f);
    waive_members_for_promote(&f, &[TASK_CLEAN]);
    let db = database(&f.data, PROJECT);
    db.execute_batch("CREATE TRIGGER interrupt BEFORE DELETE ON records WHEN OLD.collection='integration-queue' BEGIN SELECT RAISE(ABORT,'interrupt'); END;").unwrap();
    assert!(publish(&f, &r).is_err());
    db.execute_batch("DROP TRIGGER interrupt").unwrap();
    assert_eq!(f.git_repo(&["rev-parse", "main"]), r["tip"]);
    // Recovery has checked out the verified descendant but has yet to reattach HEAD.
    f.git_repo(&["commit", "--allow-empty", "-m", "subsequent publication"]);
    let detached = f.git_repo(&["rev-parse", "main"]);
    if advance {
        f.git_repo(&["commit", "--allow-empty", "-m", "next publication"]);
    }
    let target = f.git_repo(&["rev-parse", "main"]);
    f.git_repo(&["checkout", "--detach", &detached]);
    publish(&f, &r).unwrap();
    assert_eq!(f.git_repo(&["branch", "--show-current"]), "main");
    assert_eq!(f.git_repo(&["rev-parse", "HEAD"]), target);
    assert_eq!(f.git_repo(&["show", "main:ok"]), "old");
    exactly_once(&f, 2 + usize::from(advance));
}

fn prepared() -> Fixture {
    let f = basic();
    setup_review(&f);
    f.project
        .update("tasks", TASK_CLEAN, None, &mut |t| {
            t.fields.remove("reviews");
            Ok(None)
        })
        .unwrap();
    f
}

#[test]
fn real_iso_replay_part_after_promotion() {
    let f = prepared();
    let second = "agent_00000000000000000000000000000005";
    insert(
        &f.project,
        "agents",
        second,
        json!({"projectId":PROJECT,"role":"reviewer","name":"second","status":"IDLE","runtimePluginId":"test.cli","modelId":"claude-opus-4","vendor":"anthropic","effort":"high","createdAt":"2025-01-01T00:00:00.000Z","modelSelection":{"model":"explicit","effort":"explicit"}}),
    );
    let parts = [(REVIEWER, "p1", "lib"), (second, "p2", "docs")];
    let ids = parts.map(|(r, p, a)| assign(&f, TASK_CLEAN, r, &["--part", p, "--area", a]));
    let submit = |i: usize| record(&f, TASK_CLEAN, parts[i].0, &ids[i]).unwrap();
    submit(0);
    submit(1);
    waive_members_for_promote(&f, &[TASK_CLEAN]);
    publish(&f, &ready(&f)).unwrap();
    let db = database(&f.data, PROJECT);
    let before = snapshot(&db);
    submit(0);
    submit(1);
    assert_eq!(before, snapshot(&db));
    exactly_once(&f, 1);
}

#[test]
fn real_iso_clean_list_concurrent_edits() {
    for valid in [true, false] {
        let f = fixture("exit 0\n");
        store(&f.data)
            .update("projects", PROJECT, None, &mut |p| {
                let Some(JsonValue::Object(policy)) = p.fields.get_mut("policy") else {
                    panic!()
                };
                policy.extend(fields(json!({"integration":{"listFiles":["base.txt"]}})));
                Ok(None)
            })
            .unwrap();
        fs::write(f.repo.join("base.txt"), "alpha\nbeta\ngamma\n").unwrap();
        f.git_repo(&["commit", "-am", "base list"]);
        let f = Fixture {
            base: f.git_repo(&["rev-parse", "HEAD"]),
            ..f
        };
        let left = if valid {
            "delta\nalpha\nbeta\ngamma\n"
        } else {
            "beta\ngamma\n"
        };
        f.make_passed_task(TASK_CLEAN, A, "cat", &[("base.txt", left.into())]);
        f.make_passed_task(
            TASK_CONFLICT,
            B,
            "dog",
            &[("base.txt", "alpha\nbeta\ngamma\ndelta\n".into())],
        );
        configure_worker(&f, A);
        configure_worker(&f, B);
        let p = op(&f, plan_request(&f)).unwrap();
        let pending = gate(&f, &p, "stack").unwrap_err();
        let result: Value = serde_json::from_str(&pending).unwrap_or_else(|_| panic!("{pending}"));
        if !valid {
            assert_eq!(result["reason"], "declared_list_invalid", "{result}");
            assert_eq!(f.git_repo(&["rev-parse", "main"]), f.base);
            harness::recover(&f.data, PROJECT);
            continue;
        }
        assert_eq!(result["reason"], "resolution_review_required", "{result}");
        setup_review(&f);
        let task = result["resolutionTask"].as_str().unwrap();
        let id = assign(&f, task, REVIEWER, &[]);
        record(&f, task, REVIEWER, &id).unwrap();
        waive_members_for_promote(&f, &[TASK_CLEAN, TASK_CONFLICT]);
        publish(&f, &gate(&f, &result, "gate").unwrap()).unwrap();
        assert_eq!(
            f.git_repo(&["show", "main:base.txt"]),
            "alpha\nbeta\ndelta\ngamma",
            "I6"
        );
        exactly_once(&f, 2);
    }
}

fn closed() -> Fixture {
    let f = basic();
    f.project
        .update("tasks", TASK_CLEAN, None, &mut |t| {
            t.fields
                .extend(fields(json!({"declaredPaths":["ok"],"state":"DONE"})));
            Ok(None)
        })
        .unwrap();
    fs::write(f.repo.join("ok"), "upstream").unwrap();
    f.git_repo(&["add", "ok"]);
    f.git_repo(&["commit", "-m", "upstream"]);
    f
}
fn restack(f: &Fixture) -> ResultRow {
    let set = harness::services(&f.data, PROJECT);
    wefton_messages::task_lifecycle::request_restack(
        &harness::tasks(&set, PROJECT),
        TASK_CLEAN,
        HUMAN,
        &f.base,
        &worker(f, &["rev-parse", "HEAD"]),
        &f.git_repo(&["rev-parse", "main"]),
    )
    .map(|_| Value::Null)
    .map_err(|e| format!("{e:?}"))
}

#[test]
fn restack_reacquires_paths() {
    harness::sweep(
        closed,
        |f| (&f.data, PROJECT),
        restack,
        |f, _| {
            let db = database(&f.data, PROJECT);
            let before = snapshot(&db);
            restack(f).unwrap();
            assert_eq!(before, snapshot(&db));
        },
    );
}
fn scoped() -> (Fixture, String) {
    let f = closed();
    setup_review(&f);
    let old = worker(&f, &["rev-parse", "HEAD"]);
    let base = f.git_repo(&["rev-parse", "main"]);
    worker(&f, &["fetch", "origin", "main"]);
    worker(&f, &["reset", "--hard", &base]);
    fs::write(
        f.data.join("worktrees").join(PROJECT).join("worker/extra"),
        "resolved",
    )
    .unwrap();
    worker(&f, &["add", "extra"]);
    worker(&f, &["commit", "-m", "reapplied once"]);
    let tip = worker(&f, &["rev-parse", "HEAD"]);
    let scope = wefton_contracts::restack_scope::RestackScope::new(
        f.base.clone(),
        old.clone(),
        base.clone(),
        tip.clone(),
        true,
        vec!["extra".into()],
        vec![tip.clone()],
        vec![old.clone()],
    );
    f.project
        .update("tasks", TASK_CLEAN, None, &mut |t| {
            t.fields.extend(fields(
                json!({"reportRevision":2,"state":"REPORTED","tip":tip,"declaredPaths":["extra"],
                    "restack":{"state":"reported","oldBase":f.base,"target":base,"reviewed":old}
                }),
            ));
            t.fields.insert("restackScope".into(), scope.to_json());
            Ok(None)
        })
        .unwrap();
    let id = assign(&f, TASK_CLEAN, REVIEWER, &[]);
    (Fixture { base, ..f }, id)
}
#[test]
fn real_iso_scoped_pass_replays_main() {
    let (f, id) = harness::sweep_result(
        scoped,
        |(f, _)| (&f.data, PROJECT),
        |(f, id)| record(f, TASK_CLEAN, REVIEWER, id),
        |(f, _), _| {
            let t = f.project.get("tasks", TASK_CLEAN).unwrap().unwrap();
            assert_eq!(t.fields["assignedBase"], JsonValue::String(f.base.clone()));
            let Some(JsonValue::Object(restack)) = t.fields.get("restack") else {
                panic!()
            };
            assert_eq!(restack["state"], JsonValue::String("settled".into()));
            still_queued(f);
        },
    );
    waive_members_for_promote(&f, &[TASK_CLEAN]);
    publish(&f, &ready(&f)).unwrap();
    let db = database(&f.data, PROJECT);
    let before = snapshot(&db);
    record(&f, TASK_CLEAN, REVIEWER, &id).unwrap();
    assert_eq!(before, snapshot(&db));
    assert_eq!(f.git_repo(&["show", "main:ok"]), "upstream");
    assert_eq!(f.git_repo(&["show", "main:extra"]), "resolved");
    exactly_once(&f, 1)
}
fn unpaid() -> (Fixture, String) {
    let f = fixture("exit 0\n");
    store(&f.data).update("projects",PROJECT,None,&mut|p|{
        p.fields.extend(fields(json!({"policyRevision":1,"policy":{
            "required_checks":["test"],
            "sandbox_checks":{"test":{"argv":["sh","./test.sh"],"wall_s":30}},
            "integration":{"owedChecks":[{"id":"other","platform":"linux","argv":["sh","./fail.sh"],"timeout_s":30}]}
        }})));
        Ok(None)
    }).unwrap();
    f.make_passed_task(TASK_CLEAN, A, "worker", &[("fail.sh", "exit 9\n".into())]);
    let r = ready(&f);
    waive_members_for_promote(&f, &[TASK_CLEAN]);
    f.git_repo(&["checkout", "--detach", "HEAD"]);
    publish(&f, &r).unwrap();
    let id = r["owedChecks"][0]["id"].as_str().unwrap().to_owned();
    (
        Fixture {
            base: f.git_repo(&["rev-parse", "main"]),
            ..f
        },
        id,
    )
}
fn fail_owed(f: &Fixture, id: &str, key: &str) -> ResultRow {
    let error = op(f, json!({"op":"run_owed","v":1,"key":key,"owed":id})).unwrap_err();
    let v: Value = serde_json::from_str(&error).map_err(|_| error.clone())?;
    if v["reason"] == "owed_check_failed" {
        Ok(v)
    } else {
        Err(error)
    }
}
#[test]
fn real_iso_owed5() {
    let (f, id) = harness::sweep_with_reset(
        unpaid,
        |(f, _)| (&f.data, PROJECT),
        |(f, id)| fail_owed(f, id, "initial"),
        |(f, id), v| {
            assert_eq!(&fail_owed(f, id, "initial").unwrap(), v);
        },
        harness::restore,
    );
    let failed = fail_owed(&f, &id, "initial").unwrap();
    let fix = failed["fixTaskId"].as_str().unwrap();
    let (wt, tip) = f.make_worker_commits("repair", &[("fail.sh", "exit 0\n".into())]);
    insert(
        &f.project,
        "agents",
        B,
        json!({"projectId":PROJECT,"role":"worker","status":"IDLE","name":"repair","runtimePluginId":"test.cli","modelId":"gpt-5.6-terra","vendor":"openai","effort":"high","createdAt":"2025-01-01T00:00:00.000Z","modelSelection":{"model":"explicit","effort":"explicit"},"permissions":[],"refs":[],"base":f.base,"worktree":wt}),
    );
    f.project.update("tasks",fix,None,&mut|t|{
        t.fields.extend(fields(json!({"assignee":B,"state":"REPORTED","reportRevision":1,"tip":tip,"assignedBase":f.base,"reviews":[]})));
        Ok(None)
    }).unwrap();
    setup_review(&f);
    let request = assign(&f, fix, REVIEWER, &[]);
    record(&f, fix, REVIEWER, &request).unwrap();
    // Waive while REPORTED: DONE tasks cannot be waived, and the promote
    // gate needs every member past the required checks.
    waive_members_for_promote(&f, &[fix]);
    f.project
        .update("tasks", fix, None, &mut |t| {
            t.fields
                .insert("state".into(), JsonValue::String("DONE".into()));
            Ok(None)
        })
        .unwrap();
    let p = op(
        &f,
        json!({"v":1,"op":"plan","key":"next","expectMain":f.base}),
    )
    .unwrap();
    let gated = gate(&f, &p, "repair").unwrap();
    let task = || f.project.get("tasks", fix).unwrap().unwrap();
    let before = task();
    fail_owed(&f, &id, "another").unwrap();
    assert_eq!(before.version, task().version);
    assert_eq!(before.fields, task().fields);
    op(&f,json!({"v":1,"op":"promote","key":"land","batch":gated["batch"],"version":gated["version"],"expectTip":gated["tip"],"expectMain":f.base})).unwrap();
    exactly_once(&f, 1);
    assert_eq!(f.git_repo(&["show", "main:fail.sh"]), "exit 0");
}

#[test]
fn refused_requests_leave_no_keys() {
    let f = basic();
    let db = database(&f.data, PROJECT);
    let stale = "0".repeat(40);
    for (req, reason) in [
        (
            json!({"v":1,"op":"plan","key":"no","expectMain":stale}),
            "plan_main_moved",
        ),
        (
            json!({"v":1,"op":"status","batch":"missing"}),
            "integrate_batch_unknown",
        ),
    ] {
        let error = harness::refused(&db, || op(&f, req));
        assert!(error.contains(reason), "{error}");
    }
    let p = op(&f, plan_request(&f)).unwrap();
    for req in [
        json!({"op":"plan","v":1,"expectMain":f.base,"key":"other"}),
        json!({"op":"run","v":1,"key":"stale-run","version":88,"batch":p["batch"]}),
        json!({"op":"resolve","v":1,"key":"stale-resolve","version":88,"batch":p["batch"],"conflict":"x","content":"y"}),
        json!({"op":"promote","v":1,"key":"stale-promote","version":88,"batch":p["batch"],"expectMain":f.base,"expectTip":stale}),
    ] {
        harness::refused(&db, || op(&f, req));
    }
    harness::recover(&f.data, PROJECT);
}

#[test]
fn real_iso_persisted_gate_reason() {
    let f = fixture("exit 9\n");
    f.make_passed_task(TASK_CLEAN, A, "worker", &[("file", "x".into())]);
    let p = op(&f, plan_request(&f)).unwrap();
    let failed = gate(&f, &p, "failing").unwrap_err();
    assert!(failed.contains("batch_gate_failed"), "{failed}");
    let s = op(&f, json!({"v":1,"op":"status","batch":p["batch"]})).unwrap();
    assert_eq!(s["reason"], "batch_gate_failed");
    assert_eq!(gate(&f, &p, "failing").unwrap_err(), failed);
    harness::recover(&f.data, PROJECT);
}

#[test]
fn passed_obligations_do_not_exhaust_status() {
    use wefton_review::integration_queue::{OWED, list_owed};
    let f = basic();
    let db = database(&f.data, PROJECT);
    db.execute("WITH RECURSIVE seq(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM seq WHERE n<513)
        INSERT INTO records(collection,id,version,body) SELECT ?1,printf('prior-%03d',n),1,json_object('projectId',?2,'state','passed','batch','b-'||n) FROM seq",
        [OWED,PROJECT]).unwrap();
    let services = harness::services(&f.data, PROJECT);
    let state = &services.state_inputs().unwrap().state;
    assert!(list_owed(state.as_ref(), PROJECT, None).unwrap().is_empty());
    assert_eq!(
        list_owed(state.as_ref(), PROJECT, Some("b-513"))
            .unwrap()
            .len(),
        1
    );
    harness::recover(&f.data, PROJECT);
}

#[path = "wf_int_stage_invariants.rs"]
mod stages;

#[path = "wf_int_authority.rs"]
mod authority;

#[path = "wf_int_r7adv_probes.rs"]
mod r7adv_probes;

#[path = "wf_int_run_outcomes.rs"]
mod run_outcomes;

#[path = "wf_int_r8adv_probes.rs"]
mod r8adv_probes;

#[test]
fn real_iso_moved_main_declared_lists() {
    // Move main on the same path or an unrelated path. In both cases
    // the reviewed edit is based on the old main and cherry-picks cleanly.
    for same_path in [false, true] {
        for deletion in [false, true] {
            let f = fixture("exit 0\n");
            store(&f.data)
                .update("projects", PROJECT, None, &mut |p| {
                    let Some(JsonValue::Object(policy)) = p.fields.get_mut("policy") else {
                        panic!()
                    };
                    policy.extend(fields(json!({"integration":{"listFiles":["base.txt"]}})));
                    Ok(None)
                })
                .unwrap();
            fs::write(f.repo.join("base.txt"), "alpha\nbeta\ngamma\n").unwrap();
            f.git_repo(&["commit", "-am", "base list"]);
            let f = Fixture {
                base: f.git_repo(&["rev-parse", "HEAD"]),
                ..f
            };
            let edit = if deletion {
                "beta\ngamma\n"
            } else {
                "delta\nalpha\nbeta\ngamma\n"
            };
            f.make_passed_task(TASK_CLEAN, A, "worker", &[("base.txt", edit.into())]);
            configure_worker(&f, A);
            let path = if same_path { "base.txt" } else { "second.txt" };
            fs::write(f.repo.join(path), "alpha\nbeta\ngamma\ndelta\n").unwrap();
            f.git_repo(&["commit", "-am", "main advances"]);
            let f = Fixture {
                base: f.git_repo(&["rev-parse", "HEAD"]),
                ..f
            };
            let p = op(&f, plan_request(&f)).unwrap();
            let result = gate(&f, &p, "stack");
            let (r, expected) = if same_path {
                let held: Value = serde_json::from_str(&result.unwrap_err()).unwrap();
                assert_eq!(f.git_repo(&["rev-parse", "main"]), f.base);
                if deletion {
                    assert_eq!(held["reason"], "declared_list_invalid");
                    let st = op(&f, json!({"v":1,"op":"status","batch":p["batch"]})).unwrap();
                    assert_eq!(st["state"], "held");
                    assert_eq!(st["reason"], held["reason"]);
                    continue;
                }
                assert_eq!(held["reason"], "resolution_review_required");
                setup_review(&f);
                let task = held["resolutionTask"].as_str().unwrap();
                let id = assign(&f, task, REVIEWER, &[]);
                record(&f, task, REVIEWER, &id).unwrap();
                (
                    gate(&f, &held, "gate").unwrap(),
                    "alpha\nbeta\ndelta\ngamma",
                )
            } else {
                assert!(
                    f.project
                        .list("tasks", &|t| t.fields.contains_key("resolutionBatch"))
                        .unwrap()
                        .is_empty()
                );
                (result.unwrap(), edit.trim_end())
            };
            assert_eq!(r["reason"], "batch_ready");
            waive_members_for_promote(&f, &[TASK_CLEAN]);
            publish(&f, &r).unwrap();
            assert_eq!(f.git_repo(&["show", "main:base.txt"]), expected);
            exactly_once(&f, 1);
        }
    }
}
