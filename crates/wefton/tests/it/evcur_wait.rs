#![cfg(target_os = "linux")]

#[path = "support/audit_watch.rs"]
mod audit_watch;
use audit_watch::AuditWatch;
#[path = "support/evcur_helpers.rs"]
mod evcur_helpers;

#[path = "support/evcur_agent_secrets.rs"]
mod agent_secrets;

use evcur_helpers::*;
use std::collections::BTreeMap;
use std::process::Stdio;
use std::time::{Duration, Instant};
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::audit::AuditPort;
use wefton_state_ports::store::StorePort;

#[test]
fn real_iso_evcur_no_since_starts_at_heads() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    seed_message(&fx, &project, 1, "worker-1", "worker-2", "steady hello");
    let cmd = wait_cmd(
        &fx,
        &["--project", &project, "--actor", ACTOR, "--timeout", "1"],
    );
    let out = run(cmd, "wefton wait");
    assert_eq!(out.status.code(), Some(3), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out).lines().next(), Some("no events"));
    assert!(
        next_cursor(&out).starts_with("m1."),
        "cursor: {}",
        stdout(&out)
    );
}

// The standard harness waits on the child's exit fd on Linux. These
// commands need no mid-wait observer, and assert on stdout and exit.
fn wait_output(mut command: std::process::Command, label: &str) -> std::process::Output {
    crate::harness::ext::run_command_timeout(&mut command, TIMEOUT).expect(label)
}

// Independent cursor probes read the same fixed heads. Wait for both
// real CLI timeouts together, without advancing the clock or the data.
fn paired_waits([first, second]: [std::process::Command; 2]) -> [std::process::Output; 2] {
    std::thread::scope(|scope| {
        let left = scope.spawn(|| wait_output(first, "first wait"));
        let right = wait_output(second, "second wait");
        [left.join().unwrap(), right]
    })
}

#[test]
fn real_iso_evcur_valid_and_bare_since_accepted() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    seed_message(&fx, &project, 1, "worker-1", "worker-2", "steady hello");
    let bare = wait_cmd(
        &fx,
        &[
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--since",
            "1",
            "--timeout",
            "1",
        ],
    );
    let head = format!("m1.a{}.r0", audit_head(&fx.data));
    let printed = wait_cmd(
        &fx,
        &[
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--since",
            &head,
            "--timeout",
            "1",
        ],
    );
    for out in paired_waits([bare, printed]) {
        assert_eq!(out.status.code(), Some(3), "stderr: {}", stderr(&out));
        assert_eq!(stdout(&out).lines().next(), Some("no events"));
    }
}

#[test]
fn real_iso_r5_open_unreadable_cursor_refused() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    seed_message(&fx, &project, 1, "worker-1", "worker-2", "steady hello");
    // A cursor in the wrong form is refused with
    // `wait_cursor_invalid`, on the command and the tool alike. Only a
    // well-formed cursor past the heads is reset to the head.
    let long = format!("m1.a2.r3.o{}", "ab".repeat(3000));
    let raws: Vec<String> = [
        " ",
        "m1",
        "m1.a2",
        "m1.a2.r3.x4",
        "a2.r3",
        "r3",
        "m01.a2.r3",
        "m+1.a2.r3",
        "m18446744073709551616.a0.r0",
        "m1.a2.r3 ",
        "M1.a2.r3",
        "m-1.a2.r3",
        "m1..r3",
    ]
    .into_iter()
    .map(str::to_owned)
    .chain(std::iter::once(long))
    .collect();
    for raw in &raws {
        let cmd = wait_cmd(
            &fx,
            &[
                "--project",
                &project,
                "--actor",
                ACTOR,
                "--since",
                raw,
                "--timeout",
                "1",
            ],
        );
        let out = run(cmd, "wefton wait unreadable since");
        assert_ne!(
            out.status.code(),
            Some(0),
            "since {raw:?}: refused, {}",
            stderr(&out)
        );
        assert!(
            stderr(&out).contains("wait_cursor_invalid"),
            "since {raw:?}: {}",
            stderr(&out)
        );
        assert!(
            !stdout(&out).contains("next --since"),
            "no cursor is printed: {raw:?}: {}",
            stdout(&out)
        );
    }
}

#[test]
fn real_iso_r5_open_ahead_cursor_proceeds_from_head() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    seed_message(&fx, &project, 1, "worker-1", "worker-2", "steady hello");
    // A well-formed cursor past the heads is reset to
    // the head, and the answer says so. Never refused.
    let cmd = wait_cmd(
        &fx,
        &[
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--since",
            "m9.a0.r0",
            "--timeout",
            "1",
        ],
    );
    let out = run(cmd, "wefton wait ahead cursor");
    assert_eq!(out.status.code(), Some(3), "stderr: {}", stderr(&out));
    assert!(
        !stderr(&out).contains("wait_cursor_ahead"),
        "never refused: {}",
        stderr(&out)
    );
    assert!(
        stderr(&out).contains("restarted from the head"),
        "the answer says the cursor was reset: {}",
        stderr(&out)
    );
    assert_eq!(stdout(&out).lines().next(), Some("no events"));
    assert!(
        next_cursor(&out).starts_with("m1.a"),
        "from the head: {}",
        stdout(&out)
    );
}

#[test]
fn real_iso_evcur_missing_data_dir_not_created() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let missing = fx.data.join("nope-missing");
    let mut command = crate::harness::ext::wefton_command();
    command
        .env("WEFTON_ACTOR", ACTOR)
        .env_remove("WEFTON_AGENT_ID")
        .arg("wait")
        .args([
            "--project",
            "project_missing",
            "--actor",
            ACTOR,
            "--timeout",
            "1",
        ])
        .arg("--data-dir")
        .arg(&missing);
    let out = run(command, "wefton wait missing data dir");
    assert_eq!(out.status.code(), Some(1), "stderr: {}", stderr(&out));
    assert!(!missing.exists(), "data dir must not be created");
}

#[test]
fn real_iso_evcur_wait_reports_only_requested_project() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    let other_project = "project_0000000000000000000000000000feed";
    let root_store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: fx.data.clone(),
            lock_timeout: std::time::Duration::from_secs(2),
            max_cache_bytes: 0,
        });
    root_store
        .insert(
            "projects",
            &wefton_state_ports::store::InsertRecord {
                id: other_project.into(),
                fields: BTreeMap::from([("name".into(), JsonValue::String("other".into()))]),
            },
        )
        .unwrap();
    let since = format!("m0.a{}.r0", audit_head(&fx.data));
    seed_audit(
        &fx,
        other_project,
        "task.report",
        audit_data(&[("taskId", "other-task"), ("agentId", "worker-1")]),
    );

    let cmd = wait_cmd(
        &fx,
        &[
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--since",
            &since,
            "--timeout",
            "1",
        ],
    );
    let out = run(cmd, "wefton wait project reports");
    assert_eq!(
        out.status.code(),
        Some(3),
        "{}{}",
        stdout(&out),
        stderr(&out)
    );
    assert_eq!(stdout(&out).lines().next(), Some("no events"));
}

fn seed_kind_set(fixture: &Fixture, project: &str) -> (u64, u64, u64) {
    seed_message(fixture, project, 1, "worker-1", "worker-2", "steady hello");
    let base = audit_head(&fixture.data);
    seed_audit(
        fixture,
        project,
        "task.report",
        audit_data(&[("taskId", "t1"), ("agentId", "worker-1")]),
    );
    seed_audit(
        fixture,
        project,
        "task.worker_blocked",
        audit_data(&[("taskId", "t2"), ("agentId", "worker-1")]),
    );
    seed_audit(
        fixture,
        project,
        "directive.task_failed",
        audit_data(&[("taskId", "t3"), ("to", "FAILED"), ("agentId", "worker-1")]),
    );
    seed_audit(
        fixture,
        project,
        "runner.escalated",
        audit_data(&[("reason", "stalled"), ("agentId", "worker-1")]),
    );
    seed_audit(
        fixture,
        project,
        "usage.alert",
        audit_data(&[("text", "quota low"), ("agentId", "worker-1")]),
    );
    seed_run(
        fixture,
        project,
        "run-1",
        "worker-1",
        "completed",
        "2026-01-01T00:00:05.000Z",
    );
    seed_run(
        fixture,
        project,
        "run-2",
        "worker-1",
        "failed",
        "2026-01-01T00:00:06.000Z",
    );
    (1, base + 5, 1767225606000)
}

#[test]
fn real_iso_evcur_wait_returns_one_event_per_kind() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    let (m, a, r) = seed_kind_set(&fx, &project);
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
        ],
    );
    let out = run(cmd, "wefton wait any");
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let lines: Vec<_> = stdout_lines(&out)
        .into_iter()
        .filter(|s| {
            s.starts_with("next --since ")
                || s.split_once(' ').is_some_and(|(id, _)| {
                    id.starts_with(['m', 'a', 'r']) && id[1..].parse::<u64>().is_ok()
                })
        })
        .collect();
    assert_eq!(lines.len(), 9, "stdout: {}", stdout(&out));
    let kinds: Vec<&str> = lines[..8]
        .iter()
        .map(|line| line.split_whitespace().nth(1).unwrap_or("?"))
        .collect();
    for kind in [
        "message",
        "usage_alert",
        "task_reported",
        "task_blocked",
        "task_failed",
        "escalation",
        "run_done",
        "run_failed",
    ] {
        assert_eq!(
            kinds.iter().filter(|seen| **seen == kind).count(),
            1,
            "one {kind}: {}",
            stdout(&out)
        );
    }
    assert_eq!(lines[0], "m1 message worker-1");
    assert!(stdout(&out).contains("\n| INFO: steady hello\n"));
    assert!(
        lines[1].starts_with("r1767225605000 run_done "),
        "{}",
        lines[1]
    );
    assert!(
        lines[2].starts_with("r1767225606000 run_failed "),
        "{}",
        lines[2]
    );
    assert_eq!(
        lines[8],
        format!("next --since m{m}.a{a}.r{r}"),
        "cursor: {}",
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
            "message",
            "--since",
            "m0.a0.r0",
            "--timeout",
            "1",
        ],
    );
    let out = run(cmd, "wefton wait message");
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let lines = stdout_lines(&out);
    assert_eq!(lines.len(), 3, "stdout: {}", stdout(&out));
    assert!(lines[1].starts_with("| "));
    assert_eq!(lines[0], "m1 message worker-1");
    assert!(stdout(&out).contains("\n| INFO: steady hello\n"));
}

fn seed_run_attempt_row(
    fx: &Fixture,
    project: &str,
    attempt: &str,
    kind: &str,
    result: &str,
    at: &str,
) {
    let JsonValue::Object(mut fields) = audit_data(&[
        ("runId", "run-1"),
        ("projectId", project),
        ("agentId", "worker-1"),
        ("sessionId", "session-1"),
        ("attemptId", attempt),
        ("kind", kind),
        ("result", result),
        ("at", at),
    ]) else {
        unreachable!("audit_data returns an object")
    };
    if result == "completed" {
        fields.insert(
            "exitCode".into(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(0)),
        );
    }
    project_store(fx, project)
        .insert(
            "host-run-records",
            &wefton_state_ports::store::InsertRecord {
                id: format!("{attempt}-{kind}"),
                fields,
            },
        )
        .unwrap();
}

#[test]
fn real_iso_evcur_wait_reports_the_latest_run_attempt() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    seed_run_attempt_row(
        &fx,
        &project,
        "attempt-1",
        "native-rpc",
        "failed",
        "2026-01-01T00:00:05.000Z",
    );
    seed_run_attempt_row(
        &fx,
        &project,
        "attempt-2",
        "native-rpc",
        "completed",
        "2026-01-01T00:00:06.000Z",
    );
    seed_run_attempt_row(
        &fx,
        &project,
        "attempt-1",
        "cleanup",
        "verified_stopped",
        "2026-01-01T00:00:07.000Z",
    );
    let cmd = wait_cmd(
        &fx,
        &[
            "--project",
            &project,
            "--for",
            "run",
            "--since",
            "m0.a0.r0",
            "--timeout",
            "1",
        ],
    );
    let out = run(cmd, "wefton wait successful retry");
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        stdout(&out).lines().next(),
        Some("r1767225606000 run_done worker-1 run run-1 done exit 0")
    );
}

#[test]
fn real_iso_evcur_wait_does_not_repeat_run_end_after_cleanup() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    seed_run_attempt_row(
        &fx,
        &project,
        "attempt-1",
        "native-rpc",
        "completed",
        "2026-01-01T00:00:05.000Z",
    );
    let wait_for = |since: &str| {
        let cmd = wait_cmd(
            &fx,
            &[
                "--project",
                &project,
                "--for",
                "run",
                "--since",
                since,
                "--timeout",
                "1",
            ],
        );
        run(cmd, "wefton wait run completion")
    };
    let first = wait_for("m0.a0.r0");
    assert_eq!(first.status.code(), Some(0), "{}", stderr(&first));
    let cursor = next_cursor(&first);
    assert!(cursor.ends_with(".r1767225605000"));
    seed_run_attempt_row(
        &fx,
        &project,
        "attempt-1",
        "cleanup",
        "verified_stopped",
        "2026-01-01T00:00:06.000Z",
    );
    seed_run(
        &fx,
        &project,
        "run-2",
        "worker-1",
        "completed",
        "2026-01-01T00:00:07.000Z",
    );
    let after_cleanup = wait_for(&cursor);
    assert_eq!(
        after_cleanup.status.code(),
        Some(0),
        "{}",
        stderr(&after_cleanup)
    );
    assert_eq!(
        stdout_lines(&after_cleanup),
        [
            "r1767225607000 run_done worker-1 run run-2 done exit 0",
            "next --since m0.a0.r1767225607000",
        ]
    );
}

#[test]
fn real_iso_evcur_poll_step_never_passes_deadline() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);

    let cmd = wait_cmd(
        &fx,
        &["--project", &project, "--actor", ACTOR, "--timeout", "1"],
    );
    let start = Instant::now();
    let out = run(cmd, "wefton wait empty deadline");
    let idle = start.elapsed();
    assert_eq!(out.status.code(), Some(3), "stderr: {}", stderr(&out));
    assert!(
        idle >= Duration::from_secs(1),
        "idle wait cut short: {idle:?}"
    );
    assert!(
        idle < Duration::from_secs(60),
        "idle wait exceeded its generous bound: {idle:?}"
    );
    let cmd = wait_cmd(
        &fx,
        &["--project", &project, "--actor", ACTOR, "--timeout", "90"],
    );
    let start = Instant::now();
    let watch = AuditWatch::new(&fx.data);
    let out = run_observed(cmd, "wefton wait deadline", TIMEOUT, |child| {
        watch.wait(child, false, start + Duration::from_secs(60));
        seed_message(&fx, &project, 1, "worker-1", "worker-2", "late hello");
    });
    let elapsed = start.elapsed();
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert!(
        stdout(&out)
            .lines()
            .any(|line| line.starts_with("m1 message ")),
        "stdout: {}",
        stdout(&out)
    );
    assert!(
        elapsed < Duration::from_secs(120),
        "event wait exceeded its generous bound: {elapsed:?}"
    );
}

#[test]
fn real_iso_evcur_timeout_exit3_cursor_unchanged() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    seed_message(&fx, &project, 1, "worker-1", "worker-2", "steady hello");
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
    let first = run(cmd, "wefton wait deliver");
    assert_eq!(first.status.code(), Some(0), "stderr: {}", stderr(&first));
    let cursor = next_cursor(&first);
    assert!(cursor.starts_with("m1."), "cursor: {cursor}");
    let cmd = wait_cmd(
        &fx,
        &[
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--since",
            &cursor,
            "--timeout",
            "1",
        ],
    );
    let out = run(cmd, "wefton wait timeout");
    assert_eq!(out.status.code(), Some(3), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out).lines().next(), Some("no events"));
    assert_eq!(next_cursor(&out), cursor, "cursor unchanged on timeout");
}

#[test]
fn real_iso_evcur_read_failure_exit1_no_events() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    seed_message(&fx, &project, 1, "worker-1", "worker-2", "steady hello");
    use std::os::unix::fs::PermissionsExt;
    let audit = fx.data.join("audit.log");
    let before = audit_head(&fx.data);
    std::fs::set_permissions(&audit, std::fs::Permissions::from_mode(0o000)).unwrap();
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
    let out = run(cmd, "wefton wait unreadable audit");
    std::fs::set_permissions(&audit, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(out.status.code(), Some(1), "stdout: {}", stdout(&out));
    assert!(stdout(&out).is_empty(), "stdout: {}", stdout(&out));
    assert!(!stderr(&out).is_empty(), "stderr names the failure");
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
    let rerun = run(cmd, "wefton wait audit restored");
    assert_eq!(rerun.status.code(), Some(0), "stderr: {}", stderr(&rerun));
    assert!(
        stdout(&rerun)
            .lines()
            .any(|line| line.starts_with("m1 message ")),
        "cursor still valid: {}",
        stdout(&rerun)
    );
    assert_eq!(audit_head(&fx.data), before, "no audit rows written");
}

include!("evcur_wait/rotation.rs");

#[test]
fn real_iso_evcur_wait_resumes_cursor_after_latest_message_archived() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    let store = project_store(&fx, &project);
    seed_message(&fx, &project, 1, "worker-1", "worker-2", "archived hello");
    store
        .insert(
            "message-sequences",
            &wefton_state_ports::store::InsertRecord {
                id: project.clone(),
                fields: BTreeMap::from([(
                    "seq".into(),
                    JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
                )]),
            },
        )
        .unwrap();
    let wait_for = |since: &str| {
        let cmd = wait_cmd(
            &fx,
            &["--project", &project, "--since", since, "--timeout", "1"],
        );
        run(cmd, "wefton wait around archive")
    };
    let first = wait_for("m0.a0.r0");
    assert_eq!(first.status.code(), Some(0), "{}", stderr(&first));
    let cursor = next_cursor(&first);
    assert!(cursor.starts_with("m1."), "{cursor}");
    store
        .archive_and_prune("messages", "messages-archive", &|_| true, &mut |row| {
            Ok(wefton_state_ports::store::InsertRecord {
                id: row.id.clone(),
                fields: row.fields.clone(),
            })
        })
        .unwrap();
    assert!(store.list("messages", &|_| true).unwrap().is_empty());
    assert!(store.get("messages-archive", "msg-1").unwrap().is_some());
    let seq = seed_audit(
        &fx,
        &project,
        "task.report",
        audit_data(&[("taskId", "new-task"), ("agentId", "worker-1")]),
    );
    let after_archive = wait_for(&cursor);
    assert_eq!(
        after_archive.status.code(),
        Some(0),
        "{}",
        stderr(&after_archive)
    );
    assert!(stdout(&after_archive).contains("task new-task REPORTED"));
    assert_eq!(next_cursor(&after_archive), format!("m1.a{seq}.r0"));
}

#[test]
fn real_iso_evcur_wait_resumes_cursor_after_archive_without_counter() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    let store = project_store(&fx, &project);
    seed_message(&fx, &project, 1, "worker-1", "worker-2", "legacy hello");
    let wait_for = |since: &str| {
        let cmd = wait_cmd(
            &fx,
            &["--project", &project, "--since", since, "--timeout", "1"],
        );
        run(cmd, "wefton wait around legacy archive")
    };
    let first = wait_for("m0.a0.r0");
    assert_eq!(first.status.code(), Some(0), "{}", stderr(&first));
    let cursor = next_cursor(&first);
    assert!(cursor.starts_with("m1."), "{cursor}");
    store
        .archive_and_prune("messages", "messages-archive", &|_| true, &mut |row| {
            Ok(wefton_state_ports::store::InsertRecord {
                id: row.id.clone(),
                fields: row.fields.clone(),
            })
        })
        .unwrap();
    assert!(store.list("messages", &|_| true).unwrap().is_empty());
    let seq = seed_audit(
        &fx,
        &project,
        "task.report",
        audit_data(&[("taskId", "legacy-task"), ("agentId", "worker-1")]),
    );
    let after_archive = wait_for(&cursor);
    assert_eq!(
        after_archive.status.code(),
        Some(0),
        "{}",
        stderr(&after_archive)
    );
    assert!(stdout(&after_archive).contains("task legacy-task REPORTED"));
    assert_eq!(next_cursor(&after_archive), format!("m1.a{seq}.r0"));
}

#[test]
fn real_iso_evcur_event_at_restart_instant_delivered_once() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    seed_message(&fx, &project, 5, "worker-1", "worker-2", "fifth hello");
    let cmd = wait_cmd(
        &fx,
        &[
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--since",
            "m4.a0.r0",
            "--timeout",
            "1",
        ],
    );
    let first = run(cmd, "wefton wait first");
    assert_eq!(first.status.code(), Some(0), "stderr: {}", stderr(&first));
    let cursor = next_cursor(&first);
    assert!(cursor.starts_with("m5."), "cursor: {cursor}");
    seed_message(&fx, &project, 6, "worker-1", "worker-2", "sixth hello");
    let cmd = wait_cmd(
        &fx,
        &[
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--since",
            &cursor,
            "--timeout",
            "1",
        ],
    );
    let out = run(cmd, "wefton wait second");
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let lines = stdout_lines(&out);
    assert_eq!(lines.len(), 3, "stdout: {}", stdout(&out));
    assert!(lines[1].starts_with("| "));
    assert!(lines[0].starts_with("m6 message "), "{}", lines[0]);
    assert!(
        lines[2].starts_with("next --since m6."),
        "cursor M equals the delivered seq: {}",
        lines[1]
    );
}

#[test]
fn real_iso_evcur_kill_between_deliver_and_rearm_loses_nothing() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    seed_message(&fx, &project, 5, "worker-1", "worker-2", "fifth hello");
    let cmd = wait_cmd(
        &fx,
        &[
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--since",
            "m4.a0.r0",
            "--timeout",
            "1",
        ],
    );
    let first = run(cmd, "wefton wait deliver");
    assert_eq!(first.status.code(), Some(0), "stderr: {}", stderr(&first));
    let cursor = next_cursor(&first);
    assert!(cursor.starts_with("m5."), "cursor: {cursor}");
    let cmd = wait_cmd(
        &fx,
        &[
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--since",
            "m4.a0.r0",
            "--timeout",
            "1",
        ],
    );
    let out = run(cmd, "wefton wait redeliver");
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let lines = stdout_lines(&out);
    assert_eq!(lines.len(), 3, "stdout: {}", stdout(&out));
    assert!(lines[1].starts_with("| "));
    assert!(lines[0].starts_with("m5 message "), "{}", lines[0]);
    assert_eq!(next_cursor(&out), cursor, "same seqs, same cursor");
    let cmd = wait_cmd(
        &fx,
        &[
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--since",
            &cursor,
            "--timeout",
            "1",
        ],
    );
    let third = run(cmd, "wefton wait third");
    assert_eq!(third.status.code(), Some(3), "stderr: {}", stderr(&third));
    assert_eq!(stdout(&third).lines().next(), Some("no events"));
}

#[test]
fn real_iso_evcur_killed_waiter_writes_nothing() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    let before = audit_head(&fx.data);
    let messages_before: Vec<String> = project_store(&fx, &project)
        .list("messages", &|_| true)
        .unwrap()
        .into_iter()
        .map(|row| row.id)
        .collect();
    let mut spawn = wait_cmd(
        &fx,
        &["--project", &project, "--actor", ACTOR, "--timeout", "120"],
    );
    spawn.stdout(Stdio::piped()).stderr(Stdio::piped());
    let watch = AuditWatch::new(&fx.data);
    let mut child =
        wefton_process::test_guard::ChildGuard::spawn(&mut spawn).expect("spawn wefton wait");
    watch.wait(&mut child, false, Instant::now() + Duration::from_secs(60));
    child.kill().expect("kill waiter");
    let killed = child.wait_with_output().expect("reap waiter");
    assert!(
        killed.stdout.is_empty(),
        "killed waiter wrote: {}",
        String::from_utf8_lossy(&killed.stdout)
    );
    assert_eq!(audit_head(&fx.data), before, "audit unchanged");
    let messages_after: Vec<String> = project_store(&fx, &project)
        .list("messages", &|_| true)
        .unwrap()
        .into_iter()
        .map(|row| row.id)
        .collect();
    assert_eq!(messages_before, messages_after, "store unchanged");
    seed_message(&fx, &project, 7, "worker-1", "worker-2", "seventh hello");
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
    let out = run(cmd, "wefton wait after kill");
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let lines = stdout_lines(&out);
    assert_eq!(lines.len(), 3, "stdout: {}", stdout(&out));
    assert!(lines[1].starts_with("| "));
    assert!(lines[0].starts_with("m7 message "), "{}", lines[0]);
}

fn message_seq(row: &wefton_state_ports::store::StoredRecord) -> u64 {
    match row.fields.get("seq") {
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(v))) => *v,
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(v))) => {
            u64::try_from(*v).unwrap_or(u64::MAX)
        }
        _ => u64::MAX,
    }
}

fn seed_leader(fx: &evcur_helpers::Fixture, project: &str, leader: &str) {
    // The leader of record, seated and holding a live lease: the same
    // check `inbox` runs, so `wait` shows the leader its open list.
    use wefton_foundation::core_error::JsonNumber;
    use wefton_state_ports::store::InsertRecord;
    let store = project_store(fx, project);
    store
        .insert(
            "leader-record",
            &InsertRecord {
                id: project.to_owned(),
                fields: BTreeMap::from([(
                    "leaderId".to_string(),
                    JsonValue::String(leader.to_owned()),
                )]),
            },
        )
        .unwrap();
    store
        .insert(
            "agents",
            &InsertRecord {
                id: leader.to_owned(),
                fields: BTreeMap::from([
                    (
                        "projectId".to_string(),
                        JsonValue::String(project.to_owned()),
                    ),
                    ("role".to_string(), JsonValue::String("leader".into())),
                    ("status".to_string(), JsonValue::String("IDLE".into())),
                ]),
            },
        )
        .unwrap();
    store
        .insert(
            "leases",
            &InsertRecord {
                id: project.to_owned(),
                fields: BTreeMap::from([
                    ("holderId".to_string(), JsonValue::String(leader.to_owned())),
                    (
                        "expiresAt".to_string(),
                        JsonValue::String("2036-01-01T00:00:00.000Z".into()),
                    ),
                    (
                        "epoch".to_string(),
                        JsonValue::Number(JsonNumber::Unsigned(1)),
                    ),
                ]),
            },
        )
        .unwrap();
}

fn seed_blocked_task(
    fx: &evcur_helpers::Fixture,
    project: &str,
    task: &str,
    worker: &str,
    blocker: &str,
) {
    use wefton_state_ports::store::InsertRecord;
    project_store(fx, project)
        .insert(
            "tasks",
            &InsertRecord {
                id: task.to_owned(),
                fields: BTreeMap::from([
                    (
                        "projectId".to_string(),
                        JsonValue::String(project.to_owned()),
                    ),
                    ("state".to_string(), JsonValue::String("ASSIGNED".into())),
                    ("assignee".to_string(), JsonValue::String(worker.to_owned())),
                    ("blocked".to_string(), JsonValue::Bool(true)),
                    (
                        "lastBlocker".to_string(),
                        JsonValue::Object(BTreeMap::from([(
                            "text".to_string(),
                            JsonValue::String(blocker.to_owned()),
                        )])),
                    ),
                ]),
            },
        )
        .unwrap();
}

#[allow(clippy::too_many_arguments)]
fn seed_review_run(
    fx: &evcur_helpers::Fixture,
    project: &str,
    run: &str,
    reviewer: &str,
    request: &str,
    task: &str,
    verdict: &str,
    result: &str,
) {
    use wefton_state_ports::store::InsertRecord;
    seed_run(
        fx,
        project,
        run,
        reviewer,
        result,
        "2026-06-01T00:00:00.000Z",
    );
    let store = project_store(fx, project);
    store
        .insert(
            "runs",
            &InsertRecord {
                id: format!("ask-{reviewer}-review:{request}"),
                fields: BTreeMap::from([
                    ("runId".to_string(), JsonValue::String(run.to_owned())),
                    (
                        "requestMessageId".to_string(),
                        JsonValue::String(request.to_owned()),
                    ),
                    (
                        "agentId".to_string(),
                        JsonValue::String(reviewer.to_owned()),
                    ),
                ]),
            },
        )
        .unwrap();
    store
        .insert(
            "messages",
            &InsertRecord {
                id: request.to_owned(),
                fields: BTreeMap::from([
                    (
                        "project_id".to_string(),
                        JsonValue::String(project.to_owned()),
                    ),
                    ("task_id".to_string(), JsonValue::String(task.to_owned())),
                    (
                        "seq".to_string(),
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(0)),
                    ),
                ]),
            },
        )
        .unwrap();
    let digest = wefton_foundation::sha256_hex(request.as_bytes());
    store
        .insert(
            "review-records",
            &InsertRecord {
                id: format!("review_{}", &digest[..32]),
                fields: BTreeMap::from([
                    (
                        "reviewer_agent_id".to_string(),
                        JsonValue::String(reviewer.to_owned()),
                    ),
                    ("verdict".to_string(), JsonValue::String(verdict.to_owned())),
                ]),
            },
        )
        .unwrap();
}

fn seed_inbox_notice(
    fx: &evcur_helpers::Fixture,
    project: &str,
    id: &str,
    kind: &str,
    agent: &str,
    text: &str,
) {
    use wefton_state_ports::store::InsertRecord;
    let payload = serde_json::json!({
        "pending": [{"id": id, "kind": kind, "agent": agent, "text": text, "at_ms": 1u64}],
    });
    let store = project_store(fx, project);
    if let Some(row) = store.get("leader-inbox", project).unwrap() {
        store
            .update("leader-inbox", project, Some(row.version), &mut |current| {
                current.fields.insert(
                    "payload".to_string(),
                    JsonValue::String(payload.to_string()),
                );
                Ok(Some(current.clone()))
            })
            .unwrap();
        return;
    }
    store
        .insert(
            "leader-inbox",
            &InsertRecord {
                id: project.to_owned(),
                fields: BTreeMap::from([(
                    "payload".to_string(),
                    JsonValue::String(payload.to_string()),
                )]),
            },
        )
        .unwrap();
}

#[test]
fn real_iso_evcur_wait_skips_the_leader_s_own_messages() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    seed_leader(&fx, &project, "lead-1");
    seed_message(&fx, &project, 1, "lead-1", "worker-1", "do the thing");
    seed_message(&fx, &project, 2, "worker-1", "lead-1", "done the thing");
    let since = format!("m0.a{}.r0", audit_head(&fx.data));
    let cmd = wait_cmd(
        &fx,
        &[
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--since",
            &since,
            "--timeout",
            "1",
        ],
    );
    let out = run(cmd, "wefton wait skips own");
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let body = stdout(&out);
    assert!(
        !body.contains("do the thing"),
        "the leader's own send never wakes it: {body}"
    );
    assert!(
        body.contains("done the thing"),
        "the worker's reply still wakes it: {body}"
    );
}

#[test]
fn real_iso_evcur_wait_blocked_names_the_question_and_command() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    seed_blocked_task(
        &fx,
        &project,
        "task-blocked-1",
        "worker-1",
        "BLOCKER: run D alone, together, or not at all?",
    );
    let since = format!("m0.a{}.r0", audit_head(&fx.data));
    seed_audit(
        &fx,
        &project,
        "task.worker_blocked",
        audit_data(&[("taskId", "task-blocked-1")]),
    );
    let cmd = wait_cmd(
        &fx,
        &[
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--since",
            &since,
            "--timeout",
            "1",
        ],
    );
    let out = run(cmd, "wefton wait blocked");
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let body = stdout(&out);
    assert!(
        body.contains("run D alone"),
        "the question is shown: {body}"
    );
    assert!(
        body.contains("wefton message send worker-1") && body.contains("--task task-blocked-1"),
        "the exact answer command is shown: {body}"
    );
}

#[test]
fn real_iso_evcur_wait_run_done_names_the_review_verdict() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let main = git(&fx.repo, &["rev-parse", "HEAD"]);
    git(&fx.repo, &["update-ref", "refs/heads/main", &main]);
    let project = open_project(&fx);
    seed_review_run(
        &fx,
        &project,
        "run-review-1",
        "reviewer-1",
        "req-review-1",
        "task-review-1",
        "PASS",
        "completed",
    );
    let since = format!("m0.a{}.r0", audit_head(&fx.data));
    let cmd = wait_cmd(
        &fx,
        &[
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--since",
            &since,
            "--timeout",
            "1",
        ],
    );
    let out = run(cmd, "wefton wait verdict");
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let body = stdout(&out);
    assert!(
        body.contains("run-review-1") && body.contains("PASS") && body.contains("task-review-1"),
        "run_done carries the verdict: {body}"
    );
    assert!(
        body.contains("wefton review promote")
            && body.contains(&format!("--expect-main {main}"))
            && body.contains("--task task-review-1"),
        "run_done names promote for a PASS, like inbox and status: {body}"
    );
}

#[test]
fn real_iso_livefinde_old_run_distinguishes_present_review() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    seed_review_run(
        &fx,
        &project,
        "run-old",
        "reviewer-1",
        "req-old",
        "task-current",
        "PASS",
        "completed",
    );
    let store = project_store(&fx, &project);
    store
        .insert(
            "tasks",
            &wefton_state_ports::store::InsertRecord {
                id: "task-current".into(),
                fields: BTreeMap::from([
                    ("projectId".into(), JsonValue::String(project.clone())),
                    ("state".into(), JsonValue::String("REPORTED".into())),
                    ("assignee".into(), JsonValue::String("worker-1".into())),
                    (
                        "reviewerAgentId".into(),
                        JsonValue::String("reviewer-2".into()),
                    ),
                    (
                        "reviewRequestMessageId".into(),
                        JsonValue::String("req-current".into()),
                    ),
                ]),
            },
        )
        .unwrap();
    let digest = wefton_foundation::sha256_hex(b"req-current");
    store
        .insert(
            "review-records",
            &wefton_state_ports::store::InsertRecord {
                id: format!("review_{}", &digest[..32]),
                fields: BTreeMap::from([
                    (
                        "reviewerAgentId".into(),
                        JsonValue::String("reviewer-2".into()),
                    ),
                    ("verdict".into(), JsonValue::String("FAIL".into())),
                ]),
            },
        )
        .unwrap();
    let since = format!("m0.a{}.r0", audit_head(&fx.data));
    let out = run(
        wait_cmd(
            &fx,
            &[
                "--project",
                &project,
                "--actor",
                ACTOR,
                "--since",
                &since,
                "--timeout",
                "1",
            ],
        ),
        "wefton wait old review",
    );
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let body = stdout(&out);
    assert!(
        body.contains("earlier review PASS") && body.contains("review FAIL"),
        "old and current verdicts must be distinguished: {body}"
    );
}

#[test]
fn real_iso_evcur_wait_answer_pass_closes_from_run_and_audit() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let main = git(&fx.repo, &["rev-parse", "HEAD"]);
    git(&fx.repo, &["update-ref", "refs/heads/main", &main]);
    let project = open_project(&fx);
    let store = project_store(&fx, &project);
    for (id, state) in [
        ("answer-run", "REPORTED"),
        ("answer-audit", "REPORTED"),
        ("answer-skip", "REPORTED"),
        ("answer-saved", "DONE"),
    ] {
        let mut row = serde_json::json!({
            "projectId": project, "state": state, "answerNoChange": true, "tip": null, "reportRevision": 1, "tier": "T2",
        });
        if id == "answer-skip" {
            row["reportDeliveries"] =
                serde_json::json!({"1": {"tier":"T2", "reviewSkip":"review mode off"}});
        } else {
            row["reviews"] = serde_json::json!([{"id":format!("review-{id}"),"verdict":"PASS","reviewerAgentId":"reviewer","reportRevision":1}]);
        }
        let JsonValue::Object(fields) =
            wefton_storage::st_state_files::parse_json_text(&row.to_string()).unwrap()
        else {
            unreachable!()
        };
        store
            .insert(
                "tasks",
                &wefton_state_ports::store::InsertRecord {
                    id: id.into(),
                    fields,
                },
            )
            .unwrap();
    }
    seed_review_run(
        &fx,
        &project,
        "run-answer",
        "reviewer",
        "req-answer",
        "answer-run",
        "PASS",
        "completed",
    );
    let since = format!("m0.a{}.r0", audit_head(&fx.data));
    seed_audit(
        &fx,
        &project,
        "task.review",
        audit_data(&[("taskId", "answer-skip")]),
    );
    for id in ["answer-audit", "answer-saved"] {
        seed_audit(
            &fx,
            &project,
            "task.review",
            audit_data(&[
                ("taskId", id),
                ("verdict", "PASS"),
                ("reviewerAgentId", "reviewer"),
            ]),
        );
    }
    let cmd = wait_cmd(
        &fx,
        &[
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--since",
            &since,
            "--timeout",
            "1",
        ],
    );
    let out = run(cmd, "wefton wait answer verdicts");
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let body = stdout(&out);
    assert!(!body.contains("review promote"), "{body}");
    // The action belongs to the event immediately above it. An unrelated
    // open task carrying the same command must not satisfy this check.
    for (event, id, evidence) in [
        ("run_done", "answer-run", "PASS"),
        ("task_reported", "answer-audit", "PASS"),
        ("task_reported", "answer-skip", "review mode off"),
    ] {
        let command = format!("Next: `wefton task close {id} --project {project} --actor {ACTOR}");
        assert!(
            body.lines().zip(body.lines().skip(1)).any(|(line, next)| {
                line.contains(event)
                    && line.contains(id)
                    && line.contains(evidence)
                    && next.starts_with(&command)
            }),
            "{body}"
        );
    }
    assert!(
        body.lines().any(|line| line.contains("answer-saved")
            && line.contains("answer saved")
            && !line.contains("task close")),
        "{body}"
    );
}

#[test]
fn real_iso_evcur_wait_human_hears_the_leader_inbox() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    seed_leader(&fx, &project, "lead-1");
    seed_inbox_notice(
        &fx,
        &project,
        "turn-not-started:worker-9:msg-9:1:ab",
        "turn_not_started",
        "worker-9",
        "message msg-9 to worker-9 is still waiting, nothing was sent: spawn failed",
    );
    let cmd = wait_cmd(
        &fx,
        &["--project", &project, "--actor", ACTOR, "--timeout", "1"],
    );
    let out = run(cmd, "wefton wait inbox");
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let body = stdout(&out);
    assert!(
        body.contains("spawn failed"),
        "a human operator hears the leader's office: {body}"
    );
}

#[test]
fn real_iso_evcur_wait_review_without_run_names_the_verdict_and_next() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let main = git(&fx.repo, &["rev-parse", "HEAD"]);
    git(&fx.repo, &["update-ref", "refs/heads/main", &main]);
    let project = open_project(&fx);
    project_store(&fx, &project)
        .insert(
            "tasks",
            &wefton_state_ports::store::InsertRecord {
                id: "task-review-fail".to_owned(),
                fields: BTreeMap::from([
                    ("projectId".to_string(), JsonValue::String(project.clone())),
                    ("state".to_string(), JsonValue::String("REPORTED".into())),
                    ("assignee".to_string(), JsonValue::String("worker-2".into())),
                    (
                        "reviewerAgentId".to_string(),
                        JsonValue::String("reviewer-1".into()),
                    ),
                    (
                        "reviewRequestMessageId".to_string(),
                        JsonValue::String("req-norun-fail".into()),
                    ),
                ]),
            },
        )
        .unwrap();
    // A recorded verdict lives in the task's review state, not only in
    // the audit record: the event text reads the present state.
    let digest = wefton_foundation::sha256_hex("req-norun-fail".as_bytes());
    project_store(&fx, &project)
        .insert(
            "review-records",
            &wefton_state_ports::store::InsertRecord {
                id: format!("review_{}", &digest[..32]),
                fields: BTreeMap::from([
                    (
                        "reviewerAgentId".to_string(),
                        JsonValue::String("reviewer-1".into()),
                    ),
                    ("verdict".to_string(), JsonValue::String("FAIL".into())),
                ]),
            },
        )
        .unwrap();
    let since = format!("m0.a{}.r0", audit_head(&fx.data));
    seed_audit(
        &fx,
        &project,
        "task.review",
        audit_data(&[
            ("taskId", "task-review-pass"),
            ("verdict", "PASS"),
            ("reviewerAgentId", "reviewer-1"),
            ("requestMessageId", "req-norun-pass"),
        ]),
    );
    seed_audit(
        &fx,
        &project,
        "task.review",
        audit_data(&[
            ("taskId", "task-review-fail"),
            ("verdict", "FAIL"),
            ("reviewerAgentId", "reviewer-1"),
            ("requestMessageId", "req-norun-fail"),
        ]),
    );
    let cmd = wait_cmd(
        &fx,
        &[
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--since",
            &since,
            "--timeout",
            "1",
        ],
    );
    let out = run(cmd, "wefton wait verdict");
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let body = stdout(&out);
    assert!(
        body.contains("task task-review-pass REPORTED, review PASS")
            && body.contains("wefton review promote")
            && body.contains(&format!("--expect-main {main}"))
            && body.contains("--task task-review-pass"),
        "a PASS without a run names promote: {body}"
    );
    assert!(
        body.contains("task task-review-fail REPORTED, review FAIL")
            && body.contains("wefton task hand-over task-review-fail --agent worker-2"),
        "a FAIL without a run names the reopening hand-over: {body}"
    );
}

#[test]
fn real_iso_evcur_wait_review_with_run_reports_once() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    seed_review_run(
        &fx,
        &project,
        "run-dedup-1",
        "reviewer-1",
        "req-dedup-1",
        "task-dedup-1",
        "PASS",
        "completed",
    );
    let digest = wefton_foundation::sha256_hex(b"req-dedup-1");
    project_store(&fx, &project)
        .update(
            "review-records",
            &format!("review_{}", &digest[..32]),
            None,
            &mut |row| {
                row.fields.insert(
                    "summary".into(),
                    JsonValue::String("Verified the six labels".into()),
                );
                Ok(Some(row.clone()))
            },
        )
        .unwrap();
    let since = format!("m0.a{}.r0", audit_head(&fx.data));
    seed_audit(
        &fx,
        &project,
        "task.review",
        audit_data(&[
            ("taskId", "task-dedup-1"),
            ("verdict", "PASS"),
            ("reviewerAgentId", "reviewer-1"),
            ("requestMessageId", "req-dedup-1"),
        ]),
    );
    let cmd = wait_cmd(
        &fx,
        &[
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--since",
            &since,
            "--timeout",
            "1",
        ],
    );
    let out = run(cmd, "wefton wait verdict dedup");
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let body = stdout(&out);
    assert!(
        body.contains("run-dedup-1") && body.contains("review PASS"),
        "run_done names the verdict: {body}"
    );
    assert_eq!(body.matches("Verified the six labels").count(), 1, "{body}");
    assert_eq!(
        body.match_indices("review PASS").count(),
        1,
        "one verdict, one line: {body}"
    );
}

#[test]
fn real_iso_evcur_wait_blocked_command_survives_real_length_ids() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    let task = format!("task_{}", "b".repeat(32));
    let worker = format!("agent_{}", "c".repeat(32));
    let question = format!(
        "QUESTION: {}",
        "which numbers should report.sh print? ".repeat(3)
    );
    let question: String = question.chars().take(120).collect();
    seed_blocked_task(&fx, &project, &task, &worker, &question);
    let since = format!("m0.a{}.r0", audit_head(&fx.data));
    seed_audit(
        &fx,
        &project,
        "task.worker_blocked",
        audit_data(&[("taskId", task.as_str()), ("agentId", worker.as_str())]),
    );
    let cmd = wait_cmd(
        &fx,
        &[
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--since",
            &since,
            "--timeout",
            "1",
        ],
    );
    let out = run(cmd, "wefton wait blocked long ids");
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let body = stdout(&out);
    let command = format!(
        "wefton message send {worker} \"<answer>\" --task {task} --project {project} --actor {ACTOR}"
    );
    assert!(
        body.contains(&command),
        "the whole answer command survives: {body}"
    );
    assert!(
        !body.contains('…'),
        "nothing is cut on real-length ids: {body}"
    );
}

#[test]
fn real_iso_evcur_wait_partial_blocked_names_the_answer_command() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    project_store(&fx, &project)
        .insert(
            "tasks",
            &wefton_state_ports::store::InsertRecord {
                id: "task-partial-1".to_owned(),
                fields: BTreeMap::from([
                    ("projectId".to_string(), JsonValue::String(project.clone())),
                    ("state".to_string(), JsonValue::String("ASSIGNED".into())),
                    ("assignee".to_string(), JsonValue::String("worker-1".into())),
                    ("blocked".to_string(), JsonValue::Bool(true)),
                    (
                        "partialReport".to_string(),
                        JsonValue::Object(BTreeMap::from([
                            (
                                "status".to_string(),
                                JsonValue::String("PARTIAL BLOCKED".into()),
                            ),
                            (
                                "summary".to_string(),
                                JsonValue::String(
                                    "TASK_REPORT task-partial-1: PARTIAL BLOCKED need the key"
                                        .into(),
                                ),
                            ),
                        ])),
                    ),
                ]),
            },
        )
        .unwrap();
    let since = format!("m0.a{}.r0", audit_head(&fx.data));
    seed_audit(
        &fx,
        &project,
        "task.report_partial",
        audit_data(&[("taskId", "task-partial-1")]),
    );
    let cmd = wait_cmd(
        &fx,
        &[
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--since",
            &since,
            "--timeout",
            "1",
        ],
    );
    let out = run(cmd, "wefton wait partial blocked");
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let body = stdout(&out);
    assert!(
        body.contains("task_blocked")
            && body.contains("PARTIAL BLOCKED")
            && body.contains("need the key")
            && body.contains("wefton message send")
            && body.contains("--task task-partial-1"),
        "a blocked partial names the question and the answer command: {body}"
    );
}

#[test]
fn real_iso_evcur_wait_no_verdict_blocker_keeps_command_on_real_ids() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    let reviewer = format!("agent_{}", "a".repeat(32));
    let task = format!("task_{}", "b".repeat(32));
    let request = format!("msg_{}", "c".repeat(32));
    let command = format!(
        "wefton review record --task {task} --verdict PASS|FAIL --reviewer {reviewer} --request {request}"
    );
    let text = format!(
        "Reviewer {reviewer} gave no verdict for task {task} after two turns (request {request}): a question turn stayed without one. Record it: `{command}` / 審查者 {reviewer} 兩輪未給 verdict（任務 {task}，請求 {request}；曾提問但無 verdict）。請補記：`{command}`"
    );
    assert!(text.len() > 299, "the seeded blocker exceeds the preview");
    seed_message_full(
        &fx,
        &project,
        1,
        &reviewer,
        "worker-2",
        "BLOCKER",
        &text,
        "2026-01-01T00:00:00.000Z",
    );
    let since = format!("m0.a{}.r0", audit_head(&fx.data));
    let cmd = wait_cmd(
        &fx,
        &[
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--since",
            &since,
            "--timeout",
            "1",
        ],
    );
    let out = run(cmd, "wefton wait no-verdict blocker");
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let body = stdout(&out);
    assert!(
        body.contains(&command),
        "the whole record command survives: {body}"
    );
    assert!(
        body.contains("--request") && body.contains("請補記"),
        "flags and the second language survive: {body}"
    );
    assert!(
        !body.contains('…'),
        "a command message is never cut: {body}"
    );
}

#[test]
fn real_iso_evcur_long_blocker_points_to_its_complete_message() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    let body = format!(
        "{} Next: wefton review record --task task1",
        "x".repeat(2200)
    );
    seed_message_body_kind(
        &fx, &project, 1, "worker-1", "worker-2", "BLOCKER", "ordinary", &body,
    );
    let args = [
        "--project",
        &project,
        "--actor",
        ACTOR,
        "--since",
        "0",
        "--for",
        "message",
        "--timeout",
        "1",
    ];
    let plain = run(wait_cmd(&fx, &args), "wefton wait long blocker");
    assert_eq!(plain.status.code(), Some(0), "{}", stderr(&plain));
    let preview = stdout(&plain);
    assert!(
        preview.contains("--since 0 --for message --json"),
        "{preview}"
    );
    let mut json_args = args.to_vec();
    json_args.push("--json");
    let json = run(wait_cmd(&fx, &json_args), "wefton wait complete blocker");
    assert_eq!(json.status.code(), Some(0), "{}", stderr(&json));
    assert!(stdout(&json).contains("wefton review record --task task1"));
}

#[test]
fn real_iso_evcur_wait_info_preview_cuts_chatter_keeps_notices() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    let chatter = format!(
        "worker thinking aloud: {}",
        "lorem ipsum dolor sit amet ".repeat(20)
    );
    seed_message(&fx, &project, 1, "worker-1", "worker-2", &chatter);
    let task = format!("task_{}", "b".repeat(32));
    let leader = format!("agent_{}", "d".repeat(32));
    let show = format!("wefton task show {task} --actor agent:{leader}");
    // A long capped process list pushes the command past the 299-char
    // preview: the old cut would eat the command's tail and the advice.
    let names: Vec<String> = (0..16).map(|n| format!("build-proc-{n:02}")).collect();
    let notice = format!(
        "No report (worker_report_missing); processes still running when a turn ended: {} / 未登記報告\nNext / 下一步  {show}\nAsk the worker to resend with TASK_REPORT <task-id>: <STATUS> as the last line / 請工作者重送，並把 TASK_REPORT <任務>: <狀態> 寫在最後一行",
        names.join(", ")
    );
    assert!(
        notice.chars().count() > 299,
        "the seeded notice exceeds the preview"
    );
    assert!(
        notice.find(&show).unwrap_or(0) > 190,
        "the command starts past the preview's head: {notice}"
    );
    seed_message_body_kind(
        &fx,
        &project,
        2,
        "worker-1",
        "worker-2",
        "INFO",
        "worker_report_unregistered",
        &notice,
    );
    let since = format!("m0.a{}.r0", audit_head(&fx.data));
    let cmd = wait_cmd(
        &fx,
        &[
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--since",
            &since,
            "--timeout",
            "1",
        ],
    );
    let out = run(cmd, "wefton wait info preview");
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let body = stdout(&out);
    assert!(
        body.contains('…'),
        "plain INFO chatter keeps the short preview: {body}"
    );
    assert!(!body.contains(&chatter), "the chatter is cut: {body}");
    assert!(
        body.contains(&show) && body.contains("TASK_REPORT"),
        "a system notice keeps its whole command: {body}"
    );
}

#[test]
fn real_iso_evcur_wait_failed_review_run_keeps_the_verdict() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let main = git(&fx.repo, &["rev-parse", "HEAD"]);
    git(&fx.repo, &["update-ref", "refs/heads/main", &main]);
    let project = open_project(&fx);
    seed_review_run(
        &fx,
        &project,
        "run-fail-1",
        "reviewer-1",
        "req-fail-1",
        "task-fail-1",
        "PASS",
        "failed",
    );
    let since = format!("m0.a{}.r0", audit_head(&fx.data));
    seed_audit(
        &fx,
        &project,
        "task.review",
        audit_data(&[
            ("taskId", "task-fail-1"),
            ("verdict", "PASS"),
            ("reviewerAgentId", "reviewer-1"),
            ("requestMessageId", "req-fail-1"),
        ]),
    );
    let cmd = wait_cmd(
        &fx,
        &[
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--since",
            &since,
            "--timeout",
            "1",
        ],
    );
    let out = run(cmd, "wefton wait failed review run");
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let body = stdout(&out);
    assert!(
        body.contains("run_failed") && body.contains("run-fail-1"),
        "the failed run is reported: {body}"
    );
    assert!(
        body.contains("task task-fail-1 REPORTED, review PASS")
            && body.contains("wefton review promote")
            && body.contains(&format!("--expect-main {main}"))
            && body.contains("--task task-fail-1"),
        "a failed run must not swallow the recorded verdict: {body}"
    );
}

fn seed_full_inbox(fx: &evcur_helpers::Fixture, project: &str) {
    // Two retained notices beyond the 64-item page. The blocker must
    // surface from the task even when its notice is outside the page.
    use wefton_state_ports::store::InsertRecord;
    let pending: Vec<serde_json::Value> = (0..66)
        .map(|n: u64| {
            serde_json::json!({
                "id": format!("fill-{n:02}"),
                "kind": "spawn_note",
                "agent": "worker-1",
                "text": format!("filler {n}"),
                "at_ms": 1000 + n,
            })
        })
        .collect();
    let payload = serde_json::json!({"pending": pending});
    project_store(fx, project)
        .insert(
            "leader-inbox",
            &InsertRecord {
                id: project.to_owned(),
                fields: BTreeMap::from([(
                    "payload".to_string(),
                    JsonValue::String(payload.to_string()),
                )]),
            },
        )
        .unwrap();
}

fn golden_path(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/it/data")
        .join(name)
}

fn golden_normalize(text: &str, fx: &evcur_helpers::Fixture, project: &str) -> String {
    text.replace(fx.data.to_str().unwrap(), "DATA")
        .replace(project, "PROJECT")
}

// The state is the truth. Every `wait` carries `open`: what
// waits for this leader now, read from the present state. The three R3
// review reproductions, changed to `open`.

#[test]
fn real_iso_r4_open_replays_blocker_after_discarded_output() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    seed_leader(&fx, &project, "lead-1");
    seed_blocked_task(
        &fx,
        &project,
        "task-r4-lost",
        "worker-1",
        "BLOCKER: run D alone, together, or not at all?",
    );
    let since = format!("m0.a{}.r0", audit_head(&fx.data));
    seed_audit(
        &fx,
        &project,
        "task.worker_blocked",
        audit_data(&[("taskId", "task-r4-lost")]),
    );
    // The first wait reads the event; its output is discarded: the
    // consumer crashed after the read, before processing anything.
    let first = wait_output(
        wait_cmd(
            &fx,
            &[
                "--project",
                &project,
                "--actor",
                ACTOR,
                "--since",
                &since,
                "--timeout",
                "1",
            ],
        ),
        "first read",
    );
    assert_eq!(first.status.code(), Some(0), "stderr: {}", stderr(&first));
    drop(first);
    // The next wait shows the BLOCKER from state, at once: no event
    // can hide it, however the earlier read was lost.
    let start = Instant::now();
    let retry = wait_output(
        wait_cmd(
            &fx,
            &["--project", &project, "--actor", ACTOR, "--timeout", "5"],
        ),
        "retry shows open",
    );
    let elapsed = start.elapsed();
    let body = stdout(&retry);
    assert_eq!(retry.status.code(), Some(3), "no event, open shown: {body}");
    assert!(
        body.contains("open task-r4-lost "),
        "the BLOCKER shows from state: {body}"
    );
    assert!(
        body.contains("run D alone") && body.contains("wefton message send worker-1"),
        "id, question and Next command: {body}"
    );
    assert!(
        elapsed < Duration::from_secs(4),
        "at once, not after 5 s: {elapsed:?}"
    );
    let cursor = next_cursor(&retry);
    assert!(
        cursor.contains(".o") && cursor.split('.').count() == 4,
        "the printed cursor carries the open hash: {cursor}"
    );
    // Once per change: the same list waits out its timeout, carrying
    // the same open list with it.
    let start = Instant::now();
    let again = wait_output(
        wait_cmd(
            &fx,
            &[
                "--project",
                &project,
                "--actor",
                ACTOR,
                "--since",
                &cursor,
                "--timeout",
                "2",
            ],
        ),
        "same list waits",
    );
    let waited = start.elapsed();
    assert_eq!(again.status.code(), Some(3), "stderr: {}", stderr(&again));
    assert!(
        waited >= Duration::from_millis(1900),
        "the same list waits, no busy loop: {waited:?}"
    );
    assert!(
        stdout(&again).contains("open task-r4-lost "),
        "every return carries open: {}",
        stdout(&again)
    );
}

#[test]
fn real_iso_r4_open_second_waiter_after_take_replays_blocker() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    seed_leader(&fx, &project, "lead-1");
    seed_blocked_task(
        &fx,
        &project,
        "task-r4-two",
        "worker-1",
        "BLOCKER: which queue holds the key?",
    );
    seed_inbox_notice(
        &fx,
        &project,
        "task-blocked:task-r4-two",
        "task_blocked",
        "worker-1",
        "worker worker-1 is blocked on task-r4-two: which queue holds the key?",
    );
    let leader = "agent:lead-1";
    // Waiter A takes the notice; only A ever sees that event.
    let first = run(
        wait_cmd(
            &fx,
            &["--project", &project, "--actor", leader, "--timeout", "1"],
        ),
        "waiter A takes",
    );
    assert!(
        stdout(&first).contains("which queue holds the key?"),
        "the notice is delivered once: {}",
        stdout(&first)
    );
    // Waiter B never saw the notice; the next wait shows the BLOCKER
    // from state anyway.
    let second = run(
        wait_cmd(
            &fx,
            &["--project", &project, "--actor", leader, "--timeout", "1"],
        ),
        "waiter B",
    );
    assert!(
        stdout(&second).contains("open task-r4-two "),
        "the second waiter sees the BLOCKER: {}",
        stdout(&second)
    );
    // And the first waiter sees it again too: two waiters both see it.
    let third = run(
        wait_cmd(
            &fx,
            &["--project", &project, "--actor", leader, "--timeout", "1"],
        ),
        "waiter A again",
    );
    assert!(
        stdout(&third).contains("open task-r4-two "),
        "the first waiter sees it again: {}",
        stdout(&third)
    );
}

#[test]
fn real_iso_r4_open_slow_earlier_blocker_is_not_skipped() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    seed_message(&fx, &project, 2, "worker-1", "worker-2", "later hello");
    let since = format!("m0.a{}.r0", audit_head(&fx.data));
    let first = run(
        wait_cmd(
            &fx,
            &[
                "--project",
                &project,
                "--actor",
                ACTOR,
                "--since",
                &since,
                "--timeout",
                "1",
            ],
        ),
        "later message first",
    );
    assert!(stdout(&first).contains("later hello"), "{}", stdout(&first));
    let cursor = next_cursor(&first);
    // A slow writer commits the earlier BLOCKER after the cursor passed
    // its sequence: the event stream skips it forever.
    seed_blocked_task(
        &fx,
        &project,
        "task-r4-slow",
        "worker-1",
        "BLOCKER: the slow writer holds the key",
    );
    seed_message(
        &fx,
        &project,
        1,
        "worker-1",
        "lead-1",
        "BLOCKER: the slow writer holds the key",
    );
    let second = run(
        wait_cmd(
            &fx,
            &[
                "--project",
                &project,
                "--actor",
                ACTOR,
                "--since",
                &cursor,
                "--timeout",
                "1",
            ],
        ),
        "slow blocker shows via open",
    );
    let body = stdout(&second);
    assert!(
        !body.lines().any(|line| line.starts_with("m1 message")),
        "the slow message is skipped by the cursor, as on main: {body}"
    );
    assert!(
        body.contains("open task-r4-slow "),
        "the state still shows the BLOCKER: {body}"
    );
}

#[test]
fn real_iso_r4_open_full_inbox_still_shows_blocker() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    seed_leader(&fx, &project, "lead-1");
    seed_blocked_task(
        &fx,
        &project,
        "task-r4-full",
        "worker-1",
        "BLOCKER: the inbox was full, is the key still there?",
    );
    seed_full_inbox(&fx, &project);
    let out = run(
        wait_cmd(
            &fx,
            &[
                "--project",
                &project,
                "--actor",
                "agent:lead-1",
                "--timeout",
                "1",
            ],
        ),
        "full inbox wait",
    );
    let body = stdout(&out);
    assert!(
        body.contains("leader_inbox_overflow: 2 "),
        "the retained batch and its overflow arrive: {body}"
    );
    assert!(
        body.lines()
            .any(|line| line.starts_with("open task-r4-full ")),
        "the BLOCKER shows from state: {body}"
    );
}

#[test]
fn real_iso_r4_open_empty_waits_full_timeout() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    // Nothing open: one return after the full 60 s, none without a reason.
    let start = Instant::now();
    let out = run(
        wait_cmd(
            &fx,
            &["--project", &project, "--actor", ACTOR, "--timeout", "60"],
        ),
        "empty project waits",
    );
    let elapsed = start.elapsed();
    assert_eq!(out.status.code(), Some(3), "stderr: {}", stderr(&out));
    assert!(
        elapsed >= Duration::from_secs(55),
        "no early return without a reason: {elapsed:?}"
    );
    let lines = stdout_lines(&out);
    assert_eq!(lines.len(), 2, "stdout: {}", stdout(&out));
    assert_eq!(lines[0], "no events");
    assert!(
        lines[1].starts_with("next --since m0.a"),
        "cursor at the heads: {}",
        lines[1]
    );
    assert!(
        !stdout(&out).contains("open "),
        "nothing open, nothing shown: {}",
        stdout(&out)
    );
}

#[test]
fn real_iso_r4_open_foreign_cursor_shows_everything() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project_a = open_project(&fx);
    seed_blocked_task(
        &fx,
        &project_a,
        "task-r4-foreign",
        "worker-1",
        "BLOCKER: whose cursor is this?",
    );
    // A second project whose message head runs ahead of A's.
    let repo_b = fx._guard.path().join("repo-b");
    std::fs::create_dir(&repo_b).unwrap();
    git(&repo_b, &["init", "-q"]);
    std::fs::write(repo_b.join("two.txt"), "two").unwrap();
    git(&repo_b, &["add", "two.txt"]);
    git(&repo_b, &["commit", "-qm", "two"]);
    let mut open_b = crate::harness::ext::wefton_command();
    open_b
        .env("WEFTON_ACTOR", ACTOR)
        .env("WEFTON_DATA_DIR", &fx.data)
        .env_remove("WEFTON_AGENT_ID")
        .args([
            "project",
            "open",
            "--name",
            "repo-b",
            "--repo",
            repo_b.to_str().unwrap(),
        ]);
    let opened = run(open_b, "wefton project open B");
    assert!(opened.status.success(), "{}", stderr(&opened));
    let report: serde_json::Value = serde_json::from_slice(&opened.stdout).unwrap();
    let project_b = report["id"].as_str().unwrap().to_owned();
    assert_ne!(project_a, project_b);
    for seq in 1..=6u64 {
        seed_message(
            &fx,
            &project_b,
            seq,
            "worker-1",
            "worker-2",
            &format!("b hello {seq}"),
        );
    }
    let cursor_b = run(
        wait_cmd(
            &fx,
            &["--project", &project_b, "--actor", ACTOR, "--timeout", "1"],
        ),
        "project B cursor",
    );
    let foreign = next_cursor(&cursor_b);
    assert!(foreign.starts_with("m6."), "B ran ahead: {foreign}");
    // B's cursor on A is ahead of A's heads, but with open work it is
    // shown everything open instead of refused; the answer says the
    // cursor was reset.
    let out = run(
        wait_cmd(
            &fx,
            &[
                "--project",
                &project_a,
                "--actor",
                ACTOR,
                "--since",
                &foreign,
                "--timeout",
                "1",
            ],
        ),
        "foreign cursor on A",
    );
    assert_eq!(
        out.status.code(),
        Some(3),
        "shown, not refused: {}",
        stderr(&out)
    );
    assert!(
        !stderr(&out).contains("wait_cursor_ahead"),
        "no error blocks the open list: {}",
        stderr(&out)
    );
    assert!(
        stderr(&out).contains("restarted from the head"),
        "the answer says the cursor was reset: {}",
        stderr(&out)
    );
    assert!(
        stdout(&out).contains("open task-r4-foreign "),
        "everything open is shown: {}",
        stdout(&out)
    );
}

#[test]
fn real_iso_r4_open_old_cursor_shows_at_once_then_waits() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    seed_blocked_task(
        &fx,
        &project,
        "task-r4-old",
        "worker-1",
        "BLOCKER: the old cursor never saw me",
    );
    // An old cursor without a hash was shown nothing: the wait returns
    // at once with everything open.
    let since = format!("m0.a{}.r0", audit_head(&fx.data));
    let start = Instant::now();
    let first = wait_output(
        wait_cmd(
            &fx,
            &[
                "--project",
                &project,
                "--actor",
                ACTOR,
                "--since",
                &since,
                "--timeout",
                "5",
            ],
        ),
        "old cursor shows open",
    );
    let elapsed = start.elapsed();
    assert_eq!(first.status.code(), Some(3), "stderr: {}", stderr(&first));
    assert!(
        stdout(&first).contains("open task-r4-old "),
        "an old cursor is shown everything open: {}",
        stdout(&first)
    );
    assert!(
        elapsed < Duration::from_secs(4),
        "at once, not after 5 s: {elapsed:?}"
    );
    // The printed cursor was shown this list: the same list waits.
    let cursor = next_cursor(&first);
    let start = Instant::now();
    let second = wait_output(
        wait_cmd(
            &fx,
            &[
                "--project",
                &project,
                "--actor",
                ACTOR,
                "--since",
                &cursor,
                "--timeout",
                "2",
            ],
        ),
        "same list waits",
    );
    assert_eq!(second.status.code(), Some(3), "stderr: {}", stderr(&second));
    assert!(
        start.elapsed() >= Duration::from_millis(1900),
        "no busy loop"
    );
    assert!(
        stdout(&second).contains("open task-r4-old "),
        "every return carries open: {}",
        stdout(&second)
    );
}

#[test]
fn real_iso_r4_open_golden() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    seed_leader(&fx, &project, "lead-1");
    seed_blocked_task(
        &fx,
        &project,
        "task-gold-1",
        "worker-1",
        "BLOCKER: golden question one?",
    );
    seed_blocked_task(
        &fx,
        &project,
        "task-gold-2",
        "worker-2",
        "BLOCKER: golden question two?",
    );
    seed_inbox_notice(
        &fx,
        &project,
        "spawn-failed:worker-3",
        "spawn_failed",
        "worker-3",
        "spawn of worker-3 failed: no runtime",
    );
    // A human wait leaves the notice available for the JSON read.
    let out = run(
        wait_cmd(
            &fx,
            &["--project", &project, "--actor", ACTOR, "--timeout", "1"],
        ),
        "golden wait",
    );
    let got: String = stdout(&out)
        .lines()
        .filter(|line| line.starts_with("open ") || line.starts_with("and "))
        .map(|line| golden_normalize(line, &fx, &project))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    let want = std::fs::read_to_string(golden_path("wait_open_golden.txt")).unwrap();
    assert_eq!(want, got, "open text lines:\n{}", stdout(&out));
    let text_cursor = next_cursor(&out);
    let json_out = run(
        wait_cmd(
            &fx,
            &[
                "--project",
                &project,
                "--actor",
                ACTOR,
                "--timeout",
                "1",
                "--json",
            ],
        ),
        "golden wait json",
    );
    let value: serde_json::Value = serde_json::from_str(&stdout(&json_out)).unwrap();
    let open = serde_json::to_string_pretty(&value["open"]).unwrap();
    let got_json = golden_normalize(&open, &fx, &project) + "\n";
    let want_json = std::fs::read_to_string(golden_path("wait_open_golden.json")).unwrap();
    assert_eq!(want_json, got_json, "open json:\n{}", stdout(&json_out));
    assert_eq!(value["openMore"], 0);
    // The same list hashes the same across runs and renders.
    let json_cursor = value["cursor"].as_str().unwrap().to_owned();
    let text_hash = text_cursor.rsplit('.').next().unwrap().to_owned();
    let json_hash = json_cursor.rsplit('.').next().unwrap().to_owned();
    assert_eq!(text_hash, json_hash, "{text_cursor} vs {json_cursor}");
    assert_eq!(text_hash.len(), 13, "o + 12 hex: {text_hash}");
}

// Five places in `open` carried through.

fn seed_blocked_task_at(
    fx: &evcur_helpers::Fixture,
    project: &str,
    task: &str,
    worker: &str,
    blocker: &str,
    updated_at: &str,
) {
    use wefton_state_ports::store::InsertRecord;
    project_store(fx, project)
        .insert(
            "tasks",
            &InsertRecord {
                id: task.to_owned(),
                fields: BTreeMap::from([
                    (
                        "projectId".to_string(),
                        JsonValue::String(project.to_owned()),
                    ),
                    ("state".to_string(), JsonValue::String("ASSIGNED".into())),
                    ("assignee".to_string(), JsonValue::String(worker.to_owned())),
                    ("blocked".to_string(), JsonValue::Bool(true)),
                    (
                        "updatedAt".to_string(),
                        JsonValue::String(updated_at.to_owned()),
                    ),
                    (
                        "lastBlocker".to_string(),
                        JsonValue::Object(BTreeMap::from([(
                            "text".to_string(),
                            JsonValue::String(blocker.to_owned()),
                        )])),
                    ),
                ]),
            },
        )
        .unwrap();
}

fn seed_open_task(fx: &evcur_helpers::Fixture, project: &str, task: &str, worker: &str) {
    use wefton_state_ports::store::InsertRecord;
    project_store(fx, project)
        .insert(
            "tasks",
            &InsertRecord {
                id: task.to_owned(),
                fields: BTreeMap::from([
                    (
                        "projectId".to_string(),
                        JsonValue::String(project.to_owned()),
                    ),
                    ("state".to_string(), JsonValue::String("ASSIGNED".into())),
                    ("assignee".to_string(), JsonValue::String(worker.to_owned())),
                ]),
            },
        )
        .unwrap();
}

fn seed_hold(fx: &evcur_helpers::Fixture, pool: &str) {
    // A quota hold record as `runtime_holds::parse` reads it: pool-only
    // id, `default` group, active, reset an hour out.
    use wefton_foundation::core_error::JsonNumber;
    use wefton_state_ports::store::InsertRecord;
    let root =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: fx.data.clone(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 0,
        });
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let mut id = "pool-".to_string();
    for byte in pool.bytes() {
        id.push_str(&format!("{byte:02x}"));
    }
    let unsigned = |value: u64| JsonValue::Number(JsonNumber::Unsigned(value));
    root.insert(
        "runtime-holds",
        &InsertRecord {
            id,
            fields: BTreeMap::from([
                ("pool".to_string(), JsonValue::String(pool.to_owned())),
                ("attempt".to_string(), unsigned(0)),
                ("next".to_string(), unsigned(now_ms + 3_600_000)),
                ("retry_after".to_string(), JsonValue::Null),
                ("class".to_string(), JsonValue::String("quota".into())),
                ("set_at".to_string(), unsigned(now_ms)),
                (
                    "reason".to_string(),
                    JsonValue::String("quota spent".into()),
                ),
                ("notice_sent".to_string(), JsonValue::Bool(false)),
                ("active".to_string(), JsonValue::Bool(true)),
            ]),
        },
    )
    .unwrap();
}

fn seed_ended_turn(
    fx: &evcur_helpers::Fixture,
    project: &str,
    task: &str,
    worker: &str,
    reason: &str,
    count: u64,
) {
    use wefton_foundation::core_error::JsonNumber;
    use wefton_state_ports::store::InsertRecord;
    let unsigned = |value: u64| JsonValue::Number(JsonNumber::Unsigned(value));
    project_store(fx, project)
        .insert(
            "turn-continuations",
            &InsertRecord {
                id: format!("{task}:{worker}:1:0"),
                fields: BTreeMap::from([
                    (
                        "projectId".to_string(),
                        JsonValue::String(project.to_owned()),
                    ),
                    ("agentId".to_string(), JsonValue::String(worker.to_owned())),
                    ("taskId".to_string(), JsonValue::String(task.to_owned())),
                    ("reason".to_string(), JsonValue::String(reason.to_owned())),
                    ("running".to_string(), unsigned(0)),
                    ("count".to_string(), unsigned(count)),
                    ("total".to_string(), unsigned(count)),
                    ("told".to_string(), unsigned(0)),
                    ("owed".to_string(), unsigned(0)),
                ]),
            },
        )
        .unwrap();
}

#[test]
fn real_iso_r5_open_nonleader_agent_gets_events_not_open() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    seed_leader(&fx, &project, "lead-1");
    seed_blocked_task(
        &fx,
        &project,
        "task-r5-theirs",
        "worker-1",
        "BLOCKER: the leader's business?",
    );
    project_store(&fx, &project)
        .insert(
            "agents",
            &wefton_state_ports::store::InsertRecord {
                id: "worker-9".into(),
                fields: BTreeMap::from([
                    ("projectId".into(), JsonValue::String(project.clone())),
                    ("role".into(), JsonValue::String("worker".into())),
                    ("status".into(), JsonValue::String("IDLE".into())),
                ]),
            },
        )
        .unwrap();
    seed_message(&fx, &project, 1, "worker-1", "worker-9", "for worker-9");
    let since = format!("m0.a{}.r0", audit_head(&fx.data));
    // Another agent gets its own events as before...
    let out = run(
        wait_cmd(
            &fx,
            &[
                "--project",
                &project,
                "--actor",
                "agent:worker-9",
                "--since",
                &since,
                "--timeout",
                "1",
            ],
        ),
        "worker wait",
    );
    let body = stdout(&out);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert!(body.contains("for worker-9"), "own events: {body}");
    // ...and no word of the leader's things: no open line, no hash.
    assert!(
        !body.lines().any(|line| line.starts_with("open ")),
        "no open lines: {body}"
    );
    assert!(
        !body.contains("task-r5-theirs"),
        "not even the id leaks: {body}"
    );
    assert!(
        !next_cursor(&out).contains(".o"),
        "no open hash rides along: {body}"
    );
}

#[test]
fn real_iso_r5_open_agent_filter_hides_other_notices() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    seed_leader(&fx, &project, "lead-1");
    seed_blocked_task(
        &fx,
        &project,
        "task-r5-watched",
        "worker-1",
        "BLOCKER: watched question?",
    );
    seed_inbox_notice(
        &fx,
        &project,
        "spawn-failed:worker-3",
        "spawn_failed",
        "worker-3",
        "spawn of worker-3 failed: no runtime",
    );
    // A human watching worker-9 sees neither worker-1's task nor
    // worker-3's notice in open.
    let out = run(
        wait_cmd(
            &fx,
            &[
                "--project",
                &project,
                "--actor",
                ACTOR,
                "--agent",
                "worker-9",
                "--timeout",
                "1",
            ],
        ),
        "watch worker-9",
    );
    let body = stdout(&out);
    assert!(
        !body.lines().any(|line| line.starts_with("open ")),
        "nothing of others shows: {body}"
    );
    // Watching worker-1 shows the task but still not the notice.
    let out = run(
        wait_cmd(
            &fx,
            &[
                "--project",
                &project,
                "--actor",
                ACTOR,
                "--agent",
                "worker-1",
                "--timeout",
                "1",
            ],
        ),
        "watch worker-1",
    );
    let body = stdout(&out);
    assert!(
        body.lines()
            .any(|line| line.starts_with("open task-r5-watched ")),
        "the watched task shows: {body}"
    );
    assert!(
        !body.contains("worker-3"),
        "the other notice stays out: {body}"
    );
}

#[test]
fn real_iso_r5_open_taken_notice_still_shown() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    seed_leader(&fx, &project, "lead-1");
    seed_blocked_task(
        &fx,
        &project,
        "task-r5-union",
        "worker-1",
        "BLOCKER: union question?",
    );
    seed_inbox_notice(
        &fx,
        &project,
        "task-blocked:task-r5-union",
        "task_blocked",
        "worker-1",
        "worker worker-1 is blocked on task-r5-union: union question?",
    );
    // The notice occurs once on the final screen, under open.
    let out = run(
        wait_cmd(
            &fx,
            &[
                "--project",
                &project,
                "--actor",
                "agent:lead-1",
                "--timeout",
                "1",
            ],
        ),
        "leader takes notice",
    );
    let body = stdout(&out);
    assert!(
        body.matches("worker worker-1 is blocked on task-r5-union")
            .count()
            == 1,
        "the notice is delivered once: {body}"
    );
    assert!(
        body.lines()
            .any(|line| line.starts_with("open task-blocked:task-r5-union ")),
        "what the events took away is not missing: {body}"
    );
    assert!(
        body.lines()
            .any(|line| line.starts_with("open task-r5-union ")),
        "the task shows too: {body}"
    );
}

#[test]
fn real_iso_r5_open_hold_from_records() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    seed_hold(&fx, "r5-pool");
    // Held seats come from the hold records, not from the inbox: no
    // notice was ever enqueued, yet open names the hold with until.
    let out = run(
        wait_cmd(
            &fx,
            &["--project", &project, "--actor", ACTOR, "--timeout", "1"],
        ),
        "held seat shows",
    );
    let body = stdout(&out);
    assert!(
        body.lines()
            .any(|line| line.starts_with("open r5-pool:default ")),
        "the held seat shows: {body}"
    );
    assert!(
        body.contains("held until") && body.contains("wefton runtime-hold clear"),
        "with until and the release command: {body}"
    );
}

#[test]
fn real_iso_r5_open_ended_turn_from_records() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    seed_open_task(&fx, &project, "task-r5-ended", "worker-1");
    seed_ended_turn(&fx, &project, "task-r5-ended", "worker-1", "no answer", 3);
    // Turns that ended without a result come from the turn records,
    // not from the inbox.
    let out = run(
        wait_cmd(
            &fx,
            &["--project", &project, "--actor", ACTOR, "--timeout", "1"],
        ),
        "ended turn shows",
    );
    let body = stdout(&out);
    assert!(
        body.contains("worker-1 on task-r5-ended")
            && body.contains("no answer")
            && body.contains("continued 3 time(s)"),
        "the ended turn shows: {body}"
    );
    assert!(
        body.contains("wefton task show task-r5-ended"),
        "with its next command: {body}"
    );
}

#[test]
fn real_iso_r5_open_change_ends_wait() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    // Observe the first idle poll. A startup delay must never let the
    // new task slip into the initial snapshot and pass without a wake.
    let cmd = wait_cmd(
        &fx,
        &["--project", &project, "--actor", ACTOR, "--timeout", "9"],
    );
    let watch = AuditWatch::new(&fx.data);
    let began = Instant::now();
    let out = run_observed(cmd, "open change", TIMEOUT, |child| {
        watch.wait(child, false, began + Duration::from_secs(7));
        seed_blocked_task(
            &fx,
            &project,
            "task-r5-early",
            "worker-1",
            "BLOCKER: wake up?",
        );
    });
    let waited = began.elapsed();
    let body = String::from_utf8_lossy(&out.stdout).into_owned();
    assert_eq!(
        out.status.code(),
        Some(3),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        body.lines()
            .any(|line| line.starts_with("open task-r5-early ")),
        "the new work shows: {body}"
    );
    assert!(
        waited < Duration::from_secs(7),
        "the changed list ends the wait, not the 9 s timeout: {waited:?}"
    );
}

#[test]
fn real_iso_r5_open_newest_first_true_more() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    // 21 blocked tasks with ids in increasing order, but the 21st is
    // the oldest: newest first, then the cut at 20 drops the oldest
    // The leader triages fresh work first.
    for n in 0..20u32 {
        seed_blocked_task_at(
            &fx,
            &project,
            &format!("task-r5-m{n:02}"),
            "worker-1",
            &format!("BLOCKER: newer question {n}?"),
            &format!("2026-02-{:02}T00:00:00.000Z", n + 1),
        );
    }
    seed_blocked_task_at(
        &fx,
        &project,
        "task-r5-m20",
        "worker-1",
        "BLOCKER: oldest question?",
        "2026-01-01T00:00:00.000Z",
    );
    let out = run(
        wait_cmd(
            &fx,
            &["--project", &project, "--actor", ACTOR, "--timeout", "1"],
        ),
        "newest first",
    );
    let body = stdout(&out);
    let first = body
        .lines()
        .find(|line| line.starts_with("open "))
        .unwrap_or("");
    assert!(
        first.starts_with("open task-r5-m19 "),
        "the newest shows first, whatever its id: {body}"
    );
    assert!(
        !body.contains("task-r5-m20"),
        "the oldest drops beyond the cut: {body}"
    );
    assert!(
        body.contains("and 1 more: wefton status"),
        "the true hidden number: {body}"
    );
}

#[test]
fn real_iso_r5_open_hidden_change_moves_hash() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    for n in 0..21u32 {
        seed_blocked_task(
            &fx,
            &project,
            &format!("task-r5-h{n:02}"),
            "worker-1",
            &format!("BLOCKER: hidden question {n}?"),
        );
    }
    let first = run(
        wait_cmd(
            &fx,
            &["--project", &project, "--actor", ACTOR, "--timeout", "1"],
        ),
        "twenty-one tasks",
    );
    assert!(
        stdout(&first).contains("and 1 more: wefton status"),
        "one hides: {}",
        stdout(&first)
    );
    let cursor = next_cursor(&first);
    // A 22nd task hides behind the cut too, but the hash is over all:
    // the same cursor returns at once instead of waiting.
    seed_blocked_task(
        &fx,
        &project,
        "task-r5-h21",
        "worker-1",
        "BLOCKER: twenty-second?",
    );
    let start = Instant::now();
    let second = run(
        wait_cmd(
            &fx,
            &[
                "--project",
                &project,
                "--actor",
                ACTOR,
                "--since",
                &cursor,
                "--timeout",
                "5",
            ],
        ),
        "hidden change",
    );
    assert!(
        start.elapsed() < Duration::from_secs(4),
        "the hidden change ends the wait at once"
    );
    assert!(
        stdout(&second).contains("and 2 more: wefton status"),
        "two hide now: {}",
        stdout(&second)
    );
}

#[test]
fn real_iso_r5_open_foreign_cursor_on_empty_project_proceeds() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    // Nothing waits here. A too-new cursor is reset to
    // the head and the answer says so; an unreadable one is refused; a
    // well-formed cursor carrying an open hash is never refused for it.
    let cursors = ["m9.a9.r9", "m1.a0.r0.odeadbeefcafe"];
    let probes = cursors.map(|since| {
        wait_cmd(
            &fx,
            &[
                "--project",
                &project,
                "--actor",
                ACTOR,
                "--since",
                since,
                "--timeout",
                "1",
            ],
        )
    });
    for (since, out) in cursors.into_iter().zip(paired_waits(probes)) {
        assert_eq!(
            out.status.code(),
            Some(3),
            "since {since:?}: {}",
            stderr(&out)
        );
        assert!(
            !stderr(&out).contains("wait_cursor_ahead")
                && !stderr(&out).contains("wait_cursor_invalid"),
            "never refused, since {since:?}: {}",
            stderr(&out)
        );
        assert_eq!(
            stdout(&out).lines().next(),
            Some("no events"),
            "since {since:?}: {}",
            stdout(&out)
        );
        if since == "m9.a9.r9" {
            assert!(
                stderr(&out).contains("restarted from the head"),
                "the answer says the cursor was reset: {}",
                stderr(&out)
            );
        }
    }
    let out = run(
        wait_cmd(
            &fx,
            &[
                "--project",
                &project,
                "--actor",
                ACTOR,
                "--since",
                "zzz",
                "--timeout",
                "1",
            ],
        ),
        "unreadable cursor on empty",
    );
    assert_ne!(
        out.status.code(),
        Some(0),
        "unreadable is refused: {}",
        stderr(&out)
    );
    assert!(
        stderr(&out).contains("wait_cursor_invalid"),
        "unreadable is refused: {}",
        stderr(&out)
    );
}

#[test]
fn real_iso_review_r5_changed_notice_wakes() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    seed_inbox_notice(
        &fx,
        &project,
        "notice-review",
        "spawn_failed",
        "worker-1",
        "first reason",
    );
    let first = run(
        wait_cmd(
            &fx,
            &[
                "--project",
                &project,
                "--actor",
                ACTOR,
                "--for",
                "run",
                "--timeout",
                "1",
            ],
        ),
        "first notice",
    );
    let cursor = next_cursor(&first);
    seed_inbox_notice(
        &fx,
        &project,
        "notice-review",
        "spawn_failed",
        "worker-1",
        "different reason",
    );
    let start = Instant::now();
    let second = run(
        wait_cmd(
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
                "4",
            ],
        ),
        "changed notice",
    );
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "changed notice did not wake: {}",
        stdout(&second)
    );
    assert!(
        stdout(&second).contains("different reason"),
        "{}",
        stdout(&second)
    );
}

#[test]
fn real_iso_review_r5_question_assignee_change_wakes() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    seed_blocked_task(
        &fx,
        &project,
        "task-review-question",
        "worker-1",
        "same question",
    );
    let first = run(
        wait_cmd(
            &fx,
            &[
                "--project",
                &project,
                "--actor",
                ACTOR,
                "--for",
                "run",
                "--timeout",
                "1",
            ],
        ),
        "question first",
    );
    let cursor = next_cursor(&first);
    project_store(&fx, &project)
        .update("tasks", "task-review-question", None, &mut |row| {
            row.fields
                .insert("assignee".into(), JsonValue::String("worker-2".into()));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let start = Instant::now();
    let second = run(
        wait_cmd(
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
                "4",
            ],
        ),
        "changed question target",
    );
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "changed target did not wake: {}",
        stdout(&second)
    );
    assert!(stdout(&second).contains("worker-2"), "{}", stdout(&second));
}

#[test]
fn real_iso_review_r5_failed_review_assignee_change_wakes() {
    if skip_unmapped_root() {
        return;
    }
    use wefton_state_ports::store::InsertRecord;
    let fx = fixture();
    let project = open_project(&fx);
    let store = project_store(&fx, &project);
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: "task-review-fail-change".into(),
                fields: BTreeMap::from([
                    ("projectId".into(), JsonValue::String(project.clone())),
                    ("state".into(), JsonValue::String("REPORTED".into())),
                    ("assignee".into(), JsonValue::String("worker-1".into())),
                    (
                        "reviewRequestMessageId".into(),
                        JsonValue::String("request-test".into()),
                    ),
                ]),
            },
        )
        .unwrap();
    let digest = wefton_foundation::sha256_hex(b"request-test");
    store
        .insert(
            "review-records",
            &InsertRecord {
                id: format!("review_{}", &digest[..32]),
                fields: BTreeMap::from([
                    (
                        "reviewerAgentId".into(),
                        JsonValue::String("reviewer-1".into()),
                    ),
                    ("verdict".into(), JsonValue::String("FAIL".into())),
                ]),
            },
        )
        .unwrap();
    let first = run(
        wait_cmd(
            &fx,
            &[
                "--project",
                &project,
                "--actor",
                ACTOR,
                "--for",
                "run",
                "--timeout",
                "1",
            ],
        ),
        "failed review first",
    );
    let cursor = next_cursor(&first);
    store
        .update("tasks", "task-review-fail-change", None, &mut |row| {
            row.fields
                .insert("assignee".into(), JsonValue::String("worker-2".into()));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let start = Instant::now();
    let second = run(
        wait_cmd(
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
                "4",
            ],
        ),
        "changed failed review target",
    );
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "changed target did not wake: {}",
        stdout(&second)
    );
    assert!(stdout(&second).contains("worker-2"), "{}", stdout(&second));
}

#[test]
#[allow(unsafe_code)]
fn real_iso_review_r5_wait_interrupt() {
    use std::os::unix::process::ExitStatusExt;
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    let mut child = wait_cmd(
        &fx,
        &["--project", &project, "--actor", ACTOR, "--timeout", "15"],
    )
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .unwrap();
    std::thread::sleep(Duration::from_secs(1));
    assert!(
        child.try_wait().unwrap().is_none(),
        "wait ended before interrupt"
    );
    let pid = i32::try_from(child.id()).unwrap();
    assert!(pid > 1);
    assert_eq!(unsafe { libc::kill(pid, libc::SIGINT) }, 0);
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.signal(), Some(libc::SIGINT), "{}", stderr(&out));
}

#[test]
fn real_iso_review_r5_pruned_run_cursor_keeps_messages() {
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
        "unread after prune",
    );
    let out = run(
        wait_cmd(
            &fx,
            &[
                "--project",
                &project,
                "--actor",
                ACTOR,
                "--since",
                "m0.a0.r1",
                "--timeout",
                "1",
            ],
        ),
        "pruned run cursor",
    );
    assert!(
        stdout(&out).contains("unread after prune"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn real_iso_review_r5_future_run_cursor_resets() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    let out = run(
        wait_cmd(
            &fx,
            &[
                "--project",
                &project,
                "--actor",
                ACTOR,
                "--since",
                "m0.a0.r18446744073709551615",
                "--timeout",
                "1",
            ],
        ),
        "future run cursor",
    );
    assert!(
        !next_cursor(&out).contains("r18446744073709551615"),
        "future run cursor must reset: {}",
        stdout(&out)
    );
}

#[test]
fn real_iso_review_r5_reordering_timestamps_does_not_reannounce() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    let project = open_project(&fx);
    seed_blocked_task_at(
        &fx,
        &project,
        "task-a",
        "worker-1",
        "same question",
        "2026-01-01T00:00:00.000Z",
    );
    seed_blocked_task_at(
        &fx,
        &project,
        "task-b",
        "worker-1",
        "same question",
        "2026-02-01T00:00:00.000Z",
    );
    let first = run(
        wait_cmd(
            &fx,
            &["--project", &project, "--actor", ACTOR, "--timeout", "1"],
        ),
        "first open",
    );
    let cursor = next_cursor(&first);
    project_store(&fx, &project)
        .update("tasks", "task-a", None, &mut |row| {
            row.fields.insert(
                "updatedAt".into(),
                JsonValue::String("2026-03-01T00:00:00.000Z".into()),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    let start = Instant::now();
    let second = run(
        wait_cmd(
            &fx,
            &[
                "--project",
                &project,
                "--actor",
                ACTOR,
                "--since",
                &cursor,
                "--timeout",
                "3",
            ],
        ),
        "same open reordered",
    );
    assert_eq!(second.status.code(), Some(3), "{}", stderr(&second));
    assert!(
        start.elapsed() >= Duration::from_secs(3),
        "unchanged open reannounced: {}",
        stdout(&second)
    );
}

#[test]
fn zzz_p0_zero_children() {
    wefton_process::test_guard::assert_no_leftover_children();
}

#[test]
fn real_iso_agentease_wait_includes_the_short_report() {
    let fx = fixture();
    let project = open_project(&fx);
    let since = format!("m0.a{}.r0", audit_head(&fx.data));
    let store = project_store(&fx, &project);
    let summary = format!("COMPLETE LANTERN-47\n{} END", "資料".repeat(200));
    store
        .insert(
            "tasks",
            &wefton_state_ports::store::InsertRecord {
                id: "task-words".into(),
                fields: [
                    ("projectId".into(), JsonValue::String(project.clone())),
                    ("state".into(), JsonValue::String("REPORTED".into())),
                    (
                        "reportRevision".into(),
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(2)),
                    ),
                    ("summary".into(), JsonValue::String(summary)),
                ]
                .into(),
            },
        )
        .unwrap();
    seed_audit(
        &fx,
        &project,
        "task.report",
        audit_data(&[
            ("taskId", "task-words"),
            ("agentId", "worker-1"),
            ("resultId", "report:task-words:2"),
        ]),
    );
    let out = run(
        wait_cmd(
            &fx,
            &[
                "--project",
                &project,
                "--actor",
                ACTOR,
                "--since",
                &since,
                "--timeout",
                "1",
            ],
        ),
        "wefton wait report",
    );
    let body = stdout(&out);
    eprintln!("agentease wait {} bytes", body.len());
    let line = body
        .lines()
        .find(|s| s.contains("task_reported"))
        .expect("report event");
    for part in [
        "task-words",
        "REPORTED",
        "COMPLETE LANTERN-47",
        "240",
        "wefton task show task-words",
        "--project",
    ] {
        assert!(line.contains(part), "{line}");
    }
    assert!(!line.contains(" END"), "{line}");
    assert_eq!(body.matches("LANTERN-47").count(), 1, "{body}");
    let out = run(
        wait_cmd(
            &fx,
            &["--project", &project, "--actor", ACTOR, "--timeout", "1"],
        ),
        "wefton wait open report",
    );
    let body = stdout(&out);
    assert!(
        body.contains("task-words") && body.contains("LANTERN-47") && body.contains("240"),
        "{body}"
    );
    store
        .update("tasks", "task-words", None, &mut |row| {
            row.fields.insert(
                "summary".into(),
                JsonValue::String("COMPLETE Short.".into()),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    let out = run(
        wait_cmd(
            &fx,
            &[
                "--project",
                &project,
                "--actor",
                ACTOR,
                "--since",
                &since,
                "--timeout",
                "1",
            ],
        ),
        "wefton wait report",
    );
    let body = stdout(&out);
    assert!(
        body.lines()
            .any(|line| line.contains("COMPLETE Short.")
                && line.contains("wefton task show task-words")),
        "{body}"
    );
}
