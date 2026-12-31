use super::*;
use RunOutcome::*;
use wefton::n01_commands::{RUN_OUTCOMES, RunOutcome};

fn prepare(outcome: RunOutcome) -> (Fixture, Value, &'static str) {
    let f = match outcome {
        Failed => fixture("exit 1\n"),
        NoChecks => Fixture::new(json!({})),
        _ => fixture("exit 0\n"),
    };
    let reason = match outcome {
        Conflict | Review | SnapshotChanged | StackFailed | InvalidList => {
            if outcome == InvalidList {
                store(&f.data)
                    .update("projects", PROJECT, None, &mut |p| {
                        let Some(JsonValue::Object(policy)) = p.fields.get_mut("policy") else {
                            panic!()
                        };
                        policy.extend(fields(json!({"integration":{"listFiles":["base.txt"]}})));
                        Ok(None)
                    })
                    .unwrap();
            }
            let path = if outcome == StackFailed {
                "both-added"
            } else {
                "base.txt"
            };
            for (task, agent, leaf) in [(TASK_CLEAN, A, "one"), (TASK_CONFLICT, B, "two")] {
                f.make_passed_task(task, agent, leaf, &[(path, format!("{leaf}\n"))]);
                configure_worker(&f, agent);
            }
            let p = op(&f, plan_request(&f)).unwrap();
            match outcome {
                StackFailed => return (f, p, "integrate_conflict_unsupported"),
                InvalidList => return (f, p, "declared_list_invalid"),
                Conflict => return (f, p, "awaiting_resolution"),
                _ => {}
            }
            let conflict = body(gate(&f, &p, "conflict"));
            assert_eq!(conflict["reason"], "awaiting_resolution");
            let resolved=op(&f,json!({"op":"resolve","key":"resolve","v":1,"version":conflict["version"],"batch":p["batch"],"conflict":conflict["conflicts"][0]["id"],"content":"joined\n"})).unwrap();
            if outcome == Review {
                return (f, resolved, "resolution_review_required");
            }
            let review = body(gate(&f, &resolved, "review"));
            setup_review(&f);
            let task = review["resolutionTask"].as_str().unwrap();
            let id = assign(&f, task, REVIEWER, &[]);
            record(&f, task, REVIEWER, &id).unwrap();
            // Change an input at publication of the gating checkpoint, after
            // the pre-gate comparisons, without a wall-clock race.
            database(&f.data,PROJECT).execute_batch(&format!(
                "CREATE TRIGGER change_input AFTER UPDATE ON records
                WHEN NEW.collection='integration-batches' AND json_extract(NEW.body,'$.state')='gating'
                BEGIN UPDATE records SET version=version+1, body=json_set(body,'$.reportRevision',99)
                WHERE collection='tasks' AND id='{TASK_CLEAN}'; END;"
            )).unwrap();
            return (f, review, "batch_snapshot_changed");
        }
        Stale => "batch_version_mismatch",
        NotRunnable => "batch_not_runnable",
        NoChecks => "batch_no_checks",
        Failed => "batch_gate_failed",
        Ready => "batch_ready",
    };
    f.make_passed_task(TASK_CLEAN, A, "one", &[("ok", "ok".into())]);
    // One task replayed cleanly needs no check; two together do.
    if outcome == NoChecks {
        f.make_passed_task(TASK_CONFLICT, B, "two", &[("second", "second".into())]);
    }
    let mut p = op(&f, plan_request(&f)).unwrap();
    if outcome == Stale {
        p["version"] = json!(99);
    }
    if outcome == NotRunnable {
        p = gate(&f, &p, "ready").unwrap();
    }
    (f, p, reason)
}

fn body(result: ResultRow) -> Value {
    result.unwrap_or_else(|s| serde_json::from_str(&s).unwrap_or_else(|_| panic!("{s}")))
}

#[test]
fn real_iso_run_outcomes_are_atomic_and_replay_in_process() {
    for &outcome in RUN_OUTCOMES {
        let (f, p, reason) = prepare(outcome);
        let db = database(&f.data, PROJECT);
        let before = snapshot(&db);
        // Save the exact last *durable* pre-result image. Either stage can
        // precede an outcome. Neither is itself a completed run.
        db.execute_batch("
            CREATE TABLE last_stage AS SELECT version,body FROM records WHERE collection='integration-batches';
            CREATE TRIGGER checkpoint AFTER UPDATE ON records
            WHEN NEW.collection='integration-batches' AND json_extract(NEW.body,'$.state') IN ('stacked','gating')
            BEGIN UPDATE last_stage SET version=NEW.version,body=NEW.body; END;
            CREATE TRIGGER fail_idem_update BEFORE UPDATE ON records
            WHEN OLD.collection='integration-idempotency' BEGIN SELECT RAISE(ABORT,'fail_idem_update'); END;
            CREATE TRIGGER fail_idem_insert BEFORE INSERT ON records
            WHEN NEW.collection='integration-idempotency' AND json_extract(NEW.body,'$.response') IS NOT NULL
            BEGIN SELECT RAISE(ABORT,'fail_idem_insert'); END;
        ").unwrap();
        let invoke = || gate(&f, &p, "fault");
        let fault = invoke().unwrap_err();
        db.execute_batch("DROP TRIGGER fail_idem_insert; DROP TRIGGER fail_idem_update; DROP TRIGGER checkpoint;").unwrap();
        let unchanged:bool=db.query_row("SELECT count(*)=1 FROM records r JOIN last_stage s USING(version,body) WHERE r.collection='integration-batches'",[],|r|r.get(0)).unwrap();
        assert!(unchanged, "{outcome:?}: partial batch committed");
        let readonly = matches!(outcome, Stale | NotRunnable);
        if readonly {
            assert!(fault.contains(reason), "{outcome:?} {fault}");
        } else {
            assert!(fault.contains("sqlite_error"), "{outcome:?} {fault}");
        }
        if matches!(
            outcome,
            Stale | NotRunnable | Conflict | StackFailed | InvalidList
        ) {
            assert_eq!(before, snapshot(&db), "{outcome:?}");
        }
        let tasks = || {
            f.project
                .list("tasks", &|r| r.fields.contains_key("resolutionBatch"))
                .unwrap()
        };
        if outcome == Review {
            assert!(tasks().is_empty());
        }
        if outcome == SnapshotChanged {
            assert_eq!(
                tasks()[0].fields["state"],
                JsonValue::String("REPORTED".into())
            );
        }
        let first = invoke();
        assert_eq!(first.is_ok(), outcome == Ready, "{outcome:?} {first:?}");
        let v = body(first.clone());
        assert_eq!(v["reason"], reason, "{outcome:?} {v}");
        let committed = snapshot(&db);
        assert_eq!(first, invoke(), "{outcome:?}");
        assert_eq!(committed, snapshot(&db));
        if !readonly {
            let token = f
                .project
                .get("integration-idempotency", "fault")
                .unwrap()
                .unwrap();
            assert_eq!(token.fields["success"], JsonValue::Bool(outcome == Ready));
            let JsonValue::String(saved) = &token.fields["response"] else {
                panic!()
            };
            assert_eq!(serde_json::from_str::<Value>(saved).unwrap(), v);
        }
        match outcome {
            Conflict => assert!(v["conflicts"][0]["id"].is_string()),
            Review => {
                assert_eq!(tasks().len(), 1);
                assert_eq!(v["resolutionTask"], tasks()[0].id);
                assert!(v["tip"].is_string());
            }
            SnapshotChanged => {
                assert_eq!(
                    tasks()[0].fields["state"],
                    JsonValue::String("CANCELLED".into())
                );
                let status = op(&f, json!({"v":1,"op":"status","batch":p["batch"]})).unwrap();
                assert_eq!(status["state"], "superseded");
                assert_eq!(status["reason"], reason);
                assert_eq!(status["next"], "plan");
            }
            InvalidList => assert!(v["listEvidence"].is_object()),
            Ready | Failed => assert!(v["checks"][0]["evidence"].is_array()),
            StackFailed | NoChecks | Stale | NotRunnable => {}
        }
    }
}

#[test]
fn superseded_stack_preserves_foreign_ref_and_replays() {
    let f = basic();
    let p = op(&f, plan_request(&f)).unwrap();
    let reference = format!("refs/heads/integration/{}", p["batch"].as_str().unwrap());
    f.git_repo(&["update-ref", &reference, &f.base]);
    let run = || gate(&f, &p, "race");
    let first = run();
    assert!(first.is_err());
    assert_eq!(first, run());
    let result = body(first);
    assert_eq!(result["state"], "superseded");
    assert_eq!(result["reason"], "batch_snapshot_changed");
    assert_eq!(result["next"], "plan");
    assert_eq!(f.git_repo(&["rev-parse", &reference]), f.base);
}

fn no_busy(outcome: RunOutcome, result: &ResultRow) {
    let text = match result {
        Ok(v) => v.to_string(),
        Err(s) => s.clone(),
    };
    assert!(
        !text.contains("integrate_request_busy"),
        "{outcome:?} {text}"
    );
}

/// Seed the key's idempotency row as a lease held by a process that has
/// since died: no response, and a pid/start no live process can match.
/// Seeding directly (instead of running-then-stripping) executes for every
/// outcome, including the read-only refusals that never write a row.
fn dead_lease(f: &Fixture, p: &Value, key: &str) {
    let raw = wefton_storage::st_state_files::parse_json_text(
        &json!({"batch":p["batch"],"key":key,"op":"run","v":1,"version":p["version"]}).to_string(),
    )
    .unwrap();
    let hash = wefton_foundation::sha256_hex(
        wefton_storage::st_audit_log::canonical_json(&raw).as_bytes(),
    );
    // A partial run may already have checkpointed a response-less row for the
    // key: strip it to dead in place, otherwise seed it.
    if f.project
        .get("integration-idempotency", key)
        .unwrap()
        .is_some()
    {
        f.project
            .update("integration-idempotency", key, None, &mut |r| {
                r.fields.remove("response");
                r.fields.remove("success");
                r.fields.insert(
                    "pid".into(),
                    JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                        999999999,
                    )),
                );
                r.fields
                    .insert("start".into(), JsonValue::String("dead-process".into()));
                Ok(None)
            })
            .unwrap();
    } else {
        f.project
            .insert(
                "integration-idempotency",
                &wefton_state_ports::store::InsertRecord {
                    id: key.into(),
                    fields: std::collections::BTreeMap::from([
                        ("projectId".into(), JsonValue::String(PROJECT.into())),
                        ("actor".into(), JsonValue::String("human:operator".into())),
                        ("payloadHash".into(), JsonValue::String(hash)),
                        (
                            "pid".into(),
                            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                                999999999,
                            )),
                        ),
                        ("start".into(), JsonValue::String("dead-process".into())),
                    ]),
                },
            )
            .unwrap();
    }
}

/// The response sealed for the key. Panics when the key carries no response:
/// a replay that seals nothing is the bug (the next replay would meet a live
/// lease, and a second process would meet integrate_request_busy).
fn stored_response(f: &Fixture, key: &str) -> Value {
    let row = f
        .project
        .get("integration-idempotency", key)
        .unwrap()
        .unwrap_or_else(|| panic!("key {key} has no idempotency row"));
    let JsonValue::String(saved) = &row.fields["response"] else {
        panic!("key {key} carries no sealed response");
    };
    serde_json::from_str(saved).unwrap()
}

/// Replay one `run` request in a real second subprocess: a different pid, so
/// the same-process lease shortcut cannot mask a missing seal.
fn subprocess_gate(f: &Fixture, p: &Value, key: &str) -> ResultRow {
    use std::io::Write;
    use std::process::Stdio;
    let request = json!({"v":1,"op":"run","batch":p["batch"],"version":p["version"],"key":key});
    let mut child = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args([
            "review",
            "integrate",
            "--json",
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--data-dir",
        ])
        .arg(&f.data)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_remove("META_API_KEY")
        .env_remove("WEFTON_ACTOR")
        .env_remove("WEFTON_AGENT")
        .env_remove("WEFTON_AGENT_ID")
        .env_remove("WEFTON_PRINCIPAL")
        .env_remove("WEFTON_PROJECT")
        .env_remove("WEFTON_PROJECT_ID")
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(request.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    if out.status.success() {
        Ok(serde_json::from_str(&stdout).unwrap_or_else(|_| panic!("{stdout}{stderr}")))
    } else {
        Err(format!("{stdout}{stderr}"))
    }
}

#[test]
fn real_iso_run_outcome_key_histories_never_busy() {
    // B3 enumeration: every RunOutcome x key history {fresh, leased to a dead
    // process, interrupted then overtaken by a newer key that finishes the
    // operation} x two in-process replays plus one real second-subprocess
    // replay: never integrate_request_busy, the replays are identical, the
    // key carries a sealed response, and the subprocess replays it too.
    for &outcome in RUN_OUTCOMES {
        // Fresh fixture per history: reusing a driven fixture leaves the
        // batch a version ahead, so a dead-lease setup would run zero times
        // and Stale would short-circuit the later histories.
        for (n, key) in ["hist-fresh", "hist-dead", "hist-old"]
            .into_iter()
            .enumerate()
        {
            let (f, p, _reason) = prepare(outcome);
            if n > 0 {
                // The key is leased to a process that has since died. A newer
                // key finishes the same operation first in the overtaken
                // history, so the old key replays from behind.
                dead_lease(&f, &p, key);
                if n == 2 {
                    let done = gate(&f, &p, "hist-new");
                    no_busy(outcome, &done);
                }
            }
            let r1 = gate(&f, &p, key);
            no_busy(outcome, &r1);
            let r2 = gate(&f, &p, key);
            no_busy(outcome, &r2);
            assert_eq!(
                r1, r2,
                "{outcome:?} {key} replay diverged: {r1:?} vs {r2:?}"
            );
            // Read-only refusals seal nothing by design (no lease is ever
            // taken, so there is nothing a replay could wedge on); every
            // other outcome must carry its sealed response.
            let row = f.project.get("integration-idempotency", key).unwrap();
            if matches!(outcome, Stale | NotRunnable) && row.is_none() {
                let sub = subprocess_gate(&f, &p, key);
                no_busy(outcome, &sub);
                assert_eq!(sub, r2, "{outcome:?} {key} subprocess diverged");
                continue;
            }
            assert_eq!(
                stored_response(&f, key),
                body(r1.clone()),
                "{outcome:?} {key} carries no sealed response"
            );
            let sub = subprocess_gate(&f, &p, key);
            no_busy(outcome, &sub);
            assert_eq!(
                sub, r2,
                "{outcome:?} {key} subprocess replay diverged: {sub:?} vs {r2:?}"
            );
        }
        // Ready keeps its dedicated overtake drill on a fresh fixture: the old
        // key pauses in gating, a newer key finishes the batch to ready, and
        // the old key's post-gate version race must seal version-mismatch
        // (never retire the ready batch's resolution task), with a response
        // the subprocess replays too.
        if outcome == Ready {
            let (f, p, _) = prepare(outcome);
            let db = database(&f.data, PROJECT);
            db.execute_batch(
                "CREATE TRIGGER fail_after_gating BEFORE UPDATE ON records WHEN OLD.collection='integration-idempotency' BEGIN SELECT RAISE(ABORT,'fail_after_gating'); END;",
            )
            .unwrap();
            let old = gate(&f, &p, "hist-old").unwrap_err();
            assert!(old.contains("sqlite_error"), "{outcome:?} {old}");
            db.execute_batch("DROP TRIGGER fail_after_gating").unwrap();
            no_busy(outcome, &Err(old));
            let b = f
                .project
                .get("integration-batches", p["batch"].as_str().unwrap())
                .unwrap()
                .unwrap();
            assert_eq!(b.fields["state"], JsonValue::String("gating".into()));
            drop(b);
            dead_lease(&f, &p, "hist-old");
            let st = op(&f, json!({"v":1,"op":"status","batch":p["batch"]})).unwrap();
            let done = gate(&f, &st, "hist-new");
            assert_eq!(body(done.clone())["reason"], "batch_ready");
            let o1 = gate(&f, &p, "hist-old");
            no_busy(outcome, &o1);
            assert_eq!(
                body(o1.clone())["reason"],
                "batch_version_mismatch",
                "{outcome:?} overtake must not retire the ready batch: {o1:?}"
            );
            let o2 = gate(&f, &p, "hist-old");
            no_busy(outcome, &o2);
            assert_eq!(
                o1, o2,
                "{outcome:?} overtaken-key replay diverged: {o1:?} vs {o2:?}"
            );
            assert_eq!(
                stored_response(&f, "hist-old"),
                body(o1.clone()),
                "{outcome:?} overtake carries no sealed response"
            );
            let sub = subprocess_gate(&f, &p, "hist-old");
            no_busy(outcome, &sub);
            assert_eq!(
                sub, o2,
                "{outcome:?} overtake subprocess diverged: {sub:?} vs {o2:?}"
            );
        }
    }
}
