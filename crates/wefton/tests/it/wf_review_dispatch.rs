use super::*;

#[cfg(feature = "test-runtime")]
#[test]
fn review_part_fault_after_assign_recovers_with_one_run() {
    let root = temp_root();
    let dir = root.path();
    seed_two_area_project(dir);
    let store = project_store(dir);

    let first = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    assert_eq!(first["reason"], "review_part_assigned");
    assert_eq!(store.list("runs", &|_| true).unwrap().len(), 1);

    let output = run_with_env(
        dir,
        &[
            "review",
            "assign",
            TASK_PASS,
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--reviewer",
            REVIEWER_B,
            "--part",
            "p2",
            "--area",
            "lib",
        ],
        &[("WEFTON_TEST_REVIEW_PART_FAIL", "after_assign")],
    );
    assert!(!output.status.success(), "faulted assign must fail");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("review_part_fault_injected"),
        "fault reason: {stderr}"
    );
    assert!(
        stderr.contains("injected") && stderr.contains("測試注入"),
        "fault is bilingual: {stderr}"
    );
    assert_eq!(part_state(&store, TASK_PASS, "p2"), None);
    assert_eq!(
        part_state(&store, TASK_PASS, "p1").as_deref(),
        Some("queued")
    );
    assert_eq!(store.list("runs", &|_| true).unwrap().len(), 1);
    assert_eq!(
        store.get("tasks", TASK_PASS).unwrap().unwrap().fields["reviewerAgentId"],
        text(REVIEWER_A)
    );
    let recovered = assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
    let p2_request = recovered["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        part_state(&store, TASK_PASS, "p2").as_deref(),
        Some("queued")
    );
    let run = store
        .get("runs", &format!("reviewpart-{TASK_PASS}-p2-r1"))
        .unwrap()
        .unwrap();
    assert_eq!(run.fields["requestMessageId"], text(&p2_request));
    assert_eq!(runs_for_task_reviewer(&store, TASK_PASS, REVIEWER_B), 1);
    let first_request = first["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let pending = record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_A,
        "PASS",
        &first_request,
        "docs ok",
    );
    assert_eq!(pending["reason"], "review_parts_pending");
    record_part_ok(dir, TASK_PASS, REVIEWER_B, "PASS", &p2_request, "lib ok");
    let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
    assert!(task.fields.contains_key("reviews"), "recovered set settles");
}

#[cfg(feature = "test-runtime")]
#[test]
fn review_part_fault_after_queue_recovers_without_second_run() {
    // A fault after queueing, before the state move, leaves
    // the part `reserved` with its run queued; the next part command for the
    // same task recovers it in the background with no second run.
    let root = temp_root();
    let dir = root.path();
    seed_two_area_project(dir);
    let store = project_store(dir);

    let first = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    assert_eq!(first["reason"], "review_part_assigned");
    let output = run_with_env(
        dir,
        &[
            "review",
            "assign",
            TASK_PASS,
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--reviewer",
            REVIEWER_B,
            "--part",
            "p2",
            "--area",
            "lib",
        ],
        &[("WEFTON_TEST_REVIEW_PART_FAIL", "after_queue")],
    );
    assert!(!output.status.success(), "faulted assign must fail");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("review_part_fault_injected"),
        "fault reason: {stderr}"
    );
    assert_eq!(part_state(&store, TASK_PASS, "p2"), None);
    assert_eq!(runs_for_task_reviewer(&store, TASK_PASS, REVIEWER_B), 0);
    assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
    let p2_row_id = format!("reviewpart-{TASK_PASS}-p2-r1");
    let queued = store
        .get("runs", &p2_row_id)
        .unwrap()
        .expect("run queued before the fault");
    let queued_run_id = match queued.fields.get("runId") {
        Some(JsonValue::String(run_id)) => run_id.clone(),
        other => panic!("queued run has a run id: {other:?}"),
    };
    let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
    let p2_request = match task.fields.get("reviewRequestMessageId") {
        Some(JsonValue::String(request)) => request.clone(),
        other => panic!("p2 request persisted: {other:?}"),
    };
    assert_eq!(store.list("runs", &|_| true).unwrap().len(), 2);

    // The next assignment keeps p2 and its run unchanged.
    // PARTSFIT binds one open part per reviewer: the stuck recovery is
    // retried by the next assignment, here a third reviewer.
    let third = assign_part(dir, TASK_PASS, REVIEWER_C, "p3", "ops");
    assert_eq!(third["reason"], "review_part_assigned");
    assert_eq!(
        part_state(&store, TASK_PASS, "p2").as_deref(),
        Some("queued"),
        "background recovery completes the reserved part"
    );
    assert_eq!(
        part_state(&store, TASK_PASS, "p3").as_deref(),
        Some("queued")
    );
    assert_eq!(
        runs_for_task_reviewer(&store, TASK_PASS, REVIEWER_B),
        1,
        "recovery queues no second run for p2"
    );
    let queued_after = store.get("runs", &p2_row_id).unwrap().unwrap();
    assert_eq!(
        queued_after.fields.get("runId"),
        Some(&text(&queued_run_id)),
        "the same queued run is reused"
    );
    assert_eq!(store.list("runs", &|_| true).unwrap().len(), 3);

    let first_request = first["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let third_request = third["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let pending = record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_A,
        "PASS",
        &first_request,
        "docs ok",
    );
    assert_eq!(pending["reason"], "review_parts_pending");
    let pending = record_part_ok(dir, TASK_PASS, REVIEWER_B, "PASS", &p2_request, "lib ok");
    assert_eq!(pending["reason"], "review_parts_pending");
    record_part_ok(dir, TASK_PASS, REVIEWER_C, "PASS", &third_request, "ops ok");
    let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
    assert!(task.fields.contains_key("reviews"), "recovered set settles");
}

#[cfg(feature = "test-runtime")]
#[test]
fn review_part_uncreatable_reviewer_preserves_reservation() {
    // An unavailable reviewer holds the reservation for the leader.
    let root = temp_root();
    let dir = root.path();
    seed_two_area_project(dir);
    let store = project_store(dir);

    let first = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    assert_eq!(first["reason"], "review_part_assigned");
    // Simulate a pre-upgrade reservation with a missing delivery.
    assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
    store
        .update("tasks", TASK_PASS, None, &mut |row| {
            let Some(JsonValue::Object(parts)) = row.fields.get_mut("reviewParts") else {
                panic!()
            };
            let Some(JsonValue::Object(entry)) = parts.get_mut("p2") else {
                panic!()
            };
            entry.insert("state".into(), text("reserved"));
            Ok(None)
        })
        .unwrap();
    let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
    let p2_request = match task.fields.get("reviewRequestMessageId") {
        Some(JsonValue::String(request)) => request.clone(),
        other => panic!("p2 request persisted: {other:?}"),
    };
    // The reviewer leaves and the faulted request is withdrawn, so the
    // reservation can no longer be re-driven.
    assert!(
        store.delete("messages", &p2_request, None).unwrap().value,
        "faulted request withdrawn"
    );
    store
        .update("agents", REVIEWER_B, None, &mut |row| {
            row.fields.insert("status".into(), text("RETIRED"));
            Ok(None)
        })
        .unwrap();

    let request = first["review_request"]["message_id"].as_str().unwrap();
    let failed = record_part(dir, TASK_PASS, REVIEWER_A, "PASS", request, "docs ok");
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("review_parts_incomplete"));
    assert_eq!(
        part_state(&store, TASK_PASS, "p2").as_deref(),
        Some("reserved")
    );
    let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
    assert!(!task.fields.contains_key("reviews"));
}

#[test]
fn runner_recovers_partition_dispatch_and_queues_each_review() {
    run_partition_recovery(None);
}

#[cfg(feature = "test-runtime")]
#[test]
fn runner_recovers_interrupted_auto_partition_without_duplicate_runs() {
    run_partition_recovery(Some("after_queue"));
}

#[cfg(feature = "test-runtime")]
#[test]
fn runner_recovers_auto_partition_request_before_queue() {
    run_partition_recovery(Some("before_queue"));
}

#[cfg(feature = "test-runtime")]
#[test]
fn runner_recovers_auto_partition_binding_before_send() {
    run_partition_recovery(Some("before_send"));
}

#[cfg(feature = "test-runtime")]
#[test]
fn partition_notice_is_bound_before_queue_and_survives_retry() {
    run_partition_recovery(Some("notice_checkpoint"));
}

#[test]
#[cfg(target_os = "linux")]
fn automatic_partition_detects_scope_drift() {
    run_partition_recovery(Some("scope_drift"))
}
pub(super) fn pending_partition(fault: Option<&str>) -> (Root, PathBuf) {
    let root = temp_root();
    let dir = root.path();
    let worktree = seed_two_area_project(dir);
    let oid = || {
        let output = Command::new("git")
            .current_dir(&worktree)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    let base = oid();
    std::fs::write(worktree.join("docs/a.txt"), "updated docs\n").unwrap();
    std::fs::write(worktree.join("lib/b.txt"), "updated lib\n").unwrap();
    git_commit(&worktree, "two area review");
    let tip = oid();
    let store = project_store(dir);
    if fault == Some("notice_checkpoint") {
        put(
            &store,
            "leases",
            PROJECT,
            [
                ("leaderId", text(LEADER)),
                ("epoch", JsonValue::Number(JsonNumber::Unsigned(1))),
                ("expiresAt", text("2099-01-01T00:00:00.000Z")),
            ],
        );
    }
    const DISPATCHER: &str = "agent_0000000000000000000000000000bb09";
    let template = store.get("agents", LEADER).unwrap().unwrap();
    let mut dispatcher = template.fields.clone();
    dispatcher.insert("role".into(), text("dispatcher"));
    store
        .insert(
            "agents",
            &wefton_state_ports::store::InsertRecord {
                id: DISPATCHER.into(),
                fields: dispatcher,
            },
        )
        .unwrap();
    store
        .update("agents", REVIEWER_A, None, &mut |agent| {
            agent.fields.insert("vendor".into(), text("anthropic"));
            agent.fields.insert("modelId".into(), text("claude-opus-4"));
            Ok(None)
        })
        .unwrap();
    store
        .update("tasks", TASK_PASS, None, &mut |task| {
            task.fields.extend([
                ("assignedBase".into(), text(&base)),
                (
                    "tip".into(),
                    if fault == Some("scope_drift") {
                        JsonValue::Null
                    } else {
                        text(&tip)
                    },
                ),
                ("creator".into(), text(LEADER)),
                ("dispatchedBy".into(), text(DISPATCHER)),
                ("tier".into(), text("T2")),
                (
                    "reviewPlan".into(),
                    JsonValue::Object(BTreeMap::from([
                        ("review".into(), text("full")),
                        ("reviewer".into(), text("any")),
                    ])),
                ),
            ]);
            Ok(None)
        })
        .unwrap();
    put(
        &store,
        "review-part-dispatch-pending",
        TASK_PASS,
        [
            ("projectId", text(PROJECT)),
            ("taskId", text(TASK_PASS)),
            ("reportRevision", JsonValue::Number(JsonNumber::Unsigned(1))),
            ("assignee", text(AUTHOR)),
        ],
    );
    (root, worktree)
}
fn run_partition_recovery(fault: Option<&str>) {
    #[cfg(target_os = "linux")]
    const DISPATCHER: &str = "agent_0000000000000000000000000000bb09";
    let (root, worktree) = pending_partition(fault);
    #[cfg(not(target_os = "linux"))]
    let _ = worktree;
    let dir = root.path();
    if windows_runner_turns_unavailable(dir, PROJECT) {
        return;
    }
    let store = project_store(dir);
    let runner_args = [
        "runner",
        "run",
        "--once",
        "--project",
        PROJECT,
        "--actor",
        "human:operator",
    ];
    #[cfg(target_os = "linux")]
    if fault == Some("scope_drift") {
        use wefton_feature_ports::review::ReviewService;
        let set = super::invariants::services(dir, PROJECT);
        let handles = set.handles();
        let captured = handles.review_partition_scope(TASK_PASS, 4).unwrap();
        let assignments = super::invariants::assignments(captured);
        std::fs::create_dir_all(worktree.join("ops")).unwrap();
        std::fs::write(worktree.join("ops/extra.txt"), "new scope").unwrap();
        git_commit(&worktree, "new report");
        let err = handles
            .assign_partitioned_review(TASK_PASS, &format!("agent:{DISPATCHER}"), &assignments)
            .unwrap_err();
        assert_eq!(
            err.details.get("reason"),
            Some(&text("review_parts_superseded"))
        );
        let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
        assert_eq!(
            task.fields.get("reviewPartsSuperseded"),
            task.fields.get("reportRevision")
        );
        assert!(!task.fields.contains_key("reviews"));
        return;
    }
    if let Some(point) = fault.filter(|point| *point != "notice_checkpoint") {
        #[cfg(feature = "test-runtime")]
        {
            let interrupted =
                run_with_env(dir, &runner_args, &[("WEFTON_TEST_AUTO_PART_FAIL", point)]);
            assert!(
                interrupted.status.success(),
                "{}",
                String::from_utf8_lossy(&interrupted.stderr)
            );
            let first_runs = store
                .list("runs", &|r| {
                    r.fields.get("taskId") == Some(&text(TASK_PASS))
                })
                .unwrap();
            assert!(first_runs.is_empty());
            assert!(
                !store
                    .get("tasks", TASK_PASS)
                    .unwrap()
                    .unwrap()
                    .fields
                    .contains_key("reviewParts")
            );
            assert!(store.list("review-outbox", &|_| true).unwrap().is_empty());
            assert!(
                store
                    .get("review-part-dispatch-pending", TASK_PASS)
                    .unwrap()
                    .is_some()
            );
        }
        #[cfg(not(feature = "test-runtime"))]
        {
            let _ = point;
            unreachable!();
        }
    }
    let output = if fault == Some("notice_checkpoint") {
        #[cfg(feature = "test-runtime")]
        {
            let mut command = crate::harness::ext::wefton_command();
            command
                .args(runner_args)
                .arg("--data-dir")
                .arg(dir)
                .env("WEFTON_TEST_AUTO_PART_FAIL", "notice_checkpoint");
            let output = crate::harness::ext::run_command_timeout(
                &mut command,
                std::time::Duration::from_secs(120),
            )
            .unwrap();
            crate::harness::ext::CliOutput {
                status: output.status,
                stdout: output.stdout,
                stderr: output.stderr,
            }
        }
        #[cfg(not(feature = "test-runtime"))]
        {
            unreachable!()
        }
    } else {
        run(dir, &runner_args)
    };
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
    let JsonValue::Object(parts) = task.fields.get("reviewParts").expect("manifest") else {
        panic!("manifest")
    };
    assert_eq!(parts.len(), 2);
    assert!(wefton_feature_ports::review_freshness::coverage_complete(
        &task.fields
    ));
    if fault.is_none() {
        let mut corrupt = task.fields.clone();
        let Some(JsonValue::Array(paths)) = corrupt.get_mut("reviewPartsFiles") else {
            panic!()
        };
        paths.push(text("unassigned"));
        assert!(!wefton_feature_ports::review_freshness::coverage_complete(
            &corrupt
        ));
        let mut duplicate = task.fields.clone();
        let Some(JsonValue::Object(entries)) = duplicate.get_mut("reviewParts") else {
            panic!()
        };
        let JsonValue::Object(first) = &entries["p1"] else {
            panic!()
        };
        let copy = first["files"].clone();
        let JsonValue::Object(second) = entries.get_mut("p2").unwrap() else {
            panic!()
        };
        second.insert("files".into(), copy);
        assert!(!wefton_feature_ports::review_freshness::coverage_complete(
            &duplicate
        ));
    }
    let runs = store
        .list("runs", &|r| {
            r.fields.get("taskId") == Some(&text(TASK_PASS))
        })
        .unwrap();
    assert_eq!(runs.len(), 2, "each review request must have a queued run");
    if fault == Some("notice_checkpoint") {
        for part in parts.values() {
            let JsonValue::Object(part) = part else {
                panic!("part")
            };
            let JsonValue::String(request) = &part["request"] else {
                panic!("request")
            };
            assert!(
                store
                    .get("messages", &format!("review-part-assigned:{request}"))
                    .unwrap()
                    .is_some()
            );
        }
    }
    let replay = run(dir, &runner_args);
    assert!(
        replay.status.success(),
        "{}",
        String::from_utf8_lossy(&replay.stderr)
    );
    assert_eq!(
        store
            .list("runs", &|r| r.fields.get("taskId")
                == Some(&text(TASK_PASS)))
            .unwrap()
            .len(),
        2
    );
    if fault == Some("notice_checkpoint") {
        let wefton_state_ports::store::Bounded::Complete(notices) = store
            .list_bounded(
                "messages",
                &|row| row.id.starts_with("review-part-assigned:"),
                4,
                1024,
            )
            .unwrap()
        else {
            panic!("notice scan exceeded its bound")
        };
        assert_eq!(
            notices.len(),
            2,
            "retry must not duplicate the part notices"
        );
    }
    assert!(
        store
            .get("review-part-dispatch-pending", TASK_PASS)
            .unwrap()
            .is_some(),
        "the runner must still be able to replace a reviewer before settlement",
    );
    if fault.is_none() {
        for part in parts.values().rev() {
            let JsonValue::Object(entry) = part else {
                panic!()
            };
            let (JsonValue::String(reviewer), JsonValue::String(request)) =
                (&entry["reviewer"], &entry["request"])
            else {
                panic!()
            };
            record_part_ok(
                dir,
                TASK_PASS,
                reviewer,
                "PASS",
                request,
                "reviewed assigned files",
            );
        }
        let settled = store.get("tasks", TASK_PASS).unwrap().unwrap();
        assert!(wefton_feature_ports::review_freshness::selected_pass(&settled.fields).is_some());
    }
}
