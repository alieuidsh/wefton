fn review_oid(f: &Fixture) -> JsonValue {
    let task = f.task();
    let JsonValue::Array(rows) = &task.fields["reviews"] else {
        panic!("reviews absent");
    };
    let JsonValue::Object(row) = rows.last().unwrap() else {
        panic!("review absent");
    };
    row["reviewedOid"].clone()
}

fn durable_oid(f: &Fixture) -> JsonValue {
    let rows = f.project.list("review_records", &|_| true).unwrap();
    assert_eq!(rows.len(), 1);
    rows[0].fields["reviewedOid"].clone()
}

#[test]
fn p13_record_pass_uses_owner_oid() {
    let f = Fixture::new("REPORTED");
    let a = f.tip();
    success(&f.assign().output().unwrap());
    let id = f.review_id();
    f.project
        .update("messages", &id, None, &mut |record| {
            let Some(JsonValue::Object(body)) = record.fields.get_mut("body") else {
                panic!("body absent");
            };
            let Some(JsonValue::Object(artifact)) = body.get_mut("artifact") else {
                panic!("artifact absent");
            };
            artifact.insert("head".into(), text(&"b".repeat(40)));
            Ok(Some(record.clone()))
        })
        .unwrap();
    let out = f.record("PASS", &id).output().unwrap();
    success(&out);
    assert_eq!(review_oid(&f), text(&a));
    assert_eq!(durable_oid(&f), text(&a));
    verify(f.verify().output().unwrap(), 0, "fresh", Some(&a), Some(&a));
}

#[cfg(all(feature = "stall-zero-b", feature = "stall-zero-c"))]
#[test]
fn stall_zero_recorded_pass_has_independent_reminder_deadlines() {
    use wefton_contracts::stall_zero::{PendingConsumptionV1, ProjectEventKind, ResultKind};
    use wefton_state_ports::stall_zero::{CONSUMPTION, DispatchLedger, decode, replace};

    let f = Fixture::new("REPORTED");
    insert(
        &f.project,
        "leases",
        PROJECT,
        object([
            ("leaderId", text(LEADER)),
            ("expiresAt", text("2099-01-01T00:00:00.000Z")),
            ("epoch", num(1)),
        ]),
    );
    success(&f.assign().output().unwrap());
    let request = f.review_id();
    success(&f.record("PASS", &request).output().unwrap());
    assert_eq!(
        f.project.get("messages", &request).unwrap().unwrap().fields["delivery_state"],
        text("ACKNOWLEDGED")
    );
    let rows = f.project.list(CONSUMPTION, &|_| true).unwrap();
    let [row] = rows.as_slice() else {
        panic!("one verdict consumption row")
    };
    let produced: PendingConsumptionV1 = decode(row).unwrap();
    assert_eq!(produced.kind, ResultKind::Verdict);
    assert_eq!(produced.task_id, TASK);
    assert_eq!(produced.revision, 1);
    assert!(produced.disposition.is_none());
    let result = produced.result_id;
    let leader = format!("agent:{LEADER}");
    let ledger = DispatchLedger::new(&f.project, PROJECT);
    for (age_minutes, stage) in [(14, 0), (16, 1), (31, 2), (46, 3)] {
        // Offset the fixture's recorded instant to traverse policy deadlines
        // without sleeping or bypassing the installed review or sweep entry.
        let row = f.project.get(CONSUMPTION, &result).unwrap().unwrap();
        let mut record: PendingConsumptionV1 = decode(&row).unwrap();
        record.recorded_at = produced.recorded_at - age_minutes * 60_000;
        f.project
            .commit_batch(&[replace(CONSUMPTION, &row, &record).unwrap()])
            .unwrap();
        for _ in 0..2 {
            success(
                &f.command(&[
                    "runner",
                    "watchdog",
                    "--project",
                    PROJECT,
                    "--actor",
                    "human:operator",
                ])
                .output()
                .unwrap(),
            );
            let end = ledger.event_head().unwrap();
            let found = |principal, owner| {
                ledger
                    .read_events(0, end, principal, owner)
                    .unwrap()
                    .into_iter()
                    .filter(|event| event.result_id.as_deref() == Some(result.as_str()))
                    .collect::<Vec<_>>()
            };
            let leader_events = found(&leader, false);
            let owner_events = found("human:operator", true);
            assert_eq!(leader_events.len(), stage.min(2));
            assert_eq!(owner_events.len(), usize::from(stage == 3));
            for (index, event) in leader_events.iter().enumerate() {
                assert_eq!(event.kind, ProjectEventKind::ConsumptionReminder);
                let prompt = event.prompt_ref.as_deref().unwrap();
                assert!(prompt.contains("consumption_reminder"), "{prompt}");
                assert!(prompt.contains("awaiting disposition"), "{prompt}");
                assert!(prompt.contains("請檢視結果"), "{prompt}");
                assert_eq!(
                    event.event_id,
                    format!("consumption:{result}:{}", index + 1)
                );
            }
            if let [event] = owner_events.as_slice() {
                assert_eq!(event.kind, ProjectEventKind::OwnerEscalation);
                let prompt = event.prompt_ref.as_deref().unwrap();
                assert!(prompt.contains("consumption_reminder"), "{prompt}");
                assert!(prompt.contains("請檢視結果"), "{prompt}");
                assert_eq!(event.event_id, format!("consumption:{result}:3"));
            }
        }
    }
}

#[test]
fn p13_record_fail_retains_reviewed_oid() {
    let f = Fixture::new("REPORTED");
    let a = f.tip();
    success(&f.assign().output().unwrap());
    let out = f.record("FAIL", &f.review_id()).output().unwrap();
    success(&out);
    assert_eq!(review_oid(&f), text(&a));
    assert_eq!(durable_oid(&f), text(&a));
    let task = f.task();
    assert_eq!(task.fields["state"], text("IN_PROGRESS"));
    assert_eq!(task.fields["reworkRound"], num(1));
}

#[test]
fn p13_record_after_move_does_not_relabel_pass() {
    let f = Fixture::new("REPORTED");
    let a = f.tip();
    success(&f.assign().output().unwrap());
    let b = f.advance(Some("later"));
    let out = f.record("PASS", &f.review_id()).output().unwrap();
    success(&out);
    assert_eq!(review_oid(&f), text(&a));
    assert_eq!(durable_oid(&f), text(&a));
    assert_eq!(f.task().fields["tip"], text(&b));
    assert_eq!(f.audit_count(), 1);
}

#[test]
fn p13_verify_legacy_pass_is_unverifiable() {
    let f = Fixture::new("REPORTED");
    let a = f.tip();
    let out = f.verify().output().unwrap();
    verify(out, 1, "unverifiable", None, Some(&a));
    f.approve(None);
    let out = f.verify().output().unwrap();
    verify(out, 1, "unverifiable", None, Some(&a));
    assert_eq!(f.audit_count(), 0);
}

#[test]
fn p13_verify_and_close_unchanged_tip() {
    let f = Fixture::new("REPORTED");
    let a = f.tip();
    let update = Command::new("git")
        .args(["update-ref", "refs/heads/main", &a])
        .current_dir(&f.repo)
        .output()
        .unwrap();
    success(&update);
    f.approve(Some(&a));
    let out = f.verify().output().unwrap();
    verify(out, 0, "fresh", Some(&a), Some(&a));
    let out = f.close().output().unwrap();
    success(&out);
    assert_eq!(f.task().fields["state"], text("DONE"));
}

#[test]
fn p13_verify_detects_unreported_tip_move() {
    let f = Fixture::new("REPORTED");
    let a = f.tip();
    f.approve(Some(&a));
    let b = f.advance(Some("later"));
    let out = f.verify().output().unwrap();
    verify(out, 3, "stale", Some(&a), Some(&b));
    assert_eq!(f.task().fields["tip"], text(&b));
    assert_eq!(f.audit_count(), 1);
}

#[test]
fn p13_verify_equal_tree_rewrite_is_stale() {
    let f = Fixture::new("REPORTED");
    let a = f.tip();
    f.approve(Some(&a));
    let b = f.advance(None);
    assert_ne!(a, b);
    let out = f.verify().output().unwrap();
    verify(out, 3, "stale", Some(&a), Some(&b));
}

#[test]
fn p13_verify_stale_is_sticky_and_audited_once() {
    let f = Fixture::new("REPORTED");
    let a = f.tip();
    f.approve(Some(&a));
    let b = f.advance(None);
    for _ in 0..2 {
        let out = f.verify().output().unwrap();
        verify(out, 3, "stale", Some(&a), Some(&b));
    }
    let c = f.advance(None);
    let out = f.verify().output().unwrap();
    verify(out, 3, "stale", Some(&a), Some(&c));
    git_fixture(&f.repo, &["reset", "--hard", &a]);
    let out = f.verify().output().unwrap();
    verify(out, 3, "stale", Some(&a), Some(&a));
    assert_eq!(
        f.task().fields.get("reviewInvalidations"),
        Some(&object([("review-a", text(&b))]))
    );
    assert_eq!(f.audit_count(), 1);
}

#[test]
fn p13_new_pass_at_tip_replaces_approval() {
    let f = Fixture::new("REPORTED");
    let a = f.tip();
    f.update([
        ("tip", text(&a)),
        (
            "reviews",
            JsonValue::Array(vec![object([
                ("id", text("review-a")),
                ("reviewerAgentId", text(LEADER)),
                ("verdict", text("PASS")),
                ("reportRevision", num(1)),
                ("reviewedOid", text(&a)),
            ])]),
        ),
    ]);
    let b = f.advance(None);
    let out = f.assign().output().unwrap();
    success(&out);
    let out = f.record("PASS", &f.review_id()).output().unwrap();
    success(&out);
    let out = f.verify().output().unwrap();
    verify(out, 0, "fresh", Some(&b), Some(&b));
    assert_eq!(f.audit_count(), 1);
}

#[test]
fn p13_new_revision_audits_displaced_pass() {
    for claim_tip in [false, true] {
        let f = Fixture::new("ASSIGNED");
        let a = f.tip();
        f.approve(Some(&a));
        let b = f.advance(None);
        let summary = if claim_tip {
            format!("done tip={b}")
        } else {
            "done".into()
        };
        let out = f.report(&summary).output().unwrap();
        // An explicit tip claim displaces the recorded PASS; a bare done
        // files the seat HEAD the same way, plus the note about the claim
        // the host read itself.
        success(&out);
        let task = f.task();
        assert_eq!(
            task.fields.get("reviewInvalidations"),
            Some(&object([("review-a", text(&b))]))
        );
        assert_eq!(task.fields["tip"], text(&b));
        assert_eq!(f.audit_count(), 1);
        if !claim_tip {
            let stored = format!("{:?}", task.fields["summary"]);
            assert!(
                stored.contains("tip read by wefton"),
                "the missing claim is noted: {stored}"
            );
        }
        verify(
            f.verify().output().unwrap(),
            1,
            "unverifiable",
            None,
            Some(&b),
        );
    }
}

#[test]
fn p13_verify_missing_worktree_is_unverifiable() {
    let f = Fixture::new("REPORTED");
    let a = f.tip();
    f.approve(Some(&a));
    std::fs::rename(&f.repo, f.repo.with_extension("away")).unwrap();
    let out = f.verify().output().unwrap();
    verify(out, 1, "unverifiable", Some(&a), None);
    assert_eq!(f.task().fields.get("tip"), Some(&text(&a)));
    assert_eq!(f.audit_count(), 0);
}

#[test]
fn p13_verify_git_read_failure_keeps_confirmed_tip() {
    let f = Fixture::new("REPORTED");
    let a = f.tip();
    f.approve(Some(&a));
    std::fs::write(f.repo.join(".git/HEAD"), "bad head\n").unwrap();
    let out = f.verify().output().unwrap();
    verify(out, 1, "unverifiable", Some(&a), None);
    assert_eq!(f.task().fields.get("tip"), Some(&text(&a)));
    assert_eq!(f.audit_count(), 0);
}

#[test]
fn p13_verify_git_deadline_is_unverifiable() {
    let f = Fixture::new("REPORTED");
    let a = f.tip();
    f.approve(Some(&a));
    let head = f.repo.join(".git/HEAD");
    let backup = head.with_extension("backup");
    std::fs::rename(&head, &backup).unwrap();
    assert!(
        Command::new("mkfifo")
            .arg(&head)
            .status()
            .unwrap()
            .success()
    );
    let out = f.verify_with_git_deadline();
    std::fs::remove_file(&head).unwrap();
    std::fs::rename(backup, head).unwrap();
    verify(out, 1, "unverifiable", Some(&a), None);
    assert_eq!(f.task().fields.get("tip"), Some(&text(&a)));
    assert_eq!(f.audit_count(), 0);
}

#[test]
fn p13_verify_unknown_lock_holder_refuses() {
    let f = Fixture::new("REPORTED");
    let a = f.tip();
    f.approve(Some(&a));
    let lock = f
        .project
        .acquire_file_lock(
            Path::new(&format!("locks/project-{PROJECT}.lock")),
            &wefton_state_ports::store::default_lock_options(),
        )
        .unwrap();
    let mut command = f.verify();
    #[cfg(target_env = "gnu")]
    let clock = crate::lock_clock::inject(
        &mut command,
        &f.root
            .join("projects")
            .join(PROJECT)
            .join(format!("locks/project-{PROJECT}.lock")),
    );
    let out = command.output().unwrap();
    #[cfg(target_env = "gnu")]
    clock.assert_triggered();
    verify(out, 1, "unverifiable", None, None);
    lock.release().unwrap();
    assert_eq!(f.task().fields.get("tip"), Some(&text(&a)));
    assert_eq!(f.audit_count(), 0);
}

#[test]
fn p13_verify_recovery_rechecks_tip() {
    for advanced in [false, true] {
        let f = Fixture::new("REPORTED");
        let a = f.tip();
        f.approve(Some(&a));
        let b = if advanced { f.advance(None) } else { a.clone() };
        let away = f.repo.with_extension("away");
        std::fs::rename(&f.repo, &away).unwrap();
        let out = f.verify().output().unwrap();
        verify(out, 1, "unverifiable", Some(&a), None);
        std::fs::rename(&away, &f.repo).unwrap();
        let out = f.verify().output().unwrap();
        let (code, state) = if advanced { (3, "stale") } else { (0, "fresh") };
        verify(out, code, state, Some(&a), Some(&b));
    }
}

fn assert_stale(error: &wefton_foundation::core_error::WeftonError, a: &str, b: &str) {
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(error.details["reason"], text("review_stale"));
    assert_eq!(error.details["reviewed"], text(a));
    assert_eq!(error.details["tip"], text(b));
}

fn assert_close_guard(error: &wefton_foundation::core_error::WeftonError, review_state: &str) {
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(error.details["reason"], text("task_close_review_required"));
    assert_eq!(error.details["reviewState"], text(review_state));
    assert!(
        error.message.contains(TASK)
            && error.message.contains("review assign")
            && error.message.contains("review verify")
            && error.message.contains("審查狀態"),
        "guard refusal names the task, the review state and the next command in both languages: {}",
        error.message
    );
}

#[test]
fn p13_close_refuses_stale_before_cleanup() {
    let f = Fixture::new("REPORTED");
    git_fixture(&f.repo, &["branch", "main"]);
    let a = f.tip();
    f.approve(Some(&a));
    success(&f.assign().output().unwrap());
    let before = f.task();
    let b = f.advance(None);
    let _ = b;
    let out = f.close().output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        !out.status.success()
            && stderr.contains("task_close_review_required")
            && stderr.contains("review state: stale")
            && stderr.contains(TASK),
        "{stderr}"
    );
    let task = f.task();
    assert_eq!(task.fields["state"], text("REPORTED"));
    assert_eq!(task.fields["reviewCopy"], before.fields["reviewCopy"]);
    let notice = f.project.get("messages", &f.review_id()).unwrap().unwrap();
    assert_eq!(notice.fields["delivery_state"], text("QUEUED"));
    let services = f.composed();
    let state = services.state_inputs().unwrap().state.clone();
    let state = wefton::close_sequence::project_state(state, PROJECT.into());
    let handles = services.handles();
    let execution = services.execution_inputs().unwrap();
    let tasks = wefton_messages::task_lifecycle::task_lifecycle(
        state,
        handles.clone(),
        handles,
        execution.clock.clone(),
    )
    .with_git(execution.git_run.clone());
    let error =
        wefton_messages::task_lifecycle::close_task(&tasks, TASK, "human:operator", None, false)
            .unwrap_err();
    assert_close_guard(&error, "stale");
    let command = stderr
        .lines()
        .find_map(|line| line.strip_prefix("next: "))
        .expect("pending review refusal prints a confirmation command");
    assert!(
        command.contains("--force") && command.contains("--waive-review"),
        "{command}"
    );
    let program = std::path::Path::new(env!("CARGO_BIN_EXE_wefton"));
    let path = format!("{}:/usr/bin:/bin", program.parent().unwrap().display());
    let script = format!("umask 0002\nexec {command}");
    let confirmed = wefton_testkit::command_from("/bin/sh")
        .args(["-c", &script])
        .env("PATH", path)
        .env_remove("WEFTON_ACTOR")
        .env_remove("WEFTON_AGENT_ID")
        .env_remove("WEFTON_PROJECT")
        .env_remove("WEFTON_PROJECT_ID")
        .output()
        .unwrap();
    assert!(confirmed.status.success(), "{command}: {confirmed:?}");
    assert_eq!(f.task().fields["state"], text("DONE"));
}

#[test]
fn p13_close_without_verdict_refused() {
    let f = Fixture::new("REPORTED");
    let out = f.close().output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        !out.status.success()
            && stderr.contains("task_close_review_required")
            && stderr.contains("review state: none"),
        "{stderr}"
    );
    assert_eq!(f.task().fields["state"], text("REPORTED"));
}

#[test]
fn p13_close_with_fresh_pass_reports_merged() {
    let f = Fixture::new("REPORTED");
    let a = f.tip();
    let update = Command::new("git")
        .args(["update-ref", "refs/heads/main", &a])
        .current_dir(&f.repo)
        .output()
        .unwrap();
    success(&update);
    f.approve(Some(&a));
    let out = f.close().output().unwrap();
    success(&out);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(stdout.contains("merged=true"), "{stdout}");
    assert!(
        stdout.contains("work has reached main") && stdout.contains("工作已合併至 main"),
        "{stdout}"
    );
    assert_eq!(f.task().fields["state"], text("DONE"));
}

#[test]
fn p13_close_waived_after_advance_reports_current_tip_unmerged() {
    let f = Fixture::new("REPORTED");
    let a = f.tip();
    let update = Command::new("git")
        .args(["update-ref", "refs/heads/main", &a])
        .current_dir(&f.repo)
        .output()
        .unwrap();
    success(&update);
    f.approve(Some(&a));
    let b = f.advance(None);
    assert_ne!(a, b);
    let out = f.verify().output().unwrap();
    verify(out, 3, "stale", Some(&a), Some(&b));
    assert_eq!(f.task().fields.get("tip"), Some(&text(&b)));
    let mut close = f.close();
    close
        .arg("--waive-review")
        .arg("owner accepts unmerged follow-up");
    let out = close.output().unwrap();
    success(&out);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(stdout.contains("merged=false"), "{stdout}");
    assert!(!stdout.contains("merged=true"), "{stdout}");
    assert!(
        stdout.contains("work has not reached main yet")
            && stdout.contains("工作尚未合併至 main")
            && stdout
                .contains("wefton review promote --task task_00000000000000000000000000000022")
            && stdout.contains("--integration-ref refs/heads/wefton/project_00000000/worker")
            && stdout.contains("--expect-main"),
        "close names the exact promote command: {stdout}"
    );
    assert!(!stdout.contains("(row SR-WF-INT)"), "{stdout}");
    assert!(!stdout.contains("work has reached main"), "{stdout}");
    assert_eq!(f.task().fields["state"], text("DONE"));
}

#[test]
fn p13_close_without_main_ref_reports_unmerged() {
    let f = Fixture::new("REPORTED");
    let a = f.tip();
    f.approve(Some(&a));
    let out = f.close().output().unwrap();
    assert!(!out.status.success(), "close without main ref must refuse");
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        stderr.contains("main_branch_missing")
            && stderr.contains("main")
            && stderr.contains("wefton project set-main-branch"),
        "close without a main ref names the branch and repair command: {stderr}"
    );
    assert_eq!(f.task().fields["state"], text("REPORTED"));
}

#[test]
fn p13_close_with_fresh_pass_reports_unmerged() {
    let f = Fixture::new("REPORTED");
    let base = f.tip();
    let update = Command::new("git")
        .args(["update-ref", "refs/heads/main", &base])
        .current_dir(&f.repo)
        .output()
        .unwrap();
    success(&update);
    let a = f.advance(Some("work"));
    f.approve(Some(&a));
    let out = f.close().output().unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("task_close_unmerged")
            && stderr
                .contains("wefton review promote --task task_00000000000000000000000000000022")
            && stderr.contains(&format!("--expect-main {base}"))
            && stderr.contains(&a),
        "close names the exact promote command: {stderr}"
    );
    assert_eq!(f.task().fields["state"], text("REPORTED"));
}

#[cfg(feature = "test-runtime")]
fn wait_paused(child: &mut std::process::Child, pause: &Path) {
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while !pause.join("paused").exists() {
        assert!(
            child.try_wait().unwrap().is_none(),
            "record exited before pause"
        );
        assert!(std::time::Instant::now() < deadline, "record did not pause");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(feature = "test-runtime")]
fn paused_record(f: &Fixture, pause: &Path) -> Command {
    std::fs::create_dir(pause).unwrap();
    let mut command = f.record("PASS", &f.review_id());
    command
        .arg("--close")
        .env("WEFTON_ACTOR", "human:operator")
        .env("WEFTON_TEST_REVIEW_LOCK_PAUSE", pause)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    command
}

#[cfg(feature = "test-runtime")]
#[test]
fn p13_verify_after_holder_gone_rechecks() {
    let f = Fixture::new("REPORTED");
    let a = f.tip();
    success(&f.assign().output().unwrap());
    let pause = f.root.join("pause");
    let mut child = paused_record(&f, &pause).spawn().unwrap();
    wait_paused(&mut child, &pause);
    child.kill().unwrap();
    child.wait().unwrap();
    let b = f.advance(None);
    let out = f.close().output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    // RU3-TASK-CLOSE-GUARD contract: a plain close on a stale review is
    // refused with the stable guard reason instead of review_stale. The
    // refusal itself proves the live tip was rechecked after the holder
    // vanished: had close trusted the recorded tip it would have succeeded.
    assert!(
        !out.status.success()
            && stderr.contains("task_close_review_required")
            && stderr.contains("review state: stale")
            && stderr.contains(TASK),
        "{stderr}"
    );
    assert_eq!(f.task().fields["state"], text("REPORTED"));
    assert_eq!(durable_oid(&f), text(&a));
    // P13 promise: the stale oids are still reported, through the
    // `review verify` command the refusal names.
    verify(f.verify().output().unwrap(), 3, "stale", Some(&a), Some(&b));
}

#[cfg(feature = "test-runtime")]
#[test]
fn p13_record_close_crash_retries_without_duplicate_verdict() {
    let f = Fixture::new("REPORTED");
    let a = f.tip();
    let update = Command::new("git")
        .args(["update-ref", "refs/heads/main", &a])
        .current_dir(&f.repo)
        .output()
        .unwrap();
    assert!(update.status.success());
    success(&f.assign().output().unwrap());
    let pause = f.root.join("pause");
    let mut child = paused_record(&f, &pause).spawn().unwrap();
    wait_paused(&mut child, &pause);
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(f.task().fields["state"], text("REPORTED"));
    let out = f
        .record("PASS", &f.review_id())
        .arg("--close")
        .env("WEFTON_ACTOR", "human:operator")
        .output()
        .unwrap();
    success(&out);
    assert_eq!(f.task().fields["state"], text("DONE"));
    assert_eq!(durable_oid(&f), text(&a));
    assert_eq!(review_oid(&f), text(&a));
}

#[cfg(feature = "test-runtime")]
#[test]
fn p13_record_close_reports_stale_with_oids() {
    let f = Fixture::new("REPORTED");
    let a = f.tip();
    success(&f.assign().output().unwrap());
    let pause = f.root.join("pause");
    let mut child = paused_record(&f, &pause).spawn().unwrap();
    wait_paused(&mut child, &pause);
    let b = f.advance(None);
    std::fs::write(pause.join("release"), "go").unwrap();
    let out = child.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    // RU3-TASK-CLOSE-GUARD contract: the verdict is recorded, then the
    // close step is refused with the stable guard reason; record --close
    // keeps the verdict and reports review_close_refused.
    assert!(
        !out.status.success()
            && stderr.contains("reason=review_close_refused")
            && stderr.contains("review state: stale")
            && stderr.contains(TASK),
        "{stderr}"
    );
    assert_eq!(f.task().fields["state"], text("REPORTED"));
    assert_eq!(durable_oid(&f), text(&a));
    // P13 promise: the stale oids are still reported, through `review verify`.
    verify(f.verify().output().unwrap(), 3, "stale", Some(&a), Some(&b));
}

fn delivery_count(f: &Fixture) -> usize {
    f.project
        .list("messages", &|row| {
            row.fields.get("type") == Some(&text("INFO"))
        })
        .unwrap()
        .len()
}

#[test]
fn p13_deliver_refuses_stale_before_enqueue() {
    use wefton_feature_ports::compose::compose_dispatch::compose_auto_review::after_verdict;
    let f = Fixture::new("REPORTED");
    let a = f.tip();
    f.approve(Some(&a));
    f.update([("reviewPlan", object([("review", text("full"))]))]);
    let b = f.advance(None);
    let services = f.composed();
    let error =
        after_verdict(services.handles().as_ref(), TASK, REVIEWER_ACTOR, REVIEWER).unwrap_err();
    assert_stale(&error, &a, &b);
    assert_eq!(delivery_count(&f), 0);
    assert!(!f.task().fields.contains_key("reportDeliveries"));
}

#[test]
fn p13_result_transaction_refuses_stale() {
    use wefton_feature_ports::messages::MessageService;
    let f = Fixture::new("REPORTED");
    let a = f.tip();
    f.approve(Some(&a));
    let b = f.advance(None);
    let services = f.composed();
    let error = services
        .handles()
        .give_report_result(
            PROJECT,
            TASK,
            1,
            wefton_feature_ports::messages::ReportReview::Passed {
                id: "review-a",
                line: "PASS",
            },
        )
        .unwrap_err();
    assert_stale(&error, &a, &b);
    assert!(!f.task().fields.contains_key("reportDeliveries"));
}

pub(super) fn acquire_delivery_leader(f: &Fixture) {
    success(
        &f.command(&[
            "leader",
            "acquire",
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--agent",
            LEADER,
        ])
        .output()
        .unwrap(),
    );
}

#[test]
fn p13_fresh_delivery_is_once() {
    use wefton_feature_ports::compose::compose_dispatch::compose_auto_review::after_verdict;
    let f = Fixture::new("REPORTED");
    acquire_delivery_leader(&f);
    let a = f.tip();
    f.approve(Some(&a));
    f.update([("reviewPlan", object([("review", text("full"))]))]);
    let services = f.composed();
    for _ in 0..2 {
        let outcome =
            after_verdict(services.handles().as_ref(), TASK, REVIEWER_ACTOR, REVIEWER).unwrap();
        assert!(matches!(outcome, wefton_feature_ports::compose::compose_dispatch::compose_auto_review::AutoReviewOutcome::Delivered));
    }
    assert_eq!(delivery_count(&f), 1);
    assert!(wefton_feature_ports::messages::report_delivery(&f.task().fields, 1).is_some());
}

#[test]
fn p13_checks_only_delivery_without_pass() {
    use wefton_feature_ports::compose::compose_dispatch::compose_auto_review::{
        AutoReviewOutcome, after_report,
    };
    let f = Fixture::new("REPORTED");
    acquire_delivery_leader(&f);
    f.update([
        ("tier", text("T0")),
        ("reviewPlan", object([("review", text("none"))])),
    ]);
    let services = f.composed();
    let outcome = after_report(services.handles().as_ref(), PROJECT, TASK, WORKER_ACTOR).unwrap();
    assert!(matches!(outcome, AutoReviewOutcome::Delivered));
    assert_eq!(delivery_count(&f), 1);
    assert!(wefton_feature_ports::messages::report_delivery(&f.task().fields, 1).is_some());
}

#[test]
fn dependson_reviewed_result_survives_the_leader_leaving_before_verdict() {
    let f = Fixture::new("REPORTED");
    let result_id = format!("auto-review:{TASK}:1:delivery");
    let result_message = || f.project.get("messages", &result_id).unwrap();
    f.update([
        ("reviewPlan", object([("review", text("full"))])),
        ("tier", text("T3")),
    ]);
    acquire_delivery_leader(&f);
    assert!(result_message().is_none(), "review waits for a verdict");
    success(&f.assign().output().unwrap());
    let request = f.review_id();
    success(
        &f.command(&[
            "leader",
            "release",
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--force",
        ])
        .output()
        .unwrap(),
    );
    success(&f.record("PASS", &request).output().unwrap());
    assert!(result_message().is_none(), "verdict waits for the leader");
    acquire_delivery_leader(&f);
    let result = result_message().expect("the lease holder receives the result");
    assert_eq!(result.fields["from"], text("system:wefton"));
    assert_eq!(result.fields["to"], text(LEADER));
    assert_eq!(
        f.task().fields["reportDeliveries"],
        object([(
            "1",
            object([
                ("leaderSeat", text(LEADER)),
                ("at", result.fields["queued_at"].clone()),
            ])
        )]),
    );
}
