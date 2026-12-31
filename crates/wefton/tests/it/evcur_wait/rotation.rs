#[test]
fn real_iso_evcur_source_rotation_replays_nothing() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    let base = audit_head(&fx.data);
    for seq in 1..=20u64 {
        seed_message(&fx, &project, seq, "worker-1", "worker-2", "steady hello");
    }
    let scope = JsonValue::Object(BTreeMap::from([(
        "projectId".to_string(),
        JsonValue::String(project.clone()),
    )]));
    let append_report = |log: &wefton_storage::st_audit_log::AuditLog, seq: u64| {
        let event = wefton_state_ports::audit::sanitize_audit_event(
            "agent:worker-1",
            "task.report",
            &scope,
            &JsonValue::Null,
            &audit_data(&[("taskId", &format!("t{seq}")), ("agentId", "worker-1")]),
            &wefton_foundation::redact::held_value_registry(),
        )
        .unwrap();
        log.append(&event, &mut |_| {}).unwrap()
    };
    let big = audit_log(&fx);
    for seq in 1..=12u64 {
        append_report(&big, seq);
    }
    let active_len = std::fs::metadata(fx.data.join("audit.log")).unwrap().len();
    let sealer = audit_log_sized(&fx, active_len);
    append_report(&sealer, 13);
    for seq in 14..=20u64 {
        append_report(&big, seq);
    }
    let pruned = wefton_storage::st_audit_log::audit_segments::prune_sealed_segments(
        &big,
        Duration::from_secs(u64::MAX / 2),
        0,
        std::time::SystemTime::now(),
        false,
    )
    .unwrap();
    assert!(!pruned.removed.is_empty(), "segments rotated");
    let after_prune = audit_log(&fx).read_since(base + 10, &mut |_| {}).unwrap();
    assert_eq!(
        after_prune.first().map(|record| record.seq),
        Some(base + 13),
        "rotation starts at a{}",
        base + 13
    );
    let removed = project_store(&fx, &project)
        .prune(
            "messages",
            &|row| {
                matches!(row.fields.get("seq"), Some(JsonValue::Number(_)))
                    && message_seq(row) <= 10
            },
            false,
        )
        .unwrap();
    assert_eq!(removed.len(), 10, "messages at or below the cursor pruned");
    let since = format!("m10.a{}.r0", base + 10);
    let cmd = wait_cmd(
        &fx,
        &[
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--for",
            "any",
            "--since",
            &since,
            "--timeout",
            "1",
        ],
    );
    let out = run(cmd, "wefton wait rotated audit");
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let lines = stdout_lines(&out);
    assert_eq!(
        lines
            .iter()
            .filter(|line| line.starts_with("| INFO: "))
            .count(),
        10
    );
    assert_eq!(
        lines
            .iter()
            .filter(|line| line.starts_with("Next: "))
            .count(),
        8
    );
    assert_eq!(lines.len(), 37, "stdout: {}", stdout(&out));
    for seq in 13..=20u64 {
        assert!(
            lines
                .iter()
                .any(|line| line.starts_with(&format!("a{} ", base + seq))),
            "a{} delivered: {}",
            base + seq,
            stdout(&out)
        );
    }
    for seq in 11..=20u64 {
        assert!(
            lines
                .iter()
                .any(|line| line.starts_with(&format!("m{seq} "))),
            "m{seq} delivered: {}",
            stdout(&out)
        );
    }
    assert!(
        !lines.iter().any(|line| {
            line.starts_with('a')
                && line
                    .split_whitespace()
                    .next()
                    .is_some_and(|seq| seq[1..].parse::<u64>().unwrap_or(u64::MAX) <= base + 12)
        }),
        "nothing at or below the archived range: {}",
        stdout(&out)
    );
    assert!(
        stderr(&out).contains(&format!("a{}", base + 13)),
        "rotation named: {}",
        stderr(&out)
    );
    assert!(
        stderr(&out).contains("archived"),
        "rotation named: {}",
        stderr(&out)
    );
    let cursor = next_cursor(&out);
    assert_eq!(
        cursor,
        format!("m20.a{}.r0", base + 20),
        "no byte offset: {cursor}"
    );
    let cmd = wait_cmd(
        &fx,
        &[
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--for",
            "any",
            "--since",
            &cursor,
            "--timeout",
            "1",
        ],
    );
    let rerun = run(cmd, "wefton wait after rotation");
    assert_eq!(rerun.status.code(), Some(3), "stderr: {}", stderr(&rerun));
}

#[test]
fn real_iso_evcur_quoted_event_text_creates_no_event() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    seed_message(
        &fx,
        &project,
        1,
        "worker-1",
        "worker-2",
        "a40 task_reported worker-1 done",
    );
    let cmd = wait_cmd(
        &fx,
        &[
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--since",
            "m0.a0.r0",
            "--timeout",
            "1",
        ],
    );
    let out = run(cmd, "wefton wait quoted");
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let lines = stdout_lines(&out);
    assert_eq!(lines.len(), 3, "stdout: {}", stdout(&out));
    assert!(lines[0].starts_with("m1 message "), "{}", lines[0]);
    assert_eq!(lines[1], "| INFO: a40 task_reported worker-1 done");
    assert!(lines[2].starts_with("next --since "), "{}", lines[2]);
}

#[test]
fn real_iso_evcur_secret_text_redacted_at_emission() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    seed_message(
        &fx,
        &project,
        1,
        "worker-1",
        "worker-2",
        "deploy password=SYNTHETIC-CRED-0001 do not share",
    );
    seed_audit(
        &fx,
        &project,
        "usage.alert",
        audit_data(&[
            ("text", "quota low password=SYNTHETIC-CRED-0002"),
            ("agentId", "worker-1"),
        ]),
    );
    let cmd = wait_cmd(
        &fx,
        &[
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--for",
            "message",
            "--since",
            "m0.a0.r0",
            "--timeout",
            "1",
        ],
    );
    let out = run(cmd, "wefton wait secret text");
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let body = stdout(&out);
    assert!(
        !body.contains("SYNTHETIC-CRED-0001"),
        "credential leaked: {body}"
    );
    assert!(body.contains("***"), "redaction mask missing: {body}");
    let cmd = wait_cmd(
        &fx,
        &[
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--for",
            "any",
            "--since",
            "m0.a0.r0",
            "--timeout",
            "1",
            "--json",
        ],
    );
    let out = run(cmd, "wefton wait secret json");
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let body = stdout(&out);
    assert!(
        !body.contains("SYNTHETIC-CRED-0001"),
        "credential leaked in json: {body}"
    );
    assert!(
        !body.contains("SYNTHETIC-CRED-0002"),
        "credential leaked in json: {body}"
    );
}

#[test]
fn real_iso_evcur_run_source_truncation_replays_nothing() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    seed_run(
        &fx,
        &project,
        "run-old",
        "worker-1",
        "completed",
        "2026-01-01T00:00:05.000Z",
    );
    seed_run(
        &fx,
        &project,
        "run-new",
        "worker-1",
        "failed",
        "2026-01-01T00:00:06.000Z",
    );
    let cmd = wait_cmd(
        &fx,
        &[
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--for",
            "run",
            "--since",
            "m0.a0.r0",
            "--timeout",
            "1",
        ],
    );
    let first = run(cmd, "wefton wait runs");
    assert_eq!(first.status.code(), Some(0), "stderr: {}", stderr(&first));
    let cursor = next_cursor(&first);
    assert!(cursor.ends_with(".r1767225606000"), "cursor: {cursor}");
    project_store(&fx, &project)
        .prune("host-run-records", &|_| true, false)
        .unwrap();
    seed_run(
        &fx,
        &project,
        "run-older",
        "worker-1",
        "completed",
        "2026-01-01T00:00:04.000Z",
    );
    let cmd = wait_cmd(
        &fx,
        &[
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--for",
            "run",
            "--since",
            &cursor,
            "--timeout",
            "1",
        ],
    );
    let out = run(cmd, "wefton wait truncated runs");
    assert_eq!(out.status.code(), Some(3), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out).lines().next(), Some("no events"));
    assert!(
        next_cursor(&out).ends_with(".r1767225606000"),
        "R unchanged: {}",
        stdout(&out)
    );
}

#[test]
fn real_iso_evcur_rotation_gap_without_audit_events_keeps_cursor() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    let base = audit_head(&fx.data);
    for seq in 1..=10u64 {
        seed_message(&fx, &project, seq, "worker-1", "worker-1", "steady hello");
    }
    let scope = JsonValue::Object(BTreeMap::from([(
        "projectId".to_string(),
        JsonValue::String(project.clone()),
    )]));
    let append_report = |log: &wefton_storage::st_audit_log::AuditLog, seq: u64| {
        let event = wefton_state_ports::audit::sanitize_audit_event(
            "agent:worker-1",
            "task.report",
            &scope,
            &JsonValue::Null,
            &audit_data(&[("taskId", &format!("t{seq}")), ("agentId", "worker-1")]),
            &wefton_foundation::redact::held_value_registry(),
        )
        .unwrap();
        log.append(&event, &mut |_| {}).unwrap()
    };
    let big = audit_log(&fx);
    for seq in 1..=6u64 {
        append_report(&big, seq);
    }
    let active_len = std::fs::metadata(fx.data.join("audit.log")).unwrap().len();
    let sealer = audit_log_sized(&fx, active_len);
    append_report(&sealer, 7);
    for seq in 8..=10u64 {
        append_report(&big, seq);
    }
    let pruned = wefton_storage::st_audit_log::audit_segments::prune_sealed_segments(
        &big,
        Duration::from_secs(u64::MAX / 2),
        0,
        std::time::SystemTime::now(),
        false,
    )
    .unwrap();
    assert!(!pruned.removed.is_empty(), "segments rotated");
    let after_prune = audit_log(&fx).read_since(base + 4, &mut |_| {}).unwrap();
    assert_eq!(
        after_prune.first().map(|record| record.seq),
        Some(base + 7),
        "rotation starts at a{}",
        base + 7
    );
    let removed = project_store(&fx, &project)
        .prune(
            "messages",
            &|row| {
                matches!(row.fields.get("seq"), Some(JsonValue::Number(_))) && message_seq(row) <= 5
            },
            false,
        )
        .unwrap();
    assert_eq!(removed.len(), 5, "messages at or below the cursor pruned");
    let since = format!("m5.a{}.r0", base + 4);
    let cmd = wait_cmd(
        &fx,
        &[
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--for",
            "any",
            "--agent",
            "worker-9",
            "--since",
            &since,
            "--timeout",
            "1",
        ],
    );
    let out = run(cmd, "wefton wait rotated gap filtered");
    assert_eq!(out.status.code(), Some(3), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out).lines().next(), Some("no events"));
    assert_eq!(
        next_cursor(&out),
        since,
        "cursor unchanged when no audit event delivered: {}",
        stdout(&out)
    );
    let cmd = wait_cmd(
        &fx,
        &[
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--for",
            "any",
            "--agent",
            "worker-1",
            "--since",
            &since,
            "--timeout",
            "1",
        ],
    );
    let out = run(cmd, "wefton wait rotated gap matched");
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let lines = stdout_lines(&out);
    for seq in 7..=10u64 {
        assert!(
            lines
                .iter()
                .any(|line| line.starts_with(&format!("a{} ", base + seq))),
            "a{} delivered: {}",
            base + seq,
            stdout(&out)
        );
    }
    for seq in 6..=10u64 {
        assert!(
            lines
                .iter()
                .any(|line| line.starts_with(&format!("m{seq} "))),
            "m{seq} delivered: {}",
            stdout(&out)
        );
    }
}

#[test]
fn real_iso_evcur_refused_report_reaches_wait_any_with_reason_code() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    let log = audit_log(&fx);
    for (action, reason, task) in [
        (
            "research.report_failed",
            "worktree_unconfirmed",
            "task_refused_a",
        ),
        (
            "worker.report_unregistered",
            "worker_complete_tip_missing",
            "task_refused_b",
        ),
    ] {
        let event = wefton_state_ports::audit::sanitize_audit_event(
            "agent:worker-1",
            action,
            &JsonValue::String(project.clone()),
            &JsonValue::String("turn-1".to_string()),
            &audit_data(&[
                ("reason", reason),
                ("detail", "fixture refusal"),
                ("taskId", task),
            ]),
            &wefton_foundation::redact::held_value_registry(),
        )
        .unwrap();
        log.append(&event, &mut |_| {}).unwrap();
    }
    for for_kind in ["any", "run"] {
        let cmd = wait_cmd(
            &fx,
            &[
                "--project",
                &project,
                "--actor",
                ACTOR,
                "--for",
                for_kind,
                "--since",
                "m0.a0.r0",
                "--timeout",
                "2",
                "--json",
            ],
        );
        let out = run(cmd, "wefton wait refused");
        assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
        let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(value["timeout"], serde_json::Value::Bool(false));
        let events = value["events"].as_array().unwrap();
        for (reason, task, en, zh) in [
            (
                "worktree_unconfirmed",
                "task_refused_a",
                "Confirm the assigned worktree and commit",
                "確認指派的工作區與提交",
            ),
            (
                "worker_complete_tip_missing",
                "task_refused_b",
                "Ask the worker to resend COMPLETE",
                "重送 COMPLETE 報告",
            ),
        ] {
            let hit = events.iter().find(|event| {
                event["kind"] == "task_blocked"
                    && event["text"]
                        .as_str()
                        .is_some_and(|text| text.contains(reason))
            });
            let Some(hit) = hit else {
                panic!("wait --for {for_kind} must surface {reason}: {value}");
            };
            let text = hit["text"].as_str().unwrap();
            for marker in [task, en, zh] {
                assert!(text.contains(marker), "wait names {marker}: {text}");
            }
        }
        let cursor = value["cursor"].as_str().unwrap().to_owned();
        let again = wait_cmd(
            &fx,
            &[
                "--project",
                &project,
                "--actor",
                ACTOR,
                "--for",
                for_kind,
                "--since",
                &cursor,
                "--timeout",
                "1",
                "--json",
            ],
        );
        let rerun = run(again, "wefton wait refused redelivery");
        assert_eq!(rerun.status.code(), Some(3), "stderr: {}", stderr(&rerun));
        let again: serde_json::Value = serde_json::from_slice(&rerun.stdout).unwrap();
        assert_eq!(again["timeout"], serde_json::Value::Bool(true));
        assert_eq!(again["events"], serde_json::Value::Array(Vec::new()));
    }
}
