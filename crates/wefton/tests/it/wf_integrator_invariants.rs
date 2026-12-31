//! In-process fault sweeps against the installed command handlers and SQLite.
//! No subprocess CLI, simulated store, or wall-clock race is involved.
use super::*;
use rusqlite::Connection;
use serde_json::{Value, json};
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_feature_ports::review::ReviewService;

pub(crate) fn context(dir: &Path, project: &str, actor: &str) -> GlobalContext {
    GlobalContext {
        data_dir: dir.into(),
        data_source: "harness".into(),
        actor: Some(actor.into()),
        project: Some(project.into()),
        json_output: false,
        platform: "linux".into(),
    }
}
pub(crate) fn services(dir: &Path, project: &str) -> wefton_cli::compose::ServiceSet {
    let context = context(dir, project, "human:operator");
    let set = wefton_cli::compose::compose(&wefton::n01_service_factories(), &context, None)
        .unwrap_or_else(|f| panic!("{:?}", f.cause));
    wefton::n01_commands::imp::ensure_bootstrap_directories(&set, Some(project)).unwrap();
    set
}
pub(super) fn assignments(scope: JsonValue) -> Vec<JsonValue> {
    let JsonValue::Object(s) = &scope else {
        panic!()
    };
    let JsonValue::Array(areas) = &s["areas"] else {
        panic!()
    };
    assert_eq!(areas.len(), 2, "{s:?}");
    areas
        .iter()
        .enumerate()
        .map(|(i, a)| {
            let JsonValue::Object(a) = a else { panic!() };
            let mut fields = a.clone();
            fields.insert("partition".into(), scope.clone());
            fields.insert("reviewer".into(), text([REVIEWER_A, REVIEWER_B][i]));
            fields.insert("part".into(), text(&format!("p{}", i + 1)));
            JsonValue::Object(fields)
        })
        .collect()
}
pub(crate) type ResultRow = Result<Value, String>;
fn response(
    code: Result<ExitCode, wefton_foundation::core_error::WeftonError>,
    out: Vec<u8>,
) -> ResultRow {
    let code = code.map_err(|e| format!("{e:?}"))?;
    let text = String::from_utf8(out).unwrap();
    if code != ExitCode::Success {
        return Err(text);
    }
    Ok(serde_json::from_str(&text).unwrap_or_else(|_| panic!("{text}")))
}
pub(crate) fn review(dir: &Path, project: &str, actor: &str, args: &[&str]) -> ResultRow {
    let context = context(dir, project, actor);
    let args = ["review"]
        .into_iter()
        .chain(args.iter().copied())
        .chain(["--actor", actor, "--project", project, "--json"])
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let mut out = vec![];
    response(
        wefton::n01_commands::review_with_git(&args, &context, &mut out, None),
        out,
    )
}
pub(crate) fn integrate(dir: &Path, project: &str, request: Value) -> ResultRow {
    let context = context(dir, project, "human:operator");
    let args = [
        "review",
        "integrate",
        "--json",
        "--project",
        project,
        "--actor",
        "human:operator",
    ]
    .map(str::to_owned);
    let mut out = vec![];
    response(
        wefton::n01_commands::dispatch_integrator_with_stdin(
            &args,
            &context,
            Some(request.to_string().as_bytes()),
            &mut out,
        ),
        out,
    )
}
pub(crate) fn database(dir: &Path, project: &str) -> Connection {
    Connection::open(dir.join("projects").join(project).join("wefton.db")).unwrap()
}
pub(crate) fn snapshot(db: &Connection) -> Vec<String> {
    let mut stmt=db.prepare("SELECT json_array(collection,id,version,body,protected_pending) FROM records UNION ALL SELECT json_array(collection,record_id,batch_key,obligation_key) FROM pending_sources ORDER BY 1").unwrap();
    stmt.query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}
pub(crate) fn refused(db: &Connection, run: impl FnOnce() -> ResultRow) -> String {
    let before = snapshot(db);
    let error = run().unwrap_err();
    assert_eq!(before, snapshot(db), "I5 {error}");
    error
}

// The first relay DELETE follows COMMIT. It is deliberately outside the
// command sweep. Include the audit obligations and their source records.
fn inject(db: &Connection, at: usize) {
    db.execute_batch("CREATE TABLE r6(n INTEGER); INSERT INTO r6 VALUES (0);
        CREATE TRIGGER r6_relay BEFORE DELETE ON records WHEN OLD.collection='audit-obligations' BEGIN UPDATE r6 SET n=-100000; END;").unwrap();
    for (name, op, table) in [
        ("i", "INSERT", "records"),
        ("u", "UPDATE", "records"),
        ("d", "DELETE", "records"),
        ("s", "INSERT", "pending_sources"),
    ] {
        let condition = if op == "DELETE" {
            "WHEN OLD.collection!='audit-obligations'"
        } else {
            ""
        };
        db.execute_batch(&format!("CREATE TRIGGER r6_{name} BEFORE {op} ON {table} {condition} BEGIN UPDATE r6 SET n=n+1; SELECT CASE WHEN (SELECT n FROM r6)={at} THEN RAISE(ABORT,'round6 interrupted') END; END;")).unwrap();
    }
}
pub(crate) fn recover(dir: &Path, project: &str) {
    let set = services(dir, project);
    let store = set
        .state_inputs()
        .unwrap()
        .state
        .project_store(project)
        .unwrap();
    wefton::runner_command::recover_reviews(&set.handles(), store, project).unwrap();
    // Human status goes through the planner's publication and enqueue reconciliation.
    integrate(dir, project, json!({"v":1,"op":"status"})).unwrap();
    check(&database(dir, project));
}
#[path = "wf_invariant_sweep.rs"]
mod fault;
pub(crate) use fault::{parallel, restore, sweep, sweep_result, sweep_stages, sweep_with_reset};
pub(crate) fn check(db: &Connection) {
    let none = |label: &str, sql: &str| {
        let n: i64 = db
            .query_row(&format!("SELECT count(*) FROM ({sql})"), [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0, "{label}")
    };
    none(
        "I2 repeated approval",
        "SELECT json_extract(member.value,'$[0]'),json_extract(member.value,'$[1]') FROM records r,json_each(r.body,'$.publishingMembers') member WHERE collection='integration-batches' AND json_extract(r.body,'$.state')='promoted' GROUP BY 1,2 HAVING count(*)>1",
    );
    none(
        "I3 consumed or duplicate queue entry",
        "SELECT q.id FROM records q LEFT JOIN records t ON t.collection='tasks' AND q.id=t.id WHERE q.collection='integration-queue' GROUP BY q.id HAVING count(*)>1 OR json_extract(t.body,'$.integratedBatch') IS NOT NULL",
    );
    none(
        "I4 incomplete intent",
        "SELECT o.id FROM records o LEFT JOIN records m ON m.collection='messages' AND m.id=o.id LEFT JOIN records r ON r.collection='runs' AND json_extract(r.body,'$.requestMessageId')=o.id WHERE o.collection='review-outbox' AND json_extract(o.body,'$.state')!='retired' GROUP BY o.id HAVING count(m.id)!=1 OR count(r.id)!=1 OR json_extract(r.body,'$.runId') IS NOT json_extract(o.body,'$.runId')",
    );
    none(
        "I4 duplicate run",
        "SELECT m.id FROM records m JOIN records r ON r.collection='runs' AND json_extract(r.body,'$.requestMessageId')=m.id WHERE m.collection='messages' AND json_extract(m.body,'$.body.kind')='review_request' GROUP BY m.id HAVING count(*)>1",
    );
    none(
        "I4 dispatch intent without an active report",
        "SELECT p.id FROM records p LEFT JOIN records t ON t.collection='tasks' AND t.id=p.id
         WHERE p.collection='review-part-dispatch-pending'
           AND (t.id IS NULL
             OR json_extract(t.body,'$.state') IS NOT 'REPORTED'
             OR json_extract(t.body,'$.reportRevision') IS NOT json_extract(p.body,'$.reportRevision')
             OR json_extract(t.body,'$.deliveredReportRevision') IS json_extract(p.body,'$.reportRevision')
             OR json_extract(t.body,'$.integratedBatch') IS NOT NULL
             OR (json_type(t.body,'$.reviewParts')='object'
                AND NOT EXISTS (SELECT 1 FROM json_each(t.body,'$.reviewParts') part
                    WHERE json_type(t.body,'$.reviewPartVerdicts.' || part.key) IS NULL)))",
    );
    none(
        "I4 unretired rotation",
        "SELECT id FROM records WHERE collection='review-rotation-pending' AND coalesce(json_extract(body,'$.done'),0)=0",
    );
    none(
        "I7 cancelled dependent",
        "SELECT id FROM records WHERE collection='tasks' AND json_extract(body,'$.state')='CANCELLED' AND json_array_length(body,'$.dependencies')>0 AND NOT EXISTS(SELECT 1 FROM records parent, json_each(records.body,'$.dependencies') dep WHERE parent.collection='tasks' AND parent.id=dep.value AND json_extract(parent.body,'$.state')='FAILED')",
    );
}
pub(super) fn seeded() -> Root {
    let root = temp_root();
    let wt = seed_two_area_project(root.path());
    git(&wt, &["branch", "-f", "main"]);
    services(root.path(), PROJECT);
    root
}
fn assign(dir: &Path) -> ResultRow {
    review(
        dir,
        PROJECT,
        "human:operator",
        &[
            "assign",
            TASK_PASS,
            "--reviewer",
            REVIEWER_A,
            "--part",
            "p1",
            "--area",
            "docs",
        ],
    )
}
#[test]
fn send5() {
    parallel(
        2,
        seeded,
        |r| (r.path(), PROJECT),
        |r| assign(r.path()),
        |r, v| {
            assert_eq!(v["reason"], "review_part_assigned");
            assert_eq!(
                runs_for_task_reviewer(&project_store(r.path()), TASK_PASS, REVIEWER_A),
                1
            );
        },
        restore,
    );
}
#[test]
fn assign_when_closed() {
    let r = seeded();
    let store = project_store(r.path());
    store
        .update("tasks", TASK_PASS, None, &mut |t| {
            t.fields.insert("state".into(), text("DONE"));
            t.fields.insert("integratedBatch".into(), text("published"));
            Ok(None)
        })
        .unwrap();
    let err = refused(&database(r.path(), PROJECT), || assign(r.path()));
    assert!(err.contains("review_task_not_reported"), "{err}");
    recover(r.path(), PROJECT);
}

#[test]
fn rev2() {
    let r = seeded();
    let dir = r.path();
    let wt = dir.join("worker");
    let head = || {
        String::from_utf8(
            Command::new("git")
                .current_dir(&wt)
                .args(["rev-parse", "HEAD"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .to_owned()
    };
    let base = head();
    for file in ["docs/a.txt", "lib/b.txt"] {
        std::fs::write(wt.join(file), "edited").unwrap();
    }
    git_commit(&wt, "captured");
    let store = project_store(dir);
    store
        .update("tasks", TASK_PASS, None, &mut |t| {
            t.fields.insert("assignedBase".into(), text(&base));
            t.fields.insert("tip".into(), text(&head()));
            Ok(None)
        })
        .unwrap();
    let set = services(dir, PROJECT);
    let handles = set.handles();
    let captured = assignments(handles.review_partition_scope(TASK_PASS, 4).unwrap());
    std::fs::write(wt.join("lib/b.txt"), "second").unwrap();
    git_commit(&wt, "successor");
    store
        .update("tasks", TASK_PASS, None, &mut |t| {
            t.fields.insert(
                "reportRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(2)),
            );
            t.fields.insert("tip".into(), text(&head()));
            Ok(None)
        })
        .unwrap();
    let error = refused(&database(dir, PROJECT), || {
        handles
            .assign_partitioned_review(TASK_PASS, "human:operator", &captured)
            .map(|_| Value::Null)
            .map_err(|e| format!("{e:?}"))
    });
    assert!(error.contains("review_parts_revision_changed"), "{error}");
    assign(dir).unwrap();
    recover(dir, PROJECT);
}
pub(crate) fn tasks(
    set: &wefton_cli::compose::ServiceSet,
    project: &str,
) -> wefton_messages::task_lifecycle::TaskLifecycle {
    wefton_messages::task_lifecycle::task_lifecycle(
        wefton::close_sequence::project_state(
            set.state_inputs().unwrap().state.clone(),
            project.into(),
        ),
        set.handles(),
        set.handles(),
        set.execution_inputs().unwrap().clock.clone(),
    )
}
fn runner(dir: &Path) {
    let args = [
        "runner",
        "run",
        "--once",
        "--project",
        PROJECT,
        "--actor",
        "human:operator",
    ]
    .map(str::to_owned);
    let context = context(dir, PROJECT, "human:operator");
    let mut out = vec![];
    let code = wefton::runner_command::runner(&args, &context, &mut out).unwrap();
    assert_eq!(code, ExitCode::Success, "{}", String::from_utf8_lossy(&out));
}
#[test]
fn wake5() {
    for stale in [false, true] {
        let r = seeded();
        let dir = r.path();
        let store = project_store(dir);
        let assigned = assign(dir).unwrap();
        let request = assigned["review_request"]["message_id"].as_str().unwrap();
        let run = || {
            store
                .list("runs", &|row| {
                    row.fields.get("requestMessageId") == Some(&text(request))
                })
                .unwrap()
        };
        let mut before = run();
        assert_eq!(before.len(), 1);
        let saved = before.pop().unwrap();
        let duplicate = wefton_state_ports::store::InsertRecord {
            id: "duplicate".into(),
            fields: saved.fields.clone(),
        };
        assert!(store.insert("runs", &duplicate).is_err());
        if stale {
            store
                .update("tasks", TASK_PASS, None, &mut |t| {
                    t.fields.insert(
                        "reportRevision".into(),
                        JsonValue::Number(JsonNumber::Unsigned(2)),
                    );
                    Ok(None)
                })
                .unwrap();
        }
        runner(dir);
        let rows = run();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, saved.id);
        if stale {
            // Recovery may settle the run whose turn died; it is not re-bound.
            for key in ["runId", "requestId", "requestMessageId", "agentId"] {
                assert_eq!(rows[0].fields.get(key), saved.fields.get(key), "{key}");
            }
        }
        recover(dir, PROJECT);
    }
}
fn auto_seed() -> Root {
    let (r, wt) = super::dispatch::pending_partition(None);
    git(&wt, &["branch", "-f", "main"]);
    services(r.path(), PROJECT);
    r
}
fn partition(dir: &Path) -> ResultRow {
    let set = services(dir, PROJECT);
    let handles = set.handles();
    let parts = assignments(handles.review_partition_scope(TASK_PASS, 4).unwrap());
    handles
        .assign_partitioned_review(
            TASK_PASS,
            "agent:agent_0000000000000000000000000000bb09",
            &parts,
        )
        .map(|_| Value::Null)
        .map_err(|e| format!("{e:?}"))
}
#[test]
fn auto5() {
    let r = auto_seed();
    let dir = r.path();
    let store = project_store(dir);
    // Corrupt first intent must not starve the live one.
    put(
        &store,
        "review-part-dispatch-pending",
        "a-broken",
        [("taskId", text("bad"))],
    );
    let db = database(dir, PROJECT);
    db.execute_batch("CREATE TRIGGER offline BEFORE INSERT ON records WHEN NEW.collection='messages' AND json_extract(NEW.body,'$.body.kind')='review_request' BEGIN SELECT RAISE(ABORT,'offline'); END;").unwrap();
    runner(dir);
    assert!(store.list("review-outbox", &|_| true).unwrap().is_empty());
    assert!(
        !store
            .get("tasks", TASK_PASS)
            .unwrap()
            .unwrap()
            .fields
            .contains_key("reviewParts")
    );
    db.execute_batch("DROP TRIGGER offline").unwrap();
    runner(dir);
    assert_eq!(store.list("review-outbox", &|_| true).unwrap().len(), 2);
    assert!(
        store
            .get("review-part-dispatch-pending", TASK_PASS)
            .unwrap()
            .is_some()
    );
    recover(dir, PROJECT);
}
fn submit(dir: &Path, part: &str) -> ResultRow {
    let task = project_store(dir).get("tasks", TASK_PASS).unwrap().unwrap();
    let JsonValue::Object(parts) = &task.fields["reviewParts"] else {
        panic!()
    };
    let JsonValue::Object(row) = &parts[part] else {
        panic!()
    };
    let JsonValue::String(request) = &row["request"] else {
        panic!()
    };
    let JsonValue::String(reviewer) = &row["reviewer"] else {
        panic!()
    };
    review(
        dir,
        PROJECT,
        &format!("agent:{reviewer}"),
        &[
            "record",
            TASK_PASS,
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
#[test]
fn settlement_coverage() {
    for duplicate in [false, true] {
        let root = auto_seed();
        let dir = root.path();
        partition(dir).unwrap();
        let store = project_store(dir);
        submit(dir, "p1").unwrap();
        store
            .update("tasks", TASK_PASS, None, &mut |task| {
                let Some(JsonValue::Object(parts)) = task.fields.get_mut("reviewParts") else {
                    panic!()
                };
                let JsonValue::Object(second) = &parts["p2"] else {
                    panic!()
                };
                let files = second["files"].clone();
                let Some(JsonValue::Object(first)) = parts.get_mut("p1") else {
                    panic!()
                };
                if duplicate {
                    first.insert("files".into(), files);
                } else {
                    first.remove("files");
                }
                Ok(None)
            })
            .unwrap();
        let err = refused(&database(dir, PROJECT), || submit(dir, "p2"));
        assert!(err.contains("review_scope_incomplete"), "{err}");
        recover(dir, PROJECT);
    }
}
#[test]
fn misbound_reservation() {
    use wefton_usage::budget::{
        BudgetLimits, BudgetOnExceed, TurnReservationRequest, budget_ledger, refund_start_failure,
        reserve_turn,
    };
    for refund in [false, true] {
        let r = seeded();
        let dir = r.path();
        let set = services(dir, PROJECT);
        let ledger = budget_ledger(
            set.state_inputs().unwrap().state.clone(),
            set.handles(),
            set.handles(),
        );
        let limits = BudgetLimits {
            runtimes: Default::default(),
            default: None,
            on_exceed: BudgetOnExceed::Hold,
        };
        let request = TurnReservationRequest {
            project_id: PROJECT.into(),
            runtime_plugin_id: "openai.codex".into(),
            agent_id: AUTHOR.into(),
            message_id: "first".into(),
            attempt: 1,
            now: std::time::SystemTime::now(),
        };
        let id = reserve_turn(&ledger, &request, &limits)
            .unwrap()
            .reservation_id
            .unwrap();
        if refund {
            refund_start_failure(&ledger, &request, &id).unwrap();
        }
        let store = project_store(dir);
        let row = store
            .list("budget_reservations", &|row| {
                row.fields.get("kind") == Some(&text(if refund { "refund" } else { "reservation" }))
            })
            .unwrap()
            .pop()
            .unwrap();
        store
            .update("budget_reservations", &row.id, None, &mut |row| {
                row.fields.insert("projectId".into(), text("other"));
                Ok(None)
            })
            .unwrap();
        let err = refused(&database(dir, PROJECT), || {
            reserve_turn(
                &ledger,
                &TurnReservationRequest {
                    message_id: "new".into(),
                    ..request
                },
                &limits,
            )
            .map(|_| Value::Null)
            .map_err(|e| format!("{e:?}"))
        });
        assert!(err.contains("IntegrityFailure"), "{err}");
        recover(dir, PROJECT);
    }
}

#[path = "wf_review_intent_invariants.rs"]
mod intents;
