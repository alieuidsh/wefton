use super::*;

#[test]
fn reverse_order_pass_is_fresh_and_closable() {
    let root = temp_root();
    let dir = root.path();
    seed_reviewable_project(dir);
    let first = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    let second = assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
    for (reviewer, part, msg) in [
        (REVIEWER_B, second.clone(), "checked lib"),
        (REVIEWER_A, first.clone(), "checked docs"),
        (REVIEWER_B, second, "checked lib"),
        (REVIEWER_A, first, "checked docs"),
    ] {
        record_part_ok(
            dir,
            TASK_PASS,
            reviewer,
            "PASS",
            part["review_request"]["message_id"].as_str().unwrap(),
            msg,
        );
    }
    let late = run(
        dir,
        &[
            "review",
            "assign",
            TASK_PASS,
            "--actor",
            "human:operator",
            "--reviewer",
            REVIEWER_A,
            "--project",
            PROJECT,
            "--part",
            "p3",
            "--area",
            "ops",
        ],
    );
    assert_eq!(late.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&late.stderr).contains("review_parts_conflict"));
    let t = project_store(dir).get("tasks", TASK_PASS).unwrap().unwrap();
    let Some(JsonValue::Array(reviews)) = t.fields.get("reviews") else {
        panic!()
    };
    let [JsonValue::Object(pass)] = reviews.as_slice() else {
        panic!()
    };
    assert_eq!(pass.get("reviewedOid"), t.fields.get("reviewPartsOid"));
    assert!(
        matches!(pass.get("summary"),Some(JsonValue::String(s)) if s.contains("checked lib")&&s.contains("checked docs"))
    );
    successful(
        dir,
        &[
            "task",
            "close",
            TASK_PASS,
            "--actor",
            "human:operator",
            "--reason",
            "verified",
        ],
    );
}

#[test]
fn moving_worker_head_supersedes_the_part_set() {
    let root = temp_root();
    let dir = root.path();
    let worker = seed_reviewable_project(dir);
    let first = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    let second = assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
    record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_A,
        "PASS",
        first["review_request"]["message_id"].as_str().unwrap(),
        "checked docs",
    );
    std::fs::write(worker.join(SOURCE), "unseen changes").unwrap();
    git_commit(&worker, "changed since review");
    if cfg!(windows) {
        // Windows reviews read the sealed candidate of the report, never the
        // worker checkout (WindowsReviewGit::head_commit), so a commit made
        // after the report is outside the review rather than drift: the set
        // settles on the sealed tip and never on the later commit.
        record_part_ok(
            dir,
            TASK_PASS,
            REVIEWER_B,
            "PASS",
            second["review_request"]["message_id"].as_str().unwrap(),
            "checked lib",
        );
        settled_on_sealed_tip(dir, &worker);
        return;
    }
    for index in 0..2 {
        let out = record_part(
            dir,
            TASK_PASS,
            REVIEWER_B,
            "PASS",
            second["review_request"]["message_id"].as_str().unwrap(),
            "checked lib",
        );
        assert!(!out.status.success());
        let t = project_store(dir).get("tasks", TASK_PASS).unwrap().unwrap();
        assert_eq!(
            t.fields.get("reviewPartsSuperseded"),
            t.fields.get("reportRevision")
        );
        assert!(!has_published_review(&t));
        let Some(JsonValue::Object(entries)) = t.fields.get("reviewPartVerdicts") else {
            panic!()
        };
        assert_eq!(entries.len(), 1);
        if index == 0 {
            git(&worker, &["reset", "--hard", "HEAD^"]);
        }
    }
}

#[test]
fn assignment_excludes_resolvers_and_refuses_corrupt_history() {
    let root = temp_root();
    let dir = root.path();
    seed_two_area_project(dir);
    for history in [
        JsonValue::Array(vec![text(&format!("agent:{REVIEWER_B}"))]),
        text(REVIEWER_B),
        JsonValue::Array(vec![text("bad")]),
    ] {
        project_store(dir)
            .update("tasks", TASK_PASS, None, &mut |t| {
                t.fields
                    .insert("integrationResolvers".into(), history.clone());
                Ok(Some(t.clone()))
            })
            .unwrap();
        let out = run(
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
            ],
        );
        assert!(!out.status.success());
    }
    assert!(
        project_store(dir)
            .list("runs", &|_| true)
            .unwrap()
            .is_empty()
    );
}

/// On Windows the worker's report of a pending restack is refused, so a
/// restack-scoped review cannot arise there. Returns that refusal and whether
/// the task row stayed unchanged; `None` where restack reports run.
#[cfg(windows)]
fn windows_restack_report_refusal(
    dir: &Path,
) -> Option<(wefton_foundation::core_error::WeftonError, bool)> {
    Some(super::windows_report::report_pending_restack(dir))
}
#[cfg(not(windows))]
fn windows_restack_report_refusal(
    _: &Path,
) -> Option<(wefton_foundation::core_error::WeftonError, bool)> {
    None
}

#[test]
fn scoped_fail_at_round_cap_returns_to_same_worker_without_another_round() {
    let root = temp_root();
    let dir = root.path();
    if let Some((refusal, unchanged)) = windows_restack_report_refusal(dir) {
        eprintln!("PRODUCT GAP: restack reports are not available on Windows in this release");
        assert_eq!(
            refusal.details.get("reason"),
            Some(&JsonValue::String("restack_git_unavailable".into())),
            "{refusal:?}"
        );
        assert_eq!(refusal.message, "Verified candidate ancestry unavailable");
        assert!(unchanged, "the refused report must not change the task");
        return;
    }
    let (_, (base, old, target, tip)) = seed_reviewable_project_with(dir, |wt| {
        let head = || {
            String::from_utf8(
                Command::new("git")
                    .current_dir(wt)
                    .args(["rev-parse", "HEAD"])
                    .output()
                    .unwrap()
                    .stdout,
            )
            .unwrap()
            .trim()
            .to_string()
        };
        let base = head();
        std::fs::write(wt.join("dropped"), "gone").unwrap();
        git_commit(wt, "old");
        let old = head();
        git(wt, &["reset", "--hard", &base]);
        std::fs::write(wt.join("irrelevant"), "unrelated").unwrap();
        git_commit(wt, "target");
        let target = head();
        std::fs::write(wt.join(SOURCE), "changed").unwrap();
        git_commit(wt, "changed patch");
        let tip = head();
        (base, old, target, tip)
    });
    let scope = wefton_contracts::restack_scope::RestackScope::new(
        base.clone(),
        old.clone(),
        target.clone(),
        tip.clone(),
        true,
        vec!["dropped".into(), SOURCE.into()],
        vec![tip.clone()],
        vec![old.clone()],
    );
    let store = project_store(dir);
    let cap = JsonValue::Number(JsonNumber::Unsigned(10));
    store
        .update("tasks", TASK_PASS, None, &mut |t| {
            t.fields.extend([
                ("tip".into(), text(&tip)),
                ("assignedBase".into(), text(&base)),
                ("reworkRound".into(), cap.clone()),
                ("restackScope".into(), scope.to_json()),
                (
                    "restack".into(),
                    JsonValue::Object(BTreeMap::from([
                        ("target".into(), text(&target)),
                        ("oldBase".into(), text(&base)),
                        ("reviewed".into(), text(&old)),
                        ("state".into(), text("reported")),
                    ])),
                ),
            ]);
            Ok(Some(t.clone()))
        })
        .unwrap();
    let a = json(successful(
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
            "--json",
        ],
    ));
    let request = a["review_request"]["message_id"].as_str().unwrap();
    let m = store.get("messages", request).unwrap().unwrap();
    let Some(JsonValue::Object(body)) = m.fields.get("body") else {
        panic!()
    };
    assert_eq!(body.get("restackScope"), Some(&scope.to_json()));
    record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_B,
        "FAIL",
        request,
        "restore dropped work",
    );
    let t = store.get("tasks", TASK_PASS).unwrap().unwrap();
    assert_eq!(t.fields["reworkRound"], cap);
    assert_eq!(t.fields["state"], text("IN_PROGRESS"));
    assert_eq!(t.fields["assignee"], text(AUTHOR));
    assert!(store.get("integration-queue", TASK_PASS).unwrap().is_none());
}

#[test]
fn assignment_drift_cannot_be_revived_by_reset() {
    let root = temp_root();
    let dir = root.path();
    let wt = seed_reviewable_project(dir);
    let first = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    std::fs::write(wt.join(SOURCE), "drift").unwrap();
    git_commit(&wt, "new");
    if cfg!(windows) {
        // Windows reviews read the sealed candidate (see
        // moving_worker_head_supersedes_the_part_set). What can drift there is
        // the sealed candidate itself: a candidate ref that no longer names
        // the reported tip refuses the next assignment without effects.
        let store = project_store(dir);
        let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
        let project = bind(dir).get("projects", PROJECT).unwrap().unwrap();
        let JsonValue::String(repo) = &project.fields["repo"] else {
            panic!("project repository")
        };
        let JsonValue::String(sealed) = &task.fields["tip"] else {
            panic!("sealed tip")
        };
        let reference = format!("refs/wefton/candidates/{PROJECT}/{TASK_PASS}/r1");
        let repo = Path::new(repo);
        git(repo, &["fetch", "-q", wt.to_str().unwrap(), "HEAD"]);
        git(repo, &["update-ref", &reference, "FETCH_HEAD"]);
        let out = run(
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
        );
        assert!(!out.status.success());
        assert_eq!(
            store.get("tasks", TASK_PASS).unwrap().unwrap().fields,
            task.fields,
            "a moved candidate changes nothing"
        );
        git(repo, &["update-ref", &reference, sealed]);
        let second = assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
        for (reviewer, assigned, summary) in [
            (REVIEWER_A, &first, "checked docs"),
            (REVIEWER_B, &second, "checked lib"),
        ] {
            record_part_ok(
                dir,
                TASK_PASS,
                reviewer,
                "PASS",
                assigned["review_request"]["message_id"].as_str().unwrap(),
                summary,
            );
        }
        settled_on_sealed_tip(dir, &wt);
        return;
    }
    for _ in 0..2 {
        let out = run(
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
        );
        assert!(!out.status.success());
        let task = project_store(dir).get("tasks", TASK_PASS).unwrap().unwrap();
        assert_eq!(
            task.fields.get("reviewPartsSuperseded"),
            task.fields.get("reportRevision")
        );
        if Command::new("git")
            .current_dir(&wt)
            .args(["rev-parse", "--quiet", "--verify", "HEAD^"])
            .output()
            .unwrap()
            .status
            .success()
        {
            git(&wt, &["reset", "--hard", "HEAD^"]);
        }
    }
}
#[cfg(feature = "test-runtime")]
#[test]
fn stale_queue() {
    let root = temp_root();
    let dir = root.path();
    seed_two_area_project(dir);
    let store = project_store(dir);
    assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    store
        .delete("runs", &format!("reviewpart-{TASK_PASS}-p1-r1"), None)
        .unwrap();
    let r = store.get("tasks", TASK_PASS).unwrap().unwrap();
    let JsonValue::String(id) = &r.fields["reviewRequestMessageId"] else {
        panic!()
    };
    let state = wefton_storage::st_store::storage_state_ports(
        bind(dir),
        wefton_storage::st_audit_log::open_audit_log(
            wefton_storage::st_audit_log::AuditLogOptions {
                file: dir.join("audit.log"),
                lock_timeout: std::time::Duration::from_secs(5),
                max_segment_bytes: 65536,
            },
        ),
        Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(dir).unwrap()),
        Box::new(wefton_testkit::credentials::FakeCredentialPort::new()),
    );
    let exact = |part: &str, n: u64| {
        wefton_agents::agent_dispatch::queue_review_run_for_part(
            &state,
            PROJECT,
            TASK_PASS,
            REVIEWER_A,
            id,
            "human:operator",
            part,
            n,
            &format!("reviewpart-{TASK_PASS}-{part}-r{n}"),
        )
    };
    assert!(exact("p2", 1).is_err());
    assert!(exact("p1", 2).is_err());
    store
        .update("tasks", TASK_PASS, None, &mut |t| {
            t.fields.insert(
                "reportRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(2)),
            );
            Ok(Some(t.clone()))
        })
        .unwrap();
    assert!(exact("p1", 1).is_err());
    assert_eq!(store.list("runs", &|_| true).unwrap().len(), 0);
    let res = wefton_agents::agent_dispatch::queue_review_run(
        &state,
        PROJECT,
        TASK_PASS,
        REVIEWER_A,
        id,
        "human:operator",
    );
    assert!(res.is_err());
}

#[test]
fn cleanup_failure_after_first_part_settles_is_durable() {
    let root = temp_root();
    let dir = root.path();
    seed_reviewable_project(dir);
    let first = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    let second = assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
    record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_A,
        "PASS",
        first["review_request"]["message_id"].as_str().unwrap(),
        "docs",
    );
    let store = project_store(dir);
    store
        .update("tasks", TASK_PASS, None, &mut |r| {
            let Some(JsonValue::Object(parts)) = r.fields.get_mut("reviewParts") else {
                panic!()
            };
            let JsonValue::Object(entry) = parts.get_mut("p1").unwrap() else {
                panic!()
            };
            entry.insert("copy".into(), text("broken cleanup descriptor"));
            Ok(None)
        })
        .unwrap();
    let _ = record_part(
        dir,
        TASK_PASS,
        REVIEWER_B,
        "PASS",
        second["review_request"]["message_id"].as_str().unwrap(),
        "lib",
    );
    let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
    assert!(matches!(task.fields.get("reviews"),Some(JsonValue::Array(v)) if v.len()==1));
    assert!(
        matches!(task.fields.get("reviewCleanupErrors"),Some(JsonValue::Object(m)) if m.len()==1)
    );
}

#[test]
fn same_reviewer_reuses_only_a_queued_unexhausted_generation() {
    for (revision, set, delivered, rotation) in [
        (false, false, false, false),
        (true, false, false, false),
        (false, true, false, false),
        (true, true, false, false),
        (false, false, true, false),
        (false, false, false, true),
    ] {
        let root = temp_root();
        let dir = root.path();
        seed_reviewable_project(dir);
        let assign = || {
            json(successful(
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
                    REVIEWER_A,
                    "--json",
                ],
            ))
        };
        let first = assign();
        let old = first["review_request"]["message_id"].as_str().unwrap();
        let store = project_store(dir);
        if revision || set {
            store
                .update("tasks", TASK_PASS, None, &mut |row| {
                    if revision {
                        row.fields.insert(
                            "reviewExhaustedRevision".into(),
                            JsonValue::Number(JsonNumber::Unsigned(1)),
                        );
                        row.fields
                            .insert("reviewExhaustedParts".into(), JsonValue::Array(vec![]));
                    }
                    if set {
                        row.fields.insert(
                            "reviewExhaustedSets".into(),
                            JsonValue::Array(vec![text("1:_single")]),
                        );
                    }
                    Ok(None)
                })
                .unwrap();
        }
        if delivered {
            store
                .update("messages", old, None, &mut |m| {
                    m.fields.insert("delivery_state".into(), text("DELIVERED"));
                    Ok(None)
                })
                .unwrap();
        }
        if rotation {
            put(
                &store,
                "review-rotation-pending",
                old,
                [
                    ("task_id", text(TASK_PASS)),
                    ("from_request", text(old)),
                    ("from_reviewer", text(REVIEWER_A)),
                    ("to_reviewer", text(REVIEWER_B)),
                    ("revision", JsonValue::Number(JsonNumber::Unsigned(1))),
                    ("part", text("_single")),
                ],
            );
        }
        let second = assign();
        let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
        let renewed = revision || set || delivered || rotation;
        let expected = if renewed {
            let new = second["review_request"]["message_id"]
                .as_str()
                .unwrap_or_else(|| panic!("{second}"));
            assert_ne!(old, new);
            new
        } else {
            assert!(second["review_request"].is_null());
            old
        };
        assert_eq!(task.fields["reviewRequestMessageId"], text(expected));
        for field in [
            "reviewExhaustedRevision",
            "reviewExhaustedSets",
            "reviewExhaustedParts",
        ] {
            assert!(!task.fields.contains_key(field), "{field}");
        }
        let message = store.get("messages", expected).unwrap().unwrap();
        assert_eq!(message.fields["delivery_state"], text("QUEUED"));
        let runs = store
            .list("runs", &|r| {
                r.fields.get("requestMessageId") == Some(&text(expected))
            })
            .unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].fields["status"], text("queued"));
        let intent = store.get("review-outbox", expected).unwrap().unwrap();
        assert_eq!(intent.fields["runId"], runs[0].fields["runId"]);
        assert_eq!(
            store.list("review-outbox", &|_| true).unwrap().len(),
            1 + usize::from(renewed)
        );
    }
}

/// The part set of TASK_PASS settled into one PASS review of the sealed report
/// tip, while the worker checkout has since moved past it.
fn settled_on_sealed_tip(dir: &Path, worker: &Path) {
    let t = project_store(dir).get("tasks", TASK_PASS).unwrap().unwrap();
    assert!(unset(&t, "reviewPartsSuperseded"));
    let Some(JsonValue::Array(reviews)) = t.fields.get("reviews") else {
        panic!("one published review")
    };
    let [JsonValue::Object(review)] = reviews.as_slice() else {
        panic!("one published review")
    };
    assert_eq!(review.get("verdict"), Some(&text("PASS")));
    assert_eq!(review.get("reviewedOid"), t.fields.get("tip"));
    let head = Command::new("git")
        .current_dir(worker)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap()
        .stdout;
    let head = text(String::from_utf8(head).unwrap().trim());
    assert_ne!(t.fields.get("tip"), Some(&head));
}
