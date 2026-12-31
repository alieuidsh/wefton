//! ACCEPTANCE:

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::stall_zero::*;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::stall_zero::{
    DispatchLedger, REVIEW_CLARIFICATIONS, RUNNER_HEALTH, WAKE_OBLIGATIONS, insert, read,
};
use wefton_state_ports::store::{InsertRecord, StorePort};
use wefton_storage::st_store::{FileStore, FileStoreOptions, open_file_store};

const PROJECT: &str = "project_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const REQUESTER: &str = "human:requester";

fn open(path: &Path) -> FileStore {
    open_file_store(FileStoreOptions {
        dir: path.into(),
        lock_timeout: Duration::from_secs(5),
        max_cache_bytes: 0,
    })
}

fn put(store: &dyn StorePort, collection: &str, id: &str, fields: &[(&str, JsonValue)]) {
    store
        .insert(
            collection,
            &InsertRecord {
                id: id.into(),
                fields: fields
                    .iter()
                    .map(|(key, value)| ((*key).into(), value.clone()))
                    .collect(),
            },
        )
        .unwrap();
}

fn fixture() -> (tempfile::TempDir, FileStore) {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("projects").join(PROJECT);
    std::fs::create_dir_all(project.join("locks")).unwrap();
    std::fs::write(root.path().join("sandbox.json"),
        r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"fixture:v1","network":"none"}"#,
    ).unwrap();
    let global = open(root.path());
    put(
        &global,
        "projects",
        PROJECT,
        &[
            ("name", text("stall-zero-runner")),
            ("createdAt", text("2026-01-01T00:00:00.000Z")),
            (
                "policy",
                JsonValue::Object(
                    [(
                        "limits".into(),
                        JsonValue::Object(
                            [(
                                "session".into(),
                                JsonValue::Object([("stall_minutes".into(), number(1))].into()),
                            )]
                            .into(),
                        ),
                    )]
                    .into(),
                ),
            ),
        ],
    );
    (root, open(&project))
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn number(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn millis() -> u64 {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
}

fn watchdog(root: &Path) {
    let output = crate::harness::ext::wefton_command()
        .args([
            "runner",
            "watchdog",
            "--project",
            PROJECT,
            "--actor",
            "human:owner",
            "--data-dir",
        ])
        .arg(root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn reserve(ledger: &DispatchLedger<'_>, id: &str, target: &str, origin: DispatchOrigin, at: u64) {
    ledger
        .reserve(
            DispatchV1 {
                project: PROJECT.into(),
                dispatch_id: id.into(),
                request_id: format!("request-{id}"),
                intent_digest: id.into(),
                requester: REQUESTER.into(),
                target: target.into(),
                task_id: None,
                message_id: None,
                run_id: Some(format!("run-{id}")),
                model: None,
                effort: None,
                parent_id: None,
                origin,
                grant_requirement: None,
                created_at: at,
                admit_by: at + ADMISSION_MAX_MS,
                generation: 1,
                phase: DispatchPhase::Queued,
            },
            Vec::new(),
        )
        .unwrap();
}

fn running(ledger: &DispatchLedger<'_>, id: &str, at: u64) {
    ledger
        .compare_and_swap(
            id,
            1,
            &mut |snapshot| {
                snapshot.dispatch.phase = DispatchPhase::Running;
                snapshot.started_at = Some(at);
                Ok(())
            },
            Vec::new(),
        )
        .unwrap();
}

#[test]
fn stall_zero_runner_watchdog_publishes_stall_and_fences_overdue_attempt() {
    let (root, store) = fixture();
    let ledger = DispatchLedger::new(&store, PROJECT);
    let now = millis();
    put(
        &store,
        "leases",
        PROJECT,
        &[
            ("leaderId", text("leader")),
            (
                "expiresAt",
                text(&crate::harness::time_fmt::iso_ms((now + 600_000) as i64)),
            ),
            ("epoch", number(1)),
        ],
    );
    let a = now - 90_000;
    let b = now - 130_000;
    reserve(
        &ledger,
        "stage-one",
        "worker",
        DispatchOrigin::SessionRun,
        a,
    );
    reserve(&ledger, "stage-two", "writer", DispatchOrigin::HostPoll, b);
    reserve(&ledger, "fresh-progress", "other", DispatchOrigin::Ask, b);
    running(&ledger, "stage-one", a);
    running(&ledger, "stage-two", b);
    running(&ledger, "fresh-progress", b);
    ledger
        .record_progress(ProgressV1 {
            dispatch_id: "fresh-progress".into(),
            generation: 1,
            source_seq: 1,
            observed_at: now - 1_000,
            kind: ProgressKind::AssistantOutput,
            activity_id: None,
        })
        .unwrap();
    watchdog(root.path());
    let head = ledger.event_head().unwrap();
    let events = ledger.read_events(0, head, "agent:leader", false).unwrap();
    assert_eq!(events.len(), 2, "{events:?}");
    assert!(
        events
            .iter()
            .all(|event| event.kind == ProjectEventKind::Stall)
    );
    for event in &events {
        let obligation: WakeObligationV1 = read(&store, WAKE_OBLIGATIONS, &event.event_id)
            .unwrap()
            .unwrap();
        assert_eq!(obligation.state, WakeState::Pending);
        assert_eq!(obligation.leader, "agent:leader");
        let prompt = event.prompt_ref.as_ref().unwrap();
        assert!(prompt.contains("stall_detected"), "{prompt}");
        assert!(prompt.contains("generation 1"), "{prompt}");
        assert!(prompt.contains("task: none"), "{prompt}");
        assert!(prompt.contains("確認"), "{prompt}");
        assert_eq!(&obligation.prompt_ref, prompt);
        eprintln!(
            "runner watchdog {} e{} {}",
            event.event_id, event.project_seq, obligation.leader
        );
    }
    assert!(ledger.end("stage-one").unwrap().is_none());
    assert!(ledger.end("fresh-progress").unwrap().is_none());
    let end = ledger.end("stage-two").unwrap().unwrap();
    assert_eq!(end.requester, REQUESTER);
    assert_eq!(end.evidence.class, EndClass::TimedOut);
    assert_eq!(end.evidence.reason, "timeout_stall");
    assert_eq!(end.evidence.cleanup, Some(CleanupV1::CleanupUnconfirmed));
    let owner_events = ledger.read_events(0, head, "human:owner", true).unwrap();
    let notice = owner_events
        .iter()
        .find(|event| event.event_id == "stall-escalation:stage-two")
        .unwrap();
    let prompt = notice.prompt_ref.as_deref().unwrap();
    assert!(prompt.contains("timeout_stall"), "{prompt}");
    assert!(prompt.contains("Verify the prior runtime"), "{prompt}");
    assert!(prompt.contains("請確認先前執行環境已停止"), "{prompt}");
    assert_eq!(
        ledger
            .read_liveness_snapshot("stage-two")
            .unwrap()
            .unwrap()
            .dispatch
            .generation,
        2
    );
    let health: RunnerHealthV1 = read(&store, RUNNER_HEALTH, PROJECT).unwrap().unwrap();
    assert_eq!(health.fault.as_deref(), Some("runner_safety_stale"));
    watchdog(root.path());
    assert_eq!(ledger.event_head().unwrap(), head);
}

#[test]
fn stall_zero_watchdog_escalates_only_the_current_unanswered_question_once() {
    let (root, store) = fixture();
    let ledger = DispatchLedger::new(&store, PROJECT);
    let now = millis();
    for (id, revision, current, due) in [
        ("unanswered", 1, 1, true),
        ("superseded", 1, 2, true),
        ("resolved", 1, 1, true),
        ("not-due", 1, 1, false),
    ] {
        let request = format!("request-{id}");
        put(
            &store,
            "tasks",
            id,
            &[
                ("projectId", text(PROJECT)),
                ("state", text("REPORTED")),
                ("reviewRequestMessageId", text(&request)),
                ("reportRevision", number(current)),
            ],
        );
        let question = ReviewClarificationV1 {
            project: PROJECT.into(),
            event_id: id.into(),
            task_id: id.into(),
            revision,
            request_id: request.clone(),
            deadline: if due { now - 1_000 } else { now + 300_000 },
        };
        store
            .commit_batch(&[insert(REVIEW_CLARIFICATIONS, id, &question).unwrap()])
            .unwrap();
        if id == "resolved" {
            let digest = wefton_foundation::sha256_hex(request.as_bytes());
            put(
                &store,
                "review-records",
                &format!("review_{}", &digest[..32]),
                &[],
            );
        }
    }
    watchdog(root.path());
    watchdog(root.path());
    let head = ledger.event_head().unwrap();
    let owner_events = ledger.read_events(0, head, "human:owner", true).unwrap();
    let questions = owner_events
        .iter()
        .filter_map(|event| event.prompt_ref.as_deref())
        .filter(|text| text.contains("awaiting review clarification"))
        .collect::<Vec<_>>();
    assert_eq!(questions.len(), 1, "{owner_events:?}");
    assert!(questions[0].contains("Task unanswered"));
    assert!(
        questions[0].contains("review_clarification_overdue"),
        "{}",
        questions[0]
    );
    assert!(questions[0].contains("請回覆審查澄清"), "{}", questions[0]);
    let pending = store.list(REVIEW_CLARIFICATIONS, &|_| true).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, "not-due");
}

#[test]
fn stall_zero_runner_watchdog_settles_uncertainty_and_admission_after_restart() {
    let (root, store) = fixture();
    let ledger = DispatchLedger::new(&store, PROJECT);
    let now = millis();
    reserve(
        &ledger,
        "capacity",
        "held",
        DispatchOrigin::Ask,
        now - ADMISSION_MAX_MS - 2_000,
    );
    reserve(
        &ledger,
        "uncertain",
        "quarantine",
        DispatchOrigin::Ask,
        now - UNCERTAIN_MAX_MS - 2_000,
    );
    put(
        &store,
        "runner-wake-uncertain",
        &format!("{PROJECT}:quarantine"),
        &[
            ("project_id", text(PROJECT)),
            ("agent_id", text("quarantine")),
            ("run_id", text("run-uncertain")),
            ("started_ms", number(now - UNCERTAIN_MAX_MS - 1_000)),
        ],
    );
    watchdog(root.path());
    let end = ledger.end("capacity").unwrap().unwrap();
    assert_eq!(
        (end.evidence.class, end.evidence.reason.as_str()),
        (EndClass::Blocked, "admission_deadline")
    );
    let action = &end.evidence.need.as_ref().unwrap().next_action;
    assert!(action.contains("Resolve the admission hold"), "{action}");
    assert!(action.contains("請解除准入限制"), "{action}");
    assert!(action.contains("admission_next_action"), "{action}");
    let end = ledger.end("uncertain").unwrap().unwrap();
    assert_eq!(
        (end.evidence.class, end.evidence.reason.as_str()),
        (EndClass::Failed, "wake_spawn_uncertain")
    );
    assert!(
        store
            .get("stall-runner-quarantine", "quarantine")
            .unwrap()
            .is_some()
    );
    assert!(
        store
            .get("runner-wake-uncertain", &format!("{PROJECT}:quarantine"))
            .unwrap()
            .is_none()
    );
    let head = ledger.event_head().unwrap();
    watchdog(root.path());
    assert_eq!(ledger.event_head().unwrap(), head);
}

#[test]
fn stall_zero_runner_watchdog_recovers_timeout_and_reused_pid_without_signaling() {
    let (root, store) = fixture();
    let ledger = DispatchLedger::new(&store, PROJECT);
    let now = millis();
    reserve(
        &ledger,
        "timeout",
        "tool",
        DispatchOrigin::Ask,
        now - 10_000,
    );
    running(&ledger, "timeout", now - 10_000);
    ledger
        .stage_timeout(
            "timeout",
            1,
            TurnEndEvidenceV1 {
                agent: Some("tool".into()),
                turn_id: None,
                ended_at: now - 6_000,
                observed_at: now - 6_000,
                class: EndClass::TimedOut,
                reason: "timeout_tool".into(),
                need: None,
                cleanup: None,
                reply_ref: None,
                result_ref: None,
                turn_outcome: None,
            },
        )
        .unwrap();
    reserve(&ledger, "lost", "other", DispatchOrigin::Ask, now - 1_000);
    running(&ledger, "lost", now - 1_000);
    let row_key = format!("{PROJECT}:other");
    put(
        &store,
        "runner-running",
        &row_key,
        &[
            ("pid", number(u64::from(std::process::id()))),
            ("process_started_at", number(1)),
            ("project_id", text(PROJECT)),
            ("run_id", text("run-lost")),
        ],
    );
    reserve(
        &ledger,
        "retired",
        "retired-agent",
        DispatchOrigin::Ask,
        now - 1_000,
    );
    put(
        &store,
        "agents",
        "retired-agent",
        &[("status", text("RETIRED"))],
    );
    watchdog(root.path());
    let timed_out = ledger.end("timeout").unwrap().unwrap().evidence;
    assert_eq!(timed_out.reason, "timeout_tool");
    assert_eq!(timed_out.cleanup, Some(CleanupV1::CleanupUnconfirmed));
    assert_eq!(
        ledger.end("lost").unwrap().unwrap().evidence.reason,
        "runner_lost"
    );
    assert!(store.get("runner-running", &row_key).unwrap().is_none());
    assert!(
        store
            .get("stall-runner-quarantine", "other")
            .unwrap()
            .is_some()
    );
    assert_eq!(
        ledger.end("retired").unwrap().unwrap().evidence.reason,
        "agent_retired"
    );
    let head = ledger.event_head().unwrap();
    watchdog(root.path());
    assert_eq!(ledger.event_head().unwrap(), head);
}

#[test]
fn stall_zero_prelaunch_continuation_is_atomic_once_and_rejects_changed_workspace() {
    use wefton_state_ports::stall_zero::{PRELAUNCH_REPLAY, REPLAY_CHILD};
    let (root, store) = fixture();
    let repository = root.path().join("replay");
    std::fs::create_dir(&repository).unwrap();
    let git = |args: &[&str]| {
        let output = std::process::Command::new("/usr/bin/git")
            .current_dir(&repository)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "-q"]);
    git(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.test",
        "commit",
        "--allow-empty",
        "-qm",
        "checkpoint",
    ]);
    let head = git(&["rev-parse", "HEAD"]);
    let foreign = root.path().join("foreign");
    let cloned = std::process::Command::new("/usr/bin/git")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["clone", "-q", "--no-hardlinks", "--"])
        .arg(&repository)
        .arg(&foreign)
        .output()
        .unwrap();
    assert!(cloned.status.success(), "{cloned:?}");
    let common = repository.join(".git").canonicalize().unwrap();
    let (dev, ino) = wefton_foundation::git_repo::VerifiedGitFolder::file_id(&common).unwrap();
    let verified = wefton_foundation::git_repo::VerifiedGitFolder::new(common, dev, ino);
    open(root.path())
        .update("projects", PROJECT, None, &mut |row| {
            row.fields
                .insert("repo".into(), text(repository.to_str().unwrap()));
            row.fields.insert("gitCommonDir".into(), verified.json());
            Ok(Some(row.clone()))
        })
        .unwrap();
    let ledger = DispatchLedger::new(&store, PROJECT);
    let at = millis() - 135_000;
    put(
        &store,
        "tasks",
        "task-result",
        &[("projectId", text(PROJECT))],
    );
    let task_version = store.get("tasks", "task-result").unwrap().unwrap().version;
    for (id, target) in [
        ("safe", "worker"),
        ("changed", "other"),
        ("foreign", "outsider"),
    ] {
        put(
            &store,
            "agents",
            target,
            &[
                ("projectId", text(PROJECT)),
                ("status", text("IDLE")),
                ("worktree", text(repository.to_str().unwrap())),
            ],
        );
        let message = format!("message-{id}");
        put(
            &store,
            "messages",
            &message,
            &[
                ("project_id", text(PROJECT)),
                ("to", text(target)),
                ("delivery_state", text("ROUTED")),
            ],
        );
        let canonical = format!("run-{id}");
        let at_version = store.get("messages", &message).unwrap().unwrap().version;
        let dispatch = DispatchV1 {
            project: PROJECT.into(),
            dispatch_id: id.into(),
            request_id: format!("request-{id}"),
            intent_digest: id.into(),
            requester: REQUESTER.into(),
            target: target.into(),
            task_id: Some("task-result".into()),
            message_id: Some(message.clone()),
            run_id: Some(canonical),
            model: Some("pinned-model".into()),
            effort: None,
            parent_id: None,
            origin: DispatchOrigin::Ask,
            grant_requirement: None,
            created_at: at,
            admit_by: at + ADMISSION_MAX_MS,
            generation: 1,
            phase: DispatchPhase::Queued,
        };
        ledger.reserve(dispatch, Vec::new()).unwrap();
        let proof = PrelaunchReplayV1 {
            project: PROJECT.into(),
            dispatch_id: id.into(),
            generation: 1,
            agent: target.into(),
            message_id: message.clone(),
            message_version: at_version,
            armed_at: at,
            task_version: Some(task_version),
            cwd: if id == "foreign" {
                &foreign
            } else {
                &repository
            }
            .to_string_lossy()
            .into_owned(),
            head: if id == "changed" {
                "0".repeat(head.len())
            } else {
                head.clone()
            },
            policy_revision: 1,
            model: Some("pinned-model".into()),
            effort: None,
        };
        ledger
            .compare_and_swap(
                id,
                1,
                &mut |snapshot| {
                    snapshot.dispatch.phase = DispatchPhase::Running;
                    snapshot.source = Some(TurnSourceV1::Message {
                        message_id: message.clone(),
                    });
                    snapshot.lease_until = Some(at + 30_000);
                    Ok(())
                },
                vec![insert(PRELAUNCH_REPLAY, id, &proof).unwrap()],
            )
            .unwrap();
    }
    watchdog(root.path());
    let root_end = ledger.end("safe").unwrap().unwrap();
    assert_eq!(root_end.evidence.reason, "timeout_stall");
    assert_eq!(root_end.evidence.cleanup, Some(CleanupV1::VerifiedStopped));
    let old = ledger.read_liveness_snapshot("safe").unwrap().unwrap();
    assert_eq!(old.dispatch.generation, 2);
    assert_eq!(old.continuation_id.as_deref(), Some("continue:safe"));
    let child = ledger
        .read_liveness_snapshot("continue:safe")
        .unwrap()
        .unwrap()
        .dispatch;
    assert_eq!(child.phase, DispatchPhase::Queued);
    assert_eq!(child.requester, REQUESTER);
    assert_eq!(child.parent_id.as_deref(), Some("safe"));
    assert_eq!(child.task_id, old.dispatch.task_id);
    assert_eq!(child.model, old.dispatch.model);
    assert_eq!(child.message_id, old.dispatch.message_id);
    assert_ne!(child.run_id, old.dispatch.run_id);
    assert!(store.get(PRELAUNCH_REPLAY, "safe").unwrap().is_none());
    assert!(store.get(REPLAY_CHILD, "continue:safe").unwrap().is_some());
    assert_eq!(
        store
            .get("messages", "message-safe")
            .unwrap()
            .unwrap()
            .fields["delivery_state"],
        text("QUEUED")
    );
    assert_eq!(
        ledger.end("changed").unwrap().unwrap().evidence.cleanup,
        Some(CleanupV1::CleanupUnconfirmed)
    );
    assert!(
        ledger
            .read_liveness_snapshot("continue:changed")
            .unwrap()
            .is_none()
    );
    assert!(
        ledger
            .read_liveness_snapshot("continue:foreign")
            .unwrap()
            .is_none(),
        "a different repository with the same commit must not be replayed"
    );
    assert_eq!(
        ledger.end("foreign").unwrap().unwrap().evidence.cleanup,
        Some(CleanupV1::CleanupUnconfirmed)
    );
    let seq = ledger.event_head().unwrap();
    watchdog(root.path());
    assert_eq!(ledger.event_head().unwrap(), seq);
    assert_eq!(ledger.end("safe").unwrap(), Some(root_end));
    assert!(
        ledger
            .read_liveness_snapshot("continue:continue:safe")
            .unwrap()
            .is_none()
    );
}

#[cfg(feature = "stall-zero-c")]
#[test]
fn stall_zero_watchdog_hook_failure_is_visible_and_retries_the_same_notice() {
    use wefton_state_ports::stall_zero::{WATCHDOG_HOOK, decode, replace};
    let (root, store) = fixture();
    open(root.path())
        .update("projects", PROJECT, None, &mut |row| {
            row.fields.insert("openedBy".into(), text("human:owner"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    watchdog(root.path());
    assert!(store.get(WATCHDOG_HOOK, PROJECT).unwrap().is_none());
    let run = |operation: &str, hook: &str| {
        crate::harness::ext::wefton_command()
            .args([
                "runner",
                operation,
                "--project",
                PROJECT,
                "--actor",
                "human:owner",
                "--data-dir",
            ])
            .arg(root.path())
            .args(if operation == "status" {
                &["--json"][..]
            } else {
                &[]
            })
            .env("WEFTON_WATCHDOG_ALERT_HOOK", hook)
            .output()
            .unwrap()
    };
    let fail = run("watchdog", "/bin/false");
    assert!(fail.status.success(), "{fail:?}");
    let row = store.get(WATCHDOG_HOOK, PROJECT).unwrap().unwrap();
    let mut failed: WatchdogHookV1 = decode(&row).unwrap();
    let event = failed.failed_event.clone().unwrap();
    let status = run("status", "/bin/true");
    assert!(status.status.success(), "{status:?}");
    let view: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(view["board"]["watchdog_hook_failure"], event);
    failed.retry_after = 0;
    store
        .commit_batch(&[replace(WATCHDOG_HOOK, &row, &failed).unwrap()])
        .unwrap();
    let success = run("watchdog", "/bin/true");
    assert!(success.status.success(), "{success:?}");
    let delivered: WatchdogHookV1 = read(&store, WATCHDOG_HOOK, PROJECT).unwrap().unwrap();
    assert!(delivered.failed_event.is_none());
    let ledger = DispatchLedger::new(&store, PROJECT);
    assert_eq!(delivered.delivered_through, ledger.event_head().unwrap());
}

#[test]
fn stall_zero_watchdog_repairs_staged_legacy_prompt() {
    use wefton_state_ports::store::AuditedChange;
    let (root, store) = fixture();
    let ledger = DispatchLedger::new(&store, PROJECT);
    let now = millis();
    reserve(
        &ledger,
        "old-stall",
        "worker",
        DispatchOrigin::SessionRun,
        now - 1_000,
    );
    running(&ledger, "old-stall", now - 1_000);
    let id = "stall:old-stall:1:start";
    let alert = ProjectEventV1 {
        event_id: id.into(),
        project_seq: 0,
        schema_version: SCHEMA_VERSION,
        project: PROJECT.into(),
        observed_at: now,
        kind: ProjectEventKind::Stall,
        audience: EventAudienceV1 {
            principals: vec!["agent:leader".into()],
            owner: false,
        },
        dispatch_id: Some("old-stall".into()),
        result_id: None,
        prompt_ref: Some(id.into()),
    };
    let change: AuditedChange = insert("stall-notice-outbox", id, &alert).unwrap();
    store.commit_batch(&[change]).unwrap();
    watchdog(root.path());
    let event = ledger
        .read_events(0, ledger.event_head().unwrap(), "agent:leader", false)
        .unwrap()
        .pop()
        .unwrap();
    let wake: WakeObligationV1 = read(&store, WAKE_OBLIGATIONS, id).unwrap().unwrap();
    let prompt = event.prompt_ref.unwrap();
    assert!(prompt.contains("stall_detected"), "{prompt}");
    assert!(prompt.contains("generation 1"), "{prompt}");
    assert!(prompt.contains("確認"), "{prompt}");
    assert_eq!(wake.prompt_ref, prompt);

    let junk_id = "stall:old-stall:1:progress-9";
    let junk_alert = ProjectEventV1 {
        event_id: junk_id.into(),
        prompt_ref: Some("unscrubbed-note token=DO-NOT-LEAK".into()),
        ..alert
    };
    let junk_change: AuditedChange = insert("stall-notice-outbox", junk_id, &junk_alert).unwrap();
    store.commit_batch(&[junk_change]).unwrap();
    watchdog(root.path());
    let junk_event = ledger
        .read_events(0, ledger.event_head().unwrap(), "agent:leader", false)
        .unwrap()
        .pop()
        .unwrap();
    let junk_wake: WakeObligationV1 = read(&store, WAKE_OBLIGATIONS, junk_id).unwrap().unwrap();
    let rebuilt = junk_event.prompt_ref.unwrap();
    assert!(rebuilt.contains("stall_detected"), "{rebuilt}");
    assert!(rebuilt.contains("generation 1"), "{rebuilt}");
    assert!(rebuilt.contains("確認"), "{rebuilt}");
    assert!(!rebuilt.contains("DO-NOT-LEAK"), "{rebuilt}");
    assert_eq!(junk_wake.prompt_ref, rebuilt);
}
