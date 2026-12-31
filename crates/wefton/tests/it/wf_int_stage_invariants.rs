use super::*;

#[test]
fn enqueue() {
    harness::sweep_with_reset(
        basic,
        |f| (&f.data, PROJECT),
        |f| {
            let set = harness::services(&f.data, PROJECT);
            wefton_review::integration_queue::enqueue_at_pass(
                set.state_inputs().unwrap().state.as_ref(),
                PROJECT,
                TASK_CLEAN,
            )
            .map(Value::Bool)
            .map_err(|e| format!("{e:?}"))
        },
        |f, added| {
            assert_eq!(added, true);
            still_queued(f);
        },
        harness::restore,
    );
}
#[test]
fn plan() {
    harness::sweep_with_reset(
        basic,
        |f| (&f.data, PROJECT),
        |f| op(f, plan_request(f)),
        |f, result| {
            assert_eq!(result["reason"], "batch_planned");
            let db = database(&f.data, PROJECT);
            let before = snapshot(&db);
            assert_eq!(&op(f, plan_request(f)).unwrap(), result);
            assert_eq!(before, snapshot(&db));
        },
        harness::restore,
    );
}

fn planned() -> (Fixture, Value) {
    let f = basic();
    let p = op(&f, plan_request(&f)).unwrap();
    (f, p)
}
#[test]
fn real_iso_gate_checkpoints() {
    harness::sweep_stages(
        planned,
        |(f, _)| (&f.data, PROJECT),
        |(f, p)| gate(f, p, "gate"),
        |(f, p), r| {
            assert_eq!(r["reason"], "batch_ready");
            let db = database(&f.data, PROJECT);
            let before = snapshot(&db);
            assert_eq!(r, &gate(f, p, "gate").unwrap());
            assert_eq!(before, snapshot(&db));
        },
        |fixture, db| {
            let (f, p) = fixture;
            f.git_repo(&[
                "update-ref",
                "-d",
                &format!("refs/heads/integration/{}", p["batch"].as_str().unwrap()),
            ]);
            harness::restore(fixture, db)
        },
        |(f, _), db| {
            assert_eq!(f.git_repo(&["rev-parse", "main"]), f.base);
            db.query_row("SELECT count(*)=1 FROM records WHERE collection='integration-batches' AND json_extract(body,'$.requestKey')='gate' AND json_extract(body,'$.state') IN ('stacked','gating')",[],|r|r.get(0)).unwrap()
        },
    );
}

#[test]
fn real_iso_publication_checkpoints() {
    harness::sweep_stages(
        || {
            let (f, p) = planned();
            let r = gate(&f, &p, "gate").unwrap();
            waive_members_for_promote(&f, &[TASK_CLEAN]);
            f.git_repo(&["checkout", "--detach", "HEAD"]);
            (f, r)
        },
        |(f, _)| (&f.data, PROJECT),
        |(f, r)| publish(f, r),
        |(f, r), v| {
            assert_eq!(v["reason"], "batch_promoted");
            let db = database(&f.data, PROJECT);
            let before = snapshot(&db);
            assert_eq!(&publish(f, r).unwrap(), v);
            assert_eq!(before, snapshot(&db));
            assert_eq!(f.git_repo(&["rev-parse", "main"]), r["tip"]);
            assert_eq!(
                f.git_repo(&["rev-list", "--count", &format!("{}..main", f.base)]),
                "1"
            );
            assert_eq!(f.git_repo(&["show", "main:ok"]), "old");
        },
        |fixture, db| {
            let (f, r) = fixture;
            f.git_repo(&[
                "update-ref",
                "refs/heads/main",
                &f.base,
                r["tip"].as_str().unwrap(),
            ]);
            harness::restore(fixture, db)
        },
        |(f, r), db| {
            assert_eq!(f.git_repo(&["rev-parse", "main"]), r["tip"]);
            still_queued(f);
            db.query_row("SELECT count(*)=1 FROM records WHERE collection='integration-batches' AND json_extract(body,'$.promotionKey')='publish' AND json_extract(body,'$.state')='publishing'",[],|r|r.get(0)).unwrap()
        },
    );
}

pub(super) fn conflict() -> (Fixture, Value) {
    let f = fixture("exit 0\n");
    for (task, agent, leaf) in [(TASK_CONFLICT, A, "left"), (TASK_CLEAN, B, "right")] {
        f.make_passed_task(task, agent, leaf, &[("base.txt", format!("{leaf}\n"))]);
        configure_worker(&f, agent);
    }
    let p = op(&f, plan_request(&f)).unwrap();
    let conflict: Value = serde_json::from_str(&gate(&f, &p, "run").unwrap_err()).unwrap();
    assert_eq!(conflict["reason"], "awaiting_resolution");
    let req = json!({"v":1,"op":"resolve","key":"resolve","batch":p["batch"],"version":conflict["version"],"conflict":conflict["conflicts"][0]["id"],"content":"joined\n"});
    (f, req)
}
#[test]
fn resolve() {
    harness::sweep_with_reset(
        conflict,
        |(f, _)| (&f.data, PROJECT),
        |(f, req)| op(f, req.clone()),
        |(f, req), v| {
            assert_eq!(v["reason"], "resolution_stored");
            assert_eq!(v, &op(f, req.clone()).unwrap());
        },
        harness::restore,
    );
}
